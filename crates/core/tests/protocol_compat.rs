//! 跨版本協定相容性測試（涵蓋 v0.1.26 / v0.1.29 / v0.1.30 / v0.1.31 / dev / vNext）：
//! 1. 驗證舊版精簡 payload 能反序列化並套用安全預設值；
//! 2. 驗證未來版本新增 JSON 變體或未知控制幀時，`ScreenOutput::next` 與 `read_clip_sync_msg` 跳過不斷線；
//! 3. 驗證 `HostMsg::PrivilegeBlocked`、`RelayPoolConfig.device_preferred`、`Msg::PutFiles.overwrite` 等跨語言/跨版本契約；
//! 4. （`host` feature）透過本機回環連線與 `tokio::io::duplex` 端到端實測舊版 v0.1.29 觀看端、未知 ViewerMsg 與未知控制幀。

use p2pcli_core::proto::{KIND_MSG, Msg};
use p2pcli_core::relay::RelayPoolConfig;
use p2pcli_core::screen::{
    DisconnectLockConfig, HostMsg, Quality, ScreenEvent, ScreenOpen, ScreenOutput, ScreenStarted,
    ViewerMsg,
};
use p2pcli_core::screen_clip::{ClipSyncMsg, ClipWhat, read_clip_sync_msg};
use p2pcli_core::vdd::HostPrivilegeStatus;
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
}
