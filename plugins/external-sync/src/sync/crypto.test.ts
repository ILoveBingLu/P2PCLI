// 运行：node --test src/sync/*.test.ts（Node 22.18+ 直接跑 .ts）
import assert from "node:assert/strict";
import test from "node:test";
import { fromBase64 } from "./bytes.ts";
import { DecryptError, FormatError, IV_BYTES, KDF_ITERATIONS, checkKdf, decryptText, deriveKey, encryptText, newKdfParams, parseEnvelope } from "./crypto.ts";
import { createMeta, openMeta, openSecret, parseMeta, sealSecret, serializeMeta } from "./vault.ts";

const kdf = newKdfParams();
const keyP = deriveKey("正确的口令 correct horse", kdf);

test("加密再解密得到原文", async () => {
  const key = await keyP;
  const env = await encryptText(key, "你好，P2PCLI 🙂", "aad-1");
  assert.equal(env.v, 1);
  assert.equal(fromBase64(env.iv).length, IV_BYTES);
  assert.equal(await decryptText(key, env, "aad-1"), "你好，P2PCLI 🙂");
});

test("每次加密的 iv 都不一样", async () => {
  const key = await keyP;
  const a = await encryptText(key, "same", "x");
  const b = await encryptText(key, "same", "x");
  assert.notEqual(a.iv, b.iv);
  assert.notEqual(a.ct, b.ct);
});

test("口令不对解不开，抛 DecryptError", async () => {
  const env = await encryptText(await keyP, "secret", "aad");
  const wrong = await deriveKey("错误的口令 wrong horse", kdf);
  await assert.rejects(decryptText(wrong, env, "aad"), DecryptError);
});

test("附加数据对不上（文件被换到别的设备名下）解不开", async () => {
  const key = await keyP;
  const env = await encryptText(key, "secret", "device-A");
  await assert.rejects(decryptText(key, env, "device-B"), DecryptError);
});

test("密文被改一个字节就解不开", async () => {
  const key = await keyP;
  const env = await encryptText(key, "secret", "aad");
  const ct = fromBase64(env.ct);
  ct[0] ^= 1;
  await assert.rejects(decryptText(key, { ...env, ct: btoa(String.fromCharCode(...ct)) }, "aad"), DecryptError);
});

test("口令先做 NFC 规范化：组合字符和预组字符是同一个口令", async () => {
  const composed = await deriveKey("caf\u00e9-12345", kdf);
  const decomposed = await deriveKey("cafe\u0301-12345", kdf);
  const env = await encryptText(composed, "x", "a");
  assert.equal(await decryptText(decomposed, env, "a"), "x");
});

test("KDF 参数：迭代次数太低、盐长度不对都拒绝", () => {
  assert.equal(kdf.iterations, KDF_ITERATIONS);
  assert.ok(KDF_ITERATIONS >= 600_000);
  assert.throws(() => checkKdf({ ...kdf, iterations: 1000 }), FormatError);
  assert.throws(() => checkKdf({ ...kdf, salt: btoa("short") }), FormatError);
  assert.throws(() => checkKdf({ ...kdf, alg: "argon2id" }), FormatError);
});

test("parseEnvelope 认格式和版本", () => {
  assert.throws(() => parseEnvelope("not json"), FormatError);
  assert.throws(() => parseEnvelope(JSON.stringify({ v: 2, iv: "", ct: "" })), /版本/);
  assert.deepEqual(parseEnvelope(JSON.stringify({ v: 1, iv: "a", ct: "b" })), { v: 1, iv: "a", ct: "b" });
});

test("meta.json：新建后用同一口令能打开，换口令打不开，内容里没有口令", async () => {
  const { meta } = await createMeta("meta-pass-123");
  const text = serializeMeta(meta);
  assert.doesNotMatch(text, /meta-pass-123/);
  const parsed = parseMeta(text);
  await openMeta(parsed, "meta-pass-123");
  await assert.rejects(openMeta(parsed, "meta-pass-124"), DecryptError);
});

test("GitHub 令牌加密存放：口令对能取回，口令错抛 DecryptError，存的东西里没有明文令牌", async () => {
  const sealed = await sealSecret("token-pass-123", "github_pat_ABCDEF");
  assert.doesNotMatch(JSON.stringify(sealed), /github_pat_ABCDEF/);
  assert.equal(await openSecret("token-pass-123", sealed), "github_pat_ABCDEF");
  await assert.rejects(openSecret("token-pass-999", sealed), DecryptError);
});
