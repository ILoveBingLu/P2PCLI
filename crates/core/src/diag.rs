//! 网络诊断：本机有没有公网 IPv6、IPv4 在什么样的 NAT 后面、中继通不通。
//!
//! NAT 类型用小米的 STUN 服务器测：同一个端口先后问两个不同的地址，
//! 外网看到的端口一样就是锥形 NAT（IPv4 打洞一般能成），不一样就是对称 NAT（基本打不通）。
//! 有的路由器或代理会拦 STUN，这时退回 iroh 自己经中继测到的结果。

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use iroh::Watcher;
use serde::Serialize;
use tokio::net::UdpSocket;
use tokio::time::timeout;

use crate::net_env::{InterfaceDiag, TunConflict, TunConflictKind, extract_domains};
use crate::node::Node;
use crate::portmap::PortmapReport;
use crate::rendezvous::RdvStatus;
use crate::router_oui::{RouterInfo, detect_default_router, is_home_router_brand};
use crate::v6;

/// 小米的 STUN 服务器，国内访问快；它支持 RFC 5780，会告诉我们另一个地址（只有 IPv4）
pub const STUN_SERVER: &str = "stun.miwifi.com:3478";
/// 诊断时同时问的 IPv4 STUN 服务器，用最先回来的：国内用户自然用上国内节点，国外用户用上海外节点，
/// 哪个坏了也不用等它超时。2026-12 在国内、国外各一台机器上实测都能回；stun.qq.com 两边都不回，已去掉。
/// 只用前 8 个（一次最多并行问 8 个）
pub const STUN_V4_SERVERS: &[&str] = &[
    "stun.miwifi.com:3478",
    "stun.douyucdn.cn:18000",
    "stun.chat.bilibili.com:3478",
    "stun.hitv.com:3478",
    "stun.cloudflare.com:3478",
    "stun.l.google.com:19302",
    "global.stun.twilio.com:3478",
    "stun.nextcloud.com:3478",
];
/// 支持 IPv6 的公共 STUN 服务器（国内低延迟节点优先 + 海外节点兜底，并行探测；两台回包端口一致为锥形 NAT66，不一致为对称）
pub const STUN_V6_SERVERS: &[&str] = &[
    "stun.miwifi.com:3478",
    "stun.qq.com:3478",
    "stun.chat.bilibili.com:3478",
    "stun.hitv.com:3478",
    "stun.cloudflare.com:3478",
    "stun.l.google.com:19302",
    "stun.nextcloud.com:3478",
    "stun.hot-chilli.net:3478",
];
const MAGIC_COOKIE: u32 = 0x2112_A442;
const ATTR_MAPPED: u16 = 0x0001;
const ATTR_CHANGED: u16 = 0x0005;
const ATTR_XOR_MAPPED: u16 = 0x0020;
const ATTR_XOR_MAPPED_OLD: u16 = 0x8020;
const ATTR_OTHER: u16 = 0x802c;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NatKind {
    /// 本机就是公网 IPv4
    None,
    /// 外网端口不随目标变化，IPv4 打洞一般能成
    Cone,
    /// 每个目标外网端口都不同，IPv4 打洞基本不通
    Symmetric,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct StunResult {
    pub local: SocketAddr,
    pub mapped: SocketAddr,
    /// 第二个目标看到的外网地址；服务器没给第二个地址时为空
    pub mapped_second: Option<SocketAddr>,
    pub nat: NatKind,
}

/// 单次 STUN 或双栈反射探测明细
#[derive(Debug, Clone, Serialize)]
pub struct StunProbeDetail {
    pub server: String,
    pub family: &'static str,
    pub mapped: Option<String>,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
}

/// 五层体检单个分层结果
#[derive(Debug, Clone, Serialize)]
pub struct CheckupLayer {
    /// os / proxy_tun / router / ipv6_stun / nat_relay
    pub id: &'static str,
    /// ok / warn / error / info
    pub status: &'static str,
    pub summary: String,
    pub detail: String,
}

/// 操作系统层面 IPv6 启用与配置状态
#[derive(Debug, Clone, Serialize)]
pub struct OsIpv6Status {
    pub os: &'static str,
    /// ok / disabled / link_local_only / unsupported
    pub state: &'static str,
    pub can_auto_fix: bool,
    pub issues: Vec<String>,
    pub detail: String,
}

/// 面向普通用户的傻瓜化一层结论与五层结构化体检总览
#[derive(Debug, Clone, Serialize)]
pub struct Ipv6Checkup {
    /// green / yellow / red
    pub health: &'static str,
    /// ipv6_ready / nat66_cone_ready / os_ipv6_disabled / tun_proxy_conflict / router_ipv6_off / nat66_symmetric / strict_ipv4_only / ipv4_cone_fallback / unknown
    pub verdict_code: &'static str,
    pub headline: String,
    pub explanation: String,
    /// none / fix_os_ipv6 / bypass_tun / open_router / use_relay / retry
    pub primary_action: &'static str,
    pub layers: Vec<CheckupLayer>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnosis {
    /// 好 / 一般 / 差 / 未知
    pub rating: &'static str,
    pub summary: String,
    /// 网卡上的公网 IPv6
    pub ipv6_addrs: Vec<String>,
    /// 网卡上只有内网 IPv6，但路由器转换成公网出去（NAT66）时，从外面看到的出口地址
    pub ipv6_outbound: Option<String>,
    /// 网卡上的内网 IPv6（fd 开头）：只在同一个局域网里有用
    pub ipv6_lan: Vec<String>,
    pub ipv4_public: Option<String>,
    pub nat: NatKind,
    /// NAT 类型的来源：stun（小米）/ relay（iroh 经中继测）/ none
    pub nat_source: &'static str,
    pub stun_error: Option<String>,
    /// IPv4 NAT 给新目标开外网端口的规律（测不出是空）
    pub port_allocation: Option<crate::natpredict::PortAllocation>,
    /// 依次发给几个目标时外网看到的端口
    pub port_samples: Vec<u16>,
    /// NAT 让哪些外面的包进来（测不出是空）
    pub filtering: Option<crate::natpredict::Filtering>,
    pub relay: Option<String>,
    pub relay_connected: bool,
    pub relay_latency_ms: Option<u64>,
    pub server: Option<RdvStatus>,
    /// 逐条结论，界面直接显示
    pub notes: Vec<String>,
    /// 傻瓜化首屏 + 五层结构化体检
    pub checkup: Ipv6Checkup,
    /// 本机 OS 层 IPv6 状态（桌面端由系统命令补全真实注册表/networksetup 状态）
    pub os_ipv6: OsIpv6Status,
    /// 自动识别的默认网关（路由器/光猫）品牌与后台地址
    pub router: RouterInfo,
    /// Clash / Mihomo / Surge 等代理 TUN 冲突详情
    pub tun_conflict: Option<TunConflict>,
    /// 活跃网卡完整快照
    pub interfaces: Vec<InterfaceDiag>,
    /// UPnP / NAT-PMP / IPv4 PCP / IPv6 PCP 开孔状态
    pub portmap: PortmapReport,
    /// 各个 STUN 与反射节点的延迟/映射明细
    pub stun_probes: Vec<StunProbeDetail>,
    /// IPv6 映射是否随目标变化（NAT66 对称性）
    pub ipv6_nat_varies: Option<bool>,
    /// 随机分配对称 NAT 下是否启用受控生日悖论多埠并发打洞
    pub birthday_punch_active: bool,
    /// 当前是否开启「直连流量绑定物理网卡绕过代理」
    pub bind_physical_nic: bool,
    /// 当前绑定的物理网卡与 IP
    pub bound_physical_ip: Option<String>,
    /// 当前是否开启「信任已有组网虚拟网卡」
    pub trust_overlay_nics: bool,
    /// 简要系统路由摘要
    pub route_summary: Vec<String>,
}

pub(crate) fn build_request() -> ([u8; 20], [u8; 12]) {
    let mut tid = [0u8; 12];
    for b in tid.iter_mut() {
        *b = rand::random();
    }
    let mut msg = [0u8; 20];
    msg[0..2].copy_from_slice(&0x0001u16.to_be_bytes());
    msg[4..8].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
    msg[8..20].copy_from_slice(&tid);
    (msg, tid)
}

pub(crate) struct Response {
    pub mapped: SocketAddr,
    pub other: Option<SocketAddr>,
}

fn parse_addr(v: &[u8], xor: bool, tid: &[u8; 12]) -> Option<SocketAddr> {
    if v.len() < 8 {
        return None;
    }
    let mut port = u16::from_be_bytes([v[2], v[3]]);
    if xor {
        port ^= (MAGIC_COOKIE >> 16) as u16;
    }
    let mut key = MAGIC_COOKIE.to_be_bytes().to_vec();
    key.extend_from_slice(tid);
    let ip = match v[1] {
        1 => {
            let mut b: [u8; 4] = v[4..8].try_into().ok()?;
            if xor {
                b.iter_mut().zip(&key).for_each(|(x, k)| *x ^= k);
            }
            IpAddr::from(b)
        }
        2 if v.len() >= 20 => {
            let mut b: [u8; 16] = v[4..20].try_into().ok()?;
            if xor {
                b.iter_mut().zip(&key).for_each(|(x, k)| *x ^= k);
            }
            IpAddr::from(b)
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

pub(crate) fn parse_response(data: &[u8], tid: &[u8; 12]) -> Result<Response> {
    if data.len() < 20 || u16::from_be_bytes([data[0], data[1]]) != 0x0101 || data[8..20] != tid[..] {
        bail!("不是这次请求的回包");
    }
    let len = u16::from_be_bytes([data[2], data[3]]) as usize;
    let body = data.get(20..20 + len).ok_or_else(|| anyhow!("回包长度不对"))?;
    let (mut xor_mapped, mut mapped, mut other) = (None, None, None);
    let mut i = 0;
    while i + 4 <= body.len() {
        let t = u16::from_be_bytes([body[i], body[i + 1]]);
        let l = u16::from_be_bytes([body[i + 2], body[i + 3]]) as usize;
        let Some(v) = body.get(i + 4..i + 4 + l) else { break };
        match t {
            ATTR_XOR_MAPPED | ATTR_XOR_MAPPED_OLD => xor_mapped = parse_addr(v, true, tid),
            ATTR_MAPPED => mapped = parse_addr(v, false, tid),
            ATTR_OTHER | ATTR_CHANGED => other = other.or(parse_addr(v, false, tid)),
            _ => {}
        }
        i += 4 + l.div_ceil(4) * 4;
    }
    Ok(Response {
        mapped: xor_mapped.or(mapped).ok_or_else(|| anyhow!("回包里没有外网地址"))?,
        other: other.filter(|o| !is_private_addr(o.ip())),
    })
}

/// 服务器告诉的“另一个地址”是内网地址时没法用（斗鱼的 STUN 会回 10.x），往那发包只会白等超时。
/// 回环地址留着，测试里用假服务器要用到
fn is_private_addr(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            a.is_private() || a.is_link_local() || a.is_unspecified() || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(a) => {
            let seg = a.segments()[0];
            a.is_unspecified() || (seg & 0xfe00) == 0xfc00 || (seg & 0xffc0) == 0xfe80
        }
    }
}

/// 发一次 Binding 请求，丢包重试
pub(crate) async fn binding(sock: &UdpSocket, to: SocketAddr) -> Result<Response> {
    let (msg, tid) = build_request();
    let mut buf = [0u8; 1024];
    for _ in 0..3 {
        sock.send_to(&msg, to).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
        while let Ok(r) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
            let (n, _) = r?;
            if let Ok(resp) = parse_response(&buf[..n], &tid) {
                return Ok(resp);
            }
        }
    }
    bail!("{to} 没有回应")
}

pub(crate) fn local_addr_for(bind_addr: &str, target: SocketAddr, sock_port: u16) -> Result<SocketAddr> {
    let probe = std::net::UdpSocket::bind(bind_addr)?;
    probe.connect(target)?;
    Ok(SocketAddr::new(probe.local_addr()?.ip(), sock_port))
}

fn classify_nat(local_ip: IpAddr, mapped: SocketAddr, mapped_second: Option<SocketAddr>) -> NatKind {
    if mapped.ip() == local_ip {
        NatKind::None
    } else {
        match mapped_second {
            Some(m) if m == mapped => NatKind::Cone,
            Some(_) => NatKind::Symmetric,
            None => NatKind::Unknown,
        }
    }
}

/// 用 STUN 测本机 IPv4 的外网地址和 NAT 类型
pub async fn stun_probe(server: &str) -> Result<StunResult> {
    let targets: Vec<SocketAddr> = tokio::net::lookup_host(server)
        .await
        .with_context(|| format!("解析 {server} 失败"))?
        .filter(|a| a.is_ipv4())
        .collect();
    let first = *targets.first().ok_or_else(|| anyhow!("{server} 没有 IPv4 地址"))?;
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    // 找出本机出口 IP：连一下目标看系统选了哪块网卡，不发包
    let local = local_addr_for("0.0.0.0:0", first, sock.local_addr()?.port())?;

    let r1 = binding(&sock, first)
        .await
        .with_context(|| format!("STUN 服务器 {server} 连不上，可能是路由器或代理拦了 UDP"))?;
    // 第二个目标：优先用服务器告诉的另一个地址，没有就用解析出来的另一个 IP
    let second = r1
        .other
        .filter(|o| o.ip() != first.ip())
        .or_else(|| targets.iter().copied().find(|t| t.ip() != first.ip()));
    let mapped_second = match second {
        Some(s) => binding(&sock, s).await.ok().map(|r| r.mapped),
        None => None,
    };
    let nat = classify_nat(local.ip(), r1.mapped, mapped_second);
    Ok(StunResult {
        local,
        mapped: r1.mapped,
        mapped_second,
        nat,
    })
}

/// 同一只 UDP socket 并行向多个目标发 STUN Binding，拿到前两个不同服务器的映射结果并记录节点延迟。
/// 最先回来的当主结果，第二个用来判断 NAT 是锥形还是对称。`family` 是 "ipv4" 或 "ipv6"
async fn probe_targets_detailed(
    targets: &[(String, SocketAddr)],
    family: &'static str,
) -> (Result<StunResult>, Vec<StunProbeDetail>) {
    let mut details = Vec::new();
    let (bind_addr, name) = if family == "ipv6" { ("[::]:0", "IPv6") } else { ("0.0.0.0:0", "IPv4") };
    let Some((_, first)) = targets.first() else {
        return (Err(anyhow!("没有可用的 {name} STUN 服务器地址")), details);
    };
    let sock = match UdpSocket::bind(bind_addr).await {
        Ok(s) => s,
        Err(e) => return (Err(e.into()), details),
    };
    let local_port = match sock.local_addr() {
        Ok(a) => a.port(),
        Err(e) => return (Err(e.into()), details),
    };
    let local = match local_addr_for(bind_addr, *first, local_port) {
        Ok(a) => a,
        Err(e) => return (Err(e.into()), details),
    };

    let mut pending: Vec<(String, SocketAddr, [u8; 20], [u8; 12], Instant)> = targets
        .iter()
        .take(8)
        .map(|(label, to)| {
            let (msg, tid) = build_request();
            (label.clone(), *to, msg, tid, Instant::now())
        })
        .collect();
    let mut results: Vec<(SocketAddr, Response)> = Vec::new();
    let mut buf = [0u8; 1024];

    for round in 0..2 {
        for (_, to, msg, _, sent_at) in &mut pending {
            *sent_at = Instant::now();
            let _ = sock.send_to(msg, *to).await;
        }
        let round_ms = if round == 0 { 900 } else { 1100 };
        let deadline = tokio::time::Instant::now() + Duration::from_millis(round_ms);
        while !pending.is_empty()
            && let Ok(r) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await
        {
            let Ok((n, _)) = r else { continue };
            let mut matched = None;
            for (idx, (label, to, _, tid, sent_at)) in pending.iter().enumerate() {
                if let Ok(resp) = parse_response(&buf[..n], tid) {
                    matched = Some((idx, label.clone(), *to, sent_at.elapsed(), resp));
                    break;
                }
            }
            if let Some((idx, label, to, elapsed, resp)) = matched {
                pending.remove(idx);
                details.push(StunProbeDetail {
                    server: label,
                    family,
                    mapped: Some(resp.mapped.to_string()),
                    latency_ms: Some(elapsed.as_millis() as u64),
                    error: None,
                });
                let other = resp.other;
                if !results.iter().any(|(done, _)| *done == to) {
                    results.push((to, resp));
                }
                if results.len() >= 2 {
                    break;
                }
                if let Some(other) = other
                    && other != to
                    && !results.iter().any(|(done, _)| *done == other)
                    && !pending.iter().any(|(_, p, ..)| *p == other)
                {
                    let (msg, tid) = build_request();
                    let _ = sock.send_to(&msg, other).await;
                    pending.push((other.to_string(), other, msg, tid, Instant::now()));
                }
            }
        }
        if results.len() >= 2 || pending.is_empty() {
            break;
        }
    }

    // 拿够两个结果就不等了，剩下的不一定是坏的
    let enough = results.len() >= 2;
    for (label, ..) in pending {
        details.push(StunProbeDetail {
            server: label,
            family,
            mapped: None,
            latency_ms: None,
            error: Some(if enough { "已拿到结果，没再等它" } else { "超时未响应" }.to_string()),
        });
    }

    let Some((_, r1)) = results.first() else {
        return (Err(anyhow!("{name} STUN 服务器都没有回应，可能是路由器或代理拦了 UDP")), details);
    };
    let mapped_second = results.get(1).map(|(_, r2)| r2.mapped);
    let nat = classify_nat(local.ip(), r1.mapped, mapped_second);
    (
        Ok(StunResult {
            local,
            mapped: r1.mapped,
            mapped_second,
            nat,
        }),
        details,
    )
}

#[cfg(test)]
async fn probe_v6_targets(targets: &[SocketAddr]) -> Result<StunResult> {
    let labeled: Vec<(String, SocketAddr)> = targets
        .iter()
        .map(|a| (a.to_string(), *a))
        .collect();
    probe_targets_detailed(&labeled, "ipv6").await.0
}

/// 并行解析一批 STUN 域名，每个取一个指定协议族的地址；IP 重复的只留一个（不同 IP 才能判断 NAT 类型）
async fn resolve_stun_targets(servers: &[&str], v6: bool) -> Vec<(String, SocketAddr)> {
    let lookups = futures_util::future::join_all(
        servers
            .iter()
            .map(|&s| timeout(Duration::from_secs(2), tokio::net::lookup_host(s))),
    )
    .await;
    let mut targets: Vec<(String, SocketAddr)> = Vec::new();
    for (server, res) in servers.iter().zip(lookups) {
        let Ok(Ok(addrs)) = res else { continue };
        for addr in addrs {
            let family_ok = match addr {
                SocketAddr::V6(a) => v6 && a.ip().to_ipv4_mapped().is_none(),
                SocketAddr::V4(_) => !v6,
            };
            if family_ok && !targets.iter().any(|(_, t)| t.ip() == addr.ip()) {
                targets.push(((*server).to_string(), addr));
                break;
            }
        }
    }
    targets
}

async fn stun_probe_v6_detailed(servers: &[&str]) -> (Result<StunResult>, Vec<StunProbeDetail>) {
    let targets = resolve_stun_targets(servers, true).await;
    if targets.is_empty() {
        return (Err(anyhow!("解析不到 IPv6 STUN 服务器地址")), Vec::new());
    }
    probe_targets_detailed(&targets, "ipv6").await
}

/// 并行解析一批 IPv6 STUN 域名并测出外网 IPv6 出口和 NAT66 类型
pub async fn stun_probe_v6(servers: &[&str]) -> Result<StunResult> {
    stun_probe_v6_detailed(servers).await.0
}

/// 同时问 [`STUN_V4_SERVERS`]，用最先回来的；哪个坏了都不用等它
pub async fn stun_probe_v4_parallel() -> (std::result::Result<StunResult, String>, Vec<StunProbeDetail>) {
    let targets = resolve_stun_targets(STUN_V4_SERVERS, false).await;
    if targets.is_empty() {
        return (Err("解析不到 IPv4 STUN 服务器地址，可能是 DNS 不通".to_string()), Vec::new());
    }
    let (res, details) = probe_targets_detailed(&targets, "ipv4").await;
    (res.map_err(|e| e.to_string()), details)
}

/// 基于网卡快照推导跨平台系统 IPv6 基准状态（桌面端会由系统命令进一步精准补充）
pub fn baseline_os_ipv6(ifaces: &[InterfaceDiag]) -> OsIpv6Status {
    let os = std::env::consts::OS;
    let active: Vec<&InterfaceDiag> = ifaces
        .iter()
        .filter(|i| !i.is_tun && i.overlay_kind.is_none())
        .collect();
    let any_v6 = active.iter().any(|i| {
        !i.ipv6_global.is_empty() || !i.ipv6_ula.is_empty() || !i.ipv6_link_local.is_empty()
    });
    if !active.is_empty() && !any_v6 {
        return OsIpv6Status {
            os,
            state: "disabled",
            can_auto_fix: cfg!(any(target_os = "windows", target_os = "macos", target_os = "linux")),
            issues: vec!["物理网卡上未检测到任何 IPv6 地址（连 fe80 本地链路地址都没有），系统可能已禁用 IPv6".to_string()],
            detail: "所有活跃物理网卡均无 IPv6 协议栈地址".to_string(),
        };
    }
    OsIpv6Status {
        os,
        state: "ok",
        can_auto_fix: false,
        issues: Vec::new(),
        detail: "系统 IPv6 协议栈已启用".to_string(),
    }
}

/// 用五层输入评估傻瓜化主结论、灯色与行动建议（纯函数，供 core 与桌面端复用并支持完整单测）
#[derive(Debug, Clone)]
pub struct CheckupInput<'a> {
    pub ipv6_addrs: &'a [String],
    pub ipv6_outbound: Option<&'a str>,
    pub ipv6_lan: &'a [String],
    pub ipv6_symmetric: bool,
    pub nat: NatKind,
    pub os_ipv6: &'a OsIpv6Status,
    pub router: &'a RouterInfo,
    pub tun_conflict: Option<&'a TunConflict>,
    pub portmap: &'a PortmapReport,
    pub relay_connected: bool,
    pub relay_latency_ms: Option<u64>,
    pub bind_physical_nic: bool,
}

fn looks_like_enterprise_subnet(gateway_ipv4: Option<&str>) -> bool {
    let Some(gw) = gateway_ipv4 else {
        return false;
    };
    let Ok(ip) = gw.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let o = ip.octets();
    // 10.0.0.0/8 或 172.16.0.0/12 常见于酒店/校园/企业内网
    o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1]))
}

pub fn evaluate_checkup(input: &CheckupInput<'_>) -> Ipv6Checkup {
    let os_layer = match input.os_ipv6.state {
        "disabled" | "link_local_only" => CheckupLayer {
            id: "os",
            status: "error",
            summary: if input.os_ipv6.state == "link_local_only" {
                "系统 IPv6 被设为「仅本地连接」".to_string()
            } else {
                "系统关闭了 IPv6".to_string()
            },
            detail: input.os_ipv6.detail.clone(),
        },
        _ => CheckupLayer {
            id: "os",
            status: "ok",
            summary: "系统 IPv6 协议栈正常".to_string(),
            detail: input.os_ipv6.detail.clone(),
        },
    };

    let proxy_layer = match input.tun_conflict {
        Some(c) if matches!(c.kind, TunConflictKind::FakeIpSwallowingIpv6 | TunConflictKind::DefaultRouteHijacked) => CheckupLayer {
            id: "proxy_tun",
            status: if input.bind_physical_nic { "ok" } else { "error" },
            summary: if input.bind_physical_nic {
                format!("已开启物理网卡直绑绕过 {}", c.suspected_software)
            } else {
                format!("{} TUN 接管了路由/Fake-IP", c.suspected_software)
            },
            detail: c.reason.clone(),
        },
        Some(c) => CheckupLayer {
            id: "proxy_tun",
            status: if input.bind_physical_nic { "ok" } else { "warn" },
            summary: if input.bind_physical_nic {
                format!("已开启物理网卡直绑（共存 {}）", c.suspected_software)
            } else {
                format!("检测到 {} TUN 正在运行", c.suspected_software)
            },
            detail: c.reason.clone(),
        },
        None => CheckupLayer {
            id: "proxy_tun",
            status: "ok",
            summary: "未检测到代理 TUN 拦截".to_string(),
            detail: "直连探测与默认路由未发现代理虚拟网卡冲突".to_string(),
        },
    };

    let router_layer = if input.router.gateway_ipv4.is_some() {
        let status = if !input.ipv6_addrs.is_empty() || input.ipv6_outbound.is_some() {
            "ok"
        } else if input.ipv6_symmetric {
            "warn"
        } else {
            "warn"
        };
        let gw = input.router.gateway_ipv4.as_deref().unwrap_or("-");
        CheckupLayer {
            id: "router",
            status,
            summary: format!("{}（{gw}）", input.router.brand_name),
            detail: input
                .router
                .admin_url
                .as_ref()
                .map(|u| format!("后台地址：{u}（识别方式：{}）", input.router.detection_source))
                .unwrap_or_else(|| format!("网关：{gw}")),
        }
    } else {
        CheckupLayer {
            id: "router",
            status: "info",
            summary: "未识别到家庭路由器网关".to_string(),
            detail: "可能直连光猫、校园网拨号或处于虚拟网络中".to_string(),
        }
    };

    let v6_layer = if !input.ipv6_addrs.is_empty() {
        CheckupLayer {
            id: "ipv6_stun",
            status: "ok",
            summary: format!("已获公网 IPv6（{} 个）", input.ipv6_addrs.len()),
            detail: input.ipv6_addrs.join("、"),
        }
    } else if let Some(out) = input.ipv6_outbound {
        CheckupLayer {
            id: "ipv6_stun",
            status: "ok",
            summary: format!("NAT66 出口可用（{out}）"),
            detail: format!("路由器将内网 IPv6 转换为公网 {out}，端口固定可直连"),
        }
    } else if input.ipv6_symmetric {
        CheckupLayer {
            id: "ipv6_stun",
            status: "warn",
            summary: "路由器对称 NAT66，IPv6 打洞受阻".to_string(),
            detail: "不同目标分配了不同外网 IPv6 端口，建议在路由器改用 Native / 桥接中继模式".to_string(),
        }
    } else if !input.ipv6_lan.is_empty() {
        CheckupLayer {
            id: "ipv6_stun",
            status: "warn",
            summary: "仅拿到内网 fd:: IPv6，未通公网".to_string(),
            detail: input.ipv6_lan.join("、"),
        }
    } else {
        CheckupLayer {
            id: "ipv6_stun",
            status: "warn",
            summary: "未检测到公网 IPv6".to_string(),
            detail: "当前无法通过 IPv6 直接连通外网".to_string(),
        }
    };

    let nat_label = match input.nat {
        NatKind::None => "公网 IPv4",
        NatKind::Cone => "IPv4 锥形 NAT",
        NatKind::Symmetric => "IPv4 对称 NAT",
        NatKind::Unknown => "IPv4 NAT 未知",
    };
    let relay_text = if input.relay_connected {
        input
            .relay_latency_ms
            .map(|ms| format!("中继已连（{ms} ms）"))
            .unwrap_or_else(|| "中继已连".to_string())
    } else {
        "中继未连接".to_string()
    };
    let nat_layer = CheckupLayer {
        id: "nat_relay",
        status: match input.nat {
            NatKind::None | NatKind::Cone => "ok",
            NatKind::Symmetric => "warn",
            NatKind::Unknown => {
                if input.relay_connected {
                    "warn"
                } else {
                    "error"
                }
            }
        },
        summary: format!("{nat_label} · {relay_text}"),
        detail: input.portmap.detail.clone(),
    };

    let layers = vec![os_layer, proxy_layer, router_layer, v6_layer, nat_layer];

    let default_hijacked = input
        .tun_conflict
        .is_some_and(|c| c.kind == TunConflictKind::DefaultRouteHijacked)
        && !input.bind_physical_nic;
    let fake_ip_blocked = input
        .tun_conflict
        .is_some_and(|c| c.kind == TunConflictKind::FakeIpSwallowingIpv6)
        && !input.bind_physical_nic;

    if !input.ipv6_addrs.is_empty() && !default_hijacked {
        return Ipv6Checkup {
            health: "green",
            verdict_code: "ipv6_ready",
            headline: "公网 IPv6 已就绪，远控与传输可优先直连".to_string(),
            explanation: "本机已获取可用的公网 IPv6 地址，对方同样具备 IPv6 时可直接建立高速点对点连接。".to_string(),
            primary_action: "none",
            layers,
        };
    }

    if input.ipv6_outbound.is_some() && !default_hijacked {
        return Ipv6Checkup {
            health: "green",
            verdict_code: "nat66_cone_ready",
            headline: "IPv6 出口已就绪（路由器 NAT66 锥形转换）".to_string(),
            explanation: "虽然本机网卡显示 fd 开头的内网 IPv6，但经国内 STUN 与反射验证路由器可稳定映射到公网，仍可直连。".to_string(),
            primary_action: "none",
            layers,
        };
    }

    if matches!(input.os_ipv6.state, "disabled" | "link_local_only") {
        let headline = if input.os_ipv6.state == "link_local_only" {
            "你的系统把 IPv6 设成了「仅本地连接」"
        } else {
            "你的系统把 IPv6 关掉了"
        };
        return Ipv6Checkup {
            health: "red",
            verdict_code: "os_ipv6_disabled",
            headline: headline.to_string(),
            explanation: "不用折腾路由器，先点下方按钮一键恢复本机系统的 IPv6 自动获取即可。".to_string(),
            primary_action: "fix_os_ipv6",
            layers,
        };
    }

    if fake_ip_blocked || default_hijacked {
        let sw = input
            .tun_conflict
            .map(|c| c.suspected_software.as_str())
            .unwrap_or("代理软件");
        return Ipv6Checkup {
            health: if !input.ipv6_addrs.is_empty() { "yellow" } else { "red" },
            verdict_code: "tun_proxy_conflict",
            headline: format!("代理软件（{sw}）的 TUN 挡住了直连或 IPv6"),
            explanation: "点击下方按钮让 P2PCLI 直接绑定物理网卡绕过代理，或复制避让规则贴进代理软件。".to_string(),
            primary_action: "bypass_tun",
            layers,
        };
    }

    if input.ipv6_symmetric {
        return Ipv6Checkup {
            health: "yellow",
            verdict_code: "nat66_symmetric",
            headline: format!("{} 开启了对称 NAT66，IPv6 无法稳定直连", input.router.brand_name),
            explanation: "建议打开路由器后台，将 IPv6 模式从「NAT66/对称转换」切换为「Native / 桥接中继」。".to_string(),
            primary_action: if input.router.admin_url.is_some() { "open_router" } else { "use_relay" },
            layers,
        };
    }

    let strict_env = input.nat == NatKind::Symmetric
        && input.ipv6_lan.is_empty()
        && (!is_home_router_brand(&input.router.brand_id)
            || looks_like_enterprise_subnet(input.router.gateway_ipv4.as_deref())
            || input.router.gateway_ipv4.is_none());

    if strict_env {
        return Ipv6Checkup {
            health: "red",
            verdict_code: "strict_ipv4_only",
            headline: "当前处于严格纯 IPv4 环境（酒店 / 公司 / 校园网）".to_string(),
            explanation: "该网络未提供公网 IPv6 且 IPv4 为对称 NAT，无法直连时可直接切换至自建或好友中继观看远程画面。".to_string(),
            primary_action: "use_relay",
            layers,
        };
    }

    if input.router.gateway_ipv4.is_some()
        && (!input.ipv6_lan.is_empty()
            || is_home_router_brand(&input.router.brand_id)
            || input.nat != NatKind::Unknown)
    {
        let headline = if input.router.brand_id == "generic" {
            "路由器未开启 IPv6，暂无法拿到公网 IPv6".to_string()
        } else {
            format!("你连在{}后面，它目前没有开启公网 IPv6", input.router.brand_name)
        };
        return Ipv6Checkup {
            health: "yellow",
            verdict_code: "router_ipv6_off",
            headline,
            explanation: "系统本身没问题，跟着下方 3 步向导打开路由器 IPv6 即可大幅提升直连率与画质。".to_string(),
            primary_action: if input.router.admin_url.is_some() { "open_router" } else { "retry" },
            layers,
        };
    }

    if matches!(input.nat, NatKind::None | NatKind::Cone) {
        return Ipv6Checkup {
            health: "yellow",
            verdict_code: "ipv4_cone_fallback",
            headline: "当前没有 IPv6，但 IPv4 打洞条件较好".to_string(),
            explanation: "日常连接一般可通过 IPv4 直连打通；如果对方也是对称 NAT，建议再排查路由器或接入中继。".to_string(),
            primary_action: if input.router.admin_url.is_some() { "open_router" } else { "none" },
            layers,
        };
    }

    Ipv6Checkup {
        health: "yellow",
        verdict_code: "unknown",
        headline: "暂未测出完整直连条件".to_string(),
        explanation: "请检查网络连接后点击「重新检测」，或用手机 5G 热点 10 秒对照定位问题。".to_string(),
        primary_action: "retry",
        layers,
    }
}

/// 桌面端补充精确 `os_ipv6` 诊断信息后，同步重算五层 `checkup` 结论
pub fn recompute_checkup(d: &mut Diagnosis) {
    let ipv6_symmetric = d.ipv6_nat_varies == Some(true)
        || d.notes.iter().any(|n| n.contains("对称转换"));
    let input = CheckupInput {
        ipv6_addrs: &d.ipv6_addrs,
        ipv6_outbound: d.ipv6_outbound.as_deref(),
        ipv6_lan: &d.ipv6_lan,
        ipv6_symmetric,
        nat: d.nat,
        os_ipv6: &d.os_ipv6,
        router: &d.router,
        tun_conflict: d.tun_conflict.as_ref(),
        portmap: &d.portmap,
        relay_connected: d.relay_connected,
        relay_latency_ms: d.relay_latency_ms,
        bind_physical_nic: d.bind_physical_nic,
    };
    d.checkup = evaluate_checkup(&input);
}

/// 完整诊断，大约几秒
pub async fn diagnose(node: &Node) -> Diagnosis {
    let raw_ifaces = netdev::get_interfaces();
    let default_iface = netdev::get_default_interface().ok();
    let default_index = default_iface.as_ref().map(|i| i.index);
    let interfaces_diag = crate::net_env::snapshot_interfaces(&raw_ifaces, default_index);
    let route_summary = crate::net_env::route_summary(&raw_ifaces, default_iface.as_ref());
    let router = detect_default_router();

    let interfaces = v6::interface_addrs();
    let ipv6_addrs: Vec<String> = interfaces
        .iter()
        .filter(|(_, ip)| v6::is_global(ip))
        .map(|(_, ip)| ip.to_string())
        .collect();
    let ipv6_lan: Vec<String> = interfaces
        .iter()
        .filter(|(_, ip)| v6::is_ula(ip))
        .map(|(name, ip)| format!("{ip}（{name}）"))
        .collect();

    let (rdv_domains, relay_domains) =
        extract_domains(node.configured_server(), node.configured_relays());
    let tun_conflict = crate::net_env::detect_tun_conflict(
        &raw_ifaces,
        default_iface.as_ref(),
        !ipv6_addrs.is_empty(),
        &rdv_domains,
        &relay_domains,
    );

    let need_report = node.endpoint.net_report().get().is_none()
        && !node.is_offline()
        && !node.is_relay_only()
        && !node.endpoint.is_closed();
    let want_v6_stun = ipv6_addrs.is_empty()
        && !node.is_offline()
        && !node.is_relay_only()
        && (!ipv6_lan.is_empty()
            || default_iface
                .as_ref()
                .and_then(|d| d.gateway.as_ref())
                .is_some_and(|g| !g.ipv6.is_empty())
            || node.endpoint.net_report().get().is_some_and(|r| r.global_v6.is_some()));

    let gw_v6 = default_iface
        .as_ref()
        .and_then(|d| d.gateway.as_ref())
        .and_then(|g| g.ipv6.first().copied());
    let gw_scope = default_iface
        .as_ref()
        .and_then(|d| d.ipv6_scope_ids.first().copied())
        .unwrap_or(0);
    let local_v6_for_pcp = interfaces
        .iter()
        .find(|(_, ip)| v6::is_global(ip))
        .or_else(|| interfaces.first())
        .map(|(_, ip)| *ip);

    let stun_fut = stun_probe_v4_parallel();
    let report_fut = async {
        if need_report {
            let mut w = node.endpoint.net_report();
            let _ = timeout(Duration::from_secs(3), w.initialized()).await;
        }
    };
    let stun_v6_fut = async {
        if want_v6_stun {
            match timeout(Duration::from_secs(4), stun_probe_v6_detailed(STUN_V6_SERVERS)).await {
                Ok((res, details)) => (Some(res), details),
                Err(_) => (Some(Err(anyhow!("IPv6 STUN 检测超时"))), Vec::new()),
            }
        } else {
            (None, Vec::new())
        }
    };
    let reflect_fut = async {
        if node.is_offline() {
            return None;
        }
        let rdv = node.rdv.as_ref()?;
        match timeout(Duration::from_secs(3), rdv.reflect()).await {
            Ok(Ok((addr, ms))) => Some(Ok((addr, ms))),
            Ok(Err(e)) => Some(Err(e.to_string())),
            Err(_) => Some(Err("牵线反射超时".to_string())),
        }
    };
    let pattern_fut = async {
        if node.is_offline() || node.is_relay_only() {
            return None;
        }
        timeout(Duration::from_secs(8), crate::natpredict::probe())
            .await
            .ok()
            .and_then(|r| r.ok())
    };
    let portmap_fut = async {
        if node.is_offline() || node.is_relay_only() {
            return PortmapReport {
                status: "skipped",
                detail: "离线或仅中继模式，已跳过端口映射检测".to_string(),
                ..Default::default()
            };
        }
        crate::portmap::probe_and_map(&node.endpoint, gw_v6, gw_scope, local_v6_for_pcp).await
    };

    let ((stun, v4_probes), _, (stun_v6, v6_probes), reflect_res, pattern, portmap) =
        tokio::join!(stun_fut, report_fut, stun_v6_fut, reflect_fut, pattern_fut, portmap_fut);

    let mut stun_probes = Vec::new();
    stun_probes.extend(v4_probes);
    stun_probes.extend(v6_probes);
    let mut reflect_v6_global = None;
    match reflect_res {
        Some(Ok((addr, ms))) => {
            if let SocketAddr::V6(v6_sock) = addr
                && v6::is_global(v6_sock.ip())
            {
                reflect_v6_global = Some(*v6_sock.ip());
            }
            stun_probes.push(StunProbeDetail {
                server: "p2pcli-server (双栈反射)".to_string(),
                family: if addr.is_ipv6() { "ipv6" } else { "ipv4" },
                mapped: Some(addr.to_string()),
                latency_ms: Some(ms),
                error: None,
            });
        }
        Some(Err(err)) => {
            stun_probes.push(StunProbeDetail {
                server: "p2pcli-server (双栈反射)".to_string(),
                family: "dual",
                mapped: None,
                latency_ms: None,
                error: Some(err),
            });
        }
        None => {}
    }

    let report = node.endpoint.net_report().get();
    // 网卡上没有公网 IPv6 时才看出口：有公网地址时中继看到的就是它
    let iroh_outbound = if ipv6_addrs.is_empty() {
        v6::nat66_outbound(&node.endpoint).map(|a| a.ip().to_string())
    } else {
        None
    };
    // 有出口但映射随目标变（对称）：也告诉用户，只是打不通
    let iroh_symmetric = ipv6_addrs.is_empty()
        && iroh_outbound.is_none()
        && report
            .as_ref()
            .is_some_and(|r| r.global_v6.is_some() && r.mapping_varies_by_dest_ipv6 == Some(true));

    let (ipv6_outbound, ipv6_symmetric, ipv6_nat_varies) = if !ipv6_addrs.is_empty() {
        (None, false, Some(false))
    } else if let Some(Ok(s)) = &stun_v6
        && matches!(s.mapped, SocketAddr::V6(v6) if v6::is_global(v6.ip()))
        && s.nat != NatKind::None
    {
        if s.nat == NatKind::Symmetric {
            v6::invalidate_nat66_cache(node.id());
            (None, true, Some(true))
        } else if s.nat == NatKind::Unknown && iroh_symmetric {
            (None, true, Some(true))
        } else {
            let varies = match s.nat {
                NatKind::Cone => Some(false),
                _ => report.as_ref().and_then(|r| r.mapping_varies_by_dest_ipv6),
            };
            (Some(s.mapped.ip().to_string()), false, varies)
        }
    } else if let Some(out) = iroh_outbound {
        (Some(out), iroh_symmetric, Some(iroh_symmetric))
    } else if !iroh_symmetric
        && let Some(reflected) = reflect_v6_global
    {
        (Some(reflected.to_string()), false, None)
    } else {
        (
            None,
            iroh_symmetric,
            report.as_ref().and_then(|r| r.mapping_varies_by_dest_ipv6),
        )
    };

    let (nat, nat_source, ipv4_public) = match &stun {
        Ok(s) => (s.nat, "stun", Some(s.mapped.ip().to_string())),
        Err(_) => {
            let r = report.as_ref();
            let nat = match r.and_then(|r| r.mapping_varies_by_dest_ipv4) {
                Some(true) => NatKind::Symmetric,
                Some(false) => NatKind::Cone,
                None => NatKind::Unknown,
            };
            let public = r.and_then(|r| r.global_v4).map(|a| a.ip().to_string());
            (nat, if nat == NatKind::Unknown { "none" } else { "relay" }, public)
        }
    };

    let home = node.endpoint.home_relay_status().get();
    let relay_status = home.first();
    let relay = relay_status.map(|s| s.url().to_string());
    let relay_connected = relay_status.is_some_and(|s| s.is_connected());
    let relay_latency_ms = report.as_ref().and_then(|r| {
        let url = relay_status.map(|s| s.url().clone())?;
        r.relay_latency
            .iter()
            .filter(|(_, u, _)| **u == url)
            .map(|(_, _, d)| d.as_millis() as u64)
            .min()
    });

    let mut notes = Vec::new();
    if !ipv6_addrs.is_empty() {
        notes.push(format!(
            "有公网 IPv6（{} 个地址），和同样有 IPv6 的设备可以直接连，不用打洞",
            ipv6_addrs.len()
        ));
    } else if let Some(out) = &ipv6_outbound {
        notes.push(format!(
            "电脑上是路由器发的内网 IPv6（fd 开头），路由器把它转换成公网 IPv6 出去（出口 {out}）：和有 IPv6 的设备一般能打洞直连"
        ));
    } else if ipv6_symmetric {
        notes.push("路由器把内网 IPv6 转换成公网出去，但每个目标的出口端口都不一样（对称转换），IPv6 打洞多半不通，只能看 IPv4".to_string());
    } else if !ipv6_lan.is_empty() {
        notes.push(
            "只有路由器发的内网 IPv6（fd 开头），出不了外网：同一个局域网里的设备照样直连，跨网络要靠 IPv4 打洞或中继。想要公网 IPv6，在路由器里打开 IPv6（选桥接或中继模式），或者插到直接连光猫的网口"
                .to_string(),
        );
    } else {
        notes.push("没有 IPv6，只能走 IPv4 打洞或中继".to_string());
    }
    let via = if nat_source == "relay" { "（经中继测得）" } else { "" };
    notes.push(match nat {
        NatKind::None => "本机直接是公网 IPv4，别人能直接连进来（系统防火墙放行的话）".to_string(),
        NatKind::Cone => format!("IPv4 是锥形 NAT{via}：外网端口固定，IPv4 打洞一般能成功"),
        NatKind::Symmetric => format!(
            "IPv4 是对称 NAT{via}：每个目标外网端口都不同；对方是锥形 NAT 时多半还能打通，对方也是对称 NAT 就只能走中继"
        ),
        NatKind::Unknown => "测不出 IPv4 的 NAT 类型".to_string(),
    });
    let birthday_punch_active = pattern.as_ref().is_some_and(|p| {
        p.allocation == crate::natpredict::PortAllocation::Random
            && std::env::var_os("P2PCLI_NO_PORT_PREDICT").is_none()
            && std::env::var_os("P2PCLI_NO_BIRTHDAY_PUNCH").is_none()
    });
    if let Some(p) = &pattern {
        use crate::natpredict::{Filtering, PortAllocation};
        match p.allocation {
            PortAllocation::Sequential { step } => notes.push(format!(
                "IPv4 外网端口是按顺序开的（每次 {step:+}）：P2PCLI 会猜接下来的端口帮打洞，对方是锥形 NAT 时一般能直连"
            )),
            PortAllocation::Random => notes.push(if birthday_punch_active {
                "IPv4 外网端口是随机开的：已启用受控频次（45s 冷却 / ≤24 候选端口）的生日悖论多端口并发打洞提升直连率；不通时自动回退中继".to_string()
            } else {
                "IPv4 外网端口是随机开的，猜不了：对方是锥形 NAT、并且不限来包端口时可能还能打通，否则走中继".to_string()
            }),
            PortAllocation::Same => {}
        }
        if let Some(f) = p.filtering {
            notes.push(
                match f {
                    Filtering::Open => "IPv4 的 NAT 对外面发来的包都放行（完全锥形），最容易打洞",
                    Filtering::Address => "IPv4 的 NAT 只放进发过包的那个 IP 发来的包（端口不限）",
                    Filtering::AddressPort => "IPv4 的 NAT 只放进发过包的那个 IP 和端口发来的包（最严的一种）",
                }
                .to_string(),
            );
        }
    }
    if let Err(e) = &stun {
        notes.push(format!("STUN 检测没成功：{e}"));
    }
    notes.push(match (&relay, relay_connected) {
        (Some(url), true) => match relay_latency_ms {
            Some(ms) => format!("中继已连上：{url}，延迟 {ms} 毫秒"),
            None => format!("中继已连上：{url}"),
        },
        (Some(url), false) => format!("中继没连上：{url}，打不通时会连不上"),
        (None, _) => "还没选定中继，打不通时会连不上".to_string(),
    });
    let server = node.rdv.as_ref().map(|r| r.status());
    match &server {
        Some(RdvStatus::Online) => notes.push("牵线服务器在线".to_string()),
        Some(RdvStatus::Connecting) => notes.push("正在连牵线服务器".to_string()),
        // 错误本身已经说了连不上牵线服务器，不再重复
        Some(RdvStatus::Offline { error }) => notes.push(error.clone()),
        None => notes.push("没配置牵线服务器，别人没法用设备码连你".to_string()),
    }

    let (rating, summary) = if !ipv6_addrs.is_empty() {
        ("好", "有公网 IPv6，对方也有 IPv6 时直接连；没有时看 IPv4".to_string())
    } else if ipv6_outbound.is_some() {
        ("好", "有 IPv6 出口（路由器做了地址转换），对方也有 IPv6 时一般能打洞直连；没有时看 IPv4".to_string())
    } else {
        match nat {
            NatKind::None | NatKind::Cone => ("一般", "没有 IPv6，但 IPv4 打洞一般能成功".to_string()),
            NatKind::Symmetric => (
                "差",
                "没有 IPv6，IPv4 是对称 NAT：对方网络好时还能直连，否则走中继，延迟会高一些".to_string(),
            ),
            NatKind::Unknown => ("未知", "测不出能不能直连，连接时会自动尝试，不通就走中继".to_string()),
        }
    };
    let os_ipv6 = baseline_os_ipv6(&interfaces_diag);
    let bind_physical_nic = node.bind_physical_nic_enabled();
    let bound_physical_ip = node.bound_physical_nic().map(|b| {
        let mut parts = Vec::new();
        if let Some(v4) = b.ipv4 {
            parts.push(v4.to_string());
        }
        if let Some(v6) = b.ipv6 {
            parts.push(v6.to_string());
        }
        format!("{} ({})", b.iface_name, parts.join(" / "))
    });
    let trust_overlay_nics = node.trust_overlay_nics_enabled();

    if let Some(c) = &tun_conflict {
        notes.push(c.reason.clone());
    }
    if portmap.status == "mapped" {
        notes.push(portmap.detail.clone());
    }

    let checkup = evaluate_checkup(&CheckupInput {
        ipv6_addrs: &ipv6_addrs,
        ipv6_outbound: ipv6_outbound.as_deref(),
        ipv6_lan: &ipv6_lan,
        ipv6_symmetric,
        nat,
        os_ipv6: &os_ipv6,
        router: &router,
        tun_conflict: tun_conflict.as_ref(),
        portmap: &portmap,
        relay_connected,
        relay_latency_ms,
        bind_physical_nic,
    });

    Diagnosis {
        rating,
        summary,
        ipv6_addrs,
        ipv6_outbound,
        ipv6_lan,
        ipv4_public,
        nat,
        nat_source,
        stun_error: stun.err(),
        port_allocation: pattern.as_ref().map(|p| p.allocation),
        port_samples: pattern.as_ref().map(|p| p.ports.clone()).unwrap_or_default(),
        filtering: pattern.as_ref().and_then(|p| p.filtering),
        relay,
        relay_connected,
        relay_latency_ms,
        server,
        notes,
        checkup,
        os_ipv6,
        router,
        tun_conflict,
        interfaces: interfaces_diag,
        portmap,
        stun_probes,
        ipv6_nat_varies,
        birthday_punch_active,
        bind_physical_nic,
        bound_physical_ip,
        trust_overlay_nics,
        route_summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用真实抓到的小米回包结构造一个，验证解析
    #[test]
    fn parses_xor_and_other_address() {
        let (_, tid) = build_request();
        let mut body = Vec::new();
        // XOR-MAPPED-ADDRESS 112.49.245.73:18762
        let port = 18762u16 ^ (MAGIC_COOKIE >> 16) as u16;
        let ip = [112u8, 49, 245, 73];
        let key = MAGIC_COOKIE.to_be_bytes();
        let xip: Vec<u8> = ip.iter().zip(key).map(|(a, k)| a ^ k).collect();
        body.extend_from_slice(&ATTR_XOR_MAPPED.to_be_bytes());
        body.extend_from_slice(&8u16.to_be_bytes());
        body.extend_from_slice(&[0, 1]);
        body.extend_from_slice(&port.to_be_bytes());
        body.extend_from_slice(&xip);
        // OTHER-ADDRESS 111.206.174.3:3479
        body.extend_from_slice(&ATTR_OTHER.to_be_bytes());
        body.extend_from_slice(&8u16.to_be_bytes());
        body.extend_from_slice(&[0, 1]);
        body.extend_from_slice(&3479u16.to_be_bytes());
        body.extend_from_slice(&[111, 206, 174, 3]);
        let mut msg = Vec::new();
        msg.extend_from_slice(&0x0101u16.to_be_bytes());
        msg.extend_from_slice(&(body.len() as u16).to_be_bytes());
        msg.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        msg.extend_from_slice(&tid);
        msg.extend_from_slice(&body);
        let r = parse_response(&msg, &tid).unwrap();
        assert_eq!(r.mapped, "112.49.245.73:18762".parse().unwrap());
        assert_eq!(r.other, Some("111.206.174.3:3479".parse().unwrap()));
        // 斗鱼这种回内网“另一个地址”的不要
        let mut private = msg.clone();
        let n = private.len();
        private[n - 4..].copy_from_slice(&[10, 245, 181, 3]);
        assert_eq!(parse_response(&private, &tid).unwrap().other, None);
        // 别的请求的回包不认
        let (_, other_tid) = build_request();
        assert!(parse_response(&msg, &other_tid).is_err());
    }

    fn build_stun_v6_response(tid: &[u8; 12], mapped: SocketAddr, other: Option<SocketAddr>) -> Vec<u8> {
        let mut body = Vec::new();
        let SocketAddr::V6(m6) = mapped else { unreachable!() };
        let port = m6.port() ^ (MAGIC_COOKIE >> 16) as u16;
        let mut key = MAGIC_COOKIE.to_be_bytes().to_vec();
        key.extend_from_slice(tid);
        let xip: Vec<u8> = m6.ip().octets().iter().zip(&key).map(|(a, k)| a ^ k).collect();
        body.extend_from_slice(&ATTR_XOR_MAPPED.to_be_bytes());
        body.extend_from_slice(&20u16.to_be_bytes());
        body.extend_from_slice(&[0, 2]);
        body.extend_from_slice(&port.to_be_bytes());
        body.extend_from_slice(&xip);
        if let Some(SocketAddr::V6(o6)) = other {
            body.extend_from_slice(&ATTR_OTHER.to_be_bytes());
            body.extend_from_slice(&20u16.to_be_bytes());
            body.extend_from_slice(&[0, 2]);
            body.extend_from_slice(&o6.port().to_be_bytes());
            body.extend_from_slice(&o6.ip().octets());
        }
        let mut msg = Vec::new();
        msg.extend_from_slice(&0x0101u16.to_be_bytes());
        msg.extend_from_slice(&(body.len() as u16).to_be_bytes());
        msg.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        msg.extend_from_slice(tid);
        msg.extend_from_slice(&body);
        msg
    }

    fn build_stun_v4_response(tid: &[u8; 12], mapped: SocketAddr) -> Vec<u8> {
        let SocketAddr::V4(m4) = mapped else { unreachable!() };
        let port = m4.port() ^ (MAGIC_COOKIE >> 16) as u16;
        let xip: Vec<u8> = m4.ip().octets().iter().zip(MAGIC_COOKIE.to_be_bytes()).map(|(a, k)| a ^ k).collect();
        let mut msg = Vec::new();
        msg.extend_from_slice(&0x0101u16.to_be_bytes());
        msg.extend_from_slice(&12u16.to_be_bytes());
        msg.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        msg.extend_from_slice(tid);
        msg.extend_from_slice(&ATTR_XOR_MAPPED.to_be_bytes());
        msg.extend_from_slice(&8u16.to_be_bytes());
        msg.extend_from_slice(&[0, 1]);
        msg.extend_from_slice(&port.to_be_bytes());
        msg.extend_from_slice(&xip);
        msg
    }

    /// 排在最前的服务器不回时，不用等它超时，直接用后面回来的两个
    #[tokio::test]
    async fn probe_v4_targets_skips_dead_server_without_waiting() {
        let dead = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let s1 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let s2 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let (d, a1, a2) = (dead.local_addr().unwrap(), s1.local_addr().unwrap(), s2.local_addr().unwrap());
        let mapped: SocketAddr = "203.0.113.7:40000".parse().unwrap();
        let spawn_mock = |sock: UdpSocket| {
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                loop {
                    let Ok((n, peer)) = sock.recv_from(&mut buf).await else { break };
                    if n >= 20 {
                        let tid: [u8; 12] = buf[8..20].try_into().unwrap();
                        let _ = sock.send_to(&build_stun_v4_response(&tid, mapped), peer).await;
                    }
                }
            })
        };
        let (t1, t2) = (spawn_mock(s1), spawn_mock(s2));
        let targets = vec![("dead".to_string(), d), ("a".to_string(), a1), ("b".to_string(), a2)];
        let t0 = Instant::now();
        let (res, details) = probe_targets_detailed(&targets, "ipv4").await;
        let res = res.unwrap();
        assert!(t0.elapsed() < Duration::from_millis(800), "等了坏的服务器：{:?}", t0.elapsed());
        assert_eq!(res.mapped, mapped);
        assert_eq!(res.nat, NatKind::Cone);
        let dead_detail = details.iter().find(|p| p.server == "dead").unwrap();
        assert_eq!(dead_detail.family, "ipv4");
        assert!(dead_detail.mapped.is_none());
        assert!(details.iter().filter(|p| p.mapped.is_some()).count() == 2);
        drop(dead);
        t1.abort();
        t2.abort();
    }

    /// 列表里不能再有实测不回的服务器，也要国内外都有
    #[test]
    fn v4_stun_servers_mix_domestic_and_overseas() {
        assert!(STUN_V4_SERVERS.len() <= 8);
        assert!(!STUN_V4_SERVERS.iter().any(|s| s.contains("qq.com")));
        assert!(STUN_V4_SERVERS.iter().take(4).all(|s| s.ends_with(".cn:18000") || s.contains("miwifi") || s.contains("bilibili") || s.contains("hitv")));
        assert!(STUN_V4_SERVERS.iter().any(|s| s.contains("google.com")));
        assert!(STUN_V4_SERVERS.iter().any(|s| s.contains("cloudflare.com")));
    }

    #[test]
    fn parses_ipv6_xor_and_other_address() {
        let (_, tid) = build_request();
        let mapped: SocketAddr = "[240e:3b4:1::5]:45678".parse().unwrap();
        let other: SocketAddr = "[2001:db8::2]:3479".parse().unwrap();
        let msg = build_stun_v6_response(&tid, mapped, Some(other));
        let r = parse_response(&msg, &tid).unwrap();
        assert_eq!(r.mapped, mapped);
        assert_eq!(r.other, Some(other));
    }

    #[tokio::test]
    async fn probe_v6_targets_detects_cone_and_symmetric() {
        let Ok(s1) = UdpSocket::bind("[::1]:0").await else {
            eprintln!("本机不支持绑定 IPv6 回环，跳过");
            return;
        };
        let Ok(s2) = UdpSocket::bind("[::1]:0").await else {
            eprintln!("本机不支持绑定 IPv6 回环，跳过");
            return;
        };
        let a1 = s1.local_addr().unwrap();
        let a2 = s2.local_addr().unwrap();

        let spawn_mock = |sock: UdpSocket, mapped: SocketAddr, other: Option<SocketAddr>| {
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                for _ in 0..4 {
                    let Ok(Ok((n, peer))) = timeout(Duration::from_secs(2), sock.recv_from(&mut buf)).await else {
                        break;
                    };
                    if n >= 20 {
                        let tid: [u8; 12] = buf[8..20].try_into().unwrap();
                        let resp = build_stun_v6_response(&tid, mapped, other);
                        let _ = sock.send_to(&resp, peer).await;
                    }
                }
            })
        };

        // 1. 两个服务器返回相同的映射地址 -> 锥形 NAT66
        let cone_addr: SocketAddr = "[240e:1::9]:40000".parse().unwrap();
        let t1 = spawn_mock(s1, cone_addr, None);
        let t2 = spawn_mock(s2, cone_addr, None);
        let r_cone = probe_v6_targets(&[a1, a2]).await.unwrap();
        assert_eq!(r_cone.mapped, cone_addr);
        assert_eq!(r_cone.nat, NatKind::Cone);
        t1.abort();
        t2.abort();

        // 2. 两个服务器返回不同端口 -> 对称 NAT66
        let s1_b = UdpSocket::bind("[::1]:0").await.unwrap();
        let s2_b = UdpSocket::bind("[::1]:0").await.unwrap();
        let b1 = s1_b.local_addr().unwrap();
        let b2 = s2_b.local_addr().unwrap();
        let t1 = spawn_mock(s1_b, "[240e:1::9]:40001".parse().unwrap(), None);
        let t2 = spawn_mock(s2_b, "[240e:1::9]:40002".parse().unwrap(), None);
        let r_sym = probe_v6_targets(&[b1, b2]).await.unwrap();
        assert_eq!(r_sym.nat, NatKind::Symmetric);
        t1.abort();
        t2.abort();

        // 3. 只连一个服务器但回包带 OTHER-ADDRESS -> 继续探测第二个地址判定锥形 NAT66
        let s1_c = UdpSocket::bind("[::1]:0").await.unwrap();
        let s2_c = UdpSocket::bind("[::1]:0").await.unwrap();
        let c1 = s1_c.local_addr().unwrap();
        let c2 = s2_c.local_addr().unwrap();
        let t1 = spawn_mock(s1_c, cone_addr, Some(c2));
        let t2 = spawn_mock(s2_c, cone_addr, None);
        let r_other = probe_v6_targets(&[c1]).await.unwrap();
        assert_eq!(r_other.nat, NatKind::Cone);
        assert_eq!(r_other.mapped_second, Some(cone_addr));
        t1.abort();
        t2.abort();
    }

    #[test]
    fn domestic_v6_stun_servers_prioritized_before_overseas() {
        assert!(STUN_V6_SERVERS[0].contains("miwifi.com"));
        assert!(STUN_V6_SERVERS.iter().take(4).any(|s| s.contains("qq.com")));
        assert!(STUN_V6_SERVERS.iter().any(|s| s.contains("cloudflare.com")));
    }

    #[test]
    fn evaluate_checkup_covers_all_verdict_layers() {
        let ok_os = OsIpv6Status {
            os: "macos",
            state: "ok",
            can_auto_fix: false,
            issues: vec![],
            detail: "ok".into(),
        };
        let xiaomi_router = RouterInfo {
            gateway_ipv4: Some("192.168.31.1".into()),
            gateway_ipv6: None,
            gateway_mac: Some("8C:BE:BE:11:22:33".into()),
            admin_url: Some("http://192.168.31.1".into()),
            brand_id: "xiaomi".into(),
            brand_name: "小米 / 红米路由器".into(),
            detection_source: "mac_oui",
            is_virtual_gateway: false,
        };
        let portmap = PortmapReport {
            status: "unavailable",
            detail: "无".into(),
            ..Default::default()
        };

        // 1. 有公网 IPv6 -> 绿灯 ipv6_ready
        let ready = evaluate_checkup(&CheckupInput {
            ipv6_addrs: &["240e:3b4:1::5".into()],
            ipv6_outbound: None,
            ipv6_lan: &[],
            ipv6_symmetric: false,
            nat: NatKind::Cone,
            os_ipv6: &ok_os,
            router: &xiaomi_router,
            tun_conflict: None,
            portmap: &portmap,
            relay_connected: true,
            relay_latency_ms: Some(28),
            bind_physical_nic: false,
        });
        assert_eq!(ready.health, "green");
        assert_eq!(ready.verdict_code, "ipv6_ready");
        assert_eq!(ready.layers.len(), 5);

        // 2. 系统禁用 IPv6 -> 红灯 fix_os_ipv6
        let disabled_os = OsIpv6Status {
            os: "windows",
            state: "disabled",
            can_auto_fix: true,
            issues: vec!["DisabledComponents=0xff".into()],
            detail: "disabled".into(),
        };
        let os_off = evaluate_checkup(&CheckupInput {
            ipv6_addrs: &[],
            ipv6_outbound: None,
            ipv6_lan: &[],
            ipv6_symmetric: false,
            nat: NatKind::Cone,
            os_ipv6: &disabled_os,
            router: &xiaomi_router,
            tun_conflict: None,
            portmap: &portmap,
            relay_connected: true,
            relay_latency_ms: Some(30),
            bind_physical_nic: false,
        });
        assert_eq!(os_off.health, "red");
        assert_eq!(os_off.verdict_code, "os_ipv6_disabled");
        assert_eq!(os_off.primary_action, "fix_os_ipv6");

        // 3. Clash Fake-IP TUN 吞噬 IPv6 -> 红灯 bypass_tun
        let clash_conflict = TunConflict {
            kind: TunConflictKind::FakeIpSwallowingIpv6,
            suspected_software: "Clash / Mihomo".into(),
            tun_interfaces: vec!["Meta (utun4)".into()],
            has_fake_ip: true,
            default_route_is_tun: true,
            recommended_bind_iface: Some("Wi-Fi".into()),
            recommended_bind_ipv4: Some("192.168.31.10".into()),
            recommended_bind_ipv6: None,
            clash_bypass_rules: "rules: []".into(),
            reason: "Fake-IP active".into(),
        };
        let tun_blocked = evaluate_checkup(&CheckupInput {
            ipv6_addrs: &[],
            ipv6_outbound: None,
            ipv6_lan: &[],
            ipv6_symmetric: false,
            nat: NatKind::Symmetric,
            os_ipv6: &ok_os,
            router: &xiaomi_router,
            tun_conflict: Some(&clash_conflict),
            portmap: &portmap,
            relay_connected: true,
            relay_latency_ms: Some(25),
            bind_physical_nic: false,
        });
        assert_eq!(tun_blocked.health, "red");
        assert_eq!(tun_blocked.verdict_code, "tun_proxy_conflict");
        assert_eq!(tun_blocked.primary_action, "bypass_tun");

        // 4. 小米路由器未开 IPv6 -> 黄灯 open_router
        let router_off = evaluate_checkup(&CheckupInput {
            ipv6_addrs: &[],
            ipv6_outbound: None,
            ipv6_lan: &["fd00::10（Wi-Fi）".into()],
            ipv6_symmetric: false,
            nat: NatKind::Cone,
            os_ipv6: &ok_os,
            router: &xiaomi_router,
            tun_conflict: None,
            portmap: &portmap,
            relay_connected: true,
            relay_latency_ms: Some(20),
            bind_physical_nic: false,
        });
        assert_eq!(router_off.health, "yellow");
        assert_eq!(router_off.verdict_code, "router_ipv6_off");
        assert_eq!(router_off.primary_action, "open_router");
        assert!(router_off.headline.contains("小米"));

        // 5. 酒店/公司/校园严格纯 IPv4 对称 NAT -> 红灯 use_relay
        let hotel_gw = RouterInfo {
            gateway_ipv4: Some("10.16.0.1".into()),
            brand_id: "generic".into(),
            brand_name: "通用路由器".into(),
            ..Default::default()
        };
        let strict = evaluate_checkup(&CheckupInput {
            ipv6_addrs: &[],
            ipv6_outbound: None,
            ipv6_lan: &[],
            ipv6_symmetric: false,
            nat: NatKind::Symmetric,
            os_ipv6: &ok_os,
            router: &hotel_gw,
            tun_conflict: None,
            portmap: &portmap,
            relay_connected: true,
            relay_latency_ms: Some(18),
            bind_physical_nic: false,
        });
        assert_eq!(strict.health, "red");
        assert_eq!(strict.verdict_code, "strict_ipv4_only");
        assert_eq!(strict.primary_action, "use_relay");
    }
}
