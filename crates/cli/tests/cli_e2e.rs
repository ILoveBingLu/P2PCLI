//! 纯命令行 `p2pcli` 端到端集成测试（仅在隔离临时目录与本地回环跑，不触碰宿主机配置或真实设备）。

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use p2pcli_core::headless::{ApprovePolicy, HeadlessDelegate};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::ticket::build_connect_ticket;
use serde_json::Value;

fn p2pcli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_p2pcli")
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "p2pcli-cli-e2e-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

async fn run_cli(data_dir: &Path, args: &[&str]) -> Output {
    let bin = p2pcli_bin();
    let dir = data_dir.to_path_buf();
    let owned_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    tokio::task::spawn_blocking(move || {
        Command::new(bin)
            .arg("--data-dir")
            .arg(dir)
            .args(&owned_args)
            .output()
            .expect("failed to execute p2pcli binary")
    })
    .await
    .expect("spawn_blocking failed")
}

async fn run_cli_json(data_dir: &Path, args: &[&str]) -> Value {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    let out = run_cli(data_dir, &full).await;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "p2pcli {:?} failed ({:?}):\nstdout: {stdout}\nstderr: {stderr}",
        full,
        out.status.code()
    );
    serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("invalid JSON from {:?}: {e}\nstdout: {stdout}\nstderr: {stderr}", full)
    })
}

async fn start_loopback_host(tag: &str, name: &str) -> (Arc<Node>, PathBuf) {
    let dir = temp_dir(tag);
    let cfg = NodeConfig {
        data_dir: dir.clone(),
        device_name: Some(name.into()),
        offline: true,
        lan: false,
        lan_visible: false,
        bind_ip: Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        ..Default::default()
    };
    let node = Node::start(cfg, Arc::new(HeadlessDelegate::new(ApprovePolicy::Deny)))
        .await
        .expect("start loopback host node");
    (node, dir)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn daemon_lifecycle_first_time_connect_standalone_and_mcp_e2e() {
    tokio::time::timeout(Duration::from_secs(120), run_e2e_inner())
        .await
        .expect("cli_e2e timed out after 120s");
}

async fn run_e2e_inner() {
    eprintln!("[cli_e2e] 1. starting loopback host node");
    let (host, host_dir) = start_loopback_host("host", "LoopHost").await;
    let host_pw = host.host.password();
    let addr = host.endpoint.addr();
    let ips: Vec<String> = addr.ip_addrs().map(|a| a.to_string()).collect();
    assert!(!ips.is_empty(), "loopback host must have local socket addr");
    let host_addr_target = format!("{}@{}", addr.id, ips.join(","));
    let host_ticket = build_connect_ticket(&addr, &[], Some(&host.me.name), Some(&host_pw));

    eprintln!("[cli_e2e] 2. testing daemon start/status/info/password/config/ports");
    let client_dir = temp_dir("daemon-client");
    let _guard = DaemonGuard {
        data_dir: client_dir.clone(),
    };

    let started = run_cli_json(
        &client_dir,
        &["daemon", "start", "--no-lan", "--name", "DaemonCli"],
    )
    .await;
    assert_eq!(started["running"], true);
    assert_eq!(started["mode"], "daemon");

    let status = run_cli_json(&client_dir, &["daemon", "status"]).await;
    assert_eq!(status["running"], true);
    assert_eq!(status["mode"], "daemon");

    let info = run_cli_json(&client_dir, &["info", "--show-password", "--pair-link"]).await;
    assert_eq!(info["name"], "DaemonCli");
    assert!(info["password"].as_str().is_some());
    assert!(info["pair_link"].as_str().unwrap().starts_with("p2pcli://pair?"));

    let pw = run_cli_json(&client_dir, &["password", "set", "cli_custom_pw", "--fix"]).await;
    assert_eq!(pw["password"], "cli_custom_pw");
    assert_eq!(pw["fixed"], true);

    let _ = run_cli_json(&client_dir, &["config", "set", "device_name", "RenamedCli"]).await;
    let got = run_cli_json(&client_dir, &["config", "get", "device_name"]).await;
    assert_eq!(got["value"], "RenamedCli");
    let _ = run_cli_json(&client_dir, &["config", "unset", "device_name"]).await;

    let ports = run_cli_json(&client_dir, &["ports", "local"]).await;
    assert!(ports.is_array());

    eprintln!("[cli_e2e] 3. testing first-time connect, exec, write/edit/cat, send/pull");
    let connected = run_cli_json(&client_dir, &["connect", &host_ticket, "--mutual"]).await;
    assert_eq!(connected["name"], "LoopHost");
    assert_eq!(connected["mutual"], true);

    let devices = run_cli_json(&client_dir, &["devices"]).await;
    assert!(
        devices
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["endpoint_id"] == host.id().to_string())
    );

    let exec_res = run_cli_json(&client_dir, &["exec", "LoopHost", "--", "echo cli-first-ok"]).await;
    assert_eq!(exec_res["code"], 0);
    assert!(exec_res["stdout"].as_str().unwrap().contains("cli-first-ok"));

    let scratch_file = host_dir.join("remote-note.txt");
    let scratch_path = scratch_file.to_string_lossy().to_string();
    let dir_write = client_dir.clone();
    let scratch_write = scratch_path.clone();
    let write_out = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(p2pcli_bin())
            .arg("--data-dir")
            .arg(&dir_write)
            .args(["--json", "write", "LoopHost", &scratch_write])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"line one\nline two\n")
            .unwrap();
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap();
    assert!(
        write_out.status.success(),
        "{}",
        String::from_utf8_lossy(&write_out.stderr)
    );

    let edit_res = run_cli_json(
        &client_dir,
        &[
            "edit",
            "LoopHost",
            &scratch_path,
            "--old",
            "line two",
            "--new",
            "line TWO updated",
        ],
    )
    .await;
    assert_eq!(edit_res["replaced"], 1);

    let cat_res = run_cli_json(&client_dir, &["cat", "LoopHost", &scratch_path]).await;
    assert!(cat_res["text"].as_str().unwrap().contains("line TWO updated"));

    let local_src = temp_dir("send-src");
    let local_file = local_src.join("payload.txt");
    std::fs::write(&local_file, "cli-transfer-bytes").unwrap();
    let remote_dest = host_dir.join("recv-dir");
    let send_res = run_cli_json(
        &client_dir,
        &[
            "send",
            "LoopHost",
            local_file.to_str().unwrap(),
            "--to",
            remote_dest.to_str().unwrap(),
        ],
    )
    .await;
    assert_eq!(send_res["state"], "done");
    assert_eq!(
        std::fs::read_to_string(remote_dest.join("payload.txt")).unwrap(),
        "cli-transfer-bytes"
    );

    let pull_dest = temp_dir("pull-dest");
    let pull_res = run_cli_json(
        &client_dir,
        &[
            "pull",
            "LoopHost",
            remote_dest.join("payload.txt").to_str().unwrap(),
            "--to",
            pull_dest.to_str().unwrap(),
        ],
    )
    .await;
    assert_eq!(pull_res["state"], "done");
    assert_eq!(
        std::fs::read_to_string(pull_dest.join("payload.txt")).unwrap(),
        "cli-transfer-bytes"
    );
    let _ = std::fs::remove_dir_all(&local_src);
    let _ = std::fs::remove_dir_all(&pull_dest);

    let term_out = run_cli(&client_dir, &["--json", "term", "list", "LoopHost"]).await;
    let term_val: Value = serde_json::from_slice(&term_out.stdout).expect("term list must output JSON");
    if term_out.status.success() {
        assert!(term_val.is_array(), "{term_val}");
    } else {
        let msg = term_val["error"].as_str().unwrap_or("");
        assert!(
            msg.contains("tmux") || msg.contains("psmux"),
            "unexpected term list error: {term_val}"
        );
    }

    let conflict = run_cli(&client_dir, &["--standalone", "devices"]).await;
    assert!(!conflict.status.success());

    eprintln!("[cli_e2e] 4. testing daemon stop and pure standalone mode");
    let stopped = run_cli_json(&client_dir, &["daemon", "stop"]).await;
    assert_eq!(stopped["stopped"], true);

    let status_after = run_cli_json(&client_dir, &["daemon", "status"]).await;
    assert_eq!(status_after["running"], false);

    let standalone_dir = temp_dir("standalone");
    let one_shot = run_cli_json(
        &standalone_dir,
        &[
            "--standalone",
            "exec",
            &host_addr_target,
            "-p",
            &host_pw,
            "--",
            "echo standalone-exec-ok",
        ],
    )
    .await;
    assert_eq!(one_shot["code"], 0);
    assert!(
        one_shot["stdout"]
            .as_str()
            .unwrap()
            .contains("standalone-exec-ok")
    );

    let s_conn = run_cli_json(
        &standalone_dir,
        &["connect", &host_addr_target, "-p", &host_pw],
    )
    .await;
    assert_eq!(s_conn["name"], "LoopHost");

    eprintln!("[cli_e2e] 5. testing MCP stdio tool list");
    let mcp_dir = standalone_dir.clone();
    let mcp_out = tokio::task::spawn_blocking(move || {
        let mut mcp_child = Command::new(p2pcli_bin())
            .arg("--data-dir")
            .arg(&mcp_dir)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = mcp_child.stdin.take().unwrap();
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#
            )
            .unwrap();
            writeln!(
                stdin,
                r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
            )
            .unwrap();
            stdin.flush().unwrap();
        }
        mcp_child.wait_with_output().unwrap()
    })
    .await
    .unwrap();
    assert!(mcp_out.status.success());
    let mut reader = BufReader::new(&mcp_out.stdout[..]);
    let mut line1 = String::new();
    let mut line2 = String::new();
    reader.read_line(&mut line1).unwrap();
    reader.read_line(&mut line2).unwrap();
    let init_resp: Value = serde_json::from_str(&line1).unwrap();
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "p2pcli");
    let tools_resp: Value = serde_json::from_str(&line2).unwrap();
    let tool_names: Vec<&str> = tools_resp["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "p2p_connect",
        "p2p_info",
        "p2p_devices",
        "p2p_exec",
        "p2p_ports",
        "p2p_diag",
    ] {
        assert!(
            tool_names.contains(&expected),
            "missing MCP tool {expected}: {tool_names:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&standalone_dir);
    host.shutdown().await;
    let _ = std::fs::remove_dir_all(&host_dir);
    eprintln!("[cli_e2e] done");
}
