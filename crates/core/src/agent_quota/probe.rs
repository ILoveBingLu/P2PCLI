//! Tier-1 受控官方 CLI 探针（默认关闭，仅使用官方公开 CLI 如 `agy usage --json`、`codex app-server`）。
//!
//! 硬性约束：
//! - 绝不读取任何浏览器 Cookie、LocalStorage、Keychain 或 OAuth Token 文件
//! - 绝不发起直连 HTTP API 请求
//! - 严格关闭无关输入、禁止自动更新、禁止弹窗登录、30 秒硬超时、零自动重试

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use crate::agent_quota::passive::parse_rfc3339_secs;
use crate::agent_quota::{QuotaWindowEntry, round_percent};

/// 官方 CLI 单次探针硬超时期限：30 秒。
pub const TIER1_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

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

    fn run_codex_rate_limits(
        &self,
        _timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = CliExecOutput> + Send + '_>> {
        Box::pin(async { CliExecOutput::unsupported_platform() })
    }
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

    fn run_codex_rate_limits(
        &self,
        timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = CliExecOutput> + Send + '_>> {
        Box::pin(async move { run_codex_rate_limits_platform(timeout).await })
    }
}

/// 解析 macOS `scutil --proxy` 输出，仅提取已启用的系统代理供桌面 LaunchAgent 子进程继承。
pub fn parse_macos_scutil_proxy(output: &str) -> Vec<(&'static str, String)> {
    fn parse_field<'a>(lines: &'a [&'a str], key: &str) -> Option<&'a str> {
        lines.iter().find_map(|line| {
            let trimmed = line.trim();
            let rest = trimmed.strip_prefix(key)?.trim_start();
            let val = rest.strip_prefix(':')?.trim();
            (!val.is_empty()).then_some(val)
        })
    }

    let lines: Vec<&str> = output.lines().collect();
    let mut envs = Vec::new();

    if parse_field(&lines, "HTTPEnable") == Some("1")
        && let (Some(host), Some(port)) = (
            parse_field(&lines, "HTTPProxy"),
            parse_field(&lines, "HTTPPort"),
        )
    {
        let url = format!("http://{host}:{port}");
        envs.push(("HTTP_PROXY", url.clone()));
        envs.push(("http_proxy", url));
    }

    if parse_field(&lines, "HTTPSEnable") == Some("1")
        && let (Some(host), Some(port)) = (
            parse_field(&lines, "HTTPSProxy"),
            parse_field(&lines, "HTTPSPort"),
        )
    {
        let url = format!("http://{host}:{port}");
        envs.push(("HTTPS_PROXY", url.clone()));
        envs.push(("https_proxy", url));
    }

    if parse_field(&lines, "SOCKSEnable") == Some("1")
        && let (Some(host), Some(port)) = (
            parse_field(&lines, "SOCKSProxy"),
            parse_field(&lines, "SOCKSPort"),
        )
    {
        let url = format!("socks5://{host}:{port}");
        envs.push(("ALL_PROXY", url.clone()));
        envs.push(("all_proxy", url));
    }

    envs
}

#[cfg(all(feature = "host", target_os = "macos"))]
async fn resolve_macos_system_proxy() -> Vec<(&'static str, String)> {
    const PROXY_ENV_KEYS: &[&str] = &[
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    if PROXY_ENV_KEYS
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
    {
        return Vec::new();
    }

    let mut cmd = tokio::process::Command::new("/usr/sbin/scutil");
    cmd.arg("--proxy")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(1), cmd.output()).await else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_macos_scutil_proxy(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(all(feature = "host", not(target_os = "macos")))]
async fn resolve_macos_system_proxy() -> Vec<(&'static str, String)> {
    Vec::new()
}

#[cfg(feature = "host")]
fn find_cli_binary(tool: &str) -> Option<std::path::PathBuf> {
    use std::path::{Path, PathBuf};

    let names: Vec<String> = if cfg!(windows) {
        vec![
            format!("{tool}.exe"),
            format!("{tool}.cmd"),
            format!("{tool}.bat"),
            tool.to_string(),
        ]
    } else {
        vec![tool.to_string()]
    };

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in &names {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    let home = std::env::home_dir();

    if cfg!(windows) {
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join("AppData/Local")));
        let roaming_app_data = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|h| h.join("AppData/Roaming")));
        let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let program_files_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);

        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(h) = &home {
            dirs.push(h.join(".local/bin"));
            if tool == "agy" {
                dirs.push(h.join(".gemini/antigravity-cli/bin"));
                dirs.push(h.join(".antigravity/antigravity/bin"));
                dirs.push(h.join(".antigravity/bin"));
            }
            dirs.push(h.join(".bun/bin"));
            dirs.push(h.join("scoop/shims"));
        }
        if let Some(la) = &local_app_data {
            if tool == "agy" {
                dirs.push(la.join("Programs/Antigravity/bin"));
                dirs.push(la.join("Programs/Antigravity/resources/app/bin"));
                dirs.push(la.join("Programs/antigravity-cli"));
                dirs.push(la.join("Programs/agy"));
                dirs.push(la.join("Antigravity/bin"));
            } else {
                dirs.push(la.join("Programs").join(tool));
                dirs.push(la.join("Programs").join(tool).join("bin"));
            }
        }
        if let Some(ra) = &roaming_app_data {
            dirs.push(ra.join("npm"));
            if tool == "codex" {
                let fnm_dir = ra.join("fnm/node-versions");
                if let Ok(entries) = std::fs::read_dir(&fnm_dir) {
                    let mut vers: Vec<PathBuf> = entries
                        .flatten()
                        .map(|e| e.path().join("installation"))
                        .collect();
                    vers.sort();
                    vers.reverse();
                    dirs.extend(vers);
                }
            }
        }
        if tool == "agy" {
            for pf in [&program_files, &program_files_x86].into_iter().flatten() {
                dirs.push(pf.join("Antigravity/bin"));
                dirs.push(pf.join("Antigravity/resources/app/bin"));
            }
        }
        for dir in dirs {
            for name in &names {
                candidates.push(dir.join(name));
            }
        }
    } else {
        if let Some(h) = &home {
            candidates.push(h.join(".local/bin").join(tool));
            if tool == "agy" {
                candidates.push(h.join(".gemini/antigravity-cli/bin/agy"));
                candidates.push(h.join(".antigravity/antigravity/bin/agy"));
                candidates.push(h.join(".antigravity/bin/agy"));
                candidates.push(h.join("Applications/Antigravity.app/Contents/Resources/app/bin/agy"));
            }
            candidates.push(h.join(".bun/bin").join(tool));
            candidates.push(h.join(".npm-global/bin").join(tool));

            // macOS/Linux 桌面 LaunchAgent 不会加载 zsh fnm/nvm，扫描已安装的 Node 版本目录定位全局 npm CLI。
            for versions_root in [
                h.join(".local/share/fnm/node-versions"),
                h.join("Library/Application Support/fnm/node-versions"),
                h.join(".fnm/node-versions"),
            ] {
                if let Ok(entries) = std::fs::read_dir(&versions_root) {
                    let mut vers: Vec<PathBuf> = entries
                        .flatten()
                        .map(|e| e.path().join("installation/bin").join(tool))
                        .collect();
                    vers.sort();
                    vers.reverse();
                    candidates.extend(vers);
                }
            }
            let nvm_root = h.join(".nvm/versions/node");
            if let Ok(entries) = std::fs::read_dir(&nvm_root) {
                let mut vers: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path().join("bin").join(tool))
                    .collect();
                vers.sort();
                vers.reverse();
                candidates.extend(vers);
            }
        }
        if tool == "agy" {
            candidates.push(PathBuf::from(
                "/Applications/Antigravity.app/Contents/Resources/app/bin/agy",
            ));
        }
        candidates.push(Path::new("/opt/homebrew/bin").join(tool));
        candidates.push(Path::new("/usr/local/bin").join(tool));
    }

    candidates.into_iter().find(|cand| cand.is_file())
}

#[cfg(feature = "host")]
fn build_cli_command(
    bin: &std::path::Path,
    args: &[&str],
    macos_proxy: &[(&'static str, String)],
) -> tokio::process::Command {
    use std::path::PathBuf;

    #[cfg(windows)]
    let mut cmd = {
        let is_batch = bin.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
            ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")
        });
        if is_batch {
            let mut c = tokio::process::Command::new("cmd.exe");
            c.args(["/D", "/C"]).arg(bin).args(args);
            c
        } else {
            let mut c = tokio::process::Command::new(bin);
            c.args(args);
            c
        }
    };

    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new(bin);
        c.args(args);
        c
    };

    cmd.current_dir(std::env::temp_dir())
        .env("NO_BROWSER", "1")
        .env("BROWSER", "false")
        .kill_on_drop(true);

    for (k, v) in macos_proxy {
        cmd.env(k, v);
    }

    let mut paths: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();

    if let Some(bin_dir) = bin.parent() {
        let bin_dir_buf = bin_dir.to_path_buf();
        if !paths.contains(&bin_dir_buf) {
            paths.insert(0, bin_dir_buf);
        }
    }

    #[cfg(unix)]
    if let Some(home) = std::env::home_dir() {
        // 从 macOS/Linux 桌面安装包启动时 PATH 极短，追加常见目录以保证 wrapper 能定位 node 等解释器。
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

    #[cfg(windows)]
    {
        if let Some(home) = std::env::home_dir() {
            let extra = home.join(".local/bin");
            if !paths.contains(&extra) {
                paths.push(extra);
            }
        }
        if let Some(ra) = std::env::var_os("APPDATA") {
            let npm = PathBuf::from(ra).join("npm");
            if !paths.contains(&npm) {
                paths.push(npm);
            }
        }
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    if let Ok(joined) = std::env::join_paths(paths) {
        cmd.env("PATH", joined);
    }

    cmd
}

#[cfg(feature = "host")]
async fn run_agy_usage_platform(timeout: Duration) -> CliExecOutput {
    use std::process::Stdio;

    let Some(bin) = find_cli_binary("agy") else {
        return CliExecOutput {
            not_found: true,
            unsupported_platform: false,
            timed_out: false,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        };
    };

    let macos_proxy = resolve_macos_system_proxy().await;
    let mut cmd = build_cli_command(&bin, &["usage", "--json"], &macos_proxy);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");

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

#[cfg(feature = "host")]
async fn run_codex_rate_limits_platform(timeout: Duration) -> CliExecOutput {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let Some(bin) = find_cli_binary("codex") else {
        return CliExecOutput {
            not_found: true,
            unsupported_platform: false,
            timed_out: false,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
        };
    };

    let macos_proxy = resolve_macos_system_proxy().await;
    let mut cmd = build_cli_command(&bin, &["app-server", "--stdio"], &macos_proxy);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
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

    let Some(mut stdin) = child.stdin.take() else {
        return CliExecOutput {
            not_found: false,
            unsupported_platform: false,
            timed_out: false,
            exit_code: None,
            stdout: String::new(),
            stderr: "missing stdin pipe".into(),
        };
    };
    let Some(stdout) = child.stdout.take() else {
        return CliExecOutput {
            not_found: false,
            unsupported_platform: false,
            timed_out: false,
            exit_code: None,
            stdout: String::new(),
            stderr: "missing stdout pipe".into(),
        };
    };
    let stderr_pipe = child.stderr.take();

    let rpc_payload = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"p2pcli\",\"version\":\"0.1.0\"}}}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"account/rateLimits/read\",\"params\":{}}\n"
    );

    let io_fut = async {
        stdin.write_all(rpc_payload.as_bytes()).await?;
        stdin.flush().await?;

        let mut reader = BufReader::new(stdout);
        let mut lines = Vec::new();
        let mut line = String::new();
        let mut found_id2 = false;
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                let is_target = serde_json::from_str::<serde_json::Value>(trimmed)
                    .ok()
                    .and_then(|v| v.get("id").and_then(|id| id.as_u64()))
                    == Some(2);
                lines.push(trimmed.to_string());
                if is_target {
                    found_id2 = true;
                    break;
                }
            }
        }
        Ok::<(Vec<String>, bool), std::io::Error>((lines, found_id2))
    };

    match tokio::time::timeout(timeout, io_fut).await {
        Ok(Ok((lines, found_id2))) => {
            drop(stdin);
            let exit_code = if found_id2 {
                let _ = child.kill().await;
                Some(0)
            } else {
                child.wait().await.ok().and_then(|s| s.code())
            };
            let mut stderr_buf = Vec::new();
            if let Some(mut se) = stderr_pipe {
                let _ = tokio::time::timeout(Duration::from_millis(200), se.read_to_end(&mut stderr_buf)).await;
            }
            CliExecOutput {
                not_found: false,
                unsupported_platform: false,
                timed_out: false,
                exit_code,
                stdout: truncate_lossy(lines.join("\n").as_bytes()),
                stderr: truncate_lossy(&stderr_buf),
            }
        }
        Ok(Err(err)) => {
            let _ = child.kill().await;
            let mut stderr_buf = Vec::new();
            if let Some(mut se) = stderr_pipe {
                let _ = tokio::time::timeout(Duration::from_millis(200), se.read_to_end(&mut stderr_buf)).await;
            }
            let stderr_text = if stderr_buf.is_empty() {
                truncate_lossy(err.to_string().as_bytes())
            } else {
                truncate_lossy(&stderr_buf)
            };
            CliExecOutput {
                not_found: false,
                unsupported_platform: false,
                timed_out: false,
                exit_code: None,
                stdout: String::new(),
                stderr: stderr_text,
            }
        }
        Err(_) => {
            let _ = child.kill().await;
            CliExecOutput {
                not_found: false,
                unsupported_platform: false,
                timed_out: true,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
            }
        }
    }
}

#[cfg(not(feature = "host"))]
async fn run_agy_usage_platform(_timeout: Duration) -> CliExecOutput {
    CliExecOutput::unsupported_platform()
}

#[cfg(not(feature = "host"))]
async fn run_codex_rate_limits_platform(_timeout: Duration) -> CliExecOutput {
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
        models: Vec<String>,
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
            let models = extract_agy_models(&value);
            return ProbeParseOutcome::Ok {
                windows,
                collected_at: now,
                models,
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

/// 解析官方 `codex app-server --stdio` 的 `account/rateLimits/read` JSON-RPC 响应。
pub fn parse_codex_rate_limits_output(out: &CliExecOutput, now: u64) -> ProbeParseOutcome {
    if out.unsupported_platform {
        return ProbeParseOutcome::UnsupportedPlatform;
    }
    if out.not_found {
        return ProbeParseOutcome::NotFound;
    }
    if out.timed_out {
        return ProbeParseOutcome::TimedOut;
    }

    let mut target_val: Option<serde_json::Value> = None;
    for line in out.stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
            if v.get("id").and_then(|id| id.as_u64()) == Some(2) {
                target_val = Some(v);
                break;
            }
            if v.get("result").is_some() || v.get("error").is_some() {
                target_val = Some(v);
            }
        }
    }

    if let Some(value) = target_val {
        if let Some(result) = value.get("result") {
            let mut windows = Vec::new();
            if let Some(rl) = result.get("rateLimits").or_else(|| result.get("rate_limits")) {
                collect_codex_snapshot_windows(rl, None, now, &mut windows);
            }
            if windows.is_empty()
                && let Some(by_id) = result
                    .get("rateLimitsByLimitId")
                    .or_else(|| result.get("rate_limits_by_limit_id"))
                    .and_then(|v| v.as_object())
            {
                for (limit_id, snap) in by_id {
                    let group_label = snap
                        .get("limitName")
                        .or_else(|| snap.get("limit_name"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| (limit_id != "codex").then(|| limit_id.clone()));
                    collect_codex_snapshot_windows(snap, group_label, now, &mut windows);
                }
            }
            if !windows.is_empty() {
                return ProbeParseOutcome::Ok {
                    windows,
                    collected_at: now,
                    models: Vec::new(),
                };
            }
            return ProbeParseOutcome::Error {
                reason_code: "codex_no_ratelimits",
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

fn collect_codex_snapshot_windows(
    snap: &serde_json::Value,
    group_name: Option<String>,
    now: u64,
    out: &mut Vec<QuotaWindowEntry>,
) {
    for (key, default_mins) in [("primary", 300u64), ("secondary", 10080u64)] {
        let Some(w) = snap.get(key).filter(|v| v.is_object()) else {
            continue;
        };
        let used_percent = if let Some(u) = w
            .get("usedPercent")
            .or_else(|| w.get("used_percent"))
            .or_else(|| w.get("used_percentage"))
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
        {
            round_percent(u)
        } else {
            continue;
        };
        let minutes = w
            .get("windowDurationMins")
            .or_else(|| w.get("window_minutes"))
            .and_then(|v| v.as_u64())
            .filter(|&m| m > 0)
            .unwrap_or(default_mins);
        let resets_at = w
            .get("resetsAt")
            .or_else(|| w.get("resets_at"))
            .or_else(|| w.get("reset_time"))
            .and_then(crate::agent_quota::passive::parse_json_timestamp)
            .filter(|&ts| ts > now || used_percent == 0.0);
        let label = match minutes {
            300 => Some("5 小时".to_string()),
            10080 => Some("7 天".to_string()),
            _ => None,
        };
        out.push(QuotaWindowEntry {
            group: group_name.clone(),
            label,
            minutes,
            used_percent,
            resets_at,
        });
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

fn extract_agy_models(value: &serde_json::Value) -> Vec<String> {
    let Some(groups) = value
        .pointer("/command/data/groups")
        .or_else(|| value.pointer("/data/groups"))
        .or_else(|| value.get("groups"))
        .and_then(|v| v.as_array())
    else {
        return Vec::new();
    };
    let mut models = Vec::new();
    for group in groups {
        let Some(desc) = group.get("description").and_then(|v| v.as_str()) else {
            continue;
        };
        let list_part = desc
            .split_once(':')
            .map(|(_, rhs)| rhs)
            .unwrap_or(desc);
        for item in list_part.split(',') {
            let clean = item.trim();
            if !clean.is_empty() && !models.iter().any(|m: &String| m == clean) {
                models.push(clean.to_string());
                if models.len() >= 8 {
                    return models;
                }
            }
        }
    }
    models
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

    // 429 / 限流触发指数退避（1h -> 6h -> 24h）；先匹配明确 429/quota exceeded，避免把“read rate limits”误判为 429
    const STRICT_RATE_LIMIT_MARKERS: &[&str] = &[
        "429",
        "too many requests",
        "resource_exhausted",
        "rate limit exceeded",
        "rate_limit_exceeded",
        "quota exceeded",
    ];
    if STRICT_RATE_LIMIT_MARKERS.iter().any(|m| combined.contains(m)) {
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
        "chatgpt authentication required",
        "authentication required",
    ];
    if LOGIN_MARKERS.iter().any(|m| combined.contains(m)) {
        return Some(ProbeParseOutcome::LoginRequired);
    }

    if (combined.contains("rate limit") || combined.contains("rate_limit"))
        && !combined.contains("read rate limit")
    {
        return Some(ProbeParseOutcome::RateLimited429 {
            reason_code: "rate_limited_429",
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scutil_proxy_parser_extracts_enabled_http_https_and_socks() {
        let sample = r#"<dictionary> {
  FTPPassive : 1
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7890
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 0
  SOCKSPort : 1080
  SOCKSProxy : 127.0.0.1
}"#;
        let envs = parse_macos_scutil_proxy(sample);
        assert_eq!(
            envs,
            vec![
                ("HTTP_PROXY", "http://127.0.0.1:7890".to_string()),
                ("http_proxy", "http://127.0.0.1:7890".to_string()),
                ("HTTPS_PROXY", "http://127.0.0.1:7890".to_string()),
                ("https_proxy", "http://127.0.0.1:7890".to_string()),
            ]
        );
    }

    #[test]
    fn codex_rate_limits_parser_handles_success_and_login_required() {
        let now = 1_797_300_000_u64;
        let ok_out = CliExecOutput {
            not_found: false,
            unsupported_platform: false,
            timed_out: false,
            exit_code: Some(0),
            stdout: format!(
                "{{\"id\":1,\"result\":{{\"codexHome\":\"/tmp/.codex\"}}}}\n{{\"id\":2,\"result\":{{\"rateLimits\":{{\"limitId\":\"codex\",\"primary\":{{\"usedPercent\":24.5,\"windowDurationMins\":300,\"resetsAt\":{}}},\"secondary\":{{\"usedPercent\":8.0,\"windowDurationMins\":10080,\"resetsAt\":{}}}}}}}}}",
                now + 3600,
                now + 86400
            ),
            stderr: String::new(),
        };
        match parse_codex_rate_limits_output(&ok_out, now) {
            ProbeParseOutcome::Ok { windows, .. } => {
                assert_eq!(windows.len(), 2);
                assert_eq!(windows[0].minutes, 300);
                assert_eq!(windows[0].used_percent, 24.5);
                assert_eq!(windows[1].minutes, 10080);
                assert_eq!(windows[1].used_percent, 8.0);
            }
            other => panic!("unexpected parse result: {other:?}"),
        }

        let auth_err = CliExecOutput {
            not_found: false,
            unsupported_platform: false,
            timed_out: false,
            exit_code: Some(0),
            stdout: r#"{"id":1,"result":{"codexHome":"/tmp"}}
{"error":{"code":-32600,"message":"chatgpt authentication required to read rate limits"},"id":2}"#
                .into(),
            stderr: String::new(),
        };
        assert_eq!(
            parse_codex_rate_limits_output(&auth_err, now),
            ProbeParseOutcome::LoginRequired
        );

        let rl_err = CliExecOutput {
            not_found: false,
            unsupported_platform: false,
            timed_out: false,
            exit_code: Some(1),
            stdout: String::new(),
            stderr: "HTTP 429 Too Many Requests".into(),
        };
        assert_eq!(
            parse_codex_rate_limits_output(&rl_err, now),
            ProbeParseOutcome::RateLimited429 {
                reason_code: "rate_limited_429"
            }
        );
    }
}
