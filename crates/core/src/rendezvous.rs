//! 牵线：设备码和设备公钥的对照、在线状态、地址。
//!
//! 牵线服务器本身也是一个 iroh 节点，客户端用它的公钥连过去，
//! 所以不用证书和域名，通信也是加密的，服务器还能直接认出是哪台设备。
//! 牵线只交换地址，终端数据不经过它。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointAddr, EndpointId, TransportAddr, Watcher};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::{debug, info};

use crate::ALPN_RDV;
use crate::identity::DeviceInfo;
use crate::proto::{read_json, write_json};
use crate::rdv_ws::WsLink;
use crate::v6;

/// 软件默认用的牵线服务器（自建服务器，藏在 CDN 后面走 WebSocket）；用户可以在设置里换成自己部署的
pub const DEFAULT_SERVER: &str = "wss://p2pcli.aiqji.cn";

/// 设置里可以直接选的牵线服务器：地址、名称、说明。也可以不选，自己填
pub const SERVER_PRESETS: &[(&str, &str, &str)] = &[
    (DEFAULT_SERVER, "国内服务器", "国内节点，在国内用连得最快"),
    ("wss://p2pcli.yscopy.cn", "Cloudflare", "海外节点，适合在国外用，国内访问有时不稳"),
];

/// 多久看一次自己的地址有没有变，变了就报
const CHECK_ADDR_EVERY: Duration = Duration::from_secs(20);
/// 地址没变也至少这么久报一次，顺带保活（WebSocket 太久没数据会被中间设备断开）
const REPORT_AT_LEAST: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RdvRequest {
    /// 登记本机，拿设备码；同一把钥匙永远拿到同一个码
    Register { name: String, platform: String },
    /// 报告本机当前地址
    Addr { addr: EndpointAddr },
    Lookup { code: String },
    /// 请服务器叫对方马上往这些 IPv6 地址发包（见 v6 模块）
    Punch { code: String, addrs: Vec<SocketAddr> },
    /// 请求服务器原样反射本机看到的外网 SocketAddr（用于国内低延迟双栈 NAT66 补充探测）
    Reflect,
    /// 按服务器看到的本机外网 IP 查大概在哪个城市（设备地图用）。旧服务器不认，回错或不回
    Locate,
    /// 要一组 TURN 中继的临时凭据（远程画面打洞失败时兜底）。服务器没配是空列表，旧服务器回错
    IceServers,
}

/// 一组 ICE 服务器（和浏览器 RTCIceServer 一样的形状）：STUN 只有地址，TURN 带临时用户名、密码
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IceServer {
    pub urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

/// IP 归属地，城市一级。名字照服务器给的原样（国内的是中文，国外的多是英文），没有的那级是 None
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GeoLoc {
    pub country: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    pub lat: f64,
    pub lng: f64,
}

impl GeoLoc {
    /// 在中国大陆（不含港澳台）。阿里云的牵线服务器给中文名（“中国”，港澳台在地区一级），Worker 给国家代码（CN）
    pub fn in_mainland_china(&self) -> bool {
        let region = self.region.as_deref().unwrap_or("");
        let special = ["香港", "澳门", "台湾"].iter().any(|r| region.contains(r));
        self.country.eq_ignore_ascii_case("CN") || (self.country == "中国" && !special)
    }

    /// 对方发来的要显示在界面上：名字限长、去掉控制字符，坐标得在范围里
    pub fn sanitized(self) -> Option<GeoLoc> {
        fn clean(s: String) -> String {
            s.chars().filter(|c| !c.is_control()).take(48).collect()
        }
        let ok = self.lat.is_finite() && self.lng.is_finite() && self.lat.abs() <= 90.0 && self.lng.abs() <= 180.0;
        let country = clean(self.country);
        (ok && !country.is_empty()).then(|| GeoLoc {
            country,
            region: self.region.map(clean).filter(|s| !s.is_empty()),
            city: self.city.map(clean).filter(|s| !s.is_empty()),
            lat: self.lat,
            lng: self.lng,
        })
    }
}

/// 服务器主动推给设备的消息，走服务器开的单向流
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RdvPush {
    /// 有设备要用 IPv6 直连过来，往它的地址发包把本机防火墙打开
    Punch { from: EndpointId, addrs: Vec<SocketAddr> },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RdvResponse {
    Registered {
        code: String,
    },
    Ok,
    Found {
        endpoint_id: EndpointId,
        name: String,
        platform: String,
        online: bool,
        addr: Option<EndpointAddr>,
    },
    NotFound,
    Reflected {
        addr: SocketAddr,
    },
    /// 回 [`RdvRequest::Locate`]：查不到（局域网地址、库里没有、服务器没装 IP 库）是 None
    Located {
        loc: Option<GeoLoc>,
    },
    /// 回 [`RdvRequest::IceServers`]：`ttl` 是凭据还能用几秒
    IceServers {
        servers: Vec<IceServer>,
        ttl: u64,
    },
    Error {
        message: String,
    },
}

/// 设备码统一成 9 位数字，用户输入时的空格、横杠都去掉
pub fn normalize_code(input: &str) -> Option<String> {
    let digits: String = input.chars().filter(|c| c.is_ascii_digit()).collect();
    let rest_ok = input
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || c == '-');
    (digits.len() == 9 && rest_ok).then_some(digits)
}

/// 显示用：123 456 789
pub fn format_code(code: &str) -> String {
    if code.len() != 9 {
        return code.to_string();
    }
    format!("{} {} {}", &code[0..3], &code[3..6], &code[6..9])
}

/// 服务器地址写法：<公钥>@<ip:端口>[,<ip:端口>...]，只写公钥也行（靠 n0 的地址查询）
pub fn parse_server(s: &str) -> Result<EndpointAddr> {
    let s = s.trim();
    let (id, addrs) = match s.split_once('@') {
        Some((id, rest)) => (id, rest),
        None => (s, ""),
    };
    let id = EndpointId::from_str(id.trim()).context("牵线服务器公钥格式不对")?;
    let mut ips = Vec::new();
    for a in addrs.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        let sock = a
            .parse()
            .with_context(|| format!("牵线服务器地址格式不对：{a}"))?;
        ips.push(TransportAddr::Ip(sock));
    }
    Ok(EndpointAddr::from_parts(id, ips))
}

/// 牵线服务器的两种接法
#[derive(Debug, Clone, PartialEq)]
pub enum RdvServer {
    /// 自建服务器，走 UDP（iroh），写法 `公钥@IP:端口` 或 `公钥@域名:端口`，可以逗号分隔写多个；
    /// 域名每次连接时现解析，服务器换了 IP 改解析就行
    Quic { id: EndpointId, addrs: Vec<String> },
    /// 走 WebSocket，可以放在 Cloudflare 这类只支持 HTTP 的平台，写法 `wss://域名`
    Ws(String),
}

/// 识别服务器地址写法：`wss://`、`ws://`、`https://` 开头的走 WebSocket，其余按 `公钥@IP或域名:端口`
pub fn parse_rdv_server(s: &str) -> Result<RdvServer> {
    let s = s.trim();
    let ws = if let Some(rest) = s.strip_prefix("https://") {
        Some(format!("wss://{rest}"))
    } else if let Some(rest) = s.strip_prefix("http://") {
        Some(format!("ws://{rest}"))
    } else if s.starts_with("wss://") || s.starts_with("ws://") {
        Some(s.to_string())
    } else {
        None
    };
    let Some(mut url) = ws else {
        return parse_quic_server(s);
    };
    // 只写了域名就补上默认路径
    let after_scheme = url.split_once("://").map(|(_, r)| r).unwrap_or("");
    match after_scheme.find('/') {
        None => url.push_str(crate::rdv_ws::WS_PATH),
        Some(i) if after_scheme[i..] == *"/" => {
            url.pop();
            url.push_str(crate::rdv_ws::WS_PATH);
        }
        _ => {}
    }
    let host = url.split_once("://").map(|(_, r)| r.split('/').next().unwrap_or("")).unwrap_or("");
    if host.is_empty() {
        bail!("牵线服务器地址里没有域名");
    }
    Ok(RdvServer::Ws(url))
}

fn parse_quic_server(s: &str) -> Result<RdvServer> {
    let (id, rest) = s.split_once('@').unwrap_or((s, ""));
    let id = EndpointId::from_str(id.trim()).context("牵线服务器公钥格式不对")?;
    let mut addrs = Vec::new();
    for a in rest.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        if a.parse::<SocketAddr>().is_err() {
            let host_ok = a.rsplit_once(':').is_some_and(|(host, port)| {
                !host.is_empty()
                    && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
                    && port.parse::<u16>().is_ok_and(|p| p > 0)
            });
            if !host_ok {
                bail!("牵线服务器地址格式不对：{a}（要写成 IP:端口 或 域名:端口）");
            }
        }
        addrs.push(a.to_string());
    }
    Ok(RdvServer::Quic { id, addrs })
}

/// 同一台牵线服务器的归一化标识（去重和本地缓存设备码用）
pub fn canonical_server_key(s: &str) -> Option<String> {
    match parse_rdv_server(s).ok()? {
        RdvServer::Ws(u) => Some(u.to_ascii_lowercase()),
        RdvServer::Quic { id, addrs } => Some(format!(
            "{id}@{}",
            addrs
                .iter()
                .map(|a| a.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(",")
        )),
    }
}

/// 若主服务器是内置预设（国内节点 / Cloudflare），返回其余内置节点作为双活备选；自定义自建服务器不自动附带
pub fn companion_presets(primary: &str) -> Vec<String> {
    let Some(key) = canonical_server_key(primary) else {
        return Vec::new();
    };
    let is_preset = SERVER_PRESETS
        .iter()
        .any(|(addr, _, _)| canonical_server_key(addr).as_deref() == Some(key.as_str()));
    if !is_preset {
        return Vec::new();
    }
    SERVER_PRESETS
        .iter()
        .filter(|(addr, _, _)| canonical_server_key(addr).as_deref() != Some(key.as_str()))
        .map(|(addr, _, _)| (*addr).to_string())
        .collect()
}

/// 把 `IP:端口`、`域名:端口` 解析成连得上的地址；一个都解析不出来才算失败
async fn resolve_quic_server(id: EndpointId, addrs: &[String]) -> Result<EndpointAddr> {
    let mut ips = Vec::new();
    for a in addrs {
        match tokio::net::lookup_host(a.as_str()).await {
            Ok(found) => ips.extend(found.map(TransportAddr::Ip)),
            Err(e) => debug!("解析牵线服务器地址 {a} 失败：{e}"),
        }
    }
    if ips.is_empty() && !addrs.is_empty() {
        bail!("解析不了牵线服务器地址：{}", addrs.join(", "));
    }
    Ok(EndpointAddr::from_parts(id, ips))
}

/// 和牵线服务器的一条连接，UDP 或 WebSocket
#[derive(Clone)]
enum Link {
    Quic(Connection),
    Ws(Arc<WsLink>),
}

impl Link {
    async fn request(&self, req: &RdvRequest) -> Result<RdvResponse> {
        match self {
            Link::Quic(c) => request(c, req).await,
            Link::Ws(w) => w.request(req).await,
        }
    }

    async fn closed(&self) -> String {
        match self {
            Link::Quic(c) => c.closed().await.to_string(),
            Link::Ws(w) => w.closed().await,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RdvStatus {
    Connecting,
    Online,
    Offline { error: String },
}

/// 单个牵线服务器槽位的实时状态与设备码
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RdvServerState {
    pub address: String,
    pub primary: bool,
    pub status: RdvStatus,
    pub code: Option<String>,
}

const CODES_FILE: &str = "device_codes.json";

fn load_cached_codes(path: &Path) -> BTreeMap<String, String> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

struct RdvSlot {
    index: usize,
    address: String,
    canonical_key: String,
    primary: bool,
    server: RdvServer,
    proxy: Option<url::Url>,
    endpoint: Endpoint,
    me: DeviceInfo,
    pushes: mpsc::UnboundedSender<RdvPush>,
    link: tokio::sync::Mutex<Option<Link>>,
    code: watch::Sender<Option<String>>,
    status: watch::Sender<RdvStatus>,
    last_addr: Mutex<Option<EndpointAddr>>,
    task: Mutex<Option<tokio::task::AbortHandle>>,
    parent: Mutex<Weak<RdvClient>>,
}

impl RdvSlot {
    fn notify_parent(&self) {
        if let Some(parent) = self.parent.lock().unwrap().upgrade() {
            parent.refresh_aggregate(self.index, self.primary, &self.canonical_key, self.code());
        }
    }

    fn code(&self) -> Option<String> {
        self.code.borrow().clone()
    }

    fn status(&self) -> RdvStatus {
        self.status.borrow().clone()
    }

    fn activate(self: &Arc<Self>) {
        let mut task = self.task.lock().unwrap();
        if task.is_none() {
            *task = Some(tokio::spawn(self.clone().maintain()).abort_handle());
        }
    }

    async fn stop(&self) {
        if let Some(task) = self.task.lock().unwrap().take() {
            task.abort();
        }
        if let Some(link) = self.link.lock().await.take() {
            match link {
                Link::Quic(c) => c.close(0u32.into(), b"configuration changed"),
                Link::Ws(w) => w.close(),
            }
        }
    }

    async fn maintain(self: Arc<Self>) {
        let mut backoff = Duration::from_secs(1);
        loop {
            match self.session().await {
                Ok(()) => backoff = Duration::from_secs(1),
                Err(e) => {
                    debug!(server = %self.address, "牵线服务器：{e:#}");
                    self.status.send_replace(RdvStatus::Offline {
                        error: format!("{e:#}"),
                    });
                    self.notify_parent();
                }
            }
            *self.link.lock().await = None;
            *self.last_addr.lock().unwrap() = None;
            if self.endpoint.is_closed() {
                return;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    }

    /// 新开一条到牵线服务器的连接；服务器的推送都转到 pushes
    async fn open_link(&self, wait_limit: Duration) -> Result<Link> {
        match &self.server {
            RdvServer::Quic { id, addrs } => {
                let conn = timeout(wait_limit, async {
                    let addr = resolve_quic_server(*id, addrs).await?;
                    self.endpoint
                        .connect(addr, ALPN_RDV)
                        .await
                        .map_err(|e| anyhow!("连不上牵线服务器：{e}"))
                })
                .await
                .map_err(|_| anyhow!("连接牵线服务器超时"))??;
                let c = conn.clone();
                let pushes = self.pushes.clone();
                tokio::spawn(async move {
                    while let Ok(mut recv) = c.accept_uni().await {
                        match read_json::<_, RdvPush>(&mut recv).await {
                            Ok(push) => {
                                let _ = pushes.send(push);
                            }
                            Err(e) => debug!("服务器推送格式不对：{e:#}"),
                        }
                    }
                });
                Ok(Link::Quic(conn))
            }
            RdvServer::Ws(url) => {
                let link = timeout(
                    wait_limit,
                    WsLink::connect(url, self.endpoint.secret_key(), self.pushes.clone(), self.proxy.as_ref()),
                )
                .await
                .map_err(|_| anyhow!("连接牵线服务器超时"))??;
                Ok(Link::Ws(link))
            }
        }
    }

    async fn session(&self) -> Result<()> {
        self.status.send_replace(RdvStatus::Connecting);
        self.notify_parent();
        let link = self.open_link(Duration::from_secs(20)).await?;
        let resp = link
            .request(&RdvRequest::Register {
                name: self.me.name.clone(),
                platform: self.me.platform.clone(),
            })
            .await?;
        let RdvResponse::Registered { code } = resp else {
            bail!("登记失败：{resp:?}");
        };
        if self.code() != Some(code.clone()) {
            self.code.send_replace(Some(code.clone()));
        }
        info!(server = %self.address, code = %format_code(&code), "已登记到牵线服务器");
        *self.link.lock().await = Some(link.clone());
        self.status.send_replace(RdvStatus::Online);
        self.notify_parent();

        let mut tick = tokio::time::interval(CHECK_ADDR_EVERY);
        let mut last_sent: Option<tokio::time::Instant> = None;
        loop {
            tokio::select! {
                reason = link.closed() => bail!("和牵线服务器断开：{reason}"),
                _ = tick.tick() => {
                    // iroh 自己会报公网 IPv6；测试时放开的局域网 IPv6 它不报，这里统一补上
                    let mut addr = without_symmetric_v4(&self.endpoint, self.endpoint.addr());
                    for a in v6::local_candidates(&self.endpoint) {
                        addr = addr.with_ip_addr(a);
                    }
                    let changed = self.last_addr.lock().unwrap().as_ref() != Some(&addr);
                    let due = last_sent.is_none_or(|t| t.elapsed() >= REPORT_AT_LEAST);
                    if changed || due {
                        link.request(&RdvRequest::Addr { addr: addr.clone() }).await?;
                        last_sent = Some(tokio::time::Instant::now());
                        *self.last_addr.lock().unwrap() = Some(addr);
                    }
                }
            }
        }
    }

    /// 登记用的那条连接还在就复用；正在登记就稍等一下；都不行再临时开一条
    async fn current_link(&self, fast_fallback: bool) -> Result<Link> {
        if let Some(l) = self.link.lock().await.clone() {
            return Ok(l);
        }
        let mut status = self.status.subscribe();
        let settle_wait = if fast_fallback {
            Duration::from_secs(2)
        } else {
            Duration::from_secs(5)
        };
        // 只要个结果，别把状态的读锁带过下面的等待
        let settled = matches!(
            timeout(settle_wait, status.wait_for(|s| !matches!(s, RdvStatus::Connecting))).await,
            Ok(Ok(_))
        );
        if settled && let Some(l) = self.link.lock().await.clone() {
            return Ok(l);
        }
        let open_wait = if fast_fallback {
            Duration::from_secs(4)
        } else {
            Duration::from_secs(20)
        };
        self.open_link(open_wait).await
    }

    async fn lookup(&self, code: &str, fast_fallback: bool) -> Result<RdvResponse> {
        self.current_link(fast_fallback)
            .await?
            .request(&RdvRequest::Lookup { code: code.into() })
            .await
    }

    async fn punch(&self, code: &str, addrs: Vec<SocketAddr>) -> Result<()> {
        match self
            .current_link(true)
            .await?
            .request(&RdvRequest::Punch { code: code.into(), addrs })
            .await?
        {
            RdvResponse::Ok => Ok(()),
            other => bail!("服务器没转达：{other:?}"),
        }
    }

    /// 请求牵线服务器反射本机当前连接呈现的外网地址及 RTT（毫秒）
    async fn reflect(&self) -> Result<(SocketAddr, u64)> {
        let link = self.current_link(true).await?;
        let started = tokio::time::Instant::now();
        match link.request(&RdvRequest::Reflect).await? {
            RdvResponse::Reflected { addr } => Ok((addr, started.elapsed().as_millis() as u64)),
            RdvResponse::Error { message } => bail!("{message}"),
            other => bail!("牵线服务器不支持地址反射：{other:?}"),
        }
    }

    async fn locate(&self) -> Result<Option<GeoLoc>> {
        let link = self.current_link(true).await?;
        match link.request(&RdvRequest::Locate).await? {
            RdvResponse::Located { loc } => Ok(loc.and_then(GeoLoc::sanitized)),
            RdvResponse::Error { message } => bail!("{message}"),
            other => bail!("牵线服务器不支持查归属地：{other:?}"),
        }
    }

    async fn ice_servers(&self) -> Result<(Vec<IceServer>, u64)> {
        let link = self.current_link(true).await?;
        match link.request(&RdvRequest::IceServers).await? {
            RdvResponse::IceServers { servers, ttl } => Ok((servers, ttl)),
            RdvResponse::Error { message } => bail!("{message}"),
            other => bail!("牵线服务器不发 TURN 凭据：{other:?}"),
        }
    }
}

pub struct RdvClient {
    slots: Vec<Arc<RdvSlot>>,
    code_file: PathBuf,
    codes_file: PathBuf,
    codes_lock: Mutex<()>,
    code: watch::Sender<Option<String>>,
    status: watch::Sender<RdvStatus>,
    last_hit: Mutex<HashMap<String, usize>>,
}

fn aggregate_status(statuses: &[RdvStatus]) -> RdvStatus {
    if statuses.iter().any(|s| matches!(s, RdvStatus::Online)) {
        return RdvStatus::Online;
    }
    if statuses.iter().any(|s| matches!(s, RdvStatus::Connecting)) {
        return RdvStatus::Connecting;
    }
    statuses
        .first()
        .cloned()
        .unwrap_or_else(|| RdvStatus::Offline {
            error: "没有可用的牵线服务器".into(),
        })
}

fn aggregate_code(codes: &[Option<String>]) -> Option<String> {
    codes.iter().find_map(|c| c.clone())
}

fn merge_lookup_results(
    mut results: Vec<(usize, Result<RdvResponse>)>,
    expected: Option<EndpointId>,
) -> (Option<usize>, Result<RdvResponse>) {
    results.sort_by_key(|(idx, _)| *idx);

    let mut best_found: Option<(u8, usize, RdvResponse)> = None;
    let mut primary_not_found = false;
    let mut any_not_found = false;
    let mut primary_resp_err: Option<RdvResponse> = None;
    let mut any_resp_err: Option<RdvResponse> = None;
    let mut primary_err: Option<anyhow::Error> = None;
    let mut any_err: Option<anyhow::Error> = None;

    for (idx, res) in results {
        match res {
            Ok(resp @ RdvResponse::Found { endpoint_id, online, .. }) => {
                let rank = match (online, expected) {
                    (true, Some(exp)) if exp == endpoint_id => 0,
                    (true, None) => 1,
                    (true, Some(_)) => 2,
                    (false, Some(exp)) if exp == endpoint_id => 3,
                    (false, None) => 4,
                    (false, Some(_)) => 5,
                };
                if best_found
                    .as_ref()
                    .is_none_or(|(best_rank, best_idx, _)| (rank, idx) < (*best_rank, *best_idx))
                {
                    best_found = Some((rank, idx, resp));
                }
            }
            Ok(RdvResponse::NotFound) => {
                any_not_found = true;
                if idx == 0 {
                    primary_not_found = true;
                }
            }
            Ok(resp) => {
                if idx == 0 && primary_resp_err.is_none() {
                    primary_resp_err = Some(resp);
                } else if any_resp_err.is_none() {
                    any_resp_err = Some(resp);
                }
            }
            Err(e) => {
                if idx == 0 && primary_err.is_none() {
                    primary_err = Some(e);
                } else if any_err.is_none() {
                    any_err = Some(e);
                }
            }
        }
    }

    if let Some((_, idx, resp)) = best_found {
        return (Some(idx), Ok(resp));
    }
    if primary_not_found {
        return (None, Ok(RdvResponse::NotFound));
    }
    if let Some(err) = primary_err {
        return (None, Err(err));
    }
    if let Some(resp) = primary_resp_err {
        return (None, Ok(resp));
    }
    if any_not_found {
        return (None, Ok(RdvResponse::NotFound));
    }
    if let Some(resp) = any_resp_err {
        return (None, Ok(resp));
    }
    (
        None,
        Err(any_err.unwrap_or_else(|| anyhow!("没有可用的牵线服务器"))),
    )
}

impl RdvClient {
    /// 起后台任务：连服务器、登记、定时报地址，断了自动重连（单服务器）
    pub fn prepare(
        endpoint: Endpoint,
        server: RdvServer,
        me: DeviceInfo,
        data_dir: &Path,
        pushes: mpsc::UnboundedSender<RdvPush>,
        proxy: Option<url::Url>,
    ) -> Arc<Self> {
        let label = match &server {
            RdvServer::Ws(u) => u.clone(),
            RdvServer::Quic { id, addrs } => {
                if addrs.is_empty() {
                    id.to_string()
                } else {
                    format!("{id}@{}", addrs.join(","))
                }
            }
        };
        Self::prepare_multi(endpoint, vec![(label, server)], me, data_dir, pushes, proxy)
    }

    /// 起后台任务：同时登记一台或多台牵线服务器（第一台为主，其余为双活备选）
    pub fn prepare_multi(
        endpoint: Endpoint,
        servers: Vec<(String, RdvServer)>,
        me: DeviceInfo,
        data_dir: &Path,
        pushes: mpsc::UnboundedSender<RdvPush>,
        proxy: Option<url::Url>,
    ) -> Arc<Self> {
        let code_file = data_dir.join("device_code.txt");
        let codes_file = data_dir.join(CODES_FILE);
        let has_codes_file = codes_file.exists();
        let cached_map = load_cached_codes(&codes_file);
        let legacy_cached = std::fs::read_to_string(&code_file)
            .ok()
            .and_then(|s| normalize_code(&s));

        let mut seen_keys = HashSet::new();
        let mut slots = Vec::new();
        for (address, server) in servers {
            let key = match &server {
                RdvServer::Ws(u) => u.to_ascii_lowercase(),
                RdvServer::Quic { id, addrs } => format!(
                    "{id}@{}",
                    addrs
                        .iter()
                        .map(|a| a.to_ascii_lowercase())
                        .collect::<Vec<_>>()
                        .join(",")
                ),
            };
            if !seen_keys.insert(key.clone()) {
                continue;
            }
            let primary = slots.is_empty();
            let cached = cached_map
                .get(&key)
                .and_then(|c| normalize_code(c))
                .or_else(|| {
                    if primary && !has_codes_file {
                        legacy_cached.clone()
                    } else {
                        None
                    }
                });
            let slot = Arc::new(RdvSlot {
                index: slots.len(),
                address,
                canonical_key: key,
                primary,
                server,
                proxy: proxy.clone(),
                endpoint: endpoint.clone(),
                me: me.clone(),
                pushes: pushes.clone(),
                link: tokio::sync::Mutex::new(None),
                code: watch::channel(cached).0,
                status: watch::channel(RdvStatus::Connecting).0,
                last_addr: Mutex::new(None),
                task: Mutex::new(None),
                parent: Mutex::new(Weak::new()),
            });
            slots.push(slot);
        }

        let init_codes: Vec<Option<String>> = slots.iter().map(|s| s.code()).collect();
        let init_statuses: Vec<RdvStatus> = slots.iter().map(|s| s.status()).collect();
        let this = Arc::new(Self {
            slots,
            code_file,
            codes_file,
            codes_lock: Mutex::new(()),
            code: watch::channel(aggregate_code(&init_codes)).0,
            status: watch::channel(aggregate_status(&init_statuses)).0,
            last_hit: Mutex::new(HashMap::new()),
        });
        let weak = Arc::downgrade(&this);
        for slot in &this.slots {
            *slot.parent.lock().unwrap() = weak.clone();
        }
        this
    }

    fn refresh_aggregate(&self, _slot_idx: usize, primary: bool, canonical_key: &str, new_code: Option<String>) {
        if let Some(code) = new_code {
            let _guard = self.codes_lock.lock().unwrap();
            if primary {
                let _ = std::fs::write(&self.code_file, &code);
            }
            let mut map = load_cached_codes(&self.codes_file);
            if map.get(canonical_key) != Some(&code) {
                map.insert(canonical_key.to_string(), code);
                if let Ok(bytes) = serde_json::to_vec_pretty(&map) {
                    let _ = crate::store::write_private(&self.codes_file, &bytes);
                }
            }
        }
        let codes: Vec<Option<String>> = self.slots.iter().map(|s| s.code()).collect();
        let next_code = aggregate_code(&codes);
        if self.code() != next_code {
            self.code.send_replace(next_code);
        }
        let statuses: Vec<RdvStatus> = self.slots.iter().map(|s| s.status()).collect();
        let next_status = aggregate_status(&statuses);
        if self.status() != next_status {
            self.status.send_replace(next_status);
        }
    }

    pub fn activate(self: &Arc<Self>) {
        for slot in &self.slots {
            slot.activate();
        }
    }

    pub async fn stop(&self) {
        for slot in &self.slots {
            slot.stop().await;
        }
    }

    pub fn is_dual(&self) -> bool {
        self.slots.len() > 1
    }

    pub fn servers(&self) -> Vec<RdvServerState> {
        self.slots
            .iter()
            .map(|s| RdvServerState {
                address: s.address.clone(),
                primary: s.primary,
                status: s.status(),
                code: s.code(),
            })
            .collect()
    }

    pub fn code(&self) -> Option<String> {
        self.code.borrow().clone()
    }

    pub fn watch_code(&self) -> watch::Receiver<Option<String>> {
        self.code.subscribe()
    }

    pub fn status(&self) -> RdvStatus {
        self.status.borrow().clone()
    }

    pub fn watch_status(&self) -> watch::Receiver<RdvStatus> {
        self.status.subscribe()
    }

    /// 按设备码查对方（有多个牵线服务器时并发查询并优先返回在线结果）
    pub async fn lookup(&self, code: &str) -> Result<RdvResponse> {
        self.lookup_expected(code, None).await
    }

    /// 按设备码查对方；已知对方公钥时优先采信匹配该公钥的结果，避免跨服务器极小概率撞码误判
    pub async fn lookup_expected(&self, code: &str, expected: Option<EndpointId>) -> Result<RdvResponse> {
        if self.slots.is_empty() {
            bail!("没有配置牵线服务器");
        }
        if self.slots.len() == 1 {
            let res = self.slots[0].lookup(code, false).await;
            if let Ok(RdvResponse::Found { .. }) = &res {
                self.last_hit.lock().unwrap().insert(code.to_string(), 0);
            }
            return res;
        }

        let mut set = JoinSet::new();
        for (idx, slot) in self.slots.iter().enumerate() {
            let slot = slot.clone();
            let code = code.to_string();
            set.spawn(async move { (idx, slot.lookup(&code, true).await) });
        }

        let mut collected = Vec::with_capacity(self.slots.len());
        while let Some(joined) = set.join_next().await {
            let Ok((idx, res)) = joined else { continue };
            // 各服务器各发各的设备码，同一个码在两台上可能是两台不同的设备。
            // 只有对上了预期设备，或者（没有预期时）来自主服务器，才能提前收工；
            // 否则等齐了交给 merge_lookup_results 按“主服务器优先”挑。
            if let Ok(RdvResponse::Found {
                endpoint_id,
                online: true,
                ..
            }) = &res
                && match expected {
                    Some(exp) => exp == *endpoint_id,
                    None => idx == 0,
                }
            {
                self.last_hit.lock().unwrap().insert(code.to_string(), idx);
                set.abort_all();
                return res;
            }
            collected.push((idx, res));
        }

        let (winner, res) = merge_lookup_results(collected, expected);
        if let Some(idx) = winner {
            self.last_hit.lock().unwrap().insert(code.to_string(), idx);
        }
        res
    }

    /// 请对方同时往我这些 IPv6 地址发包（优先发往刚才查到对方的那台牵线服务器）
    pub async fn punch(&self, code: &str, addrs: Vec<SocketAddr>) -> Result<()> {
        if self.slots.is_empty() {
            bail!("没有配置牵线服务器");
        }
        let preferred = self.last_hit.lock().unwrap().get(code).copied();
        let mut order: Vec<usize> = Vec::with_capacity(self.slots.len());
        if let Some(idx) = preferred
            && idx < self.slots.len()
        {
            order.push(idx);
        }
        for idx in 0..self.slots.len() {
            if !order.contains(&idx) {
                order.push(idx);
            }
        }
        let mut last_err = None;
        for idx in order {
            match self.slots[idx].punch(code, addrs.clone()).await {
                Ok(()) => return Ok(()),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("牵线服务器没转达")))
    }

    /// 请求已在线（或首选）的牵线服务器反射本机外网地址及 RTT（毫秒）
    pub async fn reflect(&self) -> Result<(SocketAddr, u64)> {
        if self.slots.is_empty() {
            bail!("没有配置牵线服务器");
        }
        let mut order: Vec<usize> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| matches!(s.status(), RdvStatus::Online).then_some(i))
            .collect();
        for i in 0..self.slots.len() {
            if !order.contains(&i) {
                order.push(i);
            }
        }
        let mut last_err = None;
        for idx in order {
            match self.slots[idx].reflect().await {
                Ok(v) => return Ok(v),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow!("牵线服务器反射失败")))
    }

    /// 本机大概在哪个城市：按顺序问在线的牵线服务器，第一台查到的为准。
    /// 都查不到（旧服务器不认、没装 IP 库、走了中继看不到 IP）是 None
    pub async fn locate(&self) -> Result<Option<GeoLoc>> {
        let online: Vec<&Arc<RdvSlot>> = self.slots.iter().filter(|s| matches!(s.status(), RdvStatus::Online)).collect();
        if online.is_empty() {
            bail!("牵线服务器还没连上");
        }
        let mut last_err = None;
        for slot in online {
            match timeout(Duration::from_secs(10), slot.locate()).await {
                Ok(Ok(Some(loc))) => return Ok(Some(loc)),
                Ok(Ok(None)) => {}
                Ok(Err(e)) => last_err = Some(e),
                Err(_) => last_err = Some(anyhow!("牵线服务器没回应")),
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok(None),
        }
    }

    /// TURN 中继的临时凭据：按顺序问在线的牵线服务器，第一台给了的为准。都没配（或者旧服务器）是空列表
    pub async fn ice_servers(&self) -> Result<(Vec<IceServer>, u64)> {
        let online: Vec<&Arc<RdvSlot>> = self.slots.iter().filter(|s| matches!(s.status(), RdvStatus::Online)).collect();
        if online.is_empty() {
            bail!("牵线服务器还没连上");
        }
        let mut last_err = None;
        for slot in online {
            match timeout(Duration::from_secs(5), slot.ice_servers()).await {
                Ok(Ok((servers, ttl))) if !servers.is_empty() => return Ok((servers, ttl)),
                Ok(Ok(_)) => {}
                Ok(Err(e)) => last_err = Some(e),
                Err(_) => last_err = Some(anyhow!("牵线服务器没回应")),
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok((Vec::new(), 0)),
        }
    }
}

/// 一问一答，每次开一条新流
pub async fn request(conn: &Connection, req: &RdvRequest) -> Result<RdvResponse> {
    let (mut send, mut recv) = conn.open_bi().await?;
    write_json(&mut send, req).await?;
    send.finish()?;
    let resp = timeout(Duration::from_secs(15), read_json(&mut recv))
        .await
        .map_err(|_| anyhow!("牵线服务器没回应"))??;
    Ok(resp)
}

/// 本机 IPv4 出口是对称型 NAT（向不同服务器测出的公网端口不一样）时，不报测出来的公网 IPv4。
/// 别人照这个地址连进来，包能到，可本机回包从另一个端口出去，对方的 NAT 不认，握手卡死；
/// 对方同时还在走能通的路（比如经 VPN 隧道的内网地址）时，这个先到的包反而把连接绑在了死路上。
/// 打洞由 iroh 在连上之后自己换地址协商，用不着这里报。
pub(crate) fn without_symmetric_v4(endpoint: &Endpoint, addr: EndpointAddr) -> EndpointAddr {
    let symmetric = endpoint.net_report().get().is_some_and(|r| r.mapping_varies_by_dest_ipv4 == Some(true));
    if !symmetric {
        return addr;
    }
    EndpointAddr::from_parts(
        addr.id,
        addr.addrs.into_iter().filter(|a| match a {
            TransportAddr::Ip(SocketAddr::V4(v4)) => {
                // 内网、本机、链路本地和运营商共享地址（100.64.0.0/10，Tailscale 这类也在这段）照报
                let ip = v4.ip();
                let shared = ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64;
                ip.is_private() || ip.is_loopback() || ip.is_link_local() || shared
            }
            _ => true,
        }),
    )
}

#[cfg(test)]
mod tests {

    #[test]
    fn mainland_china_by_either_server() {
        let loc = |country: &str, region: Option<&str>| GeoLoc { country: country.into(), region: region.map(Into::into), city: None, lat: 0.0, lng: 0.0 };
        assert!(loc("中国", Some("浙江省")).in_mainland_china());
        assert!(loc("中国", None).in_mainland_china());
        assert!(loc("CN", Some("Zhejiang")).in_mainland_china());
        assert!(!loc("中国", Some("香港")).in_mainland_china());
        assert!(!loc("中国", Some("台湾省")).in_mainland_china());
        assert!(!loc("HK", None).in_mainland_china());
        assert!(!loc("US", Some("California")).in_mainland_china());
        assert!(!loc("美国", Some("加利福尼亚")).in_mainland_china());
    }

    use super::*;

    #[test]
    fn codes() {
        assert_eq!(normalize_code("123 456 789").as_deref(), Some("123456789"));
        assert_eq!(normalize_code("123-456-789").as_deref(), Some("123456789"));
        assert_eq!(normalize_code("12345678"), None);
        assert_eq!(normalize_code("12345678a9"), None);
        assert_eq!(format_code("123456789"), "123 456 789");
    }

    #[test]
    fn rdv_server_kinds() {
        let id = iroh::SecretKey::generate().public();
        let quic = |s: &str| match parse_rdv_server(s).unwrap() {
            RdvServer::Quic { id, addrs } => (id, addrs),
            other => panic!("应该是 UDP：{other:?}"),
        };
        assert_eq!(quic(&format!("{id}@192.0.2.10:7788")), (id, vec!["192.0.2.10:7788".to_string()]));
        assert_eq!(
            quic(&format!("{id}@rdv.example.com:7788, [::1]:7788")).1,
            vec!["rdv.example.com:7788".to_string(), "[::1]:7788".to_string()]
        );
        assert!(quic(&id.to_string()).1.is_empty());
        for bad in ["rdv.example.com", "rdv.example.com:0", "rdv.example.com:99999", "a b:7788", ":7788"] {
            assert!(parse_rdv_server(&format!("{id}@{bad}")).is_err(), "{bad} 应该报错");
        }
        assert!(parse_rdv_server("bad@rdv.example.com:7788").is_err());
        let ws = |s: &str| match parse_rdv_server(s).unwrap() {
            RdvServer::Ws(u) => u,
            other => panic!("应该是 WebSocket：{other:?}"),
        };
        assert_eq!(ws("wss://rdv.example.com"), "wss://rdv.example.com/v1/ws");
        assert_eq!(ws("https://rdv.example.com/"), "wss://rdv.example.com/v1/ws");
        assert_eq!(ws("ws://127.0.0.1:8787"), "ws://127.0.0.1:8787/v1/ws");
        assert_eq!(ws("wss://rdv.example.com/custom/ws"), "wss://rdv.example.com/custom/ws");
        assert!(parse_rdv_server("wss://").is_err());
    }

    #[tokio::test]
    async fn resolve_server_hosts() {
        let id = iroh::SecretKey::generate().public();
        let a = resolve_quic_server(id, &["127.0.0.1:7788".into(), "localhost:7789".into()]).await.unwrap();
        assert!(a.ip_addrs().any(|s| *s == "127.0.0.1:7788".parse().unwrap()));
        assert!(a.ip_addrs().any(|s| s.port() == 7789 && s.ip().is_loopback()));
        assert!(resolve_quic_server(id, &["no-such-host.invalid:7788".into()]).await.is_err());
        assert_eq!(resolve_quic_server(id, &[]).await.unwrap().ip_addrs().count(), 0);
    }

    #[test]
    fn server_addr() {
        let id = iroh::SecretKey::generate().public();
        let a = parse_server(&format!("{id}@192.0.2.10:7788,[::1]:7788")).unwrap();
        assert_eq!(a.id, id);
        assert_eq!(a.ip_addrs().count(), 2);
        assert_eq!(parse_server(&id.to_string()).unwrap().ip_addrs().count(), 0);
        assert!(parse_server("bad@1.2.3.4:5").is_err());
    }

    #[test]
    fn companion_presets_pair_and_custom_isolated() {
        assert_eq!(
            companion_presets("wss://p2pcli.aiqji.cn"),
            vec!["wss://p2pcli.yscopy.cn".to_string()]
        );
        assert_eq!(
            companion_presets("https://p2pcli.aiqji.cn/"),
            vec!["wss://p2pcli.yscopy.cn".to_string()]
        );
        assert_eq!(
            companion_presets("wss://p2pcli.yscopy.cn"),
            vec!["wss://p2pcli.aiqji.cn".to_string()]
        );
        assert!(companion_presets("wss://my-own-rdv.example.com").is_empty());
    }

    #[test]
    fn aggregate_status_and_code_priority() {
        assert_eq!(
            aggregate_status(&[
                RdvStatus::Offline { error: "down".into() },
                RdvStatus::Online,
            ]),
            RdvStatus::Online
        );
        assert_eq!(
            aggregate_status(&[
                RdvStatus::Offline { error: "down".into() },
                RdvStatus::Connecting,
            ]),
            RdvStatus::Connecting
        );
        assert_eq!(
            aggregate_status(&[
                RdvStatus::Offline { error: "primary".into() },
                RdvStatus::Offline { error: "standby".into() },
            ]),
            RdvStatus::Offline { error: "primary".into() }
        );
        assert_eq!(
            aggregate_code(&[Some("111222333".into()), Some("444555666".into())]),
            Some("111222333".into())
        );
        assert_eq!(
            aggregate_code(&[None, Some("444555666".into())]),
            Some("444555666".into())
        );
    }

    #[test]
    fn merge_lookup_prefers_online_and_expected() {
        let id_a = iroh::SecretKey::generate().public();
        let id_b = iroh::SecretKey::generate().public();
        let found = |id: EndpointId, online: bool| RdvResponse::Found {
            endpoint_id: id,
            name: "dev".into(),
            platform: "macos".into(),
            online,
            addr: None,
        };

        // 主服务器 NotFound，备选服务器 Online Found → 返回备选在线
        let (slot, res) = merge_lookup_results(
            vec![(0, Ok(RdvResponse::NotFound)), (1, Ok(found(id_a, true)))],
            None,
        );
        assert_eq!(slot, Some(1));
        assert!(matches!(res, Ok(RdvResponse::Found { endpoint_id, online: true, .. }) if endpoint_id == id_a));

        // 主服务器失败，备选服务器 Online Found → 返回备选在线
        let (slot, res) = merge_lookup_results(
            vec![(0, Err(anyhow!("timeout"))), (1, Ok(found(id_a, true)))],
            None,
        );
        assert_eq!(slot, Some(1));
        assert!(res.is_ok());

        // 两个都在线但预期公钥匹配备选 → 选匹配预期公钥的
        let (slot, res) = merge_lookup_results(
            vec![(0, Ok(found(id_a, true))), (1, Ok(found(id_b, true)))],
            Some(id_b),
        );
        assert_eq!(slot, Some(1));
        assert!(matches!(res, Ok(RdvResponse::Found { endpoint_id, .. }) if endpoint_id == id_b));

        // 主服务器 NotFound、备选出错（例如国内网络连不上 Cloudflare）→ 返回 NotFound
        let (slot, res) = merge_lookup_results(
            vec![(0, Ok(RdvResponse::NotFound)), (1, Err(anyhow!("cf blocked")))],
            None,
        );
        assert_eq!(slot, None);
        assert!(matches!(res, Ok(RdvResponse::NotFound)));

        // 主服务器出错、备选 NotFound → 返回主服务器错误
        let (slot, res) = merge_lookup_results(
            vec![(0, Err(anyhow!("primary down"))), (1, Ok(RdvResponse::NotFound))],
            None,
        );
        assert_eq!(slot, None);
        assert!(res.unwrap_err().to_string().contains("primary down"));
    }
}
