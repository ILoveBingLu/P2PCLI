import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  buildCanaryMatrix,
  buildCanaryVersion,
  cliArtifacts,
  compareSemver,
  desktopTargets,
  dmgArtifacts,
  mobileArtifacts,
  portableArtifacts,
  prepareRelease,
  sanitizeCanaryPublisher,
  updateArtifacts,
} from "./app-release.mjs";
import { chooseMacRunner, parseMacProbeOutput } from "./dispatch-canary.mjs";

const version = "0.1.5";
const options = { version, tag: `v${version}`, repository: "ILoveBingLu/P2PCLI", notes: "Linux release\n\"notes\"" };

async function fixture(t) {
  const dir = await mkdtemp(path.join(os.tmpdir(), "p2pcli-release-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const files = [`P2PCLI_${version}_aarch64.dmg`, `P2PCLI_${version}_x64.dmg`,
    ...Object.values(updateArtifacts(version)).flatMap((file) => [file, `${file}.sig`]), ...portableArtifacts(version), ...cliArtifacts(version), ...mobileArtifacts(version)];
  for (const file of files) await writeFile(path.join(dir, file), `fixture:${file}`);
  return dir;
}

test("all seven architectures are covered without mixing Linux package formats", () => {
  const artifacts = updateArtifacts(version);
  assert.equal(Object.keys(artifacts).length, 11);
  assert.equal(new Set(Object.values(artifacts)).size, 11);
  for (const [arch, fileArch] of [["x86_64", "x64"], ["aarch64", "arm64"]]) {
    assert.equal(artifacts[`linux-${arch}`], undefined);
    for (const [kind, ext] of [["appimage", "AppImage"], ["deb", "deb"], ["rpm", "rpm"]])
      assert.equal(artifacts[`linux-${arch}-${kind}`], `P2PCLI_${version}_${fileArch}.${ext}`);
  }
  assert.equal(artifacts["windows-i686"], `P2PCLI_${version}_x86-setup.exe`);
  assert.equal(artifacts["darwin-aarch64"], `P2PCLI_${version}_aarch64.app.tar.gz`);
});

test("release manifest embeds signatures and hashes every published artifact", async (t) => {
  const dir = await fixture(t);
  const result = await prepareRelease({ ...options, dir, date: "2026-11-01T00:00:00Z" });
  assert.equal(result.notes, options.notes);
  assert.deepEqual(JSON.parse(await readFile(path.join(dir, "latest.json"), "utf8")), result);
  for (const [platform, file] of Object.entries(updateArtifacts(version))) {
    assert.equal(result.platforms[platform].signature, `fixture:${file}.sig`);
    assert.equal(new URL(result.platforms[platform].url).pathname, `/ILoveBingLu/P2PCLI/releases/download/v${version}/${file}`);
  }
  const lines = (await readFile(path.join(dir, "SHA256SUMS"), "utf8")).trim().split("\n");
  assert.equal(lines.length, 37);
  for (const file of [...portableArtifacts(version), ...cliArtifacts(version), ...mobileArtifacts(version)]) assert.ok(lines.some((line) => line.endsWith(`  ${file}`)));
  // 便携版与独立命令行包不进在线更新清单：在线更新只覆盖桌面主程序
  for (const file of [...portableArtifacts(version), ...cliArtifacts(version)]) assert.ok(!JSON.stringify(result.platforms).includes(file));
  for (const line of lines) {
    const [hash, file] = line.split("  ");
    assert.equal(hash, createHash("sha256").update(await readFile(path.join(dir, file))).digest("hex"));
  }
});

test("a missing or empty phone package prevents publication", async (t) => {
  const dir = await fixture(t);
  const [apk, ipa] = mobileArtifacts(version);
  await rm(path.join(dir, apk));
  await assert.rejects(prepareRelease({ ...options, dir }), /ENOENT/);
  await writeFile(path.join(dir, apk), "apk");
  await writeFile(path.join(dir, ipa), "");
  await assert.rejects(prepareRelease({ ...options, dir }), /Missing or empty release artifact/);
  await assert.rejects(readFile(path.join(dir, "latest.json")), /ENOENT/);
});

test("a missing Linux package or signature prevents publication", async (t) => {
  const dir = await fixture(t);
  const file = path.join(dir, `P2PCLI_${version}_arm64.rpm.sig`);
  await rm(file);
  await assert.rejects(prepareRelease({ ...options, dir }), /ENOENT/);
  await writeFile(file, " \n");
  await assert.rejects(prepareRelease({ ...options, dir }), /Empty signature/);
  await writeFile(file, "signature");
  await rm(path.join(dir, `P2PCLI_${version}_x64.deb`));
  await assert.rejects(prepareRelease({ ...options, dir }), /ENOENT/);
  await assert.rejects(readFile(path.join(dir, "latest.json")), /ENOENT/);
});

test("release metadata rejects an unrelated tag or repository", async () => {
  await assert.rejects(prepareRelease({ ...options, dir: ".", tag: "v0.1.4" }), /tag/);
  await assert.rejects(prepareRelease({ ...options, dir: ".", repository: "../other/path" }), /repository/);
});

test("a missing Windows portable zip prevents publication", async (t) => {
  const dir = await fixture(t);
  await rm(path.join(dir, portableArtifacts(version)[1]));
  await assert.rejects(prepareRelease({ ...options, dir }), /ENOENT/);
  await assert.rejects(readFile(path.join(dir, "latest.json")), /ENOENT/);
});

test("a missing standalone CLI archive prevents publication", async (t) => {
  const dir = await fixture(t);
  await rm(path.join(dir, cliArtifacts(version)[0]));
  await assert.rejects(prepareRelease({ ...options, dir }), /ENOENT/);
  await assert.rejects(readFile(path.join(dir, "latest.json")), /ENOENT/);
});

test("canary fast profile builds desktop-only manifest pointing to immutable canary tag", async (t) => {
  const canaryVersion = "0.1.34-canary.42";
  const canaryTag = `canary-v${canaryVersion}`;
  const targets = desktopTargets("fast");
  assert.deepEqual(targets, ["darwin-aarch64", "windows-x86_64"]);

  const dir = await mkdtemp(path.join(os.tmpdir(), "p2pcli-canary-fast-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const files = [
    ...dmgArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets }),
    ...Object.values(updateArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets })).flatMap((f) => [f, `${f}.sig`]),
    ...portableArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets }),
    ...cliArtifacts(canaryVersion, { targets }),
  ];
  for (const file of files) await writeFile(path.join(dir, file), `canary:${file}`);

  const result = await prepareRelease({
    dir,
    version: canaryVersion,
    tag: canaryTag,
    repository: "ILoveBingLu/P2PCLI",
    notes: "Canary fast build",
    date: "2026-12-05T06:00:00Z",
    channel: "canary",
    targets: "fast",
  });
  assert.deepEqual(Object.keys(result.platforms).sort(), ["darwin-aarch64", "windows-x86_64"]);
  assert.equal(
    result.platforms["darwin-aarch64"].url,
    `https://github.com/ILoveBingLu/P2PCLI/releases/download/${canaryTag}/P2PCLI-Canary_${canaryVersion}_aarch64.app.tar.gz`,
  );
  assert.equal(
    result.platforms["windows-x86_64"].url,
    `https://github.com/ILoveBingLu/P2PCLI/releases/download/${canaryTag}/P2PCLI-Canary_${canaryVersion}_x64-setup.exe`,
  );
  const sha = (await readFile(path.join(dir, "SHA256SUMS"), "utf8")).trim().split("\n");
  assert.equal(sha.length, 9);
  assert.ok(!sha.some((line) => line.includes(".apk") || line.includes(".ipa")));
});

test("canary desktop profile covers all 7 desktop platforms without mobile packages and validates tag format", async (t) => {
  const canaryVersion = "0.1.34-canary.99";
  const canaryTag = `canary-v${canaryVersion}`;
  const targets = desktopTargets("desktop");
  assert.equal(targets.length, 7);

  const dir = await mkdtemp(path.join(os.tmpdir(), "p2pcli-canary-desktop-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const files = [
    ...dmgArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets }),
    ...Object.values(updateArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets })).flatMap((f) => [f, `${f}.sig`]),
    ...portableArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets }),
    ...cliArtifacts(canaryVersion, { targets }),
  ];
  for (const file of files) await writeFile(path.join(dir, file), `canary:${file}`);

  const result = await prepareRelease({
    dir,
    version: canaryVersion,
    tag: canaryTag,
    repository: "ILoveBingLu/P2PCLI",
    channel: "canary",
    targets: "desktop",
  });
  assert.equal(Object.keys(result.platforms).length, 11);
  await assert.rejects(
    prepareRelease({
      dir,
      version: "0.1.34",
      tag: "v0.1.34",
      repository: "ILoveBingLu/P2PCLI",
      channel: "canary",
      targets: "desktop",
    }),
    /canary-v/,
  );
});

test("sanitizeCanaryPublisher normalizes GitHub logins and guards numeric-only or non-ASCII inputs", () => {
  assert.equal(sanitizeCanaryPublisher("ILoveBingLu"), "ilovebinglu");
  assert.equal(sanitizeCanaryPublisher("hanshou101"), "hanshou101");
  assert.equal(sanitizeCanaryPublisher("Sam-Lin_01"), "samlin01");
  assert.equal(sanitizeCanaryPublisher("007"), "u007");
  assert.equal(sanitizeCanaryPublisher("0xDev"), "0xdev");
  assert.equal(sanitizeCanaryPublisher("dependabot[bot]"), "dependabotbot");
  assert.equal(sanitizeCanaryPublisher("森佬"), "");
  assert.equal(sanitizeCanaryPublisher(""), "");
  assert.equal(sanitizeCanaryPublisher("abcdefghijklmnopqrstuvwxyz1234"), "abcdefghijklmnopqrst");
  assert.equal(sanitizeCanaryPublisher("012345678901234567890"), "u0123456789012345678");
});

test("buildCanaryVersion constructs monotonic publisher-attributed SemVer strings", () => {
  assert.equal(buildCanaryVersion("0.1.37", 12, "ILoveBingLu"), "0.1.37-canary.12.ilovebinglu");
  assert.equal(buildCanaryVersion("0.1.37", "13", "hanshou101"), "0.1.37-canary.13.hanshou101");
  assert.equal(buildCanaryVersion("0.1.37", 14, ""), "0.1.37-canary.14");
  assert.equal(buildCanaryVersion("0.1.37", 15, "森佬"), "0.1.37-canary.15");
  assert.throws(() => buildCanaryVersion("0.1.37-canary.1", 12, "sam"), /Invalid base SemVer version/);
  assert.throws(() => buildCanaryVersion("0.1.37", "01", "sam"), /Invalid Canary run number/);
});

test("compareSemver keeps Canary run order strictly monotonic regardless of publisher name", () => {
  assert.equal(compareSemver("0.1.37-canary.11", "0.1.37-canary.12.ilovebinglu"), -1);
  // Publisher alphabetical order must never reverse newer run_number updates.
  assert.equal(compareSemver("0.1.37-canary.12.ilovebinglu", "0.1.37-canary.13.hanshou101"), -1);
  assert.equal(compareSemver("0.1.37-canary.99.zzz", "0.1.37-canary.100.aaa"), -1);
  assert.equal(compareSemver("0.1.36-canary.999.sam", "0.1.37-canary.11"), -1);
  assert.equal(compareSemver("0.1.37-canary.12.ilovebinglu", "0.1.37"), -1);
  assert.equal(compareSemver("0.1.37", "0.1.38-canary.1.a"), -1);
  assert.equal(compareSemver("0.1.38-canary.1.a", "0.1.38"), -1);
  assert.equal(compareSemver("0.1.37-canary.12.ilovebinglu+build9", "0.1.37-canary.12.ilovebinglu"), 0);
});

test("prepareRelease accepts publisher-attributed Canary versions and keeps website filename compatibility", async (t) => {
  const websiteNameRe = /^P2PCLI(?:-Canary)?_[^_]+_(.+)$/;
  for (const profile of ["fast", "desktop"]) {
    const canaryVersion = buildCanaryVersion("0.1.37", profile === "fast" ? 12 : 13, "ILoveBingLu");
    const canaryTag = `canary-v${canaryVersion}`;
    const targets = desktopTargets(profile);
    const dir = await mkdtemp(path.join(os.tmpdir(), `p2pcli-canary-pub-${profile}-`));
    t.after(() => rm(dir, { recursive: true, force: true }));

    const dmg = dmgArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets });
    const upd = Object.values(updateArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets }));
    const portable = portableArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets });
    const cli = cliArtifacts(canaryVersion, { targets });
    const files = [...dmg, ...upd.flatMap((f) => [f, `${f}.sig`]), ...portable, ...cli];
    for (const file of files) await writeFile(path.join(dir, file), `canary:${file}`);

    const result = await prepareRelease({
      dir,
      version: canaryVersion,
      tag: canaryTag,
      repository: "ILoveBingLu/P2PCLI",
      notes: "Publisher Canary build",
      date: "2026-12-07T10:00:00Z",
      channel: "canary",
      targets: profile,
    });
    assert.equal(result.version, "0.1.37-canary.12.ilovebinglu".replace("12", profile === "fast" ? "12" : "13"));
    assert.ok(result.version.includes("-canary"));
    for (const file of [...dmg, ...upd, ...portable]) {
      assert.match(file, websiteNameRe);
    }
    for (const file of cli) {
      assert.doesNotMatch(file, websiteNameRe);
      assert.ok(!JSON.stringify(result.platforms).includes(file));
    }
  }

  const badDir = await mkdtemp(path.join(os.tmpdir(), "p2pcli-canary-bad-"));
  t.after(() => rm(badDir, { recursive: true, force: true }));
  for (const badVersion of [
    "0.1.37-canary.12.007",
    "0.1.37-canary.12.Bad_Name",
    "0.1.37-canary.01.sam",
    "0.1.37-canary.12.foo-bar",
  ]) {
    await assert.rejects(
      prepareRelease({
        dir: badDir,
        version: badVersion,
        tag: `canary-v${badVersion}`,
        repository: "ILoveBingLu/P2PCLI",
        channel: "canary",
        targets: "fast",
      }),
      /canary-v/,
    );
  }
});

test("fleet profile, custom targets, single-Mac sequential dual-arch, and self-hosted security guard", async (t) => {
  assert.deepEqual(desktopTargets("fleet"), ["darwin-aarch64", "windows-x86_64", "linux-x86_64"]);
  assert.deepEqual(desktopTargets("linux-x86_64,darwin-aarch64"), ["darwin-aarch64", "linux-x86_64"]);
  assert.deepEqual(desktopTargets("windows-x86_64"), ["windows-x86_64"]);
  assert.throws(() => desktopTargets("darwin-aarch64,bogus-os"), /Unknown desktop target/);

  // 1. fleet 预设：3 目标 / 3 Job，不编 Mac Intel / Win ARM64 / Win 32 / Linux ARM64
  const fleet = buildCanaryMatrix({ profile: "fleet", macRunner: "macmini1", allowSelfHosted: true });
  assert.equal(fleet.targetsCsv, "darwin-aarch64,windows-x86_64,linux-x86_64");
  assert.equal(fleet.effectiveMacRunner, "macmini1");
  assert.equal(fleet.matrix.length, 3);
  assert.deepEqual(fleet.matrix[0].runs_on, ["self-hosted", "macOS", "ARM64", "p2pcli-mac", "macmini1"]);
  assert.equal(fleet.matrix[0].extra_target, "");

  // 2. desktop 全量 7 平台：合并 ARM64 + Intel 到单台 Mac runner（共 6 Job），永不双开 Mac 互抢排队池
  const desktop = buildCanaryMatrix({ profile: "desktop", macRunner: "github", allowSelfHosted: true });
  assert.equal(desktop.targets.length, 7);
  assert.equal(desktop.matrix.length, 6);
  assert.equal(desktop.matrix[0].target, "aarch64-apple-darwin");
  assert.equal(desktop.matrix[0].extra_target, "x86_64-apple-darwin");
  assert.equal(desktop.matrix[0].runs_on, "macos-latest");

  // 3. 安全护栏：非受信任触发（allowSelfHosted=false）强制回落云端 macos-latest
  const untrusted = buildCanaryMatrix({ profile: "fleet", macRunner: "macmini2", allowSelfHosted: false });
  assert.equal(untrusted.effectiveMacRunner, "github");
  assert.equal(untrusted.matrix[0].runs_on, "macos-latest");

  // 4. prepareRelease 原生支持逗号自定义子集（如 fleet 三平台）
  const canaryVersion = "0.1.41-canary.36.hanshou101";
  const canaryTag = `canary-v${canaryVersion}`;
  const dir = await mkdtemp(path.join(os.tmpdir(), "p2pcli-canary-fleet-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const files = [
    ...dmgArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets: fleet.targets }),
    ...Object.values(updateArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets: fleet.targets })).flatMap((f) => [f, `${f}.sig`]),
    ...portableArtifacts(canaryVersion, { prefix: "P2PCLI-Canary", targets: fleet.targets }),
    ...cliArtifacts(canaryVersion, { targets: fleet.targets }),
  ];
  for (const file of files) await writeFile(path.join(dir, file), `fleet:${file}`);
  const manifest = await prepareRelease({
    dir,
    version: canaryVersion,
    tag: canaryTag,
    repository: "ILoveBingLu/P2PCLI",
    channel: "canary",
    targets: fleet.targetsCsv,
  });
  assert.deepEqual(
    Object.keys(manifest.platforms).sort(),
    ["darwin-aarch64", "linux-x86_64-appimage", "linux-x86_64-deb", "linux-x86_64-rpm", "windows-x86_64"],
  );
});

test("chooseMacRunner picks lighter idle Mac and falls back to GitHub cloud when both are heavy or unregistered", () => {
  const m1Light = parseMacProbeOutput(
    "macmini1",
    "ncpu=10 load1=1.50 load5=1.20 avail_kb=62914560 mem_pressure=1 builds=0 installed=1 listener=1 worker=0",
  );
  const m2Medium = parseMacProbeOutput(
    "macmini2",
    "ncpu=10 load1=4.20 load5=3.80 avail_kb=67108864 mem_pressure=1 builds=0 installed=1 listener=1 worker=0",
  );
  // 两台都空闲在线 -> 选更轻的 macmini1
  const d1 = chooseMacRunner([m2Medium, m1Light]);
  assert.equal(d1.macRunner, "macmini1");
  assert.equal(d1.fallbackToCloud, false);

  // macmini1 正在编译，macmini2 空闲 -> 选 macmini2
  const m1Busy = { ...m1Light, activeBuilds: 1 };
  const d2 = chooseMacRunner([m1Busy, m2Medium]);
  assert.equal(d2.macRunner, "macmini2");
  assert.equal(d2.fallbackToCloud, false);

  // 两台均高负载 -> 自动回落 GitHub 云端
  const m2Heavy = { ...m2Medium, load1: 8.5, load1Ratio: 0.85 };
  const d3 = chooseMacRunner([m1Busy, m2Heavy]);
  assert.equal(d3.macRunner, "github");
  assert.equal(d3.fallbackToCloud, true);

  // 两台尚未注册 Runner -> 自动回落 GitHub 云端
  const m1Unreg = { ...m1Light, runnerInstalled: false, runnerOnline: false };
  const m2Unreg = { ...m2Medium, runnerInstalled: false, runnerOnline: false };
  const d4 = chooseMacRunner([m1Unreg, m2Unreg]);
  assert.equal(d4.macRunner, "github");
  assert.equal(d4.fallbackToCloud, true);
});
