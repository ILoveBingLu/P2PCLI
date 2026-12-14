//! Tier-0 被动读取：仅读取 AI 工具自身留在本机的公开只读状态文件，零额外网络请求、零凭证读取。
//!
//! - Claude Code：`~/.claude/.statusline-ratelimits.json`（含 `CLAUDE_CONFIG_DIR` 覆盖）
//! - Codex CLI：`$CODEX_HOME/sessions/**/rollout-*.jsonl`（修正 Windows NTFS `LastWriteTime` 延迟：
//!   同时扫描近期文件并按日志 JSON 内的事件时间戳判定最新文件与新鲜度）
//! - Gemini CLI / 其他 CLI：仅在存在显式只读公开缓存时读取，绝不读取 `oauth_creds.json` 等凭据文件

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::agent_quota::{
    AgentQuotaSnapshot, BreakerState, ClaudeStatusLineGuide, QuotaAvailability, QuotaSourceTier,
    QuotaWindowEntry, display_name_for_kind, round_percent,
};
use crate::agents::{AgentQuota, QuotaWindow};
use crate::store::now_secs;

/// 被动静态快照超过此时长（30 分钟）即标记为过期提示，防止误把旧快照当实时值。
pub const PASSIVE_STALE_AFTER_SECS: u64 = 30 * 60;
/// Codex 单文件只读取尾部 512 KiB。
pub const CODEX_TAIL_BYTES: u64 = 512 * 1024;
/// Windows NTFS 写入活动日志时 mtime 可能延迟，扫描最近数日与多个候选文件再按 JSON 时间戳排序。
const MAX_CODEX_DAYS_SCAN: usize = 3;
const MAX_CODEX_FILES_SCAN: usize = 48;

#[derive(Debug, Clone, PartialEq)]
pub struct PassiveQuotaRead {
    pub agent_kind: &'static str,
    pub availability: QuotaAvailability,
    pub windows: Vec<QuotaWindowEntry>,
    pub collected_at: Option<u64>,
    pub stale: bool,
    pub note_code: Option<&'static str>,
}

impl PassiveQuotaRead {
    pub fn into_snapshot(
        self,
        endpoint_id: &str,
        device_name: &str,
        platform: &str,
    ) -> AgentQuotaSnapshot {
        AgentQuotaSnapshot {
            endpoint_id: endpoint_id.to_string(),
            device_name: device_name.to_string(),
            platform: platform.to_string(),
            agent_kind: self.agent_kind.to_string(),
            agent_name: display_name_for_kind(self.agent_kind).to_string(),
            windows: self.windows,
            source_tier: QuotaSourceTier::PassiveFile,
            availability: self.availability,
            collected_at: self.collected_at,
            stale: self.stale,
            breaker_state: BreakerState::Normal,
            cooldown_until: None,
            tier1_authorized: false,
            last_error_code: self.note_code.map(str::to_string),
            is_local: true,
        }
    }
}

/// 采集当前本机所有 Tier-0 被动支持项的脱敏快照。
pub fn collect_local_passive_snapshots(
    home_override: Option<&Path>,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> Vec<AgentQuotaSnapshot> {
    let home = home_override
        .map(PathBuf::from)
        .or_else(std::env::home_dir);
    let Some(home) = home else {
        return vec![
            unsupported_passive("claude", endpoint_id, device_name, platform),
            unsupported_passive("codex", endpoint_id, device_name, platform),
            unsupported_passive("gemini", endpoint_id, device_name, platform),
        ];
    };

    let claude_path = resolve_claude_quota_path(&home, home_override.is_some());
    let codex_sessions = resolve_codex_sessions_dir(&home, home_override.is_some());

    let claude = read_claude_quota_from_path(&claude_path, now)
        .into_snapshot(endpoint_id, device_name, platform);
    let codex = read_codex_quota_from_sessions(&codex_sessions, now)
        .into_snapshot(endpoint_id, device_name, platform);
    let gemini = read_gemini_passive_quota(&home, home_override.is_some(), now)
        .into_snapshot(endpoint_id, device_name, platform);

    vec![claude, codex, gemini]
}

fn unsupported_passive(
    kind: &'static str,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
) -> AgentQuotaSnapshot {
    PassiveQuotaRead {
        agent_kind: kind,
        availability: QuotaAvailability::UnsupportedPassive,
        windows: Vec::new(),
        collected_at: None,
        stale: false,
        note_code: Some("unsupported_passive"),
    }
    .into_snapshot(endpoint_id, device_name, platform)
}

fn resolve_claude_quota_path(home: &Path, ignore_env: bool) -> PathBuf {
    let config_dir = if !ignore_env {
        std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else {
        None
    }
    .unwrap_or_else(|| home.join(".claude"));
    config_dir.join(".statusline-ratelimits.json")
}

fn resolve_codex_sessions_dir(home: &Path, ignore_env: bool) -> PathBuf {
    let codex_home = if !ignore_env {
        std::env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else {
        None
    }
    .unwrap_or_else(|| home.join(".codex"));
    codex_home.join("sessions")
}

/// 读取 Claude Code `statusLine` 写出的只读配额快照文件。
pub fn read_claude_quota_from_path(path: &Path, now: u64) -> PassiveQuotaRead {
    let Ok(bytes) = std::fs::read(path) else {
        return PassiveQuotaRead {
            agent_kind: "claude",
            availability: QuotaAvailability::NoSnapshot,
            windows: Vec::new(),
            collected_at: None,
            stale: false,
            note_code: Some("claude_statusline_not_configured"),
        };
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return PassiveQuotaRead {
            agent_kind: "claude",
            availability: QuotaAvailability::Error,
            windows: Vec::new(),
            collected_at: non_zero_mtime(path),
            stale: true,
            note_code: Some("invalid_snapshot_json"),
        };
    };
    parse_ratelimits_snapshot("claude", &value, modified_secs(path), now)
}

/// 仅检查非凭据的显式公开缓存；Gemini CLI 官方默认无本机配额快照，绝不触碰 `oauth_creds.json`。
pub fn read_gemini_passive_quota(home: &Path, ignore_env: bool, now: u64) -> PassiveQuotaRead {
    let cache_path = if !ignore_env {
        std::env::var_os("GEMINI_QUOTA_CACHE_FILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else {
        None
    }
    .unwrap_or_else(|| home.join(".gemini").join("statusline-ratelimits.json"));

    if let Ok(bytes) = std::fs::read(&cache_path)
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
    {
        let parsed = parse_ratelimits_snapshot("gemini", &value, modified_secs(&cache_path), now);
        if parsed.availability != QuotaAvailability::NoSnapshot {
            return parsed;
        }
    }

    PassiveQuotaRead {
        agent_kind: "gemini",
        availability: QuotaAvailability::UnsupportedPassive,
        windows: Vec::new(),
        collected_at: None,
        stale: false,
        note_code: Some("gemini_no_passive_file"),
    }
}

fn parse_ratelimits_snapshot(
    agent_kind: &'static str,
    value: &serde_json::Value,
    file_mtime: u64,
    now: u64,
) -> PassiveQuotaRead {
    let Some(limits) = value.get("rate_limits").filter(|v| v.is_object()) else {
        return PassiveQuotaRead {
            agent_kind,
            availability: QuotaAvailability::NoSnapshot,
            windows: Vec::new(),
            collected_at: non_zero_mtime_val(file_mtime),
            stale: true,
            note_code: Some("missing_rate_limits"),
        };
    };

    let json_ts = extract_timestamp(value).or_else(|| extract_timestamp(limits));
    let collected_at = json_ts.unwrap_or(file_mtime);
    let mut windows = Vec::new();
    for (key, minutes, label) in [
        ("five_hour", 300u64, "5 小时"),
        ("seven_day", 10080u64, "7 天"),
    ] {
        let Some(w) = limits.get(key) else {
            continue;
        };
        let Some(used_percent) = parse_used_percent(w) else {
            continue;
        };
        let resets_at = parse_resets_at(w.get("resets_at").or_else(|| w.get("reset_time")));
        windows.push(QuotaWindowEntry {
            group: None,
            label: Some(label.to_string()),
            minutes,
            used_percent,
            resets_at,
        });
    }

    if windows.is_empty() {
        return PassiveQuotaRead {
            agent_kind,
            availability: QuotaAvailability::NoSnapshot,
            windows,
            collected_at: (collected_at > 0).then_some(collected_at),
            stale: true,
            note_code: Some("empty_windows"),
        };
    }

    windows.retain(|w| w.resets_at.is_none_or(|at| at > now));
    let age_stale = collected_at == 0 || now.saturating_sub(collected_at) > PASSIVE_STALE_AFTER_SECS;
    if windows.is_empty() {
        return PassiveQuotaRead {
            agent_kind,
            availability: QuotaAvailability::Expired,
            windows,
            collected_at: (collected_at > 0).then_some(collected_at),
            stale: true,
            note_code: Some("windows_expired"),
        };
    }

    PassiveQuotaRead {
        agent_kind,
        availability: QuotaAvailability::Ok,
        windows,
        collected_at: (collected_at > 0).then_some(collected_at),
        stale: age_stale,
        note_code: None,
    }
}

#[derive(Debug, Clone)]
struct CodexCandidate {
    file_name: String,
    file_mtime: u64,
    event_ts: Option<u64>,
    effective_ts: u64,
    windows: Vec<QuotaWindowEntry>,
}

/// 读取 Codex CLI 会话日志中的最新 `rate_limits`。
/// 针对 Windows NTFS `LastWriteTime` 更新延迟问题：
/// 同时扫描近期多个日志并优先依据每条 JSON 事件内部的时间戳排序及计算新鲜度，而非只看 `fs::metadata().modified()`。
pub fn read_codex_quota_from_sessions(sessions_dir: &Path, now: u64) -> PassiveQuotaRead {
    let Some(best) = find_latest_codex_candidate(sessions_dir) else {
        return PassiveQuotaRead {
            agent_kind: "codex",
            availability: QuotaAvailability::NoSnapshot,
            windows: Vec::new(),
            collected_at: None,
            stale: false,
            note_code: Some("codex_no_session_ratelimits"),
        };
    };

    let collected_at = best.effective_ts;
    let mut windows = best.windows;
    windows.retain(|w| w.resets_at.is_none_or(|at| at > now));
    let age_stale =
        collected_at == 0 || now.saturating_sub(collected_at) > PASSIVE_STALE_AFTER_SECS;

    if windows.is_empty() {
        return PassiveQuotaRead {
            agent_kind: "codex",
            availability: QuotaAvailability::Expired,
            windows,
            collected_at: (collected_at > 0).then_some(collected_at),
            stale: true,
            note_code: Some("windows_expired"),
        };
    }

    PassiveQuotaRead {
        agent_kind: "codex",
        availability: QuotaAvailability::Ok,
        windows,
        collected_at: (collected_at > 0).then_some(collected_at),
        stale: age_stale,
        note_code: None,
    }
}

/// 供 `crate::agents` 复用的 NTFS 时间戳修正版 Codex 额度读取入口。
pub fn codex_latest_quota_for_agents(sessions_dir: &Path) -> Option<AgentQuota> {
    let best = find_latest_codex_candidate(sessions_dir)?;
    let at = best
        .event_ts
        .map(|ts| ts.max(best.file_mtime))
        .unwrap_or(best.file_mtime);
    let windows = best
        .windows
        .into_iter()
        .map(|w| QuotaWindow {
            minutes: w.minutes,
            used_percent: w.used_percent,
            resets_at: w.resets_at,
        })
        .collect::<Vec<_>>();
    (!windows.is_empty()).then_some(AgentQuota { windows, at })
}

fn find_latest_codex_candidate(sessions_dir: &Path) -> Option<CodexCandidate> {
    let candidates = collect_codex_candidate_files(sessions_dir);
    let mut best: Option<CodexCandidate> = None;
    for path in candidates {
        let Some(parsed) = parse_codex_rollout_file(&path) else {
            continue;
        };
        let replace = match &best {
            None => true,
            Some(cur) => {
                (
                    parsed.effective_ts,
                    parsed.event_ts.is_some(),
                    parsed.file_mtime,
                    &parsed.file_name,
                ) > (
                    cur.effective_ts,
                    cur.event_ts.is_some(),
                    cur.file_mtime,
                    &cur.file_name,
                )
            }
        };
        if replace {
            best = Some(parsed);
        }
    }
    best
}

fn collect_codex_candidate_files(sessions_dir: &Path) -> Vec<PathBuf> {
    if !sessions_dir.is_dir() {
        return Vec::new();
    }

    fn sorted_subdirs_desc(path: &Path) -> Vec<PathBuf> {
        let mut list: Vec<PathBuf> = std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        list.sort();
        list.reverse();
        list
    }

    let mut files = Vec::new();
    let mut seen = HashSet::new();

    // 1. 兼容直接把 rollout-*.jsonl 放在 sessions 根目录的情况
    push_dir_jsonl(sessions_dir, &mut files, &mut seen);

    // 2. 遍历 sessions/YYYY/MM/DD，最多采集最近 MAX_CODEX_DAYS_SCAN 个有日志的日期目录
    let mut non_empty_days = 0usize;
    'years: for year in sorted_subdirs_desc(sessions_dir) {
        for month in sorted_subdirs_desc(&year) {
            for day in sorted_subdirs_desc(&month) {
                if files.len() >= MAX_CODEX_FILES_SCAN || non_empty_days >= MAX_CODEX_DAYS_SCAN {
                    break 'years;
                }
                if push_dir_jsonl(&day, &mut files, &mut seen) > 0 {
                    non_empty_days += 1;
                }
            }
        }
    }

    files
}

fn push_dir_jsonl(dir: &Path, files: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) -> usize {
    let mut local: Vec<(u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|ext| ext == "jsonl"))
        .map(|p| (modified_secs(&p), p))
        .collect();
    // 先按路径名和 mtime 粗排序，保证即使目录文件极多也能优先读到最新文件；
    // 具体顺序仍交由后续 JSON 内部时间戳裁决。
    local.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    let mut added = 0;
    for (_, p) in local {
        if files.len() >= MAX_CODEX_FILES_SCAN {
            break;
        }
        if seen.insert(p.clone()) {
            files.push(p);
            added += 1;
        }
    }
    added
}

fn parse_codex_rollout_file(path: &Path) -> Option<CodexCandidate> {
    let text = tail_file(path, CODEX_TAIL_BYTES)?;
    let file_mtime = modified_secs(path);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();

    text.lines().rev().find_map(|line| {
        if !line.contains("rate_limits") {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        let limits = find_object_by_key(&value, "rate_limits")?;
        let mut windows = Vec::new();
        for (key, default_minutes) in [("primary", 300u64), ("secondary", 10080u64)] {
            let Some(w) = limits.get(key) else {
                continue;
            };
            let Some(used_percent) = parse_used_percent(w) else {
                continue;
            };
            let minutes = w
                .get("window_minutes")
                .and_then(|v| v.as_u64())
                .filter(|&m| m > 0)
                .unwrap_or(default_minutes);
            let resets_at = parse_resets_at(w.get("resets_at").or_else(|| w.get("reset_time")));
            let label = match minutes {
                300 => Some("5 小时".to_string()),
                10080 => Some("7 天".to_string()),
                _ => None,
            };
            windows.push(QuotaWindowEntry {
                group: None,
                label,
                minutes,
                used_percent,
                resets_at,
            });
        }
        if windows.is_empty() {
            return None;
        }
        let event_ts = extract_timestamp(&value)
            .or_else(|| value.get("payload").and_then(extract_timestamp))
            .or_else(|| extract_timestamp(limits));
        let effective_ts = event_ts.unwrap_or(file_mtime);
        Some(CodexCandidate {
            file_name: file_name.clone(),
            file_mtime,
            event_ts,
            effective_ts,
            windows,
        })
    })
}

fn find_object_by_key<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    match value {
        serde_json::Value::Object(map) => map
            .get(key)
            .filter(|v| v.is_object())
            .or_else(|| map.values().find_map(|v| find_object_by_key(v, key))),
        _ => None,
    }
}

fn parse_used_percent(w: &serde_json::Value) -> Option<f64> {
    if let Some(used) = w
        .get("used_percentage")
        .or_else(|| w.get("used_percent"))
        .and_then(|v| v.as_f64())
        && used.is_finite()
    {
        return Some(round_percent(used));
    }
    if let Some(rem) = w.get("remaining_fraction").and_then(|v| v.as_f64())
        && rem.is_finite()
    {
        return Some(round_percent((1.0 - rem) * 100.0));
    }
    None
}

fn parse_resets_at(val: Option<&serde_json::Value>) -> Option<u64> {
    val.and_then(parse_json_timestamp)
}

fn extract_timestamp(val: &serde_json::Value) -> Option<u64> {
    for key in ["timestamp", "at", "updated_at", "collected_at", "ts"] {
        if let Some(ts) = val.get(key).and_then(parse_json_timestamp) {
            return Some(ts);
        }
    }
    None
}

/// 解析 JSON 字段中的时间值：支持 Unix 秒、Unix 毫秒以及 RFC 3339 / ISO-8601 字符串。
pub fn parse_json_timestamp(val: &serde_json::Value) -> Option<u64> {
    match val {
        serde_json::Value::Number(num) => {
            if let Some(u) = num.as_u64() {
                // >= 10^12 视作毫秒时间戳
                Some(if u >= 1_000_000_000_000 { u / 1000 } else { u })
            } else if let Some(f) = num.as_f64()
                && f.is_finite()
                && f >= 0.0
            {
                let secs = if f >= 1e12 { f / 1000.0 } else { f };
                Some(secs as u64)
            } else {
                None
            }
        }
        serde_json::Value::String(s) => parse_rfc3339_secs(s),
        _ => None,
    }
}

/// 纯 Rust 无依赖解析 RFC 3339 / ISO-8601 时间戳（支持 `Z` 与 `±HH:MM` 时区、可选小数秒）。
pub fn parse_rfc3339_secs(input: &str) -> Option<u64> {
    let s = input.trim();
    if s.len() < 20 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }

    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second_raw: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second_raw > 60 {
        return None;
    }
    let second = second_raw.min(59);
    let max_day = days_in_month(year, month)?;
    if day < 1 || day > max_day {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        rest = &after_dot[digits..];
    }

    let offset_secs: i64 = if rest.eq_ignore_ascii_case("z") {
        0
    } else if let Some(sign_byte) = rest.as_bytes().first().copied()
        && (sign_byte == b'+' || sign_byte == b'-')
    {
        let tz = &rest[1..];
        let (tz_h, tz_m) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (tz[0..2].parse::<i64>().ok()?, tz[3..5].parse::<i64>().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse::<i64>().ok()?, tz[2..4].parse::<i64>().ok()?)
        } else {
            return None;
        };
        if !(0..=23).contains(&tz_h) || !(0..=59).contains(&tz_m) {
            return None;
        }
        let mag = tz_h * 3600 + tz_m * 60;
        if sign_byte == b'+' { mag } else { -mag }
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let utc_secs = days
        .checked_mul(86400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?
        .checked_sub(offset_secs)?;
    u64::try_from(utc_secs).ok()
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> Option<u32> {
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => return None,
    })
}

/// Howard Hinnant `days_from_civil`：1970-01-01 为 0。
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let m = i64::from(month);
    let d = i64::from(day);
    let y = if m <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn tail_file(path: &Path, bytes: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(bytes))).ok()?;
    let mut buf = Vec::new();
    f.take(bytes).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn modified_secs(path: &Path) -> u64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

fn non_zero_mtime(path: &Path) -> Option<u64> {
    non_zero_mtime_val(modified_secs(path))
}

fn non_zero_mtime_val(ts: u64) -> Option<u64> {
    (ts > 0).then_some(ts)
}

/// 生成 Claude Code `statusLine` 只读快照配置指引（不启用任何网络探针，也不接触凭据）。
pub fn claude_statusline_guide() -> ClaudeStatusLineGuide {
    ClaudeStatusLineGuide {
        settings_path: "~/.claude/settings.json".to_string(),
        output_path: "~/.claude/.statusline-ratelimits.json".to_string(),
        summary: "在 Claude Code 的 statusLine 脚本中将它传给状态栏的 rate_limits 与当前时间戳顺手写入本地只读快照文件；P2PCLI 仅被动读取该文件，零网络请求且完全不接触登录凭据。".to_string(),
        settings_snippet: r#"{
  "statusLine": {
    "type": "command",
    "command": "python3 -c 'import json,os,sys,time; d=json.load(sys.stdin); rl=d.get(\"rate_limits\"); rl and open(os.path.expanduser(\"~/.claude/.statusline-ratelimits.json\"),\"w\").write(json.dumps({\"rate_limits\":rl,\"at\":int(time.time())}))'"
  }
}"#
        .to_string(),
        unix_command: "python3 -c 'import json,os; p=os.path.expanduser(\"~/.claude/settings.json\"); os.makedirs(os.path.dirname(p),exist_ok=True); cfg=json.load(open(p)) if os.path.exists(p) else {}; cfg[\"statusLine\"]={\"type\":\"command\",\"command\":\"python3 -c \\x27import json,os,sys,time; d=json.load(sys.stdin); rl=d.get(\\\"rate_limits\\\"); rl and open(os.path.expanduser(\\\"~/.claude/.statusline-ratelimits.json\\\"),\\\"w\\\").write(json.dumps({\\\"rate_limits\\\":rl,\\\"at\\\":int(time.time())}))\\x27\"}; json.dump(cfg,open(p,\"w\"),indent=2)'".to_string(),
        windows_command: r#"powershell -NoProfile -Command "$p=Join-Path $env:USERPROFILE '.claude\settings.json'; New-Item -ItemType Directory -Force -Path (Split-Path $p) | Out-Null; $cfg=if(Test-Path $p){Get-Content $p -Raw | ConvertFrom-Json -AsHashtable}else{@{}}; $cfg['statusLine']=@{type='command';command='powershell -NoProfile -Command \"$j=[Console]::In.ReadToEnd()|ConvertFrom-Json; if($j.rate_limits){@{rate_limits=$j.rate_limits;at=[DateTimeOffset]::UtcNow.ToUnixTimeSeconds()}|ConvertTo-Json -Depth 6|Set-Content -Encoding utf8 (Join-Path $env:USERPROFILE ''.claude\.statusline-ratelimits.json'')}\"'} ; $cfg|ConvertTo-Json -Depth 8|Set-Content -Encoding utf8 $p""#.to_string(),
        collected_example_ts: now_secs(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parser_handles_utc_offsets_millis_and_leap_years() {
        assert_eq!(parse_rfc3339_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_secs("2026-12-14T15:10:00Z"),
            Some(1797261000)
        );
        assert_eq!(
            parse_rfc3339_secs("2026-12-14T23:10:00.987+08:00"),
            Some(1797261000)
        );
        assert_eq!(
            parse_rfc3339_secs("2024-02-29T12:00:00Z"),
            Some(1709208000)
        );
        assert_eq!(parse_rfc3339_secs("2025-02-29T12:00:00Z"), None);
        assert_eq!(parse_rfc3339_secs("not-a-timestamp"), None);

        assert_eq!(
            parse_json_timestamp(&serde_json::json!(1797261000)),
            Some(1797261000)
        );
        assert_eq!(
            parse_json_timestamp(&serde_json::json!(1797261000123_u64)),
            Some(1797261000)
        );
    }
}
