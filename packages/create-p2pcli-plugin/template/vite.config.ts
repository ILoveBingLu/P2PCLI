import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// 构建结果放在 dist/ui/，打包时整个 dist/ 进插件包，入口是 ui/index.html（见 plugin.json）
export default defineConfig({
  // 用相对路径：P2PCLI 从自己的地址加载插件，不在网站根目录
  base: "./",
  plugins: [react(), tailwindcss()],
  // 开发包用 file: 链到本地仓库时，防止打进两份 React
  resolve: { dedupe: ["react", "react-dom", "@heroui/react"] },
  build: {
    outDir: "dist/ui",
    emptyOutDir: true,
    target: "es2022",
  },
});
