#![cfg(feature = "host")]

//! 插件后端接口：经 dispatch 走一遍，看结果的样子、权限顺序、存储。都在本机离线节点上跑，不连别的设备。

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use p2pcli_core::control::decode_output;
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::modules::ModuleId;
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::plugin_api::{
    BackupSnapshot, BackupTrustedDevice, Call, CallError, Caller, ErrorCode, Event, Gate, GateFuture, GrantPolicy, ImportSummary,
    Permission, Verdict, dispatch,
};
use serde_json::json;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("p2pcli-plugin-api-{tag}-{}-{nanos}", std::process::id()));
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

struct TestDelegate;

impl HostDelegate for TestDelegate {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async move { Decision::Deny })
    }

    fn event(&self, _ev: HostEvent) {}
}

/// 记被问了几次，按设定放行或拒绝
struct TestGate {
    asked: AtomicUsize,
    verdict: Verdict,
}

impl TestGate {
    fn new(verdict: Verdict) -> Self {
        Self { asked: AtomicUsize::new(0), verdict }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

impl Gate for TestGate {
    fn check<'a>(&'a self, _caller: &'a Caller, _call: &'a Call) -> GateFuture<'a> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let verdict = self.verdict.clone();
        Box::pin(async move { verdict })
    }
}

/// 数据目录放在 `dir/data`：测试读写的文件放在 `dir` 下，在数据目录外面（插件碰不到数据目录）
async fn start_node(dir: &Path) -> Arc<Node> {
    Node::start(
        NodeConfig {
            data_dir: dir.join("data"),
            device_name: Some("PluginBox".into()),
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

fn caller(declared: Vec<Permission>) -> Caller {
    Caller { plugin: ModuleId::new("com.example.plugin").unwrap(), declared }
}

/// 办一次调用，连同过程中推出来的事件一起返回
async fn call(node: &Arc<Node>, gate: &dyn Gate, caller: &Caller, call: Call) -> (Result<serde_json::Value, CallError>, Vec<Event>) {
    let mut seen = Vec::new();
    let mut events = |e: Event| seen.push(e);
    let result = dispatch(node, gate, caller, call, &mut events).await;
    (result, seen)
}

#[tokio::test]
async fn devices_list_puts_local_first_and_hides_internal_fields() {
    let dir = TempDirGuard::new("devices");
    let node = start_node(dir.path()).await;
    let peer = iroh::SecretKey::generate().public();
    node.host.trust.add(&peer, "PeerBox", "linux").unwrap();

    let gate = TestGate::new(Verdict::Allow);
    let (result, events) = call(&node, &gate, &caller(vec![Permission::DevicesRead]), Call::DevicesList).await;
    let list = result.unwrap();
    assert!(events.is_empty());
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");

    let local = &list[0];
    assert_eq!(local["id"], json!(node.id().to_string()));
    assert_eq!(local["name"], json!("PluginBox"));
    assert_eq!(local["local"], json!(true));
    assert_eq!(local["status"], json!("online"));

    let other = &list[1];
    assert_eq!(
        other,
        &json!({ "id": peer.to_string(), "name": "PeerBox", "platform": "linux", "status": "unknown", "local": false })
    );
    // 内部字段（路径、局域网、配对）不出现
    for key in ["endpoint_id", "path", "lan", "paired", "state"] {
        assert!(other.get(key).is_none(), "{key}");
    }
}

#[tokio::test]
async fn undeclared_permission_is_rejected_without_asking_the_gate() {
    let dir = TempDirGuard::new("undeclared");
    let node = start_node(dir.path()).await;
    let gate = TestGate::new(Verdict::Allow);
    let exec = Call::Exec { device: node.id().to_string(), command: "true".into(), cwd: None, timeout_secs: None };
    let (result, events) = call(&node, &gate, &caller(vec![Permission::FsRead]), exec).await;
    assert_eq!(result.unwrap_err().code, ErrorCode::NotDeclared);
    assert!(events.is_empty());
    assert_eq!(gate.asked(), 0);
}

#[tokio::test]
async fn unknown_device_is_no_such_device() {
    let dir = TempDirGuard::new("nodevice");
    let node = start_node(dir.path()).await;
    let gate = TestGate::new(Verdict::Allow);
    let stranger = iroh::SecretKey::generate().public().to_string();
    // 只写公钥开头几位也不算：不模糊匹配
    let peer = iroh::SecretKey::generate().public();
    node.host.trust.add(&peer, "PeerBox", "linux").unwrap();
    for device in [stranger, peer.to_string()[..10].to_string(), "PeerBox".to_string()] {
        let read = Call::FsRead { device, path: "/tmp/x".into() };
        let (result, _) = call(&node, &gate, &caller(vec![Permission::FsRead]), read).await;
        assert_eq!(result.unwrap_err().code, ErrorCode::NoSuchDevice);
    }
    assert_eq!(gate.asked(), 0);
}

#[tokio::test]
async fn denied_calls_have_no_side_effects() {
    let dir = TempDirGuard::new("denied");
    let node = start_node(dir.path()).await;
    let peer = iroh::SecretKey::generate().public();
    node.host.trust.add(&peer, "PeerBox", "linux").unwrap();
    let file = dir.path().join("hello.txt");
    std::fs::write(&file, "hi").unwrap();

    let gate = TestGate::new(Verdict::Deny("主人拒绝了".into()));
    let who = caller(vec![Permission::Transfer, Permission::Exec, Permission::Storage, Permission::FsWrite]);
    let calls = [
        Call::FilesSend { device: peer.to_string(), paths: vec![file.display().to_string()], to: None },
        Call::FilesPull { device: peer.to_string(), paths: vec!["/tmp/x".into()] },
        Call::Exec { device: peer.to_string(), command: "true".into(), cwd: None, timeout_secs: None },
        Call::StorageSet { key: "k".into(), value: json!(1) },
        Call::FsWrite { device: node.id().to_string(), path: dir.path().join("new.txt").display().to_string(), text: "x".into() },
    ];
    let count = calls.len();
    for c in calls {
        let (result, events) = call(&node, &gate, &who, c).await;
        assert_eq!(result.unwrap_err(), CallError::new(ErrorCode::Denied, "主人拒绝了"));
        // 没去连设备
        assert!(events.is_empty(), "{events:?}");
    }
    assert_eq!(gate.asked(), count);
    // 没起传输、没写插件数据、没写文件
    assert!(node.files.transfers().is_empty());
    assert!(!node.host.modules.module_data_dir(&who.plugin).exists());
    assert!(!dir.path().join("new.txt").exists());
}

#[tokio::test]
async fn storage_round_trip() {
    let dir = TempDirGuard::new("storage");
    let node = start_node(dir.path()).await;
    let gate = TestGate::new(Verdict::Allow);
    let who = caller(vec![Permission::Storage]);

    let (got, _) = call(&node, &gate, &who, Call::StorageGet { key: "a".into() }).await;
    assert_eq!(got.unwrap(), json!(null));
    let (set, _) = call(&node, &gate, &who, Call::StorageSet { key: "b".into(), value: json!({ "n": 1 }) }).await;
    assert_eq!(set.unwrap(), json!(null));
    let (set, _) = call(&node, &gate, &who, Call::StorageSet { key: "a".into(), value: json!([1, "two"]) }).await;
    assert_eq!(set.unwrap(), json!(null));
    let (got, _) = call(&node, &gate, &who, Call::StorageGet { key: "a".into() }).await;
    assert_eq!(got.unwrap(), json!([1, "two"]));
    let (keys, _) = call(&node, &gate, &who, Call::StorageKeys).await;
    assert_eq!(keys.unwrap(), json!(["a", "b"]));
    let (deleted, _) = call(&node, &gate, &who, Call::StorageDelete { key: "a".into() }).await;
    assert_eq!(deleted.unwrap(), json!(true));
    let (deleted, _) = call(&node, &gate, &who, Call::StorageDelete { key: "a".into() }).await;
    assert_eq!(deleted.unwrap(), json!(false));
    let (keys, _) = call(&node, &gate, &who, Call::StorageKeys).await;
    assert_eq!(keys.unwrap(), json!(["b"]));
    // 存在插件自己的数据目录里
    assert!(node.host.modules.module_data_dir(&who.plugin).join("storage.json").exists());
}

#[tokio::test]
async fn local_files_can_be_written_read_and_edited() {
    let dir = TempDirGuard::new("localfs");
    let node = start_node(dir.path()).await;
    let gate = TestGate::new(Verdict::Allow);
    let who = caller(vec![Permission::FsRead, Permission::FsWrite, Permission::Exec]);
    let me = node.id().to_string();
    let path = dir.path().join("note.txt").display().to_string();

    let (saved, _) = call(&node, &gate, &who, Call::FsWrite { device: me.clone(), path: path.clone(), text: "a\nb\n".into() }).await;
    assert_eq!(saved.unwrap()["replaced"], json!(0));
    let edit = Call::FsEdit { device: me.clone(), path: path.clone(), old: "b".into(), new: "c".into(), all: false };
    let (saved, _) = call(&node, &gate, &who, edit).await;
    assert_eq!(saved.unwrap()["replaced"], json!(1));
    let (read, _) = call(&node, &gate, &who, Call::FsRead { device: me.clone(), path: path.clone() }).await;
    let read = read.unwrap();
    assert_eq!(read["text"], json!("a\nc\n"));
    assert_eq!(read["size"], json!(4));

    // 原文找不到、原文为空是参数不对
    let missing = Call::FsEdit { device: me.clone(), path: path.clone(), old: "zzz".into(), new: "y".into(), all: false };
    assert_eq!(call(&node, &gate, &who, missing).await.0.unwrap_err().code, ErrorCode::InvalidArgument);
    let empty = Call::FsEdit { device: me.clone(), path: path.clone(), old: "".into(), new: "y".into(), all: false };
    assert_eq!(call(&node, &gate, &who, empty).await.0.unwrap_err().code, ErrorCode::InvalidArgument);

    // P2PCLI 自己的数据目录碰不到，问 Gate 之前就拒掉
    let asked = gate.asked();
    let data = node.host.modules.data_dir().to_path_buf();
    std::fs::write(data.join("probe.json"), "{}").unwrap();
    for c in [
        Call::FsRead { device: me.clone(), path: data.join("probe.json").display().to_string() },
        Call::FsList { device: me.clone(), path: data.display().to_string() },
        Call::FsWrite { device: me.clone(), path: data.join("trusted.json").display().to_string(), text: "{}".into() },
        Call::FsRead { device: me.clone(), path: dir.path().join("data/../data/probe.json").display().to_string() },
    ] {
        assert_eq!(call(&node, &gate, &who, c).await.0.unwrap_err().code, ErrorCode::Denied);
    }
    assert_eq!(gate.asked(), asked);
    assert_eq!(std::fs::read_to_string(data.join("probe.json")).unwrap(), "{}");

    // 本机不能传文件、截屏，问 Gate 之前就拒掉
    let who = caller(vec![Permission::Transfer, Permission::Screenshot]);
    let calls = [
        Call::FilesSend { device: me.clone(), paths: vec![path.clone()], to: None },
        Call::FilesPull { device: me.clone(), paths: vec![path.clone()] },
        Call::ScreenCapture { device: me, display: None, max_width: None },
    ];
    for c in calls {
        assert_eq!(call(&node, &gate, &who, c).await.0.unwrap_err().code, ErrorCode::InvalidArgument);
    }
    assert_eq!(gate.asked(), asked);
}

/// 在本机跑的命令：输出两路分开、退出码照实回
fn local_exec(node: &Node, command: &str, cwd: Option<String>, timeout_secs: Option<u64>) -> Call {
    Call::Exec { device: node.id().to_string(), command: command.into(), cwd, timeout_secs }
}

fn joined(events: &[Event], stderr: bool) -> String {
    let mut out = Vec::new();
    for e in events {
        match e {
            Event::Stdout { data } if !stderr => out.extend(decode_output(data)),
            Event::Stderr { data } if stderr => out.extend(decode_output(data)),
            _ => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[tokio::test]
async fn local_exec_streams_output_and_exit_code() {
    let dir = TempDirGuard::new("localexec");
    let node = start_node(dir.path()).await;
    let gate = TestGate::new(Verdict::Allow);
    let who = caller(vec![Permission::Exec]);

    let command = if cfg!(windows) {
        "Write-Output out1; [Console]::Error.WriteLine('err1'); exit 3"
    } else {
        "echo out1; echo err1 1>&2; exit 3"
    };
    let (result, events) = call(&node, &gate, &who, local_exec(&node, command, None, None)).await;
    assert_eq!(result.unwrap(), json!({ "code": 3, "signal": null, "timed_out": false }));
    assert!(joined(&events, false).contains("out1"), "{events:?}");
    assert!(joined(&events, true).contains("err1"), "{events:?}");
    // 和别的设备一样要问 Gate
    assert_eq!(gate.asked(), 1);

    // 相对目录从用户目录算起，绝对目录原样用
    let pwd = if cfg!(windows) { "(Get-Location).Path" } else { "pwd -P" };
    let cwd = dir.path().canonicalize().unwrap();
    let (result, events) = call(&node, &gate, &who, local_exec(&node, pwd, Some(cwd.display().to_string()), None)).await;
    assert_eq!(result.unwrap()["code"], json!(0));
    // 外壳的配置文件可能也往外打字，取最后一行
    let out = joined(&events, false);
    let printed = PathBuf::from(out.lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or_default());
    assert_eq!(printed.canonicalize().unwrap(), cwd);

    // 工作目录不存在、命令是空的：报错，不起进程
    let missing = dir.path().join("nope").display().to_string();
    let err = call(&node, &gate, &who, local_exec(&node, "echo hi", Some(missing), None)).await.0.unwrap_err();
    assert_eq!(err.code, ErrorCode::Failed);
    assert!(err.message.contains("工作目录不存在"), "{err:?}");
    let err = call(&node, &gate, &who, local_exec(&node, "  ", None, None)).await.0.unwrap_err();
    assert!(err.message.contains("没写要跑的命令"), "{err:?}");
}

#[tokio::test]
async fn local_exec_times_out() {
    let dir = TempDirGuard::new("localexec-timeout");
    let node = start_node(dir.path()).await;
    let gate = TestGate::new(Verdict::Allow);
    let sleep = if cfg!(windows) { "Start-Sleep -Seconds 30" } else { "sleep 30" };
    let started = Instant::now();
    let (result, _) = call(&node, &gate, &caller(vec![Permission::Exec]), local_exec(&node, sleep, None, Some(1))).await;
    assert_eq!(result.unwrap()["timed_out"], json!(true));
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
}

#[tokio::test]
async fn dropping_local_exec_kills_the_command() {
    let dir = TempDirGuard::new("localexec-cancel");
    let node = start_node(dir.path()).await;
    let gate = TestGate::new(Verdict::Allow);
    let marker = dir.path().join("marker.txt");
    // 先报一声，再等三秒写标记文件：被取消了就不会写出来
    let command = if cfg!(windows) {
        format!("Write-Output started; Start-Sleep -Seconds 3; Set-Content -Path '{}' -Value x", marker.display())
    } else {
        format!("echo started; sleep 3; echo x > '{}'", marker.display())
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut events = move |e: Event| {
        let _ = tx.send(e);
    };
    let who = caller(vec![Permission::Exec]);
    let running = dispatch(&node, &gate, &who, local_exec(&node, &command, None, None), &mut events);
    tokio::time::timeout(Duration::from_secs(60), async {
        tokio::select! {
            result = running => panic!("命令不该自己结束：{result:?}"),
            first = rx.recv() => assert!(matches!(first, Some(Event::Stdout { .. })), "{first:?}"),
        }
    })
    .await
    .expect("等命令开始输出超时");
    // 上面的 select 结束时调用的 future 已经丢掉了：命令应该被结束，标记文件不会出现
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(!marker.exists(), "取消以后命令还在跑");
}

/// 照桌面端的规矩放行：声明了就给、安装时同意过的直接过，要弹窗的才算“问了一次”
struct PolicyGate {
    asked: AtomicUsize,
    verdict: Verdict,
}

impl Gate for PolicyGate {
    fn check<'a>(&'a self, _caller: &'a Caller, call: &'a Call) -> GateFuture<'a> {
        let verdict = match call.permission().policy() {
            GrantPolicy::Automatic | GrantPolicy::AtInstall => Verdict::Allow,
            GrantPolicy::FirstUsePerDevice | GrantPolicy::EveryTime => {
                self.asked.fetch_add(1, Ordering::SeqCst);
                self.verdict.clone()
            }
        };
        Box::pin(async move { verdict })
    }
}

#[tokio::test]
async fn backup_export_and_import() {
    let dir = TempDirGuard::new("backup");
    let node = start_node(dir.path()).await;
    let me = node.id().to_string();
    let known = iroh::SecretKey::generate().public();
    node.host.trust.add(&known, "KnownBox", "linux").unwrap();
    let who = caller(vec![Permission::BackupExport, Permission::BackupImport]);

    // 导出：安装时同意过就给，不弹窗
    let allow = PolicyGate { asked: AtomicUsize::new(0), verdict: Verdict::Allow };
    let (result, events) = call(&node, &allow, &who, Call::BackupExport).await;
    let exported = result.unwrap();
    assert!(events.is_empty());
    assert_eq!(allow.asked.load(Ordering::SeqCst), 0);
    assert_eq!(exported["format"], json!("p2pcli-backup"));
    assert_eq!(exported["version"], json!(1));
    assert_eq!(exported["source"]["id"], json!(me));
    assert_eq!(exported["source"]["name"], json!("PluginBox"));
    assert_eq!(exported["trusted"][0]["id"], json!(known.to_string()));
    assert!(exported["recent"].as_array().unwrap().is_empty());

    // 要导入的：一台新设备（受信）、本机自己（跳过）、一个中继
    let fresh = iroh::SecretKey::generate().public();
    let mut snapshot: BackupSnapshot = serde_json::from_value(exported).unwrap();
    snapshot.trusted.push(BackupTrustedDevice { id: fresh.to_string(), name: "FreshBox".into(), platform: "windows".into(), added_at: 0 });
    snapshot.trusted.push(BackupTrustedDevice { id: me.clone(), name: "PluginBox".into(), platform: String::new(), added_at: 0 });
    snapshot.relays.entries = serde_json::from_value(json!([{ "url": "https://relay.example.com", "token": "t" }])).unwrap();
    let import = || Call::BackupImport { snapshot: Box::new(snapshot.clone()) };

    // 没声明导入权限：不问、不改
    let (result, _) = call(&node, &allow, &caller(vec![Permission::BackupExport]), import()).await;
    assert_eq!(result.unwrap_err().code, ErrorCode::NotDeclared);
    assert_eq!(allow.asked.load(Ordering::SeqCst), 0);

    // 格式不对：问用户之前就拒掉
    let mut bad = snapshot.clone();
    bad.format = "zip".into();
    let (result, _) = call(&node, &allow, &who, Call::BackupImport { snapshot: Box::new(bad) }).await;
    assert_eq!(result.unwrap_err().code, ErrorCode::InvalidArgument);
    assert_eq!(allow.asked.load(Ordering::SeqCst), 0);

    // 用户拒绝：什么都没加
    let deny = PolicyGate { asked: AtomicUsize::new(0), verdict: Verdict::Deny("不要".into()) };
    let (result, _) = call(&node, &deny, &who, import()).await;
    assert_eq!(result.unwrap_err().code, ErrorCode::Denied);
    assert_eq!(deny.asked.load(Ordering::SeqCst), 1);
    assert!(!node.host.trust.contains(&fresh));

    // 同意：每次都问；新设备受信了，本机自己跳过；测试节点改不了中继设置，中继不算
    let (result, _) = call(&node, &allow, &who, import()).await;
    let summary: ImportSummary = serde_json::from_value(result.unwrap()).unwrap();
    assert_eq!(allow.asked.load(Ordering::SeqCst), 1);
    assert_eq!(summary, ImportSummary { trusted_added: 1, skipped_self: 1, ..Default::default() });
    assert!(node.host.trust.contains(&fresh));
    assert_eq!(node.host.trust.get(&known.to_string()).unwrap().name, "KnownBox");
    assert!(node.relay_pool().entries.is_empty());

    // 再导一遍：还是要问，但什么都不加
    let (result, _) = call(&node, &allow, &who, import()).await;
    let again: ImportSummary = serde_json::from_value(result.unwrap()).unwrap();
    assert_eq!(allow.asked.load(Ordering::SeqCst), 2);
    assert_eq!(again, ImportSummary { skipped_self: 1, ..Default::default() });
}
