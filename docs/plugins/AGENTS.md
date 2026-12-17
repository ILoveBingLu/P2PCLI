# P2PCLI 插件：给 AI Agent 的说明

你（AI Agent）要替用户写、改或排查一个 P2PCLI 插件时，先把这份从头读到尾。这里是插件能做什么、必须怎么做的唯一依据。
本文没写到的能力一律当作**不存在**，不要猜，也不要自己编 API。

- 接口版本：`apiVersion: 1`
- 完整接口参考（每个字段的说明和 JSON 示例）：[api.md](api.md)
- 给人看的入门：[README.md](README.md)
- 接口的源代码（以它为准）：`crates/core/src/plugin_api/mod.rs`

## 0. 现在做到哪一步了（先看这里）

| 部分 | 状态 | 对你意味着什么 |
| --- | --- | --- |
| 后端接口 v1（本文第 4 节的调用） | 已定稿，正在实现 | 可以按本文写调用 |
| 插件开关、启停、清数据（`p2pcli plugin ...`） | 已有 | 可以用命令行看插件状态 |
| 清单文件 `plugin.json` | **草案** | 字段可能还会改，以本文更新为准 |
| 前端开发包 `@p2pcli/plugin-sdk`、`@p2pcli/plugin-ui` | **还没有** | 不要 `npm install` 它们，也不要假设它们的函数名 |
| 项目模板 `npm create p2pcli-plugin` | **还没有** | 不要运行 |
| 安装插件包、侧栏和设备详情页挂载点 | **还没有**（阶段 1） | 现在还装不进 P2PCLI |
| 被控端插件（QuickJS）、`remote.call` | **还没有**（阶段 2） | 权限名已占位，没有对应调用 |
| 后台定时任务 | **还没有**（阶段 3） | 不要写依赖后台常驻的逻辑 |

用户让你做的事要用到“还没有”的部分时，直接告诉用户这部分还没做好，不要绕路实现。

## 1. 硬规则

1. **只能用网页技术**：HTML、CSS、JavaScript/TypeScript。不能带可执行程序、不能调 Node 的 `child_process`、不能写 Python 脚本让插件去跑。要在电脑上跑命令，只能用 `exec` 调用，而且要声明 `exec` 权限。
2. **只在桌面端**（Mac、Windows、Linux）。不要为手机写任何东西。
3. **用到的权限必须写进清单**。没声明的调用会直接失败（`not_declared`），不会弹窗问用户。
4. **只申请用得到的权限**。能用 `fs.read` 就不要申请 `fs.write`，能读文件就不要用 `exec` 去 `cat`。
5. **设备只认 `id`**。`device` 参数必须是 `devices.list` 返回的 `id`（设备公钥），原样传回去。不要用设备名、设备码，也不要自己拼。
6. **不要假设调用一定成功**。用户随时可能拒绝，设备随时可能离线；每个调用都要处理错误（第 6 节）。
7. **不碰别人的数据**。插件只能用 `storage.*` 存自己的数据，不要往用户文件里写自己的配置。
8. **不要联网**，除非清单里写了 `network:<域名>`，而且只访问这些域名。
9. **改用户文件用 `fs.edit`，不要“读出来改完整个写回去”**。`fs.edit` 会核对文件在这期间有没有被别人改过；`fs.write` 会整个覆盖。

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
- 中途取消调用（关掉界面、放弃等待），对方电脑上正在跑的命令会被结束。
- 插件和主程序之间怎么传消息（JS 那一层怎么写）**还没定**；本文描述的是消息里的 JSON。

## 3. 清单 `plugin.json`（草案）

```json
{
  "id": "com.example.disk-watch",
  "name": "磁盘监控",
  "version": "1.0.0",
  "apiVersion": 1,
  "permissions": ["devices.read", "exec", "storage"],
  "ui": {
    "sidebar": "ui/index.js#Sidebar",
    "deviceTab": "ui/index.js#DeviceTab"
  }
}
```

`id` 的规则（不合规装不上）：

- 小写字母开头，小写字母或数字结尾
- 只能有小写字母、数字、`.`、`_`、`-`，不能连着两个点
- 最长 64 个字符
- 点号前那一段不能是 Windows 设备名（`con`、`prn`、`aux`、`nul`、`com1`–`com9`、`lpt1`–`lpt9`）
- 推荐反写域名：`com.你的名字.插件名`

## 4. 能用的调用

类型用 TypeScript 写法表示 JSON 的形状。`?` 是可以不写的字段。`DeviceId` 是 `devices.list` 返回的 `id`。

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
  | { method: "storage.keys" };                                                   // 权限 storage → string[]（按字典序）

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
- `fs.write`：整个覆盖，没有就新建；只用来新建文件或整个重写。原来有 BOM 的会保留。
- `fs.edit`：`old` 必须和文件里一字不差（空格、缩进、换行都算），而且只能出现一次；出现多次就多带几行上下文让它唯一，或者确实要全换才传 `all: true`。文件用 CRLF 换行时，传 LF 的原文也能对上。写回时文件被别人改过会返回 `conflict`。
- `files.send`：`paths` 是本机的绝对路径。`to` 不写放进对方的收件目录，不会覆盖已有文件，只要 `transfer` 权限；写了 `to` 会覆盖同名文件，要 `fs.write` 权限（每台设备第一次用时弹窗）。
- `files.pull`：文件一律放进本机收件目录下以插件 `id` 命名的文件夹，插件不能指定本机目录；同名文件会覆盖这个插件以前拉过的。结果的 `paths` 就是文件在本机上的位置。
- 本机：`devices.list` 第一项是本机（`local: true`）。对本机只能用 `fs.read`、`fs.list`、`fs.write`、`fs.edit`；对本机用 `exec`、`files.send`、`files.pull`、`screen.capture` 会返回 `invalid_argument`。
- 取消调用：`exec` 的命令会被结束；已经开始的传输不会停，文件照传。
- `screen.capture`：每次都会弹窗问用户，不要循环调用。
- 路径：都是**那台设备上**的路径。可以写绝对路径、`~` 开头的路径，或者相对路径（从那台设备的用户目录算起）。Windows 写 `C:\Users\...` 或 `~\...`。

## 5. 权限

| 清单里写 | 允许 | 怎么放行 |
| --- | --- | --- |
| `devices.read` | 列设备、看在线状态 | 声明了就给 |
| `storage` | 读写插件自己的数据 | 声明了就给 |
| `notify` | 发系统通知（只在界面那头用） | 声明了就给 |
| `fs.read` | 读文件、列目录 | 安装时用户同意 |
| `transfer` | 发文件、拉文件 | 安装时用户同意 |
| `remote.call` | 调用对方设备上同一个插件的被控端部分（阶段 2 才有对应调用） | 安装时用户同意 |
| `network:<域名>` | 访问这个外网域名（只在界面那头用） | 安装时用户同意 |
| `fs.write` | 写、改文件；`files.send` 带 `to` 也要它 | 每台设备第一次用时弹窗确认 |
| `exec` | 跑命令 | 每台设备第一次用时弹窗确认 |
| `screenshot` | 截屏 | 每次弹窗确认 |

`network:` 后面是一个完整域名，比如 `network:api.github.com`；至少两段，不收 `localhost` 和 IP 地址，不支持通配符、端口、路径。要访问几个域名就写几条。

## 6. 错误怎么处理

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

## 7. 存储

- 每个插件一份键值存储，值可以是任意 JSON。
- 键：不能为空，最长 256 字节，不能有控制字符。
- 全部数据加起来最多 5 MB（按存成 JSON 以后的大小算）。
- 数据存在 P2PCLI 数据目录的 `modules/<插件 id>/storage.json`。用户在设置里清除插件数据，或运行 `p2pcli plugin purge <插件 id>`，这些数据会被删掉。
- 适合存插件的设置、上次的结果；不适合存大文件。

## 8. 常见任务的做法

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

## 9. 交付前检查

- [ ] 清单 `id` 符合第 3 节的规则
- [ ] 用到的每个调用，权限都在 `permissions` 里；没有多余的权限
- [ ] 所有 `device` 参数都来自 `devices.list` 的 `id`
- [ ] 每个调用都处理了错误，`denied` 和 `unreachable` 有给用户看的提示
- [ ] `exec` 的命令区分了 Windows 和 macOS/Linux
- [ ] 改文件用的是 `fs.edit`，处理了 `conflict`
- [ ] 没有循环调用 `screen.capture`，没有对同一台设备反复触发确认弹窗
- [ ] 没有用到第 0 节里“还没有”的东西

## 10. 不要这样做

- 用 `exec` 去做 `fs.read`/`fs.list` 就能做的事（多要了一个危险权限）。
- 把设备名当 `device` 传（设备可能重名，也可能改名）。
- 收到 `denied` 后马上重试（用户会被反复弹窗）。
- 在 `storage` 里存密码、令牌这类机密。
- 自己发明 `p2p.xxx()` 这样的 JS 函数并当作已有接口使用。
