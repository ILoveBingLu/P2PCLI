import { defineConfig } from "vite";
import { existsSync, renameSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

const appDir = fileURLToPath(new URL(".", import.meta.url));
const outDir = path.resolve(appDir, "dist-rescue");

// 将 Vite 默认产出的 rescue.html 重命名为 index.html，方便 p2pcli-server `/rescue/` 与各类静态站直接托管。
function renameRescueHtmlPlugin() {
  return {
    name: "rename-rescue-html",
    closeBundle() {
      const from = path.join(outDir, "rescue.html");
      const to = path.join(outDir, "index.html");
      if (existsSync(from)) {
        renameSync(from, to);
      }
    },
  };
}

export default defineConfig({
  root: appDir,
  base: "./",
  plugins: [react(), tailwindcss(), renameRescueHtmlPlugin()],
  resolve: {
    alias: [
      { find: "@", replacement: path.resolve(appDir, "src") },
      // 组件库直接用源码，不走 npm 依赖
      { find: /^@p2pcli\/plugin-ui$/, replacement: path.resolve(appDir, "../packages/plugin-ui/src/index.ts") },
      { find: /^@p2pcli\/plugin-ui\/(.*)$/, replacement: path.resolve(appDir, "../packages/plugin-ui/src") + "/$1" },
    ],
  },
  clearScreen: false,
  build: {
    outDir,
    emptyOutDir: true,
    target: "es2022",
    rollupOptions: {
      input: path.resolve(appDir, "rescue.html"),
    },
  },
});
