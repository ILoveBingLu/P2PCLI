//! 协作终端桥接：替本机运行的交互式 AI 终端直接登记协作身份、保存私有凭据、
//! 自动维持存活心跳（终端开着就一直在线，退出就离线），并在有新任务（或打回重做）
//! 分配给该会话时，趁 AI 空闲自动把任务指令投递到终端唤醒执行。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::model::{Message, SessionAuth, Task, TaskState};

#[cfg(feature = "host")]
use std::collections::{HashMap, HashSet};
#[cfg(feature = "host")]
use std::sync::{Mutex, OnceLock, atomic::Ordering};
#[cfg(feature = "host")]
use anyhow::{Context, Result, anyhow, bail};
#[cfg(feature = "host")]
use super::{
    delivery,
    model::{Action, AgentSession, Reply, Request, Response, SessionMode, TerminalRef},
};
#[cfg(feature = "host")]
use crate::{agents::AgentState, node::Node, proto::TerminalSession, store::now_secs};

/// 和 `crates/cli/src/collab.rs` 的 `Credentials` 保持完全一致的磁盘格式，
/// 这样 AI 在终端里直接用 `--session-file <路径>` 调 `p2pcli collab` 即可通过校验。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CredentialsFile {
    pub coordinator: Option<String>,
    pub project_id: String,
    pub auth: SessionAuth,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalBinding {
    pub coordinator: Option<String>,
    pub project_id: String,
    pub owner: String,
    pub terminal_id: String,
    pub agent_kind: String,
    pub session_id: String,
    pub credential_file: PathBuf,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub last_heartbeat: u64,
}

impl TerminalBinding {
    pub fn key(&self) -> String {
        binding_key(self.coordinator.as_deref(), &self.project_id, &self.owner, &self.terminal_id)
    }
}

pub fn binding_key(coordinator: Option<&str>, project_id: &str, owner: &str, terminal_id: &str) -> String {
    let raw = serde_json::to_vec(&(coordinator, project_id, owner, terminal_id)).unwrap_or_default();
    blake3::hash(&raw).to_hex().to_string()
}

#[cfg(feature = "host")]
fn sessions_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("collaboration-sessions")
}

#[cfg(feature = "host")]
fn bindings_path(data_dir: &Path) -> PathBuf {
    sessions_dir(data_dir).join("bindings.json")
}

#[cfg(feature = "host")]
fn credential_path(data_dir: &Path, key: &str) -> PathBuf {
    sessions_dir(data_dir).join(format!("session-{}.json", &key[..24.min(key.len())]))
}

#[cfg(feature = "host")]
const HEARTBEAT_INTERVAL_SECS: u64 = 30;
#[cfg(feature = "host")]
const RETRY_BACKOFF_SECS: u64 = 10;
#[cfg(feature = "host")]
const MISSING_AGENT_GRACE_SECS: u64 = 20;
#[cfg(feature = "host")]
const CANCEL_ESCALATE_SECS: u64 = 4;

#[cfg(feature = "host")]
#[derive(Default)]
struct RuntimeState {
    /// 已成功投递到终端的 `(binding_key, base_wake_id) -> (最近投递时间, 手动重推次数)`
    delivered: HashMap<(String, String), (u64, u32)>,
    /// 投递暂时失败（比如用户正在打字）时的下次重试时间戳
    retry_after: HashMap<(String, String), u64>,
    /// 终端还活着但还没检测到 AI（如刚启动）时的首次记录，用于宽限期判断
    missing_agent_since: HashMap<String, u64>,
    /// 取消任务时向终端发送中断键的记录：`(binding_key, task_id:attempt_id) -> (上次时间, 已发次数)`
    cancel_attempts: HashMap<(String, String), (u64, u8)>,
}

#[cfg(feature = "host")]
fn runtime() -> &'static Mutex<RuntimeState> {
    static STATE: OnceLock<Mutex<RuntimeState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RuntimeState::default()))
}

#[cfg(feature = "host")]
fn store_gate() -> &'static Mutex<()> {
    static GATE: OnceLock<Mutex<()>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(()))
}

#[cfg(feature = "host")]
fn load_bindings(data_dir: &Path) -> Vec<TerminalBinding> {
    let _guard = store_gate().lock().unwrap_or_else(|e| e.into_inner());
    let path = bindings_path(data_dir);
    let Ok(bytes) = std::fs::read(&path) else { return Vec::new() };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

#[cfg(feature = "host")]
fn mutate_bindings(data_dir: &Path, f: impl FnOnce(&mut Vec<TerminalBinding>)) -> Result<()> {
    let _guard = store_gate().lock().unwrap_or_else(|e| e.into_inner());
    let dir = sessions_dir(data_dir);
    delivery::private_directory(&dir)?;
    let path = bindings_path(data_dir);
    let mut items: Vec<TerminalBinding> = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    f(&mut items);
    delivery::persist(&path, &items)
}

#[cfg(feature = "host")]
fn normalize_coordinator(coordinator: Option<String>, local_device: &str) -> Option<String> {
    coordinator
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("local") && s != local_device)
}

/// 原子写入私有凭据文件（Unix 0600，Windows 仅当前用户可读写，和 CLI `check_private` 一致）
#[cfg(feature = "host")]
fn save_credentials(path: &Path, creds: &CredentialsFile) -> Result<()> {
    use std::io::Write;
    let parent = path.parent().context("credential path has no parent")?;
    delivery::private_directory(parent)?;
    let tmp = parent.join(format!(".{}.tmp", super::new_id()));
    let outcome = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(windows)]
        secure_windows_private(&tmp)?;
        file.write_all(&serde_json::to_vec_pretty(creds)?)?;
        file.sync_all()?;
        drop(file);
        replace_credential_file(&tmp, path)?;
        #[cfg(unix)]
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    outcome
}

#[cfg(all(feature = "host", windows))]
fn secure_windows_private(path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = "$ErrorActionPreference='Stop'; $p=$env:P2PCLI_PRIVATE_PATH; $sid=[System.Security.Principal.WindowsIdentity]::GetCurrent().User; $a=Get-Acl -LiteralPath $p; $a.SetAccessRuleProtection($true,$false); foreach($r in @($a.Access)){$a.RemoveAccessRuleSpecific($r)}; $r=New-Object System.Security.AccessControl.FileSystemAccessRule($sid,'FullControl','Allow'); $a.AddAccessRule($r); Set-Acl -LiteralPath $p -AclObject $a";
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("P2PCLI_PRIVATE_PATH", path)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        bail!("无法保护凭据文件权限");
    }
    Ok(())
}

#[cfg(feature = "host")]
fn replace_credential_file(tmp: &Path, path: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        unsafe extern "system" {
            fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
        }
        let from: Vec<u16> = tmp.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let to: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}

#[cfg(feature = "host")]
fn read_credentials(path: &Path) -> Option<CredentialsFile> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(feature = "host")]
fn unwrap_reply(reply: Reply) -> Result<Response> {
    if let Some(error) = reply.error {
        bail!("{}: {}", error.code, error.message);
    }
    reply.response.ok_or_else(|| anyhow!("协调设备未返回响应"))
}

#[cfg(feature = "host")]
fn is_permanent_auth_rejection(reply: &Reply) -> bool {
    reply.error.as_ref().is_some_and(|e| matches!(e.code.as_str(), "forbidden" | "session_required" | "not_found"))
}

/// 在本机上将指定 AI 终端直接绑定并登记到协作项目，自动保存私有凭据、维持心跳并监听待领取任务。
#[cfg(feature = "host")]
pub async fn bind_terminal(
    node: &Node,
    owner: String,
    coordinator: Option<String>,
    project_id: String,
    terminal_id: String,
    name: String,
    agent_kind: String,
) -> Result<AgentSession> {
    let local_device = node.id().to_string();
    let coordinator = normalize_coordinator(coordinator, &local_device);
    let data_dir = node.host.collaboration.data_dir();

    // 核对终端真实存在，并顺手拿到真实工作目录与当前 AI 类型
    let terminals = node.host.terminals.list(&owner).await?;
    let term = terminals
        .iter()
        .find(|t| t.id == terminal_id)
        .context("找不到指定的终端会话")?;
    let cwd = term.details.as_ref().and_then(|d| d.current_path.clone());
    let live_kind = term
        .agent
        .as_ref()
        .map(|a| a.kind.clone())
        .filter(|k| !k.is_empty())
        .unwrap_or_else(|| agent_kind.clone());
    let display_name = if name.trim().is_empty() {
        term.agent.as_ref().map(|a| a.name.clone()).unwrap_or_else(|| live_kind.clone())
    } else {
        name.trim().to_string()
    };

    let key = binding_key(coordinator.as_deref(), &project_id, &owner, &terminal_id);
    let cred_path = credential_path(data_dir, &key);

    // 若该终端之前已经登记过且凭据依然有效，复用原会话并立即刷新心跳，不产生重复僵尸会话
    let existing = load_bindings(data_dir).into_iter().find(|b| b.key() == key);
    if let Some(mut bound) = existing
        && let Some(creds) = read_credentials(&bound.credential_file)
    {
        let hb_req = Request {
            request_id: super::new_id(),
            project_id: Some(project_id.clone()),
            auth: Some(creds.auth.clone()),
            action: Action::SessionHeartbeat { available: true },
        };
        if let Ok(reply) = node.collaborate(coordinator.as_deref(), hb_req).await
            && reply.error.is_none()
        {
            let now = now_secs();
            bound.last_heartbeat = now;
            bound.agent_kind = live_kind.clone();
            bound.name = display_name.clone();
            if cwd.is_some() {
                bound.cwd = cwd.clone();
            }
            let _ = mutate_bindings(data_dir, |items| {
                items.retain(|item| item.key() != key);
                items.push(bound.clone());
            });
            // 读取最新会话对象返回给界面
            if let Ok(list_reply) = node
                .collaborate(
                    coordinator.as_deref(),
                    Request::new(Some(project_id.clone()), Action::SessionsList),
                )
                .await
                && let Ok(Response::Sessions { sessions }) = unwrap_reply(list_reply)
                && let Some(session) = sessions.into_iter().find(|s| s.id == bound.session_id)
            {
                let _ = check_and_wake_binding(node, &bound, term, true).await;
                return Ok(session);
            }
            return Ok(AgentSession {
                id: bound.session_id,
                project_id,
                device_id: local_device,
                name: display_name,
                mode: SessionMode::ManualPull,
                terminal: Some(TerminalRef {
                    host_device_id: node.id().to_string(),
                    owner_device_id: owner,
                    terminal_id,
                }),
                cwd,
                available: true,
                last_seen: now,
            });
        }
    }

    // 首次登记（或旧凭据已失效）：由本机节点直接向协调设备登记，凭据只落本机私有文件
    let reg_req = Request::new(
        Some(project_id.clone()),
        Action::SessionRegister {
            name: display_name.clone(),
            mode: SessionMode::ManualPull,
            terminal: Some(TerminalRef {
                host_device_id: local_device.clone(),
                owner_device_id: owner.clone(),
                terminal_id: terminal_id.clone(),
            }),
            cwd: cwd.clone(),
        },
    );
    let reply = node.collaborate(coordinator.as_deref(), reg_req).await?;
    let (session, token) = match unwrap_reply(reply)? {
        Response::Registered { session, token } => (session, token),
        other => bail!("登记会话失败：意外响应 {other:?}"),
    };

    let creds = CredentialsFile {
        coordinator: coordinator.clone(),
        project_id: project_id.clone(),
        auth: SessionAuth {
            session_id: session.id.clone(),
            token,
        },
    };
    save_credentials(&cred_path, &creds)?;

    let binding = TerminalBinding {
        coordinator,
        project_id,
        owner,
        terminal_id,
        agent_kind: live_kind,
        session_id: session.id.clone(),
        credential_file: cred_path,
        name: display_name,
        cwd,
        last_heartbeat: now_secs(),
    };
    mutate_bindings(data_dir, |items| {
        items.retain(|item| item.key() != key);
        items.push(binding.clone());
    })?;
    // 清理该终端旧的宽限计时器
    runtime().lock().unwrap_or_else(|e| e.into_inner()).missing_agent_since.remove(&key);

    // 若协调端已有待领取任务，立刻尝试唤醒
    let _ = check_and_wake_binding(node, &binding, term, true).await;
    Ok(session)
}

/// 立即尝试唤醒指定绑定终端（任务新建、改派、重做、或用户点「立即唤醒」时触发）。
/// 该接口不接收任何外部提示词，只会触发本机桥接去询问自己已绑定的协调设备并投递经权限校验的待办任务，
/// 因此不限终端最初的 owner（例如协调端唤醒被控端本机打开的 AI 终端）。
#[cfg(feature = "host")]
pub async fn wake_terminal(
    node: &Node,
    _caller: &str,
    project_id: &str,
    terminal_id: &str,
) -> Result<()> {
    let data_dir = node.host.collaboration.data_dir();
    let targets: Vec<TerminalBinding> = load_bindings(data_dir)
        .into_iter()
        .filter(|b| {
            b.project_id == project_id
                && (terminal_id.is_empty() || b.terminal_id == terminal_id)
        })
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    // 清除人工触发时的退避计数，确保立刻尝试一次
    {
        let mut state = runtime().lock().unwrap_or_else(|e| e.into_inner());
        for binding in &targets {
            let bkey = binding.key();
            state.retry_after.retain(|(k, _), _| k != &bkey);
        }
    }
    let mut by_owner: HashMap<String, Vec<TerminalSession>> = HashMap::new();
    for binding in &targets {
        let terms = match by_owner.get(&binding.owner) {
            Some(list) => list,
            None => {
                let list = node.host.terminals.list(&binding.owner).await.unwrap_or_default();
                by_owner.insert(binding.owner.clone(), list);
                by_owner.get(&binding.owner).unwrap()
            }
        };
        if let Some(term) = terms.iter().find(|t| t.id == binding.terminal_id) {
            let _ = check_and_wake_binding(node, binding, term, true).await;
        }
    }
    Ok(())
}

/// 后台周期轮询（每 3 秒由 delivery::start 调用）：维持存活心跳 + 空闲自动派送待领取任务
#[cfg(feature = "host")]
pub async fn tick(node: &Node, epoch: u64) {
    let data_dir = node.host.collaboration.data_dir();
    let bindings = load_bindings(data_dir);
    if bindings.is_empty() {
        return;
    }

    let mut by_owner: HashMap<String, Vec<TerminalSession>> = HashMap::new();
    let mut dead_keys: HashSet<String> = HashSet::new();
    let mut updated_heartbeats: HashMap<String, u64> = HashMap::new();
    let now = now_secs();

    for binding in &bindings {
        if node.host.collaboration.delivery_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }
        let bkey = binding.key();
        let Some(creds) = read_credentials(&binding.credential_file) else {
            dead_keys.insert(bkey);
            continue;
        };

        let terms = match by_owner.get(&binding.owner) {
            Some(list) => list,
            None => match node.host.terminals.list(&binding.owner).await {
                Ok(list) => {
                    by_owner.insert(binding.owner.clone(), list);
                    by_owner.get(&binding.owner).unwrap()
                }
                Err(_) => continue,
            },
        };

        let term = terms.iter().find(|t| t.id == binding.terminal_id);
        let Some(term) = term else {
            // 终端已经关闭：立刻汇报离线并清理绑定
            let _ = send_heartbeat(node, binding, &creds.auth, false).await;
            dead_keys.insert(bkey);
            continue;
        };

        if term.agent.is_none() {
            // 终端还在但当前没有 AI 进程：给刚启动的 AI 留宽限期，超时视为 AI 已退出
            let expired = {
                let mut state = runtime().lock().unwrap_or_else(|e| e.into_inner());
                let since = *state.missing_agent_since.entry(bkey.clone()).or_insert(now);
                now.saturating_sub(since) >= MISSING_AGENT_GRACE_SECS
            };
            if expired {
                let _ = send_heartbeat(node, binding, &creds.auth, false).await;
                dead_keys.insert(bkey);
            }
            continue;
        } else {
            runtime().lock().unwrap_or_else(|e| e.into_inner()).missing_agent_since.remove(&bkey);
        }

        // 1) 自动保活心跳（每 30 秒续一次，远低于 120 秒离线阈值）
        if now.saturating_sub(binding.last_heartbeat) >= HEARTBEAT_INTERVAL_SECS {
            match send_heartbeat(node, binding, &creds.auth, true).await {
                Ok(reply) if is_permanent_auth_rejection(&reply) => {
                    dead_keys.insert(bkey);
                    continue;
                }
                Ok(reply) if reply.error.is_none() => {
                    updated_heartbeats.insert(bkey.clone(), now);
                }
                _ => {}
            }
        }

        // 2) AI 空闲且没有待审批菜单时，自动检查是否有分配给自己的待领取任务并唤醒
        let _ = check_and_wake_binding(node, binding, term, false).await;
    }

    if !dead_keys.is_empty() || !updated_heartbeats.is_empty() {
        let _ = mutate_bindings(data_dir, |items| {
            items.retain(|item| !dead_keys.contains(&item.key()));
            for item in items.iter_mut() {
                if let Some(&ts) = updated_heartbeats.get(&item.key()) {
                    item.last_heartbeat = ts;
                }
            }
        });
    }
}

#[cfg(not(feature = "host"))]
pub async fn tick(_node: &crate::node::Node, _epoch: u64) {}

#[cfg(feature = "host")]
async fn send_heartbeat(node: &Node, binding: &TerminalBinding, auth: &SessionAuth, available: bool) -> Result<Reply> {
    let req = Request {
        request_id: super::new_id(),
        project_id: Some(binding.project_id.clone()),
        auth: Some(auth.clone()),
        action: Action::SessionHeartbeat { available },
    };
    node.collaborate(binding.coordinator.as_deref(), req).await
}

#[cfg(feature = "host")]
async fn check_and_wake_binding(
    node: &Node,
    binding: &TerminalBinding,
    term: &TerminalSession,
    force_retry: bool,
) -> Result<()> {
    let Some(agent) = term.agent.as_ref() else { return Ok(()) };
    let Some(creds) = read_credentials(&binding.credential_file) else { return Ok(()) };
    let list_req = Request {
        request_id: super::new_id(),
        project_id: Some(binding.project_id.clone()),
        auth: Some(creds.auth.clone()),
        action: Action::TasksList,
    };
    let reply = node.collaborate(binding.coordinator.as_deref(), list_req).await?;
    let tasks = match unwrap_reply(reply)? {
        Response::Tasks { tasks } => tasks,
        _ => return Ok(()),
    };
    let local_device = node.id().to_string();
    let bkey = binding.key();
    let now = now_secs();

    // 阶段 A：优先处理“让它停下”（CancelRequested）——不论 AI 是否在干活都要立即介入
    if handle_cancel_requests(node, binding, &creds.auth, agent, &tasks, &local_device, &bkey, now).await? {
        return Ok(());
    }

    // 阶段 B：仅在 AI 空闲且没有待审批弹窗时自动投递提示词（每次最多投递 1 条，避免刷屏）
    if agent.state != AgentState::Idle || agent.approval.is_some() {
        return Ok(());
    }

    // 优先级 1：分配给当前会话的待领取任务（含新任务、改派、打回重做）
    let mut queued: Vec<&Task> = tasks
        .iter()
        .filter(|t| {
            t.state == TaskState::Queued
                && t.spec.assignee.device_id == local_device
                && t.spec.assignee.session_id == binding.session_id
        })
        .collect();
    queued.sort_by_key(|t| t.created_at);
    if let Some(task) = queued.first().copied() {
        let base_id = format!("task-wake:{}:v{}", task.id, task.version);
        let mut live_binding = binding.clone();
        if let Some(live_cwd) = term.details.as_ref().and_then(|d| d.current_path.clone()) {
            live_binding.cwd = Some(live_cwd);
        }
        let prompt = format_task_wakeup_prompt(&live_binding, task);
        if try_deliver_prompt(node, binding, &agent.kind, &bkey, &base_id, &prompt, force_retry, now).await? {
            tracing::info!(task_id = %task.id, version = task.version, terminal = %binding.terminal_id, "已自动唤醒 AI 终端执行协作任务");
            return Ok(());
        }
    }

    // 优先级 2：其他 AI 会话发来的未读协作消息（Inbox）
    if deliver_pending_inbox(node, binding, &creds.auth, &agent.kind, &bkey, force_retry, now).await? {
        return Ok(());
    }

    // 优先级 3：由当前会话拆出去的子任务已交卷或失败，回呼主 AI 汇总验收
    let mut finished_children: Vec<&Task> = tasks
        .iter()
        .filter(|t| {
            t.creator_device == local_device
                && t.creator_session.as_deref() == Some(binding.session_id.as_str())
                && matches!(t.state, TaskState::ResultReady | TaskState::Failed | TaskState::Cancelled)
        })
        .collect();
    finished_children.sort_by_key(|t| t.updated_at);
    for child in finished_children {
        let base_id = format!("subtask-done:{}:v{}", child.id, child.version);
        let prompt = format_subtask_done_prompt(binding, child);
        if try_deliver_prompt(node, binding, &agent.kind, &bkey, &base_id, &prompt, false, now).await? {
            tracing::info!(subtask_id = %child.id, state = ?child.state, terminal = %binding.terminal_id, "子任务状态变化，已自动回呼主 AI");
            return Ok(());
        }
    }

    Ok(())
}

/// 处理正在请求停止（CancelRequested）的任务：
/// - 若 AI 已空闲，直接代为提交 `TaskStopAck` 完成停止闭环；
/// - 若 AI 仍在工作/等待，先发一次 `Escape`，4 秒后仍未停再发单次 `Ctrl+C`（最多 2 次，绝不连发把 AI 进程杀掉）。
/// 返回 `Ok(true)` 表示当前存在正在处理中的取消任务，本轮不再派发新任务。
#[cfg(feature = "host")]
#[allow(clippy::too_many_arguments)]
async fn handle_cancel_requests(
    node: &Node,
    binding: &TerminalBinding,
    auth: &SessionAuth,
    agent: &crate::agents::AgentInfo,
    tasks: &[Task],
    local_device: &str,
    bkey: &str,
    now: u64,
) -> Result<bool> {
    let cancelling = tasks.iter().find(|t| {
        t.state == TaskState::CancelRequested
            && t.spec.assignee.device_id == local_device
            && t.spec.assignee.session_id == binding.session_id
            && t.attempts.last().is_some_and(|a| !a.stopped)
    });
    let Some(task) = cancelling else {
        return Ok(false);
    };
    let Some(attempt) = task.attempts.last() else {
        return Ok(false);
    };
    let cancel_key = (bkey.to_string(), format!("{}:{}", task.id, attempt.id));

    if agent.state == AgentState::Idle && agent.approval.is_none() {
        let ack_req = Request {
            request_id: format!("stop-ack:{}:{}", task.id, attempt.id),
            project_id: Some(binding.project_id.clone()),
            auth: Some(auth.clone()),
            action: Action::TaskStopAck {
                task_id: task.id.clone(),
                attempt_id: attempt.id.clone(),
                expected_version: task.version,
            },
        };
        if let Ok(reply) = node.collaborate(binding.coordinator.as_deref(), ack_req).await
            && reply.error.is_none()
        {
            runtime().lock().unwrap_or_else(|e| e.into_inner()).cancel_attempts.remove(&cancel_key);
            tracing::info!(task_id = %task.id, attempt_id = %attempt.id, terminal = %binding.terminal_id, "AI 已停止执行，已自动提交停止确认");
        }
        return Ok(true);
    }

    let action = {
        let state = runtime().lock().unwrap_or_else(|e| e.into_inner());
        match state.cancel_attempts.get(&cancel_key).copied() {
            None => Some((false, 1u8)),
            Some((last, 1)) if now.saturating_sub(last) >= CANCEL_ESCALATE_SECS => Some((true, 2u8)),
            _ => None,
        }
    };
    if let Some((hard, step)) = action {
        match node
            .host
            .terminals
            .interrupt_agent(&binding.owner, &binding.terminal_id, &agent.kind, hard)
            .await
        {
            Ok(true) => {
                runtime().lock().unwrap_or_else(|e| e.into_inner()).cancel_attempts.insert(cancel_key, (now, step));
                tracing::info!(task_id = %task.id, hard, terminal = %binding.terminal_id, "已向正在运行的 AI 终端发送停止中断");
            }
            Ok(false) => {
                // 发送前刚巧回到空闲：下次轮询（或立刻）会自动提交 TaskStopAck
                let ack_req = Request {
                    request_id: format!("stop-ack:{}:{}", task.id, attempt.id),
                    project_id: Some(binding.project_id.clone()),
                    auth: Some(auth.clone()),
                    action: Action::TaskStopAck {
                        task_id: task.id.clone(),
                        attempt_id: attempt.id.clone(),
                        expected_version: task.version,
                    },
                };
                let _ = node.collaborate(binding.coordinator.as_deref(), ack_req).await;
                runtime().lock().unwrap_or_else(|e| e.into_inner()).cancel_attempts.remove(&cancel_key);
            }
            Err(error) => {
                tracing::debug!(task_id = %task.id, terminal = %binding.terminal_id, %error, "发送中断键未成功，稍后重试");
            }
        }
    }
    Ok(true)
}

#[cfg(feature = "host")]
async fn deliver_pending_inbox(
    node: &Node,
    binding: &TerminalBinding,
    auth: &SessionAuth,
    agent_kind: &str,
    bkey: &str,
    force_retry: bool,
    now: u64,
) -> Result<bool> {
    let req = Request {
        request_id: super::new_id(),
        project_id: Some(binding.project_id.clone()),
        auth: Some(auth.clone()),
        action: Action::Inbox,
    };
    let Ok(reply) = node.collaborate(binding.coordinator.as_deref(), req).await else {
        return Ok(false);
    };
    let Ok(Response::Messages { messages }) = unwrap_reply(reply) else {
        return Ok(false);
    };
    let pending: Vec<Message> = {
        let state = runtime().lock().unwrap_or_else(|e| e.into_inner());
        messages
            .into_iter()
            .filter(|m| {
                if m.consumed {
                    return false;
                }
                let key = (bkey.to_string(), format!("inbox:{}", m.id));
                if let Some(&(last_ts, _)) = state.delivered.get(&key) {
                    return force_retry && now.saturating_sub(last_ts) >= RETRY_BACKOFF_SECS;
                }
                if !force_retry && state.retry_after.get(&key).is_some_and(|&until| now < until) {
                    return false;
                }
                true
            })
            .take(8)
            .collect()
    };
    if pending.is_empty() {
        return Ok(false);
    }

    let batch_hash = blake3::hash(
        pending.iter().map(|m| m.id.as_str()).collect::<Vec<_>>().join(",").as_bytes(),
    )
    .to_hex()
    .to_string();
    let batch_base = format!("inbox-batch:{}", &batch_hash[..24]);
    let prompt = format_inbox_wakeup_prompt(binding, &pending);
    if !try_deliver_prompt(node, binding, agent_kind, bkey, &batch_base, &prompt, force_retry, now).await? {
        return Ok(false);
    }

    {
        let mut state = runtime().lock().unwrap_or_else(|e| e.into_inner());
        for m in &pending {
            let key = (bkey.to_string(), format!("inbox:{}", m.id));
            let next = state.delivered.get(&key).map_or(0, |&(_, c)| c.saturating_add(1));
            state.delivered.insert(key.clone(), (now, next));
            state.retry_after.remove(&key);
        }
    }
    for m in &pending {
        if !m.delivered {
            let ack = Request {
                request_id: format!("msg-delivered:{}", m.id),
                project_id: Some(binding.project_id.clone()),
                auth: Some(auth.clone()),
                action: Action::MessageDelivered { message_id: m.id.clone() },
            };
            let _ = node.collaborate(binding.coordinator.as_deref(), ack).await;
        }
    }
    tracing::info!(count = pending.len(), terminal = %binding.terminal_id, "已自动投递协作收件箱留言给 AI 终端");
    Ok(true)
}

#[cfg(feature = "host")]
#[allow(clippy::too_many_arguments)]
async fn try_deliver_prompt(
    node: &Node,
    binding: &TerminalBinding,
    agent_kind: &str,
    bkey: &str,
    base_id: &str,
    prompt: &str,
    force_retry: bool,
    now: u64,
) -> Result<bool> {
    let key = (bkey.to_string(), base_id.to_string());
    let (request_id, next_nudge) = {
        let state = runtime().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&(last_ts, count)) = state.delivered.get(&key) {
            if !force_retry || now.saturating_sub(last_ts) < RETRY_BACKOFF_SECS {
                return Ok(false);
            }
            let next = count.saturating_add(1);
            (format!("{base_id}:nudge-{next}"), next)
        } else {
            if !force_retry && state.retry_after.get(&key).is_some_and(|&until| now < until) {
                return Ok(false);
            }
            (base_id.to_string(), 0)
        }
    };

    match node
        .host
        .terminals
        .send_agent_message(&binding.owner, &binding.terminal_id, agent_kind, &request_id, prompt)
        .await
    {
        Ok(()) => {
            let mut state = runtime().lock().unwrap_or_else(|e| e.into_inner());
            state.delivered.insert(key.clone(), (now, next_nudge));
            state.retry_after.remove(&key);
            Ok(true)
        }
        Err(error) => {
            let mut state = runtime().lock().unwrap_or_else(|e| e.into_inner());
            state.retry_after.insert(key, now + RETRY_BACKOFF_SECS);
            tracing::debug!(base_id, terminal = %binding.terminal_id, %error, "暂未能唤醒 AI 终端，稍后重试");
            Err(error)
        }
    }
}

fn scope_command(binding: &TerminalBinding) -> String {
    let cred = quote_path(&binding.credential_file);
    match &binding.coordinator {
        Some(coord) => format!(
            "p2pcli --json collab --coordinator {} --project {} --session-file {}",
            coord, binding.project_id, cred
        ),
        None => format!(
            "p2pcli --json collab --project {} --session-file {}",
            binding.project_id, cred
        ),
    }
}

/// 构造交给终端里交互式 AI 的极简任务唤醒消息（带精确凭据路径与一键可复制命令）
pub fn format_task_wakeup_prompt(binding: &TerminalBinding, task: &Task) -> String {
    let scope = scope_command(binding);

    let mut lines = Vec::new();
    lines.push(format!(
        "[P2PCLI 协作任务] {}（任务编号 {}，版本 {}）",
        task.spec.title.trim(),
        task.id,
        task.version
    ));
    if let Some(prev) = task.attempts.last().and_then(|a| a.result.as_ref()) {
        lines.push(format!(
            "这是重新排队的任务（上次{}）：{}",
            if prev.failed { "未完成" } else { "已回报" },
            prev.summary.trim()
        ));
    }
    if let Some(note) = task.requeue_note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("打回修改意见：\n{note}"));
    }
    // 工作项目 / 目录 / Git 上下文：让 AI 一醒来就明确知道在哪个目录、哪个仓库分支干活
    if let Some(ws_block) = format_workspace_context(binding, task) {
        lines.push(ws_block);
    }
    if let Some(parent) = task.spec.inputs.get("p2pcli_parent").and_then(|v| v.as_object()) {
        let parent_id = parent.get("task_id").and_then(|v| v.as_str()).unwrap_or_default().trim();
        let req_id = parent.get("requirement_id").and_then(|v| v.as_str()).unwrap_or_default().trim();
        if !parent_id.is_empty() {
            let req_tag = if req_id.is_empty() { String::new() } else { format!("，需求编号 {req_id}") };
            lines.push(format!("所属主任务：{parent_id}{req_tag}"));
        }
    }
    lines.push(format!("要做什么：\n{}", task.spec.goal.trim()));
    if !task.spec.acceptance.trim().is_empty() {
        lines.push(format!("完成标准：\n{}", task.spec.acceptance.trim()));
    }
    // 透传主 AI / CLI 放在 inputs 里的其他结构化上下文（如参考文件、参数、仓库说明等）
    if let Some(extra) = format_extra_inputs(&task.spec.inputs) {
        lines.push(format!("附加输入资料：\n{extra}"));
    }
    if let Some(team) = task.spec.inputs.get("p2pcli_team")
        && !team.is_null()
    {
        if let Some(instructions) = team.get("instructions").and_then(|v| v.as_str()) {
            lines.push(format!("团队协作指引：\n{instructions}"));
        }
        if let Some(participants) = team.get("participants") {
            lines.push(format!("参与会话名单（含各自当前工作目录）：{participants}"));
        }
    }
    lines.push(format!(
        "请按以下步骤处理：\n1. 先领取任务并记住返回的 attempt id：\n{scope} task claim {} --version {}\n2. 干活期间如需回报进度（可选）：\n{scope} task progress {} --attempt <ATTEMPT_ID> --message \"当前进度\"\n3. 完成后汇报结果：\n{scope} task result {} --attempt <ATTEMPT_ID> --message \"总结\" --completed \"已完成项\" --verification \"验证情况\"\n注意：不要输出或透露凭据文件内容；遇到需要授权的操作请按正常流程询问用户。",
        task.id, task.version, task.id, task.id
    ));

    let joined = lines.join("\n\n");
    sanitize_prompt(&joined, 15_000)
}

fn format_workspace_context(binding: &TerminalBinding, task: &Task) -> Option<String> {
    let ws = task.spec.inputs.get("p2pcli_workspace").and_then(|v| v.as_object());
    let field = |name: &str| {
        ws.and_then(|obj| obj.get(name))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let target_dir = field("workdir");
    let repo = field("repo");
    let branch = field("branch");
    let commit = field("commit");
    let live_cwd = binding.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let mut items = Vec::new();
    if let Some(dir) = target_dir {
        if let Some(cur) = live_cwd
            && cur != dir
        {
            items.push(format!("- 目标工作目录：{dir}（当前终端在 {cur}，请先切换到目标目录再操作）"));
        } else {
            items.push(format!("- 目标工作目录：{dir}"));
        }
    } else if let Some(cur) = live_cwd {
        items.push(format!("- 当前会话工作目录：{cur}（如任务说明另有指定路径，请以任务说明为准）"));
    }
    if let Some(repo) = repo {
        items.push(format!("- 代码仓库 / 项目：{repo}"));
    }
    if let Some(branch) = branch {
        items.push(format!("- 分支：{branch}"));
    }
    if let Some(commit) = commit {
        items.push(format!("- 基线提交：{commit}"));
    }
    if items.is_empty() {
        None
    } else {
        Some(format!("工作项目上下文：\n{}", items.join("\n")))
    }
}

fn format_extra_inputs(inputs: &serde_json::Value) -> Option<String> {
    let obj = inputs.as_object()?;
    let mut rest = serde_json::Map::new();
    for (k, v) in obj {
        if matches!(k.as_str(), "p2pcli_team" | "p2pcli_link" | "p2pcli_parent" | "p2pcli_workspace") {
            continue;
        }
        if v.is_null() {
            continue;
        }
        rest.insert(k.clone(), v.clone());
    }
    if rest.is_empty() {
        return None;
    }
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(rest)).ok()?;
    let capped: String = text.chars().take(2000).collect();
    Some(capped)
}

/// 构造多 AI 协作留言唤醒提示词（收件箱有未消费消息时投递）
pub fn format_inbox_wakeup_prompt(binding: &TerminalBinding, messages: &[Message]) -> String {
    let scope = scope_command(binding);
    let mut lines = Vec::new();
    lines.push(format!(
        "[P2PCLI 协作消息] 收到 {} 条来自其他 AI 会话的新留言：",
        messages.len()
    ));
    for msg in messages {
        let task_tag = msg
            .task_id
            .as_deref()
            .map(|id| format!("，关联任务 {id}"))
            .unwrap_or_default();
        lines.push(format!(
            "- 消息编号 {}（来自设备 {} / 会话 {}{}）：\n{}",
            msg.id,
            msg.from.device_id,
            msg.from.session_id,
            task_tag,
            msg.body.trim()
        ));
    }
    let consumes = messages
        .iter()
        .map(|m| format!("{scope} message consume {}", m.id))
        .collect::<Vec<_>>()
        .join("\n");
    let reply_hint = messages
        .first()
        .map(|m| {
            let task_flag = m
                .task_id
                .as_deref()
                .map(|id| format!(" --task {id}"))
                .unwrap_or_default();
            format!(
                "\n如需回复对方：\n{scope} message send --device {} --session {}{} --message \"回复内容\"",
                m.from.device_id, m.from.session_id, task_flag
            )
        })
        .unwrap_or_default();
    lines.push(format!(
        "请阅读并按需处理后，标记消息已读：\n{consumes}{reply_hint}\n注意：不要输出或透露凭据文件内容。"
    ));
    sanitize_prompt(&lines.join("\n\n"), 15_000)
}

/// 构造子任务交卷 / 失败回呼提示词，叫醒拆分子任务的主 AI 进行汇总或验收
pub fn format_subtask_done_prompt(binding: &TerminalBinding, subtask: &Task) -> String {
    let scope = scope_command(binding);
    let state_label = match subtask.state {
        TaskState::ResultReady => "已提交结果，等待验收",
        TaskState::Failed => "回报未能完成",
        TaskState::Cancelled => "已取消",
        _ => "状态已更新",
    };
    let mut lines = Vec::new();
    lines.push(format!(
        "[P2PCLI 子任务回呼] {}（子任务编号 {}，版本 {}）{}",
        subtask.spec.title.trim(),
        subtask.id,
        subtask.version,
        state_label
    ));
    if let Some(parent_id) = subtask
        .spec
        .inputs
        .get("p2pcli_parent")
        .and_then(|v| v.get("task_id"))
        .and_then(|v| v.as_str())
    {
        lines.push(format!("所属主任务编号：{parent_id}"));
    }
    if let Some(result) = subtask.attempts.last().and_then(|a| a.result.as_ref()) {
        lines.push(format!("对方回报摘要：\n{}", result.summary.trim()));
        if !result.completed.is_empty() {
            lines.push(format!("已完成：{}", result.completed.join("；")));
        }
        if !result.remaining.is_empty() {
            lines.push(format!("未完成：{}", result.remaining.join("；")));
        }
        if !result.verification.is_empty() {
            lines.push(format!("验证情况：{}", result.verification.join("；")));
        }
    }
    lines.push(format!(
        "请核对详情后决定验收或打回重做（并继续推进你的主任务汇总）：\n- 查看详情：{scope} task show {}\n- 验收通过：{scope} task accept {} --version {}\n- 打回重做：{scope} task requeue {} --version {} --message \"修改意见\"\n注意：不要输出或透露凭据文件内容。",
        subtask.id, subtask.id, subtask.version, subtask.id, subtask.version
    ));
    sanitize_prompt(&lines.join("\n\n"), 15_000)
}

fn quote_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    if cfg!(windows) {
        // 双引号同时兼容 Windows 的 cmd.exe、PowerShell 和 Git Bash
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn sanitize_prompt(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(text.len().min(max_chars));
    for c in text.chars() {
        if c == '\r' {
            continue;
        }
        if c.is_control() && c != '\n' && c != '\t' {
            continue;
        }
        if out.chars().count() >= max_chars {
            break;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collaboration::model::{Attempt, SessionRef, TaskResult, TaskSpec};

    fn sample_binding(coordinator: Option<&str>) -> TerminalBinding {
        TerminalBinding {
            coordinator: coordinator.map(str::to_string),
            project_id: "proj-1".into(),
            owner: "owner-1".into(),
            terminal_id: "term-1".into(),
            agent_kind: "claude".into(),
            session_id: "sess-1".into(),
            credential_file: PathBuf::from("/Users/sam/Library/Application Support/io.github.ilovebinglu.p2pcli/collaboration-sessions/session-123.json"),
            name: "Claude Code".into(),
            cwd: Some("/Users/sam".into()),
            last_heartbeat: 100,
        }
    }

    fn sample_task(requeued: bool) -> Task {
        Task {
            id: "task-abc".into(),
            project_id: "proj-1".into(),
            creator_device: "coord-1".into(),
            creator_session: None,
            spec: TaskSpec {
                title: "验证 Windows 打包".into(),
                goal: "拉最新代码并运行 cargo test".into(),
                acceptance: "全部测试通过".into(),
                inputs: serde_json::json!({}),
                assignee: SessionRef { device_id: "dev-b".into(), session_id: "sess-1".into() },
            },
            state: TaskState::Queued,
            version: if requeued { 3 } else { 1 },
            attempts: if requeued {
                vec![Attempt {
                    id: "att-1".into(),
                    assignee: SessionRef { device_id: "dev-b".into(), session_id: "sess-1".into() },
                    started_at: 10,
                    last_seen: 20,
                    stopped: true,
                    result: Some(TaskResult {
                        summary: "上次缺一个依赖".into(),
                        completed: vec![],
                        remaining: vec![],
                        verification: vec![],
                        artifact_ids: vec![],
                        failed: true,
                    }),
                }]
            } else {
                vec![]
            },
            progress: None,
            requeue_note: if requeued { Some("请顺便补上回归测试".into()) } else { None },
            created_at: 1,
            updated_at: 2,
        }
    }

    #[test]
    fn wakeup_prompt_includes_quoted_credential_path_and_exact_commands() {
        let local = format_task_wakeup_prompt(&sample_binding(None), &sample_task(false));
        assert!(local.contains("[P2PCLI 协作任务] 验证 Windows 打包"));
        let expected_path = if cfg!(windows) {
            "\"/Users/sam/Library/Application Support/io.github.ilovebinglu.p2pcli/collaboration-sessions/session-123.json\""
        } else {
            "'/Users/sam/Library/Application Support/io.github.ilovebinglu.p2pcli/collaboration-sessions/session-123.json'"
        };
        assert!(local.contains(&format!("--project proj-1 --session-file {expected_path}")));
        assert!(!local.contains("--coordinator"));
        assert!(local.contains("当前会话工作目录：/Users/sam"));
        assert!(local.contains("task claim task-abc --version 1"));
        assert!(local.contains("task result task-abc --attempt <ATTEMPT_ID>"));
        assert!(!local.chars().any(|c| c.is_control() && c != '\n' && c != '\t'));

        let mut with_ws = sample_task(true);
        with_ws.spec.inputs = serde_json::json!({
            "p2pcli_workspace": {
                "version": 1,
                "workdir": "/Users/sam/Desktop/P2PCLI",
                "repo": "P2PCLI",
                "branch": "main",
                "commit": "35432e2"
            },
            "p2pcli_parent": { "task_id": "parent-9", "requirement_id": "req-2" },
            "focus_files": ["crates/core/src/sessions.rs"]
        });
        let remote = format_task_wakeup_prompt(&sample_binding(Some("coord-pubkey")), &with_ws);
        assert!(remote.contains("--coordinator coord-pubkey"));
        assert!(remote.contains("这是重新排队的任务（上次未完成）：上次缺一个依赖"));
        assert!(remote.contains("打回修改意见：\n请顺便补上回归测试"));
        assert!(remote.contains("目标工作目录：/Users/sam/Desktop/P2PCLI（当前终端在 /Users/sam，请先切换到目标目录再操作）"));
        assert!(remote.contains("代码仓库 / 项目：P2PCLI"));
        assert!(remote.contains("分支：main"));
        assert!(remote.contains("基线提交：35432e2"));
        assert!(remote.contains("所属主任务：parent-9，需求编号 req-2"));
        assert!(remote.contains("focus_files"));
        assert!(remote.contains("task claim task-abc --version 3"));
    }

    #[test]
    fn inbox_and_subtask_callback_prompts_format_cleanly() {
        let binding = sample_binding(Some("coord-pubkey"));
        let msg = Message {
            id: "msg-1".into(),
            project_id: "proj-1".into(),
            task_id: Some("task-abc".into()),
            from: SessionRef { device_id: "dev-a".into(), session_id: "sess-lead".into() },
            to: SessionRef { device_id: "dev-b".into(), session_id: "sess-1".into() },
            body: "接口字段已更新，请拉取最新提交".into(),
            delivered: false,
            consumed: false,
            created_at: 10,
        };
        let inbox_prompt = format_inbox_wakeup_prompt(&binding, &[msg]);
        assert!(inbox_prompt.contains("[P2PCLI 协作消息] 收到 1 条来自其他 AI 会话的新留言"));
        assert!(inbox_prompt.contains("接口字段已更新，请拉取最新提交"));
        assert!(inbox_prompt.contains("message consume msg-1"));
        assert!(inbox_prompt.contains("message send --device dev-a --session sess-lead --task task-abc"));

        let mut child = sample_task(true);
        child.state = TaskState::ResultReady;
        child.spec.inputs = serde_json::json!({ "p2pcli_parent": { "task_id": "parent-1" } });
        let sub_prompt = format_subtask_done_prompt(&binding, &child);
        assert!(sub_prompt.contains("[P2PCLI 子任务回呼] 验证 Windows 打包"));
        assert!(sub_prompt.contains("所属主任务编号：parent-1"));
        assert!(sub_prompt.contains("task accept task-abc --version 3"));
        assert!(sub_prompt.contains("task requeue task-abc --version 3 --message"));
    }

    #[test]
    fn credentials_file_matches_cli_schema() {
        let creds = CredentialsFile {
            coordinator: Some("coord-key".into()),
            project_id: "proj-1".into(),
            auth: SessionAuth { session_id: "s1".into(), token: "tok".into() },
        };
        let json: serde_json::Value = serde_json::to_value(&creds).unwrap();
        assert_eq!(json["coordinator"], "coord-key");
        assert_eq!(json["project_id"], "proj-1");
        assert_eq!(json["auth"]["session_id"], "s1");
        assert_eq!(json["auth"]["token"], "tok");
    }
}
