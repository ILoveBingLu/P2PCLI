//! 本机控制口：命令行工具 p2pcli 通过它让正在运行的 P2PCLI（桌面端或无头守护进程）干活，
//! 也支持在内存双工流上直接由独立 CLI 节点复用同一套处理逻辑。
//! Mac 和 Linux 是数据目录下的 Unix socket，权限只给本人；Windows 是按数据目录起名的命名管道。
//! 一问多答：命令行发一行 JSON 请求，软件回若干行 JSON，最后一行是结果或错误。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tracing::{debug, warn};

use crate::client::{ExecEvent, TermEvent};
use crate::collaboration::{delivery, model::Request as CollaborationRequest};
use crate::files::{InboxItem, Transfer};
use crate::node::{KnownDevice, Node};

/// 桌面端的应用标识，数据目录按它起名，要和 tauri.conf.json（或 Canary 叠加配置）里的 identifier 一致
pub const APP_IDENTIFIER: &str = crate::channel::APP_IDENTIFIER;

/// 取当前在用的节点：桌面端改了设置会换节点，每个请求现取
pub type NodeSource = Arc<dyn Fn() -> Arc<Node> + Send + Sync>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    Gui,
    Daemon,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerMeta {
    pub pid: u32,
    pub mode: ControlMode,
    pub channel: String,
    pub version: String,
    pub data_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrustedEntry {
    pub endpoint_id: String,
    pub device: crate::store::TrustedDevice,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalInfo {
    pub name: String,
    pub platform: String,
    pub endpoint_id: String,
    pub code: Option<String>,
    pub servers: Vec<crate::rendezvous::RdvServerState>,
    pub password: Option<String>,
    pub password_fixed: bool,
    pub pair_link: Option<String>,
    pub ticket: Option<String>,
    pub data_dir: String,
    pub inbox_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConnectedInfo {
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    pub code: Option<String>,
    pub path: crate::path::PathInfo,
    pub mutual: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PasswordAction {
    Show,
    Refresh,
    Fix,
    Unfix,
    Set {
        password: String,
        #[serde(default)]
        fix: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ShellClientMsg {
    Input { data: String },
    Resize { cols: u16, rows: u16 },
    Close,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Devices,
    /// 查询正在运行的服务端进程信息（区分 GUI 还是 headless daemon）
    DaemonPing,
    /// 请求无头守护进程优雅退出（桌面 GUI 拒绝通过命令行关闭）
    DaemonStop,
    /// 首次配对或主动连接一台新设备（支持设备码、配对链接、连接票据、双码文本、公钥等）
    Connect {
        target: String,
        #[serde(default)]
        password: Option<String>,
        #[serde(default)]
        mutual: bool,
    },
    /// 查看本机设备码、公钥、牵线服务器状态、可选配对密码与连接票据
    Info {
        #[serde(default)]
        show_password: bool,
        #[serde(default)]
        include_ticket: bool,
        #[serde(default)]
        ticket_with_password: bool,
    },
    /// 扫描/查看局域网内发现的设备
    Nearby {
        #[serde(default)]
        scan: bool,
    },
    /// 查看或管理本机配对密码
    Password {
        action: PasswordAction,
    },
    /// 受信设备管理
    TrustList,
    TrustAdd {
        target: String,
    },
    TrustRemove {
        target: String,
    },
    /// 已配对（同意过）设备管理
    PairedList,
    PairedRemove {
        target: String,
    },
    /// 从连接历史中遗忘某台设备
    ForgetDevice {
        target: String,
    },
    /// 设置设备备注
    SetRemark {
        target: String,
        remark: String,
    },
    /// 查看或踢出连入本机的活跃会话
    Sessions,
    KickSession {
        session: u64,
    },
    /// 列出对方（或本机）正在监听的本地端口
    Ports {
        target: String,
    },
    /// 列出/结束对方（或本机）持久化终端会话
    Terminals {
        target: String,
    },
    EndTerminal {
        target: String,
        session_id: String,
    },
    /// 查询所有可选子模块注册表与运行状态
    ModuleList,
    /// 启用或停用指定可选子模块（停用时可选清除本机模块数据）
    ModuleSetEnabled {
        id: crate::modules::ModuleId,
        enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        risk_acknowledged: Option<bool>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        purge: bool,
    },
    /// 停用并清除指定可选子模块的本机配置与缓存目录
    ModulePurge {
        id: crate::modules::ModuleId,
    },
    /// 查询单个或全部可选子模块运行状态
    ModuleStatus {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<crate::modules::ModuleId>,
    },
    /// 查询本机与可选跨机 Agent 配额总览（受 `agent_quota` 开关与防封号护栏约束）
    QuotaOverview {
        #[serde(default)]
        include_remote: bool,
        #[serde(default)]
        refresh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(default)]
        trigger: crate::agent_quota::RefreshTrigger,
    },
    /// 授权或取消授权 Tier-1 官方 CLI 配额探针
    QuotaSetProvider {
        provider: String,
        enabled: bool,
    },
    /// 配置低频前景自动刷新（严格 >= 15 分钟）
    QuotaSetAutoRefresh {
        enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_secs: Option<u64>,
    },
    /// 手动解除指定 Provider 的 403/429 熔断器
    QuotaResetBreaker {
        provider: String,
    },
    /// 对受信远端设备的 `agent_quota` 子模块发起受控操作（远程启用、授权、手动刷新或解除熔断）
    QuotaRemoteControl {
        target: String,
        action: crate::agent_quota::RemoteQuotaControlAction,
    },
    /// 无损安装或修复本机 Claude Code `statusLine` 只读配额采集脚本（串联原有命令）
    QuotaInstallClaudeStatusline,
    /// 外置加密同步与自托管二次验证指令（AME-1997）
    SyncCommand {
        request: crate::external_sync::SyncRpcRequest,
    },
    /// 查询本机与机群版本更新状态（AME-2010）
    VersionStatus,
    /// 巡检机群设备当前运行的版本与一致性状态
    VersionFleet {
        #[serde(default)]
        scope: crate::version_sync::FleetNotifyScope,
    },
    /// 向单台或一组受信子设备推送版本更新通知
    VersionNotify {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default)]
        scope: crate::version_sync::FleetNotifyScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_channel_mismatch: bool,
        #[serde(default = "default_true")]
        queue_offline: bool,
    },
    /// 向单台或一组设备推动版本更新（支持原生官方自动更新 + 旧版从机官方源引导兼容）
    VersionRemoteUpdate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        #[serde(default)]
        scope: crate::version_sync::FleetNotifyScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_channel_mismatch: bool,
        #[serde(default = "default_true")]
        queue_offline: bool,
        #[serde(default = "default_true")]
        allow_exec_fallback: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        notify_only: bool,
    },
    /// 忽略当前待处理或指定版本的更新通知
    VersionDismiss {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    /// 设置本机接收更新通知的策略（notify / ignore）
    VersionSetPolicy {
        policy: crate::version_sync::UpdateNoticePolicy,
    },
    /// 设置本机升版后是否自动通知落后子设备
    VersionSetAutoNotify {
        enabled: bool,
    },
    /// 列出对方（或本机）已安装的 CLI AI
    Agents {
        target: String,
        #[serde(default)]
        refresh: bool,
    },
    /// 运行网络诊断与 IPv6 体检
    Diagnose,
    /// 探测当前中继节点池延迟与可用性
    RelayProbe,
    /// 启动反向端口转发（或借网直出 HTTP 代理），流式保持直到连接断开
    ReverseForward {
        target: String,
        #[serde(default)]
        remote_port: Option<u16>,
        local_target: String,
        #[serde(default)]
        proxy: Option<crate::reverse::ProxyKind>,
    },
    /// 打开或附着远程交互式 PTY 终端会话
    Shell {
        target: String,
        cols: u16,
        rows: u16,
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        ephemeral: bool,
    },
    /// 路径要是绝对路径，命令行和软件的当前目录不一样。
    /// to 是对方电脑上的目录：写了就放到那里（同名盖掉），不写放进对方的收件目录
    Send {
        target: String,
        paths: Vec<PathBuf>,
        #[serde(default)]
        to: Option<String>,
    },
    /// 把对方电脑上的文件拉到本机的 to 目录（绝对路径，同名盖掉）；paths 是对方电脑上的路径
    Pull { target: String, paths: Vec<String>, to: PathBuf },
    /// 在对方电脑上跑一条命令；命令行断开就取消它。
    /// 可选携带配对密码与 mutual，用于首次未配对时的单步连接并执行。
    Exec {
        target: String,
        command: String,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        timeout_secs: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        mutual: bool,
    },
    Inbox { limit: usize },
    Transfers,
    /// Run a collaboration request through the durable local delivery layer.
    Collab {
        target: Option<String>,
        request: CollaborationRequest,
    },
    CollabDeliveries,
    /// 读对方电脑上的文本文件（不超过 5 MB，UTF-8）
    ReadFile { target: String, path: String },
    /// 把 text 整个写进对方电脑上的文件，没有就新建；原来有 BOM 的保留
    WriteFile { target: String, path: String, text: String },
    /// 按原文替换：old 在文件里必须正好出现一次（all 时全部替换）；写回时核对文件没被别人改过
    EditFile {
        target: String,
        path: String,
        old: String,
        new: String,
        #[serde(default)]
        all: bool,
    },
    /// 列目录
    ListEntries { target: String, path: String },
    /// 编辑器的其他文件操作：找文件、搜内容、新建目录、改名、移到废纸篓
    Edit { target: String, request: crate::remote_ops::EditRequest },
    /// 截对方一张屏幕（MCP 的 p2p_screenshot 用）：对方要同意，和查看画面一样
    Screenshot {
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_width: Option<u32>,
    },
    /// 接到对方电脑 localhost 的某个端口：回 PipeOpened 以后这条控制连接上就是原样的字节（给 OpenSSH 的 ProxyCommand 用）。
    /// ssh 为真时不看 port，接对方的 SSH 服务（由对方挑），pubkey 交给对方记下、免密码登录
    Pipe {
        target: String,
        port: u16,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        ssh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pubkey: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reply {
    Devices { devices: Vec<KnownDevice> },
    DaemonPong { meta: ServerMeta },
    Connected { info: ConnectedInfo },
    Info { info: LocalInfo },
    Nearby { devices: Vec<crate::lan::NearbyDevice> },
    Password { password: Option<String>, fixed: bool },
    TrustList { devices: Vec<TrustedEntry> },
    Sessions { sessions: Vec<crate::host::SessionSummary> },
    Ports { ports: Vec<crate::ports::ListeningPort> },
    Terminals { sessions: Vec<crate::proto::TerminalSession> },
    Modules {
        modules: Vec<crate::modules::ModuleView>,
    },
    Module {
        module: crate::modules::ModuleView,
    },
    QuotaOverview {
        overview: crate::agent_quota::QuotaOverview,
    },
    QuotaConfig {
        config: crate::agent_quota::AgentQuotaConfig,
    },
    QuotaRemoteControl {
        result: crate::agent_quota::RemoteQuotaControlResult,
    },
    QuotaClaudeInstall {
        report: crate::agent_quota::ClaudeStatusLineInstallReport,
    },
    SyncResult {
        response: crate::external_sync::SyncRpcResponse,
    },
    VersionStatus {
        status: crate::version_sync::VersionSyncStatusView,
    },
    VersionFleet {
        local: crate::version_sync::PeerVersionInfo,
        peers: Vec<crate::version_sync::FleetPeerVersionView>,
    },
    VersionNotifyResult {
        results: Vec<crate::version_sync::PeerNotifyDeliveryResult>,
        status: crate::version_sync::VersionSyncStatusView,
    },
    Agents { agents: Vec<crate::launchers::InstalledAgent> },
    Diagnose { diagnosis: serde_json::Value },
    RelayProbe { results: Vec<crate::relay::RelayProbeResult> },
    ReverseOpened {
        remote_port: u16,
        target: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proxy: Option<crate::reverse::ProxyKind>,
    },
    ShellOpened {
        shell: String,
        session_id: String,
    },
    ShellOut { data: String },
    ShellExit { code: Option<u32> },
    Ack { message: String },
    /// 发文件的进度，最后一条换成 Done
    Progress { transfer: Transfer },
    Done { transfer: Transfer },
    Inbox { items: Vec<InboxItem>, dir: String },
    Transfers { transfers: Vec<Transfer> },
    /// 还在连对方（对方可能要点同意），每秒报一次，命令行好给出提示
    Status { message: String },
    /// 截好的图：PNG 的 base64。relay：这次走的是中继（图缩小过）
    Screenshot { width: u32, height: u32, display: String, relay: bool, png: String },
    /// 端口接通了，之后是原样的字节。relay：现在走的是中继（直连优先，中继只是兜底，会比较慢）
    PipeOpened { relay: bool },
    /// 命令的一段输出，原始字节的 base64
    ExecOut { stderr: bool, data: String },
    /// 命令结束了
    ExecDone {
        code: Option<i32>,
        signal: Option<i32>,
        timed_out: bool,
    },
    Collab { reply: crate::collaboration::model::Reply },
    CollabDeliveries { deliveries: Vec<delivery::Delivery> },
    File { meta: crate::remote_fs::FileMeta, text: String },
    /// 写好了；按原文替换时 replaced 是替换了几处
    Saved {
        meta: crate::remote_fs::FileMeta,
        #[serde(default)]
        replaced: usize,
    },
    Entries { listing: crate::remote_fs::EntryListing },
    EditDone { reply: crate::remote_ops::EditReply },
    Error { message: String },
}

#[derive(Debug, Clone)]
pub struct ShellOpenedInfo {
    pub shell: String,
    pub session_id: String,
}

/// 命令输出的一段，装进 JSON 的样子
pub fn encode_output(data: &[u8]) -> String {
    B64.encode(data)
}

pub fn decode_output(data: &str) -> Vec<u8> {
    B64.decode(data).unwrap_or_default()
}

/// 便携版（绿色版）的标记文件：程序旁边有它，数据就放在程序旁边，不用系统的用户目录。
/// 文件内容是数据目录（相对标记文件所在的文件夹），空的就是旁边的 data 文件夹。
/// 便携版 zip 里自带一个空的；命令行工具拷到 data\bin 里时旁边放一个写着 ".." 的，指回同一个数据目录
pub const PORTABLE_MARKER: &str = "portable";

/// 当前程序是便携版时的数据目录
pub fn portable_data_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    portable_data_dir_at(exe.parent()?)
}

/// dir 里有便携版标记时，它指的数据目录
pub fn portable_data_dir_at(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join(PORTABLE_MARKER)).ok()?;
    let rel = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("data");
    let path = dir.join(rel);
    // 去掉 ".."，日志、提示里好看；文件夹还没建时就用原样拼的
    Some(std::fs::canonicalize(&path).map(strip_verbatim).unwrap_or(path))
}

/// Windows 上 canonicalize 会加 \\?\ 前缀，有的程序不认
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

/// 按发布通道解析系统默认数据目录（供 CLI `--channel stable|canary` 使用）
pub fn data_dir_for_channel(channel: crate::channel::ReleaseChannel) -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home()?.join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home().map(|h| h.join(".local/share")))?
    };
    Some(base.join(crate::channel::app_identifier(channel)))
}

/// 桌面端的数据目录：P2PCLI_DATA_DIR 指定的（一台机器开两份测试时用）> 便携版旁边的 > 系统的用户目录
pub fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("P2PCLI_DATA_DIR") {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = portable_data_dir() {
        return Some(dir);
    }
    data_dir_for_channel(crate::channel::current())
}

#[cfg(unix)]
fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join("control.sock")
}

/// 这个数据目录的桌面版的本机控制口（命名管道）。Windows 系统服务也拿它判断桌面版开着没有
#[cfg(windows)]
pub fn pipe_name(data_dir: &Path) -> String {
    let key = data_dir.to_string_lossy().to_lowercase();
    format!(r"\\.\pipe\p2pcli-{}", &blake3::hash(key.as_bytes()).to_hex()[..16])
}

/// 检测给定数据目录下是否已有正在运行且可连接的控制口（GUI 或无头守护进程）
pub async fn is_running(data_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(socket_path(data_dir)).await.is_ok()
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        const ERROR_PIPE_BUSY: i32 = 231;
        let name = pipe_name(data_dir);
        match ClientOptions::new().open(&name) {
            Ok(_) => true,
            Err(e) => e.raw_os_error() == Some(ERROR_PIPE_BUSY),
        }
    }
}

/// 起本机控制口，在后台一直收请求（桌面端 GUI 模式）
pub async fn serve(data_dir: &Path, node: NodeSource) -> Result<()> {
    serve_with_mode(data_dir, node, ControlMode::Gui, None).await
}

/// 起本机控制口，在后台一直收请求（无头守护进程模式，收到 `DaemonStop` 时通过 `shutdown` 通知退出）
pub async fn serve_daemon(
    data_dir: &Path,
    node: NodeSource,
    shutdown: Arc<tokio::sync::Notify>,
) -> Result<()> {
    serve_with_mode(data_dir, node, ControlMode::Daemon, Some(shutdown)).await
}

#[derive(Clone)]
struct ServerContext {
    node: NodeSource,
    mode: ControlMode,
    shutdown: Option<Arc<tokio::sync::Notify>>,
}

impl ServerContext {
    fn meta(&self) -> ServerMeta {
        let node = (self.node)();
        ServerMeta {
            pid: std::process::id(),
            mode: self.mode,
            channel: if crate::channel::is_canary() {
                "canary".into()
            } else {
                "stable".into()
            },
            version: node
                .me
                .version
                .clone()
                .unwrap_or_else(|| crate::channel::BUILD_VERSION.to_string()),
            data_dir: node.config().data_dir.display().to_string(),
        }
    }
}

#[cfg(unix)]
async fn serve_with_mode(
    data_dir: &Path,
    node: NodeSource,
    mode: ControlMode,
    shutdown: Option<Arc<tokio::sync::Notify>>,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let path = socket_path(data_dir);
    // 上次没删掉的 socket 文件：连得上说明还有一份在跑，不抢；连不上就删掉重建
    if path.exists() {
        if tokio::net::UnixStream::connect(&path).await.is_ok() {
            return Err(anyhow!("已经有一份 P2PCLI 在用这个数据目录"));
        }
        let _ = std::fs::remove_file(&path);
    }
    let listener = tokio::net::UnixListener::bind(&path).with_context(|| format!("起控制口失败：{}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let ctx = ServerContext { node, mode, shutdown };
    tokio::spawn(async move {
        loop {
            let accept = listener.accept();
            let accepted = match &ctx.shutdown {
                Some(notify) => {
                    tokio::select! {
                        _ = notify.notified() => {
                            let _ = std::fs::remove_file(&path);
                            break;
                        }
                        res = accept => res,
                    }
                }
                None => accept.await,
            };
            match accepted {
                Ok((stream, _)) => {
                    let ctx = ctx.clone();
                    tokio::spawn(async move {
                        if let Err(e) = handle_with_ctx(stream, ctx).await {
                            debug!("控制口请求出错：{e:#}");
                        }
                    });
                }
                Err(e) => {
                    warn!("控制口出错：{e}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    });
    Ok(())
}

#[cfg(windows)]
async fn serve_with_mode(
    data_dir: &Path,
    node: NodeSource,
    mode: ControlMode,
    shutdown: Option<Arc<tokio::sync::Notify>>,
) -> Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = pipe_name(data_dir);
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .create(&name)
        .context("起控制口失败，可能已经有一份 P2PCLI 在用这个数据目录")?;
    let ctx = ServerContext { node, mode, shutdown };
    tokio::spawn(async move {
        loop {
            let connected = match &ctx.shutdown {
                Some(notify) => {
                    tokio::select! {
                        _ = notify.notified() => break,
                        res = server.connect() => res,
                    }
                }
                None => server.connect().await,
            };
            // 先建好下一个管道再处理这一个，中间来的连接不会扑空
            let next = match ServerOptions::new().create(&name) {
                Ok(next) => next,
                Err(e) => return warn!("控制口建不了新管道：{e}"),
            };
            let client = std::mem::replace(&mut server, next);
            if let Err(e) = connected {
                debug!("控制口连接失败：{e}");
                continue;
            }
            let ctx = ctx.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_with_ctx(client, ctx).await {
                    debug!("控制口请求出错：{e:#}");
                }
            });
        }
    });
    Ok(())
}

/// 在任意双工流（Unix socket / NamedPipe / 内存 `tokio::io::duplex`）上处理单次控制口会话。
/// 供控制口监听与纯 CLI 独立节点直连复用同一套业务分支。
pub async fn handle_stream<S: AsyncRead + AsyncWrite + Unpin>(stream: S, node: NodeSource) -> Result<()> {
    handle_with_ctx(
        stream,
        ServerContext {
            node,
            mode: ControlMode::Daemon,
            shutdown: None,
        },
    )
    .await
}

async fn handle_with_ctx<S: AsyncRead + AsyncWrite + Unpin>(stream: S, ctx: ServerContext) -> Result<()> {
    let (r, mut w) = tokio::io::split(stream);
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    // 写文件时整个文件内容都在这一行里（最大 16 MB，JSON 转义后会变长）
    (&mut reader).take(48 << 20).read_line(&mut line).await?;
    let req: Request = match serde_json::from_str(line.trim()) {
        Ok(req) => req,
        Err(e) => {
            let message = format!("请求看不懂：{e}。命令行和 P2PCLI 的版本可能不一致");
            return send(&mut w, &Reply::Error { message }).await;
        }
    };
    let node = (ctx.node)();
    match req {
        Request::DaemonPing => send(&mut w, &Reply::DaemonPong { meta: ctx.meta() }).await?,
        Request::DaemonStop => match (ctx.mode, ctx.shutdown) {
            (ControlMode::Daemon, Some(notify)) => {
                send(&mut w, &Reply::Ack { message: "正在停止 P2PCLI 守护进程".into() }).await?;
                let _ = w.shutdown().await;
                notify.notify_one();
                return Ok(());
            }
            (ControlMode::Gui, _) => {
                send(&mut w, &Reply::Error { message: "当前运行的是桌面端 P2PCLI 窗口，不能用 daemon stop 关闭".into() }).await?;
            }
            _ => {
                send(&mut w, &Reply::Error { message: "当前实例不支持通过控制口停止".into() }).await?;
            }
        },
        Request::Devices => send(&mut w, &Reply::Devices { devices: node.known_devices() }).await?,
        Request::Connect { target, password, mutual } => {
            if let Some((remote, resolved_code, mutual_done)) =
                connect_target_stream(&node, &target, password, mutual, &mut w).await?
            {
                let code = resolved_code.or_else(|| {
                    node.recent
                        .list()
                        .into_iter()
                        .find(|d| d.endpoint_id == remote.info.endpoint_id)
                        .map(|d| d.code)
                });
                send(
                    &mut w,
                    &Reply::Connected {
                        info: ConnectedInfo {
                            endpoint_id: remote.info.endpoint_id.clone(),
                            name: remote.info.name.clone(),
                            platform: remote.info.platform.clone(),
                            code,
                            path: remote.path(),
                            mutual: mutual_done,
                        },
                    },
                )
                .await?;
            }
        }
        Request::Info { show_password, include_ticket, ticket_with_password } => {
            let reply = collect_local_info(&node, show_password, include_ticket, ticket_with_password)
                .await
                .map(|info| Reply::Info { info });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::Nearby { scan } => {
            if scan && let Some(lan) = &node.lan {
                let _ = lan.scan(node.id()).await;
            }
            send(&mut w, &Reply::Nearby { devices: node.nearby() }).await?;
        }
        Request::Password { action } => {
            let reply = handle_password_action(&node, action);
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::TrustList => {
            let devices = node
                .host
                .trust
                .list()
                .into_iter()
                .map(|(endpoint_id, device)| TrustedEntry { endpoint_id, device })
                .collect();
            send(&mut w, &Reply::TrustList { devices }).await?;
        }
        Request::TrustAdd { target } => {
            let reply = add_trust_target(&node, &target).map(|message| Reply::Ack { message });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::TrustRemove { target } => {
            let reply = remove_store_target(&node, &node.host.trust, &target, "受信设备")
                .map(|message| Reply::Ack { message });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::PairedList => {
            let devices = node
                .host
                .paired
                .list()
                .into_iter()
                .map(|(endpoint_id, device)| TrustedEntry { endpoint_id, device })
                .collect();
            send(&mut w, &Reply::TrustList { devices }).await?;
        }
        Request::PairedRemove { target } => {
            let reply = remove_store_target(&node, &node.host.paired, &target, "已配对设备")
                .map(|message| Reply::Ack { message });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::ForgetDevice { target } => {
            let reply = forget_device_target(&node, &target).map(|message| Reply::Ack { message });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::SetRemark { target, remark } => {
            let reply = set_remark_target(&node, &target, &remark).map(|message| Reply::Ack { message });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::Sessions => {
            send(&mut w, &Reply::Sessions { sessions: node.host.sessions() }).await?;
        }
        Request::KickSession { session } => {
            if node.host.kick(session) {
                send(&mut w, &Reply::Ack { message: format!("已断开会话 #{session}") }).await?;
            } else {
                send(&mut w, &Reply::Error { message: format!("找不到会话 #{session}") }).await?;
            }
        }
        Request::Ports { target } => {
            if target.trim().eq_ignore_ascii_case("local") {
                let reply = crate::ports::listening().await.map(|ports| Reply::Ports { ports });
                send(&mut w, &reply_or_error(reply)).await?;
            } else {
                let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
                let reply = remote.list_ports().await.map(|ports| Reply::Ports { ports });
                send(&mut w, &reply_or_error(reply)).await?;
            }
        }
        Request::Terminals { target } => {
            let Some(remote) = connect_remote_or_local(&node, &target, &mut w).await? else { return Ok(()) };
            let reply = remote.list_terminals().await.map(|sessions| Reply::Terminals { sessions });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::EndTerminal { target, session_id } => {
            let Some(remote) = connect_remote_or_local(&node, &target, &mut w).await? else { return Ok(()) };
            let reply = remote
                .end_terminal(session_id.clone())
                .await
                .map(|()| Reply::Ack { message: format!("已结束终端会话 {session_id}") });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::ModuleList => {
            send(
                &mut w,
                &Reply::Modules {
                    modules: node.host.modules.list_modules(),
                },
            )
            .await?;
        }
        Request::ModuleSetEnabled {
            id,
            enabled,
            risk_acknowledged,
            purge,
        } => {
            let reply = if !enabled && purge {
                node.host.modules.purge_module_data(id)
            } else {
                node.host
                    .modules
                    .set_module_enabled_with_ack(id, enabled, risk_acknowledged)
            }
            .map(|module| Reply::Module { module });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::ModulePurge { id } => {
            let reply = node
                .host
                .modules
                .purge_module_data(id)
                .map(|module| Reply::Module { module });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::ModuleStatus { id } => match id {
            Some(id) => {
                send(
                    &mut w,
                    &Reply::Module {
                        module: node.host.modules.get_module(id),
                    },
                )
                .await?;
            }
            None => {
                send(
                    &mut w,
                    &Reply::Modules {
                        modules: node.host.modules.list_modules(),
                    },
                )
                .await?;
            }
        },
        Request::QuotaOverview {
            include_remote,
            refresh,
            provider,
            trigger,
        } => {
            let reply = node
                .quota_overview(include_remote, refresh, trigger, provider.as_deref())
                .await
                .map(|overview| Reply::QuotaOverview { overview });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::QuotaSetProvider { provider, enabled } => {
            let reply = node
                .host
                .agent_quota
                .set_provider_enabled(&provider, enabled)
                .map(|config| Reply::QuotaConfig { config });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::QuotaSetAutoRefresh {
            enabled,
            interval_secs,
        } => {
            let reply = node
                .host
                .agent_quota
                .set_auto_refresh(enabled, interval_secs)
                .map(|config| Reply::QuotaConfig { config });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::QuotaResetBreaker { provider } => {
            let reply = node
                .host
                .agent_quota
                .reset_breaker(&provider)
                .map(|config| Reply::QuotaConfig { config });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::QuotaRemoteControl { target, action } => {
            let reply = node
                .remote_quota_control(&target, action)
                .await
                .map(|result| Reply::QuotaRemoteControl { result });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::QuotaInstallClaudeStatusline => {
            let reply = node
                .host
                .agent_quota
                .install_claude_statusline()
                .map(|report| Reply::QuotaClaudeInstall { report });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::SyncCommand { request } => {
            let reply = node
                .external_sync
                .handle_rpc(request)
                .await
                .map(|response| Reply::SyncResult { response });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::VersionStatus => {
            send(
                &mut w,
                &Reply::VersionStatus {
                    status: node.host.version_sync.status(),
                },
            )
            .await?;
        }
        Request::VersionFleet { scope } => {
            let local = node
                .host
                .version_sync
                .local_info(node.external_sync.role_string_if_enabled());
            let peers = node.fleet_versions(scope).await;
            send(&mut w, &Reply::VersionFleet { local, peers }).await?;
        }
        Request::VersionNotify {
            target,
            scope,
            message,
            force,
            allow_channel_mismatch,
            queue_offline,
        } => {
            let reply = node
                .push_version_update_notice(
                    target,
                    scope,
                    message,
                    force,
                    allow_channel_mismatch,
                    queue_offline,
                )
                .await
                .map(|results| Reply::VersionNotifyResult {
                    results,
                    status: node.host.version_sync.status(),
                });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::VersionRemoteUpdate {
            target,
            scope,
            message,
            force,
            allow_channel_mismatch,
            queue_offline,
            allow_exec_fallback,
            notify_only,
        } => {
            let reply = node
                .remote_update_fleet(
                    target,
                    scope,
                    message,
                    force,
                    allow_channel_mismatch,
                    queue_offline,
                    allow_exec_fallback,
                    notify_only,
                )
                .await
                .map(|results| Reply::VersionNotifyResult {
                    results,
                    status: node.host.version_sync.status(),
                });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::VersionDismiss { version } => {
            let reply = node
                .host
                .version_sync
                .dismiss_pending(version)
                .map(|status| Reply::VersionStatus { status });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::VersionSetPolicy { policy } => {
            let reply = node
                .host
                .version_sync
                .set_receive_policy(policy)
                .map(|status| Reply::VersionStatus { status });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::VersionSetAutoNotify { enabled } => {
            let reply = node
                .host
                .version_sync
                .set_auto_notify_peers(enabled)
                .map(|status| Reply::VersionStatus { status });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::Agents { target, refresh } => {
            let Some(remote) = connect_remote_or_local(&node, &target, &mut w).await? else { return Ok(()) };
            let reply = remote.installed_agents(refresh).await.map(|agents| Reply::Agents { agents });
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::Diagnose => {
            let diagnosis = crate::diag::diagnose(&node).await;
            let reply = serde_json::to_value(&diagnosis)
                .map(|diagnosis| Reply::Diagnose { diagnosis })
                .map_err(anyhow::Error::from);
            send(&mut w, &reply_or_error(reply)).await?;
        }
        Request::RelayProbe => {
            let results = node.probe_relays(None).await;
            send(&mut w, &Reply::RelayProbe { results }).await?;
        }
        Request::ReverseForward { target, remote_port, local_target, proxy } => {
            let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
            let port = remote_port.unwrap_or(0);
            let started = if local_target == crate::reverse::DIRECT_PROXY_TARGET {
                crate::reverse::ReverseForward::start_direct_proxy(remote, port).await
            } else {
                crate::reverse::ReverseForward::start(remote, port, local_target, proxy).await
            };
            let rf = match started {
                Ok(rf) => rf,
                Err(e) => return send(&mut w, &Reply::Error { message: format!("{e:#}") }).await,
            };
            send(
                &mut w,
                &Reply::ReverseOpened {
                    remote_port: rf.remote_port,
                    target: rf.target.clone(),
                    proxy: rf.proxy,
                },
            )
            .await?;
            let mut gone = std::pin::pin!(wait_closed(&mut reader));
            loop {
                tokio::select! {
                    _ = &mut gone => break,
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {
                        if rf.is_finished() {
                            let _ = send(&mut w, &Reply::Error { message: "反向转发已断开".into() }).await;
                            break;
                        }
                    }
                }
            }
            drop(rf);
        }
        Request::Shell { target, cols, rows, session_id, ephemeral } => {
            shell(&node, &mut reader, &mut w, &target, cols, rows, session_id, ephemeral).await?;
        }
        Request::Inbox { limit } => {
            let dir = node.files.inbox_root().display().to_string();
            send(&mut w, &Reply::Inbox { items: node.files.inbox(limit), dir }).await?
        }
        Request::Transfers => send(&mut w, &Reply::Transfers { transfers: node.files.transfers() }).await?,
        Request::Collab { target, request } => {
            match delivery::dispatch(&node, target.as_deref(), request).await {
                Ok(reply) => send(&mut w, &Reply::Collab { reply }).await?,
                Err(error) => return send(&mut w, &Reply::Error { message: format!("transport: {error:#}") }).await,
            }
        }
        Request::CollabDeliveries => {
            let deliveries = delivery::list(node.host.collaboration.data_dir())?;
            send(&mut w, &Reply::CollabDeliveries { deliveries }).await?;
        }
        Request::Send { target, paths, to } => {
            let started = node.find_device(&target).and_then(|d| match to {
                Some(dest) => node.start_put(&d, paths, dest),
                None => node.start_send(&d, paths),
            });
            match started {
                Ok(id) => follow_transfer(&node, &id, &mut w).await?,
                Err(e) => return send(&mut w, &Reply::Error { message: format!("{e:#}") }).await,
            }
        }
        Request::Pull { target, paths, to } => match node.find_device(&target).and_then(|d| node.start_pull(&d, paths, to)) {
            Ok(id) => follow_transfer(&node, &id, &mut w).await?,
            Err(e) => return send(&mut w, &Reply::Error { message: format!("{e:#}") }).await,
        },
        Request::Exec { target, command, cwd, timeout_secs, password, mutual } => {
            exec(&node, &mut reader, &mut w, &target, &command, cwd, timeout_secs, password, mutual).await?
        }
        Request::ReadFile { target, path } => {
            let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
            let reply = remote.read_file(path, false).await.map(|(meta, text)| Reply::File { meta, text });
            send(&mut w, &reply_or_error(reply)).await?
        }
        Request::WriteFile { target, path, text } => {
            let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
            // 原来的文件有 BOM 就留着；读不出来（不存在、太大）当没有
            let bom = remote.read_file(path.clone(), false).await.map(|(meta, _)| meta.bom).unwrap_or(false);
            let reply = remote.write_file(path, text, bom, None, true).await.map(|meta| Reply::Saved { meta, replaced: 0 });
            send(&mut w, &reply_or_error(reply)).await?
        }
        Request::EditFile { target, path, old, new, all } => {
            let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
            send(&mut w, &reply_or_error(edit_file(&remote, path, old, new, all).await)).await?
        }
        Request::ListEntries { target, path } => {
            let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
            let reply = remote.list_entries(path).await.map(|listing| Reply::Entries { listing });
            send(&mut w, &reply_or_error(reply)).await?
        }
        Request::Edit { target, request } => {
            let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
            let reply = remote.edit(request).await.map(|reply| Reply::EditDone { reply });
            send(&mut w, &reply_or_error(reply)).await?
        }
        Request::Screenshot { target, display, max_width } => {
            let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
            let reply = remote.screenshot(display, max_width.unwrap_or(1440)).await.map(|(shot, display, relay)| Reply::Screenshot {
                width: shot.width,
                height: shot.height,
                display,
                relay,
                png: B64.encode(&shot.png),
            });
            send(&mut w, &reply_or_error(reply)).await?
        }
        Request::Pipe { target, port, ssh, pubkey } => {
            let Some(remote) = connect_remote(&node, &target, &mut w).await? else { return Ok(()) };
            // SSH、IDE 是持续流量：直连优先，还在中继上的话先等一会儿直连
            let path = remote.wait_direct(crate::path::DIRECT_WAIT).await;
            let opened = if ssh { remote.open_ssh(pubkey).await } else { remote.open_port(port).await };
            let tunnel = match opened {
                Ok(t) => t,
                Err(e) => return send(&mut w, &Reply::Error { message: format!("{e:#}") }).await,
            };
            send(&mut w, &Reply::PipeOpened { relay: path.kind == crate::path::PathKind::Relay }).await?;
            // reader 里可能已经缓存了命令行紧跟着发来的字节，整个 BufReader 一起接上
            if let Err(e) = tunnel.pipe_with(tokio::io::join(&mut reader, &mut w)).await {
                tracing::debug!(port, "管道断开：{e:#}");
            }
        }
    }
    let _ = w.shutdown().await;
    Ok(())
}

async fn collect_local_info(
    node: &Node,
    show_password: bool,
    include_ticket: bool,
    ticket_with_password: bool,
) -> Result<LocalInfo> {
    let code = node.rdv.as_ref().and_then(|r| r.code());
    let pw = node.host.password();
    let endpoint_id = node.id().to_string();
    let pair_link = show_password.then(|| {
        crate::passcode::build_pair_link(code.as_deref(), &pw, &endpoint_id, &node.me.name)
    });
    let ticket = if include_ticket {
        Some(node.connect_ticket(ticket_with_password).await?)
    } else {
        None
    };
    Ok(LocalInfo {
        name: node.me.name.clone(),
        platform: node.me.platform.clone(),
        endpoint_id,
        code,
        servers: node.rdv.as_ref().map(|r| r.servers()).unwrap_or_default(),
        password: show_password.then_some(pw),
        password_fixed: node.host.password_fixed(),
        pair_link,
        ticket,
        data_dir: node.config().data_dir.display().to_string(),
        inbox_dir: node.files.inbox_root().display().to_string(),
    })
}

fn handle_password_action(node: &Node, action: PasswordAction) -> Result<Reply> {
    match action {
        PasswordAction::Show => Ok(Reply::Password {
            password: Some(node.host.password()),
            fixed: node.host.password_fixed(),
        }),
        PasswordAction::Refresh => Ok(Reply::Password {
            password: Some(node.host.regenerate_password()),
            fixed: node.host.password_fixed(),
        }),
        PasswordAction::Fix => {
            node.host.set_password_fixed(true)?;
            Ok(Reply::Password {
                password: Some(node.host.password()),
                fixed: true,
            })
        }
        PasswordAction::Unfix => {
            node.host.set_password_fixed(false)?;
            Ok(Reply::Password {
                password: Some(node.host.password()),
                fixed: false,
            })
        }
        PasswordAction::Set { password, fix } => {
            if fix {
                node.host.set_password_fixed(true)?;
            }
            let updated = node.host.update_password(&password)?;
            Ok(Reply::Password {
                password: Some(updated),
                fixed: node.host.password_fixed(),
            })
        }
    }
}

fn resolve_id_name_platform(node: &Node, target: &str) -> Result<(iroh::EndpointId, String, String)> {
    let trimmed = target.trim();
    if let Ok(dev) = node.find_device(trimmed) {
        let id: iroh::EndpointId = dev.endpoint_id.parse().context("设备公钥不对")?;
        return Ok((id, dev.name, dev.platform));
    }
    if let Ok(id) = trimmed.parse::<iroh::EndpointId>() {
        let s = id.to_string();
        return Ok((id, s[..8.min(s.len())].to_string(), "unknown".into()));
    }
    bail!("找不到设备 {trimmed}，可传设备名、9 位设备码或 64 位完整公钥")
}

fn add_trust_target(node: &Node, target: &str) -> Result<String> {
    let (id, name, platform) = resolve_id_name_platform(node, target)?;
    if id == node.id() {
        bail!("这是本机设备");
    }
    node.host.trust.add(&id, &name, &platform)?;
    if !matches!(platform.as_str(), "android" | "ios" | "harmonyos") {
        let _ = node.recent.upsert_endpoint(&id.to_string(), &name, &platform);
        node.prober.refresh_now();
    }
    Ok(format!("已将 {name}（{}）加入受信设备", &id.to_string()[..8]))
}

fn remove_store_target(
    node: &Node,
    store: &crate::store::TrustStore,
    target: &str,
    label: &str,
) -> Result<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        bail!("请指定要移除的设备");
    }
    if store.remove(trimmed)? {
        return Ok(format!("已从{label}移除 {trimmed}"));
    }
    if let Ok(dev) = node.find_device(trimmed)
        && store.remove(&dev.endpoint_id)?
    {
        return Ok(format!("已从{label}移除 {}（{}）", dev.name, &dev.endpoint_id[..8.min(dev.endpoint_id.len())]));
    }
    let lower = trimmed.to_ascii_lowercase();
    let list = store.list();
    let matched: Vec<_> = list
        .iter()
        .filter(|(id, d)| {
            id.to_ascii_lowercase() == lower
                || (lower.len() >= 6 && id.to_ascii_lowercase().starts_with(&lower))
                || d.name.to_ascii_lowercase() == lower
                || d.name.to_ascii_lowercase().contains(&lower)
        })
        .collect();
    match matched.as_slice() {
        [] => bail!("{label}里没有 {trimmed}"),
        [(id, d)] => {
            store.remove(id)?;
            Ok(format!("已从{label}移除 {}（{}）", d.name, &id[..8.min(id.len())]))
        }
        many => {
            let names: Vec<String> = many.iter().map(|(id, d)| format!("{}（{}）", d.name, &id[..8.min(id.len())])).collect();
            bail!("有多个{label}匹配：{}，请传完整公钥", names.join("、"))
        }
    }
}

fn forget_device_target(node: &Node, target: &str) -> Result<String> {
    let trimmed = target.trim();
    if let Some(code) = crate::rendezvous::normalize_code(trimmed) {
        if node.recent.get(&code).is_none() {
            bail!("连接历史里没有设备码 {code}");
        }
        node.forget_recent(&code)?;
        return Ok(format!("已从连接历史移除设备码 {code}"));
    }
    let dev = node.find_device(trimmed)?;
    let target_key = dev.code.as_deref().filter(|c| !c.is_empty()).unwrap_or(&dev.endpoint_id);
    if !node.recent.list().iter().any(|d| d.endpoint_id == dev.endpoint_id) {
        bail!("设备 {} 不在连接历史里，若要取消授权请使用 `p2pcli trust remove` 或 `p2pcli paired remove`", dev.name);
    }
    node.forget_recent(target_key)?;
    Ok(match &dev.code {
        Some(code) if !code.is_empty() => format!("已从连接历史移除 {}（设备码 {code}）", dev.name),
        _ => format!("已从连接历史移除 {}", dev.name),
    })
}

fn set_remark_target(node: &Node, target: &str, remark: &str) -> Result<String> {
    let (id, name, _) = resolve_id_name_platform(node, target)?;
    let saved = node.recent.set_device_remark(&id.to_string(), remark)?;
    if saved.is_empty() {
        Ok(format!("已清除 {name} 的备注"))
    } else {
        Ok(format!("已将 {name} 的备注设为：{saved}"))
    }
}

fn reply_or_error(reply: Result<Reply>) -> Reply {
    reply.unwrap_or_else(|e| {
        let message = format!("{e:#}");
        // 保存时发现文件被别人改过：说清楚怎么办
        if message.contains(crate::remote_fs::CONFLICT) {
            Reply::Error { message: "文件在读出来以后又被别人改过了（可能是对方终端里的程序或编辑器），请重新读一遍再改".into() }
        } else {
            Reply::Error { message }
        }
    })
}

async fn connect_remote_or_local<W: AsyncWrite + Unpin>(
    node: &Arc<Node>,
    target: &str,
    w: &mut W,
) -> Result<Option<Arc<crate::client::RemoteHost>>> {
    #[cfg(feature = "host")]
    if target.trim().eq_ignore_ascii_case("local") {
        return Ok(Some(Arc::new(node.local_remote().await)));
    }
    connect_remote(node, target, w).await
}

/// 连上对方：可能要等它点同意，期间每秒报一次；连不上已经把错误回给命令行了，返回空
async fn connect_remote<W: AsyncWrite + Unpin>(node: &Arc<Node>, target: &str, w: &mut W) -> Result<Option<Arc<crate::client::RemoteHost>>> {
    let device = match node.find_device(target) {
        Ok(d) => d,
        Err(e) => { send(w, &Reply::Error { message: format!("{e:#}") }).await?; return Ok(None); }
    };
    let connect = node.remote_for(&device);
    tokio::pin!(connect);
    let remote = loop {
        tokio::select! {
            r = &mut connect => break r,
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                send(w, &Reply::Status { message: format!("正在连接 {}", device.name) }).await?;
            }
        }
    };
    match remote {
        Ok(remote) => Ok(Some(remote)),
        Err(e) => { send(w, &Reply::Error { message: format!("{e:#}") }).await?; Ok(None) }
    }
}

async fn connect_target_stream<W: AsyncWrite + Unpin>(
    node: &Arc<Node>,
    raw_target: &str,
    password: Option<String>,
    mutual: bool,
    w: &mut W,
) -> Result<Option<(Arc<crate::client::RemoteHost>, Option<String>, bool)>> {
    let had_inline_pw = password.as_deref().is_some_and(|p| !p.trim().is_empty())
        || crate::passcode::parse_connect_target(raw_target)
            .ok()
            .and_then(|p| p.password)
            .is_some();
    let label = crate::passcode::parse_connect_target(raw_target)
        .ok()
        .and_then(|p| p.label)
        .unwrap_or_else(|| raw_target.trim().to_string());
    let connect = node.connect_target(raw_target, password, mutual);
    tokio::pin!(connect);
    let res = loop {
        tokio::select! {
            r = &mut connect => break r,
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                send(w, &Reply::Status { message: format!("正在连接 {label}") }).await?;
            }
        }
    };
    match res {
        Ok(ok) => Ok(Some(ok)),
        Err(crate::client::ConnectError::Rejected(crate::proto::RejectCode::NeedPassword)) if !had_inline_pw => {
            send(
                w,
                &Reply::Error {
                    message: format!(
                        "对方要求配对密码才能完成首次连接：请补充 `-p <配对密码>`（例如 `p2pcli connect {label} -p <密码>`），或传入完整配对链接 / 邀请口令文本"
                    ),
                },
            )
            .await?;
            Ok(None)
        }
        Err(e) => {
            send(w, &Reply::Error { message: format!("{e:#}") }).await?;
            Ok(None)
        }
    }
}

/// 按原文替换。和 AI 自带的编辑工具一样：原文要唯一，不唯一就报出现了几次，让它多带点上下文
async fn edit_file(remote: &crate::client::RemoteHost, path: String, old: String, new: String, all: bool) -> Result<Reply> {
    if old.is_empty() { anyhow::bail!("要替换的原文不能为空；新建文件或整个重写请用 p2pcli write"); }
    if old == new { anyhow::bail!("原文和新文一样，不用改"); }
    let (meta, text) = remote.read_file(path.clone(), false).await?;
    let (old, new) = match_line_endings(&text, old, new);
    let count = text.matches(&old).count();
    if count == 0 { anyhow::bail!("文件里没找到要替换的原文（空格、缩进、换行要和文件里一模一样）"); }
    if count > 1 && !all { anyhow::bail!("原文在文件里出现了 {count} 次，请多带一些上下文让它只出现一次，或者加 --all 全部替换"); }
    let updated = if all { text.replace(&old, &new) } else { text.replacen(&old, &new, 1) };
    // 带着读出来时的哈希写回：这期间文件被别人改过就报冲突，不盖掉
    let meta = remote.write_file(path, updated, meta.bom, Some(meta.hash), false).await?;
    Ok(Reply::Saved { meta, replaced: if all { count } else { 1 } })
}

/// 文件用 CRLF 换行，而原文、新文是 LF（命令行里写的一般是）：换成 CRLF 再找，免得对不上，也不把文件改成混用
fn match_line_endings(text: &str, old: String, new: String) -> (String, String) {
    if text.contains("\r\n") && !old.contains('\r') && old.contains('\n') {
        (old.replace('\n', "\r\n"), new.replace("\r\n", "\n").replace('\n', "\r\n"))
    } else {
        (old, new)
    }
}

/// 盯一次传输到结束，进度一行行报给命令行
async fn follow_transfer<W: AsyncWrite + Unpin>(node: &Node, id: &str, w: &mut W) -> Result<()> {
    let mut last = None;
    let mut sent_at = std::time::Instant::now();
    loop {
        let Some(t) = node.files.transfer(id) else {
            return send(w, &Reply::Error { message: "传输记录不见了".into() }).await;
        };
        if t.finished() {
            return send(w, &Reply::Done { transfer: t }).await;
        }
        // 有变化就报；没变化每秒也报一次，命令行好知道还在等对方同意
        if last.as_ref() != Some(&t) || sent_at.elapsed() >= Duration::from_secs(1) {
            // 命令行中途走了也不停，文件照发
            send(w, &Reply::Progress { transfer: t.clone() }).await?;
            last = Some(t);
            sent_at = std::time::Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// 在对方电脑上跑命令，输出随到随转。命令行断开（读端读到头）就取消：丢掉流，对方结束命令
#[allow(clippy::too_many_arguments)]
async fn exec<R, W>(
    node: &Arc<Node>,
    reader: &mut R,
    w: &mut W,
    target: &str,
    command: &str,
    cwd: Option<String>,
    timeout_secs: Option<u64>,
    password: Option<String>,
    mutual: bool,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let has_pw = password.as_deref().is_some_and(|p| !p.trim().is_empty());
    let remote = if has_pw || mutual || crate::passcode::looks_like_direct_connect_input(target) {
        let Some((r, _, _)) = connect_target_stream(node, target, password, mutual, w).await? else {
            return Ok(());
        };
        r
    } else {
        let Some(r) = connect_remote(node, target, w).await? else {
            return Ok(());
        };
        r
    };
    let mut stream = match remote.exec(command, cwd, timeout_secs).await {
        Ok(s) => s,
        Err(e) => return send(w, &Reply::Error { message: format!("{e:#}") }).await,
    };
    let mut gone = std::pin::pin!(wait_closed(reader));
    loop {
        let event = tokio::select! {
            event = stream.next() => event,
            _ = &mut gone => {
                debug!("命令行走了，取消远程命令");
                return Ok(());
            }
        };
        match event {
            Ok(ExecEvent::Stdout(d)) => send(w, &Reply::ExecOut { stderr: false, data: encode_output(&d) }).await?,
            Ok(ExecEvent::Stderr(d)) => send(w, &Reply::ExecOut { stderr: true, data: encode_output(&d) }).await?,
            Ok(ExecEvent::Exit { code, signal, timed_out }) => {
                return send(w, &Reply::ExecDone { code, signal, timed_out }).await;
            }
            Err(e) => return send(w, &Reply::Error { message: format!("{e:#}") }).await,
        }
    }
}

/// 打开或附着远程交互式 PTY 会话并双向桥接字节/窗口大小
#[allow(clippy::too_many_arguments)]
async fn shell<R, W>(
    node: &Arc<Node>,
    reader: &mut BufReader<R>,
    w: &mut W,
    target: &str,
    cols: u16,
    rows: u16,
    session_id: Option<String>,
    ephemeral: bool,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let Some(remote) = connect_remote_or_local(node, target, w).await? else {
        return Ok(());
    };
    let opened = if ephemeral {
        remote.open_ephemeral_terminal(cols, rows).await
    } else {
        remote.attach_terminal(session_id, cols, rows).await
    };
    let (mut term_in, mut term_out) = match opened {
        Ok(pair) => pair,
        Err(e) => return send(w, &Reply::Error { message: format!("{e:#}") }).await,
    };
    send(
        w,
        &Reply::ShellOpened {
            shell: term_out.shell.clone(),
            session_id: term_out.session_id.clone(),
        },
    )
    .await?;

    let mut line = String::new();
    loop {
        line.clear();
        tokio::select! {
            read_res = reader.read_line(&mut line) => match read_res {
                Ok(0) | Err(_) => {
                    term_in.close();
                    break;
                }
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(msg) = serde_json::from_str::<ShellClientMsg>(trimmed) else {
                        continue;
                    };
                    match msg {
                        ShellClientMsg::Input { data } => {
                            let bytes = decode_output(&data);
                            if term_in.write(&bytes).await.is_err() {
                                break;
                            }
                        }
                        ShellClientMsg::Resize { cols, rows } => {
                            let _ = term_in.resize(cols, rows).await;
                        }
                        ShellClientMsg::Close => {
                            term_in.close();
                            break;
                        }
                    }
                }
            },
            ev_res = term_out.next() => match ev_res {
                Ok(Some(TermEvent::Output(bytes))) => {
                    send(w, &Reply::ShellOut { data: encode_output(&bytes) }).await?;
                }
                Ok(Some(TermEvent::Exit(code))) => {
                    send(w, &Reply::ShellExit { code }).await?;
                    break;
                }
                Ok(None) => {
                    send(w, &Reply::ShellExit { code: None }).await?;
                    break;
                }
                Err(e) => {
                    send(w, &Reply::Error { message: format!("{e:#}") }).await?;
                    break;
                }
            }
        }
    }
    Ok(())
}

/// 等对面关掉：命令行发完请求以后不会再发东西，读到头或出错就是它走了
async fn wait_closed<R: AsyncRead + Unpin>(r: &mut R) {
    let mut buf = [0u8; 64];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

async fn send<W: AsyncWrite + Unpin>(w: &mut W, reply: &Reply) -> Result<()> {
    let mut line = serde_json::to_vec(reply)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await?;
    Ok(())
}

/// 命令行这头：发一个请求，每收到一行回复调一次 on_reply
pub async fn request(data_dir: &Path, req: &Request, mut on_reply: impl FnMut(Reply)) -> Result<()> {
    request_while(data_dir, req, |reply| {
        on_reply(reply);
        true
    })
    .await
}

/// 在任意流上发一个请求并读取所有回复
pub async fn request_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    req: &Request,
    mut on_reply: impl FnMut(Reply),
) -> Result<()> {
    request_while_stream(stream, req, |reply| {
        on_reply(reply);
        true
    })
    .await
}

/// 同上，但 on_reply 返回 false 就不再等了，直接断开（软件那头据此取消还在跑的命令）
pub async fn request_while(data_dir: &Path, req: &Request, on_reply: impl FnMut(Reply) -> bool) -> Result<()> {
    let stream = connect(data_dir).await?;
    request_while_stream(stream, req, on_reply).await
}

/// 在任意流上发一个请求并逐行读取回复，返回 `false` 即提前断开
pub async fn request_while_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    req: &Request,
    mut on_reply: impl FnMut(Reply) -> bool,
) -> Result<()> {
    let (r, mut w) = tokio::io::split(stream);
    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await?;
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let reply = serde_json::from_str(&line).context("P2PCLI 回的消息看不懂，命令行和 P2PCLI 的版本可能不一致")?;
        if !on_reply(reply) {
            break;
        }
    }
    Ok(())
}

/// 管道接到哪：对方 localhost 的某个端口，或者对方的 SSH 服务
pub enum PipeTo {
    Port(u16),
    Ssh { pubkey: Option<String> },
}

/// 开一条到对方电脑 localhost:port 的管道（给 `p2pcli pipe` 用）：发请求，等到 PipeOpened，
/// 之后返回的流上就是原样的字节。on_status 收到“正在连接”之类的提示；relay 告诉调用方现在走的是不是中继
pub async fn open_pipe(
    data_dir: &Path,
    target: &str,
    to: PipeTo,
    on_status: impl FnMut(&str),
) -> Result<(impl AsyncRead + AsyncWrite + Unpin, bool)> {
    let stream = connect(data_dir).await?;
    open_pipe_stream(stream, target, to, on_status).await
}

/// 在任意流上开一条到对方 localhost 端口或 SSH 服务的字节管道
pub async fn open_pipe_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    target: &str,
    to: PipeTo,
    mut on_status: impl FnMut(&str),
) -> Result<(
    tokio::io::Join<BufReader<tokio::io::ReadHalf<S>>, tokio::io::WriteHalf<S>>,
    bool,
)> {
    let (r, mut w) = tokio::io::split(stream);
    let request = match to {
        PipeTo::Port(port) => Request::Pipe { target: target.to_string(), port, ssh: false, pubkey: None },
        PipeTo::Ssh { pubkey } => Request::Pipe { target: target.to_string(), port: 0, ssh: true, pubkey },
    };
    let mut line = serde_json::to_vec(&request)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await?;
    let mut reader = BufReader::new(r);
    loop {
        let mut text = String::new();
        if reader.read_line(&mut text).await? == 0 {
            bail!("P2PCLI 没有回结果");
        }
        if text.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(&text).context("P2PCLI 回的消息看不懂，命令行和 P2PCLI 的版本可能不一致")? {
            // 读完这一行就停：后面紧跟着的已经是对方端口发来的字节，留在 reader 的缓存里一起交出去
            Reply::PipeOpened { relay } => return Ok((tokio::io::join(reader, w), relay)),
            Reply::Status { message } => on_status(&message),
            Reply::Error { message } => bail!(message),
            other => bail!("意外的回复：{other:?}"),
        }
    }
}

/// 在任意控制流上打开交互式终端会话，返回 `(ShellOpenedInfo, 写行流, 读回复流)`
pub async fn open_shell_stream<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    stream: S,
    target: &str,
    cols: u16,
    rows: u16,
    session_id: Option<String>,
    ephemeral: bool,
    mut on_status: impl FnMut(&str),
) -> Result<(
    ShellOpenedInfo,
    tokio::io::WriteHalf<S>,
    tokio::io::Lines<BufReader<tokio::io::ReadHalf<S>>>,
)> {
    let (r, mut w) = tokio::io::split(stream);
    let request = Request::Shell {
        target: target.to_string(),
        cols,
        rows,
        session_id,
        ephemeral,
    };
    let mut line = serde_json::to_vec(&request)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await?;
    let mut lines = BufReader::new(r).lines();
    while let Some(text) = lines.next_line().await? {
        if text.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(&text).context("P2PCLI 回的消息看不懂，命令行和 P2PCLI 的版本可能不一致")? {
            Reply::ShellOpened { shell, session_id } => {
                return Ok((ShellOpenedInfo { shell, session_id }, w, lines));
            }
            Reply::Status { message } => on_status(&message),
            Reply::Error { message } => bail!(message),
            other => bail!("意外的回复：{other:?}"),
        }
    }
    bail!("P2PCLI 没有回结果")
}

/// 在已有控制流上启动反向端口转发并等待 `ReverseOpened`，返回保持连接的写端与读行器
pub async fn open_reverse_stream<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    target: &str,
    remote_port: Option<u16>,
    local_target: &str,
    proxy: Option<crate::reverse::ProxyKind>,
    mut on_status: impl FnMut(&str),
) -> Result<(
    (u16, String, Option<crate::reverse::ProxyKind>),
    tokio::io::WriteHalf<S>,
    tokio::io::Lines<BufReader<tokio::io::ReadHalf<S>>>,
)> {
    let (r, mut w) = tokio::io::split(stream);
    let request = Request::ReverseForward {
        target: target.to_string(),
        remote_port,
        local_target: local_target.to_string(),
        proxy,
    };
    let mut line = serde_json::to_vec(&request)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await?;
    let mut lines = BufReader::new(r).lines();
    while let Some(text) = lines.next_line().await? {
        if text.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(&text).context("P2PCLI 回的消息看不懂，命令行和 P2PCLI 的版本可能不一致")? {
            Reply::ReverseOpened { remote_port, target, proxy } => {
                return Ok(((remote_port, target, proxy), w, lines));
            }
            Reply::Status { message } => on_status(&message),
            Reply::Error { message } => bail!(message),
            other => bail!("意外的回复：{other:?}"),
        }
    }
    bail!("P2PCLI 没有回结果")
}

fn not_running() -> anyhow::Error {
    anyhow!("P2PCLI 没在运行，先打开 P2PCLI")
}

#[cfg(unix)]
pub async fn connect(data_dir: &Path) -> Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(socket_path(data_dir)).await.map_err(|_| not_running())
}

#[cfg(windows)]
pub async fn connect(data_dir: &Path) -> Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;
    /// 管道都在忙
    const ERROR_PIPE_BUSY: i32 = 231;
    let name = pipe_name(data_dir);
    for _ in 0..50 {
        match ClientOptions::new().open(&name) {
            Ok(client) => return Ok(client),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => tokio::time::sleep(Duration::from_millis(100)).await,
            Err(_) => return Err(not_running()),
        }
    }
    Err(anyhow!("P2PCLI 忙不过来，稍后再试"))
}

#[cfg(test)]
mod edit_tests {
    use super::match_line_endings;

    #[test]
    fn crlf_files_match_lf_snippets() {
        let text = "a\r\nb\r\nc\r\n";
        let (old, new) = match_line_endings(text, "a\nb".into(), "x\ny".into());
        assert_eq!((old.as_str(), new.as_str()), ("a\r\nb", "x\r\ny"));
        assert!(text.contains(&old));
        // LF 文件、单行原文都原样
        assert_eq!(match_line_endings("a\nb\n", "a\nb".into(), "x".into()), ("a\nb".into(), "x".into()));
        assert_eq!(match_line_endings("a\r\nb", "a".into(), "x\ny".into()), ("a".into(), "x\ny".into()));
    }
}

#[cfg(test)]
mod portable_tests {
    use super::*;

    /// 标记文件空的：数据在旁边的 data；写着 ".."：数据在上一层（命令行工具拷进 data\bin 时）；没有标记：不是便携版
    #[test]
    fn portable_marker_points_to_data_dir() {
        let root = std::env::temp_dir().join(format!("p2pcli-portable-{}", std::process::id()));
        let bin = root.join("data").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        assert_eq!(portable_data_dir_at(&root), None);
        std::fs::write(root.join(PORTABLE_MARKER), "").unwrap();
        let data = portable_data_dir_at(&root).unwrap();
        assert!(data.ends_with("data"), "{}", data.display());
        std::fs::write(bin.join(PORTABLE_MARKER), "..\n").unwrap();
        assert_eq!(portable_data_dir_at(&bin).unwrap(), data);
        let _ = std::fs::remove_dir_all(&root);
    }
}
