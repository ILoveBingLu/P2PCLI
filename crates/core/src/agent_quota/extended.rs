//! 扩展多 Runtime 被动配额与用量采集器（Tier-0 严格只读，零外网、零凭据）。
//!
//! 打破仅限 5h / 7d 百分比窗口的单一范式，支持：
//! - Claude Code：补充扫描本机近期会话 JSONL 与 `stats-cache.json` 的 Token / 成本 / 模型统计（兼容无头 `-p` 场景）
//! - Codex：在 API Key / 中转模式（无订阅 `rate_limits` 窗口）下补充提取会话日志 `total_token_usage`
//! - CodeBuddy：`~/.codebuddy/projects/*/*.jsonl` 的 `providerData.rawUsage` Token / 轮次 / 模型统计
//! - Oh-My-Pi (OMP)：`~/.omp/agent/agent.db`（仅只读 `usage_history` / `client_usage` / `model_perf`）、`sessions/**/*.jsonl` 与 `models.yml` 提供方白名单
//! - Kiro：`~/.kiro/sessions/**/messages.jsonl` 的 `usage_summary` Credits 积分累计与 `session.json` 模型信息
//! - OpenCode：`opencode.db`（只读受限查询最新 2000 条）的 Token / Cost / Provider 统计
//! - CC-Switch：`~/.cc-switch/cc-switch.db`（严格白名单只读非敏感列）的当前激活路由、日/月 USD 预算进度条与汇总消耗
//! - Cursor：检测本机安装与可选显式只读缓存 `~/.cursor/p2pcli-usage.json`

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, types::ValueRef};

use crate::agent_quota::passive::{
    PASSIVE_STALE_AFTER_SECS, parse_json_timestamp, parse_rfc3339_secs,
};
use crate::agent_quota::{
    AgentQuotaSnapshot, BreakerState, QuotaAvailability, QuotaMetricEntry, QuotaMetricKind,
    QuotaSourceTier, QuotaWindowEntry, display_name_for_kind, round_percent,
};

const SECS_24H: u64 = 24 * 3600;
const SECS_7D: u64 = 7 * 86400;
const SECS_30D: u64 = 30 * 86400;
const EXT_TAIL_BYTES: u64 = 512 * 1024;
const EXT_MAX_FILES: usize = 60;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 250;

pub fn format_compact_tokens(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn format_usd(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        "$0.00".to_string()
    } else if v < 0.01 {
        format!("${v:.4}")
    } else {
        format!("${v:.2}")
    }
}

pub fn format_credits(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        "0 credits".to_string()
    } else if v >= 100.0 {
        format!("{v:.1} credits")
    } else {
        format!("{v:.2} credits")
    }
}

fn round_two(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    (v * 100.0).round() / 100.0
}

fn open_sqlite_readonly(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS));
    Some(conn)
}

fn sqlite_val_f64(val: ValueRef<'_>) -> f64 {
    match val {
        ValueRef::Real(f) if f.is_finite() => f,
        ValueRef::Integer(i) => i as f64,
        ValueRef::Text(b) => std::str::from_utf8(b)
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .filter(|f| f.is_finite())
            .unwrap_or(0.0),
        _ => 0.0,
    }
}

fn sqlite_val_opt_f64(val: ValueRef<'_>) -> Option<f64> {
    match val {
        ValueRef::Null => None,
        other => {
            let v = sqlite_val_f64(other);
            (v > 0.0).then_some(v)
        }
    }
}

fn modified_secs(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn tail_file(path: &Path, bytes: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(bytes))).ok()?;
    let mut buf = Vec::new();
    f.take(bytes).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn collect_recent_files_by_ext(
    root: &Path,
    ext: &str,
    max_depth: usize,
    max_files: usize,
) -> Vec<(u64, PathBuf)> {
    fn walk(
        dir: &Path,
        ext: &str,
        depth: usize,
        max_depth: usize,
        out: &mut Vec<(u64, PathBuf)>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                if depth < max_depth {
                    walk(&path, ext, depth + 1, max_depth, out);
                }
            } else if ft.is_file()
                && path.extension().and_then(|e| e.to_str()) == Some(ext)
            {
                out.push((modified_secs(&path), path));
            }
        }
    }

    if !root.is_dir() {
        return Vec::new();
    }
    let mut files = Vec::new();
    walk(root, ext, 0, max_depth, &mut files);
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    files.truncate(max_files);
    files
}

fn top_models(counts: &BTreeMap<String, u64>, limit: usize) -> Vec<String> {
    let mut list: Vec<(&String, &u64)> = counts.iter().collect();
    list.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    list.into_iter()
        .take(limit)
        .map(|(m, _)| m.clone())
        .collect()
}

fn make_passive_snapshot(
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    agent_kind: &str,
    availability: QuotaAvailability,
    windows: Vec<QuotaWindowEntry>,
    metrics: Vec<QuotaMetricEntry>,
    plan_summary: Option<String>,
    active_models: Vec<String>,
    collected_at: Option<u64>,
    stale: bool,
    last_error_code: Option<String>,
) -> AgentQuotaSnapshot {
    AgentQuotaSnapshot {
        endpoint_id: endpoint_id.to_string(),
        device_name: device_name.to_string(),
        platform: platform.to_string(),
        agent_kind: agent_kind.to_string(),
        agent_name: display_name_for_kind(agent_kind).to_string(),
        windows,
        metrics,
        plan_summary,
        active_models,
        source_tier: QuotaSourceTier::PassiveFile,
        availability,
        collected_at,
        stale,
        breaker_state: BreakerState::Normal,
        cooldown_until: None,
        tier1_authorized: false,
        last_error_code,
        is_local: true,
    }
}

/// 补充 Claude Code 本机 JSONL 会话日志与 `stats-cache.json` 的用量指标。
/// 在无头 `-p` 场景或尚未产生交互式 `statusLine` 快照时，也能呈现出真实的 Token / 会话活跃与模型分布。
pub fn enrich_claude_snapshot(
    snap: &mut AgentQuotaSnapshot,
    claude_dir: &Path,
    now: u64,
) {
    let projects_dir = claude_dir.join("projects");
    let files = collect_recent_files_by_ext(&projects_dir, "jsonl", 2, EXT_MAX_FILES);

    let mut tokens_7d: u64 = 0;
    let mut tokens_30d: u64 = 0;
    let mut in_30d: u64 = 0;
    let mut out_30d: u64 = 0;
    let mut cache_30d: u64 = 0;
    let mut cost_30d: f64 = 0.0;
    let mut turns_30d: u64 = 0;
    let mut latest_ts: u64 = 0;
    let mut models: BTreeMap<String, u64> = BTreeMap::new();

    for (mtime, path) in &files {
        let Some(text) = tail_file(path, EXT_TAIL_BYTES) else {
            continue;
        };
        let mut file_latest_cost: f64 = 0.0;
        let mut file_latest_ts: u64 = *mtime;
        for line in text.lines() {
            if !line.contains("\"usage\"") && !line.contains("\"totalCostUSD\"") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let ts = v
                .get("timestamp")
                .and_then(parse_json_timestamp)
                .unwrap_or(*mtime);
            if ts > file_latest_ts {
                file_latest_ts = ts;
            }
            if let Some(c) = v.get("totalCostUSD").and_then(|x| x.as_f64())
                && c.is_finite()
                && c > file_latest_cost
            {
                file_latest_cost = c;
            }
            if let Some(msg) = v.get("message").and_then(|m| m.as_object())
                && let Some(usage) = msg.get("usage").and_then(|u| u.as_object())
            {
                let it = usage
                    .get("input_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let ot = usage
                    .get("output_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let cr = usage
                    .get("cache_read_input_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let cw = usage
                    .get("cache_creation_input_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let total = it.saturating_add(ot).saturating_add(cr).saturating_add(cw);
                if total == 0 {
                    continue;
                }
                if ts > latest_ts {
                    latest_ts = ts;
                }
                let age = now.saturating_sub(ts);
                if age <= SECS_30D || latest_ts == ts {
                    tokens_30d = tokens_30d.saturating_add(total);
                    in_30d = in_30d.saturating_add(it);
                    out_30d = out_30d.saturating_add(ot);
                    cache_30d = cache_30d.saturating_add(cr).saturating_add(cw);
                    turns_30d = turns_30d.saturating_add(1);
                    if age <= SECS_7D {
                        tokens_7d = tokens_7d.saturating_add(total);
                    }
                    if let Some(m) = msg
                        .get("model")
                        .and_then(|x| x.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != "<synthetic>")
                    {
                        *models.entry(m.to_string()).or_default() += 1;
                    }
                }
            }
        }
        if file_latest_cost > 0.0 && now.saturating_sub(file_latest_ts) <= SECS_30D {
            cost_30d += file_latest_cost;
            if file_latest_ts > latest_ts {
                latest_ts = file_latest_ts;
            }
        }
    }

    // 补充读取 ~/.claude/stats-cache.json 的历史活动摘要（若有）
    let mut cache_sessions: u64 = 0;
    let mut cache_messages: u64 = 0;
    let mut cache_last_date: Option<String> = None;
    let stats_path = claude_dir.join("stats-cache.json");
    if let Ok(bytes) = std::fs::read(&stats_path)
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
    {
        cache_last_date = v
            .get("lastComputedDate")
            .and_then(|x| x.as_str())
            .map(str::to_string);
        if let Some(arr) = v.get("dailyActivity").and_then(|x| x.as_array()) {
            for item in arr.iter().rev().take(30) {
                cache_sessions += item
                    .get("sessionCount")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                cache_messages += item
                    .get("messageCount")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
            }
        }
    }

    let mut metrics = Vec::new();
    if tokens_7d > 0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近 7 天 Token".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "tokens".to_string(),
            used: Some(tokens_7d as f64),
            limit: None,
            remaining: None,
            display_value: Some(format!("{} tokens", format_compact_tokens(tokens_7d))),
            period: Some("近 7 天".to_string()),
            resets_at: None,
        });
    }
    if tokens_30d > 0 {
        let is_historical = latest_ts > 0 && now.saturating_sub(latest_ts) > SECS_30D;
        metrics.push(QuotaMetricEntry {
            group: None,
            label: if is_historical {
                "历史会话 Token".to_string()
            } else {
                "近期会话 Token".to_string()
            },
            kind: QuotaMetricKind::Usage,
            unit: "tokens".to_string(),
            used: Some(tokens_30d as f64),
            limit: None,
            remaining: None,
            display_value: Some(format!(
                "{}（入 {} / 出 {} / 缓存 {}）",
                format_compact_tokens(tokens_30d),
                format_compact_tokens(in_30d),
                format_compact_tokens(out_30d),
                format_compact_tokens(cache_30d),
            )),
            period: Some(format!("{turns_30d} 轮")),
            resets_at: None,
        });
    }
    if cost_30d > 0.0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近期记录成本".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "usd".to_string(),
            used: Some(round_two(cost_30d)),
            limit: None,
            remaining: None,
            display_value: Some(format_usd(cost_30d)),
            period: Some("近 30 天".to_string()),
            resets_at: None,
        });
    }
    if metrics.is_empty() && cache_messages > 0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "历史活动缓存".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "requests".to_string(),
            used: Some(cache_messages as f64),
            limit: None,
            remaining: None,
            display_value: Some(format!("{cache_messages} 条消息 · {cache_sessions} 会话")),
            period: cache_last_date.map(|d| format!("截至 {d}")),
            resets_at: None,
        });
    }

    if !metrics.is_empty() {
        snap.metrics.extend(metrics);
        snap.active_models = top_models(&models, 5);
        if snap.windows.is_empty() && snap.availability != QuotaAvailability::Ok {
            snap.availability = QuotaAvailability::Ok;
            if snap.collected_at.is_none() {
                snap.collected_at = if latest_ts > 0 {
                    Some(latest_ts)
                } else {
                    let m = modified_secs(&stats_path);
                    (m > 0).then_some(m)
                };
            }
            snap.stale = snap
                .collected_at
                .is_none_or(|ts| now.saturating_sub(ts) > PASSIVE_STALE_AFTER_SECS);
            snap.plan_summary = Some("本机活动统计（未产生交互式 statusLine 5h/7d 窗口）".to_string());
        } else if snap.plan_summary.is_none() && !snap.windows.is_empty() {
            snap.plan_summary = Some("Claude 订阅窗口 + 本机会话统计".to_string());
        }
    }
}

/// 补充 Codex 会话日志中的 `total_token_usage`（兼容 API Key / 第三方中转模式无 `rate_limits` 窗口场景）。
pub fn enrich_codex_snapshot(
    snap: &mut AgentQuotaSnapshot,
    sessions_dir: &Path,
    now: u64,
) {
    let mut files = collect_recent_files_by_ext(sessions_dir, "jsonl", 4, EXT_MAX_FILES);
    if files.len() < EXT_MAX_FILES
        && let Some(archived) = sessions_dir.parent().map(|p| p.join("archived_sessions"))
    {
        let extra = collect_recent_files_by_ext(&archived, "jsonl", 2, EXT_MAX_FILES - files.len());
        files.extend(extra);
        files.sort_by(|a, b| b.0.cmp(&a.0));
        files.truncate(EXT_MAX_FILES);
    }
    if files.is_empty() {
        return;
    }

    let mut total_tokens: u64 = 0;
    let mut input_tokens: u64 = 0;
    let mut output_tokens: u64 = 0;
    let mut cached_tokens: u64 = 0;
    let mut sessions_with_usage: u64 = 0;
    let mut latest_ts: u64 = 0;
    let mut plan_type: Option<String> = None;

    for (mtime, path) in &files {
        let Some(text) = tail_file(path, EXT_TAIL_BYTES) else {
            continue;
        };
        let found = text.lines().rev().find_map(|line| {
            if !line.contains("total_token_usage") && !line.contains("token_count") {
                return None;
            }
            let v: serde_json::Value = serde_json::from_str(line).ok()?;
            let payload = v.get("payload").unwrap_or(&v);
            let usage = payload
                .pointer("/info/total_token_usage")
                .or_else(|| payload.get("total_token_usage"))
                .and_then(|u| u.as_object())?;
            let it = usage.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            let ot = usage.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            let ct = usage
                .get("cached_input_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let tt = usage
                .get("total_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or_else(|| it.saturating_add(ot));
            if tt == 0 {
                return None;
            }
            let ts = v
                .get("timestamp")
                .and_then(parse_json_timestamp)
                .unwrap_or(*mtime);
            let pt = payload
                .pointer("/rate_limits/plan_type")
                .and_then(|x| x.as_str())
                .map(str::to_string);
            Some((ts, it, ot, ct, tt, pt))
        });

        if let Some((ts, it, ot, ct, tt, pt)) = found {
            if ts > latest_ts {
                latest_ts = ts;
            }
            if plan_type.is_none() && pt.is_some() {
                plan_type = pt;
            }
            total_tokens = total_tokens.saturating_add(tt);
            input_tokens = input_tokens.saturating_add(it);
            output_tokens = output_tokens.saturating_add(ot);
            cached_tokens = cached_tokens.saturating_add(ct);
            sessions_with_usage += 1;
        }
    }

    if total_tokens == 0 {
        return;
    }

    let codex_historical = latest_ts > 0 && now.saturating_sub(latest_ts) > SECS_30D;
    snap.metrics.push(QuotaMetricEntry {
        group: None,
        label: if codex_historical {
            "历史会话 Token".to_string()
        } else {
            "近期会话 Token".to_string()
        },
        kind: QuotaMetricKind::Usage,
        unit: "tokens".to_string(),
        used: Some(total_tokens as f64),
        limit: None,
        remaining: None,
        display_value: Some(format!(
            "{}（入 {} / 出 {} / 缓存 {}）",
            format_compact_tokens(total_tokens),
            format_compact_tokens(input_tokens),
            format_compact_tokens(output_tokens),
            format_compact_tokens(cached_tokens),
        )),
        period: Some(format!("最近 {sessions_with_usage} 个会话")),
        resets_at: None,
    });

    if snap.windows.is_empty() && snap.availability != QuotaAvailability::Ok {
        snap.availability = QuotaAvailability::Ok;
        snap.collected_at = (latest_ts > 0).then_some(latest_ts);
        snap.stale = latest_ts == 0 || now.saturating_sub(latest_ts) > PASSIVE_STALE_AFTER_SECS;
        snap.plan_summary = Some(
            plan_type
                .map(|p| format!("Codex · {p}（按 Token 计量）"))
                .unwrap_or_else(|| "API Key / 中转模式（按 Token 计量）".to_string()),
        );
    } else if snap.plan_summary.is_none() {
        snap.plan_summary = plan_type.map(|p| format!("Codex · {p}"));
    }
}

/// 采集扩展 Runtime（CodeBuddy / OMP / Kiro / OpenCode / CC-Switch / Cursor）的本机只读快照。
/// 仅当目标机器实际存在该 Runtime 目录/数据文件时才输出对应卡片，避免空卡噪声。
pub fn collect_extended_runtime_snapshots(
    home: &Path,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> Vec<AgentQuotaSnapshot> {
    let mut out = Vec::new();
    if let Some(s) = collect_codebuddy_snapshot(home, endpoint_id, device_name, platform, now) {
        out.push(s);
    }
    if let Some(s) = collect_omp_snapshot(home, endpoint_id, device_name, platform, now) {
        out.push(s);
    }
    if let Some(s) = collect_kiro_snapshot(home, endpoint_id, device_name, platform, now) {
        out.push(s);
    }
    if let Some(s) = collect_opencode_snapshot(home, endpoint_id, device_name, platform, now) {
        out.push(s);
    }
    if let Some(s) = collect_cc_switch_snapshot(home, endpoint_id, device_name, platform, now) {
        out.push(s);
    }
    if let Some(s) = collect_cursor_snapshot(home, endpoint_id, device_name, platform, now) {
        out.push(s);
    }
    out
}

/// CodeBuddy：`~/.codebuddy/projects/*/*.jsonl`（`providerData.rawUsage`）+ 非敏感 `settings.json` 默认模型。
pub fn collect_codebuddy_snapshot(
    home: &Path,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> Option<AgentQuotaSnapshot> {
    let root = home.join(".codebuddy");
    if !root.is_dir() {
        return None;
    }

    let default_model = std::fs::read(root.join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("model").and_then(|m| m.as_str()).map(str::to_string));

    let files = collect_recent_files_by_ext(&root.join("projects"), "jsonl", 2, EXT_MAX_FILES);

    let mut tokens_24h: u64 = 0;
    let mut tokens_7d: u64 = 0;
    let mut tokens_all: u64 = 0;
    let mut prompt_all: u64 = 0;
    let mut completion_all: u64 = 0;
    let mut steps_all: u64 = 0;
    let mut latest_ts: u64 = 0;
    let mut models: BTreeMap<String, u64> = BTreeMap::new();
    let mut model_tokens: BTreeMap<String, u64> = BTreeMap::new();

    for (mtime, path) in &files {
        let Some(text) = tail_file(path, EXT_TAIL_BYTES) else {
            continue;
        };
        for line in text.lines() {
            if !line.contains("rawUsage") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(pd) = v.get("providerData").and_then(|p| p.as_object()) else {
                continue;
            };
            let Some(ru) = pd.get("rawUsage").and_then(|u| u.as_object()) else {
                continue;
            };
            let pt = ru
                .get("prompt_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let ct = ru
                .get("completion_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let tt = ru
                .get("total_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or_else(|| pt.saturating_add(ct));
            if tt == 0 {
                continue;
            }
            let ts = v
                .get("timestamp")
                .and_then(parse_json_timestamp)
                .unwrap_or(*mtime);
            if ts > latest_ts {
                latest_ts = ts;
            }
            let age = now.saturating_sub(ts);
            if age <= SECS_24H {
                tokens_24h = tokens_24h.saturating_add(tt);
            }
            if age <= SECS_7D {
                tokens_7d = tokens_7d.saturating_add(tt);
            }
            tokens_all = tokens_all.saturating_add(tt);
            prompt_all = prompt_all.saturating_add(pt);
            completion_all = completion_all.saturating_add(ct);
            steps_all = steps_all.saturating_add(1);

            if let Some(m) = pd
                .get("requestModelName")
                .or_else(|| pd.get("model"))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *models.entry(m.to_string()).or_default() += 1;
                *model_tokens.entry(m.to_string()).or_default() += tt;
            }
        }
    }

    let mut metrics = Vec::new();
    if tokens_24h > 0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近 24 小时 Token".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "tokens".to_string(),
            used: Some(tokens_24h as f64),
            limit: None,
            remaining: None,
            display_value: Some(format!("{} tokens", format_compact_tokens(tokens_24h))),
            period: Some("24 小时".to_string()),
            resets_at: None,
        });
    }
    if tokens_7d > 0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近 7 天 Token".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "tokens".to_string(),
            used: Some(tokens_7d as f64),
            limit: None,
            remaining: None,
            display_value: Some(format!("{} tokens", format_compact_tokens(tokens_7d))),
            period: Some("7 天".to_string()),
            resets_at: None,
        });
    }
    if tokens_all > 0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近期累计 Token".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "tokens".to_string(),
            used: Some(tokens_all as f64),
            limit: None,
            remaining: None,
            display_value: Some(format!(
                "{}（入 {} / 出 {} · {} 次请求）",
                format_compact_tokens(tokens_all),
                format_compact_tokens(prompt_all),
                format_compact_tokens(completion_all),
                steps_all
            )),
            period: Some(format!("最近 {} 个会话", files.len())),
            resets_at: None,
        });
    }

    let mut top_model_toks: Vec<(&String, &u64)> = model_tokens.iter().collect();
    top_model_toks.sort_by(|a, b| b.1.cmp(a.1));
    for (model_name, toks) in top_model_toks.into_iter().take(3) {
        metrics.push(QuotaMetricEntry {
            group: Some("按模型分布".to_string()),
            label: model_name.clone(),
            kind: QuotaMetricKind::Usage,
            unit: "tokens".to_string(),
            used: Some(*toks as f64),
            limit: None,
            remaining: None,
            display_value: Some(format!("{} tokens", format_compact_tokens(*toks))),
            period: None,
            resets_at: None,
        });
    }

    let mut active_models = top_models(&models, 5);
    if active_models.is_empty()
        && let Some(dm) = default_model.clone()
    {
        active_models.push(dm);
    }

    if metrics.is_empty() {
        return Some(make_passive_snapshot(
            endpoint_id,
            device_name,
            platform,
            "codebuddy",
            QuotaAvailability::NoSnapshot,
            Vec::new(),
            Vec::new(),
            default_model.map(|m| format!("默认模型：{m}")),
            active_models,
            None,
            false,
            Some("codebuddy_no_usage_logs".to_string()),
        ));
    }

    let plan_summary = Some(
        default_model
            .map(|m| format!("CodeBuddy / WorkBuddy · 默认 {m}"))
            .unwrap_or_else(|| "CodeBuddy / WorkBuddy（按模型 Token 计量）".to_string()),
    );
    let stale = latest_ts == 0 || now.saturating_sub(latest_ts) > PASSIVE_STALE_AFTER_SECS;

    Some(make_passive_snapshot(
        endpoint_id,
        device_name,
        platform,
        "codebuddy",
        QuotaAvailability::Ok,
        Vec::new(),
        metrics,
        plan_summary,
        active_models,
        (latest_ts > 0).then_some(latest_ts),
        stale,
        None,
    ))
}

/// 安全白名单解析 `~/.omp/agent/models.yml`：仅提取 provider 名称与 `- id:` 模型名，绝不读取任何凭据字段。
fn parse_omp_models_yml_names(path: &Path) -> (Vec<String>, Vec<String>) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (Vec::new(), Vec::new());
    };
    let mut providers = Vec::new();
    let mut models = Vec::new();
    let mut in_providers = false;
    let mut current_provider = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        if indent == 0 {
            in_providers = trimmed == "providers:";
            current_provider.clear();
            continue;
        }
        if !in_providers {
            continue;
        }
        if indent == 2 && let Some(name) = trimmed.strip_suffix(':') {
            let clean = name.trim();
            if !clean.is_empty() && clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                current_provider = clean.to_string();
                providers.push(current_provider.clone());
            }
        } else if let Some(rest) = trimmed.strip_prefix("- id:") {
            let model_id = rest.trim().trim_matches('"').trim_matches('\'');
            if !model_id.is_empty() {
                let full = if current_provider.is_empty() {
                    model_id.to_string()
                } else {
                    format!("{current_provider}/{model_id}")
                };
                if models.len() < 12 {
                    models.push(full);
                }
            }
        }
    }
    (providers, models)
}

/// Oh-My-Pi (OMP)：只读 `agent.db`（`usage_history`、`client_usage`、`model_perf`）、`sessions/**/*.jsonl` 与 `models.yml`。
pub fn collect_omp_snapshot(
    home: &Path,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> Option<AgentQuotaSnapshot> {
    let agent_dir = home.join(".omp").join("agent");
    if !agent_dir.is_dir() {
        return None;
    }

    let mut windows = Vec::new();
    let mut metrics = Vec::new();
    let mut active_models_set: BTreeSet<String> = BTreeSet::new();
    let mut latest_ts: u64 = 0;

    let (configured_providers, yml_models) =
        parse_omp_models_yml_names(&agent_dir.join("models.yml"));

    // 1. 只读 agent.db 的非凭据用量与性能表（绝不查询 auth_credentials）
    if let Some(conn) = open_sqlite_readonly(&agent_dir.join("agent.db")) {
        // 1a. usage_history（若 OMP 记录了厂商限额窗口，直接映射为百分比窗口）
        if let Ok(mut stmt) = conn.prepare(
            "SELECT recorded_at, provider, label, window_label, used_fraction, resets_at \
             FROM usage_history ORDER BY recorded_at DESC LIMIT 32",
        ) && let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0).unwrap_or(0) as u64,
                row.get::<_, String>(1).unwrap_or_default(),
                row.get::<_, String>(2).unwrap_or_default(),
                row.get::<_, String>(3).unwrap_or_default(),
                row.get::<_, f64>(4).unwrap_or(0.0),
                row.get::<_, Option<i64>>(5).ok().flatten().map(|x| x as u64),
            ))
        }) {
            let mut seen_keys = BTreeSet::new();
            for item in rows.flatten() {
                let (rec_at, prov, label, win_label, used_frac, resets_at) = item;
                let rec_secs = if rec_at >= 1_000_000_000_000 {
                    rec_at / 1000
                } else {
                    rec_at
                };
                let reset_secs = resets_at.map(|r| {
                    if r >= 1_000_000_000_000 {
                        r / 1000
                    } else {
                        r
                    }
                });
                if reset_secs.is_some_and(|r| r <= now) {
                    continue;
                }
                let dedup = format!("{prov}:{win_label}:{label}");
                if !seen_keys.insert(dedup) {
                    continue;
                }
                if rec_secs > latest_ts {
                    latest_ts = rec_secs;
                }
                let low = win_label.to_ascii_lowercase();
                let mins = if low.contains("5h") || low.contains("5 hour") {
                    300
                } else if low.contains("7d") || low.contains("week") {
                    10080
                } else if low.contains("day") || low.contains("24h") {
                    1440
                } else if low.contains("month") || low.contains("30d") {
                    43200
                } else {
                    0
                };
                let used_pct = if used_frac <= 1.0 {
                    round_percent(used_frac * 100.0)
                } else {
                    round_percent(used_frac)
                };
                windows.push(QuotaWindowEntry {
                    group: (!prov.is_empty()).then_some(prov),
                    label: Some(if !win_label.is_empty() {
                        win_label
                    } else if !label.is_empty() {
                        label
                    } else {
                        "配额窗口".to_string()
                    }),
                    minutes: mins,
                    used_percent: used_pct,
                    resets_at: reset_secs,
                });
            }
        }

        // 1b. model_perf（即使 sessions 已清理，也能看到真实吞吐与调用样本，如自托管 Colab Qwen4 / Zhipu）
        if let Ok(mut stmt) = conn.prepare(
            "SELECT model_key, samples, output_tokens, updated_at \
             FROM model_perf ORDER BY updated_at DESC LIMIT 8",
        ) && let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get_ref(1).map(sqlite_val_f64).unwrap_or(0.0),
                row.get_ref(2).map(sqlite_val_f64).unwrap_or(0.0),
                row.get::<_, i64>(3).unwrap_or(0) as u64,
            ))
        }) {
            for (model_key, samples, out_toks, upd) in rows.flatten() {
                if model_key.is_empty() || samples <= 0.0 {
                    continue;
                }
                let upd_secs = if upd >= 1_000_000_000_000 {
                    upd / 1000
                } else {
                    upd
                };
                if upd_secs > latest_ts {
                    latest_ts = upd_secs;
                }
                active_models_set.insert(model_key.clone());
                let out_u64 = out_toks.max(0.0) as u64;
                let samples_u64 = samples.round().max(0.0) as u64;
                metrics.push(QuotaMetricEntry {
                    group: Some("模型调用统计".to_string()),
                    label: model_key,
                    kind: QuotaMetricKind::Usage,
                    unit: "tokens".to_string(),
                    used: Some(out_u64 as f64),
                    limit: None,
                    remaining: None,
                    display_value: Some(format!(
                        "{samples_u64} 次调用 · 输出 {}",
                        format_compact_tokens(out_u64)
                    )),
                    period: Some("累计".to_string()),
                    resets_at: None,
                });
            }
        }

        // 1c. client_usage（按 provider 汇总近 30 天请求与费用）
        let cutoff_30d = now.saturating_sub(SECS_30D) as i64;
        if let Ok(mut stmt) = conn.prepare(
            "SELECT provider, SUM(requests), SUM(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens), SUM(cost_usd), MAX(recorded_at) \
             FROM client_usage WHERE recorded_at >= ?1 GROUP BY provider LIMIT 8",
        ) && let Ok(rows) = stmt.query_map([cutoff_30d], |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get_ref(1).map(sqlite_val_f64).unwrap_or(0.0),
                row.get_ref(2).map(sqlite_val_f64).unwrap_or(0.0),
                row.get_ref(3).map(sqlite_val_f64).unwrap_or(0.0),
                row.get::<_, i64>(4).unwrap_or(0) as u64,
            ))
        }) {
            for (prov, reqs, toks, cost, rec) in rows.flatten() {
                if prov.is_empty() || (reqs <= 0.0 && toks <= 0.0) {
                    continue;
                }
                let rec_secs = if rec >= 1_000_000_000_000 { rec / 1000 } else { rec };
                if rec_secs > latest_ts {
                    latest_ts = rec_secs;
                }
                let toks_u64 = toks.max(0.0) as u64;
                let detail = if cost > 0.0 {
                    format!(
                        "{} tokens · {}（{} 次）",
                        format_compact_tokens(toks_u64),
                        format_usd(cost),
                        reqs.round() as u64
                    )
                } else {
                    format!(
                        "{} tokens（{} 次）",
                        format_compact_tokens(toks_u64),
                        reqs.round() as u64
                    )
                };
                metrics.push(QuotaMetricEntry {
                    group: Some("Provider 用量".to_string()),
                    label: prov,
                    kind: QuotaMetricKind::Usage,
                    unit: if cost > 0.0 { "usd" } else { "tokens" }.to_string(),
                    used: Some(if cost > 0.0 { round_two(cost) } else { toks_u64 as f64 }),
                    limit: None,
                    remaining: None,
                    display_value: Some(detail),
                    period: Some("近 30 天".to_string()),
                    resets_at: None,
                });
            }
        }
    }

    // 2. 扫描 ~/.omp/agent/sessions/**/*.jsonl 中的 Token 与 USD 成本
    let sess_files =
        collect_recent_files_by_ext(&agent_dir.join("sessions"), "jsonl", 3, EXT_MAX_FILES);
    let mut sess_tokens: u64 = 0;
    let mut sess_cost: f64 = 0.0;
    let mut sess_turns: u64 = 0;
    let mut provider_stats: BTreeMap<String, (u64, f64)> = BTreeMap::new();

    for (mtime, path) in &sess_files {
        let Some(text) = tail_file(path, EXT_TAIL_BYTES) else {
            continue;
        };
        for line in text.lines() {
            if !line.contains("\"usage\"") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let msg = v.get("message").unwrap_or(&v);
            let Some(usage) = msg.get("usage").and_then(|u| u.as_object()) else {
                continue;
            };
            let tt = usage
                .get("totalTokens")
                .and_then(|x| x.as_u64())
                .unwrap_or_else(|| {
                    usage.get("input").and_then(|x| x.as_u64()).unwrap_or(0)
                        + usage.get("output").and_then(|x| x.as_u64()).unwrap_or(0)
                });
            let cost = usage
                .get("cost")
                .and_then(|c| c.get("total"))
                .and_then(|x| x.as_f64())
                .filter(|x| x.is_finite() && *x >= 0.0)
                .unwrap_or(0.0);
            if tt == 0 && cost <= 0.0 {
                continue;
            }
            let ts = v
                .get("timestamp")
                .and_then(parse_json_timestamp)
                .unwrap_or(*mtime);
            if ts > latest_ts {
                latest_ts = ts;
            }
            sess_tokens = sess_tokens.saturating_add(tt);
            sess_cost += cost;
            sess_turns += 1;

            let prov = msg
                .get("provider")
                .and_then(|x| x.as_str())
                .unwrap_or("default");
            let model = msg.get("model").and_then(|x| x.as_str()).unwrap_or("");
            if !model.is_empty() {
                active_models_set.insert(format!("{prov}/{model}"));
            }
            let entry = provider_stats.entry(prov.to_string()).or_default();
            entry.0 = entry.0.saturating_add(tt);
            entry.1 += cost;
        }
    }

    if sess_tokens > 0 || sess_cost > 0.0 {
        let summary = if sess_cost > 0.0 {
            format!(
                "{} tokens · {}（{} 轮）",
                format_compact_tokens(sess_tokens),
                format_usd(sess_cost),
                sess_turns
            )
        } else {
            format!(
                "{} tokens（{} 轮）",
                format_compact_tokens(sess_tokens),
                sess_turns
            )
        };
        metrics.insert(
            0,
            QuotaMetricEntry {
                group: None,
                label: "会话消耗汇总".to_string(),
                kind: QuotaMetricKind::Usage,
                unit: if sess_cost > 0.0 { "usd" } else { "tokens" }.to_string(),
                used: Some(if sess_cost > 0.0 {
                    round_two(sess_cost)
                } else {
                    sess_tokens as f64
                }),
                limit: None,
                remaining: None,
                display_value: Some(summary),
                period: Some(format!("最近 {} 会话", sess_files.len())),
                resets_at: None,
            },
        );
    }

    if !configured_providers.is_empty() {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "已配置线路".to_string(),
            kind: QuotaMetricKind::Info,
            unit: "text".to_string(),
            used: None,
            limit: None,
            remaining: None,
            display_value: Some(configured_providers.join(" · ")),
            period: None,
            resets_at: None,
        });
    }

    if active_models_set.is_empty() {
        for m in yml_models.into_iter().take(6) {
            active_models_set.insert(m);
        }
    }
    let active_models: Vec<String> = active_models_set.into_iter().take(6).collect();

    if windows.is_empty() && metrics.is_empty() {
        return Some(make_passive_snapshot(
            endpoint_id,
            device_name,
            platform,
            "omp",
            QuotaAvailability::NoSnapshot,
            Vec::new(),
            Vec::new(),
            None,
            active_models,
            None,
            false,
            Some("omp_no_usage_records".to_string()),
        ));
    }

    let plan_summary = Some(if !configured_providers.is_empty() {
        format!("多 Provider 路由：{}", configured_providers.join(" / "))
    } else {
        "Oh-My-Pi（按量 / 自托管 / 多 Provider 计量）".to_string()
    });
    let stale = latest_ts > 0 && now.saturating_sub(latest_ts) > PASSIVE_STALE_AFTER_SECS;

    Some(make_passive_snapshot(
        endpoint_id,
        device_name,
        platform,
        "omp",
        QuotaAvailability::Ok,
        windows,
        metrics,
        plan_summary,
        active_models,
        (latest_ts > 0).then_some(latest_ts),
        stale,
        None,
    ))
}

/// Kiro：`~/.kiro/sessions/**/messages.jsonl` 的 `usage_summary` Credits 积分统计与 `session.json` 模型信息。
pub fn collect_kiro_snapshot(
    home: &Path,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> Option<AgentQuotaSnapshot> {
    let root = home.join(".kiro");
    if !root.is_dir() {
        return None;
    }

    let msg_files = collect_recent_files_by_ext(&root.join("sessions"), "jsonl", 4, EXT_MAX_FILES);

    let mut credits_24h: f64 = 0.0;
    let mut credits_7d: f64 = 0.0;
    let mut credits_30d: f64 = 0.0;
    let mut credits_all: f64 = 0.0;
    let mut turns_all: u64 = 0;
    let mut sessions_count: u64 = 0;
    let mut latest_ts: u64 = 0;
    let mut models: BTreeMap<String, u64> = BTreeMap::new();

    for (mtime, path) in &msg_files {
        // 读取同级 session.json 的 modelId（无凭据）
        if let Some(parent) = path.parent()
            && let Ok(bytes) = std::fs::read(parent.join("session.json"))
            && let Ok(meta) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && let Some(mid) = meta
                .get("modelId")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            *models.entry(mid.to_string()).or_default() += 1;
        }

        let Some(text) = tail_file(path, EXT_TAIL_BYTES) else {
            continue;
        };
        let mut session_had_credit = false;
        for line in text.lines() {
            if !line.contains("usage_summary") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let Some(payload) = v.get("payload").and_then(|p| p.as_object()) else {
                continue;
            };
            if payload.get("type").and_then(|t| t.as_str()) != Some("usage_summary") {
                continue;
            }
            let ts = v
                .get("timestamp")
                .and_then(|t| t.as_str())
                .and_then(parse_rfc3339_secs)
                .or_else(|| v.get("timestamp").and_then(parse_json_timestamp))
                .unwrap_or(*mtime);
            let Some(arr) = payload
                .get("promptTurnSummaries")
                .and_then(|a| a.as_array())
            else {
                continue;
            };
            for item in arr {
                let usage = item
                    .get("usage")
                    .and_then(|x| x.as_f64())
                    .filter(|x| x.is_finite() && *x > 0.0);
                let Some(u) = usage else {
                    continue;
                };
                session_had_credit = true;
                if ts > latest_ts {
                    latest_ts = ts;
                }
                let age = now.saturating_sub(ts);
                if age <= SECS_24H {
                    credits_24h += u;
                }
                if age <= SECS_7D {
                    credits_7d += u;
                }
                if age <= SECS_30D {
                    credits_30d += u;
                }
                credits_all += u;
                turns_all += 1;
            }
        }
        if session_had_credit {
            sessions_count += 1;
        }
    }

    let mut metrics = Vec::new();
    if credits_24h > 0.0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近 24 小时积分".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "credits".to_string(),
            used: Some(round_two(credits_24h)),
            limit: None,
            remaining: None,
            display_value: Some(format_credits(credits_24h)),
            period: Some("24 小时".to_string()),
            resets_at: None,
        });
    }
    if credits_7d > 0.0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近 7 天积分".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "credits".to_string(),
            used: Some(round_two(credits_7d)),
            limit: None,
            remaining: None,
            display_value: Some(format_credits(credits_7d)),
            period: Some("7 天".to_string()),
            resets_at: None,
        });
    }
    if credits_30d > 0.0 && (credits_30d - credits_7d).abs() > 0.005 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近 30 天积分".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "credits".to_string(),
            used: Some(round_two(credits_30d)),
            limit: None,
            remaining: None,
            display_value: Some(format_credits(credits_30d)),
            period: Some("30 天".to_string()),
            resets_at: None,
        });
    }
    if credits_all > 0.0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "已扫描会话累计积分".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "credits".to_string(),
            used: Some(round_two(credits_all)),
            limit: None,
            remaining: None,
            display_value: Some(format!(
                "{}（{} 轮 · {} 会话）",
                format_credits(credits_all),
                turns_all,
                sessions_count
            )),
            period: Some("累计".to_string()),
            resets_at: None,
        });
    }

    let active_models = top_models(&models, 5);
    if metrics.is_empty() {
        return Some(make_passive_snapshot(
            endpoint_id,
            device_name,
            platform,
            "kiro",
            QuotaAvailability::NoSnapshot,
            Vec::new(),
            Vec::new(),
            Some("Credits 积分计量".to_string()),
            active_models,
            None,
            false,
            Some("kiro_no_usage_records".to_string()),
        ));
    }

    let stale = latest_ts == 0 || now.saturating_sub(latest_ts) > PASSIVE_STALE_AFTER_SECS;
    Some(make_passive_snapshot(
        endpoint_id,
        device_name,
        platform,
        "kiro",
        QuotaAvailability::Ok,
        Vec::new(),
        metrics,
        Some("Credits 积分计量（按会话轮次累计）".to_string()),
        active_models,
        (latest_ts > 0).then_some(latest_ts),
        stale,
        None,
    ))
}

fn resolve_opencode_db_path(home: &Path) -> Option<PathBuf> {
    let unix_cand = home.join(".local/share/opencode/opencode.db");
    if unix_cand.is_file() {
        return Some(unix_cand);
    }
    if cfg!(windows) {
        let win_cand = home.join("AppData/Local/opencode/opencode.db");
        if win_cand.is_file() {
            return Some(win_cand);
        }
    }
    None
}

/// OpenCode：受限只读查询 `opencode.db` 最新 2000 条消息（约 20ms，不扫描全表也不接触 `auth.json`）。
pub fn collect_opencode_snapshot(
    home: &Path,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> Option<AgentQuotaSnapshot> {
    let db_path = resolve_opencode_db_path(home)?;
    let conn = open_sqlite_readonly(&db_path)?;

    let mut stmt = conn
        .prepare("SELECT time_created, data FROM message ORDER BY time_created DESC LIMIT 2000")
        .ok()?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0).unwrap_or(0) as u64,
                row.get::<_, String>(1).unwrap_or_default(),
            ))
        })
        .ok()?;

    let mut tokens_7d: u64 = 0;
    let mut tokens_recent: u64 = 0;
    let mut cost_recent: f64 = 0.0;
    let mut msgs_recent: u64 = 0;
    let mut latest_ts: u64 = 0;
    let mut providers: BTreeSet<String> = BTreeSet::new();
    let mut models: BTreeMap<String, u64> = BTreeMap::new();

    for (raw_ts, data_str) in rows.flatten() {
        if !data_str.contains("\"tokens\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&data_str) else {
            continue;
        };
        let Some(tok) = v.get("tokens").and_then(|t| t.as_object()) else {
            continue;
        };
        let total = tok
            .get("total")
            .and_then(|x| x.as_u64())
            .unwrap_or_else(|| {
                tok.get("input").and_then(|x| x.as_u64()).unwrap_or(0)
                    + tok.get("output").and_then(|x| x.as_u64()).unwrap_or(0)
            });
        if total == 0 {
            continue;
        }
        let ts = if raw_ts >= 1_000_000_000_000 {
            raw_ts / 1000
        } else {
            raw_ts
        };
        if ts > latest_ts {
            latest_ts = ts;
        }
        let cost = v
            .get("cost")
            .and_then(|x| x.as_f64())
            .filter(|x| x.is_finite() && *x >= 0.0)
            .unwrap_or(0.0);
        if now.saturating_sub(ts) <= SECS_7D {
            tokens_7d = tokens_7d.saturating_add(total);
        }
        tokens_recent = tokens_recent.saturating_add(total);
        cost_recent += cost;
        msgs_recent += 1;

        if let Some(p) = v
            .get("providerID")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
        {
            providers.insert(p.to_string());
        }
        if let Some(m) = v
            .get("modelID")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
        {
            *models.entry(m.to_string()).or_default() += 1;
        }
    }

    let mut metrics = Vec::new();
    if tokens_7d > 0 {
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "近 7 天 Token".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: "tokens".to_string(),
            used: Some(tokens_7d as f64),
            limit: None,
            remaining: None,
            display_value: Some(format!("{} tokens", format_compact_tokens(tokens_7d))),
            period: Some("7 天".to_string()),
            resets_at: None,
        });
    }
    if tokens_recent > 0 {
        let val = if cost_recent > 0.0 {
            format!(
                "{} tokens · {}（{} 条消息）",
                format_compact_tokens(tokens_recent),
                format_usd(cost_recent),
                msgs_recent
            )
        } else {
            format!(
                "{} tokens（{} 条消息）",
                format_compact_tokens(tokens_recent),
                msgs_recent
            )
        };
        let oc_historical = latest_ts > 0 && now.saturating_sub(latest_ts) > SECS_30D;
        metrics.push(QuotaMetricEntry {
            group: None,
            label: if oc_historical {
                "历史消息消耗".to_string()
            } else {
                "近期消息消耗".to_string()
            },
            kind: QuotaMetricKind::Usage,
            unit: "tokens".to_string(),
            used: Some(tokens_recent as f64),
            limit: None,
            remaining: None,
            display_value: Some(val),
            period: Some("最近 2000 条".to_string()),
            resets_at: None,
        });
    }

    let active_models = top_models(&models, 5);
    if metrics.is_empty() {
        return Some(make_passive_snapshot(
            endpoint_id,
            device_name,
            platform,
            "opencode",
            QuotaAvailability::NoSnapshot,
            Vec::new(),
            Vec::new(),
            None,
            active_models,
            None,
            false,
            Some("opencode_no_usage_records".to_string()),
        ));
    }

    let prov_list: Vec<String> = providers.into_iter().take(4).collect();
    let plan_summary = Some(if !prov_list.is_empty() {
        format!("OpenCode · 线路 {}", prov_list.join(" / "))
    } else {
        "OpenCode（本地 Token 与成本账本）".to_string()
    });
    let stale = latest_ts == 0 || now.saturating_sub(latest_ts) > PASSIVE_STALE_AFTER_SECS;

    Some(make_passive_snapshot(
        endpoint_id,
        device_name,
        platform,
        "opencode",
        QuotaAvailability::Ok,
        Vec::new(),
        metrics,
        plan_summary,
        active_models,
        (latest_ts > 0).then_some(latest_ts),
        stale,
        None,
    ))
}

/// CC-Switch：`~/.cc-switch/cc-switch.db` 多路由账本（严格只读白名单非敏感列，绝不查 `settings_config`）。
pub fn collect_cc_switch_snapshot(
    home: &Path,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> Option<AgentQuotaSnapshot> {
    let db_path = home.join(".cc-switch").join("cc-switch.db");
    let conn = open_sqlite_readonly(&db_path)?;

    struct ActiveProviderRow {
        id: String,
        app_type: String,
        name: String,
        limit_daily_usd: Option<f64>,
        limit_monthly_usd: Option<f64>,
    }

    let mut active_providers: Vec<ActiveProviderRow> = Vec::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, app_type, name, limit_daily_usd, limit_monthly_usd \
         FROM providers WHERE is_current = 1 ORDER BY app_type, sort_index",
    ) && let Ok(rows) = stmt.query_map([], |row| {
        Ok(ActiveProviderRow {
            id: row.get::<_, String>(0).unwrap_or_default(),
            app_type: row.get::<_, String>(1).unwrap_or_default(),
            name: row.get::<_, String>(2).unwrap_or_default(),
            limit_daily_usd: row.get_ref(3).ok().and_then(sqlite_val_opt_f64),
            limit_monthly_usd: row.get_ref(4).ok().and_then(sqlite_val_opt_f64),
        })
    }) {
        for r in rows.flatten() {
            if !r.name.trim().is_empty() {
                active_providers.push(r);
            }
        }
    }

    let mut total_reqs: u64 = 0;
    let mut total_tokens: u64 = 0;
    let mut total_cost_usd: f64 = 0.0;
    let mut latest_date: Option<String> = None;
    let mut cost_by_provider_day: BTreeMap<(String, String), f64> = BTreeMap::new();
    let mut cost_by_provider_month: BTreeMap<(String, String), f64> = BTreeMap::new();
    let mut models: BTreeMap<String, u64> = BTreeMap::new();

    if let Ok(mut stmt) = conn.prepare(
        "SELECT date, app_type, provider_id, model, request_count, \
         input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens, total_cost_usd \
         FROM usage_daily_rollups ORDER BY date DESC LIMIT 200",
    ) && let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0).unwrap_or_default(),
            row.get::<_, String>(1).unwrap_or_default(),
            row.get::<_, String>(2).unwrap_or_default(),
            row.get::<_, String>(3).unwrap_or_default(),
            row.get::<_, i64>(4).unwrap_or(0).max(0) as u64,
            row.get::<_, i64>(5).unwrap_or(0).max(0) as u64,
            row.get::<_, i64>(6).unwrap_or(0).max(0) as u64,
            row.get::<_, i64>(7).unwrap_or(0).max(0) as u64,
            row.get::<_, i64>(8).unwrap_or(0).max(0) as u64,
            row.get_ref(9).map(sqlite_val_f64).unwrap_or(0.0),
        ))
    }) {
        for (date, _app, prov_id, model, reqs, it, ot, cr, cw, cost) in rows.flatten() {
            if latest_date.is_none() && !date.is_empty() {
                latest_date = Some(date.clone());
            }
            total_reqs = total_reqs.saturating_add(reqs);
            total_tokens = total_tokens
                .saturating_add(it)
                .saturating_add(ot)
                .saturating_add(cr)
                .saturating_add(cw);
            if cost > 0.0 {
                total_cost_usd += cost;
                *cost_by_provider_day
                    .entry((prov_id.clone(), date.clone()))
                    .or_default() += cost;
                if date.len() >= 7 {
                    *cost_by_provider_month
                        .entry((prov_id.clone(), date[..7].to_string()))
                        .or_default() += cost;
                }
            }
            if !model.is_empty() {
                *models.entry(model).or_default() += reqs.max(1);
            }
        }
    }

    let mut latest_req_ts: u64 = 0;
    if let Ok(mut stmt) = conn.prepare("SELECT MAX(created_at) FROM proxy_request_logs")
        && let Ok(ts) = stmt.query_row([], |row| row.get::<_, Option<i64>>(0))
        && let Some(t) = ts
        && t > 0
    {
        let u = t as u64;
        latest_req_ts = if u >= 1_000_000_000_000 { u / 1000 } else { u };
    }

    let mut metrics = Vec::new();
    let newest_day = latest_date.clone().unwrap_or_default();
    let newest_month = if newest_day.len() >= 7 {
        newest_day[..7].to_string()
    } else {
        String::new()
    };

    // 1. 预算进度条（若为激活路由配置了日/月 USD 限额）
    for p in &active_providers {
        if let Some(daily_lim) = p.limit_daily_usd {
            let used = cost_by_provider_day
                .get(&(p.id.clone(), newest_day.clone()))
                .copied()
                .unwrap_or(0.0);
            let rem = (daily_lim - used).max(0.0);
            metrics.push(QuotaMetricEntry {
                group: Some(format!("{} · {}", p.app_type, p.name)),
                label: "日预算限额".to_string(),
                kind: QuotaMetricKind::Budget,
                unit: "usd".to_string(),
                used: Some(round_two(used)),
                limit: Some(round_two(daily_lim)),
                remaining: Some(round_two(rem)),
                display_value: Some(format!(
                    "剩余 {} / {}",
                    format_usd(rem),
                    format_usd(daily_lim)
                )),
                period: Some("每日".to_string()),
                resets_at: None,
            });
        }
        if let Some(monthly_lim) = p.limit_monthly_usd {
            let used = cost_by_provider_month
                .get(&(p.id.clone(), newest_month.clone()))
                .copied()
                .unwrap_or(0.0);
            let rem = (monthly_lim - used).max(0.0);
            metrics.push(QuotaMetricEntry {
                group: Some(format!("{} · {}", p.app_type, p.name)),
                label: "月预算限额".to_string(),
                kind: QuotaMetricKind::Budget,
                unit: "usd".to_string(),
                used: Some(round_two(used)),
                limit: Some(round_two(monthly_lim)),
                remaining: Some(round_two(rem)),
                display_value: Some(format!(
                    "剩余 {} / {}",
                    format_usd(rem),
                    format_usd(monthly_lim)
                )),
                period: Some("每月".to_string()),
                resets_at: None,
            });
        }
    }

    // 2. 当前激活路由摘要
    let mut route_seen = BTreeSet::new();
    for p in &active_providers {
        if route_seen.insert(p.app_type.clone()) {
            metrics.push(QuotaMetricEntry {
                group: Some("当前激活路由".to_string()),
                label: p.app_type.clone(),
                kind: QuotaMetricKind::Info,
                unit: "text".to_string(),
                used: None,
                limit: None,
                remaining: None,
                display_value: Some(p.name.clone()),
                period: None,
                resets_at: None,
            });
        }
    }

    // 3. 汇总消耗
    if total_tokens > 0 || total_cost_usd > 0.0 || total_reqs > 0 {
        let disp = if total_cost_usd > 0.0 {
            format!(
                "{} · {} tokens（{} 次请求）",
                format_usd(total_cost_usd),
                format_compact_tokens(total_tokens),
                total_reqs
            )
        } else {
            format!(
                "{} tokens（{} 次请求）",
                format_compact_tokens(total_tokens),
                total_reqs
            )
        };
        metrics.push(QuotaMetricEntry {
            group: None,
            label: "代理账本汇总".to_string(),
            kind: QuotaMetricKind::Usage,
            unit: if total_cost_usd > 0.0 { "usd" } else { "tokens" }.to_string(),
            used: Some(if total_cost_usd > 0.0 {
                round_two(total_cost_usd)
            } else {
                total_tokens as f64
            }),
            limit: None,
            remaining: None,
            display_value: Some(disp),
            period: latest_date.map(|d| format!("最近截至 {d}")),
            resets_at: None,
        });
    }

    if metrics.is_empty() {
        return None;
    }

    let collected_at = if latest_req_ts > 0 {
        Some(latest_req_ts)
    } else {
        let m = modified_secs(&db_path);
        (m > 0).then_some(m)
    };
    let stale = collected_at.is_none_or(|ts| now.saturating_sub(ts) > PASSIVE_STALE_AFTER_SECS);

    Some(make_passive_snapshot(
        endpoint_id,
        device_name,
        platform,
        "cc_switch",
        QuotaAvailability::Ok,
        Vec::new(),
        metrics,
        Some("CC-Switch 多路由代理与预算账本".to_string()),
        top_models(&models, 5),
        collected_at,
        stale,
        None,
    ))
}

/// Cursor：检测本机 `~/.cursor` 与可选显式只读缓存 `~/.cursor/p2pcli-usage.json`（严格零凭据读取）。
pub fn collect_cursor_snapshot(
    home: &Path,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> Option<AgentQuotaSnapshot> {
    let root = home.join(".cursor");
    if !root.is_dir() {
        return None;
    }

    let cache_path = root.join("p2pcli-usage.json");
    if let Ok(bytes) = std::fs::read(&cache_path)
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
    {
        let mut metrics = Vec::new();
        let used = v.get("used").and_then(|x| x.as_f64()).filter(|x| x.is_finite());
        let limit = v.get("limit").and_then(|x| x.as_f64()).filter(|x| x.is_finite() && *x > 0.0);
        let unit = v
            .get("unit")
            .and_then(|x| x.as_str())
            .unwrap_or("requests")
            .to_string();
        if let (Some(u), Some(l)) = (used, limit) {
            let rem = (l - u).max(0.0);
            metrics.push(QuotaMetricEntry {
                group: None,
                label: v
                    .get("label")
                    .and_then(|x| x.as_str())
                    .unwrap_or("月度额度")
                    .to_string(),
                kind: QuotaMetricKind::Budget,
                unit: unit.clone(),
                used: Some(round_two(u)),
                limit: Some(round_two(l)),
                remaining: Some(round_two(rem)),
                display_value: Some(format!(
                    "剩余 {:.0} / {:.0} {}",
                    rem, l, unit
                )),
                period: Some("月度".to_string()),
                resets_at: v.get("resets_at").and_then(parse_json_timestamp),
            });
        }
        if !metrics.is_empty() {
            let ts = v
                .get("at")
                .and_then(parse_json_timestamp)
                .unwrap_or_else(|| modified_secs(&cache_path));
            return Some(make_passive_snapshot(
                endpoint_id,
                device_name,
                platform,
                "cursor",
                QuotaAvailability::Ok,
                Vec::new(),
                metrics,
                v.get("plan").and_then(|x| x.as_str()).map(str::to_string),
                Vec::new(),
                (ts > 0).then_some(ts),
                ts == 0 || now.saturating_sub(ts) > PASSIVE_STALE_AFTER_SECS,
                None,
            ));
        }
    }

    Some(make_passive_snapshot(
        endpoint_id,
        device_name,
        platform,
        "cursor",
        QuotaAvailability::UnsupportedPassive,
        Vec::new(),
        Vec::new(),
        Some("已检测到 Cursor（暂无公开无凭据配额文件）".to_string()),
        Vec::new(),
        None,
        false,
        Some("cursor_no_passive_file".to_string()),
    ))
}
