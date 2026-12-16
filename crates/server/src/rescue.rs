//! 临时浏览器救援端的中继转发与极简静态页面托管：
//! - `/v1/rescue/host`：被控端 WebSocket（`x-p2pcli-auth` 验签）
//! - `/v1/rescue/viewer`：浏览器端 WebSocket（零明文、仅按 `room_id` 盲转发密文与握手帧）
//! - `/v1/rescue/health`：健康探测接口
//! - `/rescue/`：静态救援前端产物托管（禁用缓存 HTML、严格防路径穿越与 CSP/Referrer 策略）

use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use futures_util::{SinkExt, StreamExt};
use iroh::EndpointId;
use p2pcli_core::rdv_ws::{AUTH_HEADER, verify_auth};
use p2pcli_core::rescue::{
    HostToRelay, RESCUE_HEALTH_PATH, RESCUE_HOST_WS_PATH, RESCUE_MAX_TTL_SECS,
    RESCUE_VIEWER_WS_PATH, RESCUE_WEB_PREFIX, RelayToHost, RescueViewerText,
};
use p2pcli_core::store::now_secs;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tracing::info;

const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const MAX_VIEWER_TEXT_BYTES: usize = 16 * 1024;
const VIEWER_ATTEMPTS_PER_MINUTE: usize = 20;
const MAX_VIEWER_RATE_IPS: usize = 4096;

#[derive(Debug, Clone)]
pub struct RescueServerConfig {
    pub web_dir: Option<PathBuf>,
    pub max_rooms: usize,
    pub max_ttl_secs: u64,
    pub max_viewers_per_room: usize,
    pub host_auth_token: Option<String>,
    /// 僅在明確部署於可信反向代理之後時才採信 `CF-Connecting-IP` / `X-Forwarded-For`；
    /// 預設 `false`，直接使用 TCP peer IP，避免直連客戶端偽造標頭繞過限流。
    pub trust_proxy_headers: bool,
}

impl Default for RescueServerConfig {
    fn default() -> Self {
        Self {
            web_dir: None,
            max_rooms: 32,
            max_ttl_secs: RESCUE_MAX_TTL_SECS,
            max_viewers_per_room: 4,
            host_auth_token: None,
            trust_proxy_headers: false,
        }
    }
}

struct RescueRoom {
    host_tx: mpsc::UnboundedSender<Message>,
    expires_at: Instant,
    revoked: bool,
    next_viewer_id: u32,
    viewers: HashMap<u32, mpsc::UnboundedSender<Message>>,
}

pub struct RescueHub {
    config: RescueServerConfig,
    rooms: Mutex<HashMap<String, RescueRoom>>,
    viewer_rate: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl RescueHub {
    pub fn new(config: RescueServerConfig) -> Arc<Self> {
        Arc::new(Self {
            config,
            rooms: Mutex::new(HashMap::new()),
            viewer_rate: Mutex::new(HashMap::new()),
        })
    }

    pub fn web_bundle_ready(&self) -> bool {
        self.config
            .web_dir
            .as_ref()
            .is_some_and(|dir| dir.join("index.html").is_file())
    }

    pub fn active_room_count(&self) -> usize {
        self.purge_expired();
        self.rooms.lock().unwrap().len()
    }

    fn purge_expired(&self) {
        let now = Instant::now();
        let mut rooms = self.rooms.lock().unwrap();
        rooms.retain(|_, r| !r.revoked && now < r.expires_at);
    }

    fn allow_viewer_attempt(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut rate = self.viewer_rate.lock().unwrap();
        if rate.len() > MAX_VIEWER_RATE_IPS {
            rate.retain(|_, q| {
                while q
                    .front()
                    .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
                {
                    q.pop_front();
                }
                !q.is_empty()
            });
        }
        let q = rate.entry(ip).or_default();
        while q
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
        {
            q.pop_front();
        }
        if q.len() >= VIEWER_ATTEMPTS_PER_MINUTE {
            return false;
        }
        q.push_back(now);
        true
    }
}

/// 将已读出的 HTTP 请求头字节回放给下游 WebSocket 握手流
pub(crate) struct PrefixedStream<S> {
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

pub(crate) enum IncomingRoute<S> {
    WsRendezvous(PrefixedStream<S>, Option<SocketAddr>),
    WsRescueHost(PrefixedStream<S>, Option<IpAddr>),
    WsRescueViewer(PrefixedStream<S>, Option<IpAddr>),
    /// `/v1/push`：流的开头是已经读进来的那部分请求体
    HttpPush(PrefixedStream<S>, crate::push::PushHttpHead),
    Handled,
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

struct ParsedHead {
    method: String,
    path: String,
    query: String,
    is_ws: bool,
    forwarded_ip: Option<IpAddr>,
    host: Option<String>,
    push_auth: Option<String>,
    content_length: Option<usize>,
    chunked: bool,
}

fn parse_http_head(raw: &[u8]) -> Result<ParsedHead> {
    let text = std::str::from_utf8(raw).context("HTTP 请求头不是合法 UTF-8")?;
    let mut lines = text.split("\r\n");
    let req_line = lines.next().ok_or_else(|| anyhow!("缺少 HTTP 请求行"))?;
    let mut parts = req_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| anyhow!("缺少 HTTP 方法"))?
        .to_ascii_uppercase();
    let target = parts.next().ok_or_else(|| anyhow!("缺少 HTTP 路径"))?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    let mut is_ws = false;
    let mut cf_ip: Option<IpAddr> = None;
    let mut xff_ip: Option<IpAddr> = None;
    let mut host = None;
    let mut push_auth = None;
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("upgrade") && value.eq_ignore_ascii_case("websocket") {
                is_ws = true;
            } else if name.eq_ignore_ascii_case("cf-connecting-ip") {
                cf_ip = value.parse::<IpAddr>().ok();
            } else if name.eq_ignore_ascii_case("x-forwarded-for") && xff_ip.is_none() {
                xff_ip = value
                    .split(',')
                    .next()
                    .and_then(|s| s.trim().parse::<IpAddr>().ok());
            } else if name.eq_ignore_ascii_case("host") {
                host = Some(value.to_string());
            } else if name.eq_ignore_ascii_case(AUTH_HEADER) {
                push_auth = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("content-length") {
                // 写不对就当没写，后面回 411
                content_length = value.parse::<usize>().ok();
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                chunked = true;
            }
        }
    }
    Ok(ParsedHead {
        method,
        path: path.to_string(),
        query: query.to_string(),
        is_ws,
        forwarded_ip: cf_ip.or(xff_ip),
        host,
        push_auth,
        content_length,
        chunked,
    })
}

/// 统一分发同一 TCP/TLS 端口上的 HTTP 静态救援页面与多路 WebSocket（牵线 + 浏览器救援隧道）
pub(crate) async fn route_connection<S>(
    hub: Arc<RescueHub>,
    mut stream: S,
    peer_addr: Option<SocketAddr>,
) -> Result<IncomingRoute<S>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let head_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            let _ = write_http_response(
                &mut stream,
                431,
                "Request Header Fields Too Large",
                "text/plain; charset=utf-8",
                &[],
                b"header too large\n",
                false,
            )
            .await;
            return Ok(IncomingRoute::Handled);
        }
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .context("读取 HTTP 请求头超时")??;
        if n == 0 {
            return Ok(IncomingRoute::Handled);
        }
        buf.extend_from_slice(&chunk[..n]);
    };

    let head = match parse_http_head(&buf[..head_end]) {
        Ok(h) => h,
        Err(e) => {
            let _ = write_http_response(
                &mut stream,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                &[],
                format!("bad request: {e}\n").as_bytes(),
                false,
            )
            .await;
            return Ok(IncomingRoute::Handled);
        }
    };

    let trusted_forwarded = if hub.config.trust_proxy_headers {
        head.forwarded_ip
    } else {
        None
    };
    let effective_ip = trusted_forwarded.or_else(|| peer_addr.map(|a| a.ip()));
    let effective_addr = match trusted_forwarded {
        Some(ip) => Some(SocketAddr::new(ip, 0)),
        None => peer_addr,
    };

    if head.is_ws {
        let prefixed = PrefixedStream::new(buf, stream);
        return Ok(match head.path.as_str() {
            RESCUE_HOST_WS_PATH => IncomingRoute::WsRescueHost(prefixed, effective_ip),
            RESCUE_VIEWER_WS_PATH => IncomingRoute::WsRescueViewer(prefixed, effective_ip),
            _ => IncomingRoute::WsRendezvous(prefixed, effective_addr),
        });
    }

    if head.path == crate::push::PUSH_PATH {
        let push_head = crate::push::PushHttpHead {
            method: head.method,
            host: head.host,
            auth: head.push_auth,
            content_length: head.content_length,
            chunked: head.chunked,
            client_ip: effective_ip,
        };
        let rest = buf[head_end..].to_vec();
        return Ok(IncomingRoute::HttpPush(PrefixedStream::new(rest, stream), push_head));
    }

    if !matches!(head.method.as_str(), "GET" | "HEAD") {
        let _ = write_http_response(
            &mut stream,
            405,
            "Method Not Allowed",
            "text/plain; charset=utf-8",
            &[("Allow", "GET, HEAD")],
            b"method not allowed\n",
            false,
        )
        .await;
        return Ok(IncomingRoute::Handled);
    }

    let head_only = head.method == "HEAD";
    let _ = &head.query;
    serve_http(&hub, &mut stream, &head.path, head_only).await?;
    Ok(IncomingRoute::Handled)
}

async fn serve_http<S: AsyncWrite + Unpin>(
    hub: &RescueHub,
    stream: &mut S,
    path: &str,
    head_only: bool,
) -> Result<()> {
    if path == RESCUE_HEALTH_PATH {
        let body = serde_json::json!({
            "ok": true,
            "protocol": "p2pcli-rescue-v1",
            "active_rooms": hub.active_room_count(),
            "web_bundle_ready": hub.web_bundle_ready(),
        })
        .to_string();
        return write_http_response(
            stream,
            200,
            "OK",
            "application/json; charset=utf-8",
            &[("Cache-Control", "no-store"), ("X-Content-Type-Options", "nosniff")],
            body.as_bytes(),
            head_only,
        )
        .await;
    }

    if path == RESCUE_WEB_PREFIX {
        return write_http_response(
            stream,
            302,
            "Found",
            "text/plain; charset=utf-8",
            &[
                ("Location", "/rescue/"),
                ("Cache-Control", "no-store"),
                ("Referrer-Policy", "no-referrer"),
            ],
            b"",
            head_only,
        )
        .await;
    }

    if let Some(raw_rel) = path.strip_prefix("/rescue/") {
        return serve_rescue_static(hub, stream, raw_rel, head_only).await;
    }

    if path == "/" {
        return write_http_response(
            stream,
            200,
            "OK",
            "text/plain; charset=utf-8",
            &[("Cache-Control", "no-store")],
            "P2PCLI 牵线与临时救援服务\n".as_bytes(),
            head_only,
        )
        .await;
    }

    write_http_response(
        stream,
        404,
        "Not Found",
        "text/plain; charset=utf-8",
        &[("Cache-Control", "no-store")],
        b"not found\n",
        head_only,
    )
    .await
}

fn security_headers(cache_control: &'static str) -> Vec<(&'static str, &'static str)> {
    vec![
        ("Cache-Control", cache_control),
        ("Referrer-Policy", "no-referrer"),
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
        (
            "Content-Security-Policy",
            "default-src 'self'; connect-src 'self' ws: wss:; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
    ]
}

fn sanitize_rel_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim_start_matches('/');
    let rel = if trimmed.is_empty() { "index.html" } else { trimmed };
    if rel.contains('\0') || rel.contains('\\') || rel.contains('%') {
        return None;
    }
    let mut out = PathBuf::new();
    for comp in Path::new(rel).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        out.push("index.html");
    }
    Some(out)
}

fn content_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "json" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "woff2" => "font/woff2",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

const RESCUE_FALLBACK_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <meta name="referrer" content="no-referrer">
  <title>P2PCLI 临时救援端</title>
  <style>
    body{margin:0;background:#0a0b0f;color:#e4e7ec;font-family:system-ui,-apple-system,sans-serif;display:grid;place-items:center;min-height:100vh;padding:24px}
    main{max-width:560px;background:#131620;border:1px solid #262b38;border-radius:14px;padding:24px;line-height:1.6}
    h1{margin:0 0 12px;font-size:18px}
    code{background:#1d2230;padding:2px 6px;border-radius:6px;font-size:13px}
    p{margin:8px 0;color:#b4bccb;font-size:14px}
  </style>
</head>
<body>
  <main>
    <h1>P2PCLI 免安装临时救援中继已就绪</h1>
    <p>当前服务器尚未配置静态前端产物目录（<code>--rescue-web-dir</code>），WebSocket E2E 盲转接通道已在线。</p>
    <p>在仓库根目录执行 <code>pnpm build:rescue</code> 构建 <code>app/dist-rescue</code> 并部署至服务器 <code>rescue-web</code> 目录即可启用网页观看端。</p>
  </main>
</body>
</html>
"#;

async fn serve_rescue_static<S: AsyncWrite + Unpin>(
    hub: &RescueHub,
    stream: &mut S,
    raw_rel: &str,
    head_only: bool,
) -> Result<()> {
    let Some(rel) = sanitize_rel_path(raw_rel) else {
        return write_http_response(
            stream,
            400,
            "Bad Request",
            "text/plain; charset=utf-8",
            &security_headers("no-store"),
            b"invalid path\n",
            head_only,
        )
        .await;
    };

    if let Some(root) = &hub.config.web_dir
        && let Ok(canon_root) = std::fs::canonicalize(root)
    {
        let joined = canon_root.join(&rel);
        if let Ok(canon_target) = std::fs::canonicalize(&joined) {
            if !canon_target.starts_with(&canon_root) {
                return write_http_response(
                    stream,
                    403,
                    "Forbidden",
                    "text/plain; charset=utf-8",
                    &security_headers("no-store"),
                    b"forbidden\n",
                    head_only,
                )
                .await;
            }
            if canon_target.is_file()
                && let Ok(bytes) = tokio::fs::read(&canon_target).await
            {
                let ctype = content_type_for(&canon_target);
                let cache = if rel.starts_with("assets") && !ctype.starts_with("text/html") {
                    "public, max-age=31536000, immutable"
                } else {
                    "no-store"
                };
                return write_http_response(
                    stream,
                    200,
                    "OK",
                    ctype,
                    &security_headers(cache),
                    &bytes,
                    head_only,
                )
                .await;
            }
        }
    }

    if rel == Path::new("index.html") {
        return write_http_response(
            stream,
            200,
            "OK",
            "text/html; charset=utf-8",
            &security_headers("no-store"),
            RESCUE_FALLBACK_HTML.as_bytes(),
            head_only,
        )
        .await;
    }

    write_http_response(
        stream,
        404,
        "Not Found",
        "text/plain; charset=utf-8",
        &security_headers("no-store"),
        b"not found\n",
        head_only,
    )
    .await
}

pub(crate) async fn write_http_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    reason: &str,
    content_type: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    head_only: bool,
) -> Result<()> {
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        out.push_str(k);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes()).await?;
    if !head_only && !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await?;
    Ok(())
}

fn parse_query_params(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(k.to_string(), v.to_string());
    }
    map
}

fn is_valid_room_id(room: &str) -> bool {
    room.len() == 32 && room.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn reject_status(code: StatusCode, reason: &str) -> ErrorResponse {
    let mut r = ErrorResponse::new(Some(reason.to_string()));
    *r.status_mut() = code;
    r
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

#[allow(clippy::result_large_err)]
pub(crate) async fn serve_host_ws<S>(
    hub: Arc<RescueHub>,
    stream: S,
    _peer_ip: Option<IpAddr>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let meta: Arc<Mutex<Option<(EndpointId, String, u64)>>> = Arc::default();
    let slot = meta.clone();
    let hub_check = hub.clone();
    let check = move |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
        let params = parse_query_params(req.uri().query().unwrap_or(""));
        let Some(room) = params.get("room").cloned() else {
            return Err(reject_status(StatusCode::BAD_REQUEST, "缺少 room 参数"));
        };
        if !is_valid_room_id(&room) {
            return Err(reject_status(StatusCode::BAD_REQUEST, "room 参数格式无效"));
        }
        let ttl_raw = params
            .get("ttl")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(hub_check.config.max_ttl_secs);
        let ttl_secs = ttl_raw.clamp(1, hub_check.config.max_ttl_secs.max(1));

        let header = req.headers().get(AUTH_HEADER).and_then(|v| v.to_str().ok());
        let host = req.headers().get("host").and_then(|v| v.to_str().ok());
        let (Some(h), Some(host)) = (header, host) else {
            return Err(reject_status(StatusCode::UNAUTHORIZED, "缺少鉴权信息"));
        };
        let host_id = verify_auth(h, host, now_secs())
            .map_err(|e| reject_status(StatusCode::UNAUTHORIZED, &format!("{e}")))?;

        if let Some(expected_token) = hub_check.config.host_auth_token.as_deref() {
            let got = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "));
            if !got.is_some_and(|t| constant_time_eq(t.as_bytes(), expected_token.as_bytes())) {
                return Err(reject_status(StatusCode::UNAUTHORIZED, "中继 Token 无效"));
            }
        }

        hub_check.purge_expired();
        {
            let rooms = hub_check.rooms.lock().unwrap();
            if rooms.len() >= hub_check.config.max_rooms {
                return Err(reject_status(StatusCode::SERVICE_UNAVAILABLE, "当前救援房间数量已满"));
            }
            if rooms.contains_key(&room) {
                return Err(reject_status(StatusCode::CONFLICT, "房间号已存在"));
            }
        }
        *slot.lock().unwrap() = Some((host_id, room, ttl_secs));
        Ok(resp)
    };

    let ws = tokio_tungstenite::accept_hdr_async(stream, check).await?;
    let (host_id, room_id, ttl_secs) = meta
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| anyhow!("被控端鉴权元数据缺失"))?;

    let (mut sink, mut rx_stream) = ws.split();
    let (host_tx, mut host_rx) = mpsc::unbounded_channel::<Message>();
    let now_inst = Instant::now();
    let expires_at = now_inst + Duration::from_secs(ttl_secs);
    let expires_at_unix = now_secs().saturating_add(ttl_secs);

    let conflict = {
        let mut rooms = hub.rooms.lock().unwrap();
        if rooms.len() >= hub.config.max_rooms || rooms.contains_key(&room_id) {
            true
        } else {
            rooms.insert(
                room_id.clone(),
                RescueRoom {
                    host_tx: host_tx.clone(),
                    expires_at,
                    revoked: false,
                    next_viewer_id: 1,
                    viewers: HashMap::new(),
                },
            );
            false
        }
    };
    if conflict {
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::Again,
                reason: "房间创建冲突".into(),
            })))
            .await;
        return Ok(());
    }

    info!(room = %room_id, host = %host_id.fmt_short(), ttl_secs, "临时救援房间已建立");

    let writer = tokio::spawn(async move {
        while let Some(msg) = host_rx.recv().await {
            let is_close = matches!(msg, Message::Close(_));
            if sink.send(msg).await.is_err() || is_close {
                break;
            }
        }
        let _ = sink.close().await;
    });

    if let Ok(ready) = serde_json::to_string(&RelayToHost::RoomReady {
        room_id: room_id.clone(),
        expires_at_unix,
    }) {
        let _ = host_tx.send(Message::Text(ready.into()));
    }

    while let Some(msg) = rx_stream.next().await {
        match msg {
            Ok(Message::Text(text)) => {
                let Ok(cmd) = serde_json::from_str::<HostToRelay>(&text) else {
                    continue;
                };
                match cmd {
                    HostToRelay::HostText { viewer_id, payload } => {
                        let target = hub
                            .rooms
                            .lock()
                            .unwrap()
                            .get(&room_id)
                            .and_then(|r| r.viewers.get(&viewer_id).cloned());
                        if let Some(vtx) = target {
                            let _ = vtx.send(Message::Text(payload.into()));
                        }
                    }
                    HostToRelay::KickViewer { viewer_id, reason } => {
                        let target = hub
                            .rooms
                            .lock()
                            .unwrap()
                            .get_mut(&room_id)
                            .and_then(|r| r.viewers.remove(&viewer_id));
                        if let Some(vtx) = target {
                            close_viewer_tx(&vtx, "revoked", &reason);
                        }
                    }
                    HostToRelay::Revoke => {
                        let drained = {
                            let mut rooms = hub.rooms.lock().unwrap();
                            if let Some(mut r) = rooms.remove(&room_id) {
                                r.revoked = true;
                                r.viewers.drain().collect::<Vec<_>>()
                            } else {
                                Vec::new()
                            }
                        };
                        for (_, vtx) in drained {
                            close_viewer_tx(&vtx, "revoked", "临时救援口令已被被控端一键吊销");
                        }
                        break;
                    }
                }
            }
            Ok(Message::Binary(bin)) => {
                if bin.len() <= 4 {
                    continue;
                }
                let viewer_id = u32::from_be_bytes(bin[0..4].try_into().unwrap());
                let target = hub
                    .rooms
                    .lock()
                    .unwrap()
                    .get(&room_id)
                    .and_then(|r| r.viewers.get(&viewer_id).cloned());
                if let Some(vtx) = target {
                    // 零明文盲转接：去掉前 4 字节路由 ID，原样转发 AES-256-GCM 密文
                    let _ = vtx.send(Message::Binary(bin[4..].to_vec().into()));
                }
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }

    let drained = {
        let mut rooms = hub.rooms.lock().unwrap();
        rooms
            .remove(&room_id)
            .map(|mut r| r.viewers.drain().collect::<Vec<_>>())
            .unwrap_or_default()
    };
    for (_, vtx) in drained {
        close_viewer_tx(&vtx, "host_closed", "被控端已结束临时救援通道");
    }
    writer.abort();
    info!(room = %room_id, "临时救援房间已关闭");
    Ok(())
}

fn close_viewer_tx(vtx: &mpsc::UnboundedSender<Message>, code: &str, reason: &str) {
    if let Ok(err_json) = serde_json::to_string(&RescueViewerText::Error {
        code: code.to_string(),
        message: reason.to_string(),
    }) {
        let _ = vtx.send(Message::Text(err_json.into()));
    }
    let _ = vtx.send(Message::Close(Some(CloseFrame {
        code: CloseCode::Normal,
        reason: reason.to_string().into(),
    })));
}

#[allow(clippy::result_large_err)]
pub(crate) async fn serve_viewer_ws<S>(
    hub: Arc<RescueHub>,
    stream: S,
    peer_ip: Option<IpAddr>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let room_slot: Arc<Mutex<Option<String>>> = Arc::default();
    let slot = room_slot.clone();
    let hub_check = hub.clone();
    let ip_for_rate = peer_ip.unwrap_or_else(|| IpAddr::from([127, 0, 0, 1]));

    let check = move |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
        if !hub_check.allow_viewer_attempt(ip_for_rate) {
            return Err(reject_status(StatusCode::TOO_MANY_REQUESTS, "尝试过于频繁，请稍后再试"));
        }
        let params = parse_query_params(req.uri().query().unwrap_or(""));
        let Some(room) = params.get("room").cloned() else {
            return Err(reject_status(StatusCode::BAD_REQUEST, "缺少 room 参数"));
        };
        if !is_valid_room_id(&room) {
            return Err(reject_status(StatusCode::BAD_REQUEST, "room 参数格式无效"));
        }
        *slot.lock().unwrap() = Some(room);
        Ok(resp)
    };

    let ws = tokio_tungstenite::accept_hdr_async(stream, check).await?;
    let room_id = room_slot
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| anyhow!("房间参数缺失"))?;

    let (mut sink, mut rx_stream) = ws.split();
    let (viewer_tx, mut viewer_rx) = mpsc::unbounded_channel::<Message>();

    enum AdmitOutcome {
        Ok {
            viewer_id: u32,
            host_tx: mpsc::UnboundedSender<Message>,
        },
        Reject(&'static str, &'static str),
    }

    let outcome = {
        let mut rooms = hub.rooms.lock().unwrap();
        let now = Instant::now();
        match rooms.get_mut(&room_id) {
            None => AdmitOutcome::Reject("not_found", "临时救援口令不存在、已过期或已被吊销"),
            Some(r) if r.revoked => {
                rooms.remove(&room_id);
                AdmitOutcome::Reject("revoked", "临时救援口令已被被控端吊销")
            }
            Some(r) if now >= r.expires_at => {
                if r.viewers.is_empty() {
                    rooms.remove(&room_id);
                }
                AdmitOutcome::Reject("expired", "临时救援口令已过期（超过 10 分钟有效期）")
            }
            Some(r) if r.viewers.len() >= hub.config.max_viewers_per_room => {
                AdmitOutcome::Reject("room_full", "当前救援房间在线人数已达上限")
            }
            Some(r) => {
                let vid = r.next_viewer_id;
                r.next_viewer_id = r.next_viewer_id.saturating_add(1);
                r.viewers.insert(vid, viewer_tx.clone());
                AdmitOutcome::Ok {
                    viewer_id: vid,
                    host_tx: r.host_tx.clone(),
                }
            }
        }
    };

    let (viewer_id, host_tx) = match outcome {
        AdmitOutcome::Ok { viewer_id, host_tx } => (viewer_id, host_tx),
        AdmitOutcome::Reject(code, msg) => {
            if let Ok(err_json) = serde_json::to_string(&RescueViewerText::Error {
                code: code.to_string(),
                message: msg.to_string(),
            }) {
                let _ = sink.send(Message::Text(err_json.into())).await;
            }
            let _ = sink
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Normal,
                    reason: msg.into(),
                })))
                .await;
            return Ok(());
        }
    };

    let writer = tokio::spawn(async move {
        while let Some(msg) = viewer_rx.recv().await {
            let is_close = matches!(msg, Message::Close(_));
            if sink.send(msg).await.is_err() || is_close {
                break;
            }
        }
        let _ = sink.close().await;
    });

    if let Ok(joined) = serde_json::to_string(&RelayToHost::ViewerJoined {
        viewer_id,
        client_ip: peer_ip.map(|ip| ip.to_string()),
    }) {
        let _ = host_tx.send(Message::Text(joined.into()));
    }

    let vid_bytes = viewer_id.to_be_bytes();
    while let Some(msg) = rx_stream.next().await {
        match msg {
            Ok(Message::Text(text)) => {
                if text.len() > MAX_VIEWER_TEXT_BYTES {
                    break;
                }
                if let Ok(wrapped) = serde_json::to_string(&RelayToHost::ViewerText {
                    viewer_id,
                    payload: text.to_string(),
                }) && host_tx.send(Message::Text(wrapped.into())).is_err()
                {
                    break;
                }
            }
            Ok(Message::Binary(bin)) => {
                let mut wire = Vec::with_capacity(4 + bin.len());
                wire.extend_from_slice(&vid_bytes);
                wire.extend_from_slice(&bin);
                if host_tx.send(Message::Binary(wire.into())).is_err() {
                    break;
                }
            }
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => {}
        }
    }

    {
        let mut rooms = hub.rooms.lock().unwrap();
        if let Some(r) = rooms.get_mut(&room_id) {
            r.viewers.remove(&viewer_id);
        }
    }
    if let Ok(left) = serde_json::to_string(&RelayToHost::ViewerLeft {
        viewer_id,
        reason: "连接已关闭".into(),
    }) {
        let _ = host_tx.send(Message::Text(left.into()));
    }
    writer.abort();
    Ok(())
}

/// 为自建 HTTPS 救援端口加载或生成 TLS 配置（复用 data_dir 中的自签或手动证书）
pub fn build_rescue_tls_acceptor(
    data_dir: &Path,
    cert_path: Option<&Path>,
    key_path: Option<&Path>,
    san_hosts: &[String],
) -> Result<(tokio_rustls::TlsAcceptor, String)> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let (certs, key) = if let (Some(cp), Some(kp)) = (cert_path, key_path) {
        let cert_pem = std::fs::read(cp).with_context(|| format!("读取证书失败：{}", cp.display()))?;
        let key_pem = std::fs::read(kp).with_context(|| format!("读取私钥失败：{}", kp.display()))?;
        let certs: Vec<_> = CertificateDer::pem_slice_iter(&cert_pem)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| anyhow!("解析证书失败：{e}"))?;
        let key = PrivateKeyDer::from_pem_slice(&key_pem)
            .map_err(|e| anyhow!("解析私钥失败：{e}"))?;
        (certs, key)
    } else {
        std::fs::create_dir_all(data_dir)?;
        let cp = data_dir.join("rescue-cert.pem");
        let kp = data_dir.join("rescue-key.pem");
        let hp = data_dir.join("rescue-cert-hosts");
        let mut hosts = san_hosts.to_vec();
        hosts.extend(["localhost".to_string(), "127.0.0.1".to_string()]);
        hosts.sort();
        hosts.dedup();
        let sig = hosts.join(",");
        if cp.exists()
            && kp.exists()
            && std::fs::read_to_string(&hp).ok().as_deref().map(str::trim) == Some(sig.as_str())
        {
            let cert_pem = std::fs::read(&cp)?;
            let key_pem = std::fs::read(&kp)?;
            let certs: Vec<_> = CertificateDer::pem_slice_iter(&cert_pem)
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| anyhow!("解析救援自签证书失败：{e}"))?;
            let key = PrivateKeyDer::from_pem_slice(&key_pem)
                .map_err(|e| anyhow!("解析救援自签私钥失败：{e}"))?;
            (certs, key)
        } else {
            let ck = rcgen::generate_simple_self_signed(hosts).context("生成救援 HTTPS 自签证书失败")?;
            let cert_pem = ck.cert.pem();
            let key_pem = ck.signing_key.serialize_pem();
            p2pcli_core::store::write_private(&kp, key_pem.as_bytes())?;
            std::fs::write(&cp, cert_pem.as_bytes())?;
            std::fs::write(&hp, format!("{sig}\n"))?;
            let certs: Vec<_> = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| anyhow!("解析救援自签证书失败：{e}"))?;
            let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
                .map_err(|e| anyhow!("解析救援自签私钥失败：{e}"))?;
            (certs, key)
        }
    };

    let fp = p2pcli_core::relay::cert_sha256_hex(certs[0].as_ref());
    let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("ring supports TLS 1.2/1.3")
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .context("构造救援 HTTPS ServerConfig 失败")?;
    Ok((tokio_rustls::TlsAcceptor::from(Arc::new(cfg)), fp))
}
