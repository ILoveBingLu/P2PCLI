import "@p2pcli/plugin-ui/styles.css";
import { mountPlugin } from "@p2pcli/plugin-sdk/react";
import { SidebarView } from "./ui/App";

async function main() {
  // 开发时直接在浏览器里打开（外面没有 P2PCLI）：装一个模拟主程序，带假设备、一个内存里的假同步盘文件夹和假快照。
  // 正式构建时这段整个不打进去。
  if (import.meta.env.DEV && window.parent === window) {
    const { installDevHost } = await import("./devHost");
    await installDevHost();
  }
  mountPlugin({ sidebar: SidebarView });
}

void main();
