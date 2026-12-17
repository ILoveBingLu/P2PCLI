# 官方插件

这里是 P2PCLI 官方插件的源码，和软件在同一个仓库里开发。插件怎么写、能做什么，看 [docs/plugins/AGENTS.md](../docs/plugins/AGENTS.md)。

| 目录 | 插件 |
| --- | --- |
| [agent-quota](agent-quota/) | AI 额度总览：每台电脑上 Claude Code、Codex 等 AI 工具的额度 |
| [external-sync](external-sync/) | 外置加密同步：把设备名单、备注、中继设置加密后存到你自己的同步盘或 GitHub 私有仓库，几台电脑之间同步 |

## 构建和打包

仓库里的插件不单独装依赖：React、Vite 这些用仓库根目录的 `node_modules`，开发包 `@p2pcli/plugin-sdk`、组件库 `@p2pcli/plugin-ui` 直接指向 `packages/` 下的源码（见各插件的 `vite.config.ts`、`tsconfig.json`）。在仓库根目录先 `pnpm install` 一次就行。

```sh
npx vite plugins/<插件>                          # 浏览器里开发（模拟的 P2PCLI）
npx tsc -p plugins/<插件>/tsconfig.json          # 类型检查
npx vite build plugins/<插件>                    # 构建到 plugins/<插件>/dist/ui/
cd plugins/<插件> && node scripts/pack.mjs       # 打成 <id>-<版本>.p2pplugin
```

构建产物（`dist/`、`*.p2pplugin`）不进仓库。

## 新建一个

```sh
node packages/create-p2pcli-plugin/index.mjs plugins/<目录> --id io.p2pcli.<名字> --name <显示名> --sdk .
```

生成后照 `agent-quota` 改：删掉 `package.json` 里的依赖（用根目录的）、`vite.config.ts` 和 `tsconfig.json` 加上指向 `packages/` 的别名。
