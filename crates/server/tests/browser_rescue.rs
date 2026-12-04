//! 临时浏览器救援端（免安装 WebCodecs + WebCrypto E2E）集成测试：
//! 1. 验证 `/v1/rescue/health`、`/rescue` 重定向、`/rescue/` 静态托管及严格安全响应头、路径穿越拦截
//! 2. 端到端验证通过盲转接服务器串联 Mock 屏幕 + 真实 PTY 终端 + 键鼠注入 + 6 位 SAS 核对
//! 3. 经由透明 TCP 字节窃听代理证实：中继线上全程零明文口令、零画面明文、零终端明文
//! 4. 验证错误口令拦截、主人拒批、强制只看拦截、10 分钟有效期上限/到期与一键吊销 + ReleaseAll

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use futures_util::{SinkExt, StreamExt};
use iroh::SecretKey;
use p2pcli_core::collaboration::Store;
use p2pcli_core::host::{BoxFuture, Decision, Host, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::identity::DeviceInfo;
use p2pcli_core::rescue::{
    FRAME_CONTROL, FRAME_TERM_DATA, FRAME_VIDEO, RESCUE_MAX_TTL_SECS, RescueHostMsg,
    RescueViewerMsg, RescueViewerText, ViewerHandshake, decode_term_payload, decode_video_payload,
    encode_term_payload, normalize_rescue_code,
};
use p2pcli_core::rescue_host::{
    RescueApprovalRequest, RescueHostCallbacks, RescueHostManager, RescueStartParams,
};
use p2pcli_core::screen::{
    CaptureOptions, DisplayInfo, EncodedFrame, InputEvent, ScreenBackend, ScreenCapture,
    ScreenOpen, VideoCodec, VideoConfig, ViewerMsg,
};
use p2pcli_server::rescue::{RescueHub, RescueServerConfig};
use p2pcli_server::{State, serve_ws_with_rescue};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::tungstenite::Message;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-rescue-test-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct NoopDelegate;

impl HostDelegate for NoopDelegate {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Allow { trust: false } })
    }
    fn event(&self, _ev: HostEvent) {}
}

struct ChannelCallbacks {
    req_tx: mpsc::UnboundedSender<RescueApprovalRequest>,
}

impl RescueHostCallbacks for ChannelCallbacks {
    fn on_approval_request(&self, req: RescueApprovalRequest) {
        let _ = self.req_tx.send(req);
    }
}

struct MockCapture {
    sent: AtomicU64,
}

impl ScreenCapture for MockCapture {
    fn next_frame(&self) -> BoxFuture<Result<EncodedFrame>> {
        let n = self.sent.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            if n > 0 {
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
            let key = n == 0 || n.is_multiple_of(30);
            Ok(EncodedFrame {
                key,
                ts_us: (n + 1) * 33_000,
                data: b"\x00\x00\x00\x17RAW-VIDEO-PLAINTEXT-777".to_vec(),
                config: key.then(|| VideoConfig {
                    codec: "avc1.640028".into(),
                    width: 1920,
                    height: 1080,
                    description: "AQIDBA==".into(),
                    full_range: true,
                    primaries: p2pcli_core::screen::Primaries::Bt709,
                    chroma444: false,
                }),
            })
        })
    }

    fn request_keyframe(&self) {}
    fn set_bitrate(&self, _bps: u32) {}
}

struct MockScreenBackend {
    inputs: Mutex<Vec<InputEvent>>,
    release_notify: Notify,
}

impl MockScreenBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inputs: Mutex::new(Vec::new()),
            release_notify: Notify::new(),
        })
    }

    fn recorded_inputs(&self) -> Vec<InputEvent> {
        self.inputs.lock().unwrap().clone()
    }
}

impl ScreenBackend for MockScreenBackend {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        Ok(vec![DisplayInfo {
            id: "mock-display-1".into(),
            name: "Main Mock Display".into(),
            width: 1920,
            height: 1080,
            primary: true,
            refresh_hz: 60,
            modes: vec![],
            mode: None,
            is_virtual: false,
        }])
    }

    fn check_capture(&self) -> Result<()> {
        Ok(())
    }

    fn check_control(&self) -> Result<()> {
        Ok(())
    }

    fn start(&self, _opts: CaptureOptions) -> Result<Arc<dyn ScreenCapture>> {
        Ok(Arc::new(MockCapture {
            sent: AtomicU64::new(0),
        }))
    }

    fn inject(&self, _display: &str, ev: &InputEvent) -> Result<()> {
        self.inputs.lock().unwrap().push(ev.clone());
        if matches!(ev, InputEvent::ReleaseAll) {
            self.release_notify.notify_waiters();
        }
        Ok(())
    }

    fn input_v2(&self) -> bool {
        true
    }
}

struct WireTapRelay {
    proxy_port: u16,
    wire_bytes: Arc<Mutex<Vec<u8>>>,
    tasks: Vec<tokio::task::AbortHandle>,
}

impl WireTapRelay {
    async fn start(state_dir: &Path, web_dir: Option<PathBuf>) -> Self {
        let state = State::open(&state_dir.join("devices.db")).unwrap();
        let hub = RescueHub::new(RescueServerConfig {
            web_dir,
            ..Default::default()
        });
        let relay_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = relay_listener.local_addr().unwrap();
        let relay_task = tokio::spawn(serve_ws_with_rescue(relay_listener, state, hub));

        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy_listener.local_addr().unwrap().port();
        let wire_bytes = Arc::new(Mutex::new(Vec::new()));
        let wire_clone = wire_bytes.clone();

        let proxy_task = tokio::spawn(async move {
            while let Ok((client_stream, _)) = proxy_listener.accept().await {
                let wire = wire_clone.clone();
                tokio::spawn(async move {
                    let Ok(server_stream) = TcpStream::connect(relay_addr).await else {
                        return;
                    };
                    let (mut cr, mut cw) = tokio::io::split(client_stream);
                    let (mut sr, mut sw) = tokio::io::split(server_stream);

                    let w1 = wire.clone();
                    let up = tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        loop {
                            let Ok(n) = cr.read(&mut buf).await else {
                                break;
                            };
                            if n == 0 {
                                break;
                            }
                            w1.lock().unwrap().extend_from_slice(&buf[..n]);
                            if sw.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                        let _ = sw.shutdown().await;
                    });

                    let w2 = wire;
                    let down = tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        loop {
                            let Ok(n) = sr.read(&mut buf).await else {
                                break;
                            };
                            if n == 0 {
                                break;
                            }
                            w2.lock().unwrap().extend_from_slice(&buf[..n]);
                            if cw.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                        let _ = cw.shutdown().await;
                    });

                    let _ = tokio::join!(up, down);
                });
            }
        });

        Self {
            proxy_port,
            wire_bytes,
            tasks: vec![relay_task.abort_handle(), proxy_task.abort_handle()],
        }
    }

    fn http_base(&self) -> String {
        format!("http://127.0.0.1:{}", self.proxy_port)
    }

    fn ws_viewer_url(&self, room_id: &str) -> String {
        format!(
            "ws://127.0.0.1:{}/v1/rescue/viewer?room={room_id}",
            self.proxy_port
        )
    }

    fn captured_wire(&self) -> Vec<u8> {
        self.wire_bytes.lock().unwrap().clone()
    }
}

impl Drop for WireTapRelay {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

fn build_test_host(dir: &Path) -> (Arc<Host>, SecretKey, Arc<MockScreenBackend>) {
    let sk = SecretKey::generate();
    let store = Arc::new(Store::open(dir, "rescue-test-host").unwrap());
    let me = DeviceInfo {
        name: "rescue-mac".into(),
        platform: "macos".into(),
        user: "tester".into(),
        version: Some("0.1.31".into()),
        os: Some("macOS".into()),
    };
    let host = Arc::new(Host::new(
        me,
        dir,
        &sk.public().to_string(),
        None,
        Arc::new(NoopDelegate),
        store,
    ));
    let backend = MockScreenBackend::new();
    host.set_screen_backend(backend.clone());
    (host, sk, backend)
}

async fn http_get(port: u16, target: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let _ = stream.shutdown().await;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    String::from_utf8(raw).unwrap()
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

async fn connect_viewer_and_complete_hs(
    ws_url: &str,
    code: &str,
) -> (
    futures_util::stream::SplitSink<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
        Message,
    >,
    futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    >,
    p2pcli_core::rescue::RescueCipher,
    String,
) {
    let (ws, _) = tokio_tungstenite::connect_async(ws_url).await.unwrap();
    let (mut sink, mut stream) = ws.split();
    let (hs, hello) = ViewerHandshake::begin(code, Some("TestBrowser".into())).unwrap();
    sink.send(Message::Text(serde_json::to_string(&hello).unwrap().into()))
        .await
        .unwrap();
    let reply_text = loop {
        match tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("等待 ServerHello 超时")
        {
            Some(Ok(Message::Text(t))) => break serde_json::from_str::<RescueViewerText>(&t).unwrap(),
            Some(Ok(_)) => continue,
            other => panic!("意外 WebSocket 响应: {other:?}"),
        }
    };
    let (cipher, sas, _, _) = hs.complete(&reply_text).unwrap();
    (sink, stream, cipher, sas)
}

#[tokio::test(flavor = "multi_thread")]
async fn static_hosting_security_headers_and_path_traversal() {
    let dir = TempDir::new("static");
    let web_dir = dir.path().join("rescue-web");
    std::fs::create_dir_all(web_dir.join("assets")).unwrap();
    std::fs::write(
        web_dir.join("index.html"),
        "<!doctype html><html><body>RESCUE-INDEX-OK</body></html>",
    )
    .unwrap();
    std::fs::write(web_dir.join("assets/app.js"), "console.log('rescue');").unwrap();

    let relay = WireTapRelay::start(dir.path(), Some(web_dir)).await;

    let health = http_get(relay.proxy_port, "/v1/rescue/health").await;
    assert!(health.starts_with("HTTP/1.1 200 OK"), "{health}");
    assert!(health.contains("\"web_bundle_ready\":true"), "{health}");

    let redir = http_get(relay.proxy_port, "/rescue").await;
    assert!(redir.starts_with("HTTP/1.1 302 Found"), "{redir}");
    assert!(redir.contains("Location: /rescue/"), "{redir}");
    assert!(redir.contains("Referrer-Policy: no-referrer"), "{redir}");

    let index = http_get(relay.proxy_port, "/rescue/").await;
    assert!(index.starts_with("HTTP/1.1 200 OK"), "{index}");
    assert!(index.contains("Cache-Control: no-store"), "{index}");
    assert!(index.contains("Referrer-Policy: no-referrer"), "{index}");
    assert!(index.contains("X-Frame-Options: DENY"), "{index}");
    assert!(index.contains("Content-Security-Policy:"), "{index}");
    assert!(index.contains("RESCUE-INDEX-OK"), "{index}");

    let asset = http_get(relay.proxy_port, "/rescue/assets/app.js").await;
    assert!(asset.starts_with("HTTP/1.1 200 OK"), "{asset}");
    assert!(asset.contains("console.log('rescue');"), "{asset}");

    // 路径穿越必须被拦截（400 / 403 / 404），绝不能返回 200
    for evil in [
        "/rescue/../../etc/passwd",
        "/rescue/%2e%2e/secret",
        "/rescue/..\\..\\secret",
    ] {
        let resp = http_get(relay.proxy_port, evil).await;
        assert!(!resp.starts_with("HTTP/1.1 200"), "路径穿越未拦截 {evil}: {resp}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn full_e2e_screen_and_terminal_tunnel_with_zero_plaintext_relay() {
    let dir = TempDir::new("e2e");
    let relay = WireTapRelay::start(dir.path(), None).await;
    let (host, sk, backend) = build_test_host(dir.path());
    let (req_tx, mut req_rx) = mpsc::unbounded_channel();
    let manager = RescueHostManager::new(Arc::new(ChannelCallbacks { req_tx }));

    let status = manager
        .start_session(RescueStartParams {
            server_url: relay.http_base(),
            host,
            secret_key: sk,
            host_name: "rescue-mac".into(),
            host_platform: "macos".into(),
            proxy: None,
            view_only: false,
            ttl_secs: 600,
        })
        .await
        .unwrap();

    assert!(status.active);
    let formatted_code = status.passcode.clone().unwrap();
    let raw_code = normalize_rescue_code(&formatted_code).unwrap();
    let room_id = status.room_id.clone().unwrap();
    let viewer_url = status.viewer_url.clone().unwrap();
    assert!(viewer_url.contains(&format!("/rescue/#code={formatted_code}")));
    assert!(!viewer_url.contains("?code="));

    let (mut sink, mut stream, mut cipher, sas) =
        connect_viewer_and_complete_hs(&relay.ws_viewer_url(&room_id), &raw_code).await;

    let req = tokio::time::timeout(Duration::from_secs(5), req_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(req.sas_code, sas);
    assert!(manager.respond_approval(req.id, true, true));

    // 等待 Approved
    loop {
        let msg = stream.next().await.unwrap().unwrap();
        if let Message::Binary(bin) = msg {
            let (ft, pt) = cipher.decrypt(&bin).unwrap();
            if ft == FRAME_CONTROL {
                let decoded: RescueHostMsg = serde_json::from_slice(&pt).unwrap();
                if let RescueHostMsg::Approved {
                    control,
                    screen_supported,
                    term_supported,
                    ..
                } = decoded
                {
                    assert!(control);
                    assert!(screen_supported);
                    assert!(term_supported);
                    break;
                }
            }
        }
    }

    // 开启画面流
    let start_screen = RescueViewerMsg::ScreenStart {
        open: ScreenOpen {
            control: true,
            codecs: vec![VideoCodec::H264],
            ..Default::default()
        },
    };
    let wire = cipher
        .encrypt(FRAME_CONTROL, &serde_json::to_vec(&start_screen).unwrap())
        .unwrap();
    sink.send(Message::Binary(wire.into())).await.unwrap();

    let mut got_started = false;
    let mut got_config = false;
    let mut got_video_sentinel = false;
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline && !(got_started && got_config && got_video_sentinel) {
        let msg = tokio::time::timeout(Duration::from_secs(4), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Binary(bin) = msg {
            let (ft, pt) = cipher.decrypt(&bin).unwrap();
            match ft {
                FRAME_CONTROL => match serde_json::from_slice::<RescueHostMsg>(&pt).unwrap() {
                    RescueHostMsg::ScreenStarted { .. } => got_started = true,
                    RescueHostMsg::VideoConfig { .. } => got_config = true,
                    _ => {}
                },
                FRAME_VIDEO => {
                    let (seq, _, _, data) = decode_video_payload(&pt).unwrap();
                    if contains_subslice(data, b"RAW-VIDEO-PLAINTEXT-777") {
                        got_video_sentinel = true;
                        let ack = RescueViewerMsg::ScreenViewer {
                            msg: ViewerMsg::Ack { seq },
                        };
                        let ack_wire = cipher
                            .encrypt(FRAME_CONTROL, &serde_json::to_vec(&ack).unwrap())
                            .unwrap();
                        sink.send(Message::Binary(ack_wire.into())).await.unwrap();
                    }
                }
                _ => {}
            }
        }
    }
    assert!(got_started && got_config && got_video_sentinel);

    // 注入键盘按键，校验 MockScreenBackend 收到
    let key_msg = RescueViewerMsg::ScreenViewer {
        msg: ViewerMsg::Input {
            ev: InputEvent::Key {
                code: "KeyA".into(),
                down: true,
            },
        },
    };
    let wire = cipher
        .encrypt(FRAME_CONTROL, &serde_json::to_vec(&key_msg).unwrap())
        .unwrap();
    sink.send(Message::Binary(wire.into())).await.unwrap();

    let key_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < key_deadline {
        if backend
            .recorded_inputs()
            .iter()
            .any(|ev| matches!(ev, InputEvent::Key { code, down: true } if code == "KeyA"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        backend
            .recorded_inputs()
            .iter()
            .any(|ev| matches!(ev, InputEvent::Key { code, down: true } if code == "KeyA"))
    );

    // 开启真实 PTY 终端并回显秘钥字符串
    let open_term = RescueViewerMsg::TermOpen {
        term_id: 1,
        cols: 80,
        rows: 24,
    };
    let wire = cipher
        .encrypt(FRAME_CONTROL, &serde_json::to_vec(&open_term).unwrap())
        .unwrap();
    sink.send(Message::Binary(wire.into())).await.unwrap();

    let mut term_opened = false;
    let term_open_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < term_open_deadline && !term_opened {
        if let Ok(Some(Ok(Message::Binary(bin)))) =
            tokio::time::timeout(Duration::from_secs(2), stream.next()).await
        {
            let (ft, pt) = cipher.decrypt(&bin).unwrap();
            if ft == FRAME_CONTROL
                && matches!(
                    serde_json::from_slice::<RescueHostMsg>(&pt).unwrap(),
                    RescueHostMsg::TermOpened { term_id: 1, .. }
                )
            {
                term_opened = true;
            }
        }
    }
    assert!(term_opened, "PTY 终端未在预期时间内开启");

    let cmd_wire = cipher
        .encrypt(
            FRAME_TERM_DATA,
            &encode_term_payload(1, b"echo RESCUE-TERM-SECRET-999\r"),
        )
        .unwrap();
    sink.send(Message::Binary(cmd_wire.into())).await.unwrap();

    let mut term_buf = Vec::new();
    let echo_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < echo_deadline {
        if let Ok(Some(Ok(Message::Binary(bin)))) =
            tokio::time::timeout(Duration::from_secs(2), stream.next()).await
        {
            let (ft, pt) = cipher.decrypt(&bin).unwrap();
            if ft == FRAME_TERM_DATA {
                let (tid, data) = decode_term_payload(&pt).unwrap();
                if tid == 1 {
                    // Windows 的 ConPTY 开头先问光标位置（ESC[6n），等到回答才往下走；浏览器端的 xterm.js 会自动答，这里照答一次
                    if contains_subslice(data, b"\x1b[6n") {
                        let reply = cipher
                            .encrypt(FRAME_TERM_DATA, &encode_term_payload(1, b"\x1b[1;1R"))
                            .unwrap();
                        sink.send(Message::Binary(reply.into())).await.unwrap();
                    }
                    term_buf.extend_from_slice(data);
                    if contains_subslice(&term_buf, b"RESCUE-TERM-SECRET-999") {
                        break;
                    }
                }
            }
        }
    }
    assert!(
        contains_subslice(&term_buf, b"RESCUE-TERM-SECRET-999"),
        "终端未回显预期输出: {}",
        String::from_utf8_lossy(&term_buf)
    );

    // 核心安全断言：抓包中继全量 TCP 字节，严禁包含任何明文口令、画面明文或终端指令明文
    let captured = relay.captured_wire();
    assert!(!contains_subslice(&captured, raw_code.as_bytes()));
    assert!(!contains_subslice(&captured, formatted_code.as_bytes()));
    assert!(!contains_subslice(&captured, b"RAW-VIDEO-PLAINTEXT-777"));
    assert!(!contains_subslice(&captured, b"RESCUE-TERM-SECRET-999"));

    // 一键吊销：浏览器收到 Revoked，被控端注入 ReleaseAll，再次连接被拒
    manager.revoke();
    let mut got_revoked = false;
    let revoke_deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < revoke_deadline {
        match tokio::time::timeout(Duration::from_millis(500), stream.next()).await {
            Ok(Some(Ok(Message::Binary(bin)))) => {
                if let Ok((FRAME_CONTROL, pt)) = cipher.decrypt(&bin)
                    && matches!(
                        serde_json::from_slice::<RescueHostMsg>(&pt),
                        Ok(RescueHostMsg::Revoked { .. })
                    )
                {
                    got_revoked = true;
                    break;
                }
            }
            Ok(Some(Ok(Message::Text(txt)))) if txt.contains("revoked") => {
                got_revoked = true;
                break;
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => {
                got_revoked = true;
                break;
            }
            _ => {}
        }
    }
    assert!(got_revoked, "吊销后浏览端未收到 Revoked / 关闭通知");

    // 验证一键吊销时释放按键
    let rel_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < rel_deadline
        && !backend
            .recorded_inputs()
            .iter()
            .any(|ev| matches!(ev, InputEvent::ReleaseAll))
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        backend
            .recorded_inputs()
            .iter()
            .any(|ev| matches!(ev, InputEvent::ReleaseAll))
    );

    // 吊销后用旧 room_id 重连必须被中继拒绝
    let (ws2, _) = tokio_tungstenite::connect_async(&relay.ws_viewer_url(&room_id))
        .await
        .unwrap();
    let (_, mut stream2) = ws2.split();
    let msg = tokio::time::timeout(Duration::from_secs(3), stream2.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(err_json) = msg else {
        panic!("吊销后应返回文本错误");
    };
    let parsed: RescueViewerText = serde_json::from_str(&err_json).unwrap();
    assert!(matches!(
        parsed,
        RescueViewerText::Error { ref code, .. } if code == "not_found" || code == "revoked"
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_passcode_rejected_and_host_deny_enforced() {
    let dir = TempDir::new("deny");
    let relay = WireTapRelay::start(dir.path(), None).await;
    let (host, sk, _) = build_test_host(dir.path());
    let (req_tx, mut req_rx) = mpsc::unbounded_channel();
    let manager = RescueHostManager::new(Arc::new(ChannelCallbacks { req_tx }));

    let status = manager
        .start_session(RescueStartParams {
            server_url: relay.http_base(),
            host,
            secret_key: sk,
            host_name: "rescue-mac".into(),
            host_platform: "macos".into(),
            proxy: None,
            view_only: false,
            ttl_secs: 600,
        })
        .await
        .unwrap();
    let room_id = status.room_id.unwrap();
    let raw_code = normalize_rescue_code(&status.passcode.unwrap()).unwrap();

    // 1. 拿着正确 room_id 但错误口令发起 ClientHello：不能弹窗，直接返回 Error
    let (ws_bad, _) = tokio_tungstenite::connect_async(&relay.ws_viewer_url(&room_id))
        .await
        .unwrap();
    let (mut bad_sink, mut bad_stream) = ws_bad.split();
    let wrong_code = if raw_code == "23456789ABCD" {
        "ZZZZZZZZZZZZ"
    } else {
        "23456789ABCD"
    };
    let (_hs_bad, mut bad_hello) = ViewerHandshake::begin(wrong_code, None).unwrap();
    if let RescueViewerText::ClientHello {
        room_id: ref mut rid,
        ..
    } = bad_hello
    {
        *rid = room_id.clone();
    }
    bad_sink
        .send(Message::Text(serde_json::to_string(&bad_hello).unwrap().into()))
        .await
        .unwrap();
    let err_msg = tokio::time::timeout(Duration::from_secs(3), bad_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(err_msg, Message::Text(t) if t.contains("error")));
    assert!(req_rx.try_recv().is_err(), "口令错误时不应触发弹窗授权");

    // 2. 正确口令完成握手，主人点击拒绝 -> 收到加密 Rejected
    let (_sink_ok, mut stream_ok, mut cipher_ok, _) =
        connect_viewer_and_complete_hs(&relay.ws_viewer_url(&room_id), &raw_code).await;
    let req = tokio::time::timeout(Duration::from_secs(5), req_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(manager.respond_approval(req.id, false, false));

    let msg = tokio::time::timeout(Duration::from_secs(3), stream_ok.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Binary(bin) = msg else {
        panic!("应收到加密后的 Rejected 控制帧");
    };
    let (ft, pt) = cipher_ok.decrypt(&bin).unwrap();
    assert_eq!(ft, FRAME_CONTROL);
    assert!(matches!(
        serde_json::from_slice::<RescueHostMsg>(&pt).unwrap(),
        RescueHostMsg::Rejected { .. }
    ));

    manager.revoke();
}

#[tokio::test(flavor = "multi_thread")]
async fn view_only_blocks_input_and_terminal() {
    let dir = TempDir::new("viewonly");
    let relay = WireTapRelay::start(dir.path(), None).await;
    let (host, sk, backend) = build_test_host(dir.path());
    let (req_tx, mut req_rx) = mpsc::unbounded_channel();
    let manager = RescueHostManager::new(Arc::new(ChannelCallbacks { req_tx }));

    let status = manager
        .start_session(RescueStartParams {
            server_url: relay.http_base(),
            host,
            secret_key: sk,
            host_name: "rescue-mac".into(),
            host_platform: "macos".into(),
            proxy: None,
            view_only: true,
            ttl_secs: 600,
        })
        .await
        .unwrap();
    let room_id = status.room_id.unwrap();
    let raw_code = normalize_rescue_code(&status.passcode.unwrap()).unwrap();

    let (mut sink, mut stream, mut cipher, _) =
        connect_viewer_and_complete_hs(&relay.ws_viewer_url(&room_id), &raw_code).await;
    let req = tokio::time::timeout(Duration::from_secs(5), req_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(req.view_only_forced);
    // 即便调用方传了 control=true，只看模式会话也必须强制降为只读
    assert!(manager.respond_approval(req.id, true, true));

    let msg = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Binary(bin) = msg else {
        panic!("应收到 Approved");
    };
    let (_, pt) = cipher.decrypt(&bin).unwrap();
    assert!(matches!(
        serde_json::from_slice::<RescueHostMsg>(&pt).unwrap(),
        RescueHostMsg::Approved { control: false, .. }
    ));

    // 发送键鼠与开终端请求，全部被拦截
    let wire_in = cipher
        .encrypt(
            FRAME_CONTROL,
            &serde_json::to_vec(&RescueViewerMsg::ScreenViewer {
                msg: ViewerMsg::Input {
                    ev: InputEvent::Key {
                        code: "KeyX".into(),
                        down: true,
                    },
                },
            })
            .unwrap(),
        )
        .unwrap();
    sink.send(Message::Binary(wire_in.into())).await.unwrap();

    let wire_term = cipher
        .encrypt(
            FRAME_CONTROL,
            &serde_json::to_vec(&RescueViewerMsg::TermOpen {
                term_id: 7,
                cols: 80,
                rows: 24,
            })
            .unwrap(),
        )
        .unwrap();
    sink.send(Message::Binary(wire_term.into())).await.unwrap();

    let term_reply = loop {
        let msg = tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Binary(bin) = msg {
            let (ft, pt) = cipher.decrypt(&bin).unwrap();
            if ft == FRAME_CONTROL {
                let decoded: RescueHostMsg = serde_json::from_slice(&pt).unwrap();
                if matches!(decoded, RescueHostMsg::TermExit { term_id: 7, .. }) {
                    break decoded;
                }
            }
        }
    };
    assert!(matches!(
        term_reply,
        RescueHostMsg::TermExit {
            term_id: 7,
            reason: Some(_),
            ..
        }
    ));
    assert!(backend.recorded_inputs().is_empty(), "只看模式绝不能注入任何按键");

    manager.revoke();
}

#[tokio::test(flavor = "multi_thread")]
async fn ttl_clamped_to_10_minutes_and_short_ttl_expires() {
    let dir = TempDir::new("ttl");
    let relay = WireTapRelay::start(dir.path(), None).await;
    let (host, sk, _) = build_test_host(dir.path());
    let (req_tx, _req_rx) = mpsc::unbounded_channel();
    let manager = RescueHostManager::new(Arc::new(ChannelCallbacks { req_tx }));

    // 1. 传入超过 600 秒的 ttl，必须被钳制到 <= 10 分钟
    let clamped = manager
        .start_session(RescueStartParams {
            server_url: relay.http_base(),
            host: host.clone(),
            secret_key: sk.clone(),
            host_name: "rescue-mac".into(),
            host_platform: "macos".into(),
            proxy: None,
            view_only: false,
            ttl_secs: 9999,
        })
        .await
        .unwrap();
    let created = clamped.created_at_unix.unwrap();
    let expires = clamped.expires_at_unix.unwrap();
    assert!(expires - created <= RESCUE_MAX_TTL_SECS);
    manager.revoke();

    // 2. 启动短超时（300ms）房间，到期后口令自动作废
    let short_status = manager
        .start_session_with_duration(
            RescueStartParams {
                server_url: relay.http_base(),
                host,
                secret_key: sk,
                host_name: "rescue-mac".into(),
                host_platform: "macos".into(),
                proxy: None,
                view_only: false,
                ttl_secs: 1,
            },
            Duration::from_millis(300),
        )
        .await
        .unwrap();
    assert!(short_status.active);
    let room_id = short_status.room_id.unwrap();

    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!manager.status().active);

    let (ws, _) = tokio_tungstenite::connect_async(&relay.ws_viewer_url(&room_id))
        .await
        .unwrap();
    let (_, mut stream) = ws.split();
    let msg = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(err) = msg else {
        panic!("过期口令再次接入应收到错误帧");
    };
    let parsed: RescueViewerText = serde_json::from_str(&err).unwrap();
    assert!(matches!(parsed, RescueViewerText::Error { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_client_hello_does_not_create_duplicate_approval() {
    let dir = TempDir::new("dup-hs");
    let relay = WireTapRelay::start(dir.path(), None).await;
    let (host, sk, _) = build_test_host(dir.path());
    let (req_tx, mut req_rx) = mpsc::unbounded_channel();
    let manager = RescueHostManager::new(Arc::new(ChannelCallbacks { req_tx }));

    let status = manager
        .start_session(RescueStartParams {
            server_url: relay.http_base(),
            host,
            secret_key: sk,
            host_name: "rescue-mac".into(),
            host_platform: "macos".into(),
            proxy: None,
            view_only: false,
            ttl_secs: 600,
        })
        .await
        .unwrap();
    let code = status.passcode.clone().unwrap();
    let room_id = status.room_id.clone().unwrap();

    let (ws, _) = tokio_tungstenite::connect_async(&relay.ws_viewer_url(&room_id))
        .await
        .unwrap();
    let (mut sink, mut stream) = ws.split();

    let (_hs1, hello1) = ViewerHandshake::begin(&code, Some("DupTest1".into())).unwrap();
    sink.send(Message::Text(serde_json::to_string(&hello1).unwrap().into()))
        .await
        .unwrap();

    let first_reply = loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
        {
            Message::Text(t) => break serde_json::from_str::<RescueViewerText>(&t).unwrap(),
            _ => continue,
        }
    };
    assert!(matches!(first_reply, RescueViewerText::ServerHello { .. }));
    let _req1 = tokio::time::timeout(Duration::from_secs(3), req_rx.recv())
        .await
        .unwrap()
        .unwrap();

    // 同一條 WebSocket 連線再送第二次 ClientHello：必須被攔截並回 duplicate_handshake，不得新增第二筆待批核請求
    let (_hs2, hello2) = ViewerHandshake::begin(&code, Some("DupTest2".into())).unwrap();
    sink.send(Message::Text(serde_json::to_string(&hello2).unwrap().into()))
        .await
        .unwrap();

    let dup_reply = loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
        {
            Message::Text(t) => break serde_json::from_str::<RescueViewerText>(&t).unwrap(),
            _ => continue,
        }
    };
    match dup_reply {
        RescueViewerText::Error { code, .. } => assert_eq!(code, "duplicate_handshake"),
        other => panic!("預期 duplicate_handshake 錯誤，實際收到 {other:?}"),
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(200), req_rx.recv())
            .await
            .is_err(),
        "重複握手不可再產生第二張審批單"
    );
    manager.revoke();
}

#[tokio::test(flavor = "multi_thread")]
async fn spoofed_forwarded_headers_cannot_bypass_viewer_rate_limit() {
    use tokio_tungstenite::tungstenite::Error as WsError;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::StatusCode;

    let dir = TempDir::new("ratelimit");
    let relay = WireTapRelay::start(dir.path(), None).await;
    let url = relay.ws_viewer_url("0123456789abcdef0123456789abcdef");

    for i in 0..20u8 {
        let mut req = url.as_str().into_client_request().unwrap();
        req.headers_mut()
            .insert("x-forwarded-for", format!("203.0.113.{}", i + 1).parse().unwrap());
        req.headers_mut()
            .insert("cf-connecting-ip", format!("198.51.100.{}", i + 1).parse().unwrap());
        let (ws, _) = tokio_tungstenite::connect_async(req)
            .await
            .expect("前 20 次連線應放行（再由房號不存在關掉）");
        drop(ws);
    }

    let mut blocked_req = url.as_str().into_client_request().unwrap();
    blocked_req
        .headers_mut()
        .insert("x-forwarded-for", "203.0.113.250".parse().unwrap());
    blocked_req
        .headers_mut()
        .insert("cf-connecting-ip", "198.51.100.250".parse().unwrap());
    let err = tokio_tungstenite::connect_async(blocked_req)
        .await
        .expect_err("第 21 次連線必須因實際 peer IP 觸發 429 限流，不可被偽造標頭繞過");
    match err {
        WsError::Http(resp) => assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS),
        other => panic!("預期 HTTP 429，實際收到 {other:?}"),
    }
}
