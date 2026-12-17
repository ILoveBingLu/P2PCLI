# AI 额度总览插件：给 AI Agent 的说明

改这个插件之前，先把仓库里的 [docs/plugins/AGENTS.md](../../docs/plugins/AGENTS.md) 从头读到尾（插件能做什么、必须怎么做，以它为准）。
这里只写这个插件自己的约定。

## 结构

```
src/quota/        纯函数，不碰开发包和 React，都有单元测试（*.test.ts）
  types.ts          快照的数据形状（字段名照 canary 分支的 Rust 结构，下划线写法）
  time.ts           时间解析
  passive.ts        Tier-0：解析 Claude / Gemini 快照文件、Codex 会话日志
  probe.ts          Tier-1：解析 agy usage --json、codex app-server 的输出，认 403 / 429 / 未登录
  guard.ts          Tier-1 护栏：授权、15 分钟冷却、429 退避、403 熔断；拼卡片
  commands.ts       exec 要跑的命令（macOS / Linux 用 /bin/sh，Windows 用 PowerShell）
  hook.ts           Claude statusLine 钩子：算要改什么
  safety.ts         凭据黑名单
  view.ts           展示用的文字、排序、颜色档
src/device-io.ts  碰设备的唯一入口：每个路径先过 safety.ts 的黑名单
src/collect.ts    读一台设备（Tier-0），拼上存着的探针结果
src/probe-run.ts  跑一次 Tier-1 探针
src/hook-install.ts  装 Claude 钩子（先算计划给用户看，确认后再写）
src/store.ts      storage 里的护栏状态
src/ui/           侧栏（SidebarView）和设备页（DeviceView）
src/dev-mock.ts   浏览器里开发用的假设备、假文件
```

## 红线

- 不读、不写任何登录凭据、Cookie、钥匙串、浏览器本地存储：新加的路径都走 `src/device-io.ts`，不要直接调开发包的 `fs` / `exec`。
- 不联网，不直接请求厂商接口；Tier-1 只跑官方 CLI，而且只在用户点按钮时跑，先过 `guard.ts` 的护栏，从不自动重试。
- `safety.test.ts` 会扫源码，出现 `fetch(`、`access_token` 这类字样就失败。

## 命令

不用单独装依赖，用仓库根目录的 node_modules：

```sh
npx vite plugins/agent-quota                 # 浏览器里开发；地址加 ?mount=deviceTab&device=mock-win 看设备页
npx tsc -p plugins/agent-quota/tsconfig.json # 类型检查
npx vite build plugins/agent-quota           # 构建到 dist/ui/
cd plugins/agent-quota && node scripts/pack.mjs   # 打成 io.p2pcli.agent-quota-<版本>.p2pplugin
node --test plugins/agent-quota/src/quota/*.test.ts   # 单元测试（项目规矩：只在另外两台电脑上跑）
```
