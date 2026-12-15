use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use p2pcli_core::identity::load_or_create_key;
use p2pcli_core::store::{RecentStore, TrustStore};
use p2pcli_core::version_sync::{
    VERSION_SYNC_FILE_NAME, VersionSyncManager, VersionUpdateNotice,
};

fn p2pcli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_p2pcli")
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-update-cli-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct DaemonGuard {
    data_dir: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = Command::new(p2pcli_bin())
            .arg("--data-dir")
            .arg(&self.data_dir)
            .env("P2PCLI_SYNC_KEYRING", "disabled")
            .args(["daemon", "stop"])
            .output();
    }
}

fn run_cli(data_dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(p2pcli_bin());
    cmd.arg("--data-dir")
        .arg(data_dir)
        .env("P2PCLI_SYNC_KEYRING", "disabled")
        .args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to execute p2pcli binary")
}

fn run_cli_json(data_dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> serde_json::Value {
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push("--json");
    full_args.extend_from_slice(args);
    let out = run_cli(data_dir, &full_args, envs);
    assert!(
        out.status.success(),
        "p2pcli {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from p2pcli {:?}: {e}\nstdout: {}",
            args,
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn expected_tauri_version() -> String {
    let conf_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../app/src-tauri/tauri.conf.json");
    let raw = fs::read_to_string(conf_path).unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    v["version"].as_str().unwrap().to_string()
}

#[test]
fn cli_reports_real_tauri_version_and_manages_offline_policy_lazily() {
    let expected_ver = expected_tauri_version();
    assert_ne!(expected_ver, "0.1.0");

    let ver_out = Command::new(p2pcli_bin())
        .arg("--version")
        .output()
        .expect("run --version");
    assert!(ver_out.status.success());
    let ver_stdout = String::from_utf8_lossy(&ver_out.stdout);
    assert!(
        ver_stdout.contains(&expected_ver),
        "expected p2pcli --version `{ver_stdout}` to match `{expected_ver}` (not crate 0.1.0)"
    );

    let dir = TempDirGuard::new("offline");
    let vs_file = dir.path().join(VERSION_SYNC_FILE_NAME);

    // 1. status 只读查询不写盘（默认策略为 auto_apply）
    let st0 = run_cli_json(dir.path(), &["update", "status"], &[]);
    assert_eq!(st0["local_version"], expected_ver);
    assert_eq!(st0["receive_policy"], "auto_apply");
    assert_eq!(st0["auto_notify_peers"], false);
    assert!(!vs_file.exists(), "update status must stay lazy when unmutated");

    // 2. policy set / auto-notify / dismiss 离线可用并持久化
    let st_notify = run_cli_json(dir.path(), &["update", "policy", "set", "notify"], &[]);
    assert_eq!(st_notify["receive_policy"], "notify");
    let st_auto = run_cli_json(dir.path(), &["update", "policy", "set", "auto-apply"], &[]);
    assert_eq!(st_auto["receive_policy"], "auto_apply");
    let st1 = run_cli_json(dir.path(), &["update", "policy", "set", "ignore"], &[]);
    assert_eq!(st1["receive_policy"], "ignore");
    assert!(vs_file.exists());

    let st2 = run_cli_json(dir.path(), &["update", "auto-notify", "on"], &[]);
    assert_eq!(st2["auto_notify_peers"], true);

    let st3 = run_cli_json(
        dir.path(),
        &["update", "dismiss", "--version", "9.9.9"],
        &[],
    );
    assert!(
        st3["dismissed_versions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "9.9.9")
    );
}

#[test]
fn daemon_ipc_fleet_notify_and_status_pending_notice_e2e() {
    let expected_ver = expected_tauri_version();
    let dir = TempDirGuard::new("daemon");
    let _guard = DaemonGuard {
        data_dir: dir.path().to_path_buf(),
    };

    // 预先写入一台受信但无可达地址的离线设备 + 一条模拟已收到的待处理版本提醒
    let fake_peer_dir = TempDirGuard::new("fake-peer");
    let fake_peer_id = load_or_create_key(fake_peer_dir.path()).unwrap().public();
    TrustStore::open(dir.path())
        .add(&fake_peer_id, "OfflineChild", "linux")
        .unwrap();
    RecentStore::open(dir.path())
        .upsert_endpoint(&fake_peer_id.to_string(), "OfflineChild", "linux")
        .unwrap();

    let mgr = VersionSyncManager::open(
        dir.path(),
        Some("0.0.1".into()),
        "macos",
        "daemon",
        false,
    );
    let _ = mgr.receive_notice(
        &fake_peer_id.to_string(),
        Some("OfflineChild"),
        VersionUpdateNotice {
            notice_id: "cli-test-1".into(),
            sender_endpoint_id: fake_peer_id.to_string(),
            sender_name: "OfflineChild".into(),
            sender_role: "anchor".into(),
            target_version: "99.0.0".into(),
            target_channel: "stable".into(),
            message: Some("pre-seeded reminder".into()),
            sent_at: 1_700_000_000,
            force: false,
            allow_channel_mismatch: false,
            trigger_apply: false,
        },
        false,
    );

    let started = run_cli_json(
        dir.path(),
        &["daemon", "start", "--no-lan", "--name", "UpdateDaemon"],
        &[],
    );
    assert_eq!(started["running"], true);

    // daemon status 应展示真实版本号及待处理更新提醒
    let d_st = run_cli_json(dir.path(), &["daemon", "status"], &[]);
    assert_eq!(d_st["meta"]["version"], expected_ver);
    assert_eq!(
        d_st["pending_update_notice"]["notice"]["target_version"],
        "99.0.0"
    );

    // update fleet 通过守护进程控制口查询受信设备状态
    let fleet = run_cli_json(dir.path(), &["update", "fleet"], &[]);
    assert_eq!(fleet["local"]["version"], expected_ver);
    assert_eq!(fleet["local"]["mode"], "daemon");
    let peers = fleet["peers"].as_array().unwrap();
    let child = peers
        .iter()
        .find(|p| p["endpoint_id"] == fake_peer_id.to_string())
        .expect("OfflineChild should appear in fleet output");
    assert_eq!(child["status"], "offline");

    // update notify --all 将离线设备排入补发队列
    let notified = run_cli_json(
        dir.path(),
        &[
            "update",
            "notify",
            "--all",
            "--message",
            "升级至最新版以保持一致",
        ],
        &[],
    );
    assert_eq!(notified["results"][0]["outcome"], "offline_queued");
    assert!(
        notified["status"]["queued_fleet_notice"]["pending_endpoints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == &fake_peer_id.to_string())
    );

    // update dismiss 通过控制口清除待处理提醒
    let after_dismiss = run_cli_json(dir.path(), &["update", "dismiss"], &[]);
    assert!(after_dismiss["pending_notice"].is_null());
}
