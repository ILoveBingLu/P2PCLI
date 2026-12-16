//! TURN 客户端（RFC 8656 里远程画面用得到的一小部分）：向 TURN 服务器（Cloudflare）要一个 UDP 中继地址，
//! 续期、给对方的 IP 加许可、用 Send 指示发包、从 Data 指示收包。
//!
//! 不做 ChannelBind：每个包多 36 字节，视频包 1100 多字节，多出 3% 左右，换来少一套状态。
//! 鉴权是长期凭据（RFC 8489 §9.2）：先不带鉴权要一次，服务器回 401 给 realm 和 nonce，
//! 再用 MD5(用户名:realm:密码) 当 HMAC-SHA1 的密钥签名。nonce 过期（438）就换上新的重发。

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use md5::{Digest, Md5};
use tokio::net::UdpSocket;
use tracing::{debug, info, trace};

const MAGIC: u32 = 0x2112_A442;

const ALLOCATE: u16 = 0x0003;
const REFRESH: u16 = 0x0004;
const SEND: u16 = 0x0006;
const DATA: u16 = 0x0007;
const CREATE_PERMISSION: u16 = 0x0008;

const CLASS_REQUEST: u16 = 0x0000;
const CLASS_INDICATION: u16 = 0x0010;
const CLASS_SUCCESS: u16 = 0x0100;
const CLASS_ERROR: u16 = 0x0110;

const ATTR_USERNAME: u16 = 0x0006;
const ATTR_MESSAGE_INTEGRITY: u16 = 0x0008;
const ATTR_ERROR_CODE: u16 = 0x0009;
const ATTR_LIFETIME: u16 = 0x000D;
const ATTR_XOR_PEER_ADDRESS: u16 = 0x0012;
const ATTR_DATA: u16 = 0x0013;
const ATTR_REALM: u16 = 0x0014;
const ATTR_NONCE: u16 = 0x0015;
const ATTR_XOR_RELAYED_ADDRESS: u16 = 0x0016;
const ATTR_REQUESTED_TRANSPORT: u16 = 0x0019;

/// 申请的中继地址有效期；隔 [`REFRESH_EVERY`] 续一次
const LIFETIME: u32 = 600;
const REFRESH_EVERY: Duration = Duration::from_secs(240);
/// 许可 5 分钟过期，用着的对方 IP 隔这么久重新加一次
const PERMISSION_EVERY: Duration = Duration::from_secs(240);
/// 申请中继地址最多等多久（两来回：先拿 nonce，再带签名要）。国内连 Cloudflare 实测 0.4～1.9 秒，偶尔丢包要重发
const ALLOCATE_TIMEOUT: Duration = Duration::from_secs(6);

/// 服务器给的 TURN 地址和临时凭据
#[derive(Debug, Clone)]
pub(crate) struct TurnServer {
    pub addr: SocketAddr,
    pub username: String,
    pub password: String,
}

impl TurnServer {
    /// 从一组 ICE 服务器里挑一个 UDP 的 TURN 地址（优先 3478 端口），解析出 IP。挑不出来是 None
    pub async fn pick(servers: &[crate::rendezvous::IceServer]) -> Option<TurnServer> {
        let mut found: Vec<(u16, String, u16, String, String)> = Vec::new();
        for s in servers {
            let (Some(user), Some(pass)) = (&s.username, &s.credential) else { continue };
            for url in &s.urls {
                if let Some((host, port)) = parse_turn_udp(url) {
                    // 3478 排最前，其余照原来的顺序
                    let rank = if port == 3478 { 0 } else { 1 };
                    found.push((rank, host, port, user.clone(), pass.clone()));
                }
            }
        }
        found.sort_by_key(|f| f.0);
        for (_, host, port, username, password) in found {
            let Ok(addrs) = tokio::net::lookup_host((host.as_str(), port)).await else { continue };
            let addrs: Vec<SocketAddr> = addrs.collect();
            // IPv4 优先：本机一般都有 IPv4 出口
            if let Some(addr) = addrs.iter().find(|a| a.is_ipv4()).or(addrs.first()).copied() {
                return Some(TurnServer { addr, username, password });
            }
        }
        None
    }
}

/// `turn:host:port?transport=udp`（不写 transport 的默认就是 UDP）；`turns:`（TLS）和 TCP 的不要
fn parse_turn_udp(url: &str) -> Option<(String, u16)> {
    let rest = url.strip_prefix("turn:")?;
    let (hostport, query) = rest.split_once('?').unwrap_or((rest, ""));
    if !query.is_empty() && !query.split('&').any(|kv| kv.eq_ignore_ascii_case("transport=udp")) {
        return None;
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (h, p.parse().ok()?),
        _ => (hostport, 3478),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    (!host.is_empty()).then(|| (host.to_string(), port))
}

struct Auth {
    username: String,
    realm: String,
    nonce: String,
    /// MD5(用户名:realm:密码)
    key: [u8; 16],
}

/// 申请好的一个中继地址
pub(crate) struct TurnAlloc {
    pub sock: Arc<UdpSocket>,
    pub server: SocketAddr,
    pub relayed: SocketAddr,
    password: String,
    auth: Mutex<Auth>,
    /// 给哪些对方 IP 加过许可、什么时候加的
    perms: Mutex<HashMap<IpAddr, Instant>>,
    last_refresh: Mutex<Instant>,
}

impl TurnAlloc {
    /// 绑一个本机 UDP 口，向服务器要中继地址
    pub async fn allocate(server: &TurnServer) -> Result<Arc<TurnAlloc>> {
        let bind: SocketAddr = if server.addr.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { (std::net::Ipv6Addr::UNSPECIFIED, 0).into() };
        let sock = Arc::new(UdpSocket::bind(bind).await.context("绑不了 TURN 用的 UDP 口")?);
        tokio::time::timeout(ALLOCATE_TIMEOUT, Self::allocate_on(sock, server))
            .await
            .map_err(|_| anyhow!("TURN 服务器 {} 没回应", server.addr))?
    }

    async fn allocate_on(sock: Arc<UdpSocket>, server: &TurnServer) -> Result<Arc<TurnAlloc>> {
        // 第一次不带鉴权：服务器回 401，告诉我们 realm 和 nonce
        let txid = new_txid();
        let mut m = Msg::new(ALLOCATE | CLASS_REQUEST, txid);
        m.attr(ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0]);
        let resp = transact(&sock, server.addr, &m.finish(), &txid).await?;
        let (realm, nonce) = match resp.class() {
            CLASS_ERROR if resp.error_code() == Some(401) => (
                resp.attr_str(ATTR_REALM).ok_or_else(|| anyhow!("TURN 服务器没给 realm"))?,
                resp.attr_str(ATTR_NONCE).ok_or_else(|| anyhow!("TURN 服务器没给 nonce"))?,
            ),
            CLASS_ERROR => bail!("TURN 服务器拒绝：{}", resp.error_code().unwrap_or(0)),
            _ => bail!("TURN 服务器不要鉴权，不像是对的服务器"),
        };
        let mut auth = Auth { key: long_term_key(&server.username, &realm, &server.password), username: server.username.clone(), realm, nonce };
        // 带签名再要；nonce 过期（438）换上新的再试一次
        for _ in 0..2 {
            let txid = new_txid();
            let mut m = Msg::new(ALLOCATE | CLASS_REQUEST, txid);
            m.attr(ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0]);
            m.attr(ATTR_LIFETIME, &LIFETIME.to_be_bytes());
            let resp = transact(&sock, server.addr, &m.sign(&auth), &txid).await?;
            match resp.class() {
                CLASS_SUCCESS => {
                    let relayed = resp.xor_addr(ATTR_XOR_RELAYED_ADDRESS).ok_or_else(|| anyhow!("TURN 服务器没给中继地址"))?;
                    info!(server = %server.addr, %relayed, "TURN 中继地址申请好了");
                    return Ok(Arc::new(TurnAlloc {
                        sock,
                        server: server.addr,
                        relayed,
                        password: server.password.clone(),
                        auth: Mutex::new(auth),
                        perms: Mutex::default(),
                        last_refresh: Mutex::new(Instant::now()),
                    }));
                }
                CLASS_ERROR if resp.error_code() == Some(438) => {
                    auth.nonce = resp.attr_str(ATTR_NONCE).ok_or_else(|| anyhow!("TURN 服务器没给新 nonce"))?;
                }
                _ => bail!("TURN 服务器拒绝申请中继：{}", resp.error_code().unwrap_or(0)),
            }
        }
        bail!("TURN 服务器一直说 nonce 过期")
    }

    /// 经中继发给对方：对方 IP 没加许可（或者快过期）就先加，包照样发（许可没生效前的包服务器会丢，ICE 会重试）
    pub fn send_to(&self, data: &[u8], peer: SocketAddr) -> std::io::Result<usize> {
        self.ensure_permission(peer.ip());
        let mut m = Msg::new(SEND | CLASS_INDICATION, new_txid());
        let txid = m.txid;
        m.attr(ATTR_XOR_PEER_ADDRESS, &encode_xor_addr(peer, &txid));
        m.attr(ATTR_DATA, data);
        let r = self.sock.try_send_to(&m.finish(), self.server).map(|_| data.len());
        trace!(%peer, len = data.len(), ok = r.is_ok(), "TURN 发");
        r
    }

    fn ensure_permission(&self, ip: IpAddr) {
        let now = Instant::now();
        {
            let mut perms = self.perms.lock().unwrap();
            if perms.get(&ip).is_some_and(|t| now.duration_since(*t) < PERMISSION_EVERY) {
                return;
            }
            perms.insert(ip, now);
        }
        self.send_permission(&[ip]);
    }

    fn send_permission(&self, ips: &[IpAddr]) {
        if ips.is_empty() {
            return;
        }
        let mut m = Msg::new(CREATE_PERMISSION | CLASS_REQUEST, new_txid());
        let txid = m.txid;
        for ip in ips {
            m.attr(ATTR_XOR_PEER_ADDRESS, &encode_xor_addr(SocketAddr::new(*ip, 0), &txid));
        }
        let packet = m.sign(&self.auth.lock().unwrap());
        if let Err(e) = self.sock.try_send_to(&packet, self.server) {
            debug!("TURN 加许可发不出去：{e}");
        }
    }

    fn send_refresh(&self, lifetime: u32) {
        let mut m = Msg::new(REFRESH | CLASS_REQUEST, new_txid());
        m.attr(ATTR_LIFETIME, &lifetime.to_be_bytes());
        let packet = m.sign(&self.auth.lock().unwrap());
        let _ = self.sock.try_send_to(&packet, self.server);
    }

    /// 定时调：到点续期
    pub fn tick(&self) {
        let mut last = self.last_refresh.lock().unwrap();
        if last.elapsed() >= REFRESH_EVERY {
            *last = Instant::now();
            drop(last);
            self.send_refresh(LIFETIME);
        }
    }

    /// 从服务器那个口收到的包：是对方经中继转来的数据就交出（对方地址、内容）；
    /// 是服务器对加许可、续期的回应就自己处理（nonce 过期了换上新的重发）
    pub fn on_packet(&self, buf: &[u8]) -> Option<(SocketAddr, Vec<u8>)> {
        let msg = Parsed::parse(buf)?;
        match (msg.method(), msg.class()) {
            (DATA, CLASS_INDICATION) => {
                let peer = msg.xor_addr(ATTR_XOR_PEER_ADDRESS)?;
                let data = msg.attr(ATTR_DATA)?;
                trace!(%peer, len = data.len(), "TURN 收");
                Some((peer, data.to_vec()))
            }
            (method, CLASS_ERROR) => {
                let code = msg.error_code();
                if code == Some(438)
                    && let Some(nonce) = msg.attr_str(ATTR_NONCE)
                {
                    self.auth.lock().unwrap().nonce = nonce;
                    if method == REFRESH {
                        self.send_refresh(LIFETIME);
                    } else if method == CREATE_PERMISSION {
                        let ips: Vec<IpAddr> = self.perms.lock().unwrap().keys().copied().collect();
                        self.send_permission(&ips);
                    }
                } else if code == Some(401)
                    && let (Some(realm), Some(nonce)) = (msg.attr_str(ATTR_REALM), msg.attr_str(ATTR_NONCE))
                {
                    // 有的服务器换了 realm：密钥跟着变
                    let mut auth = self.auth.lock().unwrap();
                    auth.key = long_term_key(&auth.username, &realm, &self.password);
                    auth.realm = realm;
                    auth.nonce = nonce;
                } else {
                    debug!(method, code = ?code, "TURN 服务器回了错误");
                }
                None
            }
            _ => None,
        }
    }
}

impl Drop for TurnAlloc {
    /// 用完了告诉服务器释放（有效期填 0），不等它自己过期
    fn drop(&mut self) {
        self.send_refresh(0);
    }
}

// ---------------------------------------------------------------- STUN 消息

fn new_txid() -> [u8; 12] {
    rand::random()
}

fn long_term_key(username: &str, realm: &str, password: &str) -> [u8; 16] {
    let mut h = Md5::new();
    h.update(format!("{username}:{realm}:{password}").as_bytes());
    h.finalize().into()
}

struct Msg {
    buf: Vec<u8>,
    txid: [u8; 12],
}

impl Msg {
    fn new(kind: u16, txid: [u8; 12]) -> Self {
        let mut buf = Vec::with_capacity(1300);
        buf.extend_from_slice(&kind.to_be_bytes());
        buf.extend_from_slice(&[0, 0]);
        buf.extend_from_slice(&MAGIC.to_be_bytes());
        buf.extend_from_slice(&txid);
        Msg { buf, txid }
    }

    fn attr(&mut self, kind: u16, value: &[u8]) {
        self.buf.extend_from_slice(&kind.to_be_bytes());
        self.buf.extend_from_slice(&(value.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(value);
        while !self.buf.len().is_multiple_of(4) {
            self.buf.push(0);
        }
    }

    fn set_len(&mut self, extra: usize) {
        let len = (self.buf.len() - 20 + extra) as u16;
        self.buf[2..4].copy_from_slice(&len.to_be_bytes());
    }

    fn finish(mut self) -> Vec<u8> {
        self.set_len(0);
        self.buf
    }

    /// 带上用户名、realm、nonce，最后签 MESSAGE-INTEGRITY（签的时候长度已经算上它自己）
    fn sign(mut self, auth: &Auth) -> Vec<u8> {
        self.attr(ATTR_USERNAME, auth.username.as_bytes());
        self.attr(ATTR_REALM, auth.realm.as_bytes());
        self.attr(ATTR_NONCE, auth.nonce.as_bytes());
        self.set_len(24);
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &auth.key);
        let tag = ring::hmac::sign(&key, &self.buf);
        self.attr(ATTR_MESSAGE_INTEGRITY, tag.as_ref());
        self.buf
    }
}

struct Parsed<'a> {
    kind: u16,
    txid: [u8; 12],
    attrs: Vec<(u16, &'a [u8])>,
}

impl<'a> Parsed<'a> {
    fn parse(buf: &'a [u8]) -> Option<Self> {
        if buf.len() < 20 || buf[0] & 0xC0 != 0 || u32::from_be_bytes(buf[4..8].try_into().ok()?) != MAGIC {
            return None;
        }
        let kind = u16::from_be_bytes([buf[0], buf[1]]);
        let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        let body = buf.get(20..20 + len)?;
        let mut attrs = Vec::new();
        let mut i = 0;
        while i + 4 <= body.len() {
            let t = u16::from_be_bytes([body[i], body[i + 1]]);
            let l = u16::from_be_bytes([body[i + 2], body[i + 3]]) as usize;
            let v = body.get(i + 4..i + 4 + l)?;
            attrs.push((t, v));
            i += 4 + l.div_ceil(4) * 4;
        }
        Some(Parsed { kind, txid: buf[8..20].try_into().ok()?, attrs })
    }

    fn class(&self) -> u16 {
        self.kind & 0x0110
    }

    fn method(&self) -> u16 {
        self.kind & !0x0110
    }

    fn attr(&self, kind: u16) -> Option<&'a [u8]> {
        self.attrs.iter().find(|(t, _)| *t == kind).map(|(_, v)| *v)
    }

    fn attr_str(&self, kind: u16) -> Option<String> {
        self.attr(kind).map(|v| String::from_utf8_lossy(v).into_owned())
    }

    fn error_code(&self) -> Option<u16> {
        let v = self.attr(ATTR_ERROR_CODE)?;
        (v.len() >= 4).then(|| u16::from(v[2] & 0x07) * 100 + u16::from(v[3]))
    }

    fn xor_addr(&self, kind: u16) -> Option<SocketAddr> {
        decode_xor_addr(self.attr(kind)?, &self.txid)
    }
}

fn encode_xor_addr(addr: SocketAddr, txid: &[u8; 12]) -> Vec<u8> {
    let port = addr.port() ^ (MAGIC >> 16) as u16;
    let mut out = vec![0u8];
    match addr.ip() {
        IpAddr::V4(ip) => {
            out.push(1);
            out.extend_from_slice(&port.to_be_bytes());
            let x = u32::from(ip) ^ MAGIC;
            out.extend_from_slice(&x.to_be_bytes());
        }
        IpAddr::V6(ip) => {
            out.push(2);
            out.extend_from_slice(&port.to_be_bytes());
            let mut mask = [0u8; 16];
            mask[..4].copy_from_slice(&MAGIC.to_be_bytes());
            mask[4..].copy_from_slice(txid);
            out.extend(ip.octets().iter().zip(mask).map(|(a, b)| a ^ b));
        }
    }
    out
}

fn decode_xor_addr(v: &[u8], txid: &[u8; 12]) -> Option<SocketAddr> {
    if v.len() < 8 {
        return None;
    }
    let port = u16::from_be_bytes([v[2], v[3]]) ^ (MAGIC >> 16) as u16;
    match v[1] {
        1 => {
            let x = u32::from_be_bytes(v[4..8].try_into().ok()?) ^ MAGIC;
            Some(SocketAddr::new(IpAddr::V4(x.into()), port))
        }
        2 if v.len() >= 20 => {
            let mut mask = [0u8; 16];
            mask[..4].copy_from_slice(&MAGIC.to_be_bytes());
            mask[4..].copy_from_slice(txid);
            let mut ip = [0u8; 16];
            for (i, b) in ip.iter_mut().enumerate() {
                *b = v[4 + i] ^ mask[i];
            }
            Some(SocketAddr::new(IpAddr::V6(ip.into()), port))
        }
        _ => None,
    }
}

/// 发一个请求等对应的回应：0.5、1、2 秒重发（UDP 会丢），总时长由外面的超时管
async fn transact(sock: &UdpSocket, server: SocketAddr, packet: &[u8], txid: &[u8; 12]) -> Result<OwnedMsg> {
    let mut buf = vec![0u8; 2048];
    let mut wait = Duration::from_millis(500);
    loop {
        sock.send_to(packet, server).await.context("发不出 TURN 请求")?;
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            match tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
                Err(_) => break,
                Ok(Err(e)) => {
                    // Windows 上对面口不通会收到 ICMP 引起的错误，接着等
                    debug!("TURN 收包出错：{e}");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Ok(Ok((n, from))) if from == server => {
                    if let Some(m) = Parsed::parse(&buf[..n])
                        && &m.txid == txid
                    {
                        return Ok(OwnedMsg(buf[..n].to_vec()));
                    }
                }
                Ok(Ok(_)) => {}
            }
        }
        wait = (wait * 2).min(Duration::from_secs(2));
    }
}

/// 收到的回应（自己拿着字节，用时再解析）
struct OwnedMsg(Vec<u8>);

impl OwnedMsg {
    fn parsed(&self) -> Parsed<'_> {
        Parsed::parse(&self.0).expect("收的时候解析过")
    }
    fn class(&self) -> u16 {
        self.parsed().class()
    }
    fn error_code(&self) -> Option<u16> {
        self.parsed().error_code()
    }
    fn attr_str(&self, kind: u16) -> Option<String> {
        self.parsed().attr_str(kind)
    }
    fn xor_addr(&self, kind: u16) -> Option<SocketAddr> {
        self.parsed().xor_addr(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xor_addr_round_trip() {
        let txid = [7u8; 12];
        for addr in ["203.0.113.9:3478".parse::<SocketAddr>().unwrap(), "[2001:db8::1]:50000".parse().unwrap()] {
            assert_eq!(decode_xor_addr(&encode_xor_addr(addr, &txid), &txid), Some(addr));
        }
    }

    #[test]
    fn parses_turn_urls() {
        assert_eq!(parse_turn_udp("turn:turn.cloudflare.com:3478?transport=udp"), Some(("turn.cloudflare.com".into(), 3478)));
        assert_eq!(parse_turn_udp("turn:turn.cloudflare.com:443?transport=udp"), Some(("turn.cloudflare.com".into(), 443)));
        assert_eq!(parse_turn_udp("turn:example.com"), Some(("example.com".into(), 3478)));
        assert_eq!(parse_turn_udp("turn:turn.cloudflare.com:3478?transport=tcp"), None);
        assert_eq!(parse_turn_udp("turns:turn.cloudflare.com:5349?transport=tcp"), None);
        assert_eq!(parse_turn_udp("stun:stun.cloudflare.com:3478"), None);
    }

    /// 真连 TURN 服务器：申请两个中继地址，经服务器互相发包、量往返。凭据从环境变量给
    /// （`P2PCLI_TEST_TURN_URL`、`P2PCLI_TEST_TURN_USER`、`P2PCLI_TEST_TURN_PASS`），平时不跑：
    /// `cargo test -p p2pcli-core turn::tests::live -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_relay_round_trip() {
        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("要设 {k}"));
        let servers = vec![crate::rendezvous::IceServer {
            urls: vec![env("P2PCLI_TEST_TURN_URL")],
            username: Some(env("P2PCLI_TEST_TURN_USER")),
            credential: Some(env("P2PCLI_TEST_TURN_PASS")),
        }];
        let server = TurnServer::pick(&servers).await.expect("挑不出 TURN 地址");
        let t0 = Instant::now();
        let a = TurnAlloc::allocate(&server).await.expect("A 申请中继失败");
        println!("A 中继 {} 用时 {:?}", a.relayed, t0.elapsed());
        let b = TurnAlloc::allocate(&server).await.expect("B 申请中继失败");
        println!("B 中继 {}", b.relayed);
        let mut buf = vec![0u8; 2048];
        let mut got = 0;
        let mut rtts = Vec::new();
        for i in 0..20u32 {
            // 双方都给对方加许可（发一个包就会加），再由 A 发给 B
            let _ = b.send_to(b"hi", a.relayed);
            let payload = [i.to_be_bytes().as_slice(), &[0u8; 1100]].concat();
            let sent = Instant::now();
            a.send_to(&payload, b.relayed).unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
            while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, b.sock.recv_from(&mut buf)).await {
                if from != b.server {
                    continue;
                }
                if let Some((peer, data)) = b.on_packet(&buf[..n])
                    && peer == a.relayed
                    && data == payload
                {
                    got += 1;
                    rtts.push(sent.elapsed());
                    break;
                }
            }
            // A 那边也要收：服务器转来 B 的 "hi"，顺便处理加许可的回应
            while let Ok(Ok((n, _))) = tokio::time::timeout(Duration::from_millis(5), a.sock.recv_from(&mut buf)).await {
                let _ = a.on_packet(&buf[..n]);
            }
        }
        rtts.sort();
        println!("20 个包收到 {got} 个，单程（经两次中继）中位 {:?}", rtts.get(rtts.len() / 2));
        assert!(got >= 15, "经 TURN 收到的包太少：{got}/20");
    }

    /// 真连牵线服务器（WebSocket 版）要 TURN 凭据，再拿它去申请中继：服务器配置、Cloudflare、TURN 整条链路。
    /// `P2PCLI_TEST_RDV_URL=wss://…/v1/ws cargo test -p p2pcli-core turn::tests::live_rdv -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_rdv_issues_turn() {
        use crate::rendezvous::{RdvRequest, RdvResponse};
        let url = std::env::var("P2PCLI_TEST_RDV_URL").expect("要设 P2PCLI_TEST_RDV_URL");
        let key = iroh::SecretKey::generate();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        // 国内连 Cloudflare 常被重置：有 HTTPS_PROXY 就走代理（只管 WebSocket，TURN 的 UDP 还是直连）
        let proxy = std::env::var("HTTPS_PROXY").ok().and_then(|p| p.parse::<url::Url>().ok());
        let link = crate::rdv_ws::WsLink::connect(&url, &key, tx, proxy.as_ref()).await.expect("连不上牵线服务器");
        let (servers, ttl) = match link.request(&RdvRequest::IceServers).await.expect("请求失败") {
            RdvResponse::IceServers { servers, ttl } => (servers, ttl),
            other => panic!("牵线服务器回的不对：{other:?}"),
        };
        println!("拿到 {} 组 ICE 服务器，{ttl} 秒有效", servers.len());
        assert!(!servers.is_empty(), "牵线服务器没配 TURN");
        let server = TurnServer::pick(&servers).await.expect("挑不出 UDP 的 TURN 地址");
        let alloc = TurnAlloc::allocate(&server).await.expect("拿这组凭据申请中继失败");
        println!("中继地址 {}", alloc.relayed);
    }

    /// 经 TURN 发各种长度的包（对齐 4 字节的、不对齐的），看哪些到得了。凭据从牵线服务器要：
    /// `P2PCLI_TEST_RDV_URL=wss://…/v1/ws cargo test -p p2pcli-core turn::tests::live_sizes -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_sizes() {
        use crate::rendezvous::{RdvRequest, RdvResponse};
        let url = std::env::var("P2PCLI_TEST_RDV_URL").expect("要设 P2PCLI_TEST_RDV_URL");
        let proxy = std::env::var("HTTPS_PROXY").ok().and_then(|p| p.parse::<url::Url>().ok());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let link = crate::rdv_ws::WsLink::connect(&url, &iroh::SecretKey::generate(), tx, proxy.as_ref()).await.unwrap();
        let RdvResponse::IceServers { servers, .. } = link.request(&RdvRequest::IceServers).await.unwrap() else { panic!("没拿到凭据") };
        let server = TurnServer::pick(&servers).await.unwrap();
        let a = TurnAlloc::allocate(&server).await.unwrap();
        let b = TurnAlloc::allocate(&server).await.unwrap();
        // 先互相加许可，等它生效
        let _ = a.send_to(b"x", b.relayed);
        let _ = b.send_to(b"x", a.relayed);
        tokio::time::sleep(Duration::from_millis(800)).await;
        let mut buf = vec![0u8; 2048];
        for len in [4usize, 5, 6, 7, 64, 101, 150, 151, 152, 153, 300, 301, 600, 1000, 1001, 1100, 1101, 1102, 1103, 1150] {
            let mut got = 0;
            for round in 0..3u8 {
                let payload: Vec<u8> = (0..len).map(|i| (i as u8) ^ round).collect();
                a.send_to(&payload, b.relayed).unwrap();
                let deadline = tokio::time::Instant::now() + Duration::from_millis(700);
                while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, b.sock.recv_from(&mut buf)).await {
                    if from == b.server
                        && let Some((_, data)) = b.on_packet(&buf[..n])
                        && data == payload
                    {
                        got += 1;
                        break;
                    }
                }
            }
            println!("{len:>5} 字节：3 个到了 {got} 个");
        }
    }

    #[test]
    fn signed_message_parses_back() {
        let auth = Auth { username: "u".into(), realm: "r".into(), nonce: "n".into(), key: long_term_key("u", "r", "p") };
        let txid = [1u8; 12];
        let mut m = Msg::new(ALLOCATE | CLASS_REQUEST, txid);
        m.attr(ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0]);
        let packet = m.sign(&auth);
        let p = Parsed::parse(&packet).unwrap();
        assert_eq!(p.method(), ALLOCATE);
        assert_eq!(p.class(), CLASS_REQUEST);
        assert_eq!(p.attr_str(ATTR_NONCE).as_deref(), Some("n"));
        // MESSAGE-INTEGRITY 是最后一个属性，签名覆盖到它前面为止、长度算上它自己
        let mi_at = packet.len() - 24;
        let mut signed = packet[..mi_at].to_vec();
        signed[2..4].copy_from_slice(&((packet.len() - 20) as u16).to_be_bytes());
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &auth.key);
        assert!(ring::hmac::verify(&key, &signed, &packet[mi_at + 4..]).is_ok());
    }
}
