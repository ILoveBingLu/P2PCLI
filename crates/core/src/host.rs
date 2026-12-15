//! 被连方：校验配对密码（对了直接进；没带密码的连过设备弹窗等主人点同意），然后按需开终端。

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use iroh::EndpointId;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::PROTO_VERSION;
use crate::collaboration::{Store, model::{AgentSession, Reply, Request}};
use crate::files::Files;
use crate::identity::DeviceInfo;
use crate::proto::{COLLABORATION_V1, Msg, RejectCode, TerminalSession, read_frame, read_json, read_msg, write_json, write_msg};
#[cfg(feature = "host")]
use crate::proto::{CLIPBOARD_SYNC_V1, Frame, HOST_CAPABILITIES, write_data};
#[cfg(feature = "host")]
use crate::pty::{serve_session, serve_terminal};
use crate::sessions::SessionManager;
use crate::presence::{PresenceReq, PresenceResp};
use crate::screen::{SCREEN_V1, SCREENSHOT_V1, ScreenBackend, ScreenViewerSummary};
use crate::store::{TrustStore, write_private};

/// 本机能回应对面的哪些能力。手机端（关掉 host）不开终端、不让对面碰本机的文件和程序，只剩 AI 协作消息
fn serves(capability: &str) -> bool {
    #[cfg(feature = "host")]
    return HOST_CAPABILITIES.contains(&capability);
    #[cfg(not(feature = "host"))]
    return capability == COLLABORATION_V1;
}

#[cfg(feature = "host")]
fn is_clip_sync_capability(capability: &str) -> bool {
    capability == CLIPBOARD_SYNC_V1
}

#[cfg(not(feature = "host"))]
fn is_clip_sync_capability(_capability: &str) -> bool {
    false
}

/// 远程编辑传文件内容时每帧的大小，低于单帧上限
#[cfg(feature = "host")]
const EDIT_CHUNK: usize = 256 * 1024;

/// 弹窗最多等多久
pub const APPROVE_TIMEOUT: Duration = Duration::from_secs(60);
/// 同一台设备连续错几次锁住
const MAX_FAILS_PER_PEER: u32 = 5;
const PEER_LOCK: Duration = Duration::from_secs(10 * 60);
/// 所有设备加起来一段时间内错太多次，整体暂停密码校验（防换钥匙爆破）
const GLOBAL_WINDOW: Duration = Duration::from_secs(10 * 60);
const GLOBAL_MAX_FAILS: usize = 30;
/// 配对密码字符：去掉 0 o 1 l i 这些容易看错的
const PASSWORD_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
const PASSWORD_LEN: usize = 6;
/// 本机连过的设备反过来连本机，被拒绝或没人点之后，这么久内不再弹窗，免得被反复打扰
const REVERSE_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize)]
pub struct IncomingRequest {
    pub id: u64,
    pub remote: String,
    pub name: String,
    pub platform: String,
    /// 本机连过的设备反过来要连本机：没要配对密码，只靠主人点同意，弹窗要说清楚
    pub known: bool,
}

/// 没配对过的设备要发文件过来，问主人收不收
#[derive(Debug, Clone, Serialize)]
pub struct FileRequest {
    pub id: u64,
    pub remote: String,
    pub name: String,
    pub platform: String,
    pub files: usize,
    pub total: u64,
    /// 前几项的名字（文件或文件夹）
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// trust 为真时记成受信设备，以后免密码免弹窗
    Allow { trust: bool },
    Deny,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostEvent {
    /// 弹窗还开着，但对面走了或超时了，界面要关掉弹窗
    RequestCancelled { id: u64 },
    Connected {
        session: u64,
        remote: String,
        name: String,
        platform: String,
        trusted: bool,
    },
    Disconnected { session: u64 },
    TerminalOpened { session: u64 },
    TerminalClosed { session: u64 },
    /// 有人开始看本机画面
    ScreenStarted { viewer: ScreenViewerSummary },
    /// 有设备截了一张本机屏幕（一般是它那边的 AI）
    ScreenshotTaken { name: String },
    ScreenStopped { id: u64 },
    /// 收到一批文件，已经放好
    FilesReceived {
        from: String,
        from_name: String,
        files: usize,
        total: u64,
        dir: String,
        paths: Vec<String>,
    },
    /// 收到来自配对／受信锚点机／主控机的版本更新提示（AME-2010）
    VersionUpdateNotified {
        notice: crate::version_sync::ReceivedVersionNotice,
    },
    /// 收到来自配对／受信锚点机／主控机的官方源自动更新指令（AME-2015）
    RemoteUpdateRequested {
        notice: crate::version_sync::ReceivedVersionNotice,
    },
    /// 外置加密同步状态发生变化（例如收到 P2P 2FA SAS 入网申请或同步增量，AME-2015）
    ExternalSyncChanged {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sas_code: Option<String>,
    },
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// 有设备要看本机画面
#[derive(Debug, Clone, Serialize)]
pub struct ScreenRequest {
    pub id: u64,
    pub remote: String,
    pub name: String,
    pub platform: String,
    /// 受信设备：界面可以按设置直接放行
    pub trusted: bool,
    /// 这次是输对配对密码连进来的：和受信设备一样不用再问，但隐私屏按非受信设备的设置
    pub by_password: bool,
    /// 对方想操作，不只是看
    pub control: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenDecision {
    pub allow: bool,
    /// 允许操作键盘鼠标
    pub control: bool,
    /// 允许对方开隐私屏（本机屏幕盖住、本机键鼠拦住）。只在能操作时有用
    pub privacy: bool,
}

/// 有设备通过 P2P 控制口推送好友中继名片，问主人要不要采用
#[derive(Debug, Clone, Serialize)]
pub struct RelayOfferRequest {
    pub id: u64,
    pub remote: String,
    pub name: String,
    pub platform: String,
    pub offer: crate::relay::RelayOfferCard,
}

/// 有对称 NAT 好友请求通过本机做应用层免开埠加密跳板
#[derive(Debug, Clone, Serialize)]
pub struct HopRequest {
    pub id: u64,
    pub requester: String,
    pub requester_name: String,
    pub requester_platform: String,
    pub target: String,
    pub target_name: String,
}

/// 界面层实现：弹窗问主人、显示谁连着本机
/// 本机桌面壁纸的小图：标记（壁纸换了才变）和 JPEG
#[derive(Debug, Clone)]
pub struct WallpaperImage {
    pub tag: String,
    pub jpeg: Vec<u8>,
}

pub trait HostDelegate: Send + Sync + 'static {
    fn approve(&self, req: IncomingRequest) -> BoxFuture<Decision>;
    fn event(&self, ev: HostEvent);
    /// 没配对过的设备发文件来，问主人收不收；没有界面的默认不收
    fn approve_files(&self, _req: FileRequest) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
    /// 本机壁纸的小图，配对过的设备在首页卡片上显示。会读文件、缩图，在阻塞线程上调。
    /// fresh：对方手动刷新了，别用上次缩好的，重新读一遍。没有界面的、主人关掉了分享的，就是没有
    fn wallpaper(&self, _fresh: bool) -> Option<WallpaperImage> {
        None
    }
    /// 有设备要看本机画面，问主人（或按设置直接决定）；没有界面的默认不给看
    fn approve_screen(&self, _req: ScreenRequest) -> BoxFuture<ScreenDecision> {
        Box::pin(async { ScreenDecision::default() })
    }
    /// 好友推来一张共享中继名片，问主人是否一键采纳入池
    fn approve_relay_offer(&self, _req: RelayOfferRequest) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
    /// 好友请求本机作为双方加密跳板，问主人点击一次确认授权
    fn approve_hop(&self, _req: HopRequest) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
    /// 加密跳板不用问就放行：主人开着“让好友借用我的网络”、两边又都是信任设备时（Host 会核对两边都受信）
    fn auto_allow_hop(&self) -> bool {
        false
    }
    /// 受信任的设备自动借出了一张中继名片：按主人的设置直接采用，不弹窗
    fn auto_adopt_relay_offer(&self, _req: RelayOfferRequest) -> BoxFuture<crate::presence::OfferReply> {
        Box::pin(async {
            crate::presence::OfferReply { accepted: false, message: Some("这台设备不能自动采用中继".into()), expires_at: None }
        })
    }
    /// 借给本机中继的设备说不再借了：把从它那借来的这个中继拿掉
    fn withdraw_relay(&self, _remote: String, _url: String) -> BoxFuture<()> {
        Box::pin(async {})
    }
    /// 隐私屏盖上时本机屏幕上显示什么（主人在设置里选的）。viewer 是在看的那台设备的名字
    fn privacy_style(&self, viewer: &str) -> crate::screen::PrivacyStyle {
        crate::screen::PrivacyStyle::new(viewer)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session: u64,
    pub remote: String,
    pub name: String,
    pub platform: String,
    pub terminals: u32,
    pub since: u64,
}

struct SessionEntry {
    conn: Connection,
    summary: SessionSummary,
    /// 借网：这条连接借来的代理（对方电脑上的端口和环境变量），之后新开的终端、远程执行都带上
    #[cfg_attr(not(feature = "host"), allow(dead_code))]
    proxy: Option<(u16, Vec<(String, String)>)>,
    /// 这条连接是输对配对密码进来的：看画面也不再问主人
    #[cfg_attr(not(feature = "host"), allow(dead_code))]
    by_password: bool,
}

#[derive(Default)]
struct Limiter {
    peers: HashMap<EndpointId, (u32, Option<Instant>)>,
    global: VecDeque<Instant>,
}

impl Limiter {
    fn locked(&mut self, id: &EndpointId) -> bool {
        let now = Instant::now();
        while self
            .global
            .front()
            .is_some_and(|t| now.duration_since(*t) > GLOBAL_WINDOW)
        {
            self.global.pop_front();
        }
        if self.global.len() >= GLOBAL_MAX_FAILS {
            return true;
        }
        match self.peers.get(id) {
            Some((_, Some(until))) if *until > now => true,
            Some((_, Some(_))) => {
                self.peers.remove(id);
                false
            }
            _ => false,
        }
    }

    fn fail(&mut self, id: &EndpointId) {
        let now = Instant::now();
        self.global.push_back(now);
        let e = self.peers.entry(*id).or_insert((0, None));
        e.0 += 1;
        if e.0 >= MAX_FAILS_PER_PEER {
            e.1 = Some(now + PEER_LOCK);
        }
    }

    fn success(&mut self, id: &EndpointId) {
        self.peers.remove(id);
    }
}

pub fn generate_password() -> String {
    (0..PASSWORD_LEN)
        .map(|_| PASSWORD_ALPHABET[rand::random_range(0..PASSWORD_ALPHABET.len())] as char)
        .collect()
}

/// 定长比较，不因提前退出泄露猜对了几位
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 对面报的名字要显示在弹窗里，去掉控制字符并限长
pub(crate) fn clean_name(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).take(48).collect();
    if s.trim().is_empty() {
        "未命名设备".into()
    } else {
        s
    }
}

pub struct Host {
    me: RwLock<DeviceInfo>,
    pub terminals: SessionManager,
    pub collaboration: Arc<Store>,
    password: RwLock<String>,
    /// 固定了的配对密码存在这里，重启也不变；没固定就不存，每次启动换新的
    password_file: PathBuf,
    password_fixed: AtomicBool,
    pub trust: Arc<TrustStore>,
    /// 同意过一次的设备：能在后台探测延迟、看自己的会话列表，开终端照常要密码和同意
    pub paired: Arc<TrustStore>,
    /// 本机成功连过的设备（不管走设备码、局域网还是别的路）。它们反过来要连本机时不要求配对密码，
    /// 只要主人点同意：本机既然主动连过它，就认得这台设备
    pub connected: Arc<TrustStore>,
    reverse_cooldown: Mutex<HashMap<EndpointId, Instant>>,
    limiter: Mutex<Limiter>,
    sessions: Mutex<HashMap<u64, SessionEntry>>,
    next_id: AtomicU64,
    delegate: Arc<dyn HostDelegate>,
    /// 传文件那一头，Files 建好以后挂上来：对面推文件到指定目录、拉文件时要用
    files: OnceLock<Weak<Files>>,
    /// 当前激活的节点，用于协作终端桥接反向联系协调设备
    node: RwLock<Weak<crate::node::Node>>,
    /// 抓屏、编码、注入键鼠的平台实现；桌面端在支持的系统上挂上来，没挂就不提供远程画面
    screen_backend: RwLock<Option<Arc<dyn ScreenBackend>>>,
    /// 自建/授权中继放行远程画面策略（按节点池实时更新）
    relay_policy: Arc<RwLock<crate::relay::ScreenRelayPolicy>>,
    /// 正在看本机画面的：编号 → (摘要, 叫它停下)
    screens: Mutex<HashMap<u64, (ScreenViewerSummary, Arc<tokio::sync::Notify>)>>,
    /// 所有远控退出且超时未重连后自动锁屏配置与状态机
    #[cfg_attr(not(feature = "host"), allow(dead_code))]
    disconnect_lock: Arc<Mutex<crate::screen::DisconnectLockState>>,
    #[cfg(feature = "host")]
    disconnect_lock_task: Arc<Mutex<Option<tokio::task::AbortHandle>>>,
    /// 给连过来的设备的 SSH 服务（用户态 sshd）
    #[cfg(feature = "host")]
    sshd: crate::ssh_host::UserSshd,
    /// 受控端网页版 IDE 托管（code serve-web 与热切换代理垫片）
    #[cfg(feature = "host")]
    pub web_ide: crate::web_ide::WebIdeManager,
    /// 受控端远程网页窗口托管（CDP 单标签页串流）
    #[cfg(feature = "host")]
    pub web_window: crate::web_window::WebWindowManager,
    /// 好友本机共享中继引擎（严格白名单 + 防 PCDN 限速与配额熔断）
    #[cfg(feature = "host")]
    pub friend_relay: Arc<crate::friend_relay::FriendRelayManager>,
    /// 外挂式可选子模块宿主（默认全部关闭，未启用零执行）
    pub modules: Arc<crate::modules::ModuleHost>,
    /// 跨机 Agent 配额总览服务（仅在 `ModuleId::AgentQuota` 启用后工作）
    pub agent_quota: Arc<crate::agent_quota::AgentQuotaService>,
    /// 机群版本一致性与更新通知管理器（AME-2010）
    pub version_sync: Arc<crate::version_sync::VersionSyncManager>,
}

impl Host {
    /// 本机记过的设备：受信的、同意过的、本机连过的都算。用来给别的设备开在本机上的会话标上设备名
    pub fn known_device(&self, endpoint_id: &str) -> Option<crate::store::TrustedDevice> {
        [&self.trust, &self.paired, &self.connected].into_iter().find_map(|store| store.get(endpoint_id))
    }

    pub fn new(me: DeviceInfo, data_dir: &Path, local_key: &str, session_program: Option<PathBuf>, delegate: Arc<dyn HostDelegate>, collaboration: Arc<Store>) -> Self {
        let password_file = data_dir.join("pairing_password.txt");
        let fixed = std::fs::read_to_string(&password_file)
            .ok()
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty());
        let trust = Arc::new(TrustStore::open(data_dir));
        let paired = Arc::new(TrustStore::open_file(data_dir, "paired.json"));
        let connected = Arc::new(TrustStore::open_file(data_dir, "connected.json"));
        let modules = Arc::new(crate::modules::ModuleHost::open(data_dir));
        let agent_quota = crate::agent_quota::AgentQuotaService::new(data_dir, local_key, me.clone());
        modules.register_hook(crate::modules::ModuleId::AgentQuota, agent_quota.clone());
        let default_mode = if cfg!(feature = "host") { "host" } else { "mobile" };
        let version_sync = Arc::new(crate::version_sync::VersionSyncManager::open(
            data_dir,
            me.version.clone(),
            &me.platform,
            default_mode,
            false,
        ));
        #[cfg(feature = "host")]
        let friend_relay = {
            let local_ep: EndpointId = local_key
                .parse()
                .unwrap_or_else(|_| iroh::SecretKey::from_bytes(&[0u8; 32]).public());
            crate::friend_relay::FriendRelayManager::new(
                data_dir,
                local_ep,
                trust.clone(),
                paired.clone(),
                crate::friend_relay::FriendRelayConfig::default(),
            )
        };
        Self {
            me: RwLock::new(me),
            terminals: SessionManager::new(local_key, session_program),
            collaboration,
            password_fixed: AtomicBool::new(fixed.is_some()),
            password: RwLock::new(fixed.unwrap_or_else(generate_password)),
            password_file,
            trust,
            paired,
            connected,
            reverse_cooldown: Mutex::new(HashMap::new()),
            limiter: Mutex::new(Limiter::default()),
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            delegate,
            files: OnceLock::new(),
            node: RwLock::new(Weak::new()),
            screen_backend: RwLock::new(None),
            relay_policy: Arc::new(RwLock::new(crate::relay::ScreenRelayPolicy::default())),
            screens: Mutex::new(HashMap::new()),
            disconnect_lock: Arc::new(Mutex::new(crate::screen::DisconnectLockState::default())),
            #[cfg(feature = "host")]
            disconnect_lock_task: Arc::new(Mutex::new(None)),
            #[cfg(feature = "host")]
            sshd: crate::ssh_host::UserSshd::new(data_dir),
            #[cfg(feature = "host")]
            web_ide: crate::web_ide::WebIdeManager::new(data_dir),
            #[cfg(feature = "host")]
            web_window: crate::web_window::WebWindowManager::new(data_dir),
            #[cfg(feature = "host")]
            friend_relay,
            modules,
            agent_quota,
            version_sync,
        }
    }

    pub fn set_runtime_identity(
        &self,
        version: Option<String>,
        platform: &str,
        mode: &str,
        portable: bool,
    ) {
        self.version_sync
            .set_runtime_identity(version, platform, mode, portable);
    }

    /// 挂上远程画面的平台实现
    pub fn set_screen_backend(&self, backend: Arc<dyn ScreenBackend>) {
        *self.screen_backend.write().unwrap() = Some(backend);
    }

    pub fn disconnect_lock(&self) -> crate::screen::DisconnectLockConfig {
        self.disconnect_lock.lock().unwrap().config()
    }

    pub fn set_disconnect_lock(&self, config: crate::screen::DisconnectLockConfig) {
        let cancelled = self.disconnect_lock.lock().unwrap().set_config(config);
        #[cfg(feature = "host")]
        if cancelled
            && let Some(task) = self.disconnect_lock_task.lock().unwrap().take()
        {
            task.abort();
        }
        #[cfg(not(feature = "host"))]
        let _ = cancelled;
    }

    /// 更新当前节点池对应的远程画面放行策略
    pub fn set_relay_policy(&self, policy: crate::relay::ScreenRelayPolicy) {
        *self.relay_policy.write().unwrap() = policy;
    }

    pub fn relay_policy_handle(&self) -> Arc<RwLock<crate::relay::ScreenRelayPolicy>> {
        self.relay_policy.clone()
    }

    /// 挂上当前激活的节点（换配置后会更新为新节点）
    pub fn set_node(&self, node: Weak<crate::node::Node>) {
        *self.node.write().unwrap() = node;
    }

    pub(crate) fn node(&self) -> Option<Arc<crate::node::Node>> {
        self.node.read().unwrap().upgrade()
    }

    pub async fn bind_collab_terminal(
        &self,
        owner: String,
        coordinator: Option<String>,
        project_id: String,
        terminal_id: String,
        name: String,
        agent_kind: String,
    ) -> Result<AgentSession> {
        #[cfg(feature = "host")]
        {
            let node = self.node.read().unwrap().upgrade().ok_or_else(|| anyhow::anyhow!("节点尚未激活"))?;
            crate::collaboration::bridge::bind_terminal(&node, owner, coordinator, project_id, terminal_id, name, agent_kind).await
        }
        #[cfg(not(feature = "host"))]
        {
            let _ = (owner, coordinator, project_id, terminal_id, name, agent_kind);
            bail!("unsupported_capability: 当前设备不支持绑定终端")
        }
    }

    pub async fn wake_collab_terminal(&self, owner: &str, project_id: &str, terminal_id: &str) -> Result<()> {
        #[cfg(feature = "host")]
        {
            let node = self.node.read().unwrap().upgrade().ok_or_else(|| anyhow::anyhow!("节点尚未激活"))?;
            crate::collaboration::bridge::wake_terminal(&node, owner, project_id, terminal_id).await
        }
        #[cfg(not(feature = "host"))]
        {
            let _ = (owner, project_id, terminal_id);
            Ok(())
        }
    }

    pub fn screen_backend(&self) -> Option<Arc<dyn ScreenBackend>> {
        self.screen_backend.read().unwrap().clone()
    }

    /// 正在看本机画面的设备
    pub fn screen_viewers(&self) -> Vec<ScreenViewerSummary> {
        let mut v: Vec<_> = self.screens.lock().unwrap().values().map(|(s, _)| s.clone()).collect();
        v.sort_by_key(|s| s.id);
        v
    }

    /// 主人点了停止共享画面；id 为空就全停
    pub fn stop_screen(&self, id: Option<u64>) {
        for (sid, (_, stop)) in self.screens.lock().unwrap().iter() {
            if id.is_none_or(|id| id == *sid) {
                stop.notify_one();
            }
        }
    }

    /// 当前活跃的远程画面观看会话数
    pub fn active_screen_count(&self) -> usize {
        self.screens.lock().unwrap().len()
    }

    /// 同步停止所有活跃远程画面并安全清理底层抓屏与临时虚拟屏（进程退出、重启或信号终止前调用）
    pub fn shutdown_screen_sync(&self) -> crate::screen::ScreenShutdownReport {
        let sessions = self.active_screen_count();
        if sessions > 0 {
            self.stop_screen(None);
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline && !self.screens.lock().unwrap().is_empty() {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        self.screen_backend().map(|b| b.shutdown()).unwrap_or_default()
    }

    pub(crate) async fn collaborate(&self, actor: String, request: Request) -> Result<Reply> {
        let store = self.collaboration.clone();
        tokio::task::spawn_blocking(move || store.process(&actor, &request))
            .await
            .map_err(|e| anyhow::anyhow!("协作存储任务失败：{e}"))
    }

    /// 传文件那一头挂上来，只挂一次
    pub(crate) fn attach_files(&self, files: &Arc<Files>) {
        let _ = self.files.set(Arc::downgrade(files));
    }

    fn files(&self) -> Result<Arc<Files>> {
        self.files.get().and_then(Weak::upgrade).ok_or_else(|| anyhow::anyhow!("文件传输还没准备好"))
    }

    pub fn set_info(&self, me: DeviceInfo) {
        self.agent_quota.set_device_info(me.clone());
        *self.me.write().unwrap() = me;
    }

    pub fn password(&self) -> String {
        self.password.read().unwrap().clone()
    }

    pub fn regenerate_password(&self) -> String {
        let p = generate_password();
        *self.password.write().unwrap() = p.clone();
        if self.password_fixed()
            && let Err(e) = write_private(&self.password_file, p.as_bytes())
        {
            warn!("保存固定的配对密码失败：{e:#}");
        }
        p
    }

    pub fn password_fixed(&self) -> bool {
        self.password_fixed.load(Ordering::Relaxed)
    }

    /// 固定配对密码：存进数据目录，重启也不变；取消固定就删掉，下次启动换新的
    pub fn set_password_fixed(&self, fixed: bool) -> Result<()> {
        if fixed {
            write_private(&self.password_file, self.password().as_bytes())?;
        } else if let Err(e) = std::fs::remove_file(&self.password_file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
        self.password_fixed.store(fixed, Ordering::Relaxed);
        Ok(())
    }

    pub fn set_password(&self, p: &str) {
        *self.password.write().unwrap() = p.trim().to_lowercase();
    }

    /// 手动设置本机配对密码（校验格式；若当前已固定密码则同步写入持久化文件）
    pub fn update_password(&self, p: &str) -> Result<String> {
        let normalized = p.trim().to_ascii_lowercase();
        if !(4..=32).contains(&normalized.len())
            || !normalized
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            || normalized.chars().all(|c| matches!(c, '.' | '_' | '-'))
        {
            bail!("配对密码需为 4-32 位字母或数字（可含 . _ -）");
        }
        *self.password.write().unwrap() = normalized.clone();
        if self.password_fixed() {
            write_private(&self.password_file, normalized.as_bytes())?;
        }
        Ok(normalized)
    }

    pub fn sessions(&self) -> Vec<SessionSummary> {
        let mut v: Vec<_> = self
            .sessions
            .lock()
            .unwrap()
            .values()
            .map(|e| e.summary.clone())
            .collect();
        v.sort_by_key(|s| s.session);
        v
    }

    /// 主人点断开
    pub fn kick(&self, session: u64) -> bool {
        match self.sessions.lock().unwrap().get(&session) {
            Some(e) => {
                e.conn.close(1u32.into(), "对方断开了连接".as_bytes());
                true
            }
            None => false,
        }
    }

    pub fn kick_all(&self) {
        for e in self.sessions.lock().unwrap().values() {
            e.conn.close(1u32.into(), "对方断开了连接".as_bytes());
        }
    }

    fn next(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// 这条连接借来的代理的环境变量（没借就是空）
    #[cfg(feature = "host")]
    fn proxy_env(&self, session: u64) -> Vec<(String, String)> {
        self.sessions.lock().unwrap().get(&session).and_then(|e| e.proxy.as_ref()).map(|(_, env)| env.clone()).unwrap_or_default()
    }

    #[cfg(feature = "host")]
    fn set_proxy(&self, session: u64, proxy: Option<(u16, Vec<(String, String)>)>) {
        if let Some(e) = self.sessions.lock().unwrap().get_mut(&session) {
            e.proxy = proxy;
        }
    }

    /// 借网停了：还是这个端口的话清掉
    #[cfg(feature = "host")]
    fn clear_proxy(&self, session: u64, port: u16) {
        if let Some(e) = self.sessions.lock().unwrap().get_mut(&session)
            && e.proxy.as_ref().is_some_and(|(p, _)| *p == port)
        {
            e.proxy = None;
        }
    }

    /// 弹窗问主人收不收这批文件；没人点、对方走了都算不收
    pub async fn ask_files(&self, mut req: FileRequest, conn: &Connection) -> bool {
        req.id = self.next();
        let id = req.id;
        tokio::select! {
            ok = self.delegate.approve_files(req) => ok,
            _ = tokio::time::sleep(APPROVE_TIMEOUT) => {
                self.delegate.event(HostEvent::RequestCancelled { id });
                false
            }
            _ = conn.closed() => {
                self.delegate.event(HostEvent::RequestCancelled { id });
                false
            }
        }
    }

    /// 弹窗问主人是否同意做一次 Peer-Assisted 加密跳板
    /// 从本机这边连一次名片里的中继（含口令验证），回给请求测试的那台设备
    async fn check_relay_offer(&self, offer: crate::relay::RelayOfferCard) -> PresenceResp {
        let fail = |error: String| PresenceResp::RelayCheck { ok: false, rtt_ms: None, error: Some(error) };
        let entry = match offer.to_entry() {
            Ok(entry) => entry,
            Err(e) => return fail(format!("{e:#}")),
        };
        let Some(node) = self.node.read().unwrap().upgrade() else {
            return fail("这边的网络还没准备好".into());
        };
        let pool = crate::relay::RelayPoolConfig { include_official: false, entries: vec![entry], ..Default::default() };
        match node.probe_relays(Some(&pool)).await.into_iter().next() {
            Some(r) if r.online && r.auth_ok != Some(false) => PresenceResp::RelayCheck { ok: true, rtt_ms: r.rtt_ms, error: None },
            Some(r) => fail(r.error.unwrap_or_else(|| "连不上".into())),
            None => fail("没测成".into()),
        }
    }

    pub async fn ask_hop(&self, mut req: HopRequest, conn: &Connection) -> bool {
        req.id = self.next();
        let id = req.id;
        let both_trusted = req.requester.parse::<EndpointId>().is_ok_and(|a| self.trust.contains(&a))
            && req.target.parse::<EndpointId>().is_ok_and(|b| self.trust.contains(&b));
        if both_trusted && self.delegate.auto_allow_hop() {
            info!(requester = %req.requester_name, target = %req.target_name, "两边都是受信任的设备、开着借用网络：跳板直接放行");
            return true;
        }
        tokio::select! {
            ok = self.delegate.approve_hop(req) => ok,
            _ = tokio::time::sleep(APPROVE_TIMEOUT) => {
                self.delegate.event(HostEvent::RequestCancelled { id });
                false
            }
            _ = conn.closed() => {
                self.delegate.event(HostEvent::RequestCancelled { id });
                false
            }
        }
    }

    /// 连接过的设备叫什么（受信任、配对过、本机连过的记录里找）
    pub fn known_device_name(&self, endpoint_id: &str) -> String {
        [&self.trust, &self.paired, &self.connected]
            .into_iter()
            .find_map(|store| store.get(endpoint_id))
            .map(|d| d.name)
            .unwrap_or_default()
    }

    /// 连接过的设备（受信任、配对过、本机连过的）的公钥
    pub fn known_device_ids(&self) -> Vec<EndpointId> {
        let mut ids: Vec<EndpointId> = Vec::new();
        for store in [&self.trust, &self.paired, &self.connected] {
            for (id, _) in store.list() {
                if let Ok(id) = id.parse::<EndpointId>()
                    && !ids.contains(&id)
                {
                    ids.push(id);
                }
            }
        }
        ids
    }

    pub fn is_hop_peer_trusted(&self, ep: &EndpointId) -> bool {
        self.trust.contains(ep) || self.paired.contains(ep) || self.connected.contains(ep)
    }

    /// 校验发送方是否为本机已受信或已配对设备，且未被同步安全名单撤销。
    pub fn is_authorized_peer_or_trusted(&self, ep: &EndpointId, owner: &str) -> bool {
        (self.trust.contains(ep) || self.paired.contains(ep))
            && !self
                .node()
                .is_some_and(|n| n.external_sync.is_peer_revoked(owner))
    }

    pub fn notify(&self, ev: HostEvent) {
        self.delegate.event(ev);
    }

    /// 这台连过的设备刚被拒绝过，还在冷却里
    fn cooling_down(&self, remote: &EndpointId) -> bool {
        let mut map = self.reverse_cooldown.lock().unwrap();
        map.retain(|_, until| *until > Instant::now());
        map.contains_key(remote)
    }

    fn start_cooldown(&self, remote: &EndpointId) {
        self.reverse_cooldown.lock().unwrap().insert(*remote, Instant::now() + REVERSE_COOLDOWN);
    }

    fn check_password(&self, remote: &EndpointId, given: Option<&str>) -> Option<RejectCode> {
        let mut lim = self.limiter.lock().unwrap();
        if lim.locked(remote) {
            return Some(RejectCode::Locked);
        }
        let given = match given.map(|g| g.trim().to_lowercase()) {
            Some(g) if !g.is_empty() => g,
            _ => return Some(RejectCode::NeedPassword),
        };
        if same(&given, &self.password.read().unwrap()) {
            lim.success(remote);
            None
        } else {
            lim.fail(remote);
            Some(RejectCode::BadPassword)
        }
    }

    /// 回答在线探测：不弹窗、不开终端。配对过的设备能拿到自己的会话列表（只有编号、状态和里面 AI 的种类、状态，不带目录和程序），
    /// 没配对过的只回一句“没配对”，对方从这次握手里也就知道在线和延迟
    pub async fn handle_presence(self: Arc<Self>, conn: Connection) {
        let remote = conn.remote_id();
        let owner = remote.to_string();
        // 每个请求一条流，分开处理：读会话列表慢一点也不耽误 ping
        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
            let host = self.clone();
            let owner = owner.clone();
            tokio::spawn(async move {
                let Ok(Ok(req)) = timeout(Duration::from_secs(10), read_json::<_, PresenceReq>(&mut recv)).await else {
                    return;
                };
                let resp = match req {
                    PresenceReq::Ping => PresenceResp::Pong,
                    PresenceReq::Sessions if host.trust.contains(&remote) || host.paired.contains(&remote) => {
                        match host.terminals.list(&owner).await {
                            Ok(list) => PresenceResp::Sessions {
                                sessions: list.into_iter().map(|s| TerminalSession { details: None, ..s }).collect(),
                            },
                            Err(e) => {
                                debug!("探测时读会话列表失败：{e:#}");
                                PresenceResp::Sessions { sessions: Vec::new() }
                            }
                        }
                    }
                    PresenceReq::Sessions => PresenceResp::NotPaired,
                    // 壁纸和会话列表一样，只给配对过、受信任的设备
                    PresenceReq::Wallpaper { have, fresh } if host.trust.contains(&remote) || host.paired.contains(&remote) => {
                        let delegate = host.delegate.clone();
                        match tokio::task::spawn_blocking(move || delegate.wallpaper(fresh)).await.ok().flatten() {
                            Some(w) if have.as_deref() == Some(w.tag.as_str()) => PresenceResp::WallpaperSame,
                            Some(w) => {
                                use base64::Engine as _;
                                PresenceResp::Wallpaper { tag: w.tag, jpeg: base64::engine::general_purpose::STANDARD.encode(&w.jpeg) }
                            }
                            None => PresenceResp::NoWallpaper,
                        }
                    }
                    PresenceReq::Wallpaper { .. } => PresenceResp::NotPaired,
                    // 帮配对过的设备从这边测它的中继：只连名片里的地址，连多少次由它那边控制（隔一阵才测一轮）
                    PresenceReq::RelayCheck { offer } if host.trust.contains(&remote) || host.paired.contains(&remote) => {
                        host.check_relay_offer(offer).await
                    }
                    PresenceReq::RelayCheck { .. } => PresenceResp::NotPaired,
                    // 自动借出的中继只收受信任设备的：配对过但没受信的，回一句不收，主人想要可以让对方手动借
                    PresenceReq::RelayOffer { offer } if host.trust.contains(&remote) => {
                        let (name, platform) = host
                            .trust
                            .get(&owner)
                            .map(|d| (d.name, d.platform))
                            .unwrap_or_default();
                        let req = RelayOfferRequest { id: host.next(), remote: owner.clone(), name, platform, offer };
                        let reply = host.delegate.auto_adopt_relay_offer(req).await;
                        PresenceResp::RelayOfferResult { accepted: reply.accepted, message: reply.message, expires_at: reply.expires_at }
                    }
                    PresenceReq::RelayOffer { .. } if host.paired.contains(&remote) => PresenceResp::RelayOfferResult {
                        accepted: false,
                        message: Some("对方没把你设成受信任的设备，不会自动采用".into()),
                        expires_at: None,
                    },
                    PresenceReq::RelayOffer { .. } => PresenceResp::NotPaired,
                    PresenceReq::RelayWithdraw { url } if host.trust.contains(&remote) || host.paired.contains(&remote) => {
                        host.delegate.withdraw_relay(owner.clone(), url).await;
                        PresenceResp::Done
                    }
                    PresenceReq::RelayWithdraw { .. } => PresenceResp::NotPaired,
                    // 连接过的设备之间交换中继：收下对方的，回本机的
                    PresenceReq::RelayShare { cards } if host.is_hop_peer_trusted(&remote) => {
                        let node = host.node.read().unwrap().upgrade();
                        match node {
                            Some(node) => {
                                let name = host.known_device_name(&owner);
                                node.adopt_shared_relays(&owner, &name, cards).await;
                                PresenceResp::RelayShare { cards: node.my_relay_cards() }
                            }
                            None => PresenceResp::NotPaired,
                        }
                    }
                    PresenceReq::RelayShare { .. } => PresenceResp::NotPaired,
                    // 可选子模块探针：trust / paired / connected（我方曾连出过的节点）均可发起只读或内建鉴权探针；
                    // 非外置同步模块的已撤销设备直接回绝，外置同步保留内部明确拒绝原因，未启用则返回 available=false
                    PresenceReq::ModuleProbe { module_id, payload }
                        if host.is_hop_peer_trusted(&remote) =>
                    {
                        let Ok(id) = module_id.parse::<crate::modules::ModuleId>() else {
                            return;
                        };
                        if id != crate::modules::ModuleId::ExternalSync
                            && host
                                .node()
                                .is_some_and(|n| n.external_sync.is_peer_revoked(&owner))
                        {
                            PresenceResp::NotPaired
                        } else {
                            match host.modules.handle_probe(id, &owner, payload) {
                                Some(resp_payload) => PresenceResp::ModuleProbe {
                                    module_id,
                                    available: true,
                                    payload: resp_payload,
                                },
                                None => PresenceResp::ModuleProbe {
                                    module_id,
                                    available: false,
                                    payload: None,
                                },
                            }
                        }
                    }
                    PresenceReq::ModuleProbe { .. } => PresenceResp::NotPaired,
                    PresenceReq::RemoteQuotaControl { action }
                        if host.is_authorized_peer_or_trusted(&remote, &owner) =>
                    {
                        PresenceResp::RemoteQuotaControl {
                            result: host.handle_remote_quota_control(action).await,
                        }
                    }
                    PresenceReq::RemoteQuotaControl { .. } => PresenceResp::NotPaired,
                    PresenceReq::VersionInfo
                        if host.is_hop_peer_trusted(&remote) =>
                    {
                        let sync_role = host
                            .node()
                            .and_then(|n| n.external_sync.role_string_if_enabled());
                        PresenceResp::VersionInfo {
                            info: host.version_sync.local_info(sync_role),
                        }
                    }
                    PresenceReq::VersionInfo => PresenceResp::NotPaired,
                    PresenceReq::VersionUpdateNotice { notice }
                        if host.is_authorized_peer_or_trusted(&remote, &owner) =>
                    {
                        let known_name = host
                            .trust
                            .get(&owner)
                            .or_else(|| host.paired.get(&owner))
                            .map(|d| d.name);
                        let is_revoked = host
                            .node()
                            .is_some_and(|n| n.external_sync.is_peer_revoked(&owner));
                        let (ack, received) = host.version_sync.receive_notice(
                            &owner,
                            known_name.as_deref(),
                            notice,
                            is_revoked,
                        );
                        if let Some(received) = received {
                            if ack.status == crate::version_sync::VersionUpdateAckStatus::UpdateStarted {
                                host.delegate
                                    .event(HostEvent::RemoteUpdateRequested { notice: received });
                            } else {
                                host.delegate
                                    .event(HostEvent::VersionUpdateNotified { notice: received });
                            }
                        }
                        PresenceResp::VersionUpdateAck { ack }
                    }
                    PresenceReq::VersionUpdateNotice { .. } => {
                        PresenceResp::VersionUpdateAck {
                            ack: crate::version_sync::VersionUpdateAck::rejected_not_trusted(
                                &host.version_sync.local_info(None),
                                "仅接受本机已配对或受信设备的版本更新指令，且发送方未被撤销",
                            ),
                        }
                    }
                };
                if write_json(&mut send, &resp).await.is_ok() {
                    let _ = send.finish();
                }
            });
        }
    }

    async fn handle_remote_quota_control(
        &self,
        action: crate::agent_quota::RemoteQuotaControlAction,
    ) -> crate::agent_quota::RemoteQuotaControlResult {
        use crate::agent_quota::{
            RefreshOutcome, RefreshTrigger, RemoteQuotaControlAction, RemoteQuotaControlResult,
        };
        use crate::modules::ModuleId;

        let err_result = |module_enabled: bool, msg: String| RemoteQuotaControlResult {
            ok: false,
            module_enabled,
            config: None,
            snapshots: Vec::new(),
            refresh_outcome: RefreshOutcome::default(),
            error: Some(msg),
            claude_install: None,
        };

        let snapshot_result = |snapshots, config, refresh_outcome| RemoteQuotaControlResult {
            ok: true,
            module_enabled: true,
            config: Some(config),
            snapshots,
            refresh_outcome,
            error: None,
            claude_install: None,
        };

        match action {
            RemoteQuotaControlAction::EnableModule => {
                if let Err(e) =
                    self.modules
                        .set_module_enabled_with_ack(ModuleId::AgentQuota, true, Some(true))
                {
                    return err_result(
                        self.modules.is_enabled(ModuleId::AgentQuota),
                        format!("{e:#}"),
                    );
                }
                match self
                    .agent_quota
                    .local_snapshots(false, RefreshTrigger::CachedOnly, None)
                    .await
                {
                    Ok((snapshots, config, refresh_outcome)) => {
                        snapshot_result(snapshots, config, refresh_outcome)
                    }
                    Err(e) => err_result(true, format!("{e:#}")),
                }
            }
            RemoteQuotaControlAction::SetTier1Provider { provider, enabled } => {
                if !self.modules.is_enabled(ModuleId::AgentQuota) {
                    return err_result(
                        false,
                        "对方设备尚未启用「跨机 Agent 配额总览」可选子模块".into(),
                    );
                }
                if let Err(e) = self.agent_quota.set_provider_enabled(&provider, enabled) {
                    return err_result(true, format!("{e:#}"));
                }
                let trigger = if enabled {
                    RefreshTrigger::Manual
                } else {
                    RefreshTrigger::CachedOnly
                };
                match self.agent_quota.local_snapshots(enabled, trigger, None).await {
                    Ok((snapshots, config, refresh_outcome)) => {
                        snapshot_result(snapshots, config, refresh_outcome)
                    }
                    Err(e) => err_result(true, format!("{e:#}")),
                }
            }
            RemoteQuotaControlAction::RefreshManual { provider } => {
                if !self.modules.is_enabled(ModuleId::AgentQuota) {
                    return err_result(
                        false,
                        "对方设备尚未启用「跨机 Agent 配额总览」可选子模块".into(),
                    );
                }
                match self
                    .agent_quota
                    .local_snapshots(true, RefreshTrigger::Manual, provider.as_deref())
                    .await
                {
                    Ok((snapshots, config, refresh_outcome)) => {
                        snapshot_result(snapshots, config, refresh_outcome)
                    }
                    Err(e) => err_result(true, format!("{e:#}")),
                }
            }
            RemoteQuotaControlAction::ResetBreaker { provider } => {
                if !self.modules.is_enabled(ModuleId::AgentQuota) {
                    return err_result(
                        false,
                        "对方设备尚未启用「跨机 Agent 配额总览」可选子模块".into(),
                    );
                }
                if let Err(e) = self.agent_quota.reset_breaker(&provider) {
                    return err_result(true, format!("{e:#}"));
                }
                match self
                    .agent_quota
                    .local_snapshots(false, RefreshTrigger::CachedOnly, None)
                    .await
                {
                    Ok((snapshots, config, refresh_outcome)) => {
                        snapshot_result(snapshots, config, refresh_outcome)
                    }
                    Err(e) => err_result(true, format!("{e:#}")),
                }
            }
            RemoteQuotaControlAction::InstallClaudeStatusline => {
                if !self.modules.is_enabled(ModuleId::AgentQuota) {
                    return err_result(
                        false,
                        "对方设备尚未启用「跨机 Agent 配额总览」可选子模块".into(),
                    );
                }
                let report = match self.agent_quota.install_claude_statusline() {
                    Ok(r) => r,
                    Err(e) => return err_result(true, format!("{e:#}")),
                };
                match self
                    .agent_quota
                    .local_snapshots(false, RefreshTrigger::CachedOnly, None)
                    .await
                {
                    Ok((snapshots, config, refresh_outcome)) => RemoteQuotaControlResult {
                        ok: true,
                        module_enabled: true,
                        config: Some(config),
                        snapshots,
                        refresh_outcome,
                        error: None,
                        claude_install: Some(report),
                    },
                    Err(e) => err_result(true, format!("{e:#}")),
                }
            }
        }
    }

    /// 处理一条进来的连接，直到对面走
    pub async fn handle(self: Arc<Self>, conn: Connection) {
        let remote = conn.remote_id();
        if std::env::var_os("P2PCLI_PATHLOG").is_some() {
            tokio::spawn(crate::path::log_paths(conn.clone()));
        }
        if let Err(e) = self.handle_inner(&conn, remote).await {
            debug!(remote = %remote.fmt_short(), "连接结束：{e:#}");
        }
    }

    async fn handle_inner(self: &Arc<Self>, conn: &Connection, remote: EndpointId) -> Result<()> {
        let (mut send, mut recv) = timeout(Duration::from_secs(15), conn.accept_bi()).await??;
        let Msg::Hello {
            v,
            name,
            platform,
            password,
            capabilities,
            ..
        } = timeout(Duration::from_secs(10), read_msg(&mut recv)).await??
        else {
            bail!("开场消息不对");
        };
        let name = clean_name(&name);
        let platform = clean_name(&platform);
        if v != PROTO_VERSION {
            return reject(conn, &mut send, RejectCode::Version).await;
        }
        // 手机端（关掉 host）只当连接的一方：不查密码、不弹窗，直接回绝
        if !cfg!(feature = "host") {
            info!(remote = %remote.fmt_short(), "本机只能连别人，拒绝被连接");
            return reject(conn, &mut send, RejectCode::ControllerOnly).await;
        }
        let collaboration = capabilities.iter().any(|c| c == COLLABORATION_V1);

        let remote_str = remote.to_string();
        if self
            .node()
            .is_some_and(|n| n.external_sync.is_peer_revoked(&remote_str))
        {
            info!(remote = %remote.fmt_short(), "拒绝连接：设备已被外置同步安全名单撤销");
            return reject(conn, &mut send, RejectCode::Denied).await;
        }
        let trusted = self.trust.contains(&remote)
            || self
                .node()
                .is_some_and(|n| n.external_sync.is_enrolled_auto_trusted(&remote_str));
        // 本机连过的设备反过来连本机：不要求配对密码（密码是给陌生人用的），没带密码时一定要主人点同意
        let known = !trusted && self.connected.contains(&remote);
        // 配对密码对了直接进、不弹窗，和大部分远程软件一样；本机界面照样提示有设备连上
        let mut by_password = false;
        if !trusted {
            let has_password = password.as_deref().is_some_and(|p| !p.trim().is_empty());
            let checked = if known && !has_password {
                Some(RejectCode::NeedPassword)
            } else {
                self.check_password(&remote, password.as_deref())
            };
            match checked {
                None => by_password = true,
                Some(code) if !known => {
                    info!(remote = %remote.fmt_short(), ?code, "拒绝连接");
                    return reject(conn, &mut send, code).await;
                }
                // 连过的设备密码不对（比如本机换了密码）：退回去问主人
                Some(_) => {}
            }
        }
        if !trusted && !by_password {
            if known && self.cooling_down(&remote) {
                info!(remote = %remote.fmt_short(), "刚被拒绝过，冷却中，不再弹窗");
                return reject(conn, &mut send, RejectCode::Denied).await;
            }
            let id = self.next();
            let req = IncomingRequest {
                id,
                remote: remote.to_string(),
                name: name.clone(),
                platform: platform.clone(),
                known,
            };
            let decision = tokio::select! {
                d = self.delegate.approve(req) => Some(d),
                _ = tokio::time::sleep(APPROVE_TIMEOUT) => None,
                _ = conn.closed() => {
                    self.delegate.event(HostEvent::RequestCancelled { id });
                    return Ok(());
                }
            };
            match decision {
                None => {
                    self.delegate.event(HostEvent::RequestCancelled { id });
                    if known {
                        self.start_cooldown(&remote);
                    }
                    return reject(conn, &mut send, RejectCode::Timeout).await;
                }
                Some(Decision::Deny) => {
                    if known {
                        self.start_cooldown(&remote);
                    }
                    return reject(conn, &mut send, RejectCode::Denied).await;
                }
                Some(Decision::Allow { trust }) => {
                    if trust && let Err(e) = self.trust.add(&remote, &name, &platform) {
                        warn!("记受信设备失败：{e:#}");
                    }
                }
            }
        }

        // 同意过（包括受信设备直接进来的）就记成配对过的设备，之后能在后台看延迟和会话列表
        if !self.paired.contains(&remote)
            && let Err(e) = self.paired.add(&remote, &name, &platform)
        {
            warn!("记配对设备失败：{e:#}");
        }
        // 来访的是可被控桌面设备（含受信 / 互相信任 / 配对过），补入连接历史并立刻刷新探测，
        // 这样“别的机器连过来的互相信任”在【连接历史】与【我的设备】卡片上立即可见、也能显示 N 个会话
        if !matches!(platform.as_str(), "android" | "ios" | "harmonyos")
            && let Some(node) = self.node()
        {
            if let Err(e) = node.recent.upsert_endpoint(&remote.to_string(), &name, &platform) {
                warn!("记来访设备进连接历史失败：{e:#}");
            }
            node.prober.refresh_now();
        }

        let me = self.me.read().unwrap().clone();
        write_msg(
            &mut send,
            &Msg::Welcome {
                name: me.name,
                platform: me.platform,
                user: me.user,
                version: me.version,
                os: me.os,
                multiplexer: self.terminals.describe().await,
                capabilities: capabilities
                    .iter()
                    .filter(|capability| {
                        serves(capability)
                            || (matches!(capability.as_str(), SCREEN_V1 | SCREENSHOT_V1) && self.screen_backend().is_some())
                            || (cfg!(feature = "host")
                                && is_clip_sync_capability(capability)
                                && self.screen_backend().and_then(|b| b.clipboard()).is_some())
                    })
                    .cloned()
                    .collect(),
            },
        )
        .await?;

        let session = self.next();
        self.sessions.lock().unwrap().insert(
            session,
            SessionEntry {
                conn: conn.clone(),
                summary: SessionSummary {
                    session,
                    remote: remote.to_string(),
                    name: name.clone(),
                    platform: platform.clone(),
                    terminals: 0,
                    since: crate::store::now_secs(),
                },
                proxy: None,
                by_password,
            },
        );
        info!(session, remote = %remote.fmt_short(), %name, trusted, by_password, "已连接");
        self.delegate.event(HostEvent::Connected {
            session,
            remote: remote.to_string(),
            name,
            platform,
            trusted,
        });

        // 控制流关了就算对面走了；读放单独任务，免得和 accept_bi 抢
        let mut control = tokio::spawn(async move {
            while let Ok(Some(_)) = read_frame(&mut recv).await {}
        });
        loop {
            tokio::select! {
                bi = conn.accept_bi() => match bi {
                    Ok((s, r)) => {
                        let me = self.clone();
                        let conn = conn.clone();
                        tokio::spawn(async move { me.terminal(session, remote.to_string(), collaboration, conn, s, r).await });
                    }
                    Err(_) => break,
                },
                _ = &mut control => break,
            }
        }
        control.abort();
        self.sessions.lock().unwrap().remove(&session);
        conn.close(0u32.into(), b"bye");
        info!(session, "已断开");
        self.delegate.event(HostEvent::Disconnected { session });
        Ok(())
    }

    async fn terminal(self: Arc<Self>, session: u64, owner: String, collaboration: bool, conn: Connection, mut send: SendStream, mut recv: RecvStream) {
        let request = match timeout(Duration::from_secs(10), read_msg(&mut recv)).await {
            Ok(Ok(msg)) => msg,
            _ => return,
        };
        #[cfg(feature = "host")]
        if let Msg::ScreenOpen { open } = request {
            self.screen(session, &owner, conn, open, send, recv).await;
            return;
        }
        #[cfg(feature = "host")]
        if matches!(request, Msg::ClipSyncOpen) {
            self.clip_sync(session, &owner, conn, send, recv).await;
            return;
        }
        #[cfg(feature = "host")]
        if let Msg::Screenshot { display, max_width } = request {
            self.screenshot(session, &owner, conn, display, max_width, send).await;
            return;
        }
        if let Msg::ScreenClip { req } = request {
            crate::screen_clip::handle_stream(conn.remote_id(), req, send, recv).await;
            return;
        }
        if let Msg::ScreenAudio { token } = request {
            drop(recv);
            crate::screen_audio::handle_stream(conn.remote_id(), token, send).await;
            return;
        }
        if let Msg::ScreenMicAudio { token } = request {
            crate::screen_audio::handle_mic_stream(conn.remote_id(), token, send, recv).await;
            return;
        }
        let result: Result<()> = async {
            match request {
                Msg::CollabRequest { request } => {
                    if !collaboration {
                        bail!("unsupported_capability: 未协商 collaboration_v1");
                    }
                    let reply = self.collaborate(owner.clone(), request).await?;
                    write_msg(&mut send, &Msg::CollabReply { reply }).await?;
                }
                #[cfg(feature = "host")]
                Msg::ChooseAgentOption { session_id, approval_id, option_id } => {
                    self.terminals.choose_agent_option(&owner, &session_id, &approval_id, option_id).await?;
                    write_msg(&mut send, &Msg::AgentOptionChosen).await?;
                }
                #[cfg(feature = "host")]
                Msg::SendAgentMessage { session_id, kind, request_id, text } => {
                    self.terminals.send_agent_message(&owner, &session_id, &kind, &request_id, &text).await?;
                    write_msg(&mut send, &Msg::AgentMessageSent).await?;
                }
                #[cfg(feature = "host")]
                Msg::CollabBindTerminal { coordinator, project_id, session_id, name, agent_kind } => {
                    if !collaboration {
                        bail!("unsupported_capability: 未协商 collaboration_v1");
                    }
                    let session = self.bind_collab_terminal(owner.clone(), coordinator, project_id, session_id, name, agent_kind).await?;
                    write_msg(&mut send, &Msg::CollabTerminalBound { session }).await?;
                }
                #[cfg(feature = "host")]
                Msg::CollabWakeTerminal { project_id, session_id } => {
                    if !collaboration {
                        bail!("unsupported_capability: 未协商 collaboration_v1");
                    }
                    self.wake_collab_terminal(&owner, &project_id, &session_id).await?;
                    write_msg(&mut send, &Msg::CollabTerminalWoken).await?;
                }
                #[cfg(feature = "host")]
                Msg::ListInstalledAgents { refresh } => {
                    let agents = self.terminals.installed_agents(refresh).await?;
                    write_msg(&mut send, &Msg::InstalledAgents { agents }).await?;
                }
                #[cfg(feature = "host")]
                Msg::LaunchAgent { session_id, kind, allow_bypass } => {
                    self.terminals.launch_agent(&owner, &session_id, &kind, allow_bypass).await?;
                    write_msg(&mut send, &Msg::AgentLaunched).await?;
                }
                #[cfg(feature = "host")]
                Msg::ListTerminals => {
                    let sessions = self.terminals.list(&owner).await?;
                    write_msg(&mut send, &Msg::Terminals { sessions }).await?;
                }
                #[cfg(feature = "host")]
                Msg::EndTerminal { session_id } => {
                    self.terminals.end(&owner, &session_id).await?;
                    write_msg(&mut send, &Msg::TerminalEnded).await?;
                }
                #[cfg(feature = "host")]
                Msg::ListDir { path } => {
                    let listing = crate::dirs::list(&path).await?;
                    write_msg(&mut send, &Msg::DirListing { listing }).await?;
                }
                #[cfg(feature = "host")]
                Msg::ChangeDir { session_id, path } => {
                    self.terminals.change_dir(&owner, &session_id, &path).await?;
                    write_msg(&mut send, &Msg::DirChanged).await?;
                }
                #[cfg(feature = "host")]
                Msg::ListEntries { path } => {
                    let listing = crate::remote_fs::list_entries(&path).await?;
                    write_msg(&mut send, &Msg::Entries { listing }).await?;
                }
                #[cfg(feature = "host")]
                Msg::ReadFile { path, head } => {
                    let (meta, text) = if head {
                        crate::remote_ops::read_head(&path).await?
                    } else {
                        crate::remote_fs::read_text(&path).await?
                    };
                    info!(session, bytes = meta.size, "对面在编辑器里打开了本机的文件");
                    debug!(session, path = %meta.path, "远程编辑：打开");
                    write_msg(&mut send, &Msg::FileOpened { meta }).await?;
                    for chunk in text.as_bytes().chunks(EDIT_CHUNK) {
                        write_data(&mut send, chunk).await?;
                    }
                }
                #[cfg(feature = "host")]
                Msg::Edit { request } => {
                    // 改动类的操作记一笔，便于被连方事后查；搜索、轮询这类只读的不记
                    if matches!(request, crate::remote_ops::EditRequest::CreateFile { .. } | crate::remote_ops::EditRequest::CreateDir { .. }
                        | crate::remote_ops::EditRequest::Rename { .. } | crate::remote_ops::EditRequest::Delete { .. }) {
                        info!(session, "对面在编辑器里改动了本机的文件");
                        debug!(session, ?request, "远程编辑：文件操作");
                    }
                    let reply = crate::remote_ops::handle(request).await?;
                    write_msg(&mut send, &Msg::EditDone { reply }).await?;
                }
                #[cfg(feature = "host")]
                Msg::WriteFile { path, size, bom, expected, force } => {
                    if size > crate::remote_fs::MAX_SAVE_BYTES { bail!("内容太大，最多保存 16 MB"); }
                    let mut body = Vec::with_capacity(size as usize);
                    while (body.len() as u64) < size {
                        match timeout(Duration::from_secs(60), read_frame(&mut recv)).await?? {
                            Some(Frame::Data(chunk)) if body.len() as u64 + chunk.len() as u64 <= size => body.extend_from_slice(&chunk),
                            _ => bail!("保存的内容没传完整"),
                        }
                    }
                    let text = String::from_utf8(body).map_err(|_| anyhow::anyhow!("保存的内容不是 UTF-8"))?;
                    let meta = crate::remote_fs::write_text(&path, text, bom, expected, force).await?;
                    info!(session, bytes = meta.size, force, "对面在编辑器里保存了本机的文件");
                    debug!(session, path = %meta.path, "远程编辑：保存");
                    write_msg(&mut send, &Msg::FileSaved { meta }).await?;
                }
                #[cfg(feature = "host")]
                Msg::LspStart { language, file, root } => {
                    info!(session, %language, "对面在编辑器里启动了本机的语言服务");
                    crate::lsp::serve(recv, &mut send, &language, &file, &root).await?;
                    debug!(session, %language, "语言服务已结束");
                }
                #[cfg(feature = "host")]
                Msg::ListPorts => {
                    let ports = crate::ports::listening().await?;
                    write_msg(&mut send, &Msg::Ports { ports }).await?;
                }
                #[cfg(feature = "host")]
                Msg::ForwardPort { port } => {
                    let tcp = crate::ports::connect_local(port).await?;
                    debug!(session, port, "对面通过端口转发连了本机的端口");
                    write_msg(&mut send, &Msg::PortOpened).await?;
                    crate::ports::pipe(tcp, tokio::io::join(&mut recv, &mut send)).await?;
                }
                #[cfg(feature = "host")]
                Msg::ReverseForward { port, proxy } => {
                    let remote: EndpointId = owner.parse()?;
                    let mut listening = None;
                    let result = crate::reverse::serve(remote, port, &mut send, &mut recv, |port| {
                        listening = Some(port);
                        if let Some(kind) = proxy {
                            info!(session, port, "对面把它的代理借给本机：这条连接之后新开的终端走它");
                            self.set_proxy(session, Some((port, crate::reverse::proxy_env(kind, port))));
                        }
                    })
                    .await;
                    // 停了：借来的代理也不用了（同一条连接后来又借了别的就不动）
                    if let Some(port) = listening
                        && proxy.is_some()
                    {
                        self.clear_proxy(session, port);
                    }
                    result?;
                }
                #[cfg(feature = "host")]
                Msg::OpenSsh { pubkey } => {
                    if let Some(key) = pubkey {
                        self.sshd.authorize(&owner, &key).await?;
                    }
                    let tcp = self.sshd.connect().await?;
                    info!(session, "对面接本机的 SSH 服务");
                    write_msg(&mut send, &Msg::PortOpened).await?;
                    crate::ports::pipe(tcp, tokio::io::join(&mut recv, &mut send)).await?;
                }
                #[cfg(feature = "host")]
                Msg::WebIdeStatus { data_mode, .. } => {
                    let status = self.web_ide.status(data_mode);
                    write_msg(&mut send, &Msg::WebIdeStatusReply { status }).await?;
                }
                #[cfg(feature = "host")]
                Msg::WebIdeStart { request } => {
                    info!(session, ?request.data_mode, ?request.proxy_mode, "对面请求启动本机的网页版 VS Code");
                    self.web_ide.serve_start(request, &mut recv, &mut send).await?;
                }
                #[cfg(feature = "host")]
                Msg::WebIdeSetProxy { proxy_mode, reverse_proxy_port } => {
                    let (mode, using_controller_proxy) = self.web_ide.set_proxy(proxy_mode, reverse_proxy_port).await?;
                    write_msg(&mut send, &Msg::WebIdeProxyUpdated { proxy_mode: mode, using_controller_proxy }).await?;
                }
                #[cfg(feature = "host")]
                Msg::WebIdeStop => {
                    info!(session, "对面停止了本机的网页版 VS Code");
                    self.web_ide.stop().await?;
                    write_msg(&mut send, &Msg::WebIdeStopped).await?;
                }
                #[cfg(feature = "host")]
                Msg::WebWindowStatus => {
                    let status = self.web_window.status().await;
                    write_msg(&mut send, &Msg::WebWindowStatusReply { status }).await?;
                }
                #[cfg(feature = "host")]
                Msg::WebWindowStart { request } => {
                    info!(session, "对面请求开启本机的远程网页窗口");
                    let info = self.web_window.start(request).await?;
                    write_msg(&mut send, &Msg::WebWindowReady { info }).await?;
                }
                #[cfg(feature = "host")]
                Msg::WebWindowStop => {
                    info!(session, "对面停止了本机的远程网页窗口");
                    self.web_window.stop().await?;
                    write_msg(&mut send, &Msg::WebWindowStopped).await?;
                }
                #[cfg(feature = "host")]
                Msg::OfferRelay { offer } => {
                    if let Err(e) = offer.to_entry() {
                        write_msg(
                            &mut send,
                            &Msg::RelayOfferResult {
                                accepted: false,
                                message: Some(format!("{e:#}")),
                            },
                        )
                        .await?;
                    } else {
                        let (peer_name, peer_platform) = self
                            .sessions
                            .lock()
                            .unwrap()
                            .get(&session)
                            .map(|e| (e.summary.name.clone(), e.summary.platform.clone()))
                            .or_else(|| self.known_device(&owner).map(|d| (d.name, d.platform)))
                            .unwrap_or_else(|| ("好友设备".into(), "unknown".into()));
                        let req_id = self.next();
                        let req = RelayOfferRequest {
                            id: req_id,
                            remote: owner.clone(),
                            name: peer_name,
                            platform: peer_platform,
                            offer,
                        };
                        let accepted = tokio::select! {
                            ok = self.delegate.approve_relay_offer(req) => ok,
                            _ = tokio::time::sleep(APPROVE_TIMEOUT) => {
                                self.delegate.event(HostEvent::RequestCancelled { id: req_id });
                                false
                            }
                            _ = conn.closed() => {
                                self.delegate.event(HostEvent::RequestCancelled { id: req_id });
                                false
                            }
                        };
                        let message = Some(if accepted {
                            "对方已立即采用你的好友中继".to_string()
                        } else {
                            "对方暂未采用或已超时".to_string()
                        });
                        write_msg(&mut send, &Msg::RelayOfferResult { accepted, message }).await?;
                    }
                }
                #[cfg(feature = "host")]
                Msg::ReverseConnect { token, id } => {
                    let tcp = crate::reverse::take(owner.parse()?, token, id)?;
                    write_msg(&mut send, &Msg::PortOpened).await?;
                    crate::ports::pipe(tcp, tokio::io::join(&mut recv, &mut send)).await?;
                }
                #[cfg(feature = "host")]
                Msg::Exec { command, cwd, timeout_secs } => {
                    info!(session, bytes = command.len(), "对面要在本机跑一条命令");
                    debug!(session, %command, "远程执行");
                    self.bump_terminals(session, 1);
                    self.delegate.event(HostEvent::TerminalOpened { session });
                    let env = self.proxy_env(session);
                    let result = crate::exec::serve(&mut recv, &mut send, command, cwd, timeout_secs, &env).await;
                    self.bump_terminals(session, -1);
                    self.delegate.event(HostEvent::TerminalClosed { session });
                    result?;
                }
                Msg::GetFiles { paths } => {
                    let peer: EndpointId = owner.parse()?;
                    let peer_name = self.sessions.lock().unwrap().get(&session).map(|e| e.summary.name.clone()).unwrap_or_default();
                    let me = self.me.read().unwrap().clone();
                    info!(session, count = paths.len(), "对面要拉走本机的文件");
                    self.files()?.serve_get(&peer, &peer_name, &conn, &mut send, &mut recv, &me, paths).await?;
                }
                Msg::PutFiles { dest, overwrite } => {
                    let peer: EndpointId = owner.parse()?;
                    info!(session, "对面要把文件推到本机指定目录");
                    self.files()?.serve_put(&peer, &conn, &mut send, &mut recv, dest, overwrite).await?;
                }
                #[cfg(feature = "host")]
                Msg::ResolveDropTarget => {
                    let backend = self.screen_backend();
                    let explorer = match backend {
                        Some(b) => tokio::task::spawn_blocking(move || b.focused_explorer_dir())
                            .await
                            .unwrap_or(None),
                        None => None,
                    };
                    let desktop = dirs::desktop_dir();
                    let inbox = self.files()?.inbox_root();
                    let resolved = crate::drop_target::resolve_with(explorer, desktop, inbox);
                    write_msg(
                        &mut send,
                        &Msg::DropTargetResolved {
                            dir: resolved.dir.display().to_string(),
                            source: resolved.source,
                        },
                    )
                    .await?;
                }
                #[cfg(feature = "host")]
                Msg::SetClipboardFiles { paths } => {
                    let valid = crate::drop_target::validate_clipboard_paths(&paths);
                    let (ok, note) = if valid.is_empty() {
                        (false, Some("没有找到可写入剪贴板的已落地文件".into()))
                    } else if let Some(backend) = self.screen_backend() {
                        match tokio::task::spawn_blocking(move || backend.set_clipboard_files(&valid)).await {
                            Ok(Ok(())) => (true, None),
                            Ok(Err(e)) => (false, Some(format!("{e:#}"))),
                            Err(e) => (false, Some(format!("剪贴板任务出错：{e}"))),
                        }
                    } else {
                        (false, Some("当前环境不支持直接写入系统剪贴板".into()))
                    };
                    write_msg(&mut send, &Msg::ClipboardFilesSet { ok, note }).await?;
                }
                #[cfg(feature = "host")]
                Msg::Open { cols, rows, session_id, persistent, control } => {
                    let attachment = if persistent {
                        let (cmd, id) = self.terminals.attach(&owner, session_id.as_deref(), cols, rows, &self.proxy_env(session)).await?;
                        // psmux 的控制模式没验证过，Windows 上照旧
                        let via = if control && !cfg!(windows) { Some(self.terminals.control_target(&owner, &id)?) } else { None };
                        Some((cmd, id, via))
                    } else {
                        if session_id.is_some() { bail!("临时终端不能恢复后台会话"); }
                        None
                    };
                    self.bump_terminals(session, 1);
                    self.delegate.event(HostEvent::TerminalOpened { session });
                    let result = match attachment {
                        Some((_, id, Some(via))) => crate::tmux_control::serve_control(recv, &mut send, cols, rows, via, id).await,
                        Some((cmd, id, None)) => serve_session(recv, &mut send, cols, rows, cmd, id).await,
                        None => serve_terminal(recv, &mut send, cols, rows, &self.proxy_env(session)).await,
                    };
                    self.bump_terminals(session, -1);
                    self.delegate.event(HostEvent::TerminalClosed { session });
                    result?;
                }
                _ => bail!("不支持的会话操作"),
            }
            Ok(())
        }.await;
        if let Err(e) = result {
            warn!(session, %owner, "会话操作失败：{e:#}");
            let _ = write_msg(&mut send, &Msg::Error { message: format!("{e:#}") }).await;
        }
        let _ = send.finish();
    }

    /// 不开远程画面，仅在控制通道独立双向同步剪贴板（零视频流量）
    #[cfg(feature = "host")]
    async fn clip_sync(self: Arc<Self>, session: u64, owner: &str, conn: Connection, mut send: SendStream, recv: RecvStream) {
        let Some(platform) = self.screen_backend().and_then(|b| b.clipboard()) else {
            warn!(session, %owner, "对方请求独立剪贴板同步，但本机不支持剪贴板");
            let _ = write_msg(&mut send, &Msg::Error { message: "对方系统不支持剪贴板同步".into() }).await;
            let _ = send.finish();
            return;
        };
        info!(session, %owner, "开始独立同步剪贴板（零画面流量）");
        if let Err(e) = crate::screen_clip::serve_standalone(conn, platform, send, recv).await {
            debug!(session, %owner, "独立剪贴板同步结束：{e:#}");
        } else {
            info!(session, %owner, "独立剪贴板同步已停止");
        }
    }

    /// 有设备要截一张本机屏幕：和查看画面一样问过主人（受信设备按设置直接放行）、查过录屏权限再截
    #[cfg(feature = "host")]
    async fn screenshot(self: Arc<Self>, session: u64, owner: &str, conn: Connection, display: Option<String>, max_width: u32, mut send: SendStream) {
        let result: Result<()> = async {
            let Some(backend) = self.screen_backend() else {
                bail!("对方电脑不支持截屏");
            };
            let remote: EndpointId = owner.parse()?;
            let (name, platform, by_password) = self.sessions.lock().unwrap().get(&session).map(|e| (e.summary.name.clone(), e.summary.platform.clone(), e.by_password)).unwrap_or_default();
            let id = self.next();
            let req = ScreenRequest { id, remote: owner.to_string(), name: name.clone(), platform, trusted: self.trust.contains(&remote), by_password, control: false };
            let decision = tokio::select! {
                d = self.delegate.approve_screen(req) => d,
                _ = tokio::time::sleep(APPROVE_TIMEOUT) => {
                    self.delegate.event(HostEvent::RequestCancelled { id });
                    bail!("对方没有响应查看画面的请求");
                }
                _ = conn.closed() => {
                    self.delegate.event(HostEvent::RequestCancelled { id });
                    return Ok(());
                }
            };
            if !decision.allow {
                bail!("denied: 对方没有允许查看画面");
            }
            backend.check_capture()?;
            let displays = backend.displays()?;
            let display = display
                .and_then(|want| displays.iter().find(|d| d.id == want).map(|d| d.id.clone()))
                .or_else(|| displays.iter().find(|d| d.primary).map(|d| d.id.clone()))
                .or_else(|| displays.first().map(|d| d.id.clone()))
                .ok_or_else(|| anyhow::anyhow!("本机没有可以截的屏幕"))?;
            let max_width = max_width.clamp(320, 3840);
            let (b, d) = (backend.clone(), display.clone());
            let shot = tokio::task::spawn_blocking(move || b.screenshot(&d, max_width)).await??;
            info!(session, width = shot.width, height = shot.height, bytes = shot.png.len(), "对面截了一张本机屏幕");
            self.delegate.event(HostEvent::ScreenshotTaken { name });
            write_msg(&mut send, &Msg::ScreenshotTaken { width: shot.width, height: shot.height, size: shot.png.len() as u64, display }).await?;
            for chunk in shot.png.chunks(EDIT_CHUNK) {
                write_data(&mut send, chunk).await?;
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            warn!(session, "截屏没成功：{e:#}");
            let _ = write_msg(&mut send, &Msg::Error { message: format!("{e:#}") }).await;
        }
        let _ = send.finish();
    }

    /// 有设备要看本机画面：问过主人、查过权限再开始发
    #[cfg(feature = "host")]
    async fn screen(self: Arc<Self>, session: u64, owner: &str, conn: Connection, open: crate::screen::ScreenOpen, mut send: SendStream, recv: RecvStream) {
        let prepared: Result<Option<_>> = async {
            let Some(backend) = self.screen_backend() else {
                bail!("对方电脑不支持远程画面");
            };
            let remote: EndpointId = owner.parse()?;
            let (name, platform, by_password) = self
                .sessions
                .lock()
                .unwrap()
                .get(&session)
                .map(|e| (e.summary.name.clone(), e.summary.platform.clone(), e.by_password))
                .unwrap_or_default();
            let id = self.next();
            let req = ScreenRequest {
                id,
                remote: owner.to_string(),
                name: name.clone(),
                platform,
                trusted: self.trust.contains(&remote),
                by_password,
                control: open.control,
            };
            let decision = tokio::select! {
                d = self.delegate.approve_screen(req) => d,
                _ = tokio::time::sleep(APPROVE_TIMEOUT) => {
                    self.delegate.event(HostEvent::RequestCancelled { id });
                    bail!("对方没有响应查看画面的请求");
                }
                _ = conn.closed() => {
                    self.delegate.event(HostEvent::RequestCancelled { id });
                    return Ok(None);
                }
            };
            if !decision.allow {
                bail!("denied: 对方没有允许查看画面");
            }
            backend.check_capture()?;
            let (control, control_note) = if !open.control {
                (false, None)
            } else if !decision.control {
                (false, Some("对方只允许查看，不能操作".to_string()))
            } else {
                match backend.check_control() {
                    Ok(()) => (true, None),
                    Err(e) => (false, Some(format!("{e:#}"))),
                }
            };
            // 隐私屏：主人允许、能操作、本机做得到才开放；样式现在就取好
            let privacy = (decision.privacy && control && backend.privacy_supported()).then(|| self.delegate.privacy_style(&name));
            Ok(Some((backend, id, name, control, control_note, privacy)))
        }
        .await;
        let (backend, id, name, control, control_note, privacy) = match prepared {
            Ok(Some(p)) => p,
            Ok(None) => return,
            Err(e) => {
                // 没开始发画面之前出的错，按普通会话请求的格式回
                warn!(session, "远程画面没能开始：{e:#}");
                let _ = write_msg(&mut send, &Msg::Error { message: format!("{e:#}") }).await;
                let _ = send.finish();
                return;
            }
        };
        let _ = send.set_priority(crate::screen::VIDEO_PRIORITY);
        let stop = Arc::new(tokio::sync::Notify::new());
        let summary = ScreenViewerSummary { id, session, remote: owner.to_string(), name, control, since: crate::store::now_secs() };
        self.screens.lock().unwrap().insert(id, (summary.clone(), stop.clone()));
        if self.disconnect_lock.lock().unwrap().on_viewer_started()
            && let Some(task) = self.disconnect_lock_task.lock().unwrap().take()
        {
            task.abort();
            info!(session, "观看方恢复连接，取消远控断开自动锁屏倒计时");
        }
        info!(session, control, "对方开始查看本机画面");
        self.delegate.event(HostEvent::ScreenStarted { viewer: summary });
        if let Err(e) = crate::screen::serve(conn, backend.clone(), open, control, control_note, privacy, send, recv, stop, self.relay_policy.clone()).await {
            warn!(session, "远程画面结束：{e:#}");
        }
        self.screens.lock().unwrap().remove(&id);
        info!(session, "对方不再查看本机画面");
        self.delegate.event(HostEvent::ScreenStopped { id });
        if let Some((gen_id, delay)) = self.disconnect_lock.lock().unwrap().on_viewer_stopped(backend.lock_screen_supported()) {
            let host = self.clone();
            let handle = tokio::spawn(async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let fire = {
                    let screens_empty = host.screens.lock().unwrap().is_empty();
                    let mut lock = host.disconnect_lock.lock().unwrap();
                    screens_empty && lock.should_fire(gen_id)
                };
                if fire {
                    let _ = host.disconnect_lock_task.lock().unwrap().take();
                    match tokio::task::spawn_blocking(move || backend.lock_screen()).await {
                        Ok(Ok(())) => info!("远控断开超时且无重连，已自动锁定本机屏幕"),
                        Ok(Err(e)) => warn!("远控断开自动锁屏失败：{e:#}"),
                        Err(e) => warn!("远控断开自动锁屏任务异常：{e}"),
                    }
                }
            });
            if let Some(prev) = self.disconnect_lock_task.lock().unwrap().replace(handle.abort_handle()) {
                prev.abort();
            }
        }
    }

    #[cfg(feature = "host")]
    fn bump_terminals(&self, session: u64, delta: i32) {
        if let Some(e) = self.sessions.lock().unwrap().get_mut(&session) {
            e.summary.terminals = (e.summary.terminals as i32 + delta).max(0) as u32;
        }
    }
}

/// 回一个拒绝，等对面读完再关
async fn reject(conn: &Connection, send: &mut SendStream, code: RejectCode) -> Result<()> {
    write_msg(send, &Msg::Reject { code }).await?;
    let _ = send.finish();
    let _ = timeout(Duration::from_secs(3), conn.closed()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn password_shape() {
        let p = generate_password();
        assert_eq!(p.len(), PASSWORD_LEN);
        assert!(p.bytes().all(|b| PASSWORD_ALPHABET.contains(&b)));
    }

    #[test]
    fn limiter_locks_after_fails() {
        let mut l = Limiter::default();
        let id = SecretKey::generate().public();
        for _ in 0..MAX_FAILS_PER_PEER {
            assert!(!l.locked(&id));
            l.fail(&id);
        }
        assert!(l.locked(&id));
        let other = SecretKey::generate().public();
        assert!(!l.locked(&other));
    }

    #[test]
    fn global_lock() {
        let mut l = Limiter::default();
        for _ in 0..GLOBAL_MAX_FAILS {
            l.fail(&SecretKey::generate().public());
        }
        assert!(l.locked(&SecretKey::generate().public()));
    }

    #[test]
    fn compare() {
        assert!(same("abc234", "abc234"));
        assert!(!same("abc234", "abc235"));
        assert!(!same("abc", "abc234"));
        assert_eq!(clean_name("a\u{1b}[31mb"), "a[31mb");
        assert_eq!(clean_name("  "), "未命名设备");
    }

    #[test]
    fn shutdown_screen_sync_invokes_backend_shutdown() {
        use std::sync::atomic::AtomicUsize;

        struct TestDelegate;
        impl HostDelegate for TestDelegate {
            fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
                Box::pin(async { Decision::Deny })
            }
            fn event(&self, _ev: HostEvent) {}
        }

        struct ShutdownTestBackend(AtomicUsize);
        impl ScreenBackend for ShutdownTestBackend {
            fn displays(&self) -> Result<Vec<crate::screen::DisplayInfo>> {
                Ok(Vec::new())
            }
            fn check_capture(&self) -> Result<()> {
                Ok(())
            }
            fn check_control(&self) -> Result<()> {
                Ok(())
            }
            fn start(&self, _opts: crate::screen::CaptureOptions) -> Result<Arc<dyn crate::screen::ScreenCapture>> {
                anyhow::bail!("unused")
            }
            fn inject(&self, _display: &str, _ev: &crate::screen::InputEvent) -> Result<()> {
                Ok(())
            }
            fn virtual_display_count(&self) -> usize {
                2
            }
            fn shutdown(&self) -> crate::screen::ScreenShutdownReport {
                self.0.fetch_add(1, Ordering::SeqCst);
                crate::screen::ScreenShutdownReport {
                    active_captures: 1,
                    virtual_displays: 2,
                    elapsed_ms: 5,
                }
            }
        }

        let dir = std::env::temp_dir().join(format!("p2pcli-host-shutdown-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = SecretKey::generate().public().to_string();
        let me = DeviceInfo {
            name: "test".into(),
            platform: "macos".into(),
            user: "tester".into(),
            version: None,
            os: None,
        };
        let store = Arc::new(Store::open(&dir, &key).unwrap());
        let host = Host::new(me, &dir, &key, None, Arc::new(TestDelegate), store);
        let backend = Arc::new(ShutdownTestBackend(AtomicUsize::new(0)));
        host.set_screen_backend(backend.clone());
        let report = host.shutdown_screen_sync();
        assert_eq!(backend.0.load(Ordering::SeqCst), 1);
        assert_eq!(report.active_captures, 1);
        assert_eq!(report.virtual_displays, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
