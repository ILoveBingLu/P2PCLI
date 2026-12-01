//! 自包含连接票据（`p2pcli://connect?...`）：把设备公钥、本机地址提示、中继地址和可选名称/密码
//! 直接装进一条可复制粘贴的链接里，对方无论当前连着哪台牵线服务器，一贴就能直连或走中继连上，
//! 不再需要先确认「你现在选的是国内服务器还是 Cloudflare」。

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};

pub const CONNECT_TICKET_PREFIX: &str = "p2pcli://connect";
const MAX_HINTS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectTicket {
    pub endpoint_id: EndpointId,
    pub hints: Vec<SocketAddr>,
    pub relays: Vec<RelayUrl>,
    pub name: Option<String>,
    pub password: Option<String>,
}

impl ConnectTicket {
    pub fn to_endpoint_addr(&self) -> EndpointAddr {
        let ips = self.hints.iter().copied().map(TransportAddr::Ip);
        let relays = self.relays.iter().cloned().map(TransportAddr::Relay);
        EndpointAddr::from_parts(self.endpoint_id, ips.chain(relays))
    }

    pub fn v6_hints(&self) -> Vec<SocketAddr> {
        crate::v6::pick(self.hints.iter())
    }
}

/// 快速判断一段输入是不是 P2PCLI 自包含连接票据（`p2pcli://connect?...`）
pub fn is_connect_ticket(input: &str) -> bool {
    let trimmed = input.trim();
    let Some(rest) = trimmed
        .get(..CONNECT_TICKET_PREFIX.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(CONNECT_TICKET_PREFIX))
        .map(|_| &trimmed[CONNECT_TICKET_PREFIX.len()..])
    else {
        return false;
    };
    rest.is_empty() || rest.starts_with('?') || rest.starts_with('/')
}

fn hint_priority(addr: &SocketAddr) -> u8 {
    match addr.ip() {
        IpAddr::V6(ip) => {
            if ip.is_loopback() {
                3
            } else if crate::v6::is_global(&ip) {
                0
            } else {
                2
            }
        }
        IpAddr::V4(ip) => {
            let shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
            if ip.is_loopback() {
                3
            } else if ip.is_private() || ip.is_link_local() || shared {
                2
            } else {
                1
            }
        }
    }
}

fn collect_hints(addr: &EndpointAddr, extra_v6: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut seen = HashSet::new();
    let mut all = Vec::new();
    for sock in addr.ip_addrs().copied().chain(extra_v6.iter().copied()) {
        let ip = sock.ip();
        if ip.is_unspecified() {
            continue;
        }
        if let IpAddr::V6(v6) = ip
            && v6.to_ipv4_mapped().is_some()
        {
            continue;
        }
        if seen.insert(sock) {
            all.push(sock);
        }
    }
    let has_non_loopback = all.iter().any(|s| !s.ip().is_loopback());
    if has_non_loopback {
        all.retain(|s| !s.ip().is_loopback());
    }
    all.sort_by_key(|s| (hint_priority(s), s.is_ipv4(), s.to_string()));
    all.truncate(MAX_HINTS);
    all
}

/// 生成不绑定牵线服务器的自包含连接票据：`p2pcli://connect?id=...&hints=...&relay=...&name=...&v=1`
pub fn build_connect_ticket(
    addr: &EndpointAddr,
    extra_v6: &[SocketAddr],
    name: Option<&str>,
    password: Option<&str>,
) -> String {
    let hints = collect_hints(addr, extra_v6);
    let mut relays = Vec::new();
    for r in addr.relay_urls() {
        if !relays.contains(r) {
            relays.push(r.clone());
        }
    }
    let mut url = url::Url::parse(CONNECT_TICKET_PREFIX).expect("合法的票据前缀");
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("id", &addr.id.to_string());
        if !hints.is_empty() {
            let joined: Vec<String> = hints.iter().map(ToString::to_string).collect();
            q.append_pair("hints", &joined.join(","));
        }
        if !relays.is_empty() {
            let joined: Vec<String> = relays.iter().map(ToString::to_string).collect();
            q.append_pair("relay", &joined.join(","));
        }
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
            q.append_pair("name", n);
        }
        if let Some(pw) = password.map(str::trim).filter(|p| !p.is_empty()) {
            q.append_pair("pw", pw);
        }
        q.append_pair("v", "1");
    }
    url.to_string()
}

/// 解析自包含连接票据（`p2pcli://connect?...`）
pub fn parse_connect_ticket(input: &str) -> Result<ConnectTicket> {
    let trimmed = input.trim();
    let url = url::Url::parse(trimmed).context("连接票据格式不对")?;
    if !url.scheme().eq_ignore_ascii_case("p2pcli") {
        bail!("不是 P2PCLI 的连接票据");
    }
    let host = url.host_str().unwrap_or("");
    let path_host = url.path().trim_start_matches('/');
    if !(host.eq_ignore_ascii_case("connect")
        || (host.is_empty() && path_host.eq_ignore_ascii_case("connect")))
    {
        bail!("这不是连接票据（请使用 p2pcli://connect?...）");
    }

    let mut id_raw: Option<String> = None;
    let mut hints_raw: Option<String> = None;
    let mut relay_raw: Option<String> = None;
    let mut name: Option<String> = None;
    let mut password: Option<String> = None;

    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "id" => id_raw = Some(v.into_owned()),
            "hints" => hints_raw = Some(v.into_owned()),
            "relay" => relay_raw = Some(v.into_owned()),
            "name" => {
                let n = v.trim();
                if !n.is_empty() {
                    name = Some(n.to_string());
                }
            }
            "pw" => {
                let p = v.trim();
                if !p.is_empty() {
                    password = Some(p.to_string());
                }
            }
            _ => {}
        }
    }

    let id_str = id_raw
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("连接票据缺少设备公钥"))?;
    let endpoint_id = EndpointId::from_str(id_str).context("连接票据里的设备公钥格式不对")?;

    let mut hints = Vec::new();
    if let Some(raw) = hints_raw {
        for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let sock: SocketAddr = part
                .parse()
                .with_context(|| format!("连接票据里的地址格式不对：{part}"))?;
            if !hints.contains(&sock) {
                hints.push(sock);
            }
        }
    }

    let mut relays = Vec::new();
    if let Some(raw) = relay_raw {
        for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let relay: RelayUrl = part
                .parse()
                .map_err(|e| anyhow!("连接票据里的中继地址格式不对：{part}（{e}）"))?;
            if !relays.contains(&relay) {
                relays.push(relay);
            }
        }
    }

    Ok(ConnectTicket {
        endpoint_id,
        hints,
        relays,
        name,
        password,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_roundtrip_and_priority() {
        let id = iroh::SecretKey::generate().public();
        let relay: RelayUrl = "https://relay.example.com/".parse().unwrap();
        let addr = EndpointAddr::from_parts(
            id,
            [
                TransportAddr::Ip("127.0.0.1:7000".parse().unwrap()),
                TransportAddr::Ip("192.168.1.50:7000".parse().unwrap()),
                TransportAddr::Ip("198.51.100.10:7000".parse().unwrap()),
                TransportAddr::Ip("[::]:7000".parse().unwrap()),
                TransportAddr::Relay(relay.clone()),
            ],
        );
        let extra_v6 = vec!["[2001:db8::1]:7000".parse().unwrap()];
        let ticket = build_connect_ticket(&addr, &extra_v6, Some("工作室 Mac"), Some("abc123"));
        assert!(is_connect_ticket(&ticket));

        let parsed = parse_connect_ticket(&ticket).unwrap();
        assert_eq!(parsed.endpoint_id, id);
        assert_eq!(parsed.name.as_deref(), Some("工作室 Mac"));
        assert_eq!(parsed.password.as_deref(), Some("abc123"));
        assert_eq!(parsed.relays, vec![relay.clone()]);
        // 有非回环地址时应滤掉 :: 和 127.0.0.1，且公网 IPv6 排在最前
        assert_eq!(
            parsed.hints,
            vec![
                "[2001:db8::1]:7000".parse::<SocketAddr>().unwrap(),
                "198.51.100.10:7000".parse::<SocketAddr>().unwrap(),
                "192.168.1.50:7000".parse::<SocketAddr>().unwrap(),
            ]
        );
        let rebuilt = parsed.to_endpoint_addr();
        assert_eq!(rebuilt.id, id);
        assert_eq!(rebuilt.ip_addrs().count(), 3);
        assert_eq!(rebuilt.relay_urls().count(), 1);
    }

    #[test]
    fn loopback_kept_when_only_address() {
        let id = iroh::SecretKey::generate().public();
        let addr = EndpointAddr::from_parts(
            id,
            [TransportAddr::Ip("127.0.0.1:9999".parse().unwrap())],
        );
        let ticket = build_connect_ticket(&addr, &[], None, None);
        let parsed = parse_connect_ticket(&ticket).unwrap();
        assert_eq!(parsed.hints, vec!["127.0.0.1:9999".parse().unwrap()]);
        assert!(parsed.name.is_none());
        assert!(parsed.password.is_none());
    }

    #[test]
    fn minimal_id_only_and_invalid_tickets() {
        let id = iroh::SecretKey::generate().public();
        let minimal = format!("  p2pcli://connect?id={id}  ");
        assert!(is_connect_ticket(&minimal));
        let parsed = parse_connect_ticket(&minimal).unwrap();
        assert_eq!(parsed.endpoint_id, id);
        assert!(parsed.hints.is_empty());
        assert!(parsed.relays.is_empty());

        assert!(!is_connect_ticket("p2pcli://pair?code=123456789"));
        assert!(!is_connect_ticket("123456789"));
        assert!(parse_connect_ticket("p2pcli://pair?id=bad").is_err());
        assert!(parse_connect_ticket("https://connect?id=abc").is_err());
        assert!(parse_connect_ticket("p2pcli://connect?hints=1.2.3.4:5").is_err());
        assert!(parse_connect_ticket(&format!("p2pcli://connect?id={id}&hints=not-an-addr")).is_err());
    }
}
