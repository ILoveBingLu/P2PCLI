//! 验证牵线服务器双栈反射（QUIC + WebSocket X-Forwarded-For）及极简 UDP STUN 反射端到端流程。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::rdv_ws::{AUTH_HEADER, WsFrame, auth_header};
use p2pcli_core::rendezvous::{RdvRequest, RdvResponse};
use tokio::net::UdpSocket;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

struct Allow;

impl HostDelegate for Allow {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Allow { trust: false } })
    }
    fn event(&self, _ev: HostEvent) {}
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("p2pcli-reflect-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[tokio::test(flavor = "multi_thread")]
async fn quic_and_ws_reflect_plus_dual_stack_stun() {
    let srv_dir = temp_dir("srv");
    let state = p2pcli_server::State::open(&srv_dir.join("devices.db")).unwrap();
    let srv_ep = p2pcli_server::bind(iroh::SecretKey::generate(), 0, vec![])
        .await
        .unwrap();
    let udp_port = srv_ep
        .bound_sockets()
        .iter()
        .find(|s| s.is_ipv4())
        .unwrap()
        .port();
    let quic_server = format!("{}@127.0.0.1:{udp_port}", srv_ep.id());
    tokio::spawn(p2pcli_server::serve(srv_ep.clone(), state.clone()));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_port = listener.local_addr().unwrap().port();
    tokio::spawn(p2pcli_server::serve_ws(listener, state));

    // 1. QUIC 通道反射本机地址
    let node = Arc::new(
        Node::start(
            NodeConfig {
                data_dir: temp_dir("quic-client"),
                device_name: Some("quic-reflect".into()),
                server: Some(quic_server),
                offline: true,
                ..Default::default()
            },
            Arc::new(Allow),
        )
        .await
        .unwrap(),
    );
    let rdv = node.rdv.as_ref().unwrap();
    let mut status = rdv.watch_status();
    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        status.wait_for(|s| matches!(s, p2pcli_core::rendezvous::RdvStatus::Online)),
    )
    .await
    .unwrap();
    let (reflected, _) = rdv.reflect().await.expect("QUIC Reflect 应该返回外网地址");
    assert_eq!(reflected.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    node.shutdown().await;

    // 2. WebSocket 经反代 X-Forwarded-For 反射 IPv6 地址
    let key = iroh::SecretKey::generate();
    let ws_url = format!("ws://127.0.0.1:{ws_port}/v1/ws");
    let mut req = ws_url.into_client_request().unwrap();
    let host = req.uri().authority().unwrap().as_str().to_string();
    let now = p2pcli_core::store::now_secs();
    req.headers_mut()
        .insert(AUTH_HEADER, auth_header(&key, &host, now).parse().unwrap());
    req.headers_mut()
        .insert("x-forwarded-for", "240e:3b4:1::42".parse().unwrap());

    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let frame = WsFrame {
        id: Some(1),
        req: Some(RdvRequest::Reflect),
        ..Default::default()
    };
    ws.send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let Message::Text(text) = reply else {
        panic!("预期文本帧");
    };
    let resp: WsFrame = serde_json::from_str(&text).unwrap();
    assert!(matches!(
        resp.resp,
        Some(RdvResponse::Reflected {
            addr: SocketAddr::V6(v6)
        }) if *v6.ip() == "240e:3b4:1::42".parse::<Ipv6Addr>().unwrap()
    ));

    // 2b. 没装 IP 归属地库时查位置：回“查不到”，不是报错
    let frame = WsFrame { id: Some(2), req: Some(RdvRequest::Locate), ..Default::default() };
    ws.send(Message::Text(serde_json::to_string(&frame).unwrap().into())).await.unwrap();
    let Message::Text(text) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.unwrap().unwrap().unwrap() else {
        panic!("预期文本帧");
    };
    let resp: WsFrame = serde_json::from_str(&text).unwrap();
    assert_eq!(resp.resp, Some(RdvResponse::Located { loc: None }));

    // 3. 极简双栈 UDP STUN 反射（IPv4 必测，IPv6 在本机支持回环时实测）
    let v4_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let v4_addr = v4_sock.local_addr().unwrap();
    let t4 = tokio::spawn(p2pcli_server::stun::serve_stun(v4_sock));
    let v4_probe = p2pcli_core::diag::stun_probe(&v4_addr.to_string())
        .await
        .unwrap();
    assert_eq!(v4_probe.mapped.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    t4.abort();

    if let Ok(v6_sock) = UdpSocket::bind("[::1]:0").await {
        let v6_addr = v6_sock.local_addr().unwrap();
        let t6 = tokio::spawn(p2pcli_server::stun::serve_stun(v6_sock));
        let v6_probe = p2pcli_core::diag::stun_probe_v6(&[&v6_addr.to_string()])
            .await
            .unwrap();
        assert_eq!(v6_probe.mapped.ip(), IpAddr::V6(Ipv6Addr::LOCALHOST));
        t6.abort();
    }
}
