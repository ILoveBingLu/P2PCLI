//! Tier-1 受控官方 CLI 探针（默认关闭，仅使用官方公开 CLI 如 `agy usage --json`）。
//!
//! 硬性约束：
//! - 绝不读取任何浏览器 Cookie、LocalStorage、Keychain 或 OAuth Token 文件
//! - 绝不发起直连 HTTP API 请求
//! - 严格关闭 stdin、禁止自动更新、禁止弹窗登录、10 秒硬超时、零自动重试

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::agent_quota::passive::parse_rfc3339_secs;
use crate::agent_quota::{QuotaWindowEntry, round_percent};

/// 官方 CLI 单次探针硬超时期限：10 秒。
pub const TIER1_PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliExecOutput {
    pub not_found: bool,
    pub unsupported_platform: bool,
    pub timed_out: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CliExecOutput {
    pub fn unsupported_platform() -> Self {
        Self {
            not_found: false,
            unsupported_platform: true,
            timed_out: false,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        }
    }
}

pub trait CliProbeRunner: Send + Sync {
    fn run_agy_usage(
        &self,
        timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = CliExecOutput> + Send + '_>>;
}

#[derive(Debug, Default)]
pub struct OfficialCliRunner;

impl CliProbeRunner for OfficialCliRunner {
    fn run_agy_usage(
        &self,
        timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = CliExecOutput> + Send + '_>> {
        Box::pin(async move { run_agy_usage_platform(timeout).await })
    }
}

#[cfg(feature = "host")]
async fn run_agy_usage_platform(timeout: Duration) -> CliExecOutput {
    use std::path::{Path, PathBuf};
    use std::process::Stdio;

    fn find_agy_binary() -> Option<PathBuf> {
        let names: &[&str] = if cfg!(windows) {
            &["agy.exe", "agy.cmd", "agy"]
        } else {
            &["agy"]
        };
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                for name in names {
                    let cand = dir.join(name);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
        if let Some(home) = std::env::home_dir() {
            let candidates: Vec<PathBuf> = if cfg!(windows) {
                vec![
                    home.join(".local/bin/agy.exe"),
                    home.join("AppData/Local/Programs/agy/agy.exe"),
                ]
            } else {
                vec![
                    home.join(".local/bin/agy"),
                    Path::new("/opt/homebrew/bin/agy").to_path_buf(),
                    Path::new("/usr/local/bin/agy").to_path_buf(),
                ]
            };
            for cand in candidates {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
        None
    }

    let Some(bin) = find_agy_binary() else {
        return CliExecOutput {
            not_found: true,
            unsupported_platform: false,
            timed_out: false,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        };
    };

    let mut cmd = tokio::process::Command::new(&bin);
    cmd.args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .env("NO_BROWSER", "1")
        .env("BROWSER", "false")
        .kill_on_drop(true);

    #[cfg(unix)]
    {
        // 从 macOS/Linux 桌面安装包启动时 PATH 极短，将常见用户/Homebrew/二进制目录追加到 PATH 尾部，
        // 确保带 shebang 的官方 CLI wrapper 能定位 node 等解释器。
        let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        if let Some(home) = std::env::home_dir() {
            for extra in [
                home.join(".local/bin"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
            ] {
                if !paths.contains(&extra) {
                    paths.push(extra);
                }
            }
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            cmd.env("PATH", joined);
        }
    }

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return CliExecOutput {
                not_found: true,
                unsupported_platform: false,
                timed_out: false,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
            };
        }
        Err(err) => {
            return CliExecOutput {
                not_found: false,
                unsupported_platform: false,
                timed_out: false,
                exit_code: None,
                stdout: String::new(),
                stderr: truncate_lossy(err.to_string().as_bytes()),
            };
        }
    };

    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(out)) => CliExecOutput {
            not_found: false,
            unsupported_platform: false,
            timed_out: false,
            exit_code: out.status.code(),
            stdout: truncate_lossy(&out.stdout),
            stderr: truncate_lossy(&out.stderr),
        },
        Ok(Err(err)) => CliExecOutput {
            not_found: false,
            unsupported_platform: false,
            timed_out: false,
            exit_code: None,
            stdout: String::new(),
            stderr: truncate_lossy(err.to_string().as_bytes()),
        },
        Err(_) => CliExecOutput {
            not_found: false,
            unsupported_platform: false,
            timed_out: true,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        },
    }
}

#[cfg(not(feature = "host"))]
async fn run_agy_usage_platform(_timeout: Duration) -> CliExecOutput {
    CliExecOutput::unsupported_platform()
}

#[cfg(feature = "host")]
fn truncate_lossy(bytes: &[u8]) -> String {
    const MAX_OUTPUT_BYTES: usize = 256 * 1024;
    let slice = &bytes[..bytes.len().min(MAX_OUTPUT_BYTES)];
    String::from_utf8_lossy(slice).into_owned()
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProbeParseOutcome {
    Ok {
        windows: Vec<QuotaWindowEntry>,
        collected_at: u64,
    },
    Tripped403 {
        reason_code: &'static str,
    },
    RateLimited429 {
        reason_code: &'static str,
    },
    LoginRequired,
    NotFound,
    UnsupportedPlatform,
    TimedOut,
    Error {
        reason_code: &'static str,
    },
}

/// 解析官方 `agy usage --json` 输出，或精确识别 `403` / ToS / `429` 瞬时熔断信号。
/// 注意：当退出码为 0 且 JSON `status == "SUCCESS"` 时，绝不因描述文字误判熔断。
pub fn parse_agy_usage_output(out: &CliExecOutput, now: u64) -> ProbeParseOutcome {
    if out.unsupported_platform {
        return ProbeParseOutcome::UnsupportedPlatform;
    }
    if out.not_found {
        return ProbeParseOutcome::NotFound;
    }
    if out.timed_out {
        return ProbeParseOutcome::TimedOut;
    }

    let trimmed = out.stdout.trim();
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        let status_str = value
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let has_error = value.get("error").is_some_and(|v| !v.is_null());

        if out.exit_code == Some(0)
            && !has_error
            && (status_str.is_empty() || status_str.eq_ignore_ascii_case("success"))
            && let Some(windows) = extract_agy_windows(&value, now)
        {
            return ProbeParseOutcome::Ok {
                windows,
                collected_at: now,
            };
        }

        let err_text = extract_json_error_text(&value);
        if let Some(classified) = classify_non_success(&err_text, &out.stderr, &out.stdout) {
            return classified;
        }
    }

    if let Some(classified) = classify_non_success("", &out.stderr, &out.stdout) {
        return classified;
    }

    ProbeParseOutcome::Error {
        reason_code: if out.exit_code == Some(0) {
            "invalid_output"
        } else {
            "cli_failed"
        },
    }
}

fn extract_agy_windows(value: &serde_json::Value, now: u64) -> Option<Vec<QuotaWindowEntry>> {
    let groups = value
        .pointer("/command/data/groups")
        .or_else(|| value.pointer("/data/groups"))
        .or_else(|| value.get("groups"))
        .and_then(|v| v.as_array())?;

    let mut windows = Vec::new();
    for group in groups {
        let group_name = group
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let Some(buckets) = group.get("buckets").and_then(|v| v.as_array()) else {
            continue;
        };
        let mut group_entries = Vec::new();
        for bucket in buckets {
            let window_tag = bucket
                .get("window")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let id_tag = bucket
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_ascii_lowercase();

            let (minutes, label) = if window_tag == "5h"
                || window_tag == "five_hour"
                || id_tag.contains("5h")
            {
                (300u64, "5 小时")
            } else if window_tag == "weekly"
                || window_tag == "7d"
                || window_tag == "seven_day"
                || id_tag.contains("weekly")
            {
                (10080u64, "7 天")
            } else {
                continue;
            };

            let used_percent = if let Some(rem) = bucket
                .get("remaining_fraction")
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
            {
                round_percent((1.0 - rem) * 100.0)
            } else if let Some(used) = bucket
                .get("used_percent")
                .or_else(|| bucket.get("used_percentage"))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite())
            {
                round_percent(used)
            } else {
                continue;
            };

            let resets_at = bucket
                .get("reset_time")
                .or_else(|| bucket.get("resets_at"))
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(parse_rfc3339_secs))
                })
                .filter(|&ts| ts > now || used_percent == 0.0);

            group_entries.push(QuotaWindowEntry {
                group: group_name.clone(),
                label: Some(label.to_string()),
                minutes,
                used_percent,
                resets_at,
            });
        }
        // 每组按 5h -> 7d 顺序排列，展示一致
        group_entries.sort_by_key(|w| w.minutes);
        windows.extend(group_entries);
    }

    (!windows.is_empty()).then_some(windows)
}

fn extract_json_error_text(value: &serde_json::Value) -> String {
    let mut parts = Vec::new();
    for ptr in ["/status", "/error", "/error/message", "/error/code", "/message"] {
        if let Some(v) = value.pointer(ptr) {
            if let Some(s) = v.as_str() {
                parts.push(s.to_string());
            } else if let Some(n) = v.as_u64() {
                parts.push(n.to_string());
            }
        }
    }
    parts.join(" ")
}

fn classify_non_success(
    json_err: &str,
    stderr: &str,
    stdout: &str,
) -> Option<ProbeParseOutcome> {
    let combined = format!("{json_err}\n{stderr}\n{stdout}").to_ascii_lowercase();
    if combined.trim().is_empty() {
        return None;
    }

    // 403 / ToS / 封禁优先熔断（须手动解除）
    const FORBIDDEN_MARKERS: &[&str] = &[
        "403",
        "tos violation",
        "terms of service",
        "forbidden",
        "permission_denied",
        "permission denied",
        "account suspended",
        "account banned",
        "account disabled",
        "violat",
    ];
    if FORBIDDEN_MARKERS.iter().any(|m| combined.contains(m)) {
        return Some(ProbeParseOutcome::Tripped403 {
            reason_code: "tos_or_forbidden_403",
        });
    }

    // 429 / 限流触发指数退避（1h -> 6h -> 24h）
    const RATE_LIMIT_MARKERS: &[&str] = &[
        "429",
        "too many requests",
        "resource_exhausted",
        "rate limit",
        "rate_limit",
        "quota exceeded",
    ];
    if RATE_LIMIT_MARKERS.iter().any(|m| combined.contains(m)) {
        return Some(ProbeParseOutcome::RateLimited429 {
            reason_code: "rate_limited_429",
        });
    }

    const LOGIN_MARKERS: &[&str] = &[
        "not logged in",
        "login required",
        "please login",
        "unauthenticated",
        "no active account",
        "sign in",
    ];
    if LOGIN_MARKERS.iter().any(|m| combined.contains(m)) {
        return Some(ProbeParseOutcome::LoginRequired);
    }

    None
}
