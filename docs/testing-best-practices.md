**简体中文** | [开发指南](development.md) | [Development (EN)](development.en.md)

# P2PCLI 兼容性、跨版本互通与分支合并测试最佳实践

本手册用于规范 `ILoveBingLu/P2PCLI` 的日常功能开发、缺陷修复、多分支并行合入与发版前综合审计，重点防止**新老版本互连断流/黑屏**、**多 PR 合并静默回归**与**跨平台编译或安装器盲区**。

与仓库现有测试和文档的分工如下：

| 资产 | 职责 |
| --- | --- |
| [开发指南](development.md) | 系统架构、本地开发环境、打包与版本发布流程 |
| `docs/testing-best-practices.md`（本文件） | 协议/前后端/系统级兼容性规范、跨版本互通与升级测试、多分支合并与发版前审计方法 |
| `crates/core/tests/protocol_compat.rs` | 跨版本 JSON 固定样本、未知帧/未知变体前向跳过与本地回环端到端测试 |
| `scripts/check-compat-contracts.test.mjs` | Rust ↔ TypeScript 字段、i18n 重复键、Windows 服务/VDD/NSIS/Rescue 安全与安装契约静态守卫 |
| `.github/workflows/check.yml` | 桌面（`host`）与手机（`--no-default-features` + Android ARM64 `-D warnings`）双配置门禁 |
| `.github/workflows/app-release.yml` | 九平台编译试打包（`ci/**`）与正式发布（`v*` 标签） |

---

## 一、历史真实事故复盘（活教材）

以下均为本仓库真实踩过或由发版前综合审计拦截的典型问题，所有新增规则都直接对应其中的教训：

1. **事故 1：跨版本远程画面一连上就秒断（`v0.1.30` → `v0.1.31`，提交 `e08ca13a`）**
   - **现象**：`v0.1.30` 观看端打开远程桌面后立即发送新增的 `sync_lock_keys` 消息；未升级的 `v0.1.29` 被控端反序列化 `ViewerMsg` 失败，直接 `bail!` 终止了整条远程画面流。
   - **修复与教训**：发送方必须在 `ScreenStarted.key_config` 为真时才发送 `sync_lock_keys`；接收方必须在完整读完一帧后再解析 JSON，遇不认识的消息或帧类型只记录日志并跳过，保持字节流对齐而不断线。

2. **事故 2：老配置用户点开设置页整窗崩溃黑屏（`v0.1.30` → `v0.1.31`，提交 `aaef5682`、`04df76cf`）**
   - **现象**：`RelayPoolConfig.device_preferred` 使用了 `#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]`，导致没有按设备指定中继时后端省略该字段；前端直接读取 `pool.device_preferred[id]` 触发运行时异常并整窗黑屏（随后 `04df76cf` 补充了 `ErrorBoundary`）。
   - **修复与教训**：**禁止**对前端直接索引的对象或数组字段使用 `skip_serializing_if`；同时前端 `app/src/api.ts` 必须通过 `normalizeSettingsView` / `normalizeScreenSettingsView` 对缺省字段兜底归一化。

3. **事故 3：多 PR 叠加冲突与跨平台编译盲区（`12aa5fce`、`4fa72495`、`4ed0f47a`）**
   - **现象**：多波功能合并时出现 `zh-CN.json` / `en.json` JSON 重复键（`JSON.parse` 静默覆盖前者）；给 `NodeConfig` / `ScreenOpen` 加字段后漏改 `crates/dev/src/main.rs`；桌面端结构体或导入未做 `#[cfg(desktop)]` 隔离，导致 `check.yml` 在 Android ARM64 `-D warnings` 下因 `dead_code` / `unused_imports` 失败；Windows 32 位（`i686`）误用 64 位符号导致编译报错。
   - **修复与教训**：合并解冲突不能只看“没有 `<<<<<<<` 标记”，必须同步核对跨 crate 构造点、i18n 重复键、移动端 `#[cfg(mobile)]` 隔离与 32/64 位差异。

4. **事故 4：发版前综合审计拦截的深层兼容与系统级隐患（PR `#29`：`39e92be8` / `5f4d1bd7` / `470210f8` / `01bcb3bd` / `db40bc0e`）**
   - `ScreenOutput::next` 与 `read_clip_sync_msg` 遇到未来版本新增枚举或控制帧类型时仍会直接报错断流；`HostMsg::PrivilegeBlocked` 未按 `ScreenOpen.privilege_hints` 门控；
   - `ALPN_HOP` 被旧版本拒收时报错笼统，缺少升级指引；
   - Windows 系统服务命名管道单线程阻塞（易出现 `ERROR_PIPE_BUSY` 卡死）、未固定 `active_data_dir`、缺少同目录进程与 `service-ipc.token` 鉴权、`apply_vdd_xml_and_reload` 缺大小/DTD 校验；
   - Windows VDD 引导安装下载了不存在的 `nefcon.zip`（正确为 `nefcon_v1.14.0.zip`）、缺少 SHA-256 校验、`pnputil` 传错参数（应为 `/enable-device`、`/disable-device`）、将证书写入 `Cert:\LocalMachine\Root`、并在 `add_virtual_display` 中 `std::mem::forget` 守卫；
   - NSIS 覆盖安装未先删除旧 `.old` 导致重命名失败、macOS 从 `/Volumes/...` DMG 或 `AppTranslocation` 临时路径启动误写永久 `LaunchAgent`、浏览器救援端默认信任 `X-Forwarded-For` / `CF-Connecting-IP` 导致限流绕过、重建 `Node` 时未停用旧 `HopManager`。

---

## 二、兼容性测试最佳实践（Compatibility Testing）

### 2.1 线路协议演进铁律（Wire & Framing Contract）

1. **区分协议层级，严守 `PROTO_VERSION` 冻结边界**
   - 终端主协议 `PROTO_VERSION` 当前为 `2`（见 `crates/core/src/lib.rs`）；两端不一致会直接返回 `RejectCode::Version` 拒绝连接。**除非做不可兼容的破坏性重构，否则严禁递增 `PROTO_VERSION`**。
   - 新增独立长生命周期通道优先分配独立 ALPN（如已有的 `ALPN_TERM`、`ALPN_RDV`、`ALPN_PRESENCE`、`ALPN_FILE`、`ALPN_PUNCH`、`ALPN_HOP`）；常规增量能力通过 `Msg::Hello` / `Msg::Welcome` 的 `capabilities`（如 `screen_v1`、`reverse_forward_v1`、`ssh_v1`、`web_ide_v1`、`smart_drop_v1`、`relay_offer_v1`、`clipboard_sync_v1`）或子协议握手开关协商。

2. **先读满帧体，再解析并跳过未知变体（帧对齐前向兼容）**
   - P2PCLI 控制流统一采用 `1 字节 kind + 4 字节大端长度 + payload` 帧格式（`crates/core/src/proto.rs`、`crates/core/src/screen.rs`、`crates/core/src/screen_clip.rs`）。
   - 所有读取端（如 `read_viewer_msg`、`ScreenOutput::next`、`read_clip_sync_msg`）**必须先校验帧长度上限并用 `read_exact` 读完完整载荷**，然后才分支判断 `kind` 与反序列化 JSON：
     - 遇到未知 `kind`（例如未来版本扩展的二进制控制帧）：`debug!` 记录后 `continue`；
     - 遇到 `serde_json::Error`（例如未来版本新增的枚举变体）：`debug!` 记录后 `continue`；
     - **严禁**因为收到未识别的扩展控制帧或新 JSON 变体而 `bail!` 断开已建立的会话流。

3. **发送端严格能力门控，独立 ALPN 给出可行动降级提示**
   - 新增的 `ViewerMsg` 或 `HostMsg` **必须**绑定显式握手开关，只在对端明确声明支持时才发送：
     - 例如：`ViewerMsg::SyncLockKeys` 仅在 `ScreenStarted.key_config` 为真时发送；
     - `ViewerMsg::AdaptiveConfig` 仅在 `ScreenStarted.adaptive_quality` 为真时发送；
     - `ViewerMsg::PromptServiceInstall` 仅在 `ScreenStarted.service_control` 为真时发送；
     - 被控端仅在 `control && open.privilege_hints` 为真时才查询并推送 `HostMsg::PrivilegeBlocked`。
   - 对独立 ALPN（如 `ALPN_HOP`），老版本对端会直接拒绝连接。调用侧必须像 `crates/core/src/hop.rs` 中的 `format_hop_connect_err` 一样，将 ALPN 拒收或 `application closed` / `connection refused` 映射为明确提示（说明对端可能版本过旧、不支持该特性并建议更新），避免把跨版本不兼容暴露成“未知网络故障”。

4. **`serde` 反序列化与持久化配置演进规则**
   - **所有新增可选字段必须配 `#[serde(default)]`**，让旧版 JSON（线路报文与本地 `settings.json`）可无损反序列化。
   - **历史行为默认值非 `false` 时，必须提供显式默认函数**：例如 `Msg::PutFiles.overwrite` 使用 `#[serde(default = "default_true")]`（保证旧版不带 `overwrite` 时仍维持“默认覆盖”），`ViewerMsg::AdaptiveConfig` 的 `still_crisp` 与 `adaptive_resolution` 均以 `default_true` 兜底，`DisconnectLockConfig::default()` 使用 `DEFAULT_DISCONNECT_LOCK_SECS`（30 秒）并在 `.normalized()` 中钳制上限 `MAX_DISCONNECT_LOCK_SECS`（3600 秒）。
   - **严禁**在任何跨版本线上消息、持久化配置或 IPC 结构体上使用 `#[serde(deny_unknown_fields)]`。
   - **`skip_serializing_if` 使用边界**：
     - 仅 Rust ↔ Rust 之间传输的握手/控制可选字段可使用 `skip_serializing_if`，向老版本保持精简载荷；
     - **会被前端 TypeScript 直接按对象/数组读取的配置视图字段（如 `RelayPoolConfig.device_preferred`）严禁使用 `skip_serializing_if` 省略空对象**，并在 `app/src/api.ts` 的 `normalizeSettingsView` 与 `normalizeScreenSettingsView` 中对所有读取/写入接口统一补齐默认空对象或空数组。

5. **本地 IPC 协议同样保持向后兼容**
   - 例如 `crates/service/src/ipc.rs` 中 `ServiceCtlReq::{GuiStarted, GuiExiting}` 与 `HelperReq::{InjectInput, SendSas, VddApplyXmlAndReload, Shutdown}` 新增的 `auth_token` 字段均标注 `#[serde(default, skip_serializing_if = "Option::is_none")]`，既保持旧版 JSON 反序列化测试通过，又让服务端可以在运行时对未带或错误 Token 的高危请求执行拒绝策略。

### 2.2 跨端编译配置、平台 ABI 与安全契约兼容

1. **Rust Feature 双配置与 Android `-D warnings` 隔离**
   - `crates/core/Cargo.toml` 默认开启 `host` feature（桌面被控+主控），手机端以 `--no-default-features` 编译（仅作连接方，不编 `pty`、`tmux_control`、`friend_relay`、`rescue_host`、`ssh_host`）。
   - 任何仅桌面使用的结构体字段、Tauri 命令、`Event` 结构与 `use` 导入，必须放在 `#[cfg(desktop)]` 下或为移动端 stub 标注 `#[cfg_attr(mobile, allow(dead_code))]`（`.github/workflows/check.yml` 会在 `aarch64-linux-android` 下开启 `RUSTFLAGS="-D warnings"`，任何未使用警告都会直接打断 PR）。

2. **多平台原生与安装器兼容检查点**
   - **Windows 3 架构（x64 / ARM64 / x86 32 位）**：严禁对 32 位目标使用仅 64 位可用的 Win32 函数或指针宽假设；检查 `#[cfg(target_pointer_width = "32")]` 或通用 Win32 封装。
   - **Windows 命名管道服务与 VDD**：
     - 服务端锁定启动时固定的 `active_data_dir`，拒绝通过 IPC 报文篡改目录；使用 `GetNamedPipeClientProcessId` + `QueryFullProcessImageNameW` + `service-ipc.token`（`ensure_service_ipc_token` / `read_service_ipc_token`）联合校验；命名管道同时支撑持久化助手与轮询客户端，须允许并发（`MAX_CONCURRENT_PIPE_CLIENTS`）并在客户端遇 `ERROR_PIPE_BUSY` 时通过 `WaitNamedPipeW` 重试。
     - `validate_vdd_settings_xml` 限制体积上限（256 KiB）、拒绝 NUL 与 DTD/实体注入；VDD 驱动与 `nefcon_v1.14.0.zip` 下载后必须经 `Get-FileHash -Algorithm SHA256` 校验，仅导入 `TrustedPublisher`（不污染 `Cert:\LocalMachine\Root`），`pnputil` 只能使用 `/enable-device` 和 `/disable-device`。
     - `app/src-tauri/installer/nsis-hooks.nsh` 在重命名运行中的 `psmux.exe` / `p2pcli-service.exe` 为 `.old` 前必须先 `Delete` 既有 `.old`，并在 `POSTINSTALL` / `POSTUNINSTALL` 用 `Delete /REBOOTOK` 收尾。
   - **macOS**：`app/src-tauri/src/autostart.rs` 通过 `is_ephemeral_macos_path` 拦截 `/Volumes/...`（DMG 只读卷）与 `AppTranslocation` 路径，防止临时试运行写入永久 `LaunchAgent`；正式发布包必须沿用同一 `MACOS_CERTIFICATE`，否则更新后系统录屏与辅助功能权限会失效。
   - **Linux**：构建基线固定为 `ubuntu-22.04` / `ubuntu-22.04-arm`（避免高版本 glibc 提高门槛）；AppImage、DEB、RPM 在 `latest.json` 中按 `linux-<arch>-<pkg>` 严格拆分，绝不把 AppImage 推给 DEB/RPM 安装器。
   - **内置会话组件一致性**：变更或打包前必须确保 `scripts/session-tools.json`、`app/src-tauri/binaries` 与 `app/src-tauri/resources/session-tools` 一致（通过 `pnpm run check:session-tools --all` 校验）。

3. **前后端 Schema 与 i18n 字典一致性**
   - Rust `HostMsg` / `SettingsView` / `ScreenSettings` 变更后，必须在 `app/src/api.ts` 与使用组件（如 `app/src/components/ScreenWindow.tsx`）同步核对字段名与可空性。
   - `app/src/i18n/locales/zh-CN.json` 与 `en.json` 必须保持键集一致、占位符对齐，且**绝对不允许存在重复 JSON 键**（词法扫描，不能只用 `JSON.parse`）。

### 2.3 必补自动化兼容性测试编写规范

只要修改了协议字段、序列化结构、跨端开关、前后端接口、安全边界或安装脚本，**必须在同一个 PR 内补齐两层测试**：

1. **`crates/core/tests/protocol_compat.rs`（跨版本协议测试）**
   - 注意兼顾默认 `host` 特性与 `--no-default-features`（纯主机端闭环逻辑放到 `#[cfg(feature = "host")]` 子模块中）：
     - **旧版固定样本测试**：直接硬编码历史版本（如 `v0.1.29`）精简 JSON 字符串反序列化为当前结构体，断言缺失字段均取安全默认值（如 `privilege_hints == false`、`mic_token == 0`、`overwrite == true`、`still_crisp == true`）。
     - **前向跳过与流对齐测试**：通过 `tokio::io::duplex` 按顺序写入“未来版未知枚举 JSON → 未知控制帧 `kind` → 合法当前消息”，断言读取端（`ScreenOutput::next`、`read_clip_sync_msg`、`read_viewer_msg`）完整跳过前两条并准确收到第三条。
     - **跨语言精确契约断言**：用 `serde_json::to_value` 检查前端直接消费的字段名与空结构输出（如 `"device_preferred":{}`、`HostMsg::PrivilegeBlocked` 的 `"t": "privilege_blocked"` 与 `status` 嵌套键）。
     - **端到端能力门控测试**：起本地离线双 `Node` 或 `screen::serve` + `ScreenOutput`，模拟旧版 `ScreenOpen` 连接新版 Host，断言 Host 不会向旧端发送其未协商的新 `HostMsg`。

2. **`scripts/check-compat-contracts.test.mjs`（静态契约守卫）**
   - 针对纯 Rust/TS 跨文件容易悄悄漂移、或仅在特定平台才编译的代码（如 Windows PowerShell/NSIS 模板、Tauri 命令封装、JSON 词法重复键），在此脚本中用 `node:test` + 正则/词法分析固化断言。
   - 典型守卫包括：禁止误回加 `skip_serializing_if`、前端接口必须经 `normalize*View` 返回、i18n 无重复键、VDD 脚本含 SHA-256 与 `/enable-device`、NSIS 含 `.old` 先删后改与 `/REBOOTOK`、Browser Rescue 默认 `trust_proxy_headers: false`。

---

## 三、版本之间测试最佳实践（Cross-Version Interop & Upgrade Testing）

### 3.1 四层跨版本验证金字塔

| 层级 | 名称 | 验证方式 | 何时必跑 |
| --- | --- | --- | --- |
| **L1** | 静态契约与字典校验 | `node --test scripts/check-compat-contracts.test.mjs scripts/check-app-release.test.mjs`、`pnpm run check`、`pnpm run check:i18n`、`pnpm run check:session-tools` | 每个 PR 必跑 |
| **L2** | 协议样本与双工流测试 | `cargo test --locked -p p2pcli-core --test protocol_compat`（默认 + `--no-default-features`）及各专题集成测试 | 每个 PR 必跑 |
| **L3** | 同机双实例回环互通 | `P2PCLI_DATA_DIR` 隔离两份数据目录，使用 `p2pcli-dev` 或本地客户端实测连接、直连/中继、文件与画面 | 改动连接/路由/会话/认证时必跑 |
| **L4** | 真实历史已编译二进制 2×2 互通与覆盖升级 | 下载基线发行版（`vN-1` 及协议里程碑版本如 `v0.1.29`、`v0.1.31`）与待测构建进行真进程跨版本互连与原位覆盖升级 | **每次发版前、`dev/*` 合入 `main` 前、大改协议/安装器时必跑** |

### 3.2 L4 真实历史二进制 2×2 互通与升级矩阵

发版前或整合分支合入 `main` 前，从 [GitHub Releases](https://github.com/ILoveBingLu/P2PCLI/releases) 下载基线版本二进制（下载后务必对照对应版本的 `SHA256SUMS` 校验完整性），按以下矩阵实测：

1. **客户端 ↔ 被控端 2×2 互通矩阵**

| 组合 | 必测核心场景 | 预期通过标准 |
| --- | --- | --- |
| **旧连接端（`v0.1.29` / `v0.1.31`）↔ 新被控端** | 终端打开与后台恢复、远程画面建立与键鼠控制、剪贴板文字/文件复制、旧版无 `overwrite` 文件传输、远端目录/编辑 | 新被控端不向未协商能力的旧端推送 `HostMsg::PrivilegeBlocked` 等新控制报文；流不断开；同名传文件默认覆盖语义不变 |
| **新连接端 ↔ 旧被控端（`v0.1.29` / `v0.1.31`）** | 终端、远程画面开启与基本键鼠、打开设置页（含已保存设备中继偏好）、尝试新特性（如好友跳板 `ALPN_HOP`、动态虚拟屏、系统服务提权引导） | 开画面不发 `sync_lock_keys` 且不秒断；加载旧版空/缺省配置不黑屏；不支持的新特性按钮隐藏或显示明确可行动的“对方版本较旧，请升级”提示 |
| **旧客户端 ↔ 新牵线/中继端（`p2pcli-server`）** | 设备码注册与查询、中继兜底转发 | 与旧版本协议完全互通，不破坏既有节点注册 |
| **新客户端 ↔ 旧牵线/中继端** | 双活牵线、Reflect 探针、浏览器救援端 | 遇到旧服务端缺少新接口时优雅降级，不阻塞正常连接 |

2. **覆盖升级与配置迁移矩阵**
   - **配置迁移（全平台）**：用旧版本在独立 `P2PCLI_DATA_DIR` 中真实连接一次并保存设备历史、配对密码、中继池与偏好设置；关闭后换新版本指向同一目录启动，确认密钥（公钥身份不变）、受信设备、中继池与设置页零报错、零黑屏。
   - **Windows NSIS 覆盖安装 / 卸载**：在存在后台 `psmux.exe` 会话与已安装运行中 `P2PCLIService` 时运行新版 `*-setup.exe` 覆盖安装，确认不卡死在“文件被占用”、`*.old` 在更新/卸载后按 `/REBOOTOK` 清理、`service-ipc.token` 与固定数据目录正常工作。
   - **macOS 同证书保权限与只读卷防护**：确认 Release CI 使用同一 `MACOS_CERTIFICATE` 签名后，覆盖安装保留“录屏”与“辅助功能”系统权限；验证直接从 `/Volumes/...` DMG 或经 `AppTranslocation` 路径运行不会写入永久 `LaunchAgent` plist，移入 `/Applications` 后正常生效。
   - **Android 覆盖升级**：正式发版包必须使用同一个 Release Keystore 签名覆盖安装成功（注意：`ci/**` 分支构建的 APK 使用调试密钥签名，仅可用于卸载重装试玩，不可直接覆盖正式版）。
   - **发布清单与产物校验**：跑通 `node --test scripts/check-app-release.test.mjs`，核对 `latest.json`（涵盖 11 个桌面更新条目、Linux 按 AppImage/DEB/RPM 隔离、Windows 便携版与独立纯命令行包不进入自动更新清单）与 `SHA256SUMS`（含手机安装包和 7 个独立命令行分发包在内的 37 个文件哈希完整无空文件）。

#### 3.2.1 Canary 转正式版（`canary-*` → `main` / `vX.Y.Z`）强制跨版本兼容性矩阵门禁

凡将 Canary 预览分支或 `canary-v*` 标签合并进 `main` 并准备发布正式版前，**必须将跨版本兼容性矩阵测试作为硬性前置门禁**（不可跳过，未跑通不得打正式版 `vX.Y.Z` 标签）：

1. **L1 静态契约与正式版文案核查**：跑通 `pnpm run check`、`pnpm run check:i18n`（含词法零重复键）、`scripts/check-compat-contracts.test.mjs` 与 `scripts/check-app-release.test.mjs`，并核对所有新增界面/提示文案已移除残留的 `"Canary"` / `"测试版"` 字样。
2. **L2 双配置 `protocol_compat`**：在默认 `host` 与 `--no-default-features` 双配置下跑通 `crates/core/tests/protocol_compat.rs`（含本轮 Canary 新增能力字段、`HOST_CAPABILITIES` 门控、旧版 `Hello`/`Welcome` 降级提示、在线探测新请求跳过与 `P2PCLI_DATA_DIR` 原位升级用例）。
3. **L4 真实历史多版本进程 2×2 互通与原位升级矩阵**：至少覆盖上一正式版（`vN-1`）及关键协议里程碑版本（如 `v0.1.31`、`v0.1.29`）与待发布正式版（`vNext`）的双向真进程互通（命令执行 + 合成远程画面 + 能力门控）及 `vN-1 → vNext` `P2PCLI_DATA_DIR` 原位升级无损验证（设备公钥、受信名单与历史记录不丢失），并附上结构化实测矩阵表。
4. **实机与跨端未测边界诚实披露**：受限于当前无头开发机未能实测的项目（如 Windows 系统服务 / VDD / NSIS 覆盖安装、Android / iOS 实机同签名覆盖升级），必须在交付结论中单独列明待验边界，严禁与本机自动化矩阵混为一谈。

### 3.3 同机双版本隔离实操模板

在本机同时启动“旧版已编译程序”与“新版待测程序”时，务必使用 `P2PCLI_DATA_DIR` 彻底隔离配置与日志，避免互相覆盖设备密钥或端口/管道状态：

```sh
# 终端 A（旧版本作为被控端，数据目录独立）
P2PCLI_DATA_DIR="$PWD/.tmp-compat-old" RUST_LOG=info /path/to/old/p2pcli-dev host --password abc234 --approve yes

# 终端 B（新版本作为连接端，数据目录独立；可选 --relay-only 或 --borrow-proxy）
P2PCLI_DATA_DIR="$PWD/.tmp-compat-new" RUST_LOG=info ./target/debug/p2pcli-dev connect <设备码> --password abc234 --run 'echo ok' --watch 5
```

排查跨版本异常时，优先查看双方各自数据目录下的 `p2pcli.log`（或桌面端被控端「网络诊断 → 查看日志」），重点检索 `跳过`、`version`、`alpn`、`privilege` 等日志行。

### 3.4 自动化验证与实机签核边界

- **严禁混淆口径**：单元测试、双工流回环测试（L1–L3）全绿**只代表协议与逻辑契约成立**，绝不能写成“已完成真实历史二进制跨版本端到端或 Windows 实机特权路径验收”。
- 当当前开发机缺少对应环境（例如在 macOS 上无法实测 Windows Session 0 服务、UAC 安全桌面、VDD `25.7.23` 实机驱动安装或 NSIS 覆盖升级）时，必须列出未实测范围，并建立或更新专门的**待排实机验收清单**（参考 Multica 上 `AME-1791` 的分项签核格式）交由实机阶段逐项确认。

---

## 四、分支合并测试最佳实践（Branch Integration & Merge Testing）

### 4.1 分支模型与主线保护红线

- `main`：发布基线分支，仅由仓库 owner 审阅或整合测试完全通过后合入；**开发子任务严禁直接 push 到 `main` 或未经审阅向 `main` 开 PR**。
- `dev/<track>`（当前为 `dev/p2pcli-polish`）：多特性波次集成主干；所有子任务均遵循 **1 Issue = 1 独立可评审 PR**：
  1. 从最新 `origin/dev/<track>` 切出 `feat/<slug>` 或 `fix/<slug>`（文档改动可用 `docs/<slug>`）；
  2. 提 PR `--base dev/<track>`，通过门禁后再并入 `dev/<track>`。
- `ci/<slug>`：用于触发 `.github/workflows/app-release.yml` 九平台编译试打包的临时分支（自动跳过发布步骤，产物保留在 Actions Artifacts）；合入或确认后应及时清理远端临时 `ci/*` 分支。
- `canary/<username>` 与 `Canary 预览版发布`：推荐所有开发者新建带自己用户名的专属 Canary 分支（如 `canary/hanshou101`，保持同步最新 `origin/main`），开发型修改通过 `--ref canary/<username>` 触发 `dry_run=false` 直接发布 `P2PCLI Canary` 预览版（`canary-v<base>-canary.<N>.<publisher>`）供实测；**未明令正式发版前严禁直接合入 `main`**。`canary-ci/<slug>` 仅作全桌面 7 平台纯试编用。完整操作与 Agent 守则见 [Canary 预览版发版与协作规范指南](canary-release.md)。
- `vX.Y.Z` / `server-vX.Y.Z`：仅在 `main` 准备正式发版时推送，触发完整构建并生成 GitHub Release。

### 4.2 合并前必做核验（防操作事故与静默语义冲突）

1. **动分支和回报状态前，先核实远端真实 PR 与分支状态**
   - 推送修复或向用户汇报“PR 还开着 / 已修复”前，**必须先执行** `gh pr view <PR号> --json state,mergedAt,baseRefName,headRefName` 与 `git fetch origin`。
   - 严禁在 PR 已被合并后继续往旧分支推代码，或凭记忆误报旧 PR 状态。

2. **解决合并冲突后，必过 6 项静默语义回归检查**
   冲突标记消失不代表合并正确。每次合并主干或解冲突后，逐项检查：
   - **① i18n 重复键**：两侧都在 `zh-CN.json` / `en.json` 末尾加词条极易产生重复键；运行静态契约测试或词法扫描确保 0 重复键。
   - **② 跨 crate 结构体初始化点同步**：向 `NodeConfig`、`ScreenOpen`、`ScreenStarted`、`RelayPoolConfig` 等加字段时，全局搜索是否在 `crates/dev`、`crates/cli`、`crates/mobile-ffi`、`app/src-tauri` 遗漏字段或 `..Default::default()`。
   - **③ 热点共享文件生命周期复核**：多人高频修改的文件（如 `app/src-tauri/src/lib.rs`、`app/src/api.ts`、`app/src/components/ScreenWindow.tsx`、`crates/core/src/node.rs`）必须通读合并上下文。例如重建 `Node` 时（`persist_and_apply_settings` 与 `watch_physical_nic`），必须确认新旧 `HopManager` 若指针不等（`!Arc::ptr_eq(&old.hop, &next.hop)`）已调用 `hop.shutdown()`，失败回滚路径已释放临时资源。
   - **④ `Cargo.lock` 洁净度**：检查 `git diff` 与 `Cargo.lock`，严禁带入内网或第三方镜像源（如 `mirrors.ustc.edu.cn`）。
   - **⑤ 空白与冲突标记**：运行 `git diff --check`，确保零残留冲突标记或异常行尾。
   - **⑥ 跨平台条件编译边界**：确认 `#[cfg(desktop)]`、`#[cfg(windows)]`、`#[cfg(target_os = "macos")]`、`#[cfg(feature = "host")]` 未在合并时被误删或外泄到公共代码区。

### 4.3 本地分层验证命令集与已知环境限制

在仓库根目录执行（编 Rust 时建议带 `RUSTFLAGS="-C debuginfo=0 -D warnings"` 以节省磁盘并提前捕获警告）：

```sh
# 1. 静态检查、前端类型、i18n 与内置会话组件校验
git diff --check
pnpm run check
pnpm run check:i18n
pnpm run check:session-tools
node --test scripts/check-compat-contracts.test.mjs scripts/check-app-release.test.mjs

# 2. Rust 双配置全成员编译检查（桌面默认 + 手机无 host 特性）
RUSTFLAGS="-C debuginfo=0 -D warnings" cargo check --locked -p p2pcli-core --all-targets
RUSTFLAGS="-C debuginfo=0 -D warnings" cargo check --locked -p p2pcli-core --all-targets --no-default-features
RUSTFLAGS="-C debuginfo=0 -D warnings" cargo check --locked -p p2pcli-server -p p2pcli-service -p p2pcli-screen -p p2pcli-dev -p p2pcli-mobile-ffi
RUSTFLAGS="-C debuginfo=0 -D warnings" cargo check --locked -p p2pcli-app --all-targets

# 3. 核心兼容、专题集成与服务端/移动 FFI 测试
RUSTFLAGS="-C debuginfo=0" cargo test --locked -p p2pcli-core --test protocol_compat
RUSTFLAGS="-C debuginfo=0" cargo test --locked -p p2pcli-core --test protocol_compat --no-default-features
RUSTFLAGS="-C debuginfo=0" cargo test --locked -p p2pcli-core --test clipboard_sync --test daily_friction --test friend_mesh_relay
RUSTFLAGS="-C debuginfo=0" cargo test --locked -p p2pcli-server -p p2pcli-service -p p2pcli-mobile-ffi

# 4. 核心库单元测试（本机开启 Clash TUN / Fake-IP 时按需跳过域名解析用例）
RUSTFLAGS="-C debuginfo=0" cargo test --locked -p p2pcli-core --lib -- --skip resolve_server_hosts

# 5. 前端构建校验（纯文档改动可跳过）
pnpm run build:web
pnpm run build:rescue
```

**区分“既有环境限制”与“本次合并回归”的 4 条记录**：
1. **Clash Fake-IP**：工作机开启 Clash TUN / Fake-IP 时，本地 `resolve_server_hosts` 单元测试会受到假 IP 影响，需加 `--skip resolve_server_hosts`。
2. **macOS 后台 QoS 定时器合并**：在 macOS 低优先级后台外壳（`PRI=4`）运行 `cargo test -p p2pcli-core --test screen` 时，系统定时器合并可能导致 `cursor_is_sent_separately` 与 `audio_streams_and_stops` 超时，需与 GitHub Actions 跑通情况对照判断，不可直接视为代码损坏；反之亦不可跳过确认。
3. **交互式登录 Shell 耗时**：在重型初始化 `zsh -lic` 环境下，`client::collaboration_tests::host_rejects_collaboration_without_negotiation` 可能受 `exec/run.rs` 5 秒窗限制超时。
4. **纯 Node 脚本路径别名**：`scripts/check-collaboration-links.test.mjs` 与 `scripts/check-collaboration-wires.test.mjs` 依赖 Vite `@/i18n` 路径别名，直接用 `node --test` 执行会报模块未解析，需与其余独立运行通过的 `scripts/check-*.test.mjs` 区分统计（逐份点名实跑结果，不虚报全绿）。

### 4.4 双轨 CI 门禁与 `dev/*` → `main` 发版前综合审计

| 变更类型 | 必需验证门禁 | 说明 |
| --- | --- | --- |
| **纯文档 PR**（仅改 `docs/*.md`、`README*.md`） | 本地 Markdown 相对链接校验、引用源码路径/符号存在性检查、`git diff --check`、相关契约测试抽检 | **禁止**为了纯文档改动推 `ci/*` 触发 9 平台打包，避免浪费 GitHub Actions 额度 |
| **常规代码 PR**（合入 `dev/<track>`） | 本地 L1–L2 全过 + PR 上 `check.yml` 全绿（含 Android ARM64 `-D warnings`） | 若改动跨平台原生 API、Windows 服务/VDD/NSIS、macOS/Linux 打包脚本，必须额外推 `ci/<slug>` 跑通 9 平台 `app-release.yml` |
| **Canary 转正式版晋级节点（`canary-*` → `main` / `vX.Y.Z`）** | **第 3.2.1 节强制跨版本兼容性矩阵门禁**（L1 静态契约＋正式版文案清理 + L2 双配置 `protocol_compat` + L4 `vN-1` / 关键历史版本 2×2 实进程互通与原位数据目录升级矩阵）+ 双配置 `-D warnings` 编译 + 发版标签触发 `app-release.yml` 9 平台发布 | 凡从 Canary 合并进 `main` 发正式版前必须先跑完跨版本矩阵并输出实测结果，确认无兼容性回归后才可升版打 `vX.Y.Z` 标签发布 |
| **多波合入后准备合入 `main` 的 RC 节点** | **发版前跨波次综合审计（参考 PR `#29`）** + 9 平台 `app-release.yml` 全绿 + L4 实机/跨版本矩阵 | 拉出 `git diff origin/main...origin/dev/<track>` 横切全盘审查，聚焦 5 个维度：① 跨版本前后向兼容；② 权限/IPC/网络输入安全；③ 并发与资源生命周期；④ 安装/卸载/自启/多平台 ABI；⑤ 补齐 `protocol_compat.rs` 与 `check-compat-contracts.test.mjs` 回归护栏，以及拆分待排实机清单 |

### 4.5 合并后收尾纪律

1. PR 合入 `dev/<track>` 后，删除不再需要的远端临时分支 `ci/<slug>`，保持仓库分支整洁。
2. 核对 `origin/main` 的 commit SHA 未被意外推进或改写。
3. 在磁盘空间紧张的开发机上，收尾清理本地 `target`、`app/dist`、`app/dist-rescue` 等大体积编译中间产物（保留仓库已追踪文件）。
4. 若新增或更新了测试规范、实机验收矩阵或里程碑文档，同步在项目索引与团队记忆中登记准确指针。

### 4.6 双机真实局域网 E2E 与界面预览实测（`scripts/e2e-mac-fleet.sh`）

针对涉及多机 P2P 配对、远程升级、`external_sync` 与 `agent_quota` 等跨机联动逻辑，使用仓库自带的隔离式双机脚本 [`scripts/e2e-mac-fleet.sh`](../scripts/e2e-mac-fleet.sh) 在双 Mac 实机（`macmini1` 主控 → `macmini2` 从机，独立 `--data-dir` 与本地 Mock HTTP 服务）上验证 5 大场景：

1. **构建双版本隔离测试二进制**（`0.1.41-canary.98.e2e` 与 `99.e2e`），注意在 Apple Silicon macOS 上覆写可执行文件前务必先 `rm -f` 解除旧 vnode 绑定，避免 AMFI 代码签名缓存触发 `SIGKILL (137)`：
   ```sh
   mkdir -p /tmp/p2pcli-e2e-bin
   P2PCLI_APP_VERSION=0.1.41-canary.98.e2e RUSTFLAGS="-C debuginfo=0" cargo build --release -p p2pcli-cli --bin p2pcli
   rm -f /tmp/p2pcli-e2e-bin/p2pcli-v98 && cp target/release/p2pcli /tmp/p2pcli-e2e-bin/p2pcli-v98
   P2PCLI_APP_VERSION=0.1.41-canary.99.e2e RUSTFLAGS="-C debuginfo=0" cargo build --release -p p2pcli-cli --bin p2pcli
   rm -f /tmp/p2pcli-e2e-bin/p2pcli-v99 && cp target/release/p2pcli /tmp/p2pcli-e2e-bin/p2pcli-v99
   bash scripts/e2e-mac-fleet.sh
   ```
2. **覆盖的 5 大真实场景**：① 非 `--mutual` 单向配对（`paired` 不加 `trust`）即可纳入默认 `update fleet` 与在线状态；② 跨机 `agent_quota` 远程启用、授权 `antigravity`、实时读取与未登录态收敛；③ `external_sync` 无头 Keychain 静默探针、E1 自动 Anchor、HTTP WebDAV + Folder 后端、E4 已知设备合并、E5 6 位 SAS 拒绝/核准、2FA/TOTP、备注分发与撤销隔离；④ 原生 P2P 机群 `ignore` / `notify` / `auto_apply` 三策略及真实 `SHA256SUMS` 自替换重连；⑤ 旧版 `exec` 官方源引导升级（`SHA256SUMS` 篡改拦截、防降级及沙盒 `.app` LaunchAgent 换包，绝不触碰 `/Applications/P2PCLI Canary.app`）。
3. **双机实测与浏览器 UI 预览的关键避坑经验**：
   - **macOS `sshd` 本地网络权限（`os error 65`）与 `identity.key` 竞态**：远端节点通过长驻 SSH 会话运行 `daemon run`，并先轮询 `p2pcli daemon status --json` 直到 `running: true`，再调用 `p2pcli info --json`，防止 CLI 独立节点回退机制抢先生成不一致的 `identity.key`。
   - **单向出站连接（`connected.json` vs `paired.json`）不对称性**：必须使用非 `--mutual` 真实连接测试双向可发现与协议守门，不可只用双边互信 mock 代替；控制类操作（`RemoteQuotaControl`、`VersionUpdateNotice`）继续严格要求 `trust || paired` 且未撤销，只读探测与内建 SAS 鉴权探针允许已出站连接的 `connected` 节点回访。
   - **剥离宿主机代理环境变量**：运行本机回环 Mock HTTP/WebDAV 与代理端到端测试时，必须先 `env -u http_proxy -u https_proxy -u HTTP_PROXY -u HTTPS_PROXY -u all_proxy -u ALL_PROXY`，防止 Clash/TUN 劫持 `127.0.0.1` 请求。
   - **浏览器 UI 预览实测**：桌面前端无壳预览入口为 `/preview.html`（配合 `?s=agent-quota`、`?s=external-sync` 等场景参数），截图前需等待 `[aria-label="P2PCLI 启动屏"]` 完成消退，避免捕获纯黑启动屏。

---

## 五、一页速查清单（Quick Checklists）

### Checklist A：修改协议、IPC 或设置字段前必查 8 项
- [ ] 是否未改动 `PROTO_VERSION`（非破坏性大改保持 `2`），改用 `capabilities` / 握手开关协商？
- [ ] 发送新增 `ViewerMsg` / `HostMsg` 前是否受对端握手能力字段门控？
- [ ] 读取控制流是否“先校验上限并读满整帧载荷，再反序列化”，未知 `kind` 或 JSON 变体只记日志并跳过？
- [ ] 新增反序列化字段是否全带 `#[serde(default)]`（非 false 默认用显式函数），且全无 `deny_unknown_fields`？
- [ ] 前端直接索引的对象/数组字段是否**未用** `skip_serializing_if`，且在 `app/src/api.ts` 配齐 `normalize*View`？
- [ ] 新增仅桌面结构/事件/Tauri 命令是否已加 `#[cfg(desktop)]` 或 `#[cfg_attr(mobile, allow(dead_code))]`？
- [ ] 是否已在 `crates/core/tests/protocol_compat.rs` 补充旧 JSON 样本与未来未知帧跳过测试（默认与 `--no-default-features` 双跑）？
- [ ] 是否已在 `scripts/check-compat-contracts.test.mjs` 加固跨文件静态契约或 i18n 校验？

### Checklist B：发版前跨版本互通与升级必查 9 项
- [ ] **若为 Canary 转正式版发布**：已按第 3.2.1 节强制跨版本矩阵门禁跑完 L1/L2/L4 矩阵，且正式版 UI/i18n 文案已清除残留的 `"Canary"` 提示字样？
- [ ] 已从 Releases 或对应版本提交准备基线版本（`vN-1` 及关键里程碑版 `v0.1.31` / `v0.1.29`）？
- [ ] 已测 `Old Viewer ↔ New Host`（画面/终端/剪贴板/旧版默认覆盖传文件/不推未协商消息）？
- [ ] 已测 `New Viewer ↔ Old Host`（画面不秒断/旧配置设置页不黑屏/不支持新特性给出可行动升级提示）？
- [ ] 已用独立 `P2PCLI_DATA_DIR` 验证旧版真实数据目录原位升级到新版后身份、受信设备与设置无损？
- [ ] 已核对 Windows NSIS 在 `psmux.exe` / `P2PCLIService` 运行时覆盖安装与卸载 `.old` 清理逻辑？
- [ ] 已核对 macOS 正式包沿用同一 `MACOS_CERTIFICATE` 保权限，且 `/Volumes/...` / `AppTranslocation` 不写永久 `LaunchAgent`？
- [ ] 已核对 Android 正式包沿用同一 Release Keystore，且 `scripts/check-app-release.test.mjs` 通过（11 更新条目 / 37 哈希）？
- [ ] 所有未在当前机器实测的跨版本二进制与 Windows 特权项是否已拆入待排实机验收单并写明边界？

### Checklist C：多 PR 并入整合分支 / 整合分支合入 `main` 必查 8 项
- [ ] 动分支与回报前已跑 `gh pr view` 与 `git fetch origin` 确认真实合入状态，未向已关闭/已合并 PR 推送？
- [ ] 解冲突后已检查 `zh-CN.json` / `en.json` 零重复键、跨 crate 构造点同步与热点文件资源释放？
- [ ] `git diff --check` 无冲突标记，`Cargo.lock` 无镜像源残留？
- [ ] 本地运行 L1/L2 与双配置 `cargo check --locked -D warnings` 全部通过（特殊环境跳过项已如实标明）？
- [ ] 代码/打包改动已通过 `check.yml`（含 Android ARM64）与按需的 9 平台 `ci/*` 试打包（纯文档 PR 未滥用 `ci/*`）？
- [ ] 若准备合入 `main` 或将 Canary 晋级正式版，是否已基于 `origin/main...HEAD` 完成跨版本兼容性矩阵（L1/L2/L4 实进程 2×2＋原位升级）及跨版本/安全/并发/安装器审计？
- [ ] 合并后已清理远端临时 `ci/*` 分支并确认 `origin/main` SHA 未被意外变更？
- [ ] 本地大体积 `target` / 构建临时产物已清理，项目文档与索引单已同步更新？
