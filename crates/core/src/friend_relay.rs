//! 好友信任圈零 VPS 共享中继引擎（基于内嵌 `iroh-relay v1.4.1`）：
//! - 默认严格白名单（仅放行 `trusted.json` / `paired.json` 已知好友，或持有本机签发的短期邀请 Token，匿名一律 403 拒绝）
//! - 强制防 PCDN 护栏：单线限速（默认 20 Mbps）、总共享带宽上限（40 Mbps）、日/月流量熔断配额（5 GB / 100 GB）、
//!   并发人数上限（默认 4 人，1–5 可调）与可选“仅接电源/仅闲时开放”
//! - 可观测控制面板：实时借用好友列表（设备名、延迟、已转发流量）、一建踢出并吊销 Token、拉黑与解除。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use iroh::EndpointId;
use iroh_relay::server::http_server::RelayService;
use iroh_relay::server::{
    Access, AccessControl, CertConfig, ClientRateLimit, ClientRequest, ConnectionId, Limits,
    QuicConfig, RelayConfig, Server, ServerConfig, TlsConfig,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::hop::HopSessionView;
use crate::node::Node;
use crate::portmap::{RelayPinholeReport, RelayPortmapLease, open_relay_pinhole};
use crate::presence::PresenceState;
use crate::relay::{RelayEntry, RelayOfferCard, build_relay_link, cert_sha256_hex};
use crate::store::{TrustStore, now_secs, write_private};

pub const DEFAULT_FRIEND_RELAY_HTTPS_PORT: u16 = 18443;
pub const DEFAULT_FRIEND_RELAY_QUIC_PORT: u16 = 17842;
pub const DEFAULT_PER_CLIENT_MBPS: u32 = 20;
pub const DEFAULT_TOTAL_MBPS: u32 = 40;
pub const DEFAULT_DAILY_QUOTA_MB: u64 = 5 * 1024;
pub const DEFAULT_MONTHLY_QUOTA_MB: u64 = 100 * 1024;
pub const DEFAULT_MAX_CONCURRENT_FRIENDS: usize = 4;
pub const MAX_ALLOWED_CONCURRENT_FRIENDS: usize = 5;
pub const DEFAULT_SCREEN_MBPS: u32 = 12;

const STATE_FILE: &str = "friend_relay_state.json";
const CERT_FILE: &str = "friend_relay_cert.pem";
const KEY_FILE: &str = "friend_relay_key.pem";
const CERT_HOSTS_FILE: &str = "friend_relay_cert_hosts";
const TOKEN_PREFIX: &str = crate::relay::FRIEND_RELAY_TOKEN_PREFIX;

fn default_true() -> bool {
    true
}

fn default_https_port() -> u16 {
    DEFAULT_FRIEND_RELAY_HTTPS_PORT
}

fn default_quic_port() -> Option<u16> {
    Some(DEFAULT_FRIEND_RELAY_QUIC_PORT)
}

fn default_per_client_mbps() -> u32 {
    DEFAULT_PER_CLIENT_MBPS
}

fn default_total_mbps() -> u32 {
    DEFAULT_TOTAL_MBPS
}

fn default_daily_quota_mb() -> u64 {
    DEFAULT_DAILY_QUOTA_MB
}

fn default_monthly_quota_mb() -> u64 {
    DEFAULT_MONTHLY_QUOTA_MB
}

fn default_max_concurrent_friends() -> usize {
    DEFAULT_MAX_CONCURRENT_FRIENDS
}

fn default_screen_mbps() -> u32 {
    DEFAULT_SCREEN_MBPS
}

fn default_idle_start() -> u8 {
    23
}

fn default_idle_end() -> u8 {
    8
}

/// 好友本机共享中继配置（全量带安全护栏默认值）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FriendRelayConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default = "default_https_port")]
    pub https_port: u16,
    #[serde(default = "default_quic_port")]
    pub quic_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_host: Option<String>,
    #[serde(default = "default_per_client_mbps")]
    pub per_client_mbps: u32,
    #[serde(default = "default_total_mbps")]
    pub total_mbps: u32,
    #[serde(default = "default_daily_quota_mb")]
    pub daily_quota_mb: u64,
    #[serde(default = "default_monthly_quota_mb")]
    pub monthly_quota_mb: u64,
    #[serde(default = "default_max_concurrent_friends")]
    pub max_concurrent_friends: usize,
    #[serde(default = "default_true")]
    pub allow_screen: bool,
    #[serde(default = "default_screen_mbps")]
    pub max_screen_mbps: u32,
    #[serde(default)]
    pub require_ac_power: bool,
    #[serde(default)]
    pub idle_only: bool,
    #[serde(default = "default_idle_start")]
    pub idle_start_hour: u8,
    #[serde(default = "default_idle_end")]
    pub idle_end_hour: u8,
    #[serde(default = "default_true")]
    pub auto_portmap: bool,
    /// 测试用：仅绑定 `127.0.0.1` 回环，不向外探测。
    #[serde(default, skip_serializing)]
    pub loopback_only: bool,
    /// 测试用：按字节粒度覆盖每日熔断上限。
    #[doc(hidden)]
    #[serde(default, skip_serializing)]
    pub daily_quota_bytes_override: Option<u64>,
    /// 测试用：按字节粒度覆盖每月熔断上限。
    #[doc(hidden)]
    #[serde(default, skip_serializing)]
    pub monthly_quota_bytes_override: Option<u64>,
}

impl Default for FriendRelayConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            display_name: None,
            https_port: DEFAULT_FRIEND_RELAY_HTTPS_PORT,
            quic_port: Some(DEFAULT_FRIEND_RELAY_QUIC_PORT),
            public_host: None,
            per_client_mbps: DEFAULT_PER_CLIENT_MBPS,
            total_mbps: DEFAULT_TOTAL_MBPS,
            daily_quota_mb: DEFAULT_DAILY_QUOTA_MB,
            monthly_quota_mb: DEFAULT_MONTHLY_QUOTA_MB,
            max_concurrent_friends: DEFAULT_MAX_CONCURRENT_FRIENDS,
            allow_screen: true,
            max_screen_mbps: DEFAULT_SCREEN_MBPS,
            require_ac_power: false,
            idle_only: false,
            idle_start_hour: 23,
            idle_end_hour: 8,
            auto_portmap: true,
            loopback_only: false,
            daily_quota_bytes_override: None,
            monthly_quota_bytes_override: None,
        }
    }
}

impl FriendRelayConfig {
    pub fn normalized(mut self) -> Self {
        self.display_name = self
            .display_name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.public_host = self
            .public_host
            .map(|s| strip_brackets(s.trim()))
            .filter(|s| !s.is_empty());
        self.per_client_mbps = self.per_client_mbps.clamp(1, 200);
        self.total_mbps = self.total_mbps.clamp(self.per_client_mbps, 500);
        self.daily_quota_mb = self.daily_quota_mb.clamp(1, 1024 * 1024);
        self.monthly_quota_mb = self.monthly_quota_mb.clamp(self.daily_quota_mb, 10 * 1024 * 1024);
        self.max_concurrent_friends = self
            .max_concurrent_friends
            .clamp(1, MAX_ALLOWED_CONCURRENT_FRIENDS);
        self.max_screen_mbps = self.max_screen_mbps.clamp(1, 50);
        self.idle_start_hour %= 24;
        self.idle_end_hour %= 24;
        if matches!(self.quic_port, Some(0)) {
            self.quic_port = None;
        }
        self
    }

    pub fn effective_daily_quota_bytes(&self) -> u64 {
        self.daily_quota_bytes_override
            .unwrap_or_else(|| self.daily_quota_mb.saturating_mul(1024 * 1024))
    }

    pub fn effective_monthly_quota_bytes(&self) -> u64 {
        self.monthly_quota_bytes_override
            .unwrap_or_else(|| self.monthly_quota_mb.saturating_mul(1024 * 1024))
    }
}

/// 电源与闲时门控抽象（生产读本机 OS，测试可注入确定性时钟/电源状态）。
pub trait PowerIdleGate: Send + Sync + std::fmt::Debug {
    fn is_on_ac_power(&self) -> bool;
    fn local_ymd_hour(&self) -> (i32, u32, u32, u8);
    fn refresh(&self) {}
}

#[derive(Debug, Default)]
pub struct SystemPowerIdleGate {
    ac_power: AtomicBool,
}

impl SystemPowerIdleGate {
    pub fn new() -> Self {
        Self {
            ac_power: AtomicBool::new(probe_system_ac_power()),
        }
    }

    pub fn refresh_ac_power(&self) {
        self.ac_power.store(probe_system_ac_power(), Ordering::Relaxed);
    }
}

impl PowerIdleGate for SystemPowerIdleGate {
    fn is_on_ac_power(&self) -> bool {
        self.ac_power.load(Ordering::Relaxed)
    }

    fn local_ymd_hour(&self) -> (i32, u32, u32, u8) {
        local_ymd_hour_now()
    }

    fn refresh(&self) {
        self.refresh_ac_power();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct InviteTokenClaims {
    tid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sub: Option<String>,
    #[serde(default)]
    lbl: String,
    iat: u64,
    exp: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IssuedTokenRecord {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_endpoint_id: Option<String>,
    pub created_at: u64,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlockedPeerRecord {
    pub endpoint_id: String,
    pub reason: String,
    pub blocked_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrafficQuotaState {
    pub day_key: String,
    pub month_key: String,
    pub day_bytes: u64,
    pub month_bytes: u64,
    pub total_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tripped_reason: Option<String>,
}

impl TrafficQuotaState {
    fn roll_over(&mut self, ymd: (i32, u32, u32)) {
        let day = format!("{:04}-{:02}-{:02}", ymd.0, ymd.1, ymd.2);
        let month = format!("{:04}-{:02}", ymd.0, ymd.1);
        let mut rolled = false;
        if self.day_key != day {
            self.day_key = day;
            self.day_bytes = 0;
            rolled = true;
        }
        if self.month_key != month {
            self.month_key = month;
            self.month_bytes = 0;
            rolled = true;
        }
        if rolled {
            self.tripped_reason = None;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FriendRelayPersistedState {
    hmac_secret_hex: String,
    #[serde(default)]
    tokens: Vec<IssuedTokenRecord>,
    #[serde(default)]
    blocked_endpoints: BTreeMap<String, BlockedPeerRecord>,
    #[serde(default)]
    usage: TrafficQuotaState,
}

impl FriendRelayPersistedState {
    fn load_or_init(path: &Path) -> Self {
        if let Ok(bytes) = fs::read(path)
            && let Ok(mut parsed) = serde_json::from_slice::<Self>(&bytes)
            && hex::decode(&parsed.hmac_secret_hex).is_ok_and(|b| b.len() == 32)
        {
            let (y, m, d, _) = local_ymd_hour_now();
            parsed.usage.roll_over((y, m, d));
            return parsed;
        }
        let secret: [u8; 32] = rand::random();
        let (y, m, d, _) = local_ymd_hour_now();
        let mut usage = TrafficQuotaState::default();
        usage.roll_over((y, m, d));
        let fresh = Self {
            hmac_secret_hex: hex::encode(secret),
            tokens: Vec::new(),
            blocked_endpoints: BTreeMap::new(),
            usage,
        };
        let _ = fresh.save(path);
        fresh
    }

    fn save(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        write_private(path, &bytes)
    }

    fn hmac_secret(&self) -> [u8; 32] {
        let bytes = hex::decode(&self.hmac_secret_hex).unwrap_or_else(|_| vec![0u8; 32]);
        let mut out = [0u8; 32];
        if bytes.len() == 32 {
            out.copy_from_slice(&bytes);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PeerAuthKind {
    LocalSelf,
    Trusted,
    Paired,
    Token { tid: String, label: String },
}

impl PeerAuthKind {
    fn label(&self) -> &'static str {
        match self {
            PeerAuthKind::LocalSelf => "本机",
            PeerAuthKind::Trusted => "受信好友",
            PeerAuthKind::Paired => "已配对好友",
            PeerAuthKind::Token { .. } => "短期邀请 Token",
        }
    }

    fn token_id(&self) -> Option<&str> {
        match self {
            PeerAuthKind::Token { tid, .. } => Some(tid.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct ActiveRelayPeer {
    endpoint_id: EndpointId,
    connection_id: ConnectionId,
    auth_kind: PeerAuthKind,
    connected_at: u64,
    bytes_forwarded: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FriendRelayPeerView {
    pub endpoint_id: String,
    pub name: String,
    pub platform: Option<String>,
    pub auth_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u64>,
    pub bytes_forwarded: u64,
    pub connected_at: u64,
    pub connection_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IssuedTokenView {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_endpoint_id: Option<String>,
    pub created_at: u64,
    pub expires_at: u64,
    pub revoked: bool,
    pub expired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_link: Option<String>,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FriendRelayUsageView {
    pub day_key: String,
    pub month_key: String,
    pub day_bytes: u64,
    pub daily_limit_bytes: u64,
    pub month_bytes: u64,
    pub monthly_limit_bytes: u64,
    pub total_bytes: u64,
}

/// 自动签发的口令（连通测试、自动借出）的标签前缀：这些由程序自己管，不列在手动签发的口令里
pub const AUTO_TOKEN_PREFIX: &str = "自动·";

/// 「复制给好友」签的口令：列在手动签发的口令里，可以在那里收回
const SHARE_TOKEN_LABEL: &str = "复制给好友的口令";
const SHARE_TOKEN_TTL_SECS: u64 = 7 * 86_400;
/// 剩不到这么久就签新的，免得好友刚导入没两天就过期
const SHARE_TOKEN_RENEW_SECS: u64 = 2 * 86_400;

/// 外面连不连得进本机的中继：请一台不在同一局域网的好友设备从它那边连一次才算数
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ReachState {
    /// 没开分享
    #[default]
    Idle,
    /// 正在请好友测
    Checking,
    /// 好友从外面连通了
    Reachable { url: String, witness: String, rtt_ms: Option<u64>, at: u64 },
    /// 试过的好友都连不进来；hint 是按端口映射情况猜的原因
    Unreachable { hint: String, tried: Vec<ReachAttempt>, at: u64 },
    /// 没有能帮忙测的好友在线（要配对过、不在同一局域网、版本够新）
    NoWitness { at: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReachAttempt {
    pub url: String,
    pub witness: String,
    pub error: String,
}

/// 自动借给了谁、对方收没收
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LentPeerView {
    pub endpoint_id: String,
    pub name: String,
    pub url: String,
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub at: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutoShareView {
    pub reach: ReachState,
    pub lent: Vec<LentPeerView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FriendRelayStatus {
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_tripped_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_https_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_quic_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_url: Option<String>,
    pub reachable_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_fingerprint: Option<String>,
    pub effective_per_client_mbps: u32,
    pub pinhole: RelayPinholeReport,
    pub config: FriendRelayConfig,
    pub usage: FriendRelayUsageView,
    pub active_peers: Vec<FriendRelayPeerView>,
    pub tokens: Vec<IssuedTokenView>,
    pub blocked_peers: Vec<BlockedPeerRecord>,
    pub hop_sessions: Vec<HopSessionView>,
    /// 一键借出的进展：外面连不连得进来、自动借给了谁
    #[serde(default)]
    pub auto_share: AutoShareView,
}

struct FriendRelayRuntime {
    local_id: EndpointId,
    state_path: PathBuf,
    trust: Arc<TrustStore>,
    paired: Arc<TrustStore>,
    config: RwLock<FriendRelayConfig>,
    persisted: Mutex<FriendRelayPersistedState>,
    active_conns: Mutex<HashMap<ConnectionId, ActiveRelayPeer>>,
    relay_service: RwLock<Option<RelayService>>,
    power_gate: Arc<dyn PowerIdleGate>,
    dirty: AtomicBool,
}

impl std::fmt::Debug for FriendRelayRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FriendRelayRuntime")
            .field("local_id", &self.local_id)
            .finish()
    }
}

impl FriendRelayRuntime {
    fn current_power_idle_block(&self) -> Option<String> {
        let cfg = self.config.read().unwrap().clone();
        if cfg.require_ac_power && !self.power_gate.is_on_ac_power() {
            return Some("当前使用电池供电，已按“仅接电源时开放”规则暂停好友中继".into());
        }
        if cfg.idle_only {
            let (_, _, _, hour) = self.power_gate.local_ymd_hour();
            if !hour_in_window(hour, cfg.idle_start_hour, cfg.idle_end_hour) {
                return Some(format!(
                    "当前时段不在闲时窗口（{:02}:00–{:02}:00），好友中继已暂停",
                    cfg.idle_start_hour, cfg.idle_end_hour
                ));
            }
        }
        None
    }

    fn effective_per_client_mbps(&self) -> u32 {
        let cfg = self.config.read().unwrap().clone();
        let active_peers = {
            let active = self.active_conns.lock().unwrap();
            let distinct: HashSet<EndpointId> = active
                .values()
                .filter(|p| p.endpoint_id != self.local_id)
                .map(|p| p.endpoint_id)
                .collect();
            distinct.len().max(1) as u32
        };
        cfg.per_client_mbps
            .min((cfg.total_mbps / active_peers).max(1))
            .max(1)
    }

    fn recompute_dynamic_rate_limit(&self) {
        let Some(svc) = self.relay_service.read().unwrap().clone() else {
            return;
        };
        let mbps = self.effective_per_client_mbps();
        let bps = mbps.saturating_mul(125_000).max(125_000);
        let nz = NonZeroU32::new(bps).expect("non-zero");
        let mut limit = ClientRateLimit::new(nz);
        limit.max_burst_bytes = NonZeroU32::new(bps.saturating_mul(2).max(65_536));
        svc.set_client_rate_limit(Some(limit));
    }

    fn verify_token(&self, raw: &str, peer_ep: EndpointId, now: u64) -> std::result::Result<(String, String), String> {
        let trimmed = raw.trim();
        let Some(rest) = trimmed.strip_prefix(TOKEN_PREFIX) else {
            return Err("邀请 Token 格式无效".into());
        };
        let Some((payload_b64, sig_b64)) = rest.split_once('.') else {
            return Err("邀请 Token 结构无效".into());
        };
        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| "邀请 Token 签名编码无效".to_string())?;
        let payload_bytes = URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|_| "邀请 Token 载荷编码无效".to_string())?;

        let (secret, claims, revoked_or_missing) = {
            let guard = self.persisted.lock().unwrap();
            let secret = guard.hmac_secret();
            let signed_input = format!("{TOKEN_PREFIX}{payload_b64}");
            let expected = hmac_sha256(&secret, signed_input.as_bytes());
            if !constant_time_eq(&sig_bytes, &expected) {
                return Err("邀请 Token 签名校验失败".into());
            }
            let claims: InviteTokenClaims = serde_json::from_slice(&payload_bytes)
                .map_err(|_| "邀请 Token 内容损坏".to_string())?;
            let rec = guard.tokens.iter().find(|t| t.id == claims.tid);
            let bad = match rec {
                None => Some("邀请 Token 不存在或已被清理".to_string()),
                Some(r) if r.revoked_at.is_some() => Some("该邀请 Token 已被主人吊销".to_string()),
                Some(_) => None,
            };
            (secret, claims, bad)
        };
        let _ = secret;
        if let Some(err) = revoked_or_missing {
            return Err(err);
        }
        if now >= claims.exp {
            return Err("邀请 Token 已过期".into());
        }
        if let Some(sub) = claims.sub.as_deref()
            && sub != peer_ep.to_string()
        {
            return Err("邀请 Token 仅限指定好友设备使用".into());
        }
        Ok((claims.tid, claims.lbl))
    }

    fn disconnect_all_external(&self) {
        let Some(svc) = self.relay_service.read().unwrap().clone() else {
            return;
        };
        let targets: Vec<(EndpointId, ConnectionId)> = {
            let active = self.active_conns.lock().unwrap();
            active
                .values()
                .filter(|p| p.endpoint_id != self.local_id)
                .map(|p| (p.endpoint_id, p.connection_id))
                .collect()
        };
        for (ep, cid) in targets {
            svc.clients().disconnect(ep, Some(cid));
        }
    }

    fn disconnect_all(&self) {
        let Some(svc) = self.relay_service.read().unwrap().clone() else {
            return;
        };
        let targets: Vec<(EndpointId, ConnectionId)> = {
            let active = self.active_conns.lock().unwrap();
            active
                .values()
                .map(|p| (p.endpoint_id, p.connection_id))
                .collect()
        };
        for (ep, cid) in targets {
            svc.clients().disconnect(ep, Some(cid));
        }
    }
}

#[derive(Debug)]
struct FriendRelayAccessControl {
    runtime: Arc<FriendRelayRuntime>,
}

impl AccessControl for FriendRelayAccessControl {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        let ep = request.endpoint_id();
        let now = now_secs();

        {
            let mut persisted = self.runtime.persisted.lock().unwrap();
            let (y, m, d, _) = self.runtime.power_gate.local_ymd_hour();
            persisted.usage.roll_over((y, m, d));
            if let Some(ref reason) = persisted.usage.tripped_reason {
                return Access::Deny {
                    reason: Some(format!("403 Forbidden: {reason}")),
                };
            }
            if ep != self.runtime.local_id && persisted.blocked_endpoints.contains_key(&ep.to_string()) {
                return Access::Deny {
                    reason: Some("403 Forbidden: 该设备已被中继主人移除授权".into()),
                };
            }
        }

        if ep != self.runtime.local_id
            && let Some(reason) = self.runtime.current_power_idle_block()
        {
            return Access::Deny {
                reason: Some(format!("403 Forbidden: {reason}")),
            };
        }

        let auth_kind = if let Some(tok) = request.auth_token() {
            match self.runtime.verify_token(&tok, ep, now) {
                Ok((tid, label)) => PeerAuthKind::Token { tid, label },
                Err(reason) => {
                    return Access::Deny {
                        reason: Some(format!("403 Forbidden: {reason}")),
                    };
                }
            }
        } else if ep == self.runtime.local_id {
            PeerAuthKind::LocalSelf
        } else if self.runtime.trust.contains(&ep) {
            PeerAuthKind::Trusted
        } else if self.runtime.paired.contains(&ep) {
            PeerAuthKind::Paired
        } else {
            return Access::Deny {
                reason: Some("403 Forbidden: 仅允许受信/已配对好友或有效短期邀请 Token 接入".into()),
            };
        };

        let max_friends = self
            .runtime
            .config
            .read()
            .unwrap()
            .max_concurrent_friends
            .clamp(1, MAX_ALLOWED_CONCURRENT_FRIENDS);

        {
            let mut active = self.runtime.active_conns.lock().unwrap();
            if ep != self.runtime.local_id {
                let distinct_others: HashSet<EndpointId> = active
                    .values()
                    .filter(|p| p.endpoint_id != self.runtime.local_id && p.endpoint_id != ep)
                    .map(|p| p.endpoint_id)
                    .collect();
                if distinct_others.len() >= max_friends {
                    return Access::Deny {
                        reason: Some(format!(
                            "403 Forbidden: 同时在线好友人数已达上限（{max_friends}）"
                        )),
                    };
                }
            }
            active.insert(
                request.connection_id(),
                ActiveRelayPeer {
                    endpoint_id: ep,
                    connection_id: request.connection_id(),
                    auth_kind,
                    connected_at: now,
                    bytes_forwarded: 0,
                },
            );
        }

        self.runtime.recompute_dynamic_rate_limit();
        Access::Allow
    }

    fn on_disconnect(&self, _endpoint_id: EndpointId, connection_id: ConnectionId) {
        self.runtime.active_conns.lock().unwrap().remove(&connection_id);
        self.runtime.recompute_dynamic_rate_limit();
    }
}

struct RunningRelayInstance {
    server: Server,
    _lease: RelayPortmapLease,
    supervisor: tokio::task::JoinHandle<()>,
}

/// 好友本机共享中继总控：生命周期、Token 签名与吊销、踢人、配额熔断与可观测状态快照。
pub struct FriendRelayManager {
    data_dir: PathBuf,
    runtime: Arc<FriendRelayRuntime>,
    running: tokio::sync::Mutex<Option<RunningRelayInstance>>,
    /// 快照读取用的非阻塞镜像信息
    snapshot_meta: RwLock<Option<RunningMetaSnapshot>>,
    /// 与 `Host` / `Node` 共享的当前好友跳转列表查询（仅用于状态汇总）
    hop_sessions_fn: RwLock<Option<Arc<dyn Fn() -> Vec<HopSessionView> + Send + Sync>>>,
    /// 测试用回调：当流量熔断跳闸时立即通知
    on_quota_trip: RwLock<Option<Arc<dyn Fn(&str) + Send + Sync>>>,
    /// 一键借出的进展，由界面层的后台任务更新
    auto_share: RwLock<AutoShareView>,
}

#[derive(Debug, Clone)]
struct RunningMetaSnapshot {
    https_addr: SocketAddr,
    quic_addr: Option<SocketAddr>,
    primary_url: String,
    reachable_urls: Vec<String>,
    tls_fingerprint: String,
    pinhole: RelayPinholeReport,
}

impl FriendRelayManager {
    pub fn new(
        data_dir: &Path,
        local_id: EndpointId,
        trust: Arc<TrustStore>,
        paired: Arc<TrustStore>,
        initial_cfg: FriendRelayConfig,
    ) -> Arc<Self> {
        Self::with_gate(
            data_dir,
            local_id,
            trust,
            paired,
            initial_cfg,
            Arc::new(SystemPowerIdleGate::new()),
        )
    }

    pub fn with_gate(
        data_dir: &Path,
        local_id: EndpointId,
        trust: Arc<TrustStore>,
        paired: Arc<TrustStore>,
        initial_cfg: FriendRelayConfig,
        power_gate: Arc<dyn PowerIdleGate>,
    ) -> Arc<Self> {
        let _ = fs::create_dir_all(data_dir);
        let state_path = data_dir.join(STATE_FILE);
        let persisted = FriendRelayPersistedState::load_or_init(&state_path);
        let runtime = Arc::new(FriendRelayRuntime {
            local_id,
            state_path,
            trust,
            paired,
            config: RwLock::new(initial_cfg.normalized()),
            persisted: Mutex::new(persisted),
            active_conns: Mutex::new(HashMap::new()),
            relay_service: RwLock::new(None),
            power_gate,
            dirty: AtomicBool::new(false),
        });
        Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            runtime,
            running: tokio::sync::Mutex::new(None),
            snapshot_meta: RwLock::new(None),
            hop_sessions_fn: RwLock::new(None),
            on_quota_trip: RwLock::new(None),
            auto_share: RwLock::new(AutoShareView::default()),
        })
    }

    pub fn set_hop_sessions_provider(
        &self,
        provider: Arc<dyn Fn() -> Vec<HopSessionView> + Send + Sync>,
    ) {
        *self.hop_sessions_fn.write().unwrap() = Some(provider);
    }

    #[doc(hidden)]
    pub fn set_on_quota_trip(&self, cb: Arc<dyn Fn(&str) + Send + Sync>) {
        *self.on_quota_trip.write().unwrap() = Some(cb);
    }

    pub fn config(&self) -> FriendRelayConfig {
        self.runtime.config.read().unwrap().clone()
    }

    pub fn is_running(&self) -> bool {
        self.snapshot_meta.read().unwrap().is_some()
    }

    /// 按指定配置启动好友中继（若已在运行则先平滑重启）。
    pub async fn start(self: &Arc<Self>, mut cfg: FriendRelayConfig) -> Result<FriendRelayStatus> {
        cfg.enabled = true;
        let cfg = cfg.normalized();
        self.stop().await;
        *self.runtime.config.write().unwrap() = cfg.clone();
        fs::create_dir_all(&self.data_dir)
            .with_context(|| format!("建好友中继数据目录失败：{}", self.data_dir.display()))?;

        // 每次启动新实例都准备独立的 Runtime 引用共享持久化状态与连接表
        let v6_addrs: Vec<Ipv6Addr> = if cfg.loopback_only {
            Vec::new()
        } else {
            crate::v6::interface_addrs()
                .into_iter()
                .filter(|(_, ip)| crate::v6::is_global(ip))
                .map(|(_, ip)| ip)
                .collect()
        };

        let mut san_hosts: Vec<String> = Vec::new();
        if let Some(ref host) = cfg.public_host {
            san_hosts.push(host.clone());
        }
        for ip in &v6_addrs {
            san_hosts.push(ip.to_string());
        }
        if !cfg.loopback_only
            && let Ok(def) = netdev::get_default_interface()
        {
            for net in &def.ipv4 {
                let ip = net.addr();
                if !ip.is_unspecified() && !ip.is_loopback() && !ip.is_link_local() {
                    san_hosts.push(ip.to_string());
                }
            }
        }
        san_hosts.extend(["localhost".to_string(), "127.0.0.1".to_string(), "::1".to_string()]);
        san_hosts.sort();
        san_hosts.dedup();

        let (certs, key, tls_fingerprint) = load_or_create_self_signed(&self.data_dir, &san_hosts)?;
        let server_tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("ring supports TLS 1.2/1.3")
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("配置好友中继自签 TLS 证书失败")?;

        let bind_ip: IpAddr = if cfg.loopback_only {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        } else if !v6_addrs.is_empty() {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        };

        let access = Arc::new(FriendRelayAccessControl {
            runtime: self.runtime.clone(),
        });

        let spawn_with_ip = |target_ip: IpAddr| {
            let mut relay_cfg = RelayConfig::new(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)));
            let cert_cfg = CertConfig::Manual {
                server_config: server_tls.clone(),
            };
            relay_cfg.tls = Some(TlsConfig::new(SocketAddr::new(target_ip, cfg.https_port), cert_cfg));
            relay_cfg.access = access.clone();

            let bps = cfg.per_client_mbps.saturating_mul(125_000).max(125_000);
            let mut limit = ClientRateLimit::new(NonZeroU32::new(bps).expect("non-zero"));
            limit.max_burst_bytes = NonZeroU32::new(bps.saturating_mul(2).max(65_536));
            let mut limits = Limits::default();
            limits.client_rx = Some(limit);
            relay_cfg.limits = limits;

            let mut server_cfg = ServerConfig::default();
            server_cfg.relay = Some(relay_cfg);
            server_cfg.quic = cfg.quic_port.filter(|&p| p > 0).map(|qp| {
                let mut q = QuicConfig::new(SocketAddr::new(target_ip, qp));
                q.server_config = Some(server_tls.clone());
                q
            });
            server_cfg
        };

        let server = match Server::spawn(spawn_with_ip(bind_ip)).await {
            Ok(srv) => srv,
            Err(err) if bind_ip.is_ipv6() => {
                warn!("IPv6 通配绑定好友中继失败（{err:#}），回退 IPv4 绑定");
                Server::spawn(spawn_with_ip(IpAddr::V4(Ipv4Addr::UNSPECIFIED)))
                    .await
                    .map_err(|e| {
                        anyhow!(
                            "启动好友共享中继失败（端口 {} 可能已被占用）：{e:#}",
                            cfg.https_port
                        )
                    })?
            }
            Err(err) => {
                bail!(
                    "启动好友共享中继失败（端口 {} 可能已被占用）：{err:#}",
                    cfg.https_port
                );
            }
        };

        *self.runtime.relay_service.write().unwrap() = server.relay_service().cloned();

        let https_addr = server
            .https_addr()
            .ok_or_else(|| anyhow!("好友中继未成功监听 HTTPS 端口"))?;
        let quic_addr = server.quic_addr();

        let (pinhole, lease) = if cfg.auto_portmap && !cfg.loopback_only {
            open_relay_pinhole(
                https_addr.port(),
                quic_addr.map(|a| a.port()),
                v6_addrs.first().copied(),
            )
            .await
        } else {
            (
                RelayPinholeReport {
                    detail: if cfg.loopback_only {
                        "回环隔离测试模式，已跳过路由器开孔".into()
                    } else {
                        "已关闭自动端口映射（仅使用直连 IPv6 或手动端口转发）".into()
                    },
                    ..Default::default()
                },
                RelayPortmapLease::default(),
            )
        };

        let reachable_urls = build_reachable_urls(&cfg, https_addr, &v6_addrs, &pinhole);
        let primary_url = reachable_urls
            .first()
            .cloned()
            .unwrap_or_else(|| format!("https://127.0.0.1:{}", https_addr.port()));

        let metrics = server.metrics().server.clone();
        let initial_bytes = metrics.bytes_sent.get().saturating_add(metrics.bytes_recv.get());

        let supervisor = {
            let mgr = Arc::downgrade(self);
            let runtime = self.runtime.clone();
            let metrics = metrics.clone();
            tokio::spawn(async move {
                let mut last_bytes = initial_bytes;
                let mut tick = tokio::time::interval(Duration::from_millis(200));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let mut last_save = std::time::Instant::now();
                let mut last_ac_check = std::time::Instant::now();
                loop {
                    tick.tick().await;
                    if last_ac_check.elapsed() >= Duration::from_secs(5) {
                        last_ac_check = std::time::Instant::now();
                        // 若使用系统电源探针，放进阻塞池异步刷新，不卡住监控循环
                        let rt = runtime.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            rt.power_gate.refresh();
                        })
                        .await;
                    }

                    let now_bytes = metrics.bytes_sent.get().saturating_add(metrics.bytes_recv.get());
                    let delta = now_bytes.saturating_sub(last_bytes);
                    last_bytes = now_bytes;

                    let cfg_now = runtime.config.read().unwrap().clone();
                    let (y, m, d, _) = runtime.power_gate.local_ymd_hour();

                    let mut newly_tripped: Option<String> = None;
                    let mut should_save_now = false;
                    {
                        let mut persisted = runtime.persisted.lock().unwrap();
                        let prev_day = persisted.usage.day_key.clone();
                        persisted.usage.roll_over((y, m, d));
                        if persisted.usage.day_key != prev_day {
                            should_save_now = true;
                        }
                        if delta > 0 {
                            persisted.usage.day_bytes = persisted.usage.day_bytes.saturating_add(delta);
                            persisted.usage.month_bytes = persisted.usage.month_bytes.saturating_add(delta);
                            persisted.usage.total_bytes = persisted.usage.total_bytes.saturating_add(delta);
                            runtime.dirty.store(true, Ordering::Relaxed);
                        }

                        let daily_lim = cfg_now.effective_daily_quota_bytes();
                        let monthly_lim = cfg_now.effective_monthly_quota_bytes();
                        if persisted.usage.tripped_reason.is_none() {
                            if daily_lim > 0 && persisted.usage.day_bytes >= daily_lim {
                                let msg = format!(
                                    "已触及每日流量熔断上限（{}）",
                                    format_bytes(daily_lim)
                                );
                                persisted.usage.tripped_reason = Some(msg.clone());
                                newly_tripped = Some(msg);
                                should_save_now = true;
                            } else if monthly_lim > 0 && persisted.usage.month_bytes >= monthly_lim {
                                let msg = format!(
                                    "已触及每月流量熔断上限（{}）",
                                    format_bytes(monthly_lim)
                                );
                                persisted.usage.tripped_reason = Some(msg.clone());
                                newly_tripped = Some(msg);
                                should_save_now = true;
                            }
                        }

                        if should_save_now
                            || (runtime.dirty.load(Ordering::Relaxed)
                                && last_save.elapsed() >= Duration::from_secs(15))
                        {
                            let _ = persisted.save(&runtime.state_path);
                            runtime.dirty.store(false, Ordering::Relaxed);
                            last_save = std::time::Instant::now();
                        }
                    }

                    if delta > 0 {
                        let mut active = runtime.active_conns.lock().unwrap();
                        let ext_count = active
                            .values()
                            .filter(|p| p.endpoint_id != runtime.local_id)
                            .count();
                        if ext_count > 0 {
                            let share = (delta / ext_count as u64).max(1);
                            for peer in active.values_mut() {
                                if peer.endpoint_id != runtime.local_id {
                                    peer.bytes_forwarded = peer.bytes_forwarded.saturating_add(share);
                                }
                            }
                        } else {
                            let total = active.len().max(1) as u64;
                            let share = (delta / total).max(1);
                            for peer in active.values_mut() {
                                peer.bytes_forwarded = peer.bytes_forwarded.saturating_add(share);
                            }
                        }
                    }

                    if let Some(ref reason) = newly_tripped {
                        warn!(%reason, "好友共享中继触发流量熔断，立即断开活跃中继连接");
                        runtime.disconnect_all();
                        if let Some(m) = mgr.upgrade()
                            && let Some(cb) = m.on_quota_trip.read().unwrap().as_ref()
                        {
                            cb(reason);
                        }
                    } else if runtime.current_power_idle_block().is_some() {
                        runtime.disconnect_all_external();
                    }
                }
            })
        };

        // 如果系统电源门控需要周期刷新，额外做一次初始同步
        let meta = RunningMetaSnapshot {
            https_addr,
            quic_addr,
            primary_url: primary_url.clone(),
            reachable_urls: reachable_urls.clone(),
            tls_fingerprint: tls_fingerprint.clone(),
            pinhole: pinhole.clone(),
        };
        *self.snapshot_meta.write().unwrap() = Some(meta);

        let mut guard = self.running.lock().await;
        *guard = Some(RunningRelayInstance {
            server,
            _lease: lease,
            supervisor,
        });
        drop(guard);

        info!(
            url = %self.snapshot_meta.read().unwrap().as_ref().map(|m| m.primary_url.as_str()).unwrap_or(""),
            "好友本机共享中继已启动（默认严格白名单 + 限速/配额护栏已生效）"
        );
        Ok(self.status(None))
    }

    pub async fn stop(&self) {
        let prev = { self.running.lock().await.take() };
        *self.snapshot_meta.write().unwrap() = None;
        *self.runtime.relay_service.write().unwrap() = None;
        if let Some(inst) = prev {
            inst.supervisor.abort();
            let _ = inst.server.shutdown().await;
        }
        self.runtime.active_conns.lock().unwrap().clear();
        let persisted = self.runtime.persisted.lock().unwrap();
        let _ = persisted.save(&self.runtime.state_path);
        self.runtime.dirty.store(false, Ordering::Relaxed);
    }

    /// 热更新配置：若仅改限速/配额/空闲策略/人数上限，不中断当前服务器；若端口/公网地址/开关变化则重启或关闭。
    pub async fn apply_config(self: &Arc<Self>, next: FriendRelayConfig) -> Result<FriendRelayStatus> {
        let next = next.normalized();
        let prev = self.config();
        let running_now = self.is_running();

        if !next.enabled {
            *self.runtime.config.write().unwrap() = next;
            self.stop().await;
            return Ok(self.status(None));
        }

        let need_restart = !running_now
            || prev.https_port != next.https_port
            || prev.quic_port != next.quic_port
            || prev.public_host != next.public_host
            || prev.auto_portmap != next.auto_portmap
            || prev.loopback_only != next.loopback_only;

        if need_restart {
            return self.start(next).await;
        }

        *self.runtime.config.write().unwrap() = next;
        self.runtime.recompute_dynamic_rate_limit();
        if self.runtime.current_power_idle_block().is_some() {
            self.runtime.disconnect_all_external();
        }
        Ok(self.status(None))
    }

    /// 签发受 HMAC-SHA256 保护的短期邀请 Token（可绑定特定好友设备公钥），并同时产出分享口令与名片。
    pub fn issue_token(
        &self,
        label: &str,
        bound_endpoint_id: Option<&str>,
        ttl_secs: u64,
    ) -> Result<(IssuedTokenRecord, Option<String>, Option<RelayOfferCard>)> {
        self.issue_token_at(label, bound_endpoint_id, ttl_secs, None)
    }

    /// 和 [`Self::issue_token`] 一样，但名片和链接里用指定的地址（好友实测连得通的那个），不用默认的第一个
    fn issue_token_at(
        &self,
        label: &str,
        bound_endpoint_id: Option<&str>,
        ttl_secs: u64,
        url: Option<&str>,
    ) -> Result<(IssuedTokenRecord, Option<String>, Option<RelayOfferCard>)> {
        let ttl = ttl_secs.clamp(60, 30 * 24 * 3600);
        let bound = bound_endpoint_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.parse::<EndpointId>()
                    .map(|ep| ep.to_string())
                    .map_err(|e| anyhow!("好友设备 ID 无效：{e}"))
            })
            .transpose()?;

        let clean_label: String = label
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .chars()
            .take(40)
            .collect();
        let final_label = if clean_label.is_empty() {
            "好友临时凭证".to_string()
        } else {
            clean_label
        };

        let now = now_secs();
        let exp = now.saturating_add(ttl);
        let tid_bytes: [u8; 8] = rand::random();
        let tid = format!("tok_{}", hex::encode(tid_bytes));

        let claims = InviteTokenClaims {
            tid: tid.clone(),
            sub: bound.clone(),
            lbl: final_label.clone(),
            iat: now,
            exp,
        };
        let payload_json = serde_json::to_vec(&claims)?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload_json);
        let unsigned = format!("{TOKEN_PREFIX}{payload_b64}");

        let record = {
            let mut persisted = self.runtime.persisted.lock().unwrap();
            let secret = persisted.hmac_secret();
            let sig = hmac_sha256(&secret, unsigned.as_bytes());
            let token = format!("{unsigned}.{}", URL_SAFE_NO_PAD.encode(sig));
            let rec = IssuedTokenRecord {
                id: tid.clone(),
                label: final_label,
                bound_endpoint_id: bound,
                created_at: now,
                expires_at: exp,
                revoked_at: None,
                token,
            };
            persisted.tokens.insert(0, rec.clone());
            // 仅清理超过 60 条的已过期/已吊销历史，避免文件无限膨胀
            if persisted.tokens.len() > 60 {
                let mut kept = Vec::with_capacity(60);
                for t in persisted.tokens.drain(..) {
                    if kept.len() < 40 || (t.revoked_at.is_none() && t.expires_at > now) {
                        kept.push(t);
                    }
                }
                persisted.tokens = kept;
            }
            persisted.save(&self.runtime.state_path)?;
            rec
        };

        let cfg = self.config();
        let meta = self.snapshot_meta.read().unwrap().clone().map(|mut m| {
            if let Some(url) = url {
                m.primary_url = url.to_string();
            }
            m
        });
        let (share_link, offer_card) = if let Some(meta) = meta {
            let relay_name = cfg
                .display_name
                .clone()
                .unwrap_or_else(|| "好友共享中继".to_string());
            let entry = RelayEntry {
                id: String::new(),
                name: relay_name.clone(),
                url: meta.primary_url.clone(),
                token: Some(record.token.clone()),
                tls_fingerprint: Some(meta.tls_fingerprint.clone()),
                enabled: true,
                allow_screen: cfg.allow_screen,
                max_screen_mbps: Some(cfg.max_screen_mbps),
                quic_port: meta.quic_addr.map(|a| a.port()),
            };
            let link = build_relay_link(&entry).ok();
            let card = RelayOfferCard {
                url: meta.primary_url,
                name: relay_name,
                token: record.token.clone(),
                tls_fingerprint: Some(meta.tls_fingerprint),
                allow_screen: cfg.allow_screen,
                max_screen_mbps: Some(cfg.max_screen_mbps),
                quic_port: meta.quic_addr.map(|a| a.port()),
                expires_at_unix: Some(exp),
                lender_name: None,
            };
            (link, Some(card))
        } else {
            (None, None)
        };

        Ok((record, share_link, offer_card))
    }

    /// 立即吊销指定 Token 并秒断正在使用该 Token 的活跃连接。
    pub fn revoke_token(&self, token_id: &str) -> Result<bool> {
        let now = now_secs();
        let changed = {
            let mut persisted = self.runtime.persisted.lock().unwrap();
            let mut hit = false;
            for rec in &mut persisted.tokens {
                if rec.id == token_id && rec.revoked_at.is_none() {
                    rec.revoked_at = Some(now);
                    hit = true;
                }
            }
            if hit {
                persisted.save(&self.runtime.state_path)?;
            }
            hit
        };

        if let Some(svc) = self.runtime.relay_service.read().unwrap().clone() {
            let victims: Vec<(EndpointId, ConnectionId)> = {
                let active = self.runtime.active_conns.lock().unwrap();
                active
                    .values()
                    .filter(|p| p.auth_kind.token_id() == Some(token_id))
                    .map(|p| (p.endpoint_id, p.connection_id))
                    .collect()
            };
            for (ep, cid) in victims {
                svc.clients().disconnect(ep, Some(cid));
            }
        }
        Ok(changed)
    }

    /// 一键踢出正在借用中继的好友：秒断活跃连接、吊销其名下 Token，并可选加入临时/永久拒绝名单。
    pub fn kick_peer(&self, endpoint_id: &str, revoke_tokens: bool, block_peer: bool) -> Result<bool> {
        let ep: EndpointId = endpoint_id
            .trim()
            .parse()
            .map_err(|e| anyhow!("设备 ID 无效：{e}"))?;
        let ep_str = ep.to_string();
        let now = now_secs();

        let used_tids: HashSet<String> = {
            let active = self.runtime.active_conns.lock().unwrap();
            active
                .values()
                .filter(|p| p.endpoint_id == ep)
                .filter_map(|p| p.auth_kind.token_id().map(str::to_string))
                .collect()
        };

        {
            let mut persisted = self.runtime.persisted.lock().unwrap();
            if revoke_tokens {
                for rec in &mut persisted.tokens {
                    if rec.revoked_at.is_none()
                        && (rec.bound_endpoint_id.as_deref() == Some(ep_str.as_str())
                            || used_tids.contains(&rec.id))
                    {
                        rec.revoked_at = Some(now);
                    }
                }
            }
            if block_peer && ep != self.runtime.local_id {
                persisted.blocked_endpoints.insert(
                    ep_str.clone(),
                    BlockedPeerRecord {
                        endpoint_id: ep_str,
                        reason: "已被中继主人移出共享名单".into(),
                        blocked_at: now,
                    },
                );
            }
            persisted.save(&self.runtime.state_path)?;
        }

        let disconnected = if let Some(svc) = self.runtime.relay_service.read().unwrap().clone() {
            svc.clients().disconnect(ep, None)
        } else {
            false
        };
        Ok(disconnected || revoke_tokens || block_peer)
    }

    pub fn unblock_peer(&self, endpoint_id: &str) -> Result<bool> {
        let mut persisted = self.runtime.persisted.lock().unwrap();
        let removed = persisted.blocked_endpoints.remove(endpoint_id.trim()).is_some();
        if removed {
            persisted.save(&self.runtime.state_path)?;
        }
        Ok(removed)
    }

    pub fn reset_daily_quota(&self) -> Result<()> {
        let mut persisted = self.runtime.persisted.lock().unwrap();
        let (y, m, d, _) = self.runtime.power_gate.local_ymd_hour();
        persisted.usage.roll_over((y, m, d));
        persisted.usage.day_bytes = 0;
        persisted.usage.tripped_reason = None;
        persisted.save(&self.runtime.state_path)
    }

    /// 强制刷新电源状态并即时应用（供测试或桌面托盘事件调用）。
    pub fn refresh_power_gate(&self) {
        if self.runtime.current_power_idle_block().is_some() {
            self.runtime.disconnect_all_external();
        }
    }

    /// 获取可观测状态快照（含在线借用好友、设备名、延迟、已转发流量、配额消耗与活跃跳板）。
    pub fn status(&self, node: Option<&Node>) -> FriendRelayStatus {
        let cfg = self.config();
        let meta = self.snapshot_meta.read().unwrap().clone();
        let now = now_secs();
        let paused_reason = if meta.is_some() {
            self.runtime.current_power_idle_block()
        } else {
            None
        };

        let statuses: HashMap<String, (Option<u64>, bool)> = node
            .map(|n| {
                n.devices()
                    .into_iter()
                    .map(|st| {
                        let rtt = match st.state {
                            PresenceState::Online => st.path.and_then(|p| p.rtt_ms),
                            _ => None,
                        };
                        (st.endpoint_id, (rtt, true))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let recent_map: HashMap<String, (String, String)> = node
            .map(|n| {
                n.recent
                    .list()
                    .into_iter()
                    .map(|d| (d.endpoint_id, (d.name, d.platform)))
                    .collect()
            })
            .unwrap_or_default();

        let mut peer_groups: BTreeMap<String, FriendRelayPeerView> = BTreeMap::new();
        {
            let active = self.runtime.active_conns.lock().unwrap();
            for p in active.values() {
                if p.endpoint_id == self.runtime.local_id {
                    continue;
                }
                let ep_str = p.endpoint_id.to_string();
                let (name, platform) = self
                    .runtime
                    .trust
                    .get(&ep_str)
                    .or_else(|| self.runtime.paired.get(&ep_str))
                    .map(|d| (d.name, Some(d.platform)))
                    .or_else(|| {
                        recent_map
                            .get(&ep_str)
                            .map(|(n, plat)| (n.clone(), Some(plat.clone())))
                    })
                    .unwrap_or_else(|| (format!("好友 {}", p.endpoint_id.fmt_short()), None));
                let rtt_ms = statuses.get(&ep_str).and_then(|(r, _)| *r);

                peer_groups
                    .entry(ep_str.clone())
                    .and_modify(|view| {
                        view.bytes_forwarded = view.bytes_forwarded.saturating_add(p.bytes_forwarded);
                        view.connected_at = view.connected_at.min(p.connected_at);
                        view.connection_count += 1;
                    })
                    .or_insert_with(|| FriendRelayPeerView {
                        endpoint_id: ep_str,
                        name,
                        platform,
                        auth_source: p.auth_kind.label().to_string(),
                        token_id: p.auth_kind.token_id().map(str::to_string),
                        rtt_ms,
                        bytes_forwarded: p.bytes_forwarded,
                        connected_at: p.connected_at,
                        connection_count: 1,
                    });
            }
        }

        let (usage, quota_tripped_reason, tokens, blocked_peers) = {
            let mut persisted = self.runtime.persisted.lock().unwrap();
            let (y, m, d, _) = self.runtime.power_gate.local_ymd_hour();
            persisted.usage.roll_over((y, m, d));

            let usage = FriendRelayUsageView {
                day_key: persisted.usage.day_key.clone(),
                month_key: persisted.usage.month_key.clone(),
                day_bytes: persisted.usage.day_bytes,
                daily_limit_bytes: cfg.effective_daily_quota_bytes(),
                month_bytes: persisted.usage.month_bytes,
                monthly_limit_bytes: cfg.effective_monthly_quota_bytes(),
                total_bytes: persisted.usage.total_bytes,
            };
            let relay_name = cfg
                .display_name
                .clone()
                .unwrap_or_else(|| "好友共享中继".to_string());
            let tokens: Vec<IssuedTokenView> = persisted
                .tokens
                .iter()
                .filter(|t| !t.label.starts_with(AUTO_TOKEN_PREFIX))
                .map(|t| {
                    let share_link = meta.as_ref().and_then(|m| {
                        build_relay_link(&RelayEntry {
                            id: String::new(),
                            name: relay_name.clone(),
                            url: m.primary_url.clone(),
                            token: Some(t.token.clone()),
                            tls_fingerprint: Some(m.tls_fingerprint.clone()),
                            enabled: true,
                            allow_screen: cfg.allow_screen,
                            max_screen_mbps: Some(cfg.max_screen_mbps),
                            quic_port: m.quic_addr.map(|a| a.port()),
                        })
                        .ok()
                    });
                    IssuedTokenView {
                        id: t.id.clone(),
                        label: t.label.clone(),
                        bound_endpoint_id: t.bound_endpoint_id.clone(),
                        created_at: t.created_at,
                        expires_at: t.expires_at,
                        revoked: t.revoked_at.is_some(),
                        expired: now >= t.expires_at,
                        share_link,
                        token: t.token.clone(),
                    }
                })
                .collect();
            let blocked: Vec<BlockedPeerRecord> = persisted.blocked_endpoints.values().cloned().collect();
            (
                usage,
                persisted.usage.tripped_reason.clone(),
                tokens,
                blocked,
            )
        };

        let hop_sessions = self
            .hop_sessions_fn
            .read()
            .unwrap()
            .as_ref()
            .map(|f| f())
            .unwrap_or_default();

        let effective_per_client_mbps = self.runtime.effective_per_client_mbps();
        let auto_share = self.auto_share();

        match meta {
            Some(meta) => FriendRelayStatus {
                running: true,
                paused_reason,
                quota_tripped_reason,
                listen_https_addr: Some(meta.https_addr.to_string()),
                listen_quic_addr: meta.quic_addr.map(|a| a.to_string()),
                primary_url: Some(meta.primary_url),
                reachable_urls: meta.reachable_urls,
                tls_fingerprint: Some(meta.tls_fingerprint),
                effective_per_client_mbps,
                pinhole: meta.pinhole,
                config: cfg,
                usage,
                active_peers: peer_groups.into_values().collect(),
                tokens,
                blocked_peers,
                hop_sessions,
                auto_share: auto_share.clone(),
            },
            None => FriendRelayStatus {
                running: false,
                paused_reason: None,
                quota_tripped_reason,
                listen_https_addr: None,
                listen_quic_addr: None,
                primary_url: None,
                reachable_urls: Vec::new(),
                tls_fingerprint: None,
                effective_per_client_mbps,
                pinhole: RelayPinholeReport::default(),
                config: cfg,
                usage,
                active_peers: Vec::new(),
                tokens,
                blocked_peers,
                hop_sessions,
                auto_share,
            },
        }
    }

    /// 为指定好友生成绑定的单向短期授权名片（供 P2P 一键借出推送）。
    pub fn build_offer_for_peer(
        &self,
        peer_endpoint_id: &str,
        peer_name: &str,
        ttl_secs: u64,
        lender_name: Option<String>,
    ) -> Result<RelayOfferCard> {
        if !self.is_running() {
            bail!("本机好友共享中继尚未开启，请先一键开启“将本机作为好友中继分享给亲友”");
        }
        let label = format!("借给 {peer_name}");
        let (_rec, _link, card) = self.issue_token(&label, Some(peer_endpoint_id), ttl_secs)?;
        let mut card = card.ok_or_else(|| anyhow!("无法生成好友中继名片"))?;
        card.lender_name = lender_name;
        Ok(card)
    }

    /// 自动借出、连通测试用：给指定设备签一张只它能用的名片，地址用指定的那个。口令不列在手动签发的口令里
    pub fn auto_card(
        &self,
        peer_endpoint_id: &str,
        purpose: &str,
        url: &str,
        ttl_secs: u64,
        lender_name: Option<String>,
    ) -> Result<RelayOfferCard> {
        if !self.is_running() {
            bail!("本机好友共享中继没在运行");
        }
        let label = format!("{AUTO_TOKEN_PREFIX}{purpose}");
        let (_rec, _link, card) = self.issue_token_at(&label, Some(peer_endpoint_id), ttl_secs, Some(url))?;
        let mut card = card.ok_or_else(|| anyhow!("无法生成好友中继名片"))?;
        card.lender_name = lender_name;
        Ok(card)
    }

    /// 复制给好友的分享口令：不绑设备，谁拿到都能导入；地址用外面实测连通的那个。
    /// 已有一张还剩 2 天以上的就接着用（每点一次复制都签新的，口令列表会越堆越多），快过期了才签新的 7 天口令。
    /// 返回口令和到期时间（秒）
    pub fn share_link(&self, url: &str) -> Result<(String, u64)> {
        if !self.is_running() {
            bail!("本机好友共享中继没在运行");
        }
        let now = now_secs();
        let reusable = {
            let persisted = self.runtime.persisted.lock().unwrap();
            persisted
                .tokens
                .iter()
                .find(|t| {
                    t.label == SHARE_TOKEN_LABEL
                        && t.bound_endpoint_id.is_none()
                        && t.revoked_at.is_none()
                        && t.expires_at > now + SHARE_TOKEN_RENEW_SECS
                })
                .cloned()
        };
        let record = match reusable {
            Some(rec) => rec,
            None => self.issue_token_at(SHARE_TOKEN_LABEL, None, SHARE_TOKEN_TTL_SECS, Some(url))?.0,
        };
        let meta = self.snapshot_meta.read().unwrap().clone().ok_or_else(|| anyhow!("本机好友共享中继没在运行"))?;
        let cfg = self.config();
        let entry = RelayEntry {
            id: String::new(),
            name: cfg.display_name.clone().unwrap_or_else(|| "好友共享中继".to_string()),
            url: url.to_string(),
            token: Some(record.token.clone()),
            tls_fingerprint: Some(meta.tls_fingerprint.clone()),
            enabled: true,
            allow_screen: cfg.allow_screen,
            max_screen_mbps: Some(cfg.max_screen_mbps),
            quic_port: meta.quic_addr.map(|a| a.port()),
        };
        Ok((build_relay_link(&entry)?, record.expires_at))
    }

    /// 可以请外面的好友来测的地址：去掉本机回环、局域网地址（那些外面肯定连不上）
    pub fn share_candidates(&self) -> Vec<String> {
        let Some(meta) = self.snapshot_meta.read().unwrap().clone() else {
            return Vec::new();
        };
        meta.reachable_urls.into_iter().filter(|u| url_is_public(u)).collect()
    }

    /// 外面连不进来时按端口映射的情况猜原因，给界面一句人话
    pub fn unreachable_hint(&self) -> String {
        let Some(meta) = self.snapshot_meta.read().unwrap().clone() else {
            return "中继没在运行".into();
        };
        let p = &meta.pinhole;
        let mapped_v4 = p
            .ipv4_mapped_tcp
            .as_deref()
            .and_then(|s| s.parse::<SocketAddr>().ok())
            .and_then(|a| match a.ip() {
                IpAddr::V4(v4) => Some(v4),
                IpAddr::V6(_) => None,
            });
        let has_v6 = meta.reachable_urls.iter().any(|u| u.contains('[') && url_is_public(u));
        match mapped_v4 {
            Some(ip) if is_cgnat_or_private(ip) => {
                "路由器开了端口，但路由器外面还有一层运营商级 NAT（拿到的不是公网 IP），外面连不进来".into()
            }
            Some(_) => "路由器开了端口，外面还是连不进来，可能是运营商级 NAT 或防火墙拦住了".into(),
            None if has_v6 => "路由器没开 UPnP，IPv6 地址外面也连不进来（可能被路由器防火墙拦了）".into(),
            None => "路由器没开 UPnP / NAT-PMP，也没有公网 IPv6，外面连不进来".into(),
        }
    }

    pub fn auto_share(&self) -> AutoShareView {
        self.auto_share.read().unwrap().clone()
    }

    pub fn set_reach(&self, reach: ReachState) {
        self.auto_share.write().unwrap().reach = reach;
    }

    pub fn set_lent(&self, lent: Vec<LentPeerView>) {
        self.auto_share.write().unwrap().lent = lent;
    }
}

/// 读出好友中继口令里写的过期时间（不验签名），见 [`crate::relay::relay_token_expires_at`]
pub fn token_expires_at(token: &str) -> Option<u64> {
    crate::relay::relay_token_expires_at(token)
}

/// 中继地址的主机是不是外面能连的：不是回环、局域网、链路本地、运营商级 NAT 内网
fn url_is_public(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw) else { return false };
    match url.host() {
        Some(url::Host::Ipv4(v4)) => !(v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() || is_cgnat_or_private(v4)),
        Some(url::Host::Ipv6(v6)) => {
            let seg = v6.segments()[0];
            !(v6.is_loopback() || v6.is_unspecified() || (seg & 0xfe00) == 0xfc00 || (seg & 0xffc0) == 0xfe80)
        }
        Some(url::Host::Domain(d)) => d != "localhost",
        None => false,
    }
}

/// 私有地址或者运营商级 NAT 用的 100.64.0.0/10
fn is_cgnat_or_private(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_private() || (o[0] == 100 && (64..128).contains(&o[1]))
}

fn strip_brackets(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_string()
}

fn format_url_host_port(host: &str, port: u16) -> String {
    let clean = strip_brackets(host);
    let host_part = if clean.contains(':') {
        format!("[{clean}]")
    } else {
        clean
    };
    if port == 443 {
        format!("https://{host_part}")
    } else {
        format!("https://{host_part}:{port}")
    }
}

fn push_unique_url(urls: &mut Vec<String>, u: String) {
    if !urls.contains(&u) {
        urls.push(u);
    }
}

fn build_reachable_urls(
    cfg: &FriendRelayConfig,
    https_addr: SocketAddr,
    v6_addrs: &[Ipv6Addr],
    pinhole: &RelayPinholeReport,
) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(ref host) = cfg.public_host {
        push_unique_url(&mut urls, format_url_host_port(host, https_addr.port()));
    }
    if cfg.loopback_only {
        push_unique_url(&mut urls, format!("https://127.0.0.1:{}", https_addr.port()));
        return urls;
    }
    if let Some(ref v6_pcp) = pinhole.ipv6_pcp_tcp
        && let Ok(sock) = v6_pcp.parse::<SocketAddr>()
    {
        push_unique_url(&mut urls, format_url_host_port(&sock.ip().to_string(), sock.port()));
    }
    for ip in v6_addrs {
        push_unique_url(&mut urls, format_url_host_port(&ip.to_string(), https_addr.port()));
    }
    if let Some(ref v4_mapped) = pinhole.ipv4_mapped_tcp
        && let Ok(sock) = v4_mapped.parse::<SocketAddr>()
    {
        push_unique_url(&mut urls, format_url_host_port(&sock.ip().to_string(), sock.port()));
    }
    if urls.is_empty() {
        let fallback_host = match https_addr.ip() {
            IpAddr::V4(v4) if v4.is_unspecified() => "127.0.0.1".to_string(),
            IpAddr::V6(v6) if v6.is_unspecified() => "::1".to_string(),
            ip => ip.to_string(),
        };
        push_unique_url(
            &mut urls,
            format_url_host_port(&fallback_host, https_addr.port()),
        );
    }
    urls
}

fn load_or_create_self_signed(
    data_dir: &Path,
    san_hosts: &[String],
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>, String)> {
    let cert_path = data_dir.join(CERT_FILE);
    let key_path = data_dir.join(KEY_FILE);
    let hosts_path = data_dir.join(CERT_HOSTS_FILE);
    let hosts_sig = san_hosts.join(",");

    if cert_path.exists()
        && key_path.exists()
        && fs::read_to_string(&hosts_path).ok().as_deref().map(str::trim) == Some(hosts_sig.as_str())
        && let (Ok(cert_pem), Ok(key_pem)) = (fs::read(&cert_path), fs::read(&key_path))
        && let (Ok(certs), Ok(key)) = (
            parse_certs(&cert_pem),
            PrivateKeyDer::from_pem_slice(&key_pem),
        )
    {
        let fp = cert_sha256_hex(certs[0].as_ref());
        return Ok((certs, key, fp));
    }

    let ck = rcgen::generate_simple_self_signed(san_hosts.to_vec())
        .context("生成好友中继自签 TLS 证书失败")?;
    let cert_pem = ck.cert.pem();
    let key_pem = ck.signing_key.serialize_pem();
    write_private(&key_path, key_pem.as_bytes())
        .with_context(|| format!("写入好友中继私钥失败：{}", key_path.display()))?;
    fs::write(&cert_path, cert_pem.as_bytes())
        .with_context(|| format!("写入好友中继证书失败：{}", cert_path.display()))?;
    fs::write(&hosts_path, format!("{hosts_sig}\n"))
        .with_context(|| format!("写入好友中继 SAN 记录失败：{}", hosts_path.display()))?;

    let certs = parse_certs(cert_pem.as_bytes())?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| anyhow!("解析好友中继私钥失败：{e}"))?;
    let fp = cert_sha256_hex(certs[0].as_ref());
    Ok((certs, key, fp))
}

fn parse_certs(pem_bytes: &[u8]) -> Result<Vec<CertificateDer<'static>>> {
    let certs: Vec<_> = CertificateDer::pem_slice_iter(pem_bytes)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| anyhow!("解析证书 PEM 失败：{e}"))?;
    if certs.is_empty() {
        bail!("证书文件里没有可用证书");
    }
    Ok(certs)
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        k_block[..32].copy_from_slice(&digest);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn hour_in_window(hour: u8, start: u8, end: u8) -> bool {
    if start == end {
        return true;
    }
    if start < end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.0;
    let mut idx = 0;
    while value >= 1024.0 && idx < units.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    format!("{value:.1} {}", units[idx])
}

#[cfg(unix)]
fn local_ymd_hour_now() -> (i32, u32, u32, u8) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ptr = unsafe { libc::localtime_r(&secs, &mut tm) };
    if ptr.is_null() {
        return utc_ymd_hour_now();
    }
    (
        tm.tm_year + 1900,
        (tm.tm_mon + 1).max(1) as u32,
        tm.tm_mday.max(1) as u32,
        tm.tm_hour.clamp(0, 23) as u8,
    )
}

#[cfg(windows)]
#[repr(C)]
struct WinSystemTime {
    w_year: u16,
    w_month: u16,
    w_day_of_week: u16,
    w_day: u16,
    w_hour: u16,
    w_minute: u16,
    w_second: u16,
    w_milliseconds: u16,
}

#[cfg(windows)]
#[repr(C)]
struct WinSystemPowerStatus {
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
    system_status_flag: u8,
    battery_life_time: u32,
    battery_full_life_time: u32,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLocalTime(lp_system_time: *mut WinSystemTime);
    fn GetSystemPowerStatus(lp_system_power_status: *mut WinSystemPowerStatus) -> i32;
}

#[cfg(windows)]
fn local_ymd_hour_now() -> (i32, u32, u32, u8) {
    let mut st = WinSystemTime {
        w_year: 1970,
        w_month: 1,
        w_day_of_week: 0,
        w_day: 1,
        w_hour: 0,
        w_minute: 0,
        w_second: 0,
        w_milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    (
        i32::from(st.w_year),
        u32::from(st.w_month).max(1),
        u32::from(st.w_day).max(1),
        (st.w_hour % 24) as u8,
    )
}

#[cfg(not(any(unix, windows)))]
fn local_ymd_hour_now() -> (i32, u32, u32, u8) {
    utc_ymd_hour_now()
}

#[cfg_attr(windows, allow(dead_code))]
fn utc_ymd_hour_now() -> (i32, u32, u32, u8) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let hour = ((secs % 86_400) / 3600) as u8;
    // Howard Hinnant civil_from_days
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m as u32, d as u32, hour)
}

fn probe_system_ac_power() -> bool {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("pmset").args(["-g", "batt"]).output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            if text.contains("Battery Power") {
                return false;
            }
        }
        true
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
            return true;
        };
        let mut saw_battery = false;
        let mut mains_online = false;
        for entry in entries.flatten() {
            let dir = entry.path();
            let kind = fs::read_to_string(dir.join("type")).unwrap_or_default();
            match kind.trim() {
                "Mains" => {
                    if fs::read_to_string(dir.join("online"))
                        .unwrap_or_default()
                        .trim()
                        == "1"
                    {
                        mains_online = true;
                    }
                }
                "Battery" => saw_battery = true,
                _ => {}
            }
        }
        if saw_battery && !mains_online {
            return false;
        }
        true
    }
    #[cfg(windows)]
    {
        let mut sps = WinSystemPowerStatus {
            ac_line_status: 255,
            battery_flag: 0,
            battery_life_percent: 255,
            system_status_flag: 0,
            battery_life_time: 0,
            battery_full_life_time: 0,
        };
        let ok = unsafe { GetSystemPowerStatus(&mut sps) };
        if ok != 0 && sps.ac_line_status == 0 {
            return false;
        }
        true
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[derive(Debug)]
    struct FixedGate {
        ac: AtomicBool,
        hour: Mutex<u8>,
        ymd: Mutex<(i32, u32, u32)>,
    }

    impl FixedGate {
        fn new(ac: bool, hour: u8) -> Arc<Self> {
            Arc::new(Self {
                ac: AtomicBool::new(ac),
                hour: Mutex::new(hour),
                ymd: Mutex::new((2026, 12, 2)),
            })
        }
    }

    impl PowerIdleGate for FixedGate {
        fn is_on_ac_power(&self) -> bool {
            self.ac.load(Ordering::Relaxed)
        }
        fn local_ymd_hour(&self) -> (i32, u32, u32, u8) {
            let (y, m, d) = *self.ymd.lock().unwrap();
            (y, m, d, *self.hour.lock().unwrap())
        }
    }

    #[test]
    fn hour_window_handles_daytime_and_overnight() {
        assert!(hour_in_window(23, 23, 8));
        assert!(hour_in_window(0, 23, 8));
        assert!(hour_in_window(7, 23, 8));
        assert!(!hour_in_window(8, 23, 8));
        assert!(!hour_in_window(22, 23, 8));

        assert!(hour_in_window(10, 9, 17));
        assert!(!hour_in_window(17, 9, 17));
        assert!(hour_in_window(12, 0, 0));
    }

    /// 自动借出：能从口令里读出过期时间；自动签的口令不列在手动口令里；外面能连的地址才拿去请好友测
    #[test]
    fn auto_share_helpers() {
        let dir = std::env::temp_dir().join(format!("p2pcli-fr-auto-{:x}", rand::random::<u64>()));
        let me = SecretKey::generate().public();
        let friend = SecretKey::generate().public();
        let trust = Arc::new(TrustStore::open(&dir));
        let paired = Arc::new(TrustStore::open_file(&dir, "paired.json"));
        let mgr = FriendRelayManager::with_gate(&dir, me, trust, paired, FriendRelayConfig::default(), FixedGate::new(true, 12));

        let (manual, _, _) = mgr.issue_token("给小明", Some(&friend.to_string()), 3600).unwrap();
        let (auto, _, _) = mgr
            .issue_token(&format!("{AUTO_TOKEN_PREFIX}借给 小明"), Some(&friend.to_string()), 7200)
            .unwrap();
        assert_eq!(token_expires_at(&manual.token), Some(manual.expires_at));
        assert_eq!(token_expires_at(&auto.token), Some(auto.expires_at));
        assert_eq!(token_expires_at("不是口令"), None);
        let listed: Vec<String> = mgr.status(None).tokens.into_iter().map(|t| t.id).collect();
        assert_eq!(listed, vec![manual.id.clone()]);
        // 没在运行时签不了自动名片
        assert!(mgr.auto_card(&friend.to_string(), "测试", "https://1.2.3.4:18443", 600, None).is_err());

        assert!(url_is_public("https://183.192.37.139:18443"));
        assert!(url_is_public("https://[2409:8a1e::1]:18443"));
        assert!(!url_is_public("https://127.0.0.1:18443"));
        assert!(!url_is_public("https://192.168.1.5:18443"));
        assert!(!url_is_public("https://100.87.0.9:18443"));
        assert!(!url_is_public("https://[fd00::1]:18443"));
        assert!(!url_is_public("https://[fe80::1]:18443"));
        assert!(is_cgnat_or_private("100.64.0.1".parse().unwrap()));
        assert!(!is_cgnat_or_private("100.128.0.1".parse().unwrap()));
    }

    #[test]
    fn token_sign_verify_bound_and_revoke() {
        let dir = std::env::temp_dir().join(format!("p2pcli-fr-tok-{:x}", rand::random::<u64>()));
        let me = SecretKey::generate().public();
        let friend = SecretKey::generate().public();
        let stranger = SecretKey::generate().public();
        let trust = Arc::new(TrustStore::open(&dir));
        let paired = Arc::new(TrustStore::open_file(&dir, "paired.json"));
        let gate = FixedGate::new(true, 12);

        let mgr = FriendRelayManager::with_gate(
            &dir,
            me,
            trust,
            paired,
            FriendRelayConfig::default(),
            gate.clone(),
        );

        let (rec, _, _) = mgr
            .issue_token("给小明", Some(&friend.to_string()), 3600)
            .unwrap();
        let now = now_secs();
        assert!(mgr.runtime.verify_token(&rec.token, friend, now).is_ok());
        assert!(mgr.runtime.verify_token(&rec.token, stranger, now).is_err());

        // 篡改一个字符即拒绝
        let mut tampered = rec.token.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'a' { 'b' } else { 'a' });
        assert!(mgr.runtime.verify_token(&tampered, friend, now).is_err());

        // 吊销后立即拒绝
        assert!(mgr.revoke_token(&rec.id).unwrap());
        assert!(mgr.runtime.verify_token(&rec.token, friend, now).is_err());

        // 电池模式与闲时门控校验
        let mut cfg = FriendRelayConfig::default();
        cfg.require_ac_power = true;
        cfg.idle_only = true;
        cfg.idle_start_hour = 23;
        cfg.idle_end_hour = 8;
        *mgr.runtime.config.write().unwrap() = cfg.normalized();

        gate.ac.store(false, Ordering::Relaxed);
        assert!(mgr.runtime.current_power_idle_block().is_some());
        gate.ac.store(true, Ordering::Relaxed);
        assert!(mgr.runtime.current_power_idle_block().is_some()); // hour=12 not in 23..8
        *gate.hour.lock().unwrap() = 2;
        assert!(mgr.runtime.current_power_idle_block().is_none());

        // 跨日自动清零日流量并解除熔断
        let mut usage = TrafficQuotaState::default();
        usage.roll_over((2026, 12, 2));
        usage.day_bytes = 999_999;
        usage.tripped_reason = Some("daily".into());
        usage.roll_over((2026, 12, 3));
        assert_eq!(usage.day_bytes, 0);
        assert!(usage.tripped_reason.is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
