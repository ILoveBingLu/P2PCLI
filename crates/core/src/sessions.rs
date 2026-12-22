//! Persistent terminals live in tmux (macOS/Linux) or psmux (native Windows).
//! The authenticated remote key is part of every name; clients only supply a random suffix.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
#[cfg(feature = "host")]
use std::path::Path;
use std::process::Output;
use std::time::Duration;

use anyhow::{Context, Result, bail};
#[cfg(feature = "host")]
use portable_pty::CommandBuilder;
#[cfg(feature = "host")]
use tokio::process::Command;

use crate::agents::{self, AgentInfo, Processes, Quotas, ScreenActivity, Settings};
use crate::proto::{TerminalDetails, TerminalSession};

// 标题放最后：里面可能有制表符，分割时多出来的都归它
const SESSION_FORMAT: &str = "#{session_name}\t#{session_created}\t#{session_attached}\t#{status}\t#{window_index}\t#{window_name}\t#{session_windows}\t#{pane_current_command}\t#{pane_current_path}\t#{pane_pid}\t#{pane_title}";
const HEALTH_FORMAT: &str = "#{session_name}\t#{pid}\t#{socket_path}";
const LAUNCHER_FORMAT: &str = "#{pane_pid}\t#{pane_current_command}\t#{cursor_x}\t#{cursor_y}\t#{alternate_on}\t#{pane_in_mode}";
const AGENT_INPUT_FORMAT: &str = "#{pane_pid}\t#{window_index}\t#{pane_index}\t#{pane_in_mode}\t#{bracket_paste_flag}\t#{cursor_x}\t#{cursor_y}\t#{pane_current_command}\t#{synchronize-panes}\t#{pane_title}";

/// 滚轮交给 tmux：本机终端只把滚轮（还有退出复制模式用的中键）发过来，点击、拖选、右键都留在本机。
/// shell 里往上滚进复制模式翻历史，滚回底部自动退出；全屏程序要了鼠标就转给它；在备用屏幕又没要鼠标的（less、man）转成上下键。
/// 每一格 3 行，本机按 3 行的距离发一格。中键在复制模式里是退出：本机打字前先发一下，翻完历史直接打字也能进 shell；
/// 不在复制模式时什么都不做，也不转给程序。按键绑定在 P2PCLI 自己的 tmux 服务（-L）里，不碰用户别的 tmux
#[cfg(feature = "host")]
const WHEEL_BINDINGS: &[&[&str]] = &[
    &["bind-key", "-n", "WheelUpPane", "if-shell", "-F", "#{||:#{pane_in_mode},#{mouse_any_flag}}", "send-keys -M",
        "if-shell -F '#{alternate_on}' 'send-keys -N 3 Up' 'copy-mode -e ; send-keys -X -N 3 scroll-up'"],
    &["bind-key", "-n", "WheelDownPane", "if-shell", "-F", "#{||:#{pane_in_mode},#{mouse_any_flag}}", "send-keys -M",
        "if-shell -F '#{alternate_on}' 'send-keys -N 3 Down'"],
    &["bind-key", "-T", "copy-mode", "WheelUpPane", "send-keys", "-X", "-N", "3", "scroll-up"],
    &["bind-key", "-T", "copy-mode", "WheelDownPane", "send-keys", "-X", "-N", "3", "scroll-down"],
    &["bind-key", "-T", "copy-mode-vi", "WheelUpPane", "send-keys", "-X", "-N", "3", "scroll-up"],
    &["bind-key", "-T", "copy-mode-vi", "WheelDownPane", "send-keys", "-X", "-N", "3", "scroll-down"],
    &["bind-key", "-n", "MouseDown2Pane", "if-shell", "-F", "#{pane_in_mode}", "send-keys -X cancel"],
    &["bind-key", "-n", "MouseUp2Pane", "select-pane"],
];

/// 用控制模式接一个会话：哪个 tmux、哪个服务（-L）、哪个会话
#[cfg(feature = "host")]
#[derive(Debug, Clone)]
pub struct ControlTarget {
    pub program: PathBuf,
    pub namespace: String,
    pub name: String,
}

#[derive(Default)]
struct Health {
    sessions: BTreeMap<String, String>,
    last_error: Option<String>,
    last_capture: Option<std::time::Instant>,
}

pub struct SessionManager {
    namespace: String,
    #[cfg_attr(not(feature = "host"), allow(dead_code))]
    program: Option<PathBuf>,
    gate: tokio::sync::Mutex<()>,
    health: std::sync::Mutex<Health>,
    /// 认会话里的 AI 用的进程表
    processes: std::sync::Mutex<Processes>,
    /// 各种 AI 账号的额度
    quotas: std::sync::Mutex<Quotas>,
    /// 各会话最后一次终端画面变化，用来提示疑似卡住
    activity: std::sync::Mutex<ScreenActivity>,
    /// 会话里 AI 现在的模型、强度、权限模式
    settings: std::sync::Mutex<Settings>,
    installed: tokio::sync::Mutex<Option<(std::time::Instant, Vec<crate::launchers::InstalledAgent>)>>,
    /// 本机每个 AI 的启动命令覆盖；连接方只能传 kind，不能传命令
    agent_commands: std::sync::RwLock<BTreeMap<String, String>>,
    approvals: std::sync::Mutex<crate::approval::Tracker>,
    approval_gate: tokio::sync::Mutex<()>,
    message_receipts: std::sync::Mutex<BTreeMap<(String, String), (blake3::Hash, bool)>>,
    /// 会话管理器自己报的版本，问一次记住
    described: tokio::sync::OnceCell<Option<String>>,
}

impl SessionManager {
    pub fn new(local_key: &str, program: Option<PathBuf>) -> Self {
        let namespace = format!("p2pcli-{local_key}");
        tracing::info!(%namespace, ?program, app_pid = std::process::id(), "会话管理器初始化");
        Self {
            namespace,
            program,
            gate: tokio::sync::Mutex::new(()),
            health: Default::default(),
            processes: Default::default(),
            quotas: Default::default(),
            activity: Default::default(),
            settings: Default::default(),
            installed: Default::default(),
            agent_commands: Default::default(),
            approvals: Default::default(),
            approval_gate: Default::default(),
            message_receipts: Default::default(),
            described: Default::default(),
        }
    }

    /// 会话放在什么里面：tmux 自己报的“tmux 3.7c”，psmux 报的版本；跑不起来就不知道
    pub async fn describe(&self) -> Option<String> {
        self.described.get_or_init(|| async {
            let out = self.command(&["-V"]).await.ok().filter(|o| o.status.success())?;
            let text = String::from_utf8_lossy(&out.stdout);
            let line = text.lines().next()?.trim();
            (!line.is_empty() && line.len() <= 64).then(|| line.to_string())
        }).await.clone()
    }

    fn name(owner: &str, id: &str) -> Result<String> {
        if owner.len() != 64 || !owner.bytes().all(|b| b.is_ascii_hexdigit()) ||
            id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("会话标识不合法");
        }
        Ok(format!("p2pcli-{owner}-{id}"))
    }

    #[cfg(not(feature = "host"))]
    async fn command(&self, _args: &[&str]) -> Result<Output> {
        // 手机端（关掉 host）不跑 tmux，也不起任何子进程：会话列表是空的，开会话直接报错
        bail!("这台设备没有后台会话")
    }

    #[cfg(feature = "host")]
    async fn command(&self, args: &[&str]) -> Result<Output> {
        let mut cmd = Command::new(executable(self.program.as_deref())?);
        cmd.args(["-L", &self.namespace]).args(args).kill_on_drop(true);
        cmd.env_remove("TMUX").env_remove("PSMUX").env_remove("PSMUX_SESSION_NAME");
        cmd.env("TERM", "xterm-256color").env("COLORTERM", "truecolor").env("TERM_PROGRAM", "P2PCLI");
        #[cfg(not(windows))]
        cmd.env("CLAUDE_CODE_TMUX_TRUECOLOR", "1");
        if let Some(home) = std::env::home_dir() { cmd.current_dir(home); }
        if std::env::var_os("LANG").is_none() { cmd.env("LANG", "en_US.UTF-8"); }
        #[cfg(windows)]
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW for noninteractive control commands.
        tokio::time::timeout(Duration::from_secs(10), cmd.output()).await
            .context("会话管理器响应超时")?.context("无法运行会话管理器")
    }

    async fn checked(&self, args: &[&str]) -> Result<()> {
        let out = self.command(args).await.inspect_err(|error| {
            tracing::warn!(namespace = %self.namespace, operation = args[0], error = %error, "会话管理命令无法执行");
        })?;
        if !out.status.success() {
            tracing::warn!(namespace = %self.namespace, operation = args[0], status = %out.status,
                stderr = %String::from_utf8_lossy(&out.stderr).trim(), "会话管理命令失败");
            bail!("会话操作失败：{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    /// 只开这个会话的 mouse，绑定见 WHEEL_BINDINGS
    #[cfg(feature = "host")]
    async fn enable_wheel(&self, name: &str) -> Result<()> {
        self.checked(&["set-option", "-t", name, "mouse", "on"]).await?;
        for args in WHEEL_BINDINGS {
            self.checked(args).await?;
        }
        Ok(())
    }

    /// 开启 P2PCLI 私有 tmux 服务（-L）的 24 位真彩支持，不碰用户别的 tmux：
    /// 1) 写入全局环境 `CLAUDE_CODE_TMUX_TRUECOLOR=1`，避免 Claude Code 见到 `TMUX` 就强制降回 256 色
    ///    （例如把橙色图标 rgb(215,119,87) 压成 ANSI 256 的 174 粉色）；
    /// 2) 幂等补上 `terminal-features ,xterm*:RGB`（老 tmux 退回 `terminal-overrides ,xterm*:Tc`），
    ///    兼容不会从 `COLORTERM=truecolor` 自动启用 RGB 的系统老版本 tmux。
    #[cfg(feature = "host")]
    async fn enable_truecolor(&self) -> Result<()> {
        self.checked(&["set-environment", "-g", "CLAUDE_CODE_TMUX_TRUECOLOR", "1"]).await?;
        let existing = self.command(&["show-options", "-s", "terminal-features"]).await;
        let already_rgb = existing
            .as_ref()
            .is_ok_and(|out| out.status.success() && has_xterm_feature(&String::from_utf8_lossy(&out.stdout), "RGB"));
        if !already_rgb && self.checked(&["set-option", "-s", "-a", "terminal-features", ",xterm*:RGB"]).await.is_err() {
            let overrides = self.command(&["show-options", "-s", "terminal-overrides"]).await;
            let already_tc = overrides
                .as_ref()
                .is_ok_and(|out| out.status.success() && has_xterm_feature(&String::from_utf8_lossy(&out.stdout), "Tc"));
            if !already_tc {
                self.checked(&["set-option", "-s", "-a", "terminal-overrides", ",xterm*:Tc"]).await?;
            }
        }
        Ok(())
    }

    async fn hide_status(&self, name: &str) -> Result<()> {
        self.checked(&["set-option", "-t", name, "status", "off"]).await?;
        // psmux can return success with a warning when no session was targeted.
        // Read back the effective option before trusting that the bar is hidden.
        let out = self.command(&["show-options", "-t", name, "-v", "status"]).await?;
        if !out.status.success() || !status_hidden(String::from_utf8_lossy(&out.stdout).trim()) {
            bail!("无法确认原生终端状态栏已关闭：{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(())
    }

    /// 这台设备开在本机上的会话
    pub async fn list(&self, owner: &str) -> Result<Vec<TerminalSession>> {
        Ok(self.list_owned(Some(owner), None).await?.into_iter().map(|(_, s)| s).collect())
    }

    /// 只要点名的这几个会话（谁开的, 会话编号）：给用别人分享的会话的设备，不读别的会话的画面
    pub async fn list_picked(&self, picked: &[(String, String)]) -> Result<Vec<(String, TerminalSession)>> {
        if picked.is_empty() {
            return Ok(Vec::new());
        }
        self.list_owned(None, Some(picked)).await
    }

    /// 本机上所有设备开的会话，带上是谁开的。只给本机自己用：连接方只能看自己的
    pub async fn list_all(&self) -> Result<Vec<(String, TerminalSession)>> {
        self.list_owned(None, None).await
    }

    async fn list_owned(&self, only: Option<&str>, picked: Option<&[(String, String)]>) -> Result<Vec<(String, TerminalSession)>> {
        let out = self.command(&["list-sessions", "-F", SESSION_FORMAT]).await?;
        if !out.status.success() {
            let error = String::from_utf8_lossy(&out.stderr).to_lowercase();
            if server_absent(&error) {
                return Ok(Vec::new());
            }
            bail!("读取会话列表失败：{}", error.trim());
        }
        let prefix = match only {
            Some(owner) => format!("p2pcli-{owner}-"),
            None => "p2pcli-".to_string(),
        };
        let mut sessions = Vec::new();
        let mut active = HashSet::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut parts = line.splitn(11, '\t');
            let Some((owner, id)) = parts.next()
                .and_then(|n| n.strip_prefix(&prefix))
                .and_then(|rest| match only {
                    Some(owner) => Some((owner, rest)),
                    None => rest.split_once('-'),
                }) else { continue };
            if Self::name(owner, id).is_err() { continue; }
            if picked.is_some_and(|p| !p.iter().any(|(o, i)| o == owner && i == id)) { continue; }
            let owner = owner.to_string();
            let mut session = TerminalSession {
                id: id.to_string(),
                created_at: parts.next().and_then(|v| v.parse().ok()).unwrap_or(0),
                attached: parts.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0) > 0,
                details: None,
                agent: None,
                owner: None,
                shared: 0,
            };
            // Also repair restored sessions or options changed inside the terminal.
            // Normal polling needs no extra process when status is already off.
            if !status_hidden(parts.next().unwrap_or_default()) {
                self.hide_status(&Self::name(&owner, id)?).await?;
            }
            let details = TerminalDetails {
                shell_ready: false,
                window_index: parts.next().and_then(|v| v.parse().ok()),
                window_name: status_text(parts.next()),
                window_count: parts.next().and_then(|v| v.parse().ok()),
                command: status_text(parts.next()),
                current_path: status_text(parts.next()),
            };
            if details.window_index.is_some() || details.window_name.is_some() || details.command.is_some() || details.current_path.is_some() {
                session.details = Some(details);
            }
            let pane_pid = parts.next().and_then(|v| v.trim().parse().ok());
            let title = parts.next().unwrap_or_default();
            let name = Self::name(&owner, id)?;
            active.insert(name.clone());
            session.agent = self.agent(&name, pane_pid, title).await;
            if session.agent.is_none() {
                if let Some(details) = session.details.as_mut() {
                    if details.command.as_deref().is_some_and(crate::launchers::is_shell) {
                        details.shell_ready = self.shell_ready(&name, false).await.unwrap_or(false);
                    }
                }
            }
            sessions.push((owner, session));
        }
        // 只看了点名的几个时不清理，免得把别的会话的记录当成没了
        if picked.is_none() {
            self.activity.lock().unwrap().retain(&prefix, &active);
        }
        sessions.sort_by_key(|(_, s)| s.created_at);
        Ok(sessions)
    }

    /// 整屏只用于本机解析；可以向连接方返回识别出的确认选项与请求摘要。
    async fn agent(&self, name: &str, pane_pid: Option<u32>, title: &str) -> Option<AgentInfo> {
        // Prevent an older in-flight poll from replacing a just-consumed confirmation.
        let _approval_gate = self.approval_gate.lock().await;
        let found = pane_pid.and_then(|pid| self.processes.lock().unwrap().agent_under(pid));
        let Some((pid, kind, display)) = found else {
            self.approvals.lock().unwrap().observe(name, None);
            self.activity.lock().unwrap().observe(name, "", agents::AgentState::Idle, true);
            return None;
        };
        let (screen, captured) = match self.command(&["capture-pane", "-p", "-t", name]).await {
            Ok(out) if out.status.success() => (String::from_utf8_lossy(&out.stdout).into_owned(), true),
            _ => (String::new(), false),
        };
        // 屏幕已经明确显示完成或空闲时立即生效；不能用固定延迟把完成状态重新盖成“干活中”。
        let mut state = agents::state(title, &screen);
        let parsed = self.parse_approval(name, kind, pid, &screen).await;
        if parsed.is_some() { state = agents::AgentState::Waiting; }
        let approval = if parsed.is_some() {
            self.approvals.lock().unwrap().observe(name, parsed.as_ref())
        } else {
            // A failed capture or ambiguous waiting screen is not evidence of a new round.
            if captured && state != agents::AgentState::Waiting { self.approvals.lock().unwrap().observe(name, None); }
            None
        };
        let unchanged_for = self.activity.lock().unwrap().observe(name, &screen, state, captured);
        let quota = self.quotas.lock().unwrap().get(kind);
        let settings = self.settings.lock().unwrap().get(kind, pid, &screen);
        Some(AgentInfo { kind: kind.to_string(), name: display.to_string(), state, unchanged_for, quota, settings, approval })
    }

    async fn parse_approval(&self, name: &str, kind: &str, pid: u32, screen: &str) -> Option<crate::approval::Parsed> {
        if kind == "opencode" {
            if !screen.contains("Permission required") { return None; }
            let styled = self.command(&["capture-pane", "-p", "-e", "-t", name]).await.ok()?;
            if !styled.status.success() { return None; }
            crate::approval::parse(kind, pid, &String::from_utf8_lossy(&styled.stdout))
        } else {
            crate::approval::parse(kind, pid, screen)
        }
    }

    pub async fn choose_agent_option(&self, owner: &str, id: &str, approval_id: &str, option_id: usize) -> Result<()> {
        let name = Self::name(owner, id)?;
        let _gate = self.gate.lock().await;
        let _approval_gate = self.approval_gate.lock().await;
        let out = self.command(&["display-message", "-p", "-t", &name, "#{pane_pid}\t#{pane_in_mode}"]).await?;
        if !out.status.success() { bail!("会话已结束"); }
        let text = String::from_utf8_lossy(&out.stdout);
        let (pid, mode) = text.trim().split_once('\t').context("无法读取终端状态")?;
        if mode != "0" { bail!("终端处于复制模式，请先退出"); }
        let (agent_pid, kind, _) = self.processes.lock().unwrap().fresh_agent_under(pid.parse()?).context("AI 已退出，请刷新会话")?;
        let screen = self.command(&["capture-pane", "-p", "-t", &name]).await?;
        if !screen.status.success() { bail!("无法读取当前确认框"); }
        // Use the AI process PID (not the parent shell), matching the observed menu fingerprint.
        let parsed = self.parse_approval(&name, kind, agent_pid, &String::from_utf8_lossy(&screen.stdout)).await
            .context("无法确认当前选项，请在终端中处理")?;
        let keys = {
            let mut tracker = self.approvals.lock().unwrap();
            let menu = tracker.observe(&name, Some(&parsed));
            if menu.as_ref().is_none_or(|menu| menu.id != approval_id) { bail!("确认内容已变化或已处理，请查看最新选项"); }
            let keys = parsed.keys(option_id).context("选项已失效")?;
            if !tracker.consume(&name, approval_id) { bail!("该确认已提交，请等待 AI 响应"); }
            keys
        };
        // Fixed navigation keys only. Never accept arbitrary terminal input from this API.
        let mut args = vec!["send-keys", "-t", &name];
        args.extend(keys);
        self.checked(&args).await?;
        Ok(())
    }

    /// 向正在执行中的 AI 发送单个中断键（先尝试 Escape，必要时再发单次 Ctrl+C）。
    /// 若 AI 已经回到空闲，直接返回 Ok(false)，绝不误杀已空闲的 AI CLI，也绝不向裸 shell 发送按键。
    pub async fn interrupt_agent(&self, owner: &str, id: &str, expected: &str, hard: bool) -> Result<bool> {
        let name = Self::name(owner, id)?;
        let _gate = self.gate.lock().await;
        let _approval_gate = self.approval_gate.lock().await;
        let out = self.command(&["display-message", "-p", "-t", &name, AGENT_INPUT_FORMAT]).await?;
        if !out.status.success() { bail!("会话已结束"); }
        let text = String::from_utf8_lossy(&out.stdout);
        let fields: Vec<_> = text.trim_end_matches(['\r', '\n']).splitn(10, '\t').collect();
        if fields.len() != 10 || fields[3] != "0" {
            bail!("终端处于复制模式，未发送中断键");
        }
        if fields[7].is_empty() || crate::launchers::is_shell(fields[7]) {
            bail!("终端前台不是 AI，未发送中断键");
        }
        let (pid, kind, _) = self.processes.lock().unwrap().fresh_agent_under(fields[0].parse()?)
            .context("AI 已退出，未发送中断键")?;
        if kind != expected { bail!("AI 类型已变化，未发送中断键"); }
        let pane = format!("{name}:{}.{}", fields[1].parse::<u32>()?, fields[2].parse::<u32>()?);
        let out = self.command(&["capture-pane", "-p", "-t", &pane]).await?;
        if !out.status.success() { bail!("无法确认 AI 状态"); }
        let screen = String::from_utf8_lossy(&out.stdout);
        let state = agents::state(fields[9], &screen);
        let has_approval = self.parse_approval(&pane, kind, pid, &screen).await.is_some();
        if state == agents::AgentState::Idle && !has_approval {
            return Ok(false);
        }
        let key = if hard { "C-c" } else { "Escape" };
        self.checked(&["send-keys", "-t", &pane, key]).await?;
        Ok(true)
    }

    pub async fn send_agent_message(&self, owner: &str, id: &str, kind: &str, request_id: &str, text: &str) -> Result<()> {
        let name = Self::name(owner, id)?;
        if request_id.is_empty() || request_id.len() > 512 || text.is_empty() || text.len() > 16_000 ||
            text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
            bail!("接入请求格式不合法");
        }
        let _gate = self.gate.lock().await;
        let _approval_gate = self.approval_gate.lock().await;
        let key = (name.clone(), request_id.to_string());
        let digest = blake3::hash(&serde_json::to_vec(&(kind, text))?);
        {
            let receipts = self.message_receipts.lock().unwrap();
            if let Some((previous, sent)) = receipts.get(&key) {
                if previous != &digest { bail!("接入请求内容已变化，请先核对原请求"); }
                if !sent { bail!("上次接入提交结果未确认，请查看终端，未重复发送"); }
                return Ok(());
            }
            if receipts.len() >= 4096 { bail!("接入请求记录已满，请检查已有会话"); }
        }
        let (pid, pane) = self.agent_message_target(&name, kind, true).await?;
        // Named buffers do not touch the clipboard or another client's pending paste.
        #[cfg(not(windows))]
        let buffer = format!("p2pcli-{:032x}", rand::random::<u128>());
        #[cfg(not(windows))]
        self.checked(&["set-buffer", "-b", &buffer, "--", text]).await?;
        let result = async {
            // Recheck after preparing the buffer, targeting the same pane rather than its active window.
            let (current, _) = self.agent_message_target(&pane, kind, true).await?;
            if current != pid { bail!("AI 进程已变化，未发送接入请求"); }
            // Record before input: a timeout after paste must never cause an automatic second paste.
            self.message_receipts.lock().unwrap().insert(key.clone(), (digest, false));
            #[cfg(windows)]
            {
                use base64::Engine as _;
                // psmux buffers are session-local. Its direct paste API avoids default-session routing.
                let payload = base64::engine::general_purpose::STANDARD.encode(text);
                self.checked(&["send-paste", "-t", &pane, &payload]).await?;
            }
            #[cfg(not(windows))]
            self.checked(&["paste-buffer", "-p", "-d", "-b", &buffer, "-t", &pane]).await?;
            tokio::time::sleep(Duration::from_millis(80)).await;
            let (current, _) = self.agent_message_target(&pane, kind, false).await?;
            if current != pid { bail!("AI 进程已变化，未自动提交，请查看终端"); }
            self.checked(&["send-keys", "-t", &pane, "Enter"]).await?;
            self.message_receipts.lock().unwrap().insert(key, (digest, true));
            Ok(())
        }.await;
        #[cfg(not(windows))]
        let _ = self.command(&["delete-buffer", "-b", &buffer]).await;
        result
    }

    async fn agent_message_target(&self, target: &str, expected: &str, empty: bool) -> Result<(u32, String)> {
        let out = self.command(&["display-message", "-p", "-t", target, AGENT_INPUT_FORMAT]).await?;
        if !out.status.success() { bail!("会话已结束"); }
        let text = String::from_utf8_lossy(&out.stdout);
        let fields: Vec<_> = text.trim_end_matches(['\r', '\n']).splitn(10, '\t').collect();
        // psmux wraps send-paste explicitly but does not expose bracket_paste_flag.
        if fields.len() != 10 || fields[3] != "0" || (!cfg!(windows) && fields[4] != "1") {
            bail!("终端暂不支持安全自动接入，请退出复制模式或更新会话组件");
        }
        if !matches!(fields[8], "0" | "off") { bail!("请关闭终端同步输入后再连接协作"); }
        if fields[7].is_empty() || crate::launchers::is_shell(fields[7]) {
            bail!("终端前台不是 AI，未发送接入请求");
        }
        let (pid, kind, _) = self.processes.lock().unwrap().fresh_agent_under(fields[0].parse()?)
            .context("AI 已退出，未向 shell 发送接入请求")?;
        if kind != expected { bail!("AI 类型已变化，请重新选择会话"); }
        let session = target.split_once(':').map_or(target, |(session, _)| session);
        let pane = format!("{session}:{}.{}", fields[1].parse::<u32>()?, fields[2].parse::<u32>()?);
        let out = self.command(&["capture-pane", "-p", "-t", &pane]).await?;
        if !out.status.success() { bail!("无法确认 AI 输入状态"); }
        let screen = String::from_utf8_lossy(&out.stdout);
        if agents::state(fields[9], &screen) != agents::AgentState::Idle ||
            self.parse_approval(&pane, kind, pid, &screen).await.is_some() {
            bail!("AI 正在工作或等待授权，请处理后重新连接协作");
        }
        if empty {
            let cursor_x: usize = fields[5].parse()?;
            let cursor_y: usize = fields[6].parse()?;
            let styled = self.command(&["capture-pane", "-p", "-e", "-t", &pane]).await
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
            if !empty_agent_prompt(&screen, styled.as_deref(), cursor_x, cursor_y) {
                bail!("AI 输入框非空或无法识别，请清空终端输入后重新连接协作");
            }
        }
        Ok((pid, pane))
    }

    /// 用控制模式（tmux -C）接这个会话要的东西；会话要先用 attach 建好或核对过
    #[cfg(feature = "host")]
    pub fn control_target(&self, owner: &str, id: &str) -> Result<ControlTarget> {
        Ok(ControlTarget { program: executable(self.program.as_deref())?, namespace: self.namespace.clone(), name: Self::name(owner, id)? })
    }

    #[cfg(feature = "host")]
    /// env：新建会话时额外加的环境变量（借网时的代理）；恢复已有的会话时用不上，里面的 shell 早就起来了
    pub async fn attach(&self, owner: &str, requested: Option<&str>, cols: u16, rows: u16, env: &[(String, String)]) -> Result<(CommandBuilder, String)> {
        let _gate = self.gate.lock().await;
        let id = requested.map(str::to_string).unwrap_or_else(|| format!("{:032x}", rand::random::<u128>()));
        let name = Self::name(owner, &id)?;
        tracing::info!(namespace = %self.namespace, terminal = %name, restoring = requested.is_some(), "请求附着后台会话");
        if requested.is_some() {
            if let Err(error) = self.checked(&["has-session", "-t", &name]).await {
                let backends = self.health.lock().unwrap().sessions.values().cloned().collect();
                self.capture_diagnostics(backends);
                return Err(error.context("无法恢复后台会话（请查看被控端日志）"));
            }
        } else {
            let cols = cols.max(2).to_string();
            let rows = rows.max(2).to_string();
            let base = ["new-session", "-d", "-s", &name, "-x", &cols, "-y", &rows];
            let mut session_env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            if !cfg!(windows) && !session_env.iter().any(|(k, _)| *k == "CLAUDE_CODE_TMUX_TRUECOLOR") {
                session_env.push(("CLAUDE_CODE_TMUX_TRUECOLOR", "1"));
            }
            let with_env: Vec<String> = session_env.iter().flat_map(|(k, v)| ["-e".to_string(), format!("{k}={v}")]).collect();
            let mut args: Vec<&str> = base.to_vec();
            args.extend(with_env.iter().map(String::as_str));
            if session_env.is_empty() || self.checked(&args).await.is_err() {
                // 老 tmux（3.2 以前）、psmux 不认 -e：不带环境变量照样建
                if !env.is_empty() {
                    tracing::warn!(namespace = %self.namespace, terminal = %name, "会话管理器不支持 -e，这个会话不走借来的代理");
                }
                self.checked(&base).await?;
            }
            self.health.lock().unwrap().sessions.insert(name.clone(), String::new());
            tracing::info!(namespace = %self.namespace, terminal = %name, "后台会话已创建");
            // Per-session options only: never change the user's unrelated tmux sessions.
            self.checked(&["set-option", "-t", &name, "destroy-unattached", "off"]).await?;
        }
        // 新建和恢复旧会话都隐藏原生状态栏；只改当前受管会话，不改全局选项。
        self.hide_status(&name).await?;
        // psmux 的鼠标和复制模式没验证过，Windows 上先不开；开不了也不影响用终端
        if !cfg!(windows)
            && let Err(error) = self.enable_wheel(&name).await
        {
            tracing::warn!(namespace = %self.namespace, terminal = %name, %error, "滚轮翻历史没开成");
        }
        // 24 位真彩（只改 P2PCLI 自己的 -L tmux 服务）；开不了也不影响用终端
        if !cfg!(windows)
            && let Err(error) = self.enable_truecolor().await
        {
            tracing::warn!(namespace = %self.namespace, terminal = %name, %error, "终端真彩配置没开成");
        }
        let mut cmd = CommandBuilder::new(executable(self.program.as_deref())?);
        cmd.args(["-L", &self.namespace, "attach-session", "-t", &name]);
        cmd.env_remove("TMUX");
        cmd.env_remove("PSMUX");
        cmd.env_remove("PSMUX_SESSION_NAME");
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "P2PCLI");
        if std::env::var_os("LANG").is_none() { cmd.env("LANG", "en_US.UTF-8"); }
        Ok((cmd, id))
    }

    pub async fn end(&self, owner: &str, id: &str) -> Result<()> {
        let _gate = self.gate.lock().await;
        let name = Self::name(owner, id)?;
        tracing::info!(namespace = %self.namespace, terminal = %name, "用户请求结束后台会话");
        self.checked(&["kill-session", "-t", &name]).await?;
        self.health.lock().unwrap().sessions.remove(&name);
        tracing::info!(namespace = %self.namespace, terminal = %name, "后台会话已按请求结束");
        Ok(())
    }

    pub fn set_agent_commands(&self, commands: BTreeMap<String, String>) {
        *self.agent_commands.write().unwrap() = commands;
    }

    pub async fn installed_agents(&self, refresh: bool) -> Result<Vec<crate::launchers::InstalledAgent>> {
        let agents = {
            let mut cache = self.installed.lock().await;
            let hit = (!refresh)
                .then(|| {
                    cache
                        .as_ref()
                        .filter(|(at, _)| at.elapsed() < Duration::from_secs(300))
                        .map(|(_, agents)| agents.clone())
                })
                .flatten();
            match hit {
                Some(agents) => agents,
                None => {
                    let agents = crate::launchers::scan().await?;
                    *cache = Some((std::time::Instant::now(), agents.clone()));
                    agents
                }
            }
        };
        let commands = self.agent_commands.read().unwrap().clone();
        Ok(crate::launchers::merge_configured_agents(agents, &commands))
    }

    async fn shell_ready(&self, name: &str, fresh: bool) -> Result<bool> {
        let out = self.command(&["display-message", "-p", "-t", name, LAUNCHER_FORMAT]).await?;
        if !out.status.success() { return Ok(false); }
        let text = String::from_utf8_lossy(&out.stdout);
        let fields: Vec<_> = text.trim_end_matches(['\r', '\n']).split('\t').collect();
        if fields.len() != 6 || fields[4] != "0" || fields[5] != "0" { return Ok(false); }
        let (Ok(pid), Ok(x), Ok(y)) = (fields[0].parse::<u32>(), fields[2].parse::<usize>(), fields[3].parse::<usize>()) else { return Ok(false) };
        if !self.processes.lock().unwrap().idle_shell(pid, fields[1], fresh) { return Ok(false); }
        let screen = self.command(&["capture-pane", "-p", "-t", name]).await?;
        if !screen.status.success() { return Ok(false); }
        let text = String::from_utf8_lossy(&screen.stdout);
        let Some(line) = text.lines().nth(y) else { return Ok(false) };
        // 按显示列拆分后再校验：支持宽字符路径、右对齐 RPROMPT，并确保光标不处于已键入命令中间。
        Ok(crate::launchers::empty_prompt_at_cursor(line, x))
    }

    pub async fn launch_agent(&self, owner: &str, id: &str, kind: &str, allow_bypass: bool) -> Result<()> {
        let name = Self::name(owner, id)?;
        let agents = self.installed_agents(false).await?;
        let agent = agents.iter().find(|agent| agent.kind == kind).context("该 AI 未检测到安装，请刷新列表")?;
        let command = crate::launchers::launch_command(agent, &self.agent_commands.read().unwrap(), allow_bypass)?;
        let _gate = self.gate.lock().await;
        // 客户端的轮询结果可能过期；必须在被控端临启动前再次检查。
        if !self.shell_ready(&name, true).await? {
            bail!("终端不在空闲提示符，请先完成当前输入或退出正在运行的程序");
        }
        self.checked(&["send-keys", "-t", &name, "-l", &command]).await?;
        self.checked(&["send-keys", "-t", &name, "Enter"]).await?;
        Ok(())
    }

    /// 状态栏选好目录后切过去：和启动 AI 一样，只在空闲提示符下输入，不会把 cd 塞给正在跑的程序
    pub async fn change_dir(&self, owner: &str, id: &str, path: &str) -> Result<()> {
        let name = Self::name(owner, id)?;
        let dir = crate::dirs::resolve(path)?;
        if !tokio::fs::metadata(&dir).await.is_ok_and(|m| m.is_dir()) {
            bail!("目录不存在：{}", dir.display());
        }
        let _gate = self.gate.lock().await;
        if !self.shell_ready(&name, true).await? {
            bail!("终端不在空闲提示符，请先完成当前输入或退出正在运行的程序");
        }
        let out = self.command(&["display-message", "-p", "-t", &name, "#{pane_current_command}"]).await?;
        if !out.status.success() { bail!("读取终端的 shell 失败"); }
        let shell = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let command = crate::dirs::cd_command(&shell, &dir.to_string_lossy())?;
        self.checked(&["send-keys", "-t", &name, "-l", &command]).await?;
        self.checked(&["send-keys", "-t", &name, "Enter"]).await?;
        Ok(())
    }

    /// Observe even detached sessions. Only query; never start, recreate or terminate a server.
    pub async fn check_health(&self) {
        let gate = self.gate.lock().await;
        let output = self.command(&["list-sessions", "-F", HEALTH_FORMAT]).await;
        let (current, error) = match output {
            Ok(out) if out.status.success() => {
                let current = String::from_utf8_lossy(&out.stdout).lines().filter_map(|line| {
                    let (name, details) = line.split_once('\t')?;
                    // Ignore unrelated or malformed names; never log terminal contents.
                    let (owner, id) = name.strip_prefix("p2pcli-")?.split_once('-')?;
                    Self::name(owner, id).ok()?;
                    Some((name.to_string(), details.to_string()))
                }).collect::<BTreeMap<_, _>>();
                (Some(current), None)
            }
            Ok(out) => {
                let error = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let gone = server_absent(&error);
                (gone.then(BTreeMap::new), Some(format!("{}: {error}", out.status)))
            }
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        let missing = {
            let mut health = self.health.lock().unwrap();
            if health.last_error != error {
                if let Some(error) = &error {
                    // An empty namespace before the first session is normal.
                    if !health.sessions.is_empty() || current.is_none() {
                        tracing::warn!(namespace = %self.namespace, %error, "后台会话健康检查失败");
                    }
                } else if health.last_error.is_some() {
                    tracing::info!(namespace = %self.namespace, "后台会话查询恢复正常");
                }
            }
            health.last_error = error;
            let mut missing = Vec::new();
            if let Some(current) = current {
                for (name, details) in &health.sessions {
                    if !current.contains_key(name) {
                        tracing::warn!(namespace = %self.namespace, terminal = %name, last_backend = %details,
                            "后台会话消失（未收到结束请求；可能是 shell 退出、服务退出或连接端点丢失）");
                        missing.push(details.clone());
                    }
                }
                for (name, details) in &current {
                    if health.sessions.get(name) != Some(details) {
                        tracing::info!(namespace = %self.namespace, terminal = %name, backend_pid_socket = %details, "后台会话状态已记录");
                    }
                }
                health.sessions = current;
            }
            missing
        };
        drop(gate);
        if !missing.is_empty() {
            self.capture_diagnostics(missing);
        }
    }

    fn capture_diagnostics(&self, backends: Vec<String>) {
        let mut health = self.health.lock().unwrap();
        if health.last_capture.is_some_and(|at| at.elapsed() < Duration::from_secs(30)) { return; }
        health.last_capture = Some(std::time::Instant::now());
        let namespace = self.namespace.clone();
        // Evidence gathering must not delay the UI's failure response or hold the session gate.
        tokio::spawn(async move { crate::session_diagnostics::capture(&namespace, &backends).await; });
    }
}

fn server_absent(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("no server") || error.contains("no sessions") ||
        (error.contains("error connecting to") && (error.contains("no such file") || error.contains("connection refused")))
}

fn status_hidden(value: &str) -> bool {
    matches!(value, "off" | "0")
}

#[cfg_attr(not(feature = "host"), allow(dead_code))]
fn has_xterm_feature(output: &str, feature: &str) -> bool {
    output.lines().any(|line| {
        let Some((_, value)) = line.split_once(char::is_whitespace) else { return false };
        let value = value.trim().trim_matches('"');
        let mut parts = value.split(':');
        let Some(term) = parts.next() else { return false };
        matches!(term, "xterm*" | "xterm-256color" | "*") && parts.any(|p| p == feature)
    })
}

fn status_text(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    if value.is_empty() || value.starts_with("#{") { return None; }
    let text: String = value.chars().filter(|c| !c.is_control()).take(2048).collect();
    (!text.is_empty()).then_some(text)
}

/// 判断 AI 终端输入框是否为空：
/// 1) 裸提示符行（`>`、`❯`、`›`，允许带左右框线）；
/// 2) 带灰色/暗色占位文字（placeholder）的空输入框（如 Claude Code 的 `❯ Try "..."`、Codex 的 `› Ask...`、Gemini/Antigravity 的 `> Type...`），
///    通过 `capture-pane -p -e` 的 ANSI SGR 样式确认剩余文字全为暗色/灰色占位符（允许首字符为反显假光标 `\x1b[7m`）；
/// 3) 兼容 Ink 等全屏 TUI 把硬件光标停在底部状态栏的情况：仅当光标所在行下方没有输入草稿，才向上最多 6 行找最近的提示符行。
/// 用户已输入的正常前景色草稿或多行续行一律返回 false（fail-closed）。
fn empty_agent_prompt(screen: &str, styled: Option<&str>, cursor_x: usize, row: usize) -> bool {
    let plain_lines: Vec<&str> = screen.lines().collect();
    let styled_lines: Vec<&str> = styled.map(|s| s.lines().collect()).unwrap_or_default();
    let Some(&cursor_line) = plain_lines.get(row) else { return false };
    if is_bare_prompt_line(cursor_line) {
        return !has_wrapped_draft(&plain_lines, row);
    }
    if styled_lines.get(row).is_some_and(|s| is_dim_placeholder_prompt(cursor_line, s, Some(cursor_x))) {
        return !has_wrapped_draft(&plain_lines, row);
    }
    // 如果当前行本身已有非空草稿文字（且像提示符行），立刻拒绝，不向上误找
    if looks_like_prompt_line(cursor_line) {
        return false;
    }
    // 某些 TUI（如 Ink）隐藏硬件光标并停在底部状态栏：向上最多 6 行找输入框提示符
    let start = row.saturating_sub(6);
    for idx in (start..row).rev() {
        let line = plain_lines[idx];
        if !looks_like_prompt_line(line) {
            continue;
        }
        if is_bare_prompt_line(line) {
            return !has_wrapped_draft(&plain_lines, idx);
        }
        if styled_lines.get(idx).is_some_and(|s| is_dim_placeholder_prompt(line, s, None)) {
            return !has_wrapped_draft(&plain_lines, idx);
        }
        return false;
    }
    false
}

fn strip_box_edges(line: &str) -> &str {
    line.trim().trim_matches(['│', '┃', '║']).trim()
}

fn is_prompt_glyph(c: char) -> bool {
    matches!(c, '>' | '❯' | '›')
}

fn is_bare_prompt_line(line: &str) -> bool {
    let core = strip_box_edges(line);
    matches!(core, ">" | "❯" | "›")
}

fn looks_like_prompt_line(line: &str) -> bool {
    let core = strip_box_edges(line);
    let Some(first) = core.chars().next() else { return false };
    if !is_prompt_glyph(first) { return false; }
    let rest = &core[first.len_utf8()..];
    rest.is_empty() || rest.starts_with(char::is_whitespace)
}

/// 提示符行紧跟着下一行若仍是输入框内的非边框、非状态栏文字，说明有多行草稿，不能发消息
fn has_wrapped_draft(lines: &[&str], prompt_row: usize) -> bool {
    let Some(&next) = lines.get(prompt_row + 1) else { return false };
    let trimmed = next.trim();
    if trimmed.is_empty() || is_rule_line(trimmed) {
        return false;
    }
    // 带竖框线的续行（如 `│ second line │`）视为多行草稿
    if (trimmed.starts_with('│') || trimmed.starts_with('┃') || trimmed.starts_with('║'))
        && !strip_box_edges(trimmed).is_empty()
    {
        return true;
    }
    // 紧跟在提示符下方且不是底部状态栏的非空文字一律按多行草稿保守拒绝
    !is_footer_line(trimmed)
}

fn is_rule_line(trimmed: &str) -> bool {
    !trimmed.is_empty()
        && trimmed.chars().all(|c| {
            matches!(
                c,
                '─' | '━' | '═' | '-' | '╭' | '╮' | '╰' | '╯' | '┌' | '┐' | '└' | '┘' | '├' | '┤' | '┬' | '┴' | '┼' | ' '
            )
        })
}

fn is_footer_line(trimmed: &str) -> bool {
    trimmed.contains("shift+tab")
        || trimmed.contains("esc to")
        || trimmed.contains("? for shortcuts")
        || trimmed.starts_with("⏵")
        || trimmed.starts_with("▸")
}

#[derive(Clone, Copy, Default)]
struct SgrStyle {
    dim: bool,
    inverse: bool,
    muted_fg: bool,
}

impl SgrStyle {
    fn is_placeholder(self) -> bool {
        self.dim || self.muted_fg
    }
    fn apply(&mut self, params: &str) {
        if params.is_empty() {
            *self = Self::default();
            return;
        }
        let nums: Vec<u16> = params.split(';').map(|p| p.parse::<u16>().unwrap_or(0)).collect();
        let mut i = 0;
        while i < nums.len() {
            match nums[i] {
                0 => *self = Self::default(),
                2 => self.dim = true,
                22 => self.dim = false,
                7 => self.inverse = true,
                27 => self.inverse = false,
                39 => self.muted_fg = false,
                90 => self.muted_fg = true,
                30..=37 | 91..=97 => self.muted_fg = false,
                38 if i + 2 < nums.len() && nums[i + 1] == 5 => {
                    let c = nums[i + 2];
                    self.muted_fg = c == 8 || (236..=250).contains(&c);
                    i += 2;
                }
                38 if i + 4 < nums.len() && nums[i + 1] == 2 => {
                    let (r, g, b) = (nums[i + 2], nums[i + 3], nums[i + 4]);
                    let hi = r.max(g).max(b);
                    let lo = r.min(g).min(b);
                    self.muted_fg = hi <= 175 && hi - lo <= 40;
                    i += 4;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// 检查带 ANSI 样式的提示符行：提示符之后若仅有暗色/灰色占位符文字（允许第 1 个字符为反显假光标），返回 true
fn is_dim_placeholder_prompt(plain_line: &str, styled_line: &str, cursor_x: Option<usize>) -> bool {
    if !looks_like_prompt_line(plain_line) {
        return false;
    }
    // 光标位置检查：光标之前（不含空白和框线）只能是单个提示符，不能有已键入的文字
    if let Some(cx) = cursor_x {
        let before: String = plain_line.chars().take(cx).collect();
        let before_core = strip_box_edges(&before);
        if !before_core.is_empty() && !matches!(before_core, ">" | "❯" | "›") {
            return false;
        }
    }
    // 逐字符解析 ANSI SGR 样式，确认提示符之后的非空白文字全部是暗色/灰色占位符（忽略边框和首字符反显假光标）
    let mut style = SgrStyle::default();
    let mut chars = styled_line.chars().peekable();
    let mut saw_prompt = false;
    let mut non_space_after = 0usize;
    let mut dim_after = 0usize;
    let mut normal_after = 0usize;
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                let mut seq = String::new();
                for ch in chars.by_ref() {
                    if ch.is_ascii_alphabetic() || ch == '~' {
                        if ch == 'm' {
                            style.apply(&seq);
                        }
                        break;
                    }
                    seq.push(ch);
                }
            }
            continue;
        }
        if !saw_prompt {
            if c.is_whitespace() || matches!(c, '│' | '┃' | '║') {
                continue;
            }
            if is_prompt_glyph(c) {
                saw_prompt = true;
                continue;
            }
            return false;
        }
        if c.is_whitespace() || matches!(c, '│' | '┃' | '║') {
            continue;
        }
        non_space_after += 1;
        if style.is_placeholder() {
            dim_after += 1;
        } else if non_space_after == 1 && style.inverse {
            // Ink 在空输入框的首字母上用反显画假光标（如 `\x1b[7mT\x1b[27m\x1b[2mry...`）
        } else {
            normal_after += 1;
        }
    }
    saw_prompt && normal_after == 0 && (non_space_after == 0 || dim_after > 0)
}

#[cfg(feature = "host")]
fn executable(bundled: Option<&Path>) -> Result<PathBuf> {
    // Desktop builds always supply an absolute sidecar path. Never silently
    // switch to an unrelated executable on PATH if the installation is damaged.
    if let Some(path) = bundled {
        if !path.is_absolute() || !path.is_file() {
            bail!("内置会话组件缺失，请重新安装 P2PCLI；开发环境请恢复仓库的 binaries 组件文件并重新启动开发模式：{}", path.display());
        }
        return Ok(path.to_path_buf());
    }
    // Standalone core/CLI users may still explicitly rely on their own tools.
    let name = if cfg!(windows) { "psmux.exe" } else { "tmux" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = std::env::home_dir() { dirs.push(home.join(".cargo/bin")); }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        dirs.push(local.join("Microsoft/WinGet/Links"));
    }
    #[cfg(not(windows))]
    dirs.extend([PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin"), PathBuf::from("/usr/bin")]);
    if let Some(path) = dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file()) { return Ok(path); }
    bail!("{}", if cfg!(windows) {
        "被连设备未安装 psmux，请在被连设备运行 winget install psmux 后重试"
    } else if cfg!(target_os = "macos") {
        "被连设备未安装 tmux；macOS 可运行 brew install tmux，安装后重试"
    } else {
        "被连设备未安装 tmux；Linux 可通过系统包管理器安装 tmux，或重新安装带有内置组件的 P2PCLI"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn automatic_input_requires_an_empty_recognized_prompt() {
        for screen in [">\n", "❯ \n", "│ ›   │\n"] {
            assert!(empty_agent_prompt(screen, None, 2, 0));
        }
        for screen in ["", "$ ", "PS C:\\> ", "❯ existing draft", "❯ Try something", "› 1. Yes", "unknown widget"] {
            assert!(!empty_agent_prompt(screen, None, 2, 0));
        }
        assert!(!empty_agent_prompt("❯\nexisting draft", None, 0, 1));
        assert!(!empty_agent_prompt("❯", None, 1, 5));

        // 真实 Claude Code 空输入框：反显假光标 + 暗色 placeholder
        let claude_plain = "────────────────────────────────────────\n❯\u{a0}Try \"how does <filepath> work?\"\n────────────────────────────────────────\n  ⏵⏵ auto mode on (shift+tab to cycle)\n";
        let claude_styled = "────────────────────────────────────────\n❯\u{a0}\x1b[7mT\x1b[27m\x1b[2mry \"how does <filepath> work?\"\x1b[22m\n────────────────────────────────────────\n  ⏵⏵ auto mode on (shift+tab to cycle)\n";
        assert!(empty_agent_prompt(claude_plain, Some(claude_styled), 2, 1));
        // 即使硬件光标停在底部状态栏，也能认出上方紧邻的空输入框
        assert!(empty_agent_prompt(claude_plain, Some(claude_styled), 0, 3));

        // 真实 Codex / Gemini 灰色占位文字
        let gemini_plain = "│ > Type your message or @path/to/file │\n";
        let gemini_styled = "│ > \x1b[90mType your message or @path/to/file\x1b[39m │\n";
        assert!(empty_agent_prompt(gemini_plain, Some(gemini_styled), 4, 0));

        // 用户已键入的正常前景色文字，即使把光标移回开头也必须拒绝
        let draft_plain = "❯ fix login bug\n";
        let draft_styled = "❯ \x1b[39mfix login bug\x1b[0m\n";
        assert!(!empty_agent_prompt(draft_plain, Some(draft_styled), 2, 0));
        assert!(!empty_agent_prompt(draft_plain, Some(draft_styled), 15, 0));

        // 多行草稿必须拒绝
        let multiline_plain = "│ > │\n│ second line of draft │\n";
        assert!(!empty_agent_prompt(multiline_plain, None, 4, 0));
    }

    #[cfg(feature = "host")]
    #[test]
    fn desktop_uses_only_the_explicit_sidecar_path() {
        let existing = std::env::current_exe().unwrap();
        assert_eq!(executable(Some(&existing)).unwrap(), existing);
        let missing = existing.with_file_name(format!("missing-mux-{:032x}", rand::random::<u128>()));
        assert!(executable(Some(&missing)).is_err());
        assert!(executable(Some(Path::new("psmux.exe"))).is_err());
    }
    #[test]
    fn session_targets_are_bound_to_authenticated_owner() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let id = "1".repeat(32);
        assert_ne!(SessionManager::name(&a, &id).unwrap(), SessionManager::name(&b, &id).unwrap());
        for bad in ["", "-a", "work:0", "../session", "x;kill-server"] {
            assert!(SessionManager::name(&a, bad).is_err());
        }
    }

    #[test]
    fn detects_xterm_truecolor_feature_entries() {
        let default = "\
terminal-features[0] xterm*:clipboard:ccolour:cstyle:focus:title
terminal-features[1] screen*:title
terminal-features[2] rxvt*:ignorefkeys
";
        assert!(!has_xterm_feature(default, "RGB"));
        assert!(!has_xterm_feature("terminal-features[0] screen*:RGB\n", "RGB"));
        assert!(has_xterm_feature(&format!("{default}terminal-features[3] xterm*:RGB\n"), "RGB"));
        assert!(has_xterm_feature("terminal-features[0] \"xterm-256color:RGB\"\n", "RGB"));
        assert!(has_xterm_feature("terminal-features[0] *:RGB\n", "RGB"));
        assert!(has_xterm_feature("terminal-overrides[0] linux*:AX@\nterminal-overrides[1] xterm*:Tc\n", "Tc"));
        assert!(!has_xterm_feature("terminal-overrides[0] linux*:AX@\n", "Tc"));
    }

    #[cfg(all(feature = "host", not(windows)))]
    #[tokio::test]
    async fn attach_enables_truecolor_idempotently_including_preexisting_server() {
        let sidecar = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Some("tmux-aarch64-apple-darwin")
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            Some("tmux-x86_64-apple-darwin")
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some("p2pcli-tmux-x86_64-unknown-linux-gnu")
        } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
            Some("p2pcli-tmux-aarch64-unknown-linux-gnu")
        } else {
            None
        };
        let program = sidecar
            .map(|name| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../app/src-tauri/binaries").join(name))
            .filter(|p| p.is_file());
        if executable(program.as_deref()).is_err() {
            return;
        }
        let key = format!("{:064x}", rand::random::<u128>());
        let owner = "a".repeat(64);
        let mgr = SessionManager::new(&key, program.clone());

        // 模拟老版本 P2PCLI 已经拉起、且没有 CLAUDE_CODE_TMUX_TRUECOLOR 的 tmux 服务
        let pre_out = Command::new(executable(program.as_deref()).unwrap())
            .args(["-L", &mgr.namespace, "new-session", "-d", "-s", "preexisting", "sleep", "30"])
            .env_remove("TMUX")
            .env_remove("CLAUDE_CODE_TMUX_TRUECOLOR")
            .output()
            .await
            .unwrap();
        assert!(pre_out.status.success(), "preexisting tmux failed: {}", String::from_utf8_lossy(&pre_out.stderr));

        let result = async {
            let (_, id) = mgr.attach(&owner, None, 100, 30, &[]).await?;
            let name = SessionManager::name(&owner, &id)?;

            // 新会话所在环境与服务全局环境都应具备 CLAUDE_CODE_TMUX_TRUECOLOR=1
            let sess_env = mgr.command(&["show-environment", "-t", &name, "CLAUDE_CODE_TMUX_TRUECOLOR"]).await?;
            assert!(sess_env.status.success());
            assert_eq!(String::from_utf8_lossy(&sess_env.stdout).trim(), "CLAUDE_CODE_TMUX_TRUECOLOR=1");

            let global_env = mgr.command(&["show-environment", "-g", "CLAUDE_CODE_TMUX_TRUECOLOR"]).await?;
            assert!(global_env.status.success());
            assert_eq!(String::from_utf8_lossy(&global_env.stdout).trim(), "CLAUDE_CODE_TMUX_TRUECOLOR=1");

            let tf1 = mgr.command(&["show-options", "-s", "terminal-features"]).await?;
            assert!(tf1.status.success());
            let tf1_text = String::from_utf8_lossy(&tf1.stdout).into_owned();
            assert!(has_xterm_feature(&tf1_text, "RGB"), "missing RGB in terminal-features:\n{tf1_text}");

            // 重复附着（恢复会话）不得重复追加 terminal-features
            let _ = mgr.attach(&owner, Some(&id), 100, 30, &[]).await?;
            let tf2 = mgr.command(&["show-options", "-s", "terminal-features"]).await?;
            let tf2_text = String::from_utf8_lossy(&tf2.stdout).into_owned();
            assert_eq!(tf1_text, tf2_text, "terminal-features grew on repeated attach");
            Ok::<(), anyhow::Error>(())
        }.await;

        let _ = mgr.command(&["kill-server"]).await;
        result.unwrap();
    }
}
