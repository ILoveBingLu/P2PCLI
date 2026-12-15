use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use p2pcli_core::version_sync::{
    SemVer, UpdateNoticePolicy, VERSION_SYNC_FILE_NAME, VersionCompareStatus, VersionSyncManager,
    VersionUpdateAckStatus, VersionUpdateNotice, compare_peer_version, infer_channel,
    normalize_channel,
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-vsync-int-{tag}-{}-{nanos}",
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

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn semver_and_canary_ordering_matches_release_scripts() {
    let invalid = [
        "",
        "0.1",
        "1.2.3.4",
        "01.2.3",
        "0.1.0-01",
        "0.1.41/evil",
        "0.1.41\\evil",
        "https://evil.example/0.1.41",
    ];
    for raw in invalid {
        assert!(SemVer::parse(raw).is_err(), "expected invalid version rejection: {raw}");
    }

    let c2 = SemVer::parse("0.1.41-canary.2.hanshou101").unwrap();
    let c10 = SemVer::parse("0.1.41-canary.10.hanshou101").unwrap();
    let stable41 = SemVer::parse("0.1.41").unwrap();
    let cnext = SemVer::parse("0.1.42-canary.1.hanshou101").unwrap();
    let stable42 = SemVer::parse("0.1.42").unwrap();

    assert!(c2 < c10);
    assert!(c10 < stable41);
    assert!(stable41 < cnext);
    assert!(cnext < stable42);

    assert_eq!(infer_channel("0.1.41-canary.2.hanshou101"), "canary");
    assert_eq!(infer_channel("0.1.41"), "stable");
    assert_eq!(normalize_channel(" Canary "), Some("canary"));
    assert_eq!(normalize_channel("beta"), None);

    assert_eq!(
        compare_peer_version("0.1.42", "stable", "0.1.41", "stable"),
        VersionCompareStatus::Behind
    );
    assert_eq!(
        compare_peer_version("0.1.41", "stable", "0.1.41", "stable"),
        VersionCompareStatus::UpToDate
    );
    assert_eq!(
        compare_peer_version("0.1.41", "stable", "0.1.42", "stable"),
        VersionCompareStatus::Ahead
    );
    assert_eq!(
        compare_peer_version("0.1.42-canary.5.hanshou101", "canary", "0.1.41", "stable"),
        VersionCompareStatus::ChannelMismatch
    );
    assert_eq!(
        compare_peer_version("0.1.42", "unknown", "0.1.41", "stable"),
        VersionCompareStatus::Unknown
    );
}

#[test]
fn version_sync_manager_lazy_disk_policy_dismiss_rate_limit_and_spoof_guard() {
    let dir = TempDirGuard::new("mgr");
    let state_file = dir.path().join(VERSION_SYNC_FILE_NAME);
    let mgr = VersionSyncManager::open(
        dir.path(),
        Some("0.1.40".into()),
        "linux",
        "daemon",
        false,
    );
    assert!(!state_file.exists(), "VersionSyncManager::open must not eagerly touch disk");

    let make_notice = |spoof_ep: &str, ver: &str, ch: &str, force: bool| VersionUpdateNotice {
        notice_id: "n-1".into(),
        sender_endpoint_id: spoof_ep.into(),
        sender_name: "SpoofedName".into(),
        sender_role: "anchor".into(),
        target_version: ver.into(),
        target_channel: ch.into(),
        message: Some("请升级\n到新版".into()),
        sent_at: 1_700_000_000,
        force,
        allow_channel_mismatch: false,
        trigger_apply: false,
    };

    // 1. 接收受信主控端通知：强制覆盖 sender_endpoint_id 与受信显示名，且清洗控制字符/换行
    let (ack1, rec1) = mgr.receive_notice(
        "real-anchor-ep",
        Some("TrustedAnchor"),
        make_notice("forged-attacker-ep", "0.1.42", "stable", false),
        false,
    );
    assert_eq!(ack1.status, VersionUpdateAckStatus::Notified);
    let rec1 = rec1.expect("notice must be emitted");
    assert_eq!(rec1.notice.sender_endpoint_id, "real-anchor-ep");
    assert_eq!(rec1.notice.sender_name, "TrustedAnchor");
    assert_eq!(rec1.notice.message.as_deref(), Some("请升级 到新版"));
    assert!(state_file.exists(), "receiving notice should persist version_sync.json");

    // 2. 30 秒防抖限流（不带 force）
    let (ack_rl, rec_rl) = mgr.receive_notice(
        "real-anchor-ep",
        Some("TrustedAnchor"),
        make_notice("real-anchor-ep", "0.1.42", "stable", false),
        false,
    );
    assert_eq!(ack_rl.status, VersionUpdateAckStatus::RateLimited);
    assert!(rec_rl.is_none());

    // 3. dismiss 后不带 force 拒绝，带 force 可重新触发
    let st_after_dismiss = mgr.dismiss_pending(Some("0.1.42".into())).unwrap();
    assert!(st_after_dismiss.pending_notice.is_none());
    let (ack_dis, _) = mgr.receive_notice(
        "real-anchor-ep",
        Some("TrustedAnchor"),
        make_notice("real-anchor-ep", "0.1.42", "stable", false),
        false,
    );
    assert_eq!(ack_dis.status, VersionUpdateAckStatus::Dismissed);
    let (ack_force, rec_force) = mgr.receive_notice(
        "real-anchor-ep",
        Some("TrustedAnchor"),
        make_notice("real-anchor-ep", "0.1.42", "stable", true),
        false,
    );
    assert_eq!(ack_force.status, VersionUpdateAckStatus::Notified);
    assert!(rec_force.is_some());

    // 4. Ignore 策略阻断
    mgr.set_receive_policy(UpdateNoticePolicy::Ignore).unwrap();
    let (ack_ign, rec_ign) = mgr.receive_notice(
        "real-anchor-ep",
        Some("TrustedAnchor"),
        make_notice("real-anchor-ep", "0.1.43", "stable", true),
        false,
    );
    assert_eq!(ack_ign.status, VersionUpdateAckStatus::PolicyIgnored);
    assert!(rec_ign.is_none());
    mgr.set_receive_policy(UpdateNoticePolicy::Notify).unwrap();

    // 5. 本地已升级到 >= pending_notice 版本时自动清理过期提醒
    mgr.set_runtime_identity(Some("0.1.42".into()), "linux", "daemon", false);
    assert!(mgr.status().pending_notice.is_none());
}

#[cfg(feature = "host")]
mod host_and_p2p_tests {
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use iroh::endpoint::presets;
    use iroh::{Endpoint, EndpointAddr, RelayMode, TransportAddr};
    use p2pcli_core::ALPN_PRESENCE;
    use p2pcli_core::agent_quota::RemoteQuotaControlAction;
    use p2pcli_core::external_sync::p2p::SyncProbeMsg;
    use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
    use p2pcli_core::modules::ModuleId;
    use p2pcli_core::node::{Node, NodeConfig};
    use p2pcli_core::presence::{
        ModuleProbeAnswer, PresenceResp, RemoteQuotaControlAnswer, ask_module_probe,
        ask_version_info, connect as connect_presence, send_remote_quota_control,
        send_version_update_notice,
    };
    use p2pcli_core::version_sync::{
        FleetNotifyScope, NotifyDeliveryOutcome, UpdateNoticePolicy, VERSION_SYNC_FILE_NAME,
        VersionCompareStatus, VersionUpdateAckStatus, VersionUpdateNotice,
        apply_cli_self_update_with_base, check_remote_release_with_url, current_cli_target_triple,
    };
    use sha2::{Digest, Sha256};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::TempDirGuard;

    struct EventSpyDelegate {
        events: Mutex<Vec<HostEvent>>,
    }

    impl EventSpyDelegate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                events: Mutex::new(Vec::new()),
            })
        }

        fn version_notices_count(&self) -> usize {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|ev| matches!(ev, HostEvent::VersionUpdateNotified { .. }))
                .count()
        }

        fn remote_update_requests_count(&self) -> usize {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|ev| matches!(ev, HostEvent::RemoteUpdateRequested { .. }))
                .count()
        }
    }

    impl HostDelegate for EventSpyDelegate {
        fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
            Box::pin(async move { Decision::Deny })
        }

        fn event(&self, ev: HostEvent) {
            self.events.lock().unwrap().push(ev);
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

    async fn start_offline_node_with_version(
        dir: &std::path::Path,
        name: &str,
        version: &str,
        delegate: Arc<EventSpyDelegate>,
    ) -> Arc<Node> {
        let node = Node::start(
            NodeConfig {
                data_dir: dir.to_path_buf(),
                device_name: Some(name.into()),
                offline: true,
                lan: false,
                lan_visible: false,
                bind_ip: Some(Ipv4Addr::LOCALHOST.into()),
                app_version: Some(version.into()),
                portable: false,
                runtime_mode: Some("daemon".into()),
                ..Default::default()
            },
            delegate,
        )
        .await
        .unwrap();
        node.external_sync.set_os_keyring_disabled(true);
        node
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn p2p_fleet_inspection_push_guards_and_reconnect_delivery() {
        let d_anchor = TempDirGuard::new("anchor");
        let d_outdated = TempDirGuard::new("outdated");
        let d_same = TempDirGuard::new("same");
        let d_ahead = TempDirGuard::new("ahead");
        let d_paired_only = TempDirGuard::new("paired-only");
        let d_canary = TempDirGuard::new("canary-mismatch");
        let d_untrusted = TempDirGuard::new("untrusted");
        let d_offline = TempDirGuard::new("offline-queued");

        let del_anchor = EventSpyDelegate::new();
        let del_outdated = EventSpyDelegate::new();
        let del_same = EventSpyDelegate::new();
        let del_ahead = EventSpyDelegate::new();
        let del_paired = EventSpyDelegate::new();
        let del_canary = EventSpyDelegate::new();
        let del_untrusted = EventSpyDelegate::new();
        let del_offline = EventSpyDelegate::new();

        let anchor = start_offline_node_with_version(d_anchor.path(), "AnchorMain", "0.1.42", del_anchor).await;
        let outdated = start_offline_node_with_version(d_outdated.path(), "PeerOutdated", "0.1.40", del_outdated.clone()).await;
        let same = start_offline_node_with_version(d_same.path(), "PeerSame", "0.1.42", del_same).await;
        let ahead = start_offline_node_with_version(d_ahead.path(), "PeerAhead", "0.1.43", del_ahead.clone()).await;
        let paired_only = start_offline_node_with_version(d_paired_only.path(), "PeerPairedOnly", "0.1.40", del_paired.clone()).await;
        let canary = start_offline_node_with_version(
            d_canary.path(),
            "PeerCanary",
            "0.1.41-canary.3.hanshou101",
            del_canary,
        )
        .await;
        let untrusted = start_offline_node_with_version(d_untrusted.path(), "PeerUntrusted", "0.1.40", del_untrusted).await;
        let offline_peer = start_offline_node_with_version(d_offline.path(), "PeerOffline", "0.1.40", del_offline.clone()).await;

        // 构造 Anchor <-> 受控子设备受信关系与地址映射
        for (peer, label) in [
            (&outdated, "PeerOutdated"),
            (&same, "PeerSame"),
            (&ahead, "PeerAhead"),
            (&canary, "PeerCanary"),
        ] {
            anchor.host.trust.add(&peer.id(), label, "linux").unwrap();
            peer.host.trust.add(&anchor.id(), "AnchorMain", "macos").unwrap();
            anchor.external_sync.register_peer_addr(local_addr(peer));
        }

        // paired-only：只在 peer 侧加入 paired（不在 trust），新版也允许接收通知与自动更新
        anchor.host.trust.add(&paired_only.id(), "PeerPairedOnly", "linux").unwrap();
        paired_only.host.paired.add(&anchor.id(), "AnchorMain", "macos").unwrap();
        anchor.external_sync.register_peer_addr(local_addr(&paired_only));

        // offline_peer：受信且双向配置，但先不向 Anchor 注册直连地址，模拟离线排队
        anchor.host.trust.add(&offline_peer.id(), "PeerOffline", "linux").unwrap();
        anchor
            .recent
            .upsert_endpoint(&offline_peer.id().to_string(), "PeerOffline", "linux")
            .unwrap();
        offline_peer.host.trust.add(&anchor.id(), "AnchorMain", "macos").unwrap();

        // (a)+(b)+(d)+(f前段) 巡检机群版本
        let views = anchor.fleet_versions(FleetNotifyScope::Trusted).await;
        let by_id: BTreeMap<String, _> = views.into_iter().map(|v| (v.endpoint_id.clone(), v)).collect();
        assert_eq!(by_id[&outdated.id().to_string()].status, VersionCompareStatus::Behind);
        assert_eq!(by_id[&same.id().to_string()].status, VersionCompareStatus::UpToDate);
        assert_eq!(by_id[&ahead.id().to_string()].status, VersionCompareStatus::Ahead);
        assert_eq!(by_id[&canary.id().to_string()].status, VersionCompareStatus::ChannelMismatch);
        assert_eq!(by_id[&offline_peer.id().to_string()].status, VersionCompareStatus::Offline);

        // 批量推送：应当通知 PeerOutdated 和 PairedOnly、跳过 Same/Ahead、拦截 Canary、为 Offline 排队
        let res = anchor
            .push_version_update_notice(
                None,
                FleetNotifyScope::Trusted,
                Some("请及时跟进新版".into()),
                false,
                false,
                true,
            )
            .await
            .unwrap();
        let outcomes: BTreeMap<String, _> = res
            .iter()
            .map(|r| (r.endpoint_id.clone(), r.outcome))
            .collect();
        assert_eq!(outcomes[&outdated.id().to_string()], NotifyDeliveryOutcome::Notified);
        assert_eq!(outcomes[&same.id().to_string()], NotifyDeliveryOutcome::AlreadyUpToDate);
        assert_eq!(outcomes[&ahead.id().to_string()], NotifyDeliveryOutcome::Ahead);
        assert_eq!(outcomes[&canary.id().to_string()], NotifyDeliveryOutcome::ChannelMismatch);
        assert_eq!(
            outcomes[&paired_only.id().to_string()],
            NotifyDeliveryOutcome::Notified
        );
        assert_eq!(
            outcomes[&offline_peer.id().to_string()],
            NotifyDeliveryOutcome::OfflineQueued
        );

        // 额外验证 trigger_apply=true 时（remote_update_fleet）：AutoApply 默认触发 UpdateStarted + RemoteUpdateRequested；Notify 返回 ManualRequired
        assert_eq!(paired_only.host.version_sync.status().receive_policy, UpdateNoticePolicy::AutoApply);
        let auto_res = anchor
            .remote_update_fleet(
                Some(paired_only.id().to_string()),
                FleetNotifyScope::AllKnown,
                None,
                true,
                false,
                false,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(auto_res[0].outcome, NotifyDeliveryOutcome::UpdateStarted);
        assert_eq!(del_paired.remote_update_requests_count(), 1);

        paired_only
            .host
            .version_sync
            .set_receive_policy(UpdateNoticePolicy::Notify)
            .unwrap();
        let manual_res = anchor
            .remote_update_fleet(
                Some(paired_only.id().to_string()),
                FleetNotifyScope::AllKnown,
                None,
                true,
                false,
                false,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(manual_res[0].outcome, NotifyDeliveryOutcome::ManualRequired);

        // 验证 PeerOutdated 状态、持久化文件与 HostEvent
        let out_st = outdated.host.version_sync.status();
        let pending = out_st.pending_notice.expect("outdated peer must hold pending_notice");
        assert_eq!(pending.notice.target_version, "0.1.42");
        assert_eq!(pending.notice.sender_endpoint_id, anchor.id().to_string());
        assert_eq!(pending.notice.message.as_deref(), Some("请及时跟进新版"));
        assert!(!pending.channel_mismatch);
        assert!(d_outdated.path().join(VERSION_SYNC_FILE_NAME).exists());
        assert_eq!(del_outdated.version_notices_count(), 1);

        // 验证 force=true 也绝不向更高版本 (PeerAhead 0.1.43) 降级推送
        let force_ahead = anchor
            .push_version_update_notice(
                Some(ahead.id().to_string()),
                FleetNotifyScope::Trusted,
                None,
                true,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(force_ahead[0].outcome, NotifyDeliveryOutcome::Ahead);
        assert_eq!(del_ahead.version_notices_count(), 0);

        // (c) 验证完全未配对/未受信对端直接发协议包会被拒绝（NotPaired -> RejectedNotTrusted）
        let raw_conn = connect_presence(&untrusted.endpoint, local_addr(&outdated))
            .await
            .unwrap();
        assert!(ask_version_info(&raw_conn).await.unwrap().is_none());
        let direct_ack = send_version_update_notice(
            &raw_conn,
            VersionUpdateNotice {
                notice_id: "forged".into(),
                sender_endpoint_id: anchor.id().to_string(),
                sender_name: "EvilSpoofer".into(),
                sender_role: "anchor".into(),
                target_version: "0.1.49".into(),
                target_channel: "stable".into(),
                message: None,
                sent_at: 1_700_000_001,
                force: true,
                allow_channel_mismatch: true,
                trigger_apply: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(direct_ack.status, VersionUpdateAckStatus::RejectedNotTrusted);

        // (d) 显式 allow_channel_mismatch=true 时允许跨通道提醒，并在接收端标记 channel_mismatch
        let cross_res = anchor
            .push_version_update_notice(
                Some(canary.id().to_string()),
                FleetNotifyScope::Trusted,
                Some("可评估切回稳定版".into()),
                false,
                true,
                false,
            )
            .await
            .unwrap();
        assert_eq!(cross_res[0].outcome, NotifyDeliveryOutcome::Notified);
        let canary_pending = canary.host.version_sync.status().pending_notice.unwrap();
        assert!(canary_pending.channel_mismatch);

        // (e) PeerOutdated 切换到 Ignore 策略（即使不重连也可通过 force=true 验证 PolicyIgnored 优先）
        outdated
            .host
            .version_sync
            .set_receive_policy(UpdateNoticePolicy::Ignore)
            .unwrap();
        let ign_res = anchor
            .push_version_update_notice(
                Some(outdated.id().to_string()),
                FleetNotifyScope::Trusted,
                None,
                true,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(ign_res[0].outcome, NotifyDeliveryOutcome::PolicyIgnored);

        // (f) 离线排队与重连自动补发：为 Anchor 缓存 PeerOffline 的在线探测连接并触发 Prober::refresh_now
        assert!(
            anchor
                .host
                .version_sync
                .status()
                .queued_fleet_notice
                .as_ref()
                .is_some_and(|q| q.pending_endpoints.contains(&offline_peer.id().to_string()))
        );
        let offline_conn = connect_presence(&anchor.endpoint, local_addr(&offline_peer))
            .await
            .unwrap();
        anchor.prober.cache_connection(offline_peer.id(), offline_conn);
        anchor.prober.refresh_now();

        let mut delivered = false;
        for _ in 0..80 {
            if offline_peer.host.version_sync.status().pending_notice.is_some()
                && anchor.host.version_sync.status().queued_fleet_notice.is_none()
            {
                delivered = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(delivered, "queued version notice must auto-deliver upon peer online probe");
        assert_eq!(del_offline.version_notices_count(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn p2p_external_sync_revoked_peer_is_blocked_on_both_sides() {
        let d_anchor = TempDirGuard::new("rev-anchor");
        let d_peer = TempDirGuard::new("rev-peer");
        let anchor = start_offline_node_with_version(
            d_anchor.path(),
            "RevAnchor",
            "0.1.42",
            EventSpyDelegate::new(),
        )
        .await;
        let peer = start_offline_node_with_version(
            d_peer.path(),
            "RevPeer",
            "0.1.40",
            EventSpyDelegate::new(),
        )
        .await;

        anchor.host.trust.add(&peer.id(), "RevPeer", "linux").unwrap();
        peer.host.trust.add(&anchor.id(), "RevAnchor", "macos").unwrap();
        anchor.external_sync.register_peer_addr(local_addr(&peer));
        peer.external_sync.register_peer_addr(local_addr(&anchor));

        anchor
            .modules()
            .set_module_enabled_with_ack(
                p2pcli_core::modules::ModuleId::ExternalSync,
                true,
                Some(true),
            )
            .unwrap();
        peer.modules()
            .set_module_enabled_with_ack(
                p2pcli_core::modules::ModuleId::ExternalSync,
                true,
                Some(true),
            )
            .unwrap();
        let dir_vault = TempDirGuard::new("rev-vault");
        let cfg_backend = || {
            p2pcli_core::external_sync::SyncRpcRequest::ConfigureBackend {
                config: p2pcli_core::external_sync::backends::BackendConfig::Folder(
                    p2pcli_core::external_sync::backends::FolderConfig {
                        path: dir_vault.path().display().to_string(),
                    },
                ),
                secrets: p2pcli_core::external_sync::keyring::BackendSecrets::None,
                allow_encrypted_cache: false,
            }
        };
        anchor.external_sync.handle_rpc(cfg_backend()).await.unwrap();
        anchor
            .external_sync
            .handle_rpc(p2pcli_core::external_sync::SyncRpcRequest::Init {
                passphrase: "test-pass-revocation".into(),
                enable_totp: false,
                fast_kdf: true,
                remember_unlock_key: false,
            })
            .await
            .unwrap();
        anchor
            .external_sync
            .handle_rpc(p2pcli_core::external_sync::SyncRpcRequest::RevokeDevice {
                target: peer.id().to_string(),
                reason: Some("test-revoked".into()),
            })
            .await
            .unwrap();

        let res = anchor
            .push_version_update_notice(
                Some(peer.id().to_string()),
                FleetNotifyScope::Trusted,
                None,
                true,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(res[0].outcome, NotifyDeliveryOutcome::RejectedNotTrusted);
        assert!(peer.host.version_sync.status().pending_notice.is_none());

        // 反向检查接收端本地撤销拦截：Peer 撤销 Anchor 后，即使 Anchor 仍在 Peer trust 名单，Receive 必须拒收
        peer.external_sync.handle_rpc(cfg_backend()).await.unwrap();
        peer.external_sync
            .handle_rpc(p2pcli_core::external_sync::SyncRpcRequest::Init {
                passphrase: "peer-pass-revocation".into(),
                enable_totp: false,
                fast_kdf: true,
                remember_unlock_key: false,
            })
            .await
            .unwrap();
        peer.external_sync
            .handle_rpc(p2pcli_core::external_sync::SyncRpcRequest::RevokeDevice {
                target: anchor.id().to_string(),
                reason: Some("anchor-revoked".into()),
            })
            .await
            .unwrap();
        let conn = connect_presence(&anchor.endpoint, local_addr(&peer)).await.unwrap();
        let ack = send_version_update_notice(
            &conn,
            VersionUpdateNotice {
                notice_id: "n-rev".into(),
                sender_endpoint_id: anchor.id().to_string(),
                sender_name: "RevAnchor".into(),
                sender_role: "anchor".into(),
                target_version: "0.1.42".into(),
                target_channel: "stable".into(),
                message: None,
                sent_at: 1_700_000_002,
                force: false,
                allow_channel_mismatch: false,
                trigger_apply: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(ack.status, VersionUpdateAckStatus::RejectedNotTrusted);

        // 即使本地 trust 表意外残留，只要 external_sync 标记已撤销，仍必须拒收
        peer.host.trust.add(&anchor.id(), "RevAnchor", "macos").unwrap();
        let ack_still = send_version_update_notice(
            &conn,
            VersionUpdateNotice {
                notice_id: "n-rev-2".into(),
                sender_endpoint_id: anchor.id().to_string(),
                sender_name: "RevAnchor".into(),
                sender_role: "anchor".into(),
                target_version: "0.1.42".into(),
                target_channel: "stable".into(),
                message: None,
                sent_at: 1_700_000_003,
                force: false,
                allow_channel_mismatch: false,
                trigger_apply: false,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(ack_still.status, VersionUpdateAckStatus::RejectedNotTrusted);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn p2p_legacy_presence_peer_reports_unsupported_legacy_without_crashing() {
        let d_anchor = TempDirGuard::new("legacy-anchor");
        let anchor = start_offline_node_with_version(
            d_anchor.path(),
            "AnchorMain",
            "0.1.42",
            EventSpyDelegate::new(),
        )
        .await;

        let sim_old = Endpoint::builder(presets::N0)
            .alpns(vec![ALPN_PRESENCE.to_vec()])
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .bind()
            .await
            .unwrap();
        let addrs: Vec<_> = sim_old
            .bound_sockets()
            .into_iter()
            .filter(|s| s.is_ipv4())
            .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())))
            .collect();
        let old_addr = EndpointAddr::from_parts(sim_old.id(), addrs);
        let old_id = sim_old.id();

        let sim_task = tokio::spawn(async move {
            while let Some(incoming) = sim_old.accept().await {
                if let Ok(accepting) = incoming.accept()
                    && let Ok(conn) = accepting.await
                {
                    tokio::spawn(async move {
                        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                            let Ok(val) =
                                p2pcli_core::proto::read_json::<_, serde_json::Value>(&mut recv)
                                    .await
                            else {
                                continue;
                            };
                            match val.get("t").and_then(|v| v.as_str()) {
                                Some("ping") => {
                                    let _ = p2pcli_core::proto::write_json(
                                        &mut send,
                                        &PresenceResp::Pong,
                                    )
                                    .await;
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
                                _ => {
                                    drop(send);
                                }
                            }
                        }
                    });
                }
            }
        });

        anchor.host.trust.add(&old_id, "OldHost", "linux").unwrap();
        anchor.external_sync.register_peer_addr(old_addr);

        let views = anchor.fleet_versions(FleetNotifyScope::Trusted).await;
        assert_eq!(views.len(), 1);
        assert_eq!(views[0].status, VersionCompareStatus::UnsupportedLegacy);
        assert!(
            views[0]
                .manual_update_hint
                .as_deref()
                .is_some_and(|h| h.contains("p2pcli update apply"))
        );

        let notify = anchor
            .push_version_update_notice(
                Some(old_id.to_string()),
                FleetNotifyScope::Trusted,
                None,
                false,
                false,
                false,
            )
            .await
            .unwrap();
        assert_eq!(notify[0].outcome, NotifyDeliveryOutcome::UnsupportedLegacy);
        assert!(notify[0].detail.is_some());

        sim_task.abort();
    }

    async fn spawn_static_http_server(
        routes: Arc<BTreeMap<String, (u16, Vec<u8>)>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let routes = routes.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, body) = routes
                        .get(path)
                        .cloned()
                        .unwrap_or_else(|| (404, b"not found".to_vec()));
                    let header = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(header.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                });
            }
        });
        (format!("http://{addr}"), handle)
    }

    fn build_cli_archive(is_zip: bool, bin_name: &str, payload: &[u8]) -> Vec<u8> {
        if is_zip {
            let mut cursor = std::io::Cursor::new(Vec::new());
            {
                let mut writer = zip::ZipWriter::new(&mut cursor);
                let opts = zip::write::SimpleFileOptions::default();
                writer.start_file(bin_name, opts).unwrap();
                writer.write_all(payload).unwrap();
                writer.finish().unwrap();
            }
            cursor.into_inner()
        } else {
            let enc = GzEncoder::new(Vec::new(), Compression::default());
            let mut tar = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, bin_name, payload).unwrap();
            let enc = tar.into_inner().unwrap();
            enc.finish().unwrap()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cli_self_update_verifies_sha256_and_guards_desktop_sidecar() {
        let triple = current_cli_target_triple().unwrap();
        let is_zip = triple.contains("windows");
        let ext = if is_zip { "zip" } else { "tar.gz" };
        let bin_name = if cfg!(windows) { "p2pcli.exe" } else { "p2pcli" };
        let new_ver = "0.1.99";
        let archive_name = format!("p2pcli-cli_{new_ver}_{triple}.{ext}");

        let new_bin_bytes = b"#!/bin/sh\necho fake-new-p2pcli-0.1.99\n";
        let archive_bytes = build_cli_archive(is_zip, bin_name, new_bin_bytes);
        let mut h = Sha256::new();
        h.update(&archive_bytes);
        let real_sha = hex::encode(h.finalize());
        let bad_sha = "0".repeat(64);

        let manifest_json = serde_json::json!({
            "version": new_ver,
            "notes": "mock release notes",
            "pub_date": "2026-12-15T00:00:00Z"
        })
        .to_string()
        .into_bytes();

        let good_routes = Arc::new(BTreeMap::from([
            ("/latest.json".to_string(), (200, manifest_json.clone())),
            (
                "/good/SHA256SUMS".to_string(),
                (200, format!("{real_sha}  {archive_name}\n").into_bytes()),
            ),
            (
                format!("/good/{archive_name}"),
                (200, archive_bytes.clone()),
            ),
            (
                "/tampered/SHA256SUMS".to_string(),
                (200, format!("{bad_sha}  {archive_name}\n").into_bytes()),
            ),
            (
                format!("/tampered/{archive_name}"),
                (200, archive_bytes),
            ),
        ]));
        let (base_http, srv_task) = spawn_static_http_server(good_routes).await;
        let manifest_url = format!("{base_http}/latest.json");

        // 1. 查询版本检查清单
        let info = check_remote_release_with_url(
            "0.1.41",
            Some("stable"),
            None,
            None,
            Some(&manifest_url),
        )
        .await
        .unwrap();
        assert!(info.update_available);
        assert_eq!(info.version, "0.1.99");
        assert_eq!(info.channel, "stable");

        let info_same = check_remote_release_with_url(
            "0.1.99",
            Some("stable"),
            None,
            None,
            Some(&manifest_url),
        )
        .await
        .unwrap();
        assert!(!info_same.update_available);

        // 2. 拒绝桌面版 .app / sibling sidecar 路径
        let tmp = TempDirGuard::new("cli-self-upd");
        let app_sidecar = tmp.path().join("P2PCLI.app/Contents/MacOS/p2pcli");
        std::fs::create_dir_all(app_sidecar.parent().unwrap()).unwrap();
        std::fs::write(&app_sidecar, b"orig-app-sidecar").unwrap();
        let err_app = apply_cli_self_update_with_base(
            "0.1.41",
            None,
            Some("stable"),
            None,
            None,
            Some(&app_sidecar),
            false,
            Some(&manifest_url),
            Some(&format!("{base_http}/good")),
        )
        .await
        .unwrap_err();
        assert!(format!("{err_app:#}").contains("桌面应用"));
        assert_eq!(std::fs::read(&app_sidecar).unwrap(), b"orig-app-sidecar");

        let portable_dir = tmp.path().join("portable-dir");
        std::fs::create_dir_all(&portable_dir).unwrap();
        std::fs::write(portable_dir.join("p2pcli-app"), b"gui").unwrap();
        let portable_cli = portable_dir.join(bin_name);
        std::fs::write(&portable_cli, b"orig-portable-cli").unwrap();
        assert!(
            apply_cli_self_update_with_base(
                "0.1.41",
                None,
                Some("stable"),
                None,
                None,
                Some(&portable_cli),
                false,
                Some(&manifest_url),
                Some(&format!("{base_http}/good")),
            )
            .await
            .is_err()
        );
        assert_eq!(std::fs::read(&portable_cli).unwrap(), b"orig-portable-cli");

        // 3. 篡改 SHA-256 必须中止更新且保留原文件完好
        let standalone_dir = tmp.path().join("standalone");
        std::fs::create_dir_all(&standalone_dir).unwrap();
        let standalone_cli = standalone_dir.join(bin_name);
        std::fs::write(&standalone_cli, b"original-standalone-binary").unwrap();
        let bad_err = apply_cli_self_update_with_base(
            "0.1.41",
            None,
            Some("stable"),
            None,
            None,
            Some(&standalone_cli),
            true,
            Some(&manifest_url),
            Some(&format!("{base_http}/tampered")),
        )
        .await
        .unwrap_err();
        assert!(format!("{bad_err:#}").contains("SHA-256 校验失败"));
        assert_eq!(
            std::fs::read(&standalone_cli).unwrap(),
            b"original-standalone-binary"
        );

        // 4. 正确 SHA-256 完成原子替换并返回 daemon 重启提示
        let ok_res = apply_cli_self_update_with_base(
            "0.1.41",
            None,
            Some("stable"),
            None,
            None,
            Some(&standalone_cli),
            true,
            Some(&manifest_url),
            Some(&format!("{base_http}/good")),
        )
        .await
        .unwrap();
        assert!(ok_res.updated);
        assert_eq!(ok_res.from_version, "0.1.41");
        assert_eq!(ok_res.to_version, "0.1.99");
        assert_eq!(ok_res.sha256.as_deref(), Some(real_sha.as_str()));
        assert!(ok_res.restart_daemon_hint);
        assert_eq!(std::fs::read(&standalone_cli).unwrap(), new_bin_bytes);

        srv_task.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connected_only_asymmetry_allows_read_probes_and_sas_but_keeps_control_gated() {
        let d_anchor = TempDirGuard::new("conn-asym-anchor");
        let d_peer = TempDirGuard::new("conn-asym-peer");

        let anchor = start_offline_node_with_version(
            d_anchor.path(),
            "AsymAnchor",
            "0.1.42-canary.99.e2e",
            EventSpyDelegate::new(),
        )
        .await;
        let peer = start_offline_node_with_version(
            d_peer.path(),
            "AsymPeer",
            "0.1.42-canary.98.e2e",
            EventSpyDelegate::new(),
        )
        .await;

        anchor
            .modules()
            .set_module_enabled(ModuleId::ExternalSync, true)
            .unwrap();
        anchor
            .external_sync
            .init_vault("asym-vault-pass".into(), true, false, true)
            .await
            .unwrap();
        peer.modules()
            .set_module_enabled(ModuleId::ExternalSync, true)
            .unwrap();

        // 模拟单向出站连接：Anchor 仅在 connected.json 登记 Peer；Peer 仅在 paired.json 登记 Anchor（双方均无 trust）
        anchor
            .host
            .connected
            .add(&peer.id(), "AsymPeer", "macos")
            .unwrap();
        peer.host
            .paired
            .add(&anchor.id(), "AsymAnchor", "macos")
            .unwrap();
        peer.external_sync.register_peer_addr(local_addr(&anchor));

        let conn = connect_presence(&peer.endpoint, local_addr(&anchor))
            .await
            .unwrap();

        // Read-only version info & ModuleProbe (Status + SAS) 对 connected-only 节点必须放行
        let info = ask_version_info(&conn).await.unwrap().expect("VersionInfo should be visible");
        assert_eq!(info.version, "0.1.42-canary.99.e2e");

        let probe = ask_module_probe(
            &conn,
            ModuleId::ExternalSync,
            Some(serde_json::to_value(SyncProbeMsg::Status).unwrap()),
        )
        .await
        .unwrap();
        assert!(matches!(probe, Some(ModuleProbeAnswer::Available { .. })));

        let sas_req = peer
            .external_sync
            .request_sas_enrollment(&anchor.id().to_string())
            .await
            .unwrap();
        assert_eq!(sas_req.sas_code.len(), 7);
        assert_eq!(sas_req.sas_code.chars().filter(|c| c.is_ascii_digit()).count(), 6);

        // 控制类 RPC 对未经入站 paired / trust 的 connected-only 节点仍保持严格拒绝
        let quota_ctrl = send_remote_quota_control(&conn, RemoteQuotaControlAction::EnableModule)
            .await
            .unwrap();
        assert_eq!(quota_ctrl, Some(RemoteQuotaControlAnswer::NotTrusted));

        let upd_ack = send_version_update_notice(
            &conn,
            VersionUpdateNotice {
                notice_id: "untrusted-ctrl".into(),
                sender_endpoint_id: peer.id().to_string(),
                sender_name: "AsymPeer".into(),
                sender_role: "peer".into(),
                target_version: "0.1.49-canary.1.e2e".into(),
                target_channel: "canary".into(),
                message: None,
                sent_at: 1_700_000_010,
                force: true,
                allow_channel_mismatch: true,
                trigger_apply: true,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(upd_ack.status, VersionUpdateAckStatus::RejectedNotTrusted);
    }
}
