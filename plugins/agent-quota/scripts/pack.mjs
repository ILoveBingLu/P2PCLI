// 打包成 <id>-<version>.p2pplugin：直接用模板里的打包脚本（校验规则和 P2PCLI 一致），仓库里只留一份，不会改着改着对不上。
// 用法：npm run pack（会先 vite build）；或者在插件目录里 node scripts/pack.mjs
import { statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { pack } from "../../../packages/create-p2pcli-plugin/template/scripts/pack.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
try {
  const { out, count } = pack(root);
  const kb = (statSync(out).size / 1024).toFixed(1);
  console.log(`打好了：${path.relative(process.cwd(), out) || out}（${count} 个文件，${kb} KB）`);
} catch (e) {
  console.error(`打包失败：${e.message}`);
  process.exit(1);
}
