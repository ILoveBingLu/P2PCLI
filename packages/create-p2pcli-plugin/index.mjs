#!/usr/bin/env node
// 新建一个 P2PCLI 插件项目：把 template/ 复制到目标目录，填好插件标识和名字。
// 用法：create-p2pcli-plugin <目录> [--id com.you.name] [--name 显示名] [--sdk <P2PCLI 仓库路径>]
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { checkId } from "./template/scripts/pack.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const templateDir = path.join(here, "template");
// 这些不复制：装的依赖、构建产物、打好的包
const SKIP = new Set(["node_modules", "dist", ".DS_Store"]);
// npm 发包会吃掉 .gitignore，所以模板里叫 _gitignore，复制时改回来
const RENAME = { _gitignore: ".gitignore" };

const USAGE = `用法：create-p2pcli-plugin <目录> [选项]

选项：
  --id <标识>     插件标识，如 com.you.disk-watch（默认 com.example.<目录名>）
  --name <名字>   显示给用户的名字（默认是目录名）
  --sdk <路径>    P2PCLI 仓库的路径；开发包还没发到 npm，用它直接引用仓库里的 packages/
  -h, --help      显示这段说明`;

function fail(message) {
  console.error(`出错了：${message}`);
  process.exit(1);
}

function parse() {
  try {
    return parseArgs({
      allowPositionals: true,
      options: {
        id: { type: "string" },
        name: { type: "string" },
        sdk: { type: "string" },
        help: { type: "boolean", short: "h" },
      },
    });
  } catch (e) {
    fail(`${e.message}\n\n${USAGE}`);
  }
}

/** 目录名换成标识里能用的一段：小写，别的字符换成 - */
function slug(name) {
  return name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^[^a-z]+|[^a-z0-9]+$/g, "");
}

/** 按文件类型转义后替换占位符 */
function fill(text, file, vars) {
  const escape = file.endsWith(".json")
    ? (v) => JSON.stringify(v).slice(1, -1)
    : file.endsWith(".html")
      ? (v) => v.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;")
      : (v) => v;
  return text.replaceAll("__PLUGIN_ID__", escape(vars.id)).replaceAll("__PLUGIN_NAME__", escape(vars.name));
}

/** 复制模板目录，返回写出的文件（相对路径） */
function copy(from, to, vars, written, rel = "") {
  mkdirSync(to, { recursive: true });
  for (const entry of readdirSync(from, { withFileTypes: true })) {
    if (SKIP.has(entry.name) || entry.name.endsWith(".p2pplugin")) continue;
    const src = path.join(from, entry.name);
    const name = RENAME[entry.name] ?? entry.name;
    const dest = path.join(to, name);
    const relName = rel ? `${rel}/${name}` : name;
    if (entry.isDirectory()) {
      copy(src, dest, vars, written, relName);
    } else if (entry.isFile()) {
      // AGENTS.md 原样复制，不动一个字节
      const data = readFileSync(src);
      writeFileSync(dest, entry.name === "AGENTS.md" ? data : fill(data.toString("utf8"), entry.name, vars));
      written.push(relName);
    }
  }
  return written;
}

function main() {
  const { values, positionals } = parse();
  if (values.help) {
    console.log(USAGE);
    return;
  }
  if (positionals.length !== 1) fail(`要给一个目录，而且只能给一个。\n\n${USAGE}`);

  const target = path.resolve(positionals[0]);
  const base = path.basename(target);
  if (existsSync(target)) {
    if (!statSync(target).isDirectory()) fail(`${target} 已经有了，而且不是目录`);
    if (readdirSync(target).length > 0) fail(`${target} 不是空目录，不会覆盖里面的东西。换一个目录，或者先清空它`);
  }

  const id = values.id?.trim() ?? `com.example.${slug(base)}`;
  const idError = checkId(id);
  if (idError) fail(`${idError}${values.id ? "" : "\n用 --id 指定一个，如 --id com.you.disk-watch"}`);

  const name = (values.name ?? base).trim();
  if (!name || [...name].length > 64 || /[\u0000-\u001f\u007f]/.test(name)) {
    fail("插件名字要有，最长 64 个字，不能有控制字符（用 --name 指定）");
  }

  let sdkDeps = null;
  if (values.sdk !== undefined) {
    const repo = path.resolve(values.sdk);
    for (const pkg of ["plugin-sdk", "plugin-ui"]) {
      if (!existsSync(path.join(repo, "packages", pkg, "package.json"))) {
        fail(`${repo} 里没有 packages/${pkg}/package.json，--sdk 要指向 P2PCLI 仓库的根目录`);
      }
    }
    // 写相对路径（相对生成的项目），换台电脑、提交到仓库都还能用；file: 后面一律用正斜杠，Windows 上 npm 也认
    const link = (pkg) => `file:${path.relative(target, path.join(repo, "packages", pkg)).split(path.sep).join("/")}`;
    sdkDeps = { "@p2pcli/plugin-sdk": link("plugin-sdk"), "@p2pcli/plugin-ui": link("plugin-ui") };
  }

  const files = copy(templateDir, target, { id, name }, []);

  if (sdkDeps) {
    const pkgPath = path.join(target, "package.json");
    const pkg = JSON.parse(readFileSync(pkgPath, "utf8"));
    Object.assign(pkg.dependencies, sdkDeps);
    writeFileSync(pkgPath, `${JSON.stringify(pkg, null, 2)}\n`);
  }

  const shown = path.relative(process.cwd(), target) || ".";
  console.log(`已经在 ${target} 建好插件项目（${files.length} 个文件）
  标识：${id}
  名字：${name}

接下来：
  cd ${shown}
  npm install
  npm run dev     # 在浏览器里预览，用模拟的主程序和两台假设备
  npm run pack    # 检查清单并打成 ${id}-0.1.0.p2pplugin

让 AI 帮你写：项目里的 AGENTS.md 是给 AI 的插件说明（Claude Code 经 CLAUDE.md 自动读入）。
现在插件包还装不进 P2PCLI，要等插件功能的阶段 1 做完。`);
  if (!sdkDeps) {
    console.log(`
注意：@p2pcli/plugin-sdk 和 @p2pcli/plugin-ui 还没发到 npm，npm install 会找不到它们。
先用 --sdk <P2PCLI 仓库路径> 重新生成，或者手动把 package.json 里这两个依赖改成 file:<仓库>/packages/plugin-sdk 和 file:<仓库>/packages/plugin-ui。`);
  }
}

main();
