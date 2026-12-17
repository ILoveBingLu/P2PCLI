import "@p2pcli/plugin-ui/styles.css";
import { mountPlugin } from "@p2pcli/plugin-sdk/react";
import { DeviceView } from "./ui/DeviceView.tsx";
import { SidebarView } from "./ui/SidebarView.tsx";

async function main() {
  // 开发时直接在浏览器里打开（外面没有 P2PCLI）：装模拟主程序，带几台假设备和假文件。
  // 地址后面加 ?mount=deviceTab&device=mock-win 看设备页。正式构建时这段整个不打进去。
  if (import.meta.env.DEV && window.parent === window) {
    const { installDevMock } = await import("./dev-mock.ts");
    const { default: manifest } = await import("../plugin.json");
    installDevMock(manifest);
  }
  mountPlugin({ sidebar: SidebarView, deviceTab: DeviceView });
}

void main();
