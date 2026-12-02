//! 日常微摩擦（一）端到端测试：不依赖外网和牵线服务器，走本地回环验证：
//! 1. 自包含连接票据直连
//! 2. `start_put_with_remote` / `start_pull_with_remote` 并发分段传输及 `overwrite = false` 不覆盖
//! 3. `SMART_DROP_V1`、`ResolveDropTarget` 与 `SetClipboardFiles` 协议往返
#![cfg(feature = "host")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use p2pcli_core::drop_target::DropTargetSource;
use p2pcli_core::files::{Direction, TransferState};
use p2pcli_core::host::{BoxFuture, Decision, FileRequest, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::ticket::{build_connect_ticket, is_connect_ticket, parse_connect_ticket};

struct AllowDelegate;

impl HostDelegate for AllowDelegate {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Allow { trust: true } })
    }
    fn event(&self, _ev: HostEvent) {}
    fn approve_files(&self, _req: FileRequest) -> BoxFuture<bool> {
        Box::pin(async { false })
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("p2pcli-df-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn wait_transfer(node: &Node, id: &str) -> p2pcli_core::files::Transfer {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(t) = node.files.transfer(id)
                && t.finished()
            {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("等待传输超时")
}

#[tokio::test(flavor = "multi_thread")]
async fn ticket_connect_multilane_put_pull_and_smart_drop() {
    let host_dir = temp_dir("host");
    let guest_dir = temp_dir("guest");
    let delegate: Arc<dyn HostDelegate> = Arc::new(AllowDelegate);
    let host = Node::start(
        NodeConfig {
            data_dir: host_dir.clone(),
            device_name: Some("被连端".into()),
            offline: true,
            ..Default::default()
        },
        delegate.clone(),
    )
    .await
    .unwrap();
    let guest = Node::start(
        NodeConfig {
            data_dir: guest_dir.clone(),
            device_name: Some("控制端".into()),
            offline: true,
            ..Default::default()
        },
        Arc::new(AllowDelegate),
    )
    .await
    .unwrap();
    host.host.set_password("secret99");

    // 1. 生成自包含连接票据（不含明文密码 & 带本地回环地址）并连接
    let bare_ticket = host.connect_ticket(false).await.unwrap();
    assert!(is_connect_ticket(&bare_ticket));
    let parsed_bare = parse_connect_ticket(&bare_ticket).unwrap();
    assert_eq!(parsed_bare.endpoint_id, host.id());
    assert_eq!(parsed_bare.name.as_deref(), Some("被连端"));
    assert!(parsed_bare.password.is_none());

    let local_ips: Vec<iroh::TransportAddr> = host
        .endpoint
        .bound_sockets()
        .into_iter()
        .filter(|s| s.is_ipv4())
        .map(|s| iroh::TransportAddr::Ip(std::net::SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), s.port())))
        .collect();
    let loopback_addr = iroh::EndpointAddr::from_parts(host.id(), local_ips);
    let loopback_ticket = build_connect_ticket(&loopback_addr, &[], Some("被连端"), None);
    let remote = Arc::new(
        guest
            .connect_ticket_str(&loopback_ticket, Some("secret99".into()))
            .await
            .expect("自包含连接票据应能直连被连端"),
    );
    assert!(remote.supports_smart_drop(), "被连端应广播 SMART_DROP_V1 能力");

    // 本机虚拟连接应拒绝文件推拉
    let local_remote = Arc::new(guest.local_remote().await);
    assert!(guest.start_put_with_remote(local_remote.clone(), vec![guest_dir.clone()], "~".into(), false).is_err());
    assert!(guest.start_pull_with_remote(local_remote, vec!["a.txt".into()], guest_dir.clone()).is_err());

    // 2. 并发分段 Put：含 >2MB 大文件确保真正走多车道（lanes > 0），且 overwrite=false 不覆盖同名文件
    let src = temp_dir("put-src");
    std::fs::create_dir_all(src.join("nested")).unwrap();
    let big: Vec<u8> = (0..2_200_000u32).map(|i| (i.wrapping_mul(1103515245) >> 16) as u8).collect();
    std::fs::write(src.join("note.txt"), "第一份").unwrap();
    std::fs::write(src.join("nested/payload.bin"), &big).unwrap();

    let dest = temp_dir("put-dest");
    let put_id = guest
        .start_put_with_remote(
            remote.clone(),
            vec![src.join("note.txt"), src.join("nested")],
            dest.display().to_string(),
            false,
        )
        .unwrap();
    let put_done = wait_transfer(&guest, &put_id).await;
    assert_eq!(put_done.state, TransferState::Done, "{:?}", put_done.error);
    assert!(put_done.lanes > 0, "Put 应协商并发分段车道，实际 lanes={}", put_done.lanes);
    assert_eq!(std::fs::read_to_string(dest.join("note.txt")).unwrap(), "第一份");
    assert_eq!(std::fs::read(dest.join("nested/payload.bin")).unwrap(), big);

    // 再次用 overwrite = false 推同名单文件：原文件不覆写，应自动重命名为 note (1).txt
    std::fs::write(src.join("note.txt"), "第二份").unwrap();
    let put_id2 = guest
        .start_put_with_remote(remote.clone(), vec![src.join("note.txt")], dest.display().to_string(), false)
        .unwrap();
    let put_done2 = wait_transfer(&guest, &put_id2).await;
    assert_eq!(put_done2.state, TransferState::Done, "{:?}", put_done2.error);
    assert_eq!(std::fs::read_to_string(dest.join("note.txt")).unwrap(), "第一份");
    assert_eq!(std::fs::read_to_string(dest.join("note (1).txt")).unwrap(), "第二份");
    assert_eq!(put_done2.paths, vec![dest.join("note (1).txt").display().to_string()]);

    // overwrite = true 时覆盖同名文件
    let put_id3 = guest
        .start_put_with_remote(remote.clone(), vec![src.join("note.txt")], dest.display().to_string(), true)
        .unwrap();
    let put_done3 = wait_transfer(&guest, &put_id3).await;
    assert_eq!(put_done3.state, TransferState::Done, "{:?}", put_done3.error);
    assert_eq!(std::fs::read_to_string(dest.join("note.txt")).unwrap(), "第二份");
    assert!(!dest.join("note (2).txt").exists());

    // 3. 并发分段 Pull：从被连端把文件 + >2MB 目录拉回控制端指定目录
    let pull_to = temp_dir("pull-to");
    let pull_id = guest
        .start_pull_with_remote(
            remote.clone(),
            vec![dest.join("note.txt").display().to_string(), dest.join("nested").display().to_string()],
            pull_to.clone(),
        )
        .unwrap();
    let pull_done = wait_transfer(&guest, &pull_id).await;
    assert_eq!(pull_done.state, TransferState::Done, "{:?}", pull_done.error);
    assert_eq!(pull_done.direction, Direction::Receive);
    assert!(pull_done.lanes > 0, "Pull 应协商并发分段车道，实际 lanes={}", pull_done.lanes);
    assert_eq!(std::fs::read_to_string(pull_to.join("note.txt")).unwrap(), "第二份");
    assert_eq!(std::fs::read(pull_to.join("nested/payload.bin")).unwrap(), big);
    assert!(guest.files.inbox(10).is_empty(), "拉到指定目录不应写入收件箱");

    // 4. SmartDrop 解析目标 & 剪贴板回执协议往返（无头测试未挂桌面剪贴板后端，预期干净返回 false + 说明，不报错断连）
    let (resolved_dir, source) = remote.resolve_drop_target().await.unwrap();
    assert!(!resolved_dir.trim().is_empty());
    assert!(matches!(
        source,
        DropTargetSource::Explorer | DropTargetSource::Desktop | DropTargetSource::Inbox
    ));
    let (clip_ok, clip_err) = remote.set_clipboard_files(put_done2.paths.clone()).await.unwrap();
    assert!(!clip_ok);
    assert!(clip_err.is_some());

    // 清理未使用的锁防止警告
    let _keeps = Mutex::new(());
    remote.close();
    host.shutdown().await;
    guest.shutdown().await;
}
