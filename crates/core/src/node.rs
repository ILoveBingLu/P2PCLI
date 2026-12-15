//! 一台设备上的总入口：既能被连，也能去连别人。

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use iroh::endpoint::{BindOpts, Connection, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, TransportAddr, Watcher};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::client::{self, ConnectError, RemoteHost};
use crate::collaboration::{Store, model::{Reply, Request}};
use crate::files::{Files, Transfer, default_inbox_dir};
use crate::host::{Host, HostDelegate};
use crate::identity::{DeviceInfo, load_or_create_key};
use crate::lan::{Lan, NearbyDevice};
use crate::path::{PathInfo, RelayPreferences};
use crate::presence::{DeviceStatus, PresenceState, Prober};
use crate::proto::RejectCode;
use crate::relay::{RelayPoolConfig, RelayProbeResult, ScreenRelayPolicy, parse_relay_entry_str, probe_pool_with_http_proxy};
use crate::rendezvous::{RdvClient, RdvPush, RdvResponse, normalize_code, parse_rdv_server};
use crate::store::{RecentDevice, RecentStore, now_secs};
use crate::{ALPN_FILE, ALPN_HOP, ALPN_PRESENCE, ALPN_PUNCH, ALPN_TERM, v6};

/// IPv6 直连先跑这么久，还没通就同时走常规流程（中继加打洞），谁先通用谁
const V6_HEAD_START: Duration = Duration::from_millis(1500);
/// 被连方配合发包持续多久
const PUNCH_FOR: Duration = Duration::from_secs(5);
/// 同一台设备的发包请求，间隔太短的不理
const PUNCH_MIN_GAP: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default)]
pub struct NodeConfig {
    pub data_dir: PathBuf,
    pub device_name: Option<String>,
    /// Absolute bundled tmux/psmux path supplied by the desktop application.
    pub session_program: Option<PathBuf>,
    /// 牵线服务器，见 [`parse_rdv_server`]
    pub server: Option<String>,
    /// 双活备选牵线服务器列表（主服务器失联或对方选了另一台内置服务器时自动容错）
    pub extra_servers: Vec<String>,
    /// HTTP/SOCKS5 proxy for WebSocket rendezvous, relay, and updater traffic.
    pub proxy: Option<String>,
    /// 测试中继用：完全不走直连
    pub relay_only: bool,
    /// 测试打洞用：只绑这个本机地址（比如绕开隧道网卡）
    pub bind_ip: Option<std::net::IpAddr>,
    /// 直连流量自动绑定到物理网卡 IP，绕开 Clash / Mihomo / Surge 等代理 TUN
    pub bind_physical_nic: bool,
    /// 将 Tailscale / EasyTier / WireGuard / ZeroTier 等已有覆盖组网虚拟网卡纳入直连候选
    pub trust_overlay_nics: bool,
    /// 自建中继地址（旧版兼容，命令行和手机配置可用）；当 `relay_pool` 为空且此处非空时生效
    pub relays: Vec<String>,
    /// 多中继节点池（官方保底＋多个自建/分享节点＋TLS 指纹＋按设备指定优先中继）
    pub relay_pool: Option<RelayPoolConfig>,
    /// 测试用：不连 iroh 的公共地址查询和中继，只用明确给出的地址，结果不受外网影响
    pub offline: bool,
    /// 局域网发现：看到同一网络里的 P2PCLI 设备，按公钥直接连，不经过牵线服务器
    pub lan: bool,
    /// 让同一网络里的其他设备看到本机（要先开 lan）
    pub lan_visible: bool,
    /// 收到的文件放哪；空着是下载文件夹里的 P2PCLI
    pub inbox_dir: Option<PathBuf>,
    /// 软件版本，连接时告诉对方，对方的连接信息里显示
    pub app_version: Option<String>,
    /// 当前构建是否为 Windows 便携版（portable.zip）
    pub portable: bool,
    /// 运行形态标识（`"gui"` / `"daemon"` / `"cli"` / `"mobile"` / `"service"`）
    pub runtime_mode: Option<String>,
    /// 告诉对方的系统名；不写用编译目标的系统（macos、windows、linux、android、ios）。
    /// 鸿蒙手机跑的是安卓包，编译目标是 android，由 App 识别出来后填 harmonyos
    pub platform: Option<String>,
    /// 本机作为被控端时，各 AI 的自定义启动命令；不会发给连接方
    pub agent_commands: BTreeMap<String, String>,
    /// 传文件最多开几条并发流；不写是默认的 8 条，写 0 是关掉并发、只用一条流
    pub file_lanes: Option<u32>,
    /// 测试用：额外挂一个自定义传输（比如带延迟丢包的模拟链路），和 relay_only 一起用就只走它
    #[doc(hidden)]
    pub custom_transport: Option<Arc<dyn iroh::endpoint::transports::CustomTransport>>,
}

/// 本机知道的一台设备：连接历史、配对过的、局域网里看到的合在一起，命令行列设备、按名字找设备用
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KnownDevice {
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    /// 连接历史里记的设备码
    pub code: Option<String>,
    /// 连接历史里的设备才探测在线；局域网里看到的算在线；其余不知道
    pub state: Option<PresenceState>,
    pub path: Option<PathInfo>,
    /// 局域网里看到了
    pub lan: bool,
    /// 对方认不认我：认的话发文件过去不用它点同意；不知道是 None
    pub paired: Option<bool>,
}

pub struct Node {
    config: NodeConfig,
    pub endpoint: Endpoint,
    pub me: DeviceInfo,
    pub host: Arc<Host>,
    pub rdv: Option<Arc<RdvClient>>,
    /// 局域网发现，没开或者没启动成功是 None
    pub lan: Option<Arc<Lan>>,
    pub recent: Arc<RecentStore>,
    /// 后台探测连接历史里的设备：在线、延迟、会话列表
    pub prober: Arc<Prober>,
    /// 收发文件
    pub files: Arc<Files>,
    /// 配合对方 IPv6 直连发过几次包，排查和测试用
    pub punches: Arc<std::sync::atomic::AtomicU64>,
    /// 动态中继选路偏好（热更新按设备指定中继时直接生效，不必重建 Endpoint）
    relay_prefs: Arc<std::sync::RwLock<RelayPreferences>>,
    /// Peer-Assisted 好友双直连免开埠加密跳板管理器
    pub hop: Arc<crate::hop::HopManager>,
    /// 命令行（跑命令、拉文件、推到指定目录）用的认证连接，连上一次留着复用
    remotes: std::sync::Mutex<HashMap<EndpointId, Arc<RemoteHost>>>,
    /// 同一时间只建一个这样的连接，免得并发的命令把对方的同意弹窗弹好几遍
    connecting: tokio::sync::Mutex<()>,
    /// 当前自动直绑的物理网卡与 IP（开启 `bind_physical_nic` 时记录）
    bound_physical: Option<crate::net_env::PhysicalNicBinding>,
    /// 连接过的设备共享给本机的中继（不在用户自己的列表里，见 [`crate::relay_share`]）
    pub shared_relays: Arc<crate::relay_share::SharedRelayStore>,
    /// 当 `proxy` 为 SOCKS5 时，供 `iroh` / `iroh-relay` / `reqwest` 使用的本机回环 HTTP 桥接。
    http_proxy_bridge: Option<Arc<crate::proxy::LocalHttpProxyBridge>>,
    /// 传给仅支持 HTTP 代理的组件（`iroh`、`iroh-relay`、`updater`）的代理 URL。
    http_proxy: Option<url::Url>,
    /// 外挂式可选子模块：外置加密同步与自托管二次验证（未启用时零盘面与后台开销）。
    pub external_sync: Arc<crate::external_sync::ExternalSyncService>,
}

fn effective_pool_checked(cfg: &NodeConfig) -> Result<RelayPoolConfig> {
    if let Some(pool) = &cfg.relay_pool {
        pool.validate()?;
        let mut p = pool.clone();
        p.normalize();
        return Ok(p);
    }
    if !cfg.relays.is_empty() {
        let mut entries = Vec::new();
        for raw in &cfg.relays {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            entries.push(parse_relay_entry_str(trimmed)?);
        }
        let mut p = RelayPoolConfig {
            include_official: false,
            entries,
            device_preferred: BTreeMap::new(),
        };
        p.normalize();
        return Ok(p);
    }
    Ok(RelayPoolConfig::default())
}

fn effective_pool(cfg: &NodeConfig) -> RelayPoolConfig {
    effective_pool_checked(cfg).unwrap_or_default()
}

/// 常连的自建中继最多几个（每个一条长连接）
const MAX_PINNED_RELAYS: usize = 4;

/// 中继池里启用的自建中继（不含官方的），用户自己的在前
fn custom_relay_urls(pool: &RelayPoolConfig) -> Vec<iroh::RelayUrl> {
    pool.entries
        .iter()
        .filter(|e| e.enabled && !crate::relay::is_official_relay(&e.url))
        .filter_map(|e| e.url.trim().parse::<iroh::RelayUrl>().ok())
        .take(MAX_PINNED_RELAYS)
        .collect()
}

/// iroh 只常连一个主中继（按延迟挑，往往是官方的），自建中继要常连着，
/// 连过的设备才能在上面找到本机，远程画面才走得上自建中继
fn pin_custom_relays(pool: &RelayPoolConfig) {
    iroh::set_pinned_relays(custom_relay_urls(pool));
}

/// 网络真正用的中继：用户自己的列表 + 别的设备共享来的（地址重复的以用户自己的为准）
fn with_shared(pool: &RelayPoolConfig, shared: &[crate::relay::RelayEntry]) -> RelayPoolConfig {
    let mut out = pool.clone();
    for e in shared {
        let key = crate::relay::canonical_relay_key(&e.url);
        if key.is_some() && out.entries.iter().any(|x| crate::relay::canonical_relay_key(&x.url) == key) {
            continue;
        }
        out.entries.push(e.clone());
    }
    out
}

impl Node {
    pub async fn start(cfg: NodeConfig, delegate: Arc<dyn HostDelegate>) -> Result<Arc<Self>> {
        let node = Self::prepare(cfg, delegate, None, None, None, None, None, None, None, None, None).await?;
        node.activate();
        Ok(node)
    }

    pub fn config(&self) -> &NodeConfig {
        &self.config
    }

    /// 供 `iroh`、`iroh-relay`、`reqwest` 等仅支持 HTTP 代理的组件使用的代理 URL。
    /// 当用户配置了 SOCKS5 代理时，自动返回本机回环 HTTP 桥接地址。
    pub fn http_proxy_url(&self) -> Option<url::Url> {
        self.http_proxy.clone()
    }

    /// 开了“绑定物理网卡”时，socket 绑的是启动时那张网卡的具体 IP，换网或 DHCP 换地址后就成了死 socket。
    /// 绑的地址已经不在本机任何网卡上，或者启动时没找到物理网卡、现在有了，都算过期，需要重建 endpoint
    pub fn physical_binding_stale(&self) -> bool {
        let c = &self.config;
        if !c.bind_physical_nic || c.bind_ip.is_some() || c.relay_only || c.offline {
            return false;
        }
        let ifaces = netdev::get_interfaces();
        match &self.bound_physical {
            Some(b) => {
                let has_v4 = |ip: std::net::Ipv4Addr| ifaces.iter().any(|i| i.ipv4.iter().any(|n| n.addr() == ip));
                let has_v6 = |ip: std::net::Ipv6Addr| ifaces.iter().any(|i| i.ipv6.iter().any(|n| n.addr() == ip));
                b.ipv4.is_some_and(|ip| !has_v4(ip)) || b.ipv6.is_some_and(|ip| !has_v6(ip))
            }
            None => {
                let def = netdev::get_default_interface().ok();
                crate::net_env::select_physical_nic(&ifaces, def.as_ref()).is_some()
            }
        }
    }

    pub fn transport_changed(&self, cfg: &NodeConfig) -> bool {
        if self.physical_binding_stale() {
            return true;
        }
        let cur_sig = effective_pool_checked(&self.config).map(|p| p.transport_signature());
        let next_sig = effective_pool_checked(cfg).map(|p| p.transport_signature());
        let pool_changed = match (cur_sig, next_sig) {
            (Ok(a), Ok(b)) => a != b,
            _ => true,
        };
        self.config.proxy != cfg.proxy || pool_changed ||
        self.config.bind_ip != cfg.bind_ip || self.config.bind_physical_nic != cfg.bind_physical_nic ||
        self.config.trust_overlay_nics != cfg.trust_overlay_nics ||
        self.config.offline != cfg.offline || self.config.relay_only != cfg.relay_only ||
        self.config.lan != cfg.lan || self.config.lan_visible != cfg.lan_visible
    }

    pub async fn prepare_update(&self, cfg: NodeConfig, delegate: Arc<dyn HostDelegate>) -> Result<Arc<Self>> {
        let (endpoint, lan, relay_prefs, hop, http_proxy_bridge) = if self.transport_changed(&cfg) {
            (None, None, None, None, None)
        } else {
            (
                Some(self.endpoint.clone()),
                self.lan.clone(),
                Some(self.relay_prefs.clone()),
                Some(self.hop.clone()),
                self.http_proxy_bridge.clone(),
            )
        };
        Self::prepare(
            cfg,
            delegate,
            Some(self.host.clone()),
            endpoint,
            lan,
            Some(self.recent.clone()),
            Some(self.files.clone()),
            relay_prefs,
            hop,
            http_proxy_bridge,
            Some(self.external_sync.clone()),
        )
        .await
    }

    pub fn activate(self: &Arc<Self>) {
        let pool = self.network_pool();
        self.host.set_info(self.me.clone());
        self.host.set_node(Arc::downgrade(self));
        self.host.set_relay_policy(ScreenRelayPolicy::from_pool(&pool));
        #[cfg(feature = "host")]
        {
            let hop = self.hop.clone();
            self.host
                .friend_relay
                .set_hop_sessions_provider(Arc::new(move || hop.sessions()));
        }
        *self.relay_prefs.write().unwrap() = RelayPreferences::from_pool(&pool);
        pin_custom_relays(&pool);
        // 配置写盘成功后才 activate；复用 Host 时也能立即应用，无需重连或重启。
        self.host.terminals.set_agent_commands(self.config.agent_commands.clone());
        if let Some(rdv) = &self.rdv { rdv.activate(); }
        if !self.config.offline { self.prober.start(); }
        // 自己的中继变了（或者第一次开）：推给连过的设备
        if !self.config.offline {
            let node = self.clone();
            tokio::spawn(async move { node.share_relays_if_changed().await });
        }
        crate::collaboration::delivery::start(self);
        self.external_sync.attach_node(Arc::downgrade(self));
        self.host.modules.register_hook(
            crate::modules::ModuleId::ExternalSync,
            self.external_sync.hook(),
        );
        self.host.modules.start_enabled();
        self.host.set_runtime_identity(
            self.config.app_version.clone(),
            &self.me.platform,
            &self.effective_runtime_mode(),
            self.config.portable,
        );
        let weak_node = Arc::downgrade(self);
        self.prober.set_on_peer_online(Some(Arc::new(move |ep_id, conn| {
            let Some(node) = weak_node.upgrade() else { return };
            tokio::spawn(async move {
                node.deliver_queued_notice_to_peer(ep_id, conn).await;
            });
        })));
        if !self.config.offline && self.host.version_sync.should_auto_announce_on_startup() {
            let weak_node = Arc::downgrade(self);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs(8)).await;
                let Some(node) = weak_node.upgrade() else { return };
                if !node.host.version_sync.should_auto_announce_on_startup() {
                    return;
                }
                let local = node
                    .host
                    .version_sync
                    .local_info(node.external_sync.role_string_if_enabled());
                let scope = if node.external_sync.is_anchor_active() {
                    crate::version_sync::FleetNotifyScope::AnchorPeers
                } else {
                    crate::version_sync::FleetNotifyScope::AllKnown
                };
                let _ = node
                    .push_version_update_notice(None, scope, None, false, false, true)
                    .await;
                let _ = node
                    .host
                    .version_sync
                    .mark_last_announced_version(&local.version);
            });
        }
    }

    fn effective_runtime_mode(&self) -> String {
        self.config
            .runtime_mode
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if cfg!(feature = "host") {
                    "host".to_string()
                } else {
                    "mobile".to_string()
                }
            })
    }

    /// 巡检机群中在线／离线设备的版本与一致性状态（AME-2010）。
    pub async fn fleet_versions(
        &self,
        scope: crate::version_sync::FleetNotifyScope,
    ) -> Vec<crate::version_sync::FleetPeerVersionView> {
        use crate::presence::ask_version_info;
        use crate::version_sync::{
            FleetPeerVersionView, VersionCompareStatus, cli_update_hint_for, compare_peer_version,
        };

        let local = self
            .host
            .version_sync
            .local_info(self.external_sync.role_string_if_enabled());
        let queued = self.host.version_sync.queued_endpoint_set();
        let candidates = self.collect_version_candidates(scope);
        let mut views = futures_util::future::join_all(candidates.into_iter().map(
            |(ep_id, name, platform, code, trusted, paired, in_sync_whitelist)| {
                let local_ver = local.version.clone();
                let local_ch = local.channel.clone();
                let queued_for_delivery = queued.contains(&ep_id.to_string());
                async move {
                    let ep_str = ep_id.to_string();
                    match self.connect_presence_for_version(ep_id, &code).await {
                        Ok(conn) => match ask_version_info(&conn).await {
                            Ok(Some(info)) => {
                                self.host.version_sync.record_peer_info(&ep_str, info.clone());
                                let status = compare_peer_version(
                                    &local_ver,
                                    &local_ch,
                                    &info.version,
                                    &info.channel,
                                );
                                let manual_update_hint = if matches!(
                                    status,
                                    VersionCompareStatus::Behind
                                        | VersionCompareStatus::ChannelMismatch
                                ) || info.portable
                                    || matches!(info.mode.as_str(), "daemon" | "cli")
                                {
                                    Some(cli_update_hint_for(
                                        &info.platform,
                                        Some(&info.mode),
                                        &local_ch,
                                        info.portable,
                                    ))
                                } else {
                                    None
                                };
                                FleetPeerVersionView {
                                    endpoint_id: ep_str,
                                    name,
                                    platform: info.platform,
                                    trusted,
                                    paired,
                                    online: true,
                                    in_sync_whitelist,
                                    version: Some(info.version),
                                    channel: Some(info.channel),
                                    arch: Some(info.arch),
                                    mode: Some(info.mode),
                                    portable: Some(info.portable),
                                    sync_role: info.sync_role,
                                    update_policy: Some(info.update_policy),
                                    status,
                                    queued_for_delivery,
                                    manual_update_hint,
                                }
                            }
                            Ok(None) => FleetPeerVersionView {
                                endpoint_id: ep_str,
                                name,
                                platform: platform.clone(),
                                trusted,
                                paired,
                                online: true,
                                in_sync_whitelist,
                                version: None,
                                channel: None,
                                arch: None,
                                mode: None,
                                portable: None,
                                sync_role: None,
                                update_policy: None,
                                status: VersionCompareStatus::UnsupportedLegacy,
                                queued_for_delivery,
                                manual_update_hint: Some(cli_update_hint_for(
                                    &platform,
                                    None,
                                    &local_ch,
                                    false,
                                )),
                            },
                            Err(_) => FleetPeerVersionView {
                                endpoint_id: ep_str,
                                name,
                                platform,
                                trusted,
                                paired,
                                online: false,
                                in_sync_whitelist,
                                version: None,
                                channel: None,
                                arch: None,
                                mode: None,
                                portable: None,
                                sync_role: None,
                                update_policy: None,
                                status: VersionCompareStatus::Offline,
                                queued_for_delivery,
                                manual_update_hint: None,
                            },
                        },
                        Err(PresenceState::OldVersion) => FleetPeerVersionView {
                            endpoint_id: ep_str,
                            name,
                            platform: platform.clone(),
                            trusted,
                            paired,
                            online: true,
                            in_sync_whitelist,
                            version: None,
                            channel: None,
                            arch: None,
                            mode: None,
                            portable: None,
                            sync_role: None,
                            update_policy: None,
                            status: VersionCompareStatus::UnsupportedLegacy,
                            queued_for_delivery,
                            manual_update_hint: Some(cli_update_hint_for(
                                &platform,
                                None,
                                &local_ch,
                                false,
                            )),
                        },
                        Err(_) => FleetPeerVersionView {
                            endpoint_id: ep_str,
                            name,
                            platform,
                            trusted,
                            paired,
                            online: false,
                            in_sync_whitelist,
                            version: None,
                            channel: None,
                            arch: None,
                            mode: None,
                            portable: None,
                            sync_role: None,
                            update_policy: None,
                            status: VersionCompareStatus::Offline,
                            queued_for_delivery,
                            manual_update_hint: None,
                        },
                    }
                }
            },
        ))
        .await;
        views.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.endpoint_id.cmp(&b.endpoint_id)));
        views
    }

    /// 由锚点机／主控机向目标设备或选定范围内的已知／受信子设备推送版本更新提醒（仅通知，不自动安装）。
    pub async fn push_version_update_notice(
        &self,
        target: Option<String>,
        scope: crate::version_sync::FleetNotifyScope,
        message: Option<String>,
        force: bool,
        allow_channel_mismatch: bool,
        queue_offline: bool,
    ) -> Result<Vec<crate::version_sync::PeerNotifyDeliveryResult>> {
        self.deliver_fleet_version_action(
            target,
            scope,
            message,
            force,
            allow_channel_mismatch,
            queue_offline,
            false,
            false,
        )
        .await
    }

    /// 由主控机／锚点机发起一键远程更新（先发送 `trigger_apply` 触发新版官方签名自动更新；
    /// 若对端为旧版未支持自动响应，则经 P2P 通道执行「只认官方 Release + 校验 SHA256SUMS」的引导更新；
    /// 若对端显式设置为 `notify`/`ignore`，严格尊重其本机策略）。
    #[allow(clippy::too_many_arguments)]
    pub async fn remote_update_fleet(
        &self,
        target: Option<String>,
        scope: crate::version_sync::FleetNotifyScope,
        message: Option<String>,
        force: bool,
        allow_channel_mismatch: bool,
        queue_offline: bool,
        allow_exec_fallback: bool,
        notify_only: bool,
    ) -> Result<Vec<crate::version_sync::PeerNotifyDeliveryResult>> {
        self.deliver_fleet_version_action(
            target,
            scope,
            message,
            force,
            allow_channel_mismatch,
            queue_offline,
            !notify_only,
            allow_exec_fallback && !notify_only,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver_fleet_version_action(
        &self,
        target: Option<String>,
        scope: crate::version_sync::FleetNotifyScope,
        message: Option<String>,
        force: bool,
        allow_channel_mismatch: bool,
        queue_offline: bool,
        trigger_apply: bool,
        allow_exec_fallback: bool,
    ) -> Result<Vec<crate::version_sync::PeerNotifyDeliveryResult>> {
        use std::collections::BTreeSet;
        use crate::presence::{ask_version_info, send_version_update_notice};
        use crate::version_sync::{
            NotifyDeliveryOutcome, PeerNotifyDeliveryResult, VersionCompareStatus,
            VersionUpdateAckStatus, VersionUpdateNotice, cli_update_hint_for, compare_peer_version,
            sanitize_notice_message,
        };

        let local = self
            .host
            .version_sync
            .local_info(self.external_sync.role_string_if_enabled());
        if crate::version_sync::SemVer::parse(&local.version).is_err() {
            bail!("本机当前版本号无效（{}），无法发起版本更新推送", local.version);
        }

        let candidates: Vec<(EndpointId, String, String, String)> = match target
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(q) => {
                let dev = match self.find_device(q) {
                    Ok(dev) => dev,
                    Err(err) => {
                        if let Ok(ep_id) = q.parse::<EndpointId>()
                            && self.external_sync.is_peer_revoked(&ep_id.to_string())
                        {
                            return Ok(vec![PeerNotifyDeliveryResult {
                                endpoint_id: ep_id.to_string(),
                                name: ep_id.fmt_short().to_string(),
                                outcome: NotifyDeliveryOutcome::RejectedNotTrusted,
                                peer_version: None,
                                peer_channel: None,
                                detail: Some("设备已在同步安全名单中被撤销，已跳过推送".into()),
                            }]);
                        }
                        return Err(err);
                    }
                };
                let ep_id: EndpointId = dev.endpoint_id.parse().map_err(|_| anyhow!("设备公钥格式无效"))?;
                if ep_id == self.id() {
                    bail!("不能向本机自己推送版本更新通知");
                }
                vec![(
                    ep_id,
                    dev.name,
                    dev.platform,
                    dev.code.unwrap_or_default(),
                )]
            }
            None => self
                .collect_version_candidates(scope)
                .into_iter()
                .map(|(id, name, platform, code, ..)| (id, name, platform, code))
                .collect(),
        };

        if candidates.is_empty() {
            return Ok(Vec::new());
        }

        let sender_role = if self.external_sync.is_anchor_active() {
            "anchor".to_string()
        } else {
            "controller".to_string()
        };
        let sanitized_msg = sanitize_notice_message(message.as_deref());
        let notice_id = format!("vn-{}-{:08x}", now_secs(), rand::random::<u32>());
        let template_notice = VersionUpdateNotice {
            notice_id: notice_id.clone(),
            sender_endpoint_id: self.id().to_string(),
            sender_name: self.me.name.clone(),
            sender_role: sender_role.clone(),
            target_version: local.version.clone(),
            target_channel: local.channel.clone(),
            message: sanitized_msg.clone(),
            sent_at: now_secs(),
            force,
            allow_channel_mismatch,
            trigger_apply,
        };

        let results = futures_util::future::join_all(candidates.into_iter().map(
            |(ep_id, name, platform, code)| {
                let notice = template_notice.clone();
                let local_ver = local.version.clone();
                let local_ch = local.channel.clone();
                async move {
                    let ep_str = ep_id.to_string();
                    if self.external_sync.is_peer_revoked(&ep_str) {
                        return PeerNotifyDeliveryResult {
                            endpoint_id: ep_str,
                            name,
                            outcome: NotifyDeliveryOutcome::RejectedNotTrusted,
                            peer_version: None,
                            peer_channel: None,
                            detail: Some("设备已在同步安全名单中被撤销，已跳过推送".into()),
                        };
                    }
                    let conn = match self.connect_presence_for_version(ep_id, &code).await {
                        Ok(c) => c,
                        Err(PresenceState::OldVersion) => {
                            if trigger_apply && allow_exec_fallback {
                                return self
                                    .fallback_remote_exec_update(
                                        &ep_str,
                                        &name,
                                        &platform,
                                        &code,
                                        None,
                                        false,
                                        None,
                                        &local_ch,
                                        &local_ver,
                                        true,
                                        false,
                                    )
                                    .await;
                            }
                            return PeerNotifyDeliveryResult {
                                endpoint_id: ep_str,
                                name,
                                outcome: NotifyDeliveryOutcome::UnsupportedLegacy,
                                peer_version: None,
                                peer_channel: None,
                                detail: Some(cli_update_hint_for(&platform, None, &local_ch, false)),
                            };
                        }
                        Err(_) => {
                            return PeerNotifyDeliveryResult {
                                endpoint_id: ep_str,
                                name,
                                outcome: if queue_offline {
                                    NotifyDeliveryOutcome::OfflineQueued
                                } else {
                                    NotifyDeliveryOutcome::OfflineSkipped
                                },
                                peer_version: None,
                                peer_channel: None,
                                detail: if queue_offline {
                                    Some("设备当前离线，已排队将在上线探测时自动补发".into())
                                } else {
                                    Some("设备当前离线".into())
                                },
                            };
                        }
                    };

                    let peer_info = match ask_version_info(&conn).await {
                        Ok(Some(info)) => {
                            self.host.version_sync.record_peer_info(&ep_str, info.clone());
                            let cmp = compare_peer_version(
                                &local_ver,
                                &local_ch,
                                &info.version,
                                &info.channel,
                            );
                            match cmp {
                                VersionCompareStatus::UpToDate if !force => {
                                    return PeerNotifyDeliveryResult {
                                        endpoint_id: ep_str,
                                        name,
                                        outcome: NotifyDeliveryOutcome::AlreadyUpToDate,
                                        peer_version: Some(info.version),
                                        peer_channel: Some(info.channel),
                                        detail: Some("版本已与本机一致".into()),
                                    };
                                }
                                VersionCompareStatus::Ahead => {
                                    return PeerNotifyDeliveryResult {
                                        endpoint_id: ep_str,
                                        name,
                                        outcome: NotifyDeliveryOutcome::Ahead,
                                        peer_version: Some(info.version),
                                        peer_channel: Some(info.channel),
                                        detail: Some("对端版本高于本机，严禁降级".into()),
                                    };
                                }
                                VersionCompareStatus::ChannelMismatch if !allow_channel_mismatch => {
                                    return PeerNotifyDeliveryResult {
                                        endpoint_id: ep_str,
                                        name,
                                        outcome: NotifyDeliveryOutcome::ChannelMismatch,
                                        peer_version: Some(info.version.clone()),
                                        peer_channel: Some(info.channel.clone()),
                                        detail: Some(format!(
                                            "通道不一致（本机 {local_ch}，对端 {}）；可改用对应通道版本或传 --allow-channel-mismatch 仅作提醒",
                                            info.channel
                                        )),
                                    };
                                }
                                _ => {}
                            }
                            Some(info)
                        }
                        Ok(None) => {
                            if trigger_apply && allow_exec_fallback {
                                return self
                                    .fallback_remote_exec_update(
                                        &ep_str,
                                        &name,
                                        &platform,
                                        &code,
                                        None,
                                        false,
                                        None,
                                        &local_ch,
                                        &local_ver,
                                        true,
                                        false,
                                    )
                                    .await;
                            }
                            return PeerNotifyDeliveryResult {
                                endpoint_id: ep_str,
                                name,
                                outcome: NotifyDeliveryOutcome::UnsupportedLegacy,
                                peer_version: None,
                                peer_channel: None,
                                detail: Some(cli_update_hint_for(&platform, None, &local_ch, false)),
                            };
                        }
                        Err(e) => {
                            return PeerNotifyDeliveryResult {
                                endpoint_id: ep_str,
                                name,
                                outcome: NotifyDeliveryOutcome::Failed,
                                peer_version: None,
                                peer_channel: None,
                                detail: Some(format!("{e:#}")),
                            };
                        }
                    };

                    match send_version_update_notice(&conn, notice).await {
                        Ok(None) => {
                            let eff_plat = peer_info
                                .as_ref()
                                .map(|i| i.platform.as_str())
                                .unwrap_or(&platform);
                            let eff_mode = peer_info.as_ref().map(|i| i.mode.as_str());
                            let eff_portable = peer_info.as_ref().is_some_and(|i| i.portable);
                            if trigger_apply
                                && allow_exec_fallback
                                && peer_info.as_ref().is_none_or(|i| i.channel == local_ch)
                            {
                                return self
                                    .fallback_remote_exec_update(
                                        &ep_str,
                                        &name,
                                        eff_plat,
                                        &code,
                                        eff_mode,
                                        eff_portable,
                                        peer_info.as_ref(),
                                        &local_ch,
                                        &local_ver,
                                        true,
                                        false,
                                    )
                                    .await;
                            }
                            PeerNotifyDeliveryResult {
                                endpoint_id: ep_str,
                                name,
                                outcome: NotifyDeliveryOutcome::UnsupportedLegacy,
                                peer_version: peer_info.as_ref().map(|i| i.version.clone()),
                                peer_channel: peer_info.as_ref().map(|i| i.channel.clone()),
                                detail: Some(cli_update_hint_for(&platform, None, &local_ch, false)),
                            }
                        }
                        Ok(Some(ack)) => {
                            // 对端是旧版 canary（如 canary.27）：
                            // - 要么能收到通知回 Notified，但不认识 trigger_apply；
                            // - 要么对方只配对（paired）尚未加入 trusted.json 而回 RejectedNotTrusted（非撤销）。
                            // 渠道一致且允许 exec 兼容路径时，尝试走官方源引导器触发升级。
                            let peer_allows_legacy_fallback = !ack
                                .detail
                                .as_deref()
                                .is_some_and(|d| d.contains("撤销"))
                                && !peer_info.as_ref().is_some_and(|i| {
                                    i.update_policy
                                        == crate::version_sync::UpdateNoticePolicy::Ignore
                                });
                            let legacy_ack_without_apply = trigger_apply
                                && allow_exec_fallback
                                && peer_info.as_ref().is_none_or(|i| i.channel == local_ch)
                                && (ack.status == VersionUpdateAckStatus::Notified
                                    || (ack.status == VersionUpdateAckStatus::RejectedNotTrusted
                                        && peer_allows_legacy_fallback));
                            if legacy_ack_without_apply {
                                let eff_plat = peer_info
                                    .as_ref()
                                    .map(|i| i.platform.as_str())
                                    .unwrap_or(&platform);
                                let eff_mode = peer_info.as_ref().map(|i| i.mode.as_str());
                                let eff_portable = peer_info.as_ref().is_some_and(|i| i.portable)
                                    || ack.portable;
                                let preserve_rejected =
                                    ack.status == VersionUpdateAckStatus::RejectedNotTrusted;
                                return self
                                    .fallback_remote_exec_update(
                                        &ep_str,
                                        &name,
                                        eff_plat,
                                        &code,
                                        eff_mode,
                                        eff_portable,
                                        peer_info.as_ref(),
                                        &local_ch,
                                        &local_ver,
                                        false,
                                        preserve_rejected,
                                    )
                                    .await;
                            }
                            let outcome = match ack.status {
                                VersionUpdateAckStatus::UpdateStarted => {
                                    NotifyDeliveryOutcome::UpdateStarted
                                }
                                VersionUpdateAckStatus::ManualRequired => {
                                    NotifyDeliveryOutcome::ManualRequired
                                }
                                VersionUpdateAckStatus::Notified => NotifyDeliveryOutcome::Notified,
                                VersionUpdateAckStatus::AlreadyUpToDate => {
                                    NotifyDeliveryOutcome::AlreadyUpToDate
                                }
                                VersionUpdateAckStatus::Dismissed => NotifyDeliveryOutcome::Dismissed,
                                VersionUpdateAckStatus::PolicyIgnored => {
                                    NotifyDeliveryOutcome::PolicyIgnored
                                }
                                VersionUpdateAckStatus::ChannelMismatch => {
                                    NotifyDeliveryOutcome::ChannelMismatch
                                }
                                VersionUpdateAckStatus::RejectedNotTrusted => {
                                    NotifyDeliveryOutcome::RejectedNotTrusted
                                }
                                VersionUpdateAckStatus::RateLimited => {
                                    NotifyDeliveryOutcome::RateLimited
                                }
                                VersionUpdateAckStatus::RejectedInvalid => {
                                    NotifyDeliveryOutcome::Failed
                                }
                            };
                            PeerNotifyDeliveryResult {
                                endpoint_id: ep_str,
                                name,
                                outcome,
                                peer_version: (!ack.current_version.is_empty())
                                    .then_some(ack.current_version),
                                peer_channel: (!ack.current_channel.is_empty())
                                    .then_some(ack.current_channel),
                                detail: ack.detail,
                            }
                        }
                        Err(e) => PeerNotifyDeliveryResult {
                            endpoint_id: ep_str,
                            name,
                            outcome: NotifyDeliveryOutcome::Failed,
                            peer_version: None,
                            peer_channel: None,
                            detail: Some(format!("{e:#}")),
                        },
                    }
                }
            },
        ))
        .await;

        let mut pending_eps = BTreeSet::new();
        let mut delivered_eps = BTreeSet::new();
        for r in &results {
            match r.outcome {
                NotifyDeliveryOutcome::OfflineQueued => {
                    pending_eps.insert(r.endpoint_id.clone());
                }
                NotifyDeliveryOutcome::UpdateStarted
                | NotifyDeliveryOutcome::ManualRequired
                | NotifyDeliveryOutcome::Notified
                | NotifyDeliveryOutcome::AlreadyUpToDate
                | NotifyDeliveryOutcome::Ahead
                | NotifyDeliveryOutcome::Dismissed
                | NotifyDeliveryOutcome::PolicyIgnored => {
                    delivered_eps.insert(r.endpoint_id.clone());
                }
                _ => {}
            }
        }
        if queue_offline || !delivered_eps.is_empty() {
            let _ = self.host.version_sync.record_queued_fleet_notice(
                notice_id,
                sender_role,
                sanitized_msg,
                force,
                allow_channel_mismatch,
                trigger_apply,
                pending_eps,
                delivered_eps,
            );
        }

        Ok(results)
    }

    #[cfg(feature = "host")]
    #[allow(clippy::too_many_arguments)]
    async fn fallback_remote_exec_update(
        &self,
        ep_str: &str,
        name: &str,
        platform: &str,
        code: &str,
        mode_hint: Option<&str>,
        portable: bool,
        peer_info: Option<&crate::version_sync::PeerVersionInfo>,
        local_ch: &str,
        local_ver: &str,
        is_legacy_proto: bool,
        preserve_rejected_not_trusted: bool,
    ) -> crate::version_sync::PeerNotifyDeliveryResult {
        use crate::remote_update::{RemoteExecOutcome, run_remote_exec_updater};
        use crate::version_sync::{NotifyDeliveryOutcome, PeerNotifyDeliveryResult};

        let known = KnownDevice {
            endpoint_id: ep_str.to_string(),
            name: name.to_string(),
            platform: platform.to_string(),
            code: (!code.is_empty()).then(|| code.to_string()),
            state: None,
            path: None,
            lan: false,
            paired: Some(true),
        };
        let peer_version = peer_info.map(|i| i.version.clone());
        let peer_channel = peer_info.map(|i| i.channel.clone());

        let remote = match self.remote_for(&known).await {
            Ok(r) => r,
            Err(e) => {
                return PeerNotifyDeliveryResult {
                    endpoint_id: ep_str.to_string(),
                    name: name.to_string(),
                    outcome: if preserve_rejected_not_trusted {
                        NotifyDeliveryOutcome::RejectedNotTrusted
                    } else if is_legacy_proto {
                        NotifyDeliveryOutcome::UnsupportedLegacy
                    } else {
                        NotifyDeliveryOutcome::Notified
                    },
                    peer_version,
                    peer_channel,
                    detail: Some(if preserve_rejected_not_trusted {
                        format!("对端未将本机加入受信且远程执行通道不可用：{e:#}")
                    } else {
                        format!("远程自动升级通道连接失败（{e:#}）；已降级保留更新通知")
                    }),
                };
            }
        };

        match run_remote_exec_updater(&remote, platform, mode_hint, local_ch, local_ver, portable)
            .await
        {
            Ok(RemoteExecOutcome::Started { detail, .. }) => PeerNotifyDeliveryResult {
                endpoint_id: ep_str.to_string(),
                name: name.to_string(),
                outcome: NotifyDeliveryOutcome::UpdateStarted,
                peer_version,
                peer_channel,
                detail: Some(detail),
            },
            Ok(RemoteExecOutcome::AlreadyUpToDate { detail }) => PeerNotifyDeliveryResult {
                endpoint_id: ep_str.to_string(),
                name: name.to_string(),
                outcome: NotifyDeliveryOutcome::AlreadyUpToDate,
                peer_version,
                peer_channel,
                detail: Some(detail),
            },
            Ok(RemoteExecOutcome::ManualRequired { detail }) => PeerNotifyDeliveryResult {
                endpoint_id: ep_str.to_string(),
                name: name.to_string(),
                outcome: NotifyDeliveryOutcome::ManualRequired,
                peer_version,
                peer_channel,
                detail: Some(detail),
            },
            Err(e) => PeerNotifyDeliveryResult {
                endpoint_id: ep_str.to_string(),
                name: name.to_string(),
                outcome: if preserve_rejected_not_trusted {
                    NotifyDeliveryOutcome::RejectedNotTrusted
                } else {
                    NotifyDeliveryOutcome::Failed
                },
                peer_version,
                peer_channel,
                detail: Some(format!("{e:#}")),
            },
        }
    }

    #[cfg(not(feature = "host"))]
    #[allow(clippy::too_many_arguments)]
    async fn fallback_remote_exec_update(
        &self,
        ep_str: &str,
        name: &str,
        platform: &str,
        _code: &str,
        mode_hint: Option<&str>,
        portable: bool,
        peer_info: Option<&crate::version_sync::PeerVersionInfo>,
        local_ch: &str,
        _local_ver: &str,
        _is_legacy_proto: bool,
        _preserve_rejected_not_trusted: bool,
    ) -> crate::version_sync::PeerNotifyDeliveryResult {
        use crate::version_sync::{
            NotifyDeliveryOutcome, PeerNotifyDeliveryResult, cli_update_hint_for,
        };
        PeerNotifyDeliveryResult {
            endpoint_id: ep_str.to_string(),
            name: name.to_string(),
            outcome: NotifyDeliveryOutcome::ManualRequired,
            peer_version: peer_info.map(|i| i.version.clone()),
            peer_channel: peer_info.map(|i| i.channel.clone()),
            detail: Some(cli_update_hint_for(
                platform,
                mode_hint,
                local_ch,
                portable,
            )),
        }
    }

    async fn deliver_queued_notice_to_peer(&self, ep_id: EndpointId, conn: Connection) {
        use crate::presence::{ask_version_info, send_version_update_notice};
        use crate::version_sync::{
            VersionCompareStatus, VersionUpdateAckStatus, VersionUpdateNotice, compare_peer_version,
        };

        let ep_str = ep_id.to_string();
        let Some(queued) = self.host.version_sync.take_due_offline_notice_for(&ep_str) else {
            return;
        };
        if !self.host.is_hop_peer_trusted(&ep_id)
            || self.external_sync.is_peer_revoked(&ep_str)
        {
            self.host.version_sync.mark_queued_delivered(&ep_str, true);
            return;
        }
        match ask_version_info(&conn).await {
            Ok(Some(info)) => {
                self.host.version_sync.record_peer_info(&ep_str, info.clone());
                let cmp = compare_peer_version(
                    &queued.target_version,
                    &queued.target_channel,
                    &info.version,
                    &info.channel,
                );
                if cmp == VersionCompareStatus::Ahead
                    || (cmp == VersionCompareStatus::UpToDate && !queued.force)
                {
                    self.host.version_sync.mark_queued_delivered(&ep_str, false);
                    return;
                }
                if cmp == VersionCompareStatus::ChannelMismatch && !queued.allow_channel_mismatch {
                    self.host.version_sync.mark_queued_delivered(&ep_str, true);
                    return;
                }
                let notice = VersionUpdateNotice {
                    notice_id: queued.notice_id,
                    sender_endpoint_id: self.id().to_string(),
                    sender_name: self.me.name.clone(),
                    sender_role: queued.sender_role,
                    target_version: queued.target_version,
                    target_channel: queued.target_channel,
                    message: queued.message,
                    sent_at: now_secs(),
                    force: queued.force,
                    allow_channel_mismatch: queued.allow_channel_mismatch,
                    trigger_apply: queued.trigger_apply,
                };
                if let Ok(Some(ack)) = send_version_update_notice(&conn, notice).await
                    && matches!(
                        ack.status,
                        VersionUpdateAckStatus::UpdateStarted
                            | VersionUpdateAckStatus::ManualRequired
                            | VersionUpdateAckStatus::Notified
                            | VersionUpdateAckStatus::AlreadyUpToDate
                            | VersionUpdateAckStatus::Dismissed
                            | VersionUpdateAckStatus::PolicyIgnored
                            | VersionUpdateAckStatus::ChannelMismatch
                    )
                {
                    self.host.version_sync.mark_queued_delivered(&ep_str, false);
                }
            }
            Ok(None) => {
                self.host.version_sync.mark_queued_delivered(&ep_str, true);
            }
            Err(_) => {}
        }
    }

    async fn connect_presence_for_version(
        &self,
        ep_id: EndpointId,
        code: &str,
    ) -> Result<Connection, PresenceState> {
        if let Some(conn) = self.prober.connection_for(&ep_id) {
            return Ok(conn);
        }
        let ep_str = ep_id.to_string();
        if let Some(addr) = self.external_sync.registered_peer_addr(&ep_str) {
            return match tokio::time::timeout(
                Duration::from_secs(6),
                crate::presence::connect(&self.endpoint, addr),
            )
            .await
            {
                Ok(Ok(conn)) => {
                    self.prober.cache_connection(ep_id, conn.clone());
                    Ok(conn)
                }
                Ok(Err(crate::presence::ProbeError::OldVersion)) => Err(PresenceState::OldVersion),
                _ => Err(PresenceState::Offline),
            };
        }
        if self.config.offline {
            return Err(PresenceState::Offline);
        }
        match tokio::time::timeout(
            Duration::from_secs(6),
            self.prober.ensure_connection(ep_id, code),
        )
        .await
        {
            Ok(res) => res,
            Err(_) => Err(PresenceState::Offline),
        }
    }

    fn collect_version_candidates(
        &self,
        scope: crate::version_sync::FleetNotifyScope,
    ) -> Vec<(EndpointId, String, String, String, bool, bool, bool)> {
        use std::collections::BTreeSet;
        let self_id = self.id();
        let allowed_set: BTreeSet<String> =
            self.external_sync.allowed_peer_ids().into_iter().collect();

        let mut by_id: HashMap<EndpointId, (String, String, String, bool, bool)> = HashMap::new();
        let mut upsert = |raw_id: &str, name: &str, platform: &str, code: &str, trusted: bool, paired: bool| {
            let Ok(ep_id) = raw_id.parse::<EndpointId>() else {
                return;
            };
            if ep_id == self_id {
                return;
            }
            by_id
                .entry(ep_id)
                .and_modify(|e| {
                    if e.0.is_empty() && !name.is_empty() {
                        e.0 = name.to_string();
                    }
                    if e.1.is_empty() && !platform.is_empty() {
                        e.1 = platform.to_string();
                    }
                    if e.2.is_empty() && !code.is_empty() {
                        e.2 = code.to_string();
                    }
                    e.3 |= trusted;
                    e.4 |= paired;
                })
                .or_insert_with(|| {
                    (
                        name.to_string(),
                        platform.to_string(),
                        code.to_string(),
                        trusted,
                        paired,
                    )
                });
        };

        for (id, dev) in self.host.trust.list() {
            upsert(&id, &dev.name, &dev.platform, "", true, false);
        }
        for (id, dev) in self.host.paired.list() {
            upsert(&id, &dev.name, &dev.platform, "", false, true);
        }
        for d in self.recent.list() {
            if !self.recent.is_forgotten(&d.endpoint_id) {
                upsert(&d.endpoint_id, &d.name, &d.platform, &d.code, false, false);
            }
        }
        for (id, dev) in self.host.connected.list() {
            if !self.recent.is_forgotten(&id) {
                upsert(&id, &dev.name, &dev.platform, "", false, false);
            }
        }
        for (ep_id, _, _) in self.prober.live_connections() {
            if !self.recent.is_forgotten(&ep_id.to_string()) {
                upsert(&ep_id.to_string(), "", "", "", false, false);
            }
        }
        for n in self.nearby() {
            if !self.recent.is_forgotten(&n.endpoint_id) {
                upsert(&n.endpoint_id, &n.name, &n.platform, "", false, false);
            }
        }

        let mut out = Vec::new();
        for (ep_id, (name, platform, code, trusted, paired)) in by_id {
            let ep_str = ep_id.to_string();
            let in_whitelist = allowed_set.contains(&ep_str);
            let revoked = self.external_sync.is_peer_revoked(&ep_str);
            let keep = match scope {
                crate::version_sync::FleetNotifyScope::Trusted => trusted && !revoked,
                crate::version_sync::FleetNotifyScope::AnchorPeers => in_whitelist && !revoked,
                crate::version_sync::FleetNotifyScope::AllKnown => !revoked,
            };
            if keep {
                out.push((
                    ep_id,
                    if name.is_empty() {
                        ep_id.fmt_short().to_string()
                    } else {
                        name
                    },
                    platform,
                    code,
                    trusted,
                    paired,
                    in_whitelist,
                ));
            }
        }
        out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    /// 可选子模块宿主入口
    pub fn modules(&self) -> &Arc<crate::modules::ModuleHost> {
        &self.host.modules
    }

    /// 跨机 Agent 配额总览（需先启用 `ModuleId::AgentQuota`；关闭态下零扫描、零子进程、零网络探针）。
    pub async fn quota_overview(
        &self,
        include_remote: bool,
        refresh: bool,
        trigger: crate::agent_quota::RefreshTrigger,
        provider_filter: Option<&str>,
    ) -> Result<crate::agent_quota::QuotaOverview> {
        let module_enabled = self.host.modules.is_enabled(crate::modules::ModuleId::AgentQuota);
        let config = self.host.agent_quota.config();
        if !module_enabled {
            return Ok(crate::agent_quota::QuotaOverview::disabled(config));
        }

        let (mut snapshots, config, mut refresh_outcome) = self
            .host
            .agent_quota
            .local_snapshots(refresh, trigger, provider_filter)
            .await?;

        let mut peers = Vec::new();
        if include_remote {
            let candidates = self.collect_quota_peer_candidates();
            let filter_norm = provider_filter.map(crate::agent_quota::guard::normalize_provider_name);
            let provider_owned = provider_filter.map(str::to_string);
            let results = futures_util::future::join_all(candidates.into_iter().map(
                |(ep_id, name, platform, code)| {
                    let pf = provider_owned.clone();
                    async move {
                        self.fetch_remote_peer_quota(
                            ep_id,
                            name,
                            platform,
                            code,
                            refresh,
                            trigger,
                            pf.as_deref(),
                        )
                        .await
                    }
                },
            ))
            .await;

            for (status, mut peer_snaps, peer_outcome) in results {
                if let Some(ref f) = filter_norm {
                    peer_snaps.retain(|s| s.agent_kind == *f);
                }
                if peer_outcome.attempted {
                    refresh_outcome.attempted = true;
                }
                for reason in peer_outcome.skipped_reasons {
                    refresh_outcome
                        .skipped_reasons
                        .push(format!("{}:{reason}", status.device_name));
                }
                snapshots.extend(peer_snaps);
                peers.push(status);
            }
        }

        Ok(crate::agent_quota::QuotaOverview {
            module_enabled: true,
            generated_at: now_secs(),
            config,
            snapshots,
            peers,
            refresh_outcome,
        })
    }

    /// 在已有 `ALPN_PRESENCE` 连接上发送 `agent_quota` 按需探针；对方未启用或旧版不认时返回 `Ok(None)`。
    pub async fn query_peer_quota_on_conn(
        &self,
        conn: &Connection,
        refresh_passive: bool,
    ) -> Result<(
        crate::presence::ModuleProbeAnswer,
        Option<crate::agent_quota::AgentQuotaProbeResponse>,
    )> {
        let req_payload = serde_json::to_value(crate::agent_quota::AgentQuotaProbeRequest {
            v: crate::agent_quota::QUOTA_PROBE_PROTOCOL_VERSION,
            action: "snapshots".to_string(),
            refresh_passive,
        })?;
        match crate::presence::ask_module_probe(
            conn,
            crate::modules::ModuleId::AgentQuota,
            Some(req_payload),
        )
        .await?
        {
            None => Ok((
                crate::presence::ModuleProbeAnswer::Disabled,
                None,
            )),
            Some(crate::presence::ModuleProbeAnswer::Available { payload: Some(val) }) => {
                let parsed: crate::agent_quota::AgentQuotaProbeResponse = serde_json::from_value(val)?;
                Ok((
                    crate::presence::ModuleProbeAnswer::Available { payload: None },
                    Some(parsed),
                ))
            }
            Some(crate::presence::ModuleProbeAnswer::Available { payload: None }) => Ok((
                crate::presence::ModuleProbeAnswer::Available { payload: None },
                None,
            )),
            Some(other) => Ok((other, None)),
        }
    }

    fn collect_quota_peer_candidates(&self) -> Vec<(EndpointId, String, String, String)> {
        let mut by_id: HashMap<EndpointId, (String, String, String)> = HashMap::new();
        let self_id = self.id();

        let mut push = |raw_id: &str, name: &str, platform: &str, code: &str| {
            if self.recent.is_forgotten(raw_id) {
                return;
            }
            let Ok(ep_id) = raw_id.parse::<EndpointId>() else {
                return;
            };
            if ep_id == self_id {
                return;
            }
            if matches!(platform, "android" | "ios" | "harmonyos")
                && self.prober.connection_for(&ep_id).is_none()
            {
                return;
            }
            by_id
                .entry(ep_id)
                .and_modify(|existing| {
                    if existing.2.is_empty() && !code.is_empty() {
                        existing.2 = code.to_string();
                    }
                    if existing.1.is_empty() && !platform.is_empty() {
                        existing.1 = platform.to_string();
                    }
                    if existing.0.is_empty() && !name.is_empty() {
                        existing.0 = name.to_string();
                    }
                })
                .or_insert_with(|| (name.to_string(), platform.to_string(), code.to_string()));
        };

        for d in self.recent.list() {
            push(&d.endpoint_id, &d.name, &d.platform, &d.code);
        }
        for (id, dev) in self
            .host
            .trust
            .list()
            .into_iter()
            .chain(self.host.paired.list())
            .chain(self.host.connected.list())
        {
            push(&id, &dev.name, &dev.platform, "");
        }
        for (ep_id, _, _) in self.prober.live_connections() {
            if ep_id != self_id {
                by_id.entry(ep_id).or_insert_with(|| (ep_id.fmt_short().to_string(), String::new(), String::new()));
            }
        }

        let mut out: Vec<(EndpointId, String, String, String)> = by_id
            .into_iter()
            .map(|(id, (name, platform, code))| (id, name, platform, code))
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    async fn connect_presence_for_quota(
        &self,
        ep_id: EndpointId,
        code: &str,
    ) -> Result<Connection, PresenceState> {
        if let Some(conn) = self.prober.connection_for(&ep_id) {
            return Ok(conn);
        }
        let ep_str = ep_id.to_string();
        if let Some(addr) = self.external_sync.registered_peer_addr(&ep_str) {
            return match tokio::time::timeout(
                Duration::from_secs(8),
                crate::presence::connect(&self.endpoint, addr),
            )
            .await
            {
                Ok(Ok(conn)) => {
                    self.prober.cache_connection(ep_id, conn.clone());
                    Ok(conn)
                }
                Ok(Err(crate::presence::ProbeError::OldVersion)) => Err(PresenceState::OldVersion),
                _ => Err(PresenceState::Offline),
            };
        }
        if self.config.offline {
            return Err(PresenceState::Offline);
        }
        match tokio::time::timeout(
            Duration::from_secs(10),
            self.prober.ensure_connection(ep_id, code),
        )
        .await
        {
            Ok(res) => res,
            Err(_) => Err(PresenceState::Offline),
        }
    }

    /// 对受信远端设备的 `agent_quota` 子模块发起受控操作（启用模块、授权探针、手动刷新、解除熔断）。
    pub async fn remote_quota_control(
        &self,
        target: &str,
        action: crate::agent_quota::RemoteQuotaControlAction,
    ) -> Result<crate::agent_quota::RemoteQuotaControlResult> {
        use crate::agent_quota::sanitize_snapshots;
        use crate::presence::{RemoteQuotaControlAnswer, send_remote_quota_control};

        let dev = self.find_device(target)?;
        let ep_id: EndpointId = dev
            .endpoint_id
            .parse()
            .map_err(|_| anyhow!("设备公钥格式无效"))?;
        if ep_id == self.id() {
            bail!("请直接在本机操作，无需远程控制自己");
        }
        if self.external_sync.is_peer_revoked(&dev.endpoint_id) {
            bail!("设备「{}」已在同步安全名单中被撤销", dev.name);
        }

        let conn = match self
            .connect_presence_for_quota(ep_id, dev.code.as_deref().unwrap_or(""))
            .await
        {
            Ok(c) => c,
            Err(PresenceState::OldVersion) => {
                bail!(
                    "设备「{}」运行旧版 P2PCLI，暂不支持远程管理配额模块，请先更新至最新 Canary",
                    dev.name
                );
            }
            Err(_) => bail!("设备「{}」当前离线或不可达", dev.name),
        };

        match send_remote_quota_control(&conn, action).await? {
            None => bail!(
                "设备「{}」运行旧版 P2PCLI，暂不支持远程管理配额模块，请先更新至最新 Canary",
                dev.name
            ),
            Some(RemoteQuotaControlAnswer::NotTrusted) => {
                bail!(
                    "对方设备「{}」尚未与本机完成配对／互信（或运行旧版仅支持 trust），已拒绝远程配额控制",
                    dev.name
                );
            }
            Some(RemoteQuotaControlAnswer::Done(mut res)) => {
                res.snapshots =
                    sanitize_snapshots(res.snapshots, &dev.endpoint_id, &dev.name, &dev.platform);
                if !res.ok {
                    bail!(
                        "{}",
                        res.error
                            .unwrap_or_else(|| "远端配额操作执行失败".to_string())
                    );
                }
                Ok(res)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_remote_peer_quota(
        &self,
        ep_id: EndpointId,
        name: String,
        platform: String,
        code: String,
        refresh_passive: bool,
        trigger: crate::agent_quota::RefreshTrigger,
        provider_filter: Option<&str>,
    ) -> (
        crate::agent_quota::RemotePeerQuotaStatus,
        Vec<crate::agent_quota::AgentQuotaSnapshot>,
        crate::agent_quota::RefreshOutcome,
    ) {
        use crate::agent_quota::{
            RefreshOutcome, RefreshTrigger, RemotePeerQuotaProbeState, RemotePeerQuotaStatus,
            RemoteQuotaControlAction, sanitize_probe_response, sanitize_snapshots,
        };
        use crate::presence::{ModuleProbeAnswer, RemoteQuotaControlAnswer};

        let ep_str = ep_id.to_string();
        let not_revoked = !self.external_sync.is_peer_revoked(&ep_str);
        let trusted = self.host.trust.contains(&ep_id) && not_revoked;
        let cached_info = self.host.version_sync.cached_peer_info(&ep_str);
        let mk_status = |state: RemotePeerQuotaProbeState,
                         snapshot_count: usize,
                         collected_at: u64,
                         can_remote_manage: bool,
                         remote_version: Option<String>,
                         remote_channel: Option<String>,
                         tier1_antigravity_authorized: bool| {
            RemotePeerQuotaStatus {
                endpoint_id: ep_str.clone(),
                device_name: name.clone(),
                platform: platform.clone(),
                state,
                snapshot_count,
                collected_at,
                trusted,
                can_remote_manage,
                remote_version,
                remote_channel,
                tier1_antigravity_authorized,
            }
        };

        let conn = match self.connect_presence_for_quota(ep_id, &code).await {
            Ok(c) => c,
            Err(PresenceState::OldVersion) => {
                return (
                    mk_status(
                        RemotePeerQuotaProbeState::OldVersionOrUnsupported,
                        0,
                        now_secs(),
                        false,
                        cached_info.as_ref().map(|i| i.version.clone()),
                        cached_info.as_ref().map(|i| i.channel.clone()),
                        false,
                    ),
                    Vec::new(),
                    RefreshOutcome::default(),
                );
            }
            Err(_) => {
                return (
                    mk_status(
                        RemotePeerQuotaProbeState::Offline,
                        0,
                        now_secs(),
                        false,
                        cached_info.as_ref().map(|i| i.version.clone()),
                        cached_info.as_ref().map(|i| i.channel.clone()),
                        false,
                    ),
                    Vec::new(),
                    RefreshOutcome::default(),
                );
            }
        };

        let peer_info = match crate::presence::ask_version_info(&conn).await {
            Ok(Some(info)) => {
                self.host.version_sync.record_peer_info(&ep_str, info.clone());
                Some(info)
            }
            _ => cached_info,
        };
        let remote_version = peer_info.as_ref().map(|i| i.version.clone());
        let remote_channel = peer_info.as_ref().map(|i| i.channel.clone());

        // 手动刷新且未被撤销时，优先通过受控 RemoteQuotaControl 触发远端守护刷新（对方按 paired || trust 校验）
        if refresh_passive && trigger == RefreshTrigger::Manual && not_revoked {
            if let Ok(Some(RemoteQuotaControlAnswer::Done(res))) =
                crate::presence::send_remote_quota_control(
                    &conn,
                    RemoteQuotaControlAction::RefreshManual {
                        provider: provider_filter.map(str::to_string),
                    },
                )
                .await
            {
                if res.ok && res.module_enabled {
                    let snaps = sanitize_snapshots(res.snapshots, &ep_str, &name, &platform);
                    let count = snaps.len();
                    let agy_auth = res
                        .config
                        .as_ref()
                        .map(|c| c.provider("antigravity").enabled)
                        .unwrap_or_else(|| {
                            snaps
                                .iter()
                                .any(|s| s.agent_kind == "antigravity" && s.tier1_authorized)
                        });
                    return (
                        mk_status(
                            RemotePeerQuotaProbeState::Ok,
                            count,
                            now_secs(),
                            true,
                            remote_version,
                            remote_channel,
                            agy_auth,
                        ),
                        snaps,
                        res.refresh_outcome,
                    );
                }
                if !res.module_enabled {
                    return (
                        mk_status(
                            RemotePeerQuotaProbeState::ModuleDisabled,
                            0,
                            now_secs(),
                            true,
                            remote_version,
                            remote_channel,
                            false,
                        ),
                        Vec::new(),
                        RefreshOutcome::default(),
                    );
                }
            }
        }

        let payload = match serde_json::to_value(crate::agent_quota::AgentQuotaProbeRequest {
            v: crate::agent_quota::QUOTA_PROBE_PROTOCOL_VERSION,
            action: "snapshots".to_string(),
            refresh_passive,
        }) {
            Ok(v) => v,
            Err(_) => {
                return (
                    mk_status(
                        RemotePeerQuotaProbeState::Error,
                        0,
                        now_secs(),
                        false,
                        remote_version,
                        remote_channel,
                        false,
                    ),
                    Vec::new(),
                    RefreshOutcome::default(),
                );
            }
        };

        match crate::presence::ask_module_probe(
            &conn,
            crate::modules::ModuleId::AgentQuota,
            Some(payload),
        )
        .await
        {
            Ok(None) => (
                mk_status(
                    RemotePeerQuotaProbeState::OldVersionOrUnsupported,
                    0,
                    now_secs(),
                    false,
                    remote_version,
                    remote_channel,
                    false,
                ),
                Vec::new(),
                RefreshOutcome::default(),
            ),
            Ok(Some(ModuleProbeAnswer::Disabled)) => (
                mk_status(
                    RemotePeerQuotaProbeState::ModuleDisabled,
                    0,
                    now_secs(),
                    not_revoked,
                    remote_version,
                    remote_channel,
                    false,
                ),
                Vec::new(),
                RefreshOutcome::default(),
            ),
            Ok(Some(ModuleProbeAnswer::NotPaired)) => (
                mk_status(
                    RemotePeerQuotaProbeState::NotPaired,
                    0,
                    now_secs(),
                    false,
                    remote_version,
                    remote_channel,
                    false,
                ),
                Vec::new(),
                RefreshOutcome::default(),
            ),
            Ok(Some(ModuleProbeAnswer::Available { payload: Some(val) })) => {
                match serde_json::from_value::<crate::agent_quota::AgentQuotaProbeResponse>(val) {
                    Ok(parsed) => {
                        let generated_at = parsed.generated_at;
                        let supports_remote = parsed.supports_remote_control;
                        let agy_auth = parsed.tier1_antigravity_authorized;
                        let snaps = sanitize_probe_response(parsed, &ep_str, &name, &platform);
                        let count = snaps.len();
                        (
                            mk_status(
                                RemotePeerQuotaProbeState::Ok,
                                count,
                                generated_at,
                                not_revoked && supports_remote,
                                remote_version,
                                remote_channel,
                                agy_auth,
                            ),
                            snaps,
                            RefreshOutcome::default(),
                        )
                    }
                    Err(e) => {
                        debug!(id = %ep_id.fmt_short(), "远端配额响应解析失败：{e:#}");
                        (
                            mk_status(
                                RemotePeerQuotaProbeState::Error,
                                0,
                                now_secs(),
                                false,
                                remote_version,
                                remote_channel,
                                false,
                            ),
                            Vec::new(),
                            RefreshOutcome::default(),
                        )
                    }
                }
            }
            Ok(Some(ModuleProbeAnswer::Available { payload: None })) => (
                mk_status(
                    RemotePeerQuotaProbeState::ModuleDisabled,
                    0,
                    now_secs(),
                    not_revoked,
                    remote_version,
                    remote_channel,
                    false,
                ),
                Vec::new(),
                RefreshOutcome::default(),
            ),
            Err(e) => {
                debug!(id = %ep_id.fmt_short(), "查询远端配额失败：{e:#}");
                (
                    mk_status(
                        RemotePeerQuotaProbeState::Error,
                        0,
                        now_secs(),
                        false,
                        remote_version,
                        remote_channel,
                        false,
                    ),
                    Vec::new(),
                    RefreshOutcome::default(),
                )
            }
        }
    }

    #[cfg(feature = "host")]
    pub fn friend_relay(&self) -> &Arc<crate::friend_relay::FriendRelayManager> {
        &self.host.friend_relay
    }

    pub fn relay_pool(&self) -> RelayPoolConfig {
        effective_pool(&self.config)
    }

    /// 用户自己的中继 + 别的设备共享来的：网络、画面放行、选路都按这份
    pub fn network_pool(&self) -> RelayPoolConfig {
        with_shared(&self.relay_pool(), &self.shared_relays.entries())
    }

    /// 本机共享给连过的设备的中继
    pub fn my_relay_cards(&self) -> Vec<crate::relay::RelayEntry> {
        crate::relay_share::shareable_cards(&self.relay_pool())
    }

    pub fn shared_relays(&self) -> Vec<crate::relay_share::SharedRelay> {
        self.shared_relays.list()
    }

    /// 选路偏好、画面放行跟着网络用的中继走
    fn refresh_relay_views(&self) {
        let pool = self.network_pool();
        self.host.set_relay_policy(ScreenRelayPolicy::from_pool(&pool));
        *self.relay_prefs.write().unwrap() = RelayPreferences::from_pool(&pool);
        pin_custom_relays(&pool);
    }

    /// 收下连过的设备共享来的中继：存起来，马上加进网络（不重建，现有连接不断）。
    /// 带自签证书指纹的要重建网络才认，存着，下次重建（改设置、重开软件）生效
    pub async fn adopt_shared_relays(&self, from: &str, from_name: &str, cards: Vec<crate::relay::RelayEntry>) {
        let own = self.relay_pool();
        let out = self.shared_relays.merge(from, from_name, cards, &own, now_secs());
        if out.added.is_empty() && out.removed.is_empty() {
            return;
        }
        for e in &out.removed {
            if let Ok(url) = e.url.trim().parse::<iroh::RelayUrl>() {
                self.endpoint.remove_relay(&url).await;
            }
        }
        for e in &out.added {
            if e.tls_fingerprint.is_some() {
                continue;
            }
            let Ok(url) = e.url.trim().parse::<iroh::RelayUrl>() else { continue };
            let quic = match e.quic_port {
                Some(0) => None,
                Some(p) => Some(iroh_relay::RelayQuicConfig::new(p)),
                None => Some(iroh_relay::RelayQuicConfig::default()),
            };
            let mut rc = iroh::RelayConfig::new(url.clone(), quic);
            if let Some(token) = e.token.as_deref().filter(|t| !t.is_empty()) {
                rc = rc.with_auth_token(token.to_string());
            }
            self.endpoint.insert_relay(url, Arc::new(rc)).await;
        }
        self.refresh_relay_views();
        info!(from = %from_name, added = out.added.len(), removed = out.removed.len(), "收到连过的设备共享的中继");
    }

    /// 用户在界面上拿掉一个共享来的中继
    pub async fn remove_shared_relay(&self, url: &str) -> bool {
        let Some(removed) = self.shared_relays.remove(url) else { return false };
        if let Ok(url) = removed.entry.url.trim().parse::<iroh::RelayUrl>() {
            self.endpoint.remove_relay(&url).await;
        }
        self.refresh_relay_views();
        true
    }

    /// 和一台连过的设备交换中继（发本机的，收它的）。连接历史里有设备码的先问牵线服务器拿地址，
    /// 没有就按公钥找（iroh 记着的地址、地址发现）
    pub async fn exchange_relays(&self, peer: EndpointId) {
        let mut addr = EndpointAddr::new(peer);
        let code = self.recent.list().into_iter().find(|d| d.endpoint_id == peer.to_string()).map(|d| d.code);
        if let (Some(rdv), Some(code)) = (&self.rdv, code.filter(|c| !c.is_empty()))
            && let Ok(Ok(RdvResponse::Found { endpoint_id, addr: Some(found), .. })) =
                tokio::time::timeout(Duration::from_secs(8), rdv.lookup_expected(&code, Some(peer))).await
            && endpoint_id == peer
            && found.id == peer
        {
            addr = found;
        }
        self.exchange_relays_addr(addr).await;
    }

    /// 按给定地址和对方交换中继
    pub async fn exchange_relays_addr(&self, addr: EndpointAddr) {
        let peer = addr.id;
        let conn = match tokio::time::timeout(Duration::from_secs(12), self.endpoint.connect(addr, ALPN_PRESENCE)).await {
            Ok(Ok(c)) => c,
            _ => return debug!(peer = %peer.fmt_short(), "交换中继：连不上对方"),
        };
        match crate::presence::exchange_relays(&conn, self.my_relay_cards()).await {
            Ok(Some(cards)) => {
                let id = peer.to_string();
                let name = self.host.known_device_name(&id);
                self.adopt_shared_relays(&id, &name, cards).await;
            }
            Ok(None) => debug!(peer = %peer.fmt_short(), "对方不交换中继（老版本或不认本机）"),
            Err(e) => debug!(peer = %peer.fmt_short(), "交换中继失败：{e:#}"),
        }
        conn.close(0u32.into(), b"done");
    }

    /// 自己的中继改了：推给所有连过的设备（同时最多 4 台，连不上的跳过）
    pub async fn share_relays_now(self: &Arc<Self>) {
        use futures_util::StreamExt as _;
        let peers = self.host.known_device_ids();
        futures_util::stream::iter(peers)
            .for_each_concurrent(4, |peer| {
                let node = self.clone();
                async move { node.exchange_relays(peer).await }
            })
            .await;
    }

    /// 自己的那份和上次推出去的不一样才推（开机时用，免得每次开机都挨个连一遍）
    pub async fn share_relays_if_changed(self: &Arc<Self>) {
        let sig = crate::relay_share::cards_signature(&self.my_relay_cards());
        if self.shared_relays.take_broadcast_change(&sig) {
            self.share_relays_now().await;
        }
    }

    pub async fn probe_relays(&self, override_pool: Option<&RelayPoolConfig>) -> Vec<RelayProbeResult> {
        let pool = override_pool.cloned().unwrap_or_else(|| self.relay_pool());
        let proxy = self
            .config
            .proxy
            .as_deref()
            .and_then(|p| crate::proxy::parse_proxy(p).ok());
        probe_pool_with_http_proxy(&pool, Some(&self.endpoint), proxy.as_ref(), self.http_proxy.as_ref()).await
    }

    /// 拨号地址补上中继：指定给这台设备的优先中继，再加自己和共享来的自建中继。
    /// 自建中继两边都常连着（见 pin_custom_relays），对方在上面就多一条线，选路优先走它
    fn apply_device_preferred_relay(&self, mut addr: EndpointAddr) -> EndpointAddr {
        let pool = self.network_pool();
        if let Some(pref_url) = pool.preferred_relay_url_for(&addr.id.to_string())
            && !addr.relay_urls().any(|u| u == &pref_url)
        {
            addr = addr.with_relay_url(pref_url);
        }
        for url in custom_relay_urls(&pool) {
            if !addr.relay_urls().any(|u| u == &url) {
                addr = addr.with_relay_url(url);
            }
        }
        addr
    }

    /// 停掉后台任务：牵线、在线探测。换配置时旧的那份要先停
    pub async fn stop_rendezvous(&self) {
        crate::collaboration::inbox::advance_epoch(&self.host.collaboration.delivery_epoch);
        self.prober.stop();
        if let Some(rdv) = &self.rdv { rdv.stop().await; }
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare(cfg: NodeConfig, delegate: Arc<dyn HostDelegate>, shared_host: Option<Arc<Host>>, existing_endpoint: Option<Endpoint>, existing_lan: Option<Arc<Lan>>, recent: Option<Arc<RecentStore>>, shared_files: Option<Arc<Files>>, existing_relay_prefs: Option<Arc<std::sync::RwLock<RelayPreferences>>>, existing_hop: Option<Arc<crate::hop::HopManager>>, existing_http_proxy_bridge: Option<Arc<crate::proxy::LocalHttpProxyBridge>>, shared_external_sync: Option<Arc<crate::external_sync::ExternalSyncService>>) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&cfg.data_dir)
            .with_context(|| format!("建数据目录失败：{}", cfg.data_dir.display()))?;
        v6::set_trust_overlay_nics(cfg.trust_overlay_nics);
        let mut rdv_servers = Vec::new();
        if let Some(raw) = cfg.server.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            rdv_servers.push((raw.to_string(), parse_rdv_server(raw)?));
            for extra in &cfg.extra_servers {
                let raw_extra = extra.trim();
                if raw_extra.is_empty() {
                    continue;
                }
                if let Ok(parsed) = parse_rdv_server(raw_extra) {
                    rdv_servers.push((raw_extra.to_string(), parsed));
                }
            }
        }
        let key = load_or_create_key(&cfg.data_dir)?;
        let local_device = key.public().to_string();
        let hop = existing_hop.unwrap_or_else(|| crate::hop::HopManager::new(key.public()));
        let proxy = cfg.proxy.as_deref().map(crate::proxy::parse_proxy).transpose()?;
        let (http_proxy_bridge, http_proxy) = match &proxy {
            Some(p) if crate::proxy::is_socks5(p) => {
                let bridge = match existing_http_proxy_bridge {
                    Some(b) => b,
                    None => Arc::new(crate::proxy::LocalHttpProxyBridge::start(p.clone()).await?),
                };
                let url = bridge.http_url();
                (Some(bridge), Some(url))
            }
            Some(p) => (None, Some(p.clone())),
            None => (None, None),
        };
        let shared_relays = Arc::new(crate::relay_share::SharedRelayStore::open(&cfg.data_dir));
        // 建网络用的中继带上别的设备共享来的；transport_changed 只比用户自己的列表，共享来的增减不触发重建
        let pool = with_shared(&effective_pool_checked(&cfg)?, &shared_relays.entries());
        let relay_prefs = existing_relay_prefs.unwrap_or_else(|| Arc::new(std::sync::RwLock::new(RelayPreferences::from_pool(&pool))));
        let mut builder = Endpoint::builder(presets::N0)
            .secret_key(key)
            .alpns(vec![ALPN_TERM.to_vec(), ALPN_PRESENCE.to_vec(), ALPN_FILE.to_vec(), ALPN_HOP.to_vec()])
            .path_selector(std::sync::Arc::new(crate::path::Ipv6First::with_preferences(relay_prefs.clone())))
            .transport_config(crate::quic::transport_config());
        if let Some(proxy_url) = &http_proxy {
            builder = builder.proxy_url(proxy_url.clone());
        }
        if cfg.relay_only {
            builder = builder.clear_ip_transports();
        }
        if let Some(transport) = &cfg.custom_transport {
            builder = builder.add_custom_transport(transport.clone());
        }
        builder = builder.add_custom_transport(hop.transport());
        if cfg.offline && pool.entries.is_empty() {
            builder = builder.clear_address_lookup().relay_mode(RelayMode::Disabled);
        } else {
            let mut ep_pool = pool.clone();
            if cfg.offline {
                builder = builder.clear_address_lookup();
                ep_pool.include_official = false;
            }
            let relay_map = ep_pool.build_relay_map()?;
            if relay_map.is_empty() {
                builder = builder.relay_mode(RelayMode::Disabled);
            } else {
                builder = builder.relay_mode(RelayMode::Custom(relay_map));
            }
            let pins = ep_pool.tls_pins()?;
            if !pins.is_empty() {
                builder = builder.ca_tls_config(crate::relay::build_ca_tls_config(&pins));
            }
        }
        let mut bound_physical = None;
        if let Some(ip) = cfg.bind_ip {
            builder = builder
                .bind_addr(SocketAddr::new(ip, 0))
                .map_err(|e| anyhow!("绑定地址不对：{e}"))?;
        } else if cfg.bind_physical_nic && !cfg.relay_only && !cfg.offline {
            let ifaces = netdev::get_interfaces();
            let def = netdev::get_default_interface().ok();
            if let Some(phys) = crate::net_env::select_physical_nic(&ifaces, def.as_ref()) {
                builder = builder.clear_ip_transports();
                if let Some(v4) = phys.ipv4 {
                    builder = builder
                        .bind_addr(SocketAddr::new(IpAddr::V4(v4), 0))
                        .map_err(|e| anyhow!("绑定物理网卡 IPv4 失败：{e}"))?;
                }
                if let Some(v6) = phys.ipv6 {
                    builder = builder
                        .bind_addr_with_opts(
                            SocketAddr::new(IpAddr::V6(v6), 0),
                            BindOpts::default().set_is_required(false),
                        )
                        .map_err(|e| anyhow!("绑定物理网卡 IPv6 失败：{e}"))?;
                }
                // 同时信任组网网卡时，组网地址也得各有一个 socket 在听，否则报给对方的地址收不到包。
                // 带上子网前缀，发往组网网段的包才会走这个 socket
                if cfg.trust_overlay_nics {
                    for (ip, prefix) in v6::overlay_nets(&ifaces) {
                        builder = builder
                            .bind_addr_with_opts(
                                SocketAddr::new(ip, 0),
                                BindOpts::default().set_prefix_len(prefix).set_is_required(false),
                            )
                            .map_err(|e| anyhow!("绑定组网网卡 {ip} 失败：{e}"))?;
                    }
                }
                info!(iface = %phys.iface_name, v4 = ?phys.ipv4, v6 = ?phys.ipv6, "直连流量已绑定物理网卡绕过代理");
                bound_physical = Some(phys);
            } else {
                warn!("已开启直连绑定物理网卡，但未检测到可用物理网卡地址，回退默认绑定");
            }
        }
        let collaboration = match &shared_host {
            Some(host) => host.collaboration.clone(),
            None => {
                let data_dir = cfg.data_dir.clone();
                Arc::new(tokio::task::spawn_blocking(move || Store::open(&data_dir, &local_device))
                    .await.context("协作存储初始化任务失败")?
                    .context("打开协作存储失败")?)
            }
        };
        let start_accept = existing_endpoint.is_none();
        let endpoint = match existing_endpoint {
            Some(endpoint) => endpoint,
            None => builder.bind().await.context("启动网络失败")?,
        };
        if cfg.trust_overlay_nics && !cfg.offline && !cfg.relay_only {
            let bound = endpoint.bound_sockets();
            let addrs = if bound_physical.is_some() {
                // 绑了物理网卡：socket 都是具体地址，只报实际绑在组网地址上的那几个
                let overlay: Vec<IpAddr> = v6::overlay_nets(&netdev::get_interfaces()).into_iter().map(|(ip, _)| ip).collect();
                bound.into_iter().filter(|s| overlay.contains(&s.ip())).collect()
            } else {
                let p4 = bound.iter().find(|s| s.is_ipv4()).map(|s| s.port());
                let p6 = bound.iter().find(|s| s.is_ipv6()).map(|s| s.port());
                v6::overlay_direct_addrs(&netdev::get_interfaces(), p4, p6)
            };
            for addr in addrs {
                endpoint.add_external_addr(addr).await;
            }
        }
        let mut me = DeviceInfo::local(cfg.device_name.clone());
        me.version = cfg.app_version.clone();
        if let Some(p) = cfg.platform.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            me.platform = p.to_string();
        }
        let lan = match existing_lan {
            Some(lan) => {
                lan.set_info(&me);
                Some(lan)
            }
            None if cfg.lan && !cfg.offline => Some(Lan::start(&endpoint, &me, cfg.lan_visible).await),
            None => None,
        };
        let host = shared_host.unwrap_or_else(|| {
            let host = Arc::new(Host::new(me.clone(), &cfg.data_dir, &endpoint.id().to_string(), cfg.session_program.clone(), delegate, collaboration));
            // 定时看一眼后台会话还在不在；手机端没有后台会话，不查
            #[cfg(feature = "host")]
            let weak = Arc::downgrade(&host);
            #[cfg(feature = "host")]
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(10));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    let Some(host) = weak.upgrade() else { break };
                    host.terminals.check_health().await;
                }
            });
            host
        });
        let runtime_mode = cfg
            .runtime_mode
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if cfg!(feature = "host") {
                    "host".to_string()
                } else {
                    "mobile".to_string()
                }
            });
        host.set_runtime_identity(
            cfg.app_version.clone(),
            &me.platform,
            &runtime_mode,
            cfg.portable,
        );
        let recent = recent.unwrap_or_else(|| Arc::new(RecentStore::open(&cfg.data_dir)));
        // 老版本只有连接历史，没有“连过的设备”这份记录：把历史里的设备补进去，升级后它们反过来连本机也认得
        for d in recent.list() {
            if let Ok(id) = d.endpoint_id.parse::<EndpointId>()
                && !host.connected.contains(&id)
                && let Err(e) = host.connected.add(&id, &d.name, &d.platform)
            {
                warn!("把连接历史补进连过的设备失败：{e:#}");
            }
        }
        // 同样把既有的受信/配对桌面设备补进连接历史（跳过用户明确移出过的设备与纯遥控端手机）
        for (id, dev) in host.trust.list().into_iter().chain(host.paired.list()) {
            if !matches!(dev.platform.as_str(), "android" | "ios" | "harmonyos")
                && id != endpoint.id().to_string()
                && let Err(e) = recent.backfill_known_endpoint(&id, &dev.name, &dev.platform)
            {
                warn!("把互信/配对设备补进连接历史失败：{e:#}");
            }
        }
        let files = shared_files.unwrap_or_else(|| {
            let inbox = cfg.inbox_dir.clone().unwrap_or_else(default_inbox_dir);
            Files::new(host.clone(), recent.clone(), &cfg.data_dir, inbox, cfg.file_lanes.unwrap_or(crate::files::DEFAULT_LANES))
        });

        if start_accept {
        let ep = endpoint.clone();
        let h = host.clone();
        let f = files.clone();
        let hop_accept = hop.clone();
        tokio::spawn(async move {
            while let Some(incoming) = ep.accept().await {
                let h = h.clone();
                let f = f.clone();
                let hop_accept = hop_accept.clone();
                let ep_accept = ep.clone();
                tokio::spawn(async move {
                    let conn = match incoming.accept() {
                        Ok(a) => match a.await {
                            Ok(c) => c,
                            Err(e) => return debug!("握手失败：{e}"),
                        },
                        Err(e) => return debug!("拒收连接：{e}"),
                    };
                    if conn.alpn() == ALPN_TERM {
                        h.handle(conn).await;
                    } else if conn.alpn() == ALPN_PRESENCE {
                        h.handle_presence(conn).await;
                    } else if conn.alpn() == ALPN_FILE {
                        f.handle(conn).await;
                    } else if conn.alpn() == ALPN_HOP {
                        hop_accept.handle_incoming(conn, h, ep_accept).await;
                    }
                });
            }
        });

        }

        // 本机 IPv4 是对称 NAT 时猜外网端口帮打洞（连别人、被别人连都用得上）
        if !cfg.offline && !cfg.relay_only {
            crate::natpredict::spawn(endpoint.clone());
        }

        if start_accept && !cfg.offline {
            let ep = endpoint.clone();
            let lan_weak = lan.as_ref().map(Arc::downgrade);
            let relay_only = cfg.relay_only;
            tokio::spawn(async move {
                use futures_util::StreamExt as _;
                let mut stream = ep.net_report().stream();
                while stream.next().await.is_some() {
                    if ep.is_closed() {
                        break;
                    }
                    if !relay_only {
                        v6::record_net_report(&ep);
                    }
                    if let Some(lan) = lan_weak.as_ref().and_then(|w| w.upgrade()) {
                        lan.refresh_interfaces().await;
                    }
                }
            });
        }

        let (push_tx, push_rx) = mpsc::unbounded_channel();
        let rdv = if rdv_servers.is_empty() {
            None
        } else {
            Some(RdvClient::prepare_multi(
                endpoint.clone(),
                rdv_servers,
                me.clone(),
                &cfg.data_dir,
                push_tx,
                proxy,
            ))
        };
        let punches = Arc::new(std::sync::atomic::AtomicU64::new(0));
        spawn_punch_handler(endpoint.clone(), push_rx, punches.clone());

        let prober = Prober::new(
            endpoint.clone(),
            rdv.clone(),
            recent.clone(),
            host.trust.clone(),
            host.paired.clone(),
        );
        let external_sync = shared_external_sync.unwrap_or_else(|| {
            crate::external_sync::ExternalSyncService::new(
                &cfg.data_dir,
                host.modules.clone(),
                recent.clone(),
                host.trust.clone(),
                host.paired.clone(),
            )
        });

        Ok(Arc::new(Self {
            endpoint,
            me,
            host,
            rdv,
            lan,
            recent,
            prober,
            files,
            config: cfg,
            punches,
            relay_prefs,
            hop,
            shared_relays,
            remotes: Default::default(),
            connecting: Default::default(),
            bound_physical,
            http_proxy_bridge,
            http_proxy,
            external_sync,
        }))
    }

    /// 建立至指定设备的 `ALPN_PRESENCE` 探测连接（供外置同步等可选子模块复用）。
    pub(crate) async fn presence_connect(&self, id: EndpointId) -> Result<Connection> {
        let addr = self.addr_for(id).await;
        crate::presence::connect(&self.endpoint, addr)
            .await
            .map_err(|e| anyhow!("建立 P2P 探测连接失败：{e:?}"))
    }

    pub fn id(&self) -> iroh::EndpointId {
        self.endpoint.id()
    }

    pub(crate) fn is_offline(&self) -> bool {
        self.config.offline
    }

    pub(crate) fn is_relay_only(&self) -> bool {
        self.config.relay_only
    }

    pub(crate) fn configured_server(&self) -> Option<&str> {
        self.config.server.as_deref()
    }

    pub(crate) fn configured_relays(&self) -> &[String] {
        &self.config.relays
    }

    pub(crate) fn bind_physical_nic_enabled(&self) -> bool {
        self.config.bind_physical_nic
    }

    pub(crate) fn trust_overlay_nics_enabled(&self) -> bool {
        self.config.trust_overlay_nics
    }

    pub(crate) fn bound_physical_nic(&self) -> Option<&crate::net_env::PhysicalNicBinding> {
        self.bound_physical.as_ref()
    }

    /// 输设备码连
    pub async fn connect_code(&self, code: &str, password: Option<String>) -> Result<RemoteHost, ConnectError> {
        let code = normalize_code(code).ok_or_else(|| anyhow!("设备码是 9 位数字"))?;
        let rdv = self
            .rdv
            .as_ref()
            .ok_or_else(|| anyhow!("没有配置牵线服务器，没法用设备码连接"))?;
        let expected = self
            .recent
            .get(&code)
            .and_then(|d| d.endpoint_id.parse::<EndpointId>().ok());
        let found = rdv.lookup_expected(&code, expected).await?;
        let (id, online, addr) = match found {
            RdvResponse::Found {
                endpoint_id,
                online,
                addr,
                ..
            } => (endpoint_id, online, addr),
            RdvResponse::NotFound => {
                let msg = if rdv.is_dual() {
                    "没有这个设备码，请确认对方在线且已登记到牵线服务器（或改用连接票据直连）"
                } else {
                    "没有这个设备码。两边要选同一台牵线服务器，设备码在别的牵线服务器上查不到"
                };
                return Err(anyhow!("{msg}").into());
            }
            RdvResponse::Error { message } => return Err(anyhow!("{message}").into()),
            other => return Err(anyhow!("牵线服务器回了意外的结果：{other:?}").into()),
        };
        if id == self.id() {
            return Err(anyhow!("这是本机的设备码").into());
        }
        if let Some(prev) = self.recent.get(&code)
            && prev.endpoint_id != id.to_string()
        {
            return Err(anyhow!("这个设备码对应的设备和上次不一样，可能有人冒充，已停止连接").into());
        }
        if !online {
            return Err(anyhow!("对方设备不在线").into());
        }
        let addr = self.apply_device_preferred_relay(addr.filter(|a| a.id == id).unwrap_or_else(|| EndpointAddr::new(id)));
        debug!(?addr, "按设备码查到对方地址");
        let conn = self.dial(Some((rdv, &code)), addr).await?;
        let mut remote = self
            .with_saved_password(id, password, |pw| client::handshake(conn, &self.me, pw))
            .await?;
        remote.set_relay_policy(self.host.relay_policy_handle());
        self.remember_connected(id, &remote);
        if let Err(e) = self.recent.upsert(RecentDevice {
            code,
            endpoint_id: id.to_string(),
            name: remote.info.name.clone(),
            platform: remote.info.platform.clone(),
            sort_at: 0,
            last_used: now_secs(),
        }) {
            warn!("记最近设备失败：{e:#}");
        }
        // 新连上的设备马上探一次，侧边栏不用等下一轮
        self.prober.refresh_now();
        Ok(remote)
    }

    /// 用自包含连接票据（`p2pcli://connect?...`）连接对方：不依赖双方选同一台牵线服务器
    pub async fn connect_ticket_str(&self, input: &str, password: Option<String>) -> Result<RemoteHost, ConnectError> {
        let ticket = crate::ticket::parse_connect_ticket(input)?;
        if ticket.endpoint_id == self.id() {
            return Err(anyhow!("这是本机的连接票据").into());
        }
        let id = ticket.endpoint_id;
        let addr = self.apply_device_preferred_relay(ticket.to_endpoint_addr());
        let conn = self.dial(None, addr).await?;
        let given_pw = password.or(ticket.password);
        let mut remote = self
            .with_saved_password(id, given_pw, |pw| client::handshake(conn, &self.me, pw))
            .await?;
        remote.set_relay_policy(self.host.relay_policy_handle());
        self.remember_connected(id, &remote);
        if let Err(e) = self.recent.upsert_endpoint(&id.to_string(), &remote.info.name, &remote.info.platform) {
            warn!("更新连接历史失败：{e:#}");
        }
        self.prober.refresh_now();
        Ok(remote)
    }

    /// 两边都有公网 IPv6 时，请对方同时往我这边发包，自己直接连对方的 IPv6；
    /// 1.5 秒还没通就并行走常规流程，哪条先通用哪条。
    async fn dial(&self, rdv: Option<(&RdvClient, &str)>, addr: EndpointAddr) -> Result<Connection> {
        let mine = v6::local_candidates(&self.endpoint);
        let theirs = v6::pick(addr.ip_addrs());
        if mine.is_empty() || theirs.is_empty() {
            debug!(mine = mine.len(), theirs = theirs.len(), "有一边没有公网 IPv6，走常规流程");
            return client::dial(&self.endpoint, addr).await;
        }
        if let Some((rdv, code)) = rdv
            && let Err(e) = rdv.punch(code, mine).await
        {
            debug!("没能请对方配合发包：{e:#}");
        }
        let direct = EndpointAddr::from_parts(addr.id, theirs.iter().copied().map(TransportAddr::Ip));
        let v6_try = self.endpoint.connect(direct, ALPN_TERM);
        let normal = async {
            tokio::time::sleep(V6_HEAD_START).await;
            client::dial(&self.endpoint, addr).await
        };
        tokio::pin!(v6_try, normal);
        let (mut v6_done, mut normal_err) = (false, None);
        loop {
            tokio::select! {
                r = &mut v6_try, if !v6_done => match r {
                    Ok(conn) => {
                        // iroh 可能自己补上中继地址先从中继通；照用，选路规则会在 IPv6 路打开后切过去
                        info!(path = ?crate::path::current(&conn).kind, "IPv6 直连这一路先连上");
                        return Ok(conn);
                    }
                    Err(e) => {
                        debug!("IPv6 直连没通：{e}");
                        v6_done = true;
                        if let Some(e) = normal_err.take() {
                            return Err(e);
                        }
                    }
                },
                r = &mut normal, if normal_err.is_none() => match r {
                    Ok(conn) => return Ok(conn),
                    Err(e) if v6_done => return Err(e),
                    Err(e) => normal_err = Some(e),
                },
            }
        }
    }

    /// 连接历史里每台设备的在线、延迟、会话列表
    pub fn devices(&self) -> Vec<DeviceStatus> {
        self.prober.statuses()
    }

    /// 局域网里看到的设备
    pub fn nearby(&self) -> Vec<NearbyDevice> {
        self.lan.as_ref().map(|l| l.devices()).unwrap_or_default()
    }

    /// 本机知道的所有设备：连接历史在前，然后是连过我的、受信的、局域网里看到的
    pub fn known_devices(&self) -> Vec<KnownDevice> {
        let statuses: HashMap<String, DeviceStatus> = self.devices().into_iter().map(|d| (d.endpoint_id.clone(), d)).collect();
        let mut out: Vec<KnownDevice> = Vec::new();
        let recent = self
            .recent
            .list()
            .into_iter()
            .map(|d| (d.endpoint_id, d.name, d.platform, (!d.code.is_empty()).then_some(d.code)));
        let others = self
            .host
            .paired
            .list()
            .into_iter()
            .chain(self.host.trust.list())
            .chain(self.host.connected.list())
            .map(|(id, d)| (id, d.name, d.platform, None));
        for (id, name, platform, code) in recent.chain(others) {
            if let Some(d) = out.iter_mut().find(|d| d.endpoint_id == id) {
                d.code = d.code.take().or(code);
                continue;
            }
            let s = statuses.get(&id);
            out.push(KnownDevice {
                state: s.map(|s| s.state),
                path: s.and_then(|s| s.path.clone()),
                paired: s.and_then(|s| s.paired),
                endpoint_id: id,
                name,
                platform,
                code,
                lan: false,
            });
        }
        for n in self.nearby() {
            let online = n.online.then_some(PresenceState::Online);
            match out.iter_mut().find(|d| d.endpoint_id == n.endpoint_id) {
                Some(d) => {
                    d.lan = true;
                    if n.online {
                        d.state = match d.state {
                            None | Some(PresenceState::Offline) => Some(PresenceState::Online),
                            other => other,
                        };
                    }
                }
                None => out.push(KnownDevice {
                    endpoint_id: n.endpoint_id,
                    name: n.name,
                    platform: n.platform,
                    code: None,
                    state: online,
                    path: None,
                    lan: true,
                    paired: None,
                }),
            }
        }
        out
    }

    /// 按设备码、公钥（或开头几位）、名字找设备；名字可以只写一部分，对上多台就报错让人说清楚
    pub fn find_device(&self, query: &str) -> Result<KnownDevice> {
        let q = query.trim();
        if q.is_empty() {
            bail!("没写发给哪台设备");
        }
        let all = self.known_devices();
        if let Some(code) = normalize_code(q) {
            return all
                .into_iter()
                .find(|d| d.code.as_deref() == Some(code.as_str()))
                .ok_or_else(|| anyhow!("连接历史里没有设备码 {code}，先运行 p2pcli connect {code} -p <配对密码>（或在 P2PCLI 里连一次）"));
        }
        let lower = q.to_lowercase();
        let pick = |found: Vec<&KnownDevice>| -> Option<Result<KnownDevice>> {
            match found.as_slice() {
                [] => None,
                [one] => Some(Ok((*one).clone())),
                many => {
                    let names: Vec<String> = many
                        .iter()
                        .map(|d| format!("{}（{}）", d.name, d.code.clone().unwrap_or_else(|| d.endpoint_id[..8].to_string())))
                        .collect();
                    Some(Err(anyhow!("有好几台都对得上：{}，换成设备码或公钥开头几位", names.join("、"))))
                }
            }
        };
        let rules: [&dyn Fn(&KnownDevice) -> bool; 4] = [
            &|d| d.endpoint_id == q,
            &|d| d.name.to_lowercase() == lower,
            &|d| q.len() >= 6 && d.endpoint_id.starts_with(&lower),
            &|d| d.name.to_lowercase().contains(&lower),
        ];
        for rule in rules {
            if let Some(result) = pick(all.iter().filter(|d| rule(d)).collect()) {
                return result;
            }
        }
        bail!("没找到 {q}，用 p2pcli devices 看看有哪些设备")
    }

    /// 发文件的地址：连接历史里有设备码就先问牵线服务器拿最新地址，没有就交给 iroh 自己查
    async fn addr_for(&self, id: EndpointId) -> EndpointAddr {
        let key = id.to_string();
        let code = self
            .recent
            .list()
            .into_iter()
            .find(|d| d.endpoint_id == key && !d.code.is_empty())
            .map(|d| d.code);
        if let (Some(rdv), Some(code)) = (&self.rdv, code)
            && let Ok(Ok(RdvResponse::Found { endpoint_id, addr: Some(addr), .. })) =
                tokio::time::timeout(Duration::from_secs(8), rdv.lookup(&code)).await
            && endpoint_id == id
            && addr.id == id
        {
            return self.apply_device_preferred_relay(addr);
        }
        self.apply_device_preferred_relay(EndpointAddr::new(id))
    }

    /// 在后台给一台设备发文件，马上返回传输编号，进度在 files.transfers() 里看
    pub fn start_send(self: &Arc<Self>, device: &KnownDevice, paths: Vec<PathBuf>) -> Result<String> {
        let id: EndpointId = device.endpoint_id.parse().map_err(|_| anyhow!("设备公钥不对"))?;
        if id == self.id() {
            bail!("这是本机");
        }
        let transfer = self.files.begin(&id, &device.name, &paths);
        let node = self.clone();
        let t = transfer.clone();
        tokio::spawn(async move {
            let addr = node.addr_for(id).await;
            node.files.run_send(&t, &node.endpoint, addr, &node.me, paths).await;
        });
        Ok(transfer)
    }

    /// 按地址发文件并等对方收好，测试和开发命令行用
    pub async fn send_files(&self, addr: EndpointAddr, peer_name: &str, paths: Vec<PathBuf>) -> Transfer {
        let transfer = self.files.begin(&addr.id, peer_name, &paths);
        self.files.run_send(&transfer, &self.endpoint, addr, &self.me, paths).await
    }

    /// 本机自己当作一条“连接”：不走网络，终端、会话、AI 识别都用本机的会话管理器，和连远程设备的行为一样。
    /// 手机端（关掉 host）没有本机终端
    #[cfg(feature = "host")]
    pub async fn local_remote(&self) -> RemoteHost {
        RemoteHost::local(self.host.clone(), &self.me, self.id().to_string()).await
    }

    pub async fn collaborate(&self, target: Option<&str>, request: Request) -> Result<Reply> {
        let target = target.unwrap_or_default().trim();
        let local_device = self.id().to_string();
        if target.is_empty() || target.eq_ignore_ascii_case("local") || target == local_device {
            return self.host.collaborate(local_device, request).await;
        }
        let device = self.find_device(target)?;
        self.remote_for(&device).await?.collaborate(request).await
    }

    /// 命令行要对一台设备办事（跑命令、拉文件、推到指定目录）：用现成的认证连接，没有就连一个。
    /// 和在界面里点连接是同一套认证：用连上过时记住的配对密码，对方没勾受信就会弹窗问它。
    pub async fn remote_for(&self, device: &KnownDevice) -> Result<Arc<RemoteHost>> {
        let id: EndpointId = device.endpoint_id.parse().map_err(|_| anyhow!("设备公钥不对"))?;
        if id == self.id() {
            bail!("这是本机");
        }
        let _gate = self.connecting.lock().await;
        let alive = self.remotes.lock().unwrap().get(&id).filter(|r| !r.is_closed()).cloned();
        if let Some(remote) = alive {
            return Ok(remote);
        }
        let connected = match &device.code {
            Some(code) => self.connect_code(code, None).await,
            None => self.connect_endpoint(id, None).await,
        };
        let remote = match connected {
            Ok(remote) => Arc::new(remote),
            Err(ConnectError::Rejected(RejectCode::NeedPassword | RejectCode::BadPassword)) => {
                let channel_hint =
                    sibling_channel_pair_hint(&self.config.data_dir, &device.endpoint_id)
                        .unwrap_or_default();
                bail!(
                    "需要 {} 的配对密码：它没有连接过本机，本机也没连过它，请运行 `p2pcli connect <设备码或口令> -p <配对密码>`（或在 P2PCLI 里连一次并输入配对密码）。\
                     连接是单向授权的：只有它连过本机、或本机连过它，另一边才能靠“点允许”连上，不需要密码{channel_hint}",
                    device.name
                );
            }
            Err(ConnectError::Rejected(code)) => bail!("{}（{}）", code.describe(), device.name),
            Err(ConnectError::Other(e)) => return Err(e),
        };
        self.remotes.lock().unwrap().insert(id, remote.clone());
        Ok(remote)
    }

    /// 把一条已经连好的认证连接交给命令行复用（比如界面里刚连上的）
    pub fn adopt_remote(&self, remote: Arc<RemoteHost>) {
        if let Ok(id) = remote.info.endpoint_id.parse::<EndpointId>() {
            self.remotes.lock().unwrap().insert(id, remote);
        }
    }

    /// 解析任意连接目标（设备码 / 配对链接 / 连接票据 / 双码邀请文本 / 公钥 / 公钥@地址）并完成认证连接，
    /// 成功后缓存连接供后续命令复用，可选同时加入受信设备（互相信任）。
    pub async fn connect_target(
        &self,
        raw_target: &str,
        password: Option<String>,
        mutual: bool,
    ) -> Result<(Arc<RemoteHost>, Option<String>, bool), ConnectError> {
        let clean_pw = password
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        let (remote, resolved_code) = match crate::passcode::parse_connect_target(raw_target) {
            Ok(parsed) => {
                let effective_pw = clean_pw.or(parsed.password);
                match parsed.target {
                    crate::passcode::ConnectTarget::Code(code) => {
                        let r = self.connect_code(&code, effective_pw).await?;
                        (r, Some(code))
                    }
                    crate::passcode::ConnectTarget::Ticket(ticket) => {
                        let r = self.connect_ticket_str(&ticket, effective_pw).await?;
                        (r, None)
                    }
                    crate::passcode::ConnectTarget::Endpoint(id) => {
                        let r = self.connect_endpoint(id, effective_pw).await?;
                        (r, None)
                    }
                    crate::passcode::ConnectTarget::Addr(addr) => {
                        if addr.id == self.id() {
                            return Err(anyhow!("这是本机的设备地址").into());
                        }
                        let r = self
                            .with_saved_password(addr.id, effective_pw, |pw| {
                                self.connect_addr(addr.clone(), pw)
                            })
                            .await?;
                        (r, None)
                    }
                }
            }
            Err(parse_err) => {
                let dev = self.find_device(raw_target).map_err(|_| ConnectError::Other(parse_err))?;
                if let Some(code) = dev.code {
                    let r = self.connect_code(&code, clean_pw).await?;
                    (r, Some(code))
                } else {
                    let id: EndpointId = dev
                        .endpoint_id
                        .parse()
                        .map_err(|_| ConnectError::Other(anyhow!("设备公钥不对")))?;
                    let r = self.connect_endpoint(id, clean_pw).await?;
                    (r, None)
                }
            }
        };
        let remote = Arc::new(remote);
        let mutual_done = mutual
            && match remote.info.endpoint_id.parse::<EndpointId>() {
                Ok(id) => match self
                    .host
                    .trust
                    .add(&id, &remote.info.name, &remote.info.platform)
                {
                    Ok(()) => true,
                    Err(e) => {
                        warn!("记互相信任失败：{e:#}");
                        false
                    }
                },
                Err(_) => false,
            };
        self.adopt_remote(remote.clone());
        Ok((remote, resolved_code, mutual_done))
    }

    /// 在后台把本机的文件推到对方电脑上指定的目录，马上返回传输编号
    pub fn start_put(self: &Arc<Self>, device: &KnownDevice, paths: Vec<PathBuf>, dest: String) -> Result<String> {
        let id: EndpointId = device.endpoint_id.parse().map_err(|_| anyhow!("设备公钥不对"))?;
        if id == self.id() {
            bail!("这是本机");
        }
        let transfer = self.files.begin(&id, &device.name, &paths);
        let (node, device, t) = (self.clone(), device.clone(), transfer.clone());
        tokio::spawn(async move {
            match node.remote_for(&device).await {
                Ok(remote) => {
                    node.files.run_put(&t, &remote, &node.me, paths, dest, true).await;
                }
                Err(e) => node.files.fail(&t, format!("{e:#}")),
            }
        });
        Ok(transfer)
    }

    /// 在后台用已经连好的通道把本机的文件推到对方电脑上指定的目录，马上返回传输编号
    pub fn start_put_with_remote(self: &Arc<Self>, remote: Arc<RemoteHost>, paths: Vec<PathBuf>, dest: String, overwrite: bool) -> Result<String> {
        if remote.is_local() {
            bail!("这是本机");
        }
        if paths.is_empty() {
            bail!("没写要发哪些文件");
        }
        let id = remote.peer_id();
        let transfer = self.files.begin(&id, &remote.info.name, &paths);
        let (node, t) = (self.clone(), transfer.clone());
        tokio::spawn(async move {
            node.files.run_put(&t, &remote, &node.me, paths, dest, overwrite).await;
        });
        Ok(transfer)
    }

    /// 在后台用已经连好的通道把对方电脑上的文件拉到本机的 to 目录，马上返回传输编号
    pub fn start_pull_with_remote(self: &Arc<Self>, remote: Arc<RemoteHost>, remote_paths: Vec<String>, to: PathBuf) -> Result<String> {
        if remote.is_local() {
            bail!("这是本机");
        }
        if remote_paths.is_empty() {
            bail!("没写要拉哪些文件");
        }
        let id = remote.peer_id();
        let transfer = self.files.begin_pull(&id, &remote.info.name, &remote_paths);
        let (node, t) = (self.clone(), transfer.clone());
        tokio::spawn(async move {
            node.files.run_pull(&t, &remote, remote_paths, to).await;
        });
        Ok(transfer)
    }

    /// 在后台把对方电脑上的文件拉到本机的 to 目录，马上返回传输编号
    pub fn start_pull(self: &Arc<Self>, device: &KnownDevice, remote_paths: Vec<String>, to: PathBuf) -> Result<String> {
        let id: EndpointId = device.endpoint_id.parse().map_err(|_| anyhow!("设备公钥不对"))?;
        if id == self.id() {
            bail!("这是本机");
        }
        if remote_paths.is_empty() {
            bail!("没写要拉哪些文件");
        }
        let transfer = self.files.begin_pull(&id, &device.name, &remote_paths);
        let (node, device, t) = (self.clone(), device.clone(), transfer.clone());
        tokio::spawn(async move {
            match node.remote_for(&device).await {
                Ok(remote) => {
                    node.files.run_pull(&t, &remote, remote_paths, to).await;
                }
                Err(e) => node.files.fail(&t, format!("{e:#}")),
            }
        });
        Ok(transfer)
    }

    /// 按公钥连：局域网里发现的设备，或者连接历史里正好在局域网在线的设备。
    /// 地址交给 iroh 去查（局域网 mDNS 优先，也会查公共地址），不经过牵线服务器。
    pub async fn connect_endpoint(&self, id: EndpointId, password: Option<String>) -> Result<RemoteHost, ConnectError> {
        if id == self.id() {
            return Err(anyhow!("这是本机").into());
        }
        let addr = self.apply_device_preferred_relay(EndpointAddr::new(id));
        let mut remote = self
            .with_saved_password(id, password, |pw| client::connect(&self.endpoint, addr, &self.me, pw))
            .await?;
        remote.set_relay_policy(self.host.relay_policy_handle());
        self.remember_connected(id, &remote);
        if let Err(e) = self.recent.upsert_endpoint(&id.to_string(), &remote.info.name, &remote.info.platform) {
            warn!("更新连接历史失败：{e:#}");
        }
        self.prober.refresh_now();
        Ok(remote)
    }

    /// 没填密码就用上次连上时记住的；连上了就记住这次的密码。
    /// 记住的密码被拒（对方换了密码）就忘掉它，按“需要密码”返回，让用户重新输。
    async fn with_saved_password<F, Fut>(&self, id: EndpointId, given: Option<String>, connect: F) -> Result<RemoteHost, ConnectError>
    where
        F: FnOnce(Option<String>) -> Fut,
        Fut: std::future::Future<Output = Result<RemoteHost, ConnectError>>,
    {
        let key = id.to_string();
        let saved = if given.is_none() { self.recent.password(&key) } else { None };
        let used_saved = saved.is_some();
        let password = given.or(saved);
        match connect(password.clone()).await {
            Ok(remote) => {
                if let Some(p) = &password
                    && let Err(e) = self.recent.save_password(&key, p)
                {
                    warn!("记住配对密码失败：{e:#}");
                }
                Ok(remote)
            }
            Err(ConnectError::Rejected(RejectCode::BadPassword)) if used_saved => {
                info!(id = %id.fmt_short(), "记住的配对密码对方不认了，忘掉它");
                if let Err(e) = self.recent.forget_password(&key) {
                    warn!("删除记住的配对密码失败：{e:#}");
                }
                Err(ConnectError::Rejected(RejectCode::NeedPassword))
            }
            Err(e) => Err(e),
        }
    }

    /// 直接用对方公钥（加可选地址）连，开发和测试用
    pub async fn connect_addr(&self, addr: EndpointAddr, password: Option<String>) -> Result<RemoteHost, ConnectError> {
        let addr = self.apply_device_preferred_relay(addr);
        let mut remote = client::connect(&self.endpoint, addr, &self.me, password).await?;
        remote.set_relay_policy(self.host.relay_policy_handle());
        let peer_id = remote.peer_id();
        self.remember_connected(peer_id, &remote);
        if let Err(e) = self.recent.upsert_endpoint(&peer_id.to_string(), &remote.info.name, &remote.info.platform) {
            warn!("更新连接历史失败：{e:#}");
        }
        self.prober.refresh_now();
        Ok(remote)
    }

    /// 登记本机为信任好友的跳板待命节点：即使本机位于严格对称 NAT 后且无公网端口，也可被其它对称 NAT 好友通过 C 桥接连入。
    pub async fn register_hop_standby(&self, helper: EndpointAddr) -> Result<()> {
        self.hop
            .register_standby(&self.endpoint, helper, &self.me)
            .await
    }

    /// 通过信任好友 C 作为应用层加密跳板连向目标好友 B（B 可在严格对称 NAT 后）。
    pub async fn connect_via_hop(
        &self,
        helper: EndpointAddr,
        target_id: EndpointId,
        target_addrs: Vec<SocketAddr>,
        password: Option<String>,
        target_name: Option<String>,
    ) -> Result<RemoteHost, ConnectError> {
        if target_id == self.id() {
            return Err(anyhow!("不能通过跳板连接本机自己").into());
        }
        let tunnel = self
            .hop
            .open_tunnel(
                &self.endpoint,
                helper.clone(),
                target_id,
                target_addrs,
                &self.me,
                target_name,
            )
            .await?;
        let hop_target = EndpointAddr::from_parts(
            target_id,
            [TransportAddr::Custom(crate::hop::hop_addr(helper.id, target_id))],
        );
        let conn = client::dial(&self.endpoint, hop_target).await?;
        let conn_watch = conn.clone();
        tokio::spawn(async move {
            let _keep_tunnel = tunnel;
            let _ = conn_watch.closed().await;
        });
        let mut remote = self
            .with_saved_password(target_id, password, |pw| client::handshake(conn, &self.me, pw))
            .await?;
        remote.set_relay_policy(self.host.relay_policy_handle());
        self.remember_connected(target_id, &remote);
        if let Err(e) = self.recent.upsert_endpoint(&target_id.to_string(), &remote.info.name, &remote.info.platform) {
            warn!("更新连接历史失败：{e:#}");
        }
        self.prober.refresh_now();
        Ok(remote)
    }

    pub fn hop_sessions(&self) -> Vec<crate::hop::HopSessionView> {
        self.hop.sessions()
    }

    pub fn stop_hop_session(&self, session_id: u64) -> bool {
        self.hop.stop_session(session_id)
    }

    /// 注册/移除好友跳转中继包的密文审计观测回调（测试与可观测性用）。
    pub fn set_hop_forward_tap(&self, tap: Option<Arc<dyn Fn(&[u8]) + Send + Sync>>) {
        self.hop.set_forward_tap(tap);
    }

    /// 从连接历史里删掉一台设备（支持设备码或设备公钥）；它没有别的历史记录了，就不再算本机连过的设备，反过来连本机要重新输密码
    pub fn forget_recent(&self, target: &str) -> Result<()> {
        let endpoint = self.recent.endpoint_for(target);
        self.recent.remove(target)?;
        if let Some(id) = endpoint
            && !self.recent.list().iter().any(|d| d.endpoint_id == id)
        {
            self.host.connected.remove(&id)?;
        }
        self.prober.refresh_now();
        Ok(())
    }

    /// 记下本机成功连过这台设备：它以后反过来连本机时不要求配对密码，只要主人点同意
    fn remember_connected(&self, id: EndpointId, remote: &RemoteHost) {
        if let Err(e) = self.host.connected.add(&id, &remote.info.name, &remote.info.platform) {
            warn!("记连过的设备失败：{e:#}");
        }
        // 连上了顺带交换一次中继：对方以后换成要口令的自建中继，本机也能经它找到对方
        if !remote.is_local()
            && let Some(node) = self.host.node()
        {
            tokio::spawn(async move { node.exchange_relays(id).await });
        }
    }

    /// 生成不绑定单个牵线服务器的自包含连接票据（`p2pcli://connect?...`）
    pub async fn connect_ticket(&self, include_password: bool) -> Result<String> {
        if !self.config.offline {
            let _ = tokio::time::timeout(Duration::from_millis(1500), self.endpoint.online()).await;
        }
        let addr = crate::rendezvous::without_symmetric_v4(&self.endpoint, self.endpoint.addr());
        let extra_v6 = v6::local_candidates(&self.endpoint);
        let pw = include_password.then(|| self.host.password());
        Ok(crate::ticket::build_connect_ticket(
            &addr,
            &extra_v6,
            Some(&self.me.name),
            pw.as_deref(),
        ))
    }

    /// 本机完整地址，给不走牵线服务器的测试用
    pub async fn ticket(&self) -> Result<String> {
        self.endpoint.online().await;
        let addr = self.endpoint.addr();
        let ips: Vec<String> = addr.ip_addrs().map(|a| a.to_string()).collect();
        if ips.is_empty() && addr.relay_urls().next().is_none() {
            bail!("还没拿到本机地址");
        }
        Ok(format!("{}@{}", addr.id, ips.join(",")))
    }

    pub async fn shutdown(&self) {
        self.host.modules.shutdown().await;
        self.stop_rendezvous().await;
        #[cfg(feature = "host")]
        self.host.friend_relay.stop().await;
        self.hop.shutdown();
        if self.host.screen_backend().is_some() {
            let host = self.host.clone();
            let _ = tokio::task::spawn_blocking(move || host.shutdown_screen_sync()).await;
        }
        self.host.kick_all();
        v6::invalidate_nat66_cache(self.id());
        self.endpoint.close().await;
    }
}

/// 被连方：服务器转来“有人要 IPv6 直连”，就往对方地址发几个包，把本机防火墙打开。
fn spawn_punch_handler(
    endpoint: Endpoint,
    mut rx: mpsc::UnboundedReceiver<RdvPush>,
    punches: Arc<std::sync::atomic::AtomicU64>,
) {
    tokio::spawn(async move {
        let mut last: HashMap<EndpointId, Instant> = HashMap::new();
        while let Some(RdvPush::Punch { from, addrs }) = rx.recv().await {
            let now = Instant::now();
            if from == endpoint.id() || last.get(&from).is_some_and(|t| now.duration_since(*t) < PUNCH_MIN_GAP) {
                continue;
            }
            last.insert(from, now);
            let theirs = v6::pick(&addrs);
            if theirs.is_empty() || v6::local_candidates(&endpoint).is_empty() {
                continue;
            }
            info!(from = %from.fmt_short(), ?theirs, "对方要 IPv6 直连，先往它那边发包");
            punches.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let target = EndpointAddr::from_parts(from, theirs.into_iter().map(TransportAddr::Ip));
            let ep = endpoint.clone();
            tokio::spawn(async move {
                // 对方不收这个协议号，这条连接注定建不成；要的只是这几个包把本机防火墙打开
                let _ = tokio::time::timeout(PUNCH_FOR, ep.connect(target, ALPN_PUNCH)).await;
            });
        }
    });
}

fn dir_has_paired_record(dir: &std::path::Path, endpoint_id: &str) -> bool {
    for file in ["paired.json", "trusted.json", "saved_passwords.json"] {
        let path = dir.join(file);
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(&bytes)
            && map.contains_key(endpoint_id)
        {
            return true;
        }
    }
    false
}

/// 当在某发布通道（正式版 / Canary）中遭遇“需要配对密码”时，检查同机并存的另一通道数据目录：
/// 若目标设备已在兄弟通道中配对或保存过密码，返回明确的通道错位排查提示。
pub(crate) fn sibling_channel_pair_hint(
    current_data_dir: &std::path::Path,
    endpoint_id: &str,
) -> Option<String> {
    let dir_name = current_data_dir.file_name().and_then(|n| n.to_str())?;
    let stable_id = crate::channel::app_identifier(crate::channel::ReleaseChannel::Stable);
    let canary_id = crate::channel::app_identifier(crate::channel::ReleaseChannel::Canary);

    let (current_label, sibling_label, sibling_dir, suggested_cmd) = if dir_name == stable_id {
        (
            "正式版",
            "Canary",
            current_data_dir.with_file_name(canary_id),
            "`p2pcli-canary` 或 `p2pcli --channel canary`",
        )
    } else if dir_name == canary_id {
        (
            "Canary",
            "正式版",
            current_data_dir.with_file_name(stable_id),
            "`p2pcli --channel stable`",
        )
    } else {
        return None;
    };

    if !dir_has_paired_record(&sibling_dir, endpoint_id) {
        return None;
    }

    Some(format!(
        "\n提示：当前命令行连接的是{current_label}通道，但检测到该设备已在同机并存的 {sibling_label} 通道完成配对；请改用 {suggested_cmd} 重试。"
    ))
}

#[cfg(test)]
mod sibling_channel_hint_tests {
    use super::*;

    #[test]
    fn sibling_channel_hint_detects_peer_paired_in_canary() {
        let base = std::env::temp_dir().join(format!(
            "p2pcli-sibling-hint-{}-{}",
            std::process::id(),
            crate::store::now_secs()
        ));
        let stable_dir = base.join(crate::channel::app_identifier(
            crate::channel::ReleaseChannel::Stable,
        ));
        let canary_dir = base.join(crate::channel::app_identifier(
            crate::channel::ReleaseChannel::Canary,
        ));
        std::fs::create_dir_all(&stable_dir).unwrap();
        std::fs::create_dir_all(&canary_dir).unwrap();

        let ep = "5b12858859d1cd5beb7c4762360f83aab02d27f645ffb3380fdf56b6a0dfbb4e";
        assert!(sibling_channel_pair_hint(&stable_dir, ep).is_none());

        std::fs::write(
            canary_dir.join("paired.json"),
            format!(r#"{{"{ep}":{{"name":"Mac1","platform":"macos","added_at":1}}}}"#),
        )
        .unwrap();

        let hint = sibling_channel_pair_hint(&stable_dir, ep).expect("should detect canary pairing");
        assert!(hint.contains("Canary"));
        assert!(hint.contains("--channel canary"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
