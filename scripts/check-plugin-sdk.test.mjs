// 前端开发包跟着接口走：crates/core/src/plugin_api/mod.rs 里每个调用、权限、错误码、事件和接口版本，
// packages/plugin-sdk/src/api-types.ts 都要一一对上（两边不能多也不能少）。改了一边没改另一边，这里就红。
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel) => readFileSync(path.join(root, rel), "utf8");
const contract = read("crates/core/src/plugin_api/mod.rs");
const types = read("packages/plugin-sdk/src/api-types.ts");
const protocol = read("packages/plugin-sdk/src/protocol.ts");

/** 取出 `pub enum 名字 { ... }` 的正文（同 check-plugin-docs.test.mjs） */
function enumBody(name) {
  const start = contract.indexOf(`pub enum ${name} {`);
  assert.ok(start >= 0, `mod.rs 里找不到 enum ${name}`);
  let depth = 0;
  for (let i = contract.indexOf("{", start); i < contract.length; i++) {
    if (contract[i] === "{") depth++;
    else if (contract[i] === "}" && --depth === 0) return contract.slice(start, i);
  }
  throw new Error(`enum ${name} 没有结尾`);
}

const renames = (body) => [...body.matchAll(/#\[serde\(rename = "([^"]+)"\)\]/g)].map((m) => m[1]);
const snake = (s) => s.replace(/[A-Z]/g, (c, i) => (i ? "_" : "") + c.toLowerCase());
/** 枚举的变体名（只认行首四个空格缩进的那一层） */
const variants = (body) => [...body.matchAll(/^ {4}([A-Z][A-Za-z]*)\b/gm)].map((m) => m[1]);

/** 取出 api-types.ts 里 `export type 名字 =` 到下一个空行的那一段 */
function tsType(name) {
  const start = types.indexOf(`export type ${name} =`);
  assert.ok(start >= 0, `api-types.ts 里找不到 type ${name}`);
  const end = types.indexOf("\n\n", start);
  return types.slice(start, end < 0 ? undefined : end);
}

/** 取出 `export interface 名字 { ... }` 的正文 */
function tsInterface(name) {
  const start = types.indexOf(`export interface ${name} {`);
  assert.ok(start >= 0, `api-types.ts 里找不到 interface ${name}`);
  return types.slice(start, types.indexOf("\n}", start));
}

const literals = (text, re) => [...text.matchAll(re)].map((m) => m[1]);
const sorted = (xs) => [...new Set(xs)].sort();

function same(kind, rust, ts) {
  assert.ok(rust.length > 0, `mod.rs 的${kind}一个都没解析出来，检查脚本要跟着改`);
  assert.ok(ts.length > 0, `api-types.ts 的${kind}一个都没解析出来，检查脚本要跟着改`);
  const missing = rust.filter((n) => !ts.includes(n));
  const extra = ts.filter((n) => !rust.includes(n));
  assert.deepEqual(missing, [], `api-types.ts 少了这些${kind}：${missing.join("、")}`);
  assert.deepEqual(extra, [], `api-types.ts 多了这些${kind}（mod.rs 里没有）：${extra.join("、")}`);
}

test("every call method matches", () => {
  const rust = sorted(renames(enumBody("Call")));
  same("调用", rust, sorted(literals(tsType("Call"), /method: "([^"]+)"/g)));
  // 每个调用都要有结果类型
  same("结果类型", rust, sorted(literals(tsInterface("Results"), /^ {2}"?([a-z.]+)"?:/gm)));
});

test("every permission matches", () => {
  const body = tsType("Permission");
  same("权限", sorted(renames(enumBody("Permission"))), sorted(literals(body, /\| "([^"]+)"/g)));
  assert.ok(enumBody("Permission").includes("Network("), "mod.rs 没有 network 权限了，api-types.ts 要跟着删");
  assert.ok(body.includes("`network:${string}`"), "api-types.ts 少了 network:<域名> 权限");
});

test("every error code matches", () => {
  same("错误码", sorted(variants(enumBody("ErrorCode")).map(snake)), sorted(literals(tsType("ErrorCode"), /"([a-z_]+)"/g)));
});

test("every event matches", () => {
  same("事件", sorted(variants(enumBody("Event")).map(snake)), sorted(literals(tsType("Event"), /event: "([^"]+)"/g)));
});

test("the api version matches", () => {
  const version = contract.match(/pub const API_VERSION: u32 = (\d+);/)?.[1];
  assert.ok(version, "mod.rs 里找不到 API_VERSION");
  assert.equal(protocol.match(/export const API_VERSION = (\d+);/)?.[1], version, "protocol.ts 的 API_VERSION 和 mod.rs 不一样");
});
