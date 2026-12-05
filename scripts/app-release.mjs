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

export function desktopTargets(profile = "desktop") {
  if (profile === "fast") return [...FAST_DESKTOP_TARGETS];
  if (profile === "desktop") return [...ALL_DESKTOP_TARGETS];
  throw new Error(`Unknown desktop build profile: ${profile}`);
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
    if (!/^\d+\.\d+\.\d+-canary\.\d+$/.test(version) || tag !== `canary-v${version}`) {
      throw new Error("Canary release tag must match canary-v<major>.<minor>.<patch>-canary.<n>");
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
