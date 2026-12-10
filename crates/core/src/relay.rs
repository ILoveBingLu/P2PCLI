//! 多中继节点池、自建中继分享口令（`p2pcli://relay?...`）、TLS 指纹钉选、测速探测与远程画面放行策略。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, EndpointId, RelayConfig, RelayMap, RelayUrl, SecretKey, Watcher};
use iroh_relay::RelayQuicConfig;
use rustls::DigitallySignedStruct;
use rustls::SignatureScheme;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use url::Url;

use crate::path::{PathInfo, PathKind};
use crate::screen::PauseReason;

/// 自建或授权中继放行远程画面时的默认最高码率（12 Mbps，均衡/流畅起手并自适应调整）
pub const DEFAULT_RELAY_SCREEN_MAX_BITRATE: u32 = 12_000_000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const AUTH_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

fn default_true() -> bool {
    true
}

/// 一条中继节点记录（自建或好友分享）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelayEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_fingerprint: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub allow_screen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_screen_mbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quic_port: Option<u16>,
}

impl RelayEntry {
    /// 生成不依赖随机数的稳定节点编号。
    pub fn normalized(mut self) -> Self {
        self.url = self.url.trim().to_string();
        self.name = self.name.trim().to_string();
        self.token = self.token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
        self.tls_fingerprint = self
            .tls_fingerprint
            .as_deref()
            .and_then(|fp| normalize_fingerprint(fp).ok());
        if self.id.trim().is_empty() {
            self.id = canonical_relay_key(&self.url).unwrap_or_else(|| self.url.clone());
        } else {
            self.id = self.id.trim().to_string();
        }
        if self.name.is_empty() {
            self.name = default_display_name(&self.url);
        }
        self
    }
}

/// 多中继节点池配置：官方公共中继保底与多个自建/分享节点并存。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelayPoolConfig {
    #[serde(default = "default_true")]
    pub include_official: bool,
    #[serde(default)]
    pub entries: Vec<RelayEntry>,
    /// 按目标设备公钥指定的优先中继（值为节点 `id` 或规范化 URL）。
    /// 空的也要写出来：界面直接按对象读它，缺了字段设置页会整页崩掉
    #[serde(default)]
    pub device_preferred: BTreeMap<String, String>,
}

impl Default for RelayPoolConfig {
    fn default() -> Self {
        Self {
            include_official: true,
            entries: Vec::new(),
            device_preferred: BTreeMap::new(),
        }
    }
}

/// 节点实时测速与鉴权状态探测结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelayProbeResult {
    pub id: String,
    pub name: String,
    pub url: String,
    pub official: bool,
    pub enabled: bool,
    pub allow_screen: bool,
    pub online: bool,
    pub rtt_ms: Option<u64>,
    pub home: bool,
    pub auth_ok: Option<bool>,
    pub error: Option<String>,
}

/// 远程画面在当前线路上的放行结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenPathAllowance {
    Direct,
    Relay { max_bitrate_bps: u32 },
}

/// 远程画面中继放行策略：官方公共中继继续保底只走终端；自建/授权中继放行画面并按上限限速。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenRelayPolicy {
    entries: HashMap<String, (bool, Option<u32>)>,
}

impl ScreenRelayPolicy {
    pub fn from_pool(pool: &RelayPoolConfig) -> Self {
        let mut entries = HashMap::new();
        for entry in &pool.entries {
            if !entry.enabled {
                continue;
            }
            if let Some(key) = canonical_relay_key(&entry.url) {
                entries.insert(key, (entry.allow_screen, entry.max_screen_mbps));
            }
        }
        Self { entries }
    }

    pub fn check(&self, info: &PathInfo) -> std::result::Result<ScreenPathAllowance, PauseReason> {
        match info.kind {
            PathKind::Ipv4 | PathKind::Ipv6 | PathKind::Local => Ok(ScreenPathAllowance::Direct),
            PathKind::Unknown => Err(PauseReason::Connecting),
            PathKind::Relay => {
                let Some(remote) = info.remote.as_deref() else {
                    return Err(PauseReason::Relay);
                };
                if is_official_relay(remote) {
                    return Err(PauseReason::Relay);
                }
                if let Some(key) = canonical_relay_key(remote)
                    && let Some(&(allow_screen, max_mbps)) = self.entries.get(&key)
                {
                    if !allow_screen {
                        return Err(PauseReason::Relay);
                    }
                    let bps = max_mbps
                        .map(|m| m.saturating_mul(1_000_000))
                        .unwrap_or(DEFAULT_RELAY_SCREEN_MAX_BITRATE)
                        .max(1_000_000);
                    return Ok(ScreenPathAllowance::Relay { max_bitrate_bps: bps });
                }
                Ok(ScreenPathAllowance::Relay {
                    max_bitrate_bps: DEFAULT_RELAY_SCREEN_MAX_BITRATE,
                })
            }
            PathKind::Hop => Ok(ScreenPathAllowance::Relay {
                max_bitrate_bps: DEFAULT_RELAY_SCREEN_MAX_BITRATE,
            }),
        }
    }
}

/// 好友间通过 P2P 控制口直接推送的中继名片（支持一键采用并立即解锁画面）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelayOfferCard {
    pub url: String,
    #[serde(default)]
    pub name: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_fingerprint: Option<String>,
    #[serde(default = "default_true")]
    pub allow_screen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_screen_mbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quic_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lender_name: Option<String>,
}

impl RelayOfferCard {
    pub fn to_entry(&self) -> Result<RelayEntry> {
        let url = self.url.trim();
        validate_relay_url(url)?;
        let token = self.token.trim();
        if token.is_empty() {
            bail!("好友中继名片缺少访问 Token");
        }
        if token.chars().any(char::is_control) {
            bail!("中继 Token 不能包含控制字符");
        }
        if self.max_screen_mbps == Some(0) {
            bail!("最大画面码率必须大于 0 Mbps");
        }
        let tls_fingerprint = self
            .tls_fingerprint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(normalize_fingerprint)
            .transpose()?;
        let name = if self.name.trim().is_empty() {
            default_display_name(url)
        } else {
            self.name.trim().to_string()
        };
        Ok(RelayEntry {
            id: canonical_relay_key(url).unwrap_or_else(|| url.to_string()),
            name,
            url: url.to_string(),
            token: Some(token.to_string()),
            tls_fingerprint,
            enabled: true,
            allow_screen: self.allow_screen,
            max_screen_mbps: self.max_screen_mbps,
            quic_port: self.quic_port,
        }
        .normalized())
    }
}

/// 好友中继签给借用方的口令前缀（`frt1.<内容>.<签名>`）
pub const FRIEND_RELAY_TOKEN_PREFIX: &str = "frt1.";

/// 读出好友中继口令（`frt1.<内容>.<签名>`）里写的过期时间。不验签名，只用来判断手里的口令还能用多久；
/// 放在这里而不是 friend_relay，是因为手机配置不编 friend_relay，借用别人中继的一方也要读
pub fn relay_token_expires_at(token: &str) -> Option<u64> {
    use base64::Engine as _;
    #[derive(Deserialize)]
    struct Claims {
        exp: u64,
    }
    let body = token.trim().strip_prefix(FRIEND_RELAY_TOKEN_PREFIX)?;
    let payload = body.split('.').next()?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice::<Claims>(&bytes).ok().map(|c| c.exp)
}

/// 计算 DER 证书的 SHA-256 小写十六进制指纹。
pub fn cert_sha256_hex(der: &[u8]) -> String {
    hex::encode(Sha256::digest(der))
}

/// 规范化证书指纹：去掉可选 `sha256:` 前缀、冒号、短横与空白，校验恰好 64 位十六进制。
pub fn normalize_fingerprint(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let body = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .unwrap_or(trimmed);
    let cleaned: String = body
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | ' ' | '\t' | '\r' | '\n'))
        .collect::<String>()
        .to_ascii_lowercase();
    if cleaned.len() != 64 || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("证书 SHA-256 指纹格式不对，应为 64 位十六进制");
    }
    Ok(cleaned)
}

pub fn fingerprint_bytes(fp: &str) -> Result<[u8; 32]> {
    let norm = normalize_fingerprint(fp)?;
    let decoded = hex::decode(&norm).context("解析证书指纹失败")?;
    decoded
        .try_into()
        .map_err(|_| anyhow!("证书指纹长度不是 32 字节"))
}

/// 从 URL 提取去掉方括号与末尾点号、统一小写的主机名。
pub fn normalized_host(url: &Url) -> Option<String> {
    let raw = url.host_str()?.trim();
    let unbracketed = raw.trim_start_matches('[').trim_end_matches(']');
    let clean = unbracketed.trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() { None } else { Some(clean) }
}

/// 把中继地址规范化为 `scheme://host:port`（用于去重、查找与匹配策略）。
pub fn canonical_relay_key(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = normalized_host(&url)?;
    let port = url.port_or_known_default()?;
    let host_part = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    Some(format!("{}://{host_part}:{port}", url.scheme()))
}

/// 判断中继地址是否属于 iroh 官方默认公共中继（生产或测试节点）。
pub fn is_official_relay(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    let Some(host) = normalized_host(&url) else {
        return false;
    };
    if host.ends_with(".relay.n0.iroh.link") || host.ends_with(".staging-relay.n0.iroh.link") {
        return true;
    }
    let Some(key) = canonical_relay_key(raw) else {
        return false;
    };
    official_relay_urls()
        .into_iter()
        .filter_map(|u| canonical_relay_key(&u))
        .any(|official| official == key)
}

/// 返回内置的 iroh 官方公共中继 URL 列表（按 URL 排序）。
pub fn official_relay_urls() -> Vec<String> {
    let mut urls: Vec<String> = iroh::defaults::prod::default_relay_map()
        .urls::<Vec<_>>()
        .into_iter()
        .map(|u| u.to_string())
        .collect();
    urls.sort();
    urls
}

fn default_display_name(raw: &str) -> String {
    Url::parse(raw.trim())
        .ok()
        .and_then(|u| normalized_host(&u))
        .unwrap_or_else(|| raw.trim().to_string())
}

fn validate_relay_url(raw: &str) -> Result<(Url, RelayUrl)> {
    let trimmed = raw.trim();
    let url = Url::parse(trimmed).with_context(|| format!("中继地址格式不对：{trimmed}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("中继地址必须是 http:// 或 https:// 开头：{trimmed}");
    }
    let relay_url: RelayUrl = trimmed
        .parse()
        .map_err(|e| anyhow!("中继地址格式不对：{trimmed}（{e}）"))?;
    Ok((url, relay_url))
}

/// 从任意文本（如聊天记录、终端日志）中提取第一条 `p2pcli://relay?...` 分享口令。
pub fn extract_relay_link(text: &str) -> Option<&str> {
    let idx = text.find("p2pcli://relay")?;
    let rest = &text[idx..];
    let after_prefix = &rest["p2pcli://relay".len()..];
    if !(after_prefix.starts_with('?') || after_prefix.starts_with('/')) {
        return None;
    }
    let end = rest
        .find(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '`'
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '，'
                        | '。'
                        | '；'
                        | '、'
                        | '：'
                        | '！'
                        | '？'
                        | '（'
                        | '）'
                        | '【'
                        | '】'
                        | '《'
                        | '》'
                        | '“'
                        | '”'
                        | '‘'
                        | '’'
                )
        })
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

/// 解析 `p2pcli://relay?url=...&token=...&fp=...&name=...&screen=1` 分享口令。
pub fn parse_relay_link(input: &str) -> Result<RelayEntry> {
    let trimmed = input.trim();
    let candidate = extract_relay_link(trimmed).unwrap_or(trimmed);
    let parsed = Url::parse(candidate).context("中继分享口令格式不对")?;
    if parsed.scheme() != "p2pcli" {
        bail!("不是 P2PCLI 分享口令");
    }
    let host = parsed.host_str().unwrap_or("");
    let path = parsed.path().trim_matches('/');
    if host != "relay" && !(host.is_empty() && path == "relay") {
        bail!("不是中继分享口令（应为 p2pcli://relay?...）");
    }

    let mut relay_url: Option<String> = None;
    let mut token: Option<String> = None;
    let mut fp: Option<String> = None;
    let mut name: Option<String> = None;
    let mut allow_screen = true;
    let mut max_screen_mbps: Option<u32> = None;
    let mut quic_port: Option<u16> = None;

    for (k, v) in parsed.query_pairs() {
        let v = v.trim();
        match k.as_ref() {
            "url" if !v.is_empty() => relay_url = Some(v.to_string()),
            "token" if !v.is_empty() => token = Some(v.to_string()),
            "fp" if !v.is_empty() => fp = Some(normalize_fingerprint(v)?),
            "name" if !v.is_empty() => name = Some(v.to_string()),
            "screen" => {
                allow_screen = match v.to_ascii_lowercase().as_str() {
                    "0" | "false" | "no" | "off" => false,
                    "1" | "true" | "yes" | "on" | "" => true,
                    other => bail!("screen 参数无效：{other}"),
                };
            }
            "max_mbps" if !v.is_empty() => {
                let n: u32 = v.parse().context("max_mbps 参数不是有效整数")?;
                if n == 0 {
                    bail!("max_mbps 必须大于 0");
                }
                max_screen_mbps = Some(n);
            }
            "quic_port" if !v.is_empty() => {
                let p: u16 = v.parse().context("quic_port 参数不是有效端口")?;
                quic_port = Some(p);
            }
            _ => {}
        }
    }

    let url = relay_url.ok_or_else(|| anyhow!("中继分享口令缺少 url 参数"))?;
    validate_relay_url(&url)?;
    if let Some(t) = &token
        && t.chars().any(char::is_control)
    {
        bail!("中继 Token 不能包含控制字符");
    }
    let id = canonical_relay_key(&url).unwrap_or_else(|| url.clone());
    let display_name = name.unwrap_or_else(|| default_display_name(&url));
    Ok(RelayEntry {
        id,
        name: display_name,
        url,
        token,
        tls_fingerprint: fp,
        enabled: true,
        allow_screen,
        max_screen_mbps,
        quic_port,
    })
}

/// 生成 `p2pcli://relay?...` 分享口令。
pub fn build_relay_link(entry: &RelayEntry) -> Result<String> {
    validate_relay_url(&entry.url)?;
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    ser.append_pair("url", entry.url.trim());
    if let Some(token) = entry.token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ser.append_pair("token", token);
    }
    if let Some(fp) = entry.tls_fingerprint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let norm = normalize_fingerprint(fp)?;
        ser.append_pair("fp", &norm);
    }
    let name = entry.name.trim();
    if !name.is_empty() {
        ser.append_pair("name", name);
    }
    ser.append_pair("screen", if entry.allow_screen { "1" } else { "0" });
    if let Some(mbps) = entry.max_screen_mbps.filter(|&m| m > 0) {
        ser.append_pair("max_mbps", &mbps.to_string());
    }
    if let Some(quic) = entry.quic_port {
        ser.append_pair("quic_port", &quic.to_string());
    }
    Ok(format!("p2pcli://relay?{}", ser.finish()))
}

/// 解析单个条目字符串：支持 `p2pcli://relay?...` 口令或普通 `https://...` 中继地址。
pub fn parse_relay_entry_str(raw: &str) -> Result<RelayEntry> {
    let trimmed = raw.trim();
    if trimmed.starts_with("p2pcli://") {
        return parse_relay_link(trimmed);
    }
    validate_relay_url(trimmed)?;
    let id = canonical_relay_key(trimmed).unwrap_or_else(|| trimmed.to_string());
    Ok(RelayEntry {
        id,
        name: default_display_name(trimmed),
        url: trimmed.to_string(),
        token: None,
        tls_fingerprint: None,
        enabled: true,
        allow_screen: true,
        max_screen_mbps: None,
        quic_port: None,
    })
}

/// 解析旧版逗号/换行分隔的中继列表（支持混写 `p2pcli://relay?...`）。
pub fn parse_legacy_relay_list(raw: &str) -> Result<Vec<RelayEntry>> {
    let mut entries = Vec::new();
    for item in raw.split([',', '\n']).map(str::trim).filter(|s| !s.is_empty()) {
        entries.push(parse_relay_entry_str(item)?);
    }
    Ok(entries)
}

impl RelayPoolConfig {
    /// 从旧版单行中继字符串无损迁移：保留官方保底节点并把旧自定义节点加入节点池。
    pub fn from_legacy_str(raw: &str) -> Result<Self> {
        Ok(Self {
            include_official: true,
            entries: parse_legacy_relay_list(raw)?,
            device_preferred: BTreeMap::new(),
        })
    }

    /// 容错迁移（仅在启动读取历史配置时使用；跳过无法解析的坏项，绝不崩溃）。
    pub fn from_legacy_lossy(raw: &str) -> Self {
        let entries = raw
            .split([',', '\n'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|item| parse_relay_entry_str(item).ok())
            .collect();
        Self {
            include_official: true,
            entries,
            device_preferred: BTreeMap::new(),
        }
    }

    /// 规范化所有节点字段，并保证 `id` 非空且不重复。
    pub fn normalize(&mut self) {
        let mut seen_ids = HashSet::new();
        for entry in &mut self.entries {
            let normalized = entry.clone().normalized();
            let mut id = normalized.id;
            if !seen_ids.insert(id.clone()) {
                let mut n = 2usize;
                while !seen_ids.insert(format!("{id}#{n}")) {
                    n += 1;
                }
                id = format!("{id}#{n}");
            }
            *entry = RelayEntry { id, ..normalized };
        }
        self.device_preferred.retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
    }

    /// 校验配置合法性。
    pub fn validate(&self) -> Result<()> {
        for entry in &self.entries {
            validate_relay_url(&entry.url)?;
            if let Some(fp) = entry.tls_fingerprint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                normalize_fingerprint(fp)?;
            }
            if let Some(t) = entry.token.as_deref()
                && t.chars().any(char::is_control)
            {
                bail!("中继 Token 不能包含换行或控制字符");
            }
            if entry.max_screen_mbps == Some(0) {
                bail!("最大画面码率必须大于 0 Mbps");
            }
        }
        Ok(())
    }

    /// 仅比较会影响底层 QUIC Endpoint / 传输层的字段；改名字、改画面开关、改设备偏好不会触发重连。
    pub fn transport_signature(&self) -> (bool, Vec<(String, Option<String>, Option<String>, Option<u16>)>) {
        let mut active: Vec<_> = self
            .entries
            .iter()
            .filter(|e| e.enabled)
            .map(|e| {
                let url = canonical_relay_key(&e.url).unwrap_or_else(|| e.url.trim().to_string());
                let token = e.token.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
                let fp = e
                    .tls_fingerprint
                    .as_deref()
                    .and_then(|f| normalize_fingerprint(f).ok());
                (url, token, fp, e.quic_port)
            })
            .collect();
        active.sort();
        (self.include_official, active)
    }

    /// 构造交给 iroh `Endpoint` 的 `RelayMap`。
    pub fn build_relay_map(&self) -> Result<RelayMap> {
        let map = if self.include_official {
            iroh::defaults::prod::default_relay_map()
        } else {
            RelayMap::empty()
        };
        for entry in &self.entries {
            if !entry.enabled {
                continue;
            }
            let (_, relay_url) = validate_relay_url(&entry.url)?;
            let quic = match entry.quic_port {
                Some(0) => None,
                Some(p) => Some(RelayQuicConfig::new(p)),
                None => Some(RelayQuicConfig::default()),
            };
            let mut rc = RelayConfig::new(relay_url.clone(), quic);
            if let Some(token) = entry.token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                rc = rc.with_auth_token(token.to_string());
            }
            map.insert(relay_url, Arc::new(rc));
        }
        Ok(map)
    }

    /// 提取所有启用中继节点的 `(normalized_host, sha256_bytes)` TLS 指纹钉选列表。
    pub fn tls_pins(&self) -> Result<Vec<(String, [u8; 32])>> {
        let mut pins = Vec::new();
        for entry in &self.entries {
            if !entry.enabled {
                continue;
            }
            let Some(fp) = entry.tls_fingerprint.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let (url, _) = validate_relay_url(&entry.url)?;
            let host = normalized_host(&url).ok_or_else(|| anyhow!("中继地址缺少主机名：{}", entry.url))?;
            pins.push((host, fingerprint_bytes(fp)?));
        }
        Ok(pins)
    }

    pub fn custom_relay_keys(&self) -> HashSet<String> {
        self.entries
            .iter()
            .filter(|e| e.enabled)
            .filter_map(|e| canonical_relay_key(&e.url))
            .collect()
    }

    pub fn resolve_relay_url(&self, target: &str) -> Option<RelayUrl> {
        let target = target.trim();
        if target.is_empty() {
            return None;
        }
        let target_key = canonical_relay_key(target);
        for entry in &self.entries {
            if !entry.enabled {
                continue;
            }
            let entry_key = canonical_relay_key(&entry.url);
            if entry.id == target
                || entry.url.trim() == target
                || (target_key.is_some() && entry_key == target_key)
            {
                return entry.url.trim().parse().ok();
            }
        }
        if self.include_official {
            for official in official_relay_urls() {
                if official == target || (target_key.is_some() && canonical_relay_key(&official) == target_key) {
                    return official.parse().ok();
                }
            }
        }
        None
    }

    pub fn preferred_relay_url_for(&self, endpoint_id: &str) -> Option<RelayUrl> {
        let target = self.device_preferred.get(endpoint_id)?;
        self.resolve_relay_url(target)
    }

    pub fn device_preferred_map(&self) -> HashMap<EndpointId, String> {
        let mut out = HashMap::new();
        for (ep_str, target) in &self.device_preferred {
            let Ok(ep) = ep_str.parse::<EndpointId>() else {
                continue;
            };
            if let Some(url) = self.resolve_relay_url(target)
                && let Some(key) = canonical_relay_key(url.as_str())
            {
                out.insert(ep, key);
            }
        }
        out
    }

    /// 采纳好友发来的中继名片：按规范化节点地址去重并启用，可选将该好友设为优先走该中继。
    pub fn adopt_offer(&mut self, offer: &RelayOfferCard, preferred_peer_id: Option<&str>) -> Result<RelayEntry> {
        let next = offer.to_entry()?;
        let key = canonical_relay_key(&next.url);
        if let Some(existing) = self.entries.iter_mut().find(|e| {
            canonical_relay_key(&e.url) == key && key.is_some()
                || e.url.trim() == next.url
        }) {
            let kept_id = existing.id.clone();
            *existing = RelayEntry { id: if kept_id.trim().is_empty() { next.id.clone() } else { kept_id }, ..next };
        } else {
            self.entries.push(next);
        }
        self.normalize();
        let adopted = self
            .entries
            .iter()
            .find(|e| canonical_relay_key(&e.url) == key && key.is_some() || e.url.trim() == offer.url.trim())
            .cloned()
            .ok_or_else(|| anyhow!("采纳好友中继名片后未找到对应条目"))?;
        if let Some(peer) = preferred_peer_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.device_preferred.insert(peer.to_string(), adopted.id.clone());
        }
        Ok(adopted)
    }
}

/// 构造只对钉选了 `?fp=` 指纹的主机放行指定自签证书、其余所有域名严格沿用 WebPKI 验签的 `CaTlsConfig`。
pub fn build_ca_tls_config(pins: &[(String, [u8; 32])]) -> CaTlsConfig {
    if pins.is_empty() {
        return CaTlsConfig::embedded();
    }
    let mut map: HashMap<String, Vec<[u8; 32]>> = HashMap::new();
    for (host, digest) in pins {
        map.entry(host.clone()).or_default().push(*digest);
    }
    let pins = Arc::new(map);
    CaTlsConfig::custom_server_cert_verifier(Arc::new(move |crypto_provider| {
        let root_store = Arc::new(rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        });
        let webpki = WebPkiServerVerifier::builder_with_provider(root_store, crypto_provider)
            .build()
            .map_err(io::Error::other)?;
        Ok(Arc::new(PinnedOrWebPkiVerifier {
            webpki,
            pins: pins.clone(),
        }))
    }))
}

/// 供本模块测速器与测试构造的 `rustls::ClientConfig`。
pub fn build_rustls_client_config(pins: &[(String, [u8; 32])]) -> io::Result<rustls::ClientConfig> {
    build_ca_tls_config(pins).client_config(iroh::tls::default_provider())
}

#[derive(Debug)]
struct PinnedOrWebPkiVerifier {
    webpki: Arc<WebPkiServerVerifier>,
    pins: Arc<HashMap<String, Vec<[u8; 32]>>>,
}

fn server_name_key(server_name: &ServerName<'_>) -> Option<String> {
    match server_name {
        ServerName::DnsName(name) => Some(name.as_ref().trim_end_matches('.').to_ascii_lowercase()),
        ServerName::IpAddress(ip) => Some(IpAddr::from(*ip).to_string().to_ascii_lowercase()),
        _ => None,
    }
}

impl ServerCertVerifier for PinnedOrWebPkiVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if let Some(host) = server_name_key(server_name)
            && let Some(expected) = self.pins.get(&host)
        {
            let actual: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
            if expected.iter().any(|p| p == &actual) {
                return Ok(ServerCertVerified::assertion());
            }
            return Err(rustls::Error::InvalidCertificate(rustls::CertificateError::Other(
                rustls::OtherError(Arc::new(io::Error::other("中继服务器证书指纹与钉选不一致"))),
            )));
        }
        self.webpki
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.webpki.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.webpki.supported_verify_schemes()
    }
}

#[derive(Clone)]
struct ProbeTarget {
    id: String,
    name: String,
    url: String,
    official: bool,
    enabled: bool,
    allow_screen: bool,
    token: Option<String>,
}

/// 并发探测节点池内全部中继节点的连通性、往返延迟与 Token 鉴权状态。
pub async fn probe_pool(
    pool: &RelayPoolConfig,
    endpoint: Option<&Endpoint>,
    proxy: Option<&Url>,
) -> Vec<RelayProbeResult> {
    probe_pool_with_http_proxy(pool, endpoint, proxy, None).await
}

/// 与 [`probe_pool`] 相同，但允许调用方传入已建立的本机 HTTP 桥接代理地址（供 SOCKS5 复用）。
pub async fn probe_pool_with_http_proxy(
    pool: &RelayPoolConfig,
    endpoint: Option<&Endpoint>,
    proxy: Option<&Url>,
    http_proxy: Option<&Url>,
) -> Vec<RelayProbeResult> {
    let mut normalized = pool.clone();
    normalized.normalize();

    let mut home_keys: HashSet<String> = HashSet::new();
    let mut live_errors: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
    let mut net_latencies: HashMap<String, u64> = HashMap::new();
    if let Some(ep) = endpoint {
        for status in ep.home_relay_status().get() {
            if let Some(key) = canonical_relay_key(status.url().as_str()) {
                if status.is_connected() {
                    home_keys.insert(key.clone());
                }
                let denied = status.auth_denied_reason().map(str::to_string);
                let last_err = status.last_error().map(|e| format!("{e:#}"));
                live_errors.insert(key, (denied, last_err));
            }
        }
        if let Some(report) = ep.net_report().get() {
            if let Some(pref) = report.preferred_relay.as_ref()
                && let Some(key) = canonical_relay_key(pref.as_str())
            {
                home_keys.insert(key);
            }
            for (_probe, url, lat) in report.relay_latency.iter() {
                if let Some(key) = canonical_relay_key(url.as_str()) {
                    let ms = lat.as_millis().max(1) as u64;
                    net_latencies
                        .entry(key)
                        .and_modify(|cur| *cur = (*cur).min(ms))
                        .or_insert(ms);
                }
            }
        }
    }

    let mut targets: Vec<ProbeTarget> = normalized
        .entries
        .iter()
        .map(|e| ProbeTarget {
            id: e.id.clone(),
            name: e.name.clone(),
            url: e.url.clone(),
            official: is_official_relay(&e.url),
            enabled: e.enabled,
            allow_screen: e.allow_screen,
            token: e.token.clone(),
        })
        .collect();

    if normalized.include_official {
        for url in official_relay_urls() {
            let key = canonical_relay_key(&url).unwrap_or_else(|| url.clone());
            if targets
                .iter()
                .any(|t| canonical_relay_key(&t.url).as_deref() == Some(key.as_str()))
            {
                continue;
            }
            targets.push(ProbeTarget {
                id: key,
                name: default_display_name(&url),
                url,
                official: true,
                enabled: true,
                allow_screen: false,
                token: None,
            });
        }
    }

    let tls_cfg = match normalized
        .tls_pins()
        .and_then(|pins| build_rustls_client_config(&pins).map_err(Into::into))
    {
        Ok(cfg) => Arc::new(cfg),
        Err(err) => {
            let msg = format!("{err:#}");
            return targets
                .into_iter()
                .map(|t| RelayProbeResult {
                    id: t.id,
                    name: t.name,
                    url: t.url,
                    official: t.official,
                    enabled: t.enabled,
                    allow_screen: t.allow_screen,
                    online: false,
                    rtt_ms: None,
                    home: false,
                    auth_ok: None,
                    error: Some(msg.clone()),
                })
                .collect();
        }
    };

    let proxy = proxy.cloned();
    let (_temp_bridge, effective_http_proxy) = match (http_proxy.cloned(), proxy.as_ref()) {
        (Some(hp), _) => (None, Some(hp)),
        (None, Some(p)) if crate::proxy::is_socks5(p) => {
            match crate::proxy::LocalHttpProxyBridge::start(p.clone()).await {
                Ok(b) => {
                    let u = b.http_url();
                    (Some(b), Some(u))
                }
                Err(_) => (None, None),
            }
        }
        (None, Some(p)) => (None, Some(p.clone())),
        (None, None) => (None, None),
    };
    let probe_key = endpoint.map(|ep| ep.secret_key().clone());
    let mut set = tokio::task::JoinSet::new();
    for (idx, target) in targets.into_iter().enumerate() {
        let key = canonical_relay_key(&target.url).unwrap_or_else(|| target.url.clone());
        let home = home_keys.contains(&key);
        let live_state = live_errors.get(&key).cloned();
        let fallback_rtt = net_latencies.get(&key).copied();
        let tls_cfg = tls_cfg.clone();
        let proxy = proxy.clone();
        let http_proxy = effective_http_proxy.clone();
        let probe_key = probe_key.clone();
        set.spawn(async move {
            let res = probe_one(
                target,
                home,
                live_state,
                fallback_rtt,
                tls_cfg,
                proxy,
                http_proxy,
                probe_key,
            )
            .await;
            (idx, res)
        });
    }

    let mut ordered: Vec<(usize, RelayProbeResult)> = Vec::new();
    while let Some(joined) = set.join_next().await {
        if let Ok(pair) = joined {
            ordered.push(pair);
        }
    }
    ordered.sort_by_key(|(idx, _)| *idx);
    ordered.into_iter().map(|(_, r)| r).collect()
}

#[allow(clippy::too_many_arguments)]
async fn probe_one(
    target: ProbeTarget,
    home: bool,
    live_state: Option<(Option<String>, Option<String>)>,
    fallback_rtt: Option<u64>,
    tls_cfg: Arc<rustls::ClientConfig>,
    proxy: Option<Url>,
    http_proxy: Option<Url>,
    probe_key: Option<SecretKey>,
) -> RelayProbeResult {
    let probe = tokio::time::timeout(PROBE_TIMEOUT, http_ping(&target.url, &tls_cfg, proxy.as_ref())).await;
    let (mut online, mut rtt_ms, mut error) = match probe {
        Ok(Ok(ms)) => (true, Some(ms), None),
        Ok(Err(e)) => (false, fallback_rtt, Some(format!("{e:#}"))),
        Err(_) => (false, fallback_rtt, Some("连接超时".to_string())),
    };

    let mut auth_ok = None;
    if let Some((Some(denied), _)) = live_state {
        auth_ok = Some(false);
        error = Some(format!("鉴权被拒绝：{denied}"));
        online = false;
    } else if online && (target.token.is_some() || !target.official) {
        match verify_relay_token(&target.url, target.token.as_deref(), (*tls_cfg).clone(), http_proxy, probe_key).await {
            Ok(()) => auth_ok = Some(true),
            Err(e) => {
                auth_ok = Some(false);
                online = false;
                error = Some(format!("{e:#}"));
            }
        }
    } else if !online && rtt_ms.is_some() && error.is_none() {
        online = true;
    }

    if !online && rtt_ms.is_some() && error.is_some() {
        rtt_ms = None;
    }

    RelayProbeResult {
        id: target.id,
        name: target.name,
        url: target.url,
        official: target.official,
        enabled: target.enabled,
        allow_screen: target.allow_screen,
        online,
        rtt_ms,
        home,
        auth_ok,
        error,
    }
}

async fn http_ping(raw_url: &str, tls_cfg: &Arc<rustls::ClientConfig>, proxy: Option<&Url>) -> Result<u64> {
    let url = Url::parse(raw_url.trim()).with_context(|| format!("地址格式不对：{raw_url}"))?;
    let host = normalized_host(&url).ok_or_else(|| anyhow!("缺少主机名"))?;
    let port = url.port_or_known_default().ok_or_else(|| anyhow!("缺少端口"))?;
    let host_header = if host.contains(':') {
        format!("[{host}]:{port}")
    } else if (url.scheme() == "https" && port == 443) || (url.scheme() == "http" && port == 80) {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };

    let started = Instant::now();
    let tcp = if let Some(proxy) = proxy {
        crate::proxy::tunnel(proxy, &authority).await?
    } else {
        TcpStream::connect((host.as_str(), port))
            .await
            .with_context(|| format!("连不上 {authority}"))?
    };
    let _ = tcp.set_nodelay(true);

    if url.scheme() == "https" {
        let server_name = match host.parse::<IpAddr>() {
            Ok(ip) => ServerName::IpAddress(ip.into()),
            Err(_) => ServerName::try_from(host.clone()).map_err(|_| anyhow!("无效主机名：{host}"))?,
        };
        let connector = TlsConnector::from(tls_cfg.clone());
        let mut tls = connector
            .connect(server_name, tcp)
            .await
            .with_context(|| format!("TLS 握手失败（{host}）"))?;
        tls.write_all(format!("GET /ping HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n\r\n").as_bytes())
            .await?;
        let mut reader = BufReader::new(tls);
        let mut status = String::new();
        reader.read_line(&mut status).await?;
        if !status.starts_with("HTTP/1.") {
            bail!("未收到有效 HTTP 响应");
        }
    } else {
        let mut tcp = tcp;
        tcp.write_all(format!("GET /ping HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n\r\n").as_bytes())
            .await?;
        let mut reader = BufReader::new(tcp);
        let mut status = String::new();
        reader.read_line(&mut status).await?;
        if !status.starts_with("HTTP/1.") {
            bail!("未收到有效 HTTP 响应");
        }
    }

    Ok(started.elapsed().as_millis().max(1) as u64)
}

async fn verify_relay_token(
    raw_url: &str,
    token: Option<&str>,
    tls_cfg: rustls::ClientConfig,
    proxy: Option<Url>,
    probe_key: Option<SecretKey>,
) -> Result<()> {
    let relay_url: RelayUrl = raw_url.trim().parse().map_err(|e| anyhow!("{e}"))?;
    let dns = iroh::dns::DnsResolver::new();
    let key = probe_key.unwrap_or_else(SecretKey::generate);
    let mut builder = iroh_relay::client::ClientBuilder::new(relay_url, key, dns)
        .tls_client_config(tls_cfg);
    if let Some(token) = token {
        builder = builder.auth_token(token.to_string());
    }
    if let Some(proxy) = proxy {
        builder = builder.proxy_url(proxy);
    }
    let client = tokio::time::timeout(AUTH_PROBE_TIMEOUT, builder.connect())
        .await
        .map_err(|_| anyhow!("鉴权握手超时"))?
        .map_err(|e| anyhow!("{}：{e:#}", if token.is_some() { "Token 鉴权失败" } else { "需要鉴权或握手失败" }))?;
    let (_stream, mut sink) = client.split();
    use futures_util::SinkExt as _;
    let _ = sink.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_link_roundtrip_and_extraction() {
        let entry = RelayEntry {
            id: String::new(),
            name: "香港节点".into(),
            url: "https://1.2.3.4:8443".into(),
            token: Some("tok_abc-123".into()),
            tls_fingerprint: Some("SHA256:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99".into()),
            enabled: true,
            allow_screen: true,
            max_screen_mbps: Some(25),
            quic_port: Some(7842),
        };
        let link = build_relay_link(&entry).unwrap();
        assert!(link.starts_with("p2pcli://relay?"));

        let chat_text = format!("来试试这个中继：{link}（带中文括号）");
        let parsed = parse_relay_link(&chat_text).unwrap();
        assert_eq!(parsed.url, "https://1.2.3.4:8443");
        assert_eq!(parsed.token.as_deref(), Some("tok_abc-123"));
        assert_eq!(parsed.name, "香港节点");
        assert!(parsed.allow_screen);
        assert_eq!(parsed.max_screen_mbps, Some(25));
        assert_eq!(parsed.quic_port, Some(7842));
        assert_eq!(
            parsed.tls_fingerprint.as_deref(),
            Some("aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899")
        );

        let no_screen = parse_relay_link("p2pcli://relay?url=https://relay.example.com&screen=0").unwrap();
        assert!(!no_screen.allow_screen);
        assert_eq!(no_screen.name, "relay.example.com");
    }

    #[test]
    fn reject_invalid_relay_links_and_fingerprints() {
        assert!(parse_relay_link("p2pcli://pair?code=123456789").is_err());
        assert!(parse_relay_link("p2pcli://relay?token=abc").is_err());
        assert!(parse_relay_link("p2pcli://relay?url=ftp://1.2.3.4").is_err());
        assert!(parse_relay_link("p2pcli://relay?url=https://1.2.3.4&fp=deadbeef").is_err());
        assert!(normalize_fingerprint("not-hex-0000").is_err());
    }

    #[test]
    fn legacy_string_migrates_with_official_fallback() {
        let pool = RelayPoolConfig::from_legacy_str(
            "https://r1.example.com, p2pcli://relay?url=https://1.2.3.4:8443&token=secret&screen=1",
        )
        .unwrap();
        assert!(pool.include_official);
        assert_eq!(pool.entries.len(), 2);
        assert_eq!(pool.entries[0].url, "https://r1.example.com");
        assert!(pool.entries[0].allow_screen);
        assert_eq!(pool.entries[1].token.as_deref(), Some("secret"));
    }

    #[test]
    fn screen_policy_protects_official_and_unlocks_self_hosted() {
        let mut pool = RelayPoolConfig {
            include_official: true,
            entries: vec![
                RelayEntry {
                    id: "custom1".into(),
                    name: "自建 1".into(),
                    url: "https://my-relay.example.com".into(),
                    token: None,
                    tls_fingerprint: None,
                    enabled: true,
                    allow_screen: true,
                    max_screen_mbps: Some(20),
                    quic_port: None,
                },
                RelayEntry {
                    id: "custom_noscreen".into(),
                    name: "只走终端".into(),
                    url: "https://term-only.example.com:8443".into(),
                    token: None,
                    tls_fingerprint: None,
                    enabled: true,
                    allow_screen: false,
                    max_screen_mbps: None,
                    quic_port: None,
                },
            ],
            device_preferred: BTreeMap::new(),
        };
        pool.normalize();
        let policy = ScreenRelayPolicy::from_pool(&pool);

        // 官方公共中继一律禁止画面
        assert_eq!(
            policy.check(&PathInfo {
                kind: PathKind::Relay,
                rtt_ms: Some(40),
                remote: Some("https://aps1-1.relay.n0.iroh.link./".into()),
            }),
            Err(PauseReason::Relay)
        );
        assert_eq!(
            policy.check(&PathInfo {
                kind: PathKind::Relay,
                rtt_ms: Some(40),
                remote: Some("https://use1-1.staging-relay.n0.iroh.link.".into()),
            }),
            Err(PauseReason::Relay)
        );
        // 未知远程中继（None）保守拒绝
        assert_eq!(
            policy.check(&PathInfo {
                kind: PathKind::Relay,
                rtt_ms: None,
                remote: None,
            }),
            Err(PauseReason::Relay)
        );
        // 用户明确关闭画面权的中继
        assert_eq!(
            policy.check(&PathInfo {
                kind: PathKind::Relay,
                rtt_ms: Some(25),
                remote: Some("https://term-only.example.com:8443".into()),
            }),
            Err(PauseReason::Relay)
        );
        // 授权的自建中继放行并带码率上限
        assert_eq!(
            policy.check(&PathInfo {
                kind: PathKind::Relay,
                rtt_ms: Some(25),
                remote: Some("https://my-relay.example.com/".into()),
            }),
            Ok(ScreenPathAllowance::Relay {
                max_bitrate_bps: 20_000_000,
            })
        );
        // 对端指定的非官方中继（即使未登记在本机配置内）默认放行
        assert_eq!(
            policy.check(&PathInfo {
                kind: PathKind::Relay,
                rtt_ms: Some(30),
                remote: Some("https://friend-relay.example.net:8443".into()),
            }),
            Ok(ScreenPathAllowance::Relay {
                max_bitrate_bps: DEFAULT_RELAY_SCREEN_MAX_BITRATE,
            })
        );
    }

    #[test]
    fn pinned_tls_verifier_enforces_exact_cert_fingerprint() {
        let cert1 = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let cert2 = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let fp1: [u8; 32] = Sha256::digest(cert1.cert.der().as_ref()).into();

        let verifier = build_ca_tls_config(&[("127.0.0.1".to_string(), fp1)])
            .server_cert_verifier(iroh::tls::default_provider())
            .unwrap();
        let now = UnixTime::now();
        let ip_name = ServerName::IpAddress("127.0.0.1".parse::<IpAddr>().unwrap().into());

        // 正确证书放行
        assert!(verifier.verify_server_cert(cert1.cert.der(), &[], &ip_name, &[], now).is_ok());
        // 换一张自签证书即使同 IP 也拒绝
        assert!(verifier.verify_server_cert(cert2.cert.der(), &[], &ip_name, &[], now).is_err());
        // 未钉选的域名仍走 WebPKI，自签证书必拒
        let other = ServerName::try_from("unpinned.example.com").unwrap();
        assert!(verifier.verify_server_cert(cert1.cert.der(), &[], &other, &[], now).is_err());
    }

    #[test]
    fn screen_policy_allows_hop_and_adopts_relay_offer_card() {
        let policy = ScreenRelayPolicy::default();
        assert_eq!(
            policy.check(&PathInfo {
                kind: PathKind::Local,
                rtt_ms: Some(1),
                remote: Some("127.0.0.1".into()),
            }),
            Ok(ScreenPathAllowance::Direct)
        );
        assert_eq!(
            policy.check(&PathInfo {
                kind: PathKind::Hop,
                rtt_ms: Some(18),
                remote: Some("hop:friend".into()),
            }),
            Ok(ScreenPathAllowance::Relay {
                max_bitrate_bps: DEFAULT_RELAY_SCREEN_MAX_BITRATE,
            })
        );

        let peer = SecretKey::generate().public().to_string();
        let offer = RelayOfferCard {
            url: "https://friend-mac.example.com:8443/".into(),
            name: "小明的家宽中继".into(),
            token: "frt1.abc.def".into(),
            tls_fingerprint: Some("sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into()),
            allow_screen: true,
            max_screen_mbps: Some(25),
            quic_port: None,
            expires_at_unix: Some(2_000_000_000),
            lender_name: Some("小明 Mac".into()),
        };
        let mut pool = RelayPoolConfig::default();
        let adopted = pool.adopt_offer(&offer, Some(&peer)).unwrap();
        assert!(adopted.enabled);
        assert!(adopted.allow_screen);
        assert_eq!(adopted.max_screen_mbps, Some(25));
        assert_eq!(
            pool.preferred_relay_url_for(&peer).map(|u| u.to_string()),
            Some("https://friend-mac.example.com:8443/".to_string())
        );
    }
}
