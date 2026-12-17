import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// Tauri 开发时固定端口
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: [
      { find: "@", replacement: fileURLToPath(new URL("./src", import.meta.url)) },
      // 组件库直接用源码，不走 npm 依赖
      { find: /^@p2pcli\/plugin-ui$/, replacement: fileURLToPath(new URL("../packages/plugin-ui/src/index.ts", import.meta.url)) },
      { find: /^@p2pcli\/plugin-ui\/(.*)$/, replacement: fileURLToPath(new URL("../packages/plugin-ui/src/", import.meta.url)) + "$1" },
      // 插件消息格式：主程序和插件开发包共用一份
      { find: /^@p2pcli\/plugin-sdk\/protocol$/, replacement: fileURLToPath(new URL("../packages/plugin-sdk/src/protocol.ts", import.meta.url)) },
    ],
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  build: { target: "es2022" },
});
