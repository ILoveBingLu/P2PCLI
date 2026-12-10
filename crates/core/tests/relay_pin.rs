//! 常连中继（vendor/iroh 的补丁）：本机主中继是 A 时，常连着 B，别的设备只知道 B 也能经 B 连上本机。
//! 单独一个测试文件：常连的中继表是全进程共用的

use std::sync::{Arc, RwLock};
use std::time::Duration;

use p2pcli_core::path::{Ipv6First, PathKind, RelayPreferences};

use iroh::endpoint::presets;
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl, TransportAddr};

const ALPN: &[u8] = b"p2pcli/test-pin";

async fn endpoint(map: &RelayMap) -> Endpoint {
    endpoint_with(map, None).await
}

async fn endpoint_with(map: &RelayMap, prefs: Option<RelayPreferences>) -> Endpoint {
    let mut b = Endpoint::builder(presets::Minimal);
    if let Some(prefs) = prefs {
        b = b.path_selector(Arc::new(Ipv6First::with_preferences(Arc::new(RwLock::new(prefs)))));
    }
    b.relay_mode(RelayMode::Custom(map.clone()))
        .ca_tls_config(CaTlsConfig::insecure_skip_verify())
        .clear_ip_transports()
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .unwrap()
}

fn home(ep: &Endpoint) -> RelayUrl {
    ep.addr().relay_urls().next().cloned().expect("有主中继")
}

async fn try_connect(from: &Endpoint, to: &Endpoint, relay: &RelayUrl) -> bool {
    let addr = EndpointAddr::from_parts(to.id(), [TransportAddr::Relay(relay.clone())]);
    matches!(tokio::time::timeout(Duration::from_secs(6), from.connect(addr, ALPN)).await, Ok(Ok(_)))
}

#[tokio::test(flavor = "multi_thread")]
async fn peer_reachable_on_pinned_relay_that_is_not_home() {
    let (map_a, url_a, _a) = iroh::test_utils::run_relay_server().await.unwrap();
    let (map_b, url_b, _b) = iroh::test_utils::run_relay_server().await.unwrap();
    let map = RelayMap::empty();
    for m in [&map_a, &map_b] {
        for url in m.urls::<Vec<_>>() {
            map.insert(url.clone(), m.get(&url).unwrap());
        }
    }
    let server = endpoint(&map).await;
    let client = endpoint(&map).await;
    tokio::time::timeout(Duration::from_secs(20), server.online()).await.expect("被连方上线");
    let server_task = {
        let ep = server.clone();
        tokio::spawn(async move {
            while let Some(inc) = ep.accept().await {
                if let Ok(conn) = inc.await {
                    tokio::spawn(async move { conn.closed().await });
                }
            }
        })
    };
    // 被连方不在上面的那个中继
    let other = if home(&server) == url_a { url_b.clone() } else { url_a.clone() };

    assert!(!try_connect(&client, &server, &other).await, "没常连时，对方只在主中继上，经另一个中继连不上");

    iroh::set_pinned_relays([other.clone()]);
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_ne!(home(&server), other, "常连不改主中继");
    assert!(try_connect(&client, &server, &other).await, "常连以后，经这个中继能连上");

    // 拨号地址里同时有对方的主中继和常连的中继：先通的那条不管是哪个，另一条也要开出来，选路挑优先的那个
    let mut prefs = RelayPreferences::default();
    prefs.device_preferred.insert(server.id(), p2pcli_core::relay::canonical_relay_key(other.as_str()).unwrap());
    let picky = endpoint_with(&map, Some(prefs)).await;
    // 先只经主中继连一次：之后对这台的首包只走已选中的主中继，第一条线一定是主中继
    let warm = EndpointAddr::from_parts(server.id(), [TransportAddr::Relay(home(&server))]);
    let first = tokio::time::timeout(Duration::from_secs(10), picky.connect(warm, ALPN)).await.unwrap().unwrap();
    assert_eq!(p2pcli_core::path::current(&first).remote.as_deref(), Some(home(&server).as_str()));
    let addr = EndpointAddr::from_parts(
        server.id(),
        [TransportAddr::Relay(home(&server)), TransportAddr::Relay(other.clone())],
    );
    let conn = tokio::time::timeout(Duration::from_secs(10), picky.connect(addr, ALPN)).await.unwrap().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut now = p2pcli_core::path::current(&conn);
    while now.remote.as_deref() != Some(other.as_str()) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(200)).await;
        now = p2pcli_core::path::current(&conn);
    }
    assert_eq!(now.kind, PathKind::Relay);
    assert_eq!(now.remote.as_deref(), Some(other.as_str()), "要换到优先的中继上");
    conn.close(0u32.into(), b"done");
    first.close(0u32.into(), b"done");
    picky.close().await;

    iroh::set_pinned_relays([]);
    server_task.abort();
    client.close().await;
    server.close().await;
}
