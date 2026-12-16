//! 推送转发：电脑把“AI 在等你确认 / 干完了”发到 `POST /v1/push`，这里验签、限流，
//! 再转给苹果（APNs）或华为（鸿蒙 Push Kit）。约定见 docs/push.md 第三、四节。
//!
//! - 鉴权头 `x-p2pcli-auth: 设备公钥.时间戳.签名`，签的是
//!   `p2pcli-push-v1|主机名小写|设备公钥|时间戳|请求体的 sha256 十六进制`，时间戳前后 5 分钟内有效
//! - 每台电脑每分钟最多 60 条，每个推送标识每分钟最多 20 条
//! - 苹果、华为的密钥放在服务器上，环境变量指到文件；哪个没配，发给它的请求回 503

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use iroh::{EndpointId, Signature};
use p2pcli_core::store::now_secs;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tracing::{debug, info, warn};

pub const PUSH_PATH: &str = "/v1/push";
/// 鉴权时间戳允许的偏差（秒）
pub const AUTH_MAX_SKEW: u64 = 300;
/// 请求体最大多少字节
pub const MAX_BODY_BYTES: usize = 16 * 1024;
const PER_SENDER_PER_MINUTE: usize = 60;
const PER_TOKEN_PER_MINUTE: usize = 20;
/// 限流表超过这么多条就清一遍过期的
const MAX_RATE_KEYS: usize = 8192;
/// 苹果要求令牌 20~60 分钟换一次，这里 50 分钟
const JWT_REFRESH: Duration = Duration::from_secs(50 * 60);
const HMS_JWT_AUD: &str = "https://oauth-login.cloud.huawei.com/oauth2/v3/token";

const APNS_URL: &str = "https://api.push.apple.com";
const APNS_SANDBOX_URL: &str = "https://api.sandbox.push.apple.com";
const HMS_URL: &str = "https://push-api.cloud.huawei.com";
const DEFAULT_TEAM_ID: &str = "M3JSCZ5X23";
const DEFAULT_TOPIC: &str = "io.github.ilovebinglu.p2pcli";

/// 通知文字截多长（苹果整个载荷不能超过 4KB，华为不能超过 4096 字节）
const MAX_TITLE_CHARS: usize = 120;
const MAX_BODY_CHARS: usize = 600;

// ---------- 鉴权 ----------

fn auth_message(host: &str, id: &EndpointId, ts: u64, body: &[u8]) -> String {
    let digest = hex::encode(Sha256::digest(body));
    format!("p2pcli-push-v1|{}|{id}|{ts}|{digest}", host.to_ascii_lowercase())
}

/// 去掉 Host 头里的端口：电脑签名用的是地址里的主机名（不带端口）
fn host_without_port(host: &str) -> &str {
    let host = host.trim();
    if host.starts_with('[') {
        // IPv6 写成 [::1]:7789
        return match host.find(']') {
            Some(end) => &host[..=end],
            None => host,
        };
    }
    match host.rsplit_once(':') {
        Some((h, port)) if !h.contains(':') && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
}

/// 验推送请求的鉴权头，成功返回电脑的公钥。签名里带着请求体的摘要，改一个字节都不行
pub fn verify_push_auth(header: &str, host: &str, body: &[u8], now: u64) -> Result<EndpointId> {
    let mut parts = header.trim().split('.');
    let (Some(id), Some(ts), Some(sig), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        bail!("鉴权头格式不对");
    };
    let id: EndpointId = id.parse().context("设备公钥格式不对")?;
    let ts: u64 = ts.parse().context("时间戳格式不对")?;
    if ts.abs_diff(now) > AUTH_MAX_SKEW {
        bail!("时间戳过期，检查两边的系统时间");
    }
    let sig = hex::decode(sig).map_err(|_| anyhow!("签名格式不对"))?;
    let sig = Signature::try_from(sig.as_slice()).map_err(|_| anyhow!("签名格式不对"))?;
    id.verify(auth_message(host_without_port(host), &id, ts, body).as_bytes(), &sig)
        .map_err(|_| anyhow!("签名不对"))?;
    Ok(id)
}

// ---------- 限流 ----------

/// 按电脑、按推送标识各数一分钟内发了几条
#[derive(Default)]
struct RateLimiter {
    senders: HashMap<EndpointId, VecDeque<Instant>>,
    tokens: HashMap<String, VecDeque<Instant>>,
}

fn trim_window(q: &mut VecDeque<Instant>, now: Instant) {
    while q
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= Duration::from_secs(60))
    {
        q.pop_front();
    }
}

fn purge<K>(map: &mut HashMap<K, VecDeque<Instant>>, now: Instant) {
    if map.len() > MAX_RATE_KEYS {
        map.retain(|_, q| {
            trim_window(q, now);
            !q.is_empty()
        });
    }
}

impl RateLimiter {
    /// 两边都没超才放行，放行时两边各记一笔
    fn allow(&mut self, sender: EndpointId, token: &str, now: Instant) -> bool {
        purge(&mut self.senders, now);
        purge(&mut self.tokens, now);
        let s = self.senders.entry(sender).or_default();
        trim_window(s, now);
        if s.len() >= PER_SENDER_PER_MINUTE {
            return false;
        }
        let t = self.tokens.entry(token.to_string()).or_default();
        trim_window(t, now);
        if t.len() >= PER_TOKEN_PER_MINUTE {
            return false;
        }
        t.push_back(now);
        self.senders.get_mut(&sender).unwrap().push_back(now);
        true
    }
}

// ---------- 请求体 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Service {
    Apns,
    ApnsSandbox,
    Hms,
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Service::Apns => "apns",
            Service::ApnsSandbox => "apns_sandbox",
            Service::Hms => "hms",
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
struct AlertText {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    thread: Option<String>,
}

#[derive(Deserialize)]
struct RawRequest {
    service: String,
    token: String,
    kind: String,
    #[serde(default)]
    alert: Option<AlertText>,
    #[serde(default)]
    live: Option<RawLive>,
}

#[derive(Deserialize)]
struct RawLive {
    event: String,
    state: Value,
    #[serde(default)]
    dismiss_at: Option<u64>,
    #[serde(default)]
    alert: Option<AlertText>,
}

#[derive(Debug, Clone, PartialEq)]
enum Message {
    Alert(AlertText),
    Live {
        end: bool,
        state: serde_json::Map<String, Value>,
        dismiss_at: Option<u64>,
        alert: Option<AlertText>,
    },
}

#[derive(Debug, Clone, PartialEq)]
struct PushRequest {
    service: Service,
    token: String,
    msg: Message,
}

fn clip(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control() || *c == '\n').take(max).collect()
}

fn clean_alert(a: AlertText) -> AlertText {
    AlertText {
        title: clip(&a.title, MAX_TITLE_CHARS),
        body: clip(&a.body, MAX_BODY_CHARS),
        thread: a.thread.map(|t| clip(&t, 64)).filter(|t| !t.is_empty()),
    }
}

/// 苹果的标识是十六进制（设备的 64 位，实时活动的更长）
fn valid_apns_token(t: &str) -> bool {
    (32..=400).contains(&t.len()) && t.len().is_multiple_of(2) && t.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 华为 Push Token：base64 一类的字符
fn valid_hms_token(t: &str) -> bool {
    (16..=512).contains(&t.len())
        && t.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-' | b'.'))
}

/// 鸿蒙实况窗的标识写成 `<实况窗编号>:<Push Token>`：华为更新实况窗要设备的 Push Token 加上 App 建窗时用的编号
fn split_hms_live_token(t: &str) -> Option<(i32, &str)> {
    let (id, token) = t.split_once(':')?;
    let id: i32 = id.parse().ok()?;
    (id >= 0 && valid_hms_token(token)).then_some((id, token))
}

fn parse_request(body: &[u8]) -> std::result::Result<PushRequest, String> {
    let raw: RawRequest = serde_json::from_slice(body).map_err(|e| format!("请求体不是合法 JSON：{e}"))?;
    let service = match raw.service.as_str() {
        "apns" => Service::Apns,
        "apns_sandbox" => Service::ApnsSandbox,
        "hms" => Service::Hms,
        other => return Err(format!("不认识的推送服务：{}", clip(other, 32))),
    };
    let msg = match raw.kind.as_str() {
        "alert" => Message::Alert(clean_alert(raw.alert.ok_or("kind 是 alert 时要带 alert")?)),
        "live" => {
            let live = raw.live.ok_or("kind 是 live 时要带 live")?;
            let end = match live.event.as_str() {
                "update" => false,
                "end" => true,
                _ => return Err("live.event 只能是 update 或 end".into()),
            };
            let Value::Object(state) = live.state else {
                return Err("live.state 要是对象".into());
            };
            Message::Live {
                end,
                state,
                dismiss_at: live.dismiss_at,
                alert: live.alert.map(clean_alert),
            }
        }
        _ => return Err("kind 只能是 alert 或 live".into()),
    };
    let token_ok = match (service, &msg) {
        (Service::Apns | Service::ApnsSandbox, _) => valid_apns_token(&raw.token),
        (Service::Hms, Message::Alert(_)) => valid_hms_token(&raw.token),
        (Service::Hms, Message::Live { .. }) => split_hms_live_token(&raw.token).is_some(),
    };
    if !token_ok {
        return Err("推送标识格式不对".into());
    }
    Ok(PushRequest {
        service,
        token: raw.token,
        msg,
    })
}

/// 日志里只露标识的开头
fn mask(token: &str) -> String {
    let head: String = token.chars().take(6).collect();
    format!("{head}…")
}

// ---------- 令牌（JWT） ----------

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// 苹果的令牌：ES256，头里 kid 是密钥编号，iss 是团队编号
fn apns_jwt(key: &p256::ecdsa::SigningKey, key_id: &str, team_id: &str, iat: u64) -> String {
    use p256::ecdsa::signature::Signer;
    let header = json!({"alg": "ES256", "kid": key_id});
    let claims = json!({"iss": team_id, "iat": iat});
    let input = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
    let sig: p256::ecdsa::Signature = key.sign(input.as_bytes());
    format!("{input}.{}", b64(&sig.to_bytes()))
}

/// 华为的令牌：服务账号自己签的 PS256，直接当 Bearer 用，不用再去换
fn hms_jwt(key: &rsa::pss::SigningKey<rsa::sha2::Sha256>, key_id: &str, sub_account: &str, iat: u64) -> Result<String> {
    use rsa::signature::{RandomizedSigner, SignatureEncoding};
    let header = json!({"kid": key_id, "typ": "JWT", "alg": "PS256"});
    let claims = json!({"iss": sub_account, "aud": HMS_JWT_AUD, "iat": iat, "exp": iat + 3600});
    let input = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
    let sig = key
        .try_sign_with_rng(&mut rand::rng(), input.as_bytes())
        .map_err(|e| anyhow!("华为令牌签名失败：{e}"))?;
    Ok(format!("{input}.{}", b64(&sig.to_bytes())))
}

/// 存着的令牌，过 50 分钟重签
#[derive(Default)]
struct JwtCache(Mutex<Option<(String, Instant)>>);

impl JwtCache {
    fn get(&self, make: impl FnOnce() -> Result<String>) -> Result<String> {
        let mut slot = self.0.lock().unwrap();
        if let Some((jwt, made)) = slot.as_ref()
            && made.elapsed() < JWT_REFRESH
        {
            return Ok(jwt.clone());
        }
        let jwt = make()?;
        *slot = Some((jwt.clone(), Instant::now()));
        Ok(jwt)
    }

    /// 对方说令牌不认了：下次重签
    fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }
}

// ---------- 配置 ----------

pub struct ApnsConfig {
    key: p256::ecdsa::SigningKey,
    key_id: String,
    team_id: String,
    /// App 包名
    topic: String,
}

impl ApnsConfig {
    pub fn new(key_pem: &str, key_id: &str, team_id: &str, topic: &str) -> Result<Self> {
        use p256::pkcs8::DecodePrivateKey;
        let key = p256::ecdsa::SigningKey::from_pkcs8_pem(key_pem).map_err(|e| anyhow!("苹果推送密钥（.p8）读不出来：{e}"))?;
        Ok(Self {
            key,
            key_id: key_id.trim().to_string(),
            team_id: team_id.trim().to_string(),
            topic: topic.trim().to_string(),
        })
    }
}

/// 华为服务账号密钥文件（AppGallery Connect 里下载的 JSON）里用得到的几项
#[derive(Deserialize)]
struct HmsServiceAccount {
    project_id: String,
    key_id: String,
    private_key: String,
    sub_account: String,
}

pub struct HmsConfig {
    key: rsa::pss::SigningKey<rsa::sha2::Sha256>,
    key_id: String,
    sub_account: String,
    project_id: String,
    /// 通知分类：没申请自分类权益只能用 MARKETING（静音、每天有条数上限），批下来以后换成 WORK
    category: String,
    /// 测试消息：不占正式额度，每天 1000 条
    test_message: bool,
}

impl HmsConfig {
    pub fn from_service_account(json_text: &str, project_id: Option<&str>) -> Result<Self> {
        use rsa::pkcs8::DecodePrivateKey;
        let sa: HmsServiceAccount = serde_json::from_str(json_text).context("华为服务账号密钥文件格式不对")?;
        let key = rsa::PrivateKey::from_pkcs8_pem(&sa.private_key).map_err(|e| anyhow!("华为服务账号私钥读不出来：{e}"))?;
        Ok(Self {
            key: rsa::pss::SigningKey::new(key),
            key_id: sa.key_id,
            sub_account: sa.sub_account,
            project_id: project_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&sa.project_id)
                .to_string(),
            category: "MARKETING".into(),
            test_message: false,
        })
    }
}

pub struct PushConfig {
    pub apns: Option<ApnsConfig>,
    pub hms: Option<HmsConfig>,
    apns_url: String,
    apns_sandbox_url: String,
    hms_url: String,
}

impl Default for PushConfig {
    fn default() -> Self {
        Self {
            apns: None,
            hms: None,
            apns_url: APNS_URL.into(),
            apns_sandbox_url: APNS_SANDBOX_URL.into(),
            hms_url: HMS_URL.into(),
        }
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn env_flag(name: &str) -> bool {
    matches!(env(name).as_deref(), Some("1" | "true" | "TRUE" | "yes"))
}

impl PushConfig {
    /// 从环境变量读。配了但读不出来的只关掉那一家并报警，不影响牵线服务启动
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Some(file) = env("P2PCLI_APNS_KEY_FILE") {
            let load = || -> Result<ApnsConfig> {
                let key_id = env("P2PCLI_APNS_KEY_ID").context("配了 P2PCLI_APNS_KEY_FILE 还要配 P2PCLI_APNS_KEY_ID")?;
                let pem = std::fs::read_to_string(Path::new(&file)).with_context(|| format!("读不了 {file}"))?;
                ApnsConfig::new(
                    &pem,
                    &key_id,
                    &env("P2PCLI_APNS_TEAM_ID").unwrap_or_else(|| DEFAULT_TEAM_ID.into()),
                    &env("P2PCLI_APNS_TOPIC").unwrap_or_else(|| DEFAULT_TOPIC.into()),
                )
            };
            match load() {
                Ok(a) => cfg.apns = Some(a),
                Err(e) => warn!("苹果推送没开：{e:#}"),
            }
        }
        if let Some(file) = env("P2PCLI_HMS_SERVICE_ACCOUNT_FILE") {
            let load = || -> Result<HmsConfig> {
                let text = std::fs::read_to_string(Path::new(&file)).with_context(|| format!("读不了 {file}"))?;
                let mut h = HmsConfig::from_service_account(&text, env("P2PCLI_HMS_PROJECT_ID").as_deref())?;
                if let Some(cat) = env("P2PCLI_HMS_CATEGORY") {
                    h.category = cat;
                }
                h.test_message = env_flag("P2PCLI_HMS_TEST_MESSAGE");
                Ok(h)
            };
            match load() {
                Ok(h) => cfg.hms = Some(h),
                Err(e) => warn!("华为推送没开：{e:#}"),
            }
        }
        cfg
    }
}

// ---------- 推送服务 ----------

/// 发给苹果 / 华为的结果
#[derive(Debug, PartialEq)]
enum Outcome {
    Sent,
    /// 标识失效，电脑该删订阅
    Gone,
    Upstream(String),
}

/// 回给电脑的结果
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub error: Option<String>,
}

impl Reply {
    fn ok() -> Self {
        Self { status: 200, error: None }
    }

    fn err(status: u16, msg: impl Into<String>) -> Self {
        Self {
            status,
            error: Some(msg.into()),
        }
    }

    fn reason(&self) -> &'static str {
        match self.status {
            200 => "OK",
            400 => "Bad Request",
            401 => "Unauthorized",
            405 => "Method Not Allowed",
            410 => "Gone",
            411 => "Length Required",
            413 => "Payload Too Large",
            429 => "Too Many Requests",
            502 => "Bad Gateway",
            503 => "Service Unavailable",
            _ => "Error",
        }
    }

    fn body(&self) -> String {
        match &self.error {
            None => json!({"ok": true}).to_string(),
            Some(e) => json!({"ok": false, "error": e}).to_string(),
        }
    }
}

pub struct PushService {
    config: PushConfig,
    http: reqwest::Client,
    limiter: Mutex<RateLimiter>,
    apns_jwt: JwtCache,
    hms_jwt: JwtCache,
    /// 鸿蒙实况窗的版本号要一次比一次大：记下每个窗上次用的
    hms_versions: Mutex<HashMap<String, i64>>,
}

/// 发苹果、华为用的 HTTP 客户端：TLS 用 ring，根证书用内置的 webpki 列表，能走 HTTP/2
pub(crate) fn http_client() -> Result<reqwest::Client> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .pool_idle_timeout(Duration::from_secs(600))
        .build()
        .context("创建推送 HTTP 客户端失败")
}

impl PushService {
    pub fn new(config: PushConfig) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            config,
            http: http_client()?,
            limiter: Mutex::default(),
            apns_jwt: JwtCache::default(),
            hms_jwt: JwtCache::default(),
            hms_versions: Mutex::default(),
        }))
    }

    /// 启动时说一声开了哪几家
    pub fn log_enabled(&self) {
        let mut on = Vec::new();
        if let Some(a) = &self.config.apns {
            on.push(format!("苹果（团队 {}，App {}）", a.team_id, a.topic));
        }
        if let Some(h) = &self.config.hms {
            on.push(format!("华为（项目 {}，分类 {}{}）", h.project_id, h.category, if h.test_message { "，测试消息" } else { "" }));
        }
        if on.is_empty() {
            info!("推送入口 {PUSH_PATH}：没配苹果、华为的密钥，推送请求都回 503");
        } else {
            info!("推送入口 {PUSH_PATH} 已开：{}", on.join("、"));
        }
    }

    fn configured(&self, s: Service) -> bool {
        match s {
            Service::Apns | Service::ApnsSandbox => self.config.apns.is_some(),
            Service::Hms => self.config.hms.is_some(),
        }
    }

    /// 处理一条推送请求：验签 → 解析 → 限流 → 转发
    pub async fn handle(&self, host: Option<&str>, auth: Option<&str>, body: &[u8], now: u64) -> Reply {
        let (Some(host), Some(auth)) = (host, auth) else {
            return Reply::err(401, "缺少鉴权信息");
        };
        let sender = match verify_push_auth(auth, host, body, now) {
            Ok(id) => id,
            Err(e) => return Reply::err(401, format!("{e}")),
        };
        let req = match parse_request(body) {
            Ok(r) => r,
            Err(e) => return Reply::err(400, e),
        };
        if !self.limiter.lock().unwrap().allow(sender, &req.token, Instant::now()) {
            debug!(sender = %sender.fmt_short(), token = %mask(&req.token), "推送太频繁");
            return Reply::err(429, "太频繁，稍后再试");
        }
        if !self.configured(req.service) {
            return Reply::err(503, format!("这台服务器没开 {} 推送", req.service.name()));
        }
        let outcome = match req.service {
            Service::Apns | Service::ApnsSandbox => self.send_apns(&req, now).await,
            Service::Hms => self.send_hms(&req, &sender.to_string(), now).await,
        };
        match outcome {
            Ok(Outcome::Sent) => {
                debug!(sender = %sender.fmt_short(), service = req.service.name(), token = %mask(&req.token), "已推送");
                Reply::ok()
            }
            Ok(Outcome::Gone) => {
                info!(sender = %sender.fmt_short(), service = req.service.name(), token = %mask(&req.token), "推送标识失效");
                Reply::err(410, "推送标识失效")
            }
            Ok(Outcome::Upstream(reason)) => {
                warn!(sender = %sender.fmt_short(), service = req.service.name(), token = %mask(&req.token), %reason, "推送被拒");
                Reply::err(502, reason)
            }
            Err(e) => {
                warn!(sender = %sender.fmt_short(), service = req.service.name(), "推送发不出去：{e:#}");
                Reply::err(502, "推送服务连不上")
            }
        }
    }

    async fn send_apns(&self, req: &PushRequest, now: u64) -> Result<Outcome> {
        let cfg = self.config.apns.as_ref().ok_or_else(|| anyhow!("没配苹果推送"))?;
        let jwt = self.apns_jwt.get(|| Ok(apns_jwt(&cfg.key, &cfg.key_id, &cfg.team_id, now)))?;
        let base = if req.service == Service::ApnsSandbox {
            &self.config.apns_sandbox_url
        } else {
            &self.config.apns_url
        };
        let msg = apns_message(&req.msg, &cfg.topic, now);
        let resp = self
            .http
            .post(format!("{base}/3/device/{}", req.token))
            .header("authorization", format!("bearer {jwt}"))
            .header("apns-push-type", msg.push_type)
            .header("apns-topic", &msg.topic)
            .header("apns-priority", msg.priority.to_string())
            .header("apns-expiration", msg.expiration.to_string())
            .header("content-type", "application/json")
            .body(msg.payload.to_string())
            .send()
            .await?;
        let status = resp.status().as_u16();
        if status == 200 {
            return Ok(Outcome::Sent);
        }
        let text = resp.text().await.unwrap_or_default();
        let reason = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["reason"].as_str().map(str::to_string))
            .unwrap_or_default();
        if status == 410 || matches!(reason.as_str(), "BadDeviceToken" | "Unregistered" | "ExpiredToken") {
            return Ok(Outcome::Gone);
        }
        if matches!(reason.as_str(), "ExpiredProviderToken" | "InvalidProviderToken") {
            self.apns_jwt.clear();
        }
        Ok(Outcome::Upstream(format!("苹果回 {status} {reason}")))
    }

    /// 实况窗版本号：用当前秒数，同一秒里再发就加一
    fn next_hms_version(&self, key: &str, now: u64) -> i64 {
        let mut map = self.hms_versions.lock().unwrap();
        if map.len() > MAX_RATE_KEYS {
            map.clear();
        }
        let last = map.get(key).copied().unwrap_or(0);
        let v = (now as i64).max(last + 1);
        map.insert(key.to_string(), v);
        v
    }

    async fn send_hms(&self, req: &PushRequest, sender: &str, now: u64) -> Result<Outcome> {
        let cfg = self.config.hms.as_ref().ok_or_else(|| anyhow!("没配华为推送"))?;
        let jwt = self.hms_jwt.get(|| hms_jwt(&cfg.key, &cfg.key_id, &cfg.sub_account, now))?;
        let (push_type, payload) = match &req.msg {
            Message::Alert(a) => (0, hms_alert_payload(a, &req.token, sender, &cfg.category, cfg.test_message)),
            Message::Live { .. } => {
                let Some((activity_id, token)) = split_hms_live_token(&req.token) else {
                    bail!("实况窗标识格式不对");
                };
                let version = self.next_hms_version(&req.token, now);
                (7, hms_live_payload(&req.msg, activity_id, token, version, now, cfg.test_message))
            }
        };
        let resp = self
            .http
            .post(format!("{}/v3/{}/messages:send", self.config.hms_url, cfg.project_id))
            .header("authorization", format!("Bearer {jwt}"))
            .header("push-type", push_type.to_string())
            .header("content-type", "application/json")
            .body(payload.to_string())
            .send()
            .await?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        let outcome = hms_outcome(status, &text);
        if let Outcome::Upstream(r) = &outcome
            && (status == 401 || r.contains("80200001") || r.contains("80200005"))
        {
            self.hms_jwt.clear();
        }
        Ok(outcome)
    }
}

// ---------- 苹果载荷 ----------

struct ApnsMessage {
    push_type: &'static str,
    topic: String,
    priority: u8,
    expiration: u64,
    payload: Value,
}

fn apns_message(msg: &Message, bundle: &str, now: u64) -> ApnsMessage {
    match msg {
        Message::Alert(a) => {
            let mut aps = json!({
                "alert": {"title": a.title, "body": a.body},
                "sound": "default",
            });
            if let Some(t) = &a.thread {
                aps["thread-id"] = json!(t);
            }
            ApnsMessage {
                push_type: "alert",
                topic: bundle.to_string(),
                priority: 10,
                // 手机一小时内没上线就不补发了
                expiration: now + 3600,
                payload: json!({"aps": aps}),
            }
        }
        Message::Live {
            end,
            state,
            dismiss_at,
            alert,
        } => {
            let mut aps = json!({
                "timestamp": now,
                "event": if *end { "end" } else { "update" },
                "content-state": state,
            });
            if *end && let Some(d) = dismiss_at {
                aps["dismissal-date"] = json!(d);
            }
            if let Some(a) = alert {
                aps["alert"] = json!({"title": a.title, "body": a.body, "sound": "default"});
            }
            // 等确认、要亮屏的用高优先级；其余用 5，省苹果给实时活动的高优先级额度
            let urgent = alert.is_some() || state.get("status").and_then(Value::as_str) == Some("waiting");
            ApnsMessage {
                push_type: "liveactivity",
                topic: format!("{bundle}.push-type.liveactivity"),
                priority: if urgent { 10 } else { 5 },
                expiration: now + 600,
                payload: json!({"aps": aps}),
            }
        }
    }
}

// ---------- 华为载荷 ----------

/// 同一个会话的通知用同一个编号，新的顶掉旧的
fn notify_id(thread: Option<&str>) -> i64 {
    let Some(t) = thread else {
        return rand::random_range(0..i32::MAX as i64);
    };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    (h.finish() & 0x7fff_ffff) as i64
}

/// sender 是发这条推送的电脑公钥：点通知时 App 凭它和会话编号打开那个终端
fn hms_alert_payload(a: &AlertText, token: &str, sender: &str, category: &str, test: bool) -> Value {
    let mut options = json!({"ttl": 3600});
    if test {
        options["testMessage"] = json!(true);
    }
    json!({
        "payload": {"notification": {
            "category": category,
            "title": a.title,
            "body": a.body,
            "clickAction": {"actionType": 0, "data": {"endpoint": sender, "session": a.thread.clone().unwrap_or_default()}},
            // App 在前台时连着电脑，自己看得到，不用再弹
            "foregroundShow": false,
            "notifyId": notify_id(a.thread.as_deref()),
        }},
        "target": {"token": [token]},
        "pushOptions": options,
    })
}

/// 实况窗更新：窗是 App 在手机上自己建的（PROGRESS 类不能从服务器建），这里只发更新（operation 1）和结束（2）
fn hms_live_payload(msg: &Message, activity_id: i32, token: &str, version: i64, now: u64, test: bool) -> Value {
    let Message::Live { end, state, dismiss_at, .. } = msg else {
        return Value::Null;
    };
    let text = |k: &str| state.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let agent = text("agent");
    let title = match (agent.is_empty(), text("title")) {
        (false, t) => format!("{agent} {t}"),
        (true, t) => t,
    };
    let mut payload = json!({
        "activityId": activity_id,
        "operation": if *end { 2 } else { 1 },
        "event": "PROGRESS",
        "version": version,
        // TODO(待核对)：PROGRESS 事件用哪个模板、要哪些字段（这里用的是进度模板 type 3 的标题和正文）
        "activityData": {"notificationData": {
            "type": 3,
            "contentTitle": clip(&title, MAX_TITLE_CHARS),
            "contentText": [{"text": clip(&text("detail"), MAX_BODY_CHARS)}],
        }},
    });
    if *end && let Some(d) = dismiss_at {
        // TODO(待核对)：keepTime 的单位（这里按秒）和放的位置
        payload["keepTime"] = json!(d.saturating_sub(now).min(3600));
    }
    let mut options = json!({"ttl": 600});
    if test {
        options["testMessage"] = json!(true);
    }
    json!({
        "payload": payload,
        "target": {"token": [token]},
        "pushOptions": options,
    })
}

/// 华为的回复：code 80000000 是成功；标识格式不对、不是这个平台的算失效（回 410）。
/// 卸载、换机这类失效华为只在回执里说，发送时看不出来
fn hms_outcome(status: u16, text: &str) -> Outcome {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let code = v["code"].as_str().unwrap_or_default();
    let msg = v["msg"].as_str().unwrap_or_default();
    if status == 200 && code == "80000000" {
        return Outcome::Sent;
    }
    // msg 里是 JSON 字符串：{"illegalTokens":{"tokenFormatError":[...]},"success":0,"failure":1}
    let illegal: Value = serde_json::from_str(msg).unwrap_or(Value::Null);
    let dead = ["tokenFormatError", "tokenPlatformNotSupport"]
        .iter()
        .any(|k| illegal["illegalTokens"][k].as_array().is_some_and(|a| !a.is_empty()));
    if matches!(code, "80300007" | "80100000") && dead {
        return Outcome::Gone;
    }
    if code == "80100000" {
        // 只发了一个标识却说部分成功：按成功算
        return Outcome::Sent;
    }
    Outcome::Upstream(format!("华为回 {status} {code} {}", clip(msg, 200)))
}

// ---------- HTTP 入口 ----------

/// `POST /v1/push` 请求头里用得到的几项（路由那里已经读出来了）
pub(crate) struct PushHttpHead {
    pub method: String,
    pub host: Option<String>,
    pub auth: Option<String>,
    pub content_length: Option<usize>,
    pub chunked: bool,
    pub client_ip: Option<IpAddr>,
}

/// 读请求体、处理、回复。`stream` 开头是路由时多读进来的请求体字节
pub(crate) async fn serve_http<S>(svc: Option<Arc<PushService>>, mut stream: S, head: PushHttpHead) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let reply = match read_body(&mut stream, &head).await {
        Err(r) => r,
        Ok(body) => match svc {
            Some(svc) => svc.handle(head.host.as_deref(), head.auth.as_deref(), &body, now_secs()).await,
            None => Reply::err(503, "这台服务器没开推送"),
        },
    };
    if reply.status != 200 {
        debug!(ip = ?head.client_ip, status = reply.status, "推送请求：{}", reply.error.as_deref().unwrap_or_default());
    }
    let allow: &[(&str, &str)] = if reply.status == 405 { &[("Allow", "POST")] } else { &[] };
    let mut headers = vec![("Cache-Control", "no-store")];
    headers.extend_from_slice(allow);
    crate::rescue::write_http_response(
        &mut stream,
        reply.status,
        reply.reason(),
        "application/json; charset=utf-8",
        &headers,
        reply.body().as_bytes(),
        false,
    )
    .await
}

async fn read_body<S: AsyncRead + Unpin>(stream: &mut S, head: &PushHttpHead) -> std::result::Result<Vec<u8>, Reply> {
    if head.method != "POST" {
        return Err(Reply::err(405, "只收 POST"));
    }
    if head.chunked {
        return Err(Reply::err(411, "要带 Content-Length"));
    }
    let Some(len) = head.content_length else {
        return Err(Reply::err(411, "要带 Content-Length"));
    };
    if len > MAX_BODY_BYTES {
        return Err(Reply::err(413, "请求体太大"));
    }
    let mut body = vec![0u8; len];
    match tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut body)).await {
        Ok(Ok(_)) => Ok(body),
        _ => Err(Reply::err(400, "请求体没读全")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn sign(key: &SecretKey, host: &str, ts: u64, body: &[u8]) -> String {
        let id = key.public();
        let sig = key.sign(auth_message(host, &id, ts, body).as_bytes());
        format!("{id}.{ts}.{}", hex::encode(sig.to_bytes()))
    }

    fn b64_json(part: &str) -> Value {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
    }

    #[test]
    fn auth_checks_signature_time_and_body() {
        let key = SecretKey::generate();
        let now = 1_800_000_000;
        let body = br#"{"service":"apns"}"#;
        let h = sign(&key, "P2PCLI.aiqji.cn", now, body);
        assert_eq!(verify_push_auth(&h, "p2pcli.aiqji.cn", body, now + 10).unwrap(), key.public());
        // Host 头带端口也认
        assert!(verify_push_auth(&h, "p2pcli.aiqji.cn:443", body, now).is_ok());
        // 换主机、过期、改请求体、改签名、冒用别人的公钥都不行
        assert!(verify_push_auth(&h, "other.example.com", body, now).is_err());
        assert!(verify_push_auth(&h, "p2pcli.aiqji.cn", body, now + AUTH_MAX_SKEW + 1).is_err());
        assert!(verify_push_auth(&h, "p2pcli.aiqji.cn", body, now - AUTH_MAX_SKEW - 1).is_err());
        assert!(verify_push_auth(&h, "p2pcli.aiqji.cn", br#"{"service":"hms"}"#, now).is_err());
        let mut bad = h.clone();
        let last = bad.pop().unwrap();
        bad.push(if last == '0' { '1' } else { '0' });
        assert!(verify_push_auth(&bad, "p2pcli.aiqji.cn", body, now).is_err());
        let other = SecretKey::generate().public();
        let forged = format!("{other}.{}", h.split_once('.').unwrap().1);
        assert!(verify_push_auth(&forged, "p2pcli.aiqji.cn", body, now).is_err());
        assert!(verify_push_auth("garbage", "p2pcli.aiqji.cn", body, now).is_err());
    }

    #[test]
    fn host_port_is_stripped() {
        assert_eq!(host_without_port("example.com:7789"), "example.com");
        assert_eq!(host_without_port("example.com"), "example.com");
        assert_eq!(host_without_port("[::1]:7789"), "[::1]");
        assert_eq!(host_without_port("127.0.0.1:80"), "127.0.0.1");
    }

    #[test]
    fn rate_limits_per_sender_and_token() {
        let mut rl = RateLimiter::default();
        let t0 = Instant::now();
        let a = SecretKey::generate().public();
        let b = SecretKey::generate().public();
        // 同一个标识一分钟 20 条
        for _ in 0..PER_TOKEN_PER_MINUTE {
            assert!(rl.allow(a, "tok", t0));
        }
        assert!(!rl.allow(a, "tok", t0));
        assert!(!rl.allow(b, "tok", t0));
        // 别的标识还能发，直到这台电脑凑满 60 条
        for i in 0..(PER_SENDER_PER_MINUTE - PER_TOKEN_PER_MINUTE) {
            assert!(rl.allow(a, &format!("t{i}"), t0));
        }
        assert!(!rl.allow(a, "fresh", t0));
        assert!(rl.allow(b, "fresh", t0));
        // 一分钟以后又能发
        let later = t0 + Duration::from_secs(61);
        assert!(rl.allow(a, "tok", later));
    }

    fn live_req(end: bool, status: &str, alert: bool) -> Message {
        let body = json!({
            "service": "apns",
            "token": TOKEN,
            "kind": "live",
            "live": {
                "event": if end { "end" } else { "update" },
                "state": {"agent": "Claude Code", "kind": "claude", "status": status, "title": "在等你确认", "detail": "要改 src/main.rs 吗？", "device": "我的 MacBook", "since": 1765880000},
                "dismiss_at": 1765880900,
                "alert": if alert { json!({"title": "Claude Code 在等你确认", "body": "要改 src/main.rs 吗？"}) } else { Value::Null },
            }
        });
        parse_request(body.to_string().as_bytes()).unwrap().msg
    }

    #[test]
    fn apns_alert_payload() {
        let body = json!({"service": "apns", "token": TOKEN, "kind": "alert", "alert": {"title": "Claude Code 在等你确认", "body": "要改 src/main.rs 吗？", "thread": "s1"}});
        let req = parse_request(body.to_string().as_bytes()).unwrap();
        let m = apns_message(&req.msg, "io.github.ilovebinglu.p2pcli", 100);
        assert_eq!(m.push_type, "alert");
        assert_eq!(m.topic, "io.github.ilovebinglu.p2pcli");
        assert_eq!(m.priority, 10);
        assert_eq!(m.expiration, 3700);
        assert_eq!(
            m.payload,
            json!({"aps": {"alert": {"title": "Claude Code 在等你确认", "body": "要改 src/main.rs 吗？"}, "sound": "default", "thread-id": "s1"}})
        );
    }

    #[test]
    fn apns_live_payload() {
        let m = apns_message(&live_req(false, "waiting", true), "io.github.ilovebinglu.p2pcli", 100);
        assert_eq!(m.push_type, "liveactivity");
        assert_eq!(m.topic, "io.github.ilovebinglu.p2pcli.push-type.liveactivity");
        assert_eq!(m.priority, 10);
        let aps = &m.payload["aps"];
        assert_eq!(aps["timestamp"], 100);
        assert_eq!(aps["event"], "update");
        assert_eq!(aps["content-state"]["status"], "waiting");
        assert_eq!(aps["content-state"]["since"], 1765880000);
        assert_eq!(aps["alert"]["title"], "Claude Code 在等你确认");
        // 更新时不带关掉的时间
        assert!(aps.get("dismissal-date").is_none());

        let m = apns_message(&live_req(true, "done", false), "io.github.ilovebinglu.p2pcli", 100);
        assert_eq!(m.priority, 5);
        let aps = &m.payload["aps"];
        assert_eq!(aps["event"], "end");
        assert_eq!(aps["dismissal-date"], 1765880900);
        assert!(aps.get("alert").is_none());
    }

    #[test]
    fn bad_requests_rejected() {
        let bad = [
            json!({"service": "fcm", "token": TOKEN, "kind": "alert", "alert": {}}),
            json!({"service": "apns", "token": "../../x", "kind": "alert", "alert": {}}),
            json!({"service": "apns", "token": TOKEN, "kind": "alert"}),
            json!({"service": "apns", "token": TOKEN, "kind": "live", "live": {"event": "start", "state": {}}}),
            json!({"service": "apns", "token": TOKEN, "kind": "live", "live": {"event": "update", "state": "x"}}),
            json!({"service": "hms", "token": "MAMzLgIAAAAAAAAAAAAA", "kind": "live", "live": {"event": "update", "state": {}}}),
        ];
        for b in bad {
            assert!(parse_request(b.to_string().as_bytes()).is_err(), "{b}");
        }
        assert!(parse_request(b"not json").is_err());
        let ok = json!({"service": "hms", "token": "12:MAMzLgIAAAAAAAAAAAAA", "kind": "live", "live": {"event": "update", "state": {}}});
        assert!(parse_request(ok.to_string().as_bytes()).is_ok());
    }

    #[test]
    fn apns_jwt_shape() {
        use p256::ecdsa::signature::Verifier;
        let key = test_p256_key();
        let jwt = apns_jwt(&key, "ABC123DEFG", "M3JSCZ5X23", 1_800_000_000);
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(b64_json(parts[0]), json!({"alg": "ES256", "kid": "ABC123DEFG"}));
        assert_eq!(b64_json(parts[1]), json!({"iss": "M3JSCZ5X23", "iat": 1_800_000_000u64}));
        let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        assert_eq!(sig_bytes.len(), 64);
        let sig = p256::ecdsa::Signature::from_slice(&sig_bytes).unwrap();
        let input = format!("{}.{}", parts[0], parts[1]);
        key.verifying_key().verify(input.as_bytes(), &sig).unwrap();
    }

    fn test_p256_key() -> p256::ecdsa::SigningKey {
        use p256::elliptic_curve::Generate;
        p256::ecdsa::SigningKey::generate_from_rng(&mut rand::rng())
    }

    fn test_rsa_key() -> rsa::PrivateKey {
        rsa::PrivateKey::new(&mut rand::rng(), 1024).unwrap()
    }

    #[test]
    fn hms_jwt_shape_and_payloads() {
        use rsa::signature::Verifier;
        let key = test_rsa_key();
        let public = key.to_public_key();
        let jwt = hms_jwt(&rsa::pss::SigningKey::new(key), "kid1", "sub9", 1_800_000_000).unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(b64_json(parts[0]), json!({"kid": "kid1", "typ": "JWT", "alg": "PS256"}));
        assert_eq!(
            b64_json(parts[1]),
            json!({"iss": "sub9", "aud": HMS_JWT_AUD, "iat": 1_800_000_000u64, "exp": 1_800_003_600u64})
        );
        let sig = rsa::pss::Signature::try_from(URL_SAFE_NO_PAD.decode(parts[2]).unwrap().as_slice()).unwrap();
        rsa::pss::VerifyingKey::<rsa::sha2::Sha256>::new(public)
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
            .unwrap();

        let alert = AlertText {
            title: "干完了".into(),
            body: "b".into(),
            thread: Some("s1".into()),
        };
        let p = hms_alert_payload(&alert, "tok", "pc", "MARKETING", true);
        assert_eq!(p["payload"]["notification"]["category"], "MARKETING");
        assert_eq!(p["payload"]["notification"]["clickAction"]["actionType"], 0);
        assert_eq!(p["payload"]["notification"]["notifyId"], notify_id(Some("s1")));
        assert_eq!(p["target"]["token"], json!(["tok"]));
        assert_eq!(p["pushOptions"]["testMessage"], true);

        let p = hms_live_payload(&live_req(true, "done", false), 7, "tok", 42, 1765880000, false);
        assert_eq!(p["payload"]["activityId"], 7);
        assert_eq!(p["payload"]["operation"], 2);
        assert_eq!(p["payload"]["version"], 42);
        assert_eq!(p["payload"]["keepTime"], 900);
        assert!(p["pushOptions"].get("testMessage").is_none());
    }

    #[test]
    fn hms_errors_mapped() {
        assert_eq!(hms_outcome(200, r#"{"code":"80000000","msg":"Success"}"#), Outcome::Sent);
        let dead = r#"{"code":"80300007","msg":"{\"illegalTokens\":{\"tokenFormatError\":[\"x\"]},\"success\":0,\"failure\":1}"}"#;
        assert_eq!(hms_outcome(400, dead), Outcome::Gone);
        // 没有权益不是标识的错，不能让电脑删订阅
        let no_right = r#"{"code":"80300007","msg":"{\"illegalTokens\":{\"noPushTypeRight\":[\"x\"]},\"success\":0,\"failure\":1}"}"#;
        assert!(matches!(hms_outcome(400, no_right), Outcome::Upstream(_)));
        assert!(matches!(hms_outcome(401, r#"{"code":"80200005","msg":"jwt expired"}"#), Outcome::Upstream(_)));
    }

    #[test]
    fn hms_versions_increase() {
        let svc = PushService::new(PushConfig::default()).unwrap();
        assert_eq!(svc.next_hms_version("a", 100), 100);
        assert_eq!(svc.next_hms_version("a", 100), 101);
        assert_eq!(svc.next_hms_version("a", 200), 200);
        assert_eq!(svc.next_hms_version("b", 100), 100);
    }

    /// 假的苹果：记下收到的请求，回指定的状态和正文
    async fn fake_upstream(status: u16, body: &'static str) -> (String, tokio::sync::mpsc::UnboundedReceiver<(String, String)>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head, len) = loop {
                        let n = s.read(&mut chunk).await.unwrap();
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..end]).to_string();
                            let len = head
                                .lines()
                                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                                .unwrap_or(0);
                            buf.drain(..end + 4);
                            break (head, len);
                        }
                    };
                    while buf.len() < len {
                        let n = s.read(&mut chunk).await.unwrap();
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let _ = tx.send((head, String::from_utf8_lossy(&buf).to_string()));
                    let resp = format!("HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), rx)
    }

    async fn post_push(addr: std::net::SocketAddr, host: &str, auth: Option<&str>, body: &[u8]) -> (u16, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut req = format!("POST {PUSH_PATH} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n", body.len());
        if let Some(a) = auth {
            req.push_str(&format!("x-p2pcli-auth: {a}\r\n"));
        }
        req.push_str("\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        s.write_all(body).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let status = out.split_whitespace().nth(1).unwrap().parse().unwrap();
        let body = out.split_once("\r\n\r\n").unwrap().1.to_string();
        (status, body)
    }

    async fn start_server(cfg: PushConfig) -> std::net::SocketAddr {
        let dir = std::env::temp_dir().join(format!("p2pcli-push-srv-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::State::open(&dir.join("devices.db")).unwrap();
        state.set_push(PushService::new(cfg).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(crate::serve_ws(listener, state));
        addr
    }

    #[tokio::test]
    async fn http_roundtrip_with_fake_apns() {
        let (url, mut seen) = fake_upstream(200, "").await;
        let p8 = {
            use p256::pkcs8::EncodePrivateKey;
            test_p256_key()
                .to_pkcs8_pem(Default::default())
                .unwrap()
                .to_string()
        };
        let cfg = PushConfig {
            apns: Some(ApnsConfig::new(&p8, "KEY1", "M3JSCZ5X23", "io.github.ilovebinglu.p2pcli").unwrap()),
            apns_sandbox_url: url,
            ..Default::default()
        };
        let addr = start_server(cfg).await;
        let key = SecretKey::generate();
        let body = json!({"service": "apns_sandbox", "token": TOKEN, "kind": "alert", "alert": {"title": "t", "body": "b"}}).to_string();
        let auth = sign(&key, "push.example.com", now_secs(), body.as_bytes());

        let (status, text) = post_push(addr, "push.example.com", Some(&auth), body.as_bytes()).await;
        assert_eq!(status, 200, "{text}");
        let (head, sent) = seen.recv().await.unwrap();
        let head = head.to_ascii_lowercase();
        assert!(head.starts_with(&format!("post /3/device/{TOKEN} ")), "{head}");
        assert!(head.contains("apns-push-type: alert"));
        assert!(head.contains("apns-topic: io.github.ilovebinglu.p2pcli\r\n"));
        assert!(head.contains("authorization: bearer "));
        assert_eq!(serde_json::from_str::<Value>(&sent).unwrap()["aps"]["alert"]["title"], "t");

        // 没签名 401，签名对不上 401
        assert_eq!(post_push(addr, "push.example.com", None, body.as_bytes()).await.0, 401);
        assert_eq!(post_push(addr, "other.example.com", Some(&auth), body.as_bytes()).await.0, 401);
        // 没配华为 503
        let hms = json!({"service": "hms", "token": "MAMzLgIAAAAAAAAAAAAA", "kind": "alert", "alert": {}}).to_string();
        let a = sign(&key, "push.example.com", now_secs(), hms.as_bytes());
        assert_eq!(post_push(addr, "push.example.com", Some(&a), hms.as_bytes()).await.0, 503);
        // 请求体太大、不是 POST
        for head in [
            format!("POST {PUSH_PATH} HTTP/1.1\r\nHost: h\r\nContent-Length: 999999\r\n\r\n"),
            format!("GET {PUSH_PATH} HTTP/1.1\r\nHost: h\r\n\r\n"),
        ] {
            let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
            s.write_all(head.as_bytes()).await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            let want = if head.starts_with("GET") { " 405 " } else { " 413 " };
            assert!(out.starts_with("HTTP/1.1") && out.contains(want), "{out}");
        }
    }

    #[tokio::test]
    async fn apns_gone_maps_to_410() {
        let (url, _seen) = fake_upstream(400, r#"{"reason":"BadDeviceToken"}"#).await;
        let p8 = {
            use p256::pkcs8::EncodePrivateKey;
            test_p256_key()
                .to_pkcs8_pem(Default::default())
                .unwrap()
                .to_string()
        };
        let cfg = PushConfig {
            apns: Some(ApnsConfig::new(&p8, "KEY1", "T", "app").unwrap()),
            apns_url: url,
            ..Default::default()
        };
        let svc = PushService::new(cfg).unwrap();
        let key = SecretKey::generate();
        let now = now_secs();
        let body = json!({"service": "apns", "token": TOKEN, "kind": "alert", "alert": {"title": "t"}}).to_string();
        let auth = sign(&key, "h", now, body.as_bytes());
        assert_eq!(svc.handle(Some("h"), Some(&auth), body.as_bytes(), now).await.status, 410);
    }

    #[tokio::test]
    async fn apns_other_error_maps_to_502() {
        let (url, _seen) = fake_upstream(400, r#"{"reason":"PayloadTooLarge"}"#).await;
        let p8 = {
            use p256::pkcs8::EncodePrivateKey;
            test_p256_key()
                .to_pkcs8_pem(Default::default())
                .unwrap()
                .to_string()
        };
        let cfg = PushConfig {
            apns: Some(ApnsConfig::new(&p8, "KEY1", "T", "app").unwrap()),
            apns_url: url,
            ..Default::default()
        };
        let svc = PushService::new(cfg).unwrap();
        let key = SecretKey::generate();
        let now = now_secs();
        let body = json!({"service": "apns", "token": TOKEN, "kind": "alert", "alert": {"title": "t"}}).to_string();
        let auth = sign(&key, "h", now, body.as_bytes());
        let r = svc.handle(Some("h"), Some(&auth), body.as_bytes(), now).await;
        assert_eq!(r.status, 502);
        assert!(r.error.unwrap().contains("PayloadTooLarge"));
    }
}
