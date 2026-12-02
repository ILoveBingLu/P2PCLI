//! 嵌入式 `iroh-relay` 中继服务：与牵线服务器同进程启动，带 Token 鉴权、并发连接限制、
//! 无域名双方案 TLS（ACME / `sslip.io` 与纯 IP 自签 + SHA-256 指纹钉选）以及终端分享口令/二维码生成。

use std::collections::HashSet;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use iroh::EndpointId;
use iroh_relay::server::{
    Access, AccessControl, AcmeConfig, CertConfig, ClientRateLimit, ClientRequest, ConnectionId,
    Limits, QuicConfig, RelayConfig, Server, ServerConfig, TlsConfig,
};
use p2pcli_core::relay::{RelayEntry, build_relay_link, cert_sha256_hex};
use p2pcli_core::store::write_private;
use qrcode::{Color, QrCode};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

const DEFAULT_MAX_CONNS: usize = 64;

#[derive(Debug, Clone)]
pub enum RelayTlsMode {
    Acme {
        domains: Vec<String>,
        email: Option<String>,
        production: bool,
    },
    SelfSigned {
        hosts: Vec<String>,
    },
    Manual {
        cert_path: PathBuf,
        key_path: PathBuf,
    },
    None,
}

#[derive(Debug, Clone)]
pub struct EmbeddedRelayConfig {
    pub data_dir: PathBuf,
    pub http_bind: SocketAddr,
    pub https_bind: Option<SocketAddr>,
    pub quic_bind: Option<SocketAddr>,
    pub public_host: Option<String>,
    pub public_url: Option<String>,
    pub display_name: Option<String>,
    pub tls_mode: RelayTlsMode,
    pub auth_token: Option<String>,
    pub require_auth: bool,
    pub max_connections: usize,
    pub rate_limit_mbps: Option<u32>,
    pub allow_screen: bool,
    pub max_screen_mbps: Option<u32>,
}

impl Default for EmbeddedRelayConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from("./p2pcli-server-data"),
            http_bind: SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            https_bind: Some(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 8443))),
            quic_bind: Some(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 7842))),
            public_host: None,
            public_url: None,
            display_name: None,
            tls_mode: RelayTlsMode::SelfSigned { hosts: Vec::new() },
            auth_token: None,
            require_auth: true,
            max_connections: DEFAULT_MAX_CONNS,
            rate_limit_mbps: None,
            allow_screen: true,
            max_screen_mbps: None,
        }
    }
}

/// Token 鉴权与并发连接数限制器（供嵌入式 `iroh-relay` 使用）。
#[derive(Debug)]
pub struct RelayAccessControl {
    expected_token: Option<String>,
    max_connections: usize,
    active: Mutex<HashSet<ConnectionId>>,
}

impl RelayAccessControl {
    pub fn new(expected_token: Option<String>, max_connections: usize) -> Self {
        Self {
            expected_token,
            max_connections,
            active: Mutex::new(HashSet::new()),
        }
    }

    pub fn active_count(&self) -> usize {
        self.active.lock().unwrap().len()
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

impl AccessControl for RelayAccessControl {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        if let Some(want) = self.expected_token.as_deref() {
            let ok = request
                .auth_token()
                .is_some_and(|got| constant_time_eq(got.as_bytes(), want.as_bytes()));
            if !ok {
                return Access::Deny {
                    reason: Some("中继 Token 鉴权失败".into()),
                };
            }
        }
        let mut active = self.active.lock().unwrap();
        if self.max_connections > 0 && active.len() >= self.max_connections {
            return Access::Deny {
                reason: Some(format!("中继并发连接已达上限（{}）", self.max_connections)),
            };
        }
        active.insert(request.connection_id());
        Access::Allow
    }

    fn on_disconnect(&self, _endpoint_id: EndpointId, connection_id: ConnectionId) {
        self.active.lock().unwrap().remove(&connection_id);
    }
}

pub struct StartedRelay {
    server: Server,
    pub share_link: String,
    pub relay_url: String,
    pub auth_token: Option<String>,
    pub tls_fingerprint: Option<String>,
    pub quic_port: Option<u16>,
    pub access: Arc<RelayAccessControl>,
}

impl StartedRelay {
    pub fn http_addr(&self) -> Option<SocketAddr> {
        self.server.http_addr()
    }

    pub fn https_addr(&self) -> Option<SocketAddr> {
        self.server.https_addr()
    }

    pub fn quic_addr(&self) -> Option<SocketAddr> {
        self.server.quic_addr()
    }

    pub async fn shutdown(self) -> Result<()> {
        self.server
            .shutdown()
            .await
            .map_err(|e| anyhow!("关闭中继服务失败：{e:#}"))
    }
}

pub async fn start(cfg: EmbeddedRelayConfig) -> Result<StartedRelay> {
    fs::create_dir_all(&cfg.data_dir)
        .with_context(|| format!("创建中继数据目录失败：{}", cfg.data_dir.display()))?;

    let auth_token = if cfg.require_auth {
        match cfg.auth_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) => Some(t.to_string()),
            None => Some(load_or_create_token(&cfg.data_dir)?),
        }
    } else {
        None
    };

    let access = Arc::new(RelayAccessControl::new(auth_token.clone(), cfg.max_connections));

    let (tls_config, tls_fingerprint, has_tls) = build_tls_config(&cfg).await?;
    let mut relay_cfg = RelayConfig::new(cfg.http_bind);
    relay_cfg.tls = tls_config;
    relay_cfg.access = access.clone();

    if let Some(mbps) = cfg.rate_limit_mbps.filter(|&m| m > 0) {
        let bps = mbps.saturating_mul(125_000).max(125_000);
        let nz_bps = NonZeroU32::new(bps).expect("non-zero");
        let mut limit = ClientRateLimit::new(nz_bps);
        let burst = bps.saturating_mul(2).max(65_536);
        limit.max_burst_bytes = NonZeroU32::new(burst);
        let mut limits = Limits::default();
        limits.client_rx = Some(limit);
        relay_cfg.limits = limits;
    }

    let quic_cfg = if has_tls {
        cfg.quic_bind.map(QuicConfig::new)
    } else {
        None
    };

    let mut server_cfg = ServerConfig::default();
    server_cfg.relay = Some(relay_cfg);
    server_cfg.quic = quic_cfg;

    let server = Server::spawn(server_cfg)
        .await
        .map_err(|e| anyhow!("启动嵌入式 iroh-relay 失败：{e:#}"))?;

    let relay_url = resolve_public_relay_url(&cfg, &server)?;
    let actual_quic_port = server.quic_addr().map(|a| a.port());
    let name = cfg
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| default_name_from_url(&relay_url));

    let entry = RelayEntry {
        id: String::new(),
        name,
        url: relay_url.clone(),
        token: auth_token.clone(),
        tls_fingerprint: tls_fingerprint.clone(),
        enabled: true,
        allow_screen: cfg.allow_screen,
        max_screen_mbps: cfg.max_screen_mbps.filter(|&m| m > 0),
        quic_port: if has_tls {
            Some(actual_quic_port.unwrap_or(0))
        } else {
            None
        },
    };
    let share_link = build_relay_link(&entry)?;

    Ok(StartedRelay {
        server,
        share_link,
        relay_url,
        auth_token,
        tls_fingerprint,
        quic_port: actual_quic_port,
        access,
    })
}

fn load_or_create_token(data_dir: &Path) -> Result<String> {
    let path = data_dir.join("relay-token");
    if let Ok(existing) = fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let bytes: [u8; 16] = rand::random();
    let token = format!("rly_{}", hex::encode(bytes));
    write_private(&path, format!("{token}\n").as_bytes())
        .with_context(|| format!("写入中继 Token 失败：{}", path.display()))?;
    Ok(token)
}

fn strip_brackets(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_string()
}

fn normalize_san_hosts(raw: &[String], public_host: Option<&str>) -> Vec<String> {
    let mut set = HashSet::new();
    let mut out = Vec::new();
    for h in raw
        .iter()
        .map(|s| s.as_str())
        .chain(public_host.into_iter())
        .chain(["localhost", "127.0.0.1"])
    {
        let clean = strip_brackets(h);
        if !clean.is_empty() && set.insert(clean.clone()) {
            out.push(clean);
        }
    }
    out.sort();
    out
}

async fn build_tls_config(cfg: &EmbeddedRelayConfig) -> Result<(Option<TlsConfig>, Option<String>, bool)> {
    let base_builder = || {
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .expect("ring supports TLS 1.2/1.3")
        .with_no_client_auth()
    };

    match &cfg.tls_mode {
        RelayTlsMode::None => Ok((None, None, false)),
        RelayTlsMode::Acme {
            domains,
            email,
            production,
        } => {
            if domains.is_empty() {
                bail!("ACME 证书模式至少需要一个域名");
            }
            let bind = cfg
                .https_bind
                .ok_or_else(|| anyhow!("ACME 模式必须配置 HTTPS 监听地址"))?;
            let contact = email
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("admin@{}", domains[0]));
            let acme_cfg = AcmeConfig::letsencrypt(*production)
                .domains(domains.clone())
                .contact(vec![format!("mailto:{contact}")])
                .cache_path(cfg.data_dir.join("acme-cache"));
            let cert = CertConfig::LetsEncrypt {
                acme_config: acme_cfg,
                server_config_builder: base_builder(),
            };
            Ok((Some(TlsConfig::new(bind, cert)), None, true))
        }
        RelayTlsMode::SelfSigned { hosts } => {
            let bind = cfg
                .https_bind
                .ok_or_else(|| anyhow!("自签证书模式必须配置 HTTPS 监听地址"))?;
            let san_hosts = normalize_san_hosts(hosts, cfg.public_host.as_deref());
            let (certs, key, fp) = load_or_create_self_signed(&cfg.data_dir, &san_hosts)?;
            let server_config = base_builder()
                .with_single_cert(certs, key)
                .context("加载自签 TLS 证书失败")?;
            let cert = CertConfig::Manual { server_config };
            Ok((Some(TlsConfig::new(bind, cert)), Some(fp), true))
        }
        RelayTlsMode::Manual {
            cert_path,
            key_path,
        } => {
            let bind = cfg
                .https_bind
                .ok_or_else(|| anyhow!("手动证书模式必须配置 HTTPS 监听地址"))?;
            let cert_pem = fs::read(cert_path)
                .with_context(|| format!("读取证书失败：{}", cert_path.display()))?;
            let key_pem = fs::read(key_path)
                .with_context(|| format!("读取私钥失败：{}", key_path.display()))?;
            let certs = parse_certs(&cert_pem)?;
            let key = PrivateKeyDer::from_pem_slice(&key_pem)
                .map_err(|e| anyhow!("解析私钥 PEM 失败：{e}"))?;
            let server_config = base_builder()
                .with_single_cert(certs, key)
                .context("配置手动 TLS 证书失败")?;
            let cert = CertConfig::Manual { server_config };
            Ok((Some(TlsConfig::new(bind, cert)), None, true))
        }
    }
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

fn load_or_create_self_signed(
    data_dir: &Path,
    san_hosts: &[String],
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>, String)> {
    let cert_path = data_dir.join("relay-cert.pem");
    let key_path = data_dir.join("relay-key.pem");
    let hosts_path = data_dir.join("relay-cert-hosts");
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
        .context("生成自签 TLS 证书失败")?;
    let cert_pem = ck.cert.pem();
    let key_pem = ck.signing_key.serialize_pem();
    write_private(&key_path, key_pem.as_bytes())
        .with_context(|| format!("写入自签私钥失败：{}", key_path.display()))?;
    fs::write(&cert_path, cert_pem.as_bytes())
        .with_context(|| format!("写入自签证书失败：{}", cert_path.display()))?;
    fs::write(&hosts_path, format!("{hosts_sig}\n"))
        .with_context(|| format!("记录自签证书 SAN 失败：{}", hosts_path.display()))?;

    let certs = parse_certs(cert_pem.as_bytes())?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| anyhow!("解析自签私钥失败：{e}"))?;
    let fp = cert_sha256_hex(certs[0].as_ref());
    Ok((certs, key, fp))
}

fn format_host_port(scheme: &str, host: &str, port: u16) -> String {
    let clean = strip_brackets(host);
    let host_part = if clean.contains(':') {
        format!("[{clean}]")
    } else {
        clean
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    if port == default_port {
        format!("{scheme}://{host_part}")
    } else {
        format!("{scheme}://{host_part}:{port}")
    }
}

fn usable_bind_host(addr: SocketAddr) -> String {
    match addr.ip() {
        IpAddr::V4(v4) if v4.is_unspecified() => "127.0.0.1".into(),
        IpAddr::V6(v6) if v6.is_unspecified() => "::1".into(),
        ip => ip.to_string(),
    }
}

fn resolve_public_relay_url(cfg: &EmbeddedRelayConfig, server: &Server) -> Result<String> {
    if let Some(u) = cfg.public_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let parsed = url::Url::parse(u).with_context(|| format!("公开中继 URL 格式不对：{u}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("公开中继 URL 必须是 http:// 或 https://：{u}");
        }
        return Ok(u.to_string());
    }

    if let Some(https_addr) = server.https_addr() {
        let host = cfg
            .public_host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| usable_bind_host(https_addr));
        return Ok(format_host_port("https", &host, https_addr.port()));
    }

    if let Some(http_addr) = server.http_addr() {
        let host = cfg
            .public_host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| usable_bind_host(http_addr));
        return Ok(format_host_port("http", &host, http_addr.port()));
    }

    bail!("中继服务未监听任何 HTTP/HTTPS 端口")
}

fn default_name_from_url(raw: &str) -> String {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "自建中继".to_string())
}

/// 生成紧凑且带 2 格白边的终端 UTF-8 半块字符二维码（每行拼合上下两排像素）。
pub fn render_terminal_qr(data: &str) -> Result<String> {
    let code = QrCode::new(data.as_bytes()).context("生成中继分享二维码失败")?;
    let w = code.width();
    let colors = code.to_colors();
    let is_dark = |x: isize, y: isize| -> bool {
        if x < 0 || y < 0 || x >= w as isize || y >= w as isize {
            false
        } else {
            colors[(y as usize) * w + (x as usize)] == Color::Dark
        }
    };

    let mut lines = Vec::new();
    let mut y = -2isize;
    while y <= w as isize + 1 {
        let mut line = String::with_capacity(w + 4);
        for x in -2..=(w as isize + 1) {
            let top = is_dark(x, y);
            let bottom = is_dark(x, y + 1);
            let ch = match (top, bottom) {
                (true, true) => ' ',
                (true, false) => '▄',
                (false, true) => '▀',
                (false, false) => '█',
            };
            line.push(ch);
        }
        lines.push(line);
        y += 2;
    }
    Ok(lines.join("\n"))
}
