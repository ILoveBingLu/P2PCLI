//! Peer-Assisted 好友双直连免开埠应用层加密跳板（`ALPN_HOP` + `iroh` `CustomTransport`）。
//!
//! 场景：A 与 B 均为严格对称 NAT 且均无公网转发端口，但二者都能连上信任好友 C。
//! 经 C 点击一次确认授权后，C 在应用层双向转发 A ↔ B 的 QUIC 端到端密文报文（零端口映射、零明文窥探）。

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use bytes::Bytes;
use iroh::endpoint::transports::{
    CustomEndpoint, CustomSender, CustomTransport, RecvInfo, Transmit,
};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointAddr, EndpointId, TransportAddr};
use iroh_base::CustomAddr;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tokio::time::timeout;
use tracing::{debug, info, warn};

use crate::ALPN_HOP;
use crate::host::{APPROVE_TIMEOUT, HopRequest, Host};
use crate::identity::DeviceInfo;
use crate::proto::{read_json, write_json};
use crate::store::now_secs;

/// `HopTransport` 在 iroh 多路复用中的稳定自定义传输标识。
pub const HOP_TRANSPORT_ID: u64 = 0x7032_7068_6f70_0001;

const MAX_HOP_PACKET: usize = 65535;
const INBOUND_CAP: usize = 4096;
const OUTBOUND_CAP: usize = 512;
const APPROVAL_TTL: Duration = Duration::from_secs(2 * 3600);
const DEFAULT_HOP_RATE_MBPS: u32 = 20;

/// 构造跳板自定义传输地址：`helper_id (32B) || peer_id (32B)`。
pub fn hop_addr(helper: EndpointId, peer: EndpointId) -> CustomAddr {
    let mut payload = Vec::with_capacity(64);
    payload.extend_from_slice(helper.as_bytes());
    payload.extend_from_slice(peer.as_bytes());
    CustomAddr::from((HOP_TRANSPORT_ID, payload.as_slice()))
}

/// 从跳板自定义传输地址解析出 `(helper_id, peer_id)`。
pub fn parse_hop_addr(addr: &CustomAddr) -> Option<(EndpointId, EndpointId)> {
    if addr.id() != HOP_TRANSPORT_ID {
        return None;
    }
    let data = addr.data();
    if data.len() != 64 {
        return None;
    }
    let helper_bytes: [u8; 32] = data[..32].try_into().ok()?;
    let peer_bytes: [u8; 32] = data[32..64].try_into().ok()?;
    let helper = EndpointId::from_bytes(&helper_bytes).ok()?;
    let peer = EndpointId::from_bytes(&peer_bytes).ok()?;
    Some((helper, peer))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum HopCtrl {
    OpenPair {
        target: EndpointId,
        requester_name: String,
        requester_platform: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_name: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        target_addrs: Vec<SocketAddr>,
    },
    Standby {
        name: String,
        platform: String,
    },
    InviteBridge {
        peer: EndpointId,
        helper_name: String,
    },
    Ready {
        peer: EndpointId,
    },
    Denied {
        reason: String,
    },
}

/// 控制面板展示的活跃好友跳板会话快照（仅密文转发字节数与元信息）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HopSessionView {
    pub id: u64,
    pub peer_a: String,
    pub peer_a_name: String,
    pub peer_b: String,
    pub peer_b_name: String,
    pub bytes_a_to_b: u64,
    pub bytes_b_to_a: u64,
    pub started_at: u64,
}

#[derive(Debug)]
struct HopInboundPacket {
    from: CustomAddr,
    local: CustomAddr,
    data: Bytes,
}

#[derive(Debug)]
struct HopRoute {
    route_gen: u64,
    tx: mpsc::Sender<Bytes>,
}

#[derive(Debug)]
struct HopState {
    local_id: EndpointId,
    inbound_tx: mpsc::Sender<HopInboundPacket>,
    inbound_rx: Mutex<Option<mpsc::Receiver<HopInboundPacket>>>,
    local_addrs: n0_watcher::Watchable<Vec<CustomAddr>>,
    routes: RwLock<HashMap<(EndpointId, EndpointId), HopRoute>>,
    next_gen: AtomicU64,
}

impl HopState {
    fn new(local_id: EndpointId) -> Arc<Self> {
        let (inbound_tx, inbound_rx) = mpsc::channel(INBOUND_CAP);
        Arc::new(Self {
            local_id,
            inbound_tx,
            inbound_rx: Mutex::new(Some(inbound_rx)),
            local_addrs: n0_watcher::Watchable::new(Vec::new()),
            routes: RwLock::new(HashMap::new()),
            next_gen: AtomicU64::new(1),
        })
    }

    fn install_route(&self, helper: EndpointId, peer: EndpointId) -> (u64, mpsc::Receiver<Bytes>) {
        let (tx, rx) = mpsc::channel(OUTBOUND_CAP);
        let route_gen = self.next_gen.fetch_add(1, Ordering::Relaxed);
        self.routes
            .write()
            .unwrap()
            .insert((helper, peer), HopRoute { route_gen, tx });
        self.ensure_local_addr(hop_addr(helper, self.local_id));
        (route_gen, rx)
    }

    fn remove_route_if_gen(&self, helper: EndpointId, peer: EndpointId, route_gen: u64) {
        let mut routes = self.routes.write().unwrap();
        if routes
            .get(&(helper, peer))
            .is_some_and(|r| r.route_gen == route_gen)
        {
            routes.remove(&(helper, peer));
        }
        let still_uses_helper = routes.keys().any(|(h, _)| *h == helper);
        drop(routes);
        if !still_uses_helper {
            self.remove_local_addr(&hop_addr(helper, self.local_id));
        }
    }

    fn ensure_local_addr(&self, addr: CustomAddr) {
        let mut cur = self.local_addrs.get();
        if !cur.contains(&addr) {
            cur.push(addr);
            let _ = self.local_addrs.set(cur);
        }
    }

    fn remove_local_addr(&self, addr: &CustomAddr) {
        let mut cur = self.local_addrs.get();
        let before = cur.len();
        cur.retain(|a| a != addr);
        if cur.len() != before {
            let _ = self.local_addrs.set(cur);
        }
    }
}

#[derive(Debug, Clone)]
pub struct HopTransport {
    state: Arc<HopState>,
}

impl CustomTransport for HopTransport {
    fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
        let rx = self
            .state
            .inbound_rx
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| io::Error::other("HopTransport 已经绑定过"))?;
        Ok(Box::new(HopEndpoint {
            state: self.state.clone(),
            rx,
        }))
    }
}

#[derive(Debug)]
struct HopEndpoint {
    state: Arc<HopState>,
    rx: mpsc::Receiver<HopInboundPacket>,
}

impl CustomEndpoint for HopEndpoint {
    fn watch_local_addrs(&self) -> n0_watcher::Direct<Vec<CustomAddr>> {
        self.state.local_addrs.watch()
    }

    fn create_sender(&self) -> Arc<dyn CustomSender> {
        Arc::new(HopSender {
            state: self.state.clone(),
        })
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context,
        bufs: &mut [io::IoSliceMut<'_>],
        metas: &mut [noq_udp::RecvMeta],
        recv_infos: &mut [RecvInfo],
    ) -> Poll<io::Result<usize>> {
        let n = bufs.len();
        if n == 0 {
            return Poll::Ready(Ok(0));
        }
        loop {
            let mut packets = Vec::new();
            match self.rx.poll_recv_many(cx, &mut packets, n) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(0) => return Poll::Pending,
                Poll::Ready(_) => {}
            }
            let mut count = 0;
            for packet in packets {
                if count >= n {
                    break;
                }
                if bufs[count].len() < packet.data.len() {
                    continue;
                }
                bufs[count][..packet.data.len()].copy_from_slice(&packet.data);
                recv_infos[count] = RecvInfo::new(packet.from, Some(packet.local));
                metas[count].len = packet.data.len();
                metas[count].stride = packet.data.len();
                count += 1;
            }
            if count > 0 {
                return Poll::Ready(Ok(count));
            }
        }
    }

    fn max_transmit_segments(&self) -> NonZeroUsize {
        NonZeroUsize::MIN
    }
}

#[derive(Debug)]
struct HopSender {
    state: Arc<HopState>,
}

impl CustomSender for HopSender {
    fn is_valid_send_addr(&self, addr: &CustomAddr) -> bool {
        addr.id() == HOP_TRANSPORT_ID
    }

    fn poll_send(
        &self,
        _cx: &mut Context,
        dst: &CustomAddr,
        _src: Option<&CustomAddr>,
        transmit: &Transmit<'_>,
    ) -> Poll<io::Result<()>> {
        let Some((helper, peer)) = parse_hop_addr(dst) else {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "跳板目标地址无效",
            )));
        };
        let tx = {
            let routes = self.state.routes.read().unwrap();
            routes.get(&(helper, peer)).map(|r| r.tx.clone())
        };
        let Some(tx) = tx else {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "跳板通道尚未建立或已断开",
            )));
        };

        let segment = transmit
            .segment_size
            .unwrap_or(transmit.contents.len())
            .max(1);
        for chunk in transmit.contents.chunks(segment) {
            if chunk.len() > MAX_HOP_PACKET {
                continue;
            }
            match tx.try_send(Bytes::copy_from_slice(chunk)) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Closed(_)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "跳板发送队列已关闭",
                    )));
                }
            }
        }
        Poll::Ready(Ok(()))
    }
}

/// 调用方持有的跳板句柄，销毁时自动停止底层发送/接收泵。
pub struct HopTunnelHandle {
    helper: EndpointId,
    peer: EndpointId,
    route_gen: u64,
    state: Arc<HopState>,
    stop: Arc<tokio::sync::Notify>,
}

impl Drop for HopTunnelHandle {
    fn drop(&mut self) {
        self.stop.notify_waiters();
        self.state
            .remove_route_if_gen(self.helper, self.peer, self.route_gen);
    }
}

struct StandbyPeer {
    conn: Connection,
    name: String,
    #[allow(dead_code)]
    platform: String,
}

struct ActiveHopSession {
    id: u64,
    peer_a: EndpointId,
    peer_a_name: String,
    peer_b: EndpointId,
    peer_b_name: String,
    bytes_a_to_b: Arc<AtomicU64>,
    bytes_b_to_a: Arc<AtomicU64>,
    started_at: u64,
    cancel: Arc<tokio::sync::Notify>,
}

fn format_hop_connect_err(prefix: &str, err: impl std::fmt::Display) -> anyhow::Error {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower.contains("alpn")
        || lower.contains("application closed")
        || lower.contains("connection refused")
        || lower.contains("unsupported")
    {
        anyhow!("{prefix}：{msg}（对方可能使用的是旧版本 P2PCLI，尚不支持好友加密跳板）")
    } else {
        anyhow!("{prefix}：{msg}")
    }
}

/// 好友双直连免开埠跳板管理器（既可作为发起端 A / 接收端 B，也可作为中间好友跳板 C）。
pub struct HopManager {
    state: Arc<HopState>,
    /// 本机作为 B 登记在各中间好友 C 上的待命连接
    standby_outgoing: Mutex<HashMap<EndpointId, (Connection, tokio::task::JoinHandle<()>)>>,
    /// 本机作为 A 复用到各中间好友 C 的控制连接
    helper_conns: tokio::sync::Mutex<HashMap<EndpointId, Connection>>,
    /// 本机作为 C 收到来自好友 B 的待命连接
    standby_incoming: Mutex<HashMap<EndpointId, StandbyPeer>>,
    /// 本机作为 C 的“一键同意”配对授权缓存（键为有序二元组 `(min, max)`）
    approved_pairs: Mutex<HashMap<(EndpointId, EndpointId), Instant>>,
    /// 同一对好友并发发起时合并为一次确认弹窗
    pair_locks: Mutex<HashMap<(EndpointId, EndpointId), Arc<tokio::sync::Mutex<()>>>>,
    /// 本机作为 C 正在转发的加密跳板会话
    active_sessions: Mutex<HashMap<u64, ActiveHopSession>>,
    next_session_id: AtomicU64,
    rate_limit_mbps: AtomicU64,
    forward_tap: RwLock<Option<Arc<dyn Fn(&[u8]) + Send + Sync>>>,
}

impl HopManager {
    pub fn new(local_id: EndpointId) -> Arc<Self> {
        Arc::new(Self {
            state: HopState::new(local_id),
            standby_outgoing: Mutex::new(HashMap::new()),
            helper_conns: tokio::sync::Mutex::new(HashMap::new()),
            standby_incoming: Mutex::new(HashMap::new()),
            approved_pairs: Mutex::new(HashMap::new()),
            pair_locks: Mutex::new(HashMap::new()),
            active_sessions: Mutex::new(HashMap::new()),
            next_session_id: AtomicU64::new(1),
            rate_limit_mbps: AtomicU64::new(u64::from(DEFAULT_HOP_RATE_MBPS)),
            forward_tap: RwLock::new(None),
        })
    }

    pub fn transport(&self) -> Arc<dyn CustomTransport> {
        Arc::new(HopTransport {
            state: self.state.clone(),
        })
    }

    #[doc(hidden)]
    pub fn set_forward_tap(&self, tap: Option<Arc<dyn Fn(&[u8]) + Send + Sync>>) {
        *self.forward_tap.write().unwrap() = tap;
    }

    pub fn set_rate_limit_mbps(&self, mbps: u32) {
        self.rate_limit_mbps
            .store(u64::from(mbps.clamp(1, 200)), Ordering::Relaxed);
    }

    pub fn sessions(&self) -> Vec<HopSessionView> {
        let mut list: Vec<HopSessionView> = self
            .active_sessions
            .lock()
            .unwrap()
            .values()
            .map(|s| HopSessionView {
                id: s.id,
                peer_a: s.peer_a.to_string(),
                peer_a_name: s.peer_a_name.clone(),
                peer_b: s.peer_b.to_string(),
                peer_b_name: s.peer_b_name.clone(),
                bytes_a_to_b: s.bytes_a_to_b.load(Ordering::Relaxed),
                bytes_b_to_a: s.bytes_b_to_a.load(Ordering::Relaxed),
                started_at: s.started_at,
            })
            .collect();
        list.sort_by_key(|s| s.id);
        list
    }

    pub fn stop_session(&self, session_id: u64) -> bool {
        if let Some(entry) = self.active_sessions.lock().unwrap().remove(&session_id) {
            entry.cancel.notify_waiters();
            true
        } else {
            false
        }
    }

    pub fn shutdown(&self) {
        for (_, (conn, handle)) in self.standby_outgoing.lock().unwrap().drain() {
            handle.abort();
            conn.close(0u32.into(), b"shutdown");
        }
        for (_, session) in self.active_sessions.lock().unwrap().drain() {
            session.cancel.notify_waiters();
        }
        self.standby_incoming.lock().unwrap().clear();
        self.approved_pairs.lock().unwrap().clear();
    }

    /// 供被控端 B 调用：主动连上信任好友 C 并保持一条 `ALPN_HOP` 待命通道，
    /// 即使 B 位于严格对称 NAT 后且无公网端口，也可让 C 随时把对称 NAT 好友 A 桥接进来。
    pub async fn register_standby(
        self: &Arc<Self>,
        endpoint: &Endpoint,
        helper: EndpointAddr,
        me: &DeviceInfo,
    ) -> Result<()> {
        let helper_id = helper.id;
        if helper_id == self.state.local_id {
            bail!("不能将本机登记为自己的跳板待命节点");
        }
        let conn = timeout(Duration::from_secs(15), endpoint.connect(helper, ALPN_HOP))
            .await
            .map_err(|_| anyhow!("连接跳板好友超时"))?
            .map_err(|e| format_hop_connect_err("连接跳板好友失败", e))?;
        let (mut send, mut recv) = conn.open_bi().await?;
        write_json(
            &mut send,
            &HopCtrl::Standby {
                name: me.name.clone(),
                platform: me.platform.clone(),
            },
        )
        .await?;
        match timeout(Duration::from_secs(10), read_json::<_, HopCtrl>(&mut recv))
            .await
            .map_err(|_| anyhow!("等待跳板好友确认待命超时"))??
        {
            HopCtrl::Ready { .. } => {}
            HopCtrl::Denied { reason } => bail!("{reason}"),
            other => bail!("跳板好友返回意外响应：{other:?}"),
        }

        let this = self.clone();
        let conn_bg = conn.clone();
        let handle = tokio::spawn(async move {
            let _keep_ctrl = (send, recv);
            loop {
                match conn_bg.accept_bi().await {
                    Ok((mut b_send, mut b_recv)) => {
                        let this = this.clone();
                        tokio::spawn(async move {
                            let Some(HopCtrl::InviteBridge { peer, .. }) =
                                timeout(Duration::from_secs(10), read_json::<_, HopCtrl>(&mut b_recv))
                                    .await
                                    .ok()
                                    .and_then(Result::ok)
                            else {
                                return;
                            };
                            let (route_gen, out_rx) = this.state.install_route(helper_id, peer);
                            if write_json(&mut b_send, &HopCtrl::Ready { peer }).await.is_err() {
                                this.state.remove_route_if_gen(helper_id, peer, route_gen);
                                return;
                            }
                            let stop = Arc::new(tokio::sync::Notify::new());
                            pump_peer_stream(
                                this.state.clone(),
                                helper_id,
                                peer,
                                route_gen,
                                b_send,
                                b_recv,
                                out_rx,
                                stop,
                            )
                            .await;
                        });
                    }
                    Err(_) => break,
                }
            }
            this.standby_outgoing.lock().unwrap().remove(&helper_id);
        });

        if let Some((old_conn, old_handle)) = self
            .standby_outgoing
            .lock()
            .unwrap()
            .insert(helper_id, (conn, handle))
        {
            old_handle.abort();
            old_conn.close(0u32.into(), b"replaced");
        }
        Ok(())
    }

    /// 供发起端 A 调用：经信任好友 C 打开到目标设备 B 的应用层加密跳板管道。
    pub async fn open_tunnel(
        self: &Arc<Self>,
        endpoint: &Endpoint,
        helper: EndpointAddr,
        target: EndpointId,
        target_addrs: Vec<SocketAddr>,
        me: &DeviceInfo,
        target_name: Option<String>,
    ) -> Result<HopTunnelHandle> {
        let helper_id = helper.id;
        if helper_id == self.state.local_id {
            bail!("不能将自己作为跳板中转");
        }
        if target == self.state.local_id {
            bail!("不能通过跳板连接本机自己");
        }

        let (mut send, mut recv) = {
            let mut conns = self.helper_conns.lock().await;
            let reused = conns
                .get(&helper_id)
                .filter(|c| c.close_reason().is_none())
                .cloned();
            if let Some(c) = reused {
                match c.open_bi().await {
                    Ok(streams) => streams,
                    Err(_) => {
                        conns.remove(&helper_id);
                        let fresh = timeout(Duration::from_secs(15), endpoint.connect(helper, ALPN_HOP))
                            .await
                            .map_err(|_| anyhow!("连接跳板好友超时"))?
                            .map_err(|e| format_hop_connect_err("连接跳板好友失败", e))?;
                        let streams = fresh.open_bi().await?;
                        conns.insert(helper_id, fresh);
                        streams
                    }
                }
            } else {
                let fresh = timeout(Duration::from_secs(15), endpoint.connect(helper, ALPN_HOP))
                    .await
                    .map_err(|_| anyhow!("连接跳板好友超时"))?
                    .map_err(|e| format_hop_connect_err("连接跳板好友失败", e))?;
                let streams = fresh.open_bi().await?;
                conns.insert(helper_id, fresh);
                streams
            }
        };
        write_json(
            &mut send,
            &HopCtrl::OpenPair {
                target,
                requester_name: me.name.clone(),
                requester_platform: me.platform.clone(),
                target_name,
                target_addrs,
            },
        )
        .await?;

        match timeout(APPROVE_TIMEOUT + Duration::from_secs(15), read_json::<_, HopCtrl>(&mut recv))
            .await
            .map_err(|_| anyhow!("等待跳板好友同意超时"))??
        {
            HopCtrl::Ready { .. } => {}
            HopCtrl::Denied { reason } => bail!("{reason}"),
            other => bail!("跳板好友返回意外响应：{other:?}"),
        }

        let (route_gen, out_rx) = self.state.install_route(helper_id, target);
        let stop = Arc::new(tokio::sync::Notify::new());
        let state_bg = self.state.clone();
        let stop_bg = stop.clone();
        tokio::spawn(async move {
            pump_peer_stream(state_bg, helper_id, target, route_gen, send, recv, out_rx, stop_bg).await;
        });

        Ok(HopTunnelHandle {
            helper: helper_id,
            peer: target,
            route_gen,
            state: self.state.clone(),
            stop,
        })
    }

    /// 处理收到的 `ALPN_HOP` 入站连接（可能是好友 B 待命、好友 A 请求跳板，或好友 C 直接邀约桥接）。
    pub async fn handle_incoming(
        self: Arc<Self>,
        conn: Connection,
        host: Arc<Host>,
        endpoint: Endpoint,
    ) {
        let peer_id = conn.remote_id();
        while let Ok((send, recv)) = conn.accept_bi().await {
            let this = self.clone();
            let conn = conn.clone();
            let host = host.clone();
            let endpoint = endpoint.clone();
            tokio::spawn(async move {
                this.handle_stream(conn, peer_id, host, endpoint, send, recv).await;
            });
        }
    }

    async fn handle_stream(
        self: Arc<Self>,
        conn: Connection,
        peer_id: EndpointId,
        host: Arc<Host>,
        endpoint: Endpoint,
        mut send: SendStream,
        mut recv: RecvStream,
    ) {
        let ctrl: HopCtrl = match timeout(Duration::from_secs(10), read_json(&mut recv)).await {
            Ok(Ok(c)) => c,
            _ => return,
        };
        match ctrl {
            HopCtrl::Standby { name, platform } => {
                if !host.is_hop_peer_trusted(&peer_id) {
                    let _ = write_json(
                        &mut send,
                        &HopCtrl::Denied {
                            reason: "仅信任好友可登记为跳板待命设备".into(),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
                let stable = conn.stable_id();
                self.standby_incoming.lock().unwrap().insert(
                    peer_id,
                    StandbyPeer {
                        conn: conn.clone(),
                        name: name.clone(),
                        platform,
                    },
                );
                if write_json(&mut send, &HopCtrl::Ready { peer: peer_id })
                    .await
                    .is_err()
                {
                    return;
                }
                info!(peer = %peer_id.fmt_short(), %name, "好友已登记跳板待命");
                let mut sink = [0u8; 16];
                tokio::select! {
                    _ = recv.read(&mut sink) => {}
                    _ = conn.closed() => {}
                }
                let mut map = self.standby_incoming.lock().unwrap();
                if map.get(&peer_id).is_some_and(|p| p.conn.stable_id() == stable) {
                    map.remove(&peer_id);
                }
            }
            HopCtrl::InviteBridge { peer, .. } => {
                // C 主动直拨 B 的场景
                if !host.is_hop_peer_trusted(&peer_id) {
                    let _ = write_json(
                        &mut send,
                        &HopCtrl::Denied {
                            reason: "拒绝未信任的跳板请求".into(),
                        },
                    )
                    .await;
                    let _ = send.finish();
                    return;
                }
                let (route_gen, out_rx) = self.state.install_route(peer_id, peer);
                if write_json(&mut send, &HopCtrl::Ready { peer }).await.is_err() {
                    self.state.remove_route_if_gen(peer_id, peer, route_gen);
                    return;
                }
                let stop = Arc::new(tokio::sync::Notify::new());
                pump_peer_stream(self.state.clone(), peer_id, peer, route_gen, send, recv, out_rx, stop).await;
            }
            HopCtrl::OpenPair {
                target,
                requester_name,
                requester_platform,
                target_name,
                target_addrs,
            } => {
                match self
                    .prepare_open_pair(
                        conn,
                        peer_id,
                        target,
                        requester_name,
                        requester_platform,
                        target_name,
                        target_addrs,
                        host,
                        endpoint,
                        &mut send,
                    )
                    .await
                {
                    Ok(prepared) => {
                        let (b_send, b_recv, session_id, a2b, b2a, cancel, tap, rate_bps) = prepared;
                        forward_hop_pair(send, recv, b_send, b_recv, a2b, b2a, cancel.clone(), tap, rate_bps).await;
                        self.active_sessions.lock().unwrap().remove(&session_id);
                    }
                    Err(reason) => {
                        let _ = write_json(&mut send, &HopCtrl::Denied { reason }).await;
                        let _ = send.finish();
                    }
                }
            }
            HopCtrl::Ready { .. } | HopCtrl::Denied { .. } => {}
        }
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    async fn prepare_open_pair(
        self: &Arc<Self>,
        conn_a: Connection,
        peer_a: EndpointId,
        peer_b: EndpointId,
        requester_name: String,
        requester_platform: String,
        target_name: Option<String>,
        target_addrs: Vec<SocketAddr>,
        host: Arc<Host>,
        endpoint: Endpoint,
        a_send: &mut SendStream,
    ) -> std::result::Result<
        (
            SendStream,
            RecvStream,
            u64,
            Arc<AtomicU64>,
            Arc<AtomicU64>,
            Arc<tokio::sync::Notify>,
            Option<Arc<dyn Fn(&[u8]) + Send + Sync>>,
            u64,
        ),
        String,
    > {
        if !host.is_hop_peer_trusted(&peer_a) {
            return Err("仅允许受信/已配对好友发起加密跳板".into());
        }
        let target_in_standby = self.standby_incoming.lock().unwrap().contains_key(&peer_b);
        if !host.is_hop_peer_trusted(&peer_b) && !target_in_standby {
            return Err("目标设备不在本机好友信任名单内".into());
        }
        if peer_a == peer_b {
            return Err("跳板两端不能是同一台设备".into());
        }

        let resolved_a_name = host
            .known_device(&peer_a.to_string())
            .map(|d| d.name)
            .unwrap_or_else(|| requester_name.clone());
        let resolved_b_name = target_name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.standby_incoming
                    .lock()
                    .unwrap()
                    .get(&peer_b)
                    .map(|p| p.name.clone())
            })
            .or_else(|| host.known_device(&peer_b.to_string()).map(|d| d.name))
            .unwrap_or_else(|| peer_b.fmt_short().to_string());

        let pair_key = canonical_pair(peer_a, peer_b);
        let pair_lock = {
            let mut locks = self.pair_locks.lock().unwrap();
            locks
                .entry(pair_key)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        {
            let _guard = pair_lock.lock().await;
            let cached_ok = {
                let mut approved = self.approved_pairs.lock().unwrap();
                approved.retain(|_, exp| *exp > Instant::now());
                approved.contains_key(&pair_key)
            };
            if !cached_ok {
                let ok = host
                    .ask_hop(
                        HopRequest {
                            id: 0,
                            requester: peer_a.to_string(),
                            requester_name: resolved_a_name.clone(),
                            requester_platform,
                            target: peer_b.to_string(),
                            target_name: resolved_b_name.clone(),
                        },
                        &conn_a,
                    )
                    .await;
                if !ok {
                    return Err("好友拒绝或未响应本次加密跳板请求".into());
                }
                self.approved_pairs
                    .lock()
                    .unwrap()
                    .insert(pair_key, Instant::now() + APPROVAL_TTL);
            }
        }

        let helper_name = self.state.local_id.fmt_short().to_string();
        let (mut b_send, mut b_recv) = self
            .open_bridge_to_target(&endpoint, peer_b, &target_addrs)
            .await?;

        write_json(
            &mut b_send,
            &HopCtrl::InviteBridge {
                peer: peer_a,
                helper_name,
            },
        )
        .await
        .map_err(|e| format!("向目标好友发起跳板桥接失败：{e}"))?;
        match timeout(Duration::from_secs(10), read_json::<_, HopCtrl>(&mut b_recv))
            .await
            .map_err(|_| "目标好友响应跳板桥接超时".to_string())?
            .map_err(|e| format!("读取目标好友跳板响应失败：{e}"))?
        {
            HopCtrl::Ready { .. } => {}
            HopCtrl::Denied { reason } => return Err(reason),
            other => return Err(format!("目标好友返回意外响应：{other:?}")),
        }

        write_json(a_send, &HopCtrl::Ready { peer: peer_b })
            .await
            .map_err(|e| format!("回传跳板就绪状态失败：{e}"))?;

        let session_id = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let bytes_a_to_b = Arc::new(AtomicU64::new(0));
        let bytes_b_to_a = Arc::new(AtomicU64::new(0));
        let cancel = Arc::new(tokio::sync::Notify::new());

        self.active_sessions.lock().unwrap().insert(
            session_id,
            ActiveHopSession {
                id: session_id,
                peer_a,
                peer_a_name: resolved_a_name.clone(),
                peer_b,
                peer_b_name: resolved_b_name.clone(),
                bytes_a_to_b: bytes_a_to_b.clone(),
                bytes_b_to_a: bytes_b_to_a.clone(),
                started_at: now_secs(),
                cancel: cancel.clone(),
            },
        );

        info!(
            session_id,
            a = %resolved_a_name,
            b = %resolved_b_name,
            "好友加密跳板已建立（应用层零窥探密文转发）"
        );

        let tap = self.forward_tap.read().unwrap().clone();
        let rate_bps = self
            .rate_limit_mbps
            .load(Ordering::Relaxed)
            .saturating_mul(125_000)
            .max(125_000);

        Ok((
            b_send,
            b_recv,
            session_id,
            bytes_a_to_b,
            bytes_b_to_a,
            cancel,
            tap,
            rate_bps,
        ))
    }

    async fn open_bridge_to_target(
        &self,
        endpoint: &Endpoint,
        peer_b: EndpointId,
        target_addrs: &[SocketAddr],
    ) -> std::result::Result<(SendStream, RecvStream), String> {
        let standby_conn = self
            .standby_incoming
            .lock()
            .unwrap()
            .get(&peer_b)
            .filter(|p| p.conn.close_reason().is_none())
            .map(|p| p.conn.clone());

        if let Some(conn_b) = standby_conn {
            match conn_b.open_bi().await {
                Ok(streams) => return Ok(streams),
                Err(e) => {
                    debug!(peer = %peer_b.fmt_short(), "待命连接已失效：{e}");
                    self.standby_incoming.lock().unwrap().remove(&peer_b);
                }
            }
        }

        if target_addrs.is_empty() {
            return Err("目标好友未登记跳板待命，且当前无可用直连地址".into());
        }

        let addr = EndpointAddr::from_parts(
            peer_b,
            target_addrs.iter().copied().map(TransportAddr::Ip),
        );
        let conn_b = timeout(Duration::from_secs(8), endpoint.connect(addr, ALPN_HOP))
            .await
            .map_err(|_| "直连目标好友打开跳板超时".to_string())?
            .map_err(|e| format_hop_connect_err("直连目标好友打开跳板失败", e).to_string())?;
        conn_b
            .open_bi()
            .await
            .map_err(|e| format!("在目标好友跳板连接开流失败：{e}"))
    }
}

fn canonical_pair(a: EndpointId, b: EndpointId) -> (EndpointId, EndpointId) {
    if a <= b { (a, b) } else { (b, a) }
}

struct HopRateLimiter {
    bytes_per_sec: f64,
    burst_bytes: f64,
    tokens: f64,
    last: Instant,
}

impl HopRateLimiter {
    fn new(bytes_per_sec: u64) -> Self {
        let rate = (bytes_per_sec as f64).max(125_000.0);
        let burst = (rate * 0.5).max(256.0 * 1024.0);
        Self {
            bytes_per_sec: rate,
            burst_bytes: burst,
            tokens: burst,
            last: Instant::now(),
        }
    }

    async fn consume(&mut self, bytes: usize) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.bytes_per_sec).min(self.burst_bytes);
        self.tokens -= bytes as f64;
        if self.tokens < 0.0 {
            let wait = Duration::from_secs_f64((-self.tokens) / self.bytes_per_sec);
            tokio::time::sleep(wait.min(Duration::from_millis(250))).await;
        }
    }
}

async fn write_hop_packet(send: &mut SendStream, buf: &mut Vec<u8>, data: &[u8]) -> Result<()> {
    if data.len() > MAX_HOP_PACKET {
        bail!("跳板单包超长：{} 字节", data.len());
    }
    buf.clear();
    buf.extend_from_slice(&(data.len() as u16).to_be_bytes());
    buf.extend_from_slice(data);
    send.write_all(buf).await?;
    Ok(())
}

async fn read_hop_packet(recv: &mut RecvStream, out: &mut Vec<u8>) -> Result<Option<Bytes>> {
    let mut len_buf = [0u8; 2];
    match recv.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if matches!(e, iroh::endpoint::ReadExactError::FinishedEarly(0)) => {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    let len = u16::from_be_bytes(len_buf) as usize;
    if len == 0 {
        return Ok(Some(Bytes::new()));
    }
    out.resize(len, 0);
    recv.read_exact(&mut out[..len]).await?;
    Ok(Some(Bytes::copy_from_slice(&out[..len])))
}

#[allow(clippy::too_many_arguments)]
async fn pump_peer_stream(
    state: Arc<HopState>,
    helper: EndpointId,
    peer: EndpointId,
    route_gen: u64,
    mut send: SendStream,
    mut recv: RecvStream,
    mut out_rx: mpsc::Receiver<Bytes>,
    stop: Arc<tokio::sync::Notify>,
) {
    let from_addr = hop_addr(helper, peer);
    let local_addr = hop_addr(helper, state.local_id);

    let send_fut = async {
        let mut scratch = Vec::with_capacity(2048);
        while let Some(pkt) = out_rx.recv().await {
            if write_hop_packet(&mut send, &mut scratch, &pkt).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    };

    let recv_fut = async {
        let mut scratch = Vec::with_capacity(2048);
        while let Ok(Some(pkt)) = read_hop_packet(&mut recv, &mut scratch).await {
            if state
                .inbound_tx
                .send(HopInboundPacket {
                    from: from_addr.clone(),
                    local: local_addr.clone(),
                    data: pkt,
                })
                .await
                .is_err()
            {
                break;
            }
        }
    };

    tokio::select! {
        _ = send_fut => {}
        _ = recv_fut => {}
        _ = stop.notified() => {}
    }
    state.remove_route_if_gen(helper, peer, route_gen);
}

#[allow(clippy::too_many_arguments)]
async fn forward_hop_pair(
    mut a_send: SendStream,
    mut a_recv: RecvStream,
    mut b_send: SendStream,
    mut b_recv: RecvStream,
    a2b_bytes: Arc<AtomicU64>,
    b2a_bytes: Arc<AtomicU64>,
    cancel: Arc<tokio::sync::Notify>,
    tap: Option<Arc<dyn Fn(&[u8]) + Send + Sync>>,
    rate_bps: u64,
) {
    let tap_a = tap.clone();
    let a_to_b = async {
        let mut rbuf = Vec::with_capacity(2048);
        let mut wbuf = Vec::with_capacity(2048);
        let mut limiter = HopRateLimiter::new(rate_bps);
        while let Ok(Some(pkt)) = read_hop_packet(&mut a_recv, &mut rbuf).await {
            limiter.consume(pkt.len()).await;
            if let Some(ref cb) = tap_a {
                cb(&pkt);
            }
            let len = pkt.len() as u64;
            if write_hop_packet(&mut b_send, &mut wbuf, &pkt).await.is_err() {
                break;
            }
            a2b_bytes.fetch_add(len, Ordering::Relaxed);
        }
        let _ = b_send.finish();
    };

    let b_to_a = async {
        let mut rbuf = Vec::with_capacity(2048);
        let mut wbuf = Vec::with_capacity(2048);
        let mut limiter = HopRateLimiter::new(rate_bps);
        while let Ok(Some(pkt)) = read_hop_packet(&mut b_recv, &mut rbuf).await {
            limiter.consume(pkt.len()).await;
            if let Some(ref cb) = tap {
                cb(&pkt);
            }
            let len = pkt.len() as u64;
            if write_hop_packet(&mut a_send, &mut wbuf, &pkt).await.is_err() {
                break;
            }
            b2a_bytes.fetch_add(len, Ordering::Relaxed);
        }
        let _ = a_send.finish();
    };

    tokio::select! {
        _ = async { tokio::join!(a_to_b, b_to_a) } => {}
        _ = cancel.notified() => {
            warn!("好友跳板会话被控制端手动终止");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn hop_addr_roundtrip_and_invalid_reject() {
        let helper = SecretKey::generate().public();
        let peer = SecretKey::generate().public();
        let addr = hop_addr(helper, peer);
        assert_eq!(addr.id(), HOP_TRANSPORT_ID);
        assert_eq!(parse_hop_addr(&addr), Some((helper, peer)));

        let wrong_id = CustomAddr::from((0x1234, &[0u8; 64][..]));
        assert_eq!(parse_hop_addr(&wrong_id), None);

        let wrong_len = CustomAddr::from((HOP_TRANSPORT_ID, &[1u8; 12][..]));
        assert_eq!(parse_hop_addr(&wrong_len), None);
    }

    #[test]
    fn hop_state_route_generation_prevents_stale_removal() {
        let local = SecretKey::generate().public();
        let helper = SecretKey::generate().public();
        let peer = SecretKey::generate().public();
        let state = HopState::new(local);

        let (gen1, _rx1) = state.install_route(helper, peer);
        let (gen2, _rx2) = state.install_route(helper, peer);
        assert_ne!(gen1, gen2);
        assert_eq!(state.local_addrs.get(), vec![hop_addr(helper, local)]);

        // 旧一代关闭不应误删新一代路由
        state.remove_route_if_gen(helper, peer, gen1);
        assert!(state.routes.read().unwrap().contains_key(&(helper, peer)));
        assert_eq!(state.local_addrs.get(), vec![hop_addr(helper, local)]);

        state.remove_route_if_gen(helper, peer, gen2);
        assert!(!state.routes.read().unwrap().contains_key(&(helper, peer)));
        assert!(state.local_addrs.get().is_empty());
    }
}

