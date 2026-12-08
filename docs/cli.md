**简体中文** | [English](cli.en.md)

# 命令行工具 p2pcli

`p2pcli` 采用 **Pure-CLI-first（纯命令行优先）** 设计：既可以作为无头节点或无头守护进程完全脱离桌面 GUI 运行（覆盖无头 Linux 服务器、SSH 会话、容器与 AI Agent 环境），也可以在桌面端打开时直接复用同一份配置、密钥、配对历史和连接通道。

## 独立安装（无需先装桌面端）

除了随桌面安装包附带（Mac 在 `~/.local/bin`，Windows 自动加进 PATH，Linux 在应用数据目录 `bin`）之外，也可以用脚本单独安装纯命令行版（含 SHA-256 校验）：

```sh
# macOS / Linux（默认安装到 ~/.local/bin）
curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.sh | bash

# 安装 Canary 版并自动为本机 AI 写入技能说明
curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.sh | bash -s -- --canary --install-skill
```

Windows PowerShell：

```powershell
irm https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.ps1 | iex
```

GitHub Releases 同样提供各平台独立二进制包 `p2pcli-cli_<版本>_<架构目标>.tar.gz` / `.zip`（如 `aarch64-apple-darwin`、`x86_64-unknown-linux-gnu`、`x86_64-pc-windows-msvc` 等 7 个桌面目标），可在 [Releases](../../releases) 手动下载校验。

## 运行模式与通道选择

- **自动复用正在运行的桌面端 / 守护进程**：桌面端或 `p2pcli daemon` 开着时，所有命令走本机控制口直接复用其节点与连接。
- **自动独立运行（Standalone）**：本机没有 P2PCLI 运行时，命令会按同一套身份与配置自动拉起进程内无头节点完成任务并优雅退出（加 `--standalone` 强制独立模式，同一数据目录已有运行实例时会报错拒绝双开）。
- **多通道 / 多实例参数**：所有命令支持全局 `--channel stable|canary`、`--data-dir <目录>`（或 `P2PCLI_DATA_DIR`）与 `--json`。

## 首次配对与日常常用命令

```sh
p2pcli info --show-password --pair-link         # 查看本机设备码、公钥、配对密码与口令链接
p2pcli connect 353327342 -p UDG24B --mutual     # 首次配对连接并记住密码（--mutual 同时加入受信）
p2pcli connect '设备ID：353327342    设备验证码：UDG24B'  # 支持完整双码邀请文本、p2pcli://pair、p2pcli://connect
p2pcli connect 353327342 --password-stdin       # 从标准输入读取配对密码（也可用环境变量 P2PCLI_PASSWORD）
p2pcli exec 353327342 -p UDG24B -- uname -a     # 也可一步首次直连并执行命令

p2pcli devices                                  # 列出已知设备：在线、线路、延迟、设备码
p2pcli nearby                                   # 扫描局域网里的 P2PCLI 设备
p2pcli send 设备名 报告.pdf 项目目录             # 发文件或文件夹到对方收件目录（--to 放到指定目录）
p2pcli pull 设备名 ~/work/out.log               # 把对方电脑上的文件拉到当前目录（--to 换本机目录）
p2pcli exec 设备名 -- ls -la ~/work             # 在对方电脑上跑命令，输出和退出码带回来
p2pcli shell 设备名                             # 打开或附着远程交互式 PTY 终端（local 表示本机）
p2pcli cat 设备名 ~/work/main.rs -n             # 直接读对方电脑上的文件，不用拉过来
p2pcli edit 设备名 ~/work/main.rs --old '旧的' --new '新的'   # 原文唯一替换
printf '内容' | p2pcli write 设备名 ~/work/notes.md         # 用标准输入整个写入
p2pcli grep 设备名 'TODO' ~/work                # 搜内容；还有 ls、find、mkdir、mv、rm（移到废纸篓）
p2pcli inbox                                    # 看最近收到的文件
p2pcli mcp                                      # 作为 MCP 服务运行（支持独立节点 + p2p_connect 等）
```

## 无头守护进程与纯 CLI 管理能力

适合没有图形界面的服务器、容器、SSH 会话或希望常驻被连的场景：

```sh
# 守护进程生命周期
p2pcli daemon start                   # 后台启动无头守护进程（日志写至数据目录 p2pcli-daemon.log）
p2pcli daemon start --approve trust   # 审批策略：deny（默认）| allow | trust；支持 --name/--server/--password/--no-lan
p2pcli daemon run                     # 前台运行（适合 systemd / launchd）
p2pcli daemon status                  # 查看运行模式（gui / daemon / stopped）、PID、通道、设备码
p2pcli daemon stop                    # 优雅退出无头守护进程（不会关闭桌面端 GUI 窗口）

# 本机配对、安全、会话与终端管理
p2pcli password show|refresh|fix|unfix|set <新密码> [--fix]
p2pcli device forget|remark <设备> ...
p2pcli trust list|add|remove <设备>
p2pcli paired list|remove <设备>
p2pcli sessions                       # 查看活跃连入会话；p2pcli kick <session_id> 强制断开
p2pcli term list|end <设备> [...]     # 查看或结束持久化 tmux/psmux 会话
p2pcli agents <设备> [--refresh]      # 探测对方已安装的命令行 AI
p2pcli transfers                      # 查看最近文件传输记录
p2pcli screenshot <设备> -o shot.png  # 截图并保存 PNG 文件

# 网络转发、体检、中继、配置、技能与 SSH
p2pcli ports [设备|local]             # 查看正在监听的端口与进程
p2pcli forward <设备> 3000 --local 13000        # 转发对方 localhost:3000 到本机 127.0.0.1:13000
p2pcli reverse <设备> direct --remote 7899      # 借网代理或反向端口转发给对方
p2pcli diag                           # 运行网络诊断与 IPv6 五层体检
p2pcli relay list|probe|add|remove|share|official  # 管理并测速自定义中继节点池
p2pcli config show|get|set|unset      # 读写 config.json（与 GUI 共享并保留所有 GUI 字段）
p2pcli skill status|install|remove    # 为本机 CLI AI 管理 p2pcli SKILL.md
p2pcli ssh config <设备> [--install]  # 生成并安装 ~/.ssh/p2pcli_hosts
```

## 认证

`send` 不带 `--to` 时只往对方的收件目录放，不盖已有的文件，对方认识这台设备就直接收。`send --to`、`pull`、`exec`、`shell` 能碰对方电脑上任意位置，所以走和开终端一样的认证：配对密码对了就行（或者对方勾了受信），连上后复用同一条连接。现在无论是首次配对还是换密码重连，都可以直接在命令行用 `p2pcli connect <设备码或完整口令> -p <配对密码>` 完成（加上 `--mutual` 可同时加入受信名单）；也可以在首次 `p2pcli exec` 时直接附带 `-p <配对密码>`。本机会记住输对的配对密码，之后的新连接自动带上。

## 直接读写对方的文件

直接读写对方的文件（`cat`、`write`、`edit`、`ls`、`find`、`grep`、`mkdir`、`mv`、`rm`）就是给 AI 用的“跨设备编辑”：本机的 Claude Code、Codex 这类 AI 改另一台电脑上的代码时，不用先拉过来、改完再发回去。`edit` 的规则和 AI 自带的编辑工具一样：原文要一字不差、只出现一次（或加 `--all`），写回时核对文件在读出来以后没被别人改过（对方终端里的程序、编辑器里的保存），改过就报错不盖掉；CRLF 换行的文件也对得上。只支持 UTF-8 文本、不超过 5 MB，别的用 `pull`/`send`。`rm` 移到对方的废纸篓，能找回。需要对方也是带编辑器的版本（0.1.9 以上）。

## 让 AI 自己会用（多机互动）

桌面端启动或命令行运行 `p2pcli skill install` 时，会把使用说明（Agent Skills 格式的 `SKILL.md`）放进本机已安装的 AI 的技能目录，AI 新开的会话就知道有 `p2pcli`、什么时候该用、出错怎么办，不用用户教：

- Claude Code：`~/.claude/skills/p2pcli/`（`CLAUDE_CONFIG_DIR` 换了位置就跟着换）
- Codex、Gemini CLI、Cursor、OpenCode、Copilot CLI、Kimi CLI：通用的 `~/.agents/skills/p2pcli/`
- Antigravity CLI（`agy`）：`~/.gemini/antigravity-cli/skills/p2pcli/`
- Qwen Code：`~/.qwen/skills/p2pcli/`；CodeBuddy：`~/.codebuddy/skills/p2pcli/`

只往已经存在的 AI 配置目录里写，不替没装的 AI 建目录；只写一个叫 `p2pcli` 的文件夹，不改 `CLAUDE.md`、`AGENTS.md`。文件里带 `managed-by: p2pcli` 标记，软件或命令只覆盖带标记的，别人放的同名技能不动。说明的原文在 `app/src-tauri/src/p2pcli-skill.md`（由 `p2pcli_core::skill` 统一管理）。

## 给讲 MCP 的 AI 用（p2pcli mcp）

Cursor、Claude Desktop、Cline 这类 AI 用 MCP 接工具，不读上面的使用说明。把下面的配置加进它们的 MCP 设置，它们就能直接操作你的其他设备（支持连接运行中的 GUI/Daemon，未运行时也会在 MCP 会话内自动启动并复用独立无头节点）：

```json
{ "mcpServers": { "p2pcli": { "command": "p2pcli 的完整路径", "args": ["mcp"] } } }
```

工具：`p2p_connect`（首次配对/连接设备）、`p2p_info`（查本机信息/设备码/口令/票据）、`p2p_devices`（列设备）、`p2p_exec`（跑命令，可选 `password`/`mutual` 首次单步直连）、`p2p_read_file`（带行号、分页读）、`p2p_write_file`、`p2p_edit_file`（按原文替换，规则同 `edit`）、`p2p_list_dir`、`p2p_find_files`、`p2p_grep`、`p2p_mkdir`、`p2p_move`、`p2p_trash`（移到废纸篓）、`p2p_ports`（监听端口）、`p2p_diag`（网络与 IPv6 诊断）、`p2p_send_files`、`p2p_pull_files`、`p2p_screenshot`（截对方一张屏幕，返回 PNG）。

`p2p_screenshot` 让 AI 看对方屏幕上的报错弹窗、网页、程序界面：对方要像查看画面一样同意（受信设备和输对配对密码连过去的直接放行），截完对方会收到系统通知；对方要是 macOS 或 Windows，并且是新版本。直连优先；只能走中继时也能截，但图会缩到宽 1024，结果里会说明。

## 当 SSH 的跳板（p2pcli pipe）

`p2pcli pipe 设备名 端口` 把标准输入输出接到对方电脑 localhost 的那个端口上，原样传字节；写 `ssh` 代替端口时接对方的 SSH 服务。给 OpenSSH 当 ProxyCommand 用：

```sh
ssh -o ProxyCommand="p2pcli pipe 设备名 ssh" 用户名@设备名
```

对方是 Mac、Linux 时，对方的 P2PCLI 会以当前用户的身份起一个只听本机回环的 sshd，用 P2PCLI 替你管的密钥免密码登录，不用开远程登录；对方是 Windows 时接它系统的 OpenSSH 服务。可以在图形界面选“用本机 VS Code 打开…”，或直接用命令行 `p2pcli ssh config 设备名 --install` 写入 `~/.ssh/p2pcli_hosts` 并配置 `Include`，之后直接 `ssh p2p-设备名` 就行。

## exec 细节

- 命令交给对方的 shell 解析（macOS、Linux 用登录 shell，Windows 用 PowerShell），引号自己写好，用法同 ssh
- 没有伪终端，命令的输入是空的，不能交互，程序也不会因为连着终端而换样子（需要交互时请使用 `p2pcli shell`）；标准输出和标准错误分开回来，字节原样不乱码
- 退出码就是命令的退出码；超时（`--timeout 秒`）是 124，被信号结束是 128 加信号编号，P2PCLI 自己出错（找不到设备、连不上）是 255
- 默认在对方的用户目录跑，`--cwd` 换目录；`--json` 把标准输出、标准错误、退出码打包成 JSON
- 命令行被 Ctrl+C 或管道关了，对方会把整组进程一起结束；命令自己放到后台的进程不管，要长期跑的用 `nohup` 并重定向输出
