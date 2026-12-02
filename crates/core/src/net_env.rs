//! 本机网络环境探测：代理 TUN 冲突识别、覆盖组网虚拟网卡分类、物理网卡直绑选择与网卡快照。

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use netdev::interface::types::InterfaceType;
use netdev::net::db::oui;
use serde::Serialize;

use crate::rendezvous::{RdvServer, parse_rdv_server};
use crate::v6;

/// 常见覆盖组网（Overlay VPN）类型：它们承载点对点内网直连，不应被当作代理 TUN 冲突丢弃
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayKind {
    Tailscale,
    EasyTier,
    WireGuard,
    ZeroTier,
}

impl OverlayKind {
    pub fn label(self) -> &'static str {
        match self {
            OverlayKind::Tailscale => "Tailscale",
            OverlayKind::EasyTier => "EasyTier",
            OverlayKind::WireGuard => "WireGuard",
            OverlayKind::ZeroTier => "ZeroTier",
        }
    }
}

/// 代理软件 TUN 冲突类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TunConflictKind {
    /// 代理 TUN / Fake-IP 吞噬了 IPv6 流量或解析，导致本机测不到可用 IPv6
    FakeIpSwallowingIpv6,
    /// 系统默认路由落在了代理 TUN 网卡上，直连打洞流量可能被迫绕行代理
    DefaultRouteHijacked,
    /// 检测到活跃代理 TUN，但当前默认路由仍在物理网卡上
    TunActiveCoexisting,
}

/// 代理 TUN 冲突诊断详情与破局建议
#[derive(Debug, Clone, Serialize)]
pub struct TunConflict {
    pub kind: TunConflictKind,
    pub suspected_software: String,
    pub tun_interfaces: Vec<String>,
    pub has_fake_ip: bool,
    pub default_route_is_tun: bool,
    pub recommended_bind_iface: Option<String>,
    pub recommended_bind_ipv4: Option<String>,
    pub recommended_bind_ipv6: Option<String>,
    pub clash_bypass_rules: String,
    pub reason: String,
}

/// 自动选择的物理网卡绑定目标（用于绕过代理 TUN 直连打洞）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PhysicalNicBinding {
    pub iface_name: String,
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: Option<Ipv6Addr>,
}

/// 供「专业详情抽屉」展示的单张网卡完整快照
#[derive(Debug, Clone, Serialize)]
pub struct InterfaceDiag {
    pub name: String,
    pub system_name: String,
    pub kind: String,
    pub is_default: bool,
    pub is_up: bool,
    pub is_tun: bool,
    pub overlay_kind: Option<OverlayKind>,
    pub mac: Option<String>,
    pub ipv4: Vec<String>,
    pub ipv6_global: Vec<String>,
    pub ipv6_ula: Vec<String>,
    pub ipv6_link_local: Vec<String>,
    pub ipv6_temp_count: usize,
    pub ipv6_deprecated_count: usize,
    pub dns_servers: Vec<String>,
    pub gateway_v4: Option<String>,
    pub gateway_v6: Option<String>,
}

pub fn is_tailscale_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (o[1] & 0xC0) == 64
}

pub fn is_tailscale_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
}

pub fn is_fake_ip_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    // RFC 2544 198.18.0.0/15，Clash / Mihomo / Surge Fake-IP 常用地址段
    o[0] == 198 && (o[1] == 18 || o[1] == 19)
}

fn iface_text_lower(iface: &netdev::Interface) -> String {
    let mut parts = vec![iface.name.to_ascii_lowercase()];
    if let Some(f) = &iface.friendly_name {
        parts.push(f.to_ascii_lowercase());
    }
    if let Some(d) = &iface.description {
        parts.push(d.to_ascii_lowercase());
    }
    parts.join(" ")
}

fn looks_like_proxy_tun_text(text: &str) -> bool {
    [
        "clash",
        "mihomo",
        "meta",
        "flclash",
        "surge",
        "sing-box",
        "singbox",
        "nekoray",
        "nekobox",
        "v2ray",
        "xray",
        "shadowrocket",
        "quantumult",
        "loon",
        "stash",
        "hiddify",
    ]
    .iter()
    .any(|kw| text.contains(kw))
}

fn iface_has_fake_ip(iface: &netdev::Interface) -> bool {
    iface.ipv4.iter().any(|n| is_fake_ip_v4(n.addr()))
        || iface
            .dns_servers
            .iter()
            .any(|ip| matches!(ip, IpAddr::V4(v4) if is_fake_ip_v4(*v4)))
}

/// 识别是否为已知的覆盖组网虚拟网卡（Tailscale / EasyTier / WireGuard / ZeroTier）。
/// 会先排除 Clash / Mihomo / Surge 等代理 TUN，避免把代理虚拟网卡误认为组网网卡。
pub fn classify_overlay_interface(iface: &netdev::Interface) -> Option<OverlayKind> {
    if !iface.is_up() || iface.is_loopback() {
        return None;
    }
    let text = iface_text_lower(iface);
    if looks_like_proxy_tun_text(&text) || iface_has_fake_ip(iface) {
        return None;
    }
    if text.contains("tailscale")
        || iface.ipv6.iter().any(|n| is_tailscale_v6(n.addr()))
    {
        return Some(OverlayKind::Tailscale);
    }
    if text.contains("easytier") || text.contains("tun-et") || iface.name.eq_ignore_ascii_case("et0") {
        return Some(OverlayKind::EasyTier);
    }
    if text.contains("zerotier") || iface.name.to_ascii_lowercase().starts_with("zt") {
        return Some(OverlayKind::ZeroTier);
    }
    if text.contains("wireguard")
        || text.contains("amnezia")
        || iface.name.to_ascii_lowercase().starts_with("wg")
    {
        return Some(OverlayKind::WireGuard);
    }
    if iface.is_tun() && iface.ipv4.iter().any(|n| is_tailscale_v4(n.addr())) {
        return Some(OverlayKind::Tailscale);
    }
    None
}

fn is_proxy_tun_interface(iface: &netdev::Interface) -> bool {
    if !iface.is_up() || iface.is_loopback() {
        return false;
    }
    if classify_overlay_interface(iface).is_some() {
        return false;
    }
    let text = iface_text_lower(iface);
    if looks_like_proxy_tun_text(&text) || iface_has_fake_ip(iface) {
        return true;
    }
    // macOS utun / Windows Wintun / Linux tun*（排除系统内建 utun 仅含 fe80 无路由 IP 的情况）
    if iface.is_tun() || iface.if_type == InterfaceType::Tunnel {
        let has_routable_ip = !iface.ipv4.is_empty()
            || iface.ipv6.iter().any(|n| v6::is_global(&n.addr()) || v6::is_ula(&n.addr()));
        return has_routable_ip || iface.default;
    }
    false
}

fn detect_proxy_software(tun_ifaces: &[&netdev::Interface], has_fake_ip: bool) -> String {
    let mut joined = String::new();
    for iface in tun_ifaces {
        joined.push(' ');
        joined.push_str(&iface_text_lower(iface));
    }
    if joined.contains("surge") {
        "Surge".to_string()
    } else if joined.contains("mihomo") || joined.contains("clash") || joined.contains("flclash") || joined.contains("meta") {
        "Clash / Mihomo".to_string()
    } else if joined.contains("sing-box") || joined.contains("singbox") || joined.contains("nekoray") {
        "Sing-box / NekoRay".to_string()
    } else if joined.contains("v2ray") || joined.contains("xray") || joined.contains("hiddify") {
        "v2ray / Xray / Hiddify".to_string()
    } else if has_fake_ip {
        "Clash / Mihomo 或同类 Fake-IP 代理 TUN".to_string()
    } else {
        "代理软件 TUN 虚拟网卡".to_string()
    }
}

/// 从当前配置的牵线服务器与中继地址中提取域名（用于生成避让规则）
pub fn extract_domains(server: Option<&str>, relays: &[String]) -> (Vec<String>, Vec<String>) {
    let mut rdv_domains = BTreeSet::new();
    if let Some(s) = server.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(parsed) = parse_rdv_server(s) {
            match parsed {
                RdvServer::Ws(url_str) => {
                    if let Ok(u) = url::Url::parse(&url_str)
                        && let Some(host) = u.host_str()
                    {
                        rdv_domains.insert(host.to_string());
                    }
                }
                RdvServer::Quic { addrs, .. } => {
                    for a in addrs {
                        if let Some((host, _)) = a.rsplit_once(':') {
                            let clean = host.trim_matches(['[', ']']);
                            if !clean.is_empty() && clean.parse::<IpAddr>().is_err() {
                                rdv_domains.insert(clean.to_string());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut relay_domains = BTreeSet::new();
    for r in relays {
        let trimmed = r.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(u) = url::Url::parse(trimmed)
            && let Some(host) = u.host_str()
            && host.parse::<IpAddr>().is_err()
        {
            relay_domains.insert(host.to_string());
        }
    }

    (
        rdv_domains.into_iter().collect(),
        relay_domains.into_iter().collect(),
    )
}

/// 生成可直接贴入 Clash / Mihomo（以及附带 Surge 参考）的避让规则
pub fn build_clash_bypass_rules(server_domains: &[String], relay_domains: &[String]) -> String {
    let mut domains: BTreeSet<String> = BTreeSet::new();
    for d in server_domains.iter().chain(relay_domains.iter()) {
        let clean = d.trim();
        if !clean.is_empty() && clean.parse::<IpAddr>().is_err() {
            domains.insert(clean.to_string());
        }
    }
    if domains.is_empty() {
        domains.insert("p2pcli.aiqji.cn".to_string());
        domains.insert("p2pcli.yscopy.cn".to_string());
    }

    let mut out = String::new();
    out.push_str("# 1) Clash / Mihomo fake-ip-filter（放进 dns.fake-ip-filter 下）\n");
    out.push_str("dns:\n");
    out.push_str("  fake-ip-filter:\n");
    for d in &domains {
        out.push_str(&format!("    - '+.{d}'\n"));
    }
    out.push_str("    - '+.iroh.network'\n");
    out.push_str("    - 'stun.*'\n\n");

    out.push_str("# 2) Clash / Mihomo 分流直连规则（放在 rules 最顶部）\n");
    out.push_str("rules:\n");
    out.push_str("  - PROCESS-NAME,p2pcli,DIRECT\n");
    out.push_str("  - PROCESS-NAME,p2pcli.exe,DIRECT\n");
    out.push_str("  - PROCESS-NAME,P2PCLI,DIRECT\n");
    for d in &domains {
        out.push_str(&format!("  - DOMAIN-SUFFIX,{d},DIRECT\n"));
    }
    out.push_str("  - DOMAIN-SUFFIX,iroh.network,DIRECT\n");
    out.push_str("  - DST-PORT,3478,DIRECT\n\n");

    out.push_str("# 若使用 Surge，可在 [Rule] 顶部加入：\n");
    out.push_str("# PROCESS-NAME,P2PCLI,DIRECT\n");
    for d in &domains {
        out.push_str(&format!("# DOMAIN-SUFFIX,{d},DIRECT\n"));
    }
    out
}

fn is_usable_physical_v4(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && !is_fake_ip_v4(ip)
}

fn is_vm_virtual_interface(iface: &netdev::Interface) -> bool {
    if iface
        .mac_addr
        .is_some_and(|m| oui::is_virtual_mac(&m) || oui::is_known_loopback_mac(&m))
    {
        return true;
    }
    let text = iface_text_lower(iface);
    [
        "vmware",
        "vmnet",
        "vbox",
        "virtualbox",
        "hyper-v",
        "vethernet",
        "docker",
        "veth",
        "br-",
        "wsl",
        "bridge",
    ]
    .iter()
    .any(|kw| text.contains(kw))
}

/// 挑选最适合用于「直连流量绑定物理网卡绕过代理」的物理网卡与 IP
pub fn select_physical_nic(
    ifaces: &[netdev::Interface],
    default_iface: Option<&netdev::Interface>,
) -> Option<PhysicalNicBinding> {
    let default_idx = default_iface.map(|i| i.index);
    let mut best: Option<(i32, PhysicalNicBinding)> = None;

    for iface in ifaces {
        if !iface.is_up()
            || iface.is_loopback()
            || iface.is_tun()
            || iface.if_type == InterfaceType::Tunnel
            || classify_overlay_interface(iface).is_some()
            || is_proxy_tun_interface(iface)
            || is_vm_virtual_interface(iface)
        {
            continue;
        }

        let ipv4 = iface
            .ipv4
            .iter()
            .map(|n| n.addr())
            .find(|&ip| is_usable_physical_v4(ip));

        // 优先非临时的全球单播 IPv6，其次临时全球单播，最后 ULA
        let mut stable_v6 = None;
        let mut temp_v6 = None;
        let mut ula_v6 = None;
        for (idx, net) in iface.ipv6.iter().enumerate() {
            let flags = iface.ipv6_addr_flags.get(idx).copied().unwrap_or_default();
            if flags.tentative || flags.duplicated || flags.deprecated {
                continue;
            }
            let ip = net.addr();
            if v6::is_global(&ip) {
                if flags.temporary {
                    temp_v6.get_or_insert(ip);
                } else {
                    stable_v6.get_or_insert(ip);
                }
            } else if v6::is_ula(&ip) {
                ula_v6.get_or_insert(ip);
            }
        }
        let ipv6 = stable_v6.or(temp_v6).or(ula_v6);

        if ipv4.is_none() && ipv6.is_none() {
            continue;
        }

        let mut score = 0;
        if default_idx == Some(iface.index) {
            score += 100;
        }
        if iface.gateway.is_some() {
            score += 50;
        }
        if matches!(
            iface.if_type,
            InterfaceType::Ethernet | InterfaceType::GigabitEthernet | InterfaceType::Wireless80211
        ) {
            score += 20;
        }
        if stable_v6.is_some() || temp_v6.is_some() {
            score += 15;
        }
        if ipv4.is_some() {
            score += 5;
        }

        let name = iface
            .friendly_name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| iface.name.clone());
        let cand = PhysicalNicBinding {
            iface_name: name,
            ipv4,
            ipv6,
        };
        if best.as_ref().is_none_or(|(best_score, _)| score > *best_score) {
            best = Some((score, cand));
        }
    }

    best.map(|(_, b)| b)
}

/// 检测代理 TUN（Clash / Mihomo / Surge 等）是否与系统默认路由或 IPv6 存在冲突
pub fn detect_tun_conflict(
    ifaces: &[netdev::Interface],
    default_iface: Option<&netdev::Interface>,
    has_global_v6: bool,
    server_domains: &[String],
    relay_domains: &[String],
) -> Option<TunConflict> {
    let tun_ifaces: Vec<&netdev::Interface> = ifaces
        .iter()
        .filter(|i| is_proxy_tun_interface(i))
        .collect();
    if tun_ifaces.is_empty() {
        return None;
    }

    let has_fake_ip = tun_ifaces.iter().any(|i| iface_has_fake_ip(i))
        || ifaces.iter().any(|i| i.is_up() && iface_has_fake_ip(i));
    let default_route_is_tun = default_iface.is_some_and(is_proxy_tun_interface);
    let suspected_software = detect_proxy_software(&tun_ifaces, has_fake_ip);
    let tun_interfaces = tun_ifaces
        .iter()
        .map(|i| {
            i.friendly_name
                .as_ref()
                .filter(|s| !s.is_empty() && *s != &i.name)
                .map(|f| format!("{f}（{}）", i.name))
                .unwrap_or_else(|| i.name.clone())
        })
        .collect();

    let kind = if !has_global_v6 && (has_fake_ip || default_route_is_tun) {
        TunConflictKind::FakeIpSwallowingIpv6
    } else if default_route_is_tun {
        TunConflictKind::DefaultRouteHijacked
    } else {
        TunConflictKind::TunActiveCoexisting
    };

    let reason = match kind {
        TunConflictKind::FakeIpSwallowingIpv6 => format!(
            "检测到 {suspected_software} 正在接管系统路由或 Fake-IP（198.18.0.0/15），P2PCLI 的直连探测或 IPv6 流量可能被代理吞噬，导致误判无 IPv6 或打洞绕远。"
        ),
        TunConflictKind::DefaultRouteHijacked => format!(
            "当前系统默认路由位于代理虚拟网卡（{suspected_software}），即使本机有 IPv6，UDP 打洞包也可能优先进入代理 TUN 造成直连失败或高延迟。"
        ),
        TunConflictKind::TunActiveCoexisting => format!(
            "检测到 {suspected_software} 的 TUN 虚拟网卡处于开启状态，若发现无法直连或延迟异常，建议开启直连网卡直绑或添加避让规则。"
        ),
    };

    let phys = select_physical_nic(ifaces, default_iface);
    let clash_bypass_rules = build_clash_bypass_rules(server_domains, relay_domains);

    Some(TunConflict {
        kind,
        suspected_software,
        tun_interfaces,
        has_fake_ip,
        default_route_is_tun,
        recommended_bind_iface: phys.as_ref().map(|p| p.iface_name.clone()),
        recommended_bind_ipv4: phys.as_ref().and_then(|p| p.ipv4.map(|ip| ip.to_string())),
        recommended_bind_ipv6: phys.as_ref().and_then(|p| p.ipv6.map(|ip| ip.to_string())),
        clash_bypass_rules,
        reason,
    })
}

fn iface_kind_label(iface: &netdev::Interface, overlay: Option<OverlayKind>) -> String {
    if let Some(o) = overlay {
        return format!("组网虚拟网卡（{}）", o.label());
    }
    if is_proxy_tun_interface(iface) {
        return "代理 TUN 虚拟网卡".to_string();
    }
    if iface.is_loopback() {
        return "回环接口".to_string();
    }
    if is_vm_virtual_interface(iface) {
        return "虚拟机/容器网卡".to_string();
    }
    match iface.if_type {
        InterfaceType::Wireless80211 => "Wi-Fi 无线网卡".to_string(),
        InterfaceType::Ethernet | InterfaceType::GigabitEthernet => "有线以太网卡".to_string(),
        InterfaceType::Tunnel => "隧道网卡".to_string(),
        InterfaceType::Bridge => "网桥接口".to_string(),
        _ => "网络接口".to_string(),
    }
}

/// 构建每张活跃网卡的结构化快照，供专业详情抽屉和排错报告完整输出
pub fn snapshot_interfaces(
    ifaces: &[netdev::Interface],
    default_index: Option<u32>,
) -> Vec<InterfaceDiag> {
    ifaces
        .iter()
        .filter(|i| i.is_up() && !i.is_loopback())
        .map(|iface| {
            let overlay_kind = classify_overlay_interface(iface);
            let mut ipv6_global = Vec::new();
            let mut ipv6_ula = Vec::new();
            let mut ipv6_link_local = Vec::new();
            let mut ipv6_temp_count = 0usize;
            let mut ipv6_deprecated_count = 0usize;

            for (idx, net) in iface.ipv6.iter().enumerate() {
                let flags = iface.ipv6_addr_flags.get(idx).copied().unwrap_or_default();
                if flags.temporary {
                    ipv6_temp_count += 1;
                }
                if flags.deprecated {
                    ipv6_deprecated_count += 1;
                }
                let ip = net.addr();
                let mut text = net.to_string();
                let mut tags = Vec::new();
                if flags.temporary {
                    tags.push("临时");
                }
                if flags.deprecated {
                    tags.push("已过期");
                }
                if flags.tentative {
                    tags.push("未就绪");
                }
                if !tags.is_empty() {
                    text.push_str(&format!(" ({})", tags.join(",")));
                }
                if v6::is_global(&ip) {
                    ipv6_global.push(text);
                } else if v6::is_ula(&ip) {
                    ipv6_ula.push(text);
                } else if (ip.segments()[0] & 0xffc0) == 0xfe80 {
                    ipv6_link_local.push(text);
                } else {
                    ipv6_ula.push(text);
                }
            }

            let name = iface
                .friendly_name
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| iface.name.clone());

            InterfaceDiag {
                name,
                system_name: iface.name.clone(),
                kind: iface_kind_label(iface, overlay_kind),
                is_default: default_index == Some(iface.index),
                is_up: iface.is_up(),
                is_tun: iface.is_tun() || iface.if_type == InterfaceType::Tunnel,
                overlay_kind,
                mac: iface
                    .mac_addr
                    .filter(|m| *m != netdev::MacAddr::zero())
                    .map(|m| m.address().to_uppercase()),
                ipv4: iface.ipv4.iter().map(ToString::to_string).collect(),
                ipv6_global,
                ipv6_ula,
                ipv6_link_local,
                ipv6_temp_count,
                ipv6_deprecated_count,
                dns_servers: iface.dns_servers.iter().map(ToString::to_string).collect(),
                gateway_v4: iface
                    .gateway
                    .as_ref()
                    .and_then(|g| g.ipv4.first().map(ToString::to_string)),
                gateway_v6: iface
                    .gateway
                    .as_ref()
                    .and_then(|g| g.ipv6.first().map(ToString::to_string)),
            }
        })
        .collect()
}

/// 读取当前系统的活跃网卡快照
pub fn snapshot_current_interfaces() -> Vec<InterfaceDiag> {
    let raw = netdev::get_interfaces();
    let def = netdev::get_default_interface().ok().map(|i| i.index);
    snapshot_interfaces(&raw, def)
}

/// 生成简要系统路由摘要，供专业详情展示
pub fn route_summary(ifaces: &[netdev::Interface], default_iface: Option<&netdev::Interface>) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(def) = default_iface {
        let label = def
            .friendly_name
            .as_ref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&def.name);
        let gw4 = def
            .gateway
            .as_ref()
            .and_then(|g| g.ipv4.first())
            .map_or_else(|| "无".into(), ToString::to_string);
        let gw6 = def
            .gateway
            .as_ref()
            .and_then(|g| g.ipv6.first())
            .map_or_else(|| "无".into(), ToString::to_string);
        lines.push(format!(
            "默认路由接口：{label}（{}），IPv4 网关 {gw4}，IPv6 网关 {gw6}",
            def.name
        ));
    } else {
        lines.push("默认路由接口：未能通过系统路由表识别".to_string());
    }
    for iface in ifaces.iter().filter(|i| is_proxy_tun_interface(i)) {
        let ips: Vec<String> = iface.ipv4.iter().map(ToString::to_string).collect();
        lines.push(format!(
            "代理 TUN 接口：{}（{}），地址 [{}]",
            iface.name,
            iface.friendly_name.as_deref().unwrap_or("-"),
            ips.join(", ")
        ));
    }
    for iface in ifaces.iter().filter(|i| classify_overlay_interface(i).is_some()) {
        if let Some(kind) = classify_overlay_interface(iface) {
            let ips: Vec<String> = iface
                .ipv4
                .iter()
                .map(ToString::to_string)
                .chain(iface.ipv6.iter().map(ToString::to_string))
                .collect();
            lines.push(format!(
                "覆盖组网接口 [{}]：{}（{}）",
                kind.label(),
                iface.name,
                ips.join(", ")
            ));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use netdev::interface::flags::{IFF_BROADCAST, IFF_MULTICAST, IFF_POINTOPOINT, IFF_UP};
    use netdev::ipnet::{Ipv4Net, Ipv6Net};
    use netdev::net::device::NetworkDevice;

    fn make_iface(index: u32, name: &str, friendly: Option<&str>, tun: bool, v4: &[&str], v6s: &[&str]) -> netdev::Interface {
        let mut iface = netdev::Interface::dummy();
        iface.index = index;
        iface.name = name.into();
        iface.friendly_name = friendly.map(Into::into);
        iface.flags = if tun {
            (IFF_UP | IFF_POINTOPOINT | IFF_MULTICAST) as u32
        } else {
            (IFF_UP | IFF_BROADCAST | IFF_MULTICAST) as u32
        };
        iface.if_type = if tun { InterfaceType::Tunnel } else { InterfaceType::Ethernet };
        iface.ipv4 = v4.iter().map(|s| s.parse::<Ipv4Net>().unwrap()).collect();
        iface.ipv6 = v6s.iter().map(|s| s.parse::<Ipv6Net>().unwrap()).collect();
        iface
    }

    #[test]
    fn detects_clash_fake_ip_tun_conflict_and_populates_domains() {
        let mut tun = make_iface(10, "utun4", Some("Meta"), true, &["198.18.0.1/16"], &[]);
        tun.default = true;
        tun.dns_servers = vec![IpAddr::V4(Ipv4Addr::new(198, 18, 0, 2))];

        let mut wifi = make_iface(2, "en0", Some("Wi-Fi"), false, &["192.168.31.88/24"], &["240e:3b4:1::5/64"]);
        wifi.if_type = InterfaceType::Wireless80211;
        wifi.gateway = Some(NetworkDevice {
            mac_addr: "8C:BE:BE:11:22:33".parse().unwrap(),
            ipv4: vec![Ipv4Addr::new(192, 168, 31, 1)],
            ipv6: vec![],
        });

        let (rdv, relays) = extract_domains(
            Some("wss://rdv.example.com"),
            &["https://relay.example.net".to_string()],
        );
        let conflict = detect_tun_conflict(&[tun.clone(), wifi], Some(&tun), false, &rdv, &relays).unwrap();
        assert_eq!(conflict.kind, TunConflictKind::FakeIpSwallowingIpv6);
        assert!(conflict.has_fake_ip);
        assert!(conflict.default_route_is_tun);
        assert_eq!(conflict.recommended_bind_iface.as_deref(), Some("Wi-Fi"));
        assert_eq!(conflict.recommended_bind_ipv4.as_deref(), Some("192.168.31.88"));
        assert_eq!(conflict.recommended_bind_ipv6.as_deref(), Some("240e:3b4:1::5"));
        assert!(conflict.clash_bypass_rules.contains("rdv.example.com"));
        assert!(conflict.clash_bypass_rules.contains("relay.example.net"));
        assert!(conflict.clash_bypass_rules.contains("PROCESS-NAME,p2pcli,DIRECT"));
    }

    #[test]
    fn classifies_overlays_and_never_confuses_them_with_proxy_tun() {
        let ts = make_iface(11, "utun5", Some("Tailscale"), true, &["100.100.1.2/32"], &["fd7a:115c:a1e0::12/128"]);
        let et = make_iface(12, "easytier0", None, true, &["10.144.144.2/24"], &[]);
        let wg = make_iface(13, "wg0", Some("WireGuard"), true, &["10.8.0.2/24"], &[]);
        let mut wifi = make_iface(2, "en0", Some("Wi-Fi"), false, &["192.168.1.20/24"], &[]);
        wifi.gateway = Some(NetworkDevice {
            mac_addr: "50:C7:BF:11:22:33".parse().unwrap(),
            ipv4: vec![Ipv4Addr::new(192, 168, 1, 1)],
            ipv6: vec![],
        });

        assert_eq!(classify_overlay_interface(&ts), Some(OverlayKind::Tailscale));
        assert_eq!(classify_overlay_interface(&et), Some(OverlayKind::EasyTier));
        assert_eq!(classify_overlay_interface(&wg), Some(OverlayKind::WireGuard));
        assert_eq!(classify_overlay_interface(&wifi), None);
        assert!(detect_tun_conflict(&[ts, et, wg, wifi.clone()], Some(&wifi), false, &[], &[]).is_none());
    }

    #[test]
    fn physical_nic_selection_skips_vm_and_tun_adapters() {
        let mut vmnet = make_iface(1, "VMware VMnet8", None, false, &["192.168.109.1/24"], &[]);
        vmnet.mac_addr = Some("00:50:56:AA:BB:CC".parse().unwrap());
        let tun = make_iface(2, "utun3", Some("Mihomo"), true, &["198.18.0.1/16"], &[]);
        let mut eth = make_iface(3, "en1", Some("Ethernet"), false, &["192.168.50.10/24"], &[]);
        eth.gateway = Some(NetworkDevice {
            mac_addr: "38:D5:47:11:22:33".parse().unwrap(),
            ipv4: vec![Ipv4Addr::new(192, 168, 50, 1)],
            ipv6: vec![],
        });

        let picked = select_physical_nic(&[vmnet, tun, eth], None).unwrap();
        assert_eq!(picked.iface_name, "Ethernet");
        assert_eq!(picked.ipv4, Some(Ipv4Addr::new(192, 168, 50, 10)));
    }
}
