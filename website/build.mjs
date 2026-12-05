// 构建官网：生成文档数据 → 打包前端 → 在 Node 里把首页预渲染成 HTML 塞进 dist/index.html。
// 仓库根目录跑 `pnpm run build:website`；部署：cd website && npx wrangler deploy（发 dist/）
import { execFileSync } from "node:child_process";
import { cpSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { build } from "vite";

const dir = path.dirname(fileURLToPath(import.meta.url));
const config = path.join(dir, "vite.config.ts");

execFileSync(process.execPath, [path.join(dir, "../scripts/build-website-docs.mjs")], { stdio: "inherit" });

await build({ configFile: config });
const ssrOut = path.join(dir, "dist-ssr");
await build({
  configFile: config,
  build: { ssr: path.join(dir, "src/entry-server.tsx"), outDir: ssrOut, emptyOutDir: true, rollupOptions: { input: path.join(dir, "src/entry-server.tsx") } },
});

const { renderHome } = await import(pathToFileURL(path.join(ssrOut, "entry-server.js")).href);
const indexPath = path.join(dir, "dist/index.html");
const html = readFileSync(indexPath, "utf8");
if (!html.includes("<!--app-->")) throw new Error("dist/index.html 里没有 <!--app--> 占位");
writeFileSync(indexPath, html.replace("<!--app-->", renderHome()));
rmSync(ssrOut, { recursive: true, force: true });

// 救火页面（浏览器救援）也放在官网：www.p2pcli.cn/rescue/。数据照样经牵线服务器转发，见 app/src/lib/rescueTransport.ts
const rescueConfig = path.join(dir, "../app/vite.rescue.config.ts");
await build({ configFile: rescueConfig });
cpSync(path.join(dir, "../app/dist-rescue"), path.join(dir, "dist/rescue"), { recursive: true });
console.log("官网构建好了：website/dist（含救火页面 dist/rescue）");
