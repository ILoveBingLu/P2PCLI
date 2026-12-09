//! 好友共享中继、P2P 一键借出采用，以及 Peer-Assisted 双对称 NAT 加密跳板（ALPN_HOP）端到端测试。
//! 覆盖：
//! 1. 默认严格白名单：受信/已配对放行，陌生人/篡改 Token 403 拒绝，并发限制 403，Token 吊销/踢出后秒断 + 拒绝重连；
//! 2. 流量配额熔断：触发日配额熔断后立刻断开活跃借用会话并 403 拒绝接入，清零后恢复；
//! 3. P2P 一键借出：Lender 经 `ALPN_TERM` 推送 `RelayOfferCard` 通知 Borrower，采用后立刻写入中继池并解封远程画面；
//! 4. Dual Symmetric NAT + `ALPN_HOP`：在 `SimDualSymmetricNat` 下彻底阻断 A ↔ B 直连、关闭公网中继，经好友 C 点击一次授权转发密文，完成远程命令与 >= 5 帧远程画面并验证 C 侧零明文泄露。
#![cfg(feature = "host")]

use std::collections::BTreeMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::Result;
use bytes::Bytes;
use futures_util::SinkExt as _;
use iroh::endpoint::transports::{
    CustomEndpoint, CustomSender, CustomTransport, RecvInfo, Transmit,
};
use iroh::{EndpointAddr, EndpointId, RelayUrl, SecretKey, TransportAddr};
use iroh_base::CustomAddr;
use p2pcli_core::client::TermEvent;
use p2pcli_core::friend_relay::FriendRelayConfig;
use p2pcli_core::host::{
    BoxFuture, Decision, HostDelegate, HostEvent, HopRequest, IncomingRequest, RelayOfferRequest,
    ScreenDecision, ScreenRequest,
};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::path::{PathInfo, PathKind};
use p2pcli_core::relay::{
    RelayEntry, RelayPoolConfig, ScreenPathAllowance, ScreenRelayPolicy,
    build_rustls_client_config, normalize_fingerprint,
};
use p2pcli_core::screen::{
    CaptureOptions, ColorFormat, DisplayInfo, EncodedFrame, PauseReason, Quality, ScreenBackend,
    ScreenCapture, ScreenEvent, ScreenOpen, VideoConfig, ViewerMsg,
};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

const SIM_NAT_TRANSPORT_ID: u64 = 0x7032_706e_6174_0001;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-friend-mesh-{tag}-{:x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct TestDelegate {
    allow_screen: Mutex<ScreenDecision>,
    allow_relay_offer: AtomicBool,
    allow_hop: AtomicBool,
    relay_offers: Mutex<Vec<RelayOfferRequest>>,
    hop_requests: Mutex<Vec<HopRequest>>,
    hop_approve_calls: AtomicUsize,
    events: Mutex<Vec<HostEvent>>,
    /// 自动借出：收到的名片、收回的地址
    auto_offers: Mutex<Vec<RelayOfferRequest>>,
    withdrawn: Mutex<Vec<(String, String)>>,
}

impl TestDelegate {
    fn permissive() -> Arc<Self> {
        Arc::new(Self {
            allow_screen: Mutex::new(ScreenDecision {
                allow: true,
                control: true,
                privacy: false,
            }),
            allow_relay_offer: AtomicBool::new(true),
            allow_hop: AtomicBool::new(true),
            ..Default::default()
        })
    }
}

impl HostDelegate for TestDelegate {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Allow { trust: false } })
    }

    fn event(&self, ev: HostEvent) {
        self.events.lock().unwrap().push(ev);
    }

    fn approve_screen(&self, _req: ScreenRequest) -> BoxFuture<ScreenDecision> {
        let d = *self.allow_screen.lock().unwrap();
        Box::pin(async move { d })
    }

    fn approve_relay_offer(&self, req: RelayOfferRequest) -> BoxFuture<bool> {
        self.relay_offers.lock().unwrap().push(req);
        let ok = self.allow_relay_offer.load(Ordering::Relaxed);
        Box::pin(async move { ok })
    }

    fn auto_adopt_relay_offer(&self, req: RelayOfferRequest) -> BoxFuture<p2pcli_core::presence::OfferReply> {
        let exp = req.offer.expires_at_unix;
        self.auto_offers.lock().unwrap().push(req);
        Box::pin(async move { p2pcli_core::presence::OfferReply { accepted: true, message: None, expires_at: exp } })
    }

    fn withdraw_relay(&self, remote: String, url: String) -> BoxFuture<()> {
        self.withdrawn.lock().unwrap().push((remote, url));
        Box::pin(async {})
    }

    fn approve_hop(&self, req: HopRequest) -> BoxFuture<bool> {
        self.hop_approve_calls.fetch_add(1, Ordering::Relaxed);
        self.hop_requests.lock().unwrap().push(req);
        let ok = self.allow_hop.load(Ordering::Relaxed);
        Box::pin(async move { ok })
    }
}

struct FakeScreenBackend {
    produced: AtomicUsize,
}

impl FakeScreenBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            produced: AtomicUsize::new(0),
        })
    }
}

struct FakeCapture {
    produced: Arc<AtomicUsize>,
    key: AtomicBool,
}

impl ScreenBackend for FakeScreenBackend {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        Ok(vec![DisplayInfo {
            id: "1".into(),
            name: "主显示器".into(),
            width: 1920,
            height: 1080,
            primary: true,
            ..Default::default()
        }])
    }

    fn check_capture(&self) -> Result<()> {
        Ok(())
    }

    fn check_control(&self) -> Result<()> {
        Ok(())
    }

    fn start(&self, _opts: CaptureOptions) -> Result<Arc<dyn ScreenCapture>> {
        Ok(Arc::new(FakeCapture {
            produced: Arc::new(AtomicUsize::new(self.produced.load(Ordering::Relaxed))),
            key: AtomicBool::new(true),
        }))
    }

    fn inject(&self, _display: &str, _ev: &p2pcli_core::screen::InputEvent) -> Result<()> {
        Ok(())
    }
}

impl ScreenCapture for FakeCapture {
    fn next_frame(&self) -> BoxFuture<Result<EncodedFrame>> {
        let is_key = self.key.swap(false, Ordering::Relaxed);
        let produced = self.produced.clone();
        Box::pin(async move {
            sleep(Duration::from_millis(12)).await;
            produced.fetch_add(1, Ordering::Relaxed);
            Ok(EncodedFrame {
                key: is_key,
                ts_us: 0,
                // 超过 4 KiB，确保单帧与多帧均产生可观密文转发字节
                data: avcc_nal(if is_key { 0x65 } else { 0x41 }, if is_key { 24_000 } else { 6_000 }),
                config: is_key.then(|| VideoConfig {
                    codec: "avc1.640028".into(),
                    width: 1920,
                    height: 1080,
                    description: "AQ==".into(),
                    full_range: false,
                    primaries: Default::default(),
                    chroma444: false,
                }),
            })
        })
    }

    fn request_keyframe(&self) {
        self.key.store(true, Ordering::Relaxed);
    }

    fn set_bitrate(&self, _bps: u32) {}

    fn color(&self) -> ColorFormat {
        ColorFormat::default()
    }
}

fn direct_local_addr(node: &Node) -> EndpointAddr {
    let addrs = node
        .endpoint
        .bound_sockets()
        .into_iter()
        .filter(|s| s.is_ipv4())
        .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())));
    EndpointAddr::from_parts(node.id(), addrs)
}

fn base_offline_cfg(dir: &PathBuf) -> NodeConfig {
    NodeConfig {
        data_dir: dir.clone(),
        offline: true,
        lan: false,
        ..Default::default()
    }
}

fn build_tls_client_cfg(fingerprint: &str) -> rustls::ClientConfig {
    let norm = normalize_fingerprint(fingerprint).expect("valid sha256 fingerprint");
    let raw = hex::decode(norm).expect("hex decoded fingerprint");
    let arr: [u8; 32] = raw.try_into().expect("32-byte sha256 digest");
    // 用 127.0.0.1 连回环自签证书时直接钉选公钥指纹
    build_rustls_client_config(&[("127.0.0.1".to_string(), arr)]).unwrap()
}

async fn raw_relay_connect(
    relay_url: &str,
    key: SecretKey,
    fingerprint: &str,
    token: Option<&str>,
) -> std::result::Result<iroh_relay::client::Client, String> {
    let parsed: RelayUrl = relay_url.parse().map_err(|e| format!("{e}"))?;
    let dns = iroh::dns::DnsResolver::new();
    let tls_cfg = build_tls_client_cfg(fingerprint);
    let mut builder = iroh_relay::client::ClientBuilder::new(parsed, key, dns).tls_client_config(tls_cfg);
    if let Some(tok) = token {
        builder = builder.auth_token(tok.to_string());
    }
    timeout(Duration::from_secs(5), builder.connect())
        .await
        .map_err(|_| "connect timeout".to_string())?
        .map_err(|e| format!("{e:#}"))
}

async fn wait_until<F, Fut>(limit: Duration, mut pred: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if pred().await {
            return true;
        }
        sleep(Duration::from_millis(50)).await;
    }
    false
}

/// 严苛双对称 NAT 仿真传输层：A ↔ B 之间任意直连报文一律丢弃并计数，仅放行 A ↔ C 与 B ↔ C。
#[derive(Clone, Debug)]
struct SimDualSymmetricNat {
    a_id: EndpointId,
    b_id: EndpointId,
    inboxes: Arc<Mutex<BTreeMap<EndpointId, mpsc::Sender<SimPacket>>>>,
    direct_ab_dropped: Arc<AtomicU64>,
}

#[derive(Debug)]
struct SimPacket {
    from: CustomAddr,
    data: Bytes,
}

impl SimDualSymmetricNat {
    fn new(a_id: EndpointId, b_id: EndpointId) -> Self {
        Self {
            a_id,
            b_id,
            inboxes: Arc::new(Mutex::new(BTreeMap::new())),
            direct_ab_dropped: Arc::new(AtomicU64::new(0)),
        }
    }

    fn nat_addr(id: EndpointId) -> CustomAddr {
        CustomAddr::from((SIM_NAT_TRANSPORT_ID, id.as_bytes().as_slice()))
    }

    fn parse_addr(addr: &CustomAddr) -> io::Result<EndpointId> {
        if addr.id() != SIM_NAT_TRANSPORT_ID {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "wrong transport id"));
        }
        let raw: &[u8; 32] = addr
            .data()
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "wrong addr len"))?;
        EndpointId::from_bytes(raw).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad id"))
    }

    fn transport(&self, id: EndpointId) -> Arc<SimNatTransport> {
        let (tx, rx) = mpsc::channel(4096);
        self.inboxes.lock().unwrap().insert(id, tx);
        Arc::new(SimNatTransport {
            id,
            hub: self.clone(),
            rx: Mutex::new(Some(rx)),
        })
    }
}

#[derive(Debug)]
struct SimNatTransport {
    id: EndpointId,
    hub: SimDualSymmetricNat,
    rx: Mutex<Option<mpsc::Receiver<SimPacket>>>,
}

impl CustomTransport for SimNatTransport {
    fn bind(&self) -> io::Result<Box<dyn CustomEndpoint>> {
        let rx = self
            .rx
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| io::Error::other("already bound"))?;
        Ok(Box::new(SimNatEndpoint {
            id: self.id,
            hub: self.hub.clone(),
            rx,
            local: n0_watcher::Watchable::new(vec![SimDualSymmetricNat::nat_addr(self.id)]),
        }))
    }
}

#[derive(Debug)]
struct SimNatEndpoint {
    id: EndpointId,
    hub: SimDualSymmetricNat,
    rx: mpsc::Receiver<SimPacket>,
    local: n0_watcher::Watchable<Vec<CustomAddr>>,
}

impl CustomEndpoint for SimNatEndpoint {
    fn watch_local_addrs(&self) -> n0_watcher::Direct<Vec<CustomAddr>> {
        self.local.watch()
    }

    fn create_sender(&self) -> Arc<dyn CustomSender> {
        Arc::new(SimNatSender {
            from: self.id,
            hub: self.hub.clone(),
        })
    }

    fn poll_recv(
        &mut self,
        cx: &mut Context,
        bufs: &mut [io::IoSliceMut<'_>],
        metas: &mut [noq_udp::RecvMeta],
        recv_infos: &mut [RecvInfo],
    ) -> Poll<io::Result<usize>> {
        if bufs.is_empty() {
            return Poll::Ready(Ok(0));
        }
        loop {
            let mut batch = Vec::new();
            match self.rx.poll_recv_many(cx, &mut batch, bufs.len()) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(0) => return Poll::Pending,
                Poll::Ready(_) => {}
            }
            let local_addr = SimDualSymmetricNat::nat_addr(self.id);
            let mut count = 0;
            for pkt in batch {
                if count >= bufs.len() {
                    break;
                }
                if bufs[count].len() < pkt.data.len() {
                    continue;
                }
                bufs[count][..pkt.data.len()].copy_from_slice(&pkt.data);
                recv_infos[count] = RecvInfo::new(pkt.from, Some(local_addr.clone()));
                metas[count].len = pkt.data.len();
                metas[count].stride = pkt.data.len();
                count += 1;
            }
            if count > 0 {
                return Poll::Ready(Ok(count));
            }
        }
    }

    fn max_transmit_segments(&self) -> NonZeroUsizeGuard {
        std::num::NonZeroUsize::MIN
    }
}

type NonZeroUsizeGuard = std::num::NonZeroUsize;

#[derive(Debug)]
struct SimNatSender {
    from: EndpointId,
    hub: SimDualSymmetricNat,
}

impl CustomSender for SimNatSender {
    fn is_valid_send_addr(&self, addr: &CustomAddr) -> bool {
        addr.id() == SIM_NAT_TRANSPORT_ID
    }

    fn poll_send(
        &self,
        _cx: &mut Context,
        dst: &CustomAddr,
        _src: Option<&CustomAddr>,
        transmit: &Transmit<'_>,
    ) -> Poll<io::Result<()>> {
        let Ok(to) = SimDualSymmetricNat::parse_addr(dst) else {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid sim nat addr",
            )));
        };
        // 严格对称 NAT：直接丢弃 A ↔ B 之间的任何尝试直连报文
        if (self.from == self.hub.a_id && to == self.hub.b_id)
            || (self.from == self.hub.b_id && to == self.hub.a_id)
        {
            self.hub.direct_ab_dropped.fetch_add(1, Ordering::Relaxed);
            return Poll::Ready(Ok(()));
        }

        let tx = self.hub.inboxes.lock().unwrap().get(&to).cloned();
        if let Some(tx) = tx {
            let seg = transmit
                .segment_size
                .unwrap_or(transmit.contents.len())
                .max(1);
            let from_addr = SimDualSymmetricNat::nat_addr(self.from);
            for chunk in transmit.contents.chunks(seg) {
                let _ = tx.try_send(SimPacket {
                    from: from_addr.clone(),
                    data: Bytes::copy_from_slice(chunk),
                });
            }
        }
        Poll::Ready(Ok(()))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn friend_relay_whitelist_403_deny_and_token_revoke_instant_kick() {
    let _dir_owner = TempDirGuard::new("whitelist-owner");
    let _dir_borrower = TempDirGuard::new("whitelist-borrower");
    let delegate = TestDelegate::permissive();

    let owner = Node::start(base_offline_cfg(&_dir_owner.0), delegate.clone())
        .await
        .unwrap();

    let trusted_key = SecretKey::generate();
    let paired_key = SecretKey::generate();
    let stranger_key = SecretKey::generate();
    let token_key = SecretKey::generate();

    owner
        .host
        .trust
        .add(&trusted_key.public(), "受信好友", "macos")
        .unwrap();
    owner
        .host
        .paired
        .add(&paired_key.public(), "已配对好友", "windows")
        .unwrap();

    let cfg = FriendRelayConfig {
        enabled: true,
        https_port: 0,
        quic_port: None,
        loopback_only: true,
        auto_portmap: false,
        max_concurrent_friends: 1,
        per_client_mbps: 20,
        total_mbps: 40,
        ..Default::default()
    };
    let status = owner.friend_relay().start(cfg).await.unwrap();
    assert!(status.running);
    let url = status.primary_url.clone().unwrap();
    let fp = status.tls_fingerprint.clone().unwrap();

    // 1. 陌生人无 Token：403 拒绝
    let err_stranger = raw_relay_connect(&url, stranger_key.clone(), &fp, None)
        .await
        .err()
        .unwrap();
    assert!(
        err_stranger.contains("403"),
        "expected 403 deny for stranger, got: {err_stranger}"
    );

    // 2. 陌生人篡改签名 Token：403 拒绝
    let err_tampered = raw_relay_connect(
        &url,
        stranger_key.clone(),
        &fp,
        Some("frt1.eyJ0aWQiOiJmYWtlIiwibGJsIjoiYmFkIn0.bad_signature"),
    )
    .await
    .err()
    .unwrap();
    assert!(
        err_tampered.contains("403"),
        "expected 403 deny for tampered token, got: {err_tampered}"
    );

    // 3. 受信好友免 Token 直接放行
    let trusted_client = raw_relay_connect(&url, trusted_key.clone(), &fp, None)
        .await
        .expect("trusted peer should connect");
    assert!(
        wait_until(Duration::from_secs(3), || async {
            owner.friend_relay().status(Some(&owner)).active_peers.len() == 1
        })
        .await
    );
    assert_eq!(
        owner.friend_relay().status(Some(&owner)).active_peers[0].auth_source,
        "受信好友"
    );

    // 4. 并发名额已满（max_concurrent_friends=1）：第二个已配对好友被 403 拒绝
    let err_cap = raw_relay_connect(&url, paired_key.clone(), &fp, None)
        .await
        .err()
        .unwrap();
    assert!(
        err_cap.contains("403"),
        "expected 403 over max concurrent friends, got: {err_cap}"
    );

    // 释放受信好友连接后，已配对好友免 Token 可连入
    let (_rs, mut sink) = trusted_client.split();
    let _ = sink.close().await;
    assert!(
        wait_until(Duration::from_secs(3), || async {
            owner.friend_relay().status(Some(&owner)).active_peers.is_empty()
        })
        .await
    );
    let paired_client = raw_relay_connect(&url, paired_key.clone(), &fp, None)
        .await
        .expect("paired peer should connect once slot free");
    let (_rs, mut psink) = paired_client.split();
    let _ = psink.close().await;
    assert!(
        wait_until(Duration::from_secs(3), || async {
            owner.friend_relay().status(Some(&owner)).active_peers.is_empty()
        })
        .await
    );

    // 5. 签发短期邀请 Token 并建真实借用连接；吊销后立即断开活跃连接 + 403 拒绝后续重连
    let (tok_rec, _link, _offer) = owner
        .friend_relay()
        .issue_token("临时好友测试", Some(&token_key.public().to_string()), 3600)
        .unwrap();

    let active_tok_client = raw_relay_connect(&url, token_key.clone(), &fp, Some(&tok_rec.token))
        .await
        .expect("valid short-term token should connect");
    assert!(
        wait_until(Duration::from_secs(3), || async {
            let peers = owner.friend_relay().status(Some(&owner)).active_peers;
            peers.len() == 1 && peers[0].auth_source == "短期邀请 Token"
        })
        .await
    );

    // 吊销 Token：活跃连接立刻断开（on_disconnect + active_peers 清零），新连 403
    assert!(owner.friend_relay().revoke_token(&tok_rec.id).unwrap());
    assert!(
        wait_until(Duration::from_secs(4), || async {
            owner.friend_relay().status(Some(&owner)).active_peers.is_empty()
        })
        .await,
        "revoked token peer should be disconnected immediately"
    );
    let err_revoked = raw_relay_connect(&url, token_key.clone(), &fp, Some(&tok_rec.token))
        .await
        .err()
        .unwrap();
    assert!(
        err_revoked.contains("403"),
        "revoked token reconnect should be 403, got: {err_revoked}"
    );
    drop(active_tok_client);

    // 6. 一键踢出 + 屏蔽，再解除屏蔽恢复接入
    let _paired_live = raw_relay_connect(&url, paired_key.clone(), &fp, None)
        .await
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(3), || async {
            owner.friend_relay().status(Some(&owner)).active_peers.len() == 1
        })
        .await
    );
    owner
        .friend_relay()
        .kick_peer(&paired_key.public().to_string(), true, true)
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(3), || async {
            owner.friend_relay().status(Some(&owner)).active_peers.is_empty()
        })
        .await
    );
    let err_blocked = raw_relay_connect(&url, paired_key.clone(), &fp, None)
        .await
        .err()
        .unwrap();
    assert!(
        err_blocked.contains("403"),
        "blocked peer should be 403, got: {err_blocked}"
    );
    assert!(
        owner
            .friend_relay()
            .unblock_peer(&paired_key.public().to_string())
            .unwrap()
    );
    let unblocked_client = raw_relay_connect(&url, paired_key, &fp, None)
        .await
        .expect("unblocked paired peer should reconnect");
    let (_rs, mut usink) = unblocked_client.split();
    let _ = usink.close().await;

    owner.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn friend_relay_quota_circuit_breaker_trips_and_drops_sessions() {
    let _dir_owner = TempDirGuard::new("quota-owner");
    let _dir_client = TempDirGuard::new("quota-client");
    let delegate = TestDelegate::permissive();

    let mut owner_cfg = base_offline_cfg(&_dir_owner.0);
    // Owner 自身只经此本地好友中继通信，确保测试连接走中继转发
    owner_cfg.relay_only = true;
    let owner = Node::start(owner_cfg, delegate.clone()).await.unwrap();
    owner.host.set_screen_backend(FakeScreenBackend::new());

    let friend_relay_cfg = FriendRelayConfig {
        enabled: true,
        https_port: 0,
        quic_port: None,
        loopback_only: true,
        auto_portmap: false,
        max_concurrent_friends: 4,
        allow_screen: true,
        max_screen_mbps: 20,
        // 设定 16 KiB 日配额熔断门槛（单帧视频数据 > 24 KiB，必然立刻触顶熔断）
        daily_quota_bytes_override: Some(16 * 1024),
        ..Default::default()
    };
    let status = owner.friend_relay().start(friend_relay_cfg).await.unwrap();
    let relay_url: RelayUrl = status.primary_url.clone().unwrap().parse().unwrap();
    let fp = status.tls_fingerprint.clone().unwrap();

    // 为 Client 签发正式中继入口与 Token
    let pool_for_client = RelayPoolConfig {
        include_official: false,
        entries: vec![RelayEntry {
            id: "friend-local".into(),
            name: "Owner Relay".into(),
            url: status.primary_url.clone().unwrap(),
            token: None,
            tls_fingerprint: Some(fp.clone()),
            enabled: true,
            allow_screen: true,
            max_screen_mbps: Some(20),
            quic_port: Some(0),
        }],
        device_preferred: Default::default(),
    };
    let mut client_cfg = base_offline_cfg(&_dir_client.0);
    client_cfg.relay_only = true;
    client_cfg.relay_pool = Some(pool_for_client.clone());
    let client = Node::start(client_cfg, delegate.clone()).await.unwrap();

    // 把 Client 与 Owner 互相加入信任/重配 Owner 的中继池以便双方均挂到同一个 Friend Relay 上
    owner
        .host
        .trust
        .add(&client.id(), "QuotaClient", "macos")
        .unwrap();
    let mut owner_next_cfg = base_offline_cfg(&_dir_owner.0);
    owner_next_cfg.relay_only = true;
    owner_next_cfg.relay_pool = Some(pool_for_client);
    let owner2 = owner
        .prepare_update(owner_next_cfg, delegate.clone())
        .await
        .unwrap();
    owner.stop_rendezvous().await;
    owner2.activate();
    owner.endpoint.close().await;

    // 双方均连上 Owner 的 Friend Relay 后建立全中继 QUIC 连接
    let _ = wait_until(Duration::from_secs(5), || async {
        owner2.endpoint.online().await;
        client.endpoint.online().await;
        owner2.friend_relay().status(Some(&owner2)).active_peers.len() >= 2
    })
    .await;

    let remote = client
        .connect_addr(
            EndpointAddr::from_parts(owner2.id(), [TransportAddr::Relay(relay_url.clone())]),
            Some(owner2.host.password()),
        )
        .await
        .expect("client should connect through friend relay");
    assert_eq!(remote.path().kind, PathKind::Relay);

    // 开启画面推流产生 > 24 KiB 中继转发流量以触发 16 KiB 日配额熔断
    let (_started, mut input, mut output) = remote
        .open_screen(ScreenOpen {
            quality: Quality::Balanced,
            control: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let mut seen_frames = 0usize;
    while seen_frames < 4 {
        match timeout(Duration::from_secs(5), output.next()).await {
            Ok(Ok(Some(ScreenEvent::Frame { seq, .. }))) => {
                seen_frames += 1;
                let _ = input.send(&ViewerMsg::Ack { seq }).await;
            }
            Ok(Ok(Some(_))) => {}
            _ => break,
        }
    }
    assert!(seen_frames >= 1, "at least one frame triggers > 24KB quota");

    // 验证 200ms 计费循环在 3 秒内触发日配额熔断、清掉所有外部连接
    let tripped = wait_until(Duration::from_secs(4), || async {
        let st = owner2.friend_relay().status(Some(&owner2));
        st.quota_tripped_reason.is_some() && st.active_peers.is_empty()
    })
    .await;
    assert!(tripped, "quota circuit breaker should trip and drop active sessions");

    // 熔断后，新连接也被 403 拒绝
    let err_after_trip = raw_relay_connect(
        status.primary_url.as_ref().unwrap(),
        SecretKey::generate(),
        &fp,
        None,
    )
    .await
    .err()
    .unwrap();
    assert!(
        err_after_trip.contains("403"),
        "expected 403 after quota tripped, got: {err_after_trip}"
    );

    // 清零今日配额后，白名单好友立即恢复正常接入
    owner2.friend_relay().reset_daily_quota().unwrap();
    let after_reset_st = owner2.friend_relay().status(Some(&owner2));
    assert!(after_reset_st.quota_tripped_reason.is_none());

    let extra_friend = SecretKey::generate();
    owner2
        .host
        .trust
        .add(&extra_friend.public(), "AfterReset", "linux")
        .unwrap();
    let re_client = raw_relay_connect(
        status.primary_url.as_ref().unwrap(),
        extra_friend,
        &fp,
        None,
    )
    .await
    .expect("whitelist peer should reconnect after daily quota reset");
    let (_rs, mut rsink) = re_client.split();
    let _ = rsink.close().await;

    client.shutdown().await;
    owner2.shutdown().await;
}

/// 一键借出：分享的一方经在线探测连接请好友从它那边连一次中继（真连、验口令），再把名片推过去、收回。
/// 受信任的设备才自动采用；配对过的能帮忙测、但不自动采用；陌生设备什么都不做
#[tokio::test(flavor = "multi_thread")]
async fn presence_relay_check_auto_lend_and_withdraw() {
    use p2pcli_core::presence::{self, RelayCheckAnswer};
    let dir_owner = TempDirGuard::new("auto-owner");
    let dir_friend = TempDirGuard::new("auto-friend");
    let dir_paired = TempDirGuard::new("auto-paired");
    let dir_stranger = TempDirGuard::new("auto-stranger");
    let friend_delegate = TestDelegate::permissive();
    let paired_delegate = TestDelegate::permissive();
    let owner = Node::start(base_offline_cfg(&dir_owner.0), TestDelegate::permissive()).await.unwrap();
    let friend = Node::start(base_offline_cfg(&dir_friend.0), friend_delegate.clone()).await.unwrap();
    let paired = Node::start(base_offline_cfg(&dir_paired.0), paired_delegate.clone()).await.unwrap();
    let stranger = Node::start(base_offline_cfg(&dir_stranger.0), TestDelegate::permissive()).await.unwrap();

    // 好友信任分享的一方；另一台只是配对过
    friend.host.trust.add(&owner.id(), "分享的一方", "macos").unwrap();
    paired.host.paired.add(&owner.id(), "分享的一方", "macos").unwrap();

    let status = owner
        .friend_relay()
        .start(FriendRelayConfig {
            enabled: true,
            https_port: 0,
            quic_port: None,
            loopback_only: true,
            auto_portmap: false,
            ..Default::default()
        })
        .await
        .unwrap();
    let url = status.primary_url.clone().unwrap();
    let mgr = owner.friend_relay();

    // 1. 好友从它那边真连一次：口令是只给它签的，连得通
    let conn = presence::connect(&owner.endpoint, direct_local_addr(&friend)).await.unwrap();
    let card = mgr.auto_card(&friend.id().to_string(), "连通测试", &url, 600, None).unwrap();
    let answer = presence::ask_relay_check(&conn, card).await.unwrap();
    assert!(matches!(answer, Some(RelayCheckAnswer::Reached { .. })), "好友应该连得通：{answer:?}");
    // 口令签给别人的：好友连上去会被拒
    let card = mgr.auto_card(&stranger.id().to_string(), "连通测试", &url, 600, None).unwrap();
    let answer = presence::ask_relay_check(&conn, card).await.unwrap();
    assert!(matches!(answer, Some(RelayCheckAnswer::Failed { .. })), "别人的口令不该通：{answer:?}");
    // 地址连不上：测不通
    let card = mgr.auto_card(&friend.id().to_string(), "连通测试", "https://127.0.0.1:1", 600, None).unwrap();
    let answer = presence::ask_relay_check(&conn, card).await.unwrap();
    assert!(matches!(answer, Some(RelayCheckAnswer::Failed { .. })), "连不上的地址应该测不通：{answer:?}");

    // 2. 推名片：受信任的好友自动采用，带回口令过期时间
    let card = mgr.auto_card(&friend.id().to_string(), "借给 好友", &url, 7 * 86_400, Some("分享的一方".into())).unwrap();
    let exp = card.expires_at_unix;
    let reply = presence::push_relay_offer(&conn, card).await.unwrap().expect("新版本应该认");
    assert!(reply.accepted, "受信任的设备应该自动采用：{reply:?}");
    assert_eq!(reply.expires_at, exp);
    let got = friend_delegate.auto_offers.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].remote, owner.id().to_string());
    assert_eq!(got[0].offer.url, url);
    assert!(friend_delegate.relay_offers.lock().unwrap().is_empty(), "自动借出不该弹窗");

    // 3. 收回
    presence::withdraw_relay(&conn, &url).await.unwrap();
    assert_eq!(friend_delegate.withdrawn.lock().unwrap().clone(), vec![(owner.id().to_string(), url.clone())]);

    // 4. 只配对过的：能帮忙测，但不自动采用
    let conn = presence::connect(&owner.endpoint, direct_local_addr(&paired)).await.unwrap();
    let card = mgr.auto_card(&paired.id().to_string(), "连通测试", &url, 600, None).unwrap();
    assert!(matches!(presence::ask_relay_check(&conn, card).await.unwrap(), Some(RelayCheckAnswer::Reached { .. })));
    let card = mgr.auto_card(&paired.id().to_string(), "借给", &url, 600, None).unwrap();
    let reply = presence::push_relay_offer(&conn, card).await.unwrap().unwrap();
    assert!(!reply.accepted, "只配对过的不该自动采用");
    assert!(paired_delegate.auto_offers.lock().unwrap().is_empty());

    // 5. 陌生设备：不帮测，不收名片
    let conn = presence::connect(&owner.endpoint, direct_local_addr(&stranger)).await.unwrap();
    let card = mgr.auto_card(&stranger.id().to_string(), "连通测试", &url, 600, None).unwrap();
    assert_eq!(presence::ask_relay_check(&conn, card.clone()).await.unwrap(), Some(RelayCheckAnswer::NotPaired));
    let reply = presence::push_relay_offer(&conn, card).await.unwrap().unwrap();
    assert!(!reply.accepted);

    // 自动签的口令不列在手动签发的口令里
    assert!(mgr.status(Some(&owner)).tokens.is_empty());
    let _ = (dir_owner, dir_friend, dir_paired, dir_stranger);
}

#[tokio::test(flavor = "multi_thread")]
async fn p2p_relay_offer_card_push_and_adopt_unlocks_screen() {
    let _dir_lender = TempDirGuard::new("offer-lender");
    let _dir_borrower = TempDirGuard::new("offer-borrower");
    let lender_delegate = TestDelegate::permissive();
    let borrower_delegate = TestDelegate::permissive();

    let lender = Node::start(base_offline_cfg(&_dir_lender.0), lender_delegate.clone())
        .await
        .unwrap();
    lender.host.set_screen_backend(FakeScreenBackend::new());

    let mut borrower_pool = RelayPoolConfig {
        include_official: false,
        entries: vec![RelayEntry {
            id: "restricted-public".into(),
            name: "Restricted Relay".into(),
            url: "https://relay.example.invalid".into(),
            token: None,
            tls_fingerprint: None,
            enabled: true,
            // 未采用好友中继前，公共受限中继禁止远程画面
            allow_screen: false,
            max_screen_mbps: None,
            quic_port: Some(0),
        }],
        device_preferred: Default::default(),
    };
    let mut borrower_cfg = base_offline_cfg(&_dir_borrower.0);
    borrower_cfg.relay_pool = Some(borrower_pool.clone());
    let borrower = Node::start(borrower_cfg, borrower_delegate.clone())
        .await
        .unwrap();

    // 先验证采用前：受限中继下 ScreenRelayPolicy 拦截画面
    let pre_policy = ScreenRelayPolicy::from_pool(&borrower_pool);
    assert_eq!(
        pre_policy.check(&PathInfo {
            kind: PathKind::Relay,
            rtt_ms: Some(25),
            remote: Some("https://relay.example.invalid".into()),
        }),
        Err(PauseReason::Relay)
    );

    // Lender 开启本机好友中继
    let status = lender
        .friend_relay()
        .start(FriendRelayConfig {
            enabled: true,
            https_port: 0,
            quic_port: None,
            loopback_only: true,
            auto_portmap: false,
            allow_screen: true,
            max_screen_mbps: 18,
            ..Default::default()
        })
        .await
        .unwrap();
    let relay_url: RelayUrl = status.primary_url.clone().unwrap().parse().unwrap();

    // Lender 先与 Borrower 建立直接控制连接并推送 RelayOfferCard
    lender
        .host
        .trust
        .add(&borrower.id(), "Borrower", "windows")
        .unwrap();
    let conn_to_borrower = lender
        .connect_addr(direct_local_addr(&borrower), Some(borrower.host.password()))
        .await
        .unwrap();

    let card = lender
        .friend_relay()
        .build_offer_for_peer(
            &borrower.id().to_string(),
            "Borrower",
            3600,
            Some("Lender".into()),
        )
        .unwrap();
    let (accepted, reason) = conn_to_borrower.offer_relay(card.clone()).await.unwrap();
    assert!(accepted, "offer should be accepted: {reason:?}");
    assert_eq!(borrower_delegate.relay_offers.lock().unwrap().len(), 1);
    drop(conn_to_borrower);

    // Borrower 采用该 RelayOfferCard 并热更新到 Node 中继池
    let adopted = borrower_pool
        .adopt_offer(&card, Some(&lender.id().to_string()))
        .unwrap();
    assert!(adopted.allow_screen);
    assert_eq!(adopted.max_screen_mbps, Some(18));

    // 采用后策略即刻放行远程画面
    let post_policy = ScreenRelayPolicy::from_pool(&borrower_pool);
    assert_eq!(
        post_policy.check(&PathInfo {
            kind: PathKind::Relay,
            rtt_ms: Some(15),
            remote: Some(card.url.clone()),
        }),
        Ok(ScreenPathAllowance::Relay {
            max_bitrate_bps: 18_000_000,
        })
    );

    // 验证实际经由刚采用的中继建立新连接并成功打开远程画面（完全关闭 IP 直连：relay_only=true）
    let mut lender_relay_only = base_offline_cfg(&_dir_lender.0);
    lender_relay_only.relay_only = true;
    lender_relay_only.relay_pool = Some(RelayPoolConfig {
        include_official: false,
        entries: vec![RelayEntry {
            token: None, // Lender 作为本机（LocalSelf）连接自己的中继，不应附带绑定给 Borrower 的 Token
            quic_port: Some(0),
            ..adopted.clone()
        }],
        device_preferred: Default::default(),
    });
    let lender_ro = lender
        .prepare_update(lender_relay_only, lender_delegate.clone())
        .await
        .unwrap();
    lender.stop_rendezvous().await;
    lender_ro.activate();
    lender.endpoint.close().await;

    let mut borrower_relay_only = base_offline_cfg(&_dir_borrower.0);
    borrower_relay_only.relay_only = true;
    borrower_relay_only.relay_pool = Some(RelayPoolConfig {
        entries: borrower_pool
            .entries
            .into_iter()
            .filter(|e| e.url != "https://relay.example.invalid")
            .map(|e| RelayEntry {
                quic_port: Some(0),
                ..e
            })
            .collect(),
        ..borrower_pool
    });
    let borrower_ro = borrower
        .prepare_update(borrower_relay_only, borrower_delegate.clone())
        .await
        .unwrap();
    borrower.stop_rendezvous().await;
    borrower_ro.activate();
    borrower.endpoint.close().await;

    timeout(Duration::from_secs(8), async {
        lender_ro.endpoint.online().await;
        borrower_ro.endpoint.online().await;
    })
    .await
    .expect("both endpoints should connect to adopted friend relay");

    let remote_screen_conn = borrower_ro
        .connect_addr(
            EndpointAddr::from_parts(lender_ro.id(), [TransportAddr::Relay(relay_url)]),
            Some(lender_ro.host.password()),
        )
        .await
        .expect("borrower should connect through adopted friend relay");
    assert_eq!(remote_screen_conn.path().kind, PathKind::Relay);

    let (started, mut input, mut output) = remote_screen_conn
        .open_screen(ScreenOpen {
            quality: Quality::Balanced,
            control: true,
            ..Default::default()
        })
        .await
        .expect("adopted friend relay must unlock remote screen");
    assert_eq!(started.display, "1");

    let mut frames = 0;
    while frames < 3 {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Frame { seq, .. } => {
                frames += 1;
                let _ = input.send(&ViewerMsg::Ack { seq }).await;
            }
            _ => {}
        }
    }
    assert!(frames >= 3);

    borrower_ro.shutdown().await;
    lender_ro.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn alpn_hop_dual_symmetric_nat_terminal_and_screen_zero_knowledge() {
    let _dir_a = TempDirGuard::new("hop-a");
    let _dir_b = TempDirGuard::new("hop-b");
    let _dir_c = TempDirGuard::new("hop-c");

    // 借助 load_or_create_key 生成并持久化 identity.key，使 A/B/C 公钥与 SimDualSymmetricNat 对齐
    let a_key = p2pcli_core::identity::load_or_create_key(&_dir_a.0).unwrap();
    let b_key = p2pcli_core::identity::load_or_create_key(&_dir_b.0).unwrap();
    let c_key = p2pcli_core::identity::load_or_create_key(&_dir_c.0).unwrap();
    let nat = SimDualSymmetricNat::new(a_key.public(), b_key.public());

    let del_a = TestDelegate::permissive();
    let del_b = TestDelegate::permissive();
    let del_c = TestDelegate::permissive();

    // 全部节点关闭 IP 传输 (relay_only=true) 且关闭公网中继 (offline=true + empty relay_pool)，
    // 唯一底层链路是严苛双对称 NAT 仿真网（硬丢弃 A <-> B 直连报文）。
    let cfg_c = NodeConfig {
        data_dir: _dir_c.0.clone(),
        offline: true,
        lan: false,
        relay_only: true,
        custom_transport: Some(nat.transport(c_key.public())),
        ..Default::default()
    };
    let node_c = Node::start(cfg_c, del_c.clone()).await.unwrap();
    assert_eq!(node_c.id(), c_key.public());

    let cfg_b = NodeConfig {
        data_dir: _dir_b.0.clone(),
        offline: true,
        lan: false,
        relay_only: true,
        custom_transport: Some(nat.transport(b_key.public())),
        ..Default::default()
    };
    let node_b = Node::start(cfg_b, del_b.clone()).await.unwrap();
    node_b.host.set_screen_backend(FakeScreenBackend::new());

    let cfg_a = NodeConfig {
        data_dir: _dir_a.0.clone(),
        offline: true,
        lan: false,
        relay_only: true,
        custom_transport: Some(nat.transport(a_key.public())),
        ..Default::default()
    };
    let node_a = Node::start(cfg_a, del_a.clone()).await.unwrap();

    // C 只信任好友 A 与好友 B
    node_c.host.trust.add(&node_a.id(), "FriendA", "macos").unwrap();
    node_c.host.trust.add(&node_b.id(), "FriendB", "windows").unwrap();

    // C 挂上密文观测探针验证零知识转发（不可出现任何明文口令/特征串）
    let observed_cipher = Arc::new(Mutex::new(Vec::<u8>::new()));
    let tap_buf = observed_cipher.clone();
    node_c.set_hop_forward_tap(Some(Arc::new(move |pkt: &[u8]| {
        let mut g = tap_buf.lock().unwrap();
        if g.len() < 1024 * 1024 {
            g.extend_from_slice(pkt);
        }
    })));

    let c_addr = EndpointAddr::from_parts(
        node_c.id(),
        [TransportAddr::Custom(SimDualSymmetricNat::nat_addr(node_c.id()))],
    );

    // 1. B 主动把自己在 C 上登记为跳板待命节点
    node_b.register_hop_standby(c_addr.clone()).await.unwrap();

    // 2. A 通过好友 C 的 ALPN_HOP 应用层加密跳板连向严格对称 NAT 后的 B（完全不传任何 B 的 IP/端口）
    let remote = node_a
        .connect_via_hop(
            c_addr,
            node_b.id(),
            Vec::new(),
            Some(node_b.host.password()),
            Some("FriendB".into()),
        )
        .await
        .expect("A should reach B purely through C's ALPN_HOP without direct IP");

    assert_eq!(remote.path().kind, PathKind::Hop);
    assert_eq!(
        del_c.hop_approve_calls.load(Ordering::Relaxed),
        1,
        "friend C owner must be asked to approve hop once"
    );
    assert_eq!(node_c.hop_sessions().len(), 1);
    assert_eq!(
        nat.direct_ab_dropped.load(Ordering::Relaxed),
        0,
        "A <-> B must not even have a direct address to attempt"
    );

    // 3. 在加密跳板链路上打开真实交互终端运行命令，确认回显秘密标记（算术求值避免仅匹配键盘回显）
    let secret_marker = "SECRET_HOP_TERM_MARKER_44556677";
    let (mut term_in, mut term_out) = remote
        .open_ephemeral_terminal(100, 30)
        .await
        .expect("open ephemeral terminal over ALPN_HOP");
    assert!(!term_out.shell.is_empty());
    #[cfg(windows)]
    term_in
        .write(b"echo SECRET_HOP_TERM_MARKER_$(44550000+6677); exit 0\r")
        .await
        .unwrap();
    #[cfg(not(windows))]
    term_in
        .write(b"echo SECRET_HOP_TERM_MARKER_$((44550000+6677)); exit 0\r")
        .await
        .unwrap();
    let mut term_text = String::new();
    let exit_code = loop {
        match timeout(Duration::from_secs(20), term_out.next())
            .await
            .expect("terminal output timeout over ALPN_HOP")
            .unwrap_or_else(|e| panic!("terminal stream error: {e:#}; output={term_text:?}"))
        {
            Some(TermEvent::Output(d)) => {
                if d.windows(4).any(|w| w == b"\x1b[6n") {
                    term_in.write(b"\x1b[1;1R").await.unwrap();
                }
                term_text.push_str(&String::from_utf8_lossy(&d));
            }
            Some(TermEvent::Exit(c)) => break c,
            None => panic!("terminal ended without exit code; output={term_text:?}"),
        }
    };
    assert_eq!(exit_code, Some(0));
    assert!(
        term_text.contains(secret_marker),
        "remote terminal output over ALPN_HOP should contain marker; output={term_text:?}"
    );

    // 4. 在同一条 ALPN_HOP 连接上打开远程画面并收到 >= 5 帧
    let (started, mut input, mut output) = remote
        .open_screen(ScreenOpen {
            quality: Quality::Balanced,
            control: true,
            ..Default::default()
        })
        .await
        .expect("ScreenRelayPolicy must allow remote screen over PathKind::Hop");
    assert_eq!(started.display, "1");

    let mut frame_count = 0usize;
    let mut saw_config = false;
    while frame_count < 5 {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Config(_) => saw_config = true,
            ScreenEvent::Frame { seq, .. } => {
                frame_count += 1;
                input.send(&ViewerMsg::Ack { seq }).await.unwrap();
            }
            _ => {}
        }
    }
    assert!(saw_config);
    assert!(frame_count >= 5);

    // 5. 零知识隐私校验：C 捕获了足够密文 (> 4 KiB)，但绝对不包含任何明文命令标记或视频编码头明文
    let captured = observed_cipher.lock().unwrap().clone();
    assert!(
        captured.len() > 4096,
        "C must forward >4KB ciphertext (got {})",
        captured.len()
    );
    assert!(
        !captured
            .windows(secret_marker.len())
            .any(|w| w == secret_marker.as_bytes()),
        "C must never observe plaintext terminal marker"
    );
    let codec_needle = b"avc1.640028";
    assert!(
        !captured
            .windows(codec_needle.len())
            .any(|w| w == codec_needle),
        "C must never observe plaintext video metadata"
    );

    // 6. C 可随时在控制端一键终止该跳板会话
    let sessions = node_c.hop_sessions();
    assert_eq!(sessions.len(), 1);
    assert!(sessions[0].bytes_a_to_b + sessions[0].bytes_b_to_a > 0);
    assert!(node_c.stop_hop_session(sessions[0].id));
    assert!(node_c.hop_sessions().is_empty());

    drop(input);
    drop(output);
    remote.close();
    node_a.shutdown().await;
    node_b.shutdown().await;
    node_c.shutdown().await;
}

/// 一个 NAL 的帧（4 字节长度 + NAL），和真编码器出的格式一样
fn avcc_nal(head: u8, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 4);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.resize(len + 4, head);
    out
}

/// 「复制给好友」的口令：没配对过的设备拿着它能连上；再点一次复制还是同一张口令，地址用给的那个
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn share_link_works_for_unpaired_friend_and_is_reused() {
    let dir = TempDirGuard::new("share-link");
    let owner = Node::start(base_offline_cfg(&dir.0), TestDelegate::permissive()).await.unwrap();
    let status = owner
        .friend_relay()
        .start(FriendRelayConfig {
            enabled: true,
            https_port: 0,
            quic_port: None,
            loopback_only: true,
            auto_portmap: false,
            ..Default::default()
        })
        .await
        .unwrap();
    let url = status.primary_url.clone().unwrap();
    let fp = status.tls_fingerprint.clone().unwrap();
    let mgr = owner.friend_relay();

    let (link, expires_at) = mgr.share_link(&url).unwrap();
    let entry = p2pcli_core::relay::parse_relay_link(&link).unwrap();
    assert_eq!(entry.url.trim_end_matches('/'), url.trim_end_matches('/'));
    assert_eq!(entry.tls_fingerprint.as_deref(), Some(fp.as_str()));
    let token = entry.token.clone().expect("口令里要带 token");

    // 再点一次复制：还是同一张口令，到期时间也不变
    let (again, again_expires) = mgr.share_link(&url).unwrap();
    assert_eq!(p2pcli_core::relay::parse_relay_link(&again).unwrap().token.as_deref(), Some(token.as_str()));
    assert_eq!(again_expires, expires_at);

    // 没配对过的设备：拿着口令能连上，不拿被拒
    let stranger = SecretKey::generate();
    assert!(raw_relay_connect(&url, stranger.clone(), &fp, None).await.is_err());
    raw_relay_connect(&url, stranger, &fp, Some(&token)).await.expect("拿着复制的口令应该连得上");

    // 列在手动口令里，收回以后再复制会签一张新的
    let rec = mgr.status(None).tokens.into_iter().find(|t| t.token == token).expect("复制的口令要列出来，能收回");
    assert!(mgr.revoke_token(&rec.id).unwrap());
    let (fresh, _) = mgr.share_link(&url).unwrap();
    assert_ne!(p2pcli_core::relay::parse_relay_link(&fresh).unwrap().token, Some(token));
}
