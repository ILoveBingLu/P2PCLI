#![cfg(feature = "host")]

use std::future::Future;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iroh::{EndpointAddr, TransportAddr};
use p2pcli_core::agent_quota::guard::{
    BACKOFF_429_TIERS_SECS, MIN_TIER1_COOLDOWN_SECS, state_file_path,
};
use p2pcli_core::agent_quota::passive::{
    claude_statusline_guide, codex_latest_quota_for_agents, read_claude_quota_from_path,
    read_codex_quota_from_sessions, read_gemini_passive_quota,
};
use p2pcli_core::agent_quota::probe::{CliExecOutput, CliProbeRunner, ProbeParseOutcome, parse_agy_usage_output};
use p2pcli_core::agent_quota::{
    AgentQuotaService, BreakerState, QuotaAvailability, QuotaSourceTier, RefreshTrigger,
    RemotePeerQuotaProbeState, RemoteQuotaControlAction,
};
use p2pcli_core::external_sync::SyncRpcRequest;
use p2pcli_core::external_sync::backends::{BackendConfig, FolderConfig};
use p2pcli_core::external_sync::keyring::BackendSecrets;
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::identity::DeviceInfo;
use p2pcli_core::modules::ModuleId;
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::presence::{
    RemoteQuotaControlAnswer, connect as connect_presence, send_remote_quota_control,
};
use p2pcli_core::store::now_secs;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-agent-quota-{tag}-{}-{nanos}",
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

#[derive(Default)]
struct MockRunner {
    calls: AtomicUsize,
    codex_calls: AtomicUsize,
    next: Mutex<Option<CliExecOutput>>,
    next_codex: Mutex<Option<CliExecOutput>>,
}

impl MockRunner {
    fn new(initial: CliExecOutput) -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            codex_calls: AtomicUsize::new(0),
            next: Mutex::new(Some(initial)),
            next_codex: Mutex::new(None),
        })
    }

    fn set_output(&self, out: CliExecOutput) {
        *self.next.lock().unwrap() = Some(out);
    }

    fn set_codex_output(&self, out: CliExecOutput) {
        *self.next_codex.lock().unwrap() = Some(out);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }

    fn codex_calls(&self) -> usize {
        self.codex_calls.load(Ordering::Acquire)
    }
}

impl CliProbeRunner for MockRunner {
    fn run_agy_usage(
        &self,
        _timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = CliExecOutput> + Send + '_>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        let out = self
            .next
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(CliExecOutput::unsupported_platform);
        Box::pin(async move { out })
    }

    fn run_codex_rate_limits(
        &self,
        _timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = CliExecOutput> + Send + '_>> {
        self.codex_calls.fetch_add(1, Ordering::AcqRel);
        let out = self
            .next_codex
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(CliExecOutput::unsupported_platform);
        Box::pin(async move { out })
    }
}

fn sample_agy_success_json(reset_5h: &str, reset_weekly: &str) -> CliExecOutput {
    let body = serde_json::json!({
        "conversation_id": "",
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "description": "Within each group, models share a weekly limit and a 5-hour limit.",
                "groups": [
                    {
                        "name": "Gemini Models",
                        "buckets": [
                            {
                                "id": "gemini-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 0.8762611746788025_f64,
                                "reset_time": reset_weekly
                            },
                            {
                                "id": "gemini-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 0.9485859274864197_f64,
                                "reset_time": reset_5h
                            }
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {
                                "id": "3p-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 1.0
                            },
                            {
                                "id": "3p-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 1.0
                            }
                        ]
                    }
                ]
            }
        }
    });
    CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: false,
        exit_code: Some(0),
        stdout: body.to_string(),
        stderr: String::new(),
    }
}

fn test_device_info() -> DeviceInfo {
    DeviceInfo {
        name: "TestMac".into(),
        platform: "macos".into(),
        user: "tester".into(),
        version: None,
        os: None,
    }
}

#[test]
fn codex_ntfs_delayed_mtime_prefers_json_event_timestamp_for_selection_and_freshness() {
    let dir = TempDirGuard::new("ntfs-codex");
    let day_dir = dir.path().join("sessions/2026/12/14");
    std::fs::create_dir_all(&day_dir).unwrap();

    let now = 1_797_261_000_u64; // 2026-12-14T15:10:00Z
    let reset_5h = now + 3600;
    let reset_7d = now + 86400;

    // 文件 A：mtime 很新（5 秒前），但日志里的 JSON 事件时间其实已经是 1 小时前
    let file_a = day_dir.join("rollout-a.jsonl");
    std::fs::write(
        &file_a,
        format!(
            "{{\"timestamp\":\"2026-12-14T14:10:00Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"rate_limits\":{{\"primary\":{{\"used_percent\":11.0,\"window_minutes\":300,\"resets_at\":{reset_5h}}},\"secondary\":{{\"used_percent\":4.0,\"window_minutes\":10080,\"resets_at\":{reset_7d}}}}}}}}}\n"
        ),
    )
    .unwrap();

    // 文件 B：模拟 Windows NTFS LastWriteTime 更新延迟（mtime 停在 2 小时前），但 JSON 事件是 10 秒前
    let file_b = day_dir.join("rollout-b.jsonl");
    std::fs::write(
        &file_b,
        format!(
            "{{\"timestamp\":\"2026-12-14T15:09:50Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"rate_limits\":{{\"primary\":{{\"used_percent\":67.5,\"window_minutes\":300,\"resets_at\":{reset_5h}}},\"secondary\":{{\"used_percent\":22.0,\"window_minutes\":10080,\"resets_at\":{reset_7d}}}}}}}}}\n"
        ),
    )
    .unwrap();

    // 显式把 file_b 的文件修改时间拨回 2 小时前，把 file_a 拨到 5 秒前
    let old_mtime = UNIX_EPOCH + Duration::from_secs(now - 7200);
    let new_mtime = UNIX_EPOCH + Duration::from_secs(now - 5);
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file_b)
        .unwrap()
        .set_modified(old_mtime)
        .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&file_a)
        .unwrap()
        .set_modified(new_mtime)
        .unwrap();

    let read = read_codex_quota_from_sessions(&dir.path().join("sessions"), now);
    assert_eq!(read.availability, QuotaAvailability::Ok);
    assert_eq!(read.collected_at, Some(now - 10));
    assert!(!read.stale, "应按 JSON 内事件时间戳判断新鲜度，不被延迟的 mtime 误判过期");
    assert_eq!(read.windows[0].used_percent, 67.5);
    assert_eq!(read.windows[1].used_percent, 22.0);

    let legacy = codex_latest_quota_for_agents(&dir.path().join("sessions")).unwrap();
    assert_eq!(legacy.windows[0].used_percent, 67.5);
    assert_eq!(legacy.at, now - 10);
}

#[test]
fn claude_passive_reader_parses_windows_marks_stale_and_provides_guide() {
    let dir = TempDirGuard::new("claude-passive");
    let now = 1_797_261_000_u64;
    let file = dir.path().join(".statusline-ratelimits.json");

    std::fs::write(
        &file,
        format!(
            "{{\"rate_limits\":{{\"five_hour\":{{\"used_percentage\":34.2,\"resets_at\":{}}},\"seven_day\":{{\"used_percentage\":71.0,\"resets_at\":{}}}}},\"at\":\"2026-12-14T14:20:00Z\"}}",
            now + 1800,
            now + 86400
        ),
    )
    .unwrap();

    let stale_read = read_claude_quota_from_path(&file, now);
    assert_eq!(stale_read.availability, QuotaAvailability::Ok);
    assert!(stale_read.stale, "50 分钟前的快照应标记 stale=true");
    assert_eq!(stale_read.windows.len(), 2);
    assert_eq!(stale_read.windows[0].used_percent, 34.2);

    let guide = claude_statusline_guide();
    assert!(guide.output_path.contains(".statusline-ratelimits.json"));
    assert!(guide.settings_snippet.contains("statusLine"));
    assert!(!guide.unix_command.contains("oauth"));
}

#[test]
fn gemini_passive_returns_unsupported_without_reading_oauth_creds() {
    let home = TempDirGuard::new("gemini-home");
    let gemini_dir = home.path().join(".gemini");
    std::fs::create_dir_all(&gemini_dir).unwrap();
    // 故意写入模拟凭据文件，确保 Tier-0 绝不读取
    std::fs::write(
        gemini_dir.join("oauth_creds.json"),
        r#"{"access_token":"SHOULD_NEVER_BE_READ","refresh_token":"SECRET_REFRESH"}"#,
    )
    .unwrap();
    std::fs::write(
        gemini_dir.join("google_accounts.json"),
        r#"{"active":"user@example.com"}"#,
    )
    .unwrap();

    let res = read_gemini_passive_quota(home.path(), true, now_secs());
    assert_eq!(res.availability, QuotaAvailability::UnsupportedPassive);
    assert!(res.windows.is_empty());
}

#[test]
fn tier1_agy_usage_json_parser_handles_real_multi_group_schema() {
    let now = 1_765_700_000_u64;
    let out = sample_agy_success_json("2026-12-20T00:00:13Z", "2026-12-21T00:00:13Z");
    match parse_agy_usage_output(&out, now) {
        ProbeParseOutcome::Ok { windows, .. } => {
            assert_eq!(windows.len(), 4);
            assert_eq!(windows[0].group.as_deref(), Some("Gemini Models"));
            assert_eq!(windows[0].minutes, 300);
            assert_eq!(windows[0].used_percent, 5.1);
            assert_eq!(windows[1].minutes, 10080);
            assert_eq!(windows[1].used_percent, 12.4);
            assert_eq!(windows[2].group.as_deref(), Some("Claude and GPT models"));
            assert_eq!(windows[2].used_percent, 0.0);
        }
        other => panic!("unexpected parse result: {other:?}"),
    }

    // 即便 description 文本里出现 403/429 字样，只要退出码 0 且 status=SUCCESS 就绝不误报熔断
    let mut tricky = sample_agy_success_json("2026-12-20T00:00:13Z", "2026-12-21T00:00:13Z");
    tricky.stdout = tricky
        .stdout
        .replace("share a weekly limit", "mention 403 and 429 safely");
    assert!(matches!(
        parse_agy_usage_output(&tricky, now),
        ProbeParseOutcome::Ok { .. }
    ));
}

#[tokio::test]
async fn tier1_default_disabled_and_15min_cooldown_enforced_across_instances() {
    let data = TempDirGuard::new("cooldown");
    let home = TempDirGuard::new("cooldown-home");
    let runner = MockRunner::new(sample_agy_success_json(
        "2030-01-01T00:00:00Z",
        "2030-01-07T00:00:00Z",
    ));
    let svc1 = AgentQuotaService::with_test_deps(
        data.path(),
        "ep-local",
        test_device_info(),
        runner.clone(),
        Some(home.path().to_path_buf()),
    );

    let t0 = 1_765_700_000_u64;
    // 默认关闭：refresh=true 也绝不调用外部 CLI，且不落盘
    let (snaps, cfg, outcome) = svc1
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t0, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 0);
    assert!(!cfg.tier1_providers["antigravity"].enabled);
    assert!(!cfg.auto_refresh_enabled);
    assert_eq!(snaps[0].availability, QuotaAvailability::NotAuthorized);
    assert!(!outcome.attempted);
    assert!(!state_file_path(data.path()).exists());

    // 显式授权后首次手动刷新 -> 允许调用 1 次
    svc1.set_provider_enabled("antigravity", true).unwrap();
    let (snaps1, _, outcome1) = svc1
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t0, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1);
    assert!(outcome1.attempted);
    assert_eq!(snaps1[0].availability, QuotaAvailability::Ok);
    assert_eq!(snaps1[0].cooldown_until, Some(t0 + MIN_TIER1_COOLDOWN_SECS));

    // 5 分钟后再次手动刷新 -> 受 15 分钟冷却拦截
    let (_, _, outcome_5m) = svc1
        .local_snapshots_at(
            true,
            RefreshTrigger::Manual,
            Some("antigravity"),
            t0 + 300,
            0,
        )
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1);
    assert!(!outcome_5m.attempted);
    assert!(
        outcome_5m
            .skipped_reasons
            .iter()
            .any(|r| r.contains("cooldown"))
    );

    // 新建另一个服务实例（模拟 CLI / 新进程重开），10 分钟时依然受持久化冷却锁定
    let svc2 = AgentQuotaService::with_test_deps(
        data.path(),
        "ep-local",
        test_device_info(),
        runner.clone(),
        Some(home.path().to_path_buf()),
    );
    let _ = svc2
        .local_snapshots_at(
            true,
            RefreshTrigger::Manual,
            Some("antigravity"),
            t0 + 600,
            0,
        )
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1);

    // 满 15 分钟后放行第二次手动刷新
    let _ = svc2
        .local_snapshots_at(
            true,
            RefreshTrigger::Manual,
            Some("antigravity"),
            t0 + MIN_TIER1_COOLDOWN_SECS,
            30,
        )
        .await
        .unwrap();
    assert_eq!(runner.calls(), 2);

    // 开启低频自动刷新，间隔低于 15 分钟应直接拒绝；开启后在抖动窗未到前也不应触发
    assert!(svc2.set_auto_refresh(true, Some(600)).is_err());
    svc2.set_auto_refresh(true, Some(900)).unwrap();
    let _ = svc2
        .local_snapshots_at(
            true,
            RefreshTrigger::AutoForeground,
            Some("antigravity"),
            t0 + MIN_TIER1_COOLDOWN_SECS + 910, // +900 + 30 jitter 还没到
            0,
        )
        .await
        .unwrap();
    assert_eq!(runner.calls(), 2);
}

#[tokio::test]
async fn tier1_429_exponential_backoff_1h_6h_24h_and_zero_auto_retry() {
    let data = TempDirGuard::new("backoff-429");
    let home = TempDirGuard::new("backoff-home");
    let runner = MockRunner::new(CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: false,
        exit_code: Some(1),
        stdout: String::new(),
        stderr: "HTTP 429 Too Many Requests (RESOURCE_EXHAUSTED)".into(),
    });
    let svc = AgentQuotaService::with_test_deps(
        data.path(),
        "ep-local",
        test_device_info(),
        runner.clone(),
        Some(home.path().to_path_buf()),
    );
    svc.set_provider_enabled("antigravity", true).unwrap();

    let t0 = 1_765_700_000_u64;
    // 第 1 次命中 429：零自动重试（calls=1），进入 1h 退避
    let (s1, _, _) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t0, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1);
    assert_eq!(
        s1[0].breaker_state,
        BreakerState::Backoff429 {
            tripped_at: t0,
            retry_after: t0 + BACKOFF_429_TIERS_SECS[0],
            consecutive_hits: 1,
            tier_secs: 3600,
            reason_code: "rate_limited_429".into(),
        }
    );

    // 30 分钟内强制刷新被退避拦截
    let _ = svc
        .local_snapshots_at(
            true,
            RefreshTrigger::Manual,
            Some("antigravity"),
            t0 + 1800,
            0,
        )
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1);

    // 1 小时后第 2 次命中 429：升级 6h 退避
    let t1 = t0 + 3600;
    let (s2, _, _) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t1, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 2);
    assert_eq!(
        s2[0].breaker_state,
        BreakerState::Backoff429 {
            tripped_at: t1,
            retry_after: t1 + BACKOFF_429_TIERS_SECS[1],
            consecutive_hits: 2,
            tier_secs: 21600,
            reason_code: "rate_limited_429".into(),
        }
    );

    // 6 小时后第 3 次命中 429：升级 24h 退避
    let t2 = t1 + 21600;
    let (s3, _, _) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t2, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 3);
    assert_eq!(
        s3[0].breaker_state,
        BreakerState::Backoff429 {
            tripped_at: t2,
            retry_after: t2 + BACKOFF_429_TIERS_SECS[2],
            consecutive_hits: 3,
            tier_secs: 86400,
            reason_code: "rate_limited_429".into(),
        }
    );
}

#[tokio::test]
async fn tier1_403_tos_violation_permanent_trip_zero_retry_and_manual_reset() {
    let data = TempDirGuard::new("trip-403");
    let home = TempDirGuard::new("trip-403-home");
    let runner = MockRunner::new(CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: false,
        exit_code: Some(1),
        stdout: r#"{"status":"ERROR","error":{"code":403,"message":"Terms of Service violation"}}"#
            .into(),
        stderr: String::new(),
    });
    let svc = AgentQuotaService::with_test_deps(
        data.path(),
        "ep-local",
        test_device_info(),
        runner.clone(),
        Some(home.path().to_path_buf()),
    );
    svc.set_provider_enabled("antigravity", true).unwrap();

    let t0 = 1_765_700_000_u64;
    let (snaps, _, _) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t0, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1);
    assert_eq!(snaps[0].availability, QuotaAvailability::BreakerTripped);
    assert_eq!(
        snaps[0].breaker_state,
        BreakerState::Tripped403 {
            tripped_at: t0,
            reason_code: "tos_or_forbidden_403".into(),
        }
    );

    // 即使 48 小时后仍处于永久熔断状态，零重试
    let _ = svc
        .local_snapshots_at(
            true,
            RefreshTrigger::Manual,
            Some("antigravity"),
            t0 + 48 * 3600,
            0,
        )
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1);

    // 手动解除熔断后允许重新探针并恢复 Normal
    runner.set_output(sample_agy_success_json(
        "2030-01-01T00:00:00Z",
        "2030-01-07T00:00:00Z",
    ));
    let t_reset = t0 + 48 * 3600;
    svc.reset_breaker_at("antigravity", t_reset).unwrap();
    let (recovered, _, _) = svc
        .local_snapshots_at(
            true,
            RefreshTrigger::Manual,
            Some("antigravity"),
            t_reset,
            0,
        )
        .await
        .unwrap();
    assert_eq!(runner.calls(), 2);
    assert_eq!(recovered[0].availability, QuotaAvailability::Ok);
    assert_eq!(recovered[0].breaker_state, BreakerState::Normal);
}

struct TestDelegate;
impl HostDelegate for TestDelegate {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Deny })
    }
    fn event(&self, _ev: HostEvent) {}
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
async fn cross_machine_presence_probe_aggregates_sanitized_snapshots_and_gates_disabled_peer() {
    let host_dir = TempDirGuard::new("p2p-host");
    let ctrl_dir = TempDirGuard::new("p2p-ctrl");
    let host_home = TempDirGuard::new("p2p-host-home");
    let ctrl_home = TempDirGuard::new("p2p-ctrl-home");

    let now = now_secs();
    std::fs::create_dir_all(host_home.path().join(".claude")).unwrap();
    std::fs::write(
        host_home.path().join(".claude/.statusline-ratelimits.json"),
        format!(
            "{{\"rate_limits\":{{\"five_hour\":{{\"used_percentage\":28.0,\"resets_at\":{}}}}},\"at\":{now}}}",
            now + 3600
        ),
    )
    .unwrap();
    std::fs::create_dir_all(host_home.path().join(".codex/sessions/2026/12/14")).unwrap();
    std::fs::write(
        host_home
            .path()
            .join(".codex/sessions/2026/12/14/rollout-1.jsonl"),
        format!(
            "{{\"timestamp\":{now},\"type\":\"event_msg\",\"payload\":{{\"rate_limits\":{{\"primary\":{{\"used_percent\":55.5,\"window_minutes\":300,\"resets_at\":{}}}}}}}}}\n",
            now + 3600
        ),
    )
    .unwrap();
    std::fs::create_dir_all(host_home.path().join(".gemini")).unwrap();
    std::fs::write(
        host_home.path().join(".gemini/oauth_creds.json"),
        r#"{"access_token":"SUPER_SECRET_OAUTH_TOKEN","refresh_token":"DO_NOT_LEAK"}"#,
    )
    .unwrap();

    let host = Node::start(
        NodeConfig {
            data_dir: host_dir.path().to_path_buf(),
            device_name: Some("RemoteHostBox".into()),
            offline: true,
            lan: false,
            lan_visible: false,
            bind_ip: Some(Ipv4Addr::LOCALHOST.into()),
            ..Default::default()
        },
        Arc::new(TestDelegate),
    )
    .await
    .unwrap();
    host.host
        .agent_quota
        .set_home_override(Some(host_home.path().to_path_buf()));

    let ctrl = Node::start(
        NodeConfig {
            data_dir: ctrl_dir.path().to_path_buf(),
            device_name: Some("ControllerMac".into()),
            offline: true,
            lan: false,
            lan_visible: false,
            bind_ip: Some(Ipv4Addr::LOCALHOST.into()),
            ..Default::default()
        },
        Arc::new(TestDelegate),
    )
    .await
    .unwrap();
    ctrl.host
        .agent_quota
        .set_home_override(Some(ctrl_home.path().to_path_buf()));

    // 双向配对并缓存本地 QUIC ALPN_PRESENCE 连接（不打开任何终端会话）
    host.host
        .trust
        .add(&ctrl.id(), "ControllerMac", "macos")
        .unwrap();
    ctrl.host
        .trust
        .add(&host.id(), "RemoteHostBox", "windows")
        .unwrap();
    ctrl.recent
        .upsert_endpoint(&host.id().to_string(), "RemoteHostBox", "windows")
        .unwrap();
    let pconn = connect_presence(&ctrl.endpoint, local_addr(&host))
        .await
        .unwrap();
    ctrl.prober.cache_connection(host.id(), pconn.clone());

    // 主控关闭模块时：绝对零扫描、零远端探针
    let ov_ctrl_off = ctrl
        .quota_overview(true, false, RefreshTrigger::CachedOnly, None)
        .await
        .unwrap();
    assert!(!ov_ctrl_off.module_enabled);
    assert!(ov_ctrl_off.snapshots.is_empty());

    // 开启主控端模块，但被控端仍关闭模块：返回 ModuleDisabled 且带 can_remote_manage=true
    ctrl.modules()
        .set_module_enabled_with_ack(ModuleId::AgentQuota, true, Some(true))
        .unwrap();
    let ov_host_off = ctrl
        .quota_overview(true, false, RefreshTrigger::CachedOnly, None)
        .await
        .unwrap();
    assert!(ov_host_off.module_enabled);
    assert_eq!(ov_host_off.peers.len(), 1);
    assert_eq!(
        ov_host_off.peers[0].state,
        RemotePeerQuotaProbeState::ModuleDisabled
    );
    assert!(ov_host_off.peers[0].trusted);
    assert!(ov_host_off.peers[0].can_remote_manage);
    assert!(ov_host_off.snapshots.iter().all(|s| s.is_local));

    // 开启被控端模块：无需打开终端会话即可聚合脱敏配额快照
    host.modules()
        .set_module_enabled_with_ack(ModuleId::AgentQuota, true, Some(true))
        .unwrap();
    let ov_both_on = ctrl
        .quota_overview(true, false, RefreshTrigger::CachedOnly, None)
        .await
        .unwrap();
    assert_eq!(ov_both_on.peers[0].state, RemotePeerQuotaProbeState::Ok);

    let remote_claude = ov_both_on
        .snapshots
        .iter()
        .find(|s| !s.is_local && s.agent_kind == "claude")
        .expect("missing remote claude snapshot");
    assert_eq!(remote_claude.device_name, "RemoteHostBox");
    assert_eq!(remote_claude.source_tier, QuotaSourceTier::PassiveFile);
    assert_eq!(remote_claude.windows[0].used_percent, 28.0);

    let remote_codex = ov_both_on
        .snapshots
        .iter()
        .find(|s| !s.is_local && s.agent_kind == "codex")
        .expect("missing remote codex snapshot");
    assert_eq!(remote_codex.windows[0].used_percent, 55.5);

    // 线协议与 DTO 脱敏审计：严禁出现任何 token / cookie / 凭据字样
    let (_, raw_resp) = ctrl.query_peer_quota_on_conn(&pconn, true).await.unwrap();
    let wire_json = serde_json::to_string(&raw_resp.unwrap()).unwrap();
    for forbidden in [
        "SUPER_SECRET_OAUTH_TOKEN",
        "DO_NOT_LEAK",
        "access_token",
        "refresh_token",
        "oauth_creds",
        "Cookie",
        "LocalStorage",
    ] {
        assert!(
            !wire_json.contains(forbidden),
            "wire DTO unexpectedly leaked `{forbidden}`: {wire_json}"
        );
    }

    drop(pconn);
    ctrl.shutdown().await;
    host.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_quota_control_trusted_enable_authorize_refresh_cooldown_and_reject_untrusted() {
    let host_dir = TempDirGuard::new("rc-host");
    let ctrl_dir = TempDirGuard::new("rc-ctrl");
    let unpaired_dir = TempDirGuard::new("rc-unpaired");
    let paired_only_dir = TempDirGuard::new("rc-paired");
    let host_home = TempDirGuard::new("rc-host-home");
    let ctrl_home = TempDirGuard::new("rc-ctrl-home");
    let vault_dir = TempDirGuard::new("rc-vault");

    let now = now_secs();
    std::fs::create_dir_all(host_home.path().join(".claude")).unwrap();
    std::fs::write(
        host_home.path().join(".claude/.statusline-ratelimits.json"),
        format!(
            "{{\"rate_limits\":{{\"five_hour\":{{\"used_percentage\":33.0,\"resets_at\":{}}}}},\"at\":{now}}}",
            now + 3600
        ),
    )
    .unwrap();

    let runner = MockRunner::new(sample_agy_success_json(
        "2026-12-15T18:00:00Z",
        "2026-12-21T00:00:00Z",
    ));

    let start_node = |dir: &Path, name: &str| {
        let dir = dir.to_path_buf();
        let name = name.to_string();
        async move {
            Node::start(
                NodeConfig {
                    data_dir: dir,
                    device_name: Some(name),
                    offline: true,
                    lan: false,
                    lan_visible: false,
                    bind_ip: Some(Ipv4Addr::LOCALHOST.into()),
                    ..Default::default()
                },
                Arc::new(TestDelegate),
            )
            .await
            .unwrap()
        }
    };

    let host = start_node(host_dir.path(), "RemoteMac").await;
    let ctrl = start_node(ctrl_dir.path(), "CtrlWin").await;
    let unpaired = start_node(unpaired_dir.path(), "StrangerBox").await;
    let paired_only = start_node(paired_only_dir.path(), "PairedOnlyBox").await;

    host.host
        .agent_quota
        .set_home_override(Some(host_home.path().to_path_buf()));
    host.host.agent_quota.set_runner_for_test(runner.clone());
    ctrl.host
        .agent_quota
        .set_home_override(Some(ctrl_home.path().to_path_buf()));

    host.host
        .paired
        .add(&paired_only.id(), "PairedOnlyBox", "linux")
        .unwrap();
    host.host
        .trust
        .add(&ctrl.id(), "CtrlWin", "windows")
        .unwrap();
    ctrl.host
        .trust
        .add(&host.id(), "RemoteMac", "macos")
        .unwrap();
    ctrl.recent
        .upsert_endpoint(&host.id().to_string(), "RemoteMac", "macos")
        .unwrap();

    let pconn_unpaired = connect_presence(&unpaired.endpoint, local_addr(&host))
        .await
        .unwrap();
    let pconn_paired_only = connect_presence(&paired_only.endpoint, local_addr(&host))
        .await
        .unwrap();
    let pconn_ctrl = connect_presence(&ctrl.endpoint, local_addr(&host))
        .await
        .unwrap();
    ctrl.prober.cache_connection(host.id(), pconn_ctrl.clone());

    ctrl.modules()
        .set_module_enabled_with_ack(ModuleId::AgentQuota, true, Some(true))
        .unwrap();

    // 1. 完全未配对的陌生设备调用 RemoteQuotaControl 必须被拒绝，已配对设备（paired_only）允许远程管理
    let r_unpaired = send_remote_quota_control(&pconn_unpaired, RemoteQuotaControlAction::EnableModule)
        .await
        .unwrap();
    assert_eq!(r_unpaired, Some(RemoteQuotaControlAnswer::NotTrusted));
    assert!(!host.modules().is_enabled(ModuleId::AgentQuota));

    // paired_only 可以跨机管理并启用，即使 host.trust 尚未包含 paired_only
    let paired_enabled = send_remote_quota_control(&pconn_paired_only, RemoteQuotaControlAction::EnableModule)
        .await
        .unwrap();
    assert!(matches!(paired_enabled, Some(RemoteQuotaControlAnswer::Done(ref r)) if r.ok && r.module_enabled));
    assert!(host.modules().is_enabled(ModuleId::AgentQuota));
    // 复原 module 状态以继续验证 ctrl 通过 ctrl.quota_overview 识别 ModuleDisabled
    host.modules().set_module_enabled(ModuleId::AgentQuota, false).unwrap();

    // 验证即使 ctrl 本地未将 host 加进 trust，也可以远程管理已配对主控对象
    ctrl.host.trust.remove(&host.id().to_string()).unwrap();
    let ov_untrusted_local = ctrl
        .quota_overview(true, false, RefreshTrigger::CachedOnly, None)
        .await
        .unwrap();
    assert_eq!(ov_untrusted_local.peers.len(), 1);
    assert_eq!(ov_untrusted_local.peers[0].state, RemotePeerQuotaProbeState::ModuleDisabled);
    assert!(ov_untrusted_local.peers[0].can_remote_manage);
    // 恢复互信，保留后续测试基准
    ctrl.host.trust.add(&host.id(), "RemoteMac", "macos").unwrap();

    // 2. 互信主控读取总览：识别为 ModuleDisabled + can_remote_manage=true + 带版本信息
    let ov_disabled = ctrl
        .quota_overview(true, false, RefreshTrigger::CachedOnly, None)
        .await
        .unwrap();
    assert_eq!(ov_disabled.peers.len(), 1);
    assert_eq!(ov_disabled.peers[0].state, RemotePeerQuotaProbeState::ModuleDisabled);
    assert!(ov_disabled.peers[0].can_remote_manage);
    assert!(ov_disabled.peers[0].remote_version.is_some());

    // 3. 互信主控一键远程开启远端模块
    let enabled_res = ctrl
        .remote_quota_control(&host.id().to_string(), RemoteQuotaControlAction::EnableModule)
        .await
        .unwrap();
    assert!(enabled_res.ok);
    assert!(enabled_res.module_enabled);
    assert!(host.modules().is_enabled(ModuleId::AgentQuota));
    assert!(
        enabled_res
            .snapshots
            .iter()
            .any(|s| s.agent_kind == "claude" && !s.is_local && s.windows[0].used_percent == 33.0)
    );

    // 4. 远程授权 Antigravity Tier-1 探针并触发 1 次受控探测
    let auth_res = ctrl
        .remote_quota_control(
            &host.id().to_string(),
            RemoteQuotaControlAction::SetTier1Provider {
                provider: "antigravity".into(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    assert!(auth_res.ok);
    assert_eq!(runner.calls(), 1);
    let agy_snap = auth_res
        .snapshots
        .iter()
        .find(|s| s.agent_kind == "antigravity")
        .expect("missing remote antigravity snapshot");
    assert_eq!(agy_snap.availability, QuotaAvailability::Ok);
    assert_eq!(agy_snap.windows.len(), 4);

    // 5. 立即再次手动刷新全览：被控端受 15 分钟冷却拦截，runner 调用次数保持 1
    let ov_cooldown = ctrl
        .quota_overview(true, true, RefreshTrigger::Manual, None)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1, "15 分钟冷却期内绝不能重复调用远端 CLI");
    assert!(
        ov_cooldown
            .refresh_outcome
            .skipped_reasons
            .iter()
            .any(|r| r.contains("RemoteMac") && r.contains("cooldown")),
        "skipped_reasons should record remote cooldown: {:?}",
        ov_cooldown.refresh_outcome.skipped_reasons
    );

    // 6. 被控端触发 403 熔断后，允许受信主控远程手动解除熔断
    runner.set_output(CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: false,
        exit_code: Some(1),
        stdout: String::new(),
        stderr: "HTTP 403 Forbidden: ToS violation".into(),
    });
    let (s_403, _, _) = host
        .host
        .agent_quota
        .local_snapshots_at(
            true,
            RefreshTrigger::Manual,
            Some("antigravity"),
            now_secs() + 3600,
            0,
        )
        .await
        .unwrap();
    assert_eq!(runner.calls(), 2);
    assert!(matches!(
        s_403[0].breaker_state,
        BreakerState::Tripped403 { .. }
    ));

    let reset_res = ctrl
        .remote_quota_control(
            &host.id().to_string(),
            RemoteQuotaControlAction::ResetBreaker {
                provider: "antigravity".into(),
            },
        )
        .await
        .unwrap();
    assert!(reset_res.ok);
    let reset_agy = reset_res
        .snapshots
        .iter()
        .find(|s| s.agent_kind == "antigravity")
        .expect("missing antigravity snapshot after remote reset");
    assert_eq!(reset_agy.breaker_state, BreakerState::Normal);

    // 7. 已撤销设备即使遗留旧 trust 条目，也必须被 Host::is_peer_revoked 拒绝
    host.modules()
        .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
        .unwrap();
    host.external_sync
        .handle_rpc(SyncRpcRequest::ConfigureBackend {
            config: BackendConfig::Folder(FolderConfig {
                path: vault_dir.path().display().to_string(),
            }),
            secrets: BackendSecrets::None,
            allow_encrypted_cache: false,
        })
        .await
        .unwrap();
    host.external_sync
        .handle_rpc(SyncRpcRequest::Init {
            passphrase: "quota-revoke-test-pass".into(),
            enable_totp: false,
            fast_kdf: true,
            remember_unlock_key: false,
        })
        .await
        .unwrap();
    host.external_sync
        .handle_rpc(SyncRpcRequest::RevokeDevice {
            target: ctrl.id().to_string(),
            reason: Some("revoked-peer-test".into()),
        })
        .await
        .unwrap();
    // 模拟即便有残留 trust 记录，is_peer_revoked 仍必须在协议入口直接拦截
    host.host
        .trust
        .add(&ctrl.id(), "CtrlWin", "windows")
        .unwrap();
    let r_revoked = send_remote_quota_control(
        &pconn_ctrl,
        RemoteQuotaControlAction::RefreshManual { provider: None },
    )
    .await
    .unwrap();
    assert_eq!(r_revoked, Some(RemoteQuotaControlAnswer::NotTrusted));

    drop(pconn_ctrl);
    drop(pconn_unpaired);
    drop(pconn_paired_only);
    unpaired.shutdown().await;
    paired_only.shutdown().await;
    ctrl.shutdown().await;
    host.shutdown().await;
}

#[test]
fn static_source_audit_no_credential_scraping_or_http_clients() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/agent_quota");
    for file in ["mod.rs", "passive.rs", "guard.rs", "probe.rs", "extended.rs"] {
        let content = std::fs::read_to_string(root.join(file)).unwrap();
        let code_only: String = content
            .lines()
            .filter(|line| {
                let trimmed = line.trim_start();
                !trimmed.starts_with("//")
            })
            .collect::<Vec<_>>()
            .join("\n")
            .to_ascii_lowercase();

        for banned in [
            "reqwest",
            "oauth_creds",
            "access_token",
            "refresh_token",
            "localstorage",
            "keychain",
            "credentialmanager",
            "cookies.sqlite",
        ] {
            assert!(
                !code_only.contains(banned),
                "crates/core/src/agent_quota/{file} code lines must not contain banned token/API pattern `{banned}`"
            );
        }
    }
}

#[tokio::test]
async fn tier1_local_not_found_and_timeout_avoid_15min_manual_lockout() {
    use p2pcli_core::agent_quota::guard::FAILURE_RETRY_COOLDOWN_SECS;

    let data = TempDirGuard::new("fail-cd");
    let home = TempDirGuard::new("fail-cd-home");
    let runner = MockRunner::new(CliExecOutput {
        not_found: true,
        unsupported_platform: false,
        timed_out: false,
        exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
    });
    let svc = AgentQuotaService::with_test_deps(
        data.path(),
        "ep-local",
        test_device_info(),
        runner.clone(),
        Some(home.path().to_path_buf()),
    );
    svc.set_provider_enabled("antigravity", true).unwrap();

    let t0 = 1_765_700_000_u64;
    let (s1, _, o1) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t0, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 1);
    assert!(o1.attempted);
    assert_eq!(s1[0].availability, QuotaAvailability::CliNotFound);
    assert_eq!(s1[0].cooldown_until, None);

    // 5 秒后安装好或登录后（模拟变为 login_required），允许立即重测不被 15 分钟冷却锁死
    runner.set_output(CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: false,
        exit_code: Some(1),
        stdout: String::new(),
        stderr: "not logged in".into(),
    });
    let (s2, _, o2) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t0 + 5, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 2);
    assert!(o2.attempted);
    assert_eq!(s2[0].availability, QuotaAvailability::NeedsLogin);
    assert_eq!(s2[0].cooldown_until, None);

    // 超时场景仅进入 60 秒短暂退避（而非 15 分钟锁死），满 60 秒即可重试并成功
    runner.set_output(CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: true,
        exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
    });
    let t_to = t0 + 10;
    let (s3, _, _) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t_to, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 3);
    assert_eq!(s3[0].availability, QuotaAvailability::Error);
    assert_eq!(s3[0].last_error_code.as_deref(), Some("timeout"));
    assert_eq!(s3[0].cooldown_until, Some(t_to + FAILURE_RETRY_COOLDOWN_SECS));

    // 30 秒后仍在 60s 短冷却期内，拦截防连点
    let (_, _, o4) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t_to + 30, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 3);
    assert!(!o4.attempted);

    // 满 60 秒后放行重试，成功后恢复完整 15 分钟冷却
    runner.set_output(sample_agy_success_json(
        "2030-01-01T00:00:00Z",
        "2030-01-07T00:00:00Z",
    ));
    let t_ok = t_to + FAILURE_RETRY_COOLDOWN_SECS;
    let (s5, _, o5) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, Some("antigravity"), t_ok, 0)
        .await
        .unwrap();
    assert_eq!(runner.calls(), 4);
    assert!(o5.attempted);
    assert_eq!(s5[0].availability, QuotaAvailability::Ok);
    assert_eq!(s5[0].cooldown_until, Some(t_ok + MIN_TIER1_COOLDOWN_SECS));
}

#[cfg(unix)]
#[tokio::test]
async fn claude_statusline_installer_chains_existing_hook_idempotently() {
    let data = TempDirGuard::new("claude-install-data");
    let home = TempDirGuard::new("claude-install-home");
    let claude_dir = home.path().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();

    // 写入既有 statusLine 与测试辅助标记，验证新钩子完整透传 stdin 并执行原命令
    let prev_marker = claude_dir.join("prev-called.txt");
    let orig_cmd = format!("cat > \"{}\"", prev_marker.display());
    std::fs::write(
        claude_dir.join("settings.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "model": "fable",
            "statusLine": {
                "type": "command",
                "command": orig_cmd
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let svc = AgentQuotaService::with_test_deps(
        data.path(),
        "ep-local",
        test_device_info(),
        MockRunner::new(CliExecOutput::unsupported_platform()),
        Some(home.path().to_path_buf()),
    );

    let rep1 = svc.install_claude_statusline().unwrap();
    assert!(rep1.chained_existing);
    assert!(!rep1.already_configured);
    assert!(claude_dir.join("settings.json.p2pcli.bak").exists());
    assert!(claude_dir.join(".p2pcli-statusline-prev.cmd").exists());

    // 二次重复安装须保持幂等，不覆盖 .p2pcli-statusline-prev.cmd
    let rep2 = svc.install_claude_statusline().unwrap();
    assert!(rep2.chained_existing);
    assert!(rep2.already_configured);
    assert_eq!(
        std::fs::read_to_string(claude_dir.join(".p2pcli-statusline-prev.cmd"))
            .unwrap()
            .trim(),
        orig_cmd
    );

    // 通过 settings.json 的新 statusLine 命令实际喂入 Claude Code payload
    let new_settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(claude_dir.join("settings.json")).unwrap())
            .unwrap();
    let new_cmd = new_settings["statusLine"]["command"].as_str().unwrap();
    assert_eq!(new_settings["model"].as_str(), Some("fable"));

    let future_reset = now_secs() + 7200;
    let payload = serde_json::json!({
        "session_id": "test-123",
        "rate_limits": {
            "five_hour": { "used_percentage": 41.5, "resets_at": future_reset },
            "seven_day": { "used_percentage": 18.0, "resets_at": future_reset + 86400 }
        }
    })
    .to_string();

    let mut child = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(new_cmd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "hook stderr: {}", String::from_utf8_lossy(&out.stderr));

    // 原有命令确实收到了完整相同的 stdin payload
    assert_eq!(std::fs::read_to_string(&prev_marker).unwrap(), payload);

    // 且 P2PCLI 被动读取直接拿到新写入的 Claude 窗口
    let (snaps, _, _) = svc
        .local_snapshots(false, RefreshTrigger::CachedOnly, Some("claude"))
        .await
        .unwrap();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0].availability, QuotaAvailability::Ok);
    assert_eq!(snaps[0].windows[0].used_percent, 41.5);
    assert_eq!(snaps[0].windows[1].used_percent, 18.0);
}

#[tokio::test]
async fn codex_tier1_app_server_probe_merges_cleanly_without_duplicating_card() {
    let data = TempDirGuard::new("codex-t1");
    let home = TempDirGuard::new("codex-t1-home");
    let now = 1_797_300_000_u64;

    let runner = MockRunner::new(CliExecOutput::unsupported_platform());
    runner.set_codex_output(CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: false,
        exit_code: Some(0),
        stdout: format!(
            "{{\"id\":1,\"result\":{{}}}}\n{{\"id\":2,\"result\":{{\"rateLimits\":{{\"limitId\":\"codex\",\"primary\":{{\"usedPercent\":31.0,\"windowDurationMins\":300,\"resetsAt\":{}}},\"secondary\":{{\"usedPercent\":12.5,\"windowDurationMins\":10080,\"resetsAt\":{}}}}}}}}}",
            now + 3600,
            now + 86400
        ),
        stderr: String::new(),
    });

    let svc = AgentQuotaService::with_test_deps(
        data.path(),
        "ep-local",
        test_device_info(),
        runner.clone(),
        Some(home.path().to_path_buf()),
    );

    // 默认仅存在 1 张 codex 被动卡（no_snapshot）且不会调用 app-server
    let (snaps_before, _, _) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, None, now, 0)
        .await
        .unwrap();
    assert_eq!(runner.codex_calls(), 0);
    assert_eq!(
        snaps_before.iter().filter(|s| s.agent_kind == "codex").count(),
        1
    );

    // 显式授权 codex Tier-1 并手动刷新：合并入同一张 codex 卡（无重复卡片）
    svc.set_provider_enabled("codex", true).unwrap();
    let (snaps_after, _, _) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, None, now, 0)
        .await
        .unwrap();
    assert_eq!(runner.codex_calls(), 1);
    let codex_cards: Vec<_> = snaps_after
        .iter()
        .filter(|s| s.agent_kind == "codex")
        .collect();
    assert_eq!(codex_cards.len(), 1);
    assert_eq!(codex_cards[0].availability, QuotaAvailability::Ok);
    assert_eq!(codex_cards[0].source_tier, QuotaSourceTier::OfficialCli);
    assert!(codex_cards[0].tier1_authorized);
    assert_eq!(codex_cards[0].windows[0].used_percent, 31.0);
    assert_eq!(codex_cards[0].windows[1].used_percent, 12.5);
}

#[tokio::test]
async fn extended_runtime_collectors_cover_multi_paradigm_quotas_without_credentials() {
    use p2pcli_core::agent_quota::{QuotaMetricKind, sanitize_snapshots};
    use rusqlite::Connection;

    let data = TempDirGuard::new("ext-rt-data");
    let home = TempDirGuard::new("ext-rt-home");
    let now = 1_797_350_000_u64;

    // 1. Claude Code 无头模式（无 .statusline-ratelimits.json，仅 projects/*.jsonl 与 stats-cache.json）
    let claude_proj = home.path().join(".claude/projects/demo-proj");
    std::fs::create_dir_all(&claude_proj).unwrap();
    std::fs::write(
        claude_proj.join("session-1.jsonl"),
        format!(
            "{{\"timestamp\":{ts},\"totalCostUSD\":2.45,\"message\":{{\"model\":\"claude-opus-5-5\",\"usage\":{{\"input_tokens\":12000,\"output_tokens\":4500,\"cache_read_input_tokens\":80000}}}}}}\n",
            ts = now - 600
        ),
    )
    .unwrap();

    // 2. Codex API Key / 中转模式（rollout JSONL 仅有 total_token_usage，rate_limits 为 null）
    let codex_sess = home.path().join(".codex/sessions/2026/12/15");
    std::fs::create_dir_all(&codex_sess).unwrap();
    std::fs::write(
        codex_sess.join("rollout-2026-12-15.jsonl"),
        format!(
            "{{\"timestamp\":{ts},\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"input_tokens\":50000,\"cached_input_tokens\":12000,\"output_tokens\":8000,\"total_tokens\":58000}}}},\"rate_limits\":null}}}}\n",
            ts = now - 300
        ),
    )
    .unwrap();

    // 3. CodeBuddy（providerData.rawUsage + settings.json model）
    let cb_proj = home.path().join(".codebuddy/projects/repo-a");
    std::fs::create_dir_all(&cb_proj).unwrap();
    std::fs::write(
        home.path().join(".codebuddy/settings.json"),
        r#"{"model":"BC-GLM-5.3-Flash"}"#,
    )
    .unwrap();
    std::fs::write(
        cb_proj.join("conv-1.jsonl"),
        format!(
            "{{\"timestamp\":{ts},\"providerData\":{{\"requestModelName\":\"BC-GLM-5.3-Flash\",\"rawUsage\":{{\"prompt_tokens\":31000,\"completion_tokens\":2200,\"total_tokens\":33200}}}}}}\n",
            ts = now - 400
        ),
    )
    .unwrap();

    // 4. OMP (Oh-My-Pi)：agent.db（含 usage_history / model_perf / auth_credentials 诱饵表）+ sessions/*.jsonl + models.yml
    let omp_dir = home.path().join(".omp/agent");
    let omp_sess = omp_dir.join("sessions/proj");
    std::fs::create_dir_all(&omp_sess).unwrap();
    std::fs::write(
        omp_dir.join("models.yml"),
        "providers:\n  zhipu-oai:\n    apiKey: SECRET_MUST_NOT_LEAK\n    models:\n      - id: glm-5.3-flash\n  colab-qwen4:\n    models:\n      - id: qwen4-35b-a3b-cyber\n",
    )
    .unwrap();
    std::fs::write(
        omp_sess.join("s1.jsonl"),
        format!(
            "{{\"timestamp\":{ts},\"message\":{{\"provider\":\"zhipu-oai\",\"model\":\"glm-5.3-flash\",\"usage\":{{\"totalTokens\":120000,\"cost\":{{\"total\":0.42}}}}}}}}\n",
            ts = now - 200
        ),
    )
    .unwrap();
    {
        let conn = Connection::open(omp_dir.join("agent.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE auth_credentials (id INTEGER, secret TEXT);
             INSERT INTO auth_credentials VALUES (1, 'OMP_SUPER_SECRET_TOKEN');
             CREATE TABLE usage_history (recorded_at INTEGER, provider TEXT, label TEXT, window_label TEXT, used_fraction REAL, resets_at INTEGER);
             CREATE TABLE model_perf (model_key TEXT, samples REAL, output_tokens REAL, updated_at INTEGER);
             CREATE TABLE client_usage (provider TEXT, requests INTEGER, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, cache_write_tokens INTEGER, cost_usd REAL, recorded_at INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO usage_history VALUES (?1, 'anthropic', 'Claude', '5h', 0.28, ?2)",
            rusqlite::params![(now - 120) as i64, (now + 7200) as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO model_perf VALUES ('colab-qwen4/qwen4-35b-a3b-cyber', 171, 142000, ?1)",
            rusqlite::params![(now - 180) as i64],
        )
        .unwrap();
    }

    // 5. Kiro：sessions/s1/session.json + messages.jsonl usage_summary (credits)
    let kiro_sess = home.path().join(".kiro/sessions/sess-01");
    std::fs::create_dir_all(&kiro_sess).unwrap();
    std::fs::write(
        kiro_sess.join("session.json"),
        r#"{"modelId":"claude-sonnet-4.5"}"#,
    )
    .unwrap();
    std::fs::write(
        kiro_sess.join("messages.jsonl"),
        format!(
            "{{\"timestamp\":{ts},\"payload\":{{\"type\":\"usage_summary\",\"promptTurnSummaries\":[{{\"unit\":\"credit\",\"usage\":9.087}},{{\"unit\":\"credit\",\"usage\":2.413}}]}}}}\n",
            ts = now - 500
        ),
    )
    .unwrap();

    // 6. OpenCode：.local/share/opencode/opencode.db
    let oc_dir = home.path().join(".local/share/opencode");
    std::fs::create_dir_all(&oc_dir).unwrap();
    {
        let conn = Connection::open(oc_dir.join("opencode.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE message (id TEXT, time_created INTEGER, data TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message VALUES ('m1', ?1, ?2)",
            rusqlite::params![
                ((now - 100) * 1000) as i64,
                r#"{"providerID":"openrouter","modelID":"kimi-k2.5","cost":1.25,"tokens":{"total":450000,"input":350000,"output":100000}}"#
            ],
        )
        .unwrap();
    }

    // 7. CC-Switch：.cc-switch/cc-switch.db（含敏感 settings_config 列作为防泄露诱饵）
    let ccs_dir = home.path().join(".cc-switch");
    std::fs::create_dir_all(&ccs_dir).unwrap();
    {
        let conn = Connection::open(ccs_dir.join("cc-switch.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE providers (id TEXT, app_type TEXT, name TEXT, is_current INTEGER, sort_index INTEGER, limit_daily_usd REAL, limit_monthly_usd REAL, settings_config TEXT);
             CREATE TABLE usage_daily_rollups (date TEXT, app_type TEXT, provider_id TEXT, model TEXT, request_count INTEGER, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, cache_creation_tokens INTEGER, total_cost_usd REAL);
             CREATE TABLE proxy_request_logs (id INTEGER, created_at INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers VALUES ('p1', 'claude', 'OpenRouter Prime', 1, 0, 50.0, 200.0, '{\"apiKey\":\"CCS_SECRET_KEY_NEVER_READ\"}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO usage_daily_rollups VALUES ('2026-12-15', 'claude', 'p1', 'claude-opus-5-5', 25, 1000000, 200000, 500000, 0, 12.5)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO proxy_request_logs VALUES (1, ?1)",
            rusqlite::params![(now - 60) as i64],
        )
        .unwrap();
    }

    // 8. Cursor：显式只读缓存 ~/.cursor/p2pcli-usage.json
    let cursor_dir = home.path().join(".cursor");
    std::fs::create_dir_all(&cursor_dir).unwrap();
    std::fs::write(
        cursor_dir.join("p2pcli-usage.json"),
        format!(
            "{{\"used\":180,\"limit\":500,\"unit\":\"requests\",\"plan\":\"Cursor Pro\",\"at\":{ts}}}",
            ts = now - 300
        ),
    )
    .unwrap();

    // 9. Antigravity Tier-1 探针输出（验证真实 agy usage --json 格式 + groups[].description 提取 active_models）
    let runner = MockRunner::new(CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: false,
        exit_code: Some(0),
        stdout: serde_json::json!({
            "conversation_id": "",
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "gemini-4-neon-xhigh, gemini-4-carbon",
                            "buckets": [
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.79,
                                    "reset_time": "2030-01-01T00:00:00Z"
                                },
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.875,
                                    "reset_time": "2030-01-07T00:00:00Z"
                                }
                            ]
                        }
                    ]
                }
            }
        })
        .to_string(),
        stderr: String::new(),
    });
    // 同时模拟 Codex Tier-1 探针在 API Key 模式下返回 NeedsLogin，验证合并后仍保留被动 Token 用量！
    runner.set_codex_output(CliExecOutput {
        not_found: false,
        unsupported_platform: false,
        timed_out: false,
        exit_code: Some(1),
        stdout: String::new(),
        stderr: "not logged in".into(),
    });

    let svc = AgentQuotaService::with_test_deps(
        data.path(),
        "ep-local",
        test_device_info(),
        runner.clone(),
        Some(home.path().to_path_buf()),
    );
    svc.set_provider_enabled("antigravity", true).unwrap();
    svc.set_provider_enabled("codex", true).unwrap();

    let (snaps, _, _) = svc
        .local_snapshots_at(true, RefreshTrigger::Manual, None, now, 0)
        .await
        .unwrap();

    // 全量序列化后不得泄露任何诱饵密钥
    let dumped = serde_json::to_string(&snaps).unwrap();
    assert!(!dumped.contains("SECRET_MUST_NOT_LEAK"));
    assert!(!dumped.contains("OMP_SUPER_SECRET_TOKEN"));
    assert!(!dumped.contains("CCS_SECRET_KEY_NEVER_READ"));

    let find = |kind: &str| {
        snaps
            .iter()
            .find(|s| s.agent_kind == kind)
            .unwrap_or_else(|| panic!("missing snapshot for {kind}"))
    };

    // Claude 无头模式：变为 Ok + 带 Token/Cost 指标 + 识别模型
    let claude = find("claude");
    assert_eq!(claude.availability, QuotaAvailability::Ok);
    assert!(!claude.metrics.is_empty());
    assert!(claude.active_models.iter().any(|m| m.contains("claude-opus-5-5")));

    // Codex API Key 模式：即使 Tier-1 探针 NeedsLogin，合并后仍保留被动 Token 指标且状态 Ok
    let codex = find("codex");
    assert_eq!(codex.availability, QuotaAvailability::Ok);
    assert!(codex.metrics.iter().any(|m| m.unit == "tokens"));

    // Antigravity：提取 active_models
    let agy = find("antigravity");
    assert_eq!(agy.availability, QuotaAvailability::Ok);
    assert!(agy.active_models.iter().any(|m| m.contains("gemini-4-neon-xhigh")));

    // CodeBuddy
    let cb = find("codebuddy");
    assert_eq!(cb.availability, QuotaAvailability::Ok);
    assert!(cb.metrics.iter().any(|m| m.unit == "tokens"));
    assert!(cb.active_models.iter().any(|m| m.contains("BC-GLM-5.3-Flash")));

    // OMP：同时具备 usage_history 窗口 + model_perf / sessions 指标 + 已配置线路
    let omp = find("omp");
    assert_eq!(omp.availability, QuotaAvailability::Ok);
    assert_eq!(omp.windows.len(), 1);
    assert_eq!(omp.windows[0].used_percent, 28.0);
    assert!(omp.metrics.iter().any(|m| m.label.contains("qwen4-35b-a3b-cyber")));
    assert!(omp.metrics.iter().any(|m| m.kind == QuotaMetricKind::Info));

    // Kiro：Credits 积分统计
    let kiro = find("kiro");
    assert_eq!(kiro.availability, QuotaAvailability::Ok);
    let kiro_credit = kiro
        .metrics
        .iter()
        .find(|m| m.unit == "credits")
        .expect("missing kiro credits metric");
    assert_eq!(kiro_credit.used, Some(11.5));
    assert!(kiro.active_models.iter().any(|m| m == "claude-sonnet-4.5"));

    // OpenCode
    let oc = find("opencode");
    assert_eq!(oc.availability, QuotaAvailability::Ok);
    assert!(oc.metrics.iter().any(|m| m.unit == "tokens"));
    assert!(oc.active_models.iter().any(|m| m == "kimi-k2.5"));

    // CC-Switch：日/月 USD Budget 进度条 + 当前激活路由 Info + 汇总 Usage
    let ccs = find("cc_switch");
    assert_eq!(ccs.availability, QuotaAvailability::Ok);
    let daily_budget = ccs
        .metrics
        .iter()
        .find(|m| m.kind == QuotaMetricKind::Budget && m.label.contains("日预算"))
        .expect("missing cc_switch daily budget");
    assert_eq!(daily_budget.used, Some(12.5));
    assert_eq!(daily_budget.limit, Some(50.0));
    assert_eq!(daily_budget.remaining, Some(37.5));
    assert!(ccs.metrics.iter().any(|m| m.kind == QuotaMetricKind::Info && m.display_value.as_deref() == Some("OpenRouter Prime")));

    // Cursor：显式只读缓存 Budget
    let cursor = find("cursor");
    assert_eq!(cursor.availability, QuotaAvailability::Ok);
    let cursor_budget = cursor
        .metrics
        .iter()
        .find(|m| m.kind == QuotaMetricKind::Budget)
        .expect("missing cursor budget");
    assert_eq!(cursor_budget.used, Some(180.0));
    assert_eq!(cursor_budget.limit, Some(500.0));
    assert_eq!(cursor_budget.remaining, Some(320.0));

    // 校验 sanitize_snapshots 正确保留并限幅 metrics / plan_summary / active_models
    let sanitized = sanitize_snapshots(snaps.clone(), "remote-ep", "Remote", "macos");
    assert_eq!(sanitized.len(), snaps.len());
    let s_ccs = sanitized.iter().find(|s| s.agent_kind == "cc_switch").unwrap();
    assert!(!s_ccs.is_local);
    assert!(!s_ccs.metrics.is_empty());
    assert!(s_ccs.plan_summary.is_some());
}
