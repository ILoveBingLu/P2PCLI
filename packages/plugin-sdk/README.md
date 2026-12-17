# @p2pcli/plugin-sdk

P2PCLI 插件界面用的开发包：插件网页跑在 P2PCLI 的 iframe 里，通过它调用 P2PCLI 的接口（列设备、跑命令、读写文件、传文件、截屏、存数据、导出导入设备名单）。

> **还没有发布到 npm。** 现在只能在 P2PCLI 仓库里用（`packages/plugin-sdk`），不要 `npm install @p2pcli/plugin-sdk`。
> 每个调用的含义、权限和错误码以 [docs/plugins/AGENTS.md](../../docs/plugins/AGENTS.md) 为准。

## 引入

```ts
import { devices, exec, fs, files, screen, storage, ui, backup, isP2PError } from "@p2pcli/plugin-sdk";
import { mountPlugin, usePluginContext, useDevice } from "@p2pcli/plugin-sdk/react"; // 用 React 时
import { createMockHost } from "@p2pcli/plugin-sdk/mock"; // 开发时模拟主程序
import "@p2pcli/plugin-ui/styles.css"; // 界面样式（另一个包）
```

包里直接是 TypeScript 源码，要用 Vite 这类打包工具编译。

## 用 React 挂界面

```tsx
import { mountPlugin, useDevice, usePluginContext } from "@p2pcli/plugin-sdk/react";

function Sidebar() {
  const ctx = usePluginContext(); // 主题、语言、挂载位置；变了会重新渲染
  return <div>你好，{ctx.plugin.name}</div>;
}

function DeviceTab() {
  const device = useDevice(); // 挂在设备详情页时是那台设备
  return <div>{device?.name}</div>;
}

mountPlugin({ sidebar: Sidebar, deviceTab: DeviceTab });
```

`mountPlugin` 先连上 P2PCLI，再按 `context.mount` 渲染对应组件，默认渲染进 `#root`。

主题自动同步：深色时 `<html>` 带 `dark` 类，`lang` 跟着 P2PCLI 的语言，主程序的配色变量（`context.themeVars`，如 `--accent`）设在 `<html>` 上。用 `@p2pcli/plugin-ui` 的样式就和主程序一个颜色。

不用 React 时：`const ctx = await connect()`，再用 `onContextChange(cb)` 跟踪变化，`getContext()` 取当前值。

## 接口

`device` 参数一律填 `devices.list()` 返回的 `id`。每个调用要的权限都得写进 `plugin.json` 的 `permissions`。

```ts
const list = await devices.list();                                  // devices.read；第一项是本机
const r = await exec(id, "df -h", { timeoutSecs: 30, onStdout: (t) => console.log(t) }); // exec；r.stdout、r.stderr、r.code
const file = await fs.read(id, "~/notes.txt");                      // fs.read；file.text
const dir = await fs.list(id, "~");                                 // fs.read；dir.entries
await fs.write(id, "~/new.txt", "内容");                            // fs.write；整个覆盖
await fs.edit(id, "~/a.conf", "port = 80", "port = 8080");          // fs.write；旧文本要唯一，{ all: true } 全换
await files.send(id, ["/本机/路径/a.zip"], { onProgress: (t) => console.log(t.done, t.total) }); // transfer；带 to 要 fs.write
await files.pull(id, ["~/report.pdf"]);                             // transfer；结果 paths 是本机位置
const shot = await screen.capture(id, { maxWidth: 1280 });          // screenshot；shot.png 是 base64
await storage.set("prefs", { interval: 60 });                       // storage
const prefs = await storage.get<{ interval: number }>("prefs");     // 没存过是 null
await storage.delete("prefs");                                      // 删掉了是 true
const keys = await storage.keys();
ui.notify("备份完成", { title: "磁盘监控" });                       // notify
const snap = await backup.export();                                 // backup.export；设备名单、备注、中继（含中继口令，要加密保存）
const sum = await backup.import(snap);                              // backup.import；每次弹窗，只加不改，sum.trusted_added 等
```

- `exec` 的输出已经按 UTF-8 解好；`onStdout` / `onStderr` 每来一段调一次，结果里还有完整的 `stdout`、`stderr`。
- 取消：`exec`、`files.send`、`files.pull` 收 `signal`，取消后 Promise 以 `AbortError` 失败。
- 底层调用：`call({ method: "fs.read", device: id, path: "~/a.txt" }, { onEvent, signal })`，参数和结果是线上 JSON 的原样（字段是 `timeout_secs` 这种下划线写法）。

## 错误处理

调用失败会抛 `P2PError`，按 `code` 分情况处理，`message` 是可以直接显示的中文：

```ts
try {
  await exec(id, "uptime");
} catch (e) {
  if (isP2PError(e) && e.code === "denied") showTip("需要你在弹窗里同意才能运行");
  else if (isP2PError(e) && e.code === "unreachable") showTip("设备离线，稍后再试");
  else throw e;
}
```

`code` 有：`not_declared`、`denied`、`invalid_argument`、`no_such_device`、`unreachable`、`conflict`、`quota_exceeded`、`failed`。

## 不开 P2PCLI 开发界面

普通浏览器标签页里没有 P2PCLI，要先装一个模拟主程序（在 `mountPlugin` / `connect` 之前）：

```ts
import { createMockHost } from "@p2pcli/plugin-sdk/mock";
import manifest from "../plugin.json";

if (import.meta.env.DEV && window.parent === window) {
  createMockHost({
    permissions: manifest.permissions,            // 和真主程序一样，没声明的调用返回 not_declared
    context: { mount: "sidebar", theme: "dark" },
    handlers: {
      exec: (call, { emit }) => {
        emit({ event: "stdout", data: btoa("ok\n") });
        return { code: 0, signal: null, timed_out: false };
      },
    },
  });
}
```

- `devices.list` 返回假设备（用 `devices` 传自己的），`storage.*` 存在内存里。
- `backup.export` 返回一份按假设备拼的小快照；`backup.import` 只查 `format`、`version`，返回全是 0 的结果，不真的导入。
- 其他调用走 `handlers`；没写的一律以 `failed` 失败。
- 返回值的 `setContext({ theme: "light" })` 模拟切主题、换挂载位置；`notifications` 记着发过的通知。
