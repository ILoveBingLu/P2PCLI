//! 可选子模块宿主框架：声明式注册表、独立配置持久化（`<data_dir>/modules.json`）、
//! 按需热启停（`CancellationToken` + 受控子任务组）与未启用零执行隔离。

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tracing::{debug, warn};

use crate::store::{now_secs, write_private};

/// 注册表持久化文件版本。
pub const MODULES_SCHEMA_VERSION: u32 = 1;
/// 持久化文件名（位于数据目录根目录）。
pub const MODULES_FILE_NAME: &str = "modules.json";
/// 子模块私有缓存根目录名（位于数据目录下 `<data_dir>/modules/<id>/`）。
pub const MODULES_DATA_DIR_NAME: &str = "modules";

/// 已注册的可选子模块标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleId {
    /// 外置加密同步与自托管二次验证（AME-1997）。
    ExternalSync,
    /// 跨机 Agent 配额总览与防封号护栏（AME-1998）。
    AgentQuota,
}

impl ModuleId {
    /// 所有已知可选子模块，按界面展示顺序排列。
    pub const ALL: &'static [Self] = &[Self::ExternalSync, Self::AgentQuota];

    /// 返回稳定的 snake_case 标识字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExternalSync => "external_sync",
            Self::AgentQuota => "agent_quota",
        }
    }
}

impl fmt::Display for ModuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ModuleId {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let normalized = s.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "external_sync" => Ok(Self::ExternalSync),
            "agent_quota" => Ok(Self::AgentQuota),
            other => {
                let supported: Vec<&str> = Self::ALL.iter().map(|id| id.as_str()).collect();
                bail!(
                    "未知子模块：{other}（可选：{}）",
                    supported.join(", ")
                )
            }
        }
    }
}

/// 子模块支持运行的平台范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModulePlatforms {
    pub desktop: bool,
    pub mobile: bool,
}

/// 子模块启用后可能用到的系统与网络能力声明。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleCapabilities {
    pub background_tasks: bool,
    pub network_access: bool,
    pub local_file_read: bool,
}

/// 子模块声明式元数据（静态注册表条目）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleDescriptor {
    pub id: ModuleId,
    pub name: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_notice: Option<String>,
    pub default_enabled: bool,
    pub platforms: ModulePlatforms,
    pub capabilities: ModuleCapabilities,
}

/// 返回全部内建可选子模块的声明式元数据。
pub fn builtin_descriptors() -> Vec<ModuleDescriptor> {
    vec![
        ModuleDescriptor {
            id: ModuleId::ExternalSync,
            name: "外置加密同步与二次验证".into(),
            summary: "通过您自备的纯凭证存储（R2/S3、GitHub 私有仓库、WebDAV 或同步目录）与单锚点 P2P 通道加密同步设备名单、备注与自建中继；官方零托管，新设备入网需经自托管二次验证。".into(),
            risk_notice: Some(
                "启用后将允许本机在您主动配置外置存储或单锚点同步后读写本地模块目录并发起加密网络同步。所有数据在本地完成端到端加密，P2PCLI 官方不保存任何账号，且绝不同步本机私钥或第三方登录凭证。".into(),
            ),
            default_enabled: false,
            platforms: ModulePlatforms {
                desktop: true,
                mobile: true,
            },
            capabilities: ModuleCapabilities {
                background_tasks: true,
                network_access: true,
                local_file_read: true,
            },
        },
        ModuleDescriptor {
            id: ModuleId::AgentQuota,
            name: "跨机 Agent 配额总览".into(),
            summary: "在一个看板里查看本机与可连通受信设备上各家命令行 AI（Claude Code、Codex、Antigravity 等）的 5 小时限额与周限快照。".into(),
            risk_notice: Some(
                "启用后可在本机与已启用此模块的受信设备之间按需同步脱敏配额摘要。默认仅被动读取本机静态文件、不发外网请求；主动 CLI 探针需后续逐项授权并受 15 分钟冷却与 403/429 熔断保护，严禁读取或传输 OAuth 令牌。".into(),
            ),
            default_enabled: false,
            platforms: ModulePlatforms {
                desktop: true,
                mobile: true,
            },
            capabilities: ModuleCapabilities {
                background_tasks: false,
                network_access: true,
                local_file_read: true,
            },
        },
    ]
}

/// 子模块运行态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModuleRuntimeState {
    #[default]
    Stopped,
    Running,
    Failed,
}

/// 单个子模块在 `<data_dir>/modules.json` 中的持久化状态。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StoredModuleState {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub risk_acknowledged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub settings: serde_json::Map<String, serde_json::Value>,
}

fn default_schema_version() -> u32 {
    MODULES_SCHEMA_VERSION
}

/// `<data_dir>/modules.json` 顶层结构；键使用 `String` 以保留未知未来模块配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModulesFile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub modules: BTreeMap<String, StoredModuleState>,
}

impl Default for ModulesFile {
    fn default() -> Self {
        Self {
            schema_version: MODULES_SCHEMA_VERSION,
            modules: BTreeMap::new(),
        }
    }
}

/// 对外（CLI / Control / Tauri / Mobile FFI）统一返回的子模块视图。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleView {
    #[serde(flatten)]
    pub descriptor: ModuleDescriptor,
    pub enabled: bool,
    pub risk_acknowledged: bool,
    pub state: ModuleRuntimeState,
    pub active_tasks: usize,
    pub started_at: Option<u64>,
    pub updated_at: Option<u64>,
    pub last_error: Option<String>,
    pub data_exists: bool,
    pub data_bytes: u64,
    pub host_running: bool,
}

/// 零外部依赖的异步取消令牌（基于 `tokio::sync::watch`）。
#[derive(Debug, Clone)]
pub struct CancellationToken {
    tx: Arc<watch::Sender<bool>>,
}

impl CancellationToken {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(false);
        Self { tx: Arc::new(tx) }
    }

    /// 触发取消，幂等且立即唤醒所有等待者。
    pub fn cancel(&self) {
        self.tx.send_if_modified(|cancelled| {
            if *cancelled {
                false
            } else {
                *cancelled = true;
                true
            }
        });
    }

    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }

    /// 等待直到取消被触发；若已取消则立即返回。
    pub async fn cancelled(&self) {
        let mut rx = self.tx.subscribe();
        if *rx.borrow_and_update() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow_and_update() {
                return;
            }
        }
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

struct ActiveTaskGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for ActiveTaskGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 单个子模块受控背景任务组：停用时立刻中止全部句柄并精确统计活跃数量。
#[derive(Debug, Default)]
pub struct ModuleTaskGroup {
    handles: Mutex<Vec<AbortHandle>>,
    active: Arc<AtomicUsize>,
}

impl ModuleTaskGroup {
    pub fn new() -> Self {
        Self::default()
    }

    /// 在当前 Tokio 运行时（或给定的运行时句柄）派生子任务，并与活跃计数和中止句柄绑定。
    pub fn spawn_on<F>(&self, handle_opt: Option<&tokio::runtime::Handle>, fut: F) -> AbortHandle
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let active = self.active.clone();
        active.fetch_add(1, Ordering::AcqRel);
        let wrapped = async move {
            let _guard = ActiveTaskGuard { active };
            fut.await;
        };
        let abort_handle = match tokio::runtime::Handle::try_current() {
            Ok(rt) => rt.spawn(wrapped).abort_handle(),
            Err(_) => match handle_opt {
                Some(rt) => rt.spawn(wrapped).abort_handle(),
                None => panic!("ModuleTaskGroup::spawn called outside a Tokio runtime"),
            },
        };
        let mut handles = self.handles.lock().unwrap();
        handles.retain(|h| !h.is_finished());
        handles.push(abort_handle.clone());
        abort_handle
    }

    /// 在当前 Tokio 运行时派生子任务，并与活跃计数和中止句柄绑定。
    pub fn spawn<F>(&self, fut: F) -> AbortHandle
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.spawn_on(None, fut)
    }

    pub fn active_count(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }

    pub fn abort_all(&self) {
        let handles = std::mem::take(&mut *self.handles.lock().unwrap());
        for handle in handles {
            handle.abort();
        }
    }
}

/// 传给 `ModuleHook::on_start` 的运行上下文。
#[derive(Clone)]
pub struct ModuleContext {
    pub id: ModuleId,
    data_dir: PathBuf,
    pub token: CancellationToken,
    tasks: Arc<ModuleTaskGroup>,
    runtime: Option<tokio::runtime::Handle>,
}

impl ModuleContext {
    /// 模块专属缓存目录（仅返回路径，不提前创建目录）。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 按需创建并返回模块专属缓存目录。
    pub fn ensure_data_dir(&self) -> Result<&Path> {
        std::fs::create_dir_all(&self.data_dir)
            .with_context(|| format!("创建子模块目录失败：{}", self.data_dir.display()))?;
        Ok(&self.data_dir)
    }

    /// 派生受模块宿主托管的异步子任务（停用或宿主机关闭时自动取消并中止）。
    pub fn spawn<F>(&self, fut: F) -> AbortHandle
    where
        F: Future<Output = ()> + Send + 'static,
    {
        self.tasks.spawn_on(self.runtime.as_ref(), fut)
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }
}

/// 可选子模块生命周期钩子（由二期模块实现并注册到 `ModuleHost`）。
pub trait ModuleHook: Send + Sync {
    /// 模块启用且宿主激活时触发；未启用绝不调用。
    fn on_start(&self, _ctx: ModuleContext) -> Result<()> {
        Ok(())
    }

    /// 模块停用、清理或宿主关闭时触发。
    fn on_stop(&self) {}

    /// 仅在模块启用且处于 `Running` 时处理来自已配对设备的 P2P 探针。
    fn on_probe(&self, _peer_id: &str, _payload: Option<serde_json::Value>) -> Option<serde_json::Value> {
        None
    }

    /// 清理本机模块数据时触发（先于删除模块缓存目录执行）。
    fn on_purge(&self) {}
}

struct ActiveRuntime {
    token: CancellationToken,
    tasks: Arc<ModuleTaskGroup>,
    started_at: u64,
}

#[derive(Default)]
struct ModuleRuntime {
    state: ModuleRuntimeState,
    last_error: Option<String>,
    active: Option<ActiveRuntime>,
}

struct InnerState {
    file: ModulesFile,
    file_loaded_from_disk: bool,
    runtimes: BTreeMap<ModuleId, ModuleRuntime>,
}

/// 可选子模块宿主：维护静态注册表、`modules.json` 持久化与热启停生命周期。
pub struct ModuleHost {
    root_dir: PathBuf,
    descriptors: Vec<ModuleDescriptor>,
    hooks: RwLock<HashMap<ModuleId, Arc<dyn ModuleHook>>>,
    host_active: AtomicBool,
    revision: AtomicU64,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    op_lock: Mutex<()>,
    inner: Mutex<InnerState>,
}

impl ModuleHost {
    /// 打开宿主实例：仅在 `<data_dir>/modules.json` 已存在时读取，绝不在初始化时写盘或建目录。
    pub fn open(data_dir: &Path) -> Self {
        let path = modules_file_path(data_dir);
        let (file, file_loaded_from_disk) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<ModulesFile>(&bytes) {
                Ok(parsed) => (parsed, true),
                Err(err) => {
                    warn!("解析 {} 失败，回退默认关闭状态：{err}", path.display());
                    (ModulesFile::default(), true)
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (ModulesFile::default(), false),
            Err(err) => {
                warn!("读取 {} 失败，回退默认关闭状态：{err}", path.display());
                (ModulesFile::default(), false)
            }
        };
        let descriptors = builtin_descriptors();
        let mut runtimes = BTreeMap::new();
        for d in &descriptors {
            runtimes.insert(d.id, ModuleRuntime::default());
        }
        Self {
            root_dir: data_dir.to_path_buf(),
            descriptors,
            hooks: RwLock::new(HashMap::new()),
            host_active: AtomicBool::new(false),
            revision: AtomicU64::new(1),
            runtime: Mutex::new(tokio::runtime::Handle::try_current().ok()),
            op_lock: Mutex::new(()),
            inner: Mutex::new(InnerState {
                file,
                file_loaded_from_disk,
                runtimes,
            }),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn module_data_dir(&self, id: ModuleId) -> PathBuf {
        self.root_dir.join(MODULES_DATA_DIR_NAME).join(id.as_str())
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn is_host_active(&self) -> bool {
        self.host_active.load(Ordering::Acquire)
    }

    /// 为指定模块注册生命周期钩子；若模块当前处于启用且宿主已激活但尚未启动，则立即补启动。
    pub fn register_hook(&self, id: ModuleId, hook: Arc<dyn ModuleHook>) {
        let _op = self.op_lock.lock().unwrap();
        self.hooks.write().unwrap().insert(id, hook);
        if self.host_active.load(Ordering::Acquire) {
            let should_start = {
                let inner = self.inner.lock().unwrap();
                let enabled = inner
                    .file
                    .modules
                    .get(id.as_str())
                    .is_some_and(|s| s.enabled);
                let not_running = inner
                    .runtimes
                    .get(&id)
                    .is_none_or(|r| r.state != ModuleRuntimeState::Running);
                enabled && not_running
            };
            if should_start {
                self.start_module_locked(id);
                self.bump_revision();
            }
        }
    }

    /// 激活宿主并仅启动已明确启用的模块；默认全关闭时零 `tokio::spawn`、零文件与网络动作。
    pub fn start_enabled(&self) {
        let _op = self.op_lock.lock().unwrap();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            *self.runtime.lock().unwrap() = Some(rt);
        }
        self.host_active.store(true, Ordering::Release);
        let to_start: Vec<ModuleId> = {
            let inner = self.inner.lock().unwrap();
            self.descriptors
                .iter()
                .filter_map(|d| {
                    let enabled = inner
                        .file
                        .modules
                        .get(d.id.as_str())
                        .is_some_and(|s| s.enabled);
                    let not_running = inner
                        .runtimes
                        .get(&d.id)
                        .is_none_or(|r| r.state != ModuleRuntimeState::Running);
                    (enabled && not_running).then_some(d.id)
                })
                .collect()
        };
        if to_start.is_empty() {
            return;
        }
        for id in to_start {
            self.start_module_locked(id);
        }
        self.bump_revision();
    }

    pub fn is_enabled(&self, id: ModuleId) -> bool {
        self.inner
            .lock()
            .unwrap()
            .file
            .modules
            .get(id.as_str())
            .is_some_and(|s| s.enabled)
    }

    pub fn is_running(&self, id: ModuleId) -> bool {
        self.inner
            .lock()
            .unwrap()
            .runtimes
            .get(&id)
            .is_some_and(|r| r.state == ModuleRuntimeState::Running)
    }

    pub fn list_modules(&self) -> Vec<ModuleView> {
        let inner = self.inner.lock().unwrap();
        let host_running = self.host_active.load(Ordering::Acquire);
        self.descriptors
            .iter()
            .map(|d| self.build_view(d, &inner, host_running))
            .collect()
    }

    pub fn get_module(&self, id: ModuleId) -> ModuleView {
        let inner = self.inner.lock().unwrap();
        let host_running = self.host_active.load(Ordering::Acquire);
        let desc = self.descriptor(id);
        self.build_view(desc, &inner, host_running)
    }

    /// 核心状态 API：启用或停用子模块。
    pub fn set_module_enabled(&self, id: ModuleId, enabled: bool) -> Result<ModuleView> {
        self.set_module_enabled_with_ack(id, enabled, None)
    }

    /// 启用或停用子模块，并可同时写入风险确认状态。
    pub fn set_module_enabled_with_ack(
        &self,
        id: ModuleId,
        enabled: bool,
        risk_acknowledged: Option<bool>,
    ) -> Result<ModuleView> {
        let _op = self.op_lock.lock().unwrap();
        {
            let mut inner = self.inner.lock().unwrap();
            let now = now_secs();
            let mut next_file = inner.file.clone();
            next_file.schema_version = MODULES_SCHEMA_VERSION;
            let entry = next_file
                .modules
                .entry(id.as_str().to_string())
                .or_default();
            entry.enabled = enabled;
            if let Some(ack) = risk_acknowledged {
                entry.risk_acknowledged = ack;
            }
            entry.updated_at = Some(now);
            persist_modules_file(&self.root_dir, &next_file)?;
            inner.file = next_file;
            inner.file_loaded_from_disk = true;
        }

        if enabled {
            if self.host_active.load(Ordering::Acquire) {
                let already_running = self
                    .inner
                    .lock()
                    .unwrap()
                    .runtimes
                    .get(&id)
                    .is_some_and(|r| r.state == ModuleRuntimeState::Running);
                if !already_running {
                    self.start_module_locked(id);
                }
            }
        } else {
            self.stop_module_locked(id);
        }
        self.bump_revision();
        Ok(self.get_module(id))
    }

    /// 停用模块、取消全部运行中任务并清除该模块本机数据与已确认状态。
    pub fn purge_module_data(&self, id: ModuleId) -> Result<ModuleView> {
        let _op = self.op_lock.lock().unwrap();
        self.stop_module_locked(id);
        let hook = self.hooks.read().unwrap().get(&id).cloned();
        if let Some(h) = hook {
            h.on_purge();
        }
        let dir = self.module_data_dir(id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)
                .with_context(|| format!("清理子模块目录失败：{}", dir.display()))?;
        }
        let parent_dir = self.root_dir.join(MODULES_DATA_DIR_NAME);
        if parent_dir.exists() {
            let _ = std::fs::remove_dir(&parent_dir);
        }

        {
            let mut inner = self.inner.lock().unwrap();
            let now = now_secs();
            let mut next_file = inner.file.clone();
            next_file.schema_version = MODULES_SCHEMA_VERSION;
            if let Some(entry) = next_file.modules.get_mut(id.as_str()) {
                entry.enabled = false;
                entry.risk_acknowledged = false;
                entry.updated_at = Some(now);
                entry.settings.clear();
            } else if inner.file_loaded_from_disk || modules_file_path(&self.root_dir).exists() {
                next_file.modules.insert(
                    id.as_str().to_string(),
                    StoredModuleState {
                        enabled: false,
                        risk_acknowledged: false,
                        updated_at: Some(now),
                        settings: serde_json::Map::new(),
                    },
                );
            }
            if inner.file_loaded_from_disk
                || !next_file.modules.is_empty()
                || modules_file_path(&self.root_dir).exists()
            {
                persist_modules_file(&self.root_dir, &next_file)?;
                inner.file_loaded_from_disk = true;
            }
            inner.file = next_file;
            if let Some(rt) = inner.runtimes.get_mut(&id) {
                rt.state = ModuleRuntimeState::Stopped;
                rt.last_error = None;
                rt.active = None;
            }
        }
        self.bump_revision();
        Ok(self.get_module(id))
    }

    /// 读取模块专属设置快照（供后续子模块读取使用，不触盘创建任何文件）。
    pub fn module_settings(&self, id: ModuleId) -> serde_json::Map<String, serde_json::Value> {
        self.inner
            .lock()
            .unwrap()
            .file
            .modules
            .get(id.as_str())
            .map(|s| s.settings.clone())
            .unwrap_or_default()
    }

    /// 写入模块专属设置（原子更新 `modules.json`，保留其他模块及未知键）。
    pub fn update_module_settings(
        &self,
        id: ModuleId,
        settings: serde_json::Map<String, serde_json::Value>,
    ) -> Result<()> {
        let _op = self.op_lock.lock().unwrap();
        let mut inner = self.inner.lock().unwrap();
        let mut next_file = inner.file.clone();
        next_file.schema_version = MODULES_SCHEMA_VERSION;
        let entry = next_file
            .modules
            .entry(id.as_str().to_string())
            .or_default();
        entry.settings = settings;
        entry.updated_at = Some(now_secs());
        persist_modules_file(&self.root_dir, &next_file)?;
        inner.file = next_file;
        inner.file_loaded_from_disk = true;
        self.bump_revision();
        Ok(())
    }

    /// 仅在宿主已激活、模块已启用且处于 `Running` 状态时才分派 P2P 探针；
    /// 未启用时立即返回 `None`，绝不触发任何 hook。
    pub fn handle_probe(
        &self,
        id: ModuleId,
        peer_id: &str,
        payload: Option<serde_json::Value>,
    ) -> Option<Option<serde_json::Value>> {
        if !self.host_active.load(Ordering::Acquire) {
            return None;
        }
        {
            let inner = self.inner.lock().unwrap();
            let enabled = inner
                .file
                .modules
                .get(id.as_str())
                .is_some_and(|s| s.enabled);
            let running = inner
                .runtimes
                .get(&id)
                .is_some_and(|r| r.state == ModuleRuntimeState::Running);
            if !enabled || !running {
                return None;
            }
        }
        let hook = self.hooks.read().unwrap().get(&id).cloned();
        Some(hook.and_then(|h| h.on_probe(peer_id, payload)))
    }

    /// 节点退出时停止全部运行中子模块，取消所有 `CancellationToken` 并中止后台任务。
    pub async fn shutdown(&self) {
        let stopped_any = {
            let _op = self.op_lock.lock().unwrap();
            self.host_active.store(false, Ordering::Release);
            let mut stopped = false;
            for d in &self.descriptors {
                if self.stop_module_locked(d.id) {
                    stopped = true;
                }
            }
            if stopped {
                self.bump_revision();
            }
            stopped
        };
        if stopped_any {
            tokio::task::yield_now().await;
        }
    }

    fn bump_revision(&self) {
        self.revision.fetch_add(1, Ordering::AcqRel);
    }

    fn descriptor(&self, id: ModuleId) -> &ModuleDescriptor {
        self.descriptors
            .iter()
            .find(|d| d.id == id)
            .expect("builtin module descriptor must exist")
    }

    fn build_view(
        &self,
        descriptor: &ModuleDescriptor,
        inner: &InnerState,
        host_running: bool,
    ) -> ModuleView {
        let stored = inner.file.modules.get(descriptor.id.as_str());
        let runtime = inner.runtimes.get(&descriptor.id);
        let enabled = stored.is_some_and(|s| s.enabled);
        let risk_acknowledged = stored.is_some_and(|s| s.risk_acknowledged);
        let updated_at = stored.and_then(|s| s.updated_at);
        let (state, active_tasks, started_at, last_error) = match runtime {
            Some(rt) => (
                rt.state,
                rt.active
                    .as_ref()
                    .map(|a| a.tasks.active_count())
                    .unwrap_or(0),
                rt.active.as_ref().map(|a| a.started_at),
                rt.last_error.clone(),
            ),
            None => (ModuleRuntimeState::Stopped, 0, None, None),
        };
        let (data_exists, data_bytes) = dir_usage(&self.module_data_dir(descriptor.id));
        ModuleView {
            descriptor: descriptor.clone(),
            enabled,
            risk_acknowledged,
            state,
            active_tasks,
            started_at,
            updated_at,
            last_error,
            data_exists,
            data_bytes,
            host_running,
        }
    }

    fn start_module_locked(&self, id: ModuleId) {
        let token = CancellationToken::new();
        let tasks = Arc::new(ModuleTaskGroup::new());
        let runtime = self.runtime.lock().unwrap().clone();
        let ctx = ModuleContext {
            id,
            data_dir: self.module_data_dir(id),
            token: token.clone(),
            tasks: tasks.clone(),
            runtime,
        };
        let hook = self.hooks.read().unwrap().get(&id).cloned();
        let start_result = match hook {
            Some(h) => h.on_start(ctx),
            None => Ok(()),
        };
        let mut inner = self.inner.lock().unwrap();
        let rt = inner.runtimes.entry(id).or_default();
        match start_result {
            Ok(()) => {
                rt.state = ModuleRuntimeState::Running;
                rt.last_error = None;
                rt.active = Some(ActiveRuntime {
                    token,
                    tasks,
                    started_at: now_secs(),
                });
                debug!(module = %id, "可选子模块已启动");
            }
            Err(err) => {
                token.cancel();
                tasks.abort_all();
                let message = format!("{err:#}");
                warn!(module = %id, "可选子模块启动失败：{message}");
                rt.state = ModuleRuntimeState::Failed;
                rt.last_error = Some(message);
                rt.active = None;
            }
        }
    }

    fn stop_module_locked(&self, id: ModuleId) -> bool {
        let active = {
            let mut inner = self.inner.lock().unwrap();
            let rt = inner.runtimes.entry(id).or_default();
            let had_runtime = rt.active.is_some() || rt.state != ModuleRuntimeState::Stopped;
            rt.state = ModuleRuntimeState::Stopped;
            rt.last_error = None;
            let taken = rt.active.take();
            (had_runtime, taken)
        };
        let (had_runtime, active) = active;
        if let Some(a) = active {
            a.token.cancel();
            a.tasks.abort_all();
        }
        if had_runtime {
            if let Some(hook) = self.hooks.read().unwrap().get(&id).cloned() {
                hook.on_stop();
            }
            debug!(module = %id, "可选子模块已停止");
        }
        had_runtime
    }
}

pub fn modules_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(MODULES_FILE_NAME)
}

fn persist_modules_file(data_dir: &Path, file: &ModulesFile) -> Result<()> {
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("创建数据目录失败：{}", data_dir.display()))?;
    let bytes = serde_json::to_vec_pretty(file)?;
    write_private(&modules_file_path(data_dir), &bytes)
}

fn dir_usage(path: &Path) -> (bool, u64) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (false, 0);
    };
    if !meta.is_dir() {
        return (true, meta.len());
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file()
                && let Ok(m) = entry.metadata()
            {
                total = total.saturating_add(m.len());
            }
        }
    }
    (true, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-modules-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    struct SpyHook {
        starts: AtomicU32,
        stops: AtomicU32,
        probes: AtomicU32,
        purges: AtomicU32,
        fail_start: AtomicBool,
        write_marker: bool,
        last_token: Mutex<Option<CancellationToken>>,
    }

    impl SpyHook {
        fn new(write_marker: bool) -> Self {
            Self {
                starts: AtomicU32::new(0),
                stops: AtomicU32::new(0),
                probes: AtomicU32::new(0),
                purges: AtomicU32::new(0),
                fail_start: AtomicBool::new(false),
                write_marker,
                last_token: Mutex::new(None),
            }
        }
    }

    impl ModuleHook for SpyHook {
        fn on_start(&self, ctx: ModuleContext) -> Result<()> {
            self.starts.fetch_add(1, Ordering::AcqRel);
            *self.last_token.lock().unwrap() = Some(ctx.token.clone());
            if self.write_marker {
                let dir = ctx.ensure_data_dir()?;
                std::fs::write(dir.join("cache.bin"), b"cached-data")?;
            }
            let token = ctx.token.clone();
            ctx.spawn(async move {
                token.cancelled().await;
            });
            if self.fail_start.load(Ordering::Acquire) {
                bail!("boom during module startup");
            }
            Ok(())
        }

        fn on_stop(&self) {
            self.stops.fetch_add(1, Ordering::AcqRel);
        }

        fn on_probe(
            &self,
            peer_id: &str,
            payload: Option<serde_json::Value>,
        ) -> Option<serde_json::Value> {
            self.probes.fetch_add(1, Ordering::AcqRel);
            Some(serde_json::json!({
                "peer": peer_id,
                "echo": payload,
            }))
        }

        fn on_purge(&self) {
            self.purges.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[tokio::test]
    async fn disabled_by_default_performs_zero_io_tasks_or_probes() {
        let dir = temp_dir("zero-cost");
        let host = ModuleHost::open(&dir);
        let sync_spy = Arc::new(SpyHook::new(true));
        let quota_spy = Arc::new(SpyHook::new(true));
        host.register_hook(ModuleId::ExternalSync, sync_spy.clone());
        host.register_hook(ModuleId::AgentQuota, quota_spy.clone());
        host.start_enabled();

        let list = host.list_modules();
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|m| !m.enabled));
        assert!(list.iter().all(|m| !m.descriptor.default_enabled));
        assert!(list.iter().all(|m| m.state == ModuleRuntimeState::Stopped));
        assert!(list.iter().all(|m| m.active_tasks == 0));
        assert!(list.iter().all(|m| !m.data_exists));

        // 严格零磁盘写入、零钩子调用、零探针触发
        assert!(!dir.exists(), "data dir should not even be created when all modules disabled");
        assert_eq!(sync_spy.starts.load(Ordering::Acquire), 0);
        assert_eq!(quota_spy.starts.load(Ordering::Acquire), 0);
        assert!(host.handle_probe(ModuleId::ExternalSync, "peer-a", None).is_none());
        assert!(host.handle_probe(ModuleId::AgentQuota, "peer-a", None).is_none());
        assert_eq!(sync_spy.probes.load(Ordering::Acquire), 0);
        assert_eq!(quota_spy.probes.load(Ordering::Acquire), 0);

        host.shutdown().await;
    }

    #[tokio::test]
    async fn hot_toggle_cancellation_probe_and_purge_lifecycle() {
        let dir = temp_dir("lifecycle");
        let host = ModuleHost::open(&dir);
        let spy = Arc::new(SpyHook::new(true));
        host.register_hook(ModuleId::ExternalSync, spy.clone());
        host.start_enabled();

        let view = host
            .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
            .unwrap();
        assert!(view.enabled);
        assert!(view.risk_acknowledged);
        assert_eq!(view.state, ModuleRuntimeState::Running);
        assert_eq!(view.active_tasks, 1);
        assert!(view.data_exists);
        assert_eq!(view.data_bytes, 11);
        assert_eq!(spy.starts.load(Ordering::Acquire), 1);

        let probe = host.handle_probe(
            ModuleId::ExternalSync,
            "peer-1",
            Some(serde_json::json!({ "ping": 1 })),
        );
        assert_eq!(
            probe,
            Some(Some(serde_json::json!({ "peer": "peer-1", "echo": { "ping": 1 } })))
        );
        assert_eq!(spy.probes.load(Ordering::Acquire), 1);

        let disabled = host.set_module_enabled(ModuleId::ExternalSync, false).unwrap();
        assert!(!disabled.enabled);
        assert_eq!(disabled.state, ModuleRuntimeState::Stopped);
        assert_eq!(spy.stops.load(Ordering::Acquire), 1);
        assert!(
            spy.last_token
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .is_cancelled()
        );
        // 等待后台任务退出
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(host.get_module(ModuleId::ExternalSync).active_tasks, 0);
        // 停用后探针绝不响应或触发 hook
        assert!(host.handle_probe(ModuleId::ExternalSync, "peer-1", None).is_none());
        assert_eq!(spy.probes.load(Ordering::Acquire), 1);

        // 清理本机数据
        let purged = host.purge_module_data(ModuleId::ExternalSync).unwrap();
        assert!(!purged.enabled);
        assert!(!purged.risk_acknowledged);
        assert!(!purged.data_exists);
        assert_eq!(purged.data_bytes, 0);
        assert_eq!(spy.purges.load(Ordering::Acquire), 1);
        assert!(!host.module_data_dir(ModuleId::ExternalSync).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn start_failure_cleans_up_tasks_and_records_error() {
        let dir = temp_dir("fail-start");
        let host = ModuleHost::open(&dir);
        let spy = Arc::new(SpyHook::new(false));
        spy.fail_start.store(true, Ordering::Release);
        host.register_hook(ModuleId::AgentQuota, spy.clone());
        host.start_enabled();

        let view = host
            .set_module_enabled_with_ack(ModuleId::AgentQuota, true, Some(true))
            .unwrap();
        assert!(view.enabled);
        assert_eq!(view.state, ModuleRuntimeState::Failed);
        assert!(
            view.last_error
                .as_deref()
                .is_some_and(|e| e.contains("boom during module startup"))
        );
        assert!(
            spy.last_token
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .is_cancelled()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(host.get_module(ModuleId::AgentQuota).active_tasks, 0);
        assert!(host.handle_probe(ModuleId::AgentQuota, "peer-x", None).is_none());

        host.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_unknown_future_module_keys_in_modules_json() {
        let dir = temp_dir("preserve-unknown");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            modules_file_path(&dir),
            r#"{
  "schema_version": 1,
  "modules": {
    "future_plugin": {
      "enabled": true,
      "risk_acknowledged": true,
      "settings": { "custom_flag": 42 }
    }
  }
}"#,
        )
        .unwrap();

        let host = ModuleHost::open(&dir);
        host.set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
            .unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(modules_file_path(&dir)).unwrap()).unwrap();
        assert_eq!(raw["modules"]["future_plugin"]["enabled"], true);
        assert_eq!(
            raw["modules"]["future_plugin"]["settings"]["custom_flag"],
            42
        );
        assert_eq!(raw["modules"]["external_sync"]["enabled"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
