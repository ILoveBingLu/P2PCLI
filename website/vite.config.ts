// 官网（www.p2pcli.cn）：React + HeroUI + Tailwind，和软件、救火页面用同一套前端组件。
// 两个页面：首页 index.html、文档 docs.html。构建：仓库根目录 `pnpm run build:website`（见 website/build.mjs），
// 产物在 website/dist，Cloudflare 从那里发。
import { defineConfig } from "vite";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { readFileSync } from "node:fs";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const dir = fileURLToPath(new URL(".", import.meta.url));
// 官网上写的版本号跟着软件走：GitHub 拿不到最新版时用它
const version: string = JSON.parse(readFileSync(path.join(dir, "../package.json"), "utf8")).version;

export default defineConfig({
  root: dir,
  base: "/",
  plugins: [
    react(),
    tailwindcss(),
    {
      name: "p2pcli-version",
      transformIndexHtml: (html) => html.replaceAll("%P2PCLI_VERSION%", version),
    },
  ],
  define: {
    __P2PCLI_VERSION__: JSON.stringify(version),
  },
  clearScreen: false,
  build: {
    outDir: path.join(dir, "dist"),
    emptyOutDir: true,
    target: "es2022",
    rollupOptions: {
      input: {
        index: path.join(dir, "index.html"),
        docs: path.join(dir, "docs.html"),
      },
    },
  },
  ssr: {
    // 预渲染时把组件库一起打进去，Node 直接跑
    noExternal: ["@heroui/react", /^@react-aria\//, /^@react-stately\//, "react-aria", "react-aria-components", "react-stately"],
  },
});
