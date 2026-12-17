// 插件文档跟着接口走：crates/core/src/plugin_api/mod.rs 里每个调用、权限、错误码、事件和接口版本，
// 都要写进 docs/plugins/AGENTS.md（给 AI 看的）和 docs/plugins/api.md（完整参考）。改了接口没改文档，这里就红。
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel) => readFileSync(path.join(root, rel), "utf8");
const contract = read("crates/core/src/plugin_api/mod.rs");
const docs = { "docs/plugins/AGENTS.md": read("docs/plugins/AGENTS.md"), "docs/plugins/api.md": read("docs/plugins/api.md") };

/** 取出 `pub enum 名字 { ... }` 的正文 */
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

function mustMention(kind, names) {
  assert.ok(names.length > 0, `${kind} 一个都没解析出来，检查脚本要跟着改`);
  for (const [file, text] of Object.entries(docs)) {
    const missing = names.filter((n) => !text.includes(`\`${n}\``) && !text.includes(`"${n}"`));
    assert.deepEqual(missing, [], `${file} 没写到这些${kind}：${missing.join("、")}`);
  }
}

test("every plugin call is documented", () => mustMention("调用", renames(enumBody("Call"))));

test("every permission is documented", () => {
  mustMention("权限", renames(enumBody("Permission")));
  for (const [file, text] of Object.entries(docs)) assert.ok(text.includes("network:"), `${file} 没写 network: 权限`);
});

test("every error code is documented", () => mustMention("错误码", variants(enumBody("ErrorCode")).map(snake)));

test("every event is documented", () => mustMention("事件", variants(enumBody("Event")).map(snake)));

test("the documented api version matches the code", () => {
  const version = contract.match(/pub const API_VERSION: u32 = (\d+);/)?.[1];
  assert.ok(version, "mod.rs 里找不到 API_VERSION");
  for (const [file, text] of Object.entries(docs)) {
    assert.ok(text.includes(`apiVersion: ${version}`) || text.includes(`"apiVersion": ${version}`), `${file} 写的接口版本不是 ${version}`);
  }
});
