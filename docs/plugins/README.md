# P2PCLI 插件

插件让你在 P2PCLI 桌面端加上自己想要的功能：在几台电脑上一键跑同一组命令、做一个看某台机器状态的面板、把常用的文件同步做成一个按钮。插件用网页技术写（HTML、CSS、JavaScript/TypeScript），只在桌面端（Mac、Windows、Linux）运行。

> 让 AI 帮你写插件？把 [AGENTS.md](AGENTS.md) 交给它，那份是专门写给 AI 看的。

## 现在能用到哪一步

插件功能正在分阶段做：

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| 0 | 插件宿主、后端接口 v1、组件库、开发包和项目模板 | 已完成（开发包还没发布到 npm） |
| 1 | 侧栏和设备页挂载点、隔离框架、权限确认、从本地安装 | 已完成（P2PCLI 0.3.0） |
| 2 | 被控端插件（在对方电脑上跑，QuickJS） | 未开始 |
| 3 | 后台定时任务 | 未开始 |

## 插件能做什么

插件运行在你自己这台电脑上，借助 P2PCLI 已有的能力操作连过的设备：

- 列出设备、看在不在线
- 在设备上跑命令，输出实时回来
- 读文件、列目录；写文件、按原文替换改文件
- 发文件、拉文件
- 截屏
- 存插件自己的设置和数据

每样能力对应一个权限，插件要在清单里声明；跑命令、改文件、截屏这类操作还会弹窗请你确认。插件能做的事不会超出你自己在 P2PCLI 里能做的范围。完整的调用、参数和返回见 [api.md](api.md)。

## 插件长什么样

一个插件是一个打包好的文件夹：一份清单 `plugin.json`，加上构建好的界面代码。界面显示在 P2PCLI 的侧栏，或者设备详情页的一个标签里，由主程序提供位置、标题栏和出错兜底。

```json
{
  "id": "com.example.disk-watch",
  "name": "磁盘监控",
  "version": "1.0.0",
  "apiVersion": 1,
  "permissions": ["devices.read", "exec", "storage"],
  "ui": { "entry": "ui/index.html", "mounts": ["sidebar"] }
}
```

## 写一个插件

开发包还没发布到 npm，先在 P2PCLI 仓库里用模板生成项目：

```sh
node packages/create-p2pcli-plugin/index.mjs ../my-plugin --id com.you.my-plugin --name 我的插件 --sdk .
cd ../my-plugin && pnpm install
pnpm dev           # 在浏览器里开发，用模拟的 P2PCLI
pnpm run pack      # 打成 .p2pplugin
```

模板自带 `AGENTS.md`，用 AI 写插件时它会自己读。开发包的用法见 `packages/plugin-sdk/README.md`，组件见 `packages/plugin-ui/README.md`。

## 官方插件

| 插件 | 做什么 |
| --- | --- |
| AI 额度总览（`io.p2pcli.agent-quota`） | 每台电脑上 Claude Code、Codex 等 AI 命令行工具的 5 小时 / 每周额度 |
| 外置加密同步（`io.p2pcli.external-sync`） | 把设备名单、备注、中继设置加密后存到你自己的同步盘或 GitHub 私有仓库，几台电脑之间同步 |

插件包（`.p2pplugin`）放在 [GitHub 发布页](https://github.com/ILoveBingLu/P2PCLI/releases) 对应版本的附件里。下载后在 **设置 → 插件 → 安装插件…** 选它，或者运行 `p2pcli plugin install <插件包>`，再打开开关。

## 管理插件

插件默认都是关的。在 **设置 → 插件** 里开关，或者用命令行：

```sh
p2pcli plugin install <插件包或目录>   # 装插件，加 --dev 是开发挂载
p2pcli plugin uninstall <插件 id>     # 卸插件，加 --purge 连数据一起清
p2pcli plugin list                   # 列出装着的插件
p2pcli plugin status <插件 id>        # 看状态、后台任务数、数据大小、最后的错误
p2pcli plugin enable <插件 id>
p2pcli plugin disable <插件 id>
p2pcli plugin purge <插件 id>         # 停用并清掉它在本机的数据
```

## 文档

- [AGENTS.md](AGENTS.md)：给 AI Agent 的说明，规则、全部类型、常见做法、交付检查
- [api.md](api.md)：后端接口 v1 的完整参考
