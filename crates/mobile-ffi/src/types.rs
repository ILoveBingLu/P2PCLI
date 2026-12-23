//! 交给手机界面的数据：都是扁平的记录和枚举，UniFFI 照着生成 Kotlin data class 和 Swift struct。
//! 从 core 的类型转过来，只留手机要用的字段；core 的类型本身不沾 UniFFI。

use p2pcli_core::agents::{AgentInfo, AgentState as CoreAgentState};
use p2pcli_core::files::{Direction, Transfer, TransferState as CoreTransferState};
use p2pcli_core::host::FileRequest;
use p2pcli_core::lan::NearbyDevice;
use p2pcli_core::path::{ConnStats, PathInfo, PathKind as CorePathKind};
use p2pcli_core::presence::PresenceState;
use p2pcli_core::proto::{RejectCode, TerminalSession};
use p2pcli_core::rendezvous::RdvStatus;

/// 牵线服务器的状态：没连上时只能连同一个局域网里的设备
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(tag = "state", rename_all = "snake_case"))]
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ServerState {
    /// 没配牵线服务器
    None,
    Connecting,
    Online,
    Offline { error: String },
}

impl From<RdvStatus> for ServerState {
    fn from(s: RdvStatus) -> Self {
        match s {
            RdvStatus::Connecting => Self::Connecting,
            RdvStatus::Online => Self::Online,
            RdvStatus::Offline { error } => Self::Offline { error },
        }
    }
}

/// 走的是哪条路：直连（IPv6、IPv4）还是中继
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PathKind {
    Ipv6,
    Ipv4,
    Relay,
    Local,
    Unknown,
}

impl From<CorePathKind> for PathKind {
    fn from(k: CorePathKind) -> Self {
        match k {
            CorePathKind::Ipv6 => Self::Ipv6,
            CorePathKind::Ipv4 => Self::Ipv4,
            CorePathKind::Relay | CorePathKind::Hop => Self::Relay,
            CorePathKind::Local => Self::Local,
            CorePathKind::Unknown => Self::Unknown,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PathView {
    pub kind: PathKind,
    /// 往返延迟；还没测到是空
    pub rtt_ms: Option<u64>,
}

impl From<PathInfo> for PathView {
    fn from(p: PathInfo) -> Self {
        Self { kind: p.kind.into(), rtt_ms: p.rtt_ms }
    }
}

/// 连接详情。字节数、包数都是从连上开始累计的，界面隔一秒取一次，自己算速率和丢包率
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ConnStatsView {
    pub path: PathView,
    /// 经信任好友的电脑转的（path.kind 这时也是 Relay）
    pub hop: bool,
    /// 对方的地址（带端口）；走中继时是中继的网址
    pub remote: Option<String>,
    /// 本机这头的地址：IPv4 多半是内网地址；走中继时没有
    pub local: Option<String>,
    /// 本机对外的 IPv4 公网地址
    pub public_v4: Option<String>,
    pub sent_bytes: u64,
    pub recv_bytes: u64,
    pub sent_packets: u64,
    pub lost_packets: u64,
    /// 对方的软件版本、系统；旧版本不告诉
    pub version: Option<String>,
    pub os: Option<String>,
}

impl ConnStatsView {
    pub(crate) fn new(s: ConnStats, version: Option<String>, os: Option<String>) -> Self {
        Self {
            hop: s.path.kind == CorePathKind::Hop,
            remote: s.path.remote.clone(),
            path: s.path.into(),
            local: s.local,
            public_v4: s.public_v4,
            sent_bytes: s.sent_bytes,
            recv_bytes: s.recv_bytes,
            sent_packets: s.sent_packets,
            lost_packets: s.lost_packets,
            version,
            os,
        }
    }
}

/// 连接历史里一台设备在不在线（后台探测的结果）
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Presence {
    /// 还没探测，或者正在探测
    Checking,
    Online,
    Offline,
    /// 对方在线，但版本太旧，探测不了
    OldVersion,
}

impl From<PresenceState> for Presence {
    fn from(s: PresenceState) -> Self {
        match s {
            PresenceState::Checking => Self::Checking,
            PresenceState::Online => Self::Online,
            PresenceState::Offline => Self::Offline,
            PresenceState::OldVersion => Self::OldVersion,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AgentState {
    Working,
    /// 停下来等你：批准操作、选选项
    Waiting,
    Idle,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ApprovalChoice {
    pub id: u64,
    pub label: String,
}

/// AI 弹出的确认框：选项直接在手机上点，不用到终端里按方向键
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ApprovalView {
    pub id: String,
    pub context: String,
    pub options: Vec<ApprovalChoice>,
}

/// 会话里认出来的命令行 AI
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AgentView {
    /// claude、codex 这种稳定标识，按它配图标
    pub kind: String,
    pub name: String,
    pub state: AgentState,
    /// 干活画面很久没变化，可能卡住了
    pub stalled: bool,
    pub approval: Option<ApprovalView>,
    /// 输入框上面能切的模型、思考强度、权限；这种 AI 不支持时是空的
    pub controls: Vec<crate::agent_controls::AgentControlView>,
}

impl From<AgentInfo> for AgentView {
    fn from(a: AgentInfo) -> Self {
        let state = match a.state {
            CoreAgentState::Working => AgentState::Working,
            CoreAgentState::Waiting => AgentState::Waiting,
            CoreAgentState::Idle => AgentState::Idle,
        };
        Self {
            stalled: state == AgentState::Working && a.unchanged_for.is_some(),
            controls: crate::agent_controls::controls(&a.kind, state, a.settings.as_ref()),
            kind: a.kind,
            name: a.name,
            state,
            approval: a.approval.map(|ap| ApprovalView {
                id: ap.id,
                context: ap.context,
                options: ap.options.into_iter().map(|c| ApprovalChoice { id: c.id as u64, label: c.label }).collect(),
            }),
        }
    }
}

/// 推送订阅：AI 停下来等确认、干完了，电脑经推送服务告诉手机（见 docs/push.md）
#[cfg_attr(feature = "serde", derive(serde::Deserialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MobilePushSubscription {
    /// apns、apns_sandbox、hms
    pub service: String,
    /// 设备的推送标识
    pub token: String,
    /// 正在显示的实时活动 / 实况窗：会话编号 → 这个活动的推送标识
    pub live: std::collections::HashMap<String, String>,
    /// zh 或 en
    pub lang: String,
}

impl From<MobilePushSubscription> for p2pcli_core::push::PushSubscription {
    fn from(s: MobilePushSubscription) -> Self {
        Self { service: s.service, token: s.token, live: s.live.into_iter().collect(), lang: s.lang }
    }
}

/// 对方电脑上的一个后台会话（tmux），手机关掉终端它也接着跑
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SessionView {
    pub id: String,
    /// 创建时间（秒）
    pub created_at: u64,
    /// 有别的终端正连着它
    pub attached: bool,
    /// 正在跑的命令，比如 zsh、vim
    pub command: Option<String>,
    /// 当前目录
    pub current_path: Option<String>,
    /// 停在空闲的命令提示符
    pub shell_ready: bool,
    pub agent: Option<AgentView>,
    /// 用户给这个会话起的备注
    pub remark: Option<String>,
    /// 别的设备分享给本机的会话：是谁分享的（设备名，可能是空字符串）；自己开的是空
    pub shared_by: Option<String>,
    /// 自己开的会话分享给了几台设备
    pub shared_to: u32,
}

impl SessionView {
    pub(crate) fn new(s: TerminalSession, remark: Option<String>) -> Self {
        let details = s.details.unwrap_or_else(|| p2pcli_core::proto::TerminalDetails {
            shell_ready: false,
            window_index: None,
            window_name: None,
            window_count: None,
            command: None,
            current_path: None,
        });
        Self {
            id: s.id,
            created_at: s.created_at,
            attached: s.attached,
            command: details.command,
            current_path: details.current_path,
            shell_ready: details.shell_ready,
            agent: s.agent.map(Into::into),
            remark: remark.filter(|r| !r.trim().is_empty()),
            shared_by: s.owner.map(|o| o.name),
            shared_to: s.shared,
        }
    }
}

/// 新生成的会话分享链接：做成二维码给对方扫，或者复制发过去。只能用一次
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShareLinkView {
    /// 分享编号：有人用了以后，session_shares 里同一个编号的那条就有设备名了
    pub id: String,
    pub link: String,
    /// 什么时候失效（秒）
    pub expires_at: u64,
}

impl From<p2pcli_core::session_share::ShareLink> for ShareLinkView {
    fn from(s: p2pcli_core::session_share::ShareLink) -> Self {
        Self { id: s.id, link: s.link, expires_at: s.expires_at }
    }
}

/// 一个会话的一条分享：给了哪台设备，或者还没人用的链接
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct SessionShareView {
    pub id: String,
    /// 空着是链接还没人用
    pub guest_name: Option<String>,
    pub guest_platform: Option<String>,
    pub created_at: u64,
    /// 没人用的链接什么时候失效
    pub expires_at: Option<u64>,
}

impl From<p2pcli_core::session_share::SessionShare> for SessionShareView {
    fn from(s: p2pcli_core::session_share::SessionShare) -> Self {
        let (guest_name, guest_platform) = s.guest.map(|g| (g.name, g.platform)).unzip();
        Self { id: s.id, guest_name, guest_platform, created_at: s.created_at, expires_at: s.expires_at }
    }
}

/// 对方电脑上装了的一个命令行 AI：点一下在会话里启动
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct InstalledAgentView {
    /// claude、codex 这种稳定标识，按它配图标
    pub kind: String,
    pub name: String,
}

/// 对方电脑上一个目录里的子目录（选工作目录用）
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DirListingView {
    /// 实际列出的目录（绝对路径）
    pub path: String,
    /// 上一级；已经是根目录时没有
    pub parent: Option<String>,
    /// 子目录名，按名字排好，点开头的隐藏目录放后面
    pub dirs: Vec<String>,
    /// 子目录太多只回了一部分
    pub truncated: bool,
}

/// 设备列表里的一台设备：连接历史、后台探测、局域网发现、备注合在一起，界面直接显示
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct DeviceView {
    pub endpoint_id: String,
    /// 设备码；只在局域网里发现、没连过的设备没有
    pub code: Option<String>,
    pub name: String,
    /// 用户起的备注，显示时优先用它
    pub remark: Option<String>,
    pub platform: String,
    /// 连过（在连接历史里）
    pub known: bool,
    pub presence: Presence,
    pub path: Option<PathView>,
    /// 在同一个局域网里在线：连它不经过牵线服务器
    pub lan_online: bool,
    /// 后台探测拿到的会话列表；sessions_live 为假时是上次记住的
    pub sessions: Vec<SessionView>,
    pub sessions_live: bool,
    /// 只靠别人分享的会话连过它：只有分享来的会话能用，新开终端、传文件、看屏幕都不行
    pub limited: bool,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Overview {
    /// 本机（手机）的名字
    pub name: String,
    pub endpoint_id: String,
    pub server: ServerState,
    /// 连接历史，最近用过的在前
    pub devices: Vec<DeviceView>,
    /// 局域网里发现、还没连过的设备
    pub nearby: Vec<DeviceView>,
    /// 收到的文件放在哪
    pub inbox_dir: String,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NearbyView {
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    pub online: bool,
}

impl From<NearbyDevice> for NearbyView {
    fn from(d: NearbyDevice) -> Self {
        Self { endpoint_id: d.endpoint_id, name: d.name, platform: d.platform, online: d.online }
    }
}

/// 连上一台设备
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Connected {
    /// 之后开终端、读会话都用这个编号
    pub conn_id: u64,
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    /// 按设备码连的才有
    pub code: Option<String>,
    pub path: PathView,
    /// 只能用分享给本机的会话，别的功能都不行
    pub limited: bool,
    /// 刚用分享链接换到的会话：连上以后直接打开它
    pub shared_session: Option<String>,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TransferState {
    Connecting,
    /// 等对方同意
    Waiting,
    Running,
    Done,
    Failed,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TransferView {
    pub id: String,
    /// 真是发出去，假是收进来
    pub outgoing: bool,
    pub peer_name: String,
    /// 第一项的名字，多项时带“等 N 项”
    pub label: String,
    pub files: u64,
    pub total: u64,
    pub done: u64,
    pub state: TransferState,
    pub error: Option<String>,
    /// 收进来的放在哪（本机路径）
    pub dir: Option<String>,
    /// 传完以后每一项在目标电脑上的路径（发出去的是对方电脑上的）：输入框里上传文件后把它填进去
    pub paths: Vec<String>,
}

impl From<Transfer> for TransferView {
    fn from(t: Transfer) -> Self {
        Self {
            id: t.id,
            outgoing: t.direction == Direction::Send,
            peer_name: t.peer_name,
            label: t.label,
            files: t.files as u64,
            total: t.total,
            done: t.done,
            state: match t.state {
                CoreTransferState::Connecting => TransferState::Connecting,
                CoreTransferState::Waiting => TransferState::Waiting,
                CoreTransferState::Running => TransferState::Running,
                CoreTransferState::Done => TransferState::Done,
                CoreTransferState::Failed => TransferState::Failed,
            },
            error: t.error,
            dir: t.dir,
            paths: t.paths,
        }
    }
}

/// 没配对过的设备要发文件给手机，问收不收
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FileRequestView {
    pub id: u64,
    pub name: String,
    pub platform: String,
    pub files: u64,
    pub total: u64,
    /// 前几项的名字
    pub items: Vec<String>,
}

impl From<FileRequest> for FileRequestView {
    fn from(r: FileRequest) -> Self {
        Self { id: r.id, name: r.name, platform: r.platform, files: r.files as u64, total: r.total, items: r.items }
    }
}

/// 连不上的原因：要密码、密码不对时界面弹出填密码，别的提示一下就行
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RejectReason {
    NeedPassword,
    BadPassword,
    Denied,
    Timeout,
    Locked,
    Version,
    ControllerOnly,
    /// 会话分享的链接过期、被用过，或者对方取消了分享
    ShareInvalid,
}

impl From<RejectCode> for RejectReason {
    fn from(c: RejectCode) -> Self {
        match c {
            RejectCode::NeedPassword => Self::NeedPassword,
            RejectCode::BadPassword => Self::BadPassword,
            RejectCode::Denied => Self::Denied,
            RejectCode::Timeout => Self::Timeout,
            RejectCode::Locked => Self::Locked,
            RejectCode::Version => Self::Version,
            RejectCode::ControllerOnly => Self::ControllerOnly,
            RejectCode::ShareInvalid => Self::ShareInvalid,
        }
    }
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum P2pError {
    /// 对方拒绝了：detail 是给人看的说明。不叫 message：Kotlin 的异常自带 message，会撞名
    #[error("{detail}")]
    Rejected { reason: RejectReason, detail: String },
    /// 连接已断开（编号对不上）
    #[error("连接已断开")]
    Disconnected,
    #[error("{detail}")]
    Failed { detail: String },
}

impl P2pError {
    pub(crate) fn failed(e: impl std::fmt::Display) -> Self {
        Self::Failed { detail: e.to_string() }
    }
    pub(crate) fn from_anyhow(e: anyhow::Error) -> Self {
        Self::Failed { detail: format!("{e:#}") }
    }
}
