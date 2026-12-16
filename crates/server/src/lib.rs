//! 牵线服务器：给设备发 9 位设备码，记谁在线、在哪，按设备码查；
//! 两边都有公网 IPv6 时替连接方叫被连方同时发包。终端数据不经过这里。
//!
//! 同时开两个入口：UDP（iroh）和 WebSocket（见 p2pcli_core::rdv_ws），
//! 两边登记的设备在同一张表里，能互相查到。

pub mod geo;
pub mod stun;

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl, SecretKey};
use p2pcli_core::ALPN_RDV;
use futures_util::{SinkExt, StreamExt};
use p2pcli_core::proto::{read_json, write_json};
use p2pcli_core::rdv_ws::{AUTH_HEADER, WsFrame, verify_auth};
use p2pcli_core::rendezvous::{RdvPush, RdvRequest, RdvResponse, normalize_code};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use p2pcli_core::store::now_secs;
use rusqlite::{Connection as Db, OptionalExtension, params};
use tracing::{debug, info, warn};

pub mod push;
pub mod relay;
pub mod rescue;
pub mod turn;

/// 每台设备每分钟最多查几次设备码（含请求发包），防被人挨个试
const LOOKUPS_PER_MINUTE: usize = 20;
/// 转给被连方的地址最多几个
const MAX_PUNCH_ADDRS: usize = 6;

/// 一台在线设备连上来的那条通道
#[derive(Clone)]
enum Peer {
    Quic(Connection),
    Ws {
        id: u64,
        tx: mpsc::UnboundedSender<String>,
        peer_addr: Option<SocketAddr>,
    },
}

impl Peer {
    fn same(&self, other: &Peer) -> bool {
        match (self, other) {
            (Peer::Quic(a), Peer::Quic(b)) => a.stable_id() == b.stable_id(),
            (Peer::Ws { id: a, .. }, Peer::Ws { id: b, .. }) => a == b,
            _ => false,
        }
    }

    async fn push(&self, push: &RdvPush) -> Result<()> {
        match self {
            Peer::Quic(conn) => {
                let mut s = conn.open_uni().await?;
                write_json(&mut s, push).await?;
                s.finish()?;
            }
            Peer::Ws { tx, .. } => {
                let frame = WsFrame {
                    push: Some(push.clone()),
                    ..Default::default()
                };
                tx.send(serde_json::to_string(&frame)?)
                    .map_err(|_| anyhow::anyhow!("对方连接已断开"))?;
            }
        }
        Ok(())
    }
}

struct Online {
    peer: Peer,
    addr: Option<EndpointAddr>,
}

static NEXT_WS_ID: AtomicU64 = AtomicU64::new(1);

pub struct State {
    db: Mutex<Db>,
    online: Mutex<HashMap<EndpointId, Online>>,
    lookups: Mutex<HashMap<EndpointId, VecDeque<Instant>>>,
    /// 推送转发（`POST /v1/push`），没设就回 503
    push: OnceLock<Arc<push::PushService>>,
    /// IP 归属地库，没装是空的，见 [`geo`]
    geo: OnceLock<geo::Geo>,
    /// 发 TURN 临时凭据，没配是空的，见 [`turn`]
    turn: OnceLock<Arc<turn::TurnIssuer>>,
}

impl State {
    pub fn open(db_path: &Path) -> Result<Arc<Self>> {
        let db = Db::open(db_path).context("打开设备库失败")?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS devices (
                 endpoint_id TEXT PRIMARY KEY,
                 code TEXT NOT NULL UNIQUE,
                 name TEXT NOT NULL,
                 platform TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 last_seen INTEGER NOT NULL
             );",
        )?;
        Ok(Arc::new(Self {
            db: Mutex::new(db),
            online: Mutex::new(HashMap::new()),
            lookups: Mutex::new(HashMap::new()),
            push: OnceLock::new(),
            geo: OnceLock::new(),
            turn: OnceLock::new(),
        }))
    }

    /// 开推送转发，只能设一次
    pub fn set_push(&self, svc: Arc<push::PushService>) {
        let _ = self.push.set(svc);
    }

    /// 装上 IP 归属地库，设备就能查自己大概在哪个城市
    pub fn set_geo(&self, geo: geo::Geo) {
        let _ = self.geo.set(geo);
    }

    /// 开 TURN 凭据发放，只能设一次
    pub fn set_turn(&self, turn: Arc<turn::TurnIssuer>) {
        let _ = self.turn.set(turn);
    }
}

/// 起服务器的 iroh 节点；IPv6 端口绑不上就只用 IPv4
pub async fn bind(key: SecretKey, port: u16, relays: Vec<RelayUrl>) -> Result<Endpoint> {
    let base = || {
        let b = Endpoint::builder(presets::N0)
            .secret_key(key.clone())
            .alpns(vec![ALPN_RDV.to_vec()]);
        if relays.is_empty() {
            b
        } else {
            b.relay_mode(iroh::RelayMode::custom(relays.clone()))
        }
    };
    let dual = base()
        .bind_addr(format!("0.0.0.0:{port}").as_str())?
        .bind_addr(format!("[::]:{port}").as_str())?
        .bind()
        .await;
    match dual {
        Ok(ep) => Ok(ep),
        Err(e) => {
            warn!("IPv6 端口绑不上（{e}），只用 IPv4");
            Ok(base()
                .bind_addr(format!("0.0.0.0:{port}").as_str())?
                .bind()
                .await?)
        }
    }
}

/// 一直接收设备连接，直到节点关闭
pub async fn serve(endpoint: Endpoint, state: Arc<State>) {
    while let Some(incoming) = endpoint.accept().await {
        let state = state.clone();
        tokio::spawn(async move {
            let conn = match incoming.accept() {
                Ok(a) => match a.await {
                    Ok(c) => c,
                    Err(e) => return debug!("握手失败：{e}"),
                },
                Err(e) => return debug!("拒收：{e}"),
            };
            if conn.alpn() == ALPN_RDV {
                serve_device(state, conn).await;
            }
        });
    }
}

async fn serve_device(state: Arc<State>, conn: Connection) {
    let remote = conn.remote_id();
    let me = Peer::Quic(conn.clone());
    debug!(remote = %remote.fmt_short(), "设备连上（UDP）");
    loop {
        let (mut send, mut recv) = match conn.accept_bi().await {
            Ok(s) => s,
            Err(_) => break,
        };
        let req: RdvRequest = match read_json(&mut recv).await {
            Ok(r) => r,
            Err(e) => {
                debug!("请求格式不对：{e:#}");
                continue;
            }
        };
        let resp = handle(&state, remote, &me, req).await.unwrap_or_else(|e| {
            warn!("处理请求出错：{e:#}");
            RdvResponse::Error {
                message: "服务器出错".into(),
            }
        });
        let _ = write_json(&mut send, &resp).await;
        let _ = send.finish();
    }
    gone(&state, remote, &me);
}

/// 设备断开：同一台设备可能已经换了新连接，只删自己这条
fn gone(state: &State, remote: EndpointId, me: &Peer) {
    let mut online = state.online.lock().unwrap();
    if online.get(&remote).is_some_and(|o| o.peer.same(me)) {
        online.remove(&remote);
        info!(remote = %remote.fmt_short(), "设备离线");
    }
}

/// WebSocket 与浏览器临时救援入口：明文 ws/http，对外的 TLS 交给前面的反向代理或 Cloudflare
pub async fn serve_ws(listener: TcpListener, state: Arc<State>) {
    let hub = rescue::RescueHub::new(rescue::RescueServerConfig::default());
    serve_ws_with_rescue(listener, state, hub).await;
}

/// 同端口托管牵线 WebSocket (`/v1/ws`)、浏览器救援隧道 (`/v1/rescue/{host,viewer}`)、救援静态资源 (`/rescue/`) 与推送转发 (`POST /v1/push`)
pub async fn serve_ws_with_rescue(listener: TcpListener, state: Arc<State>, hub: Arc<rescue::RescueHub>) {
    while let Ok((tcp, from)) = listener.accept().await {
        let state = state.clone();
        let hub = hub.clone();
        tokio::spawn(async move {
            if let Err(e) = dispatch_stream(state, hub, tcp, Some(from)).await {
                debug!(%from, "连接处理结束：{e:#}");
            }
        });
    }
}

/// 原生 HTTPS + WSS 入口（免额外反向代理直接为浏览器端提供安全上下文与 WebCrypto/WebCodecs 支持）
pub async fn serve_tls_with_rescue(
    listener: TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    state: Arc<State>,
    hub: Arc<rescue::RescueHub>,
) {
    while let Ok((tcp, from)) = listener.accept().await {
        let state = state.clone();
        let hub = hub.clone();
        let acceptor = acceptor.clone();
        tokio::spawn(async move {
            let tls = match acceptor.accept(tcp).await {
                Ok(t) => t,
                Err(e) => {
                    debug!(%from, "救援 TLS 握手失败：{e:#}");
                    return;
                }
            };
            if let Err(e) = dispatch_stream(state, hub, tls, Some(from)).await {
                debug!(%from, "TLS 连接处理结束：{e:#}");
            }
        });
    }
}

async fn dispatch_stream<S>(
    state: Arc<State>,
    hub: Arc<rescue::RescueHub>,
    stream: S,
    peer: Option<SocketAddr>,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    match rescue::route_connection(hub.clone(), stream, peer).await? {
        rescue::IncomingRoute::WsRendezvous(prefixed, peer_addr) => {
            serve_ws_device(state, prefixed, peer_addr).await
        }
        rescue::IncomingRoute::WsRescueHost(prefixed, peer_ip) => {
            rescue::serve_host_ws(hub, prefixed, peer_ip).await
        }
        rescue::IncomingRoute::WsRescueViewer(prefixed, peer_ip) => {
            rescue::serve_viewer_ws(hub, prefixed, peer_ip).await
        }
        rescue::IncomingRoute::HttpPush(prefixed, head) => {
            push::serve_http(state.push.get().cloned(), prefixed, head).await
        }
        rescue::IncomingRoute::Handled => Ok(()),
    }
}

fn forwarded_client_ip(req: &Request) -> Option<IpAddr> {
    if let Some(cf) = req.headers().get("cf-connecting-ip").and_then(|v| v.to_str().ok())
        && let Ok(ip) = cf.trim().parse::<IpAddr>()
    {
        return Some(ip);
    }
    let xff = req.headers().get("x-forwarded-for").and_then(|v| v.to_str().ok())?;
    xff.split(',').next()?.trim().parse::<IpAddr>().ok()
}

// 握手回调的错误类型是 WebSocket 库定的，大小改不了
#[allow(clippy::result_large_err)]
async fn serve_ws_device<S>(
    state: Arc<State>,
    stream: S,
    tcp_peer: Option<SocketAddr>,
) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let authed: Arc<Mutex<Option<(EndpointId, Option<SocketAddr>)>>> = Arc::default();
    let slot = authed.clone();
    let check = move |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
        let header = req.headers().get(AUTH_HEADER).and_then(|v| v.to_str().ok());
        let host = req.headers().get("host").and_then(|v| v.to_str().ok());
        let client_ip = forwarded_client_ip(req);
        match (header, host) {
            (Some(h), Some(host)) => match verify_auth(h, host, now_secs()) {
                Ok(id) => {
                    // 经反向代理时 TCP 对端是代理，它的端口不是客户端的端口：只取 IP，端口记 0（未知）。
                    // 转发头客户端能自己填，但这个地址只回给客户端自己看诊断，填假的只骗得了自己
                    let effective = match client_ip {
                        Some(ip) => Some(SocketAddr::new(ip, 0)),
                        None => tcp_peer,
                    };
                    *slot.lock().unwrap() = Some((id, effective));
                    Ok(resp)
                }
                Err(e) => Err(reject(&format!("{e}"))),
            },
            _ => Err(reject("缺少鉴权信息")),
        }
    };
    let ws = tokio_tungstenite::accept_hdr_async(stream, check).await?;
    let (remote, peer_addr) = authed
        .lock()
        .unwrap()
        .ok_or_else(|| anyhow::anyhow!("没通过鉴权"))?;
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let me = Peer::Ws {
        id: NEXT_WS_ID.fetch_add(1, Ordering::Relaxed),
        tx: tx.clone(),
        peer_addr,
    };
    debug!(remote = %remote.fmt_short(), "设备连上（WebSocket）");
    let writer = tokio::spawn(async move {
        while let Some(text) = rx.recv().await {
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });
    while let Some(msg) = stream.next().await {
        let text = match msg {
            Ok(Message::Text(t)) => t,
            Ok(Message::Close(_)) | Err(_) => break,
            Ok(_) => continue,
        };
        let Ok(WsFrame { id: Some(id), req: Some(req), .. }) = serde_json::from_str::<WsFrame>(&text) else {
            debug!("WebSocket 请求格式不对");
            continue;
        };
        let resp = handle(&state, remote, &me, req).await.unwrap_or_else(|e| {
            warn!("处理请求出错：{e:#}");
            RdvResponse::Error {
                message: "服务器出错".into(),
            }
        });
        let frame = WsFrame {
            id: Some(id),
            resp: Some(resp),
            ..Default::default()
        };
        let _ = tx.send(serde_json::to_string(&frame)?);
    }
    writer.abort();
    gone(&state, remote, &me);
    Ok(())
}

fn reject(reason: &str) -> ErrorResponse {
    let mut r = ErrorResponse::new(Some(reason.to_string()));
    *r.status_mut() = tokio_tungstenite::tungstenite::http::StatusCode::UNAUTHORIZED;
    r
}

async fn handle(state: &State, remote: EndpointId, me: &Peer, req: RdvRequest) -> Result<RdvResponse> {
    match req {
        RdvRequest::Register { name, platform } => {
            let name: String = name.chars().filter(|c| !c.is_control()).take(48).collect();
            let platform: String = platform.chars().filter(|c| !c.is_control()).take(16).collect();
            let code = register(&state.db.lock().unwrap(), &remote, &name, &platform)?;
            state.online.lock().unwrap().insert(
                remote,
                Online {
                    peer: me.clone(),
                    addr: None,
                },
            );
            info!(remote = %remote.fmt_short(), %code, %name, "设备登记");
            Ok(RdvResponse::Registered { code })
        }
        RdvRequest::Addr { addr } => {
            if addr.id != remote {
                return Ok(RdvResponse::Error {
                    message: "只能报告自己的地址".into(),
                });
            }
            {
                let mut online = state.online.lock().unwrap();
                match online.get_mut(&remote) {
                    Some(o) if o.peer.same(me) => o.addr = Some(addr),
                    _ => {
                        return Ok(RdvResponse::Error {
                            message: "请先登记".into(),
                        });
                    }
                }
            }
            state.db.lock().unwrap().execute(
                "UPDATE devices SET last_seen = ?1 WHERE endpoint_id = ?2",
                params![now_secs() as i64, remote.to_string()],
            )?;
            Ok(RdvResponse::Ok)
        }
        RdvRequest::Lookup { code } => {
            if !allow_lookup(state, remote) {
                return Ok(too_often());
            }
            let Some((endpoint_id, name, platform)) = find(state, &code)? else {
                return Ok(RdvResponse::NotFound);
            };
            let online = state.online.lock().unwrap();
            let entry = online.get(&endpoint_id);
            Ok(RdvResponse::Found {
                endpoint_id,
                name,
                platform,
                online: entry.is_some(),
                addr: entry.and_then(|o| o.addr.clone()),
            })
        }
        RdvRequest::Punch { code, addrs } => {
            if !allow_lookup(state, remote) {
                return Ok(too_often());
            }
            let Some((target, ..)) = find(state, &code)? else {
                return Ok(RdvResponse::NotFound);
            };
            let Some(target_peer) = state
                .online
                .lock()
                .unwrap()
                .get(&target)
                .map(|o| o.peer.clone())
            else {
                return Ok(RdvResponse::Error {
                    message: "对方不在线".into(),
                });
            };
            let addrs: Vec<SocketAddr> = addrs
                .into_iter()
                .filter(|a| a.is_ipv6())
                .take(MAX_PUNCH_ADDRS)
                .collect();
            let push = RdvPush::Punch {
                from: remote,
                addrs,
            };
            // 推送失败不影响连接方，它还会走常规流程
            let sent = tokio::time::timeout(Duration::from_secs(3), target_peer.push(&push)).await;
            debug!(from = %remote.fmt_short(), to = %target.fmt_short(), ok = matches!(sent, Ok(Ok(()))), "转达发包请求");
            Ok(RdvResponse::Ok)
        }
        RdvRequest::Reflect => match peer_addr(me) {
            Ok(addr) => Ok(RdvResponse::Reflected { addr }),
            Err(message) => Ok(RdvResponse::Error { message: message.into() }),
        },
        RdvRequest::Locate => {
            let loc = match (state.geo.get(), peer_addr(me)) {
                (Some(geo), Ok(addr)) => geo.locate(addr.ip()),
                _ => None,
            };
            Ok(RdvResponse::Located { loc })
        }
        RdvRequest::IceServers => match state.turn.get() {
            None => Ok(RdvResponse::IceServers { servers: Vec::new(), ttl: 0 }),
            Some(turn) => match turn.issue(remote).await {
                Ok((servers, ttl)) => Ok(RdvResponse::IceServers { servers, ttl }),
                Err(e) => {
                    warn!(remote = %remote.fmt_short(), "发 TURN 凭据失败：{e:#}");
                    Ok(RdvResponse::Error { message: format!("{e:#}") })
                }
            },
        },
    }
}

/// 服务器看到的设备外网地址：UDP 进来的读连接的路径，WebSocket 进来的读 TCP 对端（或者反代给的头）
fn peer_addr(me: &Peer) -> Result<SocketAddr, &'static str> {
    match me {
        Peer::Quic(conn) => {
            let paths = conn.paths();
            paths
                .iter()
                .filter(|p| p.is_selected())
                .find_map(|p| match p.remote_addr() {
                    iroh::TransportAddr::Ip(a) => Some(SocketAddr::new(a.ip(), a.port())),
                    _ => None,
                })
                .or_else(|| {
                    paths.iter().find_map(|p| match p.remote_addr() {
                        iroh::TransportAddr::Ip(a) => Some(SocketAddr::new(a.ip(), a.port())),
                        _ => None,
                    })
                })
                .ok_or("当前通过中继连接服务器，无法直接观测直连外网地址")
        }
        Peer::Ws { peer_addr: Some(addr), .. } => Ok(*addr),
        Peer::Ws { peer_addr: None, .. } => Err("无法获取客户端外网地址"),
    }
}

fn too_often() -> RdvResponse {
    RdvResponse::Error {
        message: "查询太频繁，请稍后再试".into(),
    }
}

fn find(state: &State, code: &str) -> Result<Option<(EndpointId, String, String)>> {
    let Some(code) = normalize_code(code) else {
        return Ok(None);
    };
    let row: Option<(String, String, String)> = state
        .db
        .lock()
        .unwrap()
        .query_row(
            "SELECT endpoint_id, name, platform FROM devices WHERE code = ?1",
            params![code],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match row {
        Some((id, name, platform)) => Ok(Some((id.parse()?, name, platform))),
        None => Ok(None),
    }
}

/// 同一把钥匙永远对应同一个码；新设备随机发一个没用过的
fn register(db: &Db, id: &EndpointId, name: &str, platform: &str) -> Result<String> {
    let now = now_secs() as i64;
    let existing: Option<String> = db
        .query_row(
            "SELECT code FROM devices WHERE endpoint_id = ?1",
            params![id.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(code) = existing {
        db.execute(
            "UPDATE devices SET name = ?1, platform = ?2, last_seen = ?3 WHERE endpoint_id = ?4",
            params![name, platform, now, id.to_string()],
        )?;
        return Ok(code);
    }
    for _ in 0..20 {
        let code = rand::random_range(100_000_000u32..1_000_000_000).to_string();
        let inserted = db.execute(
            "INSERT OR IGNORE INTO devices (endpoint_id, code, name, platform, created_at, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
            params![id.to_string(), code, name, platform, now],
        )?;
        if inserted == 1 {
            return Ok(code);
        }
    }
    anyhow::bail!("发设备码失败")
}

fn allow_lookup(state: &State, remote: EndpointId) -> bool {
    let now = Instant::now();
    let mut map = state.lookups.lock().unwrap();
    let q = map.entry(remote).or_default();
    while q
        .front()
        .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
    {
        q.pop_front();
    }
    if q.len() >= LOOKUPS_PER_MINUTE {
        return false;
    }
    q.push_back(now);
    true
}
