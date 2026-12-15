//! Tier-1 官方 CLI 探针防封号护栏：
//! - 显式逐项授权（默认全关）
//! - 强制最小冷却期（>= 15 分钟）+ 低频自动刷新抖动（+0～180 秒）
//! - 429 指数退避（1h -> 6h -> 24h）与 403 ToS/封禁永久熔断（须手动解除），零自动重试
//! - 跨进程文件锁 + 状态持久化（`<data_dir>/modules/agent_quota/state.json`）

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::agent_quota::{
    AgentQuotaConfig, AgentQuotaSnapshot, BreakerState, QuotaAvailability, QuotaSourceTier,
    QuotaWindowEntry, RefreshTrigger, Tier1ProviderConfig, display_name_for_kind,
};
use crate::store::write_private;

/// 单家 Provider 跨实例强制最小冷却时长：15 分钟（900 秒）。
pub const MIN_TIER1_COOLDOWN_SECS: u64 = 15 * 60;
/// 外部命令行短暂失败（如网络超时 / 临时错误）的最小重试退避：60 秒。
pub const FAILURE_RETRY_COOLDOWN_SECS: u64 = 60;
/// 自动刷新随机抖动上限：180 秒（3 分钟）。
pub const AUTO_REFRESH_MAX_JITTER_SECS: u64 = 180;
/// 429 限流指数退避阶梯：1 小时 -> 6 小时 -> 24 小时。
pub const BACKOFF_429_TIERS_SECS: [u64; 3] = [3600, 21600, 86400];
/// Tier-1 缓存快照超过 1 小时标记为 stale（提示非实时）。
pub const TIER1_STALE_AFTER_SECS: u64 = 60 * 60;
/// 跨进程探针互斥锁文件过期保护（防止崩溃残留永久卡死）。
const PROBE_LOCK_STALE_SECS: u64 = 30;
const PROBE_LOCK_WAIT_MS: u64 = 2000;
const STATE_SCHEMA_VERSION: u32 = 1;
pub const STATE_FILE_NAME: &str = "state.json";
const LOCK_FILE_NAME: &str = "probe.lock";

/// 当前支持 Tier-1 官方公开 CLI 探针的 Provider 列表。
pub const KNOWN_TIER1_PROVIDERS: &[&str] = &["antigravity", "codex"];

pub fn is_known_tier1_provider(provider: &str) -> bool {
    KNOWN_TIER1_PROVIDERS.contains(&provider)
}

pub fn normalize_provider_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "agy" | "antigravity" | "antigravity_cli" | "antigravity-cli" => {
            "antigravity".to_string()
        }
        "claude" | "claude-code" | "claude_code" => "claude".to_string(),
        "codex" | "codex-cli" | "codex_cli" => "codex".to_string(),
        "gemini" | "gemini-cli" | "gemini_cli" => "gemini".to_string(),
        "codebuddy" | "cbc" | "workbuddy" => "codebuddy".to_string(),
        "omp" | "oh-my-pi" | "oh_my_pi" => "omp".to_string(),
        "kiro" | "kiro-cli" | "kiro_cli" => "kiro".to_string(),
        "opencode" | "open-code" => "opencode".to_string(),
        "cc_switch" | "cc-switch" | "ccswitch" => "cc_switch".to_string(),
        "cursor" | "cursor-agent" | "cursor_agent" => "cursor".to_string(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tier1ProviderState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_attempt_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_auto_refresh_at: Option<u64>,
    #[serde(default)]
    pub breaker: BreakerState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cached_windows: Vec<QuotaWindowEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cached_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_collected_at: Option<u64>,
    #[serde(default)]
    pub last_availability: QuotaAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
}

fn default_schema_version() -> u32 {
    STATE_SCHEMA_VERSION
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedQuotaState {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub config: AgentQuotaConfig,
    #[serde(default)]
    pub providers: BTreeMap<String, Tier1ProviderState>,
}

impl Default for PersistedQuotaState {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            config: AgentQuotaConfig::default(),
            providers: BTreeMap::new(),
        }
    }
}

impl PersistedQuotaState {
    pub fn normalize(&mut self) {
        self.schema_version = STATE_SCHEMA_VERSION;
        self.config.normalize();
        for kind in KNOWN_TIER1_PROVIDERS {
            self.providers.entry((*kind).to_string()).or_default();
        }
    }

    pub fn provider_state(&self, kind: &str) -> Tier1ProviderState {
        self.providers.get(kind).cloned().unwrap_or_default()
    }
}

pub fn module_state_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("modules").join("agent_quota")
}

pub fn state_file_path(data_dir: &Path) -> PathBuf {
    module_state_dir(data_dir).join(STATE_FILE_NAME)
}

/// 读取持久化状态；若文件不存在则纯内存返回默认全关配置，绝不在未启用时建目录写盘。
pub fn load_state_readonly(data_dir: &Path) -> PersistedQuotaState {
    let path = state_file_path(data_dir);
    let mut state = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<PersistedQuotaState>(&bytes).unwrap_or_default(),
        Err(_) => PersistedQuotaState::default(),
    };
    state.normalize();
    state
}

pub fn save_state(data_dir: &Path, state: &PersistedQuotaState) -> Result<()> {
    let mut normalized = state.clone();
    normalized.normalize();
    let path = state_file_path(data_dir);
    let bytes = serde_json::to_vec_pretty(&normalized).context("序列化配额护栏状态失败")?;
    write_private(&path, &bytes)
}

/// 跨进程独占文件锁，确保 CLI / GUI / 多命令并发不会绕过 15 分钟冷却或重复触发 429。
pub struct CrossProcessLock {
    path: PathBuf,
}

impl CrossProcessLock {
    pub fn acquire(data_dir: &Path) -> Result<Self> {
        let dir = module_state_dir(data_dir);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("创建配额锁目录失败：{}", dir.display()))?;
        let path = dir.join(LOCK_FILE_NAME);
        let deadline = Instant::now() + Duration::from_millis(PROBE_LOCK_WAIT_MS);
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Self { path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if is_lock_stale(&path) {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        anyhow::bail!("另一实例正在执行受控配额探针，请稍后再试");
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(err) => {
                    return Err(err).with_context(|| format!("创建探针锁失败：{}", path.display()));
                }
            }
        }
    }
}

impl Drop for CrossProcessLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn is_lock_stale(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() >= PROBE_LOCK_STALE_SECS)
}

/// 纯函数护栏判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tier1GateDecision {
    Allowed,
    CachedOnly,
    NotAuthorized,
    AutoRefreshDisabled,
    BreakerTripped403,
    BreakerBackoff429 { retry_after: u64, tier_secs: u64 },
    Cooldown { cooldown_until: u64 },
    AutoRefreshDeferred { next_at: u64 },
}

/// 严格按防封号优先级判定本轮是否允许发起受控官方 CLI 子进程探针。
pub fn evaluate_tier1_gate(
    config: &AgentQuotaConfig,
    provider_cfg: &Tier1ProviderConfig,
    state: &Tier1ProviderState,
    trigger: RefreshTrigger,
    now: u64,
) -> Tier1GateDecision {
    if !provider_cfg.enabled {
        return Tier1GateDecision::NotAuthorized;
    }

    match &state.breaker {
        BreakerState::Tripped403 { .. } => return Tier1GateDecision::BreakerTripped403,
        BreakerState::Backoff429 {
            retry_after,
            tier_secs,
            ..
        } if now < *retry_after => {
            return Tier1GateDecision::BreakerBackoff429 {
                retry_after: *retry_after,
                tier_secs: *tier_secs,
            };
        }
        BreakerState::Backoff429 { .. } | BreakerState::Normal => {}
    }

    match trigger {
        RefreshTrigger::CachedOnly => Tier1GateDecision::CachedOnly,
        RefreshTrigger::Manual => {
            if let Some(until) = state.cooldown_until
                && now < until
            {
                return Tier1GateDecision::Cooldown {
                    cooldown_until: until,
                };
            }
            Tier1GateDecision::Allowed
        }
        RefreshTrigger::AutoForeground => {
            if !config.auto_refresh_enabled {
                return Tier1GateDecision::AutoRefreshDisabled;
            }
            if let Some(until) = state.cooldown_until
                && now < until
            {
                return Tier1GateDecision::Cooldown {
                    cooldown_until: until,
                };
            }
            if let Some(next_at) = state.next_auto_refresh_at
                && now < next_at
            {
                return Tier1GateDecision::AutoRefreshDeferred { next_at };
            }
            Tier1GateDecision::Allowed
        }
    }
}

/// 启动官方 CLI 子进程**之前**先落盘冷却锁定，确保无论成功、超时或崩溃均遵守 >=15 分钟节流。
pub fn record_attempt_start(
    state: &mut Tier1ProviderState,
    config: &AgentQuotaConfig,
    now: u64,
    jitter_secs: u64,
) {
    let clamped_jitter = jitter_secs.min(AUTO_REFRESH_MAX_JITTER_SECS);
    let interval = config.effective_interval_secs();
    state.last_attempt_at = Some(now);
    state.cooldown_until = Some(now.saturating_add(MIN_TIER1_COOLDOWN_SECS));
    state.next_auto_refresh_at = Some(now.saturating_add(interval).saturating_add(clamped_jitter));
}

pub fn record_probe_success(
    state: &mut Tier1ProviderState,
    windows: Vec<QuotaWindowEntry>,
    collected_at: u64,
    models: Vec<String>,
) {
    state.breaker = BreakerState::Normal;
    state.cached_windows = windows;
    state.cached_models = models;
    state.cached_collected_at = Some(collected_at);
    state.last_availability = if state.cached_windows.is_empty() {
        QuotaAvailability::NoSnapshot
    } else {
        QuotaAvailability::Ok
    };
    state.last_error_code = None;
}

pub fn record_403_trip(state: &mut Tier1ProviderState, now: u64, reason_code: &str) {
    state.breaker = BreakerState::Tripped403 {
        tripped_at: now,
        reason_code: reason_code.to_string(),
    };
    if state.cached_windows.is_empty() {
        state.last_availability = QuotaAvailability::BreakerTripped;
    }
    state.last_error_code = Some(reason_code.to_string());
}

pub fn record_429_backoff(state: &mut Tier1ProviderState, now: u64, reason_code: &str) {
    let next_hits = match &state.breaker {
        BreakerState::Backoff429 {
            consecutive_hits, ..
        } => consecutive_hits.saturating_add(1),
        _ => 1,
    };
    let idx = (next_hits as usize)
        .saturating_sub(1)
        .min(BACKOFF_429_TIERS_SECS.len() - 1);
    let tier_secs = BACKOFF_429_TIERS_SECS[idx];
    let retry_after = now.saturating_add(tier_secs);
    // 退避期不短于常规冷却，保证退避结束前任何自动/手动探针都绝不触发。
    state.cooldown_until = Some(
        state
            .cooldown_until
            .map_or(retry_after, |c| c.max(retry_after)),
    );
    state.next_auto_refresh_at = Some(
        state
            .next_auto_refresh_at
            .map_or(retry_after, |c| c.max(retry_after)),
    );
    state.breaker = BreakerState::Backoff429 {
        tripped_at: now,
        retry_after,
        consecutive_hits: next_hits,
        tier_secs,
        reason_code: reason_code.to_string(),
    };
    if state.cached_windows.is_empty() {
        state.last_availability = QuotaAvailability::BreakerTripped;
    }
    state.last_error_code = Some(reason_code.to_string());
}

pub fn record_non_breaker_failure(
    state: &mut Tier1ProviderState,
    availability: QuotaAvailability,
    error_code: &str,
    now: u64,
) {
    if state.cached_windows.is_empty() {
        state.last_availability = availability;
    }
    state.last_error_code = Some(error_code.to_string());
    // 仅当实际命中了外部服务端（成功 / 429 / 403）才保持 >=15 分钟或长期锁；
    // 本机未找到 CLI / 未登录 / 平台不支持不进入 15 分钟冷却，超时或临时错误缩短为 60 秒退避（同时保留 next_auto_refresh_at 不变）。
    match availability {
        QuotaAvailability::CliNotFound
        | QuotaAvailability::NeedsLogin
        | QuotaAvailability::UnsupportedPlatform => {
            state.cooldown_until = None;
        }
        _ => {
            state.cooldown_until = Some(now.saturating_add(FAILURE_RETRY_COOLDOWN_SECS));
        }
    }
}

pub fn reset_provider_breaker(state: &mut Tier1ProviderState, now: u64) {
    state.breaker = BreakerState::Normal;
    state.last_error_code = None;
    // 若先前被 429 拉长了 cooldown_until，解除熔断时恢复为不超过常规 15 分钟冷却，避免残留 24h 锁。
    state.cooldown_until = state
        .last_attempt_at
        .map(|last| last.saturating_add(MIN_TIER1_COOLDOWN_SECS))
        .filter(|&cd| cd > now);
    if state.cached_windows.is_empty() {
        state.last_availability = QuotaAvailability::NoSnapshot;
    } else {
        state.last_availability = QuotaAvailability::Ok;
    }
}

pub fn build_tier1_snapshot(
    kind: &str,
    provider_cfg: &Tier1ProviderConfig,
    state: &Tier1ProviderState,
    endpoint_id: &str,
    device_name: &str,
    platform: &str,
    now: u64,
) -> AgentQuotaSnapshot {
    let mut windows = state.cached_windows.clone();
    windows.retain(|w| w.resets_at.is_none_or(|at| at > now));

    let breaker_active = match &state.breaker {
        BreakerState::Tripped403 { .. } => true,
        BreakerState::Backoff429 { retry_after, .. } => now < *retry_after,
        BreakerState::Normal => false,
    };

    let availability = if !provider_cfg.enabled {
        QuotaAvailability::NotAuthorized
    } else if breaker_active && windows.is_empty() {
        QuotaAvailability::BreakerTripped
    } else if !windows.is_empty() {
        QuotaAvailability::Ok
    } else if !state.cached_windows.is_empty() {
        QuotaAvailability::Expired
    } else if matches!(
        state.last_availability,
        QuotaAvailability::CliNotFound
            | QuotaAvailability::NeedsLogin
            | QuotaAvailability::UnsupportedPlatform
            | QuotaAvailability::Error
    ) {
        state.last_availability
    } else {
        QuotaAvailability::NoSnapshot
    };

    let stale = match state.cached_collected_at {
        Some(ts) => now.saturating_sub(ts) > TIER1_STALE_AFTER_SECS || windows.is_empty(),
        None => false,
    };

    let cooldown_until = state.cooldown_until.filter(|&u| u > now);

    let plan_summary = if !windows.is_empty() {
        match kind {
            "antigravity" => Some("Antigravity 订阅（分组 5h / 周限）".to_string()),
            "codex" => Some("ChatGPT / Codex 订阅（5h / 周限）".to_string()),
            _ => None,
        }
    } else {
        None
    };

    AgentQuotaSnapshot {
        endpoint_id: endpoint_id.to_string(),
        device_name: device_name.to_string(),
        platform: platform.to_string(),
        agent_kind: kind.to_string(),
        agent_name: display_name_for_kind(kind).to_string(),
        windows,
        metrics: Vec::new(),
        plan_summary,
        active_models: state.cached_models.clone(),
        source_tier: QuotaSourceTier::OfficialCli,
        availability,
        collected_at: state.cached_collected_at,
        stale,
        breaker_state: state.breaker.clone(),
        cooldown_until,
        tier1_authorized: provider_cfg.enabled,
        last_error_code: state.last_error_code.clone(),
        is_local: true,
    }
}

pub fn random_jitter_secs() -> u64 {
    if AUTO_REFRESH_MAX_JITTER_SECS == 0 {
        return 0;
    }
    rand::random::<u64>() % (AUTO_REFRESH_MAX_JITTER_SECS + 1)
}
