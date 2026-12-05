//! 对称 NAT 的端口预测。
//!
//! 对称 NAT 给每个目标单独开一个外网端口：经中继测到的外网端口（iroh 告诉对方的候选地址）是发给中继服务器时
//! 用的那个，真正发包给对方时 NAT 会另开一个，对方往旧端口发的包进不来，打洞失败。
//!
//! 不少对称 NAT 是按顺序开端口的（每次 +1、+2……），这时能猜：从同一个 UDP 端口依次问几个 STUN 目标，
//! 看外网端口怎么变；按顺序的，就把接下来可能开的十几个端口也当成本机的候选地址告诉对方
//! （[`iroh::Endpoint::add_external_addr`]），对方往这些端口都发包，猜中一个就通。
//! 随机开端口时，采用受控频次的「生日悖论多埠并发打洞」：在冷却窗口限制下向对方通报少量高频随机端口池候选地址，提升双端命中概率且不泛洪。
//!
//! 只管 IPv4：IPv6 大多不用转换，转换的见 [`crate::v6`]。

use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use iroh::{Endpoint, Watcher};
use serde::Serialize;
use tokio::net::UdpSocket;
use tracing::{debug, info};

use crate::diag::{STUN_SERVER, binding, build_request, local_addr_for, parse_response};

/// 小米的服务器不回或凑不齐目标时补的公共 STUN 服务器（都有 IPv4，2026-12 国内外实测能回）。
/// 斗鱼和小米一样支持 RFC 5780（会告诉另一个地址），排最前；其余每个只取一个 IP，当不同目标用
const MORE_SERVERS: &[&str] = &[
    "stun.douyucdn.cn:18000",
    "stun.chat.bilibili.com:3478",
    "stun.hitv.com:3478",
    "stun.cloudflare.com:3478",
    "stun.l.google.com:19302",
    "global.stun.twilio.com:3478",
    "stun.nextcloud.com:3478",
];
/// 按顺序开端口时，相邻两次最多差多少还算“按顺序”
const MAX_STEP: i32 = 16;
/// 每个起点往后猜几个端口
const GUESSES: i32 = 8;
/// 多久重测一次（端口会被别的连接用掉往前走，猜的要跟上）
const REFRESH: Duration = Duration::from_secs(30);
/// 网络报告变了也至少隔这么久才重测
const MIN_GAP: Duration = Duration::from_secs(5);
/// 随机开端口时最多附加的「生日悖论」候选外网端口数（受控并发，不泛洪）
pub const BIRTHDAY_MAX_CANDIDATES: usize = 24;
/// 随机开端口候选池刷新最小冷却时间
pub const BIRTHDAY_COOLDOWN: Duration = Duration::from_secs(45);
const ATTR_CHANGE_REQUEST: u16 = 0x0003;
const CHANGE_IP: u32 = 0x04;
const CHANGE_PORT: u32 = 0x02;

/// NAT 怎么给新目标开外网端口
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PortAllocation {
    /// 不管发给谁都是同一个外网端口（锥形）：不用猜
    Same,
    /// 按顺序开，相邻两次差 step
    Sequential { step: i32 },
    /// 没有规律：猜不了
    Random,
}

/// NAT 让哪些外面的包进来（对一个发过包的外网端口）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Filtering {
    /// 谁发来的都收
    Open,
    /// 只收发过包的那个 IP 发来的（端口不限）
    Address,
    /// 只收发过包的那个 IP 和端口发来的
    AddressPort,
}

/// 测出来的 NAT 行为
#[derive(Debug, Clone, Serialize)]
pub struct PortPattern {
    pub allocation: PortAllocation,
    /// 依次发给几个目标时外网看到的端口
    pub ports: Vec<u16>,
    /// 本机这只 UDP 的端口（外网端口和它一样说明 NAT 尽量保留端口）
    pub local_port: u16,
    pub public_ip: Ipv4Addr,
    /// 测不出时是空（服务器不支持换地址回包）
    pub filtering: Option<Filtering>,
}

impl PortPattern {
    /// 最后一次看到的外网端口：NAT 下一个开的端口在它附近
    pub fn last_port(&self) -> Option<u16> {
        self.ports.last().copied()
    }
}

/// 按依次看到的外网端口判断规律
pub fn classify(ports: &[u16]) -> PortAllocation {
    if ports.len() < 2 || ports.windows(2).all(|w| w[0] == w[1]) {
        return PortAllocation::Same;
    }
    // 只有一次变了（比如同一个 IP 不同端口时没变）也照样按差值算；全部差值同号、都不大才算按顺序
    let steps: Vec<i32> = ports.windows(2).map(|w| w[1] as i32 - w[0] as i32).filter(|d| *d != 0).collect();
    let same_sign = steps.iter().all(|d| *d > 0) || steps.iter().all(|d| *d < 0);
    if !same_sign || steps.iter().any(|d| d.abs() > MAX_STEP) {
        return PortAllocation::Random;
    }
    // 中间偶尔被别的连接插一个，取最小的那个当步长
    let step = *steps.iter().min_by_key(|d| d.abs()).unwrap();
    PortAllocation::Sequential { step }
}

/// 按顺序开端口时，猜对方该往哪些端口发：从每个起点往后猜几个（去掉已经在用的）
pub fn guesses(pattern: &PortPattern, bases: &[SocketAddrV4]) -> Vec<SocketAddr> {
    let PortAllocation::Sequential { step } = pattern.allocation else { return Vec::new() };
    let mut out = BTreeSet::new();
    for base in bases {
        for k in 1..=GUESSES {
            let port = base.port() as i32 + step * k;
            if (1024..=65535).contains(&port) {
                out.insert(SocketAddr::V4(SocketAddrV4::new(*base.ip(), port as u16)));
            }
        }
    }
    for base in bases {
        out.remove(&SocketAddr::V4(*base));
    }
    out.into_iter().collect()
}

/// 随机端口分配区间画像
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RandomPortPool {
    /// IANA 动态/私有端口段（49152..=65535，常见于 Windows / macOS / 现代网关）
    IanaDynamic,
    /// Linux 常见临时端口段（32768..=60999）
    LinuxEphemeral,
    /// 全非特权端口段（1024..=65535）
    FullUnprivileged,
}

/// 根据已观测端口样本推断随机 NAT 倾向使用的端口池
pub fn infer_random_pool(ports: &[u16]) -> RandomPortPool {
    if ports.len() >= 2 && ports.iter().all(|&p| p >= 49152) {
        RandomPortPool::IanaDynamic
    } else if ports.len() >= 2 && ports.iter().all(|&p| (32768..=60999).contains(&p)) {
        RandomPortPool::LinuxEphemeral
    } else {
        RandomPortPool::FullUnprivileged
    }
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn pick_from_range(rng: &mut u64, lo: u16, hi: u16, count: usize, excluded: &BTreeSet<u16>, out: &mut BTreeSet<u16>) {
    let span = (hi - lo) as u64 + 1;
    let mut attempts = 0usize;
    let target = out.len() + count;
    while out.len() < target && attempts < count * 12 {
        attempts += 1;
        let port = lo + (splitmix64(rng) % span) as u16;
        if port >= 1024 && !excluded.contains(&port) {
            out.insert(port);
        }
    }
}

/// 生日悖论随机端口候选生成：仅在 `PortAllocation::Random` 且样本 >= 2 时生效，最多返回 `BIRTHDAY_MAX_CANDIDATES` 个端口
pub fn birthday_guesses(pattern: &PortPattern, bases: &[SocketAddrV4], seed: u64) -> Vec<SocketAddr> {
    if pattern.allocation != PortAllocation::Random || pattern.ports.len() < 2 {
        return Vec::new();
    }
    let Some(first) = bases.first() else {
        return Vec::new();
    };
    let ip = *first.ip();
    if ip != pattern.public_ip {
        return Vec::new();
    }

    let mut excluded: BTreeSet<u16> = pattern.ports.iter().copied().collect();
    for b in bases {
        excluded.insert(b.port());
    }

    let mut rng = seed ^ ((ip.to_bits() as u64) << 16) ^ (pattern.local_port as u64);
    let mut ports = BTreeSet::new();
    match infer_random_pool(&pattern.ports) {
        RandomPortPool::IanaDynamic => {
            pick_from_range(&mut rng, 49152, 65535, 18, &excluded, &mut ports);
            pick_from_range(&mut rng, 1024, 65535, BIRTHDAY_MAX_CANDIDATES - ports.len(), &excluded, &mut ports);
        }
        RandomPortPool::LinuxEphemeral => {
            pick_from_range(&mut rng, 32768, 60999, 18, &excluded, &mut ports);
            pick_from_range(&mut rng, 1024, 65535, BIRTHDAY_MAX_CANDIDATES - ports.len(), &excluded, &mut ports);
        }
        RandomPortPool::FullUnprivileged => {
            pick_from_range(&mut rng, 1024, 65535, BIRTHDAY_MAX_CANDIDATES, &excluded, &mut ports);
        }
    }

    ports
        .into_iter()
        .take(BIRTHDAY_MAX_CANDIDATES)
        .map(|p| SocketAddr::V4(SocketAddrV4::new(ip, p)))
        .collect()
}

/// 统一外网猜测分发：顺序分配用步长预测，随机分配（若允许）用受控生日悖论并发候选
pub fn candidate_guesses(
    pattern: &PortPattern,
    bases: &[SocketAddrV4],
    allow_birthday: bool,
    seed: u64,
) -> Vec<SocketAddr> {
    match pattern.allocation {
        PortAllocation::Same => Vec::new(),
        PortAllocation::Sequential { .. } => guesses(pattern, bases),
        PortAllocation::Random => {
            if allow_birthday {
                birthday_guesses(pattern, bases, seed)
            } else {
                Vec::new()
            }
        }
    }
}

/// 控制生日悖论随机打洞刷新频率，避免频繁抖动发包
#[derive(Debug)]
pub struct BirthdayRateLimiter {
    last_refresh: Option<Instant>,
    cooldown: Duration,
}

impl BirthdayRateLimiter {
    pub fn new(cooldown: Duration) -> Self {
        Self {
            last_refresh: None,
            cooldown,
        }
    }

    pub fn allow_now(&self, now: Instant) -> bool {
        self.last_refresh
            .is_none_or(|prev| now.saturating_duration_since(prev) >= self.cooldown)
    }

    pub fn record(&mut self, now: Instant) {
        self.last_refresh = Some(now);
    }
}

fn change_request(change: u32) -> ([u8; 28], [u8; 12]) {
    let (head, tid) = build_request();
    let mut msg = [0u8; 28];
    msg[..20].copy_from_slice(&head);
    msg[2..4].copy_from_slice(&8u16.to_be_bytes());
    msg[20..22].copy_from_slice(&ATTR_CHANGE_REQUEST.to_be_bytes());
    msg[22..24].copy_from_slice(&4u16.to_be_bytes());
    msg[24..28].copy_from_slice(&change.to_be_bytes());
    (msg, tid)
}

/// 请服务器换个地址回包，收得到就是 NAT 放它进来了
async fn reply_comes(sock: &UdpSocket, to: SocketAddr, change: u32) -> bool {
    let (msg, tid) = change_request(change);
    let mut buf = [0u8; 1024];
    for _ in 0..2 {
        if sock.send_to(&msg, to).await.is_err() {
            return false;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_millis(700);
        while let Ok(Ok((n, _))) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
            if parse_response(&buf[..n], &tid).is_ok() {
                return true;
            }
        }
    }
    false
}

/// 测 NAT 让哪些包进来：用一只只和服务器说过话的新端口，请服务器从别的 IP、别的端口回包
async fn probe_filtering(server: SocketAddr) -> Option<Filtering> {
    let sock = UdpSocket::bind("0.0.0.0:0").await.ok()?;
    // 先正常问一次，确认服务器在、知道它有没有另一个地址（没有就测不了）
    match binding(&sock, server).await {
        Ok(r) if r.other.is_some() => {}
        Ok(_) => {
            debug!(%server, "服务器没给另一个地址，测不了放包规则");
            return None;
        }
        Err(e) => {
            debug!(%server, "测放包规则时服务器没回应：{e:#}");
            return None;
        }
    }
    if reply_comes(&sock, server, CHANGE_IP | CHANGE_PORT).await {
        return Some(Filtering::Open);
    }
    if reply_comes(&sock, server, CHANGE_PORT).await {
        return Some(Filtering::Address);
    }
    Some(Filtering::AddressPort)
}

async fn resolve_v4(server: &str) -> Vec<SocketAddr> {
    match tokio::time::timeout(Duration::from_secs(2), tokio::net::lookup_host(server)).await {
        Ok(Ok(addrs)) => addrs.filter(|a| a.is_ipv4()).collect(),
        _ => Vec::new(),
    }
}

/// 测本机 IPv4 NAT 开端口的规律和放包规则，大约一两秒
pub async fn probe() -> Result<PortPattern> {
    // 小米的服务器有好几个 IP，有的会不回：挨个试，都不通再试别的服务器。域名一次并行解析完，后面补目标也用它
    let (miwifi, more) = tokio::join!(
        resolve_v4(STUN_SERVER),
        futures_util::future::join_all(MORE_SERVERS.iter().map(|s| resolve_v4(s)))
    );
    let more: Vec<SocketAddr> = more.into_iter().filter_map(|a| a.into_iter().next()).collect();
    let mut servers = miwifi;
    servers.extend(more.iter().copied());
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    let mut answered = None;
    for server in &servers {
        match binding(&sock, *server).await {
            Ok(r) => {
                answered = Some((*server, r));
                break;
            }
            Err(e) => debug!(%server, "STUN 服务器没回应：{e:#}"),
        }
    }
    let (first, r1) = answered.ok_or_else(|| anyhow!("STUN 服务器都没回应，可能是路由器或代理拦了 UDP"))?;
    let filtering = tokio::spawn(probe_filtering(first));
    let local = local_addr_for("0.0.0.0:0", first, sock.local_addr()?.port())?;
    let public_ip = match r1.mapped {
        SocketAddr::V4(a) => *a.ip(),
        SocketAddr::V6(_) => bail!("STUN 回的不是 IPv4"),
    };
    // 目标：服务器的另一个端口、另一个 IP、另一个 IP 的另一个端口；凑不齐用别的服务器补
    let mut targets: Vec<SocketAddr> = Vec::new();
    if let Some(other) = r1.other.filter(|o| o.ip() != first.ip() && o.port() != first.port()) {
        targets.push(SocketAddr::new(first.ip(), other.port()));
        targets.push(SocketAddr::new(other.ip(), first.port()));
        targets.push(other);
    }
    for t in &more {
        if targets.len() >= 3 {
            break;
        }
        if !targets.contains(t) && *t != first {
            targets.push(*t);
        }
    }
    let mut ports = vec![r1.mapped.port()];
    for t in targets {
        match binding(&sock, t).await {
            Ok(r) => ports.push(r.mapped.port()),
            Err(e) => debug!(%t, "问 STUN 没回应：{e:#}"),
        }
    }
    if ports.len() < 2 {
        bail!("只问通了一个 STUN 目标，看不出规律");
    }
    let filtering = filtering.await.ok().flatten();
    Ok(PortPattern { allocation: classify(&ports), ports, local_port: local.port(), public_ip, filtering })
}

/// 后台：iroh 发现本机 IPv4 是对称 NAT 时，定时测规律、把猜的端口加进候选地址；不是了就撤掉
pub fn spawn(endpoint: Endpoint) {
    if std::env::var_os("P2PCLI_NO_PORT_PREDICT").is_some() {
        return;
    }
    let allow_birthday = std::env::var_os("P2PCLI_NO_BIRTHDAY_PUNCH").is_none();
    tokio::spawn(async move {
        use futures_util::StreamExt as _;
        let mut reports = endpoint.net_report().stream();
        let mut added: BTreeSet<SocketAddr> = BTreeSet::new();
        let mut last_probe: Option<Instant> = None;
        let mut birthday_limiter = BirthdayRateLimiter::new(BIRTHDAY_COOLDOWN);
        let mut announced = false;
        loop {
            // 网络报告变了马上看，没变就按周期重测（端口会被别的连接用掉往前走）
            let changed = tokio::select! {
                r = reports.next() => {
                    if r.is_none() {
                        break;
                    }
                    true
                }
                _ = tokio::time::sleep(REFRESH) => false,
            };
            if endpoint.is_closed() {
                break;
            }
            let report = endpoint.net_report().get();
            let iroh_addr = report.as_ref().and_then(|r| r.global_v4);
            let symmetric = report.as_ref().and_then(|r| r.mapping_varies_by_dest_ipv4) == Some(true);
            let mut want = BTreeSet::new();
            if let (true, Some(iroh_addr)) = (symmetric, iroh_addr) {
                let gap = if changed { MIN_GAP } else { REFRESH };
                if last_probe.is_some_and(|t| t.elapsed() < gap) {
                    continue;
                }
                last_probe = Some(Instant::now());
                match tokio::time::timeout(Duration::from_secs(8), probe()).await {
                    Ok(Ok(p)) if p.public_ip == *iroh_addr.ip() => {
                        let mut bases = vec![iroh_addr];
                        if let Some(port) = p.last_port() {
                            bases.push(SocketAddrV4::new(p.public_ip, port));
                        }
                        if p.allocation == PortAllocation::Random {
                            let now = Instant::now();
                            if birthday_limiter.allow_now(now) {
                                birthday_limiter.record(now);
                                let seed = rand::random::<u64>();
                                want = candidate_guesses(&p, &bases, allow_birthday, seed)
                                    .into_iter()
                                    .collect();
                            } else {
                                // 冷却窗口内复用已注入的随机端口集合，避免频闪刷新
                                want = added.clone();
                            }
                        } else {
                            want = candidate_guesses(&p, &bases, false, 0)
                                .into_iter()
                                .collect();
                        }
                        if !announced {
                            info!(allocation = ?p.allocation, ports = ?p.ports, filtering = ?p.filtering, guesses = want.len(), "本机 IPv4 是对称 NAT，测了开端口的规律");
                            announced = true;
                        }
                    }
                    // 出口不是同一个 IP（多出口、代理）：猜了也白猜
                    Ok(Ok(p)) => debug!(stun = %p.public_ip, iroh = %iroh_addr.ip(), "STUN 和 iroh 看到的出口 IP 不一样，不猜端口"),
                    Ok(Err(e)) => debug!("测开端口规律没成功：{e:#}"),
                    Err(_) => debug!("测开端口规律超时"),
                }
            }
            for addr in added.difference(&want) {
                endpoint.remove_external_addr(addr).await;
            }
            for addr in want.difference(&added) {
                endpoint.add_external_addr(*addr).await;
            }
            if added != want {
                debug!(count = want.len(), "更新了猜的外网端口");
            }
            added = want;
        }
        for addr in &added {
            endpoint.remove_external_addr(addr).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    #[test]
    fn classifies_port_patterns() {
        assert_eq!(classify(&[40000, 40000, 40000, 40000]), PortAllocation::Same);
        assert_eq!(classify(&[40000, 40001, 40002, 40003]), PortAllocation::Sequential { step: 1 });
        assert_eq!(classify(&[40000, 40002, 40004, 40006]), PortAllocation::Sequential { step: 2 });
        // 同一个 IP 不同端口没变（按 IP 开端口），换 IP 才变
        assert_eq!(classify(&[40000, 40000, 40001, 40001]), PortAllocation::Sequential { step: 1 });
        // 中间被别的连接插了一个
        assert_eq!(classify(&[40000, 40001, 40003, 40004]), PortAllocation::Sequential { step: 1 });
        assert_eq!(classify(&[50000, 49999, 49998]), PortAllocation::Sequential { step: -1 });
        assert_eq!(classify(&[40000, 12345, 61000, 3000]), PortAllocation::Random);
        assert_eq!(classify(&[40000, 40001, 39000]), PortAllocation::Random);
        assert_eq!(classify(&[40000]), PortAllocation::Same);
    }

    #[test]
    fn guesses_follow_the_step_from_each_base() {
        let ip = Ipv4Addr::new(1, 2, 3, 4);
        let p = PortPattern { allocation: PortAllocation::Sequential { step: 2 }, ports: vec![], local_port: 0, public_ip: ip, filtering: None };
        let g = guesses(&p, &[SocketAddrV4::new(ip, 40000), SocketAddrV4::new(ip, 40010)]);
        // 两个起点各往后 8 个，重叠的只算一次，起点本身不算
        assert!(g.contains(&"1.2.3.4:40002".parse().unwrap()));
        assert!(g.contains(&"1.2.3.4:40026".parse().unwrap()));
        assert!(!g.contains(&"1.2.3.4:40000".parse().unwrap()));
        assert!(!g.contains(&"1.2.3.4:40010".parse().unwrap()));
        assert_eq!(g.len(), 12);
        // 不越过 65535
        let high = guesses(&p, &[SocketAddrV4::new(ip, 65530)]);
        assert!(high.iter().all(|a| a.port() > 65530));
        assert_eq!(high.len(), 2);
        // 随机、锥形不猜
        let r = PortPattern { allocation: PortAllocation::Random, ..p.clone() };
        assert!(guesses(&r, &[SocketAddrV4::new(ip, 40000)]).is_empty());
    }

    #[test]
    fn change_request_is_well_formed() {
        let (msg, tid) = change_request(CHANGE_IP | CHANGE_PORT);
        assert_eq!(u16::from_be_bytes([msg[2], msg[3]]), 8);
        assert_eq!(&msg[8..20], &tid);
        assert_eq!(u32::from_be_bytes([msg[24], msg[25], msg[26], msg[27]]), 6);
    }

    #[test]
    fn birthday_guesses_respect_cap_pool_and_rate_limit() {
        let ip = Ipv4Addr::new(203, 0, 113, 8);
        let p = PortPattern {
            allocation: PortAllocation::Random,
            ports: vec![51001, 59200, 53411],
            local_port: 44000,
            public_ip: ip,
            filtering: Some(Filtering::AddressPort),
        };
        let bases = [SocketAddrV4::new(ip, 55000)];
        let g1 = birthday_guesses(&p, &bases, 42);
        let g2 = birthday_guesses(&p, &bases, 42);
        assert_eq!(g1, g2);
        assert!(!g1.is_empty());
        assert!(g1.len() <= BIRTHDAY_MAX_CANDIDATES);
        let mut seen = BTreeSet::new();
        let mut iana_count = 0usize;
        for addr in &g1 {
            assert_eq!(addr.ip(), IpAddr::V4(ip));
            assert!(addr.port() >= 1024);
            assert!(!p.ports.contains(&addr.port()));
            assert_ne!(addr.port(), 55000);
            assert!(seen.insert(addr.port()));
            if addr.port() >= 49152 {
                iana_count += 1;
            }
        }
        assert!(iana_count >= 14);
        assert!(candidate_guesses(&p, &bases, false, 42).is_empty());
        assert_eq!(candidate_guesses(&p, &bases, true, 42), g1);

        let linux_p = PortPattern {
            ports: vec![35000, 41200, 58100],
            ..p.clone()
        };
        assert_eq!(infer_random_pool(&linux_p.ports), RandomPortPool::LinuxEphemeral);
        let linux_g = birthday_guesses(&linux_p, &bases, 7);
        assert!(linux_g.iter().filter(|a| (32768..=60999).contains(&a.port())).count() >= 14);

        let t0 = Instant::now();
        let mut limiter = BirthdayRateLimiter::new(BIRTHDAY_COOLDOWN);
        assert!(limiter.allow_now(t0));
        limiter.record(t0);
        assert!(!limiter.allow_now(t0 + Duration::from_secs(10)));
        assert!(limiter.allow_now(t0 + BIRTHDAY_COOLDOWN));
    }
}
