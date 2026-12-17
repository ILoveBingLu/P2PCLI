# 插件宿主：桌面端内部约定（维护者看）

插件作者不用看这份，看 [AGENTS.md](AGENTS.md)、[api.md](api.md)。这里是桌面端 Tauri 后端和前端之间怎么配合把插件跑起来。

## 插件文件怎么给 iframe

- 自定义协议 `p2pplugin`：`p2pplugin://localhost/<插件 id>/<包内路径>`（Windows 上是 `http://p2pplugin.localhost/<插件 id>/<包内路径>`）。
  前端不要用 `convertFileSrc`（它会把 `/` 编码掉，插件里的相对路径就坏了），按上面的格式自己拼。
- 后端用 `PluginStore::asset_path` 找文件，找不到回 404；按扩展名回 `Content-Type`。
- **每个**成功的响应都带 CSP，不只 HTML：SVG、XML 这类文件直接打开也是文档，能跑脚本，没有 CSP 就能连任何地方。
  来源列表一律是插件**自己的路径前缀**，两种 URL 写法都列上，不是整个 `p2pplugin` 协议，也没有 `'self'`（沙箱里来源是 null，靠不住）。
  以插件 `com.example.a`、声明了 `network:api.example.com` 为例（`<own>` = `p2pplugin://localhost/com.example.a/ http://p2pplugin.localhost/com.example.a/`）：

  ```
  default-src <own>; script-src <own> 'wasm-unsafe-eval'; style-src <own> 'unsafe-inline';
  img-src <own> data: blob:; font-src <own> data:; media-src <own> blob:;
  connect-src <own> https://api.example.com; frame-src <own>; worker-src <own> blob:;
  form-action 'none'; base-uri 'none'; object-src 'none'
  ```

  `connect-src` 只多出清单里 `network:` 的域名（`https://` 开头）；没声明 `network:` 就不许联网。插件拿不到别的插件的文件，也不能用表单把数据提交出去。
- 响应还带 `Access-Control-Allow-Origin: *`：iframe 不给 `allow-same-origin`，页面来源是 null，Vite 打出来的 module 脚本带 `crossorigin`，按跨域加载，没有这个头就加载不了。它只表示文件谁都能读（插件包里的文件不是秘密），挡住插件互相读文件的是上面 CSP 的路径前缀。
- 主程序的 CSP（`app/src-tauri/tauri.conf.json`）要加 `frame-src p2pplugin: http://p2pplugin.localhost`，`img-src` 也要加这两个（插件图标）。
- iframe 带 `sandbox="allow-scripts allow-forms allow-popups"`，**不给** `allow-same-origin`：插件拿不到主窗口，也碰不到 Tauri。
  **永远不要加** `allow-same-origin`、`allow-top-navigation*`、`allow-popups-to-escape-sandbox`：Tauri 把应用自己的自定义协议当本地页面，`p2pplugin` 的页面一旦成了主窗口（或不受沙箱的新窗口）就能调全部 Tauri 指令。

## Tauri 指令

| 指令 | 参数 | 返回 |
| --- | --- | --- |
| `plugins_list` | 无 | `PluginInfo[]` |
| `plugin_install` | `path: string`, `dev: boolean` | `ModuleView`（装好是停用的） |
| `plugin_uninstall` | `id: string`, `purge: boolean` | 无 |
| `plugin_call` | `id: string`（插件）, `callId: string`, `call: Call`（JSON）, `onEvent: Channel<Event>` | 结果 JSON；失败时 reject 一个 `CallError` 对象 |
| `plugin_cancel` | `callId: string` | 无 |
| `plugin_gate_answer` | `requestId: string`, `allow: boolean` | 无 |
| `plugin_audit` | `id: string \| null`, `limit: number` | `AuditEntry[]`，新的在前 |

```ts
interface PluginInfo {
  module: ModuleView;            // 插件宿主的视图（开关、状态、权限、版本……）
  mounts: ("sidebar" | "deviceTab")[];
  entryUrl: string | null;       // 界面入口的完整 URL（按上面的格式拼好）
  iconUrl: string | null;
  dev: boolean;                  // 开发挂载
}

interface GateRequest {          // 后端发的 "plugin-gate" 事件
  requestId: string;
  plugin: { id: string; name: string };
  method: string;                // 如 "exec"
  permission: string;            // 如 "exec"
  policy: "first_use_per_device" | "every_time";
  device: { id: string; name: string } | null;
  detail: string;                // 给人看的说明，见下
}

interface AuditEntry {
  at: number;                    // 毫秒
  plugin: string;
  method: string;
  device: string | null;
  outcome: "allowed" | "denied" | "not_declared" | "failed" | "ok";
  error?: string;
}
```

`detail` 怎么写（`plugins.rs` 的 `detail`），原则是藏不住东西：

- 控制字符、零宽字符、改文字方向的字符、单独的 `\r`、别的换行符一律写成看得见的 `\u{XXXX}`；路径、名字、地址这类一行的东西连换行也转写，伪造不出别的行。
- `exec`：命令原样显示，什么都不折叠。多行或太长时先写“（共 N 行、M 个字符，全部内容如下）”；超过 2000 个字只显示前 2000 个，末尾写“……（后面还有 K 个字符没显示，内容太长请拒绝）”。
- 本机的 `fs.read`、`fs.list`：“读本机的文件或目录：<路径>”。
- `backup.import`：各要加多少，再列出（每列最多 30 项，多了写“等共 N 台/个/项”）：导入后连本机不用密码的设备、导入后算配对过的设备、要加的中继地址、“连 <设备名> 时走 <中继>”。
- 前端确认窗在插件名下面一直显示插件标识（等宽小字），名字是插件自己写的，可能冒充别的插件。
- 插件发的通知，标题前面是插件名；名字里带 “P2PCLI”（不分大小写）时写成 `插件名 [插件标识]`，冒充不了主程序。

## 一次调用怎么走

1. 前端的桥收到 iframe 的 `call` 消息，只认 `event.source` 是这个插件 iframe 的消息，调 `plugin_call`；`cancel` 消息调 `plugin_cancel`。
2. 后端：插件必须装着、已启用；`declared` 取清单里的权限。把 JSON 解析成 `Call`，解析不了回 `invalid_argument`。
3. Gate：
   - 先定放行方式：一般照 `Permission::policy`；**例外**：对本机的 `fs.read`、`fs.list`（权限 `fs.read`）按 `first_use_per_device` 算，
     每个插件第一次读本机文件时问一次（`GateRequest.policy` 发 `first_use_per_device`，`detail` 是“读本机的文件或目录：<路径>”），
     允许了用 `grants::grant` 记下（它照调用方给的权限记，放行规则由 Gate 定）。对别的设备的 `fs.read` 仍是 `at_install`。
   - `automatic`、`at_install` 的权限直接放行（启用插件时用户已经看过权限说明并确认）。
   - `first_use_per_device`：`grants::is_granted` 为真就放行；否则发 `plugin-gate` 事件，等前端 `plugin_gate_answer`；允许了就 `grants::grant` 记下。
   - `every_time`：每次都发 `plugin-gate` 等回答。
   - 两分钟没回答当拒绝；同一时间只弹一个确认窗，其余排队。
   - 后端不再等某个确认（超时、调用被取消）时发 `plugin-gate-closed` 事件（`{ requestId }`），前端收到就关掉那个弹窗。
4. `dispatch` 办事，事件经 `onEvent` 推回前端，前端转给 iframe（`event` 消息），结果转成 `result` 消息。
5. 每次调用记一条操作记录（`<数据目录>/plugins/audit.jsonl`，超过 1 MB 留后一半）。

## 挂载点

- **侧栏**：启用了、清单 `mounts` 含 `sidebar` 的插件在侧栏列出，点开在主区域显示，标题栏和出错兜底由主程序画。
- **设备页**：点开一台设备进的会话页（`RemoteSessions`）上方加标签：“会话”加上每个启用了、`mounts` 含 `deviceTab` 的插件；context 里的 `device` 是这台设备。
- 每个挂载各开一个 iframe，`context.mount` 告诉插件挂在哪。

## 给插件的 context

`theme` 看主程序当前深浅色；`themeVars` 取当前配色的全部变量（`lib/theme.ts` 的 `currentTheme().vars`，配色是写在 `<style id="p2pcli-theme">` 里的，不在 `<html>` 的行内样式上），再叠加 `<html>` 行内样式里 `--` 开头的变量；`lang` 用主程序当前语言；主题、语言、设备变了重发 `context`。
