//! 跨机 Agent 配额总览与三级防封号护栏核心模块（`AME-1998`）。
//!
//! - Tier-0（默认开启、零外网请求）：被动读取本机静态快照（Claude `statusLine`、Codex 会话日志、显式公开缓存）
//! - Tier-1（默认关闭、手动刷新为主）：受限子进程调用官方公开 CLI（如 `agy usage --json`），强制 >=15 分钟冷却与 403/429 瞬时熔断
//! - Tier-2（硬性红线）：绝不读取 Cookie/LocalStorage/Keychain/OAuth Token 直连厂商 HTTP API，跨机只传脱敏 DTO

pub mod extended;
pub mod guard;
pub mod passive;
pub mod probe;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use crate::identity::DeviceInfo;
use crate::modules::{ModuleContext, ModuleHook};
use crate::store::now_secs;

use guard::{
    CrossProcessLock, MIN_TIER1_COOLDOWN_SECS, PersistedQuotaState, Tier1GateDecision,
    build_tier1_snapshot, evaluate_tier1_gate, is_known_tier1_provider, load_state_readonly,
    normalize_provider_name, random_jitter_secs, record_403_trip, record_429_backoff,
    record_attempt_start, record_non_breaker_failure, record_probe_success,
    reset_provider_breaker, save_state,
};
use passive::{claude_statusline_guide, collect_local_passive_snapshots, install_claude_statusline_hook};
pub use passive::ClaudeStatusLineInstallReport;
use probe::{
    CliProbeRunner, OfficialCliRunner, ProbeParseOutcome, TIER1_PROBE_TIMEOUT,
    parse_agy_usage_output, parse_codex_rate_limits_output,
};

pub const QUOTA_PROBE_PROTOCOL_VERSION: u32 = 1;
const PASSIVE_MEMORY_TTL: Duration = Duration::from_secs(10);
const MAX_REMOTE_SNAPSHOTS: usize = 64;
const MAX_WINDOWS_PER_SNAPSHOT: usize = 16;
const MAX_METRICS_PER_SNAPSHOT: usize = 24;
const MAX_ACTIVE_MODELS_PER_SNAPSHOT: usize = 8;

pub fn round_percent(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let clamped = v.clamp(0.0, 100.0);
    (clamped * 10.0).round() / 10.0
}

pub fn display_name_for_kind(kind: &str) -> &str {
    match kind {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "antigravity" => "Antigravity CLI",
        "gemini" => "Gemini CLI",
        "codebuddy" => "CodeBuddy",
        "omp" => "Oh-My-Pi (OMP)",
        "kiro" => "Kiro",
        "opencode" => "OpenCode",
        "cc_switch" => "CC-Switch 路由账本",
        "cursor" => "Cursor",
        other => other,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaSourceTier {
    #[default]
    PassiveFile,
    OfficialCli,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaAvailability {
    Ok,
    #[default]
    NoSnapshot,
    Expired,
    UnsupportedPassive,
    NotAuthorized,
    CliNotFound,
    NeedsLogin,
    BreakerTripped,
    UnsupportedPlatform,
    Error,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BreakerState {
    #[default]
    Normal,
    Backoff429 {
        tripped_at: u64,
        retry_after: u64,
        consecutive_hits: u32,
        tier_secs: u64,
        reason_code: String,
    },
    Tripped403 {
        tripped_at: u64,
        reason_code: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindowEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub minutes: u64,
    pub used_percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaMetricKind {
    /// 有明确上限的预算/额度进度条（如日/月 USD 预算、月度积分/请求上限）
    Budget,
    /// 按量消耗统计（Token、Credits 积分、USD 成本、请求次数）
    Usage,
    /// 状态或路由摘要信息（如当前激活线路、账号套餐类型）
    Info,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaMetricEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub label: String,
    pub kind: QuotaMetricKind,
    pub unit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
}

/// 跨机传递与前端展示的严格脱敏配额快照 DTO（绝不包含 Token、Cookie、本地路径或原始 stderr）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentQuotaSnapshot {
    pub endpoint_id: String,
    pub device_name: String,
    pub platform: String,
    pub agent_kind: String,
    pub agent_name: String,
    #[serde(default)]
    pub windows: Vec<QuotaWindowEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub metrics: Vec<QuotaMetricEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_models: Vec<String>,
    pub source_tier: QuotaSourceTier,
    pub availability: QuotaAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collected_at: Option<u64>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub breaker_state: BreakerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<u64>,
    #[serde(default)]
    pub tier1_authorized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
    #[serde(default)]
    pub is_local: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tier1ProviderConfig {
    #[serde(default)]
    pub enabled: bool,
}

fn default_interval_secs() -> u64 {
    MIN_TIER1_COOLDOWN_SECS
}

fn default_min_cooldown_secs() -> u64 {
    MIN_TIER1_COOLDOWN_SECS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentQuotaConfig {
    #[serde(default)]
    pub tier1_providers: BTreeMap<String, Tier1ProviderConfig>,
    #[serde(default)]
    pub auto_refresh_enabled: bool,
    #[serde(default = "default_interval_secs")]
    pub auto_refresh_interval_secs: u64,
    #[serde(default = "default_min_cooldown_secs")]
    pub min_cooldown_secs: u64,
}

impl Default for AgentQuotaConfig {
    fn default() -> Self {
        let mut tier1_providers = BTreeMap::new();
        for kind in guard::KNOWN_TIER1_PROVIDERS {
            tier1_providers.insert((*kind).to_string(), Tier1ProviderConfig { enabled: false });
        }
        Self {
            tier1_providers,
            auto_refresh_enabled: false,
            auto_refresh_interval_secs: MIN_TIER1_COOLDOWN_SECS,
            min_cooldown_secs: MIN_TIER1_COOLDOWN_SECS,
        }
    }
}

impl AgentQuotaConfig {
    pub fn normalize(&mut self) {
        self.min_cooldown_secs = MIN_TIER1_COOLDOWN_SECS;
        if self.auto_refresh_interval_secs < MIN_TIER1_COOLDOWN_SECS {
            self.auto_refresh_interval_secs = MIN_TIER1_COOLDOWN_SECS;
        }
        for kind in guard::KNOWN_TIER1_PROVIDERS {
            self.tier1_providers
                .entry((*kind).to_string())
                .or_default();
        }
    }

    pub fn effective_interval_secs(&self) -> u64 {
        self.auto_refresh_interval_secs.max(MIN_TIER1_COOLDOWN_SECS)
    }

    pub fn provider(&self, kind: &str) -> Tier1ProviderConfig {
        self.tier1_providers.get(kind).cloned().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshTrigger {
    #[default]
    CachedOnly,
    Manual,
    AutoForeground,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshOutcome {
    #[serde(default)]
    pub attempted: bool,
    #[serde(default)]
    pub skipped_reasons: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemotePeerQuotaProbeState {
    Ok,
    ModuleDisabled,
    OldVersionOrUnsupported,
    NotPaired,
    Offline,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePeerQuotaStatus {
    pub endpoint_id: String,
    pub device_name: String,
    pub platform: String,
    pub state: RemotePeerQuotaProbeState,
    pub snapshot_count: usize,
    pub collected_at: u64,
    #[serde(default)]
    pub trusted: bool,
    #[serde(default)]
    pub can_remote_manage: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_channel: Option<String>,
    #[serde(default)]
    pub tier1_antigravity_authorized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaOverview {
    pub module_enabled: bool,
    pub generated_at: u64,
    pub config: AgentQuotaConfig,
    #[serde(default)]
    pub snapshots: Vec<AgentQuotaSnapshot>,
    #[serde(default)]
    pub peers: Vec<RemotePeerQuotaStatus>,
    #[serde(default)]
    pub refresh_outcome: RefreshOutcome,
}

impl QuotaOverview {
    pub fn disabled(config: AgentQuotaConfig) -> Self {
        Self {
            module_enabled: false,
            generated_at: now_secs(),
            config,
            snapshots: Vec::new(),
            peers: Vec::new(),
            refresh_outcome: RefreshOutcome::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeStatusLineGuide {
    pub settings_path: String,
    pub output_path: String,
    pub summary: String,
    pub settings_snippet: String,
    pub unix_command: String,
    pub windows_command: String,
    pub collected_example_ts: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentQuotaProbeRequest {
    #[serde(default = "default_probe_version")]
    pub v: u32,
    #[serde(default = "default_probe_action")]
    pub action: String,
    #[serde(default)]
    pub refresh_passive: bool,
}

fn default_probe_version() -> u32 {
    QUOTA_PROBE_PROTOCOL_VERSION
}

fn default_probe_action() -> String {
    "snapshots".to_string()
}

impl Default for AgentQuotaProbeRequest {
    fn default() -> Self {
        Self {
            v: QUOTA_PROBE_PROTOCOL_VERSION,
            action: default_probe_action(),
            refresh_passive: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentQuotaProbeResponse {
    pub v: u32,
    pub endpoint_id: String,
    pub device_name: String,
    pub platform: String,
    pub generated_at: u64,
    #[serde(default)]
    pub snapshots: Vec<AgentQuotaSnapshot>,
    #[serde(default)]
    pub supports_remote_control: bool,
    #[serde(default)]
    pub tier1_antigravity_authorized: bool,
}

/// 受信任主控端通过 `ALPN_PRESENCE` 对远端配额子模块发送的受控操作请求（仅 `trust` 名单内设备允许）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RemoteQuotaControlAction {
    EnableModule,
    SetTier1Provider {
        provider: String,
        enabled: bool,
    },
    RefreshManual {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },
    ResetBreaker {
        provider: String,
    },
    InstallClaudeStatusline,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RemoteQuotaControlResult {
    pub ok: bool,
    #[serde(default)]
    pub module_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<AgentQuotaConfig>,
    #[serde(default)]
    pub snapshots: Vec<AgentQuotaSnapshot>,
    #[serde(default)]
    pub refresh_outcome: RefreshOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_install: Option<ClaudeStatusLineInstallReport>,
}

/// 挂载在 `ModuleHost` 上的 `agent_quota` 服务实例。
pub struct AgentQuotaService {
    data_dir: PathBuf,
    endpoint_id: String,
    device_info: RwLock<DeviceInfo>,
    runner: RwLock<Arc<dyn CliProbeRunner>>,
    home_override: RwLock<Option<PathBuf>>,
    active: AtomicBool,
    passive_cache: Mutex<Option<(Instant, Vec<AgentQuotaSnapshot>)>>,
    probe_mutex: AsyncMutex<()>,
}

impl AgentQuotaService {
    pub fn new(data_dir: &Path, endpoint_id: impl Into<String>, device_info: DeviceInfo) -> Arc<Self> {
        Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            endpoint_id: endpoint_id.into(),
            device_info: RwLock::new(device_info),
            runner: RwLock::new(Arc::new(OfficialCliRunner)),
            home_override: RwLock::new(None),
            active: AtomicBool::new(false),
            passive_cache: Mutex::new(None),
            probe_mutex: AsyncMutex::new(()),
        })
    }

    pub fn with_test_deps(
        data_dir: &Path,
        endpoint_id: impl Into<String>,
        device_info: DeviceInfo,
        runner: Arc<dyn CliProbeRunner>,
        home_override: Option<PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            endpoint_id: endpoint_id.into(),
            device_info: RwLock::new(device_info),
            runner: RwLock::new(runner),
            home_override: RwLock::new(home_override),
            active: AtomicBool::new(false),
            passive_cache: Mutex::new(None),
            probe_mutex: AsyncMutex::new(()),
        })
    }

    pub fn set_runner_for_test(&self, runner: Arc<dyn CliProbeRunner>) {
        *self.runner.write().unwrap() = runner;
    }

    pub fn set_home_override(&self, path: Option<PathBuf>) {
        *self.home_override.write().unwrap() = path;
        *self.passive_cache.lock().unwrap() = None;
    }

    pub fn set_device_info(&self, info: DeviceInfo) {
        *self.device_info.write().unwrap() = info;
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn config(&self) -> AgentQuotaConfig {
        load_state_readonly(&self.data_dir).config
    }

    pub fn set_provider_enabled(&self, provider: &str, enabled: bool) -> Result<AgentQuotaConfig> {
        let kind = normalize_provider_name(provider);
        if !is_known_tier1_provider(&kind) {
            bail!("不支持的 Tier-1 探针提供方：{provider}（当前支持 antigravity、codex）");
        }
        let _lock = CrossProcessLock::acquire(&self.data_dir)?;
        let mut persisted = load_state_readonly(&self.data_dir);
        persisted
            .config
            .tier1_providers
            .entry(kind)
            .or_default()
            .enabled = enabled;
        save_state(&self.data_dir, &persisted)?;
        Ok(persisted.config)
    }

    pub fn set_auto_refresh(
        &self,
        enabled: bool,
        interval_secs: Option<u64>,
    ) -> Result<AgentQuotaConfig> {
        if let Some(secs) = interval_secs
            && secs < MIN_TIER1_COOLDOWN_SECS
        {
            bail!(
                "为防止高频轮询触发账号风控，自动刷新间隔不得低于 {} 分钟（{} 秒）",
                MIN_TIER1_COOLDOWN_SECS / 60,
                MIN_TIER1_COOLDOWN_SECS
            );
        }
        let _lock = CrossProcessLock::acquire(&self.data_dir)?;
        let mut persisted = load_state_readonly(&self.data_dir);
        persisted.config.auto_refresh_enabled = enabled;
        if let Some(secs) = interval_secs {
            persisted.config.auto_refresh_interval_secs = secs.max(MIN_TIER1_COOLDOWN_SECS);
        }
        // 首次开启自动刷新时附带防突发窗口，确保唤醒/重连/开关瞬间不直接爆发请求
        if enabled {
            let now = now_secs();
            let jitter = random_jitter_secs();
            for st in persisted.providers.values_mut() {
                if st.next_auto_refresh_at.is_none() {
                    let base = st.cooldown_until.unwrap_or(now);
                    st.next_auto_refresh_at = Some(base.saturating_add(jitter));
                }
            }
        }
        save_state(&self.data_dir, &persisted)?;
        Ok(persisted.config)
    }

    /// 一键以非破坏方式在本机 `~/.claude/settings.json` 安装（并串联既有命令）Claude Code `statusLine` 配额采集钩子。
    pub fn install_claude_statusline(&self) -> Result<ClaudeStatusLineInstallReport> {
        let home_override = self.home_override.read().unwrap().clone();
        let report = install_claude_statusline_hook(home_override.as_deref())?;
        *self.passive_cache.lock().unwrap() = None;
        Ok(report)
    }

    pub fn reset_breaker(&self, provider: &str) -> Result<AgentQuotaConfig> {
        self.reset_breaker_at(provider, now_secs())
    }

    pub fn reset_breaker_at(&self, provider: &str, now: u64) -> Result<AgentQuotaConfig> {
        let kind = normalize_provider_name(provider);
        if !is_known_tier1_provider(&kind) {
            bail!("不支持解除熔断的提供方：{provider}");
        }
        let _lock = CrossProcessLock::acquire(&self.data_dir)?;
        let mut persisted = load_state_readonly(&self.data_dir);
        let st = persisted.providers.entry(kind).or_default();
        reset_provider_breaker(st, now);
        save_state(&self.data_dir, &persisted)?;
        Ok(persisted.config)
    }

    /// 采集本机脱敏配额快照；仅当 `refresh && trigger != CachedOnly` 且护栏允许时才发起受限官方 CLI 探针。
    pub async fn local_snapshots(
        &self,
        refresh: bool,
        trigger: RefreshTrigger,
        provider_filter: Option<&str>,
    ) -> Result<(Vec<AgentQuotaSnapshot>, AgentQuotaConfig, RefreshOutcome)> {
        self.local_snapshots_at(
            refresh,
            trigger,
            provider_filter,
            now_secs(),
            random_jitter_secs(),
        )
        .await
    }

    /// 带显式时间戳与抖动注入的确定性版本，便于单元/集成测试精准验证 15 分钟冷却与 429/403 熔断。
    pub async fn local_snapshots_at(
        &self,
        refresh: bool,
        trigger: RefreshTrigger,
        provider_filter: Option<&str>,
        now: u64,
        jitter_secs: u64,
    ) -> Result<(Vec<AgentQuotaSnapshot>, AgentQuotaConfig, RefreshOutcome)> {
        let filter = provider_filter.map(normalize_provider_name);
        let effective_trigger = if refresh {
            match trigger {
                RefreshTrigger::CachedOnly => RefreshTrigger::Manual,
                other => other,
            }
        } else {
            RefreshTrigger::CachedOnly
        };

        let mut outcome = RefreshOutcome::default();
        let persisted = if effective_trigger == RefreshTrigger::CachedOnly {
            load_state_readonly(&self.data_dir)
        } else {
            self.maybe_refresh_tier1(effective_trigger, filter.as_deref(), now, jitter_secs, &mut outcome)
                .await?
        };

        let passive = self.read_passive_snapshots(refresh, now);
        let info = self.device_info.read().unwrap().clone();
        let mut snapshots = self.assemble_snapshots(passive, &persisted, &info, now);

        if let Some(ref f) = filter {
            snapshots.retain(|s| s.agent_kind == *f);
        }

        Ok((snapshots, persisted.config, outcome))
    }

    fn assemble_snapshots(
        &self,
        passive: Vec<AgentQuotaSnapshot>,
        persisted: &PersistedQuotaState,
        info: &DeviceInfo,
        now: u64,
    ) -> Vec<AgentQuotaSnapshot> {
        let mut snapshots = passive;
        for kind in guard::KNOWN_TIER1_PROVIDERS {
            let provider_cfg = persisted.config.provider(kind);
            let provider_state = persisted.provider_state(kind);
            let tier1_snap = build_tier1_snapshot(
                kind,
                &provider_cfg,
                &provider_state,
                &self.endpoint_id,
                &info.name,
                &info.platform,
                now,
            );
            if *kind == "codex"
                && let Some(passive_slot) = snapshots.iter_mut().find(|s| s.agent_kind == "codex")
            {
                if !provider_cfg.enabled {
                    continue;
                }
                let passive_ok = passive_slot.availability == QuotaAvailability::Ok;
                let passive_has_windows = !passive_slot.windows.is_empty();
                let tier1_ok = tier1_snap.availability == QuotaAvailability::Ok;
                let keep_passive = passive_ok
                    && (!tier1_ok
                        || (passive_has_windows
                            && passive_slot.collected_at >= tier1_snap.collected_at));
                if keep_passive {
                    passive_slot.tier1_authorized = true;
                    passive_slot.breaker_state = tier1_snap.breaker_state;
                    passive_slot.cooldown_until = tier1_snap.cooldown_until;
                    if !passive_has_windows && passive_slot.last_error_code.is_none() {
                        passive_slot.last_error_code = tier1_snap.last_error_code;
                    }
                } else {
                    let mut merged = tier1_snap;
                    if merged.metrics.is_empty() && !passive_slot.metrics.is_empty() {
                        merged.metrics = passive_slot.metrics.clone();
                    }
                    if merged.active_models.is_empty() && !passive_slot.active_models.is_empty() {
                        merged.active_models = passive_slot.active_models.clone();
                    }
                    if merged.plan_summary.is_none() {
                        merged.plan_summary = passive_slot.plan_summary.clone();
                    }
                    *passive_slot = merged;
                }
                continue;
            }
            snapshots.push(tier1_snap);
        }
        snapshots
    }

    async fn maybe_refresh_tier1(
        &self,
        trigger: RefreshTrigger,
        filter: Option<&str>,
        now: u64,
        jitter_secs: u64,
        outcome: &mut RefreshOutcome,
    ) -> Result<PersistedQuotaState> {
        let _async_guard = self.probe_mutex.lock().await;
        let mut to_probe: Vec<String> = Vec::new();
        {
            let _file_lock = CrossProcessLock::acquire(&self.data_dir)?;
            let mut persisted = load_state_readonly(&self.data_dir);
            let mut dirty = false;

            for kind in guard::KNOWN_TIER1_PROVIDERS {
                if let Some(f) = filter
                    && *kind != f
                {
                    continue;
                }
                let p_cfg = persisted.config.provider(kind);
                let p_state = persisted.provider_state(kind);
                match evaluate_tier1_gate(&persisted.config, &p_cfg, &p_state, trigger, now) {
                    Tier1GateDecision::Allowed => {
                        let st = persisted.providers.entry((*kind).to_string()).or_default();
                        record_attempt_start(st, &persisted.config, now, jitter_secs);
                        dirty = true;
                        to_probe.push((*kind).to_string());
                    }
                    Tier1GateDecision::NotAuthorized => {
                        outcome.skipped_reasons.push(format!("{kind}:not_authorized"));
                    }
                    Tier1GateDecision::BreakerTripped403 => {
                        outcome.skipped_reasons.push(format!("{kind}:breaker_403"));
                    }
                    Tier1GateDecision::BreakerBackoff429 { retry_after, .. } => {
                        outcome
                            .skipped_reasons
                            .push(format!("{kind}:breaker_429:{retry_after}"));
                    }
                    Tier1GateDecision::Cooldown { cooldown_until } => {
                        outcome
                            .skipped_reasons
                            .push(format!("{kind}:cooldown:{cooldown_until}"));
                    }
                    Tier1GateDecision::AutoRefreshDeferred { next_at } => {
                        outcome
                            .skipped_reasons
                            .push(format!("{kind}:auto_deferred:{next_at}"));
                    }
                    Tier1GateDecision::AutoRefreshDisabled | Tier1GateDecision::CachedOnly => {}
                }
            }

            if dirty {
                save_state(&self.data_dir, &persisted)?;
            }
            if to_probe.is_empty() {
                return Ok(persisted);
            }
        }

        // 绝不在持有文件锁时等待外部子进程，且严格零自动重试
        for kind in to_probe {
            outcome.attempted = true;
            let runner = self.runner.read().unwrap().clone();
            let parsed = match kind.as_str() {
                "antigravity" => {
                    let raw = runner.run_agy_usage(TIER1_PROBE_TIMEOUT).await;
                    parse_agy_usage_output(&raw, now)
                }
                "codex" => {
                    let raw = runner.run_codex_rate_limits(TIER1_PROBE_TIMEOUT).await;
                    parse_codex_rate_limits_output(&raw, now)
                }
                _ => continue,
            };

            let _file_lock = CrossProcessLock::acquire(&self.data_dir)?;
            let mut persisted = load_state_readonly(&self.data_dir);
            let st = persisted.providers.entry(kind).or_default();
            match parsed {
                ProbeParseOutcome::Ok {
                    windows,
                    collected_at,
                    models,
                } => record_probe_success(st, windows, collected_at, models),
                ProbeParseOutcome::Tripped403 { reason_code } => {
                    record_403_trip(st, now, reason_code);
                }
                ProbeParseOutcome::RateLimited429 { reason_code } => {
                    record_429_backoff(st, now, reason_code);
                }
                ProbeParseOutcome::LoginRequired => {
                    record_non_breaker_failure(
                        st,
                        QuotaAvailability::NeedsLogin,
                        "login_required",
                        now,
                    );
                }
                ProbeParseOutcome::NotFound => {
                    record_non_breaker_failure(
                        st,
                        QuotaAvailability::CliNotFound,
                        "cli_not_found",
                        now,
                    );
                }
                ProbeParseOutcome::UnsupportedPlatform => {
                    record_non_breaker_failure(
                        st,
                        QuotaAvailability::UnsupportedPlatform,
                        "unsupported_platform",
                        now,
                    );
                }
                ProbeParseOutcome::TimedOut => {
                    record_non_breaker_failure(st, QuotaAvailability::Error, "timeout", now);
                }
                ProbeParseOutcome::Error { reason_code } => {
                    record_non_breaker_failure(st, QuotaAvailability::Error, reason_code, now);
                }
            }
            save_state(&self.data_dir, &persisted)?;
        }

        Ok(load_state_readonly(&self.data_dir))
    }

    fn read_passive_snapshots(&self, bypass_cache: bool, now: u64) -> Vec<AgentQuotaSnapshot> {
        if !bypass_cache
            && let Some((cached_at, list)) = self.passive_cache.lock().unwrap().as_ref()
            && cached_at.elapsed() < PASSIVE_MEMORY_TTL
        {
            return list.clone();
        }
        let info = self.device_info.read().unwrap().clone();
        let home_override = self.home_override.read().unwrap().clone();
        let list = collect_local_passive_snapshots(
            home_override.as_deref(),
            &self.endpoint_id,
            &info.name,
            &info.platform,
            now,
        );
        *self.passive_cache.lock().unwrap() = Some((Instant::now(), list.clone()));
        list
    }

    fn build_probe_response(&self, refresh_passive: bool) -> AgentQuotaProbeResponse {
        let now = now_secs();
        let persisted = load_state_readonly(&self.data_dir);
        let info = self.device_info.read().unwrap().clone();

        let passive = self.read_passive_snapshots(refresh_passive, now);
        let snapshots = self.assemble_snapshots(passive, &persisted, &info, now);

        let tier1_antigravity_authorized = persisted.config.provider("antigravity").enabled;
        AgentQuotaProbeResponse {
            v: QUOTA_PROBE_PROTOCOL_VERSION,
            endpoint_id: self.endpoint_id.clone(),
            device_name: info.name,
            platform: info.platform,
            generated_at: now,
            snapshots,
            supports_remote_control: true,
            tier1_antigravity_authorized,
        }
    }
}

impl ModuleHook for AgentQuotaService {
    fn on_start(&self, _ctx: ModuleContext) -> Result<()> {
        // V1 严格按需拉取，启用时不启动任何高频后台轮询或对外请求
        self.active.store(true, Ordering::Release);
        Ok(())
    }

    fn on_stop(&self) {
        self.active.store(false, Ordering::Release);
        *self.passive_cache.lock().unwrap() = None;
    }

    fn on_probe(
        &self,
        _peer_id: &str,
        payload: Option<serde_json::Value>,
    ) -> Option<serde_json::Value> {
        let req = payload
            .and_then(|v| serde_json::from_value::<AgentQuotaProbeRequest>(v).ok())
            .unwrap_or_default();
        if req.action != "snapshots" {
            return None;
        }
        // 远端按需探测只回传本机脱敏缓存与 Tier-0 被动文件，绝不代跑 Tier-1 外部请求
        let resp = self.build_probe_response(req.refresh_passive);
        serde_json::to_value(resp).ok()
    }

    fn on_purge(&self) {
        self.active.store(false, Ordering::Release);
        *self.passive_cache.lock().unwrap() = None;
    }
}

fn sanitize_text(s: &str, max_chars: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

/// 对来自远端设备的探针响应执行严格字段清洗与可信度校验，防止伪造 `endpoint_id` 或越界数值。
pub fn sanitize_probe_response(
    resp: AgentQuotaProbeResponse,
    authenticated_endpoint_id: &str,
    fallback_name: &str,
    fallback_platform: &str,
) -> Vec<AgentQuotaSnapshot> {
    let device_name = {
        let clean = sanitize_text(&resp.device_name, 80);
        if clean.is_empty() {
            fallback_name.to_string()
        } else {
            clean
        }
    };
    let platform = {
        let clean = sanitize_text(&resp.platform, 32);
        if clean.is_empty() {
            fallback_platform.to_string()
        } else {
            clean
        }
    };

    sanitize_snapshots(
        resp.snapshots,
        authenticated_endpoint_id,
        &device_name,
        &platform,
    )
}

/// 清洗并强制绑定来自已认证对端的配额快照列表。
pub fn sanitize_snapshots(
    snapshots: Vec<AgentQuotaSnapshot>,
    authenticated_endpoint_id: &str,
    fallback_name: &str,
    fallback_platform: &str,
) -> Vec<AgentQuotaSnapshot> {
    let device_name = {
        let clean = sanitize_text(fallback_name, 80);
        if clean.is_empty() {
            fallback_name.to_string()
        } else {
            clean
        }
    };
    let platform = {
        let clean = sanitize_text(fallback_platform, 32);
        if clean.is_empty() {
            fallback_platform.to_string()
        } else {
            clean
        }
    };

    snapshots
        .into_iter()
        .take(MAX_REMOTE_SNAPSHOTS)
        .map(|mut s| {
            s.endpoint_id = authenticated_endpoint_id.to_string();
            s.device_name = device_name.clone();
            s.platform = platform.clone();
            s.agent_kind = sanitize_text(&s.agent_kind, 40).to_ascii_lowercase();
            s.agent_name = {
                let n = sanitize_text(&s.agent_name, 64);
                if n.is_empty() {
                    display_name_for_kind(&s.agent_kind).to_string()
                } else {
                    n
                }
            };
            s.windows = s
                .windows
                .into_iter()
                .take(MAX_WINDOWS_PER_SNAPSHOT)
                .map(|mut w| {
                    w.group = w
                        .group
                        .map(|g| sanitize_text(&g, 64))
                        .filter(|g| !g.is_empty());
                    w.label = w
                        .label
                        .map(|l| sanitize_text(&l, 48))
                        .filter(|l| !l.is_empty());
                    w.used_percent = round_percent(w.used_percent);
                    w
                })
                .collect();
            s.metrics = s
                .metrics
                .into_iter()
                .take(MAX_METRICS_PER_SNAPSHOT)
                .filter_map(|mut m| {
                    m.label = sanitize_text(&m.label, 64);
                    if m.label.is_empty() {
                        return None;
                    }
                    m.group = m
                        .group
                        .map(|g| sanitize_text(&g, 64))
                        .filter(|g| !g.is_empty());
                    m.unit = sanitize_text(&m.unit, 24).to_ascii_lowercase();
                    if m.unit.is_empty() {
                        m.unit = "text".to_string();
                    }
                    m.used = m.used.filter(|v| v.is_finite() && *v >= 0.0);
                    m.limit = m.limit.filter(|v| v.is_finite() && *v > 0.0);
                    m.remaining = m.remaining.filter(|v| v.is_finite() && *v >= 0.0);
                    m.display_value = m
                        .display_value
                        .map(|v| sanitize_text(&v, 96))
                        .filter(|v| !v.is_empty());
                    m.period = m
                        .period
                        .map(|p| sanitize_text(&p, 40))
                        .filter(|p| !p.is_empty());
                    Some(m)
                })
                .collect();
            s.plan_summary = s
                .plan_summary
                .map(|p| sanitize_text(&p, 120))
                .filter(|p| !p.is_empty());
            s.active_models = s
                .active_models
                .into_iter()
                .map(|m| sanitize_text(&m, 64))
                .filter(|m| !m.is_empty())
                .take(MAX_ACTIVE_MODELS_PER_SNAPSHOT)
                .collect();
            s.last_error_code = s
                .last_error_code
                .map(|c| sanitize_text(&c, 64))
                .filter(|c| !c.is_empty());
            s.is_local = false;
            s
        })
        .collect()
}

pub fn claude_setup_guide() -> ClaudeStatusLineGuide {
    claude_statusline_guide()
}
