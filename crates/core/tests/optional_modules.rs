#![cfg(feature = "host")]

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iroh::{EndpointAddr, TransportAddr};
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::modules::{
    ModuleCapabilities, ModuleContext, ModuleDescriptor, ModuleHook, ModuleId, ModulePlatforms, ModuleRuntimeState,
    modules_file_path,
};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::presence::{ModuleProbeAnswer, ask_module_probe, connect as connect_presence};
use serde_json::json;
use tokio::sync::Notify;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-optmod-{tag}-{}-{nanos}",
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

struct TestDelegate;

impl HostDelegate for TestDelegate {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async move { Decision::Deny })
    }

    fn event(&self, _ev: HostEvent) {}
}

struct SpyHook {
    id: ModuleId,
    starts: AtomicUsize,
    stops: AtomicUsize,
    probes: AtomicUsize,
    purges: AtomicUsize,
    task_exits: Arc<AtomicUsize>,
    exit_notify: Arc<Notify>,
    write_cache_file: bool,
}

impl SpyHook {
    fn new(id: ModuleId, write_cache_file: bool) -> Arc<Self> {
        Self {
            id,
            starts: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            probes: AtomicUsize::new(0),
            purges: AtomicUsize::new(0),
            task_exits: Arc::new(AtomicUsize::new(0)),
            exit_notify: Arc::new(Notify::new()),
            write_cache_file,
        }
        .into()
    }
}

struct ExitDrop {
    exits: Arc<AtomicUsize>,
    notify: Arc<Notify>,
}

impl Drop for ExitDrop {
    fn drop(&mut self) {
        self.exits.fetch_add(1, Ordering::AcqRel);
        self.notify.notify_waiters();
    }
}

impl ModuleHook for SpyHook {
    fn on_start(&self, ctx: ModuleContext) -> anyhow::Result<()> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        if self.write_cache_file {
            let dir = ctx.ensure_data_dir()?;
            std::fs::write(dir.join("cache.bin"), b"module-data-1234")?;
        }
        let guard = ExitDrop {
            exits: self.task_exits.clone(),
            notify: self.exit_notify.clone(),
        };
        let token = ctx.token.clone();
        // 派发真实可等待取消令牌的受管后台任务，停用/退出时须立刻唤醒或中止退出
        ctx.spawn(async move {
            let _drop = guard;
            token.cancelled().await;
        });
        Ok(())
    }

    fn on_stop(&self) {
        self.stops.fetch_add(1, Ordering::AcqRel);
    }

    fn on_probe(
        &self,
        peer_id: &str,
        payload: Option<serde_json::Value>,
    ) -> Option<serde_json::Value> {
        self.probes.fetch_add(1, Ordering::AcqRel);
        Some(json!({
            "module": self.id.as_str(),
            "peer": peer_id,
            "echo": payload,
        }))
    }

    fn on_purge(&self) {
        self.purges.fetch_add(1, Ordering::AcqRel);
    }
}

fn descriptor(id: &ModuleId) -> ModuleDescriptor {
    ModuleDescriptor {
        id: id.clone(),
        name: format!("测试插件 {id}"),
        summary: "集成测试用".into(),
        risk_notice: None,
        default_enabled: false,
        platforms: ModulePlatforms { desktop: true, mobile: false },
        capabilities: ModuleCapabilities { background_tasks: true, network_access: false, local_file_read: true },
        version: None,
        permissions: Vec::new(),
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

#[tokio::test(flavor = "multi_thread")]
async fn optional_modules_zero_cost_default_probe_gate_hot_toggle_and_purge() {
    let host_dir = TempDirGuard::new("host");
    let guest_dir = TempDirGuard::new("guest");

    let host = Node::start(
        NodeConfig {
            data_dir: host_dir.path().to_path_buf(),
            device_name: Some("HostBox".into()),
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

    let guest = Node::start(
        NodeConfig {
            data_dir: guest_dir.path().to_path_buf(),
            device_name: Some("GuestBox".into()),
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

    let sync_id: ModuleId = "com.example.sync".parse().unwrap();
    let quota_id: ModuleId = "com.example.quota".parse().unwrap();
    // 注册表开机是空的，没登记过的插件探针一律不可用
    assert!(host.modules().list_modules().is_empty());
    host.modules().register_module(descriptor(&sync_id));
    host.modules().register_module(descriptor(&quota_id));
    let sync_hook = SpyHook::new(sync_id.clone(), true);
    let quota_hook = SpyHook::new(quota_id.clone(), false);
    host.host.modules.register_hook(&sync_id, sync_hook.clone());
    host.host.modules.register_hook(&quota_id, quota_hook.clone());

    // 1. 默认零开关、零触盘、零后台任务、零 hook 调用
    let list = host.modules().list_modules();
    assert_eq!(list.len(), 2);
    for view in &list {
        assert!(!view.enabled);
        assert_eq!(view.state, ModuleRuntimeState::Stopped);
        assert_eq!(view.active_tasks, 0);
        assert!(view.host_running);
        assert!(!view.data_exists);
    }
    assert!(!modules_file_path(host_dir.path()).exists());
    assert!(!host_dir.path().join("modules").exists());
    assert_eq!(sync_hook.starts.load(Ordering::Acquire), 0);
    assert_eq!(quota_hook.starts.load(Ordering::Acquire), 0);

    let host_addr = local_addr(&host);

    // 2. 未配对客户端发送扩展探针 -> 拒答 NotPaired，不触碰 hook
    let pconn_unpaired = connect_presence(&guest.endpoint, host_addr.clone())
        .await
        .unwrap();
    let ans = ask_module_probe(&pconn_unpaired, &sync_id, Some(json!({"v": 1})))
        .await
        .unwrap();
    assert_eq!(ans, Some(ModuleProbeAnswer::NotPaired));
    assert_eq!(sync_hook.probes.load(Ordering::Acquire), 0);
    drop(pconn_unpaired);

    // 3. 配对后（但模块仍关闭）发送扩展探针 -> 明确返回 Disabled，不触碰 hook
    host.host.trust.add(&guest.id(), "GuestBox", "test").unwrap();

    let pconn_paired = connect_presence(&guest.endpoint, host_addr.clone())
        .await
        .unwrap();
    let ans_disabled = ask_module_probe(&pconn_paired, &sync_id, None)
        .await
        .unwrap();
    assert_eq!(ans_disabled, Some(ModuleProbeAnswer::Disabled));
    assert_eq!(sync_hook.probes.load(Ordering::Acquire), 0);
    let not_installed: ModuleId = "com.example.not-installed".parse().unwrap();
    let ans_missing = ask_module_probe(&pconn_paired, &not_installed, None).await.unwrap();
    assert_eq!(ans_missing, Some(ModuleProbeAnswer::Disabled));

    // 4. 仅开启 external_sync：热启动 + 派生受管任务；agent_quota 保持完全静止
    let view = host
        .modules()
        .set_module_enabled_with_ack(&sync_id, true, Some(true))
        .unwrap();
    assert!(view.enabled);
    assert!(view.risk_acknowledged);
    assert_eq!(view.state, ModuleRuntimeState::Running);
    assert_eq!(view.active_tasks, 1);
    assert!(view.data_exists);
    assert!(view.data_bytes > 0);
    assert!(modules_file_path(host_dir.path()).exists());
    assert_eq!(sync_hook.starts.load(Ordering::Acquire), 1);
    assert_eq!(quota_hook.starts.load(Ordering::Acquire), 0);

    // 5. 配对客户端对已启用的模块探针收到 Available 响应，未启用模块仍静默关流
    let ans_enabled = ask_module_probe(
        &pconn_paired,
        &sync_id,
        Some(json!({"hello": "sync"})),
    )
    .await
    .unwrap();
    match ans_enabled {
        Some(ModuleProbeAnswer::Available {
            payload: Some(body),
        }) => {
            assert_eq!(body["module"], "com.example.sync");
            assert_eq!(body["echo"]["hello"], "sync");
            assert!(body["peer"].as_str().is_some_and(|s| !s.is_empty()));
        }
        other => panic!("unexpected probe response: {other:?}"),
    }
    assert_eq!(sync_hook.probes.load(Ordering::Acquire), 1);

    let ans_quota = ask_module_probe(&pconn_paired, &quota_id, None)
        .await
        .unwrap();
    assert_eq!(ans_quota, Some(ModuleProbeAnswer::Disabled));
    assert_eq!(quota_hook.probes.load(Ordering::Acquire), 0);

    // 6. 热停用后立即取消任务并收紧探针入口
    let stopped_view = host
        .modules()
        .set_module_enabled(&sync_id, false)
        .unwrap();
    assert!(!stopped_view.enabled);
    assert_eq!(stopped_view.state, ModuleRuntimeState::Stopped);
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(host.modules().get_module(&sync_id).unwrap().active_tasks, 0);
    assert_eq!(sync_hook.stops.load(Ordering::Acquire), 1);

    let ans_after_disable = ask_module_probe(&pconn_paired, &sync_id, None)
        .await
        .unwrap();
    assert_eq!(ans_after_disable, Some(ModuleProbeAnswer::Disabled));
    assert_eq!(sync_hook.probes.load(Ordering::Acquire), 1);

    // 7. 重启后再 purge：停止任务、回调 on_purge、删除模块数据目录并清空 risk_acknowledged
    host.modules()
        .set_module_enabled_with_ack(&sync_id, true, Some(true))
        .unwrap();
    let purged = host
        .modules()
        .purge_module_data(&sync_id)
        .unwrap();
    assert!(!purged.enabled);
    assert!(!purged.risk_acknowledged);
    assert!(!purged.data_exists);
    assert_eq!(purged.data_bytes, 0);
    assert_eq!(sync_hook.purges.load(Ordering::Acquire), 1);
    assert!(!host_dir.path().join("modules").join("com.example.sync").exists());

    // 8. 开启 agent_quota 后测试 Node::shutdown 自动收尾全部运行中子模块
    host.modules()
        .set_module_enabled_with_ack(&quota_id, true, Some(true))
        .unwrap();
    assert_eq!(quota_hook.starts.load(Ordering::Acquire), 1);

    drop(pconn_paired);
    guest.shutdown().await;
    host.shutdown().await;

    assert_eq!(quota_hook.stops.load(Ordering::Acquire), 1);
    assert_eq!(quota_hook.task_exits.load(Ordering::Acquire), 1);
    assert_eq!(sync_hook.task_exits.load(Ordering::Acquire), 2);
    assert_eq!(host.modules().get_module(&quota_id).unwrap().state, ModuleRuntimeState::Stopped);
    assert_eq!(host.modules().get_module(&quota_id).unwrap().active_tasks, 0);
}
