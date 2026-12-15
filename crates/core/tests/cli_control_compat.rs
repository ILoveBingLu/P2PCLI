use std::path::PathBuf;

use p2pcli_core::agent_quota::{AgentQuotaConfig, QuotaOverview, RefreshTrigger};
use p2pcli_core::control::{ConnectedInfo, ControlMode, LocalInfo, PasswordAction, Reply, Request, ServerMeta};
use p2pcli_core::headless::{load_relay_pool, read_config_object, save_relay_pool, set_config_key, unset_config_key};
use p2pcli_core::modules::{ModuleId, ModuleRuntimeState, builtin_descriptors};
use p2pcli_core::path::{PathInfo, PathKind};
use p2pcli_core::relay::parse_relay_entry_str;
use serde_json::json;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "p2pcli-compat-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn exec_wire_format_is_backward_and_forward_compatible() {
    // 1. 旧版控制口客户端只发 4 个字段（不含 password/mutual）也能正常反序列化
    let legacy_json = json!({
        "cmd": "exec",
        "target": "win10",
        "command": "whoami",
        "cwd": null,
        "timeout_secs": 30
    });
    let req: Request = serde_json::from_value(legacy_json).unwrap();
    match req {
        Request::Exec {
            target,
            command,
            cwd,
            timeout_secs,
            password,
            mutual,
        } => {
            assert_eq!(target, "win10");
            assert_eq!(command, "whoami");
            assert_eq!(cwd, None);
            assert_eq!(timeout_secs, Some(30));
            assert_eq!(password, None);
            assert!(!mutual);
        }
        other => panic!("unexpected variant: {other:?}"),
    }

    // 2. 新版在未传 password/mutual 时序列化不输出多余字段，避免旧版 GUI 控制口反序列化失败
    let req_plain = Request::Exec {
        target: "mac".into(),
        command: "ls".into(),
        cwd: None,
        timeout_secs: None,
        password: None,
        mutual: false,
    };
    let wire = serde_json::to_value(&req_plain).unwrap();
    assert!(wire.get("password").is_none(), "unexpected password field: {wire}");
    assert!(wire.get("mutual").is_none(), "unexpected mutual field: {wire}");

    // 3. 携带首次直连密码时正确序列化并往返
    let req_with_pw = Request::Exec {
        target: "353327342".into(),
        command: "uname -a".into(),
        cwd: Some("~".into()),
        timeout_secs: Some(60),
        password: Some("UDG24B".into()),
        mutual: true,
    };
    let encoded = serde_json::to_string(&req_with_pw).unwrap();
    let decoded: Request = serde_json::from_str(&encoded).unwrap();
    assert!(matches!(
        decoded,
        Request::Exec {
            password: Some(ref p),
            mutual: true,
            ..
        } if p == "UDG24B"
    ));
}

#[test]
fn new_cli_control_requests_and_replies_roundtrip() {
    let connect_req: Request = serde_json::from_value(json!({
        "cmd": "connect",
        "target": "353327342",
        "password": "UDG24B",
        "mutual": true
    }))
    .unwrap();
    assert!(matches!(
        connect_req,
        Request::Connect {
            ref target,
            password: Some(ref pw),
            mutual: true,
        } if target == "353327342" && pw == "UDG24B"
    ));

    let pw_req = Request::Password {
        action: PasswordAction::Set {
            password: "new_pass_1".into(),
            fix: true,
        },
    };
    let pw_json = serde_json::to_string(&pw_req).unwrap();
    let pw_back: Request = serde_json::from_str(&pw_json).unwrap();
    assert!(matches!(
        pw_back,
        Request::Password {
            action: PasswordAction::Set {
                ref password,
                fix: true,
            }
        } if password == "new_pass_1"
    ));

    let pong = Reply::DaemonPong {
        meta: ServerMeta {
            pid: 1234,
            mode: ControlMode::Daemon,
            channel: "stable".into(),
            version: "0.1.38".into(),
            data_dir: "/tmp/p2pcli".into(),
        },
    };
    let pong_back: Reply = serde_json::from_str(&serde_json::to_string(&pong).unwrap()).unwrap();
    assert!(matches!(
        pong_back,
        Reply::DaemonPong {
            meta: ServerMeta {
                pid: 1234,
                mode: ControlMode::Daemon,
                ..
            }
        }
    ));

    let connected = Reply::Connected {
        info: ConnectedInfo {
            endpoint_id: "ab".repeat(32),
            name: "Win10".into(),
            platform: "windows".into(),
            code: Some("353327342".into()),
            path: PathInfo {
                kind: PathKind::Ipv6,
                rtt_ms: Some(18),
                remote: None,
            },
            mutual: true,
        },
    };
    let connected_back: Reply =
        serde_json::from_str(&serde_json::to_string(&connected).unwrap()).unwrap();
    assert!(matches!(
        connected_back,
        Reply::Connected {
            info: ConnectedInfo { mutual: true, .. }
        }
    ));

    let local_info = Reply::Info {
        info: LocalInfo {
            name: "Box".into(),
            platform: "linux".into(),
            endpoint_id: "cd".repeat(32),
            code: Some("111222333".into()),
            servers: vec![],
            password: None,
            password_fixed: true,
            pair_link: None,
            ticket: None,
            data_dir: "/var/lib/p2pcli".into(),
            inbox_dir: "/var/lib/p2pcli/inbox".into(),
        },
    };
    let info_back: Reply = serde_json::from_str(&serde_json::to_string(&local_info).unwrap()).unwrap();
    assert!(matches!(info_back, Reply::Info { .. }));
}

#[test]
fn cli_config_and_relay_writes_preserve_gui_keys() {
    let dir = temp_dir("gui-preserve");
    std::fs::write(
        dir.join("config.json"),
        serde_json::to_vec_pretty(&json!({
            "theme": "light",
            "ai_hint_auto": true,
            "gui_window_bounds": { "w": 1200, "h": 800 }
        }))
        .unwrap(),
    )
    .unwrap();

    set_config_key(&dir, "device_name", "HeadlessBox").unwrap();
    let mut pool = load_relay_pool(&dir).unwrap();
    pool.entries
        .push(parse_relay_entry_str("https://relay.example.com").unwrap());
    save_relay_pool(&dir, pool).unwrap();
    unset_config_key(&dir, "device_name").unwrap();

    let after = read_config_object(&dir).unwrap();
    assert_eq!(after.get("theme").and_then(|v| v.as_str()), Some("light"));
    assert_eq!(after.get("ai_hint_auto").and_then(|v| v.as_bool()), Some(true));
    assert!(after.get("gui_window_bounds").is_some());
    assert!(after.get("device_name").is_none());
    assert!(after.get("relay_pool").is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn optional_module_control_messages_roundtrip_and_keep_defaults() {
    let list_req = Request::ModuleList;
    let list_json = serde_json::to_string(&list_req).unwrap();
    assert!(list_json.contains(r#""cmd":"module_list""#));
    assert!(matches!(
        serde_json::from_str::<Request>(&list_json).unwrap(),
        Request::ModuleList
    ));

    let raw_toggle = r#"{"cmd":"module_set_enabled","id":"external_sync","enabled":true}"#;
    match serde_json::from_str::<Request>(raw_toggle).unwrap() {
        Request::ModuleSetEnabled {
            id,
            enabled,
            risk_acknowledged,
            purge,
        } => {
            assert_eq!(id, ModuleId::ExternalSync);
            assert!(enabled);
            assert_eq!(risk_acknowledged, None);
            assert!(!purge);
        }
        other => panic!("unexpected parsed request: {other:?}"),
    }

    let purge_req = Request::ModulePurge {
        id: ModuleId::AgentQuota,
    };
    let purge_json = serde_json::to_string(&purge_req).unwrap();
    assert!(matches!(
        serde_json::from_str::<Request>(&purge_json).unwrap(),
        Request::ModulePurge {
            id: ModuleId::AgentQuota
        }
    ));

    let status_req = Request::ModuleStatus { id: None };
    let status_json = serde_json::to_string(&status_req).unwrap();
    assert!(matches!(
        serde_json::from_str::<Request>(&status_json).unwrap(),
        Request::ModuleStatus { id: None }
    ));

    let descriptors = builtin_descriptors();
    assert!(descriptors.iter().all(|d| !d.default_enabled));

    let view = p2pcli_core::modules::ModuleView {
        descriptor: descriptors[0].clone(),
        enabled: false,
        risk_acknowledged: false,
        state: ModuleRuntimeState::Stopped,
        active_tasks: 0,
        started_at: None,
        updated_at: None,
        last_error: None,
        data_exists: false,
        data_bytes: 0,
        host_running: true,
    };
    let reply_json = serde_json::to_string(&Reply::Modules {
        modules: vec![view.clone()],
    })
    .unwrap();
    match serde_json::from_str::<Reply>(&reply_json).unwrap() {
        Reply::Modules { modules } => assert_eq!(modules, vec![view]),
        other => panic!("unexpected parsed reply: {other:?}"),
    }
}

#[test]
fn agent_quota_control_messages_roundtrip() {
    let req = Request::QuotaOverview {
        include_remote: true,
        refresh: false,
        provider: Some("claude".into()),
        trigger: RefreshTrigger::CachedOnly,
    };
    let req_json = serde_json::to_string(&req).unwrap();
    assert!(req_json.contains(r#""cmd":"quota_overview""#));
    assert!(matches!(
        serde_json::from_str::<Request>(&req_json).unwrap(),
        Request::QuotaOverview {
            include_remote: true,
            refresh: false,
            provider: Some(ref p),
            trigger: RefreshTrigger::CachedOnly,
        } if p == "claude"
    ));

    let legacy_req: Request =
        serde_json::from_str(r#"{"cmd":"quota_overview","include_remote":true}"#).unwrap();
    assert!(matches!(
        legacy_req,
        Request::QuotaOverview {
            include_remote: true,
            refresh: false,
            provider: None,
            trigger: RefreshTrigger::CachedOnly,
        }
    ));

    let set_prov = Request::QuotaSetProvider {
        provider: "antigravity".into(),
        enabled: true,
    };
    assert!(matches!(
        serde_json::from_str::<Request>(&serde_json::to_string(&set_prov).unwrap()).unwrap(),
        Request::QuotaSetProvider { enabled: true, .. }
    ));

    let auto_req = Request::QuotaSetAutoRefresh {
        enabled: true,
        interval_secs: Some(900),
    };
    assert!(matches!(
        serde_json::from_str::<Request>(&serde_json::to_string(&auto_req).unwrap()).unwrap(),
        Request::QuotaSetAutoRefresh {
            enabled: true,
            interval_secs: Some(900),
        }
    ));

    let reset_req = Request::QuotaResetBreaker {
        provider: "antigravity".into(),
    };
    assert!(matches!(
        serde_json::from_str::<Request>(&serde_json::to_string(&reset_req).unwrap()).unwrap(),
        Request::QuotaResetBreaker { .. }
    ));

    let cfg = AgentQuotaConfig::default();
    let cfg_reply = Reply::QuotaConfig { config: cfg.clone() };
    assert!(matches!(
        serde_json::from_str::<Reply>(&serde_json::to_string(&cfg_reply).unwrap()).unwrap(),
        Reply::QuotaConfig { config } if config == cfg
    ));

    let ov_reply = Reply::QuotaOverview {
        overview: QuotaOverview::disabled(cfg),
    };
    assert!(matches!(
        serde_json::from_str::<Reply>(&serde_json::to_string(&ov_reply).unwrap()).unwrap(),
        Reply::QuotaOverview { overview } if !overview.module_enabled
    ));

    use p2pcli_core::agent_quota::{RemoteQuotaControlAction, RemoteQuotaControlResult};
    for req in [
        Request::QuotaRemoteControl {
            target: "M2Canary".into(),
            action: RemoteQuotaControlAction::EnableModule,
        },
        Request::QuotaRemoteControl {
            target: "M2Canary".into(),
            action: RemoteQuotaControlAction::SetTier1Provider {
                provider: "antigravity".into(),
                enabled: true,
            },
        },
        Request::QuotaRemoteControl {
            target: "M2Canary".into(),
            action: RemoteQuotaControlAction::RefreshManual { provider: None },
        },
        Request::QuotaRemoteControl {
            target: "M2Canary".into(),
            action: RemoteQuotaControlAction::ResetBreaker {
                provider: "antigravity".into(),
            },
        },
        Request::QuotaRemoteControl {
            target: "M2Canary".into(),
            action: RemoteQuotaControlAction::InstallClaudeStatusline,
        },
        Request::QuotaInstallClaudeStatusline,
    ] {
        let s = serde_json::to_string(&req).unwrap();
        let back: Request = serde_json::from_str(&s).unwrap();
        assert_eq!(
            serde_json::to_value(&back).unwrap(),
            serde_json::to_value(&req).unwrap()
        );
    }

    let rc_reply = Reply::QuotaRemoteControl {
        result: RemoteQuotaControlResult {
            ok: true,
            module_enabled: true,
            ..Default::default()
        },
    };
    let rc_s = serde_json::to_string(&rc_reply).unwrap();
    let rc_back: Reply = serde_json::from_str(&rc_s).unwrap();
    assert_eq!(
        serde_json::to_value(&rc_back).unwrap(),
        serde_json::to_value(&rc_reply).unwrap()
    );
}

#[test]
fn version_sync_wire_and_control_roundtrip() {
    use p2pcli_core::external_sync::SyncPeerView;
    use p2pcli_core::presence::{PresenceReq, PresenceResp};
    use p2pcli_core::version_sync::{
        FleetNotifyScope, FleetPeerVersionView, NotifyDeliveryOutcome, PeerNotifyDeliveryResult,
        PeerVersionInfo, ReceivedVersionNotice, UpdateNoticePolicy, VersionCompareStatus,
        VersionSyncStatusView, VersionUpdateAck, VersionUpdateAckStatus, VersionUpdateNotice,
    };

    // 1. Control socket Request roundtrip + legacy default values
    for req in [
        Request::VersionStatus,
        Request::VersionFleet {
            scope: FleetNotifyScope::AnchorPeers,
        },
        Request::VersionNotify {
            target: Some("peer-1".into()),
            scope: FleetNotifyScope::Trusted,
            message: Some("upgrade now".into()),
            force: true,
            allow_channel_mismatch: false,
            queue_offline: true,
        },
        Request::VersionRemoteUpdate {
            target: Some("peer-1".into()),
            scope: FleetNotifyScope::AllKnown,
            message: Some("auto upgrade".into()),
            force: true,
            allow_channel_mismatch: false,
            queue_offline: true,
            allow_exec_fallback: true,
            notify_only: false,
        },
        Request::VersionDismiss {
            version: Some("0.1.42".into()),
        },
        Request::VersionSetPolicy {
            policy: UpdateNoticePolicy::AutoApply,
        },
        Request::VersionSetAutoNotify { enabled: true },
    ] {
        let encoded = serde_json::to_string(&req).unwrap();
        let decoded: Request = serde_json::from_str(&encoded).unwrap();
        assert_eq!(serde_json::to_value(&decoded).unwrap(), serde_json::to_value(&req).unwrap());
    }

    let legacy_fleet: Request = serde_json::from_str(r#"{"cmd":"version_fleet"}"#).unwrap();
    assert!(matches!(
        legacy_fleet,
        Request::VersionFleet {
            scope: FleetNotifyScope::Trusted
        }
    ));

    let legacy_notify: Request = serde_json::from_str(r#"{"cmd":"version_notify"}"#).unwrap();
    assert!(matches!(
        legacy_notify,
        Request::VersionNotify {
            target: None,
            scope: FleetNotifyScope::Trusted,
            message: None,
            force: false,
            allow_channel_mismatch: false,
            queue_offline: true,
        }
    ));

    // 2. Control socket Reply roundtrip
    let local_peer = PeerVersionInfo {
        version: "0.1.42".into(),
        channel: "stable".into(),
        platform: "macos".into(),
        arch: "aarch64".into(),
        mode: "daemon".into(),
        portable: false,
        proto_version: p2pcli_core::PROTO_VERSION,
        update_policy: UpdateNoticePolicy::Notify,
        sync_role: Some("anchor".into()),
    };
    let sample_notice = VersionUpdateNotice {
        notice_id: "vn-1".into(),
        sender_endpoint_id: "ep-anchor".into(),
        sender_name: "Anchor".into(),
        sender_role: "anchor".into(),
        target_version: "0.1.42".into(),
        target_channel: "stable".into(),
        message: Some("security fix".into()),
        sent_at: 1_700_000_000,
        force: false,
        allow_channel_mismatch: false,
        trigger_apply: true,
    };
    let sample_status = VersionSyncStatusView {
        local_version: "0.1.41".into(),
        local_channel: "stable".into(),
        local_mode: "daemon".into(),
        portable: false,
        release_page_url: "https://example.invalid/releases".into(),
        receive_policy: UpdateNoticePolicy::Notify,
        auto_notify_peers: true,
        last_announced_version: Some("0.1.41".into()),
        pending_notice: Some(ReceivedVersionNotice {
            notice: sample_notice.clone(),
            received_at: 1_700_000_005,
            current_version_when_received: "0.1.41".into(),
            channel_mismatch: false,
            release_page_url: "https://example.invalid/releases".into(),
            cli_install_hint: "p2pcli update apply".into(),
        }),
        queued_fleet_notice: None,
        dismissed_versions: vec!["0.1.40".into()],
    };

    for reply in [
        Reply::VersionStatus {
            status: sample_status.clone(),
        },
        Reply::VersionFleet {
            local: local_peer.clone(),
            peers: vec![FleetPeerVersionView {
                endpoint_id: "ep-peer".into(),
                name: "LinuxBox".into(),
                platform: "linux".into(),
                trusted: true,
                paired: false,
                online: true,
                in_sync_whitelist: true,
                version: Some("0.1.40".into()),
                channel: Some("stable".into()),
                arch: Some("x86_64".into()),
                mode: Some("daemon".into()),
                portable: Some(false),
                sync_role: Some("peer".into()),
                update_policy: Some(UpdateNoticePolicy::Notify),
                status: VersionCompareStatus::Behind,
                queued_for_delivery: false,
                manual_update_hint: Some("p2pcli update apply".into()),
            }],
        },
        Reply::VersionNotifyResult {
            results: vec![PeerNotifyDeliveryResult {
                endpoint_id: "ep-peer".into(),
                name: "LinuxBox".into(),
                outcome: NotifyDeliveryOutcome::Notified,
                peer_version: Some("0.1.40".into()),
                peer_channel: Some("stable".into()),
                detail: None,
            }],
            status: sample_status,
        },
    ] {
        let encoded = serde_json::to_string(&reply).unwrap();
        let decoded: Reply = serde_json::from_str(&encoded).unwrap();
        assert_eq!(serde_json::to_value(&decoded).unwrap(), serde_json::to_value(&reply).unwrap());
    }

    // 3. ALPN_PRESENCE wire variants roundtrip
    let p_reqs = [
        PresenceReq::VersionInfo,
        PresenceReq::VersionUpdateNotice {
            notice: sample_notice,
        },
    ];
    for req in p_reqs {
        let json_str = serde_json::to_string(&req).unwrap();
        let back: PresenceReq = serde_json::from_str(&json_str).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(&req).unwrap());
    }

    let p_resps = [
        PresenceResp::VersionInfo { info: local_peer },
        PresenceResp::VersionUpdateAck {
            ack: VersionUpdateAck {
                status: VersionUpdateAckStatus::Notified,
                current_version: "0.1.41".into(),
                current_channel: "stable".into(),
                portable: false,
                mode: "cli".into(),
                detail: None,
            },
        },
    ];
    for resp in p_resps {
        let json_str = serde_json::to_string(&resp).unwrap();
        let back: PresenceResp = serde_json::from_str(&json_str).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(&resp).unwrap());
    }

    // 4. SyncPeerView 向后兼容（缺省新增可选版本字段时正常反序列化为 None）
    let legacy_sync_peer: SyncPeerView = serde_json::from_str(
        r#"{
            "endpoint_id": "ep-legacy",
            "name": "OldNode",
            "platform": "linux",
            "trusted": true,
            "paired": true,
            "online": true,
            "allowed_for_p2p": true,
            "enrolled": true,
            "revoked": false,
            "fingerprint": "FP1234"
        }"#,
    )
    .unwrap();
    assert_eq!(legacy_sync_peer.app_version, None);
    assert_eq!(legacy_sync_peer.app_channel, None);
    assert_eq!(legacy_sync_peer.version_status, None);
}
