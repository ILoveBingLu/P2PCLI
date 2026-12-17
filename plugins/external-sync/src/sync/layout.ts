// 远端的文件布局。每台设备只写自己那一份，互相不会写冲突。
//
// GitHub 仓库里：
//   p2pcli-sync/v1/meta.json            格式版本、KDF 盐和参数、口令校验块（没有机密）
//   p2pcli-sync/v1/<设备 id>.json.enc    那台设备的加密快照
//
// 同步盘文件夹里（插件的 fs.write 不会建子文件夹，所以平铺在用户选的文件夹里，用前缀区分）：
//   <文件夹>/p2pcli-sync-v1.meta.json
//   <文件夹>/p2pcli-sync-v1.<设备 id>.json.enc

import { fromBase64, fromUtf8, toBase64, utf8 } from "./bytes.ts";

export const GITHUB_ROOT = "p2pcli-sync/v1";
export const FOLDER_PREFIX = "p2pcli-sync-v1.";
export const META_NAME = "meta.json";
export const DEVICE_SUFFIX = ".json.enc";

/** 加密时的附加认证数据：把密文绑在“哪台设备的文件”上 */
export function deviceAad(deviceId: string): string {
  return `p2pcli-sync/v1/device/${deviceId}`;
}
/** meta.json 里口令校验块的附加认证数据 */
export const META_CHECK_AAD = "p2pcli-sync/v1/meta-check";

/** 设备 id 能直接当文件名的样子（P2PCLI 的设备 id 是 64 位十六进制公钥） */
const SAFE_ID = /^[A-Za-z0-9_-]{1,128}$/;

/** 设备 id → 文件名里的那一段。万一 id 里有不能进文件名的字符，用 ~ 开头的 base64url 编码 */
export function encodeDeviceId(id: string): string {
  if (SAFE_ID.test(id)) return id;
  return `~${toBase64(utf8(id)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "")}`;
}

export function decodeDeviceId(part: string): string | null {
  if (SAFE_ID.test(part)) return part;
  if (!part.startsWith("~")) return null;
  try {
    const b64 = part.slice(1).replace(/-/g, "+").replace(/_/g, "/");
    return fromUtf8(fromBase64(b64 + "=".repeat((4 - (b64.length % 4)) % 4)));
  } catch {
    return null;
  }
}

/** 设备文件的文件名（不带目录） */
export function deviceFileName(id: string): string {
  return `${encodeDeviceId(id)}${DEVICE_SUFFIX}`;
}

/** 文件名 → 设备 id；不是设备文件返回 null */
export function deviceIdFromFileName(name: string): string | null {
  if (!name.endsWith(DEVICE_SUFFIX)) return null;
  return decodeDeviceId(name.slice(0, -DEVICE_SUFFIX.length));
}

// ── GitHub ─────────────────────────────────────────────

export const githubMetaPath = (): string => `${GITHUB_ROOT}/${META_NAME}`;
export const githubDevicePath = (id: string): string => `${GITHUB_ROOT}/${deviceFileName(id)}`;

// ── 同步盘文件夹 ───────────────────────────────────────

/** 文件夹路径用哪种分隔符：只出现反斜杠就当 Windows 路径 */
export function pathSeparator(folder: string): "/" | "\\" {
  return folder.includes("\\") && !folder.includes("/") ? "\\" : "/";
}

/** 去掉末尾多余的分隔符（根目录本身保留） */
export function trimFolder(folder: string): string {
  const f = folder.trim();
  const trimmed = f.replace(/[\\/]+$/, "");
  if (trimmed === "" || /^[A-Za-z]:$/.test(trimmed)) return f; // "/"、"C:\" 这类保持原样
  return trimmed;
}

export function folderFile(folder: string, name: string): string {
  const base = trimFolder(folder);
  const sep = pathSeparator(base);
  return base.endsWith(sep) ? `${base}${name}` : `${base}${sep}${name}`;
}

export const folderMetaName = (): string => `${FOLDER_PREFIX}${META_NAME}`;
export const folderDeviceName = (id: string): string => `${FOLDER_PREFIX}${deviceFileName(id)}`;

/** 同步盘文件夹里的文件名 → 设备 id；不是设备文件返回 null */
export function deviceIdFromFolderName(name: string): string | null {
  if (!name.startsWith(FOLDER_PREFIX)) return null;
  return deviceIdFromFileName(name.slice(FOLDER_PREFIX.length));
}
