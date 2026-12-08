**English** | [简体中文](README.zh-CN.md)

# P2PCLI

A peer-to-peer remote terminal. Enter another computer's device code and pairing password, and you use its terminal inside the app window. Command-line AIs such as Claude and Codex run with the accounts and environment on that computer.

- **Direct connection first**: IPv6 direct, then IPv4 hole punching, then a relay as the fallback. End-to-end encrypted; a relay cannot read the traffic.
- **Pairs like remote-desktop software**: a 9-digit device code plus a 6-digit pairing password; the right password connects directly. No code is needed on the same local network.
- **Terminal tabs**: sessions keep running in the background after a disconnect or after the app quits, and you pick them up when you reconnect.
- **Knows the AI in a session**: which AI it is, whether it is working or waiting for you, and a reminder when it needs you. An input box under the terminal sends a whole sentence at once.
- **Code editor**: edit files on the other computer in place, with completion, go to definition, errors, and a Git panel.
- **Files, port forwarding, remote control**: drop files into a terminal to send them, forward the other side's dev server to this computer in one click, and view or control its screen with a shared clipboard (text, images and files, any size).
- **Proxy sharing and reverse forwarding**: when the other computer can't reach the internet, share your proxy with the terminals you open there in one click; ports on this computer can be made available on the other one too.
- **Open in local VS Code**: VS Code and Cursor Remote-SSH connect through P2PCLI; a Mac or Linux computer needs no Remote Login and no password.
- **Pure-CLI-first (`p2pcli`)**: works standalone without a GUI or as a headless daemon (`p2pcli daemon start`), pairs directly from CLI (`p2pcli connect`), opens interactive shells (`shell`), forwards ports (`forward`/`reverse`), reads/edits files in place, runs remote commands, and diagnoses networks; `p2pcli mcp` serves Cursor, Claude Desktop, and Cline

The interface follows the system language: Chinese locales use Simplified Chinese, every other locale uses English. Change it under Settings → General → Language.

## Download and install

### Standalone CLI One-Line Install (macOS / Linux / Windows, no GUI needed)

```sh
# macOS / Linux
curl -fsSL https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.sh | bash
```

```powershell
# Windows PowerShell
irm https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/scripts/install-cli.ps1 | iex
```

See [the CLI guide](docs/cli.en.md) for headless daemon, pairing, and AI agent workflows.

### Desktop Installers

Download a build from [Releases](../../releases):

| System | Installer |
| --- | --- |
| macOS 15 or later | Apple silicon `P2PCLI_x.y.z_aarch64.dmg`, Intel `P2PCLI_x.y.z_x64.dmg` |
| Windows 10 or later | Most PCs `P2PCLI_x.y.z_x64-setup.exe`, Snapdragon and other ARM chips `P2PCLI_x.y.z_arm64-setup.exe`, 32-bit `P2PCLI_x.y.z_x86-setup.exe` |
| Linux (x64 / ARM64) | `.AppImage`, `.deb`, `.rpm`. See [Linux desktop support](docs/linux-desktop.md) |

Not sure which one: on a Mac, Apple menu → About This Mac, then look at Chip. On Windows, Settings → System → About, then look at System type.

After installation the app checks for updates on its own. When one is available, click Update and restart on the main screen.

The installers are not paid-signed, so allow the app once the first time you open it:

- **macOS**: double-click it. The dialog only has Done and Move to Trash, so click Done. Then open System Settings → Privacy & Security, scroll down to Security, click Open Anyway, and enter your login password. A dialog appears again; click Open Anyway. If Open Anyway is missing, double-click P2PCLI again first. The button only shows for about an hour after macOS blocks the app.
- **Windows**: if Windows protected your PC, click More info → Run anyway.

## How to use it

1. Install and open P2PCLI on both computers.
2. On the computer being connected to, open This computer from the right side of the title bar and send the device code and pairing password to the other side. (The lock next to the password pins it.)
3. On the connecting side, click the plus button in the title bar, enter the code and password, and click Connect. The right password connects directly.
4. You now have a terminal on the other computer. Click + for another tab.

Devices you have connected to stay on the left, and one click connects again. See the [user guide](docs/usage.en.md) for everything else.

## Documentation

- [User guide](docs/usage.en.md): local terminals, the local network, mutual trust, the code editor, port forwarding, remote control, file transfer, command-line AIs
- [The p2pcli command-line tool](docs/cli.en.md): send files, run commands on the other computer, read and edit its files in place
- [Self-hosting the rendezvous server and relay](docs/self-hosting.en.md): the default server works out of the box; read this to run your own
- [Development](docs/development.en.md): how it works, building, releasing, environment variables
- [Canary release & collaboration guide (ZH)](docs/canary-release.md): dual-track updater design, `canary/<username>` branch convention, default live Canary releases for dev testing, and Agent guardrails
- [Compatibility, cross-version, and branch-merge testing best practices (ZH)](docs/testing-best-practices.md): protocol forward/backward compatibility, cross-version interop and upgrade checks, branch-merge and pre-release audit workflow

## License

MIT. See [LICENSE](LICENSE).
