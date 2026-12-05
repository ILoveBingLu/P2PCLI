//! 真实联网端到端测试：两台本机 QUIC 节点互连，受控机在隔离临时目录内通过主控机内建直出代理
//! 真实下载微软官方 `code` CLI 与 `serve-web` 服务端包（不触碰宿主 `~/.vscode`），
//! 再经正向端口转发、免重启热切代理、二次打开即时复用与干净停止全链路校验。
#![cfg(feature = "host")]

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::{EndpointAddr, TransportAddr};
use p2pcli_core::client::WebIdeStartEvent;
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::ports::Forward;
use p2pcli_core::reverse::{ProxyKind, ReverseForward};
use p2pcli_core::web_ide::{
    VscodeServeWebBackend, WebIdeBackendKind, WebIdeDataMode, WebIdeProxyMode, WebIdeStage,
    WebIdeStartRequest, stable_local_port,
};

struct AllowAllDelegate;

impl HostDelegate for AllowAllDelegate {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Allow { trust: false } })
    }
    fn event(&self, _ev: HostEvent) {}
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("p2pcli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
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

async fn fetch_workbench_html(http: &reqwest::Client, base_origin: &str, url: &str, token: &str) -> String {
    let resp = http.get(url).send().await.unwrap();
    if resp.status().is_redirection() {
        let loc = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .expect("redirect must carry Location");
        let next = if loc.starts_with("http://") || loc.starts_with("https://") {
            loc.to_string()
        } else if loc.starts_with('/') {
            format!("{base_origin}{loc}")
        } else {
            format!("{base_origin}/{loc}")
        };
        let resp2 = http
            .get(&next)
            .header(reqwest::header::COOKIE, format!("vscode-tkn={token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(resp2.status().as_u16(), 200, "redirect target {next} failed");
        resp2.text().await.unwrap()
    } else {
        assert_eq!(resp.status().as_u16(), 200);
        resp.text().await.unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires live internet access to code.visualstudio.com"]
async fn web_ide_live_e2e() {
    let host_dir = TempDirGuard::new("webide-live-host");
    let guest_dir = TempDirGuard::new("webide-live-guest");

    let host = Node::start(
        NodeConfig {
            data_dir: host_dir.0.clone(),
            device_name: Some("webide-host".into()),
            offline: true,
            ..Default::default()
        },
        Arc::new(AllowAllDelegate),
    )
    .await
    .unwrap();
    host.host.web_ide.set_backend(Arc::new(VscodeServeWebBackend::managed_only()));
    host.host.set_password("abc234");

    let guest = Node::start(
        NodeConfig {
            data_dir: guest_dir.0.clone(),
            device_name: Some("webide-controller".into()),
            offline: true,
            ..Default::default()
        },
        Arc::new(AllowAllDelegate),
    )
    .await
    .unwrap();

    let remote = Arc::new(
        guest
            .connect_addr(local_addr(&host), Some("abc234".into()))
            .await
            .unwrap(),
    );
    assert!(remote.supports_web_ide());

    let before = remote
        .web_ide_status(WebIdeBackendKind::VscodeServeWeb, WebIdeDataMode::Isolated)
        .await
        .unwrap();
    assert!(before.supported);
    assert!(!before.cli_installed);
    assert!(!before.server_cached);
    assert!(!before.running);

    let direct_rev = ReverseForward::start_direct_proxy(remote.clone(), 0).await.unwrap();
    let dl_rev = match std::env::var("P2PCLI_LIVE_E2E_PROXY").ok().filter(|s| !s.trim().is_empty()) {
        Some(proxy) => Some(ReverseForward::start(remote.clone(), 0, proxy, Some(ProxyKind::Http)).await.unwrap()),
        None => None,
    };
    let rev_port = dl_rev.as_ref().unwrap_or(&direct_rev).remote_port;
    let mut session = remote
        .web_ide_start(WebIdeStartRequest {
            backend: WebIdeBackendKind::VscodeServeWeb,
            data_mode: WebIdeDataMode::Isolated,
            proxy_mode: WebIdeProxyMode::ControllerProxy,
            reverse_proxy_port: Some(rev_port),
            force_update: false,
            accept_license: true,
        })
        .await
        .unwrap();

    let seen_stages: Arc<Mutex<Vec<WebIdeStage>>> = Default::default();
    let ready = loop {
        match session.next().await.unwrap() {
            WebIdeStartEvent::Progress(p) => {
                eprintln!("[live-e2e] {:?} {:?}% {}", p.stage, p.percent, p.message);
                seen_stages.lock().unwrap().push(p.stage);
            }
            WebIdeStartEvent::Ready(info) => break info,
        }
    };
    {
        let stages = seen_stages.lock().unwrap();
        assert!(stages.contains(&WebIdeStage::DownloadingCli), "{stages:?}");
        assert!(stages.contains(&WebIdeStage::ExtractingCli), "{stages:?}");
        assert!(stages.contains(&WebIdeStage::StartingServer), "{stages:?}");
        assert!(stages.contains(&WebIdeStage::DownloadingServer), "{stages:?}");
    }
    assert!(!ready.reused);
    assert!(ready.using_controller_proxy);
    assert_ne!(ready.port, 0);
    assert!(!ready.token.is_empty());

    let preferred = stable_local_port(&host.id().to_string());
    let fwd = Forward::start(remote.clone(), ready.port, Some(preferred)).await.unwrap();
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let base_origin = format!("http://127.0.0.1:{}", fwd.local_port);
    let url = format!("{base_origin}/?tkn={}", ready.token);
    let html = fetch_workbench_html(&http, &base_origin, &url, &ready.token).await;
    assert!(
        html.to_ascii_lowercase().contains("<!doctype html>") && html.to_ascii_lowercase().contains("vscode"),
        "unexpected html head: {}",
        &html[..html.len().min(300)]
    );

    // 运行中免重启热切换代理（受控机直连 <-> 主控机内建直出代理）后再请求同一个 URL，确认不掉线、仍为 200
    assert_eq!(
        remote.web_ide_set_proxy(WebIdeProxyMode::Direct, None).await.unwrap(),
        (WebIdeProxyMode::Direct, false)
    );
    assert_eq!(
        remote.web_ide_set_proxy(WebIdeProxyMode::ControllerProxy, Some(direct_rev.remote_port)).await.unwrap(),
        (WebIdeProxyMode::ControllerProxy, true)
    );
    let html2 = fetch_workbench_html(&http, &base_origin, &url, &ready.token).await;
    assert!(html2.to_ascii_lowercase().contains("<!doctype html>"));

    // 二次打开应秒级复用已有实例（reused == true，端口和 token 不变）
    let mut session2 = remote
        .web_ide_start(WebIdeStartRequest {
            backend: WebIdeBackendKind::VscodeServeWeb,
            data_mode: WebIdeDataMode::Isolated,
            proxy_mode: WebIdeProxyMode::ControllerProxy,
            reverse_proxy_port: Some(direct_rev.remote_port),
            force_update: false,
            accept_license: true,
        })
        .await
        .unwrap();
    let ready2 = match session2.next().await.unwrap() {
        WebIdeStartEvent::Ready(info) => info,
        other => panic!("expected immediate Ready reuse, got {other:?}"),
    };
    assert!(ready2.reused);
    assert_eq!(ready2.port, ready.port);
    assert_eq!(ready2.token, ready.token);

    // 停止服务后确认进程已退出且本地缓存已落盘
    remote.web_ide_stop().await.unwrap();
    let after = remote
        .web_ide_status(WebIdeBackendKind::VscodeServeWeb, WebIdeDataMode::Isolated)
        .await
        .unwrap();
    assert!(!after.running);
    assert!(after.cli_installed);
    assert!(after.server_cached);

    drop(fwd);
    drop(dl_rev);
    drop(direct_rev);
    remote.close();
    guest.shutdown().await;
    host.shutdown().await;
}
