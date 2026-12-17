# 插件后端接口（第 1 版）

插件只在桌面端有，只用网页技术写，不带本机可执行程序，装的是打包好的成品。插件界面跑在隔离的 iframe 里，经消息桥调用 P2PCLI；以后插件还可以有一部分装在被控端，跑在 QuickJS 里（阶段 2）。两条路最后都落到同一套调用上，就是这份文档写的东西。代码在 `crates/core/src/plugin_api/`。

这里写的是线上的 JSON：一次调用是一个 JSON 对象，`method` 是方法名，其余字段是参数；结果是 JSON；调用过程中推给插件的事件是带 `event` 字段的 JSON 对象。JS 那层的写法（怎么发调用、怎么收事件、请求和回复怎么对上号、怎么取消）还没定。

版本：清单里写 `"apiVersion": 1`。同一个版本里只加不改：可以加新调用、给结果加可选字段；改名、删字段、改语义要出第 2 版，第 1 版继续留着。

## 插件标识

插件标识例如 `com.example.disk-watch`，同时是插件数据目录的名字，所以规则比较严：

- 只能有小写字母、数字、`.`、`_`、`-`
- 小写字母开头，小写字母或数字结尾
- 不能有 `..`
- 不超过 64 个字符
- 第一个点之前的部分不能是 Windows 设备名：`con`、`prn`、`aux`、`nul`、`com1`–`com9`、`lpt1`–`lpt9`（所以 `nul.plugin` 也不行）

## 权限

清单的 `permissions` 里写下面的字符串。名字定了就不改。没写进清单的权限，调用直接被拒（`not_declared`），不会弹窗问用户。

| 清单里写 | 允许做什么 | 怎么放行 |
| --- | --- | --- |
| `devices.read` | 列设备、看在线状态 | 声明了就给 |
| `storage` | 读写插件自己的数据 | 声明了就给 |
| `notify` | 发系统通知（只在界面那头用，后端没有对应调用） | 声明了就给 |
| `fs.read` | 读文件、列目录 | 对别的设备：安装时用户同意过就给；对**本机**：每个插件第一次读时弹窗确认一次，允许后记住 |
| `transfer` | 发文件、拉文件 | 安装时用户同意过就给 |
| `remote.call` | 调用对方设备上同一个插件的被控端部分（阶段 2 才有对应调用） | 安装时用户同意过就给 |
| `network:<域名>` | 访问这个外网域名（只在界面那头用，后端不经手） | 安装时用户同意过就给 |
| `fs.write` | 写、改文件 | 每台设备第一次用时弹窗确认 |
| `exec` | 跑命令 | 每台设备第一次用时弹窗确认 |
| `screenshot` | 截屏 | 每次都弹窗确认 |
| `backup.export` | 读出本机的设备名单、备注、中继设置（`backup.export`） | 安装时用户同意过就给 |
| `backup.import` | 往本机导入设备名单、备注、中继设置（`backup.import`）；可能让别的设备连本机不用密码 | 每次都弹窗确认 |

`network:<域名>` 的规则：

- 一个域名一条，例如 `network:api.example.com`；不支持通配符、端口、路径
- 要完整域名：至少两段，最后一段不能全是数字，所以 `localhost`、IP 地址都不行
- 域名总长不超过 253 个字符；按点分成的每一段非空、不超过 63 个字符，只含 ASCII 字母、数字和 `-`，不以 `-` 开头或结尾
- 大写会转成小写：`network:API.Example.com` 存成 `network:api.example.com`
- 不合规的权限字符串解析失败
- 只管界面那头的 `fetch`/`XMLHttpRequest`（CSP 的 `connect-src`），只能 `https://`；不能从这些域名加载脚本、样式、图片

插件界面的每个文件都带 CSP：所有来源都只有这个插件自己的路径前缀（`p2pplugin://localhost/<插件 id>/`、`http://p2pplugin.localhost/<插件 id>/`），
所以脚本、样式、图片、字体、wasm 只能从自己包里加载，碰不到别的插件的文件；不能嵌别的网页，表单不能提交（`form-action 'none'`），`connect-src` 只多出 `network:` 的域名。

## 调用

`device` 参数一律填 `devices.list` 返回的 `id`（设备公钥），按原样精确匹配，不认设备名、设备码，也不做模糊匹配。

`devices.list` 的第一项是本机（`local: true`）。对本机能用 `exec`、`fs.read`、`fs.list`、`fs.write`、`fs.edit`（对本机 `fs.read`、`fs.list` 每个插件第一次用时弹窗确认一次）；`files.send`、`files.pull`、`screen.capture` 只能对别的设备用，对本机用返回 `invalid_argument`（在问用户之前就拒掉）。

字段名都是小写加下划线（`timeout_secs`、`max_width`）。标“可选”的参数可以不写。结果里有的字段是“可能为 null”（字段一定在，值可能是 `null`），有的是“可能没有”（没值时整个字段不出现），下面分开标了。

下面例子里的设备 id 都用这一个：`9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57`。

### devices.list

列出知道的设备。权限 `devices.read`。没有参数。

结果是设备数组，每项：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | string | 设备公钥，其他调用的 `device` 填它 |
| `name` | string | 设备名 |
| `platform` | string | `macos` / `windows` / `linux` / `ios` / `android` / `harmony`，不知道是空字符串 |
| `status` | string | `online` / `offline` / `unknown`（还没探测或不知道） |
| `code` | string，可能没有 | 9 位设备码；连接历史里没有就不出现 |
| `local` | bool | 是不是本机 |

```json
{ "method": "devices.list" }
```

```json
[
  {
    "id": "1d0b7e3a92c4f5168e2a6b0c4d8f1e3a5c7b9d0e2f4a6c8b1d3e5f7a9c0b2d4e",
    "name": "这台笔记本",
    "platform": "windows",
    "status": "online",
    "local": true
  },
  {
    "id": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57",
    "name": "书房的 Mac mini",
    "platform": "macos",
    "status": "online",
    "code": "482913657",
    "local": false
  }
]
```

### exec

在设备上跑一条命令。权限 `exec`。本机也能用，和别的设备一样：同样的 shell、工作目录、超时和取消，第一次用同样弹窗确认。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `device` | string | 是 | 设备 id |
| `command` | string | 是 | 要跑的命令 |
| `cwd` | string | 可选 | 工作目录 |
| `timeout_secs` | number | 可选 | 超时秒数，最少 1 秒、最多 7 天；不写就不限时，一直等到命令结束 |

事件：连设备时 `connecting`（本机不连，没有）；输出随到随发 `stdout`、`stderr`。

结果：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `code` | number，可能为 null | 退出码；被信号结束、超时时可能为 null |
| `signal` | number，可能为 null | 结束它的信号 |
| `timed_out` | bool | 是不是超时了 |

命令退出码不是 0 不算调用失败，看 `code`。取消调用会结束那台设备上正在跑的命令。

```json
{ "method": "exec", "device": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "command": "uname -s", "cwd": "/Users/me", "timeout_secs": 30 }
```

```json
{ "event": "stdout", "data": "RGFyd2luCg==" }
```

```json
{ "code": 0, "signal": null, "timed_out": false }
```

### fs.read

读 UTF-8 文本文件，不超过 5 MB。权限 `fs.read`；读本机时每个插件第一次弹窗确认一次（和 `fs.list` 共用这次确认）。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `device` | string | 是 | 设备 id |
| `path` | string | 是 | 文件路径 |

结果：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `path` | string | 规范化以后的完整路径 |
| `text` | string | 文件内容 |
| `size` | number | 字节数 |
| `modified` | number，可能为 null | 修改时间，毫秒 |
| `readonly` | bool | 是不是只读 |

```json
{ "method": "fs.read", "device": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "path": "/Users/me/project/notes.md" }
```

```json
{ "path": "/Users/me/project/notes.md", "text": "# 待办\n- 换硬盘\n", "size": 21, "modified": 1765958400000, "readonly": false }
```

### fs.list

列目录。权限 `fs.read`；列本机目录时每个插件第一次弹窗确认一次（和 `fs.read` 共用）。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `device` | string | 是 | 设备 id |
| `path` | string | 是 | 目录路径 |

结果：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `path` | string | 目录的完整路径 |
| `parent` | string，可能为 null | 上一级目录 |
| `entries` | 数组 | 每项 `{ name: string, dir: bool, size: number }`；`size` 是文件字节数，目录是 0；目录在前、文件在后，各自按名字排好 |
| `truncated` | bool | 太多了只列了一部分 |

```json
{ "method": "fs.list", "device": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "path": "/Users/me/project" }
```

```json
{
  "path": "/Users/me/project",
  "parent": "/Users/me",
  "entries": [
    { "name": "src", "dir": true, "size": 0 },
    { "name": "notes.md", "dir": false, "size": 21 }
  ],
  "truncated": false
}
```

### fs.write

整个写入文本文件，没有就新建；原来有 BOM 的保留。权限 `fs.write`。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `device` | string | 是 | 设备 id |
| `path` | string | 是 | 文件路径 |
| `text` | string | 是 | 新的全部内容 |

结果：`{ path: string, size: number, replaced: number }`，`fs.write` 的 `replaced` 总是 0。

```json
{ "method": "fs.write", "device": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "path": "/Users/me/project/notes.md", "text": "# 待办\n" }
```

```json
{ "path": "/Users/me/project/notes.md", "size": 9, "replaced": 0 }
```

### fs.edit

按原文替换。`old` 必须在文件里正好出现一次；`all` 为 true 时全部替换。写回前核对文件在读出来以后没被别人改过，改过就报 `conflict`，不盖掉。权限 `fs.write`。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `device` | string | 是 | 设备 id |
| `path` | string | 是 | 文件路径 |
| `old` | string | 是 | 原文 |
| `new` | string | 是 | 换成什么 |
| `all` | bool | 可选，默认 false | 替换全部出现的地方 |

结果：同 `fs.write`，`replaced` 是替换了几处。

```json
{ "method": "fs.edit", "device": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "path": "/Users/me/project/notes.md", "old": "换硬盘", "new": "换 2 TB 硬盘" }
```

```json
{ "path": "/Users/me/project/notes.md", "size": 27, "replaced": 1 }
```

### files.send

把本机文件发到设备上。不写 `to` 要 `transfer` 权限；写了 `to` 会覆盖对方的同名文件，等于写文件，要 `fs.write` 权限（每台设备第一次用时弹窗确认）。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `device` | string | 是 | 设备 id |
| `paths` | string 数组 | 是 | 本机文件或文件夹的绝对路径 |
| `to` | string | 可选 | 放到对方的这个目录，不存在会建，同名文件会被覆盖；不写放进对方收件目录，重名自动加编号、不覆盖 |

事件：`connecting`、`progress`。

结果是传输信息：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | string | 传输 id |
| `state` | string | `waiting`（等对方同意）/ `running` / `done` / `failed` / `cancelled` |
| `total` | number | 一共多少字节 |
| `done` | number | 已经传了多少字节 |
| `files` | number | 文件数 |
| `paths` | string 数组 | 文件在接收方电脑上的完整路径（第一层每一项） |
| `error` | string，可能没有 | 出错原因 |

```json
{ "method": "files.send", "device": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "paths": ["C:\\Users\\me\\报告.pdf"] }
```

```json
{ "event": "progress", "transfer": { "id": "a41f09c2", "state": "running", "total": 2097152, "done": 1048576, "files": 1, "paths": ["/Users/me/Downloads/P2PCLI/报告.pdf"] } }
```

```json
{ "id": "a41f09c2", "state": "done", "total": 2097152, "done": 2097152, "files": 1, "paths": ["/Users/me/Downloads/P2PCLI/报告.pdf"] }
```

### files.pull

把设备上的文件拉到本机收件目录下以插件 id 命名的文件夹。权限 `transfer`。插件不能指定本机目录，免得覆盖本机的文件；同名文件只会覆盖这个插件以前拉过的。结果里的 `paths` 就是文件在本机上的位置。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `device` | string | 是 | 设备 id |
| `paths` | string 数组 | 是 | 对方电脑上的文件或文件夹路径 |

事件、结果：同 `files.send`。`paths` 是本机上的完整路径。

```json
{ "method": "files.pull", "device": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "paths": ["/Users/me/project/out.log"] }
```

```json
{ "id": "5be7d310", "state": "done", "total": 18432, "done": 18432, "files": 1, "paths": ["C:\\Users\\me\\Downloads\\P2PCLI\\com.example.disk-watch\\out.log"] }
```

### screen.capture

截设备一张屏幕。权限 `screenshot`，每次都弹窗确认。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `device` | string | 是 | 设备 id |
| `display` | string | 可选 | 截哪块屏幕 |
| `max_width` | number | 可选 | 图片最大宽度 |

事件：`connecting`。

结果：`{ width: number, height: number, display: string, png: string }`，`png` 是 PNG 的 base64。

```json
{ "method": "screen.capture", "device": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "max_width": 1280 }
```

```json
{ "width": 1280, "height": 800, "display": "1", "png": "iVBORw0KGgoAAAANSUhEUgAABQAAAAMgCAIAAAD…" }
```

### storage.get

读插件自己存的一项。权限 `storage`。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `key` | string | 是 | 键 |

结果：存的值（任意 JSON）；没有是 `null`。存进去的值本身是 `null` 时也返回 `null`，分不出来。

```json
{ "method": "storage.get", "key": "watch.paths" }
```

```json
["/Users/me/project", "/Volumes/Data"]
```

### storage.set

存一项，已有的盖掉。权限 `storage`。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `key` | string | 是 | 键 |
| `value` | 任意 JSON | 是 | 值 |

结果是 `null`。存进去以后超过总量上限报 `quota_exceeded`，这次不保存，原来的数据不动。

```json
{ "method": "storage.set", "key": "watch.paths", "value": ["/Users/me/project", "/Volumes/Data"] }
```

### storage.delete

删一项。权限 `storage`。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `key` | string | 是 | 键 |

结果是布尔值：删掉了是 `true`，本来就没有是 `false`。

```json
{ "method": "storage.delete", "key": "watch.paths" }
```

### storage.keys

列出存了哪些键。权限 `storage`。没有参数。

结果：键的数组，按字典序（按 Unicode 码点）。

```json
{ "method": "storage.keys" }
```

```json
["last.run", "watch.paths"]
```

### backup.export

读出本机的连接历史、备注、受信和配对名单、中继设置，给备份、同步类插件用。权限 `backup.export`。没有参数，不碰别的设备。

结果是一份快照（`BackupSnapshot`），也是 `backup.import` 的参数：

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `format` | string | 固定是 `p2pcli-backup` |
| `version` | number | 现在是 `1` |
| `source` | 对象 | 导出它的设备：`{ id, name, platform }` |
| `exported_at` | number | 导出时间，毫秒 |
| `recent` | 数组 | 连接历史，一台设备一项：`{ id, code, name, platform, last_used }`；`code` 是最近用的设备码，`last_used` 是毫秒 |
| `remarks` | 对象 | 设备 id → `{ device, sessions }`：`device` 是设备备注（没有是空字符串），`sessions` 是 会话编号 → 会话备注 |
| `trusted` | 数组 | 受信设备（来连本机不用密码、不弹窗）：`{ id, name, platform, added_at }`，`added_at` 是毫秒 |
| `paired` | 数组 | 配对过的设备（能在后台看在线和自己的会话列表，开终端照常要同意），字段同 `trusted` |
| `relays` | 对象 | 自己加的中继：`{ include_official, entries, device_preferred }` |

`relays` 里：

- `include_official`：bool，用不用官方中继保底。
- `entries`：中继数组，每项 `{ id, name, url, token?, tls_fingerprint?, enabled, allow_screen, max_screen_mbps?, quic_port? }`。`id` 是中继编号（不是设备 id）；`token` 是中继口令，**是密码**；`tls_fingerprint` 是自签证书的 SHA-256 指纹；`allow_screen` 是远程画面能不能走它；带 `?` 的字段可能没有。
- `device_preferred`：设备 id → 连它时优先走的中继（中继的 `id` 或地址）。

列表的每项都带 `id`（`recent`、`trusted`、`paired` 是设备 id，`relays.entries` 是中继编号），对象都按设备 id 索引：几台设备导出的快照可以按 `id` 去重拼起来、对象按键合并，再整个交给 `backup.import`。

不导出：记住的设备连接密码、本机私钥和身份、缓存的会话列表、壁纸、设备位置。**中继口令会导出**（中继要靠它才能用），插件要把快照加密后再存或发出去。

```json
{ "method": "backup.export" }
```

```json
{
  "format": "p2pcli-backup",
  "version": 1,
  "source": { "id": "1d0b7e3a92c4f5168e2a6b0c4d8f1e3a5c7b9d0e2f4a6c8b1d3e5f7a9c0b2d4e", "name": "这台笔记本", "platform": "windows" },
  "exported_at": 1765958400000,
  "recent": [
    { "id": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "code": "482913657", "name": "书房的 Mac mini", "platform": "macos", "last_used": 1765950000000 }
  ],
  "remarks": {
    "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57": { "device": "编译机", "sessions": { "3": "跑测试" } }
  },
  "trusted": [
    { "id": "9f3c1a7e5b2d48c6a0e1f7b3d9c5a2e84b6f0d1c3a5e7b9d2f4a6c8e0b1d3f57", "name": "书房的 Mac mini", "platform": "macos", "added_at": 1765000000000 }
  ],
  "paired": [],
  "relays": {
    "include_official": true,
    "entries": [
      { "id": "https://relay.example.com:443", "name": "relay.example.com", "url": "https://relay.example.com", "token": "…", "enabled": true, "allow_screen": true }
    ],
    "device_preferred": {}
  }
}
```

### backup.import

把一份快照合进本机。权限 `backup.import`，**每次都弹窗确认**：导入的受信设备以后连本机不用密码，确认窗里会列出各要加多少条，以及（每列最多 30 项）导入后连本机不用密码的设备、算配对过的设备、要加的中继地址、哪台设备改走哪个中继。

| 参数 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `snapshot` | 对象 | 是 | `backup.export` 的结果（可以是几份拼起来的） |

合并规则（只加不改，从不删、从不盖掉本机已有的）：

- 指向本机自己的条目（设备 id 是本机的）一律跳过，记在 `skipped_self`。
- `recent`：本机连接历史里没有的设备加进来（要有设备码，而且这个设备码没被别的设备占着）；已有的设备只补空着的名字、系统。
- `remarks`：设备备注只在本机没写过时补上；会话备注只补本机没有的会话编号；已有的备注一条都不盖。
- `trusted`、`paired`：名单里没有的设备加进来，已有的不动。
- `relays`：地址和编号都没有的中继加进来；`device_preferred` 只补本机没设过的设备；`include_official` 不动。加了中继会按新设置重新连一下网络。
- 缺的字段按空值算；名字去掉控制字符、最长 64 个字；备注最长 80 个字。

问用户之前先查快照，不合规报 `invalid_argument`：`format` 不是 `p2pcli-backup`、`version` 不是 `1`、任一列表或对象超过 5000 项（会话备注合计也是 5000 条）、整个快照序列化后超过 5 MB、设备 id 不是合法的设备公钥、中继地址不是 http(s)。

结果（`ImportSummary`）：各加了多少。

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `recent_added` | number | 新加进连接历史的设备 |
| `remarks_added` | number | 新加的备注，设备备注和会话备注各算一条 |
| `trusted_added` | number | 新加的受信设备 |
| `paired_added` | number | 新加的配对过的设备 |
| `relays_added` | number | 新加的中继，加上新加的设备优先中继 |
| `skipped_self` | number | 指向本机自己、跳过的条目 |

同一份快照再导一遍，各项都是 0（`skipped_self` 除外）。

```json
{ "method": "backup.import", "snapshot": { "format": "p2pcli-backup", "version": 1, "source": { "id": "…", "name": "这台笔记本", "platform": "windows" }, "exported_at": 1765958400000, "recent": [], "remarks": {}, "trusted": [], "paired": [], "relays": { "include_official": true, "entries": [], "device_preferred": {} } } }
```

```json
{ "recent_added": 3, "remarks_added": 5, "trusted_added": 2, "paired_added": 2, "relays_added": 1, "skipped_self": 1 }
```

## 事件

事件在结果之前推给插件，每个都有 `event` 字段。

| `event` | 其他字段 | 什么时候发 | 哪些调用会发 |
| --- | --- | --- | --- |
| `connecting` | `device`：设备 id | 还在连设备（对方可能要点同意），大约每秒一次 | 碰设备的调用 |
| `stdout` | `data`：原始字节的 base64 | 命令的一段标准输出 | `exec` |
| `stderr` | `data`：原始字节的 base64 | 命令的一段标准错误 | `exec` |
| `progress` | `transfer`：传输信息，字段同 `files.send` 的结果 | 传输进度 | `files.send`、`files.pull` |

`stdout`、`stderr` 是按到达切的块，不保证按行切，也可能把一个多字节字符切开，要自己拼。

## 错误

调用失败时插件拿到：

```json
{ "code": "no_such_device", "message": "没有这台设备" }
```

`code` 稳定，按它分情况处理；`message` 给人看，内容会变。

| `code` | 意思 |
| --- | --- |
| `not_declared` | 清单里没声明这个调用要的权限 |
| `denied` | 用户或策略拒绝了；`message` 里带原因 |
| `invalid_argument` | 参数不对（包括 `backup.import` 的快照不合规） |
| `no_such_device` | 没有这台设备 |
| `unreachable` | 连不上设备 |
| `conflict` | 文件在读出来以后被别人改过（`fs.edit`） |
| `quota_exceeded` | 插件存的数据超过上限（`storage.set`） |
| `failed` | 其他错误 |

## 每次调用的检查顺序

1. 清单声明：调用要的权限没写进清单，报 `not_declared`。
2. 找设备：碰设备的调用，按 `device` 精确找，找不到报 `no_such_device`。`backup.import` 在这一步查快照，不合规报 `invalid_argument`。
3. 放行：按上面权限表的放行方式，该弹窗的弹窗问用户，并记操作记录。用户拒绝报 `denied`。每个调用都过这一步，包括“声明了就给”的。
4. 办事。

插件取消一次调用，P2PCLI 就停掉它；`exec` 跑着的命令会在那台设备上结束（本机也一样）。已经开始的传输（`files.send`、`files.pull`）不会因为取消而停下，文件照传。

## 插件存储

- 键不能是空的，最长 256 字节（UTF-8），不能有控制字符；不合规报 `invalid_argument`。`storage.get`、`storage.set`、`storage.delete` 都查。
- 一个插件存的全部数据，序列化以后不超过 5 MB（5 × 1024 × 1024 字节）。
- 存在 `<数据目录>/modules/<插件标识>/storage.json`，第一次写时才建。插件之间互相看不到。
- 每次调用直接读写这个文件，先写临时文件再改名，半路崩了不会留下写一半的文件。文件坏了报 `failed`，不会悄悄清空，清除插件数据后能恢复使用。
- 清除插件数据时，整个 `<数据目录>/modules/<插件标识>/` 目录一起删掉，存的数据也就没了。
