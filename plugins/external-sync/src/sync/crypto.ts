// 端到端加密：口令 → PBKDF2-SHA256 → AES-256-GCM。全用浏览器自带的 WebCrypto，不带第三方库。
// 原来内置版用 Argon2id + XChaCha20-Poly1305；WebCrypto 没有这两个，换成它有的、业界常用的组合，
// 迭代次数按 OWASP 对 PBKDF2-SHA256 的建议取 60 万次。

import { fromBase64, fromUtf8, randomBytes, toBase64, utf8 } from "./bytes.ts";

export const KDF_ALG = "PBKDF2-SHA256";
/** 新建时用的迭代次数 */
export const KDF_ITERATIONS = 600_000;
/** 读到的参数低于这个就拒绝：防止有人改了 meta.json 把强度降下来 */
export const KDF_MIN_ITERATIONS = 600_000;
/** 迭代次数上限，防止被改成一个能把界面卡死的数 */
export const KDF_MAX_ITERATIONS = 10_000_000;
export const SALT_BYTES = 16;
export const IV_BYTES = 12;

/** 密钥衍生参数，明文存放（不是机密） */
export interface KdfParams {
  alg: typeof KDF_ALG;
  iterations: number;
  /** base64，16 字节 */
  salt: string;
}

/** 一份密文：v 是格式版本，iv 是 12 字节随机数，ct 是密文加 16 字节校验标签，都是 base64 */
export interface Envelope {
  v: 1;
  iv: string;
  ct: string;
}

/** 解不开：口令不对，或者文件被改过、被换过 */
export class DecryptError extends Error {
  constructor(message = "解不开：口令不对，或者文件被改动过") {
    super(message);
    this.name = "DecryptError";
  }
}

/** 文件格式不对（不是这个插件写的，或者版本太新） */
export class FormatError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "FormatError";
  }
}

export function newKdfParams(iterations = KDF_ITERATIONS): KdfParams {
  return { alg: KDF_ALG, iterations, salt: toBase64(randomBytes(SALT_BYTES)) };
}

/** 检查读到的 KDF 参数，不合格抛 FormatError */
export function checkKdf(kdf: unknown): KdfParams {
  const k = kdf as Partial<KdfParams> | null;
  if (!k || typeof k !== "object" || k.alg !== KDF_ALG) throw new FormatError("不认识的密钥衍生算法");
  if (typeof k.iterations !== "number" || !Number.isInteger(k.iterations)) throw new FormatError("密钥衍生参数不完整");
  if (k.iterations < KDF_MIN_ITERATIONS) {
    throw new FormatError(`密钥衍生的迭代次数太低（${k.iterations}），可能被人改过，已拒绝`);
  }
  if (k.iterations > KDF_MAX_ITERATIONS) throw new FormatError(`密钥衍生的迭代次数太高（${k.iterations}），已拒绝`);
  let salt: Uint8Array;
  try {
    salt = fromBase64(String(k.salt ?? ""));
  } catch {
    throw new FormatError("密钥衍生的盐不是合法的 base64");
  }
  if (salt.length !== SALT_BYTES) throw new FormatError("密钥衍生的盐长度不对");
  return { alg: KDF_ALG, iterations: k.iterations, salt: String(k.salt) };
}

/**
 * 口令 → AES-256-GCM 密钥。密钥不可导出，只留在内存里。
 * 口令先做 NFC 规范化：同一个口令在不同系统的输入法下可能是不同的 Unicode 写法。
 */
export async function deriveKey(passphrase: string, kdf: KdfParams): Promise<CryptoKey> {
  const params = checkKdf(kdf);
  const base = await crypto.subtle.importKey("raw", utf8(passphrase.normalize("NFC")), "PBKDF2", false, ["deriveKey"]);
  return crypto.subtle.deriveKey(
    { name: "PBKDF2", hash: "SHA-256", salt: fromBase64(params.salt), iterations: params.iterations },
    base,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt", "decrypt"],
  );
}

/**
 * 加密一段文字。aad 是附加认证数据（不加密但参与校验），用来把密文绑在它该在的位置上：
 * 把 A 设备的文件改名成 B 设备的，解密会失败。
 */
export async function encryptText(key: CryptoKey, plaintext: string, aad: string): Promise<Envelope> {
  const iv = randomBytes(IV_BYTES);
  const ct = await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: utf8(aad) }, key, utf8(plaintext));
  return { v: 1, iv: toBase64(iv), ct: toBase64(new Uint8Array(ct)) };
}

/** 解密；口令不对、aad 对不上、密文被改都抛 DecryptError */
export async function decryptText(key: CryptoKey, env: Envelope, aad: string): Promise<string> {
  let iv: Uint8Array<ArrayBuffer>;
  let ct: Uint8Array<ArrayBuffer>;
  try {
    iv = fromBase64(env.iv);
    ct = fromBase64(env.ct);
  } catch {
    throw new FormatError("密文不是合法的 base64");
  }
  if (iv.length !== IV_BYTES) throw new FormatError("密文的 iv 长度不对");
  let plain: ArrayBuffer;
  try {
    plain = await crypto.subtle.decrypt({ name: "AES-GCM", iv, additionalData: utf8(aad) }, key, ct);
  } catch {
    throw new DecryptError();
  }
  try {
    return fromUtf8(new Uint8Array(plain));
  } catch {
    throw new FormatError("解密出来的内容不是文字");
  }
}

/** 检查一个对象是不是 Envelope，不是抛 FormatError */
export function checkEnvelope(value: unknown): Envelope {
  const e = value as Partial<Envelope> | null;
  if (!e || typeof e !== "object") throw new FormatError("不是加密文件");
  if (e.v !== 1) throw new FormatError(`加密文件的版本是 ${String(e.v)}，这个插件只认 1，请升级插件`);
  if (typeof e.iv !== "string" || typeof e.ct !== "string") throw new FormatError("加密文件缺少 iv 或 ct");
  return { v: 1, iv: e.iv, ct: e.ct };
}

/** 文件文字 → Envelope */
export function parseEnvelope(text: string): Envelope {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    throw new FormatError("加密文件不是合法的 JSON");
  }
  return checkEnvelope(value);
}
