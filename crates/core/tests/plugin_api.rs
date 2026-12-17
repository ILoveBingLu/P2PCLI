#![cfg(feature = "host")]

//! 插件后端接口：经 dispatch 走一遍，看结果的样子、权限顺序、存储。都在本机离线节点上跑，不连别的设备。

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::modules::ModuleId;
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::plugin_api::{Call, CallError, Caller, ErrorCode, Event, Gate, GateFuture, Permission, Verdict, dispatch};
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

async fn start_node(dir: &Path) -> Arc<Node> {
    Node::start(
        NodeConfig {
            data_dir: dir.to_path_buf(),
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
async fn call(node: &Arc<Node>, gate: &TestGate, caller: &Caller, call: Call) -> (Result<serde_json::Value, CallError>, Vec<Event>) {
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

    // 不能在本机跑命令，问 Gate 之前就拒掉
    let asked = gate.asked();
    let exec = Call::Exec { device: me, command: "true".into(), cwd: None, timeout_secs: None };
    assert_eq!(call(&node, &gate, &who, exec).await.0.unwrap_err().code, ErrorCode::InvalidArgument);
    assert_eq!(gate.asked(), asked);
}
