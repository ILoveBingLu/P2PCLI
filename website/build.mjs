// 构建官网：生成文档数据 → 打包前端 → 在 Node 里把首页预渲染成 HTML 塞进 dist/index.html。
// 仓库根目录跑 `pnpm run build:website`；部署：cd website && vercel deploy --prod（只传 dist/，配置在 vercel.json）
import { execFileSync } from "node:child_process";
import { cpSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { build } from "vite";

const dir = path.dirname(fileURLToPath(import.meta.url));
const config = path.join(dir, "vite.config.ts");

execFileSync(process.execPath, [path.join(dir, "../scripts/build-website-docs.mjs")], { stdio: "inherit" });
execFileSync(process.execPath, [path.join(dir, "../scripts/build-website-changelog.mjs")], { stdio: "inherit" });

await build({ configFile: config });
const ssrOut = path.join(dir, "dist-ssr");
await build({
  configFile: config,
  build: { ssr: path.join(dir, "src/entry-server.tsx"), outDir: ssrOut, emptyOutDir: true, rollupOptions: { input: path.join(dir, "src/entry-server.tsx") } },
});

const { renderHome, renderChangelog } = await import(pathToFileURL(path.join(ssrOut, "entry-server.js")).href);
const indexPath = path.join(dir, "dist/index.html");
const html = readFileSync(indexPath, "utf8");
if (!html.includes("<!--app-->")) throw new Error("dist/index.html 里没有 <!--app--> 占位");
// 替换内容用函数给：直接给字符串的话，内容里的 $&、$' 会被当成特殊写法（更新说明里有 $env: 这种）
writeFileSync(indexPath, html.replace("<!--app-->", () => renderHome()));

// 更新日志页：数据直接塞进页面（浏览器接管时要和预渲染一样），再预渲染
const changelogPath = path.join(dir, "dist/changelog.html");
const changelogData = JSON.parse(readFileSync(path.join(dir, "public/changelog-data.json"), "utf8"));
const changelogHtml = readFileSync(changelogPath, "utf8");
if (!changelogHtml.includes("<!--app-->") || !changelogHtml.includes("<!--data-->")) throw new Error("dist/changelog.html 里没有占位");
const dataTag = `<script type="application/json" id="changelog-data">${JSON.stringify(changelogData).replace(/</g, "\\u003c")}</script>`;
writeFileSync(changelogPath, changelogHtml.replace("<!--data-->", () => dataTag).replace("<!--app-->", () => renderChangelog(changelogData)));
rmSync(ssrOut, { recursive: true, force: true });

// 救火页面（浏览器救援）也放在官网：www.p2pcli.cn/rescue/。数据照样经牵线服务器转发，见 app/src/lib/rescueTransport.ts
const rescueConfig = path.join(dir, "../app/vite.rescue.config.ts");
await build({ configFile: rescueConfig });
cpSync(path.join(dir, "../app/dist-rescue"), path.join(dir, "dist/rescue"), { recursive: true });
console.log("官网构建好了：website/dist（含救火页面 dist/rescue）");
