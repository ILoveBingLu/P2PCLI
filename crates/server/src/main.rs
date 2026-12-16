//! 牵线与内置中继服务器命令行入口。

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use p2pcli_core::identity::load_or_create_key;
use p2pcli_core::rescue::RESCUE_MAX_TTL_SECS;
use p2pcli_server::relay::{EmbeddedRelayConfig, RelayTlsMode, render_terminal_qr};
use p2pcli_server::rescue::{RescueHub, RescueServerConfig, build_rescue_tls_acceptor};
use tracing::info;

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
enum TlsChoice {
    Auto,
    Acme,
    #[value(name = "self-signed")]
    SelfSigned,
    Manual,
    None,
}

#[derive(Parser)]
#[command(about = "P2PCLI 牵线与中继服务器", version)]
struct Args {
    /// 数据目录，放服务器私钥、设备库以及内置中继 Token / 证书
    #[arg(long, default_value = "./p2pcli-server-data")]
    data_dir: PathBuf,
    /// 牵线服务器监听的 UDP 端口
    #[arg(long, default_value_t = 7788)]
    port: u16,
    /// 同时开 WebSocket 入口的 TCP 端口（明文 ws，对外的 TLS 交给反向代理）
    #[arg(long)]
    ws_port: Option<u16>,
    /// 可选同时开启极简双栈 UDP STUN 反射端口（如 3478）
    #[arg(long)]
    stun_port: Option<u16>,
    /// 对外地址（公网 IP），用于打印客户端配置与生成自签 IP 证书 SAN
    #[arg(long)]
    public_ip: Option<String>,
    /// 牵线服务器自己挂在哪个中继上
    #[arg(long)]
    relay: Vec<String>,

    /// 同进程启用嵌入式 iroh-relay 中继服务（一键自建推荐）
    #[arg(long, default_value_t = false)]
    with_relay: bool,
    /// 仅启动嵌入式中继，不开牵线服务（隐含 --with-relay）
    #[arg(long, default_value_t = false)]
    relay_only: bool,
    /// 嵌入式中继绑定 IP（纯 IPv6 环境可设为 ::）
    #[arg(long, default_value_t = IpAddr::V4(Ipv4Addr::UNSPECIFIED))]
    relay_bind_ip: IpAddr,
    /// 嵌入式中继 TLS 模式：auto|acme|self-signed|manual|none
    #[arg(long, value_enum, default_value_t = TlsChoice::Auto)]
    relay_tls: TlsChoice,
    /// 嵌入式中继域名（填写时自动启用 Let's Encrypt ACME；也可填 <ip>.sslip.io）
    #[arg(long)]
    relay_domain: Vec<String>,
    /// Let's Encrypt 联系邮箱（不填时自动用 admin@<域名>）
    #[arg(long)]
    relay_acme_email: Option<String>,
    /// 使用 Let's Encrypt 测试环境（仅调试证书时使用）
    #[arg(long, default_value_t = false)]
    relay_acme_staging: bool,
    /// 手动证书路径（--relay-tls manual 时必填）
    #[arg(long)]
    relay_cert: Option<PathBuf>,
    /// 手动私钥路径（--relay-tls manual 时必填）
    #[arg(long)]
    relay_key: Option<PathBuf>,
    /// 中继 HTTP 探测端口（ACME 默认 80；自签默认 0 即随机端口；none 默认 3340）
    #[arg(long)]
    relay_http_port: Option<u16>,
    /// 中继 HTTPS 端口（ACME/manual 默认 443；自签默认 8443）
    #[arg(long)]
    relay_https_port: Option<u16>,
    /// 中继 QUIC 地址探测 UDP 端口（0 表示关闭）
    #[arg(long, default_value_t = 7842)]
    relay_quic_port: u16,
    /// 对外宣称的完整中继 URL（放在反向代理后面时指定，例如 https://relay.example.com）
    #[arg(long)]
    relay_public_url: Option<String>,
    /// 访问中继的 Bearer Token（不填时自动生成并持久化到数据目录，开启强制鉴权）
    #[arg(long)]
    relay_token: Option<String>,
    /// 关闭 Token 鉴权（不建议对公网开放）
    #[arg(long, default_value_t = false)]
    relay_no_auth: bool,
    /// 分享口令里的节点显示名称
    #[arg(long)]
    relay_name: Option<String>,
    /// 允许的同时在线中继连接上限（0 表示不限制）
    #[arg(long, default_value_t = 64)]
    relay_max_conns: usize,
    /// 单个中继连接的入站速率上限（Mbps，可选）
    #[arg(long)]
    relay_rate_limit_mbps: Option<u32>,
    /// 分享口令里建议的远程画面最高码率上限（Mbps，可选）
    #[arg(long)]
    relay_max_screen_mbps: Option<u32>,
    /// 分享口令中标记为仅走终端、不放行远程画面（screen=0）
    #[arg(long, default_value_t = false)]
    relay_no_screen: bool,
    /// IP 归属地库目录，放 ip2region_v4.xdb、ip2region_v6.xdb（设备地图用）。默认找程序旁边和数据目录；都没有就不查
    #[arg(long)]
    geoip_dir: Option<PathBuf>,
    /// 免安装临时浏览器救援前端静态产物目录（默认自动探测可执行文件同级或数据目录中的 rescue-web）
    #[arg(long)]
    rescue_web_dir: Option<PathBuf>,
    /// 原生 HTTPS + WSS 临时救援监听端口（免反向代理直出，可选）
    #[arg(long)]
    rescue_https_port: Option<u16>,
    /// 允许同时存在的临时救援房间上限
    #[arg(long, default_value_t = 32)]
    rescue_max_rooms: usize,
    /// 临时救援口令最长有效期（秒，默认与上限均为 600）
    #[arg(long, default_value_t = RESCUE_MAX_TTL_SECS)]
    rescue_max_ttl: u64,
}

/// IP 归属地库：指定了目录就只看那里，没指定先看程序旁边、再看数据目录
fn load_geo(args: &Args) -> Option<p2pcli_server::geo::Geo> {
    if let Some(dir) = &args.geoip_dir {
        let geo = p2pcli_server::geo::Geo::load(dir);
        if geo.is_none() {
            tracing::warn!(dir = %dir.display(), "--geoip-dir 里没有能用的 ip2region_v4.xdb / ip2region_v6.xdb");
        }
        return geo;
    }
    let beside = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|p| p.to_path_buf()));
    beside.into_iter().chain([args.data_dir.clone()]).find_map(|dir| p2pcli_server::geo::Geo::load(&dir))
}

fn discover_rescue_web_dir(args: &Args) -> Option<PathBuf> {
    if let Some(dir) = &args.rescue_web_dir {
        return Some(dir.clone());
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join("rescue-web");
        if sibling.join("index.html").is_file() {
            return Some(sibling);
        }
    }
    let in_data = args.data_dir.join("rescue-web");
    if in_data.join("index.html").is_file() {
        return Some(in_data);
    }
    None
}

fn build_relay_config(args: &Args) -> Result<EmbeddedRelayConfig> {
    let mode = match args.relay_tls {
        TlsChoice::Auto => {
            if !args.relay_domain.is_empty() {
                TlsChoice::Acme
            } else if args.relay_cert.is_some() || args.relay_key.is_some() {
                TlsChoice::Manual
            } else {
                TlsChoice::SelfSigned
            }
        }
        explicit => explicit,
    };

    let (tls_mode, https_port, http_port, public_host) = match mode {
        TlsChoice::Acme => {
            if args.relay_domain.is_empty() {
                bail!("--relay-tls acme 需要至少提供一个 --relay-domain");
            }
            let https_port = args.relay_https_port.unwrap_or(443);
            let http_port = args.relay_http_port.unwrap_or(80);
            let host = args.relay_domain.first().cloned();
            (
                RelayTlsMode::Acme {
                    domains: args.relay_domain.clone(),
                    email: args.relay_acme_email.clone(),
                    production: !args.relay_acme_staging,
                },
                Some(https_port),
                http_port,
                host,
            )
        }
        TlsChoice::Manual => {
            let cert_path = args
                .relay_cert
                .clone()
                .context("--relay-tls manual 需要同时提供 --relay-cert 和 --relay-key")?;
            let key_path = args
                .relay_key
                .clone()
                .context("--relay-tls manual 需要同时提供 --relay-cert 和 --relay-key")?;
            let https_port = args.relay_https_port.unwrap_or(443);
            let http_port = args.relay_http_port.unwrap_or(0);
            let host = args
                .relay_domain
                .first()
                .cloned()
                .or_else(|| args.public_ip.clone());
            (
                RelayTlsMode::Manual {
                    cert_path,
                    key_path,
                },
                Some(https_port),
                http_port,
                host,
            )
        }
        TlsChoice::SelfSigned => {
            let https_port = args.relay_https_port.unwrap_or(8443);
            let http_port = args.relay_http_port.unwrap_or(0);
            let mut hosts = args.relay_domain.clone();
            if let Some(ip) = &args.public_ip {
                hosts.push(ip.clone());
            }
            let public_host = args
                .public_ip
                .clone()
                .or_else(|| args.relay_domain.first().cloned());
            (RelayTlsMode::SelfSigned { hosts }, Some(https_port), http_port, public_host)
        }
        TlsChoice::None => {
            let http_port = args.relay_http_port.unwrap_or(3340);
            let host = args
                .relay_domain
                .first()
                .cloned()
                .or_else(|| args.public_ip.clone());
            (RelayTlsMode::None, None, http_port, host)
        }
        TlsChoice::Auto => unreachable!(),
    };

    let quic_bind = if https_port.is_some() && args.relay_quic_port > 0 {
        Some(SocketAddr::new(args.relay_bind_ip, args.relay_quic_port))
    } else {
        None
    };

    Ok(EmbeddedRelayConfig {
        data_dir: args.data_dir.clone(),
        http_bind: SocketAddr::new(args.relay_bind_ip, http_port),
        https_bind: https_port.map(|p| SocketAddr::new(args.relay_bind_ip, p)),
        quic_bind,
        public_host,
        public_url: args.relay_public_url.clone(),
        display_name: args.relay_name.clone(),
        tls_mode,
        auth_token: args.relay_token.clone(),
        require_auth: !args.relay_no_auth,
        max_connections: args.relay_max_conns,
        rate_limit_mbps: args.relay_rate_limit_mbps,
        allow_screen: !args.relay_no_screen,
        max_screen_mbps: args.relay_max_screen_mbps,
    })
}

fn print_relay_banner(relay: &p2pcli_server::relay::StartedRelay) {
    info!(url = %relay.relay_url, https = ?relay.https_addr(), http = ?relay.http_addr(), quic = ?relay.quic_addr(), "嵌入式中继已启动");
    println!();
    println!("=== 嵌入式自建中继已启动 ===");
    println!("RELAY_SHARE_LINK={}", relay.share_link);
    println!("{}", relay.share_link);
    println!("中继地址：{}", relay.relay_url);
    if let Some(tok) = &relay.auth_token {
        println!("鉴权 Token：{tok}");
    } else {
        println!("鉴权 Token：未开启（仅限受信任网络使用）");
    }
    if let Some(fp) = &relay.tls_fingerprint {
        println!("TLS 证书 SHA-256 指纹：{fp}");
    }
    if let Some(port) = relay.quic_port {
        println!("QUIC 地址探测端口：UDP {port}");
    }
    if let Ok(qr) = render_terminal_qr(&relay.share_link) {
        println!();
        println!("扫码快速导入中继节点（或复制上面的 p2pcli://relay?... 口令粘贴到桌面端）：");
        println!("{qr}");
    }
    println!();
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = term {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "p2pcli_server=info".into()),
        )
        .init();
    let args = Args::parse();
    std::fs::create_dir_all(&args.data_dir)?;

    let with_relay = args.with_relay || args.relay_only;

    if args.relay_only {
        let relay = p2pcli_server::relay::start(build_relay_config(&args)?).await?;
        print_relay_banner(&relay);
        shutdown_signal().await;
        info!("正在关闭嵌入式中继...");
        relay.shutdown().await?;
        return Ok(());
    }

    let key = load_or_create_key(&args.data_dir)?;
    let state = p2pcli_server::State::open(&args.data_dir.join("devices.db"))?;
    // 推送转发和牵线 WebSocket 同一个端口（POST /v1/push），密钥从环境变量指的文件读
    let push = p2pcli_server::push::PushService::new(p2pcli_server::push::PushConfig::from_env())?;
    push.log_enabled();
    state.set_push(push);
    if let Some(turn) = p2pcli_server::turn::TurnIssuer::from_env() {
        state.set_turn(turn);
    }
    match load_geo(&args) {
        Some(geo) => state.set_geo(geo),
        None => info!("没有 IP 归属地库，设备地图查不到位置（见 --geoip-dir）"),
    }
    let relays = args
        .relay
        .iter()
        .map(|u| u.parse::<iroh::RelayUrl>().with_context(|| format!("中继地址格式不对：{u}")))
        .collect::<Result<Vec<_>>>()?;
    let endpoint = p2pcli_server::bind(key, args.port, relays).await?;
    let id = endpoint.id();
    let ip = args.public_ip.as_deref().unwrap_or("<公网IP>");
    info!("牵线服务器已启动，客户端配置填：{id}@{ip}:{}", args.port);
    println!("{id}@{ip}:{}", args.port);

    let trust_proxy_headers = matches!(
        std::env::var("P2PCLI_TRUST_PROXY_HEADERS")
            .ok()
            .as_deref()
            .map(str::trim),
        Some("1" | "true" | "TRUE" | "yes")
    );
    let rescue_hub = RescueHub::new(RescueServerConfig {
        web_dir: discover_rescue_web_dir(&args),
        max_rooms: args.rescue_max_rooms.max(1),
        max_ttl_secs: args.rescue_max_ttl.clamp(1, RESCUE_MAX_TTL_SECS),
        max_viewers_per_room: 4,
        host_auth_token: None,
        trust_proxy_headers,
    });

    if let Some(port) = args.ws_port {
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
            .await
            .with_context(|| format!("WebSocket 端口 {port} 绑不上"))?;
        info!(
            web_bundle_ready = rescue_hub.web_bundle_ready(),
            "WebSocket 与临时救援入口：ws://<地址>:{port}/v1/ws | /rescue/（对外用 wss/https 时在前面加反向代理）"
        );
        tokio::spawn(p2pcli_server::serve_ws_with_rescue(listener, state.clone(), rescue_hub.clone()));
    }
    if let Some(port) = args.rescue_https_port {
        let mut san_hosts = args.relay_domain.clone();
        if let Some(pub_ip) = &args.public_ip {
            san_hosts.push(pub_ip.clone());
        }
        let (acceptor, fp) = build_rescue_tls_acceptor(
            &args.data_dir,
            args.relay_cert.as_deref(),
            args.relay_key.as_deref(),
            &san_hosts,
        )?;
        let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
            .await
            .with_context(|| format!("HTTPS 救援端口 {port} 绑不上"))?;
        info!(fingerprint = %fp, web_bundle_ready = rescue_hub.web_bundle_ready(), "原生 HTTPS/WSS 临时救援入口已启动：https://{ip}:{port}/rescue/");
        tokio::spawn(p2pcli_server::serve_tls_with_rescue(listener, acceptor, state.clone(), rescue_hub.clone()));
    }
    if let Some(stun_port) = args.stun_port {
        for sock in p2pcli_server::stun::bind_stun_dual(stun_port).await? {
            tokio::spawn(p2pcli_server::stun::serve_stun(sock));
        }
    }

    let started_relay = if with_relay {
        let relay = p2pcli_server::relay::start(build_relay_config(&args)?).await?;
        print_relay_banner(&relay);
        Some(relay)
    } else {
        None
    };

    tokio::select! {
        _ = shutdown_signal() => {
            info!("收到停止信号，正在退出...");
        }
        _ = p2pcli_server::serve(endpoint.clone(), state.clone()) => {}
    }

    endpoint.close().await;
    if let Some(relay) = started_relay {
        relay.shutdown().await?;
    }
    Ok(())
}
