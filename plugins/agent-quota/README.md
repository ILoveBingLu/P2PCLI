# AI 额度总览

P2PCLI 官方插件，标识 `io.p2pcli.agent-quota`。看每台电脑上 AI 命令行工具的 5 小时 / 每周额度还剩多少。
从 canary 分支内置的“跨机 Agent 配额总览”模块改成插件，只用公开的插件接口。

- **侧栏**：本机和所有在线电脑，每台一组卡片（Claude Code、Codex、Antigravity、Gemini），显示已用 / 剩余百分比、重置倒计时、数据新不新鲜（被动数据超过 30 分钟算旧）、来源（本机文件 / 官方 CLI）。只读文件，不跑命令。
- **设备页**：同样的卡片，加上“用官方 CLI 查一次”（要先授权，每次至少隔 15 分钟，429 退避、403 熔断）和“配置 Claude 状态栏钩子”（先列出要改的文件给你看）。

## 数据从哪来

| 工具 | 被动读（Tier-0，默认） | 官方 CLI（Tier-1，手动） |
| --- | --- | --- |
| Claude Code | `~/.claude/.statusline-ratelimits.json`（要先配状态栏钩子） | 没有 |
| Codex | `~/.codex/sessions/年/月/日/rollout-*.jsonl` 里的 `rate_limits`（最近 6 个日志，只看尾部 512 KiB） | `codex app-server` 的 `account/rateLimits/read` |
| Antigravity | 没有 | `agy usage --json` |
| Gemini CLI | 只认显式写出的 `~/.gemini/statusline-ratelimits.json` | 没有 |

不读任何登录凭据（`oauth_creds.json`、`.credentials.json`、`auth.json`、钥匙串、Cookie……），不联网。

## 权限

| 权限 | 用来做什么 |
| --- | --- |
| `devices.read` | 列出你的电脑 |
| `fs.read` | 读上表里的额度文件和会话日志 |
| `exec` | 你点“查一次”时跑官方 CLI；设备页读超过 5 MB 的 Codex 日志尾巴 |
| `fs.write` | 你确认后写 Claude 状态栏钩子和改 `~/.claude/settings.json` |
| `storage` | 记住每台设备的授权、冷却、熔断和上次查到的结果 |

开发、构建、打包的命令见 [AGENTS.md](AGENTS.md)。
