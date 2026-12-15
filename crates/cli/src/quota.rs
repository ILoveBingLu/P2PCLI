//! 跨机 Agent 配额总览命令族：`p2pcli quota list/config/allow/disallow/auto-refresh/breaker/guide`。
//! 运行中的 GUI / 守护进程存在时走控制口；离线查询本机配额或修改护栏配置直接读写本地状态，毫秒级完成且未启用模块零开销。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use clap::{Subcommand, ValueEnum};
use p2pcli_core::agent_quota::{
    AgentQuotaConfig, AgentQuotaService, AgentQuotaSnapshot, BreakerState,
    ClaudeStatusLineInstallReport, QuotaAvailability, QuotaMetricKind, QuotaOverview,
    QuotaSourceTier, QuotaWindowEntry, RefreshTrigger, RemotePeerQuotaProbeState,
    RemoteQuotaControlAction, RemoteQuotaControlResult, claude_setup_guide,
    guard::MIN_TIER1_COOLDOWN_SECS,
};
use p2pcli_core::control::{self, Reply, Request};
use p2pcli_core::identity::DeviceInfo;
use p2pcli_core::modules::{ModuleHost, ModuleId};

use crate::runtime;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum GroupBy {
    Device,
    Agent,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ToggleState {
    On,
    Off,
}

#[derive(Subcommand)]
pub enum QuotaCmd {
    /// 查看本机与可连通受信设备上的 Agent 配额快照（默认读缓存 + 本机静态文件）
    List {
        /// 同时按需汇聚所有可连通且已配对设备的配额快照
        #[arg(long)]
        all: bool,
        /// 触发一次受控刷新（Tier-1 官方 CLI 探针仍严格受 >=15 分钟冷却与 403/429 熔断器约束）
        #[arg(long)]
        refresh: bool,
        /// 按 Agent 品牌过滤（如 claude、codex、antigravity、gemini）
        #[arg(long)]
        provider: Option<String>,
        /// 展示分组方式：按机器（device）或按 Agent 品牌（agent）
        #[arg(long, value_enum, default_value_t = GroupBy::Device)]
        group_by: GroupBy,
        /// 仅展示有真实配额或近期活跃数据的条目（折叠空白/未配置项及超过 7 天历史归档）
        #[arg(long)]
        active_only: bool,
        /// 包含超过 7 天未活跃的历史归档明细（默认折叠为底部单行摘要）
        #[arg(long)]
        include_stale: bool,
    },
    /// 查看当前防封号护栏与 Tier-1 探针授权配置
    Config,
    /// 显式授权启用指定 Tier-1 官方 CLI 探针（如 antigravity、codex）
    Allow {
        /// 提供方标识（支持 antigravity、codex）
        provider: String,
    },
    /// 关闭指定 Tier-1 官方 CLI 探针授权
    Disallow {
        /// 提供方标识
        provider: String,
    },
    /// 开关低频前景自动刷新（最低强制间隔 >= 15 分钟，附带随机抖动）
    AutoRefresh {
        #[arg(value_enum)]
        state: ToggleState,
        /// 自动刷新间隔（分钟，至少 15）
        #[arg(long)]
        interval_mins: Option<u64>,
    },
    /// 查看或手动解除 403 / 429 熔断器
    Breaker {
        #[command(subcommand)]
        cmd: BreakerCmd,
    },
    /// 输出 Claude Code statusLine 只读配额快照配置指引（不触碰任何凭据）
    Guide {
        /// 目标工具（claude）
        #[arg(default_value = "claude")]
        agent: String,
    },
    /// 一键无损在本机配置只读配额采集钩子（保留并串联原有 statusLine 命令）
    Setup {
        /// 目标工具（claude）
        #[arg(default_value = "claude")]
        agent: String,
    },
    /// 对受信远端设备的配额子模块发起受控操作（启用模块、授权探针、手动刷新、解除熔断）
    Remote {
        #[command(subcommand)]
        cmd: RemoteCmd,
    },
}

#[derive(Subcommand)]
pub enum RemoteCmd {
    /// 一键远程启用受信设备上的「跨机 Agent 配额总览」子模块
    Enable {
        /// 目标设备名、设备码或公钥前缀
        device: String,
    },
    /// 远程显式授权目标受信设备的 Tier-1 官方 CLI 探针并触发一次受限采集
    Allow {
        device: String,
        #[arg(default_value = "antigravity")]
        provider: String,
    },
    /// 远程关闭目标受信设备的 Tier-1 官方 CLI 探针授权
    Disallow {
        device: String,
        #[arg(default_value = "antigravity")]
        provider: String,
    },
    /// 远程触发目标受信设备执行一次受防封号护栏约束的手动刷新
    Refresh {
        device: String,
        #[arg(long)]
        provider: Option<String>,
    },
    /// 远程手动解除目标受信设备指定 Provider 的 403 / 429 熔断器
    BreakerReset {
        device: String,
        #[arg(default_value = "antigravity")]
        provider: String,
    },
    /// 一键为受信远端设备无损安装 Claude Code statusLine 配额采集钩子（保留并串联原有命令）
    SetupClaude {
        device: String,
    },
}

#[derive(Subcommand)]
pub enum BreakerCmd {
    /// 查看所有 Tier-1 提供方当前熔断器与冷却剩余状态
    Status,
    /// 在确认账号状态正常后手动解除指定提供方的 403 / 429 熔断锁定
    Reset { provider: String },
}

pub async fn run(dir: &Path, cmd: QuotaCmd, json: bool) -> Result<()> {
    let use_ipc = control::is_running(dir).await && !runtime::standalone_forced();

    match cmd {
        QuotaCmd::List {
            all,
            refresh,
            provider,
            group_by,
            active_only,
            include_stale,
        } => {
            let mut overview = fetch_overview(dir, use_ipc, all, refresh, provider).await?;
            let now = now_unix_secs();
            let total_archive = overview
                .snapshots
                .iter()
                .filter(|s| !is_breaker_active(s, now) && classify_tier(s, now) == CliSignalTier::StaleArchive)
                .count();
            let total_inactive = overview
                .snapshots
                .iter()
                .filter(|s| !is_breaker_active(s, now) && classify_tier(s, now) == CliSignalTier::Inactive)
                .count();
            if active_only {
                let has_fresh_or_live = overview.snapshots.iter().any(|s| {
                    matches!(
                        classify_tier(s, now),
                        CliSignalTier::LiveQuota | CliSignalTier::RecentUsage
                    ) || is_breaker_active(s, now)
                });
                overview.snapshots.retain(|s| {
                    if is_breaker_active(s, now) {
                        return true;
                    }
                    match classify_tier(s, now) {
                        CliSignalTier::LiveQuota | CliSignalTier::RecentUsage => true,
                        CliSignalTier::StaleArchive => include_stale || !has_fresh_or_live,
                        CliSignalTier::Inactive => false,
                    }
                });
            }
            overview
                .snapshots
                .sort_by(|a, b| compare_snapshots_by_priority(a, b, now));
            if json {
                println!("{}", serde_json::to_string_pretty(&overview)?);
            } else {
                print_overview(
                    &overview,
                    group_by,
                    include_stale,
                    active_only,
                    total_archive,
                    total_inactive,
                );
            }
        }
        QuotaCmd::Config => {
            let cfg = if use_ipc {
                runtime::ask(
                    dir,
                    Request::QuotaOverview {
                        include_remote: false,
                        refresh: false,
                        provider: None,
                        trigger: RefreshTrigger::CachedOnly,
                    },
                    pick_overview,
                )
                .await?
                .config
            } else {
                offline_service(dir).config()
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&cfg)?);
            } else {
                print_config(&cfg);
            }
        }
        QuotaCmd::Allow { provider } => {
            let cfg = set_provider(dir, use_ipc, &provider, true).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&cfg)?);
            } else {
                println!("已显式授权 Tier-1 官方 CLI 探针：{provider}");
                println!("护栏说明：默认手动刷新为主、最低强制冷却 15 分钟、遇 403/429 立即熔断且零自动重试。");
            }
        }
        QuotaCmd::Disallow { provider } => {
            let cfg = set_provider(dir, use_ipc, &provider, false).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&cfg)?);
            } else {
                println!("已关闭 Tier-1 官方 CLI 探针授权：{provider}");
            }
        }
        QuotaCmd::AutoRefresh {
            state,
            interval_mins,
        } => {
            let enabled = matches!(state, ToggleState::On);
            let interval_secs = interval_mins.map(|m| m.saturating_mul(60));
            let cfg = if use_ipc {
                runtime::ask(
                    dir,
                    Request::QuotaSetAutoRefresh {
                        enabled,
                        interval_secs,
                    },
                    pick_config,
                )
                .await?
            } else {
                offline_service(dir).set_auto_refresh(enabled, interval_secs)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&cfg)?);
            } else {
                println!(
                    "低频前景自动刷新已{}（当前间隔：{} 分钟，最低强制门槛：{} 分钟 + 0～180s 抖动）",
                    if cfg.auto_refresh_enabled { "开启" } else { "关闭" },
                    cfg.effective_interval_secs() / 60,
                    MIN_TIER1_COOLDOWN_SECS / 60
                );
            }
        }
        QuotaCmd::Breaker { cmd } => match cmd {
            BreakerCmd::Status => {
                let overview = fetch_overview(dir, use_ipc, false, false, None).await?;
                let tier1: Vec<&AgentQuotaSnapshot> = overview
                    .snapshots
                    .iter()
                    .filter(|s| s.source_tier == QuotaSourceTier::OfficialCli)
                    .collect();
                if json {
                    println!("{}", serde_json::to_string_pretty(&tier1)?);
                } else {
                    if !overview.module_enabled {
                        println!("提示：可选子模块 agent_quota 尚未启用；以下为本机持久化护栏状态。");
                        let st = offline_service(dir)
                            .local_snapshots(false, RefreshTrigger::CachedOnly, None)
                            .await?
                            .0;
                        print_breaker_rows(&st);
                    } else {
                        print_breaker_rows(&overview.snapshots);
                    }
                }
            }
            BreakerCmd::Reset { provider } => {
                let cfg = if use_ipc {
                    runtime::ask(
                        dir,
                        Request::QuotaResetBreaker {
                            provider: provider.clone(),
                        },
                        pick_config,
                    )
                    .await?
                } else {
                    offline_service(dir).reset_breaker(&provider)?
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&cfg)?);
                } else {
                    println!("已手动解除 {provider} 熔断状态。如先前曾触发 403/429，请先确认官方客户端状态正常后再手动刷新。");
                }
            }
        },
        QuotaCmd::Guide { agent } => {
            let norm = agent.trim().to_ascii_lowercase();
            if norm != "claude" && norm != "claude-code" && norm != "claude_code" {
                anyhow::bail!("暂仅提供 claude 的只读 statusLine 配置指引（收到：{agent}）");
            }
            let guide = claude_setup_guide();
            if json {
                println!("{}", serde_json::to_string_pretty(&guide)?);
            } else {
                println!("Claude Code 只读配额快照配置指引");
                println!("说明：{}", guide.summary);
                println!("1. 目标配置文件：{}", guide.settings_path);
                println!("2. 快照输出路径：{}", guide.output_path);
                println!("\nsettings.json statusLine 片段：\n{}", guide.settings_snippet);
                println!("\nmacOS / Linux 一键配置命令：\n{}", guide.unix_command);
                println!("\nWindows PowerShell 一键配置命令：\n{}", guide.windows_command);
            }
        }
        QuotaCmd::Setup { agent } => {
            let norm = agent.trim().to_ascii_lowercase();
            if norm != "claude" && norm != "claude-code" && norm != "claude_code" {
                anyhow::bail!("暂仅支持一键配置 claude 的只读 statusLine 钩子（收到：{agent}）");
            }
            let report = if use_ipc {
                runtime::ask(dir, Request::QuotaInstallClaudeStatusline, pick_claude_install).await?
            } else {
                offline_service(dir).install_claude_statusline()?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("已完成 Claude Code statusLine 只读配额采集配置：");
                println!("- 配置文件：{}", report.settings_path);
                println!("- 封装脚本：{}", report.script_path);
                println!("- 快照输出：{}", report.output_path);
                if report.chained_existing {
                    println!("- 原有 statusLine 命令已无损备份并保留串联执行");
                }
                if report.already_configured {
                    println!("- 检测到已配置过同类封装脚本，已幂等刷新脚本文本");
                }
            }
        }
        QuotaCmd::Remote { cmd } => {
            let (device, action, desc) = match cmd {
                RemoteCmd::Enable { device } => (
                    device,
                    RemoteQuotaControlAction::EnableModule,
                    "已远程启用 agent_quota 模块",
                ),
                RemoteCmd::Allow { device, provider } => (
                    device,
                    RemoteQuotaControlAction::SetTier1Provider {
                        provider,
                        enabled: true,
                    },
                    "已远程授权 Tier-1 官方 CLI 探针并触发一次受限采集",
                ),
                RemoteCmd::Disallow { device, provider } => (
                    device,
                    RemoteQuotaControlAction::SetTier1Provider {
                        provider,
                        enabled: false,
                    },
                    "已远程关闭 Tier-1 官方 CLI 探针授权",
                ),
                RemoteCmd::Refresh { device, provider } => (
                    device,
                    RemoteQuotaControlAction::RefreshManual { provider },
                    "已完成远端受限手动刷新",
                ),
                RemoteCmd::BreakerReset { device, provider } => (
                    device,
                    RemoteQuotaControlAction::ResetBreaker { provider },
                    "已远程解除熔断器",
                ),
                RemoteCmd::SetupClaude { device } => (
                    device,
                    RemoteQuotaControlAction::InstallClaudeStatusline,
                    "已远程无损安装 Claude Code statusLine 采集钩子",
                ),
            };
            let res = runtime::ask(
                dir,
                Request::QuotaRemoteControl {
                    target: device.clone(),
                    action,
                },
                pick_remote_result,
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!("{desc}（目标：{device}）");
                if !res.refresh_outcome.skipped_reasons.is_empty() {
                    println!(
                        "护栏节流跳过：{}",
                        res.refresh_outcome.skipped_reasons.join(", ")
                    );
                }
                let now = now_unix_secs();
                for s in &res.snapshots {
                    println!(
                        "- {} ({}) | {} | {}",
                        s.agent_name,
                        s.agent_kind,
                        source_tier_label(s.source_tier),
                        availability_label(s.availability)
                    );
                    for w in &s.windows {
                        println!("    · {}", format_window(w, now));
                    }
                }
            }
        }
    }

    Ok(())
}

async fn fetch_overview(
    dir: &Path,
    use_ipc: bool,
    include_remote: bool,
    refresh: bool,
    provider: Option<String>,
) -> Result<QuotaOverview> {
    if use_ipc {
        return runtime::ask(
            dir,
            Request::QuotaOverview {
                include_remote,
                refresh,
                provider,
                trigger: if refresh {
                    RefreshTrigger::Manual
                } else {
                    RefreshTrigger::CachedOnly
                },
            },
            pick_overview,
        )
        .await;
    }

    let module_enabled = ModuleHost::open(dir).is_enabled(ModuleId::AgentQuota);
    if !module_enabled {
        return Ok(QuotaOverview::disabled(offline_service(dir).config()));
    }

    if include_remote {
        return runtime::ask(
            dir,
            Request::QuotaOverview {
                include_remote: true,
                refresh,
                provider,
                trigger: if refresh {
                    RefreshTrigger::Manual
                } else {
                    RefreshTrigger::CachedOnly
                },
            },
            pick_overview,
        )
        .await;
    }

    let svc = offline_service(dir);
    let (snapshots, config, refresh_outcome) = svc
        .local_snapshots(
            refresh,
            if refresh {
                RefreshTrigger::Manual
            } else {
                RefreshTrigger::CachedOnly
            },
            provider.as_deref(),
        )
        .await?;
    Ok(QuotaOverview {
        module_enabled: true,
        generated_at: now_unix_secs(),
        config,
        snapshots,
        peers: Vec::new(),
        refresh_outcome,
    })
}

async fn set_provider(
    dir: &Path,
    use_ipc: bool,
    provider: &str,
    enabled: bool,
) -> Result<AgentQuotaConfig> {
    if use_ipc {
        runtime::ask(
            dir,
            Request::QuotaSetProvider {
                provider: provider.to_string(),
                enabled,
            },
            pick_config,
        )
        .await
    } else {
        offline_service(dir).set_provider_enabled(provider, enabled)
    }
}

fn offline_service(dir: &Path) -> std::sync::Arc<AgentQuotaService> {
    let endpoint_id = if dir.join("identity.key").exists() {
        p2pcli_core::identity::load_or_create_key(dir)
            .map(|k| k.public().to_string())
            .unwrap_or_else(|_| "local".to_string())
    } else {
        "local".to_string()
    };
    AgentQuotaService::new(dir, endpoint_id, DeviceInfo::local(None))
}

fn pick_overview(reply: Reply) -> Option<QuotaOverview> {
    match reply {
        Reply::QuotaOverview { overview } => Some(overview),
        _ => None,
    }
}

fn pick_config(reply: Reply) -> Option<AgentQuotaConfig> {
    match reply {
        Reply::QuotaConfig { config } => Some(config),
        _ => None,
    }
}

fn pick_remote_result(reply: Reply) -> Option<RemoteQuotaControlResult> {
    match reply {
        Reply::QuotaRemoteControl { result } => Some(result),
        _ => None,
    }
}

fn pick_claude_install(reply: Reply) -> Option<ClaudeStatusLineInstallReport> {
    match reply {
        Reply::QuotaClaudeInstall { report } => Some(report),
        _ => None,
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn source_tier_label(tier: QuotaSourceTier) -> &'static str {
    match tier {
        QuotaSourceTier::PassiveFile => "本机静态文件・零风险",
        QuotaSourceTier::OfficialCli => "官方 CLI 手动探针",
    }
}

fn availability_label(avail: QuotaAvailability) -> &'static str {
    match avail {
        QuotaAvailability::Ok => "可用",
        QuotaAvailability::NoSnapshot => "暂无快照",
        QuotaAvailability::Expired => "已过重置时间",
        QuotaAvailability::UnsupportedPassive => "未知 / 不支持被动读取",
        QuotaAvailability::NotAuthorized => "未授权主动探针（默认关闭）",
        QuotaAvailability::CliNotFound => "未检测到官方 CLI",
        QuotaAvailability::NeedsLogin => "官方 CLI 尚未登录",
        QuotaAvailability::BreakerTripped => "已触发防封号熔断",
        QuotaAvailability::UnsupportedPlatform => "当前平台不支持 CLI 探针",
        QuotaAvailability::Error => "读取或探针失败",
    }
}

const RECENT_ACTIVITY_WINDOW_SECS: u64 = 7 * 86400;
const BUDGET_STALE_CUTOFF_SECS: u64 = 30 * 86400;
const LIVE_FRESH_WINDOW_SECS: u64 = 6 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CliSignalTier {
    LiveQuota = 0,
    RecentUsage = 1,
    StaleArchive = 2,
    Inactive = 3,
}

fn is_breaker_active(s: &AgentQuotaSnapshot, now: u64) -> bool {
    match &s.breaker_state {
        BreakerState::Tripped403 { .. } => true,
        BreakerState::Backoff429 { retry_after, .. } => *retry_after > now,
        BreakerState::Normal => false,
    }
}

fn budget_used_pct(used: Option<f64>, limit: Option<f64>, remaining: Option<f64>) -> Option<f64> {
    let lim = limit.filter(|v| v.is_finite() && *v > 0.0)?;
    if let Some(u) = used.filter(|v| v.is_finite()) {
        return Some(((u / lim) * 100.0).clamp(0.0, 100.0));
    }
    if let Some(r) = remaining.filter(|v| v.is_finite()) {
        return Some((((lim - r) / lim) * 100.0).clamp(0.0, 100.0));
    }
    None
}

fn classify_tier(s: &AgentQuotaSnapshot, now: u64) -> CliSignalTier {
    let has_active_windows = s.availability != QuotaAvailability::Expired
        && !s.windows.is_empty()
        && s.windows
            .iter()
            .any(|w| w.resets_at.is_none_or(|at| at > now));
    let has_active_budget = s.metrics.iter().any(|m| {
        m.kind == QuotaMetricKind::Budget && budget_used_pct(m.used, m.limit, m.remaining).is_some()
    }) && s
        .collected_at
        .is_none_or(|ts| now.saturating_sub(ts) <= BUDGET_STALE_CUTOFF_SECS);
    if has_active_windows || has_active_budget {
        return CliSignalTier::LiveQuota;
    }

    let has_usage = s
        .metrics
        .iter()
        .any(|m| matches!(m.kind, QuotaMetricKind::Usage | QuotaMetricKind::Budget));
    if has_usage {
        if let Some(ts) = s.collected_at
            && now.saturating_sub(ts) <= RECENT_ACTIVITY_WINDOW_SECS
        {
            return CliSignalTier::RecentUsage;
        }
        return CliSignalTier::StaleArchive;
    }

    if !s.metrics.is_empty() || s.availability == QuotaAvailability::Ok {
        return CliSignalTier::StaleArchive;
    }
    CliSignalTier::Inactive
}

fn max_used_percent_tenths(s: &AgentQuotaSnapshot) -> i64 {
    let mut peak: f64 = -1.0;
    for w in &s.windows {
        let p = w.used_percent.clamp(0.0, 100.0);
        if p > peak {
            peak = p;
        }
    }
    for m in &s.metrics {
        if m.kind == QuotaMetricKind::Budget
            && let Some(p) = budget_used_pct(m.used, m.limit, m.remaining)
            && p > peak
        {
            peak = p;
        }
    }
    if peak < 0.0 {
        -1
    } else {
        (peak * 10.0).round() as i64
    }
}

fn compare_snapshots_by_priority(
    a: &AgentQuotaSnapshot,
    b: &AgentQuotaSnapshot,
    now: u64,
) -> std::cmp::Ordering {
    let brk_a = is_breaker_active(a, now);
    let brk_b = is_breaker_active(b, now);
    if brk_a != brk_b {
        return brk_b.cmp(&brk_a);
    }

    let ta = classify_tier(a, now);
    let tb = classify_tier(b, now);
    if ta != tb {
        return ta.cmp(&tb);
    }

    let col_a = a.collected_at.unwrap_or(0);
    let col_b = b.collected_at.unwrap_or(0);
    match ta {
        CliSignalTier::LiveQuota => {
            let fresh_a = !a.stale || (col_a > 0 && now.saturating_sub(col_a) <= LIVE_FRESH_WINDOW_SECS);
            let fresh_b = !b.stale || (col_b > 0 && now.saturating_sub(col_b) <= LIVE_FRESH_WINDOW_SECS);
            if fresh_a != fresh_b {
                return fresh_b.cmp(&fresh_a);
            }
            let peak_a = max_used_percent_tenths(a);
            let peak_b = max_used_percent_tenths(b);
            if peak_a != peak_b {
                return peak_b.cmp(&peak_a);
            }
            if col_a != col_b {
                return col_b.cmp(&col_a);
            }
        }
        CliSignalTier::RecentUsage | CliSignalTier::StaleArchive => {
            if col_a != col_b {
                return col_b.cmp(&col_a);
            }
        }
        CliSignalTier::Inactive => {}
    }

    b.is_local
        .cmp(&a.is_local)
        .then_with(|| a.device_name.cmp(&b.device_name))
        .then_with(|| a.agent_kind.cmp(&b.agent_kind))
}

fn format_window(w: &QuotaWindowEntry, now: u64) -> String {
    let label = w
        .label
        .as_deref()
        .map(str::to_string)
        .unwrap_or_else(|| match w.minutes {
            300 => "5 小时".to_string(),
            10080 => "7 天".to_string(),
            m if m > 0 && m % 1440 == 0 => format!("{} 天", m / 1440),
            m if m > 0 && m % 60 == 0 => format!("{} 小时", m / 60),
            m => format!("{m} 分钟"),
        });
    let prefix = w
        .group
        .as_deref()
        .map(|g| format!("[{g}] "))
        .unwrap_or_default();
    let reset = w
        .resets_at
        .map(|ts| {
            if ts <= now {
                "已到重置点".to_string()
            } else {
                format!("{} 后重置", format_duration(ts - now))
            }
        })
        .unwrap_or_else(|| "重置时间未写明".to_string());
    let used = w.used_percent.clamp(0.0, 100.0);
    let rem = (100.0 - used).clamp(0.0, 100.0);
    format!("{prefix}{label}: 剩余 {rem:.1}%（已用 {used:.1}% · {reset}）")
}

fn format_duration(secs: u64) -> String {
    if secs < 60 {
        return format!("{secs} 秒");
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("{mins} 分钟");
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        return if rem_mins == 0 {
            format!("{hours} 小时")
        } else {
            format!("{hours} 小时 {rem_mins} 分钟")
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    format!("{days} 天 {rem_hours} 小时")
}

fn format_age_for_snapshot(s: &AgentQuotaSnapshot, now: u64) -> String {
    let is_live_probe = s.source_tier == QuotaSourceTier::OfficialCli || !s.windows.is_empty();
    match s.collected_at {
        Some(ts) => {
            let diff = now.saturating_sub(ts);
            if diff < 60 {
                if is_live_probe {
                    "刚刚刷新".to_string()
                } else {
                    "刚刚活跃".to_string()
                }
            } else if is_live_probe {
                format!("{}前刷新", format_duration(diff))
            } else {
                format!("最近活跃 {}前", format_duration(diff))
            }
        }
        None => "暂无记录".to_string(),
    }
}

fn print_overview(
    overview: &QuotaOverview,
    group_by: GroupBy,
    include_stale: bool,
    active_only: bool,
    total_archive_all: usize,
    total_inactive_all: usize,
) {
    if !overview.module_enabled {
        println!("可选子模块 agent_quota 尚未启用（关闭态下零扫描、零网络请求）。");
        println!("如需开启：p2pcli module enable agent_quota");
        return;
    }

    let now = now_unix_secs();
    if !overview.refresh_outcome.skipped_reasons.is_empty() {
        println!(
            "护栏节流跳过：{}",
            overview.refresh_outcome.skipped_reasons.join(", ")
        );
    }

    let mut live_cnt = 0usize;
    let mut recent_cnt = 0usize;
    let mut archive_cnt = 0usize;
    let mut inactive_cnt = 0usize;
    for s in &overview.snapshots {
        match classify_tier(s, now) {
            CliSignalTier::LiveQuota => live_cnt += 1,
            CliSignalTier::RecentUsage => recent_cnt += 1,
            CliSignalTier::StaleArchive => archive_cnt += 1,
            CliSignalTier::Inactive => inactive_cnt += 1,
        }
    }
    let summary_archive = archive_cnt.max(total_archive_all);
    let summary_inactive = inactive_cnt.max(total_inactive_all);
    println!(
        "配额摘要：实时限额/预算 {live_cnt} 项 · 近 7 天活跃 {recent_cnt} 项 · 历史归档(>7天) {summary_archive} 项 · 无数据 {summary_inactive} 项"
    );
    if active_only && !include_stale && total_archive_all > 0 && archive_cnt == 0 {
        println!(
            "（已隐藏 {total_archive_all} 项超过 7 天历史归档与 {total_inactive_all} 项无数据，追加 --include-stale 查看历史明细）"
        );
    }

    let fold_stale = !include_stale && (live_cnt + recent_cnt > 0);
    let mut groups: BTreeMap<String, Vec<&AgentQuotaSnapshot>> = BTreeMap::new();
    let mut folded_archives: Vec<&AgentQuotaSnapshot> = Vec::new();
    for snap in &overview.snapshots {
        if fold_stale
            && !is_breaker_active(snap, now)
            && classify_tier(snap, now) == CliSignalTier::StaleArchive
        {
            folded_archives.push(snap);
            continue;
        }
        let key = match group_by {
            GroupBy::Device => format!(
                "{}{} ({})",
                snap.device_name,
                if snap.is_local { " [本机]" } else { "" },
                &snap.endpoint_id[..8.min(snap.endpoint_id.len())]
            ),
            GroupBy::Agent => format!("{} ({})", snap.agent_name, snap.agent_kind),
        };
        groups.entry(key).or_default().push(snap);
    }

    let mut ordered_groups: Vec<(String, Vec<&AgentQuotaSnapshot>)> = groups
        .into_iter()
        .map(|(header, mut list)| {
            list.sort_by(|a, b| compare_snapshots_by_priority(a, b, now));
            (header, list)
        })
        .collect();

    // 组间也按最高信号项排序（实时配额 > 近 7 天活跃 > 历史归档 > 无数据），不再按字母序盲排
    ordered_groups.sort_by(|(ha, la), (hb, lb)| {
        match (la.first(), lb.first()) {
            (Some(a), Some(b)) => {
                compare_snapshots_by_priority(a, b, now).then_with(|| ha.cmp(hb))
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => ha.cmp(hb),
        }
    });

    for (header, list) in ordered_groups {
        println!("\n=== {header} ===");
        for s in list {
            let subject = match group_by {
                GroupBy::Device => format!("{} ({})", s.agent_name, s.agent_kind),
                GroupBy::Agent => format!(
                    "{}{}",
                    s.device_name,
                    if s.is_local { " [本机]" } else { "" }
                ),
            };
            let tier_tag = match classify_tier(s, now) {
                CliSignalTier::LiveQuota => " [实时配额]",
                CliSignalTier::RecentUsage => " [近7天活跃]",
                CliSignalTier::StaleArchive => " [历史归档]",
                CliSignalTier::Inactive => "",
            };
            let plan_tag = s
                .plan_summary
                .as_deref()
                .map(|p| format!(" · {p}"))
                .unwrap_or_default();
            println!(
                "- {subject} | {} | {}{}{} | {}",
                source_tier_label(s.source_tier),
                availability_label(s.availability),
                tier_tag,
                plan_tag,
                format_age_for_snapshot(s, now)
            );
            for w in &s.windows {
                println!("    · {}", format_window(w, now));
            }
            for m in &s.metrics {
                let grp = m
                    .group
                    .as_deref()
                    .map(|g| format!("[{g}] "))
                    .unwrap_or_default();
                let val = m
                    .display_value
                    .clone()
                    .or_else(|| m.used.map(|u| format!("{u:.2} {}", m.unit)))
                    .unwrap_or_else(|| "-".to_string());
                let period = m
                    .period
                    .as_deref()
                    .map(|p| format!(" ({p})"))
                    .unwrap_or_default();
                println!("    · {grp}{}: {val}{period}", m.label);
            }
            if !s.active_models.is_empty() {
                println!("    · 模型：{}", s.active_models.join(", "));
            }
            match &s.breaker_state {
                BreakerState::Tripped403 { reason_code, .. } => {
                    println!(
                        "    ! 403/ToS 已永久熔断（{reason_code}），零自动重试。请检查账号状态后执行 `p2pcli quota breaker reset {}`",
                        s.agent_kind
                    );
                }
                BreakerState::Backoff429 {
                    retry_after,
                    tier_secs,
                    ..
                } if *retry_after > now => {
                    println!(
                        "    ! 429 限流退避中（档位 {}，{} 后可手动重试）",
                        format_duration(*tier_secs),
                        format_duration(*retry_after - now)
                    );
                }
                _ => {}
            }
            if let Some(until) = s.cooldown_until.filter(|&u| u > now) {
                println!("    · 冷却锁定剩余：{}", format_duration(until - now));
            }
        }
    }

    if !folded_archives.is_empty() {
        folded_archives.sort_by(|a, b| compare_snapshots_by_priority(a, b, now));
        let preview: Vec<String> = folded_archives
            .iter()
            .take(6)
            .map(|s| {
                format!(
                    "{}@{}({})",
                    s.agent_name,
                    s.device_name,
                    format_age_for_snapshot(s, now)
                )
            })
            .collect();
        let more = if folded_archives.len() > 6 {
            format!(" 等共 {} 项", folded_archives.len())
        } else {
            String::new()
        };
        println!(
            "\n[已折叠 {} 项超过 7 天未活跃的历史归档，追加 --include-stale 查看明细]：{}{}",
            folded_archives.len(),
            preview.join(" · "),
            more
        );
    }

    if !overview.peers.is_empty() {
        println!("\n=== 远端设备探测状态 ===");
        for p in &overview.peers {
            let ver_tag = p
                .remote_version
                .as_deref()
                .map(|v| format!(" · v{v}"))
                .unwrap_or_default();
            let state_text = match p.state {
                RemotePeerQuotaProbeState::Ok => format!("已返回 {} 条快照", p.snapshot_count),
                RemotePeerQuotaProbeState::ModuleDisabled => {
                    if p.can_remote_manage {
                        format!(
                            "对方未启用 agent_quota 模块（可运行 `p2pcli quota remote enable \"{}\"` 远程开启）",
                            p.device_name
                        )
                    } else {
                        "对方未启用 agent_quota 模块（可在对方机器执行 `p2pcli module enable agent_quota`）".to_string()
                    }
                }
                RemotePeerQuotaProbeState::OldVersionOrUnsupported => {
                    if p.remote_version.is_some() {
                        "对方未启用 agent_quota 模块或版本尚不支持远程开启（请更新至最新 Canary）".to_string()
                    } else {
                        "对方版本过旧（尚无可选子模块），请在对方设备更新至最新 Canary 后自动接入".to_string()
                    }
                }
                RemotePeerQuotaProbeState::NotPaired => "未配对（不返回详情）".to_string(),
                RemotePeerQuotaProbeState::Offline => "离线或不可达".to_string(),
                RemotePeerQuotaProbeState::Error => "探测出错".to_string(),
            };
            println!("- {} ({}{}) : {state_text}", p.device_name, p.platform, ver_tag);
        }
    }
}

fn print_config(cfg: &AgentQuotaConfig) {
    println!("Agent 配额护栏配置：");
    println!(
        "- 低频前景自动刷新：{}（间隔 {} 分钟，最低强制 {} 分钟 + 0～180s 抖动）",
        if cfg.auto_refresh_enabled { "已开启" } else { "已关闭（默认手动刷新）" },
        cfg.effective_interval_secs() / 60,
        cfg.min_cooldown_secs / 60
    );
    for (kind, p) in &cfg.tier1_providers {
        println!(
            "- Tier-1 官方 CLI 探针 [{kind}]：{}",
            if p.enabled { "已显式授权" } else { "未授权（默认关闭）" }
        );
    }
}

fn print_breaker_rows(snapshots: &[AgentQuotaSnapshot]) {
    let now = now_unix_secs();
    for s in snapshots
        .iter()
        .filter(|s| s.source_tier == QuotaSourceTier::OfficialCli)
    {
        let status = match &s.breaker_state {
            BreakerState::Normal => "正常".to_string(),
            BreakerState::Tripped403 { reason_code, .. } => {
                format!("403 永久熔断（{reason_code}，需手动 reset）")
            }
            BreakerState::Backoff429 {
                retry_after,
                consecutive_hits,
                tier_secs,
                ..
            } => {
                if *retry_after > now {
                    format!(
                        "429 退避中（第 {consecutive_hits} 次，档位 {}，剩余 {}）",
                        format_duration(*tier_secs),
                        format_duration(*retry_after - now)
                    )
                } else {
                    "429 退避窗已结束（等待下次手动刷新）".to_string()
                }
            }
        };
        let cd = s
            .cooldown_until
            .filter(|&u| u > now)
            .map(|u| format!(" · 冷却剩余 {}", format_duration(u - now)))
            .unwrap_or_default();
        println!("- {} ({})：{status}{cd}", s.agent_name, s.agent_kind);
    }
}
