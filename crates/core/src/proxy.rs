//! HTTP CONNECT（含 Basic 认证）与 SOCKS5（含账号密码认证）代理隧道、系统代理自动探测，
//! 以及供仅支持 HTTP 代理的组件复用的本机回环 HTTP -> SOCKS5 桥接。

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use url::Url;

const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const BRIDGE_HEADER_TIMEOUT: Duration = Duration::from_secs(15);
const BRIDGE_MAX_HEADER_BYTES: usize = 16 * 1024;

/// 探测到的系统代理信息，用于界面展示与“自动跟随系统代理”模式。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxyInfo {
    pub url: Option<String>,
    pub source: String,
}

pub fn is_socks5(url: &Url) -> bool {
    matches!(url.scheme(), "socks5" | "socks5h")
}

/// 掩码化展示代理 URL 中的密码，避免凭据直接暴露在状态栏或日志中。
pub fn redact_proxy_url(url: &Url) -> String {
    if url.password().is_some() {
        let mut copy = url.clone();
        let _ = copy.set_password(Some("***"));
        return copy.to_string();
    }
    url.to_string()
}

fn decode_userinfo_component(raw: &str) -> Result<String> {
    if !raw.as_bytes().contains(&b'%') {
        return Ok(raw.to_string());
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                bail!("代理账号或密码里的百分号转义不完整");
            }
            let hex_str = std::str::from_utf8(&bytes[i + 1..i + 3])
                .context("代理账号或密码包含无效转义")?;
            let val = u8::from_str_radix(hex_str, 16)
                .map_err(|_| anyhow!("代理账号或密码包含无效的十六进制转义 %{hex_str}"))?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).context("代理账号或密码不是有效的 UTF-8 文本")
}

fn decoded_credentials(proxy: &Url) -> Result<Option<(String, String)>> {
    if proxy.username().is_empty() && proxy.password().is_none() {
        return Ok(None);
    }
    let user = decode_userinfo_component(proxy.username())?;
    let pass = match proxy.password() {
        Some(p) => decode_userinfo_component(p)?,
        None => String::new(),
    };
    Ok(Some((user, pass)))
}

/// 校验并解析代理地址：支持 `http://`、`socks5://`、`socks5h://` 及可选 `user:pass@` 认证。
pub fn parse_proxy(value: &str) -> Result<Url> {
    let url = Url::parse(value.trim())
        .context("代理地址格式不对，请填写 http://主机:端口 或 socks5://主机:端口")?;
    let scheme_ok = matches!(url.scheme(), "http" | "socks5" | "socks5h");
    if !scheme_ok
        || url.host_str().is_none_or(|h| h.is_empty())
        || !matches!(url.port_or_known_default(), Some(1..=65535))
    {
        bail!("代理地址必须是 http://[账号:密码@]主机:端口 或 socks5://[账号:密码@]主机:端口");
    }
    if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
        bail!("代理地址不能包含路径、查询参数或片段");
    }
    if let Some((user, pass)) = decoded_credentials(&url)?
        && is_socks5(&url)
    {
        if user.len() > 255 {
            bail!("SOCKS5 代理用户名长度不能超过 255 字节");
        }
        if pass.len() > 255 {
            bail!("SOCKS5 代理密码长度不能超过 255 字节");
        }
    }
    Ok(url)
}

fn format_host_port(host: &str, port: u16) -> String {
    let clean = host.trim().trim_start_matches('[').trim_end_matches(']');
    if clean.contains(':') {
        format!("[{clean}]:{port}")
    } else {
        format!("{clean}:{port}")
    }
}

fn split_authority(authority: &str) -> Result<(String, u16)> {
    let trimmed = authority.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .context("目标地址方括号不匹配")?;
        let port_str = after
            .strip_prefix(':')
            .context("目标地址缺少端口")?;
        let port: u16 = port_str.parse().context("目标端口无效")?;
        if host.is_empty() || port == 0 {
            bail!("目标地址无效：{authority}");
        }
        return Ok((host.to_string(), port));
    }
    let (host, port_str) = trimmed
        .rsplit_once(':')
        .context("目标地址缺少端口")?;
    let port: u16 = port_str.parse().context("目标端口无效")?;
    if host.is_empty() || port == 0 {
        bail!("目标地址无效：{authority}");
    }
    Ok((host.to_string(), port))
}

/// 建立经由 HTTP CONNECT 或 SOCKS5 代理通往 `authority`（`host:port`）的 TCP 隧道。
/// 调用方应在外层配合整体超时限制。
pub async fn tunnel(proxy: &Url, authority: &str) -> Result<TcpStream> {
    let host = proxy.host_str().context("代理地址缺少主机")?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = proxy.port_or_known_default().context("代理地址缺少端口")?;
    let mut stream = tokio::time::timeout(PROXY_CONNECT_TIMEOUT, TcpStream::connect((host, port)))
        .await
        .context("连接代理服务器超时")?
        .with_context(|| format!("连接代理服务器 {host}:{port} 失败"))?;
    stream.set_nodelay(true)?;

    if is_socks5(proxy) {
        socks5_handshake(&mut stream, proxy, authority).await?;
    } else {
        http_connect_handshake(&mut stream, proxy, authority).await?;
    }
    Ok(stream)
}

async fn http_connect_handshake(
    stream: &mut TcpStream,
    proxy: &Url,
    authority: &str,
) -> Result<()> {
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some((user, pass)) = decoded_credentials(proxy)? {
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        req.push_str(&format!("Proxy-Authorization: Basic {encoded}\r\n"));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .await
        .context("发送 HTTP 代理连接请求失败")?;

    // 只读到响应头结尾，绝不多吞属于后续 TLS/WebSocket 流的字节
    let mut header = Vec::new();
    loop {
        if header.len() >= 8192 {
            bail!("HTTP 代理响应头过长");
        }
        header.push(
            stream
                .read_u8()
                .await
                .context("HTTP 代理在握手时断开连接")?,
        );
        if header.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let text = std::str::from_utf8(&header).context("HTTP 代理返回了无效响应")?;
    let mut status = text.lines().next().unwrap_or_default().split_whitespace();
    let version = status.next().unwrap_or_default();
    let code = status.next().unwrap_or_default();
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        bail!("代理未返回 HTTP 响应，请确认代理协议和端口是否正确");
    }
    let code: u16 = code.parse().context("HTTP 代理返回了无效状态码")?;
    if code == 407 {
        bail!("HTTP 代理身份认证失败，请检查代理账号和密码");
    }
    if !(200..300).contains(&code) {
        bail!("HTTP 代理拒绝连接（状态码 {code}）");
    }
    Ok(())
}

async fn socks5_handshake(
    stream: &mut TcpStream,
    proxy: &Url,
    authority: &str,
) -> Result<()> {
    let creds = decoded_credentials(proxy)?;
    let greeting: &[u8] = if creds.is_some() {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    stream
        .write_all(greeting)
        .await
        .context("发送 SOCKS5 握手请求失败")?;

    let mut method_rep = [0u8; 2];
    stream
        .read_exact(&mut method_rep)
        .await
        .context("SOCKS5 代理在协商阶段断开连接")?;
    if method_rep[0] != 0x05 {
        bail!(
            "代理返回了非 SOCKS5 协议版本 0x{:02x}，请确认代理协议设置",
            method_rep[0]
        );
    }
    match method_rep[1] {
        0x00 => {}
        0x02 => {
            let Some((user, pass)) = creds else {
                bail!("SOCKS5 代理要求用户名密码认证，请在代理地址中填写 账号:密码@");
            };
            let ub = user.as_bytes();
            let pb = pass.as_bytes();
            if ub.len() > 255 || pb.len() > 255 {
                bail!("SOCKS5 代理账号或密码超过 255 字节");
            }
            let mut auth = Vec::with_capacity(3 + ub.len() + pb.len());
            auth.push(0x01);
            auth.push(ub.len() as u8);
            auth.extend_from_slice(ub);
            auth.push(pb.len() as u8);
            auth.extend_from_slice(pb);
            stream
                .write_all(&auth)
                .await
                .context("发送 SOCKS5 认证凭据失败")?;
            let mut auth_rep = [0u8; 2];
            stream
                .read_exact(&mut auth_rep)
                .await
                .context("读取 SOCKS5 认证响应失败")?;
            if auth_rep[0] != 0x01 || auth_rep[1] != 0x00 {
                bail!("SOCKS5 代理账号或密码认证失败（状态码 0x{:02x}）", auth_rep[1]);
            }
        }
        0xFF => bail!("SOCKS5 代理拒绝了所有认证方式（请检查是否需要账号密码）"),
        other => bail!("SOCKS5 代理返回了不支持的认证方式 0x{other:02x}"),
    }

    let (target_host, target_port) = split_authority(authority)?;
    let mut req = Vec::with_capacity(10 + target_host.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    match target_host.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => {
            req.push(0x01);
            req.extend_from_slice(&v4.octets());
        }
        Ok(IpAddr::V6(v6)) => {
            req.push(0x04);
            req.extend_from_slice(&v6.octets());
        }
        Err(_) => {
            let hb = target_host.as_bytes();
            if hb.len() > 255 {
                bail!("目标域名过长：{target_host}");
            }
            req.push(0x03);
            req.push(hb.len() as u8);
            req.extend_from_slice(hb);
        }
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    stream
        .write_all(&req)
        .await
        .context("发送 SOCKS5 CONNECT 请求失败")?;

    let mut hdr = [0u8; 4];
    stream
        .read_exact(&mut hdr)
        .await
        .context("读取 SOCKS5 CONNECT 响应失败")?;
    if hdr[0] != 0x05 {
        bail!("SOCKS5 代理返回了无效版本 0x{:02x}", hdr[0]);
    }
    if hdr[1] != 0x00 {
        let desc = match hdr[1] {
            0x01 => "常规 SOCKS 服务器失败",
            0x02 => "代理规则不允许连接到该目标",
            0x03 => "网络不可达",
            0x04 => "目标主机不可达",
            0x05 => "目标主机拒绝连接",
            0x06 => "TTL 超时",
            0x07 => "不支持的 SOCKS 命令",
            0x08 => "不支持的地址类型",
            _ => "未知错误",
        };
        bail!("SOCKS5 代理拒绝连接（0x{:02x}: {desc}）", hdr[1]);
    }
    // 读完服务端返回的绑定地址与端口，确保流指针精确停在目标应用层协议起点
    let drain_len = match hdr[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let len = stream
                .read_u8()
                .await
                .context("读取 SOCKS5 响应域名长度失败")? as usize;
            len + 2
        }
        other => bail!("SOCKS5 代理返回了未知地址类型 0x{other:02x}"),
    };
    let mut discard = vec![0u8; drain_len];
    stream
        .read_exact(&mut discard)
        .await
        .context("读取 SOCKS5 绑定地址失败")?;
    Ok(())
}

/// 本机回环 HTTP -> 上游代理（SOCKS5/HTTP）桥接。
/// 让仅接受 `http://[user:pass@]host:port` 的组件（`iroh` / `iroh-relay` / `reqwest`）也能透明走 SOCKS5（含认证）。
pub struct LocalHttpProxyBridge {
    url: Url,
    task: JoinHandle<()>,
}

impl Drop for LocalHttpProxyBridge {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LocalHttpProxyBridge {
    pub async fn start(upstream: Url) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("启动本地代理桥接监听失败")?;
        let local_addr = listener.local_addr()?;
        let secret: [u8; 16] = rand::random();
        let pass = hex::encode(secret);
        let expected_auth = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(format!("p2pcli:{pass}"))
        );
        let url = Url::parse(&format!(
            "http://p2pcli:{pass}@127.0.0.1:{}",
            local_addr.port()
        ))?;
        let expected_auth = Arc::new(expected_auth);

        let task = tokio::spawn(async move {
            loop {
                let Ok((client, _)) = listener.accept().await else {
                    break;
                };
                let upstream = upstream.clone();
                let expected_auth = expected_auth.clone();
                tokio::spawn(async move {
                    let _ = handle_bridge_conn(client, upstream, &expected_auth).await;
                });
            }
        });

        Ok(Self { url, task })
    }

    pub fn http_url(&self) -> Url {
        self.url.clone()
    }
}

async fn handle_bridge_conn(
    mut client: TcpStream,
    upstream: Url,
    expected_auth: &str,
) -> Result<()> {
    let _ = client.set_nodelay(true);
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let header_end = tokio::time::timeout(BRIDGE_HEADER_TIMEOUT, async {
        loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok(pos + 4);
            }
            if buf.len() >= BRIDGE_MAX_HEADER_BYTES {
                bail!("HTTP proxy header too large");
            }
            let n = client.read(&mut tmp).await?;
            if n == 0 {
                bail!("client closed before proxy headers completed");
            }
            buf.extend_from_slice(&tmp[..n]);
        }
    })
    .await
    .context("bridge header read timeout")??;

    let leftover = &buf[header_end..];
    let header_str = std::str::from_utf8(&buf[..header_end - 4]).context("invalid UTF-8 headers")?;
    let mut lines = header_str.split("\r\n");
    let request_line = lines.next().context("missing request line")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().context("missing method")?;
    let target = parts.next().context("missing target")?;
    let version = parts.next().unwrap_or("HTTP/1.1");

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut authorized = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("proxy-authorization") {
                if val == expected_auth {
                    authorized = true;
                }
                continue;
            }
            if key.eq_ignore_ascii_case("proxy-connection") {
                continue;
            }
            headers.push((key.to_string(), val.to_string()));
        }
    }

    if !authorized {
        let _ = client
            .write_all(
                b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"p2pcli\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return Ok(());
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        let mut remote = match tunnel(&upstream, target).await {
            Ok(s) => s,
            Err(e) => {
                let msg = format!("Bad Gateway: {e:#}");
                let resp = format!(
                    "HTTP/1.1 502 Bad Gateway\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg}",
                    msg.len()
                );
                let _ = client.write_all(resp.as_bytes()).await;
                return Err(e);
            }
        };
        let _ = remote.set_nodelay(true);
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        if !leftover.is_empty() {
            remote.write_all(leftover).await?;
        }
        let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
        return Ok(());
    }

    let req_url = Url::parse(target).context("plain HTTP proxy request requires absolute URL")?;
    if req_url.scheme() != "http" {
        let _ = client
            .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        bail!("unsupported plain proxy scheme: {}", req_url.scheme());
    }
    let host = req_url.host_str().context("HTTP target missing host")?;
    let port = req_url.port_or_known_default().unwrap_or(80);
    let authority = format_host_port(host, port);
    let mut remote = match tunnel(&upstream, &authority).await {
        Ok(s) => s,
        Err(e) => {
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            return Err(e);
        }
    };
    let _ = remote.set_nodelay(true);
    let mut path_and_query = req_url.path().to_string();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(q) = req_url.query() {
        path_and_query.push('?');
        path_and_query.push_str(q);
    }

    let mut out = format!("{method} {path_and_query} {version}\r\n");
    let mut has_host = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_host {
        let host_hdr = if port == 80 {
            let clean = host.trim_start_matches('[').trim_end_matches(']');
            if clean.contains(':') {
                format!("[{clean}]")
            } else {
                clean.to_string()
            }
        } else {
            authority
        };
        out.push_str(&format!("Host: {host_hdr}\r\n"));
    }
    out.push_str("\r\n");
    remote.write_all(out.as_bytes()).await?;
    if !leftover.is_empty() {
        remote.write_all(leftover).await?;
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
    Ok(())
}

fn normalize_detected_proxy(scheme: &str, host: &str, port: &str) -> Option<String> {
    let host = host.trim().trim_matches('\'').trim_matches('"');
    let port_num: u16 = port.trim().trim_matches('\'').trim_matches('"').parse().ok()?;
    if host.is_empty() || port_num == 0 {
        return None;
    }
    let candidate = format!("{scheme}://{}", format_host_port(host, port_num));
    parse_proxy(&candidate).ok().map(|u| u.to_string())
}

fn normalize_proxy_candidate(raw: &str, default_scheme: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('\'').trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("{default_scheme}://{trimmed}")
    };
    parse_proxy(&with_scheme).ok().map(|u| u.to_string())
}

/// 解析 macOS `scutil --proxy` 输出，优先读取 HTTP，其次 HTTPS，其次 SOCKS。
pub fn parse_macos_scutil_proxy(output: &str) -> Option<String> {
    let mut kv: HashMap<&str, &str> = HashMap::new();
    for line in output.lines() {
        let trimmed = line.trim();
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        kv.insert(k.trim(), v.trim());
    }
    if kv.get("HTTPEnable").copied() == Some("1")
        && let (Some(h), Some(p)) = (kv.get("HTTPProxy"), kv.get("HTTPPort"))
        && let Some(u) = normalize_detected_proxy("http", h, p)
    {
        return Some(u);
    }
    if kv.get("HTTPSEnable").copied() == Some("1")
        && let (Some(h), Some(p)) = (kv.get("HTTPSProxy"), kv.get("HTTPSPort"))
        && let Some(u) = normalize_detected_proxy("http", h, p)
    {
        return Some(u);
    }
    if kv.get("SOCKSEnable").copied() == Some("1")
        && let (Some(h), Some(p)) = (kv.get("SOCKSProxy"), kv.get("SOCKSPort"))
        && let Some(u) = normalize_detected_proxy("socks5h", h, p)
    {
        return Some(u);
    }
    None
}

/// 解析 Windows 注册表 `ProxyServer` 字符串（支持裸 `host:port` 或 `http=...;https=...;socks=...`）。
pub fn parse_windows_proxy_server(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains('=') {
        return normalize_proxy_candidate(trimmed, "http");
    }
    let mut http_entry = None;
    let mut https_entry = None;
    let mut socks_entry = None;
    for part in trimmed.split(';') {
        let Some((proto, addr)) = part.trim().split_once('=') else {
            continue;
        };
        match proto.trim().to_ascii_lowercase().as_str() {
            "http" => http_entry = Some(addr.trim()),
            "https" => https_entry = Some(addr.trim()),
            "socks" | "socks5" | "socks5h" => socks_entry = Some(addr.trim()),
            _ => {}
        }
    }
    if let Some(addr) = http_entry.or(https_entry)
        && let Some(u) = normalize_proxy_candidate(addr, "http")
    {
        return Some(u);
    }
    if let Some(addr) = socks_entry
        && let Some(u) = normalize_proxy_candidate(addr, "socks5h")
    {
        return Some(u);
    }
    None
}

/// 解析 Windows `reg.exe query` 对 `ProxyEnable` 与 `ProxyServer` 的输出。
pub fn parse_windows_reg_query(enable_output: &str, server_output: &str) -> Option<String> {
    let enabled = enable_output.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains("proxyenable")
            && lower
                .split_whitespace()
                .last()
                .is_some_and(|v| v == "0x1" || v == "1")
    });
    if !enabled {
        return None;
    }
    for line in server_output.lines() {
        let trimmed = line.trim();
        let Some(pos) = trimmed.to_ascii_lowercase().find("reg_sz") else {
            continue;
        };
        let after = trimmed[pos + "reg_sz".len()..].trim();
        if let Some(url) = parse_windows_proxy_server(after) {
            return Some(url);
        }
    }
    None
}

/// 解析 Linux GNOME `gsettings` 代理配置。
pub fn parse_gsettings_proxy(
    mode: &str,
    http_host: &str,
    http_port: &str,
    https_host: &str,
    https_port: &str,
    socks_host: &str,
    socks_port: &str,
) -> Option<String> {
    if mode.trim().trim_matches('\'') != "manual" {
        return None;
    }
    normalize_detected_proxy("http", http_host, http_port)
        .or_else(|| normalize_detected_proxy("http", https_host, https_port))
        .or_else(|| normalize_detected_proxy("socks5h", socks_host, socks_port))
}

/// 从常见代理环境变量读取有效代理 URL。
pub fn detect_env_proxy_from<F>(get: F) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    for key in [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ] {
        let Some(val) = get(key) else {
            continue;
        };
        if let Some(u) = normalize_proxy_candidate(&val, "http") {
            return Some(u);
        }
    }
    None
}

/// 自动探测当前操作系统或环境变量中的系统代理。
pub fn detect_system_proxy() -> SystemProxyInfo {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("scutil").arg("--proxy").output()
            && out.status.success()
            && let Ok(text) = std::str::from_utf8(&out.stdout)
            && let Some(url) = parse_macos_scutil_proxy(text)
        {
            return SystemProxyInfo {
                url: Some(url),
                source: "macos_scutil".to_string(),
            };
        }
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
        let enable = std::process::Command::new("reg.exe")
            .args(["query", key, "/v", "ProxyEnable"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let server = std::process::Command::new("reg.exe")
            .args(["query", key, "/v", "ProxyServer"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let (Ok(e), Ok(s)) = (enable, server)
            && e.status.success()
            && s.status.success()
            && let (Ok(e_txt), Ok(s_txt)) =
                (std::str::from_utf8(&e.stdout), std::str::from_utf8(&s.stdout))
            && let Some(url) = parse_windows_reg_query(e_txt, s_txt)
        {
            return SystemProxyInfo {
                url: Some(url),
                source: "windows_registry".to_string(),
            };
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(url) = detect_env_proxy_from(|k| std::env::var(k).ok()) {
            return SystemProxyInfo {
                url: Some(url),
                source: "env".to_string(),
            };
        }
        let gset = |schema: &str, key: &str| -> String {
            std::process::Command::new("gsettings")
                .args(["get", schema, key])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .unwrap_or_default()
        };
        let mode = gset("org.gnome.system.proxy", "mode");
        if mode.trim().trim_matches('\'') == "manual"
            && let Some(url) = parse_gsettings_proxy(
                &mode,
                &gset("org.gnome.system.proxy.http", "host"),
                &gset("org.gnome.system.proxy.http", "port"),
                &gset("org.gnome.system.proxy.https", "host"),
                &gset("org.gnome.system.proxy.https", "port"),
                &gset("org.gnome.system.proxy.socks", "host"),
                &gset("org.gnome.system.proxy.socks", "port"),
            )
        {
            return SystemProxyInfo {
                url: Some(url),
                source: "gnome_gsettings".to_string(),
            };
        }
    }

    if let Some(url) = detect_env_proxy_from(|k| std::env::var(k).ok()) {
        return SystemProxyInfo {
            url: Some(url),
            source: "env".to_string(),
        };
    }

    SystemProxyInfo {
        url: None,
        source: "none".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_proxy_addresses() {
        assert!(parse_proxy("http://127.0.0.1:7890").is_ok());
        assert!(parse_proxy("http://[::1]:7890").is_ok());
        assert!(parse_proxy("http://alice:s3cr3t@127.0.0.1:7890").is_ok());
        assert!(parse_proxy("socks5://127.0.0.1:1080").is_ok());
        assert!(parse_proxy("socks5h://127.0.0.1:1080").is_ok());
        assert!(parse_proxy("socks5://user:pass@127.0.0.1:1080").is_ok());
        assert!(parse_proxy("socks5://u%401:p%3A1@[::1]:1080").is_ok());
        for invalid in [
            "socks5://localhost",
            "https://localhost",
            "http://localhost/path",
            "socks5://localhost:1080/path",
            "http://localhost?x=1",
            "http://localhost:0",
            "socks5://localhost:0",
        ] {
            assert!(parse_proxy(invalid).is_err(), "{invalid}");
        }

        let u = parse_proxy("socks5://alice:secret123@127.0.0.1:1080").unwrap();
        assert_eq!(
            redact_proxy_url(&u),
            "socks5://alice:***@127.0.0.1:1080"
        );
    }

    #[test]
    fn parse_system_proxy_variants() {
        let mac_http = r#"
<dictionary> {
  HTTPEnable : 1
  HTTPPort : 7897
  HTTPProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 7898
  SOCKSProxy : 127.0.0.1
}
"#;
        assert_eq!(
            parse_macos_scutil_proxy(mac_http).as_deref(),
            Some("http://127.0.0.1:7897/")
        );

        let mac_socks = r#"
<dictionary> {
  HTTPEnable : 0
  SOCKSEnable : 1
  SOCKSPort : 1080
  SOCKSProxy : ::1
}
"#;
        assert_eq!(
            parse_macos_scutil_proxy(mac_socks).as_deref(),
            Some("socks5h://[::1]:1080")
        );

        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:7890").as_deref(),
            Some("http://127.0.0.1:7890/")
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:7890;socks=127.0.0.1:7891").as_deref(),
            Some("http://127.0.0.1:7890/")
        );
        assert_eq!(
            parse_windows_proxy_server("socks=127.0.0.1:1080").as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );

        let reg_enable = "HKEY_CURRENT_USER\\...\n    ProxyEnable    REG_DWORD    0x1\n";
        let reg_server = "HKEY_CURRENT_USER\\...\n    ProxyServer    REG_SZ    http=127.0.0.1:7890;socks=127.0.0.1:7891\n";
        assert_eq!(
            parse_windows_reg_query(reg_enable, reg_server).as_deref(),
            Some("http://127.0.0.1:7890/")
        );
        assert_eq!(
            parse_windows_reg_query("ProxyEnable REG_DWORD 0x0", reg_server),
            None
        );

        assert_eq!(
            parse_gsettings_proxy("'manual'", "''", "0", "''", "0", "'127.0.0.1'", "1080")
                .as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        assert_eq!(
            parse_gsettings_proxy("'none'", "'127.0.0.1'", "7890", "", "0", "", "0"),
            None
        );

        assert_eq!(
            detect_env_proxy_from(|k| match k {
                "ALL_PROXY" => Some("socks5://127.0.0.1:1080".into()),
                _ => None,
            })
            .as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
    }

    async fn mock_http_proxy(response: Vec<u8>) -> (Url, JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = parse_proxy(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            stream.write_all(&response).await.unwrap();
            request
        });
        (proxy, task)
    }

    #[tokio::test]
    async fn connect_preserves_bytes_after_headers() {
        let (proxy, task) =
            mock_http_proxy(b"HTTP/1.1 200 Connection established\r\n\r\nhello".to_vec()).await;
        let mut stream = tokio::time::timeout(
            Duration::from_secs(2),
            tunnel(&proxy, "example.com:443"),
        )
        .await
        .unwrap()
        .unwrap();
        let mut bytes = [0; 5];
        stream.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"hello");
        let req = task.await.unwrap();
        assert_eq!(
            req,
            b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n"
        );
    }

    #[tokio::test]
    async fn http_connect_sends_basic_auth_header() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = parse_proxy(&format!(
            "http://alice:p%40ssword@{}",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req = Vec::new();
            while !req.ends_with(b"\r\n\r\n") {
                req.push(stream.read_u8().await.unwrap());
            }
            let txt = String::from_utf8(req).unwrap();
            let expected = base64::engine::general_purpose::STANDARD.encode("alice:p@ssword");
            assert!(
                txt.contains(&format!("Proxy-Authorization: Basic {expected}\r\n")),
                "unexpected request: {txt}"
            );
            stream
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nok")
                .await
                .unwrap();
        });
        let mut stream = tokio::time::timeout(
            Duration::from_secs(2),
            tunnel(&proxy, "example.com:443"),
        )
        .await
        .unwrap()
        .unwrap();
        let mut buf = [0u8; 2];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ok");
        task.await.unwrap();
    }

    #[tokio::test]
    async fn reject_authentication_and_oversized_responses() {
        for response in [
            b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n".to_vec(),
            vec![b'x'; 8192],
        ] {
            let (proxy, task) = mock_http_proxy(response).await;
            assert!(
                tokio::time::timeout(
                    Duration::from_secs(2),
                    tunnel(&proxy, "example.com:443")
                )
                .await
                .unwrap()
                .is_err()
            );
            task.await.unwrap();
        }
    }

    async fn spawn_mock_socks5_server(
        required_creds: Option<(&'static str, &'static str)>,
        expected_target: &'static str,
    ) -> (std::net::SocketAddr, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut hdr = [0u8; 2];
            s.read_exact(&mut hdr).await.unwrap();
            assert_eq!(hdr[0], 0x05);
            let mut methods = vec![0u8; hdr[1] as usize];
            s.read_exact(&mut methods).await.unwrap();

            if let Some((eu, ep)) = required_creds {
                if !methods.contains(&0x02) {
                    s.write_all(&[0x05, 0xFF]).await.unwrap();
                    return;
                }
                s.write_all(&[0x05, 0x02]).await.unwrap();
                let mut v_ulen = [0u8; 2];
                s.read_exact(&mut v_ulen).await.unwrap();
                assert_eq!(v_ulen[0], 0x01);
                let mut ubuf = vec![0u8; v_ulen[1] as usize];
                s.read_exact(&mut ubuf).await.unwrap();
                let plen = s.read_u8().await.unwrap();
                let mut pbuf = vec![0u8; plen as usize];
                s.read_exact(&mut pbuf).await.unwrap();
                if ubuf == eu.as_bytes() && pbuf == ep.as_bytes() {
                    s.write_all(&[0x01, 0x00]).await.unwrap();
                } else {
                    s.write_all(&[0x01, 0x01]).await.unwrap();
                    return;
                }
            } else {
                assert!(methods.contains(&0x00));
                s.write_all(&[0x05, 0x00]).await.unwrap();
            }

            let mut req_hdr = [0u8; 4];
            s.read_exact(&mut req_hdr).await.unwrap();
            assert_eq!(&req_hdr[..3], &[0x05, 0x01, 0x00]);
            let parsed_target = match req_hdr[3] {
                0x01 => {
                    let mut ip = [0u8; 4];
                    s.read_exact(&mut ip).await.unwrap();
                    let mut p = [0u8; 2];
                    s.read_exact(&mut p).await.unwrap();
                    format!("{}:{}", std::net::Ipv4Addr::from(ip), u16::from_be_bytes(p))
                }
                0x04 => {
                    let mut ip = [0u8; 16];
                    s.read_exact(&mut ip).await.unwrap();
                    let mut p = [0u8; 2];
                    s.read_exact(&mut p).await.unwrap();
                    format!("[{}]:{}", std::net::Ipv6Addr::from(ip), u16::from_be_bytes(p))
                }
                0x03 => {
                    let len = s.read_u8().await.unwrap() as usize;
                    let mut dom = vec![0u8; len];
                    s.read_exact(&mut dom).await.unwrap();
                    let mut p = [0u8; 2];
                    s.read_exact(&mut p).await.unwrap();
                    format!("{}:{}", String::from_utf8(dom).unwrap(), u16::from_be_bytes(p))
                }
                other => panic!("unexpected atyp {other}"),
            };
            assert_eq!(parsed_target, expected_target);
            // 回复 bound addr 为 0.0.0.0:0，然后做回声验证数据通道
            s.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await
                .unwrap();
            // 一次读完整个请求再回声：留着没读的数据就关连接会发 RST，Windows 收到 RST 会把对面已收未读的回声丢掉
            let mut buf = [0u8; 1024];
            if let Ok(n) = s.read(&mut buf).await
                && n > 0
            {
                let _ = s.write_all(&buf[..n]).await;
            }
        });
        (addr, task)
    }

    #[tokio::test]
    async fn socks5_no_auth_and_ipv4_ipv6_domain() {
        for (target, label) in [
            ("relay.example.com:443", "domain"),
            ("127.0.0.1:8443", "ipv4"),
            ("[::1]:8443", "ipv6"),
        ] {
            let (addr, srv) = spawn_mock_socks5_server(None, target).await;
            let proxy = parse_proxy(&format!("socks5://{addr}")).unwrap();
            let mut stream = tunnel(&proxy, target).await.expect(label);
            stream.write_all(b"ping").await.unwrap();
            let mut echo = [0u8; 4];
            stream.read_exact(&mut echo).await.unwrap();
            assert_eq!(&echo, b"ping");
            srv.await.unwrap();
        }
    }

    #[tokio::test]
    async fn socks5_username_password_auth_success_and_failure() {
        let (addr, srv) =
            spawn_mock_socks5_server(Some(("alice", "s3cr3t!")), "relay.example.com:443").await;
        let ok_proxy = parse_proxy(&format!("socks5://alice:s3cr3t%21@{addr}")).unwrap();
        let mut stream = tunnel(&ok_proxy, "relay.example.com:443").await.unwrap();
        stream.write_all(b"auth-ok").await.unwrap();
        let mut echo = [0u8; 7];
        stream.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"auth-ok");
        srv.await.unwrap();

        let (addr2, srv2) =
            spawn_mock_socks5_server(Some(("alice", "s3cr3t!")), "relay.example.com:443").await;
        let bad_proxy = parse_proxy(&format!("socks5h://alice:wrong@{addr2}")).unwrap();
        let err = tunnel(&bad_proxy, "relay.example.com:443")
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("认证失败"), "{err:#}");
        srv2.await.unwrap();
    }

    #[tokio::test]
    async fn local_http_proxy_bridge_tunnels_connect_and_plain_http_through_socks5() {
        let (addr, srv1) =
            spawn_mock_socks5_server(Some(("u", "p")), "target.example:443").await;
        let socks = parse_proxy(&format!("socks5h://u:p@{addr}")).unwrap();
        let bridge = LocalHttpProxyBridge::start(socks).await.unwrap();
        let bridge_url = bridge.http_url();

        // 1. 合法带 Basic auth 的 CONNECT 隧道走桥接进 SOCKS5
        let mut s = tunnel(&bridge_url, "target.example:443").await.unwrap();
        s.write_all(b"bridged").await.unwrap();
        let mut echo = [0u8; 7];
        s.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"bridged");
        srv1.await.unwrap();

        // 2. 不带凭据直接连本地桥接会被 407 拒绝
        let mut raw_proxy = bridge_url.clone();
        raw_proxy.set_username("").unwrap();
        raw_proxy.set_password(None).unwrap();
        assert!(tunnel(&raw_proxy, "target.example:443").await.is_err());

        // 3. 验证明文 HTTP 转发（例如 reqwest non-CONNECT 或 /ping）
        let (addr2, srv2) =
            spawn_mock_socks5_server(Some(("u", "p")), "plain.example:80").await;
        let bridge2 =
            LocalHttpProxyBridge::start(parse_proxy(&format!("socks5://u:p@{addr2}")).unwrap())
                .await
                .unwrap();
        let u2 = bridge2.http_url();
        let mut client = TcpStream::connect((
            u2.host_str().unwrap(),
            u2.port().unwrap(),
        ))
        .await
        .unwrap();
        let auth = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", u2.username(), u2.password().unwrap()));
        client
            .write_all(
                format!(
                    "GET http://plain.example/hello?a=1 HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let mut out = vec![0u8; 256];
        let n = client.read(&mut out).await.unwrap();
        let echoed = String::from_utf8_lossy(&out[..n]);
        assert!(echoed.starts_with("GET /hello?a=1 HTTP/1.1\r\n"), "{echoed}");
        assert!(!echoed.to_ascii_lowercase().contains("proxy-authorization"), "{echoed}");
        srv2.await.unwrap();
    }
}
