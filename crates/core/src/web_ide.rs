//! 网页版 IDE 托管（目前实现微软官方 `code serve-web` 后端，并预留 [`WebIdeBackend`] 扩展接口）。
//!
//! 协议数据模型始终编译（供手机控制端使用）；受控端进程管理、CLI 下载解压与热切换代理仅在 `host` 特性启用时编译。

use serde::{Deserialize, Serialize};

/// 网页版 IDE 后端类型（预留扩展接口，当前支持微软官方 VS Code `serve-web`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebIdeBackendKind {
    #[default]
    VscodeServeWeb,
}

/// 受控机 VS Code 数据与扩展目录策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebIdeDataMode {
    /// 默认：复用受控机现有的 `~/.vscode/cli` 与 `~/.vscode-server`（沿用已有扩展与设置）
    #[default]
    Reuse,
    /// 隔离：放在 P2PCLI 专属的 `web-ide` 数据目录下，不与现有 VS Code 混用
    Isolated,
}

/// 受控机下载与扩展安装网络模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebIdeProxyMode {
    /// 默认：受控机直连优先；失败或持续慢速（< 150 KB/s）时自动经主控机借网补齐
    #[default]
    Auto,
    /// 仅受控机直连，不借用主控机代理
    Direct,
    /// 始终通过主控机反向代理端口访问外网（可在运行时免重启热切换）
    ControllerProxy,
}

/// 启动过程中的阶段提示
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebIdeStage {
    Checking,
    DownloadingCli,
    ExtractingCli,
    StartingServer,
    DownloadingServer,
    /// `Auto` 模式下受控机直连失败或过慢，请求主控端提供反向代理端口并继续
    NeedProxyFallback,
    SwitchingProxy,
    Ready,
}

/// 受控端网页版 IDE 状态快照
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebIdeStatus {
    pub backend: WebIdeBackendKind,
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_reason: Option<String>,
    pub os: String,
    pub arch: String,
    pub cli_installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_source: Option<String>,
    pub server_cached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_commit: Option<String>,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    pub data_mode: WebIdeDataMode,
    pub proxy_mode: WebIdeProxyMode,
    pub using_controller_proxy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim_port: Option<u16>,
}

/// 启动网页版 IDE 的请求参数
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebIdeStartRequest {
    #[serde(default)]
    pub backend: WebIdeBackendKind,
    #[serde(default)]
    pub data_mode: WebIdeDataMode,
    #[serde(default)]
    pub proxy_mode: WebIdeProxyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_proxy_port: Option<u16>,
    #[serde(default)]
    pub force_update: bool,
    #[serde(default)]
    pub accept_license: bool,
}

/// 流式启动进度事件
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebIdeProgress {
    pub stage: WebIdeStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_bps: Option<u64>,
    pub using_controller_proxy: bool,
    pub message: String,
}

/// 网页版 IDE 就绪信息
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebIdeReadyInfo {
    pub backend: WebIdeBackendKind,
    pub port: u16,
    pub token: String,
    pub reused: bool,
    pub data_mode: WebIdeDataMode,
    pub proxy_mode: WebIdeProxyMode,
    pub using_controller_proxy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
}

/// 根据设备公钥确定性地分配本机转发端口（39100..=48999），保持浏览器 Origin 稳定以保留主题、布局与缓存。
pub fn stable_local_port(endpoint_id: &str) -> u16 {
    let hash = blake3::hash(format!("p2pcli-web-ide:{endpoint_id}").as_bytes());
    let b = hash.as_bytes();
    let val = u16::from_be_bytes([b[0], b[1]]);
    39100 + (val % 9900)
}

/// 将受控端文件夹路径规范化为 VS Code `folder` URL 查询参数所需的格式。
pub fn normalize_remote_folder(folder: &str) -> Option<String> {
    let trimmed = folder.trim();
    if trimmed.is_empty() || trimmed == "\\" {
        return None;
    }
    let slash = trimmed.replace('\\', "/");
    // Windows 盘符路径（例如 C:/Users/a）按 VS Code 约定前置 / 变为 /C:/Users/a
    let is_windows_drive = slash.len() >= 2
        && slash.as_bytes()[0].is_ascii_alphabetic()
        && slash.as_bytes()[1] == b':';
    if is_windows_drive {
        Some(format!("/{slash}"))
    } else {
        Some(slash)
    }
}

/// 严格按 RFC 3986（空格用 `%20`，绝不用 `+`，不留引号/空格/反斜杠）编码查询值，兼容本地端口打开校验。
fn percent_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

/// 生成 `/?tkn=...`（以及可选 `&folder=...`）本地访问路径。
pub fn build_web_ide_url_path(token: &str, folder: Option<&str>) -> String {
    let mut path = format!("/?tkn={}", percent_encode_component(token));
    if let Some(norm) = folder.and_then(normalize_remote_folder) {
        path.push_str("&folder=");
        path.push_str(&percent_encode_component(&norm));
    }
    path
}

// ============================================================================
// 以下仅在启用 `host` 特性的桌面/服务端构建中编译
// ============================================================================

#[cfg(feature = "host")]
mod host_impl {
    use super::*;
    use std::collections::VecDeque;
    use std::ffi::OsStr;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::path::{Component, Path, PathBuf};
    use std::process::Stdio;
    use std::sync::{Arc, Mutex, RwLock};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, anyhow, bail};
    use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
    use tokio::process::{Child, Command};
    use tokio::sync::{OnceCell, mpsc};
    use tokio::task::JoinHandle;
    use tokio::time::{interval, timeout};

    use crate::exec::Group;
    use crate::http_proxy::{LocalProxyShim, ShimUpstream};
    use crate::proto::{Msg, read_msg, write_msg};
    use crate::store::write_private;

    /// 低速判定阈值：持续 6 秒低于 150 KB/s 时触发 `Auto` 代理兜底询问
    const SLOW_SPEED_THRESHOLD_BPS: u64 = 150 * 1024;
    const SLOW_GRACE: Duration = Duration::from_secs(2);
    const SLOW_SUSTAINED: Duration = Duration::from_secs(6);
    const ZERO_PROGRESS_STALL: Duration = Duration::from_secs(18);
    const PROGRESS_INTERVAL: Duration = Duration::from_millis(350);
    const PROXY_REPLY_WAIT: Duration = Duration::from_secs(90);
    const READY_WAIT: Duration = Duration::from_secs(30);
    const DOWNLOAD_WAIT: Duration = Duration::from_secs(20 * 60);

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DetectedCli {
        pub path: PathBuf,
        pub source: &'static str,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ArchiveKind {
        Zip,
        TarGz,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct CliDownloadSpec {
        pub url: String,
        pub archive_kind: ArchiveKind,
        pub binary_name: &'static str,
    }

    /// 网页版 IDE 后端抽象接口，便于未来接入 `code-server`（MIT）等其他实现。
    pub trait WebIdeBackend: Send + Sync {
        fn kind(&self) -> WebIdeBackendKind;
        fn platform_support(&self, os: &str, arch: &str) -> Result<()>;
        fn detect_cli(&self, data_dir: &Path) -> Option<DetectedCli>;
        fn cli_download_spec(&self, os: &str, arch: &str) -> Result<CliDownloadSpec>;
        fn cached_commit(&self, data_dir: &Path, data_mode: WebIdeDataMode) -> Option<String>;
        fn build_serve_args(
            &self,
            data_dir: &Path,
            data_mode: WebIdeDataMode,
            token_file: &Path,
            cached_commit: Option<&str>,
            force_update: bool,
        ) -> Vec<String>;
        fn parse_ready_port(&self, line: &str) -> Option<u16>;
        fn parse_download_progress(&self, line: &str) -> Option<(u64, u64)>;
    }

    #[derive(Debug, Default)]
    pub struct VscodeServeWebBackend {
        managed_cli_only: bool,
    }

    impl VscodeServeWebBackend {
        pub fn new() -> Self {
            Self { managed_cli_only: false }
        }

        /// 强制只从 P2PCLI 托管目录检测/安装独立 CLI（不复用系统桌面版 VS Code），供隔离实测使用。
        pub fn managed_only() -> Self {
            Self { managed_cli_only: true }
        }
    }

    fn cli_data_dir(data_dir: &Path, data_mode: WebIdeDataMode) -> Option<PathBuf> {
        match data_mode {
            WebIdeDataMode::Reuse => dirs::home_dir().map(|h| h.join(".vscode").join("cli")),
            WebIdeDataMode::Isolated => Some(data_dir.join("web-ide").join("cli-data")),
        }
    }

    fn server_data_dir(data_dir: &Path) -> PathBuf {
        data_dir.join("web-ide").join("server-data")
    }

    fn is_commit_sha(s: &str) -> bool {
        s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
    }

    fn dir_non_empty(path: &Path) -> bool {
        path.is_dir() && std::fs::read_dir(path).is_ok_and(|mut it| it.next().is_some())
    }

    fn managed_cli_path(data_dir: &Path) -> PathBuf {
        let bin = if cfg!(windows) { "code.exe" } else { "code" };
        data_dir.join("web-ide").join("cli").join(bin)
    }

    fn desktop_vscode_cli_candidates() -> Vec<PathBuf> {
        let mut list = Vec::new();
        #[cfg(target_os = "macos")]
        {
            list.push(PathBuf::from("/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code-tunnel"));
            if let Some(home) = dirs::home_dir() {
                list.push(home.join("Applications/Visual Studio Code.app/Contents/Resources/app/bin/code-tunnel"));
            }
        }
        #[cfg(windows)]
        {
            for var in ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"] {
                if let Some(base) = std::env::var_os(var) {
                    list.push(PathBuf::from(base).join("Programs/Microsoft VS Code/bin/code-tunnel.exe"));
                }
            }
            if let Some(base) = std::env::var_os("ProgramFiles") {
                list.push(PathBuf::from(base).join("Microsoft VS Code/bin/code-tunnel.exe"));
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            list.push(PathBuf::from("/usr/share/code/bin/code-tunnel"));
            list.push(PathBuf::from("/opt/visual-studio-code/bin/code-tunnel"));
            list.push(PathBuf::from("/snap/code/current/usr/share/code/bin/code-tunnel"));
        }
        list
    }

    fn resolve_cli_on_path() -> Option<DetectedCli> {
        let path_env = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_env) {
            #[cfg(windows)]
            {
                let tunnel = dir.join("code-tunnel.exe");
                if tunnel.is_file() {
                    return Some(DetectedCli { path: tunnel, source: "path" });
                }
                let code_exe = dir.join("code.exe");
                if code_exe.is_file() {
                    return Some(DetectedCli { path: code_exe, source: "path" });
                }
            }
            #[cfg(not(windows))]
            {
                let tunnel = dir.join("code-tunnel");
                if tunnel.is_file() {
                    return Some(DetectedCli { path: tunnel, source: "path" });
                }
                let code = dir.join("code");
                if code.is_file() {
                    // 若是桌面 VS Code 的 bin/code 包装脚本，优先直连同目录原生二进制 code-tunnel，避免进程包装层孤儿进程
                    if let Ok(canon) = std::fs::canonicalize(&code) {
                        let sibling = canon.with_file_name("code-tunnel");
                        if sibling.is_file() {
                            return Some(DetectedCli { path: sibling, source: "desktop_vscode" });
                        }
                    }
                    return Some(DetectedCli { path: code, source: "path" });
                }
            }
        }
        None
    }

    impl WebIdeBackend for VscodeServeWebBackend {
        fn kind(&self) -> WebIdeBackendKind {
            WebIdeBackendKind::VscodeServeWeb
        }

        fn platform_support(&self, os: &str, arch: &str) -> Result<()> {
            self.cli_download_spec(os, arch).map(|_| ())
        }

        fn detect_cli(&self, data_dir: &Path) -> Option<DetectedCli> {
            if !self.managed_cli_only {
                for p in desktop_vscode_cli_candidates() {
                    if p.is_file() {
                        return Some(DetectedCli { path: p, source: "desktop_vscode" });
                    }
                }
            }
            let managed = managed_cli_path(data_dir);
            if managed.is_file() {
                return Some(DetectedCli { path: managed, source: "managed" });
            }
            if !self.managed_cli_only {
                return resolve_cli_on_path();
            }
            None
        }

        fn cli_download_spec(&self, os: &str, arch: &str) -> Result<CliDownloadSpec> {
            let (tag, archive_kind, binary_name) = match (os, arch) {
                ("macos", "aarch64") => ("cli-darwin-arm64", ArchiveKind::Zip, "code"),
                ("macos", "x86_64") => ("cli-darwin-x64", ArchiveKind::Zip, "code"),
                ("windows", "x86_64") => ("cli-win32-x64", ArchiveKind::Zip, "code.exe"),
                ("windows", "aarch64") => ("cli-win32-arm64", ArchiveKind::Zip, "code.exe"),
                ("linux", "x86_64") => ("cli-alpine-x64", ArchiveKind::TarGz, "code"),
                ("linux", "aarch64") => ("cli-alpine-arm64", ArchiveKind::TarGz, "code"),
                ("windows", "x86") => {
                    bail!("微软官方未提供 32 位 Windows 版 VS Code CLI，网页版 VS Code 仅支持 64 位受控机（x64 / ARM64）");
                }
                _ => {
                    bail!("受控机系统暂不支持网页版 VS Code CLI：{os} / {arch}");
                }
            };
            Ok(CliDownloadSpec {
                url: format!("https://code.visualstudio.com/sha/download?build=stable&os={tag}"),
                archive_kind,
                binary_name,
            })
        }

        fn cached_commit(&self, data_dir: &Path, data_mode: WebIdeDataMode) -> Option<String> {
            let serve_web_dir = cli_data_dir(data_dir, data_mode)?.join("serve-web");
            if let Ok(raw) = std::fs::read(serve_web_dir.join("lru.json"))
                && let Ok(list) = serde_json::from_slice::<Vec<String>>(&raw)
            {
                for sha in list {
                    if is_commit_sha(&sha) && dir_non_empty(&serve_web_dir.join(&sha)) {
                        return Some(sha);
                    }
                }
            }
            let entries = std::fs::read_dir(&serve_web_dir).ok()?;
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if is_commit_sha(&name) && dir_non_empty(&entry.path()) {
                    return Some(name.into_owned());
                }
            }
            None
        }

        fn build_serve_args(
            &self,
            data_dir: &Path,
            data_mode: WebIdeDataMode,
            token_file: &Path,
            cached_commit: Option<&str>,
            force_update: bool,
        ) -> Vec<String> {
            let mut args = vec!["--log".to_string(), "trace".to_string()];
            if matches!(data_mode, WebIdeDataMode::Isolated)
                && let Some(dir) = cli_data_dir(data_dir, data_mode)
            {
                args.push("--cli-data-dir".into());
                args.push(dir.display().to_string());
            }
            args.extend([
                "serve-web".into(),
                "--host".into(),
                "127.0.0.1".into(),
                "--port".into(),
                "0".into(),
                "--connection-token-file".into(),
                token_file.display().to_string(),
                "--accept-server-license-terms".into(),
                "--disable-telemetry".into(),
            ]);
            if matches!(data_mode, WebIdeDataMode::Isolated) {
                args.push("--server-data-dir".into());
                args.push(server_data_dir(data_dir).display().to_string());
            }
            if !force_update && let Some(sha) = cached_commit {
                args.push("--commit-id".into());
                args.push(sha.to_string());
            }
            args
        }

        fn parse_ready_port(&self, line: &str) -> Option<u16> {
            let clean = strip_ansi(line);
            let lower = clean.to_ascii_lowercase();
            if !lower.contains("web ui available at") {
                return None;
            }
            for prefix in ["http://127.0.0.1:", "http://localhost:"] {
                if let Some(idx) = lower.find(prefix) {
                    let rest = &clean[idx + prefix.len()..];
                    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(port) = digits.parse::<u16>()
                        && port > 0
                    {
                        return Some(port);
                    }
                }
            }
            None
        }

        fn parse_download_progress(&self, line: &str) -> Option<(u64, u64)> {
            let clean = strip_ansi(line);
            let lower = clean.to_ascii_lowercase();
            let marker = "downloading server:";
            let idx = lower.find(marker)?;
            let rest = clean[idx + marker.len()..].trim();
            let (done_str, tail) = rest.split_once('/')?;
            let done_digits: String = done_str.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            let total_digits: String = tail.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
            let done = done_digits.parse::<u64>().ok()?;
            let total = total_digits.parse::<u64>().ok()?;
            if total == 0 { None } else { Some((done, total)) }
        }
    }

    fn strip_ansi(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                if chars.peek() == Some(&'[') {
                    chars.next();
                    while let Some(n) = chars.next() {
                        if n.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn path_has_parent_ref(p: &Path) -> bool {
        p.components().any(|c| matches!(c, Component::ParentDir))
    }

    fn extract_cli_binary(archive_path: &Path, archive_kind: ArchiveKind, binary_name: &str, dest_path: &Path) -> Result<()> {
        if let Some(parent) = dest_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp_path = dest_path.with_extension("extract.tmp");
        let _ = std::fs::remove_file(&tmp_path);
        let target_name = OsStr::new(binary_name);

        match archive_kind {
            ArchiveKind::Zip => {
                let file = File::open(archive_path).context("打开下载的压缩包失败")?;
                let mut archive = zip::ZipArchive::new(file).context("解析 zip 压缩包失败")?;
                let mut found = false;
                for i in 0..archive.len() {
                    let mut entry = archive.by_index(i)?;
                    if !entry.is_file() {
                        continue;
                    }
                    let Some(enclosed) = entry.enclosed_name() else {
                        continue;
                    };
                    if enclosed.file_name() == Some(target_name) {
                        let mut out = OpenOptions::new().create(true).write(true).truncate(true).open(&tmp_path)?;
                        std::io::copy(&mut entry, &mut out)?;
                        out.flush()?;
                        found = true;
                        break;
                    }
                }
                if !found {
                    let _ = std::fs::remove_file(&tmp_path);
                    bail!("压缩包中未找到可执行文件 {binary_name}");
                }
            }
            ArchiveKind::TarGz => {
                let file = File::open(archive_path).context("打开下载的压缩包失败")?;
                let gz = flate2::read::GzDecoder::new(file);
                let mut archive = tar::Archive::new(gz);
                let mut found = false;
                for item in archive.entries().context("解析 tar.gz 压缩包失败")? {
                    let mut entry = item?;
                    if !entry.header().entry_type().is_file() {
                        continue;
                    }
                    let path = entry.path()?;
                    if path_has_parent_ref(&path) {
                        continue;
                    }
                    if path.file_name() == Some(target_name) {
                        let mut out = OpenOptions::new().create(true).write(true).truncate(true).open(&tmp_path)?;
                        std::io::copy(&mut entry, &mut out)?;
                        out.flush()?;
                        found = true;
                        break;
                    }
                }
                if !found {
                    let _ = std::fs::remove_file(&tmp_path);
                    bail!("压缩包中未找到可执行文件 {binary_name}");
                }
            }
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&tmp_path)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&tmp_path, perms)?;
        }
        std::fs::rename(&tmp_path, dest_path).context("写入可执行文件失败")?;
        Ok(())
    }

    struct RunningServer {
        child: Child,
        group: Group,
        _pumps: Vec<JoinHandle<()>>,
        port: u16,
        token: String,
        token_file: PathBuf,
        data_mode: WebIdeDataMode,
        proxy_mode: WebIdeProxyMode,
        using_controller_proxy: bool,
        commit_id: Option<String>,
    }

    impl Drop for RunningServer {
        fn drop(&mut self) {
            for h in &self._pumps {
                h.abort();
            }
            let _ = std::fs::remove_file(&self.token_file);
        }
    }

    pub struct WebIdeManager {
        data_dir: PathBuf,
        backend: RwLock<Arc<dyn WebIdeBackend>>,
        shim: OnceCell<Arc<LocalProxyShim>>,
        start_lock: tokio::sync::Mutex<()>,
        running: Mutex<Option<RunningServer>>,
    }

    impl WebIdeManager {
        pub fn new(data_dir: &Path) -> Self {
            Self::with_backend(data_dir, Arc::new(VscodeServeWebBackend::new()))
        }

        pub fn with_backend(data_dir: &Path, backend: Arc<dyn WebIdeBackend>) -> Self {
            Self {
                data_dir: data_dir.to_path_buf(),
                backend: RwLock::new(backend),
                shim: OnceCell::new(),
                start_lock: tokio::sync::Mutex::new(()),
                running: Mutex::new(None),
            }
        }

        /// 运行时替换 Web IDE 后端实现（供预留扩展及隔离实测使用）。
        pub fn set_backend(&self, backend: Arc<dyn WebIdeBackend>) {
            *self.backend.write().unwrap() = backend;
        }

        fn backend(&self) -> Arc<dyn WebIdeBackend> {
            self.backend.read().unwrap().clone()
        }

        async fn ensure_shim(&self, initial: ShimUpstream) -> Result<Arc<LocalProxyShim>> {
            let shim = self
                .shim
                .get_or_try_init(|| async { LocalProxyShim::start(initial).await.map(Arc::new) })
                .await?
                .clone();
            Ok(shim)
        }

        fn check_running_alive(&self) -> bool {
            let mut guard = self.running.lock().unwrap();
            let Some(srv) = guard.as_mut() else {
                return false;
            };
            match srv.child.try_wait() {
                Ok(None) => true,
                _ => {
                    if let Some(mut old) = guard.take() {
                        old.group.armed = false;
                    }
                    false
                }
            }
        }

        pub fn status(&self, data_mode: WebIdeDataMode) -> WebIdeStatus {
            let backend = self.backend();
            let alive = self.check_running_alive();
            let support = backend.platform_support(std::env::consts::OS, std::env::consts::ARCH);
            let detected = backend.detect_cli(&self.data_dir);
            let cached = backend.cached_commit(&self.data_dir, data_mode);
            let shim = self.shim.get();
            let shim_port = shim.map(|s| s.port());
            let guard = self.running.lock().unwrap();
            let (running, port, token, active_data_mode, proxy_mode, using_controller_proxy) = match (alive, guard.as_ref()) {
                (true, Some(srv)) => (true, Some(srv.port), Some(srv.token.clone()), srv.data_mode, srv.proxy_mode, srv.using_controller_proxy),
                _ => {
                    let (mode, using) = match shim.map(|s| s.upstream()) {
                        Some(ShimUpstream::HttpProxy(_)) => (WebIdeProxyMode::ControllerProxy, true),
                        _ => (WebIdeProxyMode::Auto, false),
                    };
                    (false, None, None, data_mode, mode, using)
                }
            };
            WebIdeStatus {
                backend: backend.kind(),
                supported: support.is_ok(),
                unsupported_reason: support.err().map(|e| format!("{e:#}")),
                os: std::env::consts::OS.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                cli_installed: detected.is_some(),
                cli_source: detected.map(|d| d.source.to_string()),
                server_cached: cached.is_some(),
                cached_commit: cached,
                running,
                port,
                token,
                data_mode: active_data_mode,
                proxy_mode,
                using_controller_proxy,
                shim_port,
            }
        }

        /// 在不重启 `code serve-web` 的前提下热切换本地 Proxy Shim 上游出口。
        pub async fn set_proxy(&self, proxy_mode: WebIdeProxyMode, reverse_proxy_port: Option<u16>) -> Result<(WebIdeProxyMode, bool)> {
            let (upstream, using_controller_proxy) = match (proxy_mode, reverse_proxy_port) {
                (WebIdeProxyMode::Direct, _) => (ShimUpstream::Direct, false),
                (WebIdeProxyMode::ControllerProxy, Some(port)) => (ShimUpstream::HttpProxy(port), true),
                (WebIdeProxyMode::ControllerProxy, None) => bail!("切换到主控机代理时必须提供反向代理端口"),
                (WebIdeProxyMode::Auto, Some(port)) => (ShimUpstream::HttpProxy(port), true),
                (WebIdeProxyMode::Auto, None) => (ShimUpstream::Direct, false),
            };
            if let Some(shim) = self.shim.get() {
                shim.set_upstream(upstream, using_controller_proxy);
            } else {
                let shim = self.ensure_shim(upstream).await?;
                shim.set_upstream(upstream, using_controller_proxy);
            }
            if let Some(srv) = self.running.lock().unwrap().as_mut() {
                srv.proxy_mode = proxy_mode;
                srv.using_controller_proxy = using_controller_proxy;
            }
            Ok((proxy_mode, using_controller_proxy))
        }

        pub async fn stop(&self) -> Result<()> {
            let taken = {
                let mut guard = self.running.lock().unwrap();
                guard.take()
            };
            if let Some(mut srv) = taken {
                terminate_server(&mut srv).await;
            }
            Ok(())
        }

        pub async fn serve_start<R, W>(
            &self,
            request: WebIdeStartRequest,
            recv: &mut R,
            send: &mut W,
        ) -> Result<()>
        where
            R: AsyncRead + Unpin,
            W: AsyncWrite + Unpin,
        {
            let _gate = self.start_lock.lock().await;
            let backend = self.backend();
            if !request.accept_license {
                bail!("使用网页版 VS Code 前请先同意微软许可条款");
            }
            backend.platform_support(std::env::consts::OS, std::env::consts::ARCH)?;

            // 如果已有兼容的活进程且不要求强制更新，直接复用；按需热更新代理模式
            if !request.force_update && self.check_running_alive() {
                let same_mode = self
                    .running
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|s| s.data_mode == request.data_mode);
                if same_mode {
                    if matches!(request.proxy_mode, WebIdeProxyMode::Direct | WebIdeProxyMode::ControllerProxy)
                        || request.reverse_proxy_port.is_some()
                    {
                        let _ = self.set_proxy(request.proxy_mode, request.reverse_proxy_port).await?;
                    }
                    let info = {
                        let guard = self.running.lock().unwrap();
                        let srv = guard.as_ref().expect("alive");
                        WebIdeReadyInfo {
                            backend: backend.kind(),
                            port: srv.port,
                            token: srv.token.clone(),
                            reused: true,
                            data_mode: srv.data_mode,
                            proxy_mode: srv.proxy_mode,
                            using_controller_proxy: srv.using_controller_proxy,
                            commit_id: srv.commit_id.clone(),
                        }
                    };
                    write_msg(send, &Msg::WebIdeReady { info }).await?;
                    send.flush().await?;
                    return Ok(());
                }
            }

            // 需要新起（数据目录模式切换或检查更新）：先停掉旧实例
            let old = self.running.lock().unwrap().take();
            if let Some(mut old) = old {
                terminate_server(&mut old).await;
            }

            let initial_upstream = match request.proxy_mode {
                WebIdeProxyMode::ControllerProxy => {
                    let port = request
                        .reverse_proxy_port
                        .ok_or_else(|| anyhow!("已选择借用主控机网络，但未提供反向代理端口"))?;
                    ShimUpstream::HttpProxy(port)
                }
                WebIdeProxyMode::Direct | WebIdeProxyMode::Auto => ShimUpstream::Direct,
            };
            let shim = self.ensure_shim(initial_upstream).await?;
            shim.set_upstream(initial_upstream, false);
            let mut using_controller_proxy = matches!(initial_upstream, ShimUpstream::HttpProxy(_));
            let mut fallback_attempted = using_controller_proxy || request.proxy_mode != WebIdeProxyMode::Auto;

            emit_progress(
                send,
                WebIdeStage::Checking,
                None,
                None,
                None,
                None,
                using_controller_proxy,
                "正在检查受控机 VS Code CLI 与服务端缓存…",
            )
            .await?;

            // 第 1 步：确保受控机有可用的 VS Code CLI
            let cli_path = match backend.detect_cli(&self.data_dir) {
                Some(detected) => detected.path,
                None => {
                    self.ensure_cli_via_shim(
                        &shim,
                        request.proxy_mode,
                        &mut using_controller_proxy,
                        &mut fallback_attempted,
                        recv,
                        send,
                    )
                    .await?
                }
            };

            // 第 2 步：启动 `code serve-web` 并通过 localhost 预热触发服务端包按需下载，直到 200 就绪
            let running = self
                .start_and_warmup_server(
                    &cli_path,
                    &shim,
                    request.data_mode,
                    request.proxy_mode,
                    request.force_update,
                    &mut using_controller_proxy,
                    &mut fallback_attempted,
                    recv,
                    send,
                )
                .await?;

            let info = WebIdeReadyInfo {
                backend: backend.kind(),
                port: running.port,
                token: running.token.clone(),
                reused: false,
                data_mode: running.data_mode,
                proxy_mode: running.proxy_mode,
                using_controller_proxy: running.using_controller_proxy,
                commit_id: running.commit_id.clone(),
            };
            *self.running.lock().unwrap() = Some(running);
            write_msg(send, &Msg::WebIdeReady { info }).await?;
            send.flush().await?;
            Ok(())
        }

        async fn ensure_cli_via_shim<R, W>(
            &self,
            shim: &Arc<LocalProxyShim>,
            proxy_mode: WebIdeProxyMode,
            using_controller_proxy: &mut bool,
            fallback_attempted: &mut bool,
            recv: &mut R,
            send: &mut W,
        ) -> Result<PathBuf>
        where
            R: AsyncRead + Unpin,
            W: AsyncWrite + Unpin,
        {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let spec = self.backend().cli_download_spec(std::env::consts::OS, std::env::consts::ARCH)?;
            let cli_dest = managed_cli_path(&self.data_dir);
            let archive_path = cli_dest.with_file_name(match spec.archive_kind {
                ArchiveKind::Zip => "cli.download.zip",
                ArchiveKind::TarGz => "cli.download.tar.gz",
            });
            if let Some(parent) = archive_path.parent() {
                std::fs::create_dir_all(parent)?;
            }

            loop {
                let client = reqwest::Client::builder()
                    .proxy(reqwest::Proxy::all(shim.proxy_url())?)
                    .connect_timeout(Duration::from_secs(15))
                    .build()?;

                enum AttemptOutcome {
                    Ok,
                    NeedFallback(String),
                    Err(anyhow::Error),
                }

                let outcome = match timeout(DOWNLOAD_WAIT, async {
                    let mut resp = match client.get(&spec.url).send().await.and_then(|r| r.error_for_status()) {
                        Ok(r) => r,
                        Err(e) => {
                            let msg = format!("下载 VS Code CLI 失败：{e}");
                            return if proxy_mode == WebIdeProxyMode::Auto && !*using_controller_proxy && !*fallback_attempted {
                                AttemptOutcome::NeedFallback(msg)
                            } else {
                                AttemptOutcome::Err(anyhow!("{msg}"))
                            };
                        }
                    };
                    let total = resp.content_length();
                    let part_path = archive_path.with_extension("part");
                    let mut out = match tokio::fs::File::create(&part_path).await {
                        Ok(f) => f,
                        Err(e) => return AttemptOutcome::Err(e.into()),
                    };
                    let mut downloaded = 0u64;
                    let mut window_bytes = 0u64;
                    let mut window_start = Instant::now();
                    let started_at = Instant::now();
                    let mut slow_since: Option<Instant> = None;
                    let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
                    let mut tick = interval(Duration::from_millis(500));
                    tick.tick().await;

                    loop {
                        tokio::select! {
                            chunk = resp.chunk() => {
                                match chunk {
                                    Ok(Some(bytes)) => {
                                        use tokio::io::AsyncWriteExt;
                                        if let Err(e) = out.write_all(&bytes).await {
                                            return AttemptOutcome::Err(e.into());
                                        }
                                        let len = bytes.len() as u64;
                                        downloaded += len;
                                        window_bytes += len;
                                    }
                                    Ok(None) => {
                                        if let Err(e) = out.flush().await {
                                            return AttemptOutcome::Err(e.into());
                                        }
                                        drop(out);
                                        if let Err(e) = tokio::fs::rename(&part_path, &archive_path).await {
                                            return AttemptOutcome::Err(e.into());
                                        }
                                        let _ = emit_progress(
                                            send,
                                            WebIdeStage::DownloadingCli,
                                            Some(downloaded),
                                            total,
                                            total.map(|t| if t > 0 { (downloaded as f32 / t as f32) * 100.0 } else { 100.0 }),
                                            None,
                                            *using_controller_proxy,
                                            "VS Code CLI 下载完成",
                                        ).await;
                                        return AttemptOutcome::Ok;
                                    }
                                    Err(e) => {
                                        let msg = format!("下载 VS Code CLI 中断：{e}");
                                        return if proxy_mode == WebIdeProxyMode::Auto && !*using_controller_proxy && !*fallback_attempted {
                                            AttemptOutcome::NeedFallback(msg)
                                        } else {
                                            AttemptOutcome::Err(anyhow!("{msg}"))
                                        };
                                    }
                                }
                            }
                            _ = tick.tick() => {
                                let dt = window_start.elapsed().as_secs_f64();
                                let speed = if dt > 0.2 { (window_bytes as f64 / dt) as u64 } else { 0 };
                                if dt >= 3.0 {
                                    window_bytes = 0;
                                    window_start = Instant::now();
                                }
                                if last_emit.elapsed() >= PROGRESS_INTERVAL {
                                    last_emit = Instant::now();
                                    let _ = emit_progress(
                                        send,
                                        WebIdeStage::DownloadingCli,
                                        Some(downloaded),
                                        total,
                                        total.map(|t| if t > 0 { (downloaded as f32 / t as f32) * 100.0 } else { 0.0 }),
                                        Some(speed),
                                        *using_controller_proxy,
                                        "正在下载官方 VS Code CLI…",
                                    ).await;
                                }
                                if proxy_mode == WebIdeProxyMode::Auto && !*using_controller_proxy && !*fallback_attempted && started_at.elapsed() >= SLOW_GRACE {
                                    if dt >= 1.5 && speed < SLOW_SPEED_THRESHOLD_BPS {
                                        let since = *slow_since.get_or_insert_with(Instant::now);
                                        if since.elapsed() >= SLOW_SUSTAINED {
                                            return AttemptOutcome::NeedFallback("受控机直连下载 VS Code CLI 过慢，建议切换经主控机代理下载".into());
                                        }
                                    } else if speed >= SLOW_SPEED_THRESHOLD_BPS {
                                        slow_since = None;
                                    }
                                }
                            }
                        }
                    }
                })
                .await
                {
                    Ok(o) => o,
                    Err(_) => AttemptOutcome::Err(anyhow!("下载 VS Code CLI 超时")),
                };

                match outcome {
                    AttemptOutcome::Ok => break,
                    AttemptOutcome::Err(e) => return Err(e),
                    AttemptOutcome::NeedFallback(reason) => {
                        *fallback_attempted = true;
                        let switched = negotiate_proxy_fallback(shim, recv, send, &reason).await?;
                        if switched {
                            *using_controller_proxy = true;
                        } else {
                            // 若连不上（不仅是慢）且主控端明确拒绝/无代理，继续直连重试已无意义，除非仅速度慢
                            if reason.contains("失败") || reason.contains("中断") {
                                bail!("{reason}");
                            }
                        }
                    }
                }
            }

            emit_progress(
                send,
                WebIdeStage::ExtractingCli,
                None,
                None,
                None,
                None,
                *using_controller_proxy,
                "正在解压并校验 VS Code CLI…",
            )
            .await?;

            let archive_clone = archive_path.clone();
            let cli_dest_clone = cli_dest.clone();
            let binary_name = spec.binary_name;
            let archive_kind = spec.archive_kind;
            tokio::task::spawn_blocking(move || extract_cli_binary(&archive_clone, archive_kind, binary_name, &cli_dest_clone))
                .await??;
            let _ = std::fs::remove_file(&archive_path);
            Ok(cli_dest)
        }

        #[allow(clippy::too_many_arguments)]
        async fn start_and_warmup_server<R, W>(
            &self,
            cli_path: &Path,
            shim: &Arc<LocalProxyShim>,
            data_mode: WebIdeDataMode,
            proxy_mode: WebIdeProxyMode,
            force_update: bool,
            using_controller_proxy: &mut bool,
            fallback_attempted: &mut bool,
            recv: &mut R,
            send: &mut W,
        ) -> Result<RunningServer>
        where
            R: AsyncRead + Unpin,
            W: AsyncWrite + Unpin,
        {
            let _ = rustls::crypto::ring::default_provider().install_default();
            loop {
                let web_ide_dir = self.data_dir.join("web-ide");
                std::fs::create_dir_all(&web_ide_dir)?;
                let token: String = format!("{:032x}{:016x}", rand::random::<u128>(), rand::random::<u64>());
                let token_file = web_ide_dir.join(format!("token-{}-{}", std::process::id(), rand::random::<u32>()));
                write_private(&token_file, token.as_bytes())?;

                let backend = self.backend();
                let cached_commit = backend.cached_commit(&self.data_dir, data_mode);
                let args = backend.build_serve_args(
                    &self.data_dir,
                    data_mode,
                    &token_file,
                    cached_commit.as_deref(),
                    force_update,
                );

                emit_progress(
                    send,
                    WebIdeStage::StartingServer,
                    None,
                    None,
                    None,
                    None,
                    *using_controller_proxy,
                    "正在受控机启动 code serve-web 服务…",
                )
                .await?;

                let mut cmd = Command::new(cli_path);
                cmd.args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                #[cfg(unix)]
                cmd.process_group(0);
                #[cfg(windows)]
                cmd.creation_flags(crate::exec::CREATE_NO_WINDOW);

                let proxy_url = shim.proxy_url();
                let no_proxy = "localhost,127.0.0.1,::1";
                cmd.env("HTTP_PROXY", &proxy_url).env("HTTPS_PROXY", &proxy_url).env("NO_PROXY", no_proxy);
                #[cfg(not(windows))]
                cmd.env("http_proxy", &proxy_url).env("https_proxy", &proxy_url).env("no_proxy", no_proxy);

                let mut child = cmd.spawn().with_context(|| format!("启动 {} 失败", cli_path.display()))?;
                let group = Group { pid: child.id(), armed: true };
                let (line_tx, mut line_rx) = mpsc::unbounded_channel::<String>();
                let mut pumps = Vec::new();
                if let Some(out) = child.stdout.take() {
                    pumps.push(pump_lines(out, line_tx.clone()));
                }
                if let Some(err) = child.stderr.take() {
                    pumps.push(pump_lines(err, line_tx.clone()));
                }
                drop(line_tx);

                let mut tail = VecDeque::with_capacity(40);
                let serve_port = match timeout(READY_WAIT, async {
                    loop {
                        tokio::select! {
                            line = line_rx.recv() => match line {
                                Some(l) => {
                                    tracing::debug!(line = %l, "code serve-web stdout/stderr");
                                    if let Some(port) = backend.parse_ready_port(&l) {
                                        return Ok(port);
                                    }
                                    push_tail(&mut tail, l);
                                }
                                None => {
                                    let status = child.wait().await.ok();
                                    bail!("code serve-web 在就绪前退出（{status:?}）：{}", join_tail(&tail));
                                }
                            },
                            status = child.wait() => {
                                bail!("code serve-web 意外退出（{status:?}）：{}", join_tail(&tail));
                            }
                        }
                    }
                })
                .await
                {
                    Ok(Ok(p)) => p,
                    Ok(Err(e)) => {
                        group.kill();
                        return Err(e);
                    }
                    Err(_) => {
                        group.kill();
                        bail!("等待 code serve-web 监听端口超时：{}", join_tail(&tail));
                    }
                };

                // 启动后台继续消耗日志，避免管道写满导致子进程 SIGPIPE，同时继续向预热循环转发日志
                let (startup_tx, mut startup_rx) = mpsc::unbounded_channel::<String>();
                let drain_handle = tokio::spawn(async move {
                    let mut forward_open = true;
                    while let Some(l) = line_rx.recv().await {
                        if forward_open && startup_tx.send(l).is_err() {
                            forward_open = false;
                        }
                    }
                });
                pumps.push(drain_handle);

                // 触发 GET http://127.0.0.1:{serve_port}/?tkn={token}，202=正在下载服务端包，302/200=已完全就绪
                let local_client = reqwest::Client::builder()
                    .no_proxy()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(10))
                    .build()?;
                let base_origin = format!("http://127.0.0.1:{serve_port}");
                let warmup_url = format!("{base_origin}/?tkn={token}");

                let started_at = Instant::now();
                let mut last_emit = Instant::now() - PROGRESS_INTERVAL;
                let mut last_shim_bytes = shim.bytes_transferred();
                let mut window_bytes = 0u64;
                let mut window_start = Instant::now();
                let mut parsed_done = 0u64;
                let mut parsed_total: Option<u64> = None;
                let mut slow_since: Option<Instant> = None;
                let mut last_progress_at = Instant::now();
                let mut poll = interval(Duration::from_millis(650));

                enum WarmupOutcome {
                    Ready,
                    RetryWithProxy(String),
                    Fail(anyhow::Error),
                }

                let warmup = timeout(DOWNLOAD_WAIT, async {
                    loop {
                        tokio::select! {
                            _ = poll.tick() => {
                                let now_shim = shim.bytes_transferred();
                                if now_shim > last_shim_bytes {
                                    let delta = now_shim - last_shim_bytes;
                                    last_shim_bytes = now_shim;
                                    window_bytes += delta;
                                    last_progress_at = Instant::now();
                                }

                                let resp = local_client.get(&warmup_url).send().await;
                                match resp {
                                    Ok(r) if r.status().as_u16() == 200 => {
                                        return WarmupOutcome::Ready;
                                    }
                                    Ok(r) if r.status().is_redirection() => {
                                        if let Some(loc) = r.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()) {
                                            let next_url = if loc.starts_with("http://") || loc.starts_with("https://") {
                                                loc.to_string()
                                            } else if loc.starts_with('/') {
                                                format!("{base_origin}{loc}")
                                            } else {
                                                format!("{base_origin}/{loc}")
                                            };
                                            if let Ok(r2) = local_client
                                                .get(&next_url)
                                                .header(reqwest::header::COOKIE, format!("vscode-tkn={token}"))
                                                .send()
                                                .await
                                                && r2.status().as_u16() == 200
                                            {
                                                return WarmupOutcome::Ready;
                                            }
                                        }
                                    }
                                    Ok(r) if r.status().as_u16() == 202 => {
                                        let dt = window_start.elapsed().as_secs_f64();
                                        let speed = if dt > 0.2 { (window_bytes as f64 / dt) as u64 } else { 0 };
                                        if dt >= 3.0 {
                                            window_bytes = 0;
                                            window_start = Instant::now();
                                        }
                                        if last_emit.elapsed() >= PROGRESS_INTERVAL {
                                            last_emit = Instant::now();
                                            let msg = if parsed_total.is_some() {
                                                "正在下载 VS Code 网页服务端组件（约 250 MB，完成后秒开）…"
                                            } else {
                                                "正在准备 VS Code 网页服务端…"
                                            };
                                            let _ = emit_progress(
                                                send,
                                                WebIdeStage::DownloadingServer,
                                                Some(parsed_done.max(window_bytes)),
                                                parsed_total,
                                                parsed_total.map(|t| if t > 0 { (parsed_done as f32 / t as f32) * 100.0 } else { 0.0 }),
                                                Some(speed),
                                                *using_controller_proxy,
                                                msg,
                                            ).await;
                                        }
                                        let download_done = parsed_total.is_some_and(|t| parsed_done >= t);
                                        if !download_done && proxy_mode == WebIdeProxyMode::Auto && !*using_controller_proxy && !*fallback_attempted && started_at.elapsed() >= SLOW_GRACE {
                                            if (dt >= 1.5 && speed < SLOW_SPEED_THRESHOLD_BPS) || last_progress_at.elapsed() >= ZERO_PROGRESS_STALL {
                                                let since = *slow_since.get_or_insert_with(Instant::now);
                                                if since.elapsed() >= SLOW_SUSTAINED || last_progress_at.elapsed() >= ZERO_PROGRESS_STALL {
                                                    return WarmupOutcome::RetryWithProxy("受控机直连下载 VS Code 服务端过慢或卡住，建议经主控机代理下载".into());
                                                }
                                            } else if speed >= SLOW_SPEED_THRESHOLD_BPS {
                                                slow_since = None;
                                            }
                                        }
                                    }
                                    Ok(r) => {
                                        let status = r.status();
                                        let body = r.text().await.unwrap_or_default();
                                        let msg = format!("code serve-web 预热返回 {status}：{body}");
                                        if proxy_mode == WebIdeProxyMode::Auto && !*using_controller_proxy && !*fallback_attempted {
                                            return WarmupOutcome::RetryWithProxy(msg);
                                        }
                                        return WarmupOutcome::Fail(anyhow!("{msg}\n日志：{}", join_tail(&tail)));
                                    }
                                    Err(e) => {
                                        if let Ok(Some(exit)) = child.try_wait() {
                                            return WarmupOutcome::Fail(anyhow!("code serve-web 已退出（{exit}）：{}", join_tail(&tail)));
                                        }
                                        tracing::debug!("预热探测本地端口暂时失败：{e}");
                                    }
                                }
                            }
                            line = startup_rx.recv() => {
                                if let Some(l) = line {
                                    if let Some((done, total)) = backend.parse_download_progress(&l) {
                                        parsed_done = done;
                                        parsed_total = Some(total);
                                        last_progress_at = Instant::now();
                                        if last_emit.elapsed() >= PROGRESS_INTERVAL {
                                            last_emit = Instant::now();
                                            let dt = window_start.elapsed().as_secs_f64();
                                            let speed = if dt > 0.2 { (window_bytes as f64 / dt) as u64 } else { 0 };
                                            let _ = emit_progress(
                                                send,
                                                WebIdeStage::DownloadingServer,
                                                Some(done),
                                                Some(total),
                                                Some((done as f32 / total as f32) * 100.0),
                                                Some(speed),
                                                *using_controller_proxy,
                                                "正在下载 VS Code 网页服务端组件…",
                                            ).await;
                                        }
                                    } else {
                                        let lower = l.to_ascii_lowercase();
                                        if (lower.contains("error downloading") || lower.contains("failed to download"))
                                            && proxy_mode == WebIdeProxyMode::Auto
                                            && !*using_controller_proxy
                                            && !*fallback_attempted
                                        {
                                            return WarmupOutcome::RetryWithProxy(format!("受控机下载服务端报错：{l}"));
                                        }
                                        push_tail(&mut tail, l);
                                    }
                                }
                            }
                            exit = child.wait() => {
                                return WarmupOutcome::Fail(anyhow!("code serve-web 在下载完成前退出（{exit:?}）：{}", join_tail(&tail)));
                            }
                        }
                    }
                })
                .await;

                drop(startup_rx);

                match warmup {
                    Ok(WarmupOutcome::Ready) => {
                        let final_commit = cached_commit.or_else(|| backend.cached_commit(&self.data_dir, data_mode));
                        return Ok(RunningServer {
                            child,
                            group,
                            _pumps: pumps,
                            port: serve_port,
                            token,
                            token_file,
                            data_mode,
                            proxy_mode: if *using_controller_proxy && proxy_mode == WebIdeProxyMode::Auto {
                                WebIdeProxyMode::Auto
                            } else {
                                proxy_mode
                            },
                            using_controller_proxy: *using_controller_proxy,
                            commit_id: final_commit,
                        });
                    }
                    Ok(WarmupOutcome::RetryWithProxy(reason)) => {
                        *fallback_attempted = true;
                        let mut srv = RunningServer {
                            child,
                            group,
                            _pumps: pumps,
                            port: serve_port,
                            token,
                            token_file,
                            data_mode,
                            proxy_mode,
                            using_controller_proxy: *using_controller_proxy,
                            commit_id: cached_commit,
                        };
                        let switched = negotiate_proxy_fallback(shim, recv, send, &reason).await?;
                        if switched {
                            *using_controller_proxy = true;
                            terminate_server(&mut srv).await;
                            continue;
                        } else {
                            // 若只是速度慢且用户继续等直连，则不必重杀进程？上面已离开 select；若未切代理则按需重启或直接沿用当前环境再试一次
                            terminate_server(&mut srv).await;
                            continue;
                        }
                    }
                    Ok(WarmupOutcome::Fail(e)) => {
                        group.kill();
                        let _ = std::fs::remove_file(&token_file);
                        return Err(e);
                    }
                    Err(_) => {
                        group.kill();
                        let _ = std::fs::remove_file(&token_file);
                        bail!("准备 VS Code 网页服务端超时：{}", join_tail(&tail));
                    }
                }
            }
        }
    }

    async fn negotiate_proxy_fallback<R, W>(
        shim: &Arc<LocalProxyShim>,
        recv: &mut R,
        send: &mut W,
        reason: &str,
    ) -> Result<bool>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        emit_progress(
            send,
            WebIdeStage::NeedProxyFallback,
            None,
            None,
            None,
            None,
            false,
            reason,
        )
        .await?;
        let reply = timeout(PROXY_REPLY_WAIT, read_msg(recv))
            .await
            .map_err(|_| anyhow!("等待主控端协商代理超时"))??;
        match reply {
            Msg::WebIdeSetProxy { proxy_mode: _, reverse_proxy_port: Some(port) } => {
                shim.set_upstream(ShimUpstream::HttpProxy(port), true);
                emit_progress(
                    send,
                    WebIdeStage::SwitchingProxy,
                    None,
                    None,
                    None,
                    None,
                    true,
                    "已热切换到主控机网络通道，正在继续下载…",
                )
                .await?;
                Ok(true)
            }
            Msg::WebIdeSetProxy { reverse_proxy_port: None, .. } => Ok(false),
            Msg::Error { message } => bail!("{message}"),
            other => bail!("等待代理协商回复时收到意外消息：{other:?}"),
        }
    }

    async fn emit_progress<W: AsyncWrite + Unpin>(
        send: &mut W,
        stage: WebIdeStage,
        downloaded_bytes: Option<u64>,
        total_bytes: Option<u64>,
        percent: Option<f32>,
        speed_bps: Option<u64>,
        using_controller_proxy: bool,
        message: impl Into<String>,
    ) -> Result<()> {
        write_msg(
            send,
            &Msg::WebIdeProgress {
                progress: WebIdeProgress {
                    stage,
                    downloaded_bytes,
                    total_bytes,
                    percent,
                    speed_bps,
                    using_controller_proxy,
                    message: message.into(),
                },
            },
        )
        .await?;
        send.flush().await?;
        Ok(())
    }

    fn pump_lines<R: AsyncRead + Unpin + Send + 'static>(pipe: R, tx: mpsc::UnboundedSender<String>) -> JoinHandle<()> {
        tokio::spawn(async move {
            let mut reader = BufReader::new(pipe).lines();
            while let Ok(Some(line)) = reader.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })
    }

    fn push_tail(tail: &mut VecDeque<String>, line: String) {
        if tail.len() >= 40 {
            tail.pop_front();
        }
        tail.push_back(line);
    }

    fn join_tail(tail: &VecDeque<String>) -> String {
        tail.iter().cloned().collect::<Vec<_>>().join(" | ")
    }

    async fn terminate_server(srv: &mut RunningServer) {
        srv.group.term();
        let waited = timeout(Duration::from_secs(2), srv.child.wait()).await;
        if !matches!(waited, Ok(Ok(_))) {
            let kill_group = Group { pid: srv.group.pid, armed: false };
            let _ = tokio::task::spawn_blocking(move || kill_group.kill()).await;
            let _ = timeout(Duration::from_secs(2), srv.child.wait()).await;
        }
        srv.group.armed = false;
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn download_specs_match_verified_microsoft_targets() {
            let b = VscodeServeWebBackend::new();
            assert_eq!(
                b.cli_download_spec("macos", "aarch64").unwrap().url,
                "https://code.visualstudio.com/sha/download?build=stable&os=cli-darwin-arm64"
            );
            assert_eq!(
                b.cli_download_spec("macos", "x86_64").unwrap().url,
                "https://code.visualstudio.com/sha/download?build=stable&os=cli-darwin-x64"
            );
            assert_eq!(
                b.cli_download_spec("windows", "x86_64").unwrap().url,
                "https://code.visualstudio.com/sha/download?build=stable&os=cli-win32-x64"
            );
            assert_eq!(
                b.cli_download_spec("windows", "aarch64").unwrap().url,
                "https://code.visualstudio.com/sha/download?build=stable&os=cli-win32-arm64"
            );
            let linux_x64 = b.cli_download_spec("linux", "x86_64").unwrap();
            assert_eq!(linux_x64.url, "https://code.visualstudio.com/sha/download?build=stable&os=cli-alpine-x64");
            assert_eq!(linux_x64.archive_kind, ArchiveKind::TarGz);
            let linux_arm = b.cli_download_spec("linux", "aarch64").unwrap();
            assert_eq!(linux_arm.url, "https://code.visualstudio.com/sha/download?build=stable&os=cli-alpine-arm64");
            let x86 = b.cli_download_spec("windows", "x86").unwrap_err().to_string();
            assert!(x86.contains("32"), "{x86}");
        }

        #[test]
        fn parses_ready_port_and_download_progress() {
            let b = VscodeServeWebBackend::new();
            assert_eq!(
                b.parse_ready_port("Web UI available at http://127.0.0.1:8000?tkn=abc"),
                Some(8000)
            );
            assert_eq!(
                b.parse_ready_port("\x1b[32m[info] Web UI available at http://localhost:43210\x1b[0m"),
                Some(43210)
            );
            assert_eq!(b.parse_ready_port("Starting server"), None);

            assert_eq!(
                b.parse_download_progress("[2026-11-30 14:00:00] trace Downloading server: 1048576/20971520 (5%)"),
                Some((1048576, 20971520))
            );
            assert_eq!(b.parse_download_progress("Downloading server: 0/0"), None);
        }

        #[test]
        fn builds_serve_args_for_reuse_and_isolated_modes() {
            let b = VscodeServeWebBackend::new();
            let dir = PathBuf::from("/tmp/p2pcli-test");
            let tok = dir.join("token");
            let sha = "a".repeat(40);

            let reuse = b.build_serve_args(&dir, WebIdeDataMode::Reuse, &tok, Some(&sha), false);
            assert!(reuse.starts_with(&["--log".into(), "trace".into(), "serve-web".into()]));
            assert!(!reuse.iter().any(|a| a == "--cli-data-dir" || a == "--server-data-dir"));
            assert!(reuse.windows(2).any(|w| w == ["--commit-id", sha.as_str()]));

            let iso_update = b.build_serve_args(&dir, WebIdeDataMode::Isolated, &tok, Some(&sha), true);
            assert!(iso_update.iter().any(|a| a == "--cli-data-dir"));
            assert!(iso_update.iter().any(|a| a == "--server-data-dir"));
            assert!(!iso_update.iter().any(|a| a == "--commit-id"));
        }

        #[test]
        fn extracts_zip_and_targz_archives_safely() {
            let base = std::env::temp_dir().join(format!("p2pcli-extract-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            std::fs::create_dir_all(&base).unwrap();

            // ZIP
            let zip_path = base.join("test.zip");
            {
                let f = File::create(&zip_path).unwrap();
                let mut zw = zip::ZipWriter::new(f);
                let opts = zip::write::SimpleFileOptions::default();
                zw.start_file("nested/code", opts).unwrap();
                zw.write_all(b"#!/bin/sh\necho zip-ok\n").unwrap();
                zw.finish().unwrap();
            }
            let out_zip = base.join("out_zip/code");
            extract_cli_binary(&zip_path, ArchiveKind::Zip, "code", &out_zip).unwrap();
            assert_eq!(std::fs::read(&out_zip).unwrap(), b"#!/bin/sh\necho zip-ok\n");

            // TAR.GZ
            let tgz_path = base.join("test.tar.gz");
            {
                let f = File::create(&tgz_path).unwrap();
                let gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
                let mut tw = tar::Builder::new(gz);
                let data = b"#!/bin/sh\necho tgz-ok\n";
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(data.len() as u64);
                hdr.set_mode(0o755);
                hdr.set_cksum();
                tw.append_data(&mut hdr, "bin/code", &data[..]).unwrap();
                tw.finish().unwrap();
            }
            let out_tgz = base.join("out_tgz/code");
            extract_cli_binary(&tgz_path, ArchiveKind::TarGz, "code", &out_tgz).unwrap();
            assert_eq!(std::fs::read(&out_tgz).unwrap(), b"#!/bin/sh\necho tgz-ok\n");

            let _ = std::fs::remove_dir_all(&base);
        }

        #[test]
        fn stable_ports_and_url_paths_are_well_formed() {
            let p1 = stable_local_port("device-a");
            let p2 = stable_local_port("device-a");
            let p3 = stable_local_port("device-b");
            assert_eq!(p1, p2);
            assert!((39100..=48999).contains(&p1));
            assert!((39100..=48999).contains(&p3));

            assert_eq!(
                build_web_ide_url_path("tkn 1", Some("C:\\Users\\a\\my proj")),
                "/?tkn=tkn%201&folder=/C%3A/Users/a/my%20proj"
            );
            assert_eq!(build_web_ide_url_path("abc", Some("\\")), "/?tkn=abc");
            assert_eq!(build_web_ide_url_path("abc", None), "/?tkn=abc");
        }
    }
}

#[cfg(feature = "host")]
pub use host_impl::*;
