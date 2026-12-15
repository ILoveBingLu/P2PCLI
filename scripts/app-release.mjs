import { createHash } from "node:crypto";
import { readFile, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { pathToFileURL } from "node:url";

const ALL_DESKTOP_TARGETS = [
  "darwin-aarch64",
  "darwin-x86_64",
  "windows-x86_64",
  "windows-aarch64",
  "windows-i686",
  "linux-x86_64",
  "linux-aarch64",
];

const FAST_DESKTOP_TARGETS = ["darwin-aarch64", "windows-x86_64"];
const FLEET_DESKTOP_TARGETS = ["darwin-aarch64", "windows-x86_64", "linux-x86_64"];
const ALL_DESKTOP_SET = new Set(ALL_DESKTOP_TARGETS);

export function desktopTargets(profile = "desktop") {
  const raw = String(profile ?? "desktop").trim();
  if (!raw || raw === "desktop") return [...ALL_DESKTOP_TARGETS];
  if (raw === "fast") return [...FAST_DESKTOP_TARGETS];
  if (raw === "fleet") return [...FLEET_DESKTOP_TARGETS];
  if (raw.includes(",") || ALL_DESKTOP_SET.has(raw)) {
    const picked = new Set();
    for (const part of raw.split(",")) {
      const key = part.trim();
      if (!key) continue;
      if (!ALL_DESKTOP_SET.has(key)) {
        throw new Error(`Unknown desktop target: ${key}`);
      }
      picked.add(key);
    }
    if (picked.size === 0) {
      throw new Error(`Empty desktop target list: ${profile}`);
    }
    return ALL_DESKTOP_TARGETS.filter((t) => picked.has(t));
  }
  throw new Error(`Unknown desktop build profile: ${profile}`);
}

const TARGET_MATRIX_SPECS = {
  "darwin-aarch64": { name: "Mac（Apple 芯片）", os: "macos-latest", target: "aarch64-apple-darwin", bundles: "app,dmg", arch: "aarch64" },
  "darwin-x86_64": { name: "Mac（Intel）", os: "macos-latest", target: "x86_64-apple-darwin", bundles: "app,dmg", arch: "x64" },
  "windows-x86_64": { name: "Windows（x64）", os: "windows-latest", target: "x86_64-pc-windows-msvc", bundles: "nsis", arch: "x64" },
  "windows-aarch64": { name: "Windows（ARM64）", os: "windows-latest", target: "aarch64-pc-windows-msvc", bundles: "nsis", arch: "arm64" },
  "windows-i686": { name: "Windows（32 位）", os: "windows-latest", target: "i686-pc-windows-msvc", bundles: "nsis", arch: "x86" },
  "linux-x86_64": { name: "Linux（x64）", os: "ubuntu-22.04", target: "x86_64-unknown-linux-gnu", bundles: "appimage,deb,rpm", arch: "x64" },
  "linux-aarch64": { name: "Linux（ARM64）", os: "ubuntu-22.04-arm", target: "aarch64-unknown-linux-gnu", bundles: "appimage,deb,rpm", arch: "arm64" },
};

const SELF_HOSTED_MAC_RUNNERS = {
  macmini1: ["self-hosted", "macOS", "ARM64", "p2pcli-mac", "macmini1"],
  macmini2: ["self-hosted", "macOS", "ARM64", "p2pcli-mac", "macmini2"],
  "self-hosted-mac": ["self-hosted", "macOS", "ARM64", "p2pcli-mac"],
};

/**
 * 构建 Canary GitHub Actions 矩阵：
 * - 支持 fleet（Mac M4 + Win x64 + Linux x64）、fast（Mac M4 + Win x64）、desktop（全 7 平台）及自定义逗号子集；
 * - 若同时包含 darwin-aarch64 与 darwin-x86_64，合并到单台 Mac runner 顺序编译，彻底根除双 Mac 任务互抢配额超时；
 * - 仅在 allowSelfHosted=true（受信任维护者手动 workflow_dispatch）时放行自托管 Mac runner 标签，其余强制回落 macos-latest。
 */
export function buildCanaryMatrix({
  profile = "fleet",
  customTargets = "",
  macRunner = "github",
  allowSelfHosted = false,
} = {}) {
  const targetSpec = String(customTargets ?? "").trim() || String(profile ?? "fleet").trim() || "fleet";
  const selectedTargets = desktopTargets(targetSpec);
  const reqRunner = String(macRunner ?? "github").trim().toLowerCase() || "github";
  const effectiveMacRunner =
    allowSelfHosted && Object.prototype.hasOwnProperty.call(SELF_HOSTED_MAC_RUNNERS, reqRunner)
      ? reqRunner
      : "github";
  const macRunsOn =
    effectiveMacRunner === "github" ? "macos-latest" : [...SELF_HOSTED_MAC_RUNNERS[effectiveMacRunner]];

  const hasMacArm = selectedTargets.includes("darwin-aarch64");
  const hasMacIntel = selectedTargets.includes("darwin-x86_64");
  const matrix = [];

  for (const key of selectedTargets) {
    if (key === "darwin-x86_64" && hasMacArm) {
      // 与 darwin-aarch64 合并至同一台 Mac runner 顺序构建，避免两个 Mac runner 并行互抢排队配额
      continue;
    }
    const spec = TARGET_MATRIX_SPECS[key];
    if (key === "darwin-aarch64" && hasMacIntel) {
      const intel = TARGET_MATRIX_SPECS["darwin-x86_64"];
      matrix.push({
        name: "Mac（Apple 芯片 + Intel）",
        runs_on: macRunsOn,
        target: spec.target,
        bundles: spec.bundles,
        arch: spec.arch,
        extra_target: intel.target,
        extra_bundles: intel.bundles,
        extra_arch: intel.arch,
      });
    } else if (key === "darwin-aarch64" || key === "darwin-x86_64") {
      matrix.push({
        name: spec.name,
        runs_on: macRunsOn,
        target: spec.target,
        bundles: spec.bundles,
        arch: spec.arch,
        extra_target: "",
        extra_bundles: "",
        extra_arch: "",
      });
    } else {
      matrix.push({
        name: spec.name,
        runs_on: spec.os,
        target: spec.target,
        bundles: spec.bundles,
        arch: spec.arch,
        extra_target: "",
        extra_bundles: "",
        extra_arch: "",
      });
    }
  }

  return {
    targets: selectedTargets,
    targetsCsv: selectedTargets.join(","),
    effectiveMacRunner,
    matrix,
  };
}

export function updateArtifacts(version, { prefix = "P2PCLI", targets } = {}) {
  const wanted = targets ? new Set(targets) : null;
  const base = `${prefix}_${version}_`;
  const all = {
    "darwin-aarch64": `${base}aarch64.app.tar.gz`,
    "darwin-x86_64": `${base}x64.app.tar.gz`,
    "windows-x86_64": `${base}x64-setup.exe`,
    "windows-aarch64": `${base}arm64-setup.exe`,
    "windows-i686": `${base}x86-setup.exe`,
  };
  // Updater 2.14 selects OS-arch-installer first. Never send an AppImage to a DEB/RPM installation.
  for (const [arch, filenameArch] of [["x86_64", "x64"], ["aarch64", "arm64"]]) {
    for (const [kind, extension] of [["appimage", "AppImage"], ["deb", "deb"], ["rpm", "rpm"]]) {
      all[`linux-${arch}-${kind}`] = `${base}${filenameArch}.${extension}`;
    }
  }
  if (!wanted) return all;
  const filtered = {};
  for (const [platform, file] of Object.entries(all)) {
    const targetKey = platform.startsWith("linux-") ? platform.split("-").slice(0, 2).join("-") : platform;
    if (wanted.has(targetKey)) filtered[platform] = file;
  }
  return filtered;
}

export function dmgArtifacts(version, { prefix = "P2PCLI", targets } = {}) {
  const wanted = targets ? new Set(targets) : null;
  const list = [];
  if (!wanted || wanted.has("darwin-aarch64")) list.push(`${prefix}_${version}_aarch64.dmg`);
  if (!wanted || wanted.has("darwin-x86_64")) list.push(`${prefix}_${version}_x64.dmg`);
  return list;
}

/** Windows 便携版（解压就能用，数据放在程序旁边）：不走在线更新，只进发布页和 SHA256SUMS，缺了不发布 */
export function portableArtifacts(version, { prefix = "P2PCLI", targets } = {}) {
  const wanted = targets ? new Set(targets) : null;
  const mapping = [
    ["windows-x86_64", "x64"],
    ["windows-aarch64", "arm64"],
    ["windows-i686", "x86"],
  ];
  return mapping
    .filter(([target]) => !wanted || wanted.has(target))
    .map(([, arch]) => `${prefix}_${version}_${arch}-portable.zip`);
}

/** 手机安装包：不走在线更新，只进发布页和 SHA256SUMS。和桌面包一样必须都在，缺了不发布 */
export function mobileArtifacts(version) {
  return [`P2PCLI_${version}_android-arm64.apk`, `P2PCLI_${version}_ios-unsigned.ipa`];
}

const CLI_ARCHIVE_MAP = [
  ["darwin-aarch64", "aarch64-apple-darwin.tar.gz"],
  ["darwin-x86_64", "x86_64-apple-darwin.tar.gz"],
  ["windows-x86_64", "x86_64-pc-windows-msvc.zip"],
  ["windows-aarch64", "aarch64-pc-windows-msvc.zip"],
  ["windows-i686", "i686-pc-windows-msvc.zip"],
  ["linux-x86_64", "x86_64-unknown-linux-gnu.tar.gz"],
  ["linux-aarch64", "aarch64-unknown-linux-gnu.tar.gz"],
];

/** 独立纯命令行分发包（p2pcli-cli_<ver>_<triple>.{tar.gz,zip}）：不进 latest.json，只进发布页与 SHA256SUMS */
export function cliArtifacts(version, { targets } = {}) {
  const wanted = targets ? new Set(targets) : null;
  return CLI_ARCHIVE_MAP
    .filter(([target]) => !wanted || wanted.has(target))
    .map(([, suffix]) => `p2pcli-cli_${version}_${suffix}`);
}

const CANARY_VERSION_RE = /^\d+\.\d+\.\d+-canary\.(?:0|[1-9]\d*)(?:\.(?!\d+$)[a-z0-9]{1,20})?$/;
const SEMVER_RE =
  /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/;

/** 清洗 Canary 发版人标识：仅保留小写英文与数字（上限 20 字符），纯数字前缀 u 以符合 SemVer 预发布段规范 */
export function sanitizeCanaryPublisher(raw) {
  const cleaned = String(raw ?? "")
    .toLowerCase()
    .replace(/[^a-z0-9]/g, "")
    .slice(0, 20);
  if (!cleaned) return "";
  return /^\d+$/.test(cleaned) ? `u${cleaned}`.slice(0, 20) : cleaned;
}

/** 构造 Canary 版本号：<base>-canary.<run_number>[.<publisher>] */
export function buildCanaryVersion(baseVersion, runNumber, publisher = "") {
  const base = String(baseVersion ?? "").trim();
  if (!/^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/.test(base)) {
    throw new Error(`Invalid base SemVer version: ${baseVersion}`);
  }
  const run = String(runNumber ?? "").trim();
  if (!/^(?:0|[1-9]\d*)$/.test(run)) {
    throw new Error(`Invalid Canary run number: ${runNumber}`);
  }
  const slug = sanitizeCanaryPublisher(publisher);
  return slug ? `${base}-canary.${run}.${slug}` : `${base}-canary.${run}`;
}

function parseSemver(raw) {
  const text = String(raw ?? "").trim();
  const match = SEMVER_RE.exec(text);
  if (!match) throw new Error(`Invalid SemVer version: ${raw}`);
  const pre = match[4] ? match[4].split(".") : [];
  for (const id of pre) {
    if (/^\d+$/.test(id) && id.length > 1 && id.startsWith("0")) {
      throw new Error(`Invalid SemVer numeric prerelease identifier with leading zero: ${raw}`);
    }
  }
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    pre,
  };
}

/** 按 SemVer 2.0.0 优先级比较两个版本（返回 -1 / 0 / 1） */
export function compareSemver(a, b) {
  const va = parseSemver(a);
  const vb = parseSemver(b);
  for (const field of ["major", "minor", "patch"]) {
    if (va[field] !== vb[field]) return va[field] < vb[field] ? -1 : 1;
  }
  if (va.pre.length === 0 && vb.pre.length === 0) return 0;
  if (va.pre.length === 0) return 1;
  if (vb.pre.length === 0) return -1;
  const len = Math.min(va.pre.length, vb.pre.length);
  for (let i = 0; i < len; i++) {
    const ia = va.pre[i];
    const ib = vb.pre[i];
    if (ia === ib) continue;
    const na = /^\d+$/.test(ia);
    const nb = /^\d+$/.test(ib);
    if (na && nb) return BigInt(ia) < BigInt(ib) ? -1 : 1;
    if (na !== nb) return na ? -1 : 1;
    return ia < ib ? -1 : 1;
  }
  if (va.pre.length === vb.pre.length) return 0;
  return va.pre.length < vb.pre.length ? -1 : 1;
}

export async function prepareRelease({
  dir,
  version,
  tag,
  repository,
  notes = "",
  date = new Date().toISOString(),
  channel = "stable",
  targets,
}) {
  if (channel !== "stable" && channel !== "canary") {
    throw new Error(`Unsupported release channel: ${channel}`);
  }
  if (!/^[\w.-]+\/[\w.-]+$/.test(repository)) throw new Error("Invalid GitHub repository");

  const isCanary = channel === "canary";
  if (isCanary) {
    if (!CANARY_VERSION_RE.test(version) || tag !== `canary-v${version}`) {
      throw new Error("Canary release tag must match canary-v<major>.<minor>.<patch>-canary.<n>[.<publisher>]");
    }
  } else if (!/^\d+\.\d+\.\d+(?:-[\w.-]+)?$/.test(version) || tag !== `v${version}`) {
    throw new Error("Release tag must match the configured version");
  }

  const prefix = isCanary ? "P2PCLI-Canary" : "P2PCLI";
  const selectedTargets = isCanary
    ? (Array.isArray(targets) ? targets : desktopTargets(targets ?? "desktop"))
    : undefined;
  if (isCanary && (!selectedTargets || selectedTargets.length === 0)) {
    throw new Error("Canary release requires at least one desktop target");
  }

  const artifacts = updateArtifacts(version, { prefix, targets: selectedTargets });
  const files = [
    ...dmgArtifacts(version, { prefix, targets: selectedTargets }),
    ...Object.values(artifacts).flatMap((file) => [file, `${file}.sig`]),
    ...portableArtifacts(version, { prefix, targets: selectedTargets }),
    ...cliArtifacts(version, { targets: selectedTargets }),
    ...(isCanary ? [] : mobileArtifacts(version)),
  ];
  for (const file of files) {
    const info = await stat(path.join(dir, file));
    if (!info.isFile() || !info.size) throw new Error(`Missing or empty release artifact: ${file}`);
  }
  const platforms = {};
  for (const [platform, file] of Object.entries(artifacts)) {
    const signature = (await readFile(path.join(dir, `${file}.sig`), "utf8")).trim();
    if (!signature) throw new Error(`Empty signature: ${file}`);
    platforms[platform] = { url: `https://github.com/${repository}/releases/download/${tag}/${file}`, signature };
  }
  const manifest = { version, notes, pub_date: date, platforms };
  await writeFile(path.join(dir, "latest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
  const checksums = [];
  for (const file of [...files, "latest.json"].sort()) {
    const hash = createHash("sha256").update(await readFile(path.join(dir, file))).digest("hex");
    checksums.push(`${hash}  ${file}`);
  }
  await writeFile(path.join(dir, "SHA256SUMS"), `${checksums.join("\n")}\n`);
  return manifest;
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const config = JSON.parse(await readFile(new URL("../app/src-tauri/tauri.conf.json", import.meta.url), "utf8"));
  const channel = process.env.RELEASE_CHANNEL || "stable";
  const targets = process.env.RELEASE_TARGETS || undefined;
  await prepareRelease({
    dir: "dist",
    version: process.env.RELEASE_VERSION || config.version,
    tag: process.env.RELEASE_TAG || process.env.GITHUB_REF_NAME,
    repository: process.env.GITHUB_REPOSITORY,
    notes: process.env.RELEASE_NOTES,
    channel,
    targets,
  });
}
