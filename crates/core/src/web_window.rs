//! 远程网页窗口（CDP 单标签页低延迟串流）：
//! 被控端内置轻量 HTTP + WebSocket 桥接与自适应截图/CDP 事件转发，自动探测本机 `cdp-share (9333)` 或
//! 浏览器调试端口 `9222`；主控端通过 P2PCLI 加密端口转发并用独立应用窗口打开，零额外脚本或手动转发。
//!
//! 协议数据模型与 URL 校验始终编译（供桌面与移动端共享）；HTTP/WS 服务与 CDP 会话管理仅在启用 `host` 特性时编译。

use serde::{Deserialize, Serialize};
use url::Url;

pub const DEFAULT_GEMINI_URL: &str = "https://gemini.google.com/app";
pub const DEFAULT_CDP_SHARE_PORT: u16 = 9333;
pub const DEFAULT_DIRECT_CDP_PORT: u16 = 9222;

/// 远端浏览器 CDP 与本地网页窗口服务状态快照
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebWindowStatus {
    /// 检测到的 CDP 后端：`"cdp-share"` / `"chrome-cdp"` / `"none"`
    pub cdp_backend: String,
    pub cdp_port: Option<u16>,
    pub cdp_running: bool,
    pub cdp_connected: bool,
    pub can_trigger_cdp_relay: bool,
    pub server_running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_port: Option<u16>,
    pub detail: String,
}

/// 启动远程网页窗口的请求参数
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebWindowStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cdp_port: Option<u16>,
}

/// 远程网页窗口就绪信息
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebWindowReadyInfo {
    /// 被控端 127.0.0.1 监听端口（供主控端建立确定性端口转发）
    pub port: u16,
    pub cdp_backend: String,
    pub cdp_connected: bool,
}

/// 根据设备公钥确定性分配本地转发端口（49100..=54999），保持浏览器 localStorage 偏好稳定
pub fn stable_local_port(endpoint_id: &str) -> u16 {
    let hash = blake3::hash(format!("p2pcli-web-window:{endpoint_id}").as_bytes());
    let b = hash.as_bytes();
    let val = u16::from_be_bytes([b[0], b[1]]);
    49100 + (val % 5900)
}

/// 规范化并校验网页 URL：仅允许 `http://` 與 `https://`，自动补全裸域名（`localhost`/`127.0.0.1`/`[::1]`/IPv4 默认 `http://`，其余域名默认 `https://`），
/// 严格拒绝 `javascript:`、`chrome://`、`file://`、`data:` 及空白/控制字符。
pub fn normalize_web_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let candidate = if lower.starts_with("http://") || lower.starts_with("https://") {
        trimmed.to_string()
    } else if has_explicit_scheme_with_slashes(&lower) {
        return None;
    } else if looks_like_loopback_host(&lower) || looks_like_ipv4_host(&lower) {
        format!("http://{trimmed}")
    } else if looks_like_domain_host(&lower) {
        format!("https://{trimmed}")
    } else {
        return None;
    };

    let parsed = Url::parse(&candidate).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return None;
    }
    Some(parsed.to_string())
}

fn has_explicit_scheme_with_slashes(lower: &str) -> bool {
    let Some(idx) = lower.find("://") else {
        return false;
    };
    let mut chars = lower[..idx].chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn split_authority_and_rest(s: &str) -> (&str, &str) {
    let cut = s.find(['/', '?', '#']).unwrap_or(s.len());
    (&s[..cut], &s[cut..])
}

fn split_host_and_optional_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.is_empty() {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &authority[..end + 2];
        let tail = &rest[end + 1..];
        if tail.is_empty() {
            return Some((host, None));
        }
        let port_str = tail.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok().filter(|&p| p > 0)?;
        return Some((host, Some(port)));
    }
    if let Some((host, port_str)) = authority.rsplit_once(':') {
        if host.is_empty() || port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let port = port_str.parse::<u16>().ok().filter(|&p| p > 0)?;
        Some((host, Some(port)))
    } else {
        Some((authority, None))
    }
}

fn looks_like_loopback_host(lower: &str) -> bool {
    let (auth, _) = split_authority_and_rest(lower);
    matches!(
        split_host_and_optional_port(auth).map(|(h, _)| h),
        Some("localhost" | "127.0.0.1" | "[::1]")
    )
}

fn looks_like_ipv4_host(lower: &str) -> bool {
    let (auth, _) = split_authority_and_rest(lower);
    let Some((host, _)) = split_host_and_optional_port(auth) else {
        return false;
    };
    host.parse::<std::net::Ipv4Addr>().is_ok()
}

fn looks_like_domain_host(lower: &str) -> bool {
    let (auth, _) = split_authority_and_rest(lower);
    let Some((host, _)) = split_host_and_optional_port(auth) else {
        return false;
    };
    let mut parts = host.split('.');
    let mut count = 0usize;
    let mut last = "";
    for label in &mut parts {
        if label.is_empty() || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return false;
        }
        count += 1;
        last = label;
    }
    count >= 2 && last.len() >= 2 && last.bytes().all(|b| b.is_ascii_alphabetic())
}

/// 判断目标标签页 URL 是否允许切换（排除 chrome://、devtools:// 等受保护内部页）
pub fn is_switchable_target_url(raw: &str) -> bool {
    Url::parse(raw.trim())
        .map(|u| matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()))
        .unwrap_or(false)
}

/// 判断目标 URL 是否为 Gemini 官方网页
pub fn is_gemini_url(raw: &str) -> bool {
    Url::parse(raw.trim())
        .map(|u| u.scheme() == "https" && u.host_str() == Some("gemini.google.com"))
        .unwrap_or(false)
}

/// 判断目标 URL 是否为适合「极速对话/阅读模式」的 AI 对话站点
pub fn is_ai_chat_url(raw: &str) -> bool {
    let Ok(u) = Url::parse(raw.trim()) else {
        return false;
    };
    if !matches!(u.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = u.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    let path = u.path().to_ascii_lowercase();
    host == "gemini.google.com"
        || host.ends_with(".gemini.google.com")
        || host == "chatgpt.com"
        || host == "chat.openai.com"
        || host == "claude.ai"
        || host == "grok.com"
        || ((host == "x.com" || host == "twitter.com") && path.contains("/grok"))
}

#[cfg(feature = "host")]
mod host_impl {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::io::{self, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::path::{Path, PathBuf};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};
    use std::task::{Context as TaskContext, Poll};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, anyhow, bail};
    use base64::Engine;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use futures_util::stream::{SplitSink, SplitStream};
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
    use tokio::task::AbortHandle;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
    use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
    use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};
    use tracing::debug;

    const VERSION: &str = "1.1.0";
    const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
    const INDEX_HTML: &str = include_str!("web_window_assets/index.html");
    const APP_JS: &str = include_str!("web_window_assets/app.js");
    const READER_UI_JS: &str = include_str!("web_window_assets/reader_ui.js");
    const READER_PROBE_JS: &str = include_str!("web_window_assets/reader_probe.js");
    const STYLE_CSS: &str = include_str!("web_window_assets/style.css");
    const FAVICON_SVG: &str = include_str!("web_window_assets/favicon.svg");

    type CdpWsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
    type ClientWsStream = WebSocketStream<PrefixedStream<TcpStream>>;

    struct PrefixedStream<S> {
        prefix: Vec<u8>,
        offset: usize,
        inner: S,
    }

    impl<S> PrefixedStream<S> {
        fn new(prefix: Vec<u8>, inner: S) -> Self {
            Self {
                prefix,
                offset: 0,
                inner,
            }
        }
    }

    impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if self.offset < self.prefix.len() {
                let rem = &self.prefix[self.offset..];
                let n = rem.len().min(buf.remaining());
                buf.put_slice(&rem[..n]);
                self.offset += n;
                return Poll::Ready(Ok(()));
            }
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut TaskContext<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.inner).poll_write(cx, buf)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.inner).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    #[derive(Debug, Clone)]
    struct TargetItem {
        id: String,
        title: String,
        url: String,
        is_gemini: bool,
        page_ws_url: Option<String>,
    }

    impl TargetItem {
        fn to_json(&self) -> serde_json::Value {
            serde_json::json!({
                "id": self.id,
                "title": self.title,
                "url": self.url,
                "isGemini": self.is_gemini,
            })
        }
    }

    #[derive(Debug, Clone)]
    struct CdpEndpoint {
        backend: String,
        port: u16,
        token: String,
        running: bool,
        upstream_connected: bool,
        no_focus: bool,
        browser_ws_url: String,
        can_trigger_cdp_relay: bool,
        detail: String,
    }

    impl CdpEndpoint {
        fn target_page_ws_url(&self, target_id: &str, advertised_ws: Option<&str>) -> String {
            if self.backend == "chrome-cdp"
                && let Some(raw) = advertised_ws
                && !raw.is_empty()
            {
                return raw.to_string();
            }
            let encoded_id = url::form_urlencoded::byte_serialize(target_id.as_bytes()).collect::<String>();
            if self.token.is_empty() {
                format!("ws://127.0.0.1:{}/devtools/page/{encoded_id}?name=p2pcli-web-window", self.port)
            } else {
                let tok = url::form_urlencoded::byte_serialize(self.token.as_bytes()).collect::<String>();
                format!(
                    "ws://127.0.0.1:{}/devtools/page/{encoded_id}?token={tok}&name=p2pcli-web-window",
                    self.port
                )
            }
        }
    }

    #[derive(Debug, Clone, Default, Serialize)]
    struct RelayState {
        status: String,
        message: String,
        #[serde(rename = "updatedAt")]
        updated_at: Option<u64>,
    }

    impl RelayState {
        fn idle() -> Self {
            Self {
                status: "idle".into(),
                message: String::new(),
                updated_at: None,
            }
        }
    }

    #[derive(Clone)]
    struct ManagerCore {
        override_cdp_port: Arc<StdMutex<Option<u16>>>,
        pending_initial_url: Arc<StdMutex<Option<String>>>,
        relay_state: Arc<StdMutex<RelayState>>,
        relay_running: Arc<StdMutex<bool>>,
        ctrl_routes: Arc<StdMutex<HashMap<String, mpsc::UnboundedSender<serde_json::Value>>>>,
        /// 自带浏览器的独立配置目录：没有现成 CDP 时，用本机已装的 Chrome/Edge 另开一个实例
        browser_profile_dir: PathBuf,
        browser_launch: Arc<AsyncMutex<()>>,
        daily: Arc<DailyRelay>,
    }

    /// 本机已装的 Chromium 系浏览器候选路径，靠前的优先
    #[cfg(target_os = "macos")]
    fn browser_candidates() -> Vec<PathBuf> {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(h) = dirs::home_dir() {
            roots.push(h.join("Applications"));
        }
        let mut out = Vec::new();
        for name in ["Google Chrome", "Microsoft Edge", "Chromium", "Brave Browser"] {
            for root in &roots {
                out.push(root.join(format!("{name}.app")).join("Contents").join("MacOS").join(name));
            }
        }
        out
    }

    #[cfg(windows)]
    fn browser_candidates() -> Vec<PathBuf> {
        let mut out = Vec::new();
        for rel in [
            r"Google\Chrome\Application\chrome.exe",
            r"Microsoft\Edge\Application\msedge.exe",
            r"Chromium\Application\chrome.exe",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        ] {
            for var in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
                if let Some(base) = std::env::var_os(var) {
                    out.push(PathBuf::from(base).join(rel));
                }
            }
        }
        out
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn browser_candidates() -> Vec<PathBuf> {
        let Some(path) = std::env::var_os("PATH") else {
            return Vec::new();
        };
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        let mut out = Vec::new();
        for name in [
            "google-chrome",
            "google-chrome-stable",
            "microsoft-edge",
            "microsoft-edge-stable",
            "chromium",
            "chromium-browser",
            "brave-browser",
        ] {
            for d in &dirs {
                out.push(d.join(name));
            }
        }
        out
    }

    impl ManagerCore {
        fn new(data_dir: &Path) -> Self {
            Self {
                browser_profile_dir: data_dir.join("web-window-browser"),
                browser_launch: Arc::new(AsyncMutex::new(())),
                daily: Arc::new(DailyRelay::new()),
                override_cdp_port: Arc::new(StdMutex::new(None)),
                pending_initial_url: Arc::new(StdMutex::new(None)),
                relay_state: Arc::new(StdMutex::new(RelayState::idle())),
                relay_running: Arc::new(StdMutex::new(false)),
                ctrl_routes: Arc::new(StdMutex::new(HashMap::new())),
            }
        }

        fn build_http_client() -> Result<reqwest::Client> {
            let _ = rustls::crypto::ring::default_provider().install_default();
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(1800))
                .build()
                .context("创建本地 CDP HTTP 客户端失败")
        }

        fn read_cdp_share_token() -> String {
            if let Ok(tok) = std::env::var("CDP_SHARE_TOKEN")
                && !tok.trim().is_empty()
            {
                return tok.trim().to_string();
            }
            let file_path = std::env::var("CDP_SHARE_TOKEN_FILE")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .or_else(|| dirs::home_dir().map(|h| h.join(".config").join("cdp-share").join("token")));
            file_path
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        }

        fn find_cdp_relay_bin() -> Option<PathBuf> {
            if let Ok(raw) = std::env::var("CDP_RELAY_BIN")
                && !raw.trim().is_empty()
            {
                let p = PathBuf::from(raw.trim());
                return p.is_file().then_some(p);
            }
            let p = dirs::home_dir()?.join(".local").join("bin").join("cdp-relay");
            p.is_file().then_some(p)
        }

        fn find_browser_bin() -> Option<PathBuf> {
            if let Ok(raw) = std::env::var("P2PCLI_BROWSER_BIN")
                && !raw.trim().is_empty()
            {
                let p = PathBuf::from(raw.trim());
                return p.is_file().then_some(p);
            }
            browser_candidates().into_iter().find(|p| p.is_file())
        }

        /// 自带浏览器实例当前的调试端口：启动参数给的是 0，浏览器把实际端口写在配置目录里
        fn managed_browser_port(&self) -> Option<u16> {
            let raw = std::fs::read_to_string(self.browser_profile_dir.join("DevToolsActivePort")).ok()?;
            raw.lines().next()?.trim().parse::<u16>().ok().filter(|&p| p > 0)
        }

        async fn probe_managed_browser(&self, client: &reqwest::Client) -> Option<CdpEndpoint> {
            let port = self.managed_browser_port()?;
            let mut ep = self.probe_direct_cdp(client, port).await?;
            ep.detail = "已就绪（P2PCLI 自动启动的浏览器）".into();
            Some(ep)
        }

        /// 没有现成 CDP 时，用本机已装的 Chrome/Edge 带独立配置目录起一个实例。
        /// 新版 Chrome 不允许在日常配置上开调试端口，所以必须是独立目录，登录状态与日常浏览器分开。
        async fn ensure_managed_browser(&self) -> std::result::Result<CdpEndpoint, String> {
            let _guard = self.browser_launch.lock().await;
            let client = Self::build_http_client().map_err(|e| format!("{e:#}"))?;
            if let Some(ep) = self.probe_managed_browser(&client).await {
                return Ok(ep);
            }
            let Some(bin) = Self::find_browser_bin() else {
                return Err("对方电脑上没找到 Chrome、Edge 这类浏览器，装一个就能用，不用再做别的设置".into());
            };
            if let Err(e) = std::fs::create_dir_all(&self.browser_profile_dir) {
                return Err(format!("创建浏览器配置目录失败：{e}"));
            }
            let mut cmd = tokio::process::Command::new(&bin);
            cmd.arg("--remote-debugging-port=0")
                .arg(format!("--user-data-dir={}", self.browser_profile_dir.display()))
                .arg("--no-first-run")
                .arg("--no-default-browser-check")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(not(any(target_os = "macos", windows)))]
            if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
                cmd.arg("--headless=new");
            }
            cmd.arg("about:blank");
            let mut child = cmd.spawn().map_err(|e| format!("启动浏览器失败（{}）：{e}", bin.display()))?;
            // 浏览器留着给后面复用，这里只负责回收退出状态
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            let deadline = Instant::now() + Duration::from_secs(12);
            while Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if let Some(ep) = self.probe_managed_browser(&client).await {
                    debug!("已自动启动浏览器用于远程网页窗口：{}", bin.display());
                    return Ok(ep);
                }
            }
            Err(format!("已启动浏览器（{}），但调试端口一直没就绪", bin.display()))
        }

        /// 对方日常 Chrome 开了「允许远程调试」时的端点：已授权就绪，或者等对方点「允许」
        async fn daily_endpoint(&self) -> Option<CdpEndpoint> {
            if self.daily.disabled.load(Ordering::SeqCst) {
                return None;
            }
            let connected = self.daily.current().is_some();
            if !connected {
                self.daily.available().await?;
            }
            let port = if connected { (*self.daily.server_port.lock().await).unwrap_or(0) } else { 0 };
            let ready = connected && port > 0;
            Some(CdpEndpoint {
                backend: DAILY_BACKEND.into(),
                port,
                token: self.daily.token.clone(),
                running: true,
                upstream_connected: ready,
                no_focus: false,
                browser_ws_url: if ready { format!("ws://127.0.0.1:{port}/devtools/browser") } else { String::new() },
                can_trigger_cdp_relay: true,
                detail: if ready {
                    "已就绪（对方的日常浏览器）".into()
                } else {
                    "对方 Chrome 已打开「允许远程调试」，请在对方电脑的 Chrome 上点一下「允许」".into()
                },
            })
        }

        /// 先探测现成的 CDP；什么都没有、也没指定端口时，自动起一个浏览器
        async fn detect_or_launch_cdp_endpoint(&self) -> CdpEndpoint {
            let mut ep = self.detect_cdp_endpoint(None).await;
            if ep.backend == DAILY_BACKEND && !ep.upstream_connected {
                self.daily.kick_connect(self.relay_state.clone());
                return ep;
            }
            if ep.running || self.override_cdp_port.lock().unwrap().is_some() {
                return ep;
            }
            match self.ensure_managed_browser().await {
                Ok(launched) => launched,
                Err(msg) => {
                    ep.detail = msg;
                    ep
                }
            }
        }

        async fn probe_cdp_share(&self, client: &reqwest::Client, port: u16, token: &str) -> Option<CdpEndpoint> {
            let url = format!("http://127.0.0.1:{port}/cdp-share/status");
            let mut req = client.get(&url);
            if !token.is_empty() {
                req = req.bearer_auth(token);
            }
            let resp = req.send().await.ok()?;
            let status = resp.status();
            let bytes = resp.bytes().await.ok()?;
            if status == reqwest::StatusCode::UNAUTHORIZED {
                return Some(CdpEndpoint {
                    backend: "cdp-share".into(),
                    port,
                    token: token.to_string(),
                    running: true,
                    upstream_connected: false,
                    no_focus: false,
                    browser_ws_url: String::new(),
                    can_trigger_cdp_relay: Self::find_cdp_relay_bin().is_some(),
                    detail: "cdp-share Token 校验未通过，请检查 ~/.config/cdp-share/token".into(),
                });
            }
            if !status.is_success() {
                return None;
            }
            let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
            let running = v.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
            let upstream = v
                .get("upstream")
                .and_then(|u| u.get("connected"))
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            let no_focus = v.get("noFocus").and_then(|x| x.as_bool()).unwrap_or(false);
            if upstream {
                let mut rs = self.relay_state.lock().unwrap();
                if rs.status != "idle" {
                    rs.status = "connected".into();
                    rs.message = "已连接至远端日常浏览器".into();
                    rs.updated_at = Some(crate::store::now_secs());
                }
            }
            let browser_ws_url = if token.is_empty() {
                format!("ws://127.0.0.1:{port}/devtools/browser/cdp-share?name=p2pcli-web-window")
            } else {
                let tok = url::form_urlencoded::byte_serialize(token.as_bytes()).collect::<String>();
                format!("ws://127.0.0.1:{port}/devtools/browser/cdp-share?token={tok}&name=p2pcli-web-window")
            };
            Some(CdpEndpoint {
                backend: "cdp-share".into(),
                port,
                token: token.to_string(),
                running,
                upstream_connected: upstream,
                no_focus,
                browser_ws_url,
                can_trigger_cdp_relay: Self::find_cdp_relay_bin().is_some(),
                detail: if upstream {
                    "已就绪（cdp-share）".into()
                } else {
                    "cdp-share 中继已启动，等待远端浏览器授权连接".into()
                },
            })
        }

        async fn probe_direct_cdp(&self, client: &reqwest::Client, port: u16) -> Option<CdpEndpoint> {
            let url = format!("http://127.0.0.1:{port}/json/version");
            let resp = client.get(&url).send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let bytes = resp.bytes().await.ok()?;
            let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
            let ws_url = v
                .get("webSocketDebuggerUrl")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| s.starts_with("ws://"))?
                .to_string();
            Some(CdpEndpoint {
                backend: "chrome-cdp".into(),
                port,
                token: String::new(),
                running: true,
                upstream_connected: true,
                no_focus: false,
                browser_ws_url: ws_url,
                can_trigger_cdp_relay: false,
                detail: format!("已就绪（浏览器 CDP :{port}）"),
            })
        }

        async fn detect_cdp_endpoint(&self, override_port: Option<u16>) -> CdpEndpoint {
            let port_pref = override_port.or_else(|| *self.override_cdp_port.lock().unwrap());
            let browser_avail = Self::find_browser_bin().is_some();
            let relay_avail = Self::find_cdp_relay_bin().is_some() || browser_avail;
            let token = Self::read_cdp_share_token();
            let Ok(client) = Self::build_http_client() else {
                return CdpEndpoint {
                    backend: "none".into(),
                    port: 0,
                    token: String::new(),
                    running: false,
                    upstream_connected: false,
                    no_focus: false,
                    browser_ws_url: String::new(),
                    can_trigger_cdp_relay: relay_avail,
                    detail: "初始化本地 HTTP 探测客户端失败".into(),
                };
            };

            if let Some(port) = port_pref {
                if let Some(ep) = self.probe_cdp_share(&client, port, &token).await {
                    return ep;
                }
                if let Some(ep) = self.probe_direct_cdp(&client, port).await {
                    return ep;
                }
                return CdpEndpoint {
                    backend: "none".into(),
                    port,
                    token: String::new(),
                    running: false,
                    upstream_connected: false,
                    no_focus: false,
                    browser_ws_url: String::new(),
                    can_trigger_cdp_relay: relay_avail,
                    detail: format!("127.0.0.1:{port} 上未检测到 cdp-share 或浏览器调试端口"),
                };
            }

            let share_port = std::env::var("CDP_SHARE_PORT")
                .ok()
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|&p| p > 0)
                .unwrap_or(DEFAULT_CDP_SHARE_PORT);

            let share_ep = self.probe_cdp_share(&client, share_port, &token).await;
            if let Some(ep) = &share_ep
                && ep.running
                && ep.upstream_connected
            {
                return ep.clone();
            }

            if let Some(direct) = self.probe_direct_cdp(&client, DEFAULT_DIRECT_CDP_PORT).await {
                return direct;
            }

            if let Some(daily) = self.daily_endpoint().await {
                return daily;
            }

            if let Some(managed) = self.probe_managed_browser(&client).await {
                return managed;
            }

            if let Some(ep) = share_ep {
                return ep;
            }

            CdpEndpoint {
                backend: "none".into(),
                port: 0,
                token: String::new(),
                running: false,
                upstream_connected: false,
                no_focus: false,
                browser_ws_url: String::new(),
                can_trigger_cdp_relay: relay_avail,
                detail: if browser_avail {
                    "浏览器还没启动，打开网页时会自动启动对方电脑上的 Chrome / Edge".into()
                } else if relay_avail {
                    "未检测到 cdp-share（9333）或浏览器调试端口（9222），可点击唤醒中继".into()
                } else {
                    "未检测到浏览器 CDP（9333 cdp-share 或 9222 Chrome/Edge --remote-debugging-port=9222）".into()
                },
            }
        }

        async fn list_targets(&self, ep: &CdpEndpoint) -> Result<Vec<TargetItem>> {
            if ep.backend == DAILY_BACKEND {
                return Ok(Self::targets_from_json(self.daily.list_targets_json().await?));
            }
            let client = Self::build_http_client()?;
            let url = format!("http://127.0.0.1:{}/json/list", ep.port);
            let mut req = client.get(&url);
            if !ep.token.is_empty() {
                req = req.bearer_auth(&ep.token);
            }
            let resp = req.send().await.context("请求浏览器标签列表失败")?;
            if !resp.status().is_success() {
                bail!("获取标签列表返回 HTTP {}", resp.status());
            }
            let bytes = resp.bytes().await?;
            let list: Vec<serde_json::Value> = serde_json::from_slice(&bytes).context("解析标签列表 JSON 失败")?;
            Ok(Self::targets_from_json(list))
        }

        fn targets_from_json(list: Vec<serde_json::Value>) -> Vec<TargetItem> {
            let mut items: Vec<TargetItem> = list
                .into_iter()
                .filter_map(|t| {
                    let ty = t.get("type").and_then(|x| x.as_str())?;
                    if ty != "page" {
                        return None;
                    }
                    let id = t.get("id").and_then(|x| x.as_str())?.to_string();
                    let url_str = t.get("url").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    if !is_switchable_target_url(&url_str) {
                        return None;
                    }
                    let title = t
                        .get("title")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("未命名分页")
                        .to_string();
                    let page_ws_url = t
                        .get("webSocketDebuggerUrl")
                        .and_then(|x| x.as_str())
                        .map(ToString::to_string);
                    let is_gemini = is_gemini_url(&url_str);
                    Some(TargetItem {
                        id,
                        title,
                        url: url_str,
                        is_gemini,
                        page_ws_url,
                    })
                })
                .collect();
            items.sort_by_key(|a| std::cmp::Reverse(a.is_gemini));
            items
        }

        async fn browser_rpc(&self, ep: &CdpEndpoint, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
            if ep.browser_ws_url.is_empty() {
                bail!("浏览器调试 WebSocket 地址为空");
            }
            let ws = connect_local_ws(&ep.browser_ws_url, &ep.token).await?;
            let (mut sink, mut stream) = ws.split();
            let req = serde_json::json!({
                "id": 1,
                "method": method,
                "params": params,
            })
            .to_string();
            sink.send(Message::Text(req.into()))
                .await
                .with_context(|| format!("发送 Browser RPC {method} 失败"))?;

            let res = tokio::time::timeout(Duration::from_secs(6), async {
                while let Some(item) = stream.next().await {
                    let Ok(msg) = item else {
                        break;
                    };
                    if let Message::Text(text) = msg
                        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
                        && v.get("id").and_then(|x| x.as_u64()) == Some(1)
                    {
                        if let Some(err) = v.get("error") {
                            let msg = err
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or(method);
                            bail!("{msg}");
                        }
                        return Ok(v.get("result").cloned().unwrap_or_else(|| serde_json::json!({})));
                    }
                }
                bail!("Browser RPC {method} 连接提前关闭");
            })
            .await
            .with_context(|| format!("Browser RPC 超时: {method}"))??;

            let _ = sink.close().await;
            Ok(res)
        }

        async fn open_url_target(&self, ep: &CdpEndpoint, raw_url: &str, new_window: bool) -> Result<(TargetItem, Vec<TargetItem>)> {
            let normalized = normalize_web_url(raw_url)
                .ok_or_else(|| anyhow!("仅允许打开 http:// 或 https:// 网页"))?;
            let res = self
                .browser_rpc(
                    ep,
                    "Target.createTarget",
                    serde_json::json!({
                        "url": normalized,
                        "newWindow": new_window,
                    }),
                )
                .await?;
            let target_id = res
                .get("targetId")
                .and_then(|x| x.as_str())
                .ok_or_else(|| anyhow!("打开网页分页失败：未取得 targetId"))?
                .to_string();
            let targets = self.list_targets(ep).await.unwrap_or_default();
            let found = targets
                .iter()
                .find(|t| t.id == target_id)
                .cloned()
                .unwrap_or_else(|| TargetItem {
                    id: target_id,
                    title: normalized.clone(),
                    url: normalized.clone(),
                    is_gemini: is_gemini_url(&normalized),
                    page_ws_url: None,
                });
            Ok((found, targets))
        }

        async fn close_target(&self, ep: &CdpEndpoint, target_id: &str) -> Result<bool> {
            let res = self
                .browser_rpc(ep, "Target.closeTarget", serde_json::json!({ "targetId": target_id }))
                .await?;
            Ok(res.get("success").and_then(|x| x.as_bool()).unwrap_or(false))
        }

        async fn set_window_bounds_for_target(
            &self,
            ep: &CdpEndpoint,
            target_id: &str,
            width: u16,
            height: u16,
            only_if_minimized: bool,
            ensure_min_size: bool,
        ) -> bool {
            let Ok(info) = self
                .browser_rpc(ep, "Browser.getWindowForTarget", serde_json::json!({ "targetId": target_id }))
                .await
            else {
                return false;
            };
            let Some(window_id) = info.get("windowId").and_then(|x| x.as_i64()) else {
                return false;
            };
            let cur = info.get("bounds");
            let state = cur
                .and_then(|b| b.get("windowState"))
                .and_then(|s| s.as_str())
                .unwrap_or("normal");

            if only_if_minimized && !ensure_min_size {
                if state != "minimized" {
                    return true;
                }
                return self
                    .browser_rpc(
                        ep,
                        "Browser.setWindowBounds",
                        serde_json::json!({ "windowId": window_id, "bounds": { "windowState": "normal" } }),
                    )
                    .await
                    .is_ok();
            }

            if ensure_min_size {
                let need_w = i64::from(width).clamp(320, 1920);
                let need_h = (i64::from(height) + 90).clamp(240, 1050);
                let cur_w = cur.and_then(|b| b.get("width")).and_then(|x| x.as_i64()).unwrap_or(0);
                let cur_h = cur.and_then(|b| b.get("height")).and_then(|x| x.as_i64()).unwrap_or(0);
                if state != "minimized" && cur_w >= need_w && cur_h >= need_h {
                    return true;
                }
                let bounds = if need_w >= 1700 {
                    serde_json::json!({ "windowState": "maximized" })
                } else {
                    serde_json::json!({
                        "width": cur_w.max(need_w),
                        "height": cur_h.max(need_h),
                        "windowState": "normal",
                    })
                };
                return self
                    .browser_rpc(
                        ep,
                        "Browser.setWindowBounds",
                        serde_json::json!({ "windowId": window_id, "bounds": bounds }),
                    )
                    .await
                    .is_ok();
            }

            let bounds = serde_json::json!({
                "width": i64::from(width).max(320),
                "height": i64::from(height).max(240),
                "windowState": "normal",
            });
            self.browser_rpc(
                ep,
                "Browser.setWindowBounds",
                serde_json::json!({ "windowId": window_id, "bounds": bounds }),
            )
            .await
            .is_ok()
        }

        async fn ensure_target(
            &self,
            ep: &CdpEndpoint,
            force_new: bool,
            preferred_target_id: Option<&str>,
            initial_url: Option<&str>,
        ) -> Result<(TargetItem, Vec<TargetItem>)> {
            let targets = self.list_targets(ep).await?;

            if let Some(req_url) = initial_url.and_then(normalize_web_url) {
                let want_origin = Url::parse(&req_url).ok().map(|u| (u.scheme().to_string(), u.host_str().unwrap_or("").to_string(), u.port_or_known_default()));
                if is_gemini_url(&req_url)
                    && let Some(best) = pick_best_gemini_target(&targets)
                {
                    return Ok((best, targets));
                }
                if let Some(hit) = targets.iter().find(|t| {
                    Url::parse(&t.url).ok().map(|u| (u.scheme().to_string(), u.host_str().unwrap_or("").to_string(), u.port_or_known_default())) == want_origin
                }) {
                    return Ok((hit.clone(), targets));
                }
                return self.open_url_target(ep, &req_url, true).await;
            }

            if !force_new && let Some(pref_id) = preferred_target_id
                && let Some(hit) = targets.iter().find(|t| t.id == pref_id)
            {
                return Ok((hit.clone(), targets));
            }

            if !force_new {
                if let Some(best) = pick_best_gemini_target(&targets) {
                    return Ok((best, targets));
                }
                if let Some(first) = targets.first() {
                    return Ok((first.clone(), targets));
                }
            }

            self.open_url_target(ep, DEFAULT_GEMINI_URL, true).await
        }

        async fn trigger_relay_start(&self) -> serde_json::Value {
            {
                let mut running = self.relay_running.lock().unwrap();
                if *running {
                    let st = self.relay_state.lock().unwrap().clone();
                    return serde_json::json!({
                        "started": false,
                        "pending": true,
                        "status": st.status,
                        "message": st.message,
                        "updatedAt": st.updated_at,
                    });
                }
                *running = true;
            }

            let ep = self.detect_cdp_endpoint(None).await;
            if ep.running && ep.upstream_connected {
                *self.relay_running.lock().unwrap() = false;
                let mut rs = self.relay_state.lock().unwrap();
                rs.status = "connected".into();
                rs.message = "远端 CDP 中继已在运行并连线浏览器".into();
                rs.updated_at = Some(crate::store::now_secs());
                return serde_json::json!({
                    "started": true,
                    "status": rs.status,
                    "message": rs.message,
                    "updatedAt": rs.updated_at,
                });
            }

            if ep.backend == DAILY_BACKEND {
                *self.relay_running.lock().unwrap() = false;
                self.daily.kick_connect(self.relay_state.clone());
                let rs = self.relay_state.lock().unwrap().clone();
                return serde_json::json!({
                    "started": false,
                    "pending": true,
                    "status": rs.status,
                    "message": rs.message,
                    "updatedAt": rs.updated_at,
                });
            }

            let Some(bin) = Self::find_cdp_relay_bin() else {
                let launched = self.ensure_managed_browser().await;
                *self.relay_running.lock().unwrap() = false;
                let mut rs = self.relay_state.lock().unwrap();
                let started = launched.is_ok();
                match launched {
                    Ok(_) => {
                        rs.status = "connected".into();
                        rs.message = "已自动启动对方电脑上的浏览器".into();
                    }
                    Err(msg) => {
                        rs.status = "error".into();
                        rs.message = msg;
                    }
                }
                rs.updated_at = Some(crate::store::now_secs());
                return serde_json::json!({
                    "started": started,
                    "status": rs.status,
                    "message": rs.message,
                    "updatedAt": rs.updated_at,
                });
            };

            {
                let mut rs = self.relay_state.lock().unwrap();
                rs.status = "starting".into();
                rs.message = "正在唤起 CDP 中继，若浏览器弹出授权提示请点击「允许」…".into();
                rs.updated_at = Some(crate::store::now_secs());
            }

            let core = self.clone();
            let handle = tokio::spawn(async move {
                let out = tokio::process::Command::new(&bin)
                    .arg("start")
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .output()
                    .await;
                *core.relay_running.lock().unwrap() = false;
                let mut rs = core.relay_state.lock().unwrap();
                rs.updated_at = Some(crate::store::now_secs());
                match out {
                    Ok(o) if o.status.success() => {
                        let txt = String::from_utf8_lossy(&o.stdout);
                        let last = txt.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("CDP 中继已就绪");
                        rs.status = "connected".into();
                        rs.message = last.trim().to_string();
                        serde_json::json!({ "started": true, "status": rs.status, "message": rs.message, "updatedAt": rs.updated_at })
                    }
                    Ok(o) => {
                        let err_txt = String::from_utf8_lossy(&o.stderr);
                        let out_txt = String::from_utf8_lossy(&o.stdout);
                        let last = err_txt
                            .lines()
                            .chain(out_txt.lines())
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("cdp-relay start 失败");
                        rs.status = "error".into();
                        rs.message = last.trim().to_string();
                        serde_json::json!({ "started": false, "status": rs.status, "message": rs.message, "updatedAt": rs.updated_at })
                    }
                    Err(e) => {
                        rs.status = "error".into();
                        rs.message = format!("执行 cdp-relay 失败：{e}");
                        serde_json::json!({ "started": false, "status": rs.status, "message": rs.message, "updatedAt": rs.updated_at })
                    }
                }
            });

            match tokio::time::timeout(Duration::from_millis(350), handle).await {
                Ok(Ok(val)) => val,
                _ => {
                    let rs = self.relay_state.lock().unwrap().clone();
                    serde_json::json!({
                        "started": false,
                        "pending": true,
                        "status": rs.status,
                        "message": rs.message,
                        "updatedAt": rs.updated_at,
                    })
                }
            }
        }
    }

    // ---- 日常浏览器：走 Chrome 官方的「允许远程调试」开关（chrome://inspect/#remote-debugging）----
    //
    // 这种方式下浏览器只给一条浏览器级 WebSocket，没有 /json/list，也没有按标签页的地址，
    // 而且每连一次对方都要点一次「允许」。所以这里只连一次，在本机回环上起一个带口令的小中继，
    // 把这一条连接按会话分给现有的按标签页连接的代码用。

    const DAILY_BACKEND: &str = "chrome-daily";

    enum MuxPending {
        Internal(oneshot::Sender<serde_json::Value>),
        Client {
            tx: mpsc::UnboundedSender<String>,
            orig_id: serde_json::Value,
        },
        Ignore,
    }

    #[derive(Default)]
    struct MuxShared {
        next_id: u64,
        pending: HashMap<u64, MuxPending>,
        sessions: HashMap<String, mpsc::UnboundedSender<String>>,
    }

    #[derive(Clone)]
    struct DailyUpstream {
        tx: mpsc::UnboundedSender<String>,
        shared: Arc<StdMutex<MuxShared>>,
        alive: Arc<std::sync::atomic::AtomicBool>,
        abort: AbortHandle,
    }

    impl DailyUpstream {
        fn forward(&self, mut v: serde_json::Value, session: Option<&str>, pending: MuxPending) -> bool {
            let id = {
                let mut sh = self.shared.lock().unwrap();
                sh.next_id += 1;
                let id = sh.next_id;
                sh.pending.insert(id, pending);
                id
            };
            let Some(obj) = v.as_object_mut() else {
                self.shared.lock().unwrap().pending.remove(&id);
                return true;
            };
            obj.insert("id".into(), id.into());
            if let Some(sid) = session {
                obj.insert("sessionId".into(), sid.into());
            }
            self.tx.send(v.to_string()).is_ok()
        }

        async fn call(&self, method: &str, params: serde_json::Value, session: Option<&str>) -> Result<serde_json::Value> {
            let (tx, rx) = oneshot::channel();
            if !self.forward(serde_json::json!({ "method": method, "params": params }), session, MuxPending::Internal(tx)) {
                bail!("与日常浏览器的连接已断开");
            }
            let v = tokio::time::timeout(Duration::from_secs(8), rx)
                .await
                .with_context(|| format!("日常浏览器调用超时: {method}"))?
                .map_err(|_| anyhow!("与日常浏览器的连接已断开"))?;
            if let Some(err) = v.get("error") {
                bail!("{}", err.get("message").and_then(|m| m.as_str()).unwrap_or(method));
            }
            Ok(v.get("result").cloned().unwrap_or_else(|| serde_json::json!({})))
        }
    }

    /// 上游连接的收发泵：按 id 把应答送回发起方，按 sessionId 把事件送给对应的标签页连接
    async fn run_daily_upstream(
        ws: CdpWsStream,
        mut rx: mpsc::UnboundedReceiver<String>,
        shared: Arc<StdMutex<MuxShared>>,
        alive: Arc<std::sync::atomic::AtomicBool>,
    ) {
        let (mut sink, mut stream) = ws.split();
        loop {
            tokio::select! {
                out = rx.recv() => {
                    let Some(text) = out else { break };
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                inc = stream.next() => {
                    let text = match inc {
                        Some(Ok(Message::Text(t))) => t,
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        Some(Ok(_)) => continue,
                    };
                    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                    if let Some(id) = v.get("id").and_then(|x| x.as_u64()) {
                        let pending = shared.lock().unwrap().pending.remove(&id);
                        match pending {
                            Some(MuxPending::Internal(tx)) => {
                                let _ = tx.send(v);
                            }
                            Some(MuxPending::Client { tx, orig_id }) => {
                                if let Some(obj) = v.as_object_mut() {
                                    obj.insert("id".into(), orig_id);
                                    obj.remove("sessionId");
                                }
                                let _ = tx.send(v.to_string());
                            }
                            Some(MuxPending::Ignore) | None => {}
                        }
                        continue;
                    }
                    let sid = v.get("sessionId").and_then(|x| x.as_str()).map(ToString::to_string);
                    if let Some(sid) = sid {
                        let tx = shared.lock().unwrap().sessions.get(&sid).cloned();
                        if let Some(tx) = tx {
                            if let Some(obj) = v.as_object_mut() {
                                obj.remove("sessionId");
                            }
                            let _ = tx.send(v.to_string());
                        }
                    } else if v.get("method").and_then(|x| x.as_str()) == Some("Target.detachedFromTarget")
                        && let Some(gone) = v.get("params").and_then(|p| p.get("sessionId")).and_then(|x| x.as_str())
                        && let Some(tx) = shared.lock().unwrap().sessions.remove(gone)
                    {
                        // 空串是给标签页连接的收尾信号
                        let _ = tx.send(String::new());
                    }
                }
            }
        }
        alive.store(false, Ordering::SeqCst);
        let mut sh = shared.lock().unwrap();
        for (_, p) in sh.pending.drain() {
            if let MuxPending::Client { tx, .. } = p {
                let _ = tx.send(String::new());
            }
        }
        for (_, tx) in sh.sessions.drain() {
            let _ = tx.send(String::new());
        }
    }

    struct DailyRelay {
        token: String,
        server_port: AsyncMutex<Option<u16>>,
        upstream: StdMutex<Option<DailyUpstream>>,
        connecting: std::sync::atomic::AtomicBool,
        /// 用户这一次选了「改用独立浏览器」
        disabled: std::sync::atomic::AtomicBool,
    }

    impl DailyRelay {
        fn new() -> Self {
            Self {
                token: hex::encode(rand::random::<[u8; 16]>()),
                server_port: AsyncMutex::new(None),
                upstream: StdMutex::new(None),
                connecting: std::sync::atomic::AtomicBool::new(false),
                disabled: std::sync::atomic::AtomicBool::new(false),
            }
        }

        /// 日常浏览器默认数据目录，开了开关的浏览器会在里面写 DevToolsActivePort
        fn user_data_dirs() -> Vec<PathBuf> {
            let mut out = Vec::new();
            #[cfg(target_os = "macos")]
            if let Some(h) = dirs::home_dir() {
                let base = h.join("Library").join("Application Support");
                out.push(base.join("Google").join("Chrome"));
                out.push(base.join("Microsoft Edge"));
            }
            #[cfg(windows)]
            if let Some(base) = std::env::var_os("LocalAppData").map(PathBuf::from) {
                out.push(base.join("Google").join("Chrome").join("User Data"));
                out.push(base.join("Microsoft").join("Edge").join("User Data"));
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            if let Some(h) = dirs::home_dir() {
                out.push(h.join(".config").join("google-chrome"));
                out.push(h.join(".config").join("microsoft-edge"));
            }
            out
        }

        /// 读端口文件：第一行端口，第二行浏览器级 WebSocket 的路径
        fn read_port_file() -> Option<(u16, String)> {
            Self::user_data_dirs().into_iter().find_map(|dir| {
                let raw = std::fs::read_to_string(dir.join("DevToolsActivePort")).ok()?;
                let mut lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
                let port = lines.next()?.parse::<u16>().ok().filter(|&p| p > 0)?;
                let path = lines.next()?.to_string();
                path.starts_with('/').then_some((port, path))
            })
        }

        /// 开关开着且浏览器在跑。只试 TCP，不做 WebSocket 握手，免得对方弹授权框
        async fn available(&self) -> Option<(u16, String)> {
            let (port, path) = Self::read_port_file()?;
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            tokio::time::timeout(Duration::from_millis(400), TcpStream::connect(addr))
                .await
                .ok()?
                .ok()?;
            Some((port, path))
        }

        fn current(&self) -> Option<DailyUpstream> {
            let mut guard = self.upstream.lock().unwrap();
            if guard.as_ref().is_some_and(|u| !u.alive.load(Ordering::SeqCst)) {
                *guard = None;
            }
            guard.clone()
        }

        fn disconnect(&self) {
            if let Some(up) = self.upstream.lock().unwrap().take() {
                up.abort.abort();
                up.alive.store(false, Ordering::SeqCst);
                let mut sh = up.shared.lock().unwrap();
                sh.pending.clear();
                for (_, tx) in sh.sessions.drain() {
                    let _ = tx.send(String::new());
                }
            }
        }

        async fn ensure_server(self: &Arc<Self>) -> Result<u16> {
            let mut guard = self.server_port.lock().await;
            if let Some(p) = *guard {
                return Ok(p);
            }
            let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                .await
                .context("绑定日常浏览器中继端口失败")?;
            let port = listener.local_addr()?.port();
            let relay = self.clone();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(serve_daily_client(relay.clone(), stream));
                }
            });
            *guard = Some(port);
            Ok(port)
        }

        /// 后台发起一次连接。对方 Chrome 会弹「允许」，握手一直等到对方点了为止
        fn kick_connect(self: &Arc<Self>, relay_state: Arc<StdMutex<RelayState>>) {
            if self.current().is_some() || self.connecting.swap(true, Ordering::SeqCst) {
                return;
            }
            let set_state = move |status: &str, message: String| {
                let mut rs = relay_state.lock().unwrap();
                rs.status = status.into();
                rs.message = message;
                rs.updated_at = Some(crate::store::now_secs());
            };
            set_state("starting", "请在对方电脑的 Chrome 上点一下「允许」…".into());
            let relay = self.clone();
            tokio::spawn(async move {
                let res: Result<()> = async {
                    let (port, path) = relay.available().await.ok_or_else(|| anyhow!("对方 Chrome 没在运行，或没打开「允许远程调试」"))?;
                    relay.ensure_server().await?;
                    let url = format!("ws://127.0.0.1:{port}{path}");
                    let ws = connect_local_ws_within(&url, "", Duration::from_secs(120)).await?;
                    let (tx, rx) = mpsc::unbounded_channel();
                    let shared = Arc::new(StdMutex::new(MuxShared::default()));
                    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
                    let pump = tokio::spawn(run_daily_upstream(ws, rx, shared.clone(), alive.clone()));
                    *relay.upstream.lock().unwrap() = Some(DailyUpstream {
                        tx,
                        shared,
                        alive,
                        abort: pump.abort_handle(),
                    });
                    Ok(())
                }
                .await;
                relay.connecting.store(false, Ordering::SeqCst);
                match res {
                    Ok(()) => set_state("connected", "已连接对方的日常浏览器".into()),
                    Err(e) => set_state("error", format!("没连上对方的日常浏览器（对方没点「允许」或已超时）：{e:#}")),
                }
            });
        }

        async fn list_targets_json(&self) -> Result<Vec<serde_json::Value>> {
            let up = self.current().ok_or_else(|| anyhow!("与日常浏览器的连接已断开"))?;
            let res = up.call("Target.getTargets", serde_json::json!({}), None).await?;
            let infos = res.get("targetInfos").and_then(|x| x.as_array()).cloned().unwrap_or_default();
            Ok(infos
                .into_iter()
                .map(|t| {
                    serde_json::json!({
                        "id": t.get("targetId").cloned().unwrap_or_default(),
                        "type": t.get("type").cloned().unwrap_or_default(),
                        "title": t.get("title").cloned().unwrap_or_default(),
                        "url": t.get("url").cloned().unwrap_or_default(),
                    })
                })
                .collect())
        }
    }

    /// 中继上的一条本机连接：/devtools/page/<id> 绑到一个标签页会话，其余当浏览器级连接
    async fn serve_daily_client(relay: Arc<DailyRelay>, stream: TcpStream) {
        let mut path = String::new();
        let want = format!("Bearer {}", relay.token);
        let cb = |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
            // 只认带口令的连接；带 Origin 的是网页发起的，一律不接
            let authed = req.headers().get("authorization").and_then(|v| v.to_str().ok()) == Some(want.as_str());
            if !authed || req.headers().contains_key("origin") {
                return Err(reject_ws(StatusCode::UNAUTHORIZED, "unauthorized"));
            }
            path = req.uri().path().to_string();
            Ok(resp)
        };
        let Ok(Ok(ws)) = tokio::time::timeout(Duration::from_secs(5), tokio_tungstenite::accept_hdr_async(stream, cb)).await else {
            return;
        };
        let (mut sink, mut incoming) = ws.split();
        let Some(up) = relay.current() else {
            let _ = sink.close().await;
            return;
        };
        let (ctx, mut crx) = mpsc::unbounded_channel::<String>();
        let mut session: Option<String> = None;
        if let Some(raw_id) = path.strip_prefix("/devtools/page/") {
            let target_id = url::form_urlencoded::parse(format!("x={raw_id}").as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            let attached = up
                .call("Target.attachToTarget", serde_json::json!({ "targetId": target_id, "flatten": true }), None)
                .await
                .ok()
                .and_then(|v| v.get("sessionId").and_then(|x| x.as_str()).map(ToString::to_string));
            let Some(sid) = attached else {
                let _ = sink.close().await;
                return;
            };
            up.shared.lock().unwrap().sessions.insert(sid.clone(), ctx.clone());
            session = Some(sid);
        }
        loop {
            tokio::select! {
                out = crx.recv() => {
                    match out {
                        Some(text) if !text.is_empty() => {
                            if sink.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
                inc = incoming.next() => {
                    match inc {
                        Some(Ok(Message::Text(text))) => {
                            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                            let orig_id = v.get("id").cloned().unwrap_or(serde_json::Value::Null);
                            if !up.forward(v, session.as_deref(), MuxPending::Client { tx: ctx.clone(), orig_id }) {
                                break;
                            }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        Some(Ok(_)) => {}
                    }
                }
            }
        }
        if let Some(sid) = session {
            up.shared.lock().unwrap().sessions.remove(&sid);
            let _ = up.forward(
                serde_json::json!({ "method": "Target.detachFromTarget", "params": { "sessionId": sid } }),
                None,
                MuxPending::Ignore,
            );
        }
        let _ = sink.close().await;
    }

    fn pick_best_gemini_target(targets: &[TargetItem]) -> Option<TargetItem> {
        let geminis: Vec<&TargetItem> = targets.iter().filter(|t| t.is_gemini).collect();
        if geminis.is_empty() {
            return None;
        }
        geminis
            .iter()
            .find(|t| {
                Url::parse(&t.url)
                    .map(|u| {
                        let p = u.path();
                        p == "/app" || p.starts_with("/app/")
                    })
                    .unwrap_or(false)
            })
            .copied()
            .cloned()
            .or_else(|| Some(geminis[0].clone()))
    }

    async fn connect_local_ws(ws_url: &str, token: &str) -> Result<CdpWsStream> {
        connect_local_ws_within(ws_url, token, Duration::from_secs(5)).await
    }

    async fn connect_local_ws_within(ws_url: &str, token: &str, handshake: Duration) -> Result<CdpWsStream> {
        let parsed = Url::parse(ws_url).context("无效的本地 WebSocket 地址")?;
        if parsed.scheme() != "ws" {
            bail!("仅支持本地明文 ws:// 连接");
        }
        let host = parsed.host_str().unwrap_or("");
        let ip: IpAddr = match host {
            "127.0.0.1" | "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
            "[::1]" | "::1" => "::1".parse()?,
            other => {
                let parsed_ip = other.parse::<IpAddr>().map_err(|_| anyhow!("仅允许连接本机 loopback CDP 地址"))?;
                if !parsed_ip.is_loopback() {
                    bail!("仅允许连接本机 loopback CDP 地址");
                }
                parsed_ip
            }
        };
        let port = parsed.port().unwrap_or(80);
        let tcp = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(SocketAddr::new(ip, port)))
            .await
            .context("连接本地 CDP 端口超时")?
            .context("连接本地 CDP 端口失败")?;

        let mut req = ws_url.into_client_request().context("构造 CDP WebSocket 请求失败")?;
        if !token.is_empty() {
            let val = HeaderValue::from_str(&format!("Bearer {token}")).context("构造 CDP Bearer 请求头失败")?;
            req.headers_mut().insert("authorization", val);
        }

        let (ws, _) = tokio::time::timeout(
            handshake,
            tokio_tungstenite::client_async_tls_with_config(req, tcp, None, Some(Connector::Plain)),
        )
        .await
        .context("本地 CDP WebSocket 握手超时")?
        .context("本地 CDP WebSocket 握手失败")?;

        Ok(ws)
    }

    #[derive(Debug, Default)]
    struct WakeTabResult {
        ok: bool,
        changed: bool,
        window_id: i64,
        prev_index: i64,
    }

    #[cfg(target_os = "macos")]
    async fn wake_tab_by_url(target_url: &str) -> WakeTabResult {
        if !is_switchable_target_url(target_url) {
            return WakeTabResult::default();
        }
        let script = [
            "on run argv",
            "  set targetUrl to item 1 of argv",
            "  tell application \"Google Chrome\"",
            "    repeat with w in windows",
            "      set prevIdx to active tab index of w",
            "      set wid to id of w",
            "      set idx to 0",
            "      repeat with t in tabs of w",
            "        set idx to idx + 1",
            "        if (URL of t as text) is targetUrl then",
            "          if prevIdx is not idx then",
            "            set active tab index of w to idx",
            "            return \"changed:\" & wid & \":\" & prevIdx",
            "          else",
            "            return \"already:\" & wid & \":\" & prevIdx",
            "          end if",
            "        end if",
            "      end repeat",
            "    end repeat",
            "  end tell",
            "  return \"not_found\"",
            "end run",
        ]
        .join("\n");

        let fut = tokio::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script, target_url])
            .output();
        let Ok(Ok(out)) = tokio::time::timeout(Duration::from_millis(3500), fut).await else {
            return WakeTabResult::default();
        };
        if !out.status.success() {
            return WakeTabResult::default();
        }
        let txt = String::from_utf8_lossy(&out.stdout);
        let trimmed = txt.trim();
        let mut parts = trimmed.split(':');
        let kind = parts.next().unwrap_or("");
        if kind != "changed" && kind != "already" {
            return WakeTabResult::default();
        }
        let wid = parts.next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        let idx = parts.next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
        WakeTabResult {
            ok: true,
            changed: kind == "changed",
            window_id: wid,
            prev_index: idx,
        }
    }

    #[cfg(not(target_os = "macos"))]
    async fn wake_tab_by_url(_target_url: &str) -> WakeTabResult {
        WakeTabResult::default()
    }

    #[cfg(target_os = "macos")]
    async fn restore_active_tab(window_id: i64, tab_index: i64) -> bool {
        if window_id <= 0 || tab_index <= 0 {
            return false;
        }
        let script = [
            "on run argv",
            "  set wid to (item 1 of argv) as integer",
            "  set idx to (item 2 of argv) as integer",
            "  tell application \"Google Chrome\"",
            "    repeat with w in windows",
            "      if (id of w) is wid then",
            "        if idx >= 1 and idx <= (count of tabs of w) then",
            "          set active tab index of w to idx",
            "          return \"ok\"",
            "        end if",
            "      end if",
            "    end repeat",
            "  end tell",
            "  return \"not_found\"",
            "end run",
        ]
        .join("\n");
        let wid_s = window_id.to_string();
        let idx_s = tab_index.to_string();
        let fut = tokio::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script, &wid_s, &idx_s])
            .output();
        matches!(
            tokio::time::timeout(Duration::from_millis(3000), fut).await,
            Ok(Ok(o)) if o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "ok"
        )
    }

    #[cfg(not(target_os = "macos"))]
    async fn restore_active_tab(_window_id: i64, _tab_index: i64) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    async fn read_mac_clipboard() -> Option<String> {
        let fut = tokio::process::Command::new("/usr/bin/pbpaste").output();
        let Ok(Ok(out)) = tokio::time::timeout(Duration::from_millis(1200), fut).await else {
            return None;
        };
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        if text.is_empty() || text.len() > 256 * 1024 {
            None
        } else {
            Some(text)
        }
    }

    #[cfg(not(target_os = "macos"))]
    async fn read_mac_clipboard() -> Option<String> {
        None
    }

    #[cfg(target_os = "macos")]
    async fn activate_remote_browser_window() -> (bool, String) {
        let fut = tokio::process::Command::new("/usr/bin/open")
            .args(["-a", "Google Chrome"])
            .output();
        match tokio::time::timeout(Duration::from_secs(3), fut).await {
            Ok(Ok(o)) if o.status.success() => (true, "已唤醒远端 Google Chrome 窗口".into()),
            _ => (false, "唤醒远端 Google Chrome 失败".into()),
        }
    }

    #[cfg(not(target_os = "macos"))]
    async fn activate_remote_browser_window() -> (bool, String) {
        (false, "当前系统暂不支持远程唤醒桌面浏览器窗口".into())
    }

    pub fn is_allowed_host(host: &str) -> bool {
        let h = host.trim().to_ascii_lowercase();
        if h.is_empty() {
            return false;
        }
        let stripped = if let Some(rest) = h.strip_prefix("[::1]") {
            rest
        } else if let Some(rest) = h.strip_prefix("127.0.0.1") {
            rest
        } else if let Some(rest) = h.strip_prefix("localhost") {
            rest
        } else {
            return false;
        };
        if stripped.is_empty() {
            return true;
        }
        let Some(port_s) = stripped.strip_prefix(':') else {
            return false;
        };
        (1..=5).contains(&port_s.len()) && port_s.bytes().all(|b| b.is_ascii_digit())
    }

    pub fn is_allowed_origin(origin: Option<&str>) -> bool {
        let Some(raw) = origin.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        let Ok(u) = Url::parse(raw) else {
            return false;
        };
        if u.scheme() != "http" {
            return false;
        }
        matches!(u.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
    }

    pub fn encode_frame_packet(format: &str, width: u16, height: u16, flags: u16, payload: &[u8]) -> Vec<u8> {
        let fmt_byte = match format {
            "png" => 0x02,
            "webp" => 0x03,
            _ => 0x01,
        };
        let mut packet = Vec::with_capacity(8 + payload.len());
        packet.push(0x01);
        packet.push(fmt_byte);
        packet.extend_from_slice(&width.to_be_bytes());
        packet.extend_from_slice(&height.to_be_bytes());
        packet.extend_from_slice(&flags.to_be_bytes());
        packet.extend_from_slice(payload);
        packet
    }

    pub fn encode_reader_packet(json_bytes: &[u8]) -> (Vec<u8>, bool) {
        if json_bytes.len() > 512 {
            let mut encoder = GzEncoder::new(Vec::with_capacity(json_bytes.len() / 3), Compression::fast());
            if encoder.write_all(json_bytes).is_ok()
                && let Ok(gz) = encoder.finish()
                && gz.len() < json_bytes.len()
            {
                let mut packet = Vec::with_capacity(2 + gz.len());
                packet.push(0x02);
                packet.push(0x01);
                packet.extend_from_slice(&gz);
                return (packet, true);
            }
        }
        let mut packet = Vec::with_capacity(2 + json_bytes.len());
        packet.push(0x02);
        packet.push(0x00);
        packet.extend_from_slice(json_bytes);
        (packet, false)
    }

    #[derive(Debug, Clone, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct KeyInputMsg {
        #[serde(default)]
        action: String,
        #[serde(default)]
        key: String,
        #[serde(default)]
        code: String,
        #[serde(default)]
        key_code: u16,
        #[serde(default)]
        ctrl_key: bool,
        #[serde(default)]
        shift_key: bool,
        #[serde(default)]
        alt_key: bool,
        #[serde(default)]
        meta_key: bool,
        #[serde(default)]
        text: Option<String>,
    }

    #[derive(Debug, Clone, Serialize, PartialEq, Eq)]
    #[serde(rename_all = "camelCase")]
    struct MappedCdpKey {
        #[serde(rename = "type")]
        kind: &'static str,
        key: String,
        code: String,
        windows_virtual_key_code: u16,
        native_virtual_key_code: u16,
        modifiers: u8,
        #[serde(skip_serializing_if = "Option::is_none")]
        commands: Option<Vec<&'static str>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        unmodified_text: Option<String>,
        #[serde(skip_serializing)]
        copy_selection: bool,
        #[serde(skip_serializing)]
        sync_clipboard_after: bool,
    }

    fn map_win_shortcut_to_mac(ev: &KeyInputMsg) -> MappedCdpKey {
        let is_up = ev.action == "keyUp";
        let action = if is_up { "keyUp" } else { "keyDown" };
        let raw_or_up = if is_up { "keyUp" } else { "rawKeyDown" };
        let modifiers = (if ev.alt_key { 1 } else { 0 })
            | (if ev.ctrl_key { 2 } else { 0 })
            | (if ev.meta_key { 4 } else { 0 })
            | (if ev.shift_key { 8 } else { 0 });
        let lower = ev.key.to_ascii_lowercase();
        let fallback_code = |default: &'static str| -> String {
            if ev.code.is_empty() { default.into() } else { ev.code.clone() }
        };

        if ev.ctrl_key && !ev.alt_key && !ev.meta_key {
            if !ev.shift_key && (lower == "a" || ev.code == "KeyA") {
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: ev.key.clone(),
                    code: fallback_code("KeyA"),
                    windows_virtual_key_code: 65,
                    native_virtual_key_code: 65,
                    modifiers,
                    commands: (!is_up).then(|| vec!["selectAll"]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if !ev.shift_key && (lower == "z" || ev.code == "KeyZ") {
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: ev.key.clone(),
                    code: fallback_code("KeyZ"),
                    windows_virtual_key_code: 90,
                    native_virtual_key_code: 90,
                    modifiers,
                    commands: (!is_up).then(|| vec!["undo"]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if (ev.shift_key && (lower == "z" || ev.code == "KeyZ"))
                || (!ev.shift_key && (lower == "y" || ev.code == "KeyY"))
            {
                let vk = if lower == "y" || ev.code == "KeyY" { 89 } else { 90 };
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: ev.key.clone(),
                    code: fallback_code(if vk == 89 { "KeyY" } else { "KeyZ" }),
                    windows_virtual_key_code: vk,
                    native_virtual_key_code: vk,
                    modifiers,
                    commands: (!is_up).then(|| vec!["redo"]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if !ev.shift_key && (lower == "x" || ev.code == "KeyX") {
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: ev.key.clone(),
                    code: fallback_code("KeyX"),
                    windows_virtual_key_code: 88,
                    native_virtual_key_code: 88,
                    modifiers,
                    commands: (!is_up).then(|| vec!["cut"]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: !is_up,
                };
            }
            if !ev.shift_key && (lower == "c" || ev.code == "KeyC") {
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: ev.key.clone(),
                    code: fallback_code("KeyC"),
                    windows_virtual_key_code: 67,
                    native_virtual_key_code: 67,
                    modifiers,
                    commands: (!is_up).then(|| vec!["copy"]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: !is_up,
                    sync_clipboard_after: false,
                };
            }
            if !ev.shift_key && (lower == "v" || ev.code == "KeyV") {
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: ev.key.clone(),
                    code: fallback_code("KeyV"),
                    windows_virtual_key_code: 86,
                    native_virtual_key_code: 86,
                    modifiers,
                    commands: (!is_up).then(|| vec!["paste"]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if ev.key == "Backspace" || ev.code == "Backspace" {
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: "Backspace".into(),
                    code: "Backspace".into(),
                    windows_virtual_key_code: 8,
                    native_virtual_key_code: 8,
                    modifiers,
                    commands: (!is_up).then(|| vec!["deleteWordBackward"]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if ev.key == "Delete" || ev.code == "Delete" {
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: "Delete".into(),
                    code: "Delete".into(),
                    windows_virtual_key_code: 46,
                    native_virtual_key_code: 46,
                    modifiers,
                    commands: (!is_up).then(|| vec!["deleteWordForward"]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if ev.key == "ArrowLeft" || ev.code == "ArrowLeft" {
                let cmd = if ev.shift_key {
                    "moveWordBackwardAndModifySelection"
                } else {
                    "moveWordBackward"
                };
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: "ArrowLeft".into(),
                    code: "ArrowLeft".into(),
                    windows_virtual_key_code: 37,
                    native_virtual_key_code: 37,
                    modifiers,
                    commands: (!is_up).then(|| vec![cmd]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if ev.key == "ArrowRight" || ev.code == "ArrowRight" {
                let cmd = if ev.shift_key {
                    "moveWordForwardAndModifySelection"
                } else {
                    "moveWordForward"
                };
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: "ArrowRight".into(),
                    code: "ArrowRight".into(),
                    windows_virtual_key_code: 39,
                    native_virtual_key_code: 39,
                    modifiers,
                    commands: (!is_up).then(|| vec![cmd]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if ev.key == "Home" || ev.code == "Home" {
                let cmd = if ev.shift_key {
                    "moveToBeginningOfDocumentAndModifySelection"
                } else {
                    "moveToBeginningOfDocument"
                };
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: "Home".into(),
                    code: "Home".into(),
                    windows_virtual_key_code: 36,
                    native_virtual_key_code: 36,
                    modifiers,
                    commands: (!is_up).then(|| vec![cmd]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
            if ev.key == "End" || ev.code == "End" {
                let cmd = if ev.shift_key {
                    "moveToEndOfDocumentAndModifySelection"
                } else {
                    "moveToEndOfDocument"
                };
                return MappedCdpKey {
                    kind: raw_or_up,
                    key: "End".into(),
                    code: "End".into(),
                    windows_virtual_key_code: 35,
                    native_virtual_key_code: 35,
                    modifiers,
                    commands: (!is_up).then(|| vec![cmd]),
                    text: None,
                    unmodified_text: None,
                    copy_selection: false,
                    sync_clipboard_after: false,
                };
            }
        }

        if !ev.ctrl_key && !ev.alt_key && !ev.meta_key && (ev.key == "Home" || ev.code == "Home") {
            let cmd = if ev.shift_key {
                "moveToBeginningOfLineAndModifySelection"
            } else {
                "moveToBeginningOfLine"
            };
            return MappedCdpKey {
                kind: raw_or_up,
                key: "Home".into(),
                code: "Home".into(),
                windows_virtual_key_code: 36,
                native_virtual_key_code: 36,
                modifiers,
                commands: (!is_up).then(|| vec![cmd]),
                text: None,
                unmodified_text: None,
                copy_selection: false,
                sync_clipboard_after: false,
            };
        }

        if !ev.ctrl_key && !ev.alt_key && !ev.meta_key && (ev.key == "End" || ev.code == "End") {
            let cmd = if ev.shift_key {
                "moveToEndOfLineAndModifySelection"
            } else {
                "moveToEndOfLine"
            };
            return MappedCdpKey {
                kind: raw_or_up,
                key: "End".into(),
                code: "End".into(),
                windows_virtual_key_code: 35,
                native_virtual_key_code: 35,
                modifiers,
                commands: (!is_up).then(|| vec![cmd]),
                text: None,
                unmodified_text: None,
                copy_selection: false,
                sync_clipboard_after: false,
            };
        }

        if ev.key == "Enter" || ev.code == "Enter" || ev.code == "NumpadEnter" {
            return MappedCdpKey {
                kind: action,
                key: "Enter".into(),
                code: fallback_code("Enter"),
                windows_virtual_key_code: 13,
                native_virtual_key_code: 13,
                modifiers,
                commands: None,
                text: (!is_up).then(|| "\r".into()),
                unmodified_text: (!is_up).then(|| "\r".into()),
                copy_selection: false,
                sync_clipboard_after: false,
            };
        }

        if ev.key == "Tab" || ev.code == "Tab" {
            return MappedCdpKey {
                kind: action,
                key: "Tab".into(),
                code: "Tab".into(),
                windows_virtual_key_code: 9,
                native_virtual_key_code: 9,
                modifiers,
                commands: None,
                text: None,
                unmodified_text: None,
                copy_selection: false,
                sync_clipboard_after: false,
            };
        }

        let printable = ev
            .text
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                if ev.key.chars().count() == 1 && !ev.ctrl_key && !ev.alt_key && !ev.meta_key {
                    Some(ev.key.clone())
                } else {
                    None
                }
            });

        MappedCdpKey {
            kind: if printable.is_some() || is_up { action } else { "rawKeyDown" },
            key: ev.key.clone(),
            code: ev.code.clone(),
            windows_virtual_key_code: ev.key_code,
            native_virtual_key_code: ev.key_code,
            modifiers,
            commands: None,
            text: if !is_up { printable.clone() } else { None },
            unmodified_text: if !is_up { printable } else { None },
            copy_selection: false,
            sync_clipboard_after: false,
        }
    }

    #[derive(Debug, Clone)]
    struct StreamConfig {
        width: u16,
        height: u16,
        dpr: f64,
        format: String,
        quality: u8,
        quality_preset: String,
        resize_mode: String,
        anti_occlusion: bool,
        auto_clipboard: bool,
        still_crisp: bool,
        weak_net_throttle: bool,
        view_mode: String,
    }

    impl StreamConfig {
        fn from_json(v: &serde_json::Value) -> Self {
            let mut cfg = Self {
                width: 1200,
                height: 800,
                dpr: 1.0,
                format: "jpeg".into(),
                quality: 82,
                quality_preset: "balanced".into(),
                resize_mode: "emulate".into(),
                anti_occlusion: true,
                auto_clipboard: true,
                still_crisp: true,
                weak_net_throttle: true,
                view_mode: "screen".into(),
            };
            cfg.apply_patch(v);
            cfg
        }

        fn apply_patch(&mut self, v: &serde_json::Value) -> bool {
            let mut stream_changed = false;
            if let Some(w) = v.get("width").and_then(|x| x.as_f64()) {
                let nw = w.round().clamp(200.0, 4096.0) as u16;
                if nw != self.width {
                    self.width = nw;
                    stream_changed = true;
                }
            }
            if let Some(h) = v.get("height").and_then(|x| x.as_f64()) {
                let nh = h.round().clamp(200.0, 4096.0) as u16;
                if nh != self.height {
                    self.height = nh;
                    stream_changed = true;
                }
            }
            if let Some(d) = v.get("dpr").and_then(|x| x.as_f64()) {
                let nd = d.clamp(1.0, 3.0);
                if (nd - self.dpr).abs() > 0.01 {
                    self.dpr = nd;
                    stream_changed = true;
                }
            }
            if let Some(qp) = v.get("qualityPreset").and_then(|x| x.as_str()) {
                let nqp = match qp {
                    "turbo" | "eco" | "lossless" => qp,
                    _ => "balanced",
                };
                if nqp != self.quality_preset {
                    self.quality_preset = nqp.into();
                    stream_changed = true;
                }
            }
            if let Some(f) = v.get("format").and_then(|x| x.as_str()) {
                let nf = if f == "png" { "png" } else { "jpeg" };
                if nf != self.format {
                    self.format = nf.into();
                    stream_changed = true;
                }
            }
            if let Some(q) = v.get("quality").and_then(|x| x.as_f64()) {
                let nq = q.round().clamp(30.0, 100.0) as u8;
                if nq != self.quality {
                    self.quality = nq;
                    stream_changed = true;
                }
            }
            if let Some(rm) = v.get("resizeMode").and_then(|x| x.as_str()) {
                let nrm = if rm == "window" { "window" } else { "emulate" };
                if nrm != self.resize_mode {
                    self.resize_mode = nrm.into();
                    stream_changed = true;
                }
            }
            if let Some(ao) = v.get("antiOcclusion").and_then(|x| x.as_bool()) {
                self.anti_occlusion = ao;
            }
            if let Some(ac) = v.get("autoClipboard").and_then(|x| x.as_bool()) {
                self.auto_clipboard = ac;
            }
            if let Some(sc) = v.get("stillCrisp").and_then(|x| x.as_bool()) {
                self.still_crisp = sc;
            }
            if let Some(wt) = v.get("weakNetThrottle").and_then(|x| x.as_bool()) {
                self.weak_net_throttle = wt;
            }
            if let Some(vm) = v.get("viewMode").and_then(|x| x.as_str()) {
                let nvm = if vm == "reader" { "reader" } else { "screen" };
                if nvm != self.view_mode {
                    self.view_mode = nvm.into();
                }
            }
            stream_changed
        }

        fn screencast_dimensions(&self) -> (u16, u16) {
            let full_w = ((f64::from(self.width) * self.dpr).round() as u16).clamp(200, 4096);
            let full_h = ((f64::from(self.height) * self.dpr).round() as u16).clamp(200, 4096);
            if self.quality_preset == "turbo" && self.format != "png" {
                let long_edge = full_w.max(full_h);
                if long_edge > 1280 {
                    let scale = 1280.0 / f64::from(long_edge);
                    let sw = ((f64::from(full_w) * scale).round() as u16).max(200);
                    let sh = ((f64::from(full_h) * scale).round() as u16).max(200);
                    return (sw, sh);
                }
            }
            (full_w, full_h)
        }

        fn screencast_params(&self) -> serde_json::Value {
            let (max_w, max_h) = self.screencast_dimensions();
            let is_png = self.format == "png";
            let (every_nth, quality) = if is_png {
                (1, None)
            } else if self.quality_preset == "turbo" {
                (2, Some(48u8))
            } else if self.quality_preset == "eco" {
                (2, Some(self.quality.min(65)))
            } else {
                (1, Some(self.quality))
            };
            let mut params = serde_json::json!({
                "format": if is_png { "png" } else { "jpeg" },
                "everyNthFrame": every_nth,
                "maxWidth": max_w,
                "maxHeight": max_h,
            });
            if let Some(q) = quality {
                params["quality"] = serde_json::json!(q);
            }
            params
        }

        fn still_webp_quality(&self) -> u8 {
            if self.quality_preset == "eco" {
                68
            } else if self.quality_preset == "turbo" {
                75
            } else {
                80
            }
        }

        fn to_json(&self) -> serde_json::Value {
            serde_json::json!({
                "width": self.width,
                "height": self.height,
                "dpr": self.dpr,
                "format": self.format,
                "quality": self.quality,
                "qualityPreset": self.quality_preset,
                "resizeMode": self.resize_mode,
                "antiOcclusion": self.anti_occlusion,
                "autoClipboard": self.auto_clipboard,
                "stillCrisp": self.still_crisp,
                "weakNetThrottle": self.weak_net_throttle,
                "viewMode": self.view_mode,
            })
        }
    }

    #[derive(Debug)]
    enum SessionCmd {
        SetConfig(serde_json::Value, oneshot::Sender<serde_json::Value>),
        SetMode(String, oneshot::Sender<serde_json::Value>),
        Mouse(serde_json::Value),
        Key(serde_json::Value),
        InsertText(String),
        CopySelection,
        PasteImage(serde_json::Value),
        Reload,
        Navigate(String, oneshot::Sender<Result<()>>),
        ReaderSync,
        ReaderSend {
            send_id: String,
            text: String,
            allow_empty: bool,
        },
        ReaderStopGen,
        ReaderSelectConv(String),
        ReaderNewChat,
        ReaderFetchImage { req_id: String, img_id: String, max_width: Option<u32> },
        FrameAck,
        Stop,
    }

    struct PageSessionHandle {
        target_id: String,
        config: StreamConfig,
        cmd_tx: mpsc::UnboundedSender<SessionCmd>,
        actor_abort: AbortHandle,
    }

    impl PageSessionHandle {
        async fn stop(self) {
            let _ = self.cmd_tx.send(SessionCmd::Stop);
            self.actor_abort.abort();
        }
    }

    #[derive(Clone)]
    struct FramePace {
        ack_enabled: bool,
        in_flight: u8,
        in_flight_since: Option<Instant>,
        pending_packet: Option<(Vec<u8>, bool)>,
        last_frame_at: Option<Instant>,
        any_frame_received: bool,
    }

    impl FramePace {
        fn new(ack_enabled: bool) -> Self {
            Self {
                ack_enabled,
                in_flight: 0,
                in_flight_since: None,
                pending_packet: None,
                last_frame_at: None,
                any_frame_received: false,
            }
        }

        fn max_in_flight(pkt_len: usize) -> u8 {
            if pkt_len < 64 * 1024 { 3 } else { 2 }
        }

        fn emit(&mut self, packet: Vec<u8>, flags: u16, client_tx: &mpsc::UnboundedSender<Message>) {
            let is_crisp = (flags & 0x02) != 0;
            let cap = Self::max_in_flight(packet.len());
            if self.ack_enabled {
                if self.in_flight >= cap
                    && self
                        .in_flight_since
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(2500))
                {
                    self.in_flight = 0;
                    self.in_flight_since = None;
                }
                if self.in_flight >= cap {
                    if let Some((_, prev_crisp)) = self.pending_packet
                        && prev_crisp
                        && !is_crisp
                    {
                        return;
                    }
                    self.pending_packet = Some((packet, is_crisp));
                    return;
                }
            }
            if client_tx.send(Message::Binary(packet.into())).is_ok() && self.ack_enabled {
                self.in_flight = self.in_flight.saturating_add(1);
                if self.in_flight_since.is_none() {
                    self.in_flight_since = Some(Instant::now());
                }
            }
        }

        fn ack(&mut self, client_tx: &mpsc::UnboundedSender<Message>) {
            if !self.ack_enabled {
                return;
            }
            self.in_flight = self.in_flight.saturating_sub(1);
            if self.in_flight == 0 {
                self.in_flight_since = None;
            }
            if let Some((pkt, _)) = self.pending_packet.take() {
                let cap = Self::max_in_flight(pkt.len());
                if self.in_flight < cap {
                    if client_tx.send(Message::Binary(pkt.into())).is_ok() {
                        self.in_flight = self.in_flight.saturating_add(1);
                        if self.in_flight_since.is_none() {
                            self.in_flight_since = Some(Instant::now());
                        }
                    }
                } else {
                    self.pending_packet = Some((pkt, false));
                }
            }
        }
    }

    async fn handshake_cdp_rpc(
        sink: &mut SplitSink<CdpWsStream, Message>,
        stream: &mut SplitStream<CdpWsStream>,
        next_id: &mut u64,
        method: &str,
        params: serde_json::Value,
        timeout_ms: u64,
    ) -> Result<serde_json::Value> {
        let id = *next_id;
        *next_id += 1;
        let payload = serde_json::json!({ "id": id, "method": method, "params": params }).to_string();
        sink.send(Message::Text(payload.into()))
            .await
            .with_context(|| format!("CDP write failed: {method}"))?;

        tokio::time::timeout(Duration::from_millis(timeout_ms), async {
            while let Some(item) = stream.next().await {
                let msg = item.map_err(|e| anyhow!("CDP read error: {e}"))?;
                match msg {
                    Message::Text(text) => {
                        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
                            && v.get("id").and_then(|x| x.as_u64()) == Some(id)
                        {
                            if let Some(err) = v.get("error") {
                                let emsg = err
                                    .get("message")
                                    .and_then(|m| m.as_str())
                                    .unwrap_or(method);
                                bail!("{emsg}");
                            }
                            return Ok(v.get("result").cloned().unwrap_or_else(|| serde_json::json!({})));
                        }
                    }
                    Message::Close(_) => bail!("CDP closed during {method}"),
                    _ => {}
                }
            }
            bail!("CDP EOF during {method}");
        })
        .await
        .map_err(|_| anyhow!("CDP timeout: {method}"))?
    }

    async fn start_page_session(
        core: ManagerCore,
        ep: CdpEndpoint,
        target: TargetItem,
        opts: &serde_json::Value,
        page_enable_timeout_ms: u64,
        client_tx: mpsc::UnboundedSender<Message>,
    ) -> Result<PageSessionHandle> {
        let mut cfg = StreamConfig::from_json(opts);
        let frame_ack = opts.get("frameAck").and_then(|x| x.as_bool()).unwrap_or(false);
        let ws_url = ep.target_page_ws_url(&target.id, target.page_ws_url.as_deref());
        let ws = connect_local_ws(&ws_url, &ep.token).await?;
        let (mut sink, mut stream) = ws.split();
        let mut next_id = 1u64;

        let last_mac_clip = read_mac_clipboard().await;

        handshake_cdp_rpc(
            &mut sink,
            &mut stream,
            &mut next_id,
            "Page.enable",
            serde_json::json!({}),
            page_enable_timeout_ms,
        )
        .await?;

        apply_config_and_start_screencast_handshake(&core, &ep, &target.id, &mut sink, &mut stream, &mut next_id, &mut cfg).await?;

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<SessionCmd>();
        let target_id = target.id.clone();
        let actor_cfg = cfg.clone();
        let handle = tokio::spawn(async move {
            run_page_session_actor(
                core,
                ep,
                target_id,
                actor_cfg,
                frame_ack,
                last_mac_clip,
                sink,
                stream,
                next_id,
                &mut cmd_rx,
                client_tx,
            )
            .await;
        });

        Ok(PageSessionHandle {
            target_id: target.id,
            config: cfg,
            cmd_tx,
            actor_abort: handle.abort_handle(),
        })
    }

    async fn apply_config_and_start_screencast_handshake(
        core: &ManagerCore,
        ep: &CdpEndpoint,
        target_id: &str,
        sink: &mut SplitSink<CdpWsStream, Message>,
        stream: &mut SplitStream<CdpWsStream>,
        next_id: &mut u64,
        cfg: &mut StreamConfig,
    ) -> Result<()> {
        let _ = handshake_cdp_rpc(sink, stream, next_id, "Page.stopScreencast", serde_json::json!({}), 2000).await;
        if cfg.resize_mode == "window" {
            let _ = handshake_cdp_rpc(sink, stream, next_id, "Emulation.clearDeviceMetricsOverride", serde_json::json!({}), 2000).await;
            let _ = core
                .set_window_bounds_for_target(ep, target_id, cfg.width, cfg.height, false, false)
                .await;
        } else {
            let _ = core
                .set_window_bounds_for_target(ep, target_id, cfg.width, cfg.height, false, true)
                .await;
            handshake_cdp_rpc(
                sink,
                stream,
                next_id,
                "Emulation.setDeviceMetricsOverride",
                serde_json::json!({
                    "width": cfg.width,
                    "height": cfg.height,
                    "deviceScaleFactor": cfg.dpr,
                    "mobile": false,
                }),
                4000,
            )
            .await?;
        }
        let max_w = ((f64::from(cfg.width) * cfg.dpr).round() as u16).clamp(200, 4096);
        let max_h = ((f64::from(cfg.height) * cfg.dpr).round() as u16).clamp(200, 4096);
        let _ = (max_w, max_h);
        if cfg.view_mode != "reader" {
            let sc_params = cfg.screencast_params();
            handshake_cdp_rpc(sink, stream, next_id, "Page.startScreencast", sc_params, 4000).await?;
        }
        Ok(())
    }

    enum PendingAction {
        CopySelection { use_os_fallback: bool },
        CursorProbe,
        FallbackCapture { w: u16, h: u16, fmt: String, flags: u16 },
        AckNav(oneshot::Sender<Result<()>>),
        PasteImageResult { paste_id: String },
        ReaderCheckSync,
        ReaderFocusBeforeInsert {
            send_id: String,
            text: String,
            allow_empty: bool,
        },
        ReaderAfterClickSend {
            send_id: String,
            before_turns: i64,
            allow_empty: bool,
        },
        ReaderVerifySend { send_id: String },
        ReaderPrepareImage { req_id: String, img_id: String },
        ReaderCaptureImage {
            req_id: String,
            img_id: String,
            prev_scroll_top: f64,
            is_window_scroll: bool,
        },
        None,
    }

    struct PendingCall {
        action: PendingAction,
        deadline: Instant,
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_page_session_actor(
        core: ManagerCore,
        ep: CdpEndpoint,
        target_id: String,
        mut cfg: StreamConfig,
        frame_ack: bool,
        mut last_mac_clip: Option<String>,
        mut sink: SplitSink<CdpWsStream, Message>,
        mut stream: SplitStream<CdpWsStream>,
        mut next_id: u64,
        cmd_rx: &mut mpsc::UnboundedReceiver<SessionCmd>,
        client_tx: mpsc::UnboundedSender<Message>,
    ) {
        let mut pace = FramePace::new(frame_ack);
        let mut pending: HashMap<u64, PendingCall> = HashMap::new();
        let mut screencast_running = cfg.view_mode != "reader";
        let mut runtime_enabled = false;
        let started_at = Instant::now();
        let mut watchdog_armed_at = Some(started_at);
        let mut watchdog_due = if cfg.anti_occlusion && screencast_running {
            Some(started_at + Duration::from_millis(450))
        } else {
            None
        };
        let mut still_crisp_due: Option<Instant> = None;
        let mut last_frame_hash: Option<blake3::Hash> = None;
        let mut last_capture_at: Option<Instant> = None;
        let mut capture_in_flight = false;
        let mut last_cursor_style = String::from("default");
        let mut cursor_probe_due: Option<(Instant, i64, i64)> = None;
        let mut mac_clip_sync_due: Option<Instant> = None;
        let mut reader_click_send_due: Option<(Instant, String, i64, bool)> = None;
        let mut reader_verify_send_due: Option<(Instant, String, i64, bool)> = None;
        let mut reader_reinject_due: Option<Instant> = None;
        let mut reader_resync_due: Option<Instant> = None;

        let mut tick = tokio::time::interval(Duration::from_millis(60));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        let decode_b64 = &base64::engine::general_purpose::STANDARD;

        async fn dispatch_cdp(
            sink: &mut SplitSink<CdpWsStream, Message>,
            next_id: &mut u64,
            pending: &mut HashMap<u64, PendingCall>,
            method: &str,
            params: serde_json::Value,
            action: PendingAction,
            timeout_ms: u64,
        ) -> bool {
            let id = *next_id;
            *next_id += 1;
            let txt = serde_json::json!({ "id": id, "method": method, "params": params }).to_string();
            if sink.send(Message::Text(txt.into())).await.is_err() {
                if let PendingAction::AckNav(tx) = action {
                    let _ = tx.send(Err(anyhow!("CDP 连接已关闭")));
                }
                return false;
            }
            pending.insert(
                id,
                PendingCall {
                    action,
                    deadline: Instant::now() + Duration::from_millis(timeout_ms),
                },
            );
            true
        }

        fn schedule_watchdog(cfg: &StreamConfig, armed_at: &mut Option<Instant>, due: &mut Option<Instant>) {
            if !cfg.anti_occlusion || cfg.view_mode == "reader" {
                *due = None;
                return;
            }
            let now = Instant::now();
            *armed_at = Some(now);
            *due = Some(now + Duration::from_millis(450));
        }

        fn schedule_still_crisp(cfg: &StreamConfig, still_due: &mut Option<Instant>) {
            if cfg.view_mode == "reader" || !cfg.still_crisp || cfg.format == "png" {
                *still_due = None;
                return;
            }
            *still_due = Some(Instant::now() + Duration::from_millis(260));
        }

        async fn enter_reader_mode(
            sink: &mut SplitSink<CdpWsStream, Message>,
            next_id: &mut u64,
            pending: &mut HashMap<u64, PendingCall>,
            screencast_running: &mut bool,
            runtime_enabled: &mut bool,
            watchdog_due: &mut Option<Instant>,
            still_crisp_due: &mut Option<Instant>,
        ) -> bool {
            *watchdog_due = None;
            *still_crisp_due = None;
            if *screencast_running {
                if !dispatch_cdp(sink, next_id, pending, "Page.stopScreencast", serde_json::json!({}), PendingAction::None, 2000).await {
                    return false;
                }
                *screencast_running = false;
            }
            if !*runtime_enabled {
                if !dispatch_cdp(sink, next_id, pending, "Runtime.enable", serde_json::json!({}), PendingAction::None, 3000).await {
                    return false;
                }
                *runtime_enabled = true;
            }
            if !dispatch_cdp(
                sink,
                next_id,
                pending,
                "Runtime.addBinding",
                serde_json::json!({ "name": "__p2pcliReaderPush" }),
                PendingAction::None,
                3000,
            ).await {
                return false;
            }
            dispatch_cdp(
                sink,
                next_id,
                pending,
                "Runtime.evaluate",
                serde_json::json!({ "expression": READER_PROBE_JS, "returnByValue": false }),
                PendingAction::None,
                5000,
            ).await
        }

        async fn exit_reader_mode(
            cfg: &StreamConfig,
            sink: &mut SplitSink<CdpWsStream, Message>,
            next_id: &mut u64,
            pending: &mut HashMap<u64, PendingCall>,
            screencast_running: &mut bool,
            last_frame_hash: &mut Option<blake3::Hash>,
            pace: &mut FramePace,
            watchdog_armed_at: &mut Option<Instant>,
            watchdog_due: &mut Option<Instant>,
            still_crisp_due: &mut Option<Instant>,
            reader_reinject_due: &mut Option<Instant>,
        ) -> bool {
            *reader_reinject_due = None;
            *last_frame_hash = None;
            pace.pending_packet = None;
            pace.last_frame_at = None;
            let _ = dispatch_cdp(
                sink,
                next_id,
                pending,
                "Runtime.evaluate",
                serde_json::json!({ "expression": "window.__p2pcliReaderStop && window.__p2pcliReaderStop()", "returnByValue": false }),
                PendingAction::None,
                2000,
            ).await;
            if !*screencast_running {
                if !dispatch_cdp(sink, next_id, pending, "Page.startScreencast", cfg.screencast_params(), PendingAction::None, 4000).await {
                    return false;
                }
                *screencast_running = true;
            }
            schedule_watchdog(cfg, watchdog_armed_at, watchdog_due);
            if cfg.still_crisp && cfg.format != "png" {
                *still_crisp_due = Some(Instant::now() + Duration::from_millis(120));
            }
            true
        }

        if cfg.view_mode == "reader" {
            let _ = enter_reader_mode(
                &mut sink,
                &mut next_id,
                &mut pending,
                &mut screencast_running,
                &mut runtime_enabled,
                &mut watchdog_due,
                &mut still_crisp_due,
            ).await;
        }

        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let now = Instant::now();
                    // Expire timed-out pending calls
                    let expired: Vec<u64> = pending.iter().filter(|(_, c)| now >= c.deadline).map(|(id, _)| *id).collect();
                    for id in expired {
                        if let Some(call) = pending.remove(&id) {
                            match call.action {
                                PendingAction::FallbackCapture { .. } => { capture_in_flight = false; }
                                PendingAction::AckNav(tx) => { let _ = tx.send(Err(anyhow!("导航超时"))); }
                                PendingAction::PasteImageResult { paste_id } => {
                                    let _ = client_tx.send(Message::Text(
                                        serde_json::json!({
                                            "type": "pasteImageResult",
                                            "pasteId": paste_id,
                                            "ok": false,
                                            "status": "timeout",
                                            "reason": "远端粘贴图片超时"
                                        }).to_string().into(),
                                    ));
                                }
                                PendingAction::ReaderFocusBeforeInsert { send_id, .. }
                                | PendingAction::ReaderAfterClickSend { send_id, .. }
                                | PendingAction::ReaderVerifySend { send_id } => {
                                    let _ = client_tx.send(Message::Text(
                                        serde_json::json!({
                                            "type": "readerSendAck",
                                            "sendId": send_id,
                                            "ok": false,
                                            "reason": "timeout"
                                        }).to_string().into(),
                                    ));
                                }
                                PendingAction::ReaderPrepareImage { req_id, img_id } | PendingAction::ReaderCaptureImage { req_id, img_id, .. } => {
                                    let _ = client_tx.send(Message::Text(
                                        serde_json::json!({ "type": "readerImage", "reqId": req_id, "imgId": img_id, "error": "截取图片超时" }).to_string().into(),
                                    ));
                                }
                                _ => {}
                            }
                        }
                    }

                    // Watchdog fallback frame or still crisp WebP frame
                    let due_fallback = watchdog_due.is_some_and(|d| now >= d);
                    let due_crisp = still_crisp_due.is_some_and(|d| now >= d);
                    if cfg.view_mode != "reader" && (due_fallback || due_crisp) {
                        let is_crisp_req = due_crisp && !due_fallback;
                        if due_fallback {
                            watchdog_due = None;
                        }
                        if due_crisp {
                            still_crisp_due = None;
                        }
                        let covered = due_fallback
                            && !due_crisp
                            && watchdog_armed_at
                                .zip(pace.last_frame_at)
                                .is_some_and(|(armed, last)| last >= armed);
                        if (!covered || is_crisp_req)
                            && !capture_in_flight
                            && last_capture_at.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(240))
                        {
                            capture_in_flight = true;
                            last_capture_at = Some(now);
                            let fmt = if cfg.format == "png" { "png" } else { "webp" }.to_string();
                            let mut params = serde_json::json!({ "format": fmt });
                            if fmt == "webp" {
                                params["quality"] = serde_json::json!(cfg.still_webp_quality());
                            }
                            let flags = if is_crisp_req { 2 } else { 1 };
                            if !dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Page.captureScreenshot",
                                params,
                                PendingAction::FallbackCapture { w: cfg.width, h: cfg.height, fmt, flags },
                                5000,
                            ).await {
                                break;
                            }
                        }
                    }

                    if let Some((due, send_id, before_turns, allow_empty)) = reader_click_send_due.as_ref()
                        && now >= *due
                    {
                        let send_id = send_id.clone();
                        let before_turns = *before_turns;
                        let allow_empty = *allow_empty;
                        reader_click_send_due = None;
                        let expr = format!(
                            "(async () => typeof window.__p2pcliReaderClickSend === 'function' ? await window.__p2pcliReaderClickSend({before_turns}, {allow_empty}) : JSON.stringify({{ ok: false, clicked: false, fallbackEnter: true }}))()"
                        );
                        let _ = dispatch_cdp(
                            &mut sink,
                            &mut next_id,
                            &mut pending,
                            "Runtime.evaluate",
                            serde_json::json!({
                                "expression": expr,
                                "awaitPromise": true,
                                "returnByValue": true
                            }),
                            PendingAction::ReaderAfterClickSend { send_id, before_turns, allow_empty },
                            8000,
                        ).await;
                    }

                    if let Some((due, send_id, before_turns, allow_empty)) = reader_verify_send_due.as_ref()
                        && now >= *due
                    {
                        let send_id = send_id.clone();
                        let before_turns = *before_turns;
                        let allow_empty = *allow_empty;
                        reader_verify_send_due = None;
                        let expr = format!(
                            "(async () => typeof window.__p2pcliReaderVerifySend === 'function' ? await window.__p2pcliReaderVerifySend({before_turns}, {allow_empty}) : JSON.stringify({{ ok: false, reason: 'probe_missing' }}))()"
                        );
                        let _ = dispatch_cdp(
                            &mut sink,
                            &mut next_id,
                            &mut pending,
                            "Runtime.evaluate",
                            serde_json::json!({
                                "expression": expr,
                                "awaitPromise": true,
                                "returnByValue": true
                            }),
                            PendingAction::ReaderVerifySend { send_id },
                            3000,
                        ).await;
                    }

                    if let Some(due) = reader_reinject_due
                        && now >= due
                    {
                        reader_reinject_due = None;
                        if cfg.view_mode == "reader" {
                            let _ = enter_reader_mode(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                &mut screencast_running,
                                &mut runtime_enabled,
                                &mut watchdog_due,
                                &mut still_crisp_due,
                            ).await;
                            reader_resync_due = Some(now + Duration::from_millis(900));
                        }
                    }

                    if let Some(due) = reader_resync_due
                        && now >= due
                    {
                        reader_resync_due = None;
                        if cfg.view_mode == "reader" {
                            let _ = dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Runtime.evaluate",
                                serde_json::json!({
                                    "expression": "typeof window.__p2pcliReaderSync === 'function' ? (window.__p2pcliReaderSync(), 'ok') : 'missing'",
                                    "returnByValue": true
                                }),
                                PendingAction::ReaderCheckSync,
                                2500,
                            ).await;
                        }
                    }

                    // Delayed cursor probe
                    if let Some((due, px, py)) = cursor_probe_due
                        && now >= due
                    {
                        cursor_probe_due = None;
                        if cfg.view_mode != "reader" {
                            let expr = format!(
                                "(() => {{ const el = document.elementFromPoint({px}, {py}); if (!el) return 'default'; const c = getComputedStyle(el).cursor || 'default'; if (c === 'auto') {{ if (el.isContentEditable || el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') return 'text'; if (el.closest('a,button,[role=button]')) return 'pointer'; return 'default'; }} return c; }})()"
                            );
                            let _ = dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Runtime.evaluate",
                                serde_json::json!({ "expression": expr, "returnByValue": true }),
                                PendingAction::CursorProbe,
                                1200,
                            ).await;
                        }
                    }

                    // Delayed macOS clipboard sync
                    if let Some(due) = mac_clip_sync_due
                        && now >= due
                    {
                        mac_clip_sync_due = None;
                        if cfg.auto_clipboard
                            && let Some(clip) = read_mac_clipboard().await
                            && last_mac_clip.as_deref() != Some(clip.as_str())
                        {
                            last_mac_clip = Some(clip.clone());
                            let _ = client_tx.send(Message::Text(
                                serde_json::json!({ "type": "clipboard", "text": clip }).to_string().into(),
                            ));
                        }
                    }
                }
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else { break; };
                    match cmd {
                        SessionCmd::Stop => {
                            if cfg.view_mode == "reader" {
                                let _ = dispatch_cdp(
                                    &mut sink,
                                    &mut next_id,
                                    &mut pending,
                                    "Runtime.evaluate",
                                    serde_json::json!({ "expression": "window.__p2pcliReaderStop && window.__p2pcliReaderStop()", "returnByValue": false }),
                                    PendingAction::None,
                                    1000,
                                ).await;
                            }
                            break;
                        }
                        SessionCmd::FrameAck => pace.ack(&client_tx),
                        SessionCmd::SetMode(mode, reply_tx) => {
                            let target_mode = if mode == "reader" { "reader" } else { "screen" };
                            if target_mode != cfg.view_mode {
                                cfg.view_mode = target_mode.into();
                                if cfg.view_mode == "reader" {
                                    let _ = enter_reader_mode(
                                        &mut sink,
                                        &mut next_id,
                                        &mut pending,
                                        &mut screencast_running,
                                        &mut runtime_enabled,
                                        &mut watchdog_due,
                                        &mut still_crisp_due,
                                    ).await;
                                } else {
                                    let _ = exit_reader_mode(
                                        &cfg,
                                        &mut sink,
                                        &mut next_id,
                                        &mut pending,
                                        &mut screencast_running,
                                        &mut last_frame_hash,
                                        &mut pace,
                                        &mut watchdog_armed_at,
                                        &mut watchdog_due,
                                        &mut still_crisp_due,
                                        &mut reader_reinject_due,
                                    ).await;
                                }
                            } else if cfg.view_mode == "reader" {
                                let _ = dispatch_cdp(
                                    &mut sink,
                                    &mut next_id,
                                    &mut pending,
                                    "Runtime.evaluate",
                                    serde_json::json!({
                                        "expression": "typeof window.__p2pcliReaderSync === 'function' ? (window.__p2pcliReaderSync(), 'ok') : 'missing'",
                                        "returnByValue": true
                                    }),
                                    PendingAction::ReaderCheckSync,
                                    2500,
                                ).await;
                            }
                            let _ = reply_tx.send(cfg.to_json());
                        }
                        SessionCmd::SetConfig(patch, reply_tx) => {
                            let prev_mode = cfg.view_mode.clone();
                            let stream_changed = cfg.apply_patch(&patch);
                            if cfg.view_mode != prev_mode {
                                if cfg.view_mode == "reader" {
                                    let _ = enter_reader_mode(
                                        &mut sink,
                                        &mut next_id,
                                        &mut pending,
                                        &mut screencast_running,
                                        &mut runtime_enabled,
                                        &mut watchdog_due,
                                        &mut still_crisp_due,
                                    ).await;
                                } else {
                                    let _ = exit_reader_mode(
                                        &cfg,
                                        &mut sink,
                                        &mut next_id,
                                        &mut pending,
                                        &mut screencast_running,
                                        &mut last_frame_hash,
                                        &mut pace,
                                        &mut watchdog_armed_at,
                                        &mut watchdog_due,
                                        &mut still_crisp_due,
                                        &mut reader_reinject_due,
                                    ).await;
                                }
                            } else if stream_changed {
                                if screencast_running {
                                    let _ = dispatch_cdp(&mut sink, &mut next_id, &mut pending, "Page.stopScreencast", serde_json::json!({}), PendingAction::None, 2000).await;
                                    screencast_running = false;
                                }
                                pace.pending_packet = None;
                                pace.last_frame_at = None;
                                last_frame_hash = None;
                                if cfg.resize_mode == "window" {
                                    let _ = dispatch_cdp(&mut sink, &mut next_id, &mut pending, "Emulation.clearDeviceMetricsOverride", serde_json::json!({}), PendingAction::None, 2000).await;
                                    let _ = core.set_window_bounds_for_target(&ep, &target_id, cfg.width, cfg.height, false, false).await;
                                } else {
                                    let _ = core.set_window_bounds_for_target(&ep, &target_id, cfg.width, cfg.height, false, true).await;
                                    let _ = dispatch_cdp(
                                        &mut sink,
                                        &mut next_id,
                                        &mut pending,
                                        "Emulation.setDeviceMetricsOverride",
                                        serde_json::json!({
                                            "width": cfg.width,
                                            "height": cfg.height,
                                            "deviceScaleFactor": cfg.dpr,
                                            "mobile": false,
                                        }),
                                        PendingAction::None,
                                        4000,
                                    ).await;
                                }
                                if cfg.view_mode != "reader" {
                                    if dispatch_cdp(&mut sink, &mut next_id, &mut pending, "Page.startScreencast", cfg.screencast_params(), PendingAction::None, 4000).await {
                                        screencast_running = true;
                                    }
                                    schedule_watchdog(&cfg, &mut watchdog_armed_at, &mut watchdog_due);
                                    schedule_still_crisp(&cfg, &mut still_crisp_due);
                                }
                            } else {
                                if !cfg.anti_occlusion {
                                    watchdog_due = None;
                                }
                                if !cfg.still_crisp {
                                    still_crisp_due = None;
                                }
                            }
                            let _ = reply_tx.send(cfg.to_json());
                        }
                        SessionCmd::Mouse(ev) => {
                            let action = ev.get("action").and_then(|x| x.as_str()).unwrap_or("");
                            if action != "mouseMoved" {
                                schedule_watchdog(&cfg, &mut watchdog_armed_at, &mut watchdog_due);
                                schedule_still_crisp(&cfg, &mut still_crisp_due);
                            }
                            let x = ev.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i64;
                            let y = ev.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as i64;
                            let modifiers = ev.get("modifiers").and_then(|v| v.as_u64()).unwrap_or(0);
                            let mut params = serde_json::json!({
                                "type": action,
                                "x": x,
                                "y": y,
                                "modifiers": modifiers,
                            });
                            if action == "mouseWheel" {
                                params["deltaX"] = serde_json::json!(ev.get("deltaX").and_then(|v| v.as_f64()).unwrap_or(0.0));
                                params["deltaY"] = serde_json::json!(ev.get("deltaY").and_then(|v| v.as_f64()).unwrap_or(0.0));
                            } else {
                                params["button"] = serde_json::json!(ev.get("button").and_then(|v| v.as_str()).unwrap_or("none"));
                                params["buttons"] = serde_json::json!(ev.get("buttons").and_then(|v| v.as_u64()).unwrap_or(0));
                                if action == "mousePressed" || action == "mouseReleased" {
                                    let cc = ev.get("clickCount").and_then(|v| v.as_u64()).unwrap_or(1).max(1);
                                    params["clickCount"] = serde_json::json!(cc);
                                }
                            }
                            if !dispatch_cdp(&mut sink, &mut next_id, &mut pending, "Input.dispatchMouseEvent", params, PendingAction::None, 3000).await {
                                break;
                            }
                            if action == "mouseMoved" && !cfg.weak_net_throttle && cursor_probe_due.is_none() {
                                cursor_probe_due = Some((Instant::now() + Duration::from_millis(120), x, y));
                            } else if action == "mouseReleased" && cfg.auto_clipboard {
                                mac_clip_sync_due = Some(Instant::now() + Duration::from_millis(150));
                            }
                        }
                        SessionCmd::Key(ev) => {
                            schedule_watchdog(&cfg, &mut watchdog_armed_at, &mut watchdog_due);
                            schedule_still_crisp(&cfg, &mut still_crisp_due);
                            if let Ok(parsed) = serde_json::from_value::<KeyInputMsg>(ev) {
                                let mapped = map_win_shortcut_to_mac(&parsed);
                                let copy_sel = mapped.copy_selection;
                                let sync_after = mapped.sync_clipboard_after;
                                if let Ok(val) = serde_json::to_value(&mapped) {
                                    if !dispatch_cdp(&mut sink, &mut next_id, &mut pending, "Input.dispatchKeyEvent", val, PendingAction::None, 3000).await {
                                        break;
                                    }
                                    if copy_sel {
                                        let _ = dispatch_cdp(
                                            &mut sink,
                                            &mut next_id,
                                            &mut pending,
                                            "Runtime.evaluate",
                                            serde_json::json!({
                                                "expression": "window.getSelection ? String(window.getSelection().toString() || \"\") : \"\"",
                                                "returnByValue": true,
                                            }),
                                            PendingAction::CopySelection { use_os_fallback: cfg.auto_clipboard },
                                            2500,
                                        ).await;
                                    } else if sync_after && cfg.auto_clipboard {
                                        mac_clip_sync_due = Some(Instant::now() + Duration::from_millis(150));
                                    }
                                }
                            }
                        }
                        SessionCmd::InsertText(text) => {
                            if !text.is_empty() {
                                schedule_watchdog(&cfg, &mut watchdog_armed_at, &mut watchdog_due);
                                schedule_still_crisp(&cfg, &mut still_crisp_due);
                                if !dispatch_cdp(&mut sink, &mut next_id, &mut pending, "Input.insertText", serde_json::json!({ "text": text }), PendingAction::None, 3000).await {
                                    break;
                                }
                            }
                        }
                        SessionCmd::CopySelection => {
                            let _ = dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Runtime.evaluate",
                                serde_json::json!({
                                    "expression": "window.getSelection ? String(window.getSelection().toString() || \"\") : \"\"",
                                    "returnByValue": true,
                                }),
                                PendingAction::CopySelection { use_os_fallback: cfg.auto_clipboard },
                                2500,
                            ).await;
                        }
                        SessionCmd::PasteImage(ev) => {
                            let paste_id = ev
                                .get("pasteId")
                                .and_then(|x| x.as_str())
                                .unwrap_or("")
                                .to_string();
                            let b64 = ev.get("dataBase64").and_then(|x| x.as_str()).unwrap_or("");
                            if !b64.is_empty() {
                                schedule_watchdog(&cfg, &mut watchdog_armed_at, &mut watchdog_due);
                                schedule_still_crisp(&cfg, &mut still_crisp_due);
                                let mime = ev.get("mimeType").and_then(|x| x.as_str()).unwrap_or("image/png");
                                let name = ev.get("fileName").and_then(|x| x.as_str()).unwrap_or("clipboard.png");
                                let safe_mime = serde_json::to_string(mime).unwrap_or_else(|_| "\"image/png\"".into());
                                let safe_name = serde_json::to_string(name).unwrap_or_else(|_| "\"clipboard.png\"".into());
                                let safe_data = serde_json::to_string(b64).unwrap_or_else(|_| "\"\"".into());
                                let expression = format!(
                                    "(async () => {{ \
                                      if (typeof window.__p2pcliReaderPasteImage === 'function') {{ \
                                        return await window.__p2pcliReaderPasteImage({safe_data}, {safe_mime}, {safe_name}); \
                                      }} \
                                      try {{ \
                                        const dlg = document.querySelector('[role=\"dialog\"], [role=\"alertdialog\"], mat-dialog-container'); \
                                        if (dlg && dlg.getBoundingClientRect().width > 0 && dlg.getBoundingClientRect().height > 0 && (dlg.innerText || '').trim().length >= 4) {{ \
                                          return JSON.stringify({{ ok: false, status: 'dialog_required', dialogText: (dlg.innerText || '').trim().slice(0, 160) }}); \
                                        }} \
                                        const b64 = {safe_data}; \
                                        const bin = atob(b64); \
                                        const bytes = new Uint8Array(bin.length); \
                                        for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i); \
                                        const file = new File([bytes], {safe_name}, {{ type: {safe_mime} }}); \
                                        const dt = new DataTransfer(); \
                                        dt.items.add(file); \
                                        const target = document.querySelector('.text-input-field[xapfileselectordropzone], .text-input-field, rich-textarea .ql-editor') || document.activeElement || document.body; \
                                        const ev = new ClipboardEvent('paste', {{ clipboardData: dt, bubbles: true, cancelable: true }}); \
                                        target.dispatchEvent(ev); \
                                        return JSON.stringify({{ ok: true, status: 'dispatched' }}); \
                                      }} catch (e) {{ \
                                        return JSON.stringify({{ ok: false, status: 'error', reason: String(e) }}); \
                                      }} \
                                    }})()"
                                );
                                let _ = dispatch_cdp(
                                    &mut sink,
                                    &mut next_id,
                                    &mut pending,
                                    "Runtime.evaluate",
                                    serde_json::json!({
                                        "expression": expression,
                                        "awaitPromise": true,
                                        "returnByValue": true
                                    }),
                                    PendingAction::PasteImageResult { paste_id },
                                    7500,
                                ).await;
                            } else if !paste_id.is_empty() {
                                let _ = client_tx.send(Message::Text(
                                    serde_json::json!({
                                        "type": "pasteImageResult",
                                        "pasteId": paste_id,
                                        "ok": false,
                                        "status": "error",
                                        "reason": "empty_image_data"
                                    }).to_string().into(),
                                ));
                            }
                        }
                        SessionCmd::Reload => {
                            last_frame_hash = None;
                            schedule_watchdog(&cfg, &mut watchdog_armed_at, &mut watchdog_due);
                            let _ = dispatch_cdp(&mut sink, &mut next_id, &mut pending, "Page.reload", serde_json::json!({}), PendingAction::None, 5000).await;
                        }
                        SessionCmd::Navigate(raw_url, reply_tx) => {
                            let Some(norm) = normalize_web_url(&raw_url) else {
                                let _ = reply_tx.send(Err(anyhow!("仅允许打开 http:// 或 https:// 网页")));
                                continue;
                            };
                            last_frame_hash = None;
                            schedule_watchdog(&cfg, &mut watchdog_armed_at, &mut watchdog_due);
                            let _ = dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Page.navigate",
                                serde_json::json!({ "url": norm }),
                                PendingAction::AckNav(reply_tx),
                                6000,
                            ).await;
                        }
                        SessionCmd::ReaderSync => {
                            if cfg.view_mode == "reader" {
                                let _ = dispatch_cdp(
                                    &mut sink,
                                    &mut next_id,
                                    &mut pending,
                                    "Runtime.evaluate",
                                    serde_json::json!({
                                        "expression": "typeof window.__p2pcliReaderSync === 'function' ? (window.__p2pcliReaderSync(), 'ok') : 'missing'",
                                        "returnByValue": true
                                    }),
                                    PendingAction::ReaderCheckSync,
                                    2500,
                                ).await;
                            }
                        }
                        SessionCmd::ReaderSend { send_id, text, allow_empty } => {
                            if text.is_empty() && !allow_empty {
                                let _ = client_tx.send(Message::Text(
                                    serde_json::json!({
                                        "type": "readerSendAck",
                                        "sendId": send_id,
                                        "ok": false,
                                        "reason": "empty_text"
                                    }).to_string().into(),
                                ));
                            } else {
                                let clear_existing = !text.is_empty();
                                let expr = format!(
                                    "window.__p2pcliReaderFocusInput ? window.__p2pcliReaderFocusInput({clear_existing}) : '{{\"ok\":false,\"reason\":\"probe_missing\"}}'"
                                );
                                let _ = dispatch_cdp(
                                    &mut sink,
                                    &mut next_id,
                                    &mut pending,
                                    "Runtime.evaluate",
                                    serde_json::json!({
                                        "expression": expr,
                                        "returnByValue": true
                                    }),
                                    PendingAction::ReaderFocusBeforeInsert { send_id, text, allow_empty },
                                    3000,
                                ).await;
                            }
                        }
                        SessionCmd::ReaderStopGen => {
                            let _ = dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Runtime.evaluate",
                                serde_json::json!({
                                    "expression": "window.__p2pcliReaderStopGen && window.__p2pcliReaderStopGen()",
                                    "returnByValue": false
                                }),
                                PendingAction::None,
                                2000,
                            ).await;
                        }
                        SessionCmd::ReaderSelectConv(href) => {
                            let safe_href = serde_json::to_string(&href).unwrap_or_else(|_| "\"\"".into());
                            let _ = dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Runtime.evaluate",
                                serde_json::json!({
                                    "expression": format!("window.__p2pcliReaderSelectConv && window.__p2pcliReaderSelectConv({safe_href})"),
                                    "returnByValue": false
                                }),
                                PendingAction::None,
                                3000,
                            ).await;
                            reader_resync_due = Some(Instant::now() + Duration::from_millis(500));
                        }
                        SessionCmd::ReaderNewChat => {
                            let _ = dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Runtime.evaluate",
                                serde_json::json!({
                                    "expression": "window.__p2pcliReaderNewChatInPlace && window.__p2pcliReaderNewChatInPlace()",
                                    "returnByValue": false
                                }),
                                PendingAction::None,
                                3000,
                            ).await;
                            reader_resync_due = Some(Instant::now() + Duration::from_millis(500));
                        }
                        SessionCmd::ReaderFetchImage { req_id, img_id, max_width } => {
                            let safe_id = serde_json::to_string(&img_id).unwrap_or_else(|_| "\"\"".into());
                            let expr = match max_width {
                                Some(mw) => format!("window.__p2pcliReaderPrepareImage ? window.__p2pcliReaderPrepareImage({safe_id}, {mw}) : '{{\"error\":\"probe_missing\"}}'"),
                                None => format!("window.__p2pcliReaderPrepareImage ? window.__p2pcliReaderPrepareImage({safe_id}) : '{{\"error\":\"probe_missing\"}}'"),
                            };
                            let _ = dispatch_cdp(
                                &mut sink,
                                &mut next_id,
                                &mut pending,
                                "Runtime.evaluate",
                                serde_json::json!({
                                    "expression": expr,
                                    "returnByValue": true
                                }),
                                PendingAction::ReaderPrepareImage { req_id, img_id },
                                6000,
                            ).await;
                        }
                    }
                }
                maybe_ws = stream.next() => {
                    let Some(Ok(ws_msg)) = maybe_ws else {
                        let _ = client_tx.send(Message::Text(
                            serde_json::json!({ "type": "targetClosed", "targetId": target_id }).to_string().into(),
                        ));
                        break;
                    };
                    match ws_msg {
                        Message::Text(text) => {
                            let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                                continue;
                            };
                            if let Some(id) = v.get("id").and_then(|x| x.as_u64()) {
                                if let Some(call) = pending.remove(&id) {
                                    let is_err = v.get("error").is_some();
                                    let err_msg = v
                                        .get("error")
                                        .and_then(|e| e.get("message"))
                                        .and_then(|m| m.as_str())
                                        .unwrap_or("CDP 调用失败")
                                        .to_string();
                                    let result = v.get("result");
                                    match call.action {
                                        PendingAction::FallbackCapture { w, h, fmt, flags } => {
                                            capture_in_flight = false;
                                            if !is_err
                                                && let Some(b64) = result.and_then(|r| r.get("data")).and_then(|d| d.as_str())
                                                && let Ok(bytes) = decode_b64.decode(b64)
                                            {
                                                pace.any_frame_received = true;
                                                pace.last_frame_at = Some(Instant::now());
                                                let hsh = blake3::hash(&bytes);
                                                if last_frame_hash != Some(hsh) {
                                                    last_frame_hash = Some(hsh);
                                                    let pkt = encode_frame_packet(&fmt, w, h, flags, &bytes);
                                                    pace.emit(pkt, flags, &client_tx);
                                                }
                                            }
                                        }
                                        PendingAction::CursorProbe => {
                                            if !is_err
                                                && let Some(cursor) = result.and_then(|r| r.get("result")).and_then(|r| r.get("value")).and_then(|x| x.as_str())
                                                && cursor != last_cursor_style
                                            {
                                                last_cursor_style = cursor.to_string();
                                                let _ = client_tx.send(Message::Text(
                                                    serde_json::json!({ "type": "cursor", "cursor": cursor }).to_string().into(),
                                                ));
                                            }
                                        }
                                        PendingAction::CopySelection { use_os_fallback } => {
                                            let selected = if !is_err {
                                                result
                                                    .and_then(|r| r.get("result"))
                                                    .and_then(|r| r.get("value"))
                                                    .and_then(|x| x.as_str())
                                                    .unwrap_or("")
                                                    .to_string()
                                            } else {
                                                String::new()
                                            };
                                            if !selected.is_empty() {
                                                let _ = client_tx.send(Message::Text(
                                                    serde_json::json!({ "type": "clipboard", "text": selected }).to_string().into(),
                                                ));
                                            } else if use_os_fallback {
                                                mac_clip_sync_due = Some(Instant::now() + Duration::from_millis(80));
                                            }
                                        }
                                        PendingAction::AckNav(tx) => {
                                            if is_err {
                                                let _ = tx.send(Err(anyhow!("{err_msg}")));
                                            } else {
                                                let _ = tx.send(Ok(()));
                                            }
                                        }
                                        PendingAction::ReaderCheckSync => {
                                            let val = result.and_then(|r| r.get("result")).and_then(|r| r.get("value")).and_then(|x| x.as_str());
                                            if (is_err || val == Some("missing")) && cfg.view_mode == "reader" {
                                                let _ = enter_reader_mode(
                                                    &mut sink,
                                                    &mut next_id,
                                                    &mut pending,
                                                    &mut screencast_running,
                                                    &mut runtime_enabled,
                                                    &mut watchdog_due,
                                                    &mut still_crisp_due,
                                                ).await;
                                            }
                                        }
                                        PendingAction::PasteImageResult { paste_id } => {
                                            let has_exc = result.and_then(|r| r.get("exceptionDetails")).is_some();
                                            let raw_json = result
                                                .and_then(|r| r.get("result"))
                                                .and_then(|r| r.get("value"))
                                                .and_then(|x| x.as_str())
                                                .unwrap_or("{}");
                                            let parsed: serde_json::Value = serde_json::from_str(raw_json).unwrap_or_default();
                                            let ok = !is_err
                                                && !has_exc
                                                && parsed.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                                            let status = parsed
                                                .get("status")
                                                .and_then(|x| x.as_str())
                                                .unwrap_or(if is_err || has_exc {
                                                    "error"
                                                } else if ok {
                                                    "attached"
                                                } else {
                                                    "rejected"
                                                });
                                            let count = parsed.get("count").and_then(|x| x.as_u64()).unwrap_or(0);
                                            let dialog_text = parsed.get("dialogText").and_then(|x| x.as_str());
                                            let reason = parsed
                                                .get("reason")
                                                .and_then(|x| x.as_str())
                                                .or_else(|| (is_err || has_exc).then_some(err_msg.as_str()));
                                            let mut out = serde_json::json!({
                                                "type": "pasteImageResult",
                                                "pasteId": paste_id,
                                                "ok": ok,
                                                "status": status,
                                                "count": count,
                                            });
                                            if let Some(dt) = dialog_text {
                                                out["dialogText"] = serde_json::json!(dt);
                                            }
                                            if let Some(r) = reason {
                                                out["reason"] = serde_json::json!(r);
                                            }
                                            let _ = client_tx.send(Message::Text(out.to_string().into()));
                                        }
                                        PendingAction::ReaderFocusBeforeInsert { send_id, text, allow_empty } => {
                                            let has_exc = result.and_then(|r| r.get("exceptionDetails")).is_some();
                                            let raw_json = result
                                                .and_then(|r| r.get("result"))
                                                .and_then(|r| r.get("value"))
                                                .and_then(|x| x.as_str())
                                                .unwrap_or("{}");
                                            let parsed: serde_json::Value = serde_json::from_str(raw_json).unwrap_or_default();
                                            if !is_err && !has_exc && parsed.get("ok").and_then(|x| x.as_bool()) == Some(true) {
                                                let before_turns = parsed.get("beforeTurns").and_then(|x| x.as_i64()).unwrap_or(-1);
                                                if !text.is_empty() {
                                                    let _ = dispatch_cdp(
                                                        &mut sink,
                                                        &mut next_id,
                                                        &mut pending,
                                                        "Input.insertText",
                                                        serde_json::json!({ "text": text }),
                                                        PendingAction::None,
                                                        3000,
                                                    ).await;
                                                }
                                                reader_click_send_due = Some((
                                                    Instant::now() + Duration::from_millis(80),
                                                    send_id,
                                                    before_turns,
                                                    allow_empty,
                                                ));
                                            } else {
                                                let reason = parsed
                                                    .get("reason")
                                                    .and_then(|x| x.as_str())
                                                    .unwrap_or(if is_err || has_exc { "cdp_error" } else { "input_not_found" });
                                                let mut ack = serde_json::json!({
                                                    "type": "readerSendAck",
                                                    "sendId": send_id,
                                                    "ok": false,
                                                    "reason": reason,
                                                });
                                                if let Some(dt) = parsed.get("dialogText").and_then(|x| x.as_str()) {
                                                    ack["dialogText"] = serde_json::json!(dt);
                                                }
                                                let _ = client_tx.send(Message::Text(ack.to_string().into()));
                                                if reason != "dialog_open" {
                                                    let _ = client_tx.send(Message::Text(
                                                        serde_json::json!({ "type": "error", "message": "目前页面未找到对话输入框，请切换「完整画面」操作" }).to_string().into(),
                                                    ));
                                                }
                                            }
                                        }
                                        PendingAction::ReaderAfterClickSend { send_id, before_turns, allow_empty } => {
                                            let has_exc = result.and_then(|r| r.get("exceptionDetails")).is_some();
                                            let raw_json = result
                                                .and_then(|r| r.get("result"))
                                                .and_then(|r| r.get("value"))
                                                .and_then(|x| x.as_str())
                                                .unwrap_or("{}");
                                            let parsed: serde_json::Value = serde_json::from_str(raw_json).unwrap_or_default();
                                            let ok_or_clicked = !is_err
                                                && !has_exc
                                                && (parsed.get("ok").and_then(|x| x.as_bool()) == Some(true)
                                                    || parsed.get("clicked").and_then(|x| x.as_bool()) == Some(true));
                                            if ok_or_clicked {
                                                let _ = client_tx.send(Message::Text(
                                                    serde_json::json!({
                                                        "type": "readerSendAck",
                                                        "sendId": send_id,
                                                        "ok": true,
                                                    }).to_string().into(),
                                                ));
                                                reader_resync_due = Some(Instant::now() + Duration::from_millis(350));
                                            } else if parsed.get("fallbackEnter").and_then(|x| x.as_bool()) == Some(true) {
                                                let _ = dispatch_cdp(
                                                    &mut sink,
                                                    &mut next_id,
                                                    &mut pending,
                                                    "Input.dispatchKeyEvent",
                                                    serde_json::json!({
                                                        "type": "keyDown",
                                                        "key": "Enter",
                                                        "code": "Enter",
                                                        "windowsVirtualKeyCode": 13,
                                                        "nativeVirtualKeyCode": 13,
                                                        "text": "\r",
                                                        "unmodifiedText": "\r",
                                                    }),
                                                    PendingAction::None,
                                                    2000,
                                                ).await;
                                                let _ = dispatch_cdp(
                                                    &mut sink,
                                                    &mut next_id,
                                                    &mut pending,
                                                    "Input.dispatchKeyEvent",
                                                    serde_json::json!({
                                                        "type": "keyUp",
                                                        "key": "Enter",
                                                        "code": "Enter",
                                                        "windowsVirtualKeyCode": 13,
                                                        "nativeVirtualKeyCode": 13,
                                                    }),
                                                    PendingAction::None,
                                                    2000,
                                                ).await;
                                                reader_verify_send_due = Some((
                                                    Instant::now() + Duration::from_millis(120),
                                                    send_id,
                                                    before_turns,
                                                    allow_empty,
                                                ));
                                            } else {
                                                let reason = parsed
                                                    .get("reason")
                                                    .and_then(|x| x.as_str())
                                                    .unwrap_or(if is_err || has_exc { "cdp_error" } else { "send_failed" });
                                                let mut ack = serde_json::json!({
                                                    "type": "readerSendAck",
                                                    "sendId": send_id,
                                                    "ok": false,
                                                    "reason": reason,
                                                });
                                                if let Some(dt) = parsed.get("dialogText").and_then(|x| x.as_str()) {
                                                    ack["dialogText"] = serde_json::json!(dt);
                                                }
                                                let _ = client_tx.send(Message::Text(ack.to_string().into()));
                                                reader_resync_due = Some(Instant::now() + Duration::from_millis(350));
                                            }
                                        }
                                        PendingAction::ReaderVerifySend { send_id } => {
                                            let has_exc = result.and_then(|r| r.get("exceptionDetails")).is_some();
                                            let raw_json = result
                                                .and_then(|r| r.get("result"))
                                                .and_then(|r| r.get("value"))
                                                .and_then(|x| x.as_str())
                                                .unwrap_or("{}");
                                            let parsed: serde_json::Value = serde_json::from_str(raw_json).unwrap_or_default();
                                            let ok = !is_err
                                                && !has_exc
                                                && parsed.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
                                            let reason = parsed
                                                .get("reason")
                                                .and_then(|x| x.as_str())
                                                .unwrap_or(if is_err || has_exc { "cdp_error" } else if ok { "ok" } else { "send_not_confirmed" });
                                            let mut ack = serde_json::json!({
                                                "type": "readerSendAck",
                                                "sendId": send_id,
                                                "ok": ok,
                                                "reason": reason,
                                            });
                                            if let Some(dt) = parsed.get("dialogText").and_then(|x| x.as_str()) {
                                                ack["dialogText"] = serde_json::json!(dt);
                                            }
                                            let _ = client_tx.send(Message::Text(ack.to_string().into()));
                                            reader_resync_due = Some(Instant::now() + Duration::from_millis(350));
                                        }
                                        PendingAction::ReaderPrepareImage { req_id, img_id } => {
                                            let has_exc = result.and_then(|r| r.get("exceptionDetails")).is_some();
                                            if is_err || has_exc {
                                                let _ = client_tx.send(Message::Text(
                                                    serde_json::json!({ "type": "readerImage", "reqId": req_id, "imgId": img_id, "error": err_msg }).to_string().into(),
                                                ));
                                            } else {
                                                let raw_json = result.and_then(|r| r.get("result")).and_then(|r| r.get("value")).and_then(|x| x.as_str()).unwrap_or("{}");
                                                let parsed: serde_json::Value = serde_json::from_str(raw_json).unwrap_or_default();
                                                if let Some(err) = parsed.get("error").and_then(|x| x.as_str()) {
                                                    let mut out = serde_json::json!({ "type": "readerImage", "reqId": req_id, "imgId": img_id, "error": err });
                                                    if let Some(retryable) = parsed.get("retryable").and_then(|x| x.as_bool()) {
                                                        out["retryable"] = serde_json::json!(retryable);
                                                    }
                                                    let _ = client_tx.send(Message::Text(out.to_string().into()));
                                                } else if let Some(data_url) = parsed.get("dataUrl").and_then(|x| x.as_str()) {
                                                    let approx_bytes = data_url
                                                        .split_once(',')
                                                        .map(|(_, b64)| b64.len() * 3 / 4)
                                                        .unwrap_or(data_url.len());
                                                    let mut out = serde_json::json!({
                                                        "type": "readerImage",
                                                        "reqId": req_id,
                                                        "imgId": img_id,
                                                        "dataUrl": data_url,
                                                        "bytes": approx_bytes,
                                                    });
                                                    for field in ["width", "height", "naturalWidth", "naturalHeight", "isFullRes"] {
                                                        if let Some(val) = parsed.get(field) && !val.is_null() {
                                                            out[field] = val.clone();
                                                        }
                                                    }
                                                    let _ = client_tx.send(Message::Text(out.to_string().into()));
                                                } else if parsed.get("needClip").and_then(|x| x.as_bool()) == Some(true)
                                                    && let Some(clip) = parsed.get("clip").cloned()
                                                {
                                                    let prev_top = parsed.get("prevScrollTop").and_then(|x| x.as_f64()).unwrap_or(0.0);
                                                    let is_win = parsed.get("isWindowScroll").and_then(|x| x.as_bool()).unwrap_or(false);
                                                    let _ = dispatch_cdp(
                                                        &mut sink,
                                                        &mut next_id,
                                                        &mut pending,
                                                        "Page.captureScreenshot",
                                                        serde_json::json!({ "format": "webp", "quality": 78, "clip": clip }),
                                                        PendingAction::ReaderCaptureImage {
                                                            req_id,
                                                            img_id,
                                                            prev_scroll_top: prev_top,
                                                            is_window_scroll: is_win,
                                                        },
                                                        5000,
                                                    ).await;
                                                } else {
                                                    let _ = client_tx.send(Message::Text(
                                                        serde_json::json!({ "type": "readerImage", "reqId": req_id, "imgId": img_id, "error": "无法读取图片" }).to_string().into(),
                                                    ));
                                                }
                                            }
                                        }
                                        PendingAction::ReaderCaptureImage { req_id, img_id, prev_scroll_top, is_window_scroll } => {
                                            let _ = dispatch_cdp(
                                                &mut sink,
                                                &mut next_id,
                                                &mut pending,
                                                "Runtime.evaluate",
                                                serde_json::json!({
                                                    "expression": format!("window.__p2pcliReaderRestoreScroll && window.__p2pcliReaderRestoreScroll({prev_scroll_top}, {is_window_scroll})"),
                                                    "returnByValue": false
                                                }),
                                                PendingAction::None,
                                                2000,
                                            ).await;
                                            if !is_err
                                                && let Some(b64) = result.and_then(|r| r.get("data")).and_then(|d| d.as_str())
                                            {
                                                let data_url = format!("data:image/webp;base64,{b64}");
                                                let approx_bytes = b64.len() * 3 / 4;
                                                let _ = client_tx.send(Message::Text(
                                                    serde_json::json!({ "type": "readerImage", "reqId": req_id, "imgId": img_id, "dataUrl": data_url, "bytes": approx_bytes }).to_string().into(),
                                                ));
                                            } else {
                                                let _ = client_tx.send(Message::Text(
                                                    serde_json::json!({ "type": "readerImage", "reqId": req_id, "imgId": img_id, "error": err_msg }).to_string().into(),
                                                ));
                                            }
                                        }
                                        PendingAction::None => {}
                                    }
                                }
                                continue;
                            }

                            let method = v.get("method").and_then(|x| x.as_str()).unwrap_or("");
                            if method == "Runtime.bindingCalled"
                                && cfg.view_mode == "reader"
                                && let Some(params) = v.get("params")
                                && params.get("name").and_then(|x| x.as_str()) == Some("__p2pcliReaderPush")
                                && let Some(payload) = params.get("payload").and_then(|x| x.as_str())
                            {
                                let (pkt, _) = encode_reader_packet(payload.as_bytes());
                                let _ = client_tx.send(Message::Binary(pkt.into()));
                            } else if method == "Page.screencastFrame"
                                && cfg.view_mode != "reader"
                                && let Some(params) = v.get("params")
                            {
                                if let Some(sid) = params.get("sessionId").cloned() {
                                    let _ = dispatch_cdp(
                                        &mut sink,
                                        &mut next_id,
                                        &mut pending,
                                        "Page.screencastFrameAck",
                                        serde_json::json!({ "sessionId": sid }),
                                        PendingAction::None,
                                        2000,
                                    ).await;
                                }
                                let meta = params.get("metadata");
                                let fw = meta
                                    .and_then(|m| m.get("deviceWidth"))
                                    .and_then(|x| x.as_f64())
                                    .unwrap_or(f64::from(cfg.width))
                                    .round()
                                    .clamp(1.0, 65535.0) as u16;
                                let fh = meta
                                    .and_then(|m| m.get("deviceHeight"))
                                    .and_then(|x| x.as_f64())
                                    .unwrap_or(f64::from(cfg.height))
                                    .round()
                                    .clamp(1.0, 65535.0) as u16;
                                let size_matches = cfg.resize_mode != "emulate" || (fw == cfg.width && fh == cfg.height);
                                pace.any_frame_received = true;
                                if size_matches {
                                    pace.last_frame_at = Some(Instant::now());
                                    watchdog_due = None;
                                }
                                schedule_still_crisp(&cfg, &mut still_crisp_due);
                                if let Some(b64) = params.get("data").and_then(|x| x.as_str())
                                    && let Ok(bytes) = decode_b64.decode(b64)
                                {
                                    let hsh = blake3::hash(&bytes);
                                    if last_frame_hash != Some(hsh) {
                                        last_frame_hash = Some(hsh);
                                        let pkt = encode_frame_packet(&cfg.format, fw, fh, 0, &bytes);
                                        pace.emit(pkt, 0, &client_tx);
                                    }
                                }
                            } else if method == "Page.frameNavigated"
                                && let Some(frame) = v.get("params").and_then(|p| p.get("frame"))
                                && frame.get("parentId").is_none()
                            {
                                last_frame_hash = None;
                                let u = frame.get("url").and_then(|x| x.as_str()).unwrap_or("");
                                let _ = client_tx.send(Message::Text(
                                    serde_json::json!({ "type": "pageMeta", "url": u, "targetId": target_id }).to_string().into(),
                                ));
                                if cfg.view_mode == "reader" {
                                    reader_reinject_due = Some(Instant::now() + Duration::from_millis(500));
                                }
                            }
                        }
                        Message::Close(_) => {
                            let _ = client_tx.send(Message::Text(
                                serde_json::json!({ "type": "targetClosed", "targetId": target_id }).to_string().into(),
                            ));
                            break;
                        }
                        _ => {}
                    }
                }
            }
        }
        let _ = sink.close().await;
    }

    fn find_header_end(buf: &[u8]) -> Option<usize> {
        buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
    }

    struct HttpHead {
        method: String,
        path: String,
        query: String,
        host: String,
        origin: Option<String>,
        if_none_match: Option<String>,
        is_ws: bool,
    }

    fn parse_http_head(raw: &[u8]) -> Result<HttpHead> {
        let text = std::str::from_utf8(raw).context("HTTP 请求头不是合法 UTF-8")?;
        let mut lines = text.split("\r\n");
        let req_line = lines.next().ok_or_else(|| anyhow!("缺少 HTTP 请求行"))?;
        let mut parts = req_line.split_whitespace();
        let method = parts.next().ok_or_else(|| anyhow!("缺少 HTTP 方法"))?.to_ascii_uppercase();
        let target = parts.next().ok_or_else(|| anyhow!("缺少 HTTP 路径"))?;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));

        let mut host = String::new();
        let mut origin: Option<String> = None;
        let mut if_none_match: Option<String> = None;
        let mut is_ws = false;
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                let name = name.trim();
                let value = value.trim();
                if name.eq_ignore_ascii_case("host") {
                    host = value.to_string();
                } else if name.eq_ignore_ascii_case("origin") {
                    origin = Some(value.to_string());
                } else if name.eq_ignore_ascii_case("if-none-match") {
                    if_none_match = Some(value.to_string());
                } else if name.eq_ignore_ascii_case("upgrade") && value.eq_ignore_ascii_case("websocket") {
                    is_ws = true;
                }
            }
        }
        Ok(HttpHead {
            method,
            path: path.to_string(),
            query: query.to_string(),
            host,
            origin,
            if_none_match,
            is_ws,
        })
    }

    fn compute_etag(body: &[u8]) -> String {
        let hash = blake3::hash(body);
        let hex = hash.to_hex();
        format!("\"{}\"", &hex[..16])
    }

    fn etag_matches(if_none_match: Option<&str>, etag: &str) -> bool {
        let Some(raw) = if_none_match else {
            return false;
        };
        raw.split(',').any(|part| {
            let t = part.trim().trim_start_matches("W/");
            t == "*" || t == etag
        })
    }

    async fn write_static_asset_response<S: AsyncWrite + Unpin>(
        stream: &mut S,
        content_type: &str,
        body: &[u8],
        if_none_match: Option<&str>,
        head_only: bool,
    ) -> Result<()> {
        let etag = compute_etag(body);
        if etag_matches(if_none_match, &etag) {
            let head = format!(
                "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nCache-Control: public, max-age=0, must-revalidate\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(head.as_bytes()).await?;
            stream.flush().await?;
            return Ok(());
        }
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nETag: {etag}\r\nCache-Control: public, max-age=0, must-revalidate\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        if !head_only && !body.is_empty() {
            stream.write_all(body).await?;
        }
        stream.flush().await?;
        Ok(())
    }

    async fn write_http_response<S: AsyncWrite + Unpin>(
        stream: &mut S,
        status: u16,
        reason: &str,
        content_type: &str,
        body: &[u8],
        head_only: bool,
    ) -> Result<()> {
        let head = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        if !head_only && !body.is_empty() {
            stream.write_all(body).await?;
        }
        stream.flush().await?;
        Ok(())
    }

    #[allow(clippy::result_large_err)]
    fn verify_ws_upgrade(req: &Request, resp: Response) -> std::result::Result<Response, ErrorResponse> {
        let host = req.headers().get("host").and_then(|v| v.to_str().ok()).unwrap_or("");
        let origin = req.headers().get("origin").and_then(|v| v.to_str().ok());
        if !is_allowed_host(host) || !is_allowed_origin(origin) {
            return Err(reject_ws(StatusCode::FORBIDDEN, "forbidden"));
        }
        Ok(resp)
    }

    fn reject_ws(code: StatusCode, reason: &str) -> ErrorResponse {
        let mut r = ErrorResponse::new(Some(reason.to_string()));
        *r.status_mut() = code;
        r
    }

    async fn handle_tcp_connection(core: ManagerCore, mut stream: TcpStream, listen_port: u16) {
        let mut buf = Vec::with_capacity(2048);
        let mut chunk = [0u8; 2048];
        let head_end = loop {
            if let Some(pos) = find_header_end(&buf) {
                break pos;
            }
            if buf.len() >= MAX_HTTP_HEADER_BYTES {
                let _ = write_http_response(&mut stream, 431, "Header Too Large", "text/plain; charset=utf-8", b"header too large", false).await;
                return;
            }
            let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk)).await else {
                return;
            };
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
        };

        let Ok(head) = parse_http_head(&buf[..head_end]) else {
            let _ = write_http_response(&mut stream, 400, "Bad Request", "application/json; charset=utf-8", b"{\"error\":\"bad request\"}", false).await;
            return;
        };

        if !is_allowed_host(&head.host) {
            let _ = write_http_response(&mut stream, 403, "Forbidden", "application/json; charset=utf-8", b"{\"error\":\"host not allowed\"}", false).await;
            return;
        }
        if !is_allowed_origin(head.origin.as_deref()) {
            let _ = write_http_response(&mut stream, 403, "Forbidden", "application/json; charset=utf-8", b"{\"error\":\"origin not allowed\"}", false).await;
            return;
        }

        if head.is_ws {
            if head.path == "/ws" {
                let prefixed = PrefixedStream::new(buf, stream);
                let Ok(ws) = tokio_tungstenite::accept_hdr_async(prefixed, verify_ws_upgrade).await else {
                    return;
                };
                serve_client_ws(core, ws).await;
                return;
            }
            if head.path == "/ws-ctrl" {
                let client_id = url::form_urlencoded::parse(head.query.as_bytes())
                    .find_map(|(k, v)| (k == "clientId").then(|| v.into_owned()))
                    .unwrap_or_default();
                let route = (!client_id.is_empty())
                    .then(|| core.ctrl_routes.lock().unwrap().get(&client_id).cloned())
                    .flatten();
                let Some(ctrl_tx) = route else {
                    let _ = write_http_response(&mut stream, 403, "Forbidden", "text/plain; charset=utf-8", b"invalid clientId", false).await;
                    return;
                };
                let prefixed = PrefixedStream::new(buf, stream);
                let Ok(ws) = tokio_tungstenite::accept_hdr_async(prefixed, verify_ws_upgrade).await else {
                    return;
                };
                serve_ctrl_ws(ctrl_tx, ws).await;
                return;
            }
            let _ = write_http_response(&mut stream, 404, "Not Found", "text/plain; charset=utf-8", b"not found", false).await;
            return;
        }

        let head_only = head.method == "HEAD";
        let inm = head.if_none_match.as_deref();
        if matches!(head.method.as_str(), "GET" | "HEAD") {
            match head.path.as_str() {
                "/" | "/index.html" => {
                    let _ = write_static_asset_response(&mut stream, "text/html; charset=utf-8", INDEX_HTML.as_bytes(), inm, head_only).await;
                }
                "/app.js" => {
                    let _ = write_static_asset_response(&mut stream, "application/javascript; charset=utf-8", APP_JS.as_bytes(), inm, head_only).await;
                }
                "/reader_ui.js" => {
                    let _ = write_static_asset_response(&mut stream, "application/javascript; charset=utf-8", READER_UI_JS.as_bytes(), inm, head_only).await;
                }
                "/style.css" => {
                    let _ = write_static_asset_response(&mut stream, "text/css; charset=utf-8", STYLE_CSS.as_bytes(), inm, head_only).await;
                }
                "/favicon.svg" => {
                    let _ = write_static_asset_response(&mut stream, "image/svg+xml", FAVICON_SVG.as_bytes(), inm, head_only).await;
                }
                "/api/health" => {
                    let ep = core.detect_cdp_endpoint(None).await;
                    let relay_st = core.relay_state.lock().unwrap().clone();
                    let body = serde_json::json!({
                        "ok": true,
                        "service": "p2pcli-web-window",
                        "version": VERSION,
                        "port": listen_port,
                        "cdpShare": {
                            "running": ep.running,
                            "upstreamConnected": ep.upstream_connected,
                            "backend": ep.backend,
                            "port": ep.port,
                            "noFocus": ep.no_focus,
                            "canTriggerRelay": ep.can_trigger_cdp_relay,
                            "detail": ep.detail,
                        },
                        "relayTrigger": relay_st,
                    })
                    .to_string();
                    let _ = write_http_response(&mut stream, 200, "OK", "application/json; charset=utf-8", body.as_bytes(), head_only).await;
                }
                "/api/targets" => {
                    let ep = core.detect_cdp_endpoint(None).await;
                    if !ep.running || !ep.upstream_connected {
                        let body = serde_json::json!({ "error": ep.detail, "targets": [] }).to_string();
                        let _ = write_http_response(&mut stream, 503, "Service Unavailable", "application/json; charset=utf-8", body.as_bytes(), head_only).await;
                        return;
                    }
                    match core.list_targets(&ep).await {
                        Ok(targets) => {
                            let arr: Vec<_> = targets.iter().map(TargetItem::to_json).collect();
                            let body = serde_json::json!({ "targets": arr }).to_string();
                            let _ = write_http_response(&mut stream, 200, "OK", "application/json; charset=utf-8", body.as_bytes(), head_only).await;
                        }
                        Err(e) => {
                            let body = serde_json::json!({ "error": format!("{e:#}"), "targets": [] }).to_string();
                            let _ = write_http_response(&mut stream, 503, "Service Unavailable", "application/json; charset=utf-8", body.as_bytes(), head_only).await;
                        }
                    }
                }
                _ => {
                    let _ = write_http_response(&mut stream, 404, "Not Found", "application/json; charset=utf-8", b"{\"error\":\"not found\"}", head_only).await;
                }
            }
            return;
        }

        if head.method == "POST" {
            if head.path == "/api/cdp/start" {
                let res = core.trigger_relay_start().await;
                let code = if res.get("pending").and_then(|x| x.as_bool()).unwrap_or(false) {
                    (202, "Accepted")
                } else {
                    (200, "OK")
                };
                let _ = write_http_response(&mut stream, code.0, code.1, "application/json; charset=utf-8", res.to_string().as_bytes(), false).await;
                return;
            }
            if head.path == "/api/cdp/use-managed" {
                core.daily.disabled.store(true, Ordering::SeqCst);
                core.daily.disconnect();
                let res = core.ensure_managed_browser().await;
                let body = match res {
                    Ok(_) => serde_json::json!({ "started": true }),
                    Err(msg) => serde_json::json!({ "started": false, "message": msg }),
                }
                .to_string();
                let _ = write_http_response(&mut stream, 200, "OK", "application/json; charset=utf-8", body.as_bytes(), false).await;
                return;
            }
            if head.path == "/api/window/wake" {
                let (ok, msg) = activate_remote_browser_window().await;
                let body = serde_json::json!({ "ok": ok, "message": msg }).to_string();
                let (code, reason) = if ok { (200, "OK") } else { (500, "Internal Server Error") };
                let _ = write_http_response(&mut stream, code, reason, "application/json; charset=utf-8", body.as_bytes(), false).await;
                return;
            }
        }

        let _ = write_http_response(&mut stream, 404, "Not Found", "application/json; charset=utf-8", b"{\"error\":\"not found\"}", false).await;
    }

    fn merge_json_opts(dst: &mut serde_json::Map<String, serde_json::Value>, src: &serde_json::Value) {
        let Some(obj) = src.as_object() else {
            return;
        };
        for (k, v) in obj {
            dst.insert(k.clone(), v.clone());
        }
    }

    struct CtrlRouteGuard {
        routes: Arc<StdMutex<HashMap<String, mpsc::UnboundedSender<serde_json::Value>>>>,
        id: String,
    }

    impl Drop for CtrlRouteGuard {
        fn drop(&mut self) {
            self.routes.lock().unwrap().remove(&self.id);
        }
    }

    async fn serve_ctrl_ws(ctrl_tx: mpsc::UnboundedSender<serde_json::Value>, ws: ClientWsStream) {
        let (mut sink, mut stream) = ws.split();
        while let Some(Ok(ws_msg)) = stream.next().await {
            match ws_msg {
                Message::Text(text) => {
                    let Ok(msg) = serde_json::from_str::<serde_json::Value>(&text) else {
                        continue;
                    };
                    if msg.get("type").and_then(|x| x.as_str()) == Some("ping") {
                        let ts = msg
                            .get("ts")
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!(crate::store::now_secs() * 1000));
                        let reply = serde_json::json!({ "type": "pong", "ts": ts, "channel": "ctrl" }).to_string();
                        if sink.send(Message::Text(reply.into())).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    if ctrl_tx.send(msg).is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = sink.close().await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn attach_target_for_client(
        core: &ManagerCore,
        out_tx: &mpsc::UnboundedSender<Message>,
        client_id: &str,
        active_session: &mut Option<PageSessionHandle>,
        current_target: &mut Option<TargetItem>,
        last_opts: &mut serde_json::Map<String, serde_json::Value>,
        opts: &serde_json::Value,
        initial_url_override: Option<String>,
        preferred_override: Option<String>,
        force_new_override: Option<bool>,
    ) {
        let explicit_mode = opts.get("viewMode").and_then(|x| x.as_str()).map(ToString::to_string);
        merge_json_opts(last_opts, opts);
        last_opts.remove("viewMode");
        if let Some(p) = preferred_override {
            last_opts.insert("preferredTargetId".into(), serde_json::Value::String(p));
        }
        if let Some(fnw) = force_new_override {
            last_opts.insert("forceNew".into(), serde_json::Value::Bool(fnw));
        }
        let send_json = |v: serde_json::Value| {
            let _ = out_tx.send(Message::Text(v.to_string().into()));
        };

        let ep = core.detect_or_launch_cdp_endpoint().await;
        if !ep.running || !ep.upstream_connected {
            if let Some(old) = active_session.take() {
                old.stop().await;
            }
            *current_target = None;
            let rs = core.relay_state.lock().unwrap().clone();
            send_json(serde_json::json!({
                "type": "needCdp",
                "message": ep.detail,
                "canTriggerRelay": ep.can_trigger_cdp_relay,
                "status": {
                    "running": ep.running,
                    "upstreamConnected": ep.upstream_connected,
                    "backend": ep.backend,
                    "port": ep.port,
                },
                "relayTrigger": rs,
            }));
            return;
        }

        let force_new = last_opts.get("forceNew").and_then(|x| x.as_bool()).unwrap_or(false);
        let pref_id = last_opts
            .get("preferredTargetId")
            .and_then(|x| x.as_str())
            .map(ToString::to_string);

        let (target, targets) = match core
            .ensure_target(&ep, force_new, pref_id.as_deref(), initial_url_override.as_deref())
            .await
        {
            Ok(v) => v,
            Err(e) => {
                send_json(serde_json::json!({ "type": "error", "message": format!("{e:#}") }));
                return;
            }
        };

        let auto_reader = last_opts.get("autoReaderForAi").and_then(|x| x.as_bool()).unwrap_or(false);
        let effective_mode = explicit_mode.unwrap_or_else(|| {
            if auto_reader && is_ai_chat_url(&target.url) {
                "reader".into()
            } else {
                "screen".into()
            }
        });
        let mut merged_map = last_opts.clone();
        merged_map.insert("viewMode".into(), serde_json::Value::String(effective_mode));
        let merged_val = serde_json::Value::Object(merged_map);

        let mut next_res = start_page_session(core.clone(), ep.clone(), target.clone(), &merged_val, 2500, out_tx.clone()).await;
        if let Err(ref first_err) = next_res {
            let is_timeout = first_err.to_string().to_ascii_lowercase().contains("timeout");
            if is_timeout && is_switchable_target_url(&target.url) {
                let woke = wake_tab_by_url(&target.url).await;
                if woke.ok {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    next_res = start_page_session(core.clone(), ep.clone(), target.clone(), &merged_val, 5000, out_tx.clone()).await;
                    if next_res.is_err() && woke.changed {
                        let _ = restore_active_tab(woke.window_id, woke.prev_index).await;
                    }
                }
            }
        }

        let next_session = match next_res {
            Ok(s) => s,
            Err(err) => {
                if let Some(cur) = active_session.as_ref() {
                    let arr: Vec<_> = targets.iter().map(TargetItem::to_json).collect();
                    send_json(serde_json::json!({
                        "type": "switchFailed",
                        "failedTargetId": target.id,
                        "activeTargetId": cur.target_id,
                        "targets": arr,
                        "message": format!("无法切换至「{}」（该分页在远端浏览器处于休眠或无回应状态，若需操作请先在远端刷新该分页）：{err:#}", target.title),
                    }));
                } else {
                    send_json(serde_json::json!({
                        "type": "error",
                        "message": format!("连线网页分页失败：{err:#}"),
                    }));
                }
                return;
            }
        };

        let cfg_json = next_session.config.to_json();
        last_opts.insert("preferredTargetId".into(), serde_json::Value::String(target.id.clone()));
        last_opts.insert("forceNew".into(), serde_json::Value::Bool(false));

        if let Some(prev) = active_session.replace(next_session) {
            prev.stop().await;
        }
        *current_target = Some(target.clone());

        let arr: Vec<_> = targets.iter().map(TargetItem::to_json).collect();
        send_json(serde_json::json!({
            "type": "ready",
            "clientId": client_id,
            "target": target.to_json(),
            "targets": arr,
            "config": cfg_json,
        }));
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_client_json(
        core: &ManagerCore,
        out_tx: &mpsc::UnboundedSender<Message>,
        client_id: &str,
        active_session: &mut Option<PageSessionHandle>,
        current_target: &mut Option<TargetItem>,
        last_opts: &mut serde_json::Map<String, serde_json::Value>,
        msg: serde_json::Value,
    ) {
        let send_json = |v: serde_json::Value| {
            let _ = out_tx.send(Message::Text(v.to_string().into()));
        };
        let ty = msg.get("type").and_then(|x| x.as_str()).unwrap_or("");
        match ty {
            "hello" => {
                let initial = core.pending_initial_url.lock().unwrap().take();
                attach_target_for_client(core, out_tx, client_id, active_session, current_target, last_opts, &msg, initial, None, None).await;
            }
            "reconnect" => {
                attach_target_for_client(core, out_tx, client_id, active_session, current_target, last_opts, &msg, None, None, None).await;
            }
            "switchTarget" => {
                if let Some(tid) = msg.get("targetId").and_then(|x| x.as_str()) {
                    attach_target_for_client(core, out_tx, client_id, active_session, current_target, last_opts, &msg, None, Some(tid.to_string()), Some(false)).await;
                }
            }
            "newChat" => {
                attach_target_for_client(core, out_tx, client_id, active_session, current_target, last_opts, &serde_json::Value::Null, None, None, Some(true)).await;
            }
            "openUrl" => {
                let raw = msg.get("url").and_then(|x| x.as_str()).unwrap_or("");
                let Some(norm) = normalize_web_url(raw) else {
                    send_json(serde_json::json!({ "type": "error", "message": "请输入有效的 http:// 或 https:// 网址" }));
                    return;
                };
                let open_in_new = msg.get("newTab").and_then(|x| x.as_bool()).unwrap_or(false) || active_session.is_none();
                let ep = core.detect_or_launch_cdp_endpoint().await;
                if !ep.running || !ep.upstream_connected {
                    send_json(serde_json::json!({ "type": "error", "message": ep.detail }));
                    return;
                }
                if open_in_new {
                    match core.open_url_target(&ep, &norm, true).await {
                        Ok((created, _)) => {
                            attach_target_for_client(core, out_tx, client_id, active_session, current_target, last_opts, &serde_json::Value::Null, None, Some(created.id), Some(false)).await;
                        }
                        Err(e) => send_json(serde_json::json!({ "type": "error", "message": format!("{e:#}") })),
                    }
                } else if let Some(sess) = active_session.as_ref() {
                    let (tx, rx) = oneshot::channel();
                    let _ = sess.cmd_tx.send(SessionCmd::Navigate(norm, tx));
                    match rx.await {
                        Ok(Ok(())) => {
                            if let Ok(updated) = core.list_targets(&ep).await {
                                let arr: Vec<_> = updated.iter().map(TargetItem::to_json).collect();
                                send_json(serde_json::json!({ "type": "targets", "targets": arr }));
                            }
                        }
                        Ok(Err(e)) => send_json(serde_json::json!({ "type": "error", "message": format!("{e:#}") })),
                        Err(_) => send_json(serde_json::json!({ "type": "error", "message": "导航命令失败" })),
                    }
                }
            }
            "closeTarget" => {
                let tid = msg
                    .get("targetId")
                    .and_then(|x| x.as_str())
                    .map(ToString::to_string)
                    .or_else(|| current_target.as_ref().map(|t| t.id.clone()))
                    .unwrap_or_default();
                if tid.is_empty() {
                    return;
                }
                let ep = core.detect_cdp_endpoint(None).await;
                let targets = match core.list_targets(&ep).await {
                    Ok(v) => v,
                    Err(e) => {
                        send_json(serde_json::json!({ "type": "error", "message": format!("{e:#}") }));
                        return;
                    }
                };
                if targets.len() < 2 {
                    send_json(serde_json::json!({ "type": "error", "message": "至少保留一个分页，避免关闭远端浏览器" }));
                    return;
                }
                if current_target.as_ref().is_some_and(|t| t.id == tid)
                    && let Some(next) = targets.iter().find(|t| t.id != tid && t.is_gemini).or_else(|| targets.iter().find(|t| t.id != tid))
                {
                    attach_target_for_client(core, out_tx, client_id, active_session, current_target, last_opts, &serde_json::Value::Null, None, Some(next.id.clone()), Some(false)).await;
                }
                if let Err(e) = core.close_target(&ep, &tid).await {
                    send_json(serde_json::json!({ "type": "error", "message": format!("{e:#}") }));
                    return;
                }
                if let Ok(updated) = core.list_targets(&ep).await {
                    let arr: Vec<_> = updated.iter().map(TargetItem::to_json).collect();
                    send_json(serde_json::json!({ "type": "targets", "targets": arr }));
                }
            }
            "listTargets" => {
                let ep = core.detect_cdp_endpoint(None).await;
                if let Ok(targets) = core.list_targets(&ep).await {
                    let arr: Vec<_> = targets.iter().map(TargetItem::to_json).collect();
                    send_json(serde_json::json!({ "type": "targets", "targets": arr }));
                }
            }
            "setMode" => {
                let mode = msg.get("viewMode").and_then(|x| x.as_str()).unwrap_or("screen");
                if let Some(sess) = active_session.as_ref() {
                    let (tx, rx) = oneshot::channel();
                    let _ = sess.cmd_tx.send(SessionCmd::SetMode(mode.to_string(), tx));
                    if let Ok(cfg) = rx.await {
                        send_json(serde_json::json!({ "type": "modeAck", "viewMode": cfg.get("viewMode"), "config": cfg }));
                    }
                }
            }
            "setConfig" | "resize" => {
                for key in ["width", "height", "dpr", "format", "quality", "qualityPreset", "resizeMode", "antiOcclusion", "autoClipboard", "stillCrisp", "weakNetThrottle", "autoReaderForAi"] {
                    if let Some(v) = msg.get(key) {
                        last_opts.insert(key.into(), v.clone());
                    }
                }
                if let Some(sess) = active_session.as_ref() {
                    let (tx, rx) = oneshot::channel();
                    let _ = sess.cmd_tx.send(SessionCmd::SetConfig(msg.clone(), tx));
                    if let Ok(cfg) = rx.await {
                        send_json(serde_json::json!({ "type": "configAck", "config": cfg }));
                    }
                }
            }
            "mouse" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::Mouse(msg));
                }
            }
            "key" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::Key(msg));
                }
            }
            "insertText" => {
                if let Some(sess) = active_session.as_ref()
                    && let Some(t) = msg.get("text").and_then(|x| x.as_str())
                {
                    let _ = sess.cmd_tx.send(SessionCmd::InsertText(t.to_string()));
                }
            }
            "copySelection" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::CopySelection);
                }
            }
            "pasteImage" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::PasteImage(msg));
                }
            }
            "reload" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::Reload);
                }
            }
            "navigate" => {
                if let Some(sess) = active_session.as_ref()
                    && let Some(u) = msg.get("url").and_then(|x| x.as_str())
                {
                    let (tx, rx) = oneshot::channel();
                    let _ = sess.cmd_tx.send(SessionCmd::Navigate(u.to_string(), tx));
                    if let Ok(Err(e)) = rx.await {
                        send_json(serde_json::json!({ "type": "error", "message": format!("{e:#}") }));
                    }
                }
            }
            "readerSync" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::ReaderSync);
                }
            }
            "readerSend" => {
                if let Some(sess) = active_session.as_ref() {
                    let send_id = msg.get("sendId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let text = msg.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let allow_empty = msg.get("allowEmpty").and_then(|x| x.as_bool()).unwrap_or(false);
                    let _ = sess.cmd_tx.send(SessionCmd::ReaderSend { send_id, text, allow_empty });
                }
            }
            "readerStop" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::ReaderStopGen);
                }
            }
            "readerSelectConv" => {
                if let Some(sess) = active_session.as_ref()
                    && let Some(href) = msg.get("href").and_then(|x| x.as_str())
                {
                    let _ = sess.cmd_tx.send(SessionCmd::ReaderSelectConv(href.to_string()));
                }
            }
            "readerNewChat" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::ReaderNewChat);
                }
            }
            "readerFetchImage" => {
                if let Some(sess) = active_session.as_ref()
                    && let Some(img_id) = msg.get("imgId").and_then(|x| x.as_str())
                {
                    let req_id = msg.get("reqId").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    let max_width = msg
                        .get("maxWidth")
                        .and_then(|x| x.as_u64())
                        .map(|n| n.min(4096) as u32);
                    let _ = sess.cmd_tx.send(SessionCmd::ReaderFetchImage {
                        req_id,
                        img_id: img_id.to_string(),
                        max_width,
                    });
                }
            }
            "ping" => {
                let ts = msg.get("ts").cloned().unwrap_or_else(|| serde_json::json!(crate::store::now_secs() * 1000));
                send_json(serde_json::json!({ "type": "pong", "ts": ts, "channel": "main" }));
            }
            "frameAck" => {
                if let Some(sess) = active_session.as_ref() {
                    let _ = sess.cmd_tx.send(SessionCmd::FrameAck);
                }
            }
            _ => {}
        }
    }

    async fn serve_client_ws(core: ManagerCore, ws: ClientWsStream) {
        let (mut client_sink, mut client_stream) = ws.split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let writer = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                let is_close = matches!(msg, Message::Close(_));
                if client_sink.send(msg).await.is_err() || is_close {
                    break;
                }
            }
            let _ = client_sink.close().await;
        });

        let client_id = format!("{:032x}", rand::random::<u128>());
        let (ctrl_tx, mut ctrl_rx) = mpsc::unbounded_channel::<serde_json::Value>();
        core.ctrl_routes.lock().unwrap().insert(client_id.clone(), ctrl_tx);
        let _route_guard = CtrlRouteGuard {
            routes: core.ctrl_routes.clone(),
            id: client_id.clone(),
        };

        let _ = out_tx.send(Message::Text(
            serde_json::json!({ "type": "sessionInit", "clientId": client_id }).to_string().into(),
        ));

        let mut active_session: Option<PageSessionHandle> = None;
        let mut current_target: Option<TargetItem> = None;
        let mut last_opts = serde_json::Map::new();
        let mut ping_tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(25),
            Duration::from_secs(25),
        );
        ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = ping_tick.tick() => {
                    let _ = out_tx.send(Message::Ping(Vec::new().into()));
                }
                maybe_ctrl = ctrl_rx.recv() => {
                    if let Some(msg) = maybe_ctrl {
                        handle_client_json(&core, &out_tx, &client_id, &mut active_session, &mut current_target, &mut last_opts, msg).await;
                    }
                }
                maybe_msg = client_stream.next() => {
                    let Some(Ok(ws_msg)) = maybe_msg else { break; };
                    match ws_msg {
                        Message::Text(text) => {
                            let Ok(msg) = serde_json::from_str::<serde_json::Value>(&text) else {
                                continue;
                            };
                            handle_client_json(&core, &out_tx, &client_id, &mut active_session, &mut current_target, &mut last_opts, msg).await;
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
            }
        }

        if let Some(sess) = active_session.take() {
            sess.stop().await;
        }
        writer.abort();
    }

    struct RunningServer {
        port: u16,
        accept_abort: AbortHandle,
        conns: Arc<StdMutex<HashSet<u64>>>,
        conn_aborts: Arc<StdMutex<HashMap<u64, AbortHandle>>>,
    }

    /// 受控端本地 CDP 网页串流服务管理器
    pub struct WebWindowManager {
        core: ManagerCore,
        state: AsyncMutex<Option<RunningServer>>,
        last_port: StdMutex<Option<u16>>,
    }

    impl WebWindowManager {
        pub fn new(data_dir: &Path) -> Self {
            Self {
                core: ManagerCore::new(data_dir),
                state: AsyncMutex::new(None),
                last_port: StdMutex::new(None),
            }
        }

        pub async fn status(&self) -> WebWindowStatus {
            let ep = self.core.detect_cdp_endpoint(None).await;
            let server_port = *self.last_port.lock().unwrap();
            WebWindowStatus {
                cdp_backend: ep.backend,
                cdp_port: (ep.port > 0).then_some(ep.port),
                cdp_running: ep.running,
                cdp_connected: ep.upstream_connected,
                can_trigger_cdp_relay: ep.can_trigger_cdp_relay,
                server_running: server_port.is_some(),
                server_port,
                detail: ep.detail,
            }
        }

        pub async fn start(&self, req: WebWindowStartRequest) -> Result<WebWindowReadyInfo> {
            *self.core.override_cdp_port.lock().unwrap() = req.cdp_port;
            self.core.daily.disabled.store(false, Ordering::SeqCst);
            let validated_url = match req.initial_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => Some(
                    normalize_web_url(raw)
                        .ok_or_else(|| anyhow!("无效的网页地址：{raw}（仅支持 http:// 或 https://）"))?,
                ),
                None => None,
            };
            *self.core.pending_initial_url.lock().unwrap() = validated_url;

            let port = {
                let mut guard = self.state.lock().await;
                if let Some(srv) = guard.as_ref() {
                    srv.port
                } else {
                    let srv = spawn_local_server(self.core.clone()).await?;
                    let port = srv.port;
                    *self.last_port.lock().unwrap() = Some(port);
                    *guard = Some(srv);
                    port
                }
            };

            let ep = self.core.detect_cdp_endpoint(req.cdp_port).await;
            Ok(WebWindowReadyInfo {
                port,
                cdp_backend: ep.backend,
                cdp_connected: ep.upstream_connected,
            })
        }

        pub async fn stop(&self) -> Result<()> {
            let srv = self.state.lock().await.take();
            *self.last_port.lock().unwrap() = None;
            *self.core.pending_initial_url.lock().unwrap() = None;
            // 断开后对方 Chrome 上「正受到自动测试软件的控制」的提示条才会消失
            self.core.daily.disconnect();
            if let Some(s) = srv {
                s.accept_abort.abort();
                let handles: Vec<AbortHandle> = s.conn_aborts.lock().unwrap().drain().map(|(_, h)| h).collect();
                for h in handles {
                    h.abort();
                }
                s.conns.lock().unwrap().clear();
            }
            debug!("已停止本机远程网页窗口桥接服务");
            Ok(())
        }
    }

    impl Drop for WebWindowManager {
        fn drop(&mut self) {
            if let Ok(mut guard) = self.state.try_lock()
                && let Some(s) = guard.take()
            {
                s.accept_abort.abort();
                for (_, h) in s.conn_aborts.lock().unwrap().drain() {
                    h.abort();
                }
            }
        }
    }

    async fn spawn_local_server(core: ManagerCore) -> Result<RunningServer> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .context("绑定本地远程网页窗口监听端口失败")?;
        let port = listener.local_addr()?.port();
        let conns = Arc::new(StdMutex::new(HashSet::new()));
        let conn_aborts = Arc::new(StdMutex::new(HashMap::new()));
        let next_conn = Arc::new(AtomicU64::new(1));

        let c_conns = conns.clone();
        let c_aborts = conn_aborts.clone();
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _peer)) = listener.accept().await else {
                    break;
                };
                let cid = next_conn.fetch_add(1, Ordering::Relaxed);
                let c_core = core.clone();
                let conns_inner = c_conns.clone();
                let aborts_inner = c_aborts.clone();
                conns_inner.lock().unwrap().insert(cid);
                let conn_task = tokio::spawn(async move {
                    handle_tcp_connection(c_core, stream, port).await;
                    conns_inner.lock().unwrap().remove(&cid);
                    aborts_inner.lock().unwrap().remove(&cid);
                });
                c_aborts.lock().unwrap().insert(cid, conn_task.abort_handle());
            }
        });

        Ok(RunningServer {
            port,
            accept_abort: accept_task.abort_handle(),
            conns,
            conn_aborts,
        })
    }

    #[cfg(test)]
    mod host_tests {
        use super::*;

        #[test]
        fn host_and_origin_guards_block_dns_rebinding() {
            assert!(is_allowed_host("127.0.0.1:49123"));
            assert!(is_allowed_host("localhost:49123"));
            assert!(is_allowed_host("[::1]:49123"));
            assert!(is_allowed_host("localhost"));
            assert!(!is_allowed_host("evil.example:49123"));
            assert!(!is_allowed_host("localhost.evil.com"));
            assert!(!is_allowed_host(""));

            assert!(is_allowed_origin(None));
            assert!(is_allowed_origin(Some("")));
            assert!(is_allowed_origin(Some("http://127.0.0.1:49123")));
            assert!(is_allowed_origin(Some("http://localhost:5173")));
            assert!(is_allowed_origin(Some("http://[::1]:8080")));
            assert!(!is_allowed_origin(Some("https://evil.example")));
            assert!(!is_allowed_origin(Some("https://127.0.0.1:49123")));
            assert!(!is_allowed_origin(Some("null")));
        }

        #[test]
        fn frame_packet_reader_packet_and_config_match_spec() {
            let pkt = encode_frame_packet("png", 1280, 720, 1, &[0x89, 0x50, 0x4e, 0x47]);
            assert_eq!(pkt.len(), 12);
            assert_eq!(&pkt[..8], &[1, 2, 0x05, 0x00, 0x02, 0xd0, 0, 1]);

            let webp_pkt = encode_frame_packet("webp", 1920, 1080, 2, &[0x52, 0x49, 0x46, 0x46]);
            assert_eq!(&webp_pkt[..8], &[1, 3, 0x07, 0x80, 0x04, 0x38, 0, 2]);

            let small = br#"{"kind":"delta","ok":true}"#;
            let (raw_pkt, compressed) = encode_reader_packet(small);
            assert!(!compressed);
            assert_eq!(&raw_pkt[..2], &[2, 0]);
            assert_eq!(&raw_pkt[2..], small);

            let big = serde_json::json!({
                "kind": "snapshot",
                "text": "这是一段可以高比例压缩的重复对话文本。".repeat(80),
            })
            .to_string();
            let (gz_pkt, is_gz) = encode_reader_packet(big.as_bytes());
            assert!(is_gz);
            assert_eq!(&gz_pkt[..2], &[2, 1]);
            assert!(gz_pkt.len() < big.len() / 4);
            let mut dec = flate2::read::GzDecoder::new(&gz_pkt[2..]);
            let mut out = String::new();
            std::io::Read::read_to_string(&mut dec, &mut out).unwrap();
            assert_eq!(out, big);

            let cfg = StreamConfig::from_json(&serde_json::json!({
                "width": 1920,
                "height": 1080,
                "dpr": 2.0,
                "qualityPreset": "turbo",
                "stillCrisp": true,
                "weakNetThrottle": true,
                "viewMode": "reader",
            }));
            assert_eq!(cfg.quality_preset, "turbo");
            assert_eq!(cfg.view_mode, "reader");
            assert!(cfg.still_crisp);
            assert!(cfg.weak_net_throttle);
            assert_eq!(cfg.screencast_dimensions(), (1280, 720));

            let copy = map_win_shortcut_to_mac(&KeyInputMsg {
                action: "keyDown".into(),
                key: "c".into(),
                code: "KeyC".into(),
                key_code: 67,
                ctrl_key: true,
                shift_key: false,
                alt_key: false,
                meta_key: false,
                text: None,
            });
            assert_eq!(copy.commands, Some(vec!["copy"]));
            assert!(copy.copy_selection);

            let home = map_win_shortcut_to_mac(&KeyInputMsg {
                action: "keyDown".into(),
                key: "Home".into(),
                code: "Home".into(),
                key_code: 36,
                ctrl_key: false,
                shift_key: false,
                alt_key: false,
                meta_key: false,
                text: None,
            });
            assert_eq!(home.commands, Some(vec!["moveToBeginningOfLine"]));
        }

        #[tokio::test]
        async fn built_in_http_and_ws_server_serves_assets_and_enforces_403() {
            let tmp = std::env::temp_dir().join(format!("p2pcli-web-win-test-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&tmp);
            let mgr = WebWindowManager::new(&tmp);
            let info = mgr
                .start(WebWindowStartRequest {
                    initial_url: Some("chatgpt.com".into()),
                    cdp_port: Some(65499),
                })
                .await
                .unwrap();
            assert!(info.port > 0);
            assert_eq!(
                mgr.core.pending_initial_url.lock().unwrap().as_deref(),
                Some("https://chatgpt.com/")
            );

            // Good Host GET /, /reader_ui.js with ETag -> 304 Not Modified
            let client = ManagerCore::build_http_client().unwrap();
            let root = client.get(format!("http://127.0.0.1:{}/", info.port)).send().await.unwrap();
            assert_eq!(root.status(), reqwest::StatusCode::OK);
            let etag = root
                .headers()
                .get("etag")
                .and_then(|v| v.to_str().ok())
                .unwrap()
                .to_string();
            let html = root.text().await.unwrap();
            assert!(html.contains("P2PCLI"));
            assert!(html.contains("reader-root"));

            let root_304 = client
                .get(format!("http://127.0.0.1:{}/", info.port))
                .header("If-None-Match", etag)
                .send()
                .await
                .unwrap();
            assert_eq!(root_304.status(), reqwest::StatusCode::NOT_MODIFIED);

            let reader_js = client
                .get(format!("http://127.0.0.1:{}/reader_ui.js", info.port))
                .send()
                .await
                .unwrap();
            assert_eq!(reader_js.status(), reqwest::StatusCode::OK);
            assert!(reader_js.text().await.unwrap().contains("sanitizeHtmlToFragment"));

            let health = client.get(format!("http://127.0.0.1:{}/api/health", info.port)).send().await.unwrap();
            assert_eq!(health.status(), reqwest::StatusCode::OK);
            let hbytes = health.bytes().await.unwrap();
            let hjson: serde_json::Value = serde_json::from_slice(&hbytes).unwrap();
            assert_eq!(hjson.get("ok").and_then(|x| x.as_bool()), Some(true));
            assert_eq!(hjson.get("service").and_then(|x| x.as_str()), Some("p2pcli-web-window"));

            // DNS rebinding / bad Origin -> 403
            let mut bad_sock = TcpStream::connect(SocketAddr::from((Ipv4Addr::LOCALHOST, info.port)))
                .await
                .unwrap();
            bad_sock
                .write_all(b"GET /api/health HTTP/1.1\r\nHost: evil.example:1234\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let mut bad_resp = String::new();
            let _ = tokio::io::AsyncReadExt::read_to_string(&mut bad_sock, &mut bad_resp).await;
            assert!(bad_resp.starts_with("HTTP/1.1 403"), "expected 403, got: {bad_resp}");

            // Invalid /ws-ctrl without registered clientId -> 403
            let bad_ctrl = connect_local_ws(&format!("ws://127.0.0.1:{}/ws-ctrl?clientId=missing", info.port), "").await;
            assert!(bad_ctrl.is_err());

            // Valid /ws upgrade -> sessionInit -> ping/pong -> paired /ws-ctrl ping/pong
            let ws_url = format!("ws://127.0.0.1:{}/ws", info.port);
            let mut ws = connect_local_ws(&ws_url, "").await.unwrap();
            let init_msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let Message::Text(init_txt) = init_msg else {
                panic!("expected sessionInit text");
            };
            let init_val: serde_json::Value = serde_json::from_str(&init_txt).unwrap();
            assert_eq!(init_val.get("type").and_then(|x| x.as_str()), Some("sessionInit"));
            let client_id = init_val.get("clientId").and_then(|x| x.as_str()).unwrap().to_string();

            ws.send(Message::Text(r#"{"type":"ping","ts":12345}"#.into()))
                .await
                .unwrap();
            let reply = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let Message::Text(txt) = reply else {
                panic!("expected text pong");
            };
            let v: serde_json::Value = serde_json::from_str(&txt).unwrap();
            assert_eq!(v.get("type").and_then(|x| x.as_str()), Some("pong"));
            assert_eq!(v.get("ts").and_then(|x| x.as_u64()), Some(12345));

            let ctrl_url = format!("ws://127.0.0.1:{}/ws-ctrl?clientId={client_id}", info.port);
            let mut ctrl_ws = connect_local_ws(&ctrl_url, "").await.unwrap();
            ctrl_ws
                .send(Message::Text(r#"{"type":"ping","ts":67890}"#.into()))
                .await
                .unwrap();
            let ctrl_reply = tokio::time::timeout(Duration::from_secs(3), ctrl_ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let Message::Text(ctrl_txt) = ctrl_reply else {
                panic!("expected ctrl text pong");
            };
            let ctrl_v: serde_json::Value = serde_json::from_str(&ctrl_txt).unwrap();
            assert_eq!(ctrl_v.get("type").and_then(|x| x.as_str()), Some("pong"));
            assert_eq!(ctrl_v.get("ts").and_then(|x| x.as_u64()), Some(67890));
            assert_eq!(ctrl_v.get("channel").and_then(|x| x.as_str()), Some("ctrl"));

            let _ = ctrl_ws.close(None).await;
            let _ = ws.close(None).await;

            mgr.stop().await.unwrap();
            let _ = std::fs::remove_dir_all(&tmp);
        }
    }
}

#[cfg(feature = "host")]
pub use host_impl::WebWindowManager;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_arbitrary_web_urls_safely() {
        assert_eq!(normalize_web_url("https://gemini.google.com/app"), Some("https://gemini.google.com/app".into()));
        assert_eq!(normalize_web_url("chatgpt.com"), Some("https://chatgpt.com/".into()));
        assert_eq!(normalize_web_url("claude.ai/new"), Some("https://claude.ai/new".into()));
        assert_eq!(normalize_web_url("grok.com/?q=hi"), Some("https://grok.com/?q=hi".into()));
        assert_eq!(normalize_web_url("localhost:3000"), Some("http://localhost:3000/".into()));
        assert_eq!(normalize_web_url("127.0.0.1:8080/foo"), Some("http://127.0.0.1:8080/foo".into()));
        assert_eq!(normalize_web_url("192.168.1.1"), Some("http://192.168.1.1/".into()));
        assert_eq!(normalize_web_url("javascript:alert(1)"), None);
        assert_eq!(normalize_web_url("chrome://inspect/#remote-debugging"), None);
        assert_eq!(normalize_web_url("devtools://devtools/bundled/inspector.html"), None);
        assert_eq!(normalize_web_url("file:///etc/passwd"), None);
        assert_eq!(normalize_web_url("data:text/html,hi"), None);
        assert_eq!(normalize_web_url("   "), None);
    }

    #[test]
    fn stable_port_is_deterministic_within_range() {
        let p1 = stable_local_port("ep-test-1");
        let p2 = stable_local_port("ep-test-1");
        assert_eq!(p1, p2);
        assert!((49100..=54999).contains(&p1));
    }

    #[test]
    fn target_url_filters_match_spec() {
        assert!(is_switchable_target_url("https://chatgpt.com"));
        assert!(is_switchable_target_url("http://127.0.0.1:3000"));
        assert!(!is_switchable_target_url("chrome://inspect/#remote-debugging"));
        assert!(!is_switchable_target_url("about:blank"));
        assert!(is_gemini_url("https://gemini.google.com/app"));
        assert!(!is_gemini_url("https://chatgpt.com"));
        assert!(is_ai_chat_url("https://gemini.google.com/app/123"));
        assert!(is_ai_chat_url("https://chatgpt.com/c/abc"));
        assert!(is_ai_chat_url("https://claude.ai/chat/abc"));
        assert!(is_ai_chat_url("https://grok.com/"));
        assert!(is_ai_chat_url("https://x.com/i/grok"));
        assert!(!is_ai_chat_url("https://tushare.pro/home"));
    }
}
