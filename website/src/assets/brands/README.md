# 品牌图标

官网上 AI 和 Windows 的图标，SVG 原样复制过来，页面里内联（`?raw`），单色的跟着文字颜色走。

- AI 图标：[LobeHub Icons](https://github.com/lobehub/lobe-icons)（`@lobehub/icons-static-svg` 1.107.0，MIT）。有彩色版的用彩色版（`*-color.svg`），没有的用单色版
- `windows.svg`：[svgl](https://svgl.app)（`library/windows.svg`）
- 其他品牌（Apple、Linux、Android、鸿蒙、GitHub、Rust、Tauri）直接用 npm 包 `simple-icons`

图标版权和商标归各品牌所有，只用来标明软件支持哪些 AI 和平台。

两个库都没有的，从各家官网拿（2026-12-15）：

- `aider.svg`：Aider 仓库的 `aider/website/assets/icons/safari-pinned-tab.svg`，填充改成 currentColor
- `augment.svg`（Auggie）：www.augmentcode.com 的 `favicon.svg`，去掉跟系统主题走的 style，改成 currentColor
- `factory.svg`（Droid）：factory.ai 的 `favicon.svg`，去掉黑底和外层包装，标志改成 currentColor
- `iflow.png`（iFlow CLI）：iflow.cn 页面上的 72×72 图标
- `charm.png`（Crush）：charm.sh 的 `touchicon_180w`。Crush 没有单独的方形图标，用出品方 Charm 的
