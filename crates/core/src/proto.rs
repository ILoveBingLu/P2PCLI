//! 帧格式：1 字节类型 + 4 字节长度（大端）+ 内容。
//! 类型 1 是 JSON 控制消息，类型 2 是终端原始字节（输入或输出）。

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::collaboration::model::{AgentSession, Reply, Request};

pub const KIND_MSG: u8 = 1;
pub const COLLABORATION_V1: &str = crate::collaboration::model::CAPABILITY;
pub const AGENT_MESSAGE_V1: &str = "agent_message_v1";
/// 协作终端桥接：由目标设备直接登记协作会话、维持心跳并在空闲时自动唤醒 AI 执行任务
pub const COLLAB_BRIDGE_V1: &str = "collab_bridge_v1";
/// 状态栏点路径选目录：列子目录、把会话切过去
pub const DIR_PICKER_V1: &str = "dir_picker_v1";
/// 远程编辑：列出目录里的文件、读写文本文件
pub const REMOTE_EDIT_V1: &str = "remote_edit_v1";
/// 远程编辑第二阶段：搜索、文件操作、Git 状态，打开文件时可以读 Git 最新提交里的版本
pub const REMOTE_EDIT_V2: &str = "remote_edit_v2";
/// 远程编辑第三版：在对方电脑上启动语言服务，做代码补全、跳转、报错
pub const REMOTE_LSP_V1: &str = "remote_lsp_v1";
/// 端口转发：把对方电脑上 localhost 的端口接到本机
pub const PORT_FORWARD_V1: &str = "port_forward_v1";
/// 编辑器的 Git 面板：暂存、提交、推送、拉取、提交记录
pub const GIT_V1: &str = "git_v1";
/// 反向端口转发：把本机的端口接到对方电脑的 127.0.0.1 上，借网给对方
pub const REVERSE_FORWARD_V1: &str = "reverse_forward_v1";
/// SSH：对方给一个能用的 SSH 服务（Mac、Linux 上是 P2PCLI 起的用户态 sshd，免密码；不然是系统的 22 端口）
pub const SSH_V1: &str = "ssh_v1";
/// 网页版 IDE（code serve-web）：按需下载官方 CLI 并在受控端托管 Web IDE 服务
pub const WEB_IDE_V1: &str = "web_ide_v1";
/// 远程网页窗口（CDP 单标签页串流）：自动探测浏览器调试/cdp-share 并在本地加密端口转发窗口打开
pub const WEB_WINDOW_V1: &str = "web_window_v1";
/// 远控拖放落点感知：查询当前焦点资源管理器/桌面落点、将落地文件填入远程系统剪贴板
pub const SMART_DROP_V1: &str = "smart_drop_v1";
/// 好友中继一键借出与采纳名片
pub const RELAY_OFFER_V1: &str = "relay_offer_v1";
/// 不开远程画面，仅经由低开销控制流独立双向同步剪贴板
pub const CLIPBOARD_SYNC_V1: &str = "clipboard_sync_v1";
/// 连接方能请对方把自己记成受信设备（Msg::TrustMe）
pub const TRUST_ME_V1: &str = "trust_me_v1";
/// 手机能订阅推送（Msg::PushSubscribe），见 docs/push.md
pub const PUSH_V1: &str = "push_v1";
/// 能把自己开的会话分享给别的设备（Msg::ShareSession），见 [`crate::session_share`]
pub const SESSION_SHARE_V1: &str = "session_share_v1";
/// 桌面受控端无条件支持的能力列表（握手时由 `client::handshake` 宣告、`host::serves` 匹配，避免两端清单漂移）
pub const HOST_CAPABILITIES: &[&str] = &[
    COLLABORATION_V1,
    AGENT_MESSAGE_V1,
    COLLAB_BRIDGE_V1,
    DIR_PICKER_V1,
    REMOTE_EDIT_V1,
    REMOTE_EDIT_V2,
    REMOTE_LSP_V1,
    PORT_FORWARD_V1,
    GIT_V1,
    REVERSE_FORWARD_V1,
    RELAY_OFFER_V1,
    SMART_DROP_V1,
    SSH_V1,
    WEB_IDE_V1,
    WEB_WINDOW_V1,
    TRUST_ME_V1,
    PUSH_V1,
    SESSION_SHARE_V1,
];
const KIND_DATA: u8 = 2;
/// 单帧上限，防对面发超大长度把内存吃光
pub const MAX_FRAME: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectCode {
    /// 没带密码，也不是受信设备
    NeedPassword,
    BadPassword,
    /// 对方在弹窗里点了拒绝
    Denied,
    /// 弹窗没人点
    Timeout,
    /// 密码错太多次，暂时锁住
    Locked,
    Version,
    /// 对方是手机：只能连别人，不能被连接。老版本认不出这个原因，只会报对方回了意外的消息
    ControllerOnly,
    /// 会话分享的链接过期、被用过，或者分享已经取消。只回给用分享连上来的设备，它们都认得
    ShareInvalid,
}

impl RejectCode {
    pub fn describe(self) -> &'static str {
        match self {
            RejectCode::NeedPassword => "需要输入配对密码",
            RejectCode::BadPassword => "配对密码不对",
            RejectCode::Denied => "对方拒绝了连接",
            RejectCode::Timeout => "对方没有响应连接请求",
            RejectCode::Locked => "密码错误次数太多，请稍后再试",
            RejectCode::Version => "两边软件版本不兼容，请更新",
            RejectCode::ControllerOnly => "对方是手机，只能用来连别的设备，不能被连接",
            RejectCode::ShareInvalid => "分享已失效：链接过期、已经被用过，或者对方取消了分享",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Msg {
    /// 连接方开场：我是谁，带的密码
    Hello {
        v: u32,
        name: String,
        platform: String,
        password: Option<String>,
        /// 软件版本和系统，连接信息里显示；旧版本不带
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        os: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
        /// 用别人分享的会话连上来，不用密码、不用对方点同意，只能用分享给自己的会话
        #[serde(default, skip_serializing_if = "Option::is_none")]
        share: Option<crate::session_share::ShareJoin>,
    },
    /// 被连方同意
    Welcome {
        name: String,
        platform: String,
        user: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        os: Option<String>,
        /// 会话放在什么里面，比如 tmux 3.7c、psmux
        #[serde(default, skip_serializing_if = "Option::is_none")]
        multiplexer: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
        /// 这条连接只能用分享给自己的会话，别的（新开终端、传文件、看屏幕）都不行
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        limited: bool,
        /// 刚用分享链接换到的会话，编号和会话列表里的一样
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shared_session: Option<String>,
    },
    Reject {
        code: RejectCode,
    },
    CollabRequest { request: Request },
    CollabReply { reply: Reply },
    /// 开一个终端
    Open {
        persistent: bool,
        session_id: Option<String>,
        cols: u16,
        rows: u16,
        /// 连接方能接控制模式的原始输出、自己攒历史：被连方用 tmux 控制模式接会话，滚动不走网络。
        /// 旧版本不发这项，照旧用普通接法
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        control: bool,
    },
    Opened {
        shell: String,
        session_id: String,
    },
    ListTerminals,
    Terminals { sessions: Vec<TerminalSession> },
    /// 连接方请对方把自己记成受信设备（手机连电脑时勾了“互相信任”）。
    /// 只认这次输对配对密码连进来的；旧版本不认这条，读不出来就直接关流
    TrustMe,
    Trusted,
    /// 手机订阅推送：AI 停下来等确认、干完了，电脑经推送服务告诉它（None 是退订），见 docs/push.md
    PushSubscribe { sub: Option<crate::push::PushSubscription> },
    PushSubscribed,
    EndTerminal { session_id: String },
    TerminalEnded,
    /// 分享自己开的会话：对方生成一条一次性链接。需要 session_share_v1
    ShareSession { session_id: String },
    SessionShared { share: crate::session_share::ShareLink },
    /// 这个会话分享给了谁、有哪些还没用的链接
    ListSessionShares { session_id: String },
    SessionShares { shares: Vec<crate::session_share::SessionShare> },
    /// 取消一条分享（设备或者没用的链接）；正在用的马上断开
    RevokeSessionShare { session_id: String, share_id: String },
    SessionShareRevoked,
    ListInstalledAgents { refresh: bool },
    InstalledAgents { agents: Vec<crate::launchers::InstalledAgent> },
    LaunchAgent { session_id: String, kind: String, allow_bypass: bool },
    AgentLaunched,
    ChooseAgentOption { session_id: String, approval_id: String, option_id: usize },
    AgentOptionChosen,
    SendAgentMessage { session_id: String, kind: String, request_id: String, text: String },
    AgentMessageSent,
    /// 将目标设备上的 AI 终端直接绑定到协作项目（登记会话、保存私有凭据、自动心跳与任务唤醒）
    CollabBindTerminal {
        coordinator: Option<String>,
        project_id: String,
        session_id: String,
        name: String,
        agent_kind: String,
    },
    CollabTerminalBound { session: AgentSession },
    /// 立即触发一次任务唤醒检查（新建/重做/改派任务后减少等待延迟）
    CollabWakeTerminal {
        project_id: String,
        session_id: String,
    },
    CollabTerminalWoken,
    /// 列出对方电脑上某个目录的子目录；路径空着是用户目录
    ListDir { path: String },
    DirListing { listing: crate::dirs::DirListing },
    /// 会话停在空闲提示符时，在里面执行 cd 切到这个目录
    ChangeDir { session_id: String, path: String },
    DirChanged,
    /// 远程编辑：列出目录里的子目录和文件
    ListEntries { path: String },
    Entries { listing: crate::remote_fs::EntryListing },
    /// 打开文本文件：回 FileOpened，后面跟内容的原始字节帧（UTF-8，不含 BOM），流结束就是读完
    ReadFile {
        path: String,
        /// 读 Git 最新提交里的版本（对比用），不读磁盘上的；需要 remote_edit_v2
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        head: bool,
    },
    FileOpened { meta: crate::remote_fs::FileMeta },
    /// 保存文本文件：后面跟 size 字节内容的原始字节帧；expected 是打开时的哈希，对不上就报冲突
    WriteFile {
        path: String,
        size: u64,
        bom: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected: Option<String>,
        #[serde(default)]
        force: bool,
    },
    FileSaved { meta: crate::remote_fs::FileMeta },
    /// 远程编辑的其他操作：搜索、按名字找文件、看文件变没变、新建/重命名/删除、Git 状态
    Edit { request: crate::remote_ops::EditRequest },
    EditDone { reply: crate::remote_ops::EditReply },
    /// 在对方电脑上启动语言服务（补全、跳转、报错）。回 LspStarted 以后两边都只发原始字节帧，
    /// 就是语言服务的标准输入输出（带 Content-Length 头）；流关了语言服务就结束。需要 remote_lsp_v1
    LspStart {
        /// 哪种语言的服务：rust、go、python、typescript、c……
        language: String,
        /// 触发启动的文件，用它往上找项目根目录
        file: String,
        /// 编辑器打开的目录，找不到项目根目录时用它
        root: String,
    },
    /// server 是语言服务的程序名，root 是它的工作目录（项目根目录）
    LspStarted { server: String, root: String },
    /// 语言服务自己退出了，message 里带退出码和它最后的报错；之后流就结束
    LspExited { message: String },
    /// 端口转发：列出对方电脑上正在监听的端口。需要 port_forward_v1
    ListPorts,
    Ports { ports: Vec<crate::ports::ListeningPort> },
    /// 端口转发：对方连它自己 localhost 上的这个端口，回 PortOpened 以后这条流上就是原样的 TCP 字节
    ForwardPort { port: u16 },
    PortOpened,
    /// 反向端口转发（见 reverse 模块）：对方在它的 127.0.0.1:port 上监听（0 是随便挑），回 ReverseListening；
    /// 这条流一直连着，每来一个连接对方发 ReverseIncoming。proxy 有值时是借网：对方给这条连接之后新开的终端加代理环境变量
    ReverseForward {
        port: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proxy: Option<crate::reverse::ProxyKind>,
    },
    ReverseListening { port: u16, token: u64 },
    ReverseIncoming { id: u64 },
    /// 接上反向转发等着的某个连接：对方回 PortOpened 以后这条流上就是原样的 TCP 字节
    ReverseConnect { token: u64, id: u64 },
    /// 接对方的 SSH 服务：pubkey 是连接方的公钥，对方记下以后免密码登录。回 PortOpened 以后是原样的字节
    OpenSsh {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pubkey: Option<String>,
    },
    /// 远程画面：看对方的屏幕（可以操作）。对方同意后回 ScreenStarted，之后这条流按 screen 模块的格式走。需要 screen_v1
    ScreenOpen { open: crate::screen::ScreenOpen },
    ScreenStarted { started: crate::screen::ScreenStarted },
    /// 截一张屏幕（给 AI 看）：对方像查看画面一样问过主人（受信设备直接放行），回 ScreenshotTaken，
    /// 后面跟 PNG 的原始字节帧，流结束就是传完。需要 screenshot_v1
    Screenshot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<String>,
        max_width: u32,
    },
    ScreenshotTaken { width: u32, height: u32, size: u64, display: String },
    /// 远程控制时剪贴板里的内容（文件、大图片……），粘贴时才传。观看方开，被连方按 token 找到那一路画面。
    /// 只在 ScreenStarted.clipboard 为真时用
    ScreenClip { req: crate::screen_clip::ClipStreamReq },
    /// 远程画面的声音：观看方开，带上 ScreenStarted.audio_token，被连方往这条流里写 Opus 包（见 screen_audio）。
    /// 只在 audio_token 不是 0 时用
    ScreenAudio { token: u64 },
    /// 双向远程麦克风穿透：观看方手动开启麦克风后开流，带上 ScreenStarted.mic_token，持续写入 48kHz Opus 包
    ScreenMicAudio { token: u64 },
    /// 不开远程画面，在独立控制流上双向实时同步剪贴板（零画面流量）。需要 clipboard_sync_v1
    ClipSyncOpen,
    /// 被连方就绪后返回其 HostClip 注册令牌，双方随后可在同一条流收发 ClipSyncMsg
    ClipSyncStarted { token: u64 },
    /// 在对方电脑上跑一条命令，不开终端：输出走原始字节帧，第一个字节是 1（标准输出）或 2（标准错误）
    Exec {
        command: String,
        /// 工作目录；不写就是对方的用户目录
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// 超过这么多秒还没跑完就结束它
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
    },
    /// 命令跑完了：退出码；被信号结束时是信号编号；超时被结束时 timed_out 为真
    ExecExit {
        code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<i32>,
        #[serde(default)]
        timed_out: bool,
    },
    /// 把对方电脑上的文件拉过来：之后这条流按传文件的格式走，对方是发送方
    GetFiles { paths: Vec<String> },
    /// 把文件推到对方电脑上指定的目录：之后这条流按传文件的格式走，对方是接收方
    PutFiles {
        dest: String,
        #[serde(default = "default_true")]
        overwrite: bool,
    },
    /// 查询远控拖放的智能落点目录（焦点文件管理器 → 桌面 → 收件夹）
    ResolveDropTarget,
    DropTargetResolved {
        dir: String,
        source: crate::drop_target::DropTargetSource,
    },
    /// 把刚保存到被控端的文件路径写入系统剪贴板，方便直接 Ctrl+V
    SetClipboardFiles { paths: Vec<String> },
    ClipboardFilesSet {
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
    /// 终端里的程序退出了
    Exit {
        code: Option<u32>,
    },
    /// 网页版 IDE：查询状态、启动（流式回传进度，需要代理时协商后继续）、热切换代理、停止。需要 web_ide_v1
    WebIdeStatus {
        #[serde(default)]
        backend: crate::web_ide::WebIdeBackendKind,
        #[serde(default)]
        data_mode: crate::web_ide::WebIdeDataMode,
    },
    WebIdeStatusReply {
        status: crate::web_ide::WebIdeStatus,
    },
    WebIdeStart {
        request: crate::web_ide::WebIdeStartRequest,
    },
    WebIdeProgress {
        progress: crate::web_ide::WebIdeProgress,
    },
    WebIdeReady {
        info: crate::web_ide::WebIdeReadyInfo,
    },
    WebIdeSetProxy {
        #[serde(default)]
        proxy_mode: crate::web_ide::WebIdeProxyMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reverse_proxy_port: Option<u16>,
    },
    WebIdeProxyUpdated {
        proxy_mode: crate::web_ide::WebIdeProxyMode,
        using_controller_proxy: bool,
    },
    WebIdeStop,
    WebIdeStopped,
    /// 远程网页窗口（CDP 单标签页串流）：查询状态、启动/复用本地服务、停止。需要 web_window_v1
    WebWindowStatus,
    WebWindowStatusReply {
        status: crate::web_window::WebWindowStatus,
    },
    WebWindowStart {
        request: crate::web_window::WebWindowStartRequest,
    },
    WebWindowReady {
        info: crate::web_window::WebWindowReadyInfo,
    },
    WebWindowStop,
    WebWindowStopped,
    /// P2P 好友圈推送中继授权名片，对方点击“立即采用”后直接入池并解锁画面
    OfferRelay {
        offer: crate::relay::RelayOfferCard,
    },
    RelayOfferResult {
        accepted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    Error {
        message: String,
    },
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TerminalSession {
    pub id: String,
    pub created_at: u64,
    pub attached: bool,
    /// 可选扩展：旧版本设备只返回前三个字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<TerminalDetails>,
    /// 会话里跑着的命令行 AI 和它的状态；没认出来或旧版本设备没有这项。
    /// 在线探测也带着它（只有程序种类和状态），后台的会话也能提醒
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<crate::agents::AgentInfo>,
    /// 不是自己开的会话：是哪台设备开的。两种情况有：本机自己的列表里，手机、别的电脑开在本机上的会话；
    /// 连接方的列表里，别的设备分享给它的会话。这时编号写成“设备公钥-编号”
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<SessionOwner>,
    /// 这个会话分享给了几台设备。分享给别人的那台看不到这项
    #[serde(default, skip_serializing_if = "is_zero")]
    pub shared: u32,
}

/// 开这个会话的设备
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionOwner {
    pub endpoint_id: String,
    /// 设备名；本机没记过这台设备时是空的
    pub name: String,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TerminalDetails {
    /// 旧设备不提供时默认不允许快捷启动。
    #[serde(default)]
    pub shell_ready: bool,
    pub window_index: Option<u32>,
    pub window_name: Option<String>,
    pub window_count: Option<u32>,
    pub command: Option<String>,
    pub current_path: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Frame {
    Msg(Msg),
    Data(Bytes),
}

pub async fn write_msg<W: AsyncWrite + Unpin>(w: &mut W, msg: &Msg) -> Result<()> {
    write_json(w, msg).await
}

/// 牵线协议也用同一种帧，只是消息类型不同
pub async fn write_json<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, value: &T) -> Result<()> {
    let body = serde_json::to_vec(value)?;
    write_frame(w, KIND_MSG, &body).await
}

pub async fn read_json<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R) -> Result<T> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head).await.context("连接已关闭")?;
    let len = u32::from_be_bytes(head[1..].try_into().unwrap()) as usize;
    if head[0] != KIND_MSG || len > MAX_FRAME {
        bail!("帧格式不对");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

pub async fn write_data<W: AsyncWrite + Unpin>(w: &mut W, data: &[u8]) -> Result<()> {
    write_frame(w, KIND_DATA, data).await
}

async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, kind: u8, body: &[u8]) -> Result<()> {
    if body.len() > MAX_FRAME {
        bail!("帧太大：{} 字节", body.len());
    }
    let mut head = [0u8; 5];
    head[0] = kind;
    head[1..].copy_from_slice(&(body.len() as u32).to_be_bytes());
    w.write_all(&head).await?;
    w.write_all(body).await?;
    Ok(())
}

/// 读一帧；对面正常关流返回 None
pub async fn read_frame<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<Frame>> {
    Ok(match read_frame_as(r).await? {
        Some(AnyFrame::Msg(m)) => Some(Frame::Msg(m)),
        Some(AnyFrame::Data(d)) => Some(Frame::Data(d)),
        None => None,
    })
}

/// 同样的帧，控制消息换成别的类型（传文件用）
#[derive(Debug, PartialEq)]
pub enum AnyFrame<T> {
    Msg(T),
    Data(Bytes),
}

pub async fn read_frame_as<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R) -> Result<Option<AnyFrame<T>>> {
    let mut head = [0u8; 5];
    match r.read_exact(&mut head).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(head[1..].try_into().unwrap()) as usize;
    if len > MAX_FRAME {
        bail!("帧太大：{len} 字节");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await.context("帧内容没读完连接就断了")?;
    match head[0] {
        KIND_MSG => Ok(Some(AnyFrame::Msg(serde_json::from_slice(&body)?))),
        KIND_DATA => Ok(Some(AnyFrame::Data(Bytes::from(body)))),
        k => bail!("未知帧类型 {k}"),
    }
}

/// 读一条控制消息，读到原始字节或流结束都算错
pub async fn read_msg<R: AsyncRead + Unpin>(r: &mut R) -> Result<Msg> {
    match read_frame(r).await? {
        Some(Frame::Msg(m)) => Ok(m),
        Some(Frame::Data(_)) => bail!("这里应该是控制消息，收到的是终端数据"),
        None => bail!("连接已关闭"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_message_round_trips_without_changing_legacy_handshakes() {
        let message = Msg::SendAgentMessage {
            session_id: "1".repeat(32), kind: "codebuddy".into(), request_id: "onboarding".into(),
            text: "register\nliteral $(text)".into(),
        };
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<Msg>(&json).unwrap(), message);
        assert!(json.contains("\"t\":\"send_agent_message\""));
    }

    #[test]
    fn web_ide_messages_round_trip() {
        use crate::web_ide::*;
        let msgs = [
            Msg::WebIdeStatus { backend: WebIdeBackendKind::VscodeServeWeb, data_mode: WebIdeDataMode::Reuse },
            Msg::WebIdeStart {
                request: WebIdeStartRequest {
                    backend: WebIdeBackendKind::VscodeServeWeb,
                    data_mode: WebIdeDataMode::Isolated,
                    proxy_mode: WebIdeProxyMode::Auto,
                    reverse_proxy_port: Some(12345),
                    force_update: false,
                    accept_license: true,
                },
            },
            Msg::WebIdeProgress {
                progress: WebIdeProgress {
                    stage: WebIdeStage::DownloadingServer,
                    downloaded_bytes: Some(1024),
                    total_bytes: Some(2048),
                    percent: Some(50.0),
                    speed_bps: Some(512_000),
                    using_controller_proxy: true,
                    message: "下载中".into(),
                },
            },
            Msg::WebIdeSetProxy {
                proxy_mode: WebIdeProxyMode::ControllerProxy,
                reverse_proxy_port: Some(33333),
            },
            Msg::WebIdeProxyUpdated {
                proxy_mode: WebIdeProxyMode::ControllerProxy,
                using_controller_proxy: true,
            },
            Msg::WebIdeReady {
                info: WebIdeReadyInfo {
                    backend: WebIdeBackendKind::VscodeServeWeb,
                    port: 40001,
                    token: "deadbeef".into(),
                    reused: false,
                    data_mode: WebIdeDataMode::Reuse,
                    proxy_mode: WebIdeProxyMode::Auto,
                    using_controller_proxy: true,
                    commit_id: None,
                },
            },
            Msg::WebIdeStop,
            Msg::WebIdeStopped,
            Msg::WebWindowStatus,
            Msg::WebWindowStatusReply {
                status: crate::web_window::WebWindowStatus {
                    cdp_backend: "cdp-share".into(),
                    cdp_port: Some(9333),
                    cdp_running: true,
                    cdp_connected: true,
                    can_trigger_cdp_relay: true,
                    server_running: false,
                    server_port: None,
                    detail: "已就绪".into(),
                },
            },
            Msg::WebWindowStart {
                request: crate::web_window::WebWindowStartRequest {
                    initial_url: Some("https://chatgpt.com".into()),
                    cdp_port: Some(9333),
                },
            },
            Msg::WebWindowReady {
                info: crate::web_window::WebWindowReadyInfo {
                    port: 49200,
                    cdp_backend: "cdp-share".into(),
                    cdp_connected: true,
                },
            },
            Msg::WebWindowStop,
            Msg::WebWindowStopped,
            Msg::ResolveDropTarget,
            Msg::DropTargetResolved {
                dir: r"C:\Users\alice\Desktop".into(),
                source: crate::drop_target::DropTargetSource::Desktop,
            },
            Msg::SetClipboardFiles {
                paths: vec![r"C:\Users\alice\Desktop\report.pdf".into()],
            },
            Msg::ClipboardFilesSet {
                ok: true,
                note: None,
            },
            Msg::PutFiles {
                dest: "/tmp".into(),
                overwrite: false,
            },
            Msg::OfferRelay {
                offer: crate::relay::RelayOfferCard {
                    url: "https://friend.example.com:18443".into(),
                    name: "好友中继".into(),
                    token: "frt1.abc.def".into(),
                    tls_fingerprint: Some("01".repeat(32)),
                    allow_screen: true,
                    max_screen_mbps: Some(12),
                    quic_port: Some(17842),
                    expires_at_unix: Some(1_900_000_000),
                    lender_name: Some("Alice Mac".into()),
                },
            },
            Msg::RelayOfferResult {
                accepted: true,
                message: Some("已采纳".into()),
            },
            Msg::ClipSyncOpen,
            Msg::ClipSyncStarted { token: 0x1234_5678 },
        ];
        for msg in msgs {
            let json = serde_json::to_string(&msg).unwrap();
            assert_eq!(serde_json::from_str::<Msg>(&json).unwrap(), msg);
        }
        let legacy_put: Msg = serde_json::from_str(r#"{"t":"put_files","dest":"/tmp/a"}"#).unwrap();
        assert_eq!(
            legacy_put,
            Msg::PutFiles {
                dest: "/tmp/a".into(),
                overwrite: true,
            }
        );
    }

    #[test]
    fn legacy_handshakes_have_no_capabilities() {
        for json in [
            r#"{"t":"hello","v":2,"name":"old","platform":"macos","password":null}"#,
            r#"{"t":"welcome","name":"old","platform":"macos","user":"user"}"#,
        ] {
            let msg: Msg = serde_json::from_str(json).unwrap();
            let capabilities = match &msg {
                Msg::Hello { capabilities, .. } | Msg::Welcome { capabilities, .. } => capabilities,
                _ => unreachable!(),
            };
            assert!(capabilities.is_empty());
            assert!(serde_json::to_value(msg).unwrap().get("capabilities").is_none());
        }
        assert_eq!(crate::PROTO_VERSION, 2);
    }

    #[test]
    fn capable_handshakes_remain_readable_by_legacy_peers() {
        #[derive(Deserialize)]
        #[serde(tag = "t", rename_all = "snake_case")]
        enum LegacyHandshake {
            Hello { v: u32, name: String, platform: String, password: Option<String> },
            Welcome { name: String, platform: String, user: String },
        }
        let hello = Msg::Hello {
            v: crate::PROTO_VERSION,
            name: "new".into(),
            platform: "macos".into(),
            password: None,
            version: None,
            os: None,
            capabilities: vec![COLLABORATION_V1.into(), AGENT_MESSAGE_V1.into()],
            share: None,
        };
        let welcome = Msg::Welcome {
            name: "new".into(),
            platform: "macos".into(),
            user: "user".into(),
            version: None,
            os: None,
            multiplexer: None,
            capabilities: vec![COLLABORATION_V1.into(), AGENT_MESSAGE_V1.into()],
            limited: false,
            shared_session: None,
        };
        for msg in [hello, welcome] {
            let json = serde_json::to_string(&msg).unwrap();
            assert_eq!(serde_json::from_str::<Msg>(&json).unwrap(), msg);
            match serde_json::from_str::<LegacyHandshake>(&json).unwrap() {
                LegacyHandshake::Hello { v, name, platform, password } => {
                    assert_eq!(v, 2);
                    assert_eq!(name, "new");
                    assert_eq!(platform, "macos");
                    assert!(password.is_none());
                }
                LegacyHandshake::Welcome { name, platform, user } => {
                    assert_eq!(name, "new");
                    assert_eq!(platform, "macos");
                    assert_eq!(user, "user");
                }
            }
        }
    }

    #[test]
    fn legacy_terminal_session_has_no_details() {
        let session: TerminalSession = serde_json::from_str(
            r#"{"id":"old-session","created_at":123,"attached":true}"#,
        ).unwrap();
        assert!(session.details.is_none());
        assert!(serde_json::to_value(session).unwrap().get("details").is_none());
    }

    #[tokio::test]
    async fn roundtrip() {
        let (mut a, mut b) = tokio::io::duplex(64 * 1024);
        let hello = Msg::Hello {
            v: 1,
            name: "测试机".into(),
            platform: "macos".into(),
            password: Some("abc123".into()),
            version: Some("0.1.4".into()),
            os: None,
            capabilities: vec![COLLABORATION_V1.into()],
            share: None,
        };
        write_msg(&mut a, &hello).await.unwrap();
        write_data(&mut a, "你好\r\n".as_bytes()).await.unwrap();
        drop(a);
        assert_eq!(read_frame(&mut b).await.unwrap(), Some(Frame::Msg(hello)));
        assert_eq!(
            read_frame(&mut b).await.unwrap(),
            Some(Frame::Data(Bytes::from("你好\r\n")))
        );
        assert_eq!(read_frame(&mut b).await.unwrap(), None);
    }

    #[tokio::test]
    async fn rejects_oversized() {
        let (mut a, mut b) = tokio::io::duplex(64);
        tokio::spawn(async move {
            let mut head = [KIND_DATA, 0, 0, 0, 0];
            head[1..].copy_from_slice(&((MAX_FRAME as u32) + 1).to_be_bytes());
            a.write_all(&head).await.unwrap();
        });
        assert!(read_frame(&mut b).await.is_err());
    }
}
