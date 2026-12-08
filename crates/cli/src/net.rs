//! 网络与隧道相关命令：`ports`、`forward`、`reverse`、`diag`、`relay`。

use std::path::Path;

use anyhow::{Result, bail};
use clap::Subcommand;
use p2pcli_core::control::{PipeTo, Reply, Request};
use p2pcli_core::headless::{load_relay_pool, save_relay_pool};
use p2pcli_core::ports::ListeningPort;
use p2pcli_core::relay::{
    RelayPoolConfig, RelayProbeResult, build_relay_link, canonical_relay_key, parse_relay_entry_str,
};
use p2pcli_core::reverse::{DIRECT_PROXY_TARGET, ProxyKind};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

use crate::runtime;

#[derive(Subcommand)]
pub enum RelayCmd {
    /// 列出已配置的自建/分享中继节点与官方保底开关
    List,
    /// 实时探测当前所有中继节点延迟、连通性与鉴权状态
    Probe,
    /// 添加一个中继节点（支持 p2pcli://relay?... 分享口令或 https://... 地址）
    Add {
        /// 中继地址（https://...）或分享口令（p2pcli://relay?...）
        target: String,
        /// 自定义显示名称
        #[arg(long)]
        name: Option<String>,
        /// 禁用该节点的远程画面放行（仅允许终端/文件）
        #[arg(long)]
        no_screen: bool,
        /// 限制该中继上的远程画面最高码率（Mbps）
        #[arg(long)]
        max_mbps: Option<u32>,
    },
    /// 按 id 或 URL 移除一个自定义中继节点
    Remove {
        id_or_url: String,
    },
    /// 为已有自定义中继生成可分享的 p2pcli://relay?... 口令
    Share {
        id_or_url: String,
    },
    /// 开启或关闭官方公共中继保底
    Official {
        /// true / false
        #[arg(value_parser = ["true", "false"])]
        enabled: String,
    },
}

pub async fn ports(dir: &Path, target: String, json: bool) -> Result<()> {
    let ports: Vec<ListeningPort> = runtime::ask(dir, Request::Ports { target }, |r| match r {
        Reply::Ports { ports } => Some(ports),
        _ => None,
    })
    .await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&ports)?);
        return Ok(());
    }
    if ports.is_empty() {
        println!("没有检测到在监听的端口");
        return Ok(());
    }
    println!("{:<8} {:<10} {}", "PORT", "PID", "PROCESS");
    for p in ports {
        let pid = p.pid.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
        let proc_name = p.process.unwrap_or_else(|| "-".into());
        println!("{:<8} {:<10} {}", p.port, pid, proc_name);
    }
    Ok(())
}

pub async fn forward(
    dir: &Path,
    target: String,
    remote_port: u16,
    local_port: Option<u16>,
    json: bool,
) -> Result<()> {
    // 先探测一次远端端口连通性，设备离线或端口无监听时立即报错退出
    let mut hinted = false;
    let (probe_stream, relay) =
        runtime::open_pipe(dir, &target, PipeTo::Port(remote_port), |msg| {
            if !hinted && !json {
                eprintln!("p2pcli：{msg}…");
                hinted = true;
            }
        })
        .await?;
    drop(probe_stream);

    let bind_port = local_port.unwrap_or(remote_port);
    let listener = TcpListener::bind(("127.0.0.1", bind_port)).await?;
    let bound = listener.local_addr()?;

    if json {
        println!(
            "{}",
            serde_json::json!({
                "listening": bound.to_string(),
                "local_port": bound.port(),
                "target": target,
                "remote_port": remote_port,
                "relay": relay,
            })
        );
    } else {
        println!(
            "端口转发已开启：127.0.0.1:{} -> {}:{}{}（Ctrl-C 停止）",
            bound.port(),
            target,
            remote_port,
            if relay { " [当前走中继]" } else { "" }
        );
    }

    let dir_owned = dir.to_path_buf();
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            res = listener.accept() => {
                let Ok((mut tcp, peer)) = res else {
                    continue;
                };
                let _ = tcp.set_nodelay(true);
                let dir_conn = dir_owned.clone();
                let target_conn = target.clone();
                tokio::spawn(async move {
                    match runtime::open_pipe(&dir_conn, &target_conn, PipeTo::Port(remote_port), |_| {}).await {
                        Ok((mut stream, _)) => {
                            let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
                        }
                        Err(e) => {
                            eprintln!("p2pcli forward ({peer}): {e:#}");
                        }
                    }
                });
            }
        }
    }
    Ok(())
}

pub async fn reverse(
    dir: &Path,
    target: String,
    local_target: String,
    remote_port: Option<u16>,
    proxy: Option<String>,
    json: bool,
) -> Result<()> {
    let mut proxy_kind = match proxy.as_deref() {
        Some("http") => Some(ProxyKind::Http),
        Some("socks5") => Some(ProxyKind::Socks5),
        Some(other) => bail!("不支持的代理协议：{other}（可选 http 或 socks5）"),
        None => None,
    };

    let trimmed = local_target.trim();
    let resolved_target = if trimmed.eq_ignore_ascii_case("direct") {
        if proxy_kind.is_none() {
            proxy_kind = Some(ProxyKind::Http);
        }
        DIRECT_PROXY_TARGET.to_string()
    } else if let Ok(port) = trimmed.parse::<u16>() {
        format!("127.0.0.1:{port}")
    } else {
        trimmed.to_string()
    };

    let mut hinted = false;
    let ((bound_port, resolved, active_proxy), mut writer, mut lines) = runtime::open_reverse(
        dir,
        &target,
        remote_port,
        &resolved_target,
        proxy_kind,
        |msg| {
            if !hinted && !json {
                eprintln!("p2pcli：{msg}…");
                hinted = true;
            }
        },
    )
    .await?;

    if json {
        println!(
            "{}",
            serde_json::json!({
                "target": target,
                "remote_port": bound_port,
                "local_target": resolved,
                "proxy": active_proxy,
            })
        );
    } else if resolved == DIRECT_PROXY_TARGET {
        println!("已借网共享本机网络给 {target}：对方可通过 127.0.0.1:{bound_port} (HTTP 代理) 上网（Ctrl-C 停止）");
    } else {
        let mode = match active_proxy {
            Some(ProxyKind::Http) => "HTTP 代理",
            Some(ProxyKind::Socks5) => "SOCKS5 代理",
            None => "TCP 转发",
        };
        println!("反向转发已开启（{mode}）：{target} 上的 127.0.0.1:{bound_port} -> 本机 {resolved}（Ctrl-C 停止）");
    }

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                let _ = writer.shutdown().await;
                break;
            }
            next = lines.next_line() => match next {
                Ok(Some(raw)) => {
                    if raw.trim().is_empty() {
                        continue;
                    }
                    if let Ok(Reply::Error { message }) = serde_json::from_str::<Reply>(&raw) {
                        bail!(runtime::rewrite_ipc_error(message));
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }
    }
    Ok(())
}

pub async fn diag(dir: &Path, json: bool) -> Result<()> {
    let d: serde_json::Value = runtime::ask(dir, Request::Diagnose, |r| match r {
        Reply::Diagnose { diagnosis } => Some(diagnosis),
        _ => None,
    })
    .await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&d)?);
        return Ok(());
    }

    let rating = d.get("rating").and_then(|v| v.as_str()).unwrap_or("-");
    let summary = d.get("summary").and_then(|v| v.as_str()).unwrap_or("-");
    println!("综合评级：{rating} — {summary}");
    if let Some(checkup) = d.get("checkup") {
        let health = checkup.get("health").and_then(|v| v.as_str()).unwrap_or("-");
        let headline = checkup.get("headline").and_then(|v| v.as_str()).unwrap_or("-");
        let explanation = checkup.get("explanation").and_then(|v| v.as_str()).unwrap_or("");
        println!("体检结论：[{health}] {headline}");
        if !explanation.is_empty() {
            println!("  {explanation}");
        }
        if let Some(layers) = checkup.get("layers").and_then(|v| v.as_array()) {
            for layer in layers {
                let id = layer.get("id").and_then(|v| v.as_str()).unwrap_or("-");
                let status = layer.get("status").and_then(|v| v.as_str()).unwrap_or("-");
                let sum = layer.get("summary").and_then(|v| v.as_str()).unwrap_or("-");
                println!("  - [{status}] {id}: {sum}");
            }
        }
    }
    if let Some(nat) = d.get("nat").and_then(|v| v.as_str()) {
        println!("IPv4 NAT 类型：{nat}");
    }
    if let Some(relay) = d.get("relay").and_then(|v| v.as_str()) {
        let rtt = d
            .get("relay_latency_ms")
            .and_then(|v| v.as_u64())
            .map(|ms| format!(" ({ms} ms)"))
            .unwrap_or_default();
        println!("当前中继：{relay}{rtt}");
    }
    if let Some(notes) = d.get("notes").and_then(|v| v.as_array())
        && !notes.is_empty()
    {
        println!("细节建议：");
        for n in notes {
            if let Some(s) = n.as_str() {
                println!("  * {s}");
            }
        }
    }
    Ok(())
}

pub async fn relay(dir: &Path, cmd: RelayCmd, json: bool) -> Result<()> {
    match cmd {
        RelayCmd::List => {
            let pool: RelayPoolConfig = load_relay_pool(dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&pool)?);
                return Ok(());
            }
            println!(
                "官方公共中继保底：{}",
                if pool.include_official { "开启" } else { "关闭" }
            );
            if pool.entries.is_empty() {
                println!("没有自定义/分享中继节点");
            } else {
                println!("{:<28} {:<16} {:<8} {}", "ID", "NAME", "SCREEN", "URL");
                for e in &pool.entries {
                    let scr = if e.allow_screen { "允许" } else { "禁用" };
                    println!("{:<28} {:<16} {:<8} {}", e.id, e.name, scr, e.url);
                }
            }
        }
        RelayCmd::Probe => {
            let results: Vec<RelayProbeResult> =
                runtime::ask(dir, Request::RelayProbe, |r| match r {
                    Reply::RelayProbe { results } => Some(results),
                    _ => None,
                })
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&results)?);
                return Ok(());
            }
            if results.is_empty() {
                println!("没有可探测的中继节点");
                return Ok(());
            }
            for r in results {
                let lat = r
                    .rtt_ms
                    .map(|ms| format!("{ms}ms"))
                    .unwrap_or_else(|| "-".into());
                let st = if r.online { "在线" } else { "离线" };
                let err = r
                    .error
                    .as_deref()
                    .map(|e| format!(" ({e})"))
                    .unwrap_or_default();
                println!("{:<18} {} {:<8} {}{}", r.name, st, lat, r.url, err);
            }
        }
        RelayCmd::Add {
            target,
            name,
            no_screen,
            max_mbps,
        } => {
            let mut entry = parse_relay_entry_str(&target)?;
            if let Some(n) = name
                && !n.trim().is_empty()
            {
                entry.name = n.trim().to_string();
            }
            if no_screen {
                entry.allow_screen = false;
            }
            if max_mbps.is_some() {
                entry.max_screen_mbps = max_mbps;
            }
            entry = entry.normalized();

            let mut pool = load_relay_pool(dir)?;
            let new_key = canonical_relay_key(&entry.url).unwrap_or_else(|| entry.url.clone());
            if let Some(pos) = pool.entries.iter().position(|e| {
                canonical_relay_key(&e.url).unwrap_or_else(|| e.url.clone()) == new_key
            }) {
                pool.entries[pos] = entry.clone();
            } else {
                pool.entries.push(entry.clone());
            }
            save_relay_pool(dir, pool)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entry)?);
            } else {
                println!("已添加中继：{}（{}）；若桌面端或守护进程正在运行，请重启以生效", entry.name, entry.url);
            }
        }
        RelayCmd::Remove { id_or_url } => {
            let trimmed = id_or_url.trim();
            let target_key = canonical_relay_key(trimmed);
            let mut pool = load_relay_pool(dir)?;
            let before = pool.entries.len();
            pool.entries.retain(|e| {
                e.id != trimmed
                    && e.url != trimmed
                    && target_key
                        .as_ref()
                        .is_none_or(|k| canonical_relay_key(&e.url).as_ref() != Some(k))
            });
            if pool.entries.len() == before {
                bail!("中继列表里找不到 {trimmed}");
            }
            save_relay_pool(dir, pool)?;
            if json {
                println!("{}", serde_json::json!({ "removed": trimmed }));
            } else {
                println!("已移除中继：{trimmed}（若正在运行守护进程或桌面端，请重启以生效）");
            }
        }
        RelayCmd::Share { id_or_url } => {
            let trimmed = id_or_url.trim();
            let target_key = canonical_relay_key(trimmed);
            let pool = load_relay_pool(dir)?;
            let Some(entry) = pool.entries.iter().find(|e| {
                e.id == trimmed
                    || e.url == trimmed
                    || target_key
                        .as_ref()
                        .is_some_and(|k| canonical_relay_key(&e.url).as_ref() == Some(k))
            }) else {
                bail!("中继列表里找不到 {trimmed}");
            };
            let link = build_relay_link(entry)?;
            if json {
                println!("{}", serde_json::json!({ "link": link, "entry": entry }));
            } else {
                println!("{link}");
            }
        }
        RelayCmd::Official { enabled } => {
            let enabled_bool = enabled == "true";
            let mut pool = load_relay_pool(dir)?;
            pool.include_official = enabled_bool;
            save_relay_pool(dir, pool)?;
            if json {
                println!("{}", serde_json::json!({ "include_official": enabled_bool }));
            } else {
                println!(
                    "已将官方公共中继保底设为：{}",
                    if enabled_bool { "开启" } else { "关闭" }
                );
            }
        }
    }
    Ok(())
}
