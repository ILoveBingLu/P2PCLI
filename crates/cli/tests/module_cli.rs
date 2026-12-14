use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
            "p2pcli-module-cli-{tag}-{}-{nanos}",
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

fn run_cli(data_dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(p2pcli_bin())
        .arg("--data-dir")
        .arg(data_dir)
        .args(args)
        .output()
        .expect("failed to execute p2pcli binary")
}

fn run_cli_json(data_dir: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::new(p2pcli_bin())
        .arg("--data-dir")
        .arg(data_dir)
        .arg("--json")
        .args(args)
        .output()
        .expect("failed to execute p2pcli binary");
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

#[test]
fn offline_module_cli_list_enable_status_disable_purge_without_starting_node() {
    let dir = TempDirGuard::new("offline");

    // 1. 默认列表：全部禁用，且不触盘写 modules.json 或 modules/ 目录
    let list = run_cli_json(dir.path(), &["module", "list"]);
    let items = list.as_array().expect("module list should be JSON array");
    assert_eq!(items.len(), 2);
    for item in items {
        assert_eq!(item["enabled"], false);
        assert_eq!(item["default_enabled"], false);
        assert_eq!(item["host_running"], false);
        assert_eq!(item["data_exists"], false);
    }
    assert!(!dir.path().join("modules.json").exists());
    assert!(!dir.path().join("modules").exists());

    // 2. 支持连字符写法并持久化写入 modules.json
    let enabled = run_cli_json(dir.path(), &["module", "enable", "external-sync"]);
    assert_eq!(enabled["id"], "external_sync");
    assert_eq!(enabled["enabled"], true);
    assert_eq!(enabled["risk_acknowledged"], true);
    assert_eq!(enabled["host_running"], false);
    assert!(dir.path().join("modules.json").exists());

    // 3. 查询单模块状态，并验证本机数据占用统计与 --purge 彻底清理
    let cache_dir = dir.path().join("modules").join("external_sync");
    fs::create_dir_all(&cache_dir).unwrap();
    fs::write(cache_dir.join("cache.json"), br#"{"ok":true}"#).unwrap();

    let status = run_cli_json(dir.path(), &["module", "status", "external_sync"]);
    assert_eq!(status["enabled"], true);
    assert_eq!(status["data_exists"], true);
    assert_eq!(status["data_bytes"], 11);

    let disabled = run_cli_json(
        dir.path(),
        &["module", "disable", "external_sync", "--purge"],
    );
    assert_eq!(disabled["enabled"], false);
    assert_eq!(disabled["risk_acknowledged"], false);
    assert_eq!(disabled["data_exists"], false);
    assert_eq!(disabled["data_bytes"], 0);
    assert!(!cache_dir.exists());

    // 4. purge 子命令同样幂等生效，未知模块 ID 返回非零退出码
    let enabled_quota = run_cli_json(dir.path(), &["module", "enable", "agent_quota"]);
    assert_eq!(enabled_quota["enabled"], true);
    let purged = run_cli_json(dir.path(), &["module", "purge", "agent_quota"]);
    assert_eq!(purged["enabled"], false);
    assert_eq!(purged["risk_acknowledged"], false);

    let bad = run_cli(dir.path(), &["--json", "module", "enable", "nonexistent_mod"]);
    assert!(!bad.status.success());
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_module_cli_hot_toggles_running_host() {
    let dir = TempDirGuard::new("daemon");
    let _guard = DaemonGuard {
        data_dir: dir.path().to_path_buf(),
    };
    let d1 = dir.path().to_path_buf();
    let started = tokio::task::spawn_blocking(move || {
        run_cli_json(&d1, &["daemon", "start", "--no-lan", "--name", "ModuleDaemon"])
    })
    .await
    .unwrap();
    assert_eq!(started["running"], true);

    // 确认控制口就绪且默认全部模块处于 host_running=true 但未启动状态
    let d2 = dir.path().to_path_buf();
    let initial = tokio::task::spawn_blocking(move || run_cli_json(&d2, &["module", "list"]))
        .await
        .unwrap();
    let items = initial.as_array().unwrap();
    assert_eq!(items.len(), 2);
    for item in items {
        assert_eq!(item["enabled"], false);
        assert_eq!(item["host_running"], true);
        assert_eq!(item["state"], "stopped");
    }

    // 热启用后立即进入 running 状态；无需重启守护进程
    let d3 = dir.path().to_path_buf();
    let hot_enabled = tokio::task::spawn_blocking(move || {
        run_cli_json(&d3, &["module", "enable", "external_sync"])
    })
    .await
    .unwrap();
    assert_eq!(hot_enabled["host_running"], true);
    assert_eq!(hot_enabled["enabled"], true);
    assert_eq!(hot_enabled["state"], "running");

    tokio::time::sleep(Duration::from_millis(50)).await;

    let d4 = dir.path().to_path_buf();
    let status = tokio::task::spawn_blocking(move || {
        run_cli_json(&d4, &["module", "status", "external_sync"])
    })
    .await
    .unwrap();
    assert_eq!(status["state"], "running");

    // 热停用后立刻回到 stopped
    let d5 = dir.path().to_path_buf();
    let hot_disabled = tokio::task::spawn_blocking(move || {
        run_cli_json(&d5, &["module", "disable", "external_sync"])
    })
    .await
    .unwrap();
    assert_eq!(hot_disabled["host_running"], true);
    assert_eq!(hot_disabled["enabled"], false);
    assert_eq!(hot_disabled["state"], "stopped");
}
