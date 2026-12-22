//! 同一进程里起两台设备，走真的 iroh 连接，把配对、弹窗、终端整条链路跑一遍。
//! 要开终端、跑命令，只在带 host 的构建里跑
#![cfg(feature = "host")]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::{EndpointAddr, TransportAddr};
use p2pcli_core::client::{ConnectError, TermEvent, asks_cursor_position};
use p2pcli_core::files::TransferState;
use p2pcli_core::host::{BoxFuture, Decision, FileRequest, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::proto::RejectCode;

struct TestDelegate {
    decision: Mutex<Decision>,
    requests: Mutex<Vec<IncomingRequest>>,
    events: Mutex<Vec<HostEvent>>,
    accept_files: Mutex<bool>,
    file_requests: Mutex<Vec<FileRequest>>,
}

impl TestDelegate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            decision: Mutex::new(Decision::Deny),
            requests: Mutex::new(Vec::new()),
            events: Mutex::new(Vec::new()),
            accept_files: Mutex::new(false),
            file_requests: Mutex::new(Vec::new()),
        })
    }
    fn set(&self, d: Decision) {
        *self.decision.lock().unwrap() = d;
    }
    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

impl HostDelegate for TestDelegate {
    fn approve(&self, req: IncomingRequest) -> BoxFuture<Decision> {
        self.requests.lock().unwrap().push(req);
        let d = *self.decision.lock().unwrap();
        Box::pin(async move { d })
    }
    fn event(&self, ev: HostEvent) {
        self.events.lock().unwrap().push(ev);
    }
    fn approve_files(&self, req: FileRequest) -> BoxFuture<bool> {
        self.file_requests.lock().unwrap().push(req);
        let ok = *self.accept_files.lock().unwrap();
        Box::pin(async move { ok })
    }
    fn wallpaper(&self, _fresh: bool) -> Option<p2pcli_core::host::WallpaperImage> {
        Some(p2pcli_core::host::WallpaperImage { tag: "wall-1".into(), jpeg: TEST_JPEG.to_vec() })
    }
}

/// 假的壁纸小图：只要开头是 JPEG 的标记
const TEST_JPEG: [u8; 8] = [0xFF, 0xD8, 0xFF, 0xE0, 0, 0x10, b'J', b'F'];

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("p2pcli-e2e-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// 本机回环地址，不依赖外网和中继
fn local_addr(node: &Node) -> EndpointAddr {
    let addrs = node
        .endpoint
        .bound_sockets()
        .into_iter()
        .filter(|s| s.is_ipv4())
        .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())));
    EndpointAddr::from_parts(node.id(), addrs)
}

fn rejected(r: Result<impl Sized, ConnectError>) -> RejectCode {
    match r {
        Err(ConnectError::Rejected(c)) => c,
        Err(ConnectError::Other(e)) => panic!("应该被拒，实际出错：{e:#}"),
        Ok(_) => panic!("应该被拒，实际连上了"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_approve_and_run_terminal() {
    let host_dir = temp_dir("host");
    let guest_dir = temp_dir("guest");
    let delegate = TestDelegate::new();
    let host = Node::start(
        NodeConfig {
            data_dir: host_dir.clone(),
            device_name: Some("被连机".into()),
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
            device_name: Some("连接机".into()),
            offline: true,
            ..Default::default()
        },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    host.host.set_password("abc234");
    let addr = local_addr(&host);

    // 不带密码、密码错，都要被拒，也不弹窗
    assert_eq!(rejected(guest.connect_addr(addr.clone(), None).await), RejectCode::NeedPassword);
    assert_eq!(
        rejected(guest.connect_addr(addr.clone(), Some("xxxxxx".into())).await),
        RejectCode::BadPassword
    );
    assert_eq!(delegate.request_count(), 0, "密码不对不该弹窗");

    // 密码对了直接进，不弹窗（主人就算设成拒绝也问不到他）；大小写不论。开终端跑命令
    delegate.set(Decision::Deny);
    let remote = guest
        .connect_addr(addr.clone(), Some("ABC234".into()))
        .await
        .expect("密码对了应该直接连上");
    assert_eq!(remote.info.name, "被连机");
    assert_eq!(delegate.request_count(), 0, "密码对了不该弹窗");
    let (mut input, mut output) = remote.open_ephemeral_terminal(100, 30).await.unwrap();
    assert!(!output.shell.is_empty());
    input.resize(120, 40).await.unwrap();
    #[cfg(windows)]
    input.write(b"echo hi-$(2+3); exit 3\r").await.unwrap();
    #[cfg(not(windows))]
    input.write(b"echo hi-$((2+3)); exit 3\r").await.unwrap();
    let mut text = String::new();
    let code = loop {
        match tokio::time::timeout(Duration::from_secs(20), output.next())
            .await
            .expect("终端没反应")
            .unwrap()
        {
            Some(TermEvent::Output(d)) => {
                if asks_cursor_position(&d) {
                    input.write(b"\x1b[1;1R").await.unwrap();
                }
                text.push_str(&String::from_utf8_lossy(&d))
            }
            Some(TermEvent::Exit(c)) => break c,
            None => panic!("没收到退出码"),
        }
    };
    assert!(text.contains("hi-5"), "输出：{text}");
    assert_eq!(code, Some(3));
    assert_eq!(host.host.sessions().len(), 1);

    // 主人点断开，连接方要收到
    let session = host.host.sessions()[0].session;
    assert!(host.host.kick(session));
    let reason = tokio::time::timeout(Duration::from_secs(10), remote.closed())
        .await
        .expect("断开没传到连接方");
    assert!(reason.contains("断开"), "原因：{reason}");

    // 受信之后，下次不带密码也不弹窗
    host.host.trust.add(&guest.id(), "连接机", "test").unwrap();
    let before = delegate.request_count();
    let r = guest
        .connect_addr(addr.clone(), None)
        .await
        .expect("受信设备应该直接连上");
    assert_eq!(delegate.request_count(), before, "受信设备不该再弹窗");
    r.close();

    // 撤掉受信，又要密码
    assert!(host.host.trust.remove(&guest.id().to_string()).unwrap());
    assert_eq!(rejected(guest.connect_addr(addr, None).await), RejectCode::NeedPassword);

    host.shutdown().await;
    guest.shutdown().await;
    let _ = std::fs::remove_dir_all(host_dir);
    let _ = std::fs::remove_dir_all(guest_dir);
}

/// 只给 IPv6 地址也能连上，线路显示为 IPv6 直连。
/// 两条路都在时选 IPv6 由 path::Ipv6First 保证；本机回环延迟低于 10 毫秒，
/// iroh 不会再打洞开第二条路，所以这里测不了“二选一”，要跨公网才测得到。
#[tokio::test(flavor = "multi_thread")]
async fn connects_over_ipv6() {
    use p2pcli_core::path::PathKind;
    use std::net::Ipv6Addr;

    let host_dir = temp_dir("v6host");
    let guest_dir = temp_dir("v6guest");
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(
        NodeConfig {
            data_dir: host_dir.clone(),
            offline: true,
            ..Default::default()
        },
        delegate,
    )
    .await
    .unwrap();
    let guest = Node::start(
        NodeConfig {
            data_dir: guest_dir.clone(),
            offline: true,
            ..Default::default()
        },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    host.host.set_password("abc234");
    let Some(v6) = host.endpoint.bound_sockets().into_iter().find(|s| s.is_ipv6()) else {
        eprintln!("本机没有 IPv6 监听，跳过");
        return;
    };
    let addr = EndpointAddr::from_parts(
        host.id(),
        [TransportAddr::Ip(SocketAddr::new(Ipv6Addr::LOCALHOST.into(), v6.port()))],
    );
    let remote = guest.connect_addr(addr, Some("abc234".into())).await.unwrap();
    assert_eq!(remote.path().kind, PathKind::Ipv6, "线路：{:?}", remote.path());
    let (mut input, mut output) = remote.open_ephemeral_terminal(80, 24).await.unwrap();
    #[cfg(windows)]
    input.write(b"echo v6-$(3+4); exit\r").await.unwrap();
    #[cfg(not(windows))]
    input.write(b"echo v6-$((3+4)); exit\r").await.unwrap();
    let mut text = String::new();
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(20), output.next()).await.unwrap() {
        match ev {
            TermEvent::Output(d) => {
                if asks_cursor_position(&d) {
                    input.write(b"\x1b[1;1R").await.unwrap();
                }
                text.push_str(&String::from_utf8_lossy(&d));
            }
            TermEvent::Exit(_) => break,
        }
    }
    assert!(text.contains("v6-7"), "输出：{text}");
    remote.close();
    host.shutdown().await;
    guest.shutdown().await;
    let _ = std::fs::remove_dir_all(host_dir);
    let _ = std::fs::remove_dir_all(guest_dir);
}


#[tokio::test(flavor = "multi_thread")]
async fn apply_name_without_replacing_endpoint_or_host() {
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let cfg = NodeConfig {
        data_dir: temp_dir("live-config"),
        device_name: Some("before".into()),
        offline: true,
        ..Default::default()
    };
    let node = Node::start(cfg.clone(), delegate.clone()).await.unwrap();
    node.host.set_password("abc234");
    let guest = Node::start(NodeConfig {
        data_dir: temp_dir("live-config-guest"), offline: true, ..Default::default()
    }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&node), Some("abc234".into())).await.unwrap();
    let sockets = node.endpoint.bound_sockets();
    let mut updated = cfg.clone();
    updated.device_name = Some("after".into());
    assert!(!node.transport_changed(&updated));
    let next = node.prepare_update(updated, delegate.clone()).await.unwrap();
    node.stop_rendezvous().await;
    next.activate();
    assert!(Arc::ptr_eq(&node.host, &next.host));
    assert!(Arc::ptr_eq(&node.recent, &next.recent));
    assert_eq!(next.endpoint.bound_sockets(), sockets);
    assert!(tokio::time::timeout(Duration::from_millis(100), remote.closed()).await.is_err());
    let new_remote = guest.connect_addr(local_addr(&next), Some("abc234".into())).await.unwrap();
    assert_eq!(new_remote.info.name, "after");
    let mut invalid = cfg;
    // socks5 现在也支持了，拿一个不支持的协议当错误配置
    invalid.proxy = Some("ftp://127.0.0.1:7890".into());
    assert!(next.prepare_update(invalid, delegate).await.is_err());
    assert!(tokio::time::timeout(Duration::from_millis(100), remote.closed()).await.is_err());
    new_remote.close();
    remote.close();
    guest.shutdown().await;
    next.shutdown().await;
}

async fn read_until(input: &mut p2pcli_core::client::TermInput, output: &mut p2pcli_core::client::TermOutput, marker: &str) {
    tokio::time::timeout(Duration::from_secs(25), async {
        let mut text = String::new();
        while let Some(ev) = output.next().await.unwrap() {
            match ev {
                TermEvent::Output(data) => {
                    if asks_cursor_position(&data) { input.write(b"\x1b[1;1R").await.unwrap(); }
                    text.push_str(&String::from_utf8_lossy(&data));
                    if text.contains(marker) { return; }
                }
                TermEvent::Exit(code) => panic!("attachment ended before {marker}: {code:?}"),
            }
        }
        panic!("stream ended before {marker}");
    }).await.expect("persistent terminal did not respond");
}

/// 滚轮翻历史：客户端发的和界面一样（tmux 认的滚轮序列、打字前的中键），被控端开好 tmux 的 mouse 和绑定后，
/// 往上滚进复制模式翻 shell 的历史，之后打字先退出复制模式、命令照常执行。要真的起 tmux，默认不跑
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux on macOS/Linux"]
async fn wheel_scrolls_tmux_history() {
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig {
        data_dir: temp_dir("wheel-host"), offline: true,
        session_program: std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from),
        ..Default::default()
    }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("wheel-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();
    let (mut input, mut output) = remote.open_terminal(80, 20).await.unwrap();
    let id = output.session_id.clone();
    input.write(b"seq 1 300 | sed 's/^/line-/'\r").await.unwrap();
    read_until(&mut input, &mut output, "line-300").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // 往上滚三格，每格 3 行：复制模式右上角显示翻到第 9 行
    for _ in 0..3 {
        input.write(b"\x1b[<64;10;5M").await.unwrap();
    }
    read_until(&mut input, &mut output, "[9/").await;
    // 打字前先发中键退出复制模式，字照常进 shell
    input.write(b"\x1b[<1;1;1M\x1b[<1;1;1mecho whe''el-ok\r").await.unwrap();
    read_until(&mut input, &mut output, "wheel-ok").await;

    remote.end_terminal(id).await.unwrap();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 控制模式：程序的原始输出直接过来，开头带标记和已有的历史；改尺寸、断开重连后历史还在；
/// 全屏程序（备用屏幕）开着时重连，先还原底下的普通屏幕再切到备用屏幕。要真的起 tmux，默认不跑
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux on macOS/Linux"]
async fn control_mode_keeps_history_on_viewer() {
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig {
        data_dir: temp_dir("control-host"), offline: true,
        session_program: std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from),
        ..Default::default()
    }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("control-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();
    let (mut input, mut output) = remote.attach_terminal_control(None, 80, 20).await.unwrap();
    let id = output.session_id.clone();
    read_until(&mut input, &mut output, "p2pcli-control").await;
    input.write("seq 1 300 | sed 's/^/line-/'; echo 中文-ok\r".as_bytes()).await.unwrap();
    read_until(&mut input, &mut output, "中文-ok").await;
    input.resize(100, 30).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    input.write(b"echo cols-$(tput cols)\r").await.unwrap();
    read_until(&mut input, &mut output, "cols-100").await;
    input.close();
    drop((input, output));

    // 重连：开头补历史，第 150 行早就滚出屏幕了，也要在
    let (mut input, mut output) = remote.attach_terminal_control(Some(id.clone()), 100, 30).await.unwrap();
    read_until(&mut input, &mut output, "line-150").await;
    input.write(b"printf '\\033[?1049h\\033[HALT-''SCREEN'; sleep 60\r").await.unwrap();
    read_until(&mut input, &mut output, "ALT-SCREEN").await;
    input.close();
    drop((input, output));

    let (mut input, mut output) = remote.attach_terminal_control(Some(id.clone()), 100, 30).await.unwrap();
    let text = tokio::time::timeout(Duration::from_secs(15), async {
        let mut text = String::new();
        while let Some(TermEvent::Output(data)) = output.next().await.unwrap() {
            text.push_str(&String::from_utf8_lossy(&data));
            if text.contains("ALT-SCREEN") { break; }
        }
        text
    }).await.expect("重连后要补画备用屏幕");
    let switch = text.find("\x1b[?1049h").expect("要切到备用屏幕");
    assert!(text[..switch].contains("line-300"), "切过去之前先还原底下的普通屏幕");
    assert!(text[switch..].contains("ALT-SCREEN"));
    input.write(b"\x03").await.unwrap();

    remote.end_terminal(id).await.unwrap();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 控制模式下连接方收得慢：tmux 暂停这个窗格，被连方跳过积压的输出、重画最新画面，
/// 收到的字节远少于程序输出的，之后照常能用。要真的起 tmux，默认不跑
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux on macOS/Linux"]
async fn control_mode_skips_backlog_for_slow_viewer() {
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig {
        data_dir: temp_dir("slow-host"), offline: true,
        session_program: std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from),
        ..Default::default()
    }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("slow-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();
    let (mut input, mut output) = remote.attach_terminal_control(None, 80, 20).await.unwrap();
    let id = output.session_id.clone();
    read_until(&mut input, &mut output, "p2pcli-control").await;
    // 约 45 MB；连接方先 6 秒不读
    input.write(b"yes p2pcli-flood-line | head -n 3000000; echo flood-''done\r").await.unwrap();
    tokio::time::sleep(Duration::from_secs(6)).await;
    let total = tokio::time::timeout(Duration::from_secs(60), async {
        let (mut total, mut tail) = (0usize, String::new());
        while let Some(TermEvent::Output(data)) = output.next().await.unwrap() {
            total += data.len();
            tail.push_str(&String::from_utf8_lossy(&data));
            if tail.contains("flood-done") { return total; }
            if tail.len() > 4096 { tail = tail[tail.len() - 64..].to_string(); }
        }
        panic!("流提前结束");
    }).await.expect("要能看到结束标记");
    eprintln!("收到 {total} 字节");
    assert!(total < 20_000_000, "收得慢时应该跳过积压，实际收了 {total} 字节");
    input.write(b"echo after-''flood\r").await.unwrap();
    read_until(&mut input, &mut output, "after-flood").await;
    remote.end_terminal(id).await.unwrap();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// Explicit opt-in: this starts a real detached tmux/psmux server on the test machine.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux on macOS/Linux or psmux on Windows"]
async fn persistent_session_survives_disconnect_and_host_restart() {
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let cfg = NodeConfig {
        data_dir: temp_dir("persistent-host"), offline: true,
        session_program: std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from),
        ..Default::default()
    };
    let host = Node::start(cfg.clone(), delegate.clone()).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("persistent-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();
    let (mut input, mut output) = remote.open_terminal(100, 30).await.unwrap();
    let id = output.session_id.clone();
    #[cfg(windows)]
    input.write(b"$p2pcliRetained = 41; Write-Output ('ready-' + (20+22))\r").await.unwrap();
    #[cfg(not(windows))]
    input.write(b"p2pcliRetained=41; printf 'ready-%s\\n' $((20+22))\r").await.unwrap();
    read_until(&mut input, &mut output, "ready-42").await;
    input.close(); // Closing the tab only detaches.
    remote.close(); // A lost network connection must not kill the shell either.
    drop((input, output, remote));
    host.shutdown().await;
    let restarted = Node::start(cfg, delegate).await.unwrap();
    restarted.host.set_password("abc234");
    let remote = guest.connect_addr(local_addr(&restarted), Some("abc234".into())).await.unwrap();
    assert!(remote.list_terminals().await.unwrap().iter().any(|s| s.id == id));
    assert!(restarted.host.terminals.list(&"0".repeat(64)).await.unwrap().is_empty());
    assert!(restarted.host.terminals.end(&"0".repeat(64), &id).await.is_err());
    let (mut input, mut output) = remote.attach_terminal(Some(id.clone()), 100, 30).await.unwrap();
    #[cfg(windows)]
    input.write(b"Write-Output ('retained-' + ($p2pcliRetained+1))\r").await.unwrap();
    #[cfg(not(windows))]
    input.write(b"printf 'retained-%s\\n' $((p2pcliRetained+1))\r").await.unwrap();
    read_until(&mut input, &mut output, "retained-42").await;
    remote.end_terminal(id.clone()).await.unwrap();
    assert!(!remote.list_terminals().await.unwrap().iter().any(|s| s.id == id));
    remote.close();
    guest.shutdown().await;
    restarted.shutdown().await;
}

/// 会话里跑命令行 AI：终端连接的会话列表和在线探测都要认出是 Claude Code，状态跟着屏幕变。
/// 用一个改名叫 claude 的小脚本假装 AI，依次显示干活、等确认、空闲三种屏幕。要真的起 tmux，所以默认不跑
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux on macOS/Linux"]
async fn agent_in_session_is_recognized_with_its_state() {
    use p2pcli_core::agents::AgentState;

    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig {
        data_dir: temp_dir("agent-host"), offline: true,
        session_program: std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from),
        ..Default::default()
    }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("agent-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();
    let (mut input, output) = remote.open_terminal(100, 30).await.unwrap();
    let id = output.session_id.clone();
    let script = "printf '\\033[2J\\033[H✻ Pondering… (2s)\\n'; sleep 6; \
        printf '\\033[2J\\033[HDo you want to proceed?\\n❯ 1. Yes\\n  2. No\\nEsc to cancel\\n'; sleep 6; \
        printf '\\033[2J\\033[H✻ Worked for 3s\\n❯ \\n'; sleep 60";
    input.write(format!("(exec -a claude sh -c \"{script}\")\r").as_bytes()).await.unwrap();

    // 等会话列表里这个会话的 AI 变成想要的状态；顺带确认在线探测也带着同样的信息
    let conn = p2pcli_core::presence::connect(&guest.endpoint, local_addr(&host)).await.unwrap();
    for want in [AgentState::Working, AgentState::Waiting, AgentState::Idle] {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let sessions = remote.list_terminals().await.unwrap();
                let agent = sessions.iter().find(|s| s.id == id).and_then(|s| s.agent.clone());
                if let Some(agent) = agent && agent.state == want {
                    assert_eq!((agent.kind.as_str(), agent.name.as_str()), ("claude", "Claude Code"));
                    let probed = p2pcli_core::presence::ask_sessions(&conn).await.unwrap().unwrap();
                    let probed = probed.iter().find(|s| s.id == id).unwrap();
                    assert!(probed.details.is_none(), "探测不该带目录和程序");
                    assert_eq!(probed.agent.as_ref().map(|a| a.kind.as_str()), Some("claude"), "探测要带上 AI 的种类");
                    return;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }).await.unwrap_or_else(|_| panic!("会话里的 AI 没有变成 {want:?}"));
    }
    remote.end_terminal(id).await.unwrap();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 隔一会儿读一次 AI 的设置，直到满足条件；20 秒还不满足就算失败
#[cfg(not(windows))]
async fn wait_for(
    what: &str,
    read: impl AsyncFn() -> p2pcli_core::agents::AgentSettings,
    ok: impl Fn(&p2pcli_core::agents::AgentSettings) -> bool,
) -> p2pcli_core::agents::AgentSettings {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let s = read().await;
            if ok(&s) {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }).await.unwrap_or_else(|_| panic!("等不到{what}"))
}

/// 输入框的发法：整段粘贴，再补一个回车
#[cfg(not(windows))]
async fn send_command(input: &mut p2pcli_core::client::TermInput, command: &str) {
    input.write(format!("\x1b[200~{command}\x1b[201~").as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    input.write(b"\r").await.unwrap();
}

/// 权限模式按 Shift+Tab 轮换，照界面的做法：每按一下核对一次，到了就停。返回一路看到的模式
#[cfg(not(windows))]
async fn cycle_mode(
    input: &mut p2pcli_core::client::TermInput,
    read: impl AsyncFn() -> p2pcli_core::agents::AgentSettings,
    from: String,
    to: &str,
) -> Vec<String> {
    let mut seen = vec![from];
    while seen.last().map(String::as_str) != Some(to) {
        assert!(seen.len() < 7, "转了一圈也没到 {to}：{seen:?}");
        input.write(b"\x1b[Z").await.unwrap();
        let before = seen.last().cloned();
        let s = wait_for("权限模式变化", &read, |s| s.mode.is_some() && s.mode != before).await;
        seen.push(s.mode.unwrap());
    }
    seen
}

/// 真的跑一个 Claude Code：会话列表里要读出它的模型、思考强度和权限模式，照输入框的做法切换后跟着变。
/// /model、/effort 会写进 Claude Code 的配置当新会话的默认值，所以必须用临时配置目录（CLAUDE_CONFIG_DIR）和假的 API key，
/// 不碰自己的 ~/.claude 和登录；切这几样不调接口，假 key 就够了。要真的起 tmux 和 Claude Code，所以默认不跑：
/// P2PCLI_TEST_SESSION_PROGRAM=<tmux> P2PCLI_TEST_CLAUDE=<claude> CLAUDE_CONFIG_DIR=<空的临时目录> cargo test -p p2pcli-core --test e2e claude_settings -- --ignored
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux and Claude Code"]
async fn claude_settings_are_read_and_switched() {

    let claude = std::env::var("P2PCLI_TEST_CLAUDE").expect("P2PCLI_TEST_CLAUDE 要指向 claude 程序");
    let config = std::path::PathBuf::from(std::env::var("CLAUDE_CONFIG_DIR").expect("CLAUDE_CONFIG_DIR 要设成临时目录"));
    assert_ne!(Some(config.clone()), std::env::home_dir().map(|h| h.join(".claude")), "不能用自己的 Claude Code 配置跑");
    let work = temp_dir("claude-work");
    std::fs::create_dir_all(&work).unwrap();
    let work = work.canonicalize().unwrap();
    let key = "sk-ant-api03-p2pcli-test-not-a-real-key";
    // 跳过第一次启动的引导、信任目录、确认 API key 三个问题
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join(".claude.json"), serde_json::json!({
        "hasCompletedOnboarding": true,
        "customApiKeyResponses": { "approved": [&key[key.len() - 20..]], "rejected": [] },
        "projects": { work.to_string_lossy(): { "hasTrustDialogAccepted": true } },
    }).to_string()).unwrap();

    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig {
        data_dir: temp_dir("claude-host"), offline: true,
        session_program: std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from),
        ..Default::default()
    }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("claude-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();
    let (mut input, output) = remote.open_terminal(120, 40).await.unwrap();
    let id = output.session_id.clone();
    input.write(format!("cd '{}' && ANTHROPIC_API_KEY={key} exec '{claude}' --bare\r", work.display()).as_bytes()).await.unwrap();

    let settings = || {
        let (remote, id) = (&remote, &id);
        async move {
            let sessions = remote.list_terminals().await.unwrap();
            sessions.into_iter().find(|s| &s.id == id).and_then(|s| s.agent).and_then(|a| a.settings).unwrap_or_default()
        }
    };
    // 刚开的会话还没有对话记录，模型和强度从横幅和底栏读
    let first = wait_for("开头的模型、强度和权限模式", &settings, |s| s.model.is_some() && s.effort.is_some() && s.mode.is_some()).await;
    assert_eq!(first.mode.as_deref(), Some("default"), "新配置默认是手动确认：{first:?}");
    eprintln!("刚开：{first:?}");

    for (command, what) in [("/model sonnet", "换成 Sonnet"), ("/effort high", "强度变成 high")] {
        send_command(&mut input, command).await;
        let s = wait_for(what, &settings, |s| match command {
            "/model sonnet" => s.model.as_deref().is_some_and(|m| m.starts_with("Sonnet")),
            _ => s.effort.as_deref() == Some("high"),
        }).await;
        eprintln!("{command} 之后：{s:?}");
    }
    // 权限模式只能 Shift+Tab 轮换
    let seen = cycle_mode(&mut input, &settings, first.mode.clone().unwrap(), "plan").await;
    assert_eq!(seen, ["default", "acceptEdits", "plan"]);
    // 切的结果确实落在临时配置里，没碰到自己的
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(config.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["model"], "sonnet");

    remote.end_terminal(id).await.unwrap();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 真的跑一个 ZCode（zcode-app-cli）：读状态栏里的模型、强度、权限模式，照输入框的做法切换。
/// ZCode 把强度记成用户默认、权限模式记成目录默认，所以用临时 HOME 和假 key；切这几样不调接口。默认不跑：
/// P2PCLI_TEST_SESSION_PROGRAM=<tmux> P2PCLI_TEST_ZCODE=<zcode> cargo test -p p2pcli-core --test e2e zcode_settings -- --ignored
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux and ZCode"]
async fn zcode_settings_are_read_and_switched() {
    let zcode = std::env::var("P2PCLI_TEST_ZCODE").expect("P2PCLI_TEST_ZCODE 要指向 zcode 程序");
    let home = temp_dir("zcode-home");
    let work = temp_dir("zcode-work");
    std::fs::create_dir_all(home.join(".zcode/cli")).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let levels = serde_json::json!({ "enabled": true, "levels": ["low", "max", "high"], "defaultLevel": "max" });
    std::fs::write(home.join(".zcode/cli/config.json"), serde_json::json!({
        "provider": { "bigmodel": {
            "kind": "anthropic", "name": "BigModel Coding Plan",
            "options": { "apiKeyRequired": true, "baseURL": "https://open.bigmodel.cn/api/anthropic", "apiKey": "p2pcli-test-not-a-real-key" },
            "models": { "GLM-5.3": { "name": "GLM-5.3", "reasoning": levels }, "GLM-5.3-Flash": { "name": "GLM-5.3-Flash", "reasoning": levels } },
        } },
        "model": { "main": "bigmodel/GLM-5.3-Flash", "lite": "bigmodel/GLM-5.3" },
        "permission": { "mode": "build" },
    }).to_string()).unwrap();

    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig {
        data_dir: temp_dir("zcode-host"), offline: true,
        session_program: std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from),
        ..Default::default()
    }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("zcode-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();
    let (mut input, output) = remote.open_terminal(120, 40).await.unwrap();
    let id = output.session_id.clone();
    input.write(format!("cd '{}' && HOME='{}' ZCODE_DISABLE_UPDATE_CHECK=1 exec '{zcode}'\r", work.display(), home.display()).as_bytes()).await.unwrap();

    let settings = || {
        let (remote, id) = (&remote, &id);
        async move {
            let sessions = remote.list_terminals().await.unwrap();
            let agent = sessions.into_iter().find(|s| &s.id == id).and_then(|s| s.agent);
            if let Some(agent) = &agent {
                assert_eq!(agent.kind, "zcode");
            }
            agent.and_then(|a| a.settings).unwrap_or_default()
        }
    };
    let first = wait_for("开头的模型、强度和权限模式", &settings, |s| s.model.is_some() && s.effort.is_some() && s.mode.is_some()).await;
    assert_eq!(
        (first.model.as_deref(), first.effort.as_deref(), first.mode.as_deref()),
        (Some("bigmodel/GLM-5.3-Flash"), Some("max"), Some("build")),
    );
    send_command(&mut input, "/model bigmodel/GLM-5.3").await;
    wait_for("换成 GLM-5.3", &settings, |s| s.model.as_deref() == Some("bigmodel/GLM-5.3")).await;
    send_command(&mut input, "/effort high").await;
    wait_for("强度变成 high", &settings, |s| s.effort.as_deref() == Some("high")).await;
    let seen = cycle_mode(&mut input, &settings, "build".into(), "plan").await;
    assert_eq!(seen, ["build", "edit", "yolo", "plan"]);

    remote.end_terminal(id).await.unwrap();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 连接信息：连上以后能拿到对方的软件版本、系统、会话管理器，以及线路、两头地址、收发字节这些统计。
/// 会话管理器要真的有 tmux 才报得出来，没设 P2PCLI_TEST_SESSION_PROGRAM 时只看系统 PATH 里有没有
#[tokio::test(flavor = "multi_thread")]
async fn connection_info_and_stats() {
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let program = std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from);
    let host = Node::start(NodeConfig {
        data_dir: temp_dir("info-host"), offline: true, app_version: Some("9.9.9".into()),
        session_program: program.clone(),
        ..Default::default()
    }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("info-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();

    assert_eq!(remote.info.version.as_deref(), Some("9.9.9"));
    assert!(remote.info.os.as_deref().is_some_and(|os| os.contains(" · ")), "系统和架构：{:?}", remote.info.os);
    if program.is_some() {
        assert!(remote.info.multiplexer.as_deref().is_some_and(|m| m.starts_with("tmux ") || m.contains("psmux")), "{:?}", remote.info.multiplexer);
    }

    // 握手已经走过数据；有 tmux 时再开个终端走点数据，计数要接着涨
    let after = remote.stats(&guest.endpoint);
    assert!(after.sent_bytes > 0 && after.recv_bytes > 0 && after.sent_packets >= after.lost_packets, "{after:?}");
    assert!(matches!(after.path.kind, p2pcli_core::path::PathKind::Ipv4 | p2pcli_core::path::PathKind::Ipv6), "本机回环是直连：{:?}", after.path);
    assert!(after.local.is_some() && after.path.remote.is_some(), "两头地址：{after:?}");
    if program.is_some() {
        let (mut input, mut output) = remote.open_terminal(80, 20).await.unwrap();
        let before = remote.stats(&guest.endpoint);
        input.write(b"echo stats-ok\r").await.unwrap();
        read_until(&mut input, &mut output, "stats-ok").await;
        let later = remote.stats(&guest.endpoint);
        assert!(later.sent_bytes > before.sent_bytes && later.recv_bytes > before.recv_bytes, "{before:?} → {later:?}");
        remote.end_terminal(output.session_id.clone()).await.ok();
    }
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 在线探测：配对过的能拿会话列表；没配对的只知道在线和延迟；旧版本认得出来，不当成离线；对方关了 ping 就不通
#[tokio::test(flavor = "multi_thread")]
async fn presence_probe_paired_unpaired_and_old_version() {
    use p2pcli_core::presence::{self, ProbeError};

    let delegate = TestDelegate::new();
    let start = |dir: std::path::PathBuf, name: &str, d: Arc<TestDelegate>| {
        let name = name.to_string();
        async move {
            Node::start(NodeConfig { data_dir: dir, device_name: Some(name), offline: true, ..Default::default() }, d)
                .await
                .unwrap()
        }
    };
    let host = start(temp_dir("presence-host"), "被连机", delegate.clone()).await;
    let paired = start(temp_dir("presence-paired"), "配对过的", TestDelegate::new()).await;
    let stranger = start(temp_dir("presence-stranger"), "陌生的", TestDelegate::new()).await;
    host.host.set_password("abc234");
    let addr = local_addr(&host);

    // 同意过一次，就记成配对设备
    delegate.set(Decision::Allow { trust: false });
    let remote = paired.connect_addr(addr.clone(), Some("abc234".into())).await.expect("应该连上");
    remote.close();
    assert!(host.host.paired.contains(&paired.id()), "同意过的设备应该记成配对");
    let requests = delegate.request_count();

    // 配对过的：拿得到会话列表，也有线路和延迟，而且不再弹窗
    let conn = presence::connect(&paired.endpoint, addr.clone()).await.expect("探测应该连上");
    let sessions = presence::ask_sessions(&conn).await.unwrap();
    assert!(sessions.is_some(), "配对过的设备应该拿到会话列表");
    assert!(sessions.unwrap().iter().all(|s| s.details.is_none()), "探测不该带目录和程序");
    let path = p2pcli_core::path::current(&conn);
    assert!(path.rtt_ms.is_some(), "应该测得出延迟：{path:?}");
    assert_eq!(delegate.request_count(), requests, "探测不该弹窗");
    // ping 和会话列表同时问，互不耽误
    let (a, b) = tokio::join!(presence::ping(&conn), presence::ask_sessions(&conn));
    a.expect("ping 应该通");
    b.expect("会话列表应该拿得到");
    // 壁纸：配对过的拿得到；手里那张和对方一样时只回“一样”
    match presence::ask_wallpaper(&conn, None, false).await.unwrap() {
        presence::WallpaperAnswer::New { tag, jpeg } => {
            assert_eq!(tag, "wall-1");
            assert_eq!(jpeg, TEST_JPEG);
        }
        _ => panic!("配对过的设备应该拿到壁纸"),
    }
    assert!(matches!(presence::ask_wallpaper(&conn, Some("wall-1".into()), true).await.unwrap(), presence::WallpaperAnswer::Same));
    // 位置：还没查到时说没有；查到了配对过的拿得到
    assert_eq!(presence::ask_location(&conn).await.unwrap(), Some(None));
    let hz = p2pcli_core::rendezvous::GeoLoc { country: "中国".into(), region: Some("浙江省".into()), city: Some("杭州市".into()), lat: 30.29, lng: 120.16 };
    host.host.set_location(Some(hz.clone()));
    assert_eq!(presence::ask_location(&conn).await.unwrap(), Some(Some(hz)));
    let paired_conn = conn;

    // 没配对过的：只回“没配对”，延迟照样有
    let conn = presence::connect(&stranger.endpoint, addr.clone()).await.expect("探测应该连上");
    assert_eq!(presence::ask_sessions(&conn).await.unwrap(), None);
    assert!(p2pcli_core::path::current(&conn).rtt_ms.is_some());
    presence::ping(&conn).await.expect("没配对的也能 ping，只是测延迟");
    assert!(matches!(presence::ask_wallpaper(&conn, None, false).await.unwrap(), presence::WallpaperAnswer::None), "没配对的拿不到壁纸");
    assert_eq!(presence::ask_location(&conn).await.unwrap(), None, "没配对的拿不到位置");
    assert_eq!(delegate.request_count(), requests, "探测不该弹窗");

    // 旧版本：只认终端协议，探测要认出是旧版本，不是离线
    let old = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .alpns(vec![p2pcli_core::ALPN_TERM.to_vec()])
        .clear_address_lookup()
        .relay_mode(iroh::RelayMode::Disabled)
        .bind()
        .await
        .unwrap();
    let old_accept = old.clone();
    tokio::spawn(async move {
        while let Some(incoming) = old_accept.accept().await {
            tokio::spawn(async move {
                if let Ok(a) = incoming.accept() {
                    let _ = a.await;
                }
            });
        }
    });
    let old_addr = EndpointAddr::from_parts(
        old.id(),
        old.bound_sockets()
            .into_iter()
            .filter(|s| s.is_ipv4())
            .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port()))),
    );
    match presence::connect(&paired.endpoint, old_addr).await {
        Err(ProbeError::OldVersion) => {}
        Err(ProbeError::Unreachable(e)) => panic!("旧版本被当成连不上：{e}"),
        Ok(_) => panic!("旧版本不该连上探测协议"),
    }

    old.close().await;
    // 被连方关了：ping 要在超时内报错，不能一直卡着
    host.shutdown().await;
    let started = std::time::Instant::now();
    assert!(presence::ping(&paired_conn).await.is_err(), "对方关了 ping 不该通");
    assert!(started.elapsed() < Duration::from_secs(5), "ping 卡太久：{:?}", started.elapsed());
    for n in [paired, stranger] {
        n.shutdown().await;
    }
}

/// 传文件：配对过的直接收，文件夹和权限原样，重名不覆盖；断点续传接得上，半截坏了查得出来；陌生设备要主人同意
#[tokio::test(flavor = "multi_thread")]
async fn file_transfer_paired_resume_and_stranger() {
    use p2pcli_core::files::Direction;

    let delegate = TestDelegate::new();
    let host_dir = temp_dir("files-host");
    let inbox = host_dir.join("inbox");
    let host = Node::start(
        NodeConfig { data_dir: host_dir.clone(), device_name: Some("收件机".into()), offline: true, inbox_dir: Some(inbox.clone()), ..Default::default() },
        delegate.clone(),
    )
    .await
    .unwrap();
    let start = |tag: &str, name: &str| {
        let (dir, name) = (temp_dir(tag), name.to_string());
        async move {
            // 这个测试按一条流的方式检查续传、校验和半截文件，所以发的一方关掉并发分段；并发分段另有测试
            Node::start(NodeConfig { data_dir: dir, device_name: Some(name), offline: true, file_lanes: Some(0), ..Default::default() }, TestDelegate::new())
                .await
                .unwrap()
        }
    };
    let sender = start("files-sender", "发件机").await;
    let stranger = start("files-stranger", "陌生机").await;
    host.host.set_password("abc234");
    let addr = local_addr(&host);
    delegate.set(Decision::Allow { trust: false });
    sender.connect_addr(addr.clone(), Some("abc234".into())).await.expect("应该连上").close();

    // 要发的东西：一个文件，一个带子文件夹、空文件、可执行文件的文件夹
    let src = temp_dir("files-src");
    std::fs::create_dir_all(src.join("proj/sub")).unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    std::fs::write(src.join("a.txt"), "你好，文件").unwrap();
    std::fs::write(src.join("proj/big.bin"), &big).unwrap();
    std::fs::write(src.join("proj/sub/empty.txt"), b"").unwrap();
    std::fs::write(src.join("proj/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(src.join("proj/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let t = sender.send_files(addr.clone(), "收件机", vec![src.join("a.txt"), src.join("proj")]).await;
    assert_eq!(t.state, TransferState::Done, "配对过的应该直接收：{:?}", t.error);
    assert!(delegate.file_requests.lock().unwrap().is_empty(), "配对过的不该弹窗");
    assert_eq!((t.files, t.total, t.done), (4, big.len() as u64 + 15 + 18, big.len() as u64 + 15 + 18));
    let dest = inbox.join("发件机");
    assert_eq!(t.paths, [dest.join("a.txt").display().to_string(), dest.join("proj").display().to_string()]);
    assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "你好，文件");
    assert_eq!(std::fs::read(dest.join("proj/big.bin")).unwrap(), big);
    assert_eq!(std::fs::read(dest.join("proj/sub/empty.txt")).unwrap(), b"");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(std::fs::metadata(dest.join("proj/run.sh")).unwrap().permissions().mode() & 0o111, 0, "可执行权限要保留");
    }
    let received = host.files.transfers();
    assert_eq!(received[0].direction, Direction::Receive);
    assert_eq!(received[0].state, TransferState::Done);
    assert_eq!(host.files.inbox(10)[0].from_name, "发件机");
    assert!(delegate.events.lock().unwrap().iter().any(|e| matches!(e, HostEvent::FilesReceived { files: 4, .. })));

    // 再发一次：不覆盖，加 (1)
    let t = sender.send_files(addr.clone(), "收件机", vec![src.join("a.txt"), src.join("proj")]).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert_eq!(t.paths, [dest.join("a (1).txt").display().to_string(), dest.join("proj (1)").display().to_string()]);

    // 续传：收件方已经有前一半，接着发后一半
    let only = src.join("proj/big.bin");
    let modified = std::fs::metadata(&only).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let partial = |path: &str| {
        let mut h = blake3::Hasher::new();
        h.update(sender.id().as_bytes());
        h.update(path.as_bytes());
        h.update(&(big.len() as u64).to_le_bytes());
        h.update(&modified.to_le_bytes());
        inbox.join(".partial").join(&h.finalize().to_hex()[..32])
    };
    std::fs::write(partial("big.bin"), &big[..1_000_000]).unwrap();
    let t = sender.send_files(addr.clone(), "收件机", vec![only.clone()]).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert_eq!(std::fs::read(dest.join("big.bin")).unwrap(), big);
    assert!(!partial("big.bin").exists(), "收完半截文件要挪走");

    // 半截文件坏了：校验不过就报错并丢掉半截，再发一次就好
    let mut bad = big[..1_000_000].to_vec();
    bad[10] ^= 0xff;
    std::fs::write(partial("big.bin"), &bad).unwrap();
    let t = sender.send_files(addr.clone(), "收件机", vec![only.clone()]).await;
    assert_eq!(t.state, TransferState::Failed);
    assert!(t.error.as_deref().unwrap_or_default().contains("校验没通过"), "{:?}", t.error);
    assert!(!partial("big.bin").exists(), "坏的半截要删掉");
    let t = sender.send_files(addr.clone(), "收件机", vec![only.clone()]).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert_eq!(std::fs::read(dest.join("big (1).bin")).unwrap(), big);

    // 陌生设备：弹窗问，不同意就不收
    let t = stranger.send_files(addr.clone(), "收件机", vec![src.join("a.txt")]).await;
    assert_eq!(t.state, TransferState::Failed);
    assert_eq!(t.error.as_deref(), Some("对方拒绝接收"));
    assert_eq!(delegate.file_requests.lock().unwrap().len(), 1);
    assert_eq!(delegate.file_requests.lock().unwrap()[0].name, "陌生机");
    *delegate.accept_files.lock().unwrap() = true;
    let t = stranger.send_files(addr.clone(), "收件机", vec![src.join("a.txt")]).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert!(inbox.join("陌生机/a.txt").exists());

    // 发不存在的文件：本机就报错，不连对方
    let t = sender.send_files(addr.clone(), "收件机", vec![src.join("没有这个")]).await;
    assert_eq!(t.state, TransferState::Failed);
    assert!(t.error.unwrap().contains("找不到"));

    for n in [host, sender, stranger] {
        n.shutdown().await;
    }
    let _ = std::fs::remove_dir_all(&src);
}

/// 起一台被连机和一台连接机，连接机用密码连上被连机（对方点同意），返回两台和那条连接
async fn paired_pair(tag: &str) -> (Arc<Node>, Arc<TestDelegate>, Arc<Node>, Arc<p2pcli_core::client::RemoteHost>) {
    let delegate = TestDelegate::new();
    let host = Node::start(
        NodeConfig { data_dir: temp_dir(&format!("{tag}-host")), device_name: Some("被连机".into()), offline: true, inbox_dir: Some(temp_dir(&format!("{tag}-inbox"))), ..Default::default() },
        delegate.clone(),
    )
    .await
    .unwrap();
    let guest = Node::start(
        NodeConfig { data_dir: temp_dir(&format!("{tag}-guest")), device_name: Some("连接机".into()), offline: true, inbox_dir: Some(temp_dir(&format!("{tag}-guest-inbox"))), ..Default::default() },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    host.host.set_password("abc234");
    delegate.set(Decision::Allow { trust: false });
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.expect("应该连上");
    (host, delegate, guest, Arc::new(remote))
}

/// 跑一条命令，收齐标准输出、标准错误和退出情况
async fn run_exec(
    remote: &p2pcli_core::client::RemoteHost,
    command: &str,
    cwd: Option<String>,
    timeout_secs: Option<u64>,
) -> anyhow::Result<(Vec<u8>, Vec<u8>, p2pcli_core::client::ExecEvent)> {
    use p2pcli_core::client::ExecEvent;
    let mut stream = remote.exec(command, cwd, timeout_secs).await?;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    loop {
        match tokio::time::timeout(Duration::from_secs(30), stream.next()).await.expect("命令没有结果")? {
            ExecEvent::Stdout(d) => out.extend_from_slice(&d),
            ExecEvent::Stderr(d) => err.extend_from_slice(&d),
            exit @ ExecEvent::Exit { .. } => return Ok((out, err, exit)),
        }
    }
}

/// 在对方电脑上跑命令：标准输出和标准错误分开、退出码、工作目录、字节原样、超时、输入为空、取消
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn exec_runs_commands_on_the_host() {
    use p2pcli_core::client::ExecEvent;
    let (host, _delegate, guest, remote) = paired_pair("exec").await;

    let (out, err, exit) = run_exec(&remote, "echo out-$((2+3)); echo err-line 1>&2; exit 7", None, None).await.unwrap();
    assert!(String::from_utf8_lossy(&out).contains("out-5"), "标准输出：{out:?}");
    assert!(String::from_utf8_lossy(&err).contains("err-line"), "标准错误：{err:?}");
    assert!(!String::from_utf8_lossy(&out).contains("err-line"), "两路要分开");
    assert_eq!(exit, ExecEvent::Exit { code: Some(7), signal: None, timed_out: false });

    // 工作目录
    let work = temp_dir("exec-cwd");
    std::fs::create_dir_all(&work).unwrap();
    let (out, _, exit) = run_exec(&remote, "pwd", Some(work.display().to_string()), None).await.unwrap();
    assert!(matches!(exit, ExecEvent::Exit { code: Some(0), .. }));
    let shown = String::from_utf8_lossy(&out);
    let printed = shown.lines().rev().find(|l| l.starts_with('/')).unwrap_or_default().to_string();
    assert_eq!(std::fs::canonicalize(&printed).unwrap(), std::fs::canonicalize(&work).unwrap(), "输出：{shown}");
    let missing = run_exec(&remote, "pwd", Some("/没有/这个/目录".into()), None).await.unwrap_err();
    assert!(format!("{missing:#}").contains("工作目录不存在"), "{missing:#}");

    // 字节原样回来，包括不是 UTF-8 的
    let (out, _, _) = run_exec(&remote, r"printf '\377\000abc\n'", None, None).await.unwrap();
    assert!(out.windows(6).any(|w| w == [0xff, 0, b'a', b'b', b'c', b'\n']), "{out:?}");

    // 大量输出不丢不乱
    let (out, _, exit) = run_exec(&remote, "seq 1 20000", None, None).await.unwrap();
    assert!(matches!(exit, ExecEvent::Exit { code: Some(0), .. }));
    let text = String::from_utf8_lossy(&out);
    assert!(text.lines().any(|l| l == "20000") && text.lines().filter(|l| l.parse::<u32>().is_ok()).count() == 20000);

    // 输入是空的：读输入的命令马上读到结尾，不会卡住
    let (out, _, exit) = tokio::time::timeout(Duration::from_secs(20), run_exec(&remote, "cat; echo after-cat", None, None)).await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&out).contains("after-cat"));
    assert!(matches!(exit, ExecEvent::Exit { code: Some(0), .. }));

    // 超时：先请它退出，退出码不是 0，timed_out 为真
    let started = std::time::Instant::now();
    let (_, _, exit) = run_exec(&remote, "sleep 60", None, Some(1)).await.unwrap();
    assert!(matches!(exit, ExecEvent::Exit { timed_out: true, .. }), "{exit:?}");
    assert!(started.elapsed() < Duration::from_secs(15), "超时没生效");

    // 取消：丢掉流，对方结束整组进程（包括 shell 起的子进程）
    let pidfile = work.join("pid");
    let stream = remote.exec(&format!("echo $$ > {} ; sleep 60", pidfile.display()), None, None).await.unwrap();
    let pid = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&pidfile)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("命令没起来");
    let alive = |pid: u32| std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().unwrap().success();
    assert!(alive(pid));
    drop(stream);
    tokio::time::timeout(Duration::from_secs(15), async {
        while alive(pid) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("取消以后命令还在跑");

    // 跑完的命令不留“正在用终端”的计数
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(host.host.sessions()[0].terminals, 0);

    remote.close();
    host.shutdown().await;
    guest.shutdown().await;
}

/// 拉文件和推到指定目录：目录不存在会建、同名盖掉、可执行权限保留、对方的收件目录不受影响
#[tokio::test(flavor = "multi_thread")]
async fn pull_and_put_files_to_explicit_dirs() {
    use p2pcli_core::files::Direction;
    let (host, delegate, guest, remote) = paired_pair("pullput").await;

    let src = temp_dir("pullput-src");
    std::fs::create_dir_all(src.join("proj/sub")).unwrap();
    let big: Vec<u8> = (0..2_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    std::fs::write(src.join("a.txt"), "第一版").unwrap();
    std::fs::write(src.join("proj/big.bin"), &big).unwrap();
    std::fs::write(src.join("proj/sub/empty.txt"), b"").unwrap();
    std::fs::write(src.join("proj/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(src.join("proj/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // 拉：被连机上的文件和文件夹拉到连接机的新目录
    let to = temp_dir("pullput-to").join("没有的/子目录");
    let remote_paths = vec![src.join("a.txt").display().to_string(), src.join("proj").display().to_string()];
    let id = guest.files.begin_pull(&host.id(), "被连机", &remote_paths);
    let t = guest.files.run_pull(&id, &remote, remote_paths.clone(), to.clone()).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert_eq!(t.direction, Direction::Receive);
    assert_eq!((t.files, t.done, t.total), (4, big.len() as u64 + 9 + 18, big.len() as u64 + 9 + 18));
    assert_eq!(t.paths, [to.join("a.txt").display().to_string(), to.join("proj").display().to_string()]);
    assert_eq!(std::fs::read_to_string(to.join("a.txt")).unwrap(), "第一版");
    assert_eq!(std::fs::read(to.join("proj/big.bin")).unwrap(), big);
    assert_eq!(std::fs::read(to.join("proj/sub/empty.txt")).unwrap(), b"");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(std::fs::metadata(to.join("proj/run.sh")).unwrap().permissions().mode() & 0o111, 0);
    }
    assert!(guest.files.inbox(10).is_empty(), "拉到指定目录不该进收件记录");
    // 被拉的一方在传输记录里看得到是谁拉走了什么
    // 拉的一方收完就返回，被拉的一方还要处理收尾消息才记成完成，稍等一下
    let served = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let t = host.files.transfers().into_iter().next().unwrap();
            if t.state == TransferState::Done {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("被拉的一方没把这次传输记成完成");
    assert_eq!(served.direction, Direction::Send);
    assert_eq!(served.peer_name, "连接机");

    // 源文件改了再拉：同名盖掉，不加编号
    std::fs::write(src.join("a.txt"), "第二版，更长一点").unwrap();
    let id = guest.files.begin_pull(&host.id(), "被连机", &remote_paths);
    let t = guest.files.run_pull(&id, &remote, remote_paths.clone(), to.clone()).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert_eq!(std::fs::read_to_string(to.join("a.txt")).unwrap(), "第二版，更长一点");
    assert!(!to.join("a (1).txt").exists());

    // 拉不存在的路径：失败，说清楚找不到什么
    let missing = vec![src.join("没有这个文件").display().to_string()];
    let id = guest.files.begin_pull(&host.id(), "被连机", &missing);
    let t = guest.files.run_pull(&id, &remote, missing, temp_dir("pullput-none")).await;
    assert_eq!(t.state, TransferState::Failed);
    assert!(t.error.unwrap().contains("找不到"), "应该说找不到");

    // 推：连接机的文件推到被连机的新目录，被连机的收件目录和记录不动
    let dest = temp_dir("pullput-dest").join("新目录/再一层");
    let paths = vec![src.join("a.txt"), src.join("proj")];
    let id = guest.files.begin(&host.id(), "被连机", &paths);
    let t = guest.files.run_put(&id, &remote, &guest.me, paths.clone(), dest.display().to_string(), true).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert_eq!(t.paths, [dest.join("a.txt").display().to_string(), dest.join("proj").display().to_string()]);
    assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "第二版，更长一点");
    assert_eq!(std::fs::read(dest.join("proj/big.bin")).unwrap(), big);
    assert!(host.files.inbox(10).is_empty(), "推到指定目录不该进被连机的收件记录");
    assert!(delegate.file_requests.lock().unwrap().is_empty(), "已认证的连接不该再弹窗问");
    assert!(delegate.events.lock().unwrap().iter().any(|e| matches!(e, HostEvent::FilesReceived { files: 4, .. })));

    // 再推：同名盖掉
    std::fs::write(src.join("a.txt"), "第三版").unwrap();
    let id = guest.files.begin(&host.id(), "被连机", &paths);
    let t = guest.files.run_put(&id, &remote, &guest.me, paths, dest.display().to_string(), true).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "第三版");
    assert!(!dest.join("a (1).txt").exists());

    remote.close();
    host.shutdown().await;
    guest.shutdown().await;
}

/// 从命令行那一层（本机控制口）走一遍：跑命令、拉文件、推到指定目录
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn control_socket_runs_exec_pull_and_put() {
    use p2pcli_core::control::{self, Reply, Request};
    use p2pcli_core::store::RecentDevice;
    let (host, _delegate, guest, remote) = paired_pair("control").await;
    // 命令行按名字找设备，找得到才能办事；连接用现成的这条
    guest
        .recent
        .upsert(RecentDevice { code: "123456789".into(), endpoint_id: host.id().to_string(), name: "被连机".into(), platform: "macos".into(), sort_at: 0, last_used: 0 })
        .unwrap();
    guest.adopt_remote(remote.clone());
    let data_dir = std::env::temp_dir().join(format!("p2pcli-ctl-{}", std::process::id()));
    std::fs::create_dir_all(&data_dir).unwrap();
    let node = guest.clone();
    control::serve(&data_dir, Arc::new(move || node.clone())).await.unwrap();

    let ask = |req: Request| {
        let data_dir = data_dir.clone();
        async move {
            let mut replies = Vec::new();
            control::request(&data_dir, &req, |r| replies.push(r)).await.unwrap();
            replies
        }
    };

    let replies = ask(Request::Exec { target: "被连机".into(), command: "echo hi-ctl; echo oops 1>&2; exit 3".into(), cwd: None, timeout_secs: None }).await;
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut done = None;
    for r in &replies {
        match r {
            Reply::ExecOut { stderr: false, data } => out.extend(control::decode_output(data)),
            Reply::ExecOut { stderr: true, data } => err.extend(control::decode_output(data)),
            Reply::ExecDone { code, signal, timed_out } => done = Some((*code, *signal, *timed_out)),
            Reply::Error { message } => panic!("出错：{message}"),
            _ => {}
        }
    }
    assert!(String::from_utf8_lossy(&out).contains("hi-ctl"));
    assert!(String::from_utf8_lossy(&err).contains("oops"));
    assert_eq!(done, Some((Some(3), None, false)));

    // 找不到设备：给错误，不是卡住
    let replies = ask(Request::Exec { target: "不存在的设备".into(), command: "true".into(), cwd: None, timeout_secs: None }).await;
    assert!(matches!(replies.last(), Some(Reply::Error { message }) if message.contains("没找到")), "{replies:?}");

    // 拉和推
    let src = temp_dir("control-src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("x.txt"), "x 的内容").unwrap();
    let to = temp_dir("control-to");
    let replies = ask(Request::Pull { target: "被连机".into(), paths: vec![src.join("x.txt").display().to_string()], to: to.clone() }).await;
    assert!(matches!(replies.last(), Some(Reply::Done { transfer }) if transfer.state == TransferState::Done), "{replies:?}");
    assert_eq!(std::fs::read_to_string(to.join("x.txt")).unwrap(), "x 的内容");

    let dest = temp_dir("control-dest");
    let replies = ask(Request::Send { target: "被连机".into(), paths: vec![to.join("x.txt")], to: Some(dest.display().to_string()) }).await;
    assert!(matches!(replies.last(), Some(Reply::Done { transfer }) if transfer.state == TransferState::Done), "{replies:?}");
    assert_eq!(std::fs::read_to_string(dest.join("x.txt")).unwrap(), "x 的内容");

    // 命令行中途走了：对方的命令要被取消
    let marker = temp_dir("control-cancel");
    std::fs::create_dir_all(&marker).unwrap();
    let pidfile = marker.join("pid");
    let req = Request::Exec { target: "被连机".into(), command: format!("echo $$ > {} ; sleep 60", pidfile.display()), cwd: None, timeout_secs: None };
    let dir = data_dir.clone();
    let cli = tokio::spawn(async move { control::request(&dir, &req, |_| {}).await });
    tokio::time::timeout(Duration::from_secs(20), async {
        while !pidfile.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("命令没起来");
    tokio::time::sleep(Duration::from_millis(300)).await;
    // 命令行走了：连接被丢掉
    cli.abort();
    let pid: u32 = std::fs::read_to_string(&pidfile).unwrap().trim().parse().unwrap();
    let alive = |pid: u32| std::process::Command::new("kill").args(["-0", &pid.to_string()]).stderr(std::process::Stdio::null()).status().unwrap().success();
    tokio::time::timeout(Duration::from_secs(15), async {
        while alive(pid) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("命令行走了以后对方的命令还在跑");

    remote.close();
    host.shutdown().await;
    guest.shutdown().await;
}

/// 本机连过的设备反过来连本机：不要配对密码，但一定要主人点同意；被拒绝后短时间内不再弹窗；
/// 没连过的陌生设备照旧要密码；从“连过的设备”里去掉以后又要密码；勾了受信的直接放行
#[tokio::test(flavor = "multi_thread")]
async fn connected_peer_comes_back_with_approval_only() {
    let start = |tag: &str, name: &str, delegate: Arc<TestDelegate>| {
        let (dir, name) = (temp_dir(tag), name.to_string());
        async move { Node::start(NodeConfig { data_dir: dir, device_name: Some(name), offline: true, ..Default::default() }, delegate).await.unwrap() }
    };
    let (a_delegate, b_delegate) = (TestDelegate::new(), TestDelegate::new());
    let a = start("mutual-a", "甲机", a_delegate.clone()).await;
    let b = start("mutual-b", "乙机", b_delegate.clone()).await;
    let stranger = start("mutual-c", "陌生机", TestDelegate::new()).await;
    a.host.set_password("abc234");
    b.host.set_password("zzz789");
    let (a_addr, b_addr) = (local_addr(&a), local_addr(&b));

    // 乙还没连过甲，甲也没连过乙：甲连乙要密码，不弹窗
    assert_eq!(rejected(a.connect_addr(b_addr.clone(), None).await), RejectCode::NeedPassword);
    assert_eq!(b_delegate.request_count(), 0);

    // 乙连甲（输对密码直接进，甲不弹窗）：乙记下“连过甲”
    a_delegate.set(Decision::Deny);
    b.connect_addr(a_addr.clone(), Some("abc234".into())).await.expect("乙应该连上甲").close();
    assert_eq!(a_delegate.request_count(), 0, "密码对了不该弹窗");
    assert!(b.host.connected.contains(&a.id()));

    // 甲反过来连乙，不带密码：乙弹窗，弹窗里写明是连过的设备；点同意就连上
    b_delegate.set(Decision::Allow { trust: false });
    a.connect_addr(b_addr.clone(), None).await.expect("乙点同意就该连上").close();
    assert_eq!(b_delegate.request_count(), 1);
    let req = b_delegate.requests.lock().unwrap()[0].clone();
    assert!(req.known, "弹窗要标明这是乙连过的设备");
    assert_eq!(req.name, "甲机");

    // 带着过期的错密码也一样走弹窗，不当成“密码错”
    a.connect_addr(b_addr.clone(), Some("xxxxxx".into())).await.expect("错密码不该挡住连过的设备").close();
    assert_eq!(b_delegate.request_count(), 2);

    // 连过的设备带对了密码：直接进，不弹窗
    a.connect_addr(b_addr.clone(), Some("zzz789".into())).await.expect("密码对了应该直接连上").close();
    assert_eq!(b_delegate.request_count(), 2, "密码对了不该弹窗");

    // 陌生设备照旧要密码，不弹窗
    assert_eq!(rejected(stranger.connect_addr(b_addr.clone(), None).await), RejectCode::NeedPassword);
    assert_eq!(b_delegate.request_count(), 2);

    // 主人拒绝：这次被拒，紧接着再来也直接被拒，不再弹窗
    b_delegate.set(Decision::Deny);
    assert_eq!(rejected(a.connect_addr(b_addr.clone(), None).await), RejectCode::Denied);
    assert_eq!(b_delegate.request_count(), 3);
    assert_eq!(rejected(a.connect_addr(b_addr.clone(), None).await), RejectCode::Denied);
    assert_eq!(b_delegate.request_count(), 3, "冷却期里不该再弹窗");

    // 乙把甲从“连过的设备”里去掉：又要密码
    assert!(b.host.connected.remove(&a.id().to_string()).unwrap());
    assert_eq!(rejected(a.connect_addr(b_addr.clone(), None).await), RejectCode::NeedPassword);

    // 互相信任：乙勾了信任甲，甲连乙既不要密码也不弹窗
    b.host.trust.add(&a.id(), "甲机", "macos").unwrap();
    let before = b_delegate.request_count();
    a.connect_addr(b_addr, None).await.expect("受信设备应该直接连上").close();
    assert_eq!(b_delegate.request_count(), before);

    for n in [a, b, stranger] {
        n.shutdown().await;
    }
}

/// 本机自己当作一条连接：不走网络，没有会话管理器（tmux）时新开的退回普通终端，照样能跑命令、拿到退出码
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn local_terminal_works_without_network_or_tmux() {
    use p2pcli_core::path::PathKind;
    let node = Node::start(
        NodeConfig {
            data_dir: temp_dir("local-term"),
            device_name: Some("本机".into()),
            offline: true,
            // 故意指向不存在的会话管理器，逼它退回普通终端
            session_program: Some("/不存在/tmux".into()),
            ..Default::default()
        },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    let local = node.local_remote().await;
    assert!(local.is_local() && !local.is_closed());
    assert_eq!(local.info.endpoint_id, node.id().to_string());
    assert_eq!(local.info.name, "本机");
    assert_eq!(local.path().kind, PathKind::Local);
    assert_eq!(local.stats(&node.endpoint).sent_bytes, 0);
    // 本机自己没有网络通道：跑命令、拉文件这些远程才有的功能要明确报错，不能卡住
    assert!(local.exec("true", None, None).await.is_err());

    let (mut input, mut output) = local.attach_terminal(None, 100, 30).await.expect("本机终端应该能开");
    assert!(!output.shell.is_empty());
    input.write(b"echo local-$((2+3)); exit 4\r").await.unwrap();
    let mut text = String::new();
    let code = loop {
        match tokio::time::timeout(Duration::from_secs(20), output.next()).await.expect("本机终端没反应").unwrap() {
            Some(TermEvent::Output(d)) => text.push_str(&String::from_utf8_lossy(&d)),
            Some(TermEvent::Exit(c)) => break c,
            None => panic!("没收到退出码"),
        }
    };
    assert!(text.contains("local-5"), "输出：{text}");
    assert_eq!(code, Some(4));

    // 输入关掉以后再写会报错，不会卡住或崩
    input.close();
    assert!(input.write(b"x").await.is_err());
    node.shutdown().await;
}

/// 本机的后台会话：新建、出现在列表里、能重新接回、能结束。要真的起 tmux，默认不跑
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux on macOS/Linux"]
async fn local_persistent_session_lists_reattaches_and_ends() {
    let node = Node::start(
        NodeConfig {
            data_dir: temp_dir("local-tmux"),
            device_name: Some("本机".into()),
            offline: true,
            // 系统里没有 tmux 时，用环境变量 P2PCLI_TMUX 指向软件打包的那份（开发时是 target/debug/tmux）
            session_program: std::env::var_os("P2PCLI_TMUX").map(Into::into),
            ..Default::default()
        },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    let local = node.local_remote().await;
    let (mut input, mut output) = local.attach_terminal(None, 100, 30).await.expect("本机后台会话应该能开");
    let id = output.session_id.clone();
    assert!(!id.is_empty(), "要拿到后台会话编号");
    input.write(b"echo first-$((3+4))\r").await.unwrap();
    read_until(&mut input, &mut output, "first-7").await;
    let sessions = local.list_terminals().await.unwrap();
    assert!(sessions.iter().any(|s| s.id == id), "新会话要出现在列表里：{sessions:?}");

    // 断开再接回同一个会话：之前的输出还在
    input.close();
    drop(output);
    let (mut input, mut output) = local.attach_terminal(Some(id.clone()), 100, 30).await.expect("应该能接回");
    assert_eq!(output.session_id, id);
    input.write(b"echo again-$((5+6))\r").await.unwrap();
    read_until(&mut input, &mut output, "again-11").await;

    input.close();
    drop(output);
    local.end_terminal(id.clone()).await.unwrap();
    let sessions = local.list_terminals().await.unwrap();
    assert!(sessions.iter().all(|s| s.id != id), "结束以后不该还在列表里");
    node.shutdown().await;
}

/// 别的设备（手机、别的电脑）开在本机上的会话：本机列表里也有，标着是谁开的，本机能接着用、能结束。
/// 连接方那边照旧只看得到自己的。要真的起 tmux，默认不跑
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux on macOS/Linux"]
async fn local_can_continue_sessions_opened_by_other_devices() {
    let node = Node::start(
        NodeConfig {
            data_dir: temp_dir("local-foreign"),
            device_name: Some("本机".into()),
            offline: true,
            session_program: std::env::var_os("P2PCLI_TMUX").map(Into::into),
            ..Default::default()
        },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    let phone_id = iroh::SecretKey::generate().public();
    let phone = phone_id.to_string();
    node.host.paired.add(&phone_id, "测试手机", "harmony").unwrap();
    // 手机开的会话：直接用会话管理器以手机的身份建一个
    let (_cmd, phone_session) = node.host.terminals.attach(&phone, None, 80, 24, &[]).await.expect("要能建会话");

    let local = node.local_remote().await;
    let compound = format!("{phone}-{phone_session}");
    let sessions = local.list_terminals().await.unwrap();
    let found = sessions.iter().find(|s| s.id == compound).unwrap_or_else(|| panic!("本机列表里要有手机开的会话：{sessions:?}"));
    let owner = found.owner.as_ref().expect("要标出是哪台设备开的");
    assert_eq!(owner.endpoint_id, phone);
    assert_eq!(owner.name, "测试手机");
    // 手机那边看自己的列表，编号还是原来的样子，也不带 owner
    let theirs = node.host.terminals.list(&phone).await.unwrap();
    assert!(theirs.iter().any(|s| s.id == phone_session && s.owner.is_none()));

    let (mut input, mut output) = local.attach_terminal(Some(compound.clone()), 100, 30).await.expect("本机要能接回手机开的会话");
    assert_eq!(output.session_id, compound, "接回后的编号要和列表里一样");
    input.write(b"echo shared-$((2+3))\r").await.unwrap();
    read_until(&mut input, &mut output, "shared-5").await;
    input.close();
    drop(output);

    local.end_terminal(compound.clone()).await.unwrap();
    assert!(node.host.terminals.list(&phone).await.unwrap().is_empty(), "本机结束以后手机那边也没了");
    node.shutdown().await;
}

/// 起一台离线的设备
async fn share_node(tag: &str, name: &str) -> (Arc<Node>, Arc<TestDelegate>) {
    let delegate = TestDelegate::new();
    let node = Node::start(
        NodeConfig {
            data_dir: temp_dir(tag),
            device_name: Some(name.into()),
            offline: true,
            session_program: std::env::var_os("P2PCLI_TMUX").map(Into::into),
            ..Default::default()
        },
        delegate.clone(),
    )
    .await
    .unwrap();
    (node, delegate)
}

/// 不带有效分享的设备进不来；换到分享的设备不算配对，除了分享的会话什么都碰不了。不用起 tmux
#[tokio::test(flavor = "multi_thread")]
async fn share_link_admits_a_limited_guest_only() {
    use p2pcli_core::client::{Auth, connect};
    use p2pcli_core::session_share::ShareJoin;

    let (host, delegate) = share_node("share-limited-host", "工作室").await;
    let (guest, _) = share_node("share-limited-guest", "手机").await;
    let (stranger, _) = share_node("share-limited-stranger", "别人").await;
    let owner = iroh::SecretKey::generate().public().to_string();
    let session = "a".repeat(32);
    let join = |token: Option<&str>| Auth { password: None, share: Some(ShareJoin { token: token.map(Into::into) }) };

    // 没分享过：说自己有分享也没用
    assert_eq!(rejected(connect(&guest.endpoint, local_addr(&host), &guest.me, join(None)).await), RejectCode::ShareInvalid);
    assert_eq!(rejected(connect(&guest.endpoint, local_addr(&host), &guest.me, join(Some("bad"))).await), RejectCode::ShareInvalid);

    let (share, token, _) = host.host.shares.invite(&owner, &session).unwrap();
    let remote = connect(&guest.endpoint, local_addr(&host), &guest.me, join(Some(&token))).await.expect("链接有效就该连上");
    assert!(remote.info.limited);
    assert_eq!(remote.info.shared_session.as_deref(), Some(format!("{owner}-{session}").as_str()));
    assert_eq!(delegate.request_count(), 0, "不用主人点同意");
    assert!(!host.host.paired.contains(&guest.id()) && !host.host.trust.contains(&guest.id()), "不能算配对过的设备");
    // 链接只能用一次
    assert_eq!(rejected(connect(&stranger.endpoint, local_addr(&host), &stranger.me, join(Some(&token))).await), RejectCode::ShareInvalid);

    // 别的功能都不行
    let denied = |e: anyhow::Error| assert!(format!("{e:#}").contains("只分享了会话"), "{e:#}");
    denied(remote.open_ephemeral_terminal(80, 24).await.err().expect("不能开临时终端"));
    denied(remote.open_terminal(80, 24).await.err().expect("不能新开会话"));
    denied(remote.installed_agents(false).await.unwrap_err());
    denied(remote.end_terminal(session.clone()).await.unwrap_err());
    let mut exec = remote.exec("echo hi", None, Some(5)).await.unwrap();
    denied(exec.next().await.err().expect("不能跑命令"));
    assert!(remote.request_trust().await.is_err(), "不能让对方信任自己");
    assert!(remote.list_dir(String::new()).await.is_err() && remote.list_entries(String::new()).await.is_err());
    // 没分享给它的会话接不上，包括猜出来的编号
    for id in [session.clone(), format!("{owner}-{}", "b".repeat(32)), format!("{}-{session}", guest.id())] {
        let e = remote.attach_terminal(Some(id), 80, 24).await.err().expect("没分享的会话不能接");
        assert!(format!("{e:#}").contains("没有分享给这台设备"), "{e:#}");
    }

    // 不用链接也能再连；取消以后马上断开，再连也不行
    let again = connect(&guest.endpoint, local_addr(&host), &guest.me, join(None)).await.expect("用过分享的能直接再连");
    assert!(again.info.limited && again.info.shared_session.is_none());
    host.host.revoke_share(&owner, &session, &share);
    let reason = tokio::time::timeout(Duration::from_secs(5), remote.closed()).await.expect("取消后要断开");
    assert!(reason.contains("取消"), "{reason}");
    assert_eq!(rejected(connect(&guest.endpoint, local_addr(&host), &guest.me, join(None)).await), RejectCode::ShareInvalid);
    for n in [&host, &guest, &stranger] {
        n.shutdown().await;
    }
}

/// 没连过的设备靠分享连上，记成只有分享；以前正常连过的不降级，下次还按平常的连接来
#[tokio::test(flavor = "multi_thread")]
async fn joining_a_share_keeps_a_known_device_unrestricted() {
    let (host, _) = share_node("share-keep-host", "工作室").await;
    let (fresh, _) = share_node("share-keep-fresh", "新设备").await;
    let (known, _) = share_node("share-keep-known", "老设备").await;
    known.host.connected.add(&host.id(), "工作室", "macos").unwrap();
    let owner = iroh::SecretKey::generate().public().to_string();
    let id = host.id().to_string();
    for (node, marked) in [(&fresh, true), (&known, false)] {
        let (_, token, _) = host.host.shares.invite(&owner, &"a".repeat(32)).unwrap();
        let remote = node.join_share(&host.share_link(&token).await).await.unwrap();
        assert!(remote.info.limited);
        assert_eq!(node.recent.is_shared_host(&id), marked);
    }
    // 牵线服务器问不到设备码，也要记进历史，以后能从列表打开；但不能顶掉别的设备的记录
    let join = |code: &'static str| {
        let (_, token, _) = host.host.shares.invite(&owner, &"a".repeat(32)).unwrap();
        p2pcli_core::ticket::build_share_link(&local_addr(&host), &[], "工作室", Some(code), &token)
    };
    let recorded = |code: &str| fresh.recent.list().into_iter().find(|d| d.code == code).map(|d| d.endpoint_id);
    let other = p2pcli_core::store::RecentDevice {
        code: "987654321".into(),
        endpoint_id: "f".repeat(64),
        name: "别的设备".into(),
        platform: "macos".into(),
        sort_at: 0,
        last_used: 1,
    };
    fresh.recent.upsert(other).unwrap();
    fresh.join_share(&join("987654321")).await.unwrap();
    assert_eq!(recorded("987654321"), Some("f".repeat(64)));
    fresh.join_share(&join("123456789")).await.unwrap();
    assert_eq!(recorded("123456789"), Some(id));
    for n in [&host, &fresh, &known] {
        n.shutdown().await;
    }
}

/// 整条路走一遍：A 在 B 上开会话、分享，从没连过 B 的 C 打开链接就能用这一个会话，两边看到的一样；
/// A 取消以后 C 的终端马上断。要真的起 tmux，默认不跑
#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires tmux on macOS/Linux"]
async fn shared_session_is_used_by_a_device_that_never_paired() {
    let (b, _) = share_node("share-b", "B-Mac").await;
    let (a, _) = share_node("share-a", "A-Mac").await;
    let (c, _) = share_node("share-c", "C-iPhone").await;
    b.host.set_password("abc234");
    let on_a = a.connect_addr(local_addr(&b), Some("abc234".into())).await.unwrap();
    let (mut a_in, mut a_out) = on_a.open_terminal(100, 30).await.unwrap();
    let (mut other_in, other_out) = on_a.open_terminal(100, 30).await.unwrap();
    let (session, other) = (a_out.session_id.clone(), other_out.session_id.clone());
    a_in.write(b"echo from-a-$((2+3))\r").await.unwrap();
    read_until(&mut a_in, &mut a_out, "from-a-5").await;

    // 链接里带的地址是真实网卡的，测试走本机回环，这里只借它的口令
    let share = on_a.share_session(session.clone()).await.unwrap();
    let mut ticket = p2pcli_core::ticket::parse_share_link(&share.link).unwrap();
    assert_eq!(ticket.endpoint_id, b.id());
    ticket.hints = local_addr(&b).ip_addrs().copied().collect();
    let link = p2pcli_core::ticket::build_share_link(&ticket.to_endpoint_addr(), &[], "B-Mac", None, &ticket.token);

    let on_c = c.join_share(&link).await.expect("没连过 B 也能用分享");
    assert!(on_c.info.limited && !c.host.connected.contains(&b.id()));
    let shown = on_c.info.shared_session.clone().unwrap();
    assert_eq!(shown, format!("{}-{session}", a.id()));
    let sessions = on_c.list_terminals().await.unwrap();
    assert_eq!(sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [shown.as_str()], "只看得到分享的那个");
    assert_eq!(sessions[0].owner.as_ref().unwrap().name, "A-Mac");
    assert!(on_c.attach_terminal(Some(format!("{}-{other}", a.id())), 80, 24).await.is_err(), "A 的别的会话不行");

    let (mut c_in, mut c_out) = on_c.attach_terminal(Some(shown.clone()), 100, 30).await.unwrap();
    assert_eq!(c_out.session_id, shown);
    read_until(&mut c_in, &mut c_out, "from-a-5").await;
    c_in.write(b"echo from-c-$((3+4))\r").await.unwrap();
    read_until(&mut c_in, &mut c_out, "from-c-7").await;
    read_until(&mut a_in, &mut a_out, "from-c-7").await;
    assert!(on_c.end_terminal(shown.clone()).await.is_err(), "C 不能结束会话");
    assert!(on_c.share_session(shown.clone()).await.is_err(), "C 不能再分享");

    // A 看得到分享给了谁，取消后 C 的终端说明原因、马上断开，A 不受影响
    let shares = on_a.session_shares(session.clone()).await.unwrap();
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].guest.as_ref().unwrap().name, "C-iPhone");
    assert_eq!(on_a.list_terminals().await.unwrap().iter().find(|s| s.id == session).unwrap().shared, 1);
    on_a.revoke_session_share(session.clone(), shares[0].id.clone()).await.unwrap();
    let why = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match c_out.next().await {
                Ok(Some(TermEvent::Output(_))) => {}
                other => return format!("{other:?}"),
            }
        }
    })
    .await
    .expect("取消后终端要断开");
    assert!(why.contains("取消"), "{why}");
    a_in.write(b"echo still-$((4+4))\r").await.unwrap();
    read_until(&mut a_in, &mut a_out, "still-8").await;

    // 会话结束，分享跟着作废
    let share = on_a.share_session(other.clone()).await.unwrap();
    other_in.close();
    on_a.end_terminal(other).await.unwrap();
    let token = p2pcli_core::ticket::parse_share_link(&share.link).unwrap().token;
    let guest = p2pcli_core::session_share::ShareGuest { endpoint_id: c.id().to_string(), name: "C".into(), platform: "ios".into() };
    assert!(b.host.shares.redeem(&token, guest).is_none());
    on_a.end_terminal(session).await.unwrap();
    for n in [&a, &b, &c] {
        n.shutdown().await;
    }
}

/// 拥塞控制按链路延迟自动选：本机回环延迟接近 0，要保持 Cubic（BBR3 在低延迟链路上更慢）。
/// 跨境这类长延迟、有丢包的链路选 BBR3，在 tests/lossy_link.rs 里用模拟链路验证（手动跑）
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn congestion_control_stays_cubic_on_a_fast_local_link() {
    let (host, _delegate, guest, remote) = paired_pair("congestion").await;
    // 先跑点数据，攒够确认次数，算法才会判断
    let (out, _, _) = run_exec(&remote, "seq 1 60000", None, None).await.unwrap();
    assert!(!out.is_empty());
    assert_eq!(remote.congestion_algorithm(), Some("cubic"));
    remote.close();
    host.shutdown().await;
    guest.shutdown().await;
}

/// 传文件在本机回环上的上限：读盘、BLAKE3 校验、QUIC、写盘都算在内，网络几乎不拖后腿。
/// 用来确认广域网上慢的时候，问题不在软件自己的这些环节。手动跑：
///   cargo test -p p2pcli-core --test e2e -- --ignored --nocapture file_transfer_loopback_throughput
#[tokio::test(flavor = "multi_thread")]
#[ignore = "手动跑的性能测量"]
async fn file_transfer_loopback_throughput() {
    let delegate = TestDelegate::new();
    let host = Node::start(
        NodeConfig { data_dir: temp_dir("tput-host"), device_name: Some("收件机".into()), offline: true, inbox_dir: Some(temp_dir("tput-inbox")), ..Default::default() },
        delegate.clone(),
    )
    .await
    .unwrap();
    let sender = Node::start(
        NodeConfig { data_dir: temp_dir("tput-sender"), device_name: Some("发件机".into()), offline: true, ..Default::default() },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    host.host.set_password("abc234");
    let addr = local_addr(&host);
    delegate.set(Decision::Allow { trust: false });
    sender.connect_addr(addr.clone(), Some("abc234".into())).await.expect("应该连上").close();

    let src = temp_dir("tput-src");
    std::fs::create_dir_all(&src).unwrap();
    let file = src.join("big.bin");
    let mib = 256usize;
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&file).unwrap();
        let block: Vec<u8> = (0..1_048_576u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
        for _ in 0..mib {
            f.write_all(&block).unwrap();
        }
    }
    let started = std::time::Instant::now();
    let t = sender.send_files(addr, "收件机", vec![file]).await;
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    println!("\n本机回环传 {mib} MiB：{secs:.2} 秒，{:.0} MiB/s（{:.0} Mbps）", mib as f64 / secs, mib as f64 * 8.0 * 1.048576 / secs);
    host.shutdown().await;
    sender.shutdown().await;
}

/// 起一台收件机和一台发件机（都用默认的并发分段），发件机连过收件机，收件机认识它
async fn lane_pair(tag: &str, host_lanes: Option<u32>) -> (Arc<Node>, Arc<Node>, std::path::PathBuf, EndpointAddr) {
    let delegate = TestDelegate::new();
    let inbox = temp_dir(&format!("{tag}-inbox"));
    let host = Node::start(
        NodeConfig { data_dir: temp_dir(&format!("{tag}-host")), device_name: Some("收件机".into()), offline: true, inbox_dir: Some(inbox.clone()), file_lanes: host_lanes, ..Default::default() },
        delegate.clone(),
    )
    .await
    .unwrap();
    let sender = Node::start(
        NodeConfig { data_dir: temp_dir(&format!("{tag}-sender")), device_name: Some("发件机".into()), offline: true, ..Default::default() },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    host.host.set_password("abc234");
    let addr = local_addr(&host);
    delegate.set(Decision::Allow { trust: false });
    sender.connect_addr(addr.clone(), Some("abc234".into())).await.expect("应该连上").close();
    (host, sender, inbox, addr)
}

/// 并发分段传输：大文件切成多段多条流一起发，小文件、空文件、可执行文件、文件夹也都原样收到
#[tokio::test(flavor = "multi_thread")]
async fn parallel_transfer_delivers_every_kind_of_file() {
    let (host, sender, inbox, addr) = lane_pair("lanes", None).await;
    let src = temp_dir("lanes-src");
    std::fs::create_dir_all(src.join("proj/sub")).unwrap();
    let big: Vec<u8> = (0..40_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    std::fs::write(src.join("big.bin"), &big).unwrap();
    std::fs::write(src.join("empty.txt"), b"").unwrap();
    for i in 0..150 {
        std::fs::write(src.join(format!("proj/sub/f{i:03}.txt")), format!("第 {i} 个文件").repeat(i + 1)).unwrap();
    }
    std::fs::write(src.join("proj/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(src.join("proj/run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let t = sender.send_files(addr, "收件机", vec![src.join("big.bin"), src.join("empty.txt"), src.join("proj")]).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert!(t.lanes > 1, "大文件应该用多条流并发发，实际 {} 条", t.lanes);
    assert_eq!(t.done, t.total);
    assert_eq!(t.files, 1 + 1 + 150 + 1);
    let dest = inbox.join("发件机");
    let got = std::fs::read(dest.join("big.bin")).unwrap();
    assert_eq!(got.len(), big.len());
    assert!(got == big, "大文件内容对不上");
    assert_eq!(std::fs::read(dest.join("empty.txt")).unwrap(), b"");
    for i in 0..150 {
        assert_eq!(std::fs::read_to_string(dest.join(format!("proj/sub/f{i:03}.txt"))).unwrap(), format!("第 {i} 个文件").repeat(i + 1));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(std::fs::metadata(dest.join("proj/run.sh")).unwrap().permissions().mode() & 0o111, 0, "可执行权限要保留");
    }
    // 收件机那边的记录也是并发的，收件记录和通知照常
    let received = host.files.transfers().into_iter().next().unwrap();
    assert!(received.lanes > 1 && received.state == TransferState::Done);
    assert_eq!(host.files.inbox(1)[0].from_name, "发件机");
    // 收完不留半截文件和进度文件
    let leftovers: Vec<_> = std::fs::read_dir(inbox.join(".partial")).unwrap().flatten().map(|e| e.file_name()).collect();
    assert!(leftovers.is_empty(), "不该留下：{leftovers:?}");

    // 再发一次：不盖已有的，加编号
    let t = sender.send_files(local_addr(&host), "收件机", vec![src.join("big.bin")]).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert!(std::fs::read(dest.join("big (1).bin")).unwrap() == big);

    host.shutdown().await;
    sender.shutdown().await;
    let _ = std::fs::remove_dir_all(&src);
}

/// 对方是旧版本（或者关了并发）：自动退回一条流，照样传得完
#[tokio::test(flavor = "multi_thread")]
async fn parallel_transfer_falls_back_when_the_receiver_has_no_lanes() {
    let (host, sender, inbox, addr) = lane_pair("lanes-off", Some(0)).await;
    let src = temp_dir("lanes-off-src");
    std::fs::create_dir_all(&src).unwrap();
    let data: Vec<u8> = (0..12_000_000u32).map(|i| (i.wrapping_mul(40503) >> 8) as u8).collect();
    std::fs::write(src.join("a.bin"), &data).unwrap();
    let t = sender.send_files(addr, "收件机", vec![src.join("a.bin")]).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert_eq!(t.lanes, 0, "对方不支持并发，应该是一条流");
    assert!(std::fs::read(inbox.join("发件机/a.bin")).unwrap() == data);
    host.shutdown().await;
    sender.shutdown().await;
    let _ = std::fs::remove_dir_all(&src);
}

/// 传到一半断了，再发同一个文件：已经校验通过的段不重发，接着传；最后内容完全一致
#[tokio::test(flavor = "multi_thread")]
async fn parallel_transfer_resumes_from_the_verified_segments() {
    let (host, sender, inbox, addr) = lane_pair("lanes-resume", None).await;
    let src = temp_dir("lanes-resume-src");
    std::fs::create_dir_all(&src).unwrap();
    let data: Vec<u8> = (0..96_000_000u32).map(|i| (i.wrapping_mul(2246822519) >> 24) as u8).collect();
    std::fs::write(src.join("big.bin"), &data).unwrap();

    // 发到收件机至少有一段校验通过（进度文件里有记录），就把发送方掐掉
    let partial = inbox.join(".partial");
    let verified = || -> usize {
        std::fs::read_dir(&partial)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().ends_with(".segs"))
            .filter_map(|p| std::fs::read(p).ok())
            .filter_map(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .map(|v| v["done"].as_array().map_or(0, Vec::len))
            .sum()
    };
    let first = {
        let (sender, addr, file) = (sender.clone(), addr.clone(), src.join("big.bin"));
        tokio::spawn(async move { sender.send_files(addr, "收件机", vec![file]).await })
    };
    tokio::time::timeout(Duration::from_secs(60), async {
        while verified() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("收件机一直没有校验通过的段");
    first.abort();
    let _ = first.await;
    // 等收件机发现断了、把这次传输结束
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if host.files.transfers().first().is_some_and(|t| t.finished()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("收件机没发现断了");
    assert_eq!(host.files.transfers()[0].state, TransferState::Failed);

    // 留下了半截文件和进度文件，进度里有已经校验过的段，但不是全部
    let kept = verified();
    assert!((2..12).contains(&kept), "进度里应该有一部分段，实际 {kept}");

    // 再发一次：接着传，收到的内容和原文件完全一致
    let t = sender.send_files(addr, "收件机", vec![src.join("big.bin")]).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert!(std::fs::read(inbox.join("发件机/big.bin")).unwrap() == data, "续传后的内容对不上");
    assert!(std::fs::read_dir(&partial).unwrap().flatten().next().is_none(), "收完不该留半截文件和进度文件");

    host.shutdown().await;
    sender.shutdown().await;
    let _ = std::fs::remove_dir_all(&src);
}

/// 远程编辑走真连接：列目录、打开超过单帧的大文件、保存、冲突、强制覆盖
#[tokio::test(flavor = "multi_thread")]
async fn remote_edit_round_trip_over_connection() {
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("edit-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("edit-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();

    let work = temp_dir("edit-work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    // 1.5 MB 多字节文本：跨好几帧，分块边界会切在汉字中间
    let big: String = "第一行，中文 abc\r\n".repeat(60_000);
    let file = work.join("src").join("main.rs");
    std::fs::write(&file, format!("\u{feff}{big}")).unwrap();

    let listing = remote.list_entries(work.to_string_lossy().into_owned()).await.unwrap();
    assert_eq!(listing.entries.iter().map(|e| (e.name.as_str(), e.dir)).collect::<Vec<_>>(), [("src", true)]);

    let path = file.to_string_lossy().into_owned();
    let (meta, text) = remote.read_file(path.clone(), false).await.unwrap();
    assert!(meta.bom && !meta.readonly);
    assert_eq!(text, big);

    let edited = format!("// 改过\r\n{text}");
    let saved = remote.write_file(path.clone(), edited.clone(), meta.bom, Some(meta.hash.clone()), false).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("\u{feff}{edited}"));

    // 被连电脑上别的程序改了文件：拿旧哈希保存要报冲突，文件不能被盖掉
    std::fs::write(&file, "changed by agent").unwrap();
    let err = remote.write_file(path.clone(), "mine".into(), false, Some(saved.hash.clone()), false).await.unwrap_err();
    assert!(err.to_string().contains(p2pcli_core::remote_fs::CONFLICT), "{err:#}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed by agent");
    remote.write_file(path.clone(), "mine".into(), false, Some(saved.hash), true).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");

    assert!(remote.read_file(work.to_string_lossy().into_owned(), false).await.unwrap_err().to_string().contains("目录"));

    std::fs::remove_dir_all(&work).ok();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 远程编辑第二阶段走真连接：搜索、文件列表、新建、改名、查状态、Git 状态和 Git 版本
#[tokio::test(flavor = "multi_thread")]
async fn remote_edit_ops_over_connection() {
    use p2pcli_core::remote_ops::{EditReply, EditRequest};
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("ops-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("ops-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();

    let work = temp_dir("ops-work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("src/lib.rs"), "fn needle() {}\n").unwrap();
    let root = work.to_string_lossy().into_owned();

    let EditReply::Search { result } = remote.edit(EditRequest::Search { root: root.clone(), query: "needle".into(), regex: false, case_sensitive: false, whole_word: false }).await.unwrap() else { panic!() };
    assert_eq!(result.files.len(), 1);
    assert_eq!((result.files[0].matches[0].line, result.files[0].matches[0].col), (1, 4));

    let new_file = work.join("src/new.rs").to_string_lossy().into_owned();
    assert_eq!(remote.edit(EditRequest::CreateFile { path: new_file.clone() }).await.unwrap(), EditReply::Done);
    let renamed = work.join("src/renamed.rs").to_string_lossy().into_owned();
    remote.edit(EditRequest::Rename { from: new_file.clone(), to: renamed.clone() }).await.unwrap();
    let EditReply::Files { list } = remote.edit(EditRequest::ListFiles { root: root.clone() }).await.unwrap() else { panic!() };
    assert_eq!(list.files, ["src/lib.rs", "src/renamed.rs"]);
    let EditReply::Stats { stats } = remote.edit(EditRequest::Stat { paths: vec![new_file, renamed] }).await.unwrap() else { panic!() };
    assert!(stats[0].is_none() && stats[1].is_some());

    // 有 git 时：状态和最新提交里的版本
    let git = |args: &[&str]| std::process::Command::new("git").arg("-C").arg(&work).args(args).output().is_ok_and(|o| o.status.success());
    if git(&["init", "-q", "-b", "main"]) && git(&["-c", "user.name=t", "-c", "user.email=t@e", "commit", "-q", "--allow-empty", "-m", "x"]) {
        git(&["add", "src/lib.rs"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@e", "commit", "-q", "-m", "lib"]);
        std::fs::write(work.join("src/lib.rs"), "fn changed() {}\n").unwrap();
        let EditReply::Git { status: Some(status) } = remote.edit(EditRequest::GitStatus { root: root.clone() }).await.unwrap() else { panic!() };
        assert!(status.entries.iter().any(|e| e.path == "src/lib.rs" && e.status == " M"), "{status:?}");
        let (meta, text) = remote.read_file(work.join("src/lib.rs").to_string_lossy().into_owned(), true).await.unwrap();
        assert_eq!(text, "fn needle() {}\n");
        assert!(meta.readonly);
    }

    std::fs::remove_dir_all(&work).ok();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 语言服务的管子：调试构建里的 echo 是 cat，发什么回什么；走网络和本机各试一次
#[cfg(unix)]
#[tokio::test]
async fn lsp_stream_over_connection_and_local() {
    use p2pcli_core::client::LspEvent;
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("lsp-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("lsp-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();
    let local = guest.local_remote().await;

    let work = temp_dir("lsp-work");
    std::fs::create_dir_all(work.join("pkg")).unwrap();
    std::fs::write(work.join("pkg/go.mod"), "module x\n").unwrap();
    let file = work.join("pkg/main.go").to_string_lossy().into_owned();
    let root = work.to_string_lossy().into_owned();

    for remote in [&remote, &local] {
        let (started, mut input, mut output) = remote.open_lsp("echo".into(), file.clone(), root.clone()).await.unwrap();
        assert_eq!(started.server, "cat");
        assert_eq!(started.root, root);
        // 比单帧上限大的消息也要完整送到
        let big = format!(r#"{{"jsonrpc":"2.0","method":"x","params":"{}"}}"#, "中".repeat(600_000));
        for body in [r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#.to_string(), big.clone()] {
            // 边发边收：大消息塞满管道时，回显不读走 cat 就写不动
            let (sent, got) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(input.send(body.as_bytes()), output.next()) }).await.unwrap();
            sent.unwrap();
            match got.unwrap() {
                Some(LspEvent::Message(m)) => assert_eq!(m, body),
                _ => panic!("没收到回显"),
            }
        }
        // 关掉输入：语言服务跟着结束，流随之结束（或者先收到它退出的消息）
        input.close();
        match tokio::time::timeout(Duration::from_secs(10), output.next()).await.expect("关掉输入后流没有结束") {
            Ok(Some(LspEvent::Exited(message))) => assert!(message.contains("cat"), "{message}"),
            Ok(None) => {}
            Err(e) => panic!("{e:#}"),
            Ok(Some(LspEvent::Message(m))) => panic!("意外的消息：{m}"),
        }
    }
    let missing = remote.open_lsp("nope".into(), file.clone(), root.clone()).await.err().unwrap();
    assert!(format!("{missing:#}").contains("不支持"));

    std::fs::remove_dir_all(&work).ok();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 真的语言服务：本机有 clangd 时手动跑（cargo test -- --ignored lsp_real）。Mac 装了 Xcode 命令行工具就有
#[tokio::test]
#[ignore]
async fn lsp_real_clangd() {
    use p2pcli_core::client::LspEvent;
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("lspr-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("lspr-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();

    let work = temp_dir("lspr-work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("compile_flags.txt"), "-std=c11\n").unwrap();
    let main = work.join("src/main.c");
    let text = "int add_numbers(int a, int b) { return a + b; }\nint main(void) { return add_num }\n";
    std::fs::write(&main, text).unwrap();
    let uri = |p: &std::path::Path| format!("file://{}", p.display());
    let (started, mut input, mut output) = remote.open_lsp("c".into(), main.to_string_lossy().into(), work.to_string_lossy().into()).await.unwrap();
    assert_eq!(started.server, "clangd");
    assert_eq!(started.root, work.to_string_lossy());

    let send = |v: serde_json::Value| v.to_string();
    input.send(send(serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":uri(&work),"capabilities":{}}})).as_bytes()).await.unwrap();
    let mut next_reply = async |id: i64| loop {
        match tokio::time::timeout(Duration::from_secs(30), output.next()).await.unwrap().unwrap() {
            Some(LspEvent::Message(m)) => {
                let v: serde_json::Value = serde_json::from_str(&m).unwrap();
                if v["id"] == id && v.get("method").is_none() { return v; }
            }
            Some(LspEvent::Exited(reason)) => panic!("语言服务提前结束：{reason}"),
            None => panic!("语言服务提前结束"),
        }
    };
    let init = next_reply(1).await;
    assert!(init["result"]["capabilities"]["completionProvider"].is_object(), "{init}");
    input.send(send(serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}})).as_bytes()).await.unwrap();
    input.send(send(serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri(&main),"languageId":"c","version":1,"text":text}}})).as_bytes()).await.unwrap();
    input.send(send(serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri(&main)},"position":{"line":1,"character":32}}})).as_bytes()).await.unwrap();
    let completion = next_reply(2).await;
    let items = completion["result"]["items"].as_array().or(completion["result"].as_array()).cloned().unwrap_or_default();
    assert!(items.iter().any(|i| i["filterText"] == "add_numbers" || i["label"].as_str().is_some_and(|l| l.contains("add_numbers"))), "{completion}");

    input.close();
    std::fs::remove_dir_all(&work).ok();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// TypeScript 7 自带的语言服务：借用桌面端前端装的 typescript（7.x），手动跑（cargo test -- --ignored lsp_real）
#[cfg(unix)]
#[tokio::test]
#[ignore]
async fn lsp_real_typescript_native() {
    use p2pcli_core::client::LspEvent;
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("lspts-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("lspts-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();

    let work = temp_dir("lspts-work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("tsconfig.json"), r#"{"compilerOptions":{"strict":true}}"#).unwrap();
    std::os::unix::fs::symlink(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../node_modules").canonicalize().unwrap(), work.join("node_modules")).unwrap();
    std::fs::write(work.join("src/util.ts"), "export function addNumbers(a: number, b: number) { return a + b; }\n").unwrap();
    let main = work.join("src/main.ts");
    let text = "import { addNumbers } from './util';\naddNum\n";
    std::fs::write(&main, text).unwrap();
    let uri = |p: &std::path::Path| format!("file://{}", p.display());
    let (started, mut input, mut output) = remote.open_lsp("typescript".into(), main.to_string_lossy().into(), work.to_string_lossy().into()).await.unwrap();
    assert!(started.server.starts_with("TypeScript 7"), "{}", started.server);

    let send = |v: serde_json::Value| v.to_string();
    input.send(send(serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":uri(&work),"capabilities":{}}})).as_bytes()).await.unwrap();
    // 等某个请求的回复；语言服务反过来问的（要配置、注册能力）都回空，和编辑器一样
    async fn next_reply(input: &mut p2pcli_core::client::LspInput, output: &mut p2pcli_core::client::LspOutput, id: i64) -> serde_json::Value {
        loop {
            match tokio::time::timeout(Duration::from_secs(30), output.next()).await.unwrap().unwrap() {
                Some(LspEvent::Message(m)) => {
                    let v: serde_json::Value = serde_json::from_str(&m).unwrap();
                    if v["id"] == id && v.get("method").is_none() { return v; }
                    if v.get("method").is_some() && v.get("id").is_some() {
                        let result = if v["method"] == "workspace/configuration" {
                            serde_json::Value::Array(vec![serde_json::Value::Null; v["params"]["items"].as_array().map_or(0, Vec::len)])
                        } else { serde_json::Value::Null };
                        input.send(serde_json::json!({"jsonrpc":"2.0","id":v["id"],"result":result}).to_string().as_bytes()).await.unwrap();
                    }
                }
                Some(LspEvent::Exited(reason)) => panic!("语言服务提前结束：{reason}"),
                None => panic!("语言服务提前结束"),
            }
        }
    }
    let init = next_reply(&mut input, &mut output, 1).await;
    assert!(init["result"]["capabilities"]["completionProvider"].is_object(), "{init}");
    input.send(send(serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}})).as_bytes()).await.unwrap();
    input.send(send(serde_json::json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri(&main),"languageId":"typescript","version":1,"text":text}}})).as_bytes()).await.unwrap();
    input.send(send(serde_json::json!({"jsonrpc":"2.0","id":2,"method":"textDocument/completion","params":{"textDocument":{"uri":uri(&main)},"position":{"line":1,"character":6}}})).as_bytes()).await.unwrap();
    let completion = next_reply(&mut input, &mut output, 2).await;
    let items = completion["result"]["items"].as_array().or(completion["result"].as_array()).cloned().unwrap_or_default();
    assert!(items.iter().any(|i| i["label"] == "addNumbers"), "{}", completion.to_string().chars().take(500).collect::<String>());

    input.close();
    std::fs::remove_dir_all(&work).ok();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 端口转发：对方电脑上的服务（这里是个回显服务）经 P2P 接到本机端口
#[tokio::test]
async fn port_forward_over_connection() {
    use p2pcli_core::ports::Forward;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("pf-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("pf-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = Arc::new(guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap());
    let local = Arc::new(guest.local_remote().await);

    // “对方电脑上的开发服务器”。测试里两边是同一台电脑，它要占着 127.0.0.1 的这个端口号，
    // 不然转发会抢到同号端口，对方连 localhost 时连回转发自己
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                while let Ok(n) = s.read(&mut buf).await { if n == 0 || s.write_all(&buf[..n]).await.is_err() { break; } }
            });
        }
    });

    // 对方电脑上没有服务的端口：开始时就报错
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let err = Forward::start(remote.clone(), closed, None).await.err().expect("没有服务的端口应该报错");
    assert!(format!("{err:#}").contains("没有服务"), "{err:#}");
    assert!(remote.list_ports().await.is_ok());

    // 本机自己不用转发，直接用 localhost
    assert!(Forward::start(local.clone(), port, None).await.is_err());

    {
        let forward = Forward::start(remote.clone(), port, None).await.unwrap();
        // 回显服务占着同一个端口号（同一台电脑），本机换了一个
        assert_ne!(forward.local_port, 0);
        let echo = async |payload: Vec<u8>| {
            let mut c = tokio::net::TcpStream::connect(("127.0.0.1", forward.local_port)).await.unwrap();
            let (mut r, mut w) = c.split();
            let send = async { w.write_all(&payload).await.unwrap(); w.shutdown().await.unwrap(); };
            let mut back = Vec::new();
            let recv = async { r.read_to_end(&mut back).await.unwrap(); };
            tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(send, recv) }).await.unwrap();
            assert_eq!(back, payload);
        };
        // 几个连接一起，各自一条流
        let big: Vec<u8> = (0..1_000_000u32).map(|i| i as u8).collect();
        tokio::join!(echo(b"hello".to_vec()), echo(big), echo("中文".as_bytes().to_vec()));
        let local_port = forward.local_port;
        drop(forward);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", local_port)).await.is_err(), "停止以后本机端口应该关掉");
    }

    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}


/// 记住的端口转发：固定本机端口，端口被占时等着；连接断了，下一个连接进来时自己重连
#[tokio::test]
async fn kept_forward_reconnects() {
    use p2pcli_core::ports::{Forward, RemoteSource};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("kf-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("kf-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();

    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                while let Ok(n) = s.read(&mut buf).await { if n == 0 || s.write_all(&buf[..n]).await.is_err() { break; } }
            });
        }
    });

    // 连接从这里拿：现有的还活着就用，断了就重新连，记下连了几次
    let current: Arc<std::sync::Mutex<Option<Arc<p2pcli_core::client::RemoteHost>>>> = Default::default();
    let dials = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let source: RemoteSource = {
        let (guest, addr, current, dials) = (guest.clone(), local_addr(&host), current.clone(), dials.clone());
        Arc::new(move || {
            let (guest, addr, current, dials) = (guest.clone(), addr.clone(), current.clone(), dials.clone());
            Box::pin(async move {
                if let Some(r) = current.lock().unwrap().clone().filter(|r| !r.is_closed()) { return Ok(r); }
                dials.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let r = Arc::new(guest.connect_addr(addr, Some("abc234".into())).await.map_err(|e| anyhow::anyhow!("{e:?}"))?);
                *current.lock().unwrap() = Some(r.clone());
                Ok(r)
            })
        })
    };

    // 本机端口先被别的程序占着：转发等着，说明原因
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let local_port = blocker.local_addr().unwrap().port();
    let forward = Forward::keep(source, port, local_port);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(forward.problem().is_some_and(|p| p.contains("占着")), "{:?}", forward.problem());
    assert_eq!(dials.load(std::sync::atomic::Ordering::SeqCst), 0, "没人用之前不该去连对方");
    drop(blocker);

    let echo = async |payload: &[u8]| {
        let mut c = None;
        for _ in 0..100 {
            if let Ok(s) = tokio::net::TcpStream::connect(("127.0.0.1", local_port)).await { c = Some(s); break; }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let mut c = c.expect("本机端口一直没开始听");
        let (mut r, mut w) = c.split();
        let send = async { w.write_all(payload).await.unwrap(); w.shutdown().await.unwrap(); };
        let mut back = Vec::new();
        let recv = async { r.read_to_end(&mut back).await.unwrap(); };
        tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(send, recv) }).await.unwrap();
        assert_eq!(back, payload);
    };
    echo(b"first").await;
    assert!(forward.problem().is_none(), "{:?}", forward.problem());
    assert_eq!(dials.load(std::sync::atomic::Ordering::SeqCst), 1);

    // 连接断了（关了标签、网络断了）：转发还在，下一个连接进来时重连
    current.lock().unwrap().clone().unwrap().close();
    tokio::time::sleep(Duration::from_millis(200)).await;
    echo("第二次".as_bytes()).await;
    assert_eq!(dials.load(std::sync::atomic::Ordering::SeqCst), 2);

    drop(forward);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", local_port)).await.is_err(), "停止以后本机端口应该关掉");
    if let Some(r) = current.lock().unwrap().take() { r.close(); }
    guest.shutdown().await;
    host.shutdown().await;
}

/// 反向端口转发：本机的服务（这里是个回显服务）接到对方电脑的 127.0.0.1 上；借网时对方新开的命令带上代理环境变量
#[tokio::test]
async fn reverse_forward_and_proxy() {
    use p2pcli_core::reverse::{ProxyKind, ReverseForward};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("rf-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("rf-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = Arc::new(guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap());
    assert!(remote.supports_reverse_forward());
    // 直连优先：已经是直连（本机回环）时不用等
    let started = std::time::Instant::now();
    assert!(remote.wait_direct(p2pcli_core::path::DIRECT_WAIT).await.kind.is_direct());
    assert!(started.elapsed() < Duration::from_millis(500));

    // “本机的服务”
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = server.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                while let Ok(n) = s.read(&mut buf).await { if n == 0 || s.write_all(&buf[..n]).await.is_err() { break; } }
            });
        }
    });

    // 本机目标没开：开始时就报错
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    assert!(ReverseForward::start(remote.clone(), 0, closed, None).await.is_err());

    let env_of = async |name: &str| {
        let command = if cfg!(windows) { format!("$env:{name}") } else { format!("printf %s \"${name}\"") };
        let (out, _, _) = run_exec(&remote, &command, None, None).await.unwrap();
        String::from_utf8_lossy(&out).trim().to_string()
    };
    // 对方电脑自己可能就设了代理（系统环境变量），记下来
    let before = env_of("HTTPS_PROXY").await;

    {
        let forward = ReverseForward::start(remote.clone(), 0, target.clone(), None).await.unwrap();
        assert_ne!(forward.remote_port, 0);
        let echo = async |payload: Vec<u8>| {
            // 测试里两边是同一台电脑：对方电脑上的程序连它自己的 127.0.0.1
            let mut c = tokio::net::TcpStream::connect(("127.0.0.1", forward.remote_port)).await.unwrap();
            let (mut r, mut w) = c.split();
            let send = async { w.write_all(&payload).await.unwrap(); w.shutdown().await.unwrap(); };
            let mut back = Vec::new();
            let recv = async { r.read_to_end(&mut back).await.unwrap(); };
            tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(send, recv) }).await.unwrap();
            assert_eq!(back, payload);
        };
        let big: Vec<u8> = (0..1_000_000u32).map(|i| i as u8).collect();
        tokio::join!(echo(b"hello".to_vec()), echo(big), echo("中文".as_bytes().to_vec()));
        // 不是借网：不加环境变量
        assert_eq!(env_of("HTTPS_PROXY").await, before);
        let port = forward.remote_port;
        drop(forward);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "停止以后对方的端口应该关掉");
    }

    // 借网：之后新开的命令带上代理
    {
        let forward = ReverseForward::start(remote.clone(), 0, target.clone(), Some(ProxyKind::Http)).await.unwrap();
        let want = format!("http://127.0.0.1:{}", forward.remote_port);
        assert_eq!(env_of("HTTPS_PROXY").await, want);
        assert_eq!(env_of("HTTP_PROXY").await, want);
        assert!(env_of("NO_PROXY").await.contains("localhost"));
        drop(forward);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(env_of("HTTPS_PROXY").await, before, "停了以后不再带代理");
    }

    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 主控机内建直出 HTTP 代理（无需外部端口）：经真实 QUIC 隧道转出，并强制拦截回环/localhost 防 SSRF
#[tokio::test]
async fn reverse_direct_proxy_enforces_ssrf_guard() {
    use p2pcli_core::reverse::{DIRECT_PROXY_TARGET, ProxyKind, ReverseForward};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (host, _delegate, guest, remote) = paired_pair("rf-direct").await;
    let forward = ReverseForward::start_direct_proxy(remote.clone(), 0).await.unwrap();
    assert_eq!(forward.target, DIRECT_PROXY_TARGET);
    assert_eq!(forward.proxy, Some(ProxyKind::Http));
    assert_ne!(forward.remote_port, 0);

    for (req, label) in [
        (b"CONNECT 127.0.0.1:8080 HTTP/1.1\r\nHost: 127.0.0.1:8080\r\n\r\n".as_slice(), "CONNECT 127.0.0.1"),
        (b"GET http://localhost:80/ HTTP/1.1\r\nHost: localhost:80\r\n\r\n".as_slice(), "GET localhost"),
    ] {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", forward.remote_port)).await.unwrap();
        s.write_all(req).await.unwrap();
        let mut resp = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut resp)).await.unwrap().unwrap();
        let text = String::from_utf8_lossy(&resp);
        assert!(text.starts_with("HTTP/1.1 403 Forbidden"), "{label} -> {text}");
    }

    let port = forward.remote_port;
    drop(forward);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err());

    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 借网：之后新建的后台会话（tmux -e、psmux）里也带上代理
/// SSH：被连方没有 sshd 程序（Windows）、也没开系统的 SSH 服务时，说清楚怎么开
#[tokio::test]
async fn ssh_explains_when_no_service() {
    if p2pcli_core::ssh_host::UserSshd::available() { return; }
    // 这台电脑自己开着 22 端口的话测不出来
    if tokio::net::TcpStream::connect(("127.0.0.1", 22)).await.is_ok() { return; }
    let (_host, _delegate, _guest, remote) = paired_pair("ssh-none").await;
    let err = remote.open_ssh(None).await.err().expect("没有 SSH 服务应该报错");
    let text = format!("{err:#}");
    assert!(text.contains("OpenSSH") || text.contains("远程登录"), "{text}");
}

#[tokio::test]
#[ignore = "requires tmux on macOS/Linux or psmux on Windows"]
async fn persistent_session_gets_borrowed_proxy() {
    use p2pcli_core::reverse::{ProxyKind, ReverseForward};
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let cfg = NodeConfig {
        data_dir: temp_dir("rfs-host"), offline: true,
        session_program: std::env::var_os("P2PCLI_TEST_SESSION_PROGRAM").map(std::path::PathBuf::from),
        ..Default::default()
    };
    let host = Node::start(cfg, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("rfs-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = Arc::new(guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap());
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = server.local_addr().unwrap().to_string();
    let forward = ReverseForward::start(remote.clone(), 0, target, Some(ProxyKind::Http)).await.unwrap();
    let (mut input, mut output) = remote.open_terminal(100, 30).await.unwrap();
    #[cfg(windows)]
    input.write(b"Write-Output ('proxy=' + $env:HTTPS_PROXY)\r").await.unwrap();
    #[cfg(not(windows))]
    input.write(b"printf 'proxy=%s\\n' \"$HTTPS_PROXY\"\r").await.unwrap();
    read_until(&mut input, &mut output, &format!("proxy=http://127.0.0.1:{}", forward.remote_port)).await;
    let id = output.session_id.clone();
    input.close();
    remote.end_terminal(id).await.unwrap();
    drop(forward);
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// Git 面板：经连接暂存、提交、看提交记录和领先数
/// SSH：被连方起用户态 sshd（不用开远程登录），连接方交公钥、经 P2P 通道用系统的 ssh 免密码登录，跑一条命令
#[tokio::test]
#[ignore = "requires OpenSSH (sshd, ssh, ssh-keygen) on macOS/Linux"]
async fn ssh_over_p2p_without_remote_login() {
    use tokio::net::TcpListener;
    if !p2pcli_core::ssh_host::UserSshd::available() { return; }
    // 被连方的数据目录带空格（像 Mac 的 Application Support）：sshd 配置里的路径要加引号
    let (_host, _delegate, guest, remote) = paired_pair("ssh with space").await;
    let _ = guest;
    let dir = temp_dir("ssh-client");
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("id_ed25519");
    let ok = std::process::Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(&key).status().unwrap();
    assert!(ok.success());
    let public = std::fs::read_to_string(key.with_extension("pub")).unwrap();

    // 本机开个端口，进来的连接接到对方的 SSH 服务（相当于 ProxyCommand 那一段）
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let remote2 = remote.clone();
    let public2 = public.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let tunnel = remote2.open_ssh(Some(public2.clone())).await.unwrap();
            tokio::spawn(async move { let _ = tunnel.pipe(tcp).await; });
        }
    });
    let user = std::env::var("USER").unwrap();
    let out = tokio::task::spawn_blocking(move || {
        std::process::Command::new("ssh")
            .args(["-p", &port.to_string(), "-i"]).arg(&key)
            .args(["-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null", "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes", "-o", "LogLevel=ERROR"])
            .arg(format!("{user}@127.0.0.1"))
            .arg("echo p2p-ssh-$((40+2))")
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("p2p-ssh-42"), "stdout: {stdout}\nstderr: {}", String::from_utf8_lossy(&out.stderr));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn git_panel_ops_over_connection() {
    use p2pcli_core::remote_ops::{EditReply, EditRequest};
    if std::process::Command::new("git").arg("--version").output().is_err() { return; }
    let delegate = TestDelegate::new();
    delegate.set(Decision::Allow { trust: false });
    let host = Node::start(NodeConfig { data_dir: temp_dir("git-host"), offline: true, ..Default::default() }, delegate).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(NodeConfig { data_dir: temp_dir("git-guest"), offline: true, ..Default::default() }, TestDelegate::new()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();

    let work = temp_dir("git-work");
    let origin = temp_dir("git-origin");
    std::fs::create_dir_all(&work).unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success(), "{args:?}");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    git(&work, &["init", "-q", "-b", "main"]);
    for (k, v) in [("user.name", "t"), ("user.email", "t@e"), ("commit.gpgsign", "false")] { git(&work, &["config", k, v]); }
    git(&work, &["remote", "add", "origin", origin.to_str().unwrap()]);
    std::fs::write(work.join("a.txt"), "one\n").unwrap();
    let root = work.to_string_lossy().into_owned();

    assert_eq!(remote.edit(EditRequest::GitStage { root: root.clone(), paths: vec![] }).await.unwrap(), EditReply::Done);
    let EditReply::Output { text } = remote.edit(EditRequest::GitCommit { root: root.clone(), message: "init".into() }).await.unwrap() else { panic!() };
    assert!(text.contains("init"), "{text}");
    // 没有上游：推送时自动设到 origin/main
    remote.edit(EditRequest::GitPush { root: root.clone() }).await.unwrap();
    std::fs::write(work.join("a.txt"), "two\n").unwrap();
    remote.edit(EditRequest::GitStage { root: root.clone(), paths: vec!["a.txt".into()] }).await.unwrap();
    remote.edit(EditRequest::GitCommit { root: root.clone(), message: "second".into() }).await.unwrap();
    let EditReply::Git { status: Some(status) } = remote.edit(EditRequest::GitStatus { root: root.clone() }).await.unwrap() else { panic!() };
    assert_eq!((status.upstream.as_deref(), status.ahead, status.behind), (Some("origin/main"), 1, 0));
    let EditReply::Log { commits } = remote.edit(EditRequest::GitLog { root: root.clone(), limit: 10 }).await.unwrap() else { panic!() };
    assert_eq!(commits.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["second", "init"]);

    std::fs::remove_dir_all(&work).ok();
    std::fs::remove_dir_all(&origin).ok();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

/// 命令行直接读写对方电脑上的文件（p2pcli cat/write/edit/ls/find/grep/mv）：走控制口和真的连接
/// 控制口的管道（p2pcli pipe）：接到对方电脑 localhost 的端口上原样传字节。
/// 服务一连上就先发一行（像 sshd 的握手信息），紧跟在 PipeOpened 后面的字节也不能丢
#[tokio::test]
async fn control_socket_pipes_to_remote_port() {
    use p2pcli_core::control;
    use p2pcli_core::store::RecentDevice;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (host, _delegate, guest, remote) = paired_pair("ctlpipe").await;
    guest.recent.upsert(RecentDevice { code: "123456781".into(), endpoint_id: host.id().to_string(), name: "管道机".into(), platform: "macos".into(), sort_at: 0, last_used: 0 }).unwrap();
    guest.adopt_remote(remote.clone());
    let data_dir = std::env::temp_dir().join(format!("p2pcli-ctlpipe-{}", std::process::id()));
    std::fs::create_dir_all(&data_dir).unwrap();
    let node = guest.clone();
    control::serve(&data_dir, Arc::new(move || node.clone())).await.unwrap();

    // “对方电脑上的服务”：先发握手信息，再把收到的原样发回去
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            tokio::spawn(async move {
                s.write_all(b"SSH-2.0-test\r\n").await.unwrap();
                let mut buf = vec![0u8; 64 * 1024];
                while let Ok(n) = s.read(&mut buf).await { if n == 0 || s.write_all(&buf[..n]).await.is_err() { break; } }
            });
        }
    });

    let (mut pipe, relay) = control::open_pipe(&data_dir, "管道机", control::PipeTo::Port(port), |_| {}).await.unwrap();
    assert!(!relay, "本机回环是直连");
    let payload: Vec<u8> = (0..1_500_000u32).map(|i| (i % 251) as u8).collect();
    let (mut r, mut w) = tokio::io::split(&mut pipe);
    // 按长度收齐，不靠半关：Windows 的命名管道（控制口）没法只关写的一头
    let send = async { w.write_all(&payload).await.unwrap(); w.flush().await.unwrap(); };
    let mut back = vec![0u8; 14 + payload.len()];
    let recv = async { r.read_exact(&mut back).await.unwrap(); };
    tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(send, recv) }).await.unwrap();
    assert!(back.starts_with(b"SSH-2.0-test\r\n"), "握手信息丢了");
    assert_eq!(&back[14..], &payload[..]);

    // 没有服务的端口：说清楚
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let err = control::open_pipe(&data_dir, "管道机", control::PipeTo::Port(closed), |_| {}).await.err().expect("没有服务的端口应该报错");
    assert!(format!("{err:#}").contains("没有服务"), "{err:#}");
    std::fs::remove_dir_all(&data_dir).ok();
}

#[tokio::test]
async fn control_socket_reads_and_edits_remote_files() {
    use p2pcli_core::control::{self, Reply, Request};
    use p2pcli_core::remote_ops::{EditReply, EditRequest};
    use p2pcli_core::store::RecentDevice;
    let (host, _delegate, guest, remote) = paired_pair("ctlfs").await;
    guest.recent.upsert(RecentDevice { code: "123456780".into(), endpoint_id: host.id().to_string(), name: "被连机".into(), platform: "macos".into(), sort_at: 0, last_used: 0 }).unwrap();
    guest.adopt_remote(remote.clone());
    let data_dir = std::env::temp_dir().join(format!("p2pcli-ctlfs-{}", std::process::id()));
    std::fs::create_dir_all(&data_dir).unwrap();
    let node = guest.clone();
    control::serve(&data_dir, Arc::new(move || node.clone())).await.unwrap();
    let ask = |req: Request| {
        let data_dir = data_dir.clone();
        async move {
            let mut replies = Vec::new();
            control::request(&data_dir, &req, |r| replies.push(r)).await.unwrap();
            replies.into_iter().filter(|r| !matches!(r, Reply::Status { .. })).last().expect("没有回复")
        }
    };
    let error = |reply: Reply| match reply { Reply::Error { message } => message, other => panic!("应该出错：{other:?}") };

    let work = temp_dir("ctlfs-work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    let file = work.join("src/main.rs");
    let path = file.to_string_lossy().into_owned();
    let target = || "被连机".to_string();

    // 新建、读回
    let Reply::Saved { meta, .. } = ask(Request::WriteFile { target: target(), path: path.clone(), text: "fn main() {\n    let x = 1;\n    let y = 1;\n}\n".into() }).await else { panic!() };
    assert_eq!(meta.size, 44);
    let Reply::File { text, .. } = ask(Request::ReadFile { target: target(), path: path.clone() }).await else { panic!() };
    assert!(text.contains("let x = 1;"));

    // 按原文替换：唯一时改一处；出现多次要 --all；找不到报错
    let Reply::Saved { replaced, .. } = ask(Request::EditFile { target: target(), path: path.clone(), old: "let x = 1;".into(), new: "let x = 2;".into(), all: false }).await else { panic!() };
    assert_eq!(replaced, 1);
    assert!(error(ask(Request::EditFile { target: target(), path: path.clone(), old: "    let ".into(), new: "    const ".into(), all: false }).await).contains("出现了 2 次"));
    let Reply::Saved { replaced, .. } = ask(Request::EditFile { target: target(), path: path.clone(), old: "let".into(), new: "let mut".into(), all: true }).await else { panic!() };
    assert_eq!(replaced, 2);
    assert!(error(ask(Request::EditFile { target: target(), path: path.clone(), old: "不存在的内容".into(), new: "x".into(), all: false }).await).contains("没找到"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn main() {\n    let mut x = 2;\n    let mut y = 1;\n}\n");

    // CRLF 的文件：命令行里写的 LF 原文也对得上，改完还是 CRLF
    let win = work.join("src/win.txt");
    std::fs::write(&win, "a\r\nb\r\nc\r\n").unwrap();
    ask(Request::EditFile { target: target(), path: win.to_string_lossy().into(), old: "a\nb".into(), new: "x\ny".into(), all: false }).await;
    assert_eq!(std::fs::read_to_string(&win).unwrap(), "x\r\ny\r\nc\r\n");

    // 列目录、找文件、搜内容、改名
    let Reply::Entries { listing } = ask(Request::ListEntries { target: target(), path: work.join("src").to_string_lossy().into() }).await else { panic!() };
    assert_eq!(listing.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["main.rs", "win.txt"]);
    let Reply::EditDone { reply: EditReply::Files { list } } = ask(Request::Edit { target: target(), request: EditRequest::ListFiles { root: work.to_string_lossy().into() } }).await else { panic!() };
    assert_eq!(list.files, ["src/main.rs", "src/win.txt"]);
    let Reply::EditDone { reply: EditReply::Search { result } } = ask(Request::Edit { target: target(), request: EditRequest::Search { root: work.to_string_lossy().into(), query: r"let mut \w".into(), regex: true, case_sensitive: true, whole_word: false } }).await else { panic!() };
    assert_eq!(result.files[0].matches.len(), 2);
    let moved = work.join("src/app.rs").to_string_lossy().into_owned();
    ask(Request::Edit { target: target(), request: EditRequest::Rename { from: path.clone(), to: moved.clone() } }).await;
    assert!(std::path::Path::new(&moved).exists() && !file.exists());
    // 读不存在的文件：给错误
    assert!(!error(ask(Request::ReadFile { target: target(), path }).await).is_empty());

    std::fs::remove_dir_all(&work).ok();
    std::fs::remove_dir_all(&data_dir).ok();
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}

fn relay_entry(url: &str, token: &str) -> p2pcli_core::relay::RelayEntry {
    p2pcli_core::relay::RelayEntry {
        id: String::new(),
        name: String::new(),
        url: url.into(),
        token: Some(token.into()),
        tls_fingerprint: None,
        enabled: true,
        allow_screen: true,
        max_screen_mbps: None,
        quic_port: Some(0),
    }
}

/// 连上一台设备后，两边自动交换自己的自建中继（地址 + 口令）：对方以后换成要口令的中继，本机也能经它找到对方
#[tokio::test(flavor = "multi_thread")]
async fn connected_devices_exchange_relays() {
    let pool = |url: &str, token: &str| p2pcli_core::relay::RelayPoolConfig {
        include_official: false,
        entries: vec![relay_entry(url, token)],
        device_preferred: Default::default(),
    };
    let delegate = TestDelegate::new();
    let host_cfg = NodeConfig {
        data_dir: temp_dir("share-relay-host"),
        device_name: Some("被连机".into()),
        offline: true,
        relay_pool: Some(pool("https://relay-host.example.com", "host-token")),
        ..Default::default()
    };
    let host = Node::start(host_cfg.clone(), delegate.clone()).await.unwrap();
    host.host.set_password("abc234");
    let guest = Node::start(
        NodeConfig {
            data_dir: temp_dir("share-relay-guest"),
            device_name: Some("连接机".into()),
            offline: true,
            relay_pool: Some(pool("https://relay-guest.example.com", "guest-token")),
            ..Default::default()
        },
        TestDelegate::new(),
    )
    .await
    .unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some("abc234".into())).await.unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while (guest.shared_relays().is_empty() || host.shared_relays().is_empty()) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let got = guest.shared_relays();
    assert_eq!(got.len(), 1, "连接方要拿到被连方的中继");
    assert!(got[0].entry.url.starts_with("https://relay-host.example.com"));
    assert_eq!(got[0].entry.token.as_deref(), Some("host-token"));
    assert_eq!(got[0].from_name, "被连机");
    let back = host.shared_relays();
    assert_eq!(back.len(), 1, "被连方也要拿到连接方的中继");
    assert_eq!(back[0].entry.token.as_deref(), Some("guest-token"));
    // 共享来的进了网络用的那份，但不进用户自己的列表
    assert!(guest.network_pool().entries.iter().any(|e| e.url.starts_with("https://relay-host.example.com")));
    assert_eq!(guest.relay_pool().entries.len(), 1);
    // 别人共享来的不再往外转
    assert_eq!(guest.my_relay_cards().len(), 1);

    // 被连方把中继拿掉了：推一遍，连接方那边也撤掉
    let mut cleared = host_cfg.clone();
    cleared.relay_pool = Some(p2pcli_core::relay::RelayPoolConfig { include_official: false, entries: vec![], device_preferred: Default::default() });
    let next = host.prepare_update(cleared, delegate.clone()).await.unwrap();
    host.stop_rendezvous().await;
    next.activate();
    // 测试里没有地址发现：直接按连接方的地址推（实际按设备码问牵线服务器、或 iroh 的地址发现）
    next.exchange_relays_addr(local_addr(&guest)).await;
    assert!(guest.shared_relays().is_empty(), "对方不共享了，这边要撤掉");

    remote.close();
    guest.shutdown().await;
    next.shutdown().await;
}
