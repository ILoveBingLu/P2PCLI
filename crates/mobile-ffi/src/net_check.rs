//! 检测手机自己的网络：有没有公网 IPv6、IPv4 在什么样的 NAT 后面、牵线服务器和中继通不通。
//!
//! 检测本身用 core 的网络诊断（和桌面端同一套）。那边的结论是写给电脑看的（一键修系统 IPv6、绑物理网卡），
//! 手机上用不了，所以这里只给测到的数，结论和建议由界面按手机来写。

use p2pcli_core::diag::{self, NatKind as CoreNatKind};
use p2pcli_core::natpredict::{Filtering, PortAllocation};
use p2pcli_core::net_env::TunConflictKind;

use crate::types::ServerState;
use crate::{P2p, P2pError};

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NetRating {
    /// 有公网 IPv6（或者路由器转换的 IPv6 出口）
    Good,
    /// 没有 IPv6，IPv4 打洞一般能成
    Fair,
    /// 没有 IPv6，IPv4 是对称 NAT
    Poor,
    Unknown,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NatType {
    /// 本机就是公网 IPv4
    Open,
    Cone,
    Symmetric,
    Unknown,
}

/// 外网端口怎么开、放哪些包进来
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NatPorts {
    Same,
    Sequential,
    Random,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum NatFiltering {
    Open,
    Address,
    AddressPort,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NetCheck {
    pub rating: NetRating,
    /// 网卡上的公网 IPv6
    pub ipv6: Vec<String>,
    /// 网卡上只有内网 IPv6、路由器转换成公网出去时的出口地址
    pub ipv6_outbound: Option<String>,
    pub ipv4: Option<String>,
    pub nat: NatType,
    pub ports: Option<NatPorts>,
    /// 端口按顺序开时每次差多少
    pub port_step: Option<i32>,
    pub filtering: Option<NatFiltering>,
    /// 没配牵线服务器是空
    pub server: Option<ServerState>,
    /// 现在用的中继的网址
    pub relay: Option<String>,
    pub relay_connected: bool,
    pub relay_rtt_ms: Option<u64>,
    /// 开着的 VPN、代理软件（认不出名字时是个笼统的叫法）
    pub proxy: Option<String>,
    /// 它接管了上网的路：直连多半会被它挡住
    pub proxy_blocking: bool,
}

impl From<diag::Diagnosis> for NetCheck {
    fn from(d: diag::Diagnosis) -> Self {
        let nat = match d.nat {
            CoreNatKind::None => NatType::Open,
            CoreNatKind::Cone => NatType::Cone,
            CoreNatKind::Symmetric => NatType::Symmetric,
            CoreNatKind::Unknown => NatType::Unknown,
        };
        let rating = if !d.ipv6_addrs.is_empty() || d.ipv6_outbound.is_some() {
            NetRating::Good
        } else {
            match nat {
                NatType::Open | NatType::Cone => NetRating::Fair,
                NatType::Symmetric => NetRating::Poor,
                NatType::Unknown => NetRating::Unknown,
            }
        };
        Self {
            rating,
            ipv6: d.ipv6_addrs,
            ipv6_outbound: d.ipv6_outbound,
            ipv4: d.ipv4_public,
            nat,
            ports: d.port_allocation.map(|p| match p {
                PortAllocation::Same => NatPorts::Same,
                PortAllocation::Sequential { .. } => NatPorts::Sequential,
                PortAllocation::Random => NatPorts::Random,
            }),
            port_step: match d.port_allocation {
                Some(PortAllocation::Sequential { step }) => Some(step),
                _ => None,
            },
            filtering: d.filtering.map(|f| match f {
                Filtering::Open => NatFiltering::Open,
                Filtering::Address => NatFiltering::Address,
                Filtering::AddressPort => NatFiltering::AddressPort,
            }),
            server: d.server.map(Into::into),
            relay: d.relay,
            relay_connected: d.relay_connected,
            relay_rtt_ms: d.relay_latency_ms,
            proxy_blocking: d.tun_conflict.as_ref().is_some_and(|c| c.kind != TunConflictKind::TunActiveCoexisting),
            proxy: d.tun_conflict.map(|c| c.suspected_software),
        }
    }
}

#[uniffi::export]
impl P2p {
    /// 检测手机自己的网络，要几秒
    pub async fn check_network(&self) -> Result<NetCheck, P2pError> {
        let node = self.node();
        self.run(async move { Ok(diag::diagnose(&node).await.into()) }).await
    }
}
