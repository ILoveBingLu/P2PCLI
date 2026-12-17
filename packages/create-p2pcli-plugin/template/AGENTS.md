# P2PCLI 插件：给 AI Agent 的说明

你（AI Agent）要替用户写、改或排查一个 P2PCLI 插件时，先把这份从头读到尾。这里是插件能做什么、必须怎么做的唯一依据。
本文没写到的能力一律当作**不存在**，不要猜，也不要自己编 API。

- 接口版本：`apiVersion: 1`
- 完整接口参考（每个字段的说明和 JSON 示例）：[docs/plugins/api.md](https://github.com/ILoveBingLu/P2PCLI/blob/main/docs/plugins/api.md)
- 开发包说明：[packages/plugin-sdk/README.md](https://github.com/ILoveBingLu/P2PCLI/blob/main/packages/plugin-sdk/README.md)、[packages/plugin-ui/README.md](https://github.com/ILoveBingLu/P2PCLI/blob/main/packages/plugin-ui/README.md)
- 接口的源代码（以它为准）：P2PCLI 仓库的 `crates/core/src/plugin_api/mod.rs`、`packages/plugin-sdk/src/`

这份文件在插件项目模板里也有一份（项目根目录的 `AGENTS.md`），两份内容一样。

## 0. 现在做到哪一步了（先看这里）

| 部分 | 状态 | 对你意味着什么 |
| --- | --- | --- |
| 后端接口 v1（第 5 节的调用） | 已有 | 按本文写 |
| 清单文件 `plugin.json`（第 4 节） | 已有 | 按本文写 |
| 开发包 `@p2pcli/plugin-sdk`、组件库 `@p2pcli/plugin-ui` | 已有，**还没发布到 npm** | 用模板生成项目时加 `--sdk <P2PCLI 仓库路径>`，会用本地路径引用它们 |
| 项目模板 `create-p2pcli-plugin` | 已有，还没发布到 npm | 在 P2PCLI 仓库里运行 `node packages/create-p2pcli-plugin/index.mjs <目录> --sdk .` |
| 装插件、侧栏和设备页挂载点、权限确认弹窗 | 已有（P2PCLI 0.3.0 起） | 设置 → 插件里装，或 `p2pcli plugin install`；装好要启用才会运行 |
| 被控端插件（QuickJS）、`remote.call` | **还没有**（阶段 2） | 权限名已占位，没有对应调用 |
| 后台定时任务 | **还没有**（阶段 3） | 不要写依赖后台常驻的逻辑 |

用户让你做的事要用到“还没有”的部分时，直接告诉用户这部分还没做好，不要绕路实现。

## 1. 硬规则

1. **只能用网页技术**：HTML、CSS、JavaScript/TypeScript。不能带可执行程序、不能调 Node 的 `child_process`、不能写 Python 脚本让插件去跑。要在电脑上跑命令，只能用 `exec` 调用，而且要声明 `exec` 权限。
2. **只在桌面端**（Mac、Windows、Linux）。不要为手机写任何东西。
3. **用到的权限必须写进清单**。没声明的调用会直接失败（`not_declared`），不会弹窗问用户。
4. **只申请用得到的权限**。能用 `fs.read` 就不要申请 `fs.write`，能读文件就不要用 `exec` 去 `cat`。
5. **设备只认 `id`**。`device` 参数必须是 `devices.list` 返回的 `id`（设备公钥），原样传回去。不要用设备名、设备码，也不要自己拼。
6. **不要假设调用一定成功**。用户随时可能拒绝，设备随时可能离线；每个调用都要处理错误（第 7 节）。
7. **不碰别人的数据**。插件只能用 `storage.*` 存自己的数据，不要往用户文件里写自己的配置。唯一的例外：插件的功能本身就是替用户改某个配置（比如给别的工具装一个钩子），这时先在界面里把要改哪些文件、改成什么完整列给用户，用户点了确认再改。
8. **不要联网**，除非清单里写了 `network:<域名>`，而且只访问这些域名。
9. **改用户文件用 `fs.edit`，不要“读出来改完整个写回去”**。`fs.edit` 会核对文件在这期间有没有被别人改过；`fs.write` 会整个覆盖。
10. **界面只能加载自己包里的文件**。脚本、样式、图片、字体、wasm 都要打进插件包（模板的构建已经这样做了）；不能用 CDN、外链字体、外链图片，不能嵌别的网页（iframe），不能提交表单，也读不到别的插件的文件。`network:` 的域名只能用 `fetch`/`XMLHttpRequest` 以 `https://` 访问。违反的请求会被浏览器的 CSP 直接拦下，控制台里报 `Content Security Policy` 错误。

## 2. 插件是怎么运行的

```
插件界面（iframe 里的网页）
   │  发出一个调用：{ "method": "...", ...参数 }
   ▼
P2PCLI 桌面端
   1. 查清单：这个权限声明了没有？      没有 → not_declared
   2. 找设备：device 是不是已知设备的 id？ 不是 → no_such_device
   3. 问用户：按权限的放行方式弹窗或放行   拒绝 → denied
   4. 办事：连设备、跑命令、读写文件……
   ▼
过程中推送事件（event）→ 最后返回结果或错误
```

- 每个调用是一次请求，最后只有一个结果或一个错误；`exec` 和传文件在结果之前会推送事件。
- 中途取消调用（关掉界面、放弃等待），那台设备上正在跑的命令会被结束；已经开始的传输不会停。
- 插件界面跑在隔离的 iframe 里（没有同源权限）：拿不到主程序的页面、Cookie、`localStorage`，也不能直接调 Tauri。要存东西用 `storage`。
- 界面的每个文件都带 CSP：只能加载、请求这个插件自己包里的文件；联网只能连清单 `network:` 写明的 `https://` 域名（第 1 节第 10 条）。
- 写插件时不用管消息怎么传，用开发包的函数（第 3 节）就行。

## 3. 用开发包写插件

新建项目（在 P2PCLI 仓库根目录运行）：

```sh
node packages/create-p2pcli-plugin/index.mjs ../my-plugin --id com.you.my-plugin --name 我的插件 --sdk .
cd ../my-plugin && pnpm install
pnpm dev          # 浏览器里开发，用模拟的 P2PCLI（createMockHost），不用装进软件
pnpm run pack     # 构建并打成 <id>-<版本>.p2pplugin（注意是 pnpm run pack，不是 pnpm pack）
p2pcli plugin install ./com.you.my-plugin-0.1.0.p2pplugin
p2pcli plugin enable com.you.my-plugin
```

开发时不想每次打包：先 `pnpm build`，再 `p2pcli plugin install --dev .`（挂上整个项目目录，`plugin.json` 在根上，界面在 `dist/ui/`），以后重新构建就生效。

项目结构：

```
plugin.json        清单（第 4 节）
src/main.tsx       入口：mountPlugin({ sidebar: 侧栏组件, deviceTab: 设备页组件 })
src/*.tsx          界面，用 @p2pcli/plugin-ui 的组件
scripts/pack.mjs   打包，会先校验清单
AGENTS.md          就是这份文件
```

开发包的函数（全部从 `@p2pcli/plugin-sdk` 导入；出错都抛 `P2PError`，看第 7 节）：

```ts
import { devices, exec, fs, files, screen, storage, ui, backup, isP2PError } from "@p2pcli/plugin-sdk";
import { mountPlugin, usePluginContext, useDevice } from "@p2pcli/plugin-sdk/react";
import { Button, Card, CardHeader, CardTitle, CardContent, Badge, Alert, AlertDescription } from "@p2pcli/plugin-ui";
import "@p2pcli/plugin-ui/styles.css";   // 入口里引一次，样式和深浅色就和主程序一样

const list = await devices.list();                                    // Device[]
const r = await exec(id, "df -h", { timeoutSecs: 30, onStdout: (t) => append(t) }); // { code, signal, timed_out, stdout, stderr }
const f = await fs.read(id, "~/.bashrc");                            // FileText
const d = await fs.list(id, "~/project");                            // DirListing
await fs.write(id, "~/notes.md", "内容");                             // Saved
await fs.edit(id, "~/app.conf", "port=80", "port=8080");              // Saved；多处都换加 { all: true }
await files.send(id, ["/Users/me/a.zip"], { onProgress: (t) => show(t) }); // 放进对方收件目录
await files.pull(id, ["~/out.log"]);                                  // 结果的 paths 是本机位置
const shot = await screen.capture(id, { maxWidth: 1280 });            // ScreenshotInfo，png 是 base64
await storage.set("settings", { interval: 60 });
const s = await storage.get<{ interval: number }>("settings");        // 没存过是 null
ui.notify("备份完成", { title: "我的插件" });                          // 要 notify 权限
const snap = await backup.export();                                   // BackupSnapshot：本机设备名单、备注、中继设置
const sum = await backup.import(snap);                                // ImportSummary；每次弹窗，只加不改

const ctx = usePluginContext();   // { mount: "sidebar" | "deviceTab", device, theme, lang, … }
const device = useDevice();       // 挂在设备页时是那台设备，侧栏里是 null
```

- `exec`、`files.send`、`files.pull`、`backup.*` 和底层的 `call` 能传 `signal`（`AbortController`）取消，取消后抛 `name === "AbortError"` 的错误；`fs.*`、`storage.*`、`devices.list` 很快就回，不能取消。
- `exec` 的输出已经按 UTF-8 解好；`onStdout`/`onStderr` 是边跑边给的片段。
- 想看线上原始 JSON，或者用不了 React：`call({ method: "fs.read", device, path })` 是最底层的调用，`connect()` 拿 context。

## 4. 清单 `plugin.json`

```json
{
  "id": "com.example.disk-watch",
  "name": "磁盘监控",
  "version": "1.0.0",
  "apiVersion": 1,
  "description": "看几台机器的磁盘还剩多少",
  "permissions": ["devices.read", "exec", "storage"],
  "ui": {
    "entry": "ui/index.html",
    "mounts": ["sidebar", "deviceTab"],
    "icon": "ui/icon.svg"
  }
}
```

| 字段 | 必填 | 说明 |
| --- | --- | --- |
| `id` | 是 | 插件标识，规则见下 |
| `name` | 是 | 显示名，最长 64 个字 |
| `version` | 是 | `主.次.补丁`，如 `1.2.3`，可带 `-beta.1` |
| `apiVersion` | 是 | 现在只能是 `1` |
| `description` | 否 | 一句话说明，最长 500 个字；启用时给用户看 |
| `author`、`homepage` | 否 | |
| `permissions` | 是 | 用到的权限（第 6 节），不能重复 |
| `ui.entry` | 有界面时 | 界面入口，插件包里的相对路径，`.html` 结尾；模板构建出来是 `ui/index.html` |
| `ui.mounts` | 有界面时 | 挂在哪：`sidebar`（侧栏，全局功能）、`deviceTab`（设备页的一个标签，针对一台设备），至少一个 |
| `ui.icon` | 否 | 图标，插件包里的相对路径（PNG 或 SVG） |

路径都用 `/` 分隔，不能是绝对路径，不能有 `..`。

`id` 的规则（不合规装不上）：

- 小写字母开头，小写字母或数字结尾
- 只能有小写字母、数字、`.`、`_`、`-`，不能连着两个点
- 最长 64 个字符
- 点号前那一段不能是 Windows 设备名（`con`、`prn`、`aux`、`nul`、`com1`–`com9`、`lpt1`–`lpt9`）
- 推荐反写域名：`com.你的名字.插件名`

## 5. 能用的调用

开发包的函数和这里的调用一一对应（`devices.list()` 就是 `devices.list`，`fs.edit(id, path, oldText, newText)` 就是 `fs.edit`），参数名在开发包里是驼峰（`timeoutSecs`、`maxWidth`），发出去时换成下面的写法。
类型用 TypeScript 写法表示 JSON 的形状，开发包里都能直接导入（`import type { Device, FileText } from "@p2pcli/plugin-sdk"`）。`?` 是可以不写的字段。`DeviceId` 是 `devices.list` 返回的 `id`。

```ts
type DeviceId = string;

// ── 调用（请求）──────────────────────────────────────────────
type Call =
  | { method: "devices.list" }                                                    // 权限 devices.read → Device[]
  | { method: "exec"; device: DeviceId; command: string; cwd?: string; timeout_secs?: number } // 权限 exec → ExecResult，推 stdout/stderr
  | { method: "fs.read"; device: DeviceId; path: string }                         // 权限 fs.read → FileText
  | { method: "fs.list"; device: DeviceId; path: string }                         // 权限 fs.read → DirListing
  | { method: "fs.write"; device: DeviceId; path: string; text: string }          // 权限 fs.write → Saved
  | { method: "fs.edit"; device: DeviceId; path: string; old: string; new: string; all?: boolean } // 权限 fs.write → Saved
  | { method: "files.send"; device: DeviceId; paths: string[]; to?: string }      // 不写 to 要 transfer，写了 to 要 fs.write → TransferInfo，推 progress
  | { method: "files.pull"; device: DeviceId; paths: string[] }                   // 权限 transfer → TransferInfo，推 progress
  | { method: "screen.capture"; device: DeviceId; display?: string; max_width?: number } // 权限 screenshot → ScreenshotInfo
  | { method: "storage.get"; key: string }                                        // 权限 storage → 存的值；没有这个键是 null
  | { method: "storage.set"; key: string; value: unknown }                        // 权限 storage → null
  | { method: "storage.delete"; key: string }                                     // 权限 storage → boolean（删掉了是 true）
  | { method: "storage.keys" }                                                    // 权限 storage → string[]（按字典序）
  | { method: "backup.export" }                                                   // 权限 backup.export → BackupSnapshot
  | { method: "backup.import"; snapshot: BackupSnapshot };                        // 权限 backup.import（每次弹窗）→ ImportSummary

// ── 结果 ──────────────────────────────────────────────────────
interface Device {
  id: DeviceId;            // 设备公钥，其他调用的 device 填它
  name: string;
  platform: string;        // macos / windows / linux / ios / android / harmony，不知道是 ""
  status: "online" | "offline" | "unknown";
  code?: string;           // 9 位设备码，可能没有
  local: boolean;          // 是不是本机
}
interface ExecResult { code: number | null; signal: number | null; timed_out: boolean }
interface FileText { path: string; text: string; size: number; modified: number | null; readonly: boolean } // modified 是毫秒
interface DirListing { path: string; parent: string | null; entries: DirEntry[]; truncated: boolean }
interface DirEntry { name: string; dir: boolean; size: number }                  // 目录在前、文件在后，各自按名字排好
interface Saved { path: string; size: number; replaced: number }                 // fs.edit 替换了几处；fs.write 是 0
interface TransferInfo {
  id: string;
  state: "waiting" | "running" | "done" | "failed" | "cancelled";
  total: number; done: number;   // 字节
  files: number;
  paths: string[];               // 文件在接收方电脑上的完整路径
  error?: string;
}
interface ScreenshotInfo { width: number; height: number; display: string; png: string } // png 是 base64

// backup.export 的结果，也是 backup.import 的参数。时间都是毫秒
interface BackupSnapshot {
  format: "p2pcli-backup";
  version: 1;
  source: { id: DeviceId; name: string; platform: string };   // 导出它的设备
  exported_at: number;
  recent: BackupRecentDevice[];                                // 连接历史，一台设备一项
  remarks: Record<DeviceId, BackupRemarks>;                    // 设备 id → 备注
  trusted: BackupTrustedDevice[];                              // 受信设备：来连本机不用密码
  paired: BackupTrustedDevice[];                               // 配对过的设备
  relays: BackupRelays;                                        // 自己加的中继
}
interface BackupRecentDevice { id: DeviceId; code: string; name: string; platform: string; last_used: number }
interface BackupRemarks { device: string; sessions: Record<string, string> }   // sessions：会话编号 → 备注
interface BackupTrustedDevice { id: DeviceId; name: string; platform: string; added_at: number }
interface BackupRelays {
  include_official: boolean;
  entries: BackupRelayEntry[];
  device_preferred: Record<DeviceId, string>;                  // 设备 id → 优先走的中继（中继 id 或地址）
}
interface BackupRelayEntry {
  id: string;              // 中继编号，不是设备 id
  name: string; url: string;
  token?: string;          // 中继口令，是密码
  tls_fingerprint?: string;
  enabled: boolean; allow_screen: boolean;
  max_screen_mbps?: number; quic_port?: number;
}
interface ImportSummary {   // backup.import 各加了多少
  recent_added: number; remarks_added: number; trusted_added: number;
  paired_added: number; relays_added: number; skipped_self: number;
}

// ── 结果之前推送的事件 ────────────────────────────────────────
type Event =
  | { event: "connecting"; device: DeviceId }      // 还在连设备（对方可能要点同意），约每秒一次
  | { event: "stdout"; data: string }              // 原始字节的 base64，自己解码
  | { event: "stderr"; data: string }
  | { event: "progress"; transfer: TransferInfo };

// ── 错误 ──────────────────────────────────────────────────────
interface CallError {
  code: "not_declared" | "denied" | "invalid_argument" | "no_such_device"
      | "unreachable" | "conflict" | "quota_exceeded" | "failed";
  message: string;          // 给人看的中文说明，可以直接显示
}
```

每个调用的细节：

- `exec`：`timeout_secs` 不写就不限时（最少 1 秒、最多 7 天）。命令交给对方电脑的 shell 解析（macOS、Linux 是登录 shell，Windows 是 PowerShell），先用 `devices.list` 的 `platform` 判断该写哪种命令。命令的输入是空的，不能交互；会问确认的命令要加 `-y` 之类的参数。`cwd` 不写是对方的用户目录。超时会结束命令，结果里 `timed_out` 为 `true`。输出要自己拼起来再解码，一段 `stdout` 可能在多字节字符中间断开。
- `fs.read`：只能读 UTF-8 文本，不超过 5 MB。二进制文件、其他编码会失败，这类文件用 `files.pull`。
- `fs.list`：目录太大时只列一部分，`truncated` 为 `true`。
- `fs.write`：整个覆盖，没有就新建；只用来新建文件或整个重写。原来有 BOM 的会保留。上级目录不存在会失败（不会自动建）；新文件用系统默认权限，已有文件的权限不变。
- `fs.edit`：`old` 必须和文件里一字不差（空格、缩进、换行都算），而且只能出现一次；出现多次就多带几行上下文让它唯一，或者确实要全换才传 `all: true`。文件用 CRLF 换行时，传 LF 的原文也能对上。写回时文件被别人改过会返回 `conflict`。
- `files.send`：`paths` 是本机的绝对路径。`to` 不写放进对方的收件目录，不会覆盖已有文件，只要 `transfer` 权限；写了 `to` 会覆盖同名文件，要 `fs.write` 权限（每台设备第一次用时弹窗）。
- `files.pull`：文件一律放进本机收件目录下以插件 `id` 命名的文件夹，插件不能指定本机目录；同名文件会覆盖这个插件以前拉过的。结果的 `paths` 就是文件在本机上的位置。
- 本机：`devices.list` 第一项是本机（`local: true`）。对本机能用 `exec`、`fs.read`、`fs.list`、`fs.write`、`fs.edit`；`exec` 在本机和在别的设备上一样（同样的 shell、目录、超时、取消），第一次用同样弹窗确认。对本机用 `fs.read`、`fs.list`，每个插件第一次也会弹窗确认一次（读别的设备不弹）。对本机用 `files.send`、`files.pull`、`screen.capture` 会返回 `invalid_argument`。
- 取消调用：`exec` 的命令会被结束；已经开始的传输不会停，文件照传。
- `screen.capture`：每次都会弹窗问用户，不要循环调用。
- `backup.export`：读出本机的连接历史、备注、受信和配对名单、中继设置。不含记住的设备密码、私钥、缓存的会话、壁纸、位置；**中继口令（`token`）会带上**，存或发出去之前插件必须自己加密。
- `backup.import`：把快照合进本机，**只加不改**：本机没有的设备、备注、中继才加，已有的一律不动，从不删；指向本机自己的条目跳过（计入 `skipped_self`）。每次都弹窗，窗里列出导入后连本机不用密码的设备。快照 `format` 不是 `p2pcli-backup`、`version` 不是 `1`、任一列表超过 5000 项、整个超过 5 MB 时报 `invalid_argument`。
- 几份快照可以先拼成一份再导入：列表按每项的 `id` 去重拼起来，`remarks`、`device_preferred` 按键合并。
- 路径：都是**那台设备上**的路径。可以写绝对路径、`~` 开头的路径，或者相对路径（从那台设备的用户目录算起）。Windows 写 `C:\Users\...` 或 `~\...`。

## 6. 权限

| 清单里写 | 允许 | 怎么放行 |
| --- | --- | --- |
| `devices.read` | 列设备、看在线状态 | 声明了就给 |
| `storage` | 读写插件自己的数据 | 声明了就给 |
| `notify` | 发系统通知（只在界面那头用） | 声明了就给 |
| `fs.read` | 读文件、列目录 | 别的设备：安装时用户同意；**本机**：第一次读时弹窗确认一次 |
| `transfer` | 发文件、拉文件 | 安装时用户同意 |
| `remote.call` | 调用对方设备上同一个插件的被控端部分（阶段 2 才有对应调用） | 安装时用户同意 |
| `network:<域名>` | 访问这个外网域名（只在界面那头用） | 安装时用户同意 |
| `fs.write` | 写、改文件；`files.send` 带 `to` 也要它 | 每台设备第一次用时弹窗确认 |
| `exec` | 跑命令 | 每台设备第一次用时弹窗确认 |
| `screenshot` | 截屏 | 每次弹窗确认 |
| `backup.export` | 读出本机设备名单、备注、中继设置（含中继口令） | 安装时用户同意 |
| `backup.import` | 往本机导入设备名单、备注、中继；可能让别的设备连本机不用密码 | 每次弹窗确认 |

`network:` 后面是一个完整域名，比如 `network:api.github.com`；至少两段，不收 `localhost` 和 IP 地址，不支持通配符、端口、路径。要访问几个域名就写几条。只能用 `fetch`/`XMLHttpRequest` 以 `https://` 访问；不能从这些域名加载脚本、样式、图片（界面只能加载自己包里的文件）。

“安装时用户同意”指用户启用插件时看过权限说明并确认。`notify` 没声明时 `ui.notify` 不会报错，通知会被悄悄丢掉。

## 7. 错误怎么处理

| `code` | 什么时候 | 插件该怎么做 |
| --- | --- | --- |
| `not_declared` | 清单里没声明这个权限 | 这是插件的 bug：把权限加进清单，不要重试 |
| `denied` | 用户在弹窗里拒绝了 | 告诉用户这一步需要他同意，不要自动重试 |
| `invalid_argument` | 参数不对（比如 `fs.edit` 的 `old` 为空、找不到或出现多次） | 修正参数；`fs.edit` 要先 `fs.read` 再算 `old` |
| `no_such_device` | `device` 不是已知设备的 `id` | 重新 `devices.list` 拿 `id` |
| `unreachable` | 连不上设备（离线、对方拒绝连接） | 显示设备离线，让用户稍后再试 |
| `conflict` | `fs.edit` 时文件被别人改过 | 重新 `fs.read`，在新内容上重新算 `old`/`new` 再改 |
| `quota_exceeded` | 插件存的数据超过上限 | 删掉不用的键，或者少存一点 |
| `failed` | 其他错误 | 把 `message` 显示给用户 |

## 8. 存储

- 每个插件一份键值存储，值可以是任意 JSON。
- 键：不能为空，最长 256 字节，不能有控制字符。
- 全部数据加起来最多 5 MB（按存成 JSON 以后的大小算）。
- 数据存在 P2PCLI 数据目录的 `modules/<插件 id>/storage.json`。用户在设置里清除插件数据，或运行 `p2pcli plugin purge <插件 id>`，这些数据会被删掉。
- 适合存插件的设置、上次的结果；不适合存大文件。

## 9. 常见任务的做法

**在几台设备上跑同一条命令**（权限：`devices.read`、`exec`）

1. `devices.list`，留下 `status` 为 `online` 的设备。
2. 按 `platform` 给每台准备命令（Windows 用 PowerShell 写法）。
3. 对每台发一个 `exec`，可以并行；每台单独处理错误，一台失败不影响别的。
4. 第一次对每台设备用 `exec` 会弹窗，提前告诉用户会弹几次。

**读一个日志文件的最后几行**（权限：`fs.read`）

- 小于 5 MB 的文本：`fs.read` 后自己截取最后几行。
- 可能很大：改用 `exec` 跑 `tail -n 100`（Windows 用 `Get-Content -Tail 100`），这时要声明 `exec`。

**安全地改一个配置文件**（权限：`fs.read`、`fs.write`）

1. `fs.read` 拿到当前内容。
2. 找出要改的那一段作为 `old`（要唯一），算出 `new`。
3. `fs.edit`。收到 `conflict` 就回到第 1 步。

**记住用户的选择**（权限：`storage`）

- `storage.set` 存，`storage.get` 读；读到 `null` 表示还没存过，用默认值。

**拉回一个文件给用户看**（权限：`transfer`）

- `files.pull`；看 `progress` 事件更新进度，结果的 `paths` 就是文件在本机上的位置。

**备份、同步设备名单**（权限：`backup.export`、`backup.import`，存到外面再加 `network:<域名>`）

1. `backup.export()` 拿到快照。
2. 快照里有中继口令：先加密（比如用户设的口令派生密钥，Web Crypto 的 AES-GCM），再存到 `storage` 或上传。不要明文存、明文发。
3. 恢复时解密，几份快照按 `id` 去重拼成一份，`backup.import(snapshot)`。会弹窗，用户拒绝是 `denied`，不要自动重试。
4. 把结果 `ImportSummary` 告诉用户（加了几台设备、几台受信）。

## 10. 交付前检查

- [ ] 清单 `id` 符合第 4 节的规则，`ui.entry` 指向构建出来的 html
- [ ] 用到的每个调用，权限都在 `permissions` 里；没有多余的权限
- [ ] 所有 `device` 参数都来自 `devices.list` 的 `id`
- [ ] 每个调用都处理了错误，`denied` 和 `unreachable` 有给用户看的提示
- [ ] `exec` 的命令区分了 Windows 和 macOS/Linux
- [ ] 改文件用的是 `fs.edit`，处理了 `conflict`
- [ ] 没有循环调用 `screen.capture`，没有对同一台设备反复触发确认弹窗
- [ ] 脚本、样式、图片、字体都打进了插件包，没有外链；联网只用 `fetch` 访问清单里的 `https://` 域名
- [ ] 没有用到第 0 节里“还没有”的东西

## 11. 不要这样做

- 用 `exec` 去做 `fs.read`/`fs.list` 就能做的事（多要了一个危险权限）。
- 把设备名当 `device` 传（设备可能重名，也可能改名）。
- 收到 `denied` 后马上重试（用户会被反复弹窗）。
- 在 `storage` 里存密码、令牌这类机密（`backup.export` 的快照也算，存之前先加密）。
- 反复调用 `backup.import`（每次都弹窗）。
- 自己发明开发包里没有的函数，或者绕过开发包自己往 `window.parent` 发消息。
