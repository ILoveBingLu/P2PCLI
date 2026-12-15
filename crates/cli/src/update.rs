//! 机群版本一致性巡检、更新通知推送与独立 CLI 自更新命令族：`p2pcli update ...`（AME-2010）。

use std::path::Path;

use anyhow::{Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use p2pcli_core::channel;
use p2pcli_core::control::{self, Reply, Request};
use p2pcli_core::headless::load_node_config;
use p2pcli_core::version_sync::{
    FleetNotifyScope, FleetPeerVersionView, NotifyDeliveryOutcome, PeerNotifyDeliveryResult,
    PeerVersionInfo, UpdateNoticePolicy, VersionCompareStatus, VersionSyncManager,
    VersionSyncStatusView, apply_cli_self_update, check_remote_release,
};

use crate::runtime;

#[derive(Args)]
pub struct UpdateArgs {
    #[command(subcommand)]
    pub cmd: UpdateCmd,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ScopeArg {
    Trusted,
    #[value(name = "anchor-peers")]
    AnchorPeers,
    All,
}

impl From<ScopeArg> for FleetNotifyScope {
    fn from(v: ScopeArg) -> Self {
        match v {
            ScopeArg::Trusted => Self::Trusted,
            ScopeArg::AnchorPeers => Self::AnchorPeers,
            ScopeArg::All => Self::AllKnown,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum PolicyArg {
    #[value(name = "auto-apply", alias = "auto_apply", alias = "auto")]
    AutoApply,
    Notify,
    Ignore,
}

impl From<PolicyArg> for UpdateNoticePolicy {
    fn from(v: PolicyArg) -> Self {
        match v {
            PolicyArg::AutoApply => Self::AutoApply,
            PolicyArg::Notify => Self::Notify,
            PolicyArg::Ignore => Self::Ignore,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ToggleArg {
    On,
    Off,
}

#[derive(Subcommand)]
pub enum PolicyCmd {
    /// 设置本机接收来自受信锚点机／主控机的更新通知策略
    Set {
        #[arg(value_enum)]
        policy: PolicyArg,
    },
}

#[derive(Subcommand)]
pub enum UpdateCmd {
    /// 查看本机版本、通道、通知策略、待处理更新提醒与离线排队记录
    Status,
    /// 巡检机群设备当前运行的版本与一致性状态
    Fleet {
        /// 巡检范围：all（全部已知设备，默认）、trusted（受信设备）或 anchor-peers（同步白名单）
        #[arg(long, value_enum, default_value_t = ScopeArg::All)]
        scope: ScopeArg,
    },
    /// 一键触发单台或一组设备更新至官方最新签名版本（支持自动升级与旧版官方源引导兼容）
    Remote {
        /// 目标设备名、设备码或公钥前缀（与 `--all` 二选一）
        device: Option<String>,
        /// 更新选定范围内的全部落后设备
        #[arg(long)]
        all: bool,
        /// 批量更新范围：all（全部已知，默认）/ trusted / anchor-peers
        #[arg(long, value_enum, default_value_t = ScopeArg::All)]
        scope: ScopeArg,
        /// 可选：附带一句话更新说明（最多 240 字）
        #[arg(long)]
        message: Option<String>,
        /// 即使同版本或曾忽略也强制检查触发（严禁降级）
        #[arg(long)]
        force: bool,
        /// 允许跨发布通道（仅退回为人工提示，绝不跨通道自动替换）
        #[arg(long)]
        allow_channel_mismatch: bool,
        /// 对当前离线设备不排队等待上线补发
        #[arg(long)]
        no_queue_offline: bool,
        /// 仅推送提醒，不触发自动下载重启
        #[arg(long)]
        notify_only: bool,
        /// 禁止对旧版从机降级使用 P2P 命令行官方源引导更新
        #[arg(long)]
        no_exec_fallback: bool,
    },
    /// 向单台或一组已知／受信子设备推送版本更新通知（仅提醒，不自动安装）
    Notify {
        /// 目标设备名、设备码或公钥前缀（与 `--all` 二选一）
        device: Option<String>,
        /// 向选定范围内的全部设备推送
        #[arg(long)]
        all: bool,
        /// 批量推送范围：all / trusted / anchor-peers
        #[arg(long, value_enum, default_value_t = ScopeArg::All)]
        scope: ScopeArg,
        /// 可选：附带一句话更新说明（最多 240 字）
        #[arg(long)]
        message: Option<String>,
        /// 即使对方曾忽略该版本也强制重新提醒
        #[arg(long)]
        force: bool,
        /// 允许向不同发布通道（stable vs canary）仅发送人工参考提醒
        #[arg(long)]
        allow_channel_mismatch: bool,
        /// 对当前离线设备不排队等待上线补发
        #[arg(long)]
        no_queue_offline: bool,
    },
    /// 忽略当前待处理或指定版本的更新提醒
    Dismiss {
        /// 可选：指定忽略的版本号；不填则忽略当前待处理提醒
        #[arg(long)]
        version: Option<String>,
    },
    /// 管理本机接收来自受信锚点机／主控机的更新通知策略
    Policy {
        #[command(subcommand)]
        cmd: PolicyCmd,
    },
    /// 开关「本机升版后自动向落后受信子设备发送更新提醒」（on / off）
    AutoNotify {
        #[arg(value_enum)]
        state: ToggleArg,
    },
    /// 检查官方 GitHub Release 最新版本清单（latest.json）
    Check {
        /// 可选：指定检查通道（stable 或 canary），默认跟随当前构建
        #[arg(long, value_parser = ["stable", "canary"])]
        channel: Option<String>,
        /// 可选：GitHub 下载前缀镜像（如 https://ghfast.top/）
        #[arg(long)]
        mirror: Option<String>,
    },
    /// 更新独立纯命令行版 `p2pcli` 二进制（严格校验官方 SHA256SUMS，禁止覆写桌面版内建组件）
    Apply {
        /// 可选：安装指定版本号（默认最新同通道版本）
        #[arg(long)]
        version: Option<String>,
        /// 可选：指定更新通道（stable 或 canary）
        #[arg(long, value_parser = ["stable", "canary"])]
        channel: Option<String>,
        /// 可选：GitHub 下载前缀镜像（如 https://ghfast.top/）
        #[arg(long)]
        mirror: Option<String>,
        /// 确认直接执行替换（脚本自动化兼容参数）
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

fn direct_manager(dir: &Path) -> VersionSyncManager {
    VersionSyncManager::open(
        dir,
        Some(channel::BUILD_VERSION.to_string()),
        std::env::consts::OS,
        "cli",
        false,
    )
}

fn configured_http_proxy(dir: &Path) -> Option<String> {
    load_node_config(dir, Default::default())
        .ok()
        .and_then(|c| c.proxy)
}

pub async fn run(dir: &Path, args: UpdateArgs, json: bool) -> Result<()> {
    let use_ipc = control::is_running(dir).await && !runtime::standalone_forced();

    match args.cmd {
        UpdateCmd::Status => {
            let status = if use_ipc {
                runtime::ask(dir, Request::VersionStatus, |r| match r {
                    Reply::VersionStatus { status } => Some(status),
                    _ => None,
                })
                .await?
            } else {
                direct_manager(dir).status()
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                print_status(&status);
            }
        }
        UpdateCmd::Fleet { scope } => {
            let (local, peers) = runtime::ask(
                dir,
                Request::VersionFleet {
                    scope: scope.into(),
                },
                |r| match r {
                    Reply::VersionFleet { local, peers } => Some((local, peers)),
                    _ => None,
                },
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "local": local,
                        "peers": peers,
                    }))?
                );
            } else {
                print_fleet(&local, &peers);
            }
        }
        UpdateCmd::Remote {
            device,
            all,
            scope,
            message,
            force,
            allow_channel_mismatch,
            no_queue_offline,
            notify_only,
            no_exec_fallback,
        } => {
            run_remote_update(
                dir,
                device,
                all,
                scope.into(),
                message,
                force,
                allow_channel_mismatch,
                no_queue_offline,
                notify_only,
                no_exec_fallback,
                json,
            )
            .await?;
        }
        UpdateCmd::Notify {
            device,
            all,
            scope,
            message,
            force,
            allow_channel_mismatch,
            no_queue_offline,
        } => {
            run_notify(
                dir,
                device,
                all,
                scope.into(),
                message,
                force,
                allow_channel_mismatch,
                no_queue_offline,
                json,
            )
            .await?;
        }
        UpdateCmd::Dismiss { version } => {
            let status = if use_ipc {
                runtime::ask(dir, Request::VersionDismiss { version }, |r| match r {
                    Reply::VersionStatus { status } => Some(status),
                    _ => None,
                })
                .await?
            } else {
                direct_manager(dir).dismiss_pending(version)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!("已更新待处理版本提醒状态。");
                print_status(&status);
            }
        }
        UpdateCmd::Policy { cmd } => match cmd {
            PolicyCmd::Set { policy } => {
                let p: UpdateNoticePolicy = policy.into();
                let status = if use_ipc {
                    runtime::ask(
                        dir,
                        Request::VersionSetPolicy { policy: p },
                        |r| match r {
                            Reply::VersionStatus { status } => Some(status),
                            _ => None,
                        },
                    )
                    .await?
                } else {
                    direct_manager(dir).set_receive_policy(p)?
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                } else {
                    println!("已将更新通知接收策略设为：{:?}", status.receive_policy);
                }
            }
        },
        UpdateCmd::AutoNotify { state } => {
            let enabled = matches!(state, ToggleArg::On);
            let status = if use_ipc {
                runtime::ask(dir, Request::VersionSetAutoNotify { enabled }, |r| match r {
                    Reply::VersionStatus { status } => Some(status),
                    _ => None,
                })
                .await?
            } else {
                direct_manager(dir).set_auto_notify_peers(enabled)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&status)?);
            } else {
                println!(
                    "已{}「升版后自动提醒落后受信子设备」。",
                    if enabled { "开启" } else { "关闭" }
                );
            }
        }
        UpdateCmd::Check { channel, mirror } => {
            let proxy = configured_http_proxy(dir);
            let info = check_remote_release(
                channel::BUILD_VERSION,
                channel.as_deref(),
                mirror.as_deref(),
                proxy.as_deref(),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                println!(
                    "本机版本：v{}（通道：{}）",
                    info.current_version,
                    p2pcli_core::version_sync::infer_channel(&info.current_version)
                );
                println!("远端最新：v{}（通道：{}）", info.version, info.channel);
                println!(
                    "状态：{}",
                    if info.update_available {
                        "发现可用新版本，可运行 `p2pcli update apply` 升级独立 CLI（桌面版请在设置 → 关于检查更新）"
                    } else {
                        "已是最新"
                    }
                );
                if let Some(notes) = &info.notes {
                    println!("更新说明：\n{notes}");
                }
            }
        }
        UpdateCmd::Apply {
            version,
            channel,
            mirror,
            yes: _,
        } => {
            let proxy = configured_http_proxy(dir);
            let daemon_running = control::is_running(dir).await;
            let res = apply_cli_self_update(
                channel::BUILD_VERSION,
                version.as_deref(),
                channel.as_deref(),
                mirror.as_deref(),
                proxy.as_deref(),
                None,
                daemon_running,
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else if res.updated {
                println!(
                    "✔ 独立 p2pcli 已升级：v{} -> v{}（通道：{}）",
                    res.from_version, res.to_version, res.channel
                );
                println!("  路径：{}", res.binary_path);
                if let Some(sha) = &res.sha256 {
                    println!("  SHA-256：{sha}");
                }
                if res.restart_daemon_hint {
                    println!("  提示：检测到本机仍有运行中的守护进程，请执行 `p2pcli daemon stop && p2pcli daemon start` 使后台节点切换为新版本。");
                }
            } else {
                println!(
                    "当前独立 p2pcli（v{}）已是最新（远端 v{}）。",
                    res.from_version, res.to_version
                );
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_notify(
    dir: &Path,
    device: Option<String>,
    all: bool,
    scope: FleetNotifyScope,
    message: Option<String>,
    force: bool,
    allow_channel_mismatch: bool,
    no_queue_offline: bool,
    json: bool,
) -> Result<()> {
    let target = device.filter(|s| !s.trim().is_empty());
    if target.is_none() && !all {
        bail!("请指定目标设备名／设备码，或加上 `--all` 向选定范围内的设备推送更新通知");
    }
    let (results, status) = runtime::ask(
        dir,
        Request::VersionNotify {
            target,
            scope,
            message,
            force,
            allow_channel_mismatch,
            queue_offline: !no_queue_offline,
        },
        |r| match r {
            Reply::VersionNotifyResult { results, status } => Some((results, status)),
            _ => None,
        },
    )
    .await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "results": results,
                "status": status,
            }))?
        );
    } else {
        print_notify_results(&results);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn run_remote_update(
    dir: &Path,
    device: Option<String>,
    all: bool,
    scope: FleetNotifyScope,
    message: Option<String>,
    force: bool,
    allow_channel_mismatch: bool,
    no_queue_offline: bool,
    notify_only: bool,
    no_exec_fallback: bool,
    json: bool,
) -> Result<()> {
    let target = device.filter(|s| !s.trim().is_empty());
    if target.is_none() && !all {
        bail!("请指定目标设备名／设备码，或加上 `--all` 更新选定范围内的落后设备");
    }
    let auto_force = force || target.is_some();
    let (results, status) = runtime::ask(
        dir,
        Request::VersionRemoteUpdate {
            target,
            scope,
            message,
            force: auto_force,
            allow_channel_mismatch,
            queue_offline: !no_queue_offline,
            allow_exec_fallback: !no_exec_fallback,
            notify_only,
        },
        |r| match r {
            Reply::VersionNotifyResult { results, status } => Some((results, status)),
            _ => None,
        },
    )
    .await?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "results": results,
                "status": status,
            }))?
        );
    } else {
        print_notify_results(&results);
    }
    Ok(())
}

fn compare_label(st: VersionCompareStatus) -> &'static str {
    match st {
        VersionCompareStatus::UpToDate => "一致",
        VersionCompareStatus::Behind => "落后",
        VersionCompareStatus::Ahead => "更高",
        VersionCompareStatus::ChannelMismatch => "通道不同",
        VersionCompareStatus::UnsupportedLegacy => "旧版未支持",
        VersionCompareStatus::Offline => "离线",
        VersionCompareStatus::Unknown => "未知",
    }
}

fn outcome_symbol(o: NotifyDeliveryOutcome) -> &'static str {
    match o {
        NotifyDeliveryOutcome::UpdateStarted => "🚀 已启动官方自动更新并重启",
        NotifyDeliveryOutcome::ManualRequired => "👉 需对端人工确认更新",
        NotifyDeliveryOutcome::Notified => "✔ 已推送提醒",
        NotifyDeliveryOutcome::AlreadyUpToDate => "= 已一致",
        NotifyDeliveryOutcome::Ahead => "^ 对方版本更高",
        NotifyDeliveryOutcome::Dismissed => "- 对方已忽略该版本",
        NotifyDeliveryOutcome::PolicyIgnored => "- 对方已关闭远程更新",
        NotifyDeliveryOutcome::ChannelMismatch => "⚠ 通道不一致",
        NotifyDeliveryOutcome::RejectedNotTrusted => "✘ 对方未配对／未信任或已撤销",
        NotifyDeliveryOutcome::RateLimited => "⏳ 防抖限流",
        NotifyDeliveryOutcome::UnsupportedLegacy => "⚠ 旧版未支持且未触发兼容引导",
        NotifyDeliveryOutcome::OfflineQueued => "◷ 离线已排队（上线补发）",
        NotifyDeliveryOutcome::OfflineSkipped => "○ 离线已跳过",
        NotifyDeliveryOutcome::Failed => "✘ 推送／更新失败",
    }
}

fn print_status(st: &VersionSyncStatusView) {
    println!(
        "本机版本：v{}（通道：{}，形态：{}{}）",
        st.local_version,
        st.local_channel,
        st.local_mode,
        if st.portable { "，便携版" } else { "" }
    );
    println!("更新通知接收策略：{:?}", st.receive_policy);
    println!(
        "升版后自动提醒落后子设备：{}",
        if st.auto_notify_peers { "开" } else { "关" }
    );
    if let Some(pending) = &st.pending_notice {
        println!(
            "\n待处理更新提醒：来自 {}（{}）建议升级至 v{}（通道：{}）",
            pending.notice.sender_name,
            pending.notice.sender_role,
            pending.notice.target_version,
            pending.notice.target_channel
        );
        if let Some(msg) = &pending.notice.message {
            println!("  附言：{msg}");
        }
        println!("  升级指引：{}", pending.cli_install_hint);
    } else {
        println!("待处理更新提醒：无");
    }
    if let Some(q) = &st.queued_fleet_notice {
        println!(
            "离线排队待补发：目标 v{}，待上线 {} 台 / 已送达 {} 台",
            q.target_version,
            q.pending_endpoints.len(),
            q.delivered_endpoints.len()
        );
    }
}

fn print_fleet(local: &PeerVersionInfo, peers: &[FleetPeerVersionView]) {
    println!(
        "本机参考基准：v{}（通道：{}，{} / {}{}）",
        local.version,
        local.channel,
        local.platform,
        local.mode,
        if local.portable { " / 便携版" } else { "" }
    );
    if peers.is_empty() {
        println!("当前范围内暂无已知设备。");
        return;
    }
    for p in peers {
        let ver = p.version.as_deref().unwrap_or("-");
        let ch = p.channel.as_deref().unwrap_or("-");
        let mode = p.mode.as_deref().unwrap_or("-");
        let queued = if p.queued_for_delivery { " [已排队]" } else { "" };
        println!(
            "{}\t{}\t{}\tv{}\t{}\t{}{}",
            p.name,
            p.platform,
            mode,
            ver,
            ch,
            compare_label(p.status),
            queued
        );
        if let Some(hint) = &p.manual_update_hint {
            println!("  └ 手动更新参考：{hint}");
        }
    }
}

fn print_notify_results(results: &[PeerNotifyDeliveryResult]) {
    if results.is_empty() {
        println!("当前范围内没有可通知的设备。");
        return;
    }
    for r in results {
        let ver = r.peer_version.as_deref().unwrap_or("-");
        let detail = r
            .detail
            .as_deref()
            .map(|d| format!(" — {d}"))
            .unwrap_or_default();
        println!(
            "{} ({})\t[v{ver}]\t{}{}",
            r.name,
            &r.endpoint_id[..8.min(r.endpoint_id.len())],
            outcome_symbol(r.outcome),
            detail
        );
    }
}
