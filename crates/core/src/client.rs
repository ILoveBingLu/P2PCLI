//! 连接方：连上对方、开终端、收发字节。

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use bytes::Bytes;
use iroh::endpoint::{Connection, PathId, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};
use tokio::time::timeout;

use crate::collaboration::model::{AgentSession, Reply, Request};
use crate::host::{APPROVE_TIMEOUT, Host};
use crate::identity::DeviceInfo;
use crate::path::{self, PathInfo};
use crate::session_share::{SessionShare, ShareJoin, ShareLink};
use crate::proto::{AGENT_MESSAGE_V1, CLIPBOARD_SYNC_V1, COLLAB_BRIDGE_V1, COLLABORATION_V1, DIR_PICKER_V1, HOST_CAPABILITIES, REMOTE_EDIT_V1, REMOTE_EDIT_V2, REMOTE_LSP_V1, PORT_FORWARD_V1, GIT_V1, REVERSE_FORWARD_V1, RELAY_OFFER_V1, SMART_DROP_V1, SSH_V1, TRUST_ME_V1, PUSH_V1, WEB_IDE_V1, WEB_WINDOW_V1, SESSION_SHARE_V1, Frame, Msg, RejectCode, TerminalSession, read_frame, read_msg, write_data, write_msg};
use crate::web_ide::{WebIdeBackendKind, WebIdeDataMode, WebIdeProgress, WebIdeProxyMode, WebIdeReadyInfo, WebIdeStartRequest, WebIdeStatus};
use crate::web_window::{WebWindowReadyInfo, WebWindowStartRequest, WebWindowStatus};
#[cfg(feature = "host")]
use crate::pty::{serve_session, serve_terminal};
use crate::{ALPN_TERM, PROTO_VERSION};

#[derive(Debug)]
pub enum ConnectError {
    Rejected(RejectCode),
    Other(anyhow::Error),
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::Rejected(c) => f.write_str(c.describe()),
            ConnectError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for ConnectError {}

impl From<anyhow::Error> for ConnectError {
    fn from(e: anyhow::Error) -> Self {
        ConnectError::Other(e)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RemoteInfo {
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    pub user: String,
    /// 对方的软件版本、系统、会话管理器；旧版本不告诉
    pub version: Option<String>,
    pub os: Option<String>,
    pub multiplexer: Option<String>,
    /// 只靠别人分享的会话连上的：只能用分享给本机的会话，别的功能都不行
    pub limited: bool,
    /// 刚用分享链接换到的会话，连上就打开它；编号和会话列表里的一样
    pub shared_session: Option<String>,
}

/// 连对方时拿什么证明自己能进：配对密码，或者别人分享的会话
#[derive(Debug, Clone, Default)]
pub struct Auth {
    pub password: Option<String>,
    pub share: Option<ShareJoin>,
}

impl From<Option<String>> for Auth {
    fn from(password: Option<String>) -> Self {
        Self { password, share: None }
    }
}

/// 一台已经同意连接的设备：远程的，或者本机自己
pub struct RemoteHost {
    link: Link,
    pub info: RemoteInfo,
    relay_policy: Arc<std::sync::RwLock<crate::relay::ScreenRelayPolicy>>,
}

enum Link {
    /// 走网络的连接
    Net {
        conn: Connection,
        /// 控制流一直开着；关掉它对面就当我们走了
        _control: SendStream,
        capabilities: Vec<String>,
    },
    /// 本机自己：不走网络，直接用本机的会话管理器，终端和会话的行为和远程设备完全一样。
    /// 手机端（关掉 host）没有本机终端，建不出这种连接
    #[cfg_attr(not(feature = "host"), allow(dead_code))]
    Local {
        host: Arc<Host>,
        /// 会话归在这个名下；用本机的公钥，重启以后还能认回自己的后台会话
        owner: String,
    },
}

pub async fn connect(
    endpoint: &Endpoint,
    addr: EndpointAddr,
    me: &DeviceInfo,
    auth: impl Into<Auth>,
) -> Result<RemoteHost, ConnectError> {
    let conn = dial(endpoint, addr).await?;
    handshake(conn, me, auth).await
}

/// 只建 QUIC 连接，不发开场消息
pub async fn dial(endpoint: &Endpoint, addr: EndpointAddr) -> Result<Connection> {
    timeout(Duration::from_secs(30), endpoint.connect(addr, ALPN_TERM))
        .await
        .map_err(|_| anyhow!("30 秒内没连上对方，对方可能不在线"))?
        .map_err(|e| anyhow!("连不上对方：{e}"))
}

/// 组装连接方在 `Msg::Hello` 握手时宣告的能力清单，保证与 `HOST_CAPABILITIES` 同步
fn client_hello_capabilities() -> Vec<String> {
    let mut capabilities: Vec<String> = HOST_CAPABILITIES.iter().map(|c| (*c).to_string()).collect();
    capabilities.extend([
        CLIPBOARD_SYNC_V1.into(),
        crate::screen::SCREEN_V1.into(),
        crate::screen::SCREENSHOT_V1.into(),
    ]);
    capabilities
}

/// 在建好的连接上报身份、带密码，等对方点同意
pub async fn handshake(
    conn: Connection,
    me: &DeviceInfo,
    auth: impl Into<Auth>,
) -> Result<RemoteHost, ConnectError> {
    let Auth { password, share } = auth.into();
    let endpoint_id = conn.remote_id().to_string();
    let (mut send, mut recv) = conn.open_bi().await.map_err(|e| anyhow!("{e}"))?;
    write_msg(
        &mut send,
        &Msg::Hello {
            v: PROTO_VERSION,
            name: me.name.clone(),
            platform: me.platform.clone(),
            password,
            version: me.version.clone(),
            os: me.os.clone(),
            capabilities: client_hello_capabilities(),
            share,
        },
    )
    .await?;
    // 对方要点同意，等得比弹窗超时长一点
    let reply = timeout(APPROVE_TIMEOUT + Duration::from_secs(15), read_msg(&mut recv))
        .await
        .map_err(|_| anyhow!("对方一直没有响应"))??;
    match reply {
        Msg::Welcome {
            name,
            platform,
            user,
            version,
            os,
            multiplexer,
            capabilities,
            limited,
            shared_session,
        } => Ok(RemoteHost {
            info: RemoteInfo {
                endpoint_id,
                name,
                platform,
                user,
                version,
                os,
                multiplexer,
                limited,
                shared_session,
            },
            link: Link::Net { conn, _control: send, capabilities },
            relay_policy: Arc::new(std::sync::RwLock::new(crate::relay::ScreenRelayPolicy::default())),
        }),
        Msg::Reject { code } => {
            conn.close(0u32.into(), b"rejected");
            Err(ConnectError::Rejected(code))
        }
        other => Err(anyhow!("对方回了意外的消息：{other:?}").into()),
    }
}

/// 本机连接上的会话编号对应哪台设备的哪个会话：本机自己开的是 32 位编号；
/// 别的设备（手机、别的电脑）开在本机上的写成“设备公钥-编号”，本机的人也能接着用。
/// 网络上来的请求也能写成这样，但要分享给了那台设备才行，由 `Host::session_target` 核对
fn local_target<'a>(me: &'a str, session_id: &'a str) -> (&'a str, &'a str) {
    session_id.split_once('-').unwrap_or((me, session_id))
}

/// 本机内部通道的缓冲大小：终端输出慢慢读也不会丢，写满了就等
#[cfg(feature = "host")]
const LOCAL_PIPE: usize = 256 * 1024;

impl RemoteHost {
    /// 本机自己：不走网络，直接用本机的会话管理器，所以会话、终端、AI 识别和远程设备一模一样
    #[cfg(feature = "host")]
    pub async fn local(host: Arc<Host>, me: &DeviceInfo, endpoint_id: String) -> RemoteHost {
        let multiplexer = host.terminals.describe().await;
        RemoteHost {
            info: RemoteInfo {
                endpoint_id: endpoint_id.clone(),
                name: me.name.clone(),
                platform: me.platform.clone(),
                user: me.user.clone(),
                version: me.version.clone(),
                os: me.os.clone(),
                multiplexer,
                limited: false,
                shared_session: None,
            },
            link: Link::Local { host: host.clone(), owner: endpoint_id },
            relay_policy: host.relay_policy_handle(),
        }
    }

    pub fn set_relay_policy(&mut self, policy: Arc<std::sync::RwLock<crate::relay::ScreenRelayPolicy>>) {
        self.relay_policy = policy;
    }

    /// 是本机自己，不是远程设备
    pub fn is_local(&self) -> bool {
        matches!(self.link, Link::Local { .. })
    }

    /// 对面的公钥；本机自己就是本机的公钥
    pub fn peer_id(&self) -> iroh::EndpointId {
        match &self.link {
            Link::Net { conn, .. } => conn.remote_id(),
            Link::Local { .. } => self.info.endpoint_id.parse().expect("本机公钥一定能解析"),
        }
    }

    /// 网络连接；本机自己没有
    pub(crate) fn conn(&self) -> Result<&Connection> {
        match &self.link {
            Link::Net { conn, .. } => Ok(conn),
            Link::Local { .. } => bail!("本机自己没有这条通道"),
        }
    }

    pub async fn open_terminal(&self, cols: u16, rows: u16) -> Result<(TermInput, TermOutput)> {
        self.attach_terminal(None, cols, rows).await
    }

    pub async fn attach_terminal(&self, session_id: Option<String>, cols: u16, rows: u16) -> Result<(TermInput, TermOutput)> {
        self.open(true, session_id, cols, rows, false).await
    }

    /// 同 attach_terminal，但请对方用 tmux 控制模式接会话：输出是程序的原始输出，开头带
    /// [`crate::tmux_control::CONTROL_MARK`] 时历史要在本机攒、滚动在本机做。对方是旧版本或 Windows 时照旧
    pub async fn attach_terminal_control(&self, session_id: Option<String>, cols: u16, rows: u16) -> Result<(TermInput, TermOutput)> {
        self.open(true, session_id, cols, rows, true).await
    }

    /// One-shot CLI commands retain the shell's exit code and do not leave background sessions.
    pub async fn open_ephemeral_terminal(&self, cols: u16, rows: u16) -> Result<(TermInput, TermOutput)> {
        self.open(false, None, cols, rows, false).await
    }

    async fn open(&self, persistent: bool, session_id: Option<String>, cols: u16, rows: u16, control: bool) -> Result<(TermInput, TermOutput)> {
        let conn = match &self.link {
            Link::Net { conn, .. } => conn,
            #[cfg(feature = "host")]
            Link::Local { host, owner } => return open_local(host, owner, persistent, session_id, cols, rows, control).await,
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
        };
        let (mut send, mut recv) = conn.open_bi().await?;
        write_msg(&mut send, &Msg::Open { persistent, cols, rows, session_id, control }).await?;
        match timeout(Duration::from_secs(35), read_msg(&mut recv)).await?? {
            Msg::Opened { shell, session_id } => Ok((
                TermInput { send: Some(TermWrite::Quic(send)) },
                TermOutput { recv: TermRead::Quic(recv), shell, session_id },
            )),
            Msg::Error { message } => bail!("对方开终端失败：{message}"),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    pub async fn list_terminals(&self) -> Result<Vec<TerminalSession>> {
        if let Link::Local { host, owner } = &self.link {
            // 本机的人能接着用别的设备开在本机上的会话：列出所有设备开的
            return host.all_sessions(owner).await;
        }
        match self.session_request(Msg::ListTerminals).await? {
            Msg::Terminals { sessions } => Ok(sessions),
            other => bail!("读取会话失败：{other:?}"),
        }
    }

    /// 请对方把本机记成受信设备，以后连它不用密码、不用点同意（见 Msg::TrustMe）
    pub async fn request_trust(&self) -> Result<()> {
        match &self.link {
            Link::Local { .. } => return Ok(()),
            Link::Net { capabilities, .. } if !capabilities.iter().any(|c| c == TRUST_ME_V1) => {
                bail!("对方电脑上的 P2PCLI 版本较旧，不支持互相信任，请更新对方的 P2PCLI")
            }
            _ => {}
        }
        match self.session_request(Msg::TrustMe).await? {
            Msg::Trusted => Ok(()),
            other => bail!("对方没记下信任：{other:?}"),
        }
    }

    /// 订阅推送（None 是退订），见 docs/push.md；对方版本旧不支持时报错
    pub async fn push_subscribe(&self, sub: Option<crate::push::PushSubscription>) -> Result<()> {
        match &self.link {
            Link::Local { .. } => return Ok(()),
            Link::Net { capabilities, .. } if !capabilities.iter().any(|c| c == PUSH_V1) => {
                bail!("对方电脑上的 P2PCLI 版本较旧，不支持推送提醒，请更新对方的 P2PCLI")
            }
            _ => {}
        }
        match self.session_request(Msg::PushSubscribe { sub }).await? {
            Msg::PushSubscribed => Ok(()),
            other => bail!("订阅推送失败：{other:?}"),
        }
    }

    pub async fn end_terminal(&self, session_id: String) -> Result<()> {
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return host.end_session(owner, id).await;
        }
        match self.session_request(Msg::EndTerminal { session_id }).await? {
            Msg::TerminalEnded => Ok(()),
            other => bail!("结束会话失败：{other:?}"),
        }
    }

    /// 对方能不能分享会话；本机自己的会话也能分享给别的设备
    pub fn supports_session_share(&self) -> bool {
        match &self.link {
            Link::Net { capabilities, .. } => capabilities.iter().any(|c| c == SESSION_SHARE_V1),
            Link::Local { .. } => cfg!(feature = "host"),
        }
    }

    fn require_session_share(&self) -> Result<()> {
        if self.info.limited {
            bail!("这是别的设备分享的会话，只有开它的设备能再分享");
        }
        if !self.supports_session_share() {
            bail!("对方电脑上的 P2PCLI 版本较旧，不支持分享会话，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    /// 分享一个会话：对方电脑生成一条一次性链接，别的设备打开它就能用这个会话
    pub async fn share_session(&self, session_id: String) -> Result<ShareLink> {
        self.require_session_share()?;
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return host.share_session(owner, id).await;
        }
        match self.session_request(Msg::ShareSession { session_id }).await? {
            Msg::SessionShared { share } => Ok(share),
            other => bail!("分享会话失败：{other:?}"),
        }
    }

    /// 这个会话分享给了哪些设备、有哪些还没用的链接
    pub async fn session_shares(&self, session_id: String) -> Result<Vec<SessionShare>> {
        self.require_session_share()?;
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return Ok(host.shares.list(owner, id));
        }
        match self.session_request(Msg::ListSessionShares { session_id }).await? {
            Msg::SessionShares { shares } => Ok(shares),
            other => bail!("读取会话分享失败：{other:?}"),
        }
    }

    /// 取消一条分享：正在用的设备马上断开，没用的链接作废
    pub async fn revoke_session_share(&self, session_id: String, share_id: String) -> Result<()> {
        self.require_session_share()?;
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            host.revoke_share(owner, id, &share_id);
            return Ok(());
        }
        match self.session_request(Msg::RevokeSessionShare { session_id, share_id }).await? {
            Msg::SessionShareRevoked => Ok(()),
            other => bail!("取消分享失败：{other:?}"),
        }
    }

    pub async fn installed_agents(&self, refresh: bool) -> Result<Vec<crate::launchers::InstalledAgent>> {
        if let Link::Local { host, .. } = &self.link {
            return host.terminals.installed_agents(refresh).await;
        }
        match self.session_request(Msg::ListInstalledAgents { refresh }).await? {
            Msg::InstalledAgents { agents } => Ok(agents),
            other => bail!("检测 AI 失败（对方可能需要更新）：{other:?}"),
        }
    }

    pub async fn launch_agent(&self, session_id: String, kind: String, allow_bypass: bool) -> Result<()> {
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return host.terminals.launch_agent(owner, id, &kind, allow_bypass).await;
        }
        match self.session_request(Msg::LaunchAgent { session_id, kind, allow_bypass }).await? {
            Msg::AgentLaunched => Ok(()),
            other => bail!("启动 AI 失败：{other:?}"),
        }
    }

    pub async fn choose_agent_option(&self, session_id: String, approval_id: String, option_id: usize) -> Result<()> {
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return host.terminals.choose_agent_option(owner, id, &approval_id, option_id).await;
        }
        match self.session_request(Msg::ChooseAgentOption { session_id, approval_id, option_id }).await? {
            Msg::AgentOptionChosen => Ok(()),
            other => bail!("提交选项失败：{other:?}"),
        }
    }

    pub async fn send_agent_message(&self, session_id: String, kind: String, request_id: String, text: String) -> Result<()> {
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return host.terminals.send_agent_message(owner, id, &kind, &request_id, &text).await;
        }
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|capability| capability == AGENT_MESSAGE_V1) {
            bail!("对方尚不支持自动接入，请更新对方 P2PCLI");
        }
        match self.session_request(Msg::SendAgentMessage { session_id, kind, request_id, text }).await? {
            Msg::AgentMessageSent => Ok(()),
            other => bail!("接入请求未确认：{other:?}"),
        }
    }

    pub async fn collab_bind_terminal(
        &self,
        coordinator: Option<String>,
        project_id: String,
        session_id: String,
        name: String,
        agent_kind: String,
    ) -> Result<AgentSession> {
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return host.bind_collab_terminal(owner.to_string(), coordinator, project_id, id.to_string(), name, agent_kind).await;
        }
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|capability| capability == COLLAB_BRIDGE_V1)
        {
            bail!("unsupported_capability: 对方版本暂不支持免打扰自动绑定");
        }
        match self.session_request(Msg::CollabBindTerminal { coordinator, project_id, session_id, name, agent_kind }).await? {
            Msg::CollabTerminalBound { session } => Ok(session),
            other => bail!("绑定协作终端失败：{other:?}"),
        }
    }

    pub async fn collab_wake_terminal(&self, project_id: String, session_id: String) -> Result<()> {
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return host.wake_collab_terminal(owner, &project_id, id).await;
        }
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|capability| capability == COLLAB_BRIDGE_V1)
        {
            return Ok(());
        }
        match self.session_request(Msg::CollabWakeTerminal { project_id, session_id }).await? {
            Msg::CollabTerminalWoken => Ok(()),
            other => bail!("唤醒协作终端失败：{other:?}"),
        }
    }

    /// 列出对方电脑上某个目录的子目录；路径空着是用户目录
    pub async fn list_dir(&self, path: String) -> Result<crate::dirs::DirListing> {
        if self.is_local() {
            return crate::dirs::list(&path).await;
        }
        self.require_dir_picker()?;
        match self.session_request(Msg::ListDir { path }).await? {
            Msg::DirListing { listing } => Ok(listing),
            other => bail!("读取目录失败：{other:?}"),
        }
    }

    /// 会话停在空闲提示符时切到这个目录
    pub async fn change_dir(&self, session_id: String, path: String) -> Result<()> {
        if let Link::Local { host, owner } = &self.link {
            let (owner, id) = local_target(owner, &session_id);
            return host.terminals.change_dir(owner, id, &path).await;
        }
        self.require_dir_picker()?;
        match self.session_request(Msg::ChangeDir { session_id, path }).await? {
            Msg::DirChanged => Ok(()),
            other => bail!("切换目录失败：{other:?}"),
        }
    }

    /// 远程编辑：列出目录里的子目录和文件
    pub async fn list_entries(&self, path: String) -> Result<crate::remote_fs::EntryListing> {
        if self.is_local() {
            return crate::remote_fs::list_entries(&path).await;
        }
        self.require_remote_edit()?;
        match self.session_request(Msg::ListEntries { path }).await? {
            Msg::Entries { listing } => Ok(listing),
            other => bail!("读取目录失败：{other:?}"),
        }
    }

    /// 远程编辑：打开文本文件，返回文件信息和内容（不含 BOM）
    /// head 为真时读 Git 最新提交里的版本（对比用）
    pub async fn read_file(&self, path: String, head: bool) -> Result<(crate::remote_fs::FileMeta, String)> {
        #[cfg(feature = "host")]
        if self.is_local() {
            return if head { crate::remote_ops::read_head(&path).await } else { crate::remote_fs::read_text(&path).await };
        }
        if head { self.require_capability(REMOTE_EDIT_V2)?; } else { self.require_remote_edit()?; }
        let (_send, mut recv) = self.open_stream(&Msg::ReadFile { path, head }).await?;
        timeout(Duration::from_secs(120), async {
            let meta = match read_msg(&mut recv).await? {
                Msg::FileOpened { meta } => meta,
                Msg::Error { message } => bail!("{message}"),
                other => bail!("打开文件失败：{other:?}"),
            };
            let expected = meta.size - if meta.bom { 3 } else { 0 };
            let mut body = Vec::with_capacity(expected as usize);
            while let Some(frame) = read_frame(&mut recv).await? {
                match frame {
                    Frame::Data(chunk) if (body.len() + chunk.len()) as u64 <= expected => body.extend_from_slice(&chunk),
                    Frame::Msg(Msg::Error { message }) => bail!("{message}"),
                    _ => bail!("文件内容不对"),
                }
            }
            if body.len() as u64 != expected { bail!("文件没有读完整，连接可能中断了"); }
            Ok((meta, String::from_utf8(body).map_err(|_| anyhow!("文件内容不是 UTF-8"))?))
        })
        .await
        .map_err(|_| anyhow!("打开文件超时"))?
    }

    /// 远程编辑：保存。expected 是打开时的哈希，文件被别人改过时报冲突（错误以 conflict: 开头），force 时直接覆盖
    pub async fn write_file(&self, path: String, text: String, bom: bool, expected: Option<String>, force: bool) -> Result<crate::remote_fs::FileMeta> {
        if self.is_local() {
            return crate::remote_fs::write_text(&path, text, bom, expected, force).await;
        }
        self.require_remote_edit()?;
        let size = text.len() as u64;
        if size + 3 > crate::remote_fs::MAX_SAVE_BYTES { bail!("内容太大，最多保存 16 MB"); }
        let (mut send, mut recv) = self.open_stream(&Msg::WriteFile { path, size, bom, expected, force }).await?;
        timeout(Duration::from_secs(120), async {
            for chunk in text.as_bytes().chunks(256 * 1024) {
                write_data(&mut send, chunk).await?;
            }
            send.finish()?;
            match read_msg(&mut recv).await? {
                Msg::FileSaved { meta } => Ok(meta),
                Msg::Error { message } => bail!("{message}"),
                other => bail!("保存失败：{other:?}"),
            }
        })
        .await
        .map_err(|_| anyhow!("保存超时，文件可能已经写入，请重新打开确认"))?
    }

    /// 远程编辑的其他操作：搜索、按名字找文件、看文件变没变、新建/重命名/删除、Git 状态
    pub async fn edit(&self, request: crate::remote_ops::EditRequest) -> Result<crate::remote_ops::EditReply> {
        #[cfg(feature = "host")]
        if self.is_local() {
            return crate::remote_ops::handle(request).await;
        }
        self.require_capability(REMOTE_EDIT_V2)?;
        if request.needs_git_v1() {
            if let Link::Net { capabilities, .. } = &self.link
                && !capabilities.iter().any(|c| c == GIT_V1)
            {
                bail!("对方的 P2PCLI 版本较旧，不支持 Git 面板，请更新对方的 P2PCLI");
            }
            // 提交钩子、推送要跑一阵子，不受普通请求的 20 秒限制
            let (mut send, mut recv) = self.open_stream(&Msg::Edit { request }).await?;
            let _ = send.finish();
            return match timeout(Duration::from_secs(360), read_msg(&mut recv)).await.map_err(|_| anyhow!("git 运行超时"))?? {
                Msg::EditDone { reply } => Ok(reply),
                Msg::Error { message } => bail!("{message}"),
                other => bail!("操作失败：{other:?}"),
            };
        }
        match self.session_request(Msg::Edit { request }).await? {
            Msg::EditDone { reply } => Ok(reply),
            other => bail!("操作失败：{other:?}"),
        }
    }

    /// 在对方电脑上启动某种语言的语言服务。返回的两头：一头发消息给它，一头收它的消息；
    /// 丢掉发消息那头（或者断线），语言服务就结束
    pub async fn open_lsp(&self, language: String, file: String, root: String) -> Result<(LspStarted, LspInput, LspOutput)> {
        let (send, mut recv) = match &self.link {
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
            #[cfg(feature = "host")]
            Link::Local { .. } => {
                let (client_w, host_r) = tokio::io::duplex(LOCAL_PIPE);
                let (mut host_w, client_r) = tokio::io::duplex(LOCAL_PIPE);
                tokio::spawn(async move {
                    if let Err(e) = crate::lsp::serve(host_r, &mut host_w, &language, &file, &root).await {
                        let _ = write_msg(&mut host_w, &Msg::Error { message: format!("{e:#}") }).await;
                    }
                });
                (TermWrite::Local(client_w), TermRead::Local(client_r))
            }
            Link::Net { .. } => {
                self.require_capability(REMOTE_LSP_V1)?;
                let (send, recv) = self.open_stream(&Msg::LspStart { language, file, root }).await?;
                (TermWrite::Quic(send), TermRead::Quic(recv))
            }
        };
        // 第一次要找语言服务、读用户的 PATH，最慢十几秒
        match timeout(Duration::from_secs(40), read_msg(&mut recv)).await.map_err(|_| anyhow!("启动语言服务超时"))?? {
            Msg::LspStarted { server, root } => Ok((
                LspStarted { server, root },
                LspInput { send: Some(send) },
                LspOutput { recv, buf: Vec::new() },
            )),
            Msg::Error { message } => bail!("{message}"),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    /// 对方电脑上正在监听的端口（端口转发时挑用）
    pub async fn list_ports(&self) -> Result<Vec<crate::ports::ListeningPort>> {
        if self.is_local() {
            return crate::ports::listening().await;
        }
        self.require_port_forward()?;
        match self.session_request(Msg::ListPorts).await? {
            Msg::Ports { ports } => Ok(ports),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    /// 接对方的 SSH 服务：新版本由对方挑（Mac、Linux 上是免密码的用户态 sshd），pubkey 交给对方记下；
    /// 老版本直接接它的 22 端口
    pub async fn open_ssh(&self, pubkey: Option<String>) -> Result<Tunnel> {
        let supported = matches!(&self.link, Link::Net { capabilities, .. } if capabilities.iter().any(|c| c == SSH_V1));
        if !supported {
            return self.open_port(22).await.map_err(|_| anyhow!("对方电脑没有开 SSH 服务，或者它的 P2PCLI 版本较旧（更新以后 Mac、Linux 上不用开远程登录也能连）"));
        }
        let (send, mut recv) = self.open_stream(&Msg::OpenSsh { pubkey }).await?;
        // 对方第一次要起 sshd、生成主机密钥，多等一会儿
        match timeout(Duration::from_secs(30), read_msg(&mut recv)).await.map_err(|_| anyhow!("对方没有响应"))?? {
            Msg::PortOpened => Ok(Tunnel::Quic(send, recv)),
            Msg::Error { message } => bail!("{message}"),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    /// 连对方电脑 localhost 上的端口，得到一条原样传 TCP 字节的通道
    pub async fn open_port(&self, port: u16) -> Result<Tunnel> {
        if self.is_local() {
            return Ok(Tunnel::Local(crate::ports::connect_local(port).await?));
        }
        self.require_port_forward()?;
        let (send, mut recv) = self.open_stream(&Msg::ForwardPort { port }).await?;
        match timeout(Duration::from_secs(15), read_msg(&mut recv)).await.map_err(|_| anyhow!("对方没有响应"))?? {
            Msg::PortOpened => Ok(Tunnel::Quic(send, recv)),
            Msg::Error { message } => bail!("{message}"),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    /// 对方能不能给看画面（新版本、支持的系统）
    /// 对方能不能截屏（新版本、有远程画面实现）
    pub fn supports_screenshot(&self) -> bool {
        matches!(&self.link, Link::Net { capabilities, .. } if capabilities.iter().any(|c| c == crate::screen::SCREENSHOT_V1))
    }

    /// 截对方一张屏幕：对方要像查看画面一样同意（受信设备按它的设置直接放行）。
    /// 直连优先：还在中继上的话先等一会儿直连；只能走中继时也截，但图缩到宽 1024，少占中继。返回图和这次是否走了中继
    pub async fn screenshot(&self, display: Option<String>, max_width: u32) -> Result<(crate::screen::Screenshot, String, bool)> {
        if self.is_local() {
            bail!("这是本机，直接截屏就行");
        }
        if !self.supports_screenshot() {
            bail!("对方的 P2PCLI 版本较旧或系统不支持截屏，请更新对方的 P2PCLI");
        }
        let relay = self.wait_direct(crate::path::DIRECT_WAIT).await.kind == crate::path::PathKind::Relay;
        let max_width = if relay { max_width.min(1024) } else { max_width };
        let (_send, mut recv) = self.open_stream(&Msg::Screenshot { display, max_width }).await?;
        // 对方可能要弹窗等主人点
        let (width, height, size, display) = match timeout(APPROVE_TIMEOUT + Duration::from_secs(30), read_msg(&mut recv)).await.map_err(|_| anyhow!("对方一直没有响应"))?? {
            Msg::ScreenshotTaken { width, height, size, display } => (width, height, size, display),
            Msg::Error { message } => bail!("{message}"),
            other => bail!("意外的回复：{other:?}"),
        };
        let png = timeout(Duration::from_secs(120), async {
            let mut body = Vec::with_capacity(size as usize);
            while let Some(frame) = read_frame(&mut recv).await? {
                match frame {
                    Frame::Data(chunk) if (body.len() + chunk.len()) as u64 <= size => body.extend_from_slice(&chunk),
                    Frame::Msg(Msg::Error { message }) => bail!("{message}"),
                    _ => bail!("截图内容不对"),
                }
            }
            if body.len() as u64 != size {
                bail!("截图没有传完整，连接可能中断了");
            }
            Ok(body)
        })
        .await
        .map_err(|_| anyhow!("传截图超时"))??;
        Ok((crate::screen::Screenshot { png, width, height }, display, relay))
    }

    pub fn supports_screen(&self) -> bool {
        matches!(&self.link, Link::Net { capabilities, .. } if capabilities.iter().any(|c| c == crate::screen::SCREEN_V1))
    }

    pub fn supports_clipboard_sync(&self) -> bool {
        matches!(&self.link, Link::Net { capabilities, .. } if capabilities.iter().any(|c| c == CLIPBOARD_SYNC_V1))
    }

    /// 不开远程画面，在独立低开销控制流上建立双向剪贴板同步（零画面流量）
    pub async fn open_clipboard_sync(
        self: &Arc<Self>,
        platform: Arc<dyn crate::screen_clip::ClipPlatform>,
    ) -> Result<crate::screen_clip::StandaloneClipClient> {
        if self.is_local() {
            bail!("这是本机，无需同步剪贴板");
        }
        if !self.supports_clipboard_sync() {
            bail!("对方的 P2PCLI 版本较旧或系统不支持独立剪贴板同步，请更新对方的 P2PCLI");
        }
        let (send, mut recv) = self.open_stream(&Msg::ClipSyncOpen).await?;
        match timeout(Duration::from_secs(15), read_msg(&mut recv))
            .await
            .map_err(|_| anyhow!("对方响应独立剪贴板同步超时"))??
        {
            Msg::ClipSyncStarted { token } => Ok(crate::screen_clip::StandaloneClipClient::start(
                self.clone(),
                token,
                platform,
                send,
                recv,
            )),
            Msg::Error { message } => bail!("{message}"),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    /// 看对方的画面。走中继时直接不开；对方要点同意（受信设备按对方的设置可以直接放行）
    pub async fn open_screen(&self, open: crate::screen::ScreenOpen) -> Result<(crate::screen::ScreenStarted, crate::screen::ScreenInput<SendStream>, crate::screen::ScreenOutput<RecvStream>)> {
        if self.is_local() {
            bail!("本机自己不用看画面");
        }
        if !self.supports_screen() {
            bail!("对方的 P2PCLI 版本较旧或系统不支持远程画面，请更新对方的 P2PCLI");
        }
        crate::screen::check_path_with_policy(&self.path(), &self.relay_policy.read().unwrap())?;
        let mut open = open;
        // 视频能走 WebRTC 就走：被连方也支持时回 started.webrtc，老版本不认得这项，照旧只走 QUIC
        open.webrtc = crate::screen_rtc::enabled();
        let (send, mut recv) = self.open_stream(&Msg::ScreenOpen { open }).await?;
        // 对方可能要弹窗等主人点
        match timeout(APPROVE_TIMEOUT + Duration::from_secs(15), read_msg(&mut recv)).await.map_err(|_| anyhow!("对方一直没有响应"))?? {
            Msg::ScreenStarted { started } => {
                let _ = send.set_priority(crate::screen::VIDEO_PRIORITY);
                let input = crate::screen::ScreenInput::new(send);
                let output = if started.webrtc {
                    crate::screen::ScreenOutput::with_rtc(recv, &input, self.conn().ok().cloned()).await
                } else {
                    crate::screen::ScreenOutput::new(recv)
                };
                Ok((started, input, output))
            }
            Msg::Error { message } => bail!("{message}"),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    /// 对方支不支持反向端口转发（借网）
    pub fn supports_reverse_forward(&self) -> bool {
        matches!(&self.link, Link::Net { capabilities, .. } if capabilities.iter().any(|c| c == REVERSE_FORWARD_V1))
    }

    /// 对方支不支持远控拖放落点感知与写入远程剪贴板文件路径
    pub fn supports_smart_drop(&self) -> bool {
        match &self.link {
            Link::Local { .. } => cfg!(feature = "host"),
            Link::Net { capabilities, .. } => capabilities.iter().any(|c| c == SMART_DROP_V1),
        }
    }

    pub async fn resolve_drop_target(&self) -> Result<(String, crate::drop_target::DropTargetSource)> {
        if !self.supports_smart_drop() {
            bail!("对方的 P2PCLI 版本较旧，不支持远控拖放落点感知");
        }
        match self.session_request(Msg::ResolveDropTarget).await? {
            Msg::DropTargetResolved { dir, source } => Ok((dir, source)),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    pub async fn set_clipboard_files(&self, paths: Vec<String>) -> Result<(bool, Option<String>)> {
        if !self.supports_smart_drop() {
            bail!("对方的 P2PCLI 版本较旧，不支持自动填入远程剪贴板");
        }
        match self.session_request(Msg::SetClipboardFiles { paths }).await? {
            Msg::ClipboardFilesSet { ok, note } => Ok((ok, note)),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    /// 对方支不支持网页版 VS Code（code serve-web 托管）
    pub fn supports_web_ide(&self) -> bool {
        match &self.link {
            Link::Local { .. } => cfg!(feature = "host"),
            Link::Net { capabilities, .. } => capabilities.iter().any(|c| c == WEB_IDE_V1),
        }
    }

    fn require_web_ide(&self) -> Result<()> {
        if !self.supports_web_ide() {
            bail!("对方的 P2PCLI 版本较旧，不支持网页版 VS Code，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    pub async fn web_ide_status(&self, backend: WebIdeBackendKind, data_mode: WebIdeDataMode) -> Result<WebIdeStatus> {
        match &self.link {
            #[cfg(feature = "host")]
            Link::Local { host, .. } => Ok(host.web_ide.status(data_mode)),
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
            Link::Net { .. } => {
                self.require_web_ide()?;
                match self.session_request(Msg::WebIdeStatus { backend, data_mode }).await? {
                    Msg::WebIdeStatusReply { status } => Ok(status),
                    other => bail!("意外的回复：{other:?}"),
                }
            }
        }
    }

    pub async fn web_ide_start(&self, request: WebIdeStartRequest) -> Result<WebIdeStartSession> {
        match &self.link {
            #[cfg(feature = "host")]
            Link::Local { host, .. } => {
                let (client_w, mut host_r) = tokio::io::duplex(LOCAL_PIPE);
                let (mut host_w, client_r) = tokio::io::duplex(LOCAL_PIPE);
                let host = host.clone();
                let task = tokio::spawn(async move {
                    if let Err(e) = host.web_ide.serve_start(request, &mut host_r, &mut host_w).await {
                        let _ = write_msg(&mut host_w, &Msg::Error { message: format!("{e:#}") }).await;
                    }
                });
                Ok(WebIdeStartSession {
                    send: TermWrite::Local(client_w),
                    recv: TermRead::Local(client_r),
                    _task: Some(task),
                })
            }
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
            Link::Net { .. } => {
                self.require_web_ide()?;
                let (send, recv) = self.open_stream(&Msg::WebIdeStart { request }).await?;
                Ok(WebIdeStartSession {
                    send: TermWrite::Quic(send),
                    recv: TermRead::Quic(recv),
                    _task: None,
                })
            }
        }
    }

    pub async fn web_ide_set_proxy(&self, proxy_mode: WebIdeProxyMode, reverse_proxy_port: Option<u16>) -> Result<(WebIdeProxyMode, bool)> {
        match &self.link {
            #[cfg(feature = "host")]
            Link::Local { host, .. } => host.web_ide.set_proxy(proxy_mode, reverse_proxy_port).await,
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
            Link::Net { .. } => {
                self.require_web_ide()?;
                match self.session_request(Msg::WebIdeSetProxy { proxy_mode, reverse_proxy_port }).await? {
                    Msg::WebIdeProxyUpdated { proxy_mode, using_controller_proxy } => Ok((proxy_mode, using_controller_proxy)),
                    other => bail!("意外的回复：{other:?}"),
                }
            }
        }
    }

    pub async fn web_ide_stop(&self) -> Result<()> {
        match &self.link {
            #[cfg(feature = "host")]
            Link::Local { host, .. } => host.web_ide.stop().await,
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
            Link::Net { .. } => {
                self.require_web_ide()?;
                match self.session_request(Msg::WebIdeStop).await? {
                    Msg::WebIdeStopped => Ok(()),
                    other => bail!("意外的回复：{other:?}"),
                }
            }
        }
    }

    /// 对方支不支持远程网页窗口（内置 CDP 单标签页串流）
    pub fn supports_web_window(&self) -> bool {
        match &self.link {
            Link::Local { .. } => cfg!(feature = "host"),
            Link::Net { capabilities, .. } => capabilities.iter().any(|c| c == WEB_WINDOW_V1),
        }
    }

    fn require_web_window(&self) -> Result<()> {
        if !self.supports_web_window() {
            bail!("对方的 P2PCLI 版本较旧，不支持远程网页窗口，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    pub async fn web_window_status(&self) -> Result<WebWindowStatus> {
        match &self.link {
            #[cfg(feature = "host")]
            Link::Local { host, .. } => Ok(host.web_window.status().await),
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
            Link::Net { .. } => {
                self.require_web_window()?;
                match self.session_request(Msg::WebWindowStatus).await? {
                    Msg::WebWindowStatusReply { status } => Ok(status),
                    other => bail!("意外的回复：{other:?}"),
                }
            }
        }
    }

    pub async fn web_window_start(&self, request: WebWindowStartRequest) -> Result<WebWindowReadyInfo> {
        match &self.link {
            #[cfg(feature = "host")]
            Link::Local { host, .. } => host.web_window.start(request).await,
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
            Link::Net { .. } => {
                self.require_web_window()?;
                match self.session_request(Msg::WebWindowStart { request }).await? {
                    Msg::WebWindowReady { info } => Ok(info),
                    other => bail!("意外的回复：{other:?}"),
                }
            }
        }
    }

    pub async fn web_window_stop(&self) -> Result<()> {
        match &self.link {
            #[cfg(feature = "host")]
            Link::Local { host, .. } => host.web_window.stop().await,
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => unreachable!("手机端建不出本机连接"),
            Link::Net { .. } => {
                self.require_web_window()?;
                match self.session_request(Msg::WebWindowStop).await? {
                    Msg::WebWindowStopped => Ok(()),
                    other => bail!("意外的回复：{other:?}"),
                }
            }
        }
    }

    /// 推送好友中继名片给对方，等待对方确认采纳（受控端需桌面版且支持 `relay_offer_v1`）
    pub async fn offer_relay(&self, offer: crate::relay::RelayOfferCard) -> Result<(bool, Option<String>)> {
        if self.is_local() {
            bail!("这是本机，无需推送好友中继名片");
        }
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|c| c == RELAY_OFFER_V1)
        {
            bail!("对方的 P2PCLI 版本较旧（或为移动端），暂不支持接收好友中继名片");
        }
        let conn = self.conn()?;
        timeout(APPROVE_TIMEOUT + Duration::from_secs(15), async {
            let (mut send, mut recv) = conn.open_bi().await?;
            write_msg(&mut send, &Msg::OfferRelay { offer }).await?;
            match read_msg(&mut recv).await? {
                Msg::RelayOfferResult { accepted, message } => Ok((accepted, message)),
                Msg::Error { message } => bail!("{message}"),
                other => bail!("意外的回复：{other:?}"),
            }
        })
        .await
        .map_err(|_| anyhow!("等待对方采纳好友中继名片超时"))?
    }

    pub(crate) fn require_reverse_forward(&self) -> Result<()> {
        if !self.supports_reverse_forward() {
            bail!("对方的 P2PCLI 版本较旧，不支持反向端口转发，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    fn require_port_forward(&self) -> Result<()> {
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|c| c == PORT_FORWARD_V1)
        {
            bail!("对方的 P2PCLI 版本较旧，不支持端口转发，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    fn require_capability(&self, capability: &str) -> Result<()> {
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|c| c == capability)
        {
            bail!("对方的 P2PCLI 版本较旧，不支持这个编辑功能，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    fn require_remote_edit(&self) -> Result<()> {
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|c| c == REMOTE_EDIT_V1)
        {
            bail!("对方的 P2PCLI 版本较旧，不支持远程编辑，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    fn require_dir_picker(&self) -> Result<()> {
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|c| c == DIR_PICKER_V1)
        {
            bail!("对方的 P2PCLI 版本较旧，不支持选择目录，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    async fn session_request(&self, msg: Msg) -> Result<Msg> {
        let conn = self.conn()?;
        // 超时要覆盖整个请求，不能只包住 read：open_bi/write 挂住同样会让前端一直等待。
        timeout(Duration::from_secs(20), async {
            let (mut send, mut recv) = conn.open_bi().await?;
            write_msg(&mut send, &msg).await?;
            let reply = read_msg(&mut recv).await?;
            if let Msg::Error { message } = reply { bail!("{message}"); }
            Ok(reply)
        })
        .await
        .map_err(|_| anyhow!("会话请求超时"))?
    }

    /// 协作有独立的请求预算，给事件长轮询留出时间；旧设备不会收到新增消息。
    pub async fn collaborate(&self, request: Request) -> Result<Reply> {
        self.require_collaboration()?;
        match &self.link {
            Link::Local { host, owner } => host.collaborate(owner.clone(), request).await,
            Link::Net { conn, .. } => {
                timeout(Duration::from_secs(35), async {
                    let (mut send, mut recv) = conn.open_bi().await?;
                    write_msg(&mut send, &Msg::CollabRequest { request }).await?;
                    send.finish()?;
                    match read_msg(&mut recv).await? {
                        Msg::CollabReply { reply } => Ok(reply),
                        Msg::Error { message } => bail!("{message}"),
                        _ => bail!("意外的协作回复类型"),
                    }
                })
                .await
                .map_err(|_| anyhow!("协作请求超时；操作可能已提交，重试时请使用同一操作 ID"))?
            }
        }
    }

    fn require_collaboration(&self) -> Result<()> {
        if let Link::Net { capabilities, .. } = &self.link
            && !capabilities.iter().any(|c| c == COLLABORATION_V1)
        {
            bail!("unsupported_capability: 对方不支持 collaboration_v1，请更新对方的 P2PCLI");
        }
        Ok(())
    }

    /// 开一条新流并先发一条控制消息，后面怎么走由这条消息决定（跑命令、拉文件、推文件）
    pub async fn open_stream(&self, first: &Msg) -> Result<(SendStream, RecvStream)> {
        if matches!(first, Msg::CollabRequest { .. } | Msg::CollabReply { .. }) {
            self.require_collaboration()?;
        }
        let conn = self.conn()?;
        timeout(Duration::from_secs(20), async {
            let (mut send, recv) = conn.open_bi().await?;
            write_msg(&mut send, first).await?;
            Ok((send, recv))
        })
        .await
        .map_err(|_| anyhow!("对方没有响应"))?
    }

    /// 收远程画面的声音：token 是对方 ScreenStarted.audio_token。丢掉（或者 close）就告诉对方停
    pub async fn open_screen_audio(&self, token: u64) -> Result<crate::screen_audio::AudioReceiver> {
        let (send, recv) = self.open_stream(&Msg::ScreenAudio { token }).await?;
        Ok(crate::screen_audio::AudioReceiver::new(send, recv))
    }

    /// 往远程被控端送本机麦克风声音：token 是对方 ScreenStarted.mic_token
    pub async fn open_screen_mic(&self, token: u64) -> Result<crate::screen_audio::MicSender> {
        let (send, recv) = self.open_stream(&Msg::ScreenMicAudio { token }).await?;
        let _ = send.set_priority(crate::screen_audio::AUDIO_PRIORITY);
        Ok(crate::screen_audio::MicSender::new(send, recv))
    }

    /// 在对方电脑上跑一条命令，不开终端；用返回的流收输出和退出码。
    /// 流被丢掉就等于取消，对方会结束这条命令。本机自己也行，和被连时跑对面发来的命令是同一段代码
    pub async fn exec(&self, command: &str, cwd: Option<String>, timeout_secs: Option<u64>) -> Result<ExecStream> {
        let (send, recv) = match &self.link {
            #[cfg(not(feature = "host"))]
            Link::Local { .. } => bail!("这台设备上不能在本机跑命令"),
            #[cfg(feature = "host")]
            Link::Local { .. } => {
                tracing::info!(bytes = command.len(), "在本机跑一条命令");
                let (client_w, mut host_r) = tokio::io::duplex(LOCAL_PIPE);
                let (mut host_w, client_r) = tokio::io::duplex(LOCAL_PIPE);
                let command = command.to_string();
                tokio::spawn(async move {
                    // 丢掉 client_w 这头，serve 就读到结尾，当成取消，整组进程结束
                    if let Err(e) = crate::exec::serve(&mut host_r, &mut host_w, command, cwd, timeout_secs, &[]).await {
                        let _ = write_msg(&mut host_w, &Msg::Error { message: format!("{e:#}") }).await;
                    }
                });
                (TermWrite::Local(client_w), TermRead::Local(client_r))
            }
            Link::Net { .. } => {
                let (send, recv) = self.open_stream(&Msg::Exec { command: command.to_string(), cwd, timeout_secs }).await?;
                (TermWrite::Quic(send), TermRead::Quic(recv))
            }
        };
        Ok(ExecStream { send, recv, seen: false })
    }

    /// 这条连接现在用的拥塞控制算法（"cubic" 或 "bbr3"），测试和排查用；本机自己没有
    pub fn congestion_algorithm(&self) -> Option<&'static str> {
        match &self.link {
            Link::Net { conn, .. } => conn.congestion_state(PathId::ZERO).and_then(crate::quic::algorithm),
            Link::Local { .. } => None,
        }
    }

    /// 连接已经断了；本机自己不会断
    pub fn is_closed(&self) -> bool {
        match &self.link {
            Link::Net { conn, .. } => conn.close_reason().is_some(),
            Link::Local { .. } => false,
        }
    }

    /// 直连优先：在中继上的话最多等 max 看直连能不能接通（见 [`path::wait_direct`]）
    pub async fn wait_direct(&self, max: Duration) -> PathInfo {
        match &self.link {
            Link::Net { conn, .. } => path::wait_direct(conn, max).await,
            Link::Local { .. } => self.path(),
        }
    }

    pub fn path(&self) -> PathInfo {
        match &self.link {
            Link::Net { conn, .. } => path::current(conn),
            Link::Local { .. } => PathInfo { kind: path::PathKind::Local, rtt_ms: None, remote: None },
        }
    }

    pub fn stats(&self, endpoint: &iroh::Endpoint) -> path::ConnStats {
        match &self.link {
            Link::Net { conn, .. } => path::stats(conn, endpoint),
            Link::Local { .. } => path::ConnStats::local(),
        }
    }

    pub fn close(&self) {
        if let Link::Net { conn, .. } = &self.link {
            conn.close(0u32.into(), b"bye");
        }
    }

    /// 等连接断开，返回原因；本机自己不会断，一直等下去
    pub async fn closed(&self) -> String {
        match &self.link {
            Link::Net { conn, .. } => describe_close(conn.closed().await),
            Link::Local { .. } => std::future::pending().await,
        }
    }
}

#[cfg(feature = "host")]
/// 在本机开一个终端：起一对内存里的管道，当作“连接”的两头，服务端那头直接交给和远程设备同一套的终端服务
async fn open_local(
    host: &Arc<Host>,
    owner: &str,
    persistent: bool,
    session_id: Option<String>,
    cols: u16,
    rows: u16,
    control: bool,
) -> Result<(TermInput, TermOutput)> {
    let (target, requested) = match session_id.as_deref() {
        Some(session_id) => {
            let (target, id) = local_target(owner, session_id);
            (target, Some(id))
        }
        None => (owner, None),
    };
    let attachment = if persistent {
        match host.terminals.attach(target, requested, cols, rows, &[]).await {
            Ok((cmd, id)) => {
                let via = if control && !cfg!(windows) { Some(host.terminals.control_target(target, &id)?) } else { None };
                // 别的设备开的会话：回给界面的编号和列表里一样，带着设备公钥
                let shown = if target != owner { format!("{target}-{id}") } else { id };
                Some((cmd, shown, via))
            }
            // 没装 tmux、psmux 这类会话管理器：新开的退回普通终端，照样能用，只是软件关了就没了；
            // 要接回指定的后台会话就不能糊弄，照实报错
            Err(e) if session_id.is_none() => {
                tracing::warn!("本机用不了后台会话，改开普通终端：{e:#}");
                None
            }
            Err(e) => return Err(e),
        }
    } else {
        None
    };
    let (client_w, host_r) = tokio::io::duplex(LOCAL_PIPE);
    let (mut host_w, client_r) = tokio::io::duplex(LOCAL_PIPE);
    tokio::spawn(async move {
        let result = match attachment {
            Some((_, id, Some(via))) => crate::tmux_control::serve_control(host_r, &mut host_w, cols, rows, via, id).await,
            Some((cmd, id, None)) => serve_session(host_r, &mut host_w, cols, rows, cmd, id).await,
            None => serve_terminal(host_r, &mut host_w, cols, rows, &[]).await,
        };
        if let Err(e) = result {
            let _ = write_msg(&mut host_w, &Msg::Error { message: format!("{e:#}") }).await;
        }
    });
    let mut recv = TermRead::Local(client_r);
    match timeout(Duration::from_secs(35), read_msg(&mut recv)).await?? {
        Msg::Opened { shell, session_id } => Ok((
            TermInput { send: Some(TermWrite::Local(client_w)) },
            TermOutput { recv, shell, session_id },
        )),
        Msg::Error { message } => bail!("开本机终端失败：{message}"),
        other => bail!("意外的回复：{other:?}"),
    }
}

fn describe_close(e: iroh::endpoint::ConnectionError) -> String {
    use iroh::endpoint::ConnectionError as E;
    match e {
        E::ApplicationClosed(c) => {
            let reason = String::from_utf8_lossy(&c.reason).to_string();
            if reason.is_empty() || reason == "bye" {
                "连接已关闭".into()
            } else {
                reason
            }
        }
        E::LocallyClosed => "连接已关闭".into(),
        E::TimedOut => "网络中断，连接超时".into(),
        other => format!("连接断开：{other}"),
    }
}

/// 端口转发的一条通道：远程设备是 QUIC 流，本机自己直接是 TCP 连接
pub enum Tunnel {
    Quic(SendStream, RecvStream),
    Local(tokio::net::TcpStream),
}

impl Tunnel {
    /// 和本机这头的 TCP 连接原样对拷，直到一边关掉
    pub async fn pipe(self, tcp: tokio::net::TcpStream) -> Result<()> {
        self.pipe_with(tcp).await
    }

    /// 和本机这头的任意字节流（TCP 连接、控制口）原样对拷，直到一边关掉
    pub async fn pipe_with<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(self, io: S) -> Result<()> {
        match self {
            Tunnel::Quic(mut send, recv) => {
                let result = crate::ports::pipe(io, tokio::io::join(recv, &mut send)).await;
                let _ = send.finish();
                result
            }
            Tunnel::Local(stream) => crate::ports::pipe(io, stream).await,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LspStarted {
    /// 语言服务的程序名，比如 rust-analyzer
    pub server: String,
    /// 它的工作目录（项目根目录）
    pub root: String,
}

/// 发给语言服务的这一头
pub struct LspInput {
    send: Option<TermWrite>,
}

impl LspInput {
    /// 发一条 JSON-RPC 消息，Content-Length 头在这里加
    pub async fn send(&mut self, body: &[u8]) -> Result<()> {
        let stream = self.send.as_mut().ok_or_else(|| anyhow!("语言服务已经关了"))?;
        for chunk in crate::lsp::encode(body).chunks(256 * 1024) {
            write_data(stream, chunk).await?;
        }
        Ok(())
    }

    pub fn close(&mut self) {
        if let Some(TermWrite::Quic(s)) = &mut self.send {
            let _ = s.finish();
        }
        self.send = None;
    }
}

pub enum LspEvent {
    /// 语言服务发来的一条 JSON-RPC 消息
    Message(String),
    /// 语言服务退出了，带着原因
    Exited(String),
}

/// 网页版 IDE 启动流返回事件
#[derive(Debug, Clone)]
pub enum WebIdeStartEvent {
    Progress(WebIdeProgress),
    Ready(WebIdeReadyInfo),
}

/// 网页版 IDE 流式启动句柄：实时接收进度，并在 `NeedProxyFallback` 时回送主控机代理端口。
pub struct WebIdeStartSession {
    send: TermWrite,
    recv: TermRead,
    _task: Option<tokio::task::JoinHandle<()>>,
}

impl WebIdeStartSession {
    pub async fn next(&mut self) -> Result<WebIdeStartEvent> {
        match read_msg(&mut self.recv).await? {
            Msg::WebIdeProgress { progress } => Ok(WebIdeStartEvent::Progress(progress)),
            Msg::WebIdeReady { info } => Ok(WebIdeStartEvent::Ready(info)),
            Msg::Error { message } => bail!("{message}"),
            other => bail!("意外的回复：{other:?}"),
        }
    }

    pub async fn reply_proxy(&mut self, proxy_mode: WebIdeProxyMode, reverse_proxy_port: Option<u16>) -> Result<()> {
        write_msg(&mut self.send, &Msg::WebIdeSetProxy { proxy_mode, reverse_proxy_port }).await
    }

    pub async fn abort(&mut self, message: impl Into<String>) -> Result<()> {
        write_msg(&mut self.send, &Msg::Error { message: message.into() }).await
    }
}

impl Drop for WebIdeStartSession {
    fn drop(&mut self) {
        if let Some(task) = self._task.take() {
            task.abort();
        }
    }
}

/// 收语言服务消息的这一头
pub struct LspOutput {
    recv: TermRead,
    buf: Vec<u8>,
}

impl LspOutput {
    /// 下一条消息；流正常结束时是 None
    pub async fn next(&mut self) -> Result<Option<LspEvent>> {
        loop {
            if let Some(message) = crate::lsp::take_message(&mut self.buf)? {
                return Ok(Some(LspEvent::Message(message)));
            }
            match read_frame(&mut self.recv).await? {
                None => return Ok(None),
                Some(Frame::Data(data)) => {
                    if self.buf.len() + data.len() > crate::lsp::MAX_MESSAGE + 8192 { bail!("语言服务的一条消息太大"); }
                    self.buf.extend_from_slice(&data);
                }
                Some(Frame::Msg(Msg::LspExited { message })) => return Ok(Some(LspEvent::Exited(message))),
                Some(Frame::Msg(Msg::Error { message })) => bail!("{message}"),
                Some(Frame::Msg(other)) => bail!("意外的消息：{other:?}"),
            }
        }
    }
}

/// 终端输入这一头：远程设备是 QUIC 流，本机自己是内存管道
enum TermWrite {
    Quic(SendStream),
    #[cfg_attr(not(feature = "host"), allow(dead_code))]
    Local(DuplexStream),
}

impl AsyncWrite for TermWrite {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            TermWrite::Quic(s) => Pin::new(s).poll_write(cx, buf).map_err(std::io::Error::other),
            TermWrite::Local(s) => Pin::new(s).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            TermWrite::Quic(s) => Pin::new(s).poll_flush(cx),
            TermWrite::Local(s) => Pin::new(s).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            TermWrite::Quic(s) => Pin::new(s).poll_shutdown(cx),
            TermWrite::Local(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// 终端输出这一头
enum TermRead {
    Quic(RecvStream),
    #[cfg_attr(not(feature = "host"), allow(dead_code))]
    Local(DuplexStream),
}

impl AsyncRead for TermRead {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            TermRead::Quic(s) => Pin::new(s).poll_read(cx, buf),
            TermRead::Local(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

pub struct TermInput {
    send: Option<TermWrite>,
}

impl TermInput {
    fn stream(&mut self) -> Result<&mut TermWrite> {
        self.send.as_mut().ok_or_else(|| anyhow!("终端输入已经关了"))
    }

    pub async fn write(&mut self, data: &[u8]) -> Result<()> {
        write_data(self.stream()?, data).await
    }

    pub async fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        write_msg(self.stream()?, &Msg::Resize { cols, rows }).await
    }

    /// 关闭当前附着；后台会话继续运行。
    pub fn close(&mut self) {
        if let Some(TermWrite::Quic(s)) = &mut self.send {
            let _ = s.finish();
        }
        // 本机自己的内存管道，丢掉写的这头对面就读到结尾
        self.send = None;
    }
}

/// Windows 的伪终端启动时会问光标位置（ESC[6n），不回答就卡住。
/// 界面里 xterm.js 会自动回答；没有界面的调用方（命令行、测试）看到它要回 ESC[1;1R。
pub fn asks_cursor_position(output: &[u8]) -> bool {
    output.windows(4).any(|w| w == b"\x1b[6n")
}

#[derive(Debug, PartialEq)]
pub enum TermEvent {
    Output(Bytes),
    Exit(Option<u32>),
}

pub struct TermOutput {
    recv: TermRead,
    pub shell: String,
    pub session_id: String,
}

impl TermOutput {
    /// 下一段输出；None 表示流结束
    pub async fn next(&mut self) -> Result<Option<TermEvent>> {
        loop {
            return match read_frame(&mut self.recv).await? {
                Some(Frame::Data(d)) => Ok(Some(TermEvent::Output(d))),
                Some(Frame::Msg(Msg::Exit { code })) => Ok(Some(TermEvent::Exit(code))),
                Some(Frame::Msg(Msg::Error { message })) => bail!("{message}"),
                Some(Frame::Msg(_)) => continue,
                None => Ok(None),
            };
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum ExecEvent {
    Stdout(Bytes),
    Stderr(Bytes),
    /// 命令结束：退出码；被信号结束时是信号编号；超时被结束时 timed_out 为真
    Exit { code: Option<i32>, signal: Option<i32>, timed_out: bool },
}

/// 一条正在对方电脑（或本机）上跑的命令。命令的输入是空的；丢掉这个值会取消命令。
pub struct ExecStream {
    /// 留着不关：丢掉它，网络上的流被重置、本机的内存管道被关掉，跑命令的一方据此结束命令
    send: TermWrite,
    recv: TermRead,
    seen: bool,
}

impl ExecStream {
    /// 下一段输出或者退出码；收到 Exit 以后不要再调
    pub async fn next(&mut self) -> Result<ExecEvent> {
        loop {
            let frame = read_frame(&mut self.recv).await.map_err(|e| self.broken(Some(e)))?;
            match frame {
                Some(Frame::Data(d)) => {
                    self.seen = true;
                    match d.first() {
                        Some(&crate::exec::STDOUT) => return Ok(ExecEvent::Stdout(d.slice(1..))),
                        Some(&crate::exec::STDERR) => return Ok(ExecEvent::Stderr(d.slice(1..))),
                        _ => continue,
                    }
                }
                Some(Frame::Msg(Msg::ExecExit { code, signal, timed_out })) => return Ok(ExecEvent::Exit { code, signal, timed_out }),
                Some(Frame::Msg(Msg::Error { message })) => bail!("{message}"),
                Some(Frame::Msg(_)) => continue,
                None => return Err(self.broken(None)),
            }
        }
    }

    fn broken(&self, cause: Option<anyhow::Error>) -> anyhow::Error {
        if matches!(self.recv, TermRead::Local(_)) {
            let cause = cause.map(|e| format!("（{e:#}）")).unwrap_or_default();
            return anyhow!("本机的命令意外中断，没拿到结果{cause}");
        }
        if self.seen {
            anyhow!("连接中断，没收到命令的结果")
        } else {
            let cause = cause.map(|e| format!("（{e:#}）")).unwrap_or_default();
            anyhow!("对方没有回应，它的 P2PCLI 可能版本太旧、还不支持远程执行，请更新{cause}")
        }
    }
}

impl Drop for ExecStream {
    fn drop(&mut self) {
        // 明确重置发送端：对方在这条流上读到错误就知道要取消命令。本机的管道丢掉就关了
        if let TermWrite::Quic(send) = &mut self.send {
            let _ = send.reset(0u32.into());
        }
    }
}

#[cfg(test)]
mod collaboration_tests {
    use super::*;
    use crate::collaboration::model::Action;
    #[cfg(feature = "host")]
    use crate::collaboration::model::{Response, Role};
    use crate::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
    use crate::node::{Node, NodeConfig};

    pub(super) struct Allow;

    impl HostDelegate for Allow {
        fn approve(&self, _: IncomingRequest) -> BoxFuture<Decision> {
            Box::pin(async { Decision::Allow { trust: false } })
        }
        fn event(&self, _: HostEvent) {}
    }

    pub(super) fn config() -> NodeConfig {
        NodeConfig {
            data_dir: std::env::temp_dir().join(format!("p2pcli-collab-net-{:032x}", rand::random::<u128>())),
            offline: true,
            bind_ip: Some(std::net::Ipv4Addr::LOCALHOST.into()),
            ..Default::default()
        }
    }

    pub(super) fn address(endpoint: &Endpoint) -> EndpointAddr {
        EndpointAddr::from_parts(
            endpoint.id(),
            endpoint.bound_sockets().into_iter().map(iroh::TransportAddr::Ip),
        )
    }

    #[cfg(feature = "host")]
    fn response(reply: Reply) -> Response {
        assert!(reply.error.is_none(), "{:?}", reply.error);
        reply.response.expect("successful reply has a response")
    }

    #[tokio::test]
    async fn legacy_peer_receives_no_collaboration_stream() {
        let server = Endpoint::builder(iroh::endpoint::presets::N0)
            .alpns(vec![ALPN_TERM.to_vec()])
            .clear_address_lookup()
            .relay_mode(iroh::RelayMode::Disabled)
            .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap()
            .bind().await.unwrap();
        let client = Endpoint::builder(iroh::endpoint::presets::N0)
            .clear_address_lookup()
            .relay_mode(iroh::RelayMode::Disabled)
            .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap()
            .bind().await.unwrap();
        let server_endpoint = server.clone();
        let peer = tokio::spawn(async move {
            let conn = server_endpoint.accept().await.unwrap().await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            assert!(matches!(read_msg(&mut recv).await.unwrap(), Msg::Hello { .. }));
            crate::proto::write_json(&mut send, &serde_json::json!({
                "t": "welcome", "name": "legacy", "platform": "macos", "user": "test"
            })).await.unwrap();
            // The first subsequent stream must still be an existing operation.
            let (mut response, mut request) = conn.accept_bi().await.unwrap();
            assert_eq!(read_msg(&mut request).await.unwrap(), Msg::ListTerminals);
            write_msg(&mut response, &Msg::Terminals { sessions: vec![] }).await.unwrap();
            response.finish().unwrap();
            (conn, send, recv)
        });
        let remote = connect(&client, address(&server), &DeviceInfo::local(None), None).await.unwrap();
        let request = Request::new(None, Action::ProjectsList);
        let error = remote.collaborate(request.clone()).await.unwrap_err();
        assert!(error.to_string().contains("unsupported_capability"));
        assert!(remote.open_stream(&Msg::CollabRequest { request }).await.is_err());
        assert!(timeout(Duration::from_secs(5), remote.list_terminals()).await.unwrap().unwrap().is_empty());
        let _control = peer.await.unwrap();
        client.close().await;
        server.close().await;
    }

    // 用到了本机连接（local_remote），手机端没有
    #[cfg(feature = "host")]
    #[tokio::test]
    async fn authenticated_collaboration_and_local_routing() {
        let host_config = config();
        let guest_config = config();
        let host = Node::start(host_config.clone(), Arc::new(Allow)).await.unwrap();
        let guest = Node::start(guest_config.clone(), Arc::new(Allow)).await.unwrap();
        let create = Request::new(None, Action::ProjectCreate { name: "network test".into() });
        let created = host.collaborate(None, create.clone()).await.unwrap();
        let project = match response(created.clone()) {
            Response::Project { project } => project,
            other => panic!("unexpected response: {other:?}"),
        };
        assert_eq!(project.coordinator_id, host.id().to_string());
        for target in ["", "  ", "local", &host.id().to_string()] {
            assert_eq!(host.collaborate(Some(target), create.clone()).await.unwrap(), created);
        }
        let local = host.local_remote().await;
        let read = Request::new(Some(project.id.clone()), Action::ProjectGet);
        assert_eq!(local.collaborate(read.clone()).await.unwrap(), created);

        let remote = Arc::new(guest.connect_addr(
            address(&host.endpoint), Some(host.host.password()),
        ).await.unwrap());
        let denied = remote.collaborate(read.clone()).await.unwrap();
        assert_eq!(denied.error.unwrap().code, "forbidden");
        response(host.collaborate(None, Request::new(Some(project.id.clone()), Action::MemberSet {
            device_id: guest.id().to_string(), role: Role::Viewer, revoked: false,
        })).await.unwrap());
        let read = Request::new(Some(project.id.clone()), Action::ProjectGet);
        assert_eq!(remote.collaborate(read.clone()).await.unwrap(), created);
        // Adopting a connection does not add a device-directory entry.
        guest.recent.upsert(crate::store::RecentDevice {
            code: "123456789".into(),
            endpoint_id: host.id().to_string(),
            name: remote.info.name.clone(),
            platform: remote.info.platform.clone(),
            sort_at: 0,
            last_used: crate::store::now_secs(),
        }).unwrap();
        guest.adopt_remote(remote.clone());
        assert_eq!(guest.collaborate(Some(&host.id().to_string()), read.clone()).await.unwrap(), created);

        // Revocation must apply to an already authenticated, reused connection.
        response(host.collaborate(None, Request::new(Some(project.id.clone()), Action::MemberSet {
            device_id: guest.id().to_string(), role: Role::Viewer, revoked: true,
        })).await.unwrap());
        let denied = remote.collaborate(read).await.unwrap();
        assert_eq!(denied.error.unwrap().code, "forbidden");
        assert!(!remote.is_closed());

        let updated = host.prepare_update(host_config.clone(), Arc::new(Allow)).await.unwrap();
        assert!(Arc::ptr_eq(&host.host.collaboration, &updated.host.collaboration));
        let epoch = host.host.collaboration.delivery_epoch.load(std::sync::atomic::Ordering::SeqCst);
        host.stop_rendezvous().await;
        assert_eq!(host.host.collaboration.delivery_epoch.load(std::sync::atomic::Ordering::SeqCst), epoch + 1);
        updated.activate();
        assert_eq!(updated.host.collaboration.delivery_epoch.load(std::sync::atomic::Ordering::SeqCst), epoch + 2);
        assert_eq!(updated.collaborate(None, create).await.unwrap(), created);
        guest.shutdown().await;
        updated.shutdown().await;
        let _ = std::fs::remove_dir_all(host_config.data_dir);
        let _ = std::fs::remove_dir_all(guest_config.data_dir);
    }

    /// 互相信任：输对配对密码连上的可以请对方记成受信设备；主人点同意进来的不行
    #[cfg(feature = "host")]
    #[tokio::test]
    async fn trust_me_only_after_password() {
        let host_config = config();
        let guest_config = config();
        let other_config = config();
        let host = Node::start(host_config.clone(), Arc::new(Allow)).await.unwrap();
        let guest = Node::start(guest_config.clone(), Arc::new(Allow)).await.unwrap();
        let other = Node::start(other_config.clone(), Arc::new(Allow)).await.unwrap();

        let remote = guest.connect_addr(address(&host.endpoint), Some(host.host.password())).await.unwrap();
        assert!(!host.host.trust.contains(&guest.id()));
        remote.request_trust().await.unwrap();
        assert!(host.host.trust.contains(&guest.id()));

        // 本机连过的设备不带密码反过来连，主人点了同意（Allow 不勾信任）进来的，不能自己要信任
        host.host.connected.add(&other.id(), "other", "test").unwrap();
        let approved = other.connect_addr(address(&host.endpoint), None).await.unwrap();
        assert!(approved.request_trust().await.is_err());
        assert!(!host.host.trust.contains(&other.id()));

        guest.shutdown().await;
        other.shutdown().await;
        host.shutdown().await;
        for c in [host_config, guest_config, other_config] {
            let _ = std::fs::remove_dir_all(c.data_dir);
        }
    }

    /// 手机端（关掉 host）只能连别人：带着正确的密码来连，握手时也直接回绝，不弹窗
    #[cfg(not(feature = "host"))]
    #[tokio::test]
    async fn controller_only_rejects_incoming_connections() {
        let host_config = config();
        let host = Node::start(host_config.clone(), Arc::new(Allow)).await.unwrap();
        let client = Endpoint::builder(iroh::endpoint::presets::N0)
            .clear_address_lookup()
            .relay_mode(iroh::RelayMode::Disabled)
            .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap()
            .bind().await.unwrap();
        let conn = dial(&client, address(&host.endpoint)).await.unwrap();
        let (mut control_send, mut control_recv) = conn.open_bi().await.unwrap();
        write_msg(&mut control_send, &Msg::Hello {
            v: PROTO_VERSION, name: "desktop".into(), platform: "test".into(),
            password: Some(host.host.password()), version: None, os: None,
            capabilities: vec![], share: None,
        }).await.unwrap();
        let reply = timeout(Duration::from_secs(10), read_msg(&mut control_recv)).await.unwrap().unwrap();
        assert!(matches!(reply, Msg::Reject { code: RejectCode::ControllerOnly }), "{reply:?}");
        client.close().await;
        host.shutdown().await;
        let _ = std::fs::remove_dir_all(host_config.data_dir);
    }

    #[cfg(feature = "host")]
    #[tokio::test]
    async fn host_rejects_collaboration_without_negotiation() {
        let host_config = config();
        let host = Node::start(host_config.clone(), Arc::new(Allow)).await.unwrap();
        let client = Endpoint::builder(iroh::endpoint::presets::N0)
            .clear_address_lookup()
            .relay_mode(iroh::RelayMode::Disabled)
            .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap()
            .bind().await.unwrap();
        let conn = dial(&client, address(&host.endpoint)).await.unwrap();
        let (mut control_send, mut control_recv) = conn.open_bi().await.unwrap();
        write_msg(&mut control_send, &Msg::Hello {
            v: PROTO_VERSION, name: "legacy".into(), platform: "test".into(),
            password: Some(host.host.password()), version: None, os: None,
            capabilities: vec![], share: None,
        }).await.unwrap();
        let Msg::Welcome { capabilities, .. } = read_msg(&mut control_recv).await.unwrap() else {
            panic!("expected welcome");
        };
        assert!(capabilities.is_empty());
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        write_msg(&mut send, &Msg::CollabRequest {
            request: Request::new(None, Action::ProjectsList),
        }).await.unwrap();
        assert!(matches!(
            read_msg(&mut recv).await.unwrap(),
            Msg::Error { message } if message.contains("unsupported_capability")
        ));
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        write_msg(&mut send, &Msg::Exec {
            command: "exit 0".into(), cwd: None, timeout_secs: Some(5),
        }).await.unwrap();
        assert!(matches!(
            timeout(Duration::from_secs(10), read_msg(&mut recv)).await.unwrap().unwrap(),
            Msg::ExecExit { code: Some(0), timed_out: false, .. }
        ));
        client.close().await;
        host.shutdown().await;
        let _ = std::fs::remove_dir_all(host_config.data_dir);
    }

    #[tokio::test]
    async fn storage_initialization_failure_is_returned() {
        let config = config();
        std::fs::create_dir_all(config.data_dir.join("collaboration.sqlite")).unwrap();
        let result = Node::start(config.clone(), Arc::new(Allow)).await;
        let error = match result {
            Err(error) => error,
            Ok(node) => {
                node.shutdown().await;
                panic!("invalid database path must prevent startup");
            }
        };
        assert!(format!("{error:#}").contains("打开协作存储失败"));
        let _ = std::fs::remove_dir_all(config.data_dir);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn hello_advertises_all_host_capabilities() {
        let caps = client_hello_capabilities();
        let unique: HashSet<&str> = caps.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), caps.len(), "Hello 能力清单不能有重复项: {caps:?}");
        for &cap in HOST_CAPABILITIES {
            assert!(unique.contains(cap), "Hello 遗漏桌面能力 {cap}");
        }
        for cap in [
            WEB_WINDOW_V1,
            WEB_IDE_V1,
            CLIPBOARD_SYNC_V1,
            crate::screen::SCREEN_V1,
            crate::screen::SCREENSHOT_V1,
        ] {
            assert!(unique.contains(cap), "Hello 遗漏必需能力 {cap}");
        }
    }

    #[cfg(feature = "host")]
    #[tokio::test]
    async fn web_window_negotiates_and_round_trips_over_network() {
        use super::collaboration_tests::{Allow, address, config};
        use crate::node::Node;

        let host_config = config();
        let guest_config = config();
        let host = Node::start(host_config.clone(), Arc::new(Allow)).await.unwrap();
        let guest = Node::start(guest_config.clone(), Arc::new(Allow)).await.unwrap();

        let remote = guest
            .connect_addr(address(&host.endpoint), Some(host.host.password()))
            .await
            .unwrap();
        assert!(remote.supports_web_window(), "握手后应支持 web_window_v1");
        assert!(remote.supports_web_ide(), "握手后应支持 web_ide_v1");

        let st_before = remote.web_window_status().await.unwrap();
        assert!(!st_before.server_running);

        let ready = remote
            .web_window_start(WebWindowStartRequest {
                initial_url: Some("chatgpt.com".into()),
                cdp_port: Some(65499),
            })
            .await
            .unwrap();
        assert!(ready.port > 0);

        let st_running = remote.web_window_status().await.unwrap();
        assert!(st_running.server_running);
        assert_eq!(st_running.server_port, Some(ready.port));

        remote.web_window_stop().await.unwrap();

        let st_after = remote.web_window_status().await.unwrap();
        assert!(!st_after.server_running);
        assert!(st_after.server_port.is_none());

        guest.shutdown().await;
        host.shutdown().await;
        let _ = std::fs::remove_dir_all(guest_config.data_dir);
        let _ = std::fs::remove_dir_all(host_config.data_dir);
    }
}
