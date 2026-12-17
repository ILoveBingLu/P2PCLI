import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// 仓库里的插件不单独装依赖：react、vite 这些从仓库根目录的 node_modules 取，
// 开发包和组件库直接用 packages/ 下的源码
const pkg = (p: string) => fileURLToPath(new URL(`../../packages/${p}`, import.meta.url));

// 构建结果放在 dist/ui/，打包时整个 dist/ 进插件包，入口是 ui/index.html（见 plugin.json）
export default defineConfig({
  root: fileURLToPath(new URL(".", import.meta.url)),
  // 用相对路径：P2PCLI 从自己的地址加载插件，不在网站根目录
  base: "./",
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: [
      { find: /^@p2pcli\/plugin-sdk$/, replacement: pkg("plugin-sdk/src/index.ts") },
      { find: /^@p2pcli\/plugin-sdk\/react$/, replacement: pkg("plugin-sdk/src/react.tsx") },
      { find: /^@p2pcli\/plugin-sdk\/mock$/, replacement: pkg("plugin-sdk/src/mock.ts") },
      { find: /^@p2pcli\/plugin-ui$/, replacement: pkg("plugin-ui/src/index.ts") },
      { find: /^@p2pcli\/plugin-ui\/styles\.css$/, replacement: pkg("plugin-ui/src/styles.css") },
    ],
    dedupe: ["react", "react-dom", "@heroui/react"],
  },
  build: {
    outDir: "dist/ui",
    emptyOutDir: true,
    target: "es2022",
  },
});
