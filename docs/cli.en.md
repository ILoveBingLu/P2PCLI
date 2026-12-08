**English** | [简体中文](cli.md)

# The `p2pcli` command-line tool

`p2pcli` is designed **Pure-CLI-first**: it works completely standalone or as a headless background daemon without requiring a desktop GUI (ideal for headless Linux servers, SSH sessions, containers, and AI agents), while seamlessly sharing the same identity, `config.json`, trusted/paired state, and active connections whenever the desktop GUI is open.

## Standalone CLI Installation (No GUI Required)

In addition to being bundled with the desktop installer, `p2pcli` can be installed standalone via a one-line installer (with SHA-256 verification against `SHA256SUMS`):

```sh
# macOS / Linux (installs to ~/.local/bin by default)
curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.sh | bash

# Install Canary channel and also install Agent SKILL.md
curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.sh | bash -s -- --canary --install-skill
```

Windows PowerShell:

```powershell
irm https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.ps1 | iex
```

Standalone binary archives `p2pcli-cli_<version>_<target>.tar.gz` / `.zip` for all 7 desktop targets (`aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc`, `i686-pc-windows-msvc`) are also published as GitHub Release assets.

## Execution Modes & Channel Selection

- **Reuse running GUI or Daemon**: When the P2PCLI GUI or `p2pcli daemon` is running on the target data directory, all CLI commands automatically route through its local control socket/named pipe.
- **Automatic Standalone Node**: When nothing is listening on the data directory, any `p2pcli` command automatically spins up an in-process headless node, completes the command, and shuts down cleanly (`--standalone` enforces standalone-only and fails safely if another instance is already running on that data directory).
- **Global flags**: `--channel stable|canary`, `--data-dir <path>` (or `P2PCLI_DATA_DIR`), and `--json`.

## First-Time Pairing & Daily Commands

```sh
p2pcli info --show-password --pair-link         # show local code, public key, password & pair link
p2pcli connect 353327342 -p UDG24B --mutual     # pair/connect first time (--mutual adds to trust list)
p2pcli connect '设备ID：353327342    设备验证码：UDG24B'  # paste full invite text, p2pcli://pair, or p2pcli://connect
p2pcli connect 353327342 --password-stdin       # read pairing password from stdin (or P2PCLI_PASSWORD env)
p2pcli exec 353327342 -p UDG24B -- uname -a     # one-shot connect + execute without prior pairing

p2pcli devices                                  # list devices, online state, path, latency, and codes
p2pcli nearby                                   # scan for P2PCLI devices on the LAN
p2pcli send <device> report.pdf proj            # send files or folders (--to overwrites into specific remote dir)
p2pcli pull <device> ~/work/out.log             # pull files to current dir (--to changes local dir)
p2pcli exec <device> -- ls -la ~/work           # run a command on the other computer and return exit code
p2pcli shell <device>                           # attach/open an interactive PTY shell (`local` for this machine)
p2pcli cat <device> ~/work/main.rs -n           # read a remote UTF-8 file directly
p2pcli edit <device> ~/work/main.rs --old 'old' --new 'new'   # exact-text in-place edit
printf 'text' | p2pcli write <device> ~/work/notes.md         # write stdin to a remote file
p2pcli grep <device> 'TODO' ~/work              # search contents; also ls, find, mkdir, mv, and rm (Trash)
p2pcli inbox                                    # show recently received files
p2pcli mcp                                      # run as MCP server (supports standalone + p2p_connect etc.)
```

## Headless Daemon & CLI Management Subcommands

```sh
# Headless daemon lifecycle (keeps machine reachable without GUI)
p2pcli daemon start                   # background headless daemon (logs to <data_dir>/p2pcli-daemon.log)
p2pcli daemon start --approve trust   # approval policy: deny (default) | allow | trust; also --name/--server/--password/--no-lan
p2pcli daemon run                     # foreground mode (systemd / launchd / container entrypoint)
p2pcli daemon status                  # inspect mode (gui / daemon / stopped), PID, channel, device code
p2pcli daemon stop                    # gracefully stop headless daemon (never kills GUI)

# Identity, password, device/trust/session/terminal management
p2pcli password show|refresh|fix|unfix|set <pw> [--fix]
p2pcli device forget|remark <device> ...
p2pcli trust list|add|remove <device>
p2pcli paired list|remove <device>
p2pcli sessions                       # list active inbound sessions; `p2pcli kick <id>` disconnects one
p2pcli term list|end <device> [...]   # list or end persistent tmux/psmux terminal sessions
p2pcli agents <device> [--refresh]    # inspect installed CLI AI tools on a device
p2pcli transfers                      # list recent file transfers
p2pcli screenshot <device> -o shot.png  # capture remote screen and save PNG

# Networking, diagnostics, config, AI skill, and SSH
p2pcli ports [device|local]           # list listening TCP ports & processes
p2pcli forward <device> 3000 --local 13000      # forward remote localhost:3000 to 127.0.0.1:13000
p2pcli reverse <device> direct --remote 7899    # share local HTTP proxy / port back to peer
p2pcli diag                           # network + 5-layer IPv6 / NAT / STUN / relay checkup
p2pcli relay list|probe|add|remove|share|official  # manage & benchmark relay pool
p2pcli config show|get|set|unset      # read/write config.json while preserving GUI-specific keys
p2pcli skill status|install|remove    # manage p2pcli SKILL.md for local CLI AI tools
p2pcli ssh config <device> [--install]  # generate and install ~/.ssh/p2pcli_hosts
```

## Authentication

`send` without `--to` writes only into the peer's inbox without overwriting existing files, and known peers accept it immediately. `send --to`, `pull`, `exec`, and `shell` use full host authentication: supply a valid pairing password or be on the peer's trusted list. First-time pairing and password rotation are first-class CLI actions via `p2pcli connect <target> -p <password>` (optionally `--mutual`) or directly via `p2pcli exec <target> -p <password> -- ...`. Verified passwords are saved locally for subsequent calls.

## Teaching Your AI (`p2pcli skill`)

Running `p2pcli skill install` (or opening the desktop app) writes `SKILL.md` (`managed-by: p2pcli`, source in `app/src-tauri/src/p2pcli-skill.md` managed by `p2pcli_core::skill`) into existing AI skill directories (`~/.claude/skills/p2pcli/`, `~/.agents/skills/p2pcli/`, `~/.gemini/antigravity-cli/skills/p2pcli/`, `~/.qwen/skills/p2pcli/`, `~/.codebuddy/skills/p2pcli/`), leaving non-P2PCLI skills untouched.

## MCP Server (`p2pcli mcp`)

Add `p2pcli mcp` to Cursor, Claude Desktop, or Cline. When no GUI or daemon is running, `p2pcli mcp` lazily starts and reuses an in-process standalone node across the MCP stdio session:

```json
{ "mcpServers": { "p2pcli": { "command": "full path to p2pcli", "args": ["mcp"] } } }
```

Tools: `p2p_connect`, `p2p_info`, `p2p_devices`, `p2p_exec` (supports optional `password` and `mutual`), `p2p_read_file`, `p2p_write_file`, `p2p_edit_file`, `p2p_list_dir`, `p2p_find_files`, `p2p_grep`, `p2p_mkdir`, `p2p_move`, `p2p_trash`, `p2p_ports`, `p2p_diag`, `p2p_send_files`, `p2p_pull_files`, and `p2p_screenshot`.

## SSH Proxy (`p2pcli pipe` & `p2pcli ssh`)

Use `p2pcli ssh config <device> --install` (or Open in local VS Code… in the GUI) to populate `~/.ssh/p2pcli_hosts` and add `Include ~/.ssh/p2pcli_hosts` to `~/.ssh/config`, then run `ssh p2p-<device>`. Or use `ssh -o ProxyCommand="p2pcli pipe <device> ssh" <user>@<device>` directly.

## `exec` Details

- Parsed by the peer's shell (login shell on macOS/Linux, PowerShell on Windows); no PTY (stdin is empty; use `p2pcli shell` for interactive programs).
- Exit codes match the remote command (`124` on `--timeout`, `128+signal` on signal, `255` on P2PCLI error). `--json` outputs `{ stdout, stderr, code, signal, timed_out }`.
- Closing stdin or pressing Ctrl+C terminates the remote process group; background jobs with `nohup ... &` remain detached.
