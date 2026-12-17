import "@p2pcli/plugin-ui/styles.css";
import { mountPlugin } from "@p2pcli/plugin-sdk/react";
import { DeviceView } from "./DeviceView";
import { SidebarView } from "./SidebarView";

async function main() {
  // 开发时直接在浏览器里打开（外面没有 P2PCLI）：先装一个模拟主程序，带两台假设备。
  // 地址后面加 ?mount=deviceTab 看设备页的样子。正式构建时这段整个不打进去。
  if (import.meta.env.DEV && window.parent === window) {
    const { createMockHost } = await import("@p2pcli/plugin-sdk/mock");
    const { default: manifest } = await import("../plugin.json");
    const mount = new URLSearchParams(location.search).get("mount") === "deviceTab" ? "deviceTab" : "sidebar";
    createMockHost({
      permissions: manifest.permissions,
      context: { mount, plugin: { id: manifest.id, name: manifest.name, version: manifest.version } },
      devices: [
        { id: "mock-local", name: "这台电脑", platform: "macos", status: "online", local: true },
        { id: "mock-win", name: "家里的 Windows", platform: "windows", status: "offline", code: "123456789", local: false },
      ],
    });
  }
  mountPlugin({ sidebar: SidebarView, deviceTab: DeviceView });
}

void main();
