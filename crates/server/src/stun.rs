//! 极简双栈 UDP STUN 反射服务（RFC 5389 Binding）：同时服务 IPv4 与 IPv6，
//! 让国内客户端在不依赖海外 STUN 节点的情况下快速测出自身外网地址与端口映射。

use std::net::{IpAddr, SocketAddr};

use anyhow::{Context, Result};
use tokio::net::UdpSocket;
use tracing::{debug, info, warn};

const MAGIC_COOKIE: u32 = 0x2112_A442;
const MSG_BINDING_REQUEST: u16 = 0x0001;
const MSG_BINDING_RESPONSE: u16 = 0x0101;
const ATTR_MAPPED: u16 = 0x0001;
const ATTR_XOR_MAPPED: u16 = 0x0020;

fn encode_addr_attr(attr_type: u16, addr: SocketAddr, tid: &[u8; 12], xor: bool, out: &mut Vec<u8>) {
    let mut port = addr.port();
    if xor {
        port ^= (MAGIC_COOKIE >> 16) as u16;
    }
    let mut key = [0u8; 16];
    key[0..4].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
    key[4..16].copy_from_slice(tid);

    match addr.ip() {
        IpAddr::V4(v4) => {
            out.extend_from_slice(&attr_type.to_be_bytes());
            out.extend_from_slice(&8u16.to_be_bytes());
            out.extend_from_slice(&[0x00, 0x01]);
            out.extend_from_slice(&port.to_be_bytes());
            let mut octets = v4.octets();
            if xor {
                for (b, k) in octets.iter_mut().zip(&key[0..4]) {
                    *b ^= *k;
                }
            }
            out.extend_from_slice(&octets);
        }
        IpAddr::V6(v6) => {
            out.extend_from_slice(&attr_type.to_be_bytes());
            out.extend_from_slice(&20u16.to_be_bytes());
            out.extend_from_slice(&[0x00, 0x02]);
            out.extend_from_slice(&port.to_be_bytes());
            let mut octets = v6.octets();
            if xor {
                for (b, k) in octets.iter_mut().zip(&key) {
                    *b ^= *k;
                }
            }
            out.extend_from_slice(&octets);
        }
    }
}

/// 校验 RFC 5389 Binding Request 并构造含 `XOR-MAPPED-ADDRESS` 与 `MAPPED-ADDRESS` 的回包
pub fn build_binding_response(req: &[u8], peer: SocketAddr) -> Option<Vec<u8>> {
    if req.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([req[0], req[1]]);
    let cookie = u32::from_be_bytes([req[4], req[5], req[6], req[7]]);
    if msg_type != MSG_BINDING_REQUEST || cookie != MAGIC_COOKIE {
        return None;
    }
    let tid: [u8; 12] = req[8..20].try_into().ok()?;
    let mut body = Vec::with_capacity(48);
    encode_addr_attr(ATTR_XOR_MAPPED, peer, &tid, true, &mut body);
    encode_addr_attr(ATTR_MAPPED, peer, &tid, false, &mut body);

    let mut resp = Vec::with_capacity(20 + body.len());
    resp.extend_from_slice(&MSG_BINDING_RESPONSE.to_be_bytes());
    resp.extend_from_slice(&(body.len() as u16).to_be_bytes());
    resp.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
    resp.extend_from_slice(&tid);
    resp.extend_from_slice(&body);
    Some(resp)
}

/// 在给定 UDP socket 上持续提供 STUN Binding 反射
pub async fn serve_stun(sock: UdpSocket) {
    let mut buf = [0u8; 1024];
    loop {
        let Ok((n, peer)) = sock.recv_from(&mut buf).await else {
            continue;
        };
        if let Some(resp) = build_binding_response(&buf[..n], peer)
            && let Err(e) = sock.send_to(&resp, peer).await
        {
            debug!(%peer, "STUN 回包失败：{e}");
        }
    }
}

/// 绑定双栈 STUN UDP 端口（若系统不支持 IPv6 则保留 IPv4）
pub async fn bind_stun_dual(port: u16) -> Result<Vec<UdpSocket>> {
    let mut sockets = Vec::new();
    let v4 = UdpSocket::bind(("0.0.0.0", port))
        .await
        .with_context(|| format!("STUN IPv4 端口 {port} 绑定失败"))?;
    sockets.push(v4);
    match bind_v6_only(port) {
        Ok(v6) => sockets.push(v6),
        Err(e) => warn!("STUN IPv6 端口 {port} 绑不上（{e}），仅提供 IPv4 STUN"),
    }
    info!(port, dual_stack = sockets.len() > 1, "双栈 STUN 反射已就绪");
    Ok(sockets)
}

/// 只收 IPv6 的 socket。Linux 默认 bindv6only=0，`[::]` 会连 IPv4 一起占，
/// 跟前面已经绑好的 `0.0.0.0` 同端口冲突，所以必须先设 IPV6_V6ONLY 再绑。
fn bind_v6_only(port: u16) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let sock = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_only_v6(true)?;
    sock.set_nonblocking(true)?;
    sock.bind(&SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)).into())?;
    UdpSocket::from_std(sock.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生产环境是 v4、v6 同一个端口；Linux 上不设 V6ONLY 第二个会绑不上
    #[tokio::test]
    async fn dual_bind_same_port() {
        // 系统没 IPv6 就没什么可测的
        if std::net::UdpSocket::bind("[::1]:0").is_err() {
            return;
        }
        let port = std::net::UdpSocket::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();
        let socks = bind_stun_dual(port).await.unwrap();
        assert_eq!(socks.len(), 2, "IPv6 没绑上");
        assert!(socks.iter().all(|s| s.local_addr().unwrap().port() == port));
    }
}
