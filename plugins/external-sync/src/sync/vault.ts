// 远端的 meta.json、设备文件，和本机存的加密 GitHub 令牌：怎么生成、怎么解开。

import type { Envelope, KdfParams } from "./crypto.ts";
import {
  DecryptError,
  FormatError,
  checkEnvelope,
  checkKdf,
  decryptText,
  deriveKey,
  encryptText,
  newKdfParams,
  parseEnvelope,
} from "./crypto.ts";
import { META_CHECK_AAD, deviceAad } from "./layout.ts";
import type { BackupSnapshot } from "./snapshot.ts";
import { snapshotProblem } from "./snapshot.ts";

// ── meta.json ─────────────────────────────────────────

/** 口令校验块里加密的固定文字：口令对了才解得开，不用等有设备文件就能发现口令输错 */
const CHECK_TEXT = "p2pcli-sync-check";

export interface SyncMeta {
  format: "p2pcli-sync";
  version: 1;
  kdf: KdfParams;
  check: Envelope;
  /** 毫秒 */
  created_at: number;
}

/** 远端还没有 meta.json 时，用这个口令新建一份 */
export async function createMeta(passphrase: string, iterations?: number): Promise<{ meta: SyncMeta; key: CryptoKey }> {
  const kdf = newKdfParams(iterations);
  const key = await deriveKey(passphrase, kdf);
  const check = await encryptText(key, CHECK_TEXT, META_CHECK_AAD);
  return { meta: { format: "p2pcli-sync", version: 1, kdf, check, created_at: Date.now() }, key };
}

export function parseMeta(text: string): SyncMeta {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    throw new FormatError("meta.json 不是合法的 JSON");
  }
  const m = value as Partial<SyncMeta> | null;
  if (!m || typeof m !== "object" || m.format !== "p2pcli-sync") throw new FormatError("meta.json 不是这个插件写的");
  if (m.version !== 1) throw new FormatError(`远端同步数据的版本是 ${String(m.version)}，这个插件只认 1，请升级插件`);
  return {
    format: "p2pcli-sync",
    version: 1,
    kdf: checkKdf(m.kdf),
    check: checkEnvelope(m.check),
    created_at: typeof m.created_at === "number" ? m.created_at : 0,
  };
}

export function serializeMeta(meta: SyncMeta): string {
  return `${JSON.stringify(meta, null, 2)}\n`;
}

/** 用口令解开 meta.json，拿到同步密钥。口令不对抛 DecryptError */
export async function openMeta(meta: SyncMeta, passphrase: string): Promise<CryptoKey> {
  const key = await deriveKey(passphrase, meta.kdf);
  const text = await decryptText(key, meta.check, META_CHECK_AAD);
  if (text !== CHECK_TEXT) throw new DecryptError();
  return key;
}

// ── 设备文件 ──────────────────────────────────────────

export async function sealSnapshot(key: CryptoKey, snapshot: BackupSnapshot): Promise<string> {
  const env = await encryptText(key, JSON.stringify(snapshot), deviceAad(snapshot.source.id));
  return `${JSON.stringify(env)}\n`;
}

/** 设备删了自己的备份但删不掉文件时（同步盘文件夹），写这个“墓碑”占位 */
export interface Tombstone {
  v: 1;
  deleted_at: number;
}

export function tombstoneText(at = Date.now()): string {
  return `${JSON.stringify({ v: 1, deleted_at: at } satisfies Tombstone)}\n`;
}

export function isTombstone(text: string): boolean {
  try {
    const v = JSON.parse(text) as Partial<Tombstone> | null;
    return !!v && typeof v === "object" && typeof v.deleted_at === "number" && !("ct" in v);
  } catch {
    return false;
  }
}

/**
 * 解开一台设备的文件。deviceId 是从文件名得到的 id，密文绑定了它，
 * 而且解出来的快照来源必须是同一台设备，否则当作被调换过。
 */
export async function openSnapshot(key: CryptoKey, deviceId: string, text: string): Promise<BackupSnapshot> {
  const env = parseEnvelope(text);
  const plain = await decryptText(key, env, deviceAad(deviceId));
  let value: unknown;
  try {
    value = JSON.parse(plain);
  } catch {
    throw new FormatError("解密出来的内容不是合法的 JSON");
  }
  const problem = snapshotProblem(value);
  if (problem) throw new FormatError(problem);
  const snapshot = value as BackupSnapshot;
  if (snapshot.source.id !== deviceId) throw new FormatError("文件名和里面记的设备对不上，可能被调换过");
  return snapshot;
}

// ── 本机存的机密（GitHub 令牌） ─────────────────────────

/** 存在插件 storage 里的加密机密：用同一个口令、但本机自己的盐衍生的密钥加密 */
export interface SealedSecret {
  v: 1;
  kdf: KdfParams;
  iv: string;
  ct: string;
}

const SECRET_AAD = "io.p2pcli.external-sync/secret/github-token";

export async function sealSecret(passphrase: string, secret: string, iterations?: number): Promise<SealedSecret> {
  const kdf = newKdfParams(iterations);
  const key = await deriveKey(passphrase, kdf);
  const env = await encryptText(key, secret, SECRET_AAD);
  return { v: 1, kdf, iv: env.iv, ct: env.ct };
}

/** 口令不对抛 DecryptError */
export async function openSecret(passphrase: string, sealed: SealedSecret): Promise<string> {
  if (!sealed || sealed.v !== 1) throw new FormatError("存的令牌格式不对，请在设置里重新填写");
  const key = await deriveKey(passphrase, checkKdf(sealed.kdf));
  return decryptText(key, { v: 1, iv: sealed.iv, ct: sealed.ct }, SECRET_AAD);
}
