//! 插件宿主框架（从 canary 分支的可选子模块框架 AME-1996 挑过来）：运行时注册表、独立配置持久化
//! （`<data_dir>/modules.json`）、按需热启停（`CancellationToken` + 受控子任务组）与未启用零执行隔离。
//!
//! 注册表开机是空的：插件装上后由加载器调 [`ModuleHost::register_module`] 登记，卸载时
//! [`ModuleHost::unregister_module`] 撤掉。`modules.json` 按字符串键存每个插件的开关和设置，
//! 撤掉登记不会删掉这些记录，重新装上还认得。

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tracing::{debug, warn};

use crate::store::{now_secs, write_private};

/// 注册表持久化文件版本。
pub const MODULES_SCHEMA_VERSION: u32 = 1;
/// 持久化文件名（位于数据目录根目录）。
pub const MODULES_FILE_NAME: &str = "modules.json";
/// 插件私有数据根目录名（位于数据目录下 `<data_dir>/modules/<id>/`）。
pub const MODULES_DATA_DIR_NAME: &str = "modules";
/// 插件标识最长多少个字符。
pub const MODULE_ID_MAX_LEN: usize = 64;

/// Windows 上不能当文件名的设备名，插件标识点号前的部分不能是这些。
const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1",
    "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// 插件标识，例如 `com.example.disk-watch`：小写字母开头、字母或数字结尾，只含小写字母、数字、`.`、`_`、`-`，
/// 不超过 [`MODULE_ID_MAX_LEN`] 个字符。它同时是 `<data_dir>/modules/<id>/` 的目录名，所以不允许 `..`、斜杠
/// 这类会跑出目录的写法，也不允许 Windows 的设备名。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ModuleId(String);

impl ModuleId {
    pub fn new(id: impl Into<String>) -> Result<Self> {
        let id = id.into();
        let charset_ok = id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
        let stem = id.split('.').next().unwrap_or_default();
        let valid = !id.is_empty()
            && id.len() <= MODULE_ID_MAX_LEN
            && charset_ok
            && id.starts_with(|c: char| c.is_ascii_lowercase())
            && id.ends_with(|c: char| c.is_ascii_alphanumeric())
            && !id.contains("..")
            && !WINDOWS_RESERVED.contains(&stem);
        if !valid {
            bail!(
                "插件标识不合规：{id}（小写字母开头、字母或数字结尾，只能有小写字母、数字、点、下划线和连字符，最长 {MODULE_ID_MAX_LEN} 个字符）"
            );
        }
        Ok(Self(id))
    }

    /// 标识字符串。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ModuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ModuleId {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        Self::new(s.trim())
    }
}

impl TryFrom<String> for ModuleId {
    type Error = anyhow::Error;

    fn try_from(s: String) -> Result<Self> {
        Self::new(s)
    }
}

impl From<ModuleId> for String {
    fn from(id: ModuleId) -> Self {
        id.0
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

/// 子模块声明式元数据（注册表条目）。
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
    /// 插件版本（清单里的 version）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// 插件清单里声明的权限
    #[serde(default)]
    pub permissions: Vec<String>,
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

/// `<data_dir>/modules.json` 顶层结构；键使用 `String`，没登记的插件的记录也原样保留。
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

/// 对外（CLI / Control / Tauri）统一返回的子模块视图。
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
    /// 模块专属数据目录（仅返回路径，不提前创建目录）。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 按需创建并返回模块专属数据目录。
    pub fn ensure_data_dir(&self) -> Result<&Path> {
        std::fs::create_dir_all(&self.data_dir)
            .with_context(|| format!("创建插件数据目录失败：{}", self.data_dir.display()))?;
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

/// 插件生命周期钩子（由插件加载器实现并注册到 `ModuleHost`）。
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

    /// 清理本机模块数据时触发（先于删除模块数据目录执行）。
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

/// 插件宿主：维护运行时注册表、`modules.json` 持久化与热启停生命周期。
///
/// 锁的先后：`op_lock` → `descriptors` → `inner`，`hooks` 只在不持有 `inner` 时短暂拿读锁。
pub struct ModuleHost {
    root_dir: PathBuf,
    descriptors: RwLock<Vec<ModuleDescriptor>>,
    hooks: RwLock<HashMap<ModuleId, Arc<dyn ModuleHook>>>,
    host_active: AtomicBool,
    revision: AtomicU64,
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    op_lock: Mutex<()>,
    inner: Mutex<InnerState>,
}

impl ModuleHost {
    /// 打开宿主实例：仅在 `<data_dir>/modules.json` 已存在时读取，绝不在初始化时写盘或建目录。注册表是空的。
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
        Self {
            root_dir: data_dir.to_path_buf(),
            descriptors: RwLock::new(Vec::new()),
            hooks: RwLock::new(HashMap::new()),
            host_active: AtomicBool::new(false),
            revision: AtomicU64::new(1),
            runtime: Mutex::new(tokio::runtime::Handle::try_current().ok()),
            op_lock: Mutex::new(()),
            inner: Mutex::new(InnerState {
                file,
                file_loaded_from_disk,
                runtimes: BTreeMap::new(),
            }),
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn module_data_dir(&self, id: &ModuleId) -> PathBuf {
        self.root_dir.join(MODULES_DATA_DIR_NAME).join(id.as_str())
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn is_host_active(&self) -> bool {
        self.host_active.load(Ordering::Acquire)
    }

    /// 登记一个插件（已登记的同名插件会被新的声明替换）；若它在 `modules.json` 里是启用的、宿主也已激活，立即启动。
    pub fn register_module(&self, descriptor: ModuleDescriptor) {
        let _op = self.op_lock.lock().unwrap();
        let id = descriptor.id.clone();
        {
            let mut descriptors = self.descriptors.write().unwrap();
            match descriptors.iter_mut().find(|d| d.id == id) {
                Some(slot) => *slot = descriptor,
                None => descriptors.push(descriptor),
            }
        }
        self.inner.lock().unwrap().runtimes.entry(id.clone()).or_default();
        if self.should_start(&id) {
            self.start_module_locked(&id);
        }
        self.bump_revision();
    }

    /// 撤掉一个插件的登记：先停下它，再删掉声明和钩子；`modules.json` 里的记录和数据目录都保留。没登记过返回 `false`。
    pub fn unregister_module(&self, id: &ModuleId) -> bool {
        let _op = self.op_lock.lock().unwrap();
        if !self.is_registered(id) {
            return false;
        }
        self.stop_module_locked(id);
        self.descriptors.write().unwrap().retain(|d| &d.id != id);
        self.hooks.write().unwrap().remove(id);
        self.inner.lock().unwrap().runtimes.remove(id);
        self.bump_revision();
        true
    }

    /// 为指定模块注册生命周期钩子；若模块当前处于启用且宿主已激活但尚未启动，则立即补启动。
    pub fn register_hook(&self, id: &ModuleId, hook: Arc<dyn ModuleHook>) {
        let _op = self.op_lock.lock().unwrap();
        self.hooks.write().unwrap().insert(id.clone(), hook);
        if self.is_registered(id) && self.should_start(id) {
            self.start_module_locked(id);
            self.bump_revision();
        }
    }

    /// 激活宿主并仅启动已明确启用的模块；默认全关闭时零 `tokio::spawn`、零文件与网络动作。
    pub fn start_enabled(&self) {
        let _op = self.op_lock.lock().unwrap();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            *self.runtime.lock().unwrap() = Some(rt);
        }
        self.host_active.store(true, Ordering::Release);
        let to_start: Vec<ModuleId> = self
            .registered_ids()
            .into_iter()
            .filter(|id| self.should_start(id))
            .collect();
        if to_start.is_empty() {
            return;
        }
        for id in &to_start {
            self.start_module_locked(id);
        }
        self.bump_revision();
    }

    pub fn is_registered(&self, id: &ModuleId) -> bool {
        self.descriptors.read().unwrap().iter().any(|d| &d.id == id)
    }

    pub fn is_enabled(&self, id: &ModuleId) -> bool {
        self.inner
            .lock()
            .unwrap()
            .file
            .modules
            .get(id.as_str())
            .is_some_and(|s| s.enabled)
    }

    pub fn is_running(&self, id: &ModuleId) -> bool {
        self.inner
            .lock()
            .unwrap()
            .runtimes
            .get(id)
            .is_some_and(|r| r.state == ModuleRuntimeState::Running)
    }

    pub fn list_modules(&self) -> Vec<ModuleView> {
        let descriptors = self.descriptors.read().unwrap();
        let inner = self.inner.lock().unwrap();
        let host_running = self.host_active.load(Ordering::Acquire);
        descriptors
            .iter()
            .map(|d| self.build_view(d, &inner, host_running))
            .collect()
    }

    /// 查一个已登记插件的视图；没登记过就报错。
    pub fn get_module(&self, id: &ModuleId) -> Result<ModuleView> {
        let descriptors = self.descriptors.read().unwrap();
        let desc = descriptors
            .iter()
            .find(|d| &d.id == id)
            .ok_or_else(|| not_registered(id))?;
        let inner = self.inner.lock().unwrap();
        let host_running = self.host_active.load(Ordering::Acquire);
        Ok(self.build_view(desc, &inner, host_running))
    }

    /// 核心状态 API：启用或停用子模块。
    pub fn set_module_enabled(&self, id: &ModuleId, enabled: bool) -> Result<ModuleView> {
        self.set_module_enabled_with_ack(id, enabled, None)
    }

    /// 启用或停用子模块，并可同时写入风险确认状态。
    pub fn set_module_enabled_with_ack(
        &self,
        id: &ModuleId,
        enabled: bool,
        risk_acknowledged: Option<bool>,
    ) -> Result<ModuleView> {
        let _op = self.op_lock.lock().unwrap();
        if !self.is_registered(id) {
            return Err(not_registered(id));
        }
        {
            let mut inner = self.inner.lock().unwrap();
            let now = now_secs();
            let mut next_file = inner.file.clone();
            next_file.schema_version = MODULES_SCHEMA_VERSION;
            let entry = next_file.modules.entry(id.as_str().to_string()).or_default();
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
            if self.should_start(id) {
                self.start_module_locked(id);
            }
        } else {
            self.stop_module_locked(id);
        }
        self.bump_revision();
        drop(_op);
        self.get_module(id)
    }

    /// 停用模块、取消全部运行中任务并清除该模块本机数据与已确认状态。
    pub fn purge_module_data(&self, id: &ModuleId) -> Result<ModuleView> {
        let _op = self.op_lock.lock().unwrap();
        if !self.is_registered(id) {
            return Err(not_registered(id));
        }
        self.stop_module_locked(id);
        let hook = self.hooks.read().unwrap().get(id).cloned();
        if let Some(h) = hook {
            h.on_purge();
        }
        let dir = self.module_data_dir(id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("清理插件数据目录失败：{}", dir.display()))?;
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
            if let Some(rt) = inner.runtimes.get_mut(id) {
                rt.state = ModuleRuntimeState::Stopped;
                rt.last_error = None;
                rt.active = None;
            }
        }
        self.bump_revision();
        drop(_op);
        self.get_module(id)
    }

    /// 读取模块专属设置快照（不触盘创建任何文件）。
    pub fn module_settings(&self, id: &ModuleId) -> serde_json::Map<String, serde_json::Value> {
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
        id: &ModuleId,
        settings: serde_json::Map<String, serde_json::Value>,
    ) -> Result<()> {
        let _op = self.op_lock.lock().unwrap();
        let mut inner = self.inner.lock().unwrap();
        let mut next_file = inner.file.clone();
        next_file.schema_version = MODULES_SCHEMA_VERSION;
        let entry = next_file.modules.entry(id.as_str().to_string()).or_default();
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
        id: &ModuleId,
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
                .get(id)
                .is_some_and(|r| r.state == ModuleRuntimeState::Running);
            if !enabled || !running {
                return None;
            }
        }
        let hook = self.hooks.read().unwrap().get(id).cloned();
        Some(hook.and_then(|h| h.on_probe(peer_id, payload)))
    }

    /// 节点退出时停止全部运行中子模块，取消所有 `CancellationToken` 并中止后台任务。
    pub async fn shutdown(&self) {
        let stopped_any = {
            let _op = self.op_lock.lock().unwrap();
            self.host_active.store(false, Ordering::Release);
            let mut stopped = false;
            for id in self.registered_ids() {
                if self.stop_module_locked(&id) {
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

    fn registered_ids(&self) -> Vec<ModuleId> {
        self.descriptors.read().unwrap().iter().map(|d| d.id.clone()).collect()
    }

    /// 宿主已激活、`modules.json` 里启用了、当前又没在跑。
    fn should_start(&self, id: &ModuleId) -> bool {
        if !self.host_active.load(Ordering::Acquire) {
            return false;
        }
        let inner = self.inner.lock().unwrap();
        let enabled = inner
            .file
            .modules
            .get(id.as_str())
            .is_some_and(|s| s.enabled);
        let not_running = inner
            .runtimes
            .get(id)
            .is_none_or(|r| r.state != ModuleRuntimeState::Running);
        enabled && not_running
    }

    fn build_view(&self, descriptor: &ModuleDescriptor, inner: &InnerState, host_running: bool) -> ModuleView {
        let stored = inner.file.modules.get(descriptor.id.as_str());
        let runtime = inner.runtimes.get(&descriptor.id);
        let enabled = stored.is_some_and(|s| s.enabled);
        let risk_acknowledged = stored.is_some_and(|s| s.risk_acknowledged);
        let updated_at = stored.and_then(|s| s.updated_at);
        let (state, active_tasks, started_at, last_error) = match runtime {
            Some(rt) => (
                rt.state,
                rt.active.as_ref().map(|a| a.tasks.active_count()).unwrap_or(0),
                rt.active.as_ref().map(|a| a.started_at),
                rt.last_error.clone(),
            ),
            None => (ModuleRuntimeState::Stopped, 0, None, None),
        };
        let (data_exists, data_bytes) = dir_usage(&self.module_data_dir(&descriptor.id));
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

    fn start_module_locked(&self, id: &ModuleId) {
        let token = CancellationToken::new();
        let tasks = Arc::new(ModuleTaskGroup::new());
        let runtime = self.runtime.lock().unwrap().clone();
        let ctx = ModuleContext {
            id: id.clone(),
            data_dir: self.module_data_dir(id),
            token: token.clone(),
            tasks: tasks.clone(),
            runtime,
        };
        let hook = self.hooks.read().unwrap().get(id).cloned();
        let start_result = match hook {
            Some(h) => h.on_start(ctx),
            None => Ok(()),
        };
        let mut inner = self.inner.lock().unwrap();
        let rt = inner.runtimes.entry(id.clone()).or_default();
        match start_result {
            Ok(()) => {
                rt.state = ModuleRuntimeState::Running;
                rt.last_error = None;
                rt.active = Some(ActiveRuntime {
                    token,
                    tasks,
                    started_at: now_secs(),
                });
                debug!(module = %id, "插件已启动");
            }
            Err(err) => {
                token.cancel();
                tasks.abort_all();
                let message = format!("{err:#}");
                warn!(module = %id, "插件启动失败：{message}");
                rt.state = ModuleRuntimeState::Failed;
                rt.last_error = Some(message);
                rt.active = None;
            }
        }
    }

    fn stop_module_locked(&self, id: &ModuleId) -> bool {
        let (had_runtime, active) = {
            let mut inner = self.inner.lock().unwrap();
            let Some(rt) = inner.runtimes.get_mut(id) else {
                return false;
            };
            let had_runtime = rt.active.is_some() || rt.state != ModuleRuntimeState::Stopped;
            rt.state = ModuleRuntimeState::Stopped;
            rt.last_error = None;
            (had_runtime, rt.active.take())
        };
        if let Some(a) = active {
            a.token.cancel();
            a.tasks.abort_all();
        }
        if had_runtime {
            if let Some(hook) = self.hooks.read().unwrap().get(id).cloned() {
                hook.on_stop();
            }
            debug!(module = %id, "插件已停止");
        }
        had_runtime
    }
}

fn not_registered(id: &ModuleId) -> anyhow::Error {
    anyhow!("没有这个插件：{id}")
}

pub fn modules_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(MODULES_FILE_NAME)
}

fn persist_modules_file(data_dir: &Path, file: &ModulesFile) -> Result<()> {
    std::fs::create_dir_all(data_dir).with_context(|| format!("创建数据目录失败：{}", data_dir.display()))?;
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

    fn id(s: &str) -> ModuleId {
        ModuleId::new(s).unwrap()
    }

    fn descriptor(s: &str) -> ModuleDescriptor {
        ModuleDescriptor {
            id: id(s),
            name: format!("测试插件 {s}"),
            summary: "测试用".into(),
            risk_notice: None,
            default_enabled: false,
            platforms: ModulePlatforms { desktop: true, mobile: false },
            capabilities: ModuleCapabilities {
                background_tasks: true,
                network_access: false,
                local_file_read: false,
            },
            version: None,
            permissions: Vec::new(),
        }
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

        fn on_probe(&self, peer_id: &str, payload: Option<serde_json::Value>) -> Option<serde_json::Value> {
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

    #[test]
    fn module_id_accepts_plugin_ids_and_rejects_unsafe_ones() {
        for ok in ["a", "com.example.disk-watch", "my_plugin2", "x.y-z_9"] {
            assert!(ModuleId::new(ok).is_ok(), "{ok} should be accepted");
        }
        let too_long = "a".repeat(MODULE_ID_MAX_LEN + 1);
        for bad in [
            "",
            "Com.example",
            "1abc",
            "-abc",
            "abc.",
            "abc-",
            "a..b",
            "a/b",
            "a\\b",
            "../etc",
            "a b",
            "con",
            "nul.plugin",
            "插件",
            too_long.as_str(),
        ] {
            assert!(ModuleId::new(bad).is_err(), "{bad:?} should be rejected");
        }
        assert_eq!(" com.example ".parse::<ModuleId>().unwrap().as_str(), "com.example");
        let parsed: ModuleId = serde_json::from_str("\"com.example\"").unwrap();
        assert_eq!(serde_json::to_string(&parsed).unwrap(), "\"com.example\"");
        assert!(serde_json::from_str::<ModuleId>("\"../x\"").is_err());
    }

    #[tokio::test]
    async fn registry_starts_empty_and_unknown_ids_are_errors() {
        let dir = temp_dir("empty");
        let host = ModuleHost::open(&dir);
        host.start_enabled();
        assert!(host.list_modules().is_empty());
        let unknown = id("com.example.missing");
        assert!(host.get_module(&unknown).is_err());
        assert!(host.set_module_enabled(&unknown, true).is_err());
        assert!(host.purge_module_data(&unknown).is_err());
        assert!(!host.unregister_module(&unknown));
        assert!(!dir.exists(), "rejected calls must not touch the disk");
        host.shutdown().await;
    }

    #[tokio::test]
    async fn disabled_by_default_performs_zero_io_tasks_or_probes() {
        let dir = temp_dir("zero-cost");
        let host = ModuleHost::open(&dir);
        let a = id("com.example.a");
        let b = id("com.example.b");
        host.register_module(descriptor(a.as_str()));
        host.register_module(descriptor(b.as_str()));
        let spy_a = Arc::new(SpyHook::new(true));
        let spy_b = Arc::new(SpyHook::new(true));
        host.register_hook(&a, spy_a.clone());
        host.register_hook(&b, spy_b.clone());
        host.start_enabled();

        let list = host.list_modules();
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|m| !m.enabled));
        assert!(list.iter().all(|m| m.state == ModuleRuntimeState::Stopped));
        assert!(list.iter().all(|m| m.active_tasks == 0));
        assert!(list.iter().all(|m| !m.data_exists));

        // 严格零磁盘写入、零钩子调用、零探针触发
        assert!(!dir.exists(), "data dir should not even be created when all modules disabled");
        assert_eq!(spy_a.starts.load(Ordering::Acquire), 0);
        assert_eq!(spy_b.starts.load(Ordering::Acquire), 0);
        assert!(host.handle_probe(&a, "peer-a", None).is_none());
        assert!(host.handle_probe(&b, "peer-a", None).is_none());
        assert_eq!(spy_a.probes.load(Ordering::Acquire), 0);
        assert_eq!(spy_b.probes.load(Ordering::Acquire), 0);

        host.shutdown().await;
    }

    #[tokio::test]
    async fn hot_toggle_cancellation_probe_and_purge_lifecycle() {
        let dir = temp_dir("lifecycle");
        let host = ModuleHost::open(&dir);
        let m = id("com.example.sync");
        host.register_module(descriptor(m.as_str()));
        let spy = Arc::new(SpyHook::new(true));
        host.register_hook(&m, spy.clone());
        host.start_enabled();

        let view = host.set_module_enabled_with_ack(&m, true, Some(true)).unwrap();
        assert!(view.enabled);
        assert!(view.risk_acknowledged);
        assert_eq!(view.state, ModuleRuntimeState::Running);
        assert_eq!(view.active_tasks, 1);
        assert!(view.data_exists);
        assert_eq!(view.data_bytes, 11);
        assert_eq!(spy.starts.load(Ordering::Acquire), 1);

        let probe = host.handle_probe(&m, "peer-1", Some(serde_json::json!({ "ping": 1 })));
        assert_eq!(
            probe,
            Some(Some(serde_json::json!({ "peer": "peer-1", "echo": { "ping": 1 } })))
        );
        assert_eq!(spy.probes.load(Ordering::Acquire), 1);

        let disabled = host.set_module_enabled(&m, false).unwrap();
        assert!(!disabled.enabled);
        assert_eq!(disabled.state, ModuleRuntimeState::Stopped);
        assert_eq!(spy.stops.load(Ordering::Acquire), 1);
        assert!(spy.last_token.lock().unwrap().as_ref().unwrap().is_cancelled());
        // 等待后台任务退出
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(host.get_module(&m).unwrap().active_tasks, 0);
        // 停用后探针绝不响应或触发 hook
        assert!(host.handle_probe(&m, "peer-1", None).is_none());
        assert_eq!(spy.probes.load(Ordering::Acquire), 1);

        // 清理本机数据
        let purged = host.purge_module_data(&m).unwrap();
        assert!(!purged.enabled);
        assert!(!purged.risk_acknowledged);
        assert!(!purged.data_exists);
        assert_eq!(purged.data_bytes, 0);
        assert_eq!(spy.purges.load(Ordering::Acquire), 1);
        assert!(!host.module_data_dir(&m).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn start_failure_cleans_up_tasks_and_records_error() {
        let dir = temp_dir("fail-start");
        let host = ModuleHost::open(&dir);
        let m = id("com.example.quota");
        host.register_module(descriptor(m.as_str()));
        let spy = Arc::new(SpyHook::new(false));
        spy.fail_start.store(true, Ordering::Release);
        host.register_hook(&m, spy.clone());
        host.start_enabled();

        let view = host.set_module_enabled_with_ack(&m, true, Some(true)).unwrap();
        assert!(view.enabled);
        assert_eq!(view.state, ModuleRuntimeState::Failed);
        assert!(
            view.last_error
                .as_deref()
                .is_some_and(|e| e.contains("boom during module startup"))
        );
        assert!(spy.last_token.lock().unwrap().as_ref().unwrap().is_cancelled());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(host.get_module(&m).unwrap().active_tasks, 0);
        assert!(host.handle_probe(&m, "peer-x", None).is_none());

        host.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn register_starts_enabled_plugin_and_unregister_stops_it_but_keeps_its_record() {
        let dir = temp_dir("register");
        let m = id("com.example.late");
        {
            let host = ModuleHost::open(&dir);
            host.register_module(descriptor(m.as_str()));
            host.set_module_enabled(&m, true).unwrap();
        }

        // 重开：modules.json 里是启用的，宿主先激活、插件后登记，登记时就该启动
        let host = ModuleHost::open(&dir);
        host.start_enabled();
        let spy = Arc::new(SpyHook::new(false));
        host.register_hook(&m, spy.clone());
        assert_eq!(spy.starts.load(Ordering::Acquire), 0, "hook alone must not start an unregistered plugin");
        let before = host.revision();
        host.register_module(descriptor(m.as_str()));
        assert!(host.revision() > before);
        assert!(host.is_running(&m));
        assert_eq!(spy.starts.load(Ordering::Acquire), 1);

        // 再登记一次只换声明，不重复启动
        let mut renamed = descriptor(m.as_str());
        renamed.name = "改了名字".into();
        host.register_module(renamed);
        assert_eq!(host.get_module(&m).unwrap().descriptor.name, "改了名字");
        assert_eq!(spy.starts.load(Ordering::Acquire), 1);

        assert!(host.unregister_module(&m));
        assert_eq!(spy.stops.load(Ordering::Acquire), 1);
        assert!(host.list_modules().is_empty());
        assert!(host.is_enabled(&m), "the enabled flag in modules.json survives unregister");

        host.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_unknown_plugin_keys_in_modules_json() {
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
        let m = id("com.example.known");
        host.register_module(descriptor(m.as_str()));
        host.set_module_enabled_with_ack(&m, true, Some(true)).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(modules_file_path(&dir)).unwrap()).unwrap();
        assert_eq!(raw["modules"]["future_plugin"]["enabled"], true);
        assert_eq!(raw["modules"]["future_plugin"]["settings"]["custom_flag"], 42);
        assert_eq!(raw["modules"]["com.example.known"]["enabled"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
