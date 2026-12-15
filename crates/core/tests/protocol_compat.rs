//! 跨版本協定相容性測試（涵蓋 v0.1.26 / v0.1.29 / v0.1.30 / v0.1.31 / dev / vNext）：
//! 1. 驗證舊版精簡 payload 能反序列化並套用安全預設值；
//! 2. 驗證未來版本新增 JSON 變體或未知控制幀時，`ScreenOutput::next` 與 `read_clip_sync_msg` 跳過不斷線；
//! 3. 驗證 `HostMsg::PrivilegeBlocked`、`RelayPoolConfig.device_preferred`、`Msg::PutFiles.overwrite` 等跨語言/跨版本契約；
//! 4. （`host` feature）透過本機回環連線與 `tokio::io::duplex` 端到端實測舊版 v0.1.29 觀看端、未知 ViewerMsg 與未知控制幀。

use p2pcli_core::presence::{PresenceReq, PresenceResp};
use p2pcli_core::proto::{KIND_MSG, Msg};
use p2pcli_core::relay::RelayPoolConfig;
use p2pcli_core::screen::{
    DisconnectLockConfig, HostMsg, Quality, ScreenEvent, ScreenOpen, ScreenOutput, ScreenStarted,
    ViewerMsg,
};
use p2pcli_core::screen_clip::{ClipSyncMsg, ClipWhat, read_clip_sync_msg};
use p2pcli_core::vdd::HostPrivilegeStatus;
use p2pcli_core::web_window::{WebWindowReadyInfo, WebWindowStartRequest, WebWindowStatus};
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

async fn write_framed<W: AsyncWriteExt + Unpin>(w: &mut W, kind: u8, body: &[u8]) {
    let mut head = [0u8; 5];
    head[0] = kind;
    head[1..].copy_from_slice(&(body.len() as u32).to_be_bytes());
    w.write_all(&head).await.unwrap();
    w.write_all(body).await.unwrap();
}

/// 模擬 v0.1.29 未包含 `service_control` / `host_privilege` / `mic_token` 的舊版 `ScreenStarted`（無 `#[serde(default)]` 的嚴格舊結構反序列化不測 `deny_unknown_fields`，
/// 但重點測新結構對舊 JSON 的相容性，與舊觀看方忽略未知欄位 / 不接收未協商 HostMsg 的能力）。
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct StrictV0129HostMsgFallbackCheck {
    t: String,
}

#[test]
fn legacy_v0129_screen_open_and_started_defaults_are_safe() {
    let legacy_open_json = r#"{"display":null,"quality":"balanced","control":true,"codecs":[]}"#;
    let open: ScreenOpen = serde_json::from_str(legacy_open_json).unwrap();
    assert!(open.control);
    assert_eq!(open.quality, Quality::Balanced);
    assert!(!open.clipboard);
    assert!(!open.audio);
    assert!(!open.mic_audio);
    assert!(!open.privilege_hints);
    assert!(open.vdd_match.is_none());
    assert!(open.still_crisp_enabled());
    assert!(open.adaptive_resolution_enabled());

    let legacy_started_json = r#"{"displays":[],"display":"1","control":true}"#;
    let started: ScreenStarted = serde_json::from_str(legacy_started_json).unwrap();
    assert!(started.control);
    assert!(!started.key_config);
    assert!(!started.mic_driver_ready);
    assert!(!started.service_control);
    assert!(started.host_privilege.is_none());
    assert_eq!(started.mic_token, 0);
}

#[test]
fn legacy_put_files_and_relay_pool_and_disconnect_lock_compat() {
    // 舊版 PutFiles 未帶 overwrite 時預設必須為 true（沿用「同名覆寫」既有契約）
    let legacy_put: Msg = serde_json::from_str(r#"{"t":"put_files","dest":"/tmp"}"#).unwrap();
    match legacy_put {
        Msg::PutFiles { dest, overwrite } => {
            assert_eq!(dest, "/tmp");
            assert!(overwrite);
        }
        other => panic!("預期 PutFiles，實際收到 {other:?}"),
    }

    // RelayPoolConfig.device_preferred 為空時絕不能被 skip_serializing_if 省略，免得前端 SettingsPage/RelayPoolSection 崩潰
    let empty_pool = RelayPoolConfig::default();
    let pool_json = serde_json::to_string(&empty_pool).unwrap();
    assert!(
        pool_json.contains("\"device_preferred\":{}"),
        "device_preferred 必須顯式輸出空物件：{pool_json}"
    );
    let legacy_pool: RelayPoolConfig =
        serde_json::from_str(r#"{"include_official":true,"entries":[]}"#).unwrap();
    assert!(legacy_pool.device_preferred.is_empty());

    // DisconnectLockConfig 舊 JSON 缺省與上限正規化
    let default_lock: DisconnectLockConfig = serde_json::from_str("{}").unwrap();
    assert!(!default_lock.enabled);
    assert_eq!(
        default_lock.delay_secs,
        p2pcli_core::screen::DEFAULT_DISCONNECT_LOCK_SECS
    );
    let clamped = DisconnectLockConfig {
        enabled: true,
        delay_secs: 99_999,
    }
    .normalized();
    assert_eq!(clamped.delay_secs, p2pcli_core::screen::MAX_DISCONNECT_LOCK_SECS);

    let legacy_adaptive: ViewerMsg = serde_json::from_str(r#"{"t":"adaptive_config"}"#).unwrap();
    match legacy_adaptive {
        ViewerMsg::AdaptiveConfig {
            still_crisp,
            adaptive_resolution,
        } => {
            assert!(still_crisp);
            assert!(adaptive_resolution);
        }
        other => panic!("預期 AdaptiveConfig，實際收到 {other:?}"),
    }
}

#[test]
fn privilege_blocked_json_contract_matches_frontend() {
    let status = HostPrivilegeStatus {
        elevated: false,
        service_installed: false,
        service_running: false,
        secure_desktop: false,
        uipi_blocked: true,
        blocked_process: Some("管理員窗口".into()),
        can_install_service: true,
    };
    let wire = HostMsg::PrivilegeBlocked {
        status: status.clone(),
    };
    let val = serde_json::to_value(&wire).unwrap();
    assert_eq!(val["t"], "privilege_blocked");
    assert_eq!(val["status"]["uipi_blocked"], true);
    assert_eq!(val["status"]["can_install_service"], true);
    assert_eq!(val["status"]["service_running"], false);
    assert_eq!(val["status"]["blocked_process"], "管理員窗口");

    let back: HostMsg = serde_json::from_value(val).unwrap();
    assert_eq!(back, wire);
}

#[tokio::test]
async fn new_viewer_screen_output_skips_future_host_msgs_and_unknown_frames() {
    let (mut tx, rx) = tokio::io::duplex(8192);
    let writer = tokio::spawn(async move {
        // 1. 未來版本被控端傳來的新 HostMsg 變體
        write_framed(
            &mut tx,
            KIND_MSG,
            br#"{"t":"host","msg":{"t":"future_host_msg_v99","extra":{"k":1}}}"#,
        )
        .await;
        // 2. 未來版本頂層 Wire 變體
        write_framed(&mut tx, KIND_MSG, br#"{"t":"future_wire_v99","v":42}"#).await;
        // 3. 未知畫面控制幀類型
        write_framed(&mut tx, 77, b"\xde\xad\xbe\xefunknown-frame").await;
        // 4. 後續合法控制訊息應能正常解碼送達
        let resumed = serde_json::json!({
            "t": "host",
            "msg": { "t": "resumed" }
        });
        write_framed(&mut tx, KIND_MSG, serde_json::to_vec(&resumed).unwrap().as_slice()).await;
        tx.shutdown().await.unwrap();
    });

    let mut out = ScreenOutput::new(rx);
    let ev = out.next().await.unwrap().expect("應跳過未知幀並收到合法訊息");
    assert!(matches!(ev, ScreenEvent::Host(HostMsg::Resumed)));
    assert!(out.next().await.unwrap().is_none());
    writer.await.unwrap();
}

#[tokio::test]
async fn standalone_clip_sync_skips_unknown_frame_kinds_and_variants() {
    let (mut tx, mut rx) = tokio::io::duplex(4096);
    let writer = tokio::spawn(async move {
        // 1. 未知獨立剪貼板幀類型
        write_framed(&mut tx, 88, b"future-clip-binary").await;
        // 2. 未知 ClipSyncMsg 變體
        write_framed(&mut tx, KIND_MSG, br#"{"t":"future_clip_v99","id":9}"#).await;
        // 3. 後續合法 Want 控制訊息
        let want = ClipSyncMsg::Want {
            req: 7,
            offer: 1,
            what: ClipWhat::FileList,
        };
        write_framed(&mut tx, KIND_MSG, &serde_json::to_vec(&want).unwrap()).await;
        tx.shutdown().await.unwrap();
    });

    let msg = read_clip_sync_msg(&mut rx).await.unwrap();
    assert!(matches!(
        msg,
        Some(ClipSyncMsg::Want {
            req: 7,
            offer: 1,
            what: ClipWhat::FileList
        })
    ));
    assert!(read_clip_sync_msg(&mut rx).await.unwrap().is_none());
    writer.await.unwrap();
}

#[test]
fn v0137_web_window_and_wallpaper_wire_compat() {
    assert_eq!(p2pcli_core::PROTO_VERSION, 2);

    // 1. WebWindowStartRequest 缺失欄位安全反序列化
    let legacy_req: WebWindowStartRequest = serde_json::from_str("{}").unwrap();
    assert!(legacy_req.initial_url.is_none());
    assert!(legacy_req.cdp_port.is_none());

    // 2. WebWindowStatus 含或不含 server_port 雙向序列化一致
    for server_port in [None, Some(49123)] {
        let status = WebWindowStatus {
            cdp_backend: "cdp-share".into(),
            cdp_port: Some(9333),
            cdp_running: true,
            cdp_connected: true,
            can_trigger_cdp_relay: true,
            server_running: server_port.is_some(),
            server_port,
            detail: "ok".into(),
        };
        let json = serde_json::to_string(&status).unwrap();
        let back: WebWindowStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back, status);
    }

    // 3. WebWindow 控制訊息雙向 JSON 契約
    for msg in [
        Msg::WebWindowStatus,
        Msg::WebWindowStart {
            request: WebWindowStartRequest {
                initial_url: Some("https://gemini.google.com/app".into()),
                cdp_port: Some(9333),
            },
        },
        Msg::WebWindowReady {
            info: WebWindowReadyInfo {
                port: 49200,
                cdp_backend: "cdp-share".into(),
                cdp_connected: true,
            },
        },
        Msg::WebWindowStop,
        Msg::WebWindowStopped,
    ] {
        let val = serde_json::to_value(&msg).unwrap();
        let back: Msg = serde_json::from_value(val).unwrap();
        assert_eq!(back, msg);
    }

    // 4. 在線探測 Wallpaper 請求／回應雙向 JSON 契約（不破壞舊版 Ping / Sessions）
    for req in [
        PresenceReq::Ping,
        PresenceReq::Sessions,
        PresenceReq::Wallpaper { have: None, fresh: false },
        PresenceReq::Wallpaper {
            have: Some("tag-v0137".into()),
            fresh: true,
        },
    ] {
        let val = serde_json::to_value(&req).unwrap();
        let back: PresenceReq = serde_json::from_value(val).unwrap();
        assert_eq!(back, req);
    }
    // 0.1.37 发的请求没有 fresh 字段：新版本照样认，当作不用重新截
    let old: PresenceReq = serde_json::from_str(r#"{"t":"wallpaper","have":"tag-v0137"}"#).unwrap();
    assert_eq!(old, PresenceReq::Wallpaper { have: Some("tag-v0137".into()), fresh: false });
    for resp in [
        PresenceResp::Pong,
        PresenceResp::NotPaired,
        PresenceResp::NoWallpaper,
        PresenceResp::WallpaperSame,
        PresenceResp::Wallpaper {
            tag: "tag-v0137".into(),
            jpeg: "AQID".into(),
        },
    ] {
        let val = serde_json::to_value(&resp).unwrap();
        let back: PresenceResp = serde_json::from_value(val).unwrap();
        assert_eq!(back, resp);
    }
}

#[cfg(feature = "host")]
mod host_loopback {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use anyhow::Result;
    use iroh::{Endpoint, EndpointAddr, RelayMode, TransportAddr, endpoint::presets};
    use p2pcli_core::host::{
        BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest, ScreenDecision,
        ScreenRequest,
    };
    use p2pcli_core::node::{Node, NodeConfig};
    use p2pcli_core::relay::ScreenRelayPolicy;
    use p2pcli_core::screen::{
        CaptureOptions, DisplayInfo, EncodedFrame, InputEvent, PrivacyStyle, ScreenBackend,
        ScreenCapture, VideoConfig, serve,
    };
    use tokio::time::timeout;

    use super::*;

    struct AcceptAllDelegate;
    impl HostDelegate for AcceptAllDelegate {
        fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
            Box::pin(async { Decision::Allow { trust: false } })
        }
        fn event(&self, _ev: HostEvent) {}
        fn approve_screen(&self, _req: ScreenRequest) -> BoxFuture<ScreenDecision> {
            Box::pin(async {
                ScreenDecision {
                    allow: true,
                    control: true,
                    privacy: false,
                }
            })
        }
    }

    struct CompatCapture;
    impl ScreenCapture for CompatCapture {
        fn next_frame(&self) -> BoxFuture<Result<EncodedFrame>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(EncodedFrame {
                    key: true,
                    ts_us: 1000,
                    data: vec![0x65; 128],
                    config: Some(VideoConfig {
                        codec: "avc1.640028".into(),
                        width: 1280,
                        height: 720,
                        description: "AQ==".into(),
                        full_range: false,
                        primaries: Default::default(),
                        chroma444: false,
                    }),
                })
            })
        }
        fn request_keyframe(&self) {}
        fn set_bitrate(&self, _bps: u32) {}
    }

    #[derive(Default)]
    struct CompatBackend {
        inputs: Arc<Mutex<Vec<(String, InputEvent)>>>,
        priv_status: Mutex<Option<HostPrivilegeStatus>>,
    }

    impl ScreenBackend for CompatBackend {
        fn displays(&self) -> Result<Vec<DisplayInfo>> {
            Ok(vec![DisplayInfo {
                id: "1".into(),
                name: "主螢幕".into(),
                width: 1280,
                height: 720,
                primary: true,
                refresh_hz: 60,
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
            Ok(Arc::new(CompatCapture))
        }
        fn inject(&self, display: &str, ev: &InputEvent) -> Result<()> {
            self.inputs
                .lock()
                .unwrap()
                .push((display.to_string(), ev.clone()));
            Ok(())
        }
        fn privilege_status(&self) -> Option<HostPrivilegeStatus> {
            self.priv_status.lock().unwrap().clone()
        }
    }

    fn local_addr(node: &Node) -> EndpointAddr {
        let addrs = node
            .endpoint
            .bound_sockets()
            .into_iter()
            .filter(|s| s.is_ipv4())
            .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())));
        EndpointAddr::from_parts(node.id(), addrs)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn legacy_v0129_viewer_and_future_viewer_frames_with_new_host() {
        let h_dir = std::env::temp_dir().join(format!("p2pcli-compat-h-{:x}", rand::random::<u64>()));
        let g_dir = std::env::temp_dir().join(format!("p2pcli-compat-g-{:x}", rand::random::<u64>()));
        let delegate = Arc::new(AcceptAllDelegate);

        let backend = Arc::new(CompatBackend {
            inputs: Arc::new(Mutex::new(Vec::new())),
            priv_status: Mutex::new(Some(HostPrivilegeStatus {
                elevated: false,
                service_installed: false,
                service_running: false,
                secure_desktop: false,
                uipi_blocked: true,
                blocked_process: Some("UAC".into()),
                can_install_service: true,
            })),
        });

        let host = Node::start(
            NodeConfig {
                data_dir: h_dir.clone(),
                offline: true,
                ..Default::default()
            },
            delegate.clone(),
        )
        .await
        .unwrap();
        host.host.set_screen_backend(backend.clone());

        let guest = Node::start(
            NodeConfig {
                data_dir: g_dir.clone(),
                offline: true,
                ..Default::default()
            },
            delegate,
        )
        .await
        .unwrap();
        let remote = guest
            .connect_addr(local_addr(&host), Some(host.host.password()))
            .await
            .unwrap();

        // 1. 模擬 v0.1.29 舊觀看端（不帶 privilege_hints / mic_audio / vdd_match）：不得下發 PrivilegeBlocked 與新欄位能力
        let legacy_open: ScreenOpen = serde_json::from_str(
            r#"{"display":null,"quality":"balanced","control":true,"codecs":[]}"#,
        )
        .unwrap();
        let (started, mut input, mut output) = remote.open_screen(legacy_open).await.unwrap();
        assert!(!started.service_control);
        assert!(started.host_privilege.is_none());
        assert_eq!(started.mic_token, 0);
        assert!(!started.vdd_dynamic_match);

        let mut saw_frame = false;
        for _ in 0..10 {
            let ev = timeout(Duration::from_secs(5), output.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match ev {
                ScreenEvent::Host(HostMsg::PrivilegeBlocked { .. }) => {
                    panic!("未協商 privilege_hints 的舊版觀看端不應收到 HostMsg::PrivilegeBlocked");
                }
                ScreenEvent::Frame { .. } => {
                    saw_frame = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_frame);
        input.close().await;
        drop(output);

        guest.shutdown().await;
        host.shutdown().await;
        let _ = std::fs::remove_dir_all(&h_dir);
        let _ = std::fs::remove_dir_all(&g_dir);

        // 2. 直接啟動 screen::serve 並以未來 ViewerMsg JSON + 未知控制幀類型灌入串流，確認被控端跳過不中斷且繼續處理後續鍵鼠
        let ep1 = Endpoint::builder(presets::N0)
            .alpns(vec![b"compat/serve-test".to_vec()])
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let ep2 = Endpoint::builder(presets::N0)
            .alpns(vec![b"compat/serve-test".to_vec()])
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let ep1_addrs: Vec<_> = ep1
            .bound_sockets()
            .into_iter()
            .filter(|s| s.is_ipv4())
            .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())))
            .collect();
        let ep1_addr = EndpointAddr::from_parts(ep1.id(), ep1_addrs);

        let ep1_close = ep1.clone();
        let accept_task = tokio::spawn(async move {
            let inc = ep1.accept().await.unwrap();
            inc.accept().unwrap().await.unwrap()
        });
        let client_conn = ep2.connect(ep1_addr, b"compat/serve-test").await.unwrap();
        let host_conn = accept_task.await.unwrap();

        let (host_send, mut viewer_recv) = tokio::io::duplex(65536);
        let (mut viewer_send, host_recv) = tokio::io::duplex(16384);
        let stop = Arc::new(tokio::sync::Notify::new());
        let policy = Arc::new(std::sync::RwLock::new(ScreenRelayPolicy::default()));
        let backend2 = Arc::new(CompatBackend::default());
        let backend2_dyn: Arc<dyn ScreenBackend> = backend2.clone();
        let stop_serve = stop.clone();

        let serve_task = tokio::spawn(async move {
            serve(
                host_conn,
                backend2_dyn,
                ScreenOpen {
                    control: true,
                    ..Default::default()
                },
                true,
                None,
                None::<PrivacyStyle>,
                host_send,
                host_recv,
                stop_serve,
                policy,
            )
            .await
        });

        // 觀看方送出：未來 JSON ViewerMsg -> 未知幀類型 -> 合法 InputEvent::Key
        write_framed(
            &mut viewer_send,
            KIND_MSG,
            br#"{"t":"future_viewer_cmd_v99","foo":"bar"}"#,
        )
        .await;
        write_framed(&mut viewer_send, 99, b"unknown-viewer-frame").await;
        let key_msg = serde_json::to_vec(&ViewerMsg::Input {
            ev: InputEvent::Key {
                code: "KeyZ".into(),
                down: true,
            },
        })
        .unwrap();
        write_framed(&mut viewer_send, KIND_MSG, &key_msg).await;

        // 確認被控端確實收到後續 KeyZ 注入（未因未知訊息斷線）且有畫面幀傳出
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut saw_key_injected = false;
        let mut out_reader = ScreenOutput::new(&mut viewer_recv);
        let mut saw_config_or_frame = false;
        while tokio::time::Instant::now() < deadline {
            if backend2
                .inputs
                .lock()
                .unwrap()
                .iter()
                .any(|(_, ev)| matches!(ev, InputEvent::Key { code, down: true } if code == "KeyZ"))
            {
                saw_key_injected = true;
                if saw_config_or_frame {
                    break;
                }
            }
            if let Ok(Ok(Some(_))) = timeout(Duration::from_millis(50), out_reader.next()).await {
                saw_config_or_frame = true;
            }
        }
        assert!(saw_key_injected, "被控端應跳過未知 ViewerMsg 與未知幀並注入後續 KeyZ");

        stop.notify_waiters();
        viewer_send.shutdown().await.unwrap();
        drop(out_reader);
        let serve_res = timeout(Duration::from_secs(5), serve_task)
            .await
            .unwrap()
            .unwrap();
        assert!(serve_res.is_ok(), "serve 應乾淨結束，實際：{serve_res:?}");

        drop(client_conn);
        ep2.close().await;
        ep1_close.close().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_version_web_window_capability_negotiation_and_legacy_gating() {
        use std::sync::atomic::{AtomicBool, Ordering};

        use p2pcli_core::ALPN_TERM;
        use p2pcli_core::proto::{DIR_PICKER_V1, WEB_IDE_V1, WEB_WINDOW_V1, read_msg, write_msg};

        // 1. 舊客戶端（v0.1.36，未帶 web_window_v1）連接新版 Host（v0.1.37）
        let h_dir = std::env::temp_dir().join(format!("p2pcli-compat-ww-h-{:x}", rand::random::<u64>()));
        let host = Node::start(
            NodeConfig {
                data_dir: h_dir.clone(),
                offline: true,
                ..Default::default()
            },
            Arc::new(AcceptAllDelegate),
        )
        .await
        .unwrap();
        host.host.set_password("compat123");

        let old_client_ep = Endpoint::builder(presets::N0)
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let conn = old_client_ep
            .connect(local_addr(&host), ALPN_TERM)
            .await
            .unwrap();
        let (mut ctrl_send, mut ctrl_recv) = conn.open_bi().await.unwrap();
        write_msg(
            &mut ctrl_send,
            &Msg::Hello {
                v: p2pcli_core::PROTO_VERSION,
                name: "legacy-v0136-client".into(),
                platform: "windows".into(),
                password: Some("compat123".into()),
                version: Some("0.1.36".into()),
                os: Some("windows".into()),
                capabilities: vec![DIR_PICKER_V1.into(), WEB_IDE_V1.into()],
            },
        )
        .await
        .unwrap();
        let welcome = timeout(Duration::from_secs(5), read_msg(&mut ctrl_recv))
            .await
            .unwrap()
            .unwrap();
        match welcome {
            Msg::Welcome { capabilities, .. } => {
                assert!(capabilities.iter().any(|c| c == WEB_IDE_V1));
                assert!(
                    !capabilities.iter().any(|c| c == WEB_WINDOW_V1),
                    "舊端未宣告 web_window_v1 時，Welcome 不得下發該能力：{capabilities:?}"
                );
            }
            other => panic!("預期 Welcome，實際收到：{other:?}"),
        }
        // 後續既有能力控制請求仍正常工作（純 Rust 端點，不依賴本機 tmux）
        let (mut req_send, mut req_recv) = conn.open_bi().await.unwrap();
        write_msg(
            &mut req_send,
            &Msg::WebIdeStatus {
                backend: Default::default(),
                data_mode: Default::default(),
            },
        )
        .await
        .unwrap();
        let reply = timeout(Duration::from_secs(5), read_msg(&mut req_recv))
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(reply, Msg::WebIdeStatusReply { .. }),
            "預期 WebIdeStatusReply，實際收到：{reply:?}"
        );
        drop(ctrl_send);
        drop(conn);
        old_client_ep.close().await;
        host.shutdown().await;
        let _ = std::fs::remove_dir_all(&h_dir);

        // 2. 新客戶端（v0.1.37）連接模擬舊版 Host（v0.1.36，無 web_window_v1 且不處理 WebWindow*）
        let sim_old_host = Endpoint::builder(presets::N0)
            .alpns(vec![ALPN_TERM.to_vec()])
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let sim_addrs: Vec<_> = sim_old_host
            .bound_sockets()
            .into_iter()
            .filter(|s| s.is_ipv4())
            .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())))
            .collect();
        let sim_addr = EndpointAddr::from_parts(sim_old_host.id(), sim_addrs);

        let saw_web_window_msg = Arc::new(AtomicBool::new(false));
        let saw_flag = saw_web_window_msg.clone();
        let accept_ep = sim_old_host.clone();
        let accept_handle = tokio::spawn(async move {
            if let Some(incoming) = accept_ep.accept().await
                && let Ok(accepting) = incoming.accept()
                && let Ok(conn) = accepting.await
                && let Ok((mut send, mut recv)) = conn.accept_bi().await
            {
                let hello = read_msg(&mut recv).await.unwrap();
                if let Msg::Hello { capabilities, .. } = hello {
                    assert!(capabilities.iter().any(|c| c == WEB_WINDOW_V1));
                }
                write_msg(
                    &mut send,
                    &Msg::Welcome {
                        name: "legacy-v0136-host".into(),
                        platform: "macos".into(),
                        user: "alice".into(),
                        version: Some("0.1.36".into()),
                        os: None,
                        multiplexer: Some("tmux 3.7c".into()),
                        capabilities: vec![WEB_IDE_V1.into()],
                    },
                )
                .await
                .unwrap();
                let _keep_control = (send, recv);

                while let Ok((mut s_send, mut s_recv)) = conn.accept_bi().await {
                    match read_msg(&mut s_recv).await {
                        Ok(Msg::WebWindowStatus)
                        | Ok(Msg::WebWindowStart { .. })
                        | Ok(Msg::WebWindowStop) => {
                            saw_flag.store(true, Ordering::SeqCst);
                        }
                        Ok(Msg::ListTerminals) => {
                            let _ = write_msg(&mut s_send, &Msg::Terminals { sessions: vec![] }).await;
                            let _ = s_send.finish();
                        }
                        Ok(_) | Err(_) => break,
                    }
                }
            }
        });

        let g_dir = std::env::temp_dir().join(format!("p2pcli-compat-ww-g-{:x}", rand::random::<u64>()));
        let guest = Node::start(
            NodeConfig {
                data_dir: g_dir.clone(),
                offline: true,
                ..Default::default()
            },
            Arc::new(AcceptAllDelegate),
        )
        .await
        .unwrap();
        let remote = guest
            .connect_addr(sim_addr, Some("compat123".into()))
            .await
            .unwrap();
        assert!(!remote.supports_web_window());

        for err in [
            remote.web_window_status().await.unwrap_err(),
            remote
                .web_window_start(WebWindowStartRequest::default())
                .await
                .unwrap_err(),
            remote.web_window_stop().await.unwrap_err(),
        ] {
            let msg = format!("{err:#}");
            assert!(
                msg.contains("对方的 P2PCLI 版本较旧"),
                "期望客戶端門控提示舊版本，實際：{msg}"
            );
        }
        assert!(
            !saw_web_window_msg.load(Ordering::SeqCst),
            "對不支援 web_window_v1 的舊版 Host 絕不可發送 WebWindow* 報文"
        );
        // 連線依然保持健康，常規終端列表查詢照常通過
        let sessions = remote.list_terminals().await.unwrap();
        assert!(sessions.is_empty());

        remote.close();
        let _ = timeout(Duration::from_secs(3), accept_handle).await;
        sim_old_host.close().await;
        guest.shutdown().await;
        let _ = std::fs::remove_dir_all(&g_dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cross_version_presence_wallpaper_fallback_and_data_dir_upgrade() {
        use p2pcli_core::ALPN_PRESENCE;
        use p2pcli_core::presence::{self, WallpaperAnswer};
        use p2pcli_core::store::{RecentDevice, RecentStore};

        // 1. 新客戶端（v0.1.37）向模擬舊版（無 Wallpaper 變體）發送 PresenceReq::Wallpaper 應優雅退回 None 且不影響同連線 Ping / Sessions
        let g_dir = std::env::temp_dir().join(format!("p2pcli-compat-pres-g-{:x}", rand::random::<u64>()));
        let guest = Node::start(
            NodeConfig {
                data_dir: g_dir.clone(),
                offline: true,
                ..Default::default()
            },
            Arc::new(AcceptAllDelegate),
        )
        .await
        .unwrap();

        let sim_old_presence = Endpoint::builder(presets::N0)
            .alpns(vec![ALPN_PRESENCE.to_vec()])
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let pres_addrs: Vec<_> = sim_old_presence
            .bound_sockets()
            .into_iter()
            .filter(|s| s.is_ipv4())
            .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())))
            .collect();
        let pres_addr = EndpointAddr::from_parts(sim_old_presence.id(), pres_addrs);
        let pres_ep = sim_old_presence.clone();
        let pres_accept = tokio::spawn(async move {
            if let Some(incoming) = pres_ep.accept().await
                && let Ok(accepting) = incoming.accept()
                && let Ok(conn) = accepting.await
            {
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    let Ok(val) = p2pcli_core::proto::read_json::<_, serde_json::Value>(&mut recv).await else {
                        continue;
                    };
                    match val.get("t").and_then(|v| v.as_str()) {
                        Some("ping") => {
                            let _ = p2pcli_core::proto::write_json(&mut send, &PresenceResp::Pong).await;
                            let _ = send.finish();
                        }
                        Some("sessions") => {
                            let _ = p2pcli_core::proto::write_json(
                                &mut send,
                                &PresenceResp::Sessions { sessions: vec![] },
                            )
                            .await;
                            let _ = send.finish();
                        }
                        // 模擬舊版 v0.1.36 不認得 wallpaper 請求時直接結束流
                        _ => {}
                    }
                }
            }
        });

        let p_conn = presence::connect(&guest.endpoint, pres_addr).await.unwrap();
        presence::ping(&p_conn).await.unwrap();
        let wall = presence::ask_wallpaper(&p_conn, None, true).await.unwrap();
        assert!(matches!(wall, WallpaperAnswer::None));
        // 一键借出的几个新请求，旧版本同样直接关流：当成“对方版本旧”，不是出错
        let card = p2pcli_core::relay::RelayOfferCard {
            url: "https://203.0.113.7:18443".into(),
            name: "好友中继".into(),
            token: "frt1.x.y".into(),
            tls_fingerprint: None,
            allow_screen: true,
            max_screen_mbps: None,
            quic_port: None,
            expires_at_unix: None,
            lender_name: None,
        };
        assert_eq!(presence::ask_relay_check(&p_conn, card.clone()).await.unwrap(), None);
        assert_eq!(presence::push_relay_offer(&p_conn, card).await.unwrap(), None);
        presence::withdraw_relay(&p_conn, "https://203.0.113.7:18443").await.unwrap();
        presence::ping(&p_conn).await.unwrap();
        assert_eq!(presence::ask_sessions(&p_conn).await.unwrap(), Some(vec![]));
        drop(p_conn);
        guest.shutdown().await;
        let _ = timeout(Duration::from_secs(3), pres_accept).await;
        sim_old_presence.close().await;
        let _ = std::fs::remove_dir_all(&g_dir);

        // 2. v0.1.36 P2PCLI_DATA_DIR 原位升級至 v0.1.37：保留金鑰身份、遷移舊 recent.json 且壁紙快取潔淨相容
        let upg_dir = std::env::temp_dir().join(format!("p2pcli-compat-upg-{:x}", rand::random::<u64>()));
        let _ = std::fs::remove_dir_all(&upg_dir);
        let node_v1 = Node::start(
            NodeConfig {
                data_dir: upg_dir.clone(),
                offline: true,
                ..Default::default()
            },
            Arc::new(AcceptAllDelegate),
        )
        .await
        .unwrap();
        let old_id = node_v1.id();
        node_v1.shutdown().await;

        let peer_id = iroh::SecretKey::generate().public().to_string();
        let legacy_recent = serde_json::json!({
            "123456789": {
                "code": "123456789",
                "endpoint_id": peer_id,
                "name": "legacy-peer",
                "platform": "windows",
                "last_used": 1700000000u64
            }
        });
        std::fs::write(
            upg_dir.join("recent.json"),
            serde_json::to_vec_pretty(&legacy_recent).unwrap(),
        )
        .unwrap();
        assert!(!upg_dir.join("wallpapers").exists());

        let node_v2 = Node::start(
            NodeConfig {
                data_dir: upg_dir.clone(),
                offline: true,
                ..Default::default()
            },
            Arc::new(AcceptAllDelegate),
        )
        .await
        .unwrap();
        assert_eq!(node_v2.id(), old_id, "原位升級後裝置公鑰身份必須不變");
        let list = node_v2.recent.list();
        assert_eq!(list.len(), 1);
        let migrated: &RecentDevice = &list[0];
        assert_eq!(migrated.endpoint_id, peer_id);
        assert_eq!(migrated.sort_at, 1700000000u64);
        assert_eq!(node_v2.recent.wallpaper_tag(&peer_id), None);
        assert_eq!(node_v2.recent.wallpaper(&peer_id), None);

        let recent_store = RecentStore::open(&upg_dir);
        recent_store
            .save_wallpaper(&peer_id, "wall-upg", &[0xFF, 0xD8, 0xFF, 0xE0])
            .unwrap();
        assert_eq!(
            recent_store.wallpaper_tag(&peer_id).as_deref(),
            Some("wall-upg")
        );
        recent_store.clear_wallpaper(&peer_id).unwrap();
        assert_eq!(recent_store.wallpaper_tag(&peer_id), None);

        node_v2.shutdown().await;
        let _ = std::fs::remove_dir_all(&upg_dir);
    }
}

#[test]
fn quota_probe_and_remote_control_wire_backward_and_forward_compat() {
    use p2pcli_core::agent_quota::{
        AgentQuotaProbeResponse, RemotePeerQuotaProbeState, RemotePeerQuotaStatus,
        RemoteQuotaControlAction, RemoteQuotaControlResult,
    };

    // 1. 旧版 AgentQuotaProbeResponse（无 supports_remote_control / tier1_antigravity_authorized）向后兼容
    let legacy_probe_json = r#"{
        "v": 1,
        "endpoint_id": "ep-old",
        "device_name": "OldMac",
        "platform": "macos",
        "generated_at": 1797261000,
        "snapshots": []
    }"#;
    let probe: AgentQuotaProbeResponse = serde_json::from_str(legacy_probe_json).unwrap();
    assert!(!probe.supports_remote_control);
    assert!(!probe.tier1_antigravity_authorized);

    // 2. 旧版 RemotePeerQuotaStatus（无新增管理/版本字段）向后兼容
    let legacy_peer_status_json = r#"{
        "endpoint_id": "ep-old",
        "device_name": "OldMac",
        "platform": "macos",
        "state": "module_disabled",
        "snapshot_count": 0,
        "collected_at": 1797261000
    }"#;
    let status: RemotePeerQuotaStatus = serde_json::from_str(legacy_peer_status_json).unwrap();
    assert_eq!(status.state, RemotePeerQuotaProbeState::ModuleDisabled);
    assert!(!status.trusted);
    assert!(!status.can_remote_manage);
    assert_eq!(status.remote_version, None);
    assert_eq!(status.remote_channel, None);
    assert!(!status.tier1_antigravity_authorized);

    // 3. ALPN_PRESENCE RemoteQuotaControl 请求与响应往返
    let reqs = [
        PresenceReq::RemoteQuotaControl {
            action: RemoteQuotaControlAction::EnableModule,
        },
        PresenceReq::RemoteQuotaControl {
            action: RemoteQuotaControlAction::SetTier1Provider {
                provider: "antigravity".into(),
                enabled: true,
            },
        },
        PresenceReq::RemoteQuotaControl {
            action: RemoteQuotaControlAction::RefreshManual {
                provider: Some("antigravity".into()),
            },
        },
        PresenceReq::RemoteQuotaControl {
            action: RemoteQuotaControlAction::ResetBreaker {
                provider: "antigravity".into(),
            },
        },
        PresenceReq::RemoteQuotaControl {
            action: RemoteQuotaControlAction::InstallClaudeStatusline,
        },
    ];
    for req in reqs {
        let s = serde_json::to_string(&req).unwrap();
        let back: PresenceReq = serde_json::from_str(&s).unwrap();
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&req).unwrap()
        );
    }

    let resp = PresenceResp::RemoteQuotaControl {
        result: RemoteQuotaControlResult {
            ok: true,
            module_enabled: true,
            ..Default::default()
        },
    };
    let resp_json = serde_json::to_string(&resp).unwrap();
    let resp_back: PresenceResp = serde_json::from_str(&resp_json).unwrap();
    assert_eq!(
        serde_json::to_value(&resp_back).unwrap(),
        serde_json::to_value(&resp).unwrap()
    );
}
