// 插件项目模板：模板里的 AGENTS.md 要和 docs/plugins/AGENTS.md 一字不差（改了文档忘了同步，这里就红）；
// 模板的 plugin.json 要能解析，而且 src/ 里用到的调用，对应的权限都声明了。
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const template = path.join(root, "packages/create-p2pcli-plugin/template");

test("template AGENTS.md is a byte-identical copy of docs/plugins/AGENTS.md", () => {
  const doc = readFileSync(path.join(root, "docs/plugins/AGENTS.md"));
  const copy = readFileSync(path.join(template, "AGENTS.md"));
  assert.ok(doc.equals(copy), "模板里的 AGENTS.md 和 docs/plugins/AGENTS.md 不一样：把 docs/plugins/AGENTS.md 复制过去");
});

test("template CLAUDE.md pulls in AGENTS.md", () => {
  const text = readFileSync(path.join(template, "CLAUDE.md"), "utf8");
  assert.match(text, /^@AGENTS\.md$/m, "模板的 CLAUDE.md 要有一行 @AGENTS.md");
});

/** 代码里出现什么 → 要哪个权限 */
const NEEDS = [
  [/\bdevices\.list\b/, "devices.read"],
  [/\bstorage\./, "storage"],
  [/\bexec\(/, "exec"],
  [/\bfs\.(read|list)\b/, "fs.read"],
  [/\bfs\.(write|edit)\b/, "fs.write"],
  [/\bfiles\./, "transfer"],
  [/\bscreen\.capture\b/, "screenshot"],
];

function sources(dir) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) => {
    const full = path.join(dir, e.name);
    if (e.isDirectory()) return sources(full);
    return /\.(ts|tsx|js|jsx|mjs)$/.test(e.name) ? [full] : [];
  });
}

test("template plugin.json declares every permission its src/ uses", () => {
  const manifest = JSON.parse(readFileSync(path.join(template, "plugin.json"), "utf8"));
  assert.equal(manifest.apiVersion, 1);
  assert.ok(Array.isArray(manifest.permissions), "plugin.json 的 permissions 要是数组");
  assert.equal(manifest.ui?.entry, "ui/index.html");
  const files = sources(path.join(template, "src"));
  assert.ok(files.length > 0, "模板 src/ 里一个源文件都没有");
  const missing = [];
  for (const file of files) {
    const code = readFileSync(file, "utf8");
    for (const [pattern, perm] of NEEDS) {
      if (pattern.test(code) && !manifest.permissions.includes(perm)) {
        missing.push(`${path.relative(template, file)} 用了 ${pattern} → 要 ${perm}`);
      }
    }
  }
  assert.deepEqual(missing, [], `模板 plugin.json 少声明了权限：\n${missing.join("\n")}`);
});
