use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use p2pcli_core::external_sync::totp::totp_code_at;
use p2pcli_core::store::now_secs;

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
            "p2pcli-sync-cli-{tag}-{}-{nanos}",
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

#[test]
fn standalone_sync_cli_backend_configs_guards_and_zero_secret_leak() {
    let dir = TempDirGuard::new("standalone");
    let backup = TempDirGuard::new("standalone-bkp");

    run_cli_json(dir.path(), &["module", "enable", "external_sync"], &[]);

    let status0 = run_cli_json(dir.path(), &["sync", "status"], &[]);
    assert_eq!(status0["res"], "status");
    assert_eq!(status0["status"]["module_enabled"], true);
    assert_eq!(status0["status"]["vault_initialized"], false);

    // 1. S3 配置（使用 --allow-encrypted-cache，且 status JSON 绝不泄露 SecretKey）
    let s3_cfg = run_cli_json(
        dir.path(),
        &[
            "sync",
            "backend",
            "configure",
            "s3",
            "--endpoint",
            "https://example.r2.cloudflarestorage.com",
            "--bucket",
            "my-bkt",
            "--access-key",
            "AKIA_CLI_TEST_999",
            "--allow-encrypted-cache",
        ],
        &[("P2PCLI_SYNC_SECRET_KEY", "SECRET_CLI_NEVER_LEAK_777")],
    );
    assert_eq!(s3_cfg["res"], "backend_configured");
    assert_eq!(s3_cfg["secret_store_kind"], "encrypted_cache");
    assert_eq!(s3_cfg["status"]["backend"]["kind"], "s3");
    assert_eq!(s3_cfg["status"]["backend_has_secrets"], true);
    assert!(!s3_cfg.to_string().contains("SECRET_CLI_NEVER_LEAK_777"));
    assert!(!s3_cfg.to_string().contains("AKIA_CLI_TEST_999"));

    // 2. GitHub PAT 配置
    let gh_cfg = run_cli_json(
        dir.path(),
        &[
            "sync",
            "backend",
            "configure",
            "github",
            "--repo",
            "hans/private-vault",
            "--allow-encrypted-cache",
        ],
        &[("P2PCLI_SYNC_PAT", "ghp_CLI_PAT_NEVER_LEAK_555")],
    );
    assert_eq!(gh_cfg["status"]["backend"]["kind"], "github");
    assert!(!gh_cfg.to_string().contains("ghp_CLI_PAT_NEVER_LEAK_555"));

    // 3. WebDAV 默认 HTTPS 安全校验：公网 http 必须非零退出，内网显式 opt-in 与 HTTPS 放行
    let bad_dav = run_cli(
        dir.path(),
        &[
            "--json",
            "sync",
            "backend",
            "configure",
            "webdav",
            "--url",
            "http://public-cloud.example.com/dav",
            "--allow-insecure-lan-http",
        ],
        &[],
    );
    assert!(!bad_dav.status.success());

    let lan_dav = run_cli_json(
        dir.path(),
        &[
            "sync",
            "backend",
            "configure",
            "webdav",
            "--url",
            "http://192.168.1.88:8080/dav",
            "--username",
            "alice",
            "--allow-insecure-lan-http",
            "--allow-encrypted-cache",
        ],
        &[("P2PCLI_SYNC_WEBDAV_PASSWORD", "app-pw-cli-444")],
    );
    assert_eq!(lan_dav["status"]["backend"]["kind"], "web_dav");
    assert!(!lan_dav.to_string().contains("app-pw-cli-444"));

    // 4. 清除后端凭据并切到 Folder 做真实连通性测试 + 初始化
    let cleared = run_cli_json(dir.path(), &["sync", "backend", "clear"], &[]);
    assert!(cleared["status"]["backend"].is_null());

    let backup_str = backup.path().to_string_lossy().to_string();
    let folder_cfg = run_cli_json(
        dir.path(),
        &["sync", "backend", "configure", "folder", "--path", &backup_str],
        &[],
    );
    assert_eq!(folder_cfg["status"]["backend"]["kind"], "folder");

    let tested = run_cli_json(dir.path(), &["sync", "backend", "test"], &[]);
    assert_eq!(tested["res"], "backend_tested");
    assert_eq!(tested["report"]["readable"], true);
    assert_eq!(tested["report"]["writable"], true);

    let inited = run_cli_json(
        dir.path(),
        &["sync", "init", "--enable-totp", "--fast-kdf"],
        &[("P2PCLI_SYNC_PASSPHRASE", "cli-vault-pass-123")],
    );
    assert_eq!(inited["res"], "initialized");
    assert_eq!(inited["status"]["vault_unlocked"], true);
    assert!(inited["two_fa"]["otpauth_uri"].as_str().unwrap().starts_with("otpauth://totp/"));
    assert_eq!(inited["two_fa"]["recovery_codes"].as_array().unwrap().len(), 8);
}

#[test]
fn daemon_ipc_sync_cli_end_to_end_push_pull_2fa_recovery_and_revoke() {
    let ext = TempDirGuard::new("daemon-ext");
    let anchor_dir = TempDirGuard::new("daemon-anchor");
    let rec_totp_dir = TempDirGuard::new("daemon-rec-totp");
    let rec_code_dir = TempDirGuard::new("daemon-rec-code");
    let replay_dir = TempDirGuard::new("daemon-replay");

    let _g_anchor = DaemonGuard {
        data_dir: anchor_dir.path().to_path_buf(),
    };
    let _g_totp = DaemonGuard {
        data_dir: rec_totp_dir.path().to_path_buf(),
    };
    let _g_rec = DaemonGuard {
        data_dir: rec_code_dir.path().to_path_buf(),
    };
    let _g_replay = DaemonGuard {
        data_dir: replay_dir.path().to_path_buf(),
    };

    let ext_str = ext.path().to_string_lossy().to_string();
    let pass_env = [("P2PCLI_SYNC_PASSPHRASE", "daemon-cli-pass-999")];

    // 1. 启动 Anchor 守护进程并完成模块启用、Init、Backend、Role、Peers 与 Push
    let started = run_cli_json(
        anchor_dir.path(),
        &["daemon", "start", "--no-lan", "--name", "CliAnchor"],
        &[],
    );
    assert_eq!(started["running"], true);

    run_cli_json(anchor_dir.path(), &["module", "enable", "external_sync"], &[]);
    run_cli_json(
        anchor_dir.path(),
        &["sync", "backend", "configure", "folder", "--path", &ext_str],
        &[],
    );
    let init_res = run_cli_json(
        anchor_dir.path(),
        &["sync", "init", "--enable-totp", "--fast-kdf"],
        &pass_env,
    );
    let totp_secret = init_res["two_fa"]["totp_secret_b32"]
        .as_str()
        .unwrap()
        .to_string();
    let recovery_code0 = init_res["two_fa"]["recovery_codes"][0]
        .as_str()
        .unwrap()
        .to_string();

    let role_res = run_cli_json(anchor_dir.path(), &["sync", "role", "set", "anchor"], &[]);
    assert_eq!(role_res["status"]["role"], "anchor");

    let auto_on = run_cli_json(anchor_dir.path(), &["sync", "peers", "auto-allow", "on"], &[]);
    assert_eq!(auto_on["status"]["auto_allow_enrolled_peers"], true);
    let auto_off = run_cli_json(anchor_dir.path(), &["sync", "peers", "auto-allow", "off"], &[]);
    assert_eq!(auto_off["status"]["auto_allow_enrolled_peers"], false);

    let push_res = run_cli_json(anchor_dir.path(), &["sync", "push"], &[]);
    assert_eq!(push_res["res"], "sync_report");
    assert!(push_res["report"]["uploaded_events"].as_u64().unwrap() >= 1);

    // 运行一次 2fa setup 重置密钥，测试独立子命令
    let setup2 = run_cli_json(
        anchor_dir.path(),
        &["sync", "2fa", "setup", "--regenerate-recovery"],
        &[],
    );
    assert_eq!(setup2["res"], "two_fa_setup");
    let totp_secret2 = setup2["setup"]["totp_secret_b32"]
        .as_str()
        .unwrap()
        .to_string();
    let recovery_code_new = setup2["setup"]["recovery_codes"][0]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(totp_secret2, totp_secret);
    assert_ne!(recovery_code_new, recovery_code0);

    let pending = run_cli_json(anchor_dir.path(), &["sync", "2fa", "pending"], &[]);
    assert_eq!(pending["res"], "sas_pending");

    // 2. 启动第二个守护进程模拟 TOTP 恢复设备
    run_cli_json(
        rec_totp_dir.path(),
        &["daemon", "start", "--no-lan", "--name", "CliRecTotp"],
        &[],
    );
    run_cli_json(rec_totp_dir.path(), &["module", "enable", "external_sync"], &[]);
    run_cli_json(
        rec_totp_dir.path(),
        &["sync", "backend", "configure", "folder", "--path", &ext_str],
        &[],
    );
    run_cli_json(rec_totp_dir.path(), &["sync", "pull"], &[]);
    let unlocked = run_cli_json(rec_totp_dir.path(), &["sync", "unlock"], &pass_env);
    assert_eq!(unlocked["status"]["two_fa_pending"], true);

    let valid_code = totp_code_at(&totp_secret2, now_secs()).unwrap();
    let wrong_code = if valid_code == "000000" { "999999" } else { "000000" };
    let bad_totp = run_cli(
        rec_totp_dir.path(),
        &["--json", "sync", "2fa", "verify", wrong_code],
        &[],
    );
    assert!(!bad_totp.status.success());

    let ok_totp = run_cli_json(
        rec_totp_dir.path(),
        &["sync", "2fa", "verify", &valid_code],
        &[],
    );
    assert_eq!(ok_totp["res"], "verified");
    assert_eq!(ok_totp["status"]["vault_unlocked"], true);
    let rec_totp_ep = ok_totp["status"]["local_endpoint_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. 第三个守护进程使用一次性恢复码接管，并验证 Anchor 撤销与重放拦截
    run_cli_json(
        rec_code_dir.path(),
        &["daemon", "start", "--no-lan", "--name", "CliRecCode"],
        &[],
    );
    run_cli_json(rec_code_dir.path(), &["module", "enable", "external_sync"], &[]);
    run_cli_json(
        rec_code_dir.path(),
        &["sync", "backend", "configure", "folder", "--path", &ext_str],
        &[],
    );
    run_cli_json(rec_code_dir.path(), &["sync", "pull"], &[]);
    run_cli_json(rec_code_dir.path(), &["sync", "unlock"], &pass_env);
    let ok_rec = run_cli_json(
        rec_code_dir.path(),
        &["sync", "recovery", "verify", &recovery_code_new],
        &[],
    );
    assert_eq!(ok_rec["res"], "verified");
    assert_eq!(ok_rec["status"]["vault_unlocked"], true);

    // 第四台设备重放同一恢复码必须失败
    run_cli_json(
        replay_dir.path(),
        &["daemon", "start", "--no-lan", "--name", "CliReplay"],
        &[],
    );
    run_cli_json(replay_dir.path(), &["module", "enable", "external_sync"], &[]);
    run_cli_json(
        replay_dir.path(),
        &["sync", "backend", "configure", "folder", "--path", &ext_str],
        &[],
    );
    run_cli_json(replay_dir.path(), &["sync", "pull"], &[]);
    run_cli_json(replay_dir.path(), &["sync", "unlock"], &pass_env);
    let bad_replay = run_cli(
        replay_dir.path(),
        &["--json", "sync", "recovery", "verify", &recovery_code_new],
        &[],
    );
    assert!(!bad_replay.status.success());

    // Anchor 管理白名单并撤销 CliRecTotp，随后禁止再纳入白名单
    let peers_allowed = run_cli_json(
        anchor_dir.path(),
        &["sync", "peers", "allow", &rec_totp_ep],
        &[],
    );
    assert_eq!(peers_allowed["res"], "peers");
    let peers_list = run_cli_json(anchor_dir.path(), &["sync", "peers", "list"], &[]);
    assert_eq!(peers_list["res"], "peers");
    run_cli_json(
        anchor_dir.path(),
        &["sync", "peers", "disallow", &rec_totp_ep],
        &[],
    );

    let revoked = run_cli_json(
        anchor_dir.path(),
        &[
            "sync",
            "2fa",
            "revoke",
            &rec_totp_ep,
            "--reason",
            "cli test revoke",
        ],
        &[],
    );
    assert_eq!(revoked["res"], "revoked");
    assert!(revoked["status"]["revocation_epoch"].as_u64().unwrap() >= 1);

    let allow_revoked = run_cli(
        anchor_dir.path(),
        &["--json", "sync", "peers", "allow", &rec_totp_ep],
        &[],
    );
    assert!(!allow_revoked.status.success());
}
