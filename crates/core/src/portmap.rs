//! 网关开孔探测与端口映射（UPnP / NAT-PMP / IPv4 PCP + 纯 Rust RFC 6887 IPv6 PCP 开孔）。

use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::num::NonZeroU16;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use iroh::Endpoint;
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tokio::time::timeout;

/// RFC 6887 PCP 服务器默认端口
const PCP_SERVER_PORT: u16 = 5351;
/// 请求映射租约 1 小时
const PCP_REQUESTED_LIFETIME_SECS: u32 = 3600;
const PCP_VERSION: u8 = 2;
const PCP_OPCODE_MAP: u8 = 1;
const PCP_RESPONSE_BIT: u8 = 0x80;
pub(crate) const PCP_PROTO_TCP: u8 = 6;
pub(crate) const PCP_PROTO_UDP: u8 = 17;

/// 网关开孔探测与尝试结果（供诊断层与专业详情展示）
#[derive(Debug, Clone, Default, Serialize)]
pub struct PortmapReport {
    pub upnp_available: bool,
    pub nat_pmp_available: bool,
    pub pcp_v4_available: bool,
    pub pcp_v6_supported: bool,
    pub mapped_v4: Option<String>,
    pub mapped_v6: Option<String>,
    pub pcp_v6_lifetime_secs: Option<u32>,
    /// 状态：mapped / available_unmapped / unavailable / skipped
    pub status: &'static str,
    pub detail: String,
}

/// 好友本机共享中继开启时自动尝试路由器 TCP/UDP 开孔的报告
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RelayPinholeReport {
    pub ipv6_pcp_tcp: Option<String>,
    pub ipv6_pcp_udp: Option<String>,
    pub ipv4_mapped_tcp: Option<String>,
    pub ipv4_mapped_udp: Option<String>,
    pub upnp_available: bool,
    pub nat_pmp_available: bool,
    pub pcp_v4_available: bool,
    pub pcp_v6_supported: bool,
    pub detail: String,
}

/// 持有的端口映射续约句柄：中继运行期间维持租约，离开作用域或关闭中继时自动释放
#[derive(Debug, Default)]
pub struct RelayPortmapLease {
    v4_clients: Vec<::portmapper::Client>,
    v6_renew: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for RelayPortmapLease {
    fn drop(&mut self) {
        if let Some(handle) = self.v6_renew.take() {
            handle.abort();
        }
        for client in self.v4_clients.drain(..) {
            client.deactivate();
        }
    }
}

/// 构造指定协议的 RFC 6887 PCP v2 MAP 请求报文（60 字节：24 字节头 + 36 字节 MAP 载荷）
pub(crate) fn build_pcp_v6_map_request_proto(
    client_ip: Ipv6Addr,
    internal_port: u16,
    proto: u8,
    nonce: [u8; 12],
    lifetime_secs: u32,
) -> [u8; 60] {
    let mut pkt = [0u8; 60];
    pkt[0] = PCP_VERSION;
    pkt[1] = PCP_OPCODE_MAP; // R=0, Opcode=1 (MAP)
    // bytes 2..4 reserved = 0
    pkt[4..8].copy_from_slice(&lifetime_secs.to_be_bytes());
    pkt[8..24].copy_from_slice(&client_ip.octets());
    // MAP payload (RFC 6887 Section 11.1)
    pkt[24..36].copy_from_slice(&nonce);
    pkt[36] = proto;
    // bytes 37..40 reserved = 0
    pkt[40..42].copy_from_slice(&internal_port.to_be_bytes());
    pkt[42..44].copy_from_slice(&internal_port.to_be_bytes());
    pkt[44..60].copy_from_slice(&client_ip.octets());
    pkt
}

/// 构造 RFC 6887 PCP v2 UDP MAP 请求报文（60 字节）
#[cfg(test)]
pub(crate) fn build_pcp_v6_map_request(
    client_ip: Ipv6Addr,
    internal_port: u16,
    nonce: [u8; 12],
    lifetime_secs: u32,
) -> [u8; 60] {
    build_pcp_v6_map_request_proto(client_ip, internal_port, PCP_PROTO_UDP, nonce, lifetime_secs)
}

/// 解析 RFC 6887 PCP v2 MAP 响应，返回 `(外部 IPv6, 外部端口, 租约秒数)`
pub(crate) fn parse_pcp_v6_map_response(
    buf: &[u8],
    expected_nonce: &[u8; 12],
) -> Result<(Ipv6Addr, u16, u32)> {
    if buf.len() < 60 {
        bail!("PCP 响应长度不足 60 字节（实际 {}）", buf.len());
    }
    if buf[0] != PCP_VERSION {
        bail!("PCP 版本不对：{}", buf[0]);
    }
    if buf[1] != (PCP_RESPONSE_BIT | PCP_OPCODE_MAP) {
        bail!("不是 PCP MAP 响应（opcode={:#04x}）", buf[1]);
    }
    let result_code = buf[3];
    if result_code != 0 {
        bail!("路由器拒绝 PCP 请求：{}", pcp_result_name(result_code));
    }
    if &buf[24..36] != expected_nonce {
        bail!("PCP 响应 nonce 不匹配");
    }
    let lifetime = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let ext_port = u16::from_be_bytes([buf[42], buf[43]]);
    if ext_port == 0 {
        bail!("PCP 返回外部端口为 0");
    }
    let ip_bytes: [u8; 16] = buf[44..60].try_into().map_err(|_| anyhow!("IP 长度错误"))?;
    let ext_ip = Ipv6Addr::from(ip_bytes);
    if let Some(v4) = ext_ip.to_ipv4_mapped()
        && v4.is_unspecified()
    {
        bail!("PCP 返回未指定映射地址");
    }
    Ok((ext_ip, ext_port, lifetime))
}

fn pcp_result_name(code: u8) -> &'static str {
    match code {
        0 => "SUCCESS",
        1 => "UNSUPP_VERSION",
        2 => "NOT_AUTHORIZED（路由器未放行 PCP）",
        3 => "MALFORMED_REQUEST",
        4 => "UNSUPP_OPCODE",
        5 => "UNSUPP_OPTION",
        6 => "MALFORMED_OPTION",
        7 => "NETWORK_FAILURE",
        8 => "NO_RESOURCES",
        9 => "UNSUPP_PROTOCOL",
        10 => "USER_EX_QUOTA",
        11 => "CANNOT_PROVIDE_EXTERNAL",
        12 => "ADDRESS_MISMATCH",
        13 => "EXCESSIVE_REMOTE_PEERS",
        _ => "UNKNOWN_ERROR",
    }
}

/// 向指定网关的 UDP 5351 发送指定协议（TCP/UDP）的 IPv6 PCP MAP 探测/开孔请求
pub async fn probe_pcp_v6_proto(
    gateway: SocketAddr,
    client_ip: Ipv6Addr,
    internal_port: u16,
    proto: u8,
) -> Result<(SocketAddr, u32)> {
    let bind_addr: SocketAddr = if gateway.ip().is_loopback() {
        SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0))
    } else {
        SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0))
    };
    let sock = UdpSocket::bind(bind_addr).await?;
    let nonce: [u8; 12] = rand::random();
    let req = build_pcp_v6_map_request_proto(client_ip, internal_port, proto, nonce, PCP_REQUESTED_LIFETIME_SECS);
    sock.send_to(&req, gateway).await?;

    let mut buf = [0u8; 256];
    let (n, _) = timeout(Duration::from_millis(1200), sock.recv_from(&mut buf))
        .await
        .map_err(|_| anyhow!("IPv6 PCP 探测超时（路由器未启用 PCP）"))??;
    let (ext_ip, ext_port, lifetime) = parse_pcp_v6_map_response(&buf[..n], &nonce)?;
    Ok((SocketAddr::new(IpAddr::V6(ext_ip), ext_port), lifetime))
}

/// 向指定网关的 UDP 5351 发送一次 IPv6 PCP UDP MAP 探测/开孔请求
pub async fn probe_pcp_v6(
    gateway: SocketAddr,
    client_ip: Ipv6Addr,
    internal_port: u16,
) -> Result<(SocketAddr, u32)> {
    probe_pcp_v6_proto(gateway, client_ip, internal_port, PCP_PROTO_UDP).await
}

async fn map_ipv4_port_lease(
    protocol: ::portmapper::Protocol,
    local_port: u16,
) -> (bool, bool, bool, Option<SocketAddr>, Option<::portmapper::Client>) {
    let Some(port) = NonZeroU16::new(local_port) else {
        return (false, false, false, None, None);
    };
    let cfg = ::portmapper::Config {
        enable_upnp: true,
        enable_pcp: true,
        enable_nat_pmp: true,
        protocol,
    };
    let client = ::portmapper::Client::new(cfg);
    let probe_rx = client.probe();
    let probe = match timeout(Duration::from_millis(2000), probe_rx).await {
        Ok(Ok(Ok(out))) => out,
        _ => {
            client.deactivate();
            return (false, false, false, None, None);
        }
    };
    let mut mapped = None;
    if probe.upnp || probe.nat_pmp || probe.pcp {
        let mut watcher = client.watch_external_address();
        client.update_local_port(port);
        client.procure_mapping();
        let _ = timeout(Duration::from_millis(2000), watcher.wait_for(|v| v.is_some())).await;
        if let Some(v4) = *watcher.borrow() {
            mapped = Some(SocketAddr::V4(v4));
        }
    }
    if mapped.is_some() {
        (probe.upnp, probe.nat_pmp, probe.pcp, mapped, Some(client))
    } else {
        client.deactivate();
        (probe.upnp, probe.nat_pmp, probe.pcp, None, None)
    }
}

/// 好友本机共享中继开启时自动为 HTTPS（TCP）与 QUIC（UDP）尝试 UPnP / NAT-PMP / IPv6 PCP 开孔并保活租约
pub async fn open_relay_pinhole(
    https_port: u16,
    quic_port: Option<u16>,
    local_v6: Option<Ipv6Addr>,
) -> (RelayPinholeReport, RelayPortmapLease) {
    let default_iface = netdev::get_default_interface().ok();
    let gw_v6 = default_iface
        .as_ref()
        .and_then(|d| d.gateway.as_ref())
        .and_then(|g| g.ipv6.first().copied());
    let gw_scope = default_iface
        .as_ref()
        .and_then(|d| d.ipv6_scope_ids.first().copied())
        .unwrap_or(0);
    let client_v6 = local_v6.or_else(|| {
        crate::v6::interface_addrs()
            .into_iter()
            .find(|(_, ip)| crate::v6::is_global(ip))
            .map(|(_, ip)| ip)
    });
    let gw_target = gw_v6.map(|gw| {
        let scope = if (gw.segments()[0] & 0xffc0) == 0xfe80 {
            gw_scope
        } else {
            0
        };
        SocketAddr::V6(SocketAddrV6::new(gw, PCP_SERVER_PORT, 0, scope))
    });

    let tcp_v4_fut = map_ipv4_port_lease(::portmapper::Protocol::Tcp, https_port);
    let udp_v4_fut = async {
        match quic_port.filter(|&p| p > 0) {
            Some(p) => map_ipv4_port_lease(::portmapper::Protocol::Udp, p).await,
            None => (false, false, false, None, None),
        }
    };
    let tcp_v6_fut = async {
        let (Some(gw), Some(ip)) = (gw_target, client_v6) else {
            return None;
        };
        if https_port == 0 {
            return None;
        }
        probe_pcp_v6_proto(gw, ip, https_port, PCP_PROTO_TCP).await.ok()
    };
    let udp_v6_fut = async {
        let (Some(gw), Some(ip), Some(qp)) = (gw_target, client_v6, quic_port.filter(|&p| p > 0)) else {
            return None;
        };
        probe_pcp_v6_proto(gw, ip, qp, PCP_PROTO_UDP).await.ok()
    };

    let (tcp_v4, udp_v4, tcp_v6, udp_v6) = tokio::join!(tcp_v4_fut, udp_v4_fut, tcp_v6_fut, udp_v6_fut);

    let mut v4_clients = Vec::new();
    if let Some(c) = tcp_v4.4 {
        v4_clients.push(c);
    }
    if let Some(c) = udp_v4.4 {
        v4_clients.push(c);
    }

    let min_v6_life = [tcp_v6.map(|x| x.1), udp_v6.map(|x| x.1)]
        .into_iter()
        .flatten()
        .min();
    let v6_renew = if let (Some(gw), Some(ip), Some(life)) = (gw_target, client_v6, min_v6_life) {
        let interval_secs = (life / 2).clamp(60, 1800);
        let qp = quic_port.filter(|&p| p > 0);
        let renew_tcp = tcp_v6.is_some();
        let renew_udp = udp_v6.is_some();
        Some(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(u64::from(interval_secs)));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await;
            loop {
                tick.tick().await;
                if renew_tcp && https_port > 0 {
                    let _ = probe_pcp_v6_proto(gw, ip, https_port, PCP_PROTO_TCP).await;
                }
                if renew_udp && let Some(p) = qp {
                    let _ = probe_pcp_v6_proto(gw, ip, p, PCP_PROTO_UDP).await;
                }
            }
        }))
    } else {
        None
    };

    let upnp_available = tcp_v4.0 || udp_v4.0;
    let nat_pmp_available = tcp_v4.1 || udp_v4.1;
    let pcp_v4_available = tcp_v4.2 || udp_v4.2;
    let pcp_v6_supported = tcp_v6.is_some() || udp_v6.is_some();
    let ipv4_mapped_tcp = tcp_v4.3.map(|a| a.to_string());
    let ipv4_mapped_udp = udp_v4.3.map(|a| a.to_string());
    let ipv6_pcp_tcp = tcp_v6.map(|(a, _)| a.to_string());
    let ipv6_pcp_udp = udp_v6.map(|(a, _)| a.to_string());

    let mut parts = Vec::new();
    if let Some(ref a) = ipv6_pcp_tcp {
        parts.push(format!("IPv6 PCP TCP {a}"));
    }
    if let Some(ref a) = ipv6_pcp_udp {
        parts.push(format!("IPv6 PCP UDP {a}"));
    }
    if let Some(ref a) = ipv4_mapped_tcp {
        parts.push(format!("IPv4 TCP {a}"));
    }
    if let Some(ref a) = ipv4_mapped_udp {
        parts.push(format!("IPv4 UDP {a}"));
    }

    let detail = if !parts.is_empty() {
        format!("已为好友中继自动开孔：{}", parts.join("，"))
    } else if client_v6.is_some() {
        "本机已具公网 IPv6（可直接分享 IPv6 中继地址；路由器未响应 UPnP/PCP）".to_string()
    } else {
        "路由器未开启 UPnP / NAT-PMP / PCP（若无公网 IPv6，可改用 Peer-Assisted 好友跳板）".to_string()
    };

    (
        RelayPinholeReport {
            ipv6_pcp_tcp,
            ipv6_pcp_udp,
            ipv4_mapped_tcp,
            ipv4_mapped_udp,
            upnp_available,
            nat_pmp_available,
            pcp_v4_available,
            pcp_v6_supported,
            detail,
        },
        RelayPortmapLease { v4_clients, v6_renew },
    )
}

async fn probe_ipv4_portmapper(local_v4_port: Option<NonZeroU16>) -> (bool, bool, bool, Option<SocketAddr>) {
    let client = ::portmapper::Client::default();
    let probe_rx = client.probe();
    let probe = match timeout(Duration::from_millis(2400), probe_rx).await {
        Ok(Ok(Ok(out))) => out,
        _ => return (false, false, false, None),
    };
    let mut mapped = None;
    if (probe.upnp || probe.nat_pmp || probe.pcp)
        && let Some(port) = local_v4_port
    {
        let mut watcher = client.watch_external_address();
        client.update_local_port(port);
        client.procure_mapping();
        let _ = timeout(Duration::from_millis(2000), watcher.wait_for(|v| v.is_some())).await;
        if let Some(v4) = *watcher.borrow() {
            mapped = Some(SocketAddr::V4(v4));
        }
    }
    client.deactivate();
    (probe.upnp, probe.nat_pmp, probe.pcp, mapped)
}

async fn probe_ipv6_pcp_pinhole(
    gateway_v6: Option<Ipv6Addr>,
    gateway_scope_id: u32,
    local_v6: Option<Ipv6Addr>,
    local_v6_port: Option<u16>,
) -> Option<(SocketAddr, u32)> {
    let (gw_ip, client_ip, port) = (gateway_v6?, local_v6?, local_v6_port?);
    if port == 0 {
        return None;
    }
    let scope = if (gw_ip.segments()[0] & 0xffc0) == 0xfe80 {
        gateway_scope_id
    } else {
        0
    };
    let target = SocketAddr::V6(SocketAddrV6::new(gw_ip, PCP_SERVER_PORT, 0, scope));
    probe_pcp_v6(target, client_ip, port).await.ok()
}

/// 并发执行 UPnP / NAT-PMP / IPv4 PCP 与 IPv6 PCP 探测与开孔尝试，返回结构化报告
pub async fn probe_and_map(
    endpoint: &Endpoint,
    gateway_v6: Option<Ipv6Addr>,
    gateway_scope_id: u32,
    local_v6: Option<Ipv6Addr>,
) -> PortmapReport {
    let sockets = endpoint.bound_sockets();
    let v4_port = sockets
        .iter()
        .find(|s| s.is_ipv4())
        .and_then(|s| NonZeroU16::new(s.port()));
    let v6_port = sockets.iter().find(|s| s.is_ipv6()).map(|s| s.port());

    let (v4_res, v6_res) = tokio::join!(
        probe_ipv4_portmapper(v4_port),
        probe_ipv6_pcp_pinhole(gateway_v6, gateway_scope_id, local_v6, v6_port),
    );

    let (upnp_available, nat_pmp_available, pcp_v4_available, mapped_v4_addr) = v4_res;
    if let Some(addr) = mapped_v4_addr {
        endpoint.add_external_addr(addr).await;
    }
    let (pcp_v6_supported, mapped_v6, pcp_v6_lifetime_secs) = match v6_res {
        Some((addr, life)) => (true, Some(addr.to_string()), Some(life)),
        None => (false, None, None),
    };
    let mapped_v4 = mapped_v4_addr.map(|a| a.to_string());

    let any_available = upnp_available || nat_pmp_available || pcp_v4_available || pcp_v6_supported;
    let status = if mapped_v4.is_some() || mapped_v6.is_some() {
        "mapped"
    } else if any_available {
        "available_unmapped"
    } else {
        "unavailable"
    };

    let mut proto_list = Vec::new();
    if upnp_available {
        proto_list.push("UPnP");
    }
    if nat_pmp_available {
        proto_list.push("NAT-PMP");
    }
    if pcp_v4_available {
        proto_list.push("PCP(IPv4)");
    }
    if pcp_v6_supported {
        proto_list.push("PCP(IPv6)");
    }

    let detail = match status {
        "mapped" => format!(
            "网关开孔成功（{}）：{}{}",
            proto_list.join(" / "),
            mapped_v4.as_deref().unwrap_or(""),
            mapped_v6
                .as_deref()
                .map(|v| if mapped_v4.is_some() {
                    format!("，IPv6 PCP {v}")
                } else {
                    format!("IPv6 PCP {v}")
                })
                .unwrap_or_default()
        ),
        "available_unmapped" => format!(
            "路由器支持 {}，但本次未返回有效映射端口（可能已被占用或上层还有运营商 NAT）",
            proto_list.join(" / ")
        ),
        _ => "路由器未开启或未响应 UPnP / NAT-PMP / PCP 端口自动映射（将依赖双端打洞或中继）".to_string(),
    };

    PortmapReport {
        upnp_available,
        nat_pmp_available,
        pcp_v4_available,
        pcp_v6_supported,
        mapped_v4,
        mapped_v6,
        pcp_v6_lifetime_secs,
        status,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_mock_pcp_response(
        nonce: [u8; 12],
        result_code: u8,
        ext_ip: Ipv6Addr,
        ext_port: u16,
        lifetime: u32,
    ) -> [u8; 60] {
        let mut resp = [0u8; 60];
        resp[0] = PCP_VERSION;
        resp[1] = PCP_RESPONSE_BIT | PCP_OPCODE_MAP;
        resp[3] = result_code;
        resp[4..8].copy_from_slice(&lifetime.to_be_bytes());
        resp[8..12].copy_from_slice(&1234u32.to_be_bytes()); // epoch
        resp[24..36].copy_from_slice(&nonce);
        resp[36] = PCP_PROTO_UDP;
        resp[40..42].copy_from_slice(&ext_port.to_be_bytes());
        resp[42..44].copy_from_slice(&ext_port.to_be_bytes());
        resp[44..60].copy_from_slice(&ext_ip.octets());
        resp
    }

    #[test]
    fn pcp_v6_codec_roundtrip_and_error_cases() {
        let ip: Ipv6Addr = "240e:3b4:1::88".parse().unwrap();
        let nonce = [7u8; 12];
        let req = build_pcp_v6_map_request(ip, 45678, nonce, 3600);
        assert_eq!(req[0], 2);
        assert_eq!(req[1], 1);
        assert_eq!(u32::from_be_bytes([req[4], req[5], req[6], req[7]]), 3600);
        assert_eq!(&req[8..24], &ip.octets());
        assert_eq!(&req[24..36], &nonce);
        assert_eq!(req[36], 17);
        assert_eq!(u16::from_be_bytes([req[40], req[41]]), 45678);

        let ok_resp = build_mock_pcp_response(nonce, 0, ip, 45678, 1800);
        let parsed = parse_pcp_v6_map_response(&ok_resp, &nonce).unwrap();
        assert_eq!(parsed, (ip, 45678, 1800));

        let denied = build_mock_pcp_response(nonce, 2, ip, 45678, 0);
        let err = parse_pcp_v6_map_response(&denied, &nonce).unwrap_err();
        assert!(err.to_string().contains("NOT_AUTHORIZED"));

        let wrong_nonce = [9u8; 12];
        assert!(parse_pcp_v6_map_response(&ok_resp, &wrong_nonce).is_err());
        assert!(parse_pcp_v6_map_response(&ok_resp[..30], &nonce).is_err());

        let tcp_req = build_pcp_v6_map_request_proto(ip, 18443, PCP_PROTO_TCP, nonce, 3600);
        assert_eq!(tcp_req[36], PCP_PROTO_TCP);
        assert_eq!(u16::from_be_bytes([tcp_req[40], tcp_req[41]]), 18443);
    }

    #[tokio::test]
    async fn probe_pcp_v6_succeeds_against_local_mock_server() {
        let Ok(srv) = UdpSocket::bind("[::1]:0").await else {
            eprintln!("本机不支持绑定 IPv6 回环，跳过");
            return;
        };
        let gw_addr = srv.local_addr().unwrap();
        let ext_ip: Ipv6Addr = "240e:3b4:1::99".parse().unwrap();
        let task = tokio::spawn(async move {
            let mut buf = [0u8; 128];
            if let Ok(Ok((n, peer))) = timeout(Duration::from_secs(2), srv.recv_from(&mut buf)).await
                && n >= 60
            {
                let nonce: [u8; 12] = buf[24..36].try_into().unwrap();
                let internal_port = u16::from_be_bytes([buf[40], buf[41]]);
                let resp = build_mock_pcp_response(nonce, 0, ext_ip, internal_port, 3600);
                let _ = srv.send_to(&resp, peer).await;
            }
        });

        let (mapped, lifetime) = probe_pcp_v6(gw_addr, ext_ip, 51234).await.unwrap();
        assert_eq!(mapped, SocketAddr::new(IpAddr::V6(ext_ip), 51234));
        assert_eq!(lifetime, 3600);
        task.abort();
    }
}
