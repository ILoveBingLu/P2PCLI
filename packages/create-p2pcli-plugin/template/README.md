# __PLUGIN_NAME__

P2PCLI 插件，标识 `__PLUGIN_ID__`。

> 让 AI 帮你改这个插件？它会先读 [AGENTS.md](AGENTS.md)（Claude Code 经 `CLAUDE.md` 自动读入），里面是插件能做什么、必须怎么做的全部规则。

## 命令

```sh
npm install
npm run dev     # 在浏览器里预览，用模拟的主程序和两台假设备；地址后加 ?mount=deviceTab 看设备页
npm run check   # 类型检查
npm run build   # 构建到 dist/ui/
npm run pack    # 构建并打成 __PLUGIN_ID__-<版本>.p2pplugin
```

用 pnpm 时打包要写 `pnpm run pack`（`pnpm pack` 是 pnpm 自己的命令）。

## 目录

```
plugin.json        清单：标识、名字、版本、权限、界面入口和挂载位置
index.html         界面入口，构建后是插件包里的 ui/index.html
src/main.tsx       按挂载位置渲染：侧栏 → SidebarView，设备详情页 → DeviceView
src/SidebarView.tsx  侧栏：列出设备和在线状态，记住上次打开的时间
src/DeviceView.tsx   设备详情页的标签：显示当前设备
src/errors.ts      把调用失败换成给用户看的话
scripts/pack.mjs   检查清单并打包
AGENTS.md          给 AI 的插件说明
```

代码里用到新的调用，要把对应权限加进 `plugin.json` 的 `permissions`，否则调用会直接失败（`not_declared`）。权限和调用的对应关系见 AGENTS.md 第 4、5 节。

## 打包和安装

`npm run pack` 先检查 `plugin.json`（标识、接口版本、权限名、入口文件、挂载位置），有问题会逐条列出来；没问题就在当前目录生成 `__PLUGIN_ID__-<版本>.p2pplugin`（一个 ZIP，里面是 `plugin.json` 和 `ui/`）。

改版本号只改 `plugin.json` 里的 `version`。

**现在还装不进 P2PCLI**：从本地安装插件包、侧栏和设备详情页挂载点要等插件功能的阶段 1 做完。到时候在 P2PCLI 的 设置 → 插件 里选这个文件安装。
