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
    alias: {
      "@": path.resolve(appDir, "src"),
    },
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
