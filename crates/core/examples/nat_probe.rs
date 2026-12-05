//! 测本机 IPv4 NAT：诊断页并行问的各个 STUN 谁回了、多快，锥形还是对称、开端口的规律、放哪些包进来，以及按顺序开时会猜哪些端口。
//! cargo run -p p2pcli-core --example nat_probe
#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().with_env_filter("p2pcli_core=debug").init();
    match p2pcli_core::diag::stun_probe(p2pcli_core::diag::STUN_SERVER).await {
        Ok(s) => println!("类型：{:?}（本机 {}，外网 {}，第二个目标看到 {:?}）", s.nat, s.local, s.mapped, s.mapped_second),
        Err(e) => println!("类型测不出：{e:#}"),
    }
    // 诊断页用的：同时问一批 STUN，用最先回来的
    let (res, details) = p2pcli_core::diag::stun_probe_v4_parallel().await;
    match res {
        Ok(s) => println!("并行 STUN：{:?}（外网 {}，第二个目标看到 {:?}）", s.nat, s.mapped, s.mapped_second),
        Err(e) => println!("并行 STUN 测不出：{e}"),
    }
    for d in &details {
        let ms = d.latency_ms.map_or("-".to_string(), |m| format!("{m} ms"));
        println!("  {:<32} {:<22} {:>7}  {}", d.server, d.mapped.as_deref().unwrap_or("-"), ms, d.error.as_deref().unwrap_or(""));
    }
    for round in 1..=2 {
        match p2pcli_core::natpredict::probe().await {
            Ok(p) => {
                println!("第 {round} 次：开端口 {:?}，依次看到 {:?}（本机端口 {}），放包 {:?}", p.allocation, p.ports, p.local_port, p.filtering);
                if let Some(last) = p.last_port() {
                    let g = p2pcli_core::natpredict::guesses(&p, &[std::net::SocketAddrV4::new(p.public_ip, last)]);
                    println!("  会猜的端口：{}", g.iter().map(|a| a.port().to_string()).collect::<Vec<_>>().join(" "));
                }
            }
            Err(e) => println!("第 {round} 次：测不出规律：{e:#}"),
        }
    }
}
