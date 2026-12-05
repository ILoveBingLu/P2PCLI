//! HTTP/HTTPS 代理转发与本地热切换垫片：
//! 1. [`serve_direct_http_proxy`]：在主控端把来自受控端的 HTTP/CONNECT 请求直接通过操作系统网络栈转出
//!    （自动走主控机系统 TUN / VPN，无需填写外部代理端口），并严格拦截回环与未指定地址防 SSRF。
//! 2. [`LocalProxyShim`]：在受控端本地 `127.0.0.1` 监听的路由垫片，供 `code serve-web` 等子进程固定使用；
//!    可在不重启子进程的前提下实时在「受控机直连」与「走主控机反向代理端口」间热切换。

use std::io;
use std::net::{IpAddr, SocketAddr};
#[cfg(any(feature = "host", test))]
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
#[cfg(any(feature = "host", test))]
use tokio::net::TcpListener;
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;
use url::Url;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const DIAL_TIMEOUT: Duration = Duration::from_secs(15);

/// 拦截指向受控/主控机本机回环或未指定地址的代理目标，防止 SSRF。
fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_unspecified(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
    }
}

fn is_blocked_hostname(host: &str) -> bool {
    let lower = host.trim().trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    lower == "localhost" || lower.ends_with(".localhost")
}

async fn resolve_and_connect(host: &str, port: u16, allow_loopback: bool) -> std::result::Result<TcpStream, (u16, String)> {
    let clean_host = host.trim().trim_start_matches('[').trim_end_matches(']');
    if clean_host.is_empty() || port == 0 {
        return Err((400, "无效目标地址".into()));
    }
    if !allow_loopback && is_blocked_hostname(clean_host) {
        return Err((403, "禁止经代理访问本机回环地址".into()));
    }
    if let Ok(ip) = clean_host.parse::<IpAddr>() {
        if !allow_loopback && is_blocked_ip(ip) {
            return Err((403, "禁止经代理访问本机回环地址".into()));
        }
        let stream = timeout(DIAL_TIMEOUT, TcpStream::connect(SocketAddr::new(ip, port)))
            .await
            .map_err(|_| (504, "连接目标超时".into()))?
            .map_err(|e| (502, format!("连接目标失败：{e}")))?;
        let _ = stream.set_nodelay(true);
        return Ok(stream);
    }

    let addrs: Vec<SocketAddr> = timeout(DIAL_TIMEOUT, lookup_host((clean_host, port)))
        .await
        .map_err(|_| (504, "解析目标域名超时".into()))?
        .map_err(|e| (502, format!("解析目标域名失败：{e}")))?
        .collect();
    if addrs.is_empty() {
        return Err((502, "目标域名未解析出可用地址".into()));
    }
    if !allow_loopback && addrs.iter().any(|a| is_blocked_ip(a.ip())) {
        return Err((403, "禁止经代理访问本机回环地址".into()));
    }
    let mut last_err = None;
    for addr in addrs {
        match timeout(DIAL_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(e)) => last_err = Some(e.to_string()),
            Err(_) => last_err = Some("连接超时".into()),
        }
    }
    Err((502, format!("连接目标失败：{}", last_err.unwrap_or_default())))
}

fn parse_authority(authority: &str) -> Option<(String, u16)> {
    let authority = authority.trim();
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, port_part) = rest.split_once("]:")?;
        let port = port_part.parse().ok()?;
        return Some((host.to_string(), port));
    }
    let (host, port_str) = authority.rsplit_once(':')?;
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port_str.parse().ok()?))
}

async fn write_http_error<W: AsyncWrite + Unpin>(w: &mut W, code: u16, msg: &str) -> Result<()> {
    let reason = match code {
        400 => "Bad Request",
        403 => "Forbidden",
        405 => "Method Not Allowed",
        502 => "Bad Gateway",
        504 => "Gateway Timeout",
        _ => "Error",
    };
    let body = msg.as_bytes();
    let header = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    w.write_all(header.as_bytes()).await?;
    w.write_all(body).await?;
    w.flush().await?;
    Ok(())
}

/// 统计实时读写字节数的流包装器，用于向界面回传下载进度或带宽统计。
struct CountedStream<S> {
    inner: S,
    counter: Option<Arc<AtomicU64>>,
}

impl<S> CountedStream<S> {
    fn new(inner: S, counter: Option<Arc<AtomicU64>>) -> Self {
        Self { inner, counter }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for CountedStream<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let res = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &res {
            let delta = buf.filled().len().saturating_sub(before) as u64;
            if delta > 0
                && let Some(c) = &self.counter
            {
                c.fetch_add(delta, Ordering::Relaxed);
            }
        }
        res
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CountedStream<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let res = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &res
            && *n > 0
            && let Some(c) = &self.counter
        {
            c.fetch_add(*n as u64, Ordering::Relaxed);
        }
        res
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

async fn read_http_head<S: AsyncRead + Unpin>(stream: &mut S) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 2048];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(pos + 4);
            return Ok(Some((buf, rest)));
        }
        if buf.len() >= MAX_HEADER_BYTES {
            bail!("HTTP 请求头过长");
        }
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            bail!("连接在发送完整 HTTP 请求头前关闭");
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

/// 把一条经隧道或本地发来的 HTTP/CONNECT 请求直接通过本机网络栈转出。
pub async fn serve_direct_http_proxy<S: AsyncRead + AsyncWrite + Unpin>(stream: S) -> Result<()> {
    serve_direct_http_proxy_inner(stream, false, None).await
}

async fn serve_direct_http_proxy_inner<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    allow_loopback: bool,
    counter: Option<Arc<AtomicU64>>,
) -> Result<()> {
    let Some((head_bytes, rest)) = read_http_head(&mut stream).await? else {
        return Ok(());
    };
    let head_str = std::str::from_utf8(&head_bytes).context("HTTP 请求头不是有效 UTF-8")?;
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next().unwrap_or_default();
    let mut parts = req_line.split_whitespace();
    let (Some(method), Some(target), Some(version)) = (parts.next(), parts.next(), parts.next()) else {
        write_http_error(&mut stream, 400, "无效 HTTP 请求行").await?;
        return Ok(());
    };

    if method.eq_ignore_ascii_case("CONNECT") {
        let Some((host, port)) = parse_authority(target) else {
            write_http_error(&mut stream, 400, "CONNECT 目标格式无效").await?;
            return Ok(());
        };
        let mut upstream = match resolve_and_connect(&host, port, allow_loopback).await {
            Ok(s) => s,
            Err((code, msg)) => {
                write_http_error(&mut stream, code, &msg).await?;
                return Ok(());
            }
        };
        stream.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
        stream.flush().await?;
        if !rest.is_empty() {
            if let Some(c) = &counter {
                c.fetch_add(rest.len() as u64, Ordering::Relaxed);
            }
            upstream.write_all(&rest).await?;
        }
        let mut client = CountedStream::new(stream, counter);
        let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        return Ok(());
    }

    // 普通 HTTP 代理请求：将 absolute-form URL 转为 origin-form 后转发
    let Ok(url) = Url::parse(target) else {
        write_http_error(&mut stream, 400, "仅支持代理 absolute-form HTTP URL 或 CONNECT").await?;
        return Ok(());
    };
    if url.scheme() != "http" {
        write_http_error(&mut stream, 400, "普通代理请求仅支持 http://，HTTPS 请使用 CONNECT").await?;
        return Ok(());
    }
    let Some(host) = url.host_str() else {
        write_http_error(&mut stream, 400, "请求 URL 缺少主机名").await?;
        return Ok(());
    };
    let port = url.port_or_known_default().unwrap_or(80);
    let mut upstream = match resolve_and_connect(host, port, allow_loopback).await {
        Ok(s) => s,
        Err((code, msg)) => {
            write_http_error(&mut stream, code, &msg).await?;
            return Ok(());
        }
    };

    let origin_path = &url[url::Position::BeforePath..];
    let origin_path = if origin_path.is_empty() { "/" } else { origin_path };
    let mut out_head = format!("{method} {origin_path} {version}\r\n");
    let mut has_host = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, _)) = line.split_once(':') else {
            continue;
        };
        let lower = name.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "proxy-connection" | "proxy-authorization" | "connection") {
            continue;
        }
        if lower == "host" {
            has_host = true;
        }
        out_head.push_str(line);
        out_head.push_str("\r\n");
    }
    if !has_host {
        if let Some(p) = url.port() {
            out_head.push_str(&format!("Host: {host}:{p}\r\n"));
        } else {
            out_head.push_str(&format!("Host: {host}\r\n"));
        }
    }
    out_head.push_str("Connection: close\r\n\r\n");

    upstream.write_all(out_head.as_bytes()).await?;
    if !rest.is_empty() {
        upstream.write_all(&rest).await?;
    }
    let mut client = CountedStream::new(stream, counter);
    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

/// 受控端本地路由垫片当前的上游出口。
#[cfg(feature = "host")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShimUpstream {
    /// 受控机自身网络栈直连目标。
    Direct,
    /// 转发到由主控端反向借网在本机回环打开的 HTTP 代理端口。
    HttpProxy(u16),
}

/// 受控端本地 HTTP 代理路由垫片：固定绑定在 `127.0.0.1` 的随机端口上，
/// 允许随时在直连与主控机反向代理端口间切换而无需重启使用它的子进程。
#[cfg(feature = "host")]
pub struct LocalProxyShim {
    port: u16,
    upstream: Arc<std::sync::RwLock<ShimUpstream>>,
    gen_tx: Arc<tokio::sync::watch::Sender<u64>>,
    bytes_transferred: Arc<AtomicU64>,
    task: tokio::task::JoinHandle<()>,
}

#[cfg(feature = "host")]
impl LocalProxyShim {
    pub async fn start(initial: ShimUpstream) -> Result<Self> {
        Self::start_with_policy(initial, false).await
    }

    async fn start_with_policy(initial: ShimUpstream, allow_loopback: bool) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .context("绑定本地代理路由垫片端口失败")?;
        let port = listener.local_addr()?.port();
        let upstream = Arc::new(std::sync::RwLock::new(initial));
        let (gen_tx, _) = tokio::sync::watch::channel(0u64);
        let gen_tx = Arc::new(gen_tx);
        let bytes_transferred = Arc::new(AtomicU64::new(0));

        let upstream_task = upstream.clone();
        let gen_tx_task = gen_tx.clone();
        let bytes_task = bytes_transferred.clone();
        let task = tokio::spawn(async move {
            let mut running = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((tcp, _)) = accepted else { continue };
                        let _ = tcp.set_nodelay(true);
                        let target = *upstream_task.read().unwrap();
                        let mut gen_rx = gen_tx_task.subscribe();
                        let bytes = bytes_task.clone();
                        running.spawn(async move {
                            match target {
                                ShimUpstream::HttpProxy(rev_port) => {
                                    if let Ok(Ok(mut up)) = timeout(DIAL_TIMEOUT, TcpStream::connect((Ipv4Addr::LOCALHOST, rev_port))).await {
                                        let _ = up.set_nodelay(true);
                                        let mut client = CountedStream::new(tcp, Some(bytes));
                                        let _ = tokio::io::copy_bidirectional(&mut client, &mut up).await;
                                    }
                                }
                                ShimUpstream::Direct => {
                                    let observed_gen = *gen_rx.borrow();
                                    tokio::select! {
                                        res = serve_direct_http_proxy_inner(tcp, allow_loopback, Some(bytes)) => {
                                            if let Err(e) = res {
                                                tracing::debug!("本地代理垫片直连处理结束：{e:#}");
                                            }
                                        }
                                        res = gen_rx.wait_for(|g| *g != observed_gen) => {
                                            let _ = res;
                                        }
                                    }
                                }
                            }
                        });
                    }
                    Some(_) = running.join_next(), if !running.is_empty() => {}
                }
            }
        });

        Ok(Self {
            port,
            upstream,
            gen_tx,
            bytes_transferred,
            task,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn proxy_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn upstream(&self) -> ShimUpstream {
        *self.upstream.read().unwrap()
    }

    pub fn bytes_transferred(&self) -> u64 {
        self.bytes_transferred.load(Ordering::Relaxed)
    }

    /// 切换上游出口；当 `abort_inflight_direct` 为真时，立即中断当前卡住的直连传输。
    pub fn set_upstream(&self, next: ShimUpstream, abort_inflight_direct: bool) {
        *self.upstream.write().unwrap() = next;
        if abort_inflight_direct {
            self.gen_tx.send_modify(|g| *g = g.wrapping_add(1));
        }
    }
}

#[cfg(feature = "host")]
impl Drop for LocalProxyShim {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    async fn send_raw(addr: SocketAddr, payload: &[u8]) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(payload).await.unwrap();
        let mut out = Vec::new();
        let _ = timeout(Duration::from_secs(3), s.read_to_end(&mut out)).await;
        String::from_utf8_lossy(&out).to_string()
    }

    #[tokio::test]
    async fn blocks_loopback_targets_by_default() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = serve_direct_http_proxy(s).await;
                });
            }
        });

        for target in ["127.0.0.1:8080", "localhost:8080", "[::1]:8080", "0.0.0.0:8080"] {
            let resp = send_raw(addr, format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes()).await;
            assert!(resp.starts_with("HTTP/1.1 403 Forbidden"), "{target} -> {resp}");
        }
        let resp = send_raw(addr, b"GET http://127.0.0.1:8080/hello HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n\r\n").await;
        assert!(resp.starts_with("HTTP/1.1 403 Forbidden"), "plain http -> {resp}");
    }

    #[tokio::test]
    async fn forwards_connect_and_plain_http_when_allowed() {
        let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let target_port = target.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = target.accept().await else { break };
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /test ") {
                        assert!(!req.to_ascii_lowercase().contains("proxy-connection"));
                        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nplain").await;
                    } else if req == "PING" {
                        let _ = s.write_all(b"PONG").await;
                    }
                });
            }
        });

        let proxy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let proxy_addr = proxy.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((s, _)) = proxy.accept().await {
                tokio::spawn(async move {
                    let _ = serve_direct_http_proxy_inner(s, true, None).await;
                });
            }
        });

        // 1. Plain HTTP forwarding
        let resp = send_raw(
            proxy_addr,
            format!("GET http://127.0.0.1:{target_port}/test HTTP/1.1\r\nHost: 127.0.0.1:{target_port}\r\nProxy-Connection: keep-alive\r\n\r\n").as_bytes(),
        )
        .await;
        assert!(resp.contains("HTTP/1.1 200 OK") && resp.ends_with("plain"), "{resp}");

        // 2. CONNECT tunnel
        let mut s = TcpStream::connect(proxy_addr).await.unwrap();
        s.write_all(format!("CONNECT 127.0.0.1:{target_port} HTTP/1.1\r\nHost: 127.0.0.1:{target_port}\r\n\r\n").as_bytes()).await.unwrap();
        let mut head = [0u8; 64];
        let n = s.read(&mut head).await.unwrap();
        assert!(String::from_utf8_lossy(&head[..n]).starts_with("HTTP/1.1 200"), "{}", String::from_utf8_lossy(&head[..n]));
        s.write_all(b"PING").await.unwrap();
        let mut body = [0u8; 16];
        let n = s.read(&mut body).await.unwrap();
        assert_eq!(&body[..n], b"PONG");
    }

    #[cfg(feature = "host")]
    #[tokio::test]
    async fn shim_hot_switches_without_restarting() {
        let mock_rev = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mock_rev_port = mock_rev.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = mock_rev.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 256];
                    let _ = s.read(&mut buf).await;
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nprox!").await;
                });
            }
        });

        let shim = LocalProxyShim::start(ShimUpstream::Direct).await.unwrap();
        let shim_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, shim.port()));

        // Direct mode hits SSRF 403 for 127.0.0.1 target
        let resp1 = send_raw(shim_addr, b"CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: 127.0.0.1:443\r\n\r\n").await;
        assert!(resp1.starts_with("HTTP/1.1 403 Forbidden"), "{resp1}");

        // Hot-switch same shim port to HttpProxy(mock_rev_port)
        shim.set_upstream(ShimUpstream::HttpProxy(mock_rev_port), true);
        let resp2 = send_raw(shim_addr, b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n").await;
        assert!(resp2.ends_with("prox!"), "{resp2}");
        assert!(shim.bytes_transferred() > 0);
    }
}
