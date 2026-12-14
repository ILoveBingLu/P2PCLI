use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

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
            "p2pcli-quota-cli-{tag}-{}-{nanos}",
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
            .args(["daemon", "stop"])
            .output();
    }
}

fn run_cli_with_env(
    data_dir: &Path,
    envs: &[(&str, &Path)],
    args: &[&str],
) -> std::process::Output {
    let mut cmd = Command::new(p2pcli_bin());
    cmd.arg("--data-dir").arg(data_dir).args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to execute p2pcli binary")
}

fn run_cli_json_with_env(
    data_dir: &Path,
    envs: &[(&str, &Path)],
    args: &[&str],
) -> serde_json::Value {
    let mut cmd = Command::new(p2pcli_bin());
    cmd.arg("--data-dir")
        .arg(data_dir)
        .arg("--json")
        .args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("failed to execute p2pcli binary");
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

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[test]
fn quota_cli_disabled_zero_writes_then_enable_passive_and_guardrails() {
    let data = TempDirGuard::new("offline-data");
    let fake_home = TempDirGuard::new("offline-home");
    let claude_dir = fake_home.path().join(".claude");
    let codex_dir = fake_home.path().join(".codex");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::create_dir_all(codex_dir.join("sessions/2026/12/14")).unwrap();

    let now = now_unix_secs();
    fs::write(
        claude_dir.join(".statusline-ratelimits.json"),
        format!(
            "{{\"rate_limits\":{{\"five_hour\":{{\"used_percentage\":41.0,\"resets_at\":{}}}}},\"at\":{now}}}",
            now + 3600
        ),
    )
    .unwrap();
    fs::write(
        codex_dir.join("sessions/2026/12/14/rollout-cli.jsonl"),
        format!(
            "{{\"timestamp\":{now},\"type\":\"event_msg\",\"payload\":{{\"rate_limits\":{{\"primary\":{{\"used_percent\":19.5,\"window_minutes\":300,\"resets_at\":{}}}}}}}}}\n",
            now + 3600
        ),
    )
    .unwrap();

    let envs = [
        ("HOME", fake_home.path()),
        ("USERPROFILE", fake_home.path()),
        ("CLAUDE_CONFIG_DIR", claude_dir.as_path()),
        ("CODEX_HOME", codex_dir.as_path()),
    ];

    // 1. 模块关闭时执行 quota list --json：返回 module_enabled=false 且不创建任何状态/密钥文件
    let disabled = run_cli_json_with_env(data.path(), &envs, &["quota", "list"]);
    assert_eq!(disabled["module_enabled"], false);
    assert!(disabled["snapshots"].as_array().unwrap().is_empty());
    assert!(!data.path().join("identity.key").exists());
    assert!(!data.path().join("modules.json").exists());
    assert!(!data.path().join("modules").exists());

    // 2. 启用 agent_quota 后再次离线查询：正常读取 Claude + Codex 被动快照
    let enabled_mod = run_cli_json_with_env(data.path(), &envs, &["module", "enable", "agent_quota"]);
    assert_eq!(enabled_mod["enabled"], true);

    let list = run_cli_json_with_env(data.path(), &envs, &["quota", "list"]);
    assert_eq!(list["module_enabled"], true);
    let snaps = list["snapshots"].as_array().unwrap();
    let claude = snaps.iter().find(|s| s["agent_kind"] == "claude").unwrap();
    assert_eq!(claude["windows"][0]["used_percent"], 41.0);
    let codex = snaps.iter().find(|s| s["agent_kind"] == "codex").unwrap();
    assert_eq!(codex["windows"][0]["used_percent"], 19.5);
    let agy = snaps.iter().find(|s| s["agent_kind"] == "antigravity").unwrap();
    assert_eq!(agy["availability"], "not_authorized");

    // 3. Tier-1 显式开关与 <15 分钟自动刷新硬拒绝校验
    let allowed = run_cli_json_with_env(data.path(), &envs, &["quota", "allow", "antigravity"]);
    assert_eq!(allowed["tier1_providers"]["antigravity"]["enabled"], true);
    let disallowed = run_cli_json_with_env(data.path(), &envs, &["quota", "disallow", "antigravity"]);
    assert_eq!(disallowed["tier1_providers"]["antigravity"]["enabled"], false);

    let bad_auto = run_cli_with_env(
        data.path(),
        &envs,
        &["--json", "quota", "auto-refresh", "on", "--interval-mins", "10"],
    );
    assert!(!bad_auto.status.success(), "低于 15 分钟的自动刷新间隔必须被拒绝");

    let good_auto = run_cli_json_with_env(
        data.path(),
        &envs,
        &["quota", "auto-refresh", "on", "--interval-mins", "20"],
    );
    assert_eq!(good_auto["auto_refresh_enabled"], true);
    assert_eq!(good_auto["auto_refresh_interval_secs"], 1200);

    // 4. breaker status 与 guide claude
    let breakers = run_cli_json_with_env(data.path(), &envs, &["quota", "breaker", "status"]);
    assert!(!breakers.as_array().unwrap().is_empty());

    let guide = run_cli_json_with_env(data.path(), &envs, &["quota", "guide", "claude"]);
    assert!(
        guide["output_path"]
            .as_str()
            .unwrap()
            .contains(".statusline-ratelimits.json")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn quota_cli_all_queries_via_daemon_ipc_successfully() {
    let data = TempDirGuard::new("daemon-data");
    let fake_home = TempDirGuard::new("daemon-home");
    let claude_dir = fake_home.path().join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    let now = now_unix_secs();
    fs::write(
        claude_dir.join(".statusline-ratelimits.json"),
        format!(
            "{{\"rate_limits\":{{\"five_hour\":{{\"used_percentage\":12.0,\"resets_at\":{}}}}},\"at\":{now}}}",
            now + 3600
        ),
    )
    .unwrap();

    let _guard = DaemonGuard {
        data_dir: data.path().to_path_buf(),
    };

    let d1 = data.path().to_path_buf();
    let h1 = fake_home.path().to_path_buf();
    let c1 = claude_dir.clone();
    tokio::task::spawn_blocking(move || {
        let envs = [
            ("HOME", h1.as_path()),
            ("CLAUDE_CONFIG_DIR", c1.as_path()),
        ];
        run_cli_json_with_env(&d1, &envs, &["module", "enable", "agent_quota"]);
        let started = run_cli_json_with_env(&d1, &envs, &["daemon", "start", "--no-lan", "--name", "QuotaDaemon"]);
        assert_eq!(started["running"], true);
        let ov = run_cli_json_with_env(&d1, &envs, &["quota", "list", "--all"]);
        assert_eq!(ov["module_enabled"], true);
        let claude = ov["snapshots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["agent_kind"] == "claude")
            .unwrap();
        assert_eq!(claude["windows"][0]["used_percent"], 12.0);
        assert_eq!(claude["device_name"], "QuotaDaemon");
    })
    .await
    .unwrap();
}
