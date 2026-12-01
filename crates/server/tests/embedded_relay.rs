//! 端对端测试 `p2pcli-server` 嵌入式 iroh-relay：
//! - Bearer Token 鉴权、并发连接限制与断开释放、自签证书 SHA-256 指纹精确钉选
//! - `p2pcli://relay?...` 分享口令与终端二维码生成
//! - 双端纯中继模式通过自建中继直通，并自动解封远程画面（H.265 优先、码率上限与动态策略切换）

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures_util::SinkExt;
use iroh::{EndpointAddr, SecretKey};
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest, ScreenDecision, ScreenRequest};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::path::PathKind;
use p2pcli_core::relay::{
    RelayPoolConfig, ScreenRelayPolicy, build_rustls_client_config, normalized_host, parse_relay_link, probe_pool,
};
use p2pcli_core::screen::{
    CaptureOptions, ColorFormat, DisplayInfo, EncodedFrame, HostMsg, InputEvent, PauseReason, Quality, ScreenBackend,
    ScreenCapture, ScreenEvent, ScreenOpen, VideoCodec, VideoConfig, ViewerMsg,
};
use p2pcli_server::relay::{EmbeddedRelayConfig, RelayTlsMode, render_terminal_qr, start};
use tokio::time::timeout;

struct TestDelegate;

impl HostDelegate for TestDelegate {
    fn approve(&self, _: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Allow { trust: false } })
    }
    fn event(&self, _: HostEvent) {}
    fn approve_screen(&self, _: ScreenRequest) -> BoxFuture<ScreenDecision> {
        Box::pin(async {
            ScreenDecision {
                allow: true,
                control: true,
                privacy: false,
            }
        })
    }
}

#[derive(Default)]
struct FakeScreen {
    codec: Mutex<Option<VideoCodec>>,
    bitrate: AtomicU32,
}

struct FakeBackend(Arc<FakeScreen>);

struct FakeCapture {
    state: Arc<FakeScreen>,
    need_key: AtomicBool,
}

impl ScreenBackend for FakeBackend {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        Ok(vec![DisplayInfo {
            id: "1".into(),
            name: "测试显示器".into(),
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

    fn start(&self, opts: CaptureOptions) -> Result<Arc<dyn ScreenCapture>> {
        *self.0.codec.lock().unwrap() = Some(opts.codec);
        self.0.bitrate.store(opts.bitrate, Ordering::SeqCst);
        Ok(Arc::new(FakeCapture {
            state: self.0.clone(),
            need_key: AtomicBool::new(true),
        }))
    }

    fn inject(&self, _display: &str, _ev: &InputEvent) -> Result<()> {
        Ok(())
    }
}

impl ScreenCapture for FakeCapture {
    fn next_frame(&self) -> BoxFuture<Result<EncodedFrame>> {
        let key = self.need_key.swap(false, Ordering::SeqCst);
        let codec = *self.state.codec.lock().unwrap();
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(15)).await;
            let codec_str = match codec {
                Some(VideoCodec::H265) => "hvc1.1.6.L120.90",
                _ => "avc1.640028",
            };
            Ok(EncodedFrame {
                key,
                ts_us: 0,
                data: vec![if key { 0x65 } else { 0x41 }; 1024],
                config: key.then(|| VideoConfig {
                    codec: codec_str.into(),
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
        self.need_key.store(true, Ordering::SeqCst);
    }

    fn set_bitrate(&self, bps: u32) {
        self.state.bitrate.store(bps, Ordering::SeqCst);
    }

    fn color(&self) -> ColorFormat {
        ColorFormat::default()
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("p2pcli-srv-relay-{tag}-{:x}", rand::random::<u64>()))
}

#[tokio::test(flavor = "multi_thread")]
async fn embedded_relay_auth_limit_tls_pinning_and_qr() {
    let dir = temp_dir("auth");
    let relay = start(EmbeddedRelayConfig {
        data_dir: dir.clone(),
        http_bind: "127.0.0.1:0".parse().unwrap(),
        https_bind: Some("127.0.0.1:0".parse().unwrap()),
        quic_bind: None,
        public_host: Some("127.0.0.1".into()),
        public_url: None,
        display_name: Some("实验室中继".into()),
        tls_mode: RelayTlsMode::SelfSigned {
            hosts: vec!["127.0.0.1".into()],
        },
        auth_token: Some("tok-secret-999".into()),
        require_auth: true,
        max_connections: 1,
        rate_limit_mbps: None,
        allow_screen: true,
        max_screen_mbps: Some(12),
    })
    .await
    .unwrap();

    // 分享口令与终端二维码校验
    assert!(relay.share_link.starts_with("p2pcli://relay?"));
    let parsed = parse_relay_link(&relay.share_link).unwrap();
    assert_eq!(parsed.name, "实验室中继");
    assert_eq!(parsed.token.as_deref(), Some("tok-secret-999"));
    assert_eq!(parsed.tls_fingerprint, relay.tls_fingerprint);
    assert!(parsed.allow_screen);
    assert_eq!(parsed.max_screen_mbps, Some(12));

    let qr = render_terminal_qr(&relay.share_link).unwrap();
    assert!(qr.lines().count() >= 10);
    assert!(qr.contains('█') && (qr.contains('▀') || qr.contains('▄')));

    // 1. 错误指纹拒绝连接
    let mut bad_fp = parsed.clone();
    bad_fp.tls_fingerprint = Some("ff".repeat(32));
    let res = probe_pool(
        &RelayPoolConfig {
            include_official: false,
            entries: vec![bad_fp],
            device_preferred: BTreeMap::new(),
        },
        None,
        None,
    )
    .await;
    assert!(!res[0].online);
    assert!(res[0].error.is_some());

    // 2. 正确指纹 + 缺少 Token / 错误 Token 被鉴权拦截
    let mut no_tok = parsed.clone();
    no_tok.token = None;
    let res = probe_pool(
        &RelayPoolConfig {
            include_official: false,
            entries: vec![no_tok],
            device_preferred: BTreeMap::new(),
        },
        None,
        None,
    )
    .await;
    assert!(!res[0].online);
    assert_eq!(res[0].auth_ok, Some(false));

    let mut wrong_tok = parsed.clone();
    wrong_tok.token = Some("wrong-token".into());
    let res = probe_pool(
        &RelayPoolConfig {
            include_official: false,
            entries: vec![wrong_tok],
            device_preferred: BTreeMap::new(),
        },
        None,
        None,
    )
    .await;
    assert!(!res[0].online);
    assert_eq!(res[0].auth_ok, Some(false));

    // 3. 正确指纹 + 正确 Token 探测成功
    let valid_pool = RelayPoolConfig {
        include_official: false,
        entries: vec![parsed.clone()],
        device_preferred: BTreeMap::new(),
    };
    let res = probe_pool(&valid_pool, None, None).await;
    assert!(res[0].online, "probe error: {:?}", res[0].error);
    assert_eq!(res[0].auth_ok, Some(true));
    assert!(res[0].rtt_ms.is_some());

    // 4. 并发连接数上限（max_connections = 1）及断开释放
    let pins = valid_pool.tls_pins().unwrap();
    let tls_cfg = build_rustls_client_config(&pins).unwrap();
    let relay_url: iroh::RelayUrl = parsed.url.parse().unwrap();
    let dns = iroh::dns::DnsResolver::new();

    let mut client1 = iroh_relay::client::ClientBuilder::new(relay_url.clone(), SecretKey::generate(), dns.clone())
        .tls_client_config(tls_cfg.clone())
        .auth_token("tok-secret-999")
        .connect()
        .await
        .unwrap();
    assert_eq!(relay.access.active_count(), 1);

    let client2_res = timeout(
        Duration::from_secs(3),
        iroh_relay::client::ClientBuilder::new(relay_url.clone(), SecretKey::generate(), dns.clone())
            .tls_client_config(tls_cfg.clone())
            .auth_token("tok-secret-999")
            .connect(),
    )
    .await;
    assert!(
        matches!(client2_res, Ok(Err(_)) | Err(_)),
        "第 2 个并发连接应被上限拦截"
    );

    let _ = client1.close().await;
    drop(client1);

    let deadline = Instant::now() + Duration::from_secs(3);
    while relay.access.active_count() > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(relay.access.active_count(), 0);

    let mut client2 = iroh_relay::client::ClientBuilder::new(relay_url, SecretKey::generate(), dns)
        .tls_client_config(tls_cfg)
        .auth_token("tok-secret-999")
        .connect()
        .await
        .unwrap();
    let _ = client2.close().await;
    drop(client2);

    relay.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn embedded_self_hosted_relay_unlocks_screen_with_h265_and_rate_cap() {
    let srv_dir = temp_dir("screen-srv");
    let host_dir = temp_dir("screen-host");
    let guest_dir = temp_dir("screen-guest");

    let relay = start(EmbeddedRelayConfig {
        data_dir: srv_dir.clone(),
        http_bind: "127.0.0.1:0".parse().unwrap(),
        https_bind: Some("127.0.0.1:0".parse().unwrap()),
        quic_bind: None,
        public_host: Some("127.0.0.1".into()),
        public_url: None,
        display_name: Some("画面测试中继".into()),
        tls_mode: RelayTlsMode::SelfSigned {
            hosts: vec!["127.0.0.1".into()],
        },
        auth_token: Some("screen-tok-42".into()),
        require_auth: true,
        max_connections: 16,
        rate_limit_mbps: None,
        allow_screen: true,
        max_screen_mbps: Some(8),
    })
    .await
    .unwrap();

    let mut entry = parse_relay_link(&relay.share_link).unwrap();
    assert!(normalized_host(&url::Url::parse(&entry.url).unwrap()).as_deref() == Some("127.0.0.1"));
    entry.max_screen_mbps = Some(8);
    let pool = RelayPoolConfig {
        include_official: false,
        entries: vec![entry.clone()],
        device_preferred: BTreeMap::new(),
    };

    let host = Node::start(
        NodeConfig {
            data_dir: host_dir.clone(),
            offline: true,
            relay_only: true,
            relay_pool: Some(pool.clone()),
            ..Default::default()
        },
        Arc::new(TestDelegate),
    )
    .await
    .unwrap();

    let fake_screen = Arc::new(FakeScreen::default());
    host.host.set_screen_backend(Arc::new(FakeBackend(fake_screen.clone())));

    let guest = Node::start(
        NodeConfig {
            data_dir: guest_dir.clone(),
            offline: true,
            relay_only: true,
            relay_pool: Some(pool.clone()),
            ..Default::default()
        },
        Arc::new(TestDelegate),
    )
    .await
    .unwrap();

    // 等两边都通过 Token + TLS 指纹鉴权连上嵌入式中继
    timeout(Duration::from_secs(10), async {
        host.endpoint.online().await;
        guest.endpoint.online().await;
    })
    .await
    .expect("双端应成功接入本地嵌入式中继");

    // 纯中继地址（不带任何直连 IP）
    let host_relay_addr =
        EndpointAddr::new(host.id()).with_relay_url(relay.relay_url.parse().unwrap());
    let remote = timeout(
        Duration::from_secs(10),
        guest.connect_addr(host_relay_addr, Some(host.host.password())),
    )
    .await
    .unwrap()
    .unwrap();

    let p = remote.path();
    assert_eq!(p.kind, PathKind::Relay);

    let (started, mut input, mut output) = remote
        .open_screen(ScreenOpen {
            display: None,
            quality: Quality::Sharp,
            control: true,
            codecs: vec![VideoCodec::H265, VideoCodec::H264],
            ..Default::default()
        })
        .await
        .expect("自建中继应立即解封并打开远程画面");
    assert_eq!(started.display, "1");

    // 自建中继优先选用 H.265，并按声明的 8 Mbps 上限起步降档，不以 60 Mbps 爆冲
    assert_eq!(*fake_screen.codec.lock().unwrap(), Some(VideoCodec::H265));
    let start_bps = fake_screen.bitrate.load(Ordering::SeqCst);
    assert!(
        start_bps <= 8_000_000,
        "中继起步码率 {start_bps} 不应超过限制 8Mbps"
    );

    let mut saw_config = false;
    let mut frames = 0;
    while frames < 5 {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Config(cfg) => {
                assert!(cfg.codec.starts_with("hvc1."));
                saw_config = true;
            }
            ScreenEvent::Frame { seq, .. } => {
                assert!(saw_config);
                frames += 1;
                input.send(&ViewerMsg::Ack { seq }).await.unwrap();
            }
            ScreenEvent::Host(HostMsg::Paused { reason }) => {
                panic!("自建中继授权画面时不应收到暂停消息：{reason:?}");
            }
            ScreenEvent::Host(_) => {}
        }
    }

    // 动态关闭该中继的画面放行权：被连方应立即通知暂停；重新放行后恢复出帧
    let mut blocked_pool = pool.clone();
    blocked_pool.entries[0].allow_screen = false;
    host.host.set_relay_policy(ScreenRelayPolicy::from_pool(&blocked_pool));

    let mut saw_paused = false;
    let wait_pause = Instant::now() + Duration::from_secs(5);
    while Instant::now() < wait_pause {
        match timeout(Duration::from_secs(2), output.next()).await {
            Ok(Ok(Some(ScreenEvent::Host(HostMsg::Paused {
                reason: PauseReason::Relay,
            })))) => {
                saw_paused = true;
                break;
            }
            Ok(Ok(Some(_))) => continue,
            _ => break,
        }
    }
    assert!(saw_paused, "关闭中继画面放行后应收到 PauseReason::Relay");

    host.host.set_relay_policy(ScreenRelayPolicy::from_pool(&pool));
    let mut saw_resumed = false;
    let wait_resume = Instant::now() + Duration::from_secs(5);
    while Instant::now() < wait_resume {
        match timeout(Duration::from_secs(2), output.next()).await {
            Ok(Ok(Some(ScreenEvent::Host(HostMsg::Resumed)))) => {
                saw_resumed = true;
                break;
            }
            Ok(Ok(Some(_))) => continue,
            _ => break,
        }
    }
    assert!(saw_resumed, "恢复中继画面放行后应收到 HostMsg::Resumed");

    drop(input);
    drop(output);
    guest.shutdown().await;
    host.shutdown().await;
    relay.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(srv_dir);
    let _ = std::fs::remove_dir_all(host_dir);
    let _ = std::fs::remove_dir_all(guest_dir);
}
