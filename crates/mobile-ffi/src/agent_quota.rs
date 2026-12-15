//! 手机端（Android / iOS / 鸿蒙）跨机 Agent 配额总览只读视图导出。

use p2pcli_core::agent_quota::{
    AgentQuotaSnapshot, BreakerState, ClaudeStatusLineGuide, QuotaAvailability, QuotaOverview,
    QuotaSourceTier, QuotaWindowEntry, RefreshTrigger, RemotePeerQuotaProbeState,
    RemotePeerQuotaStatus, claude_setup_guide,
};

use crate::{P2p, P2pError};

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum QuotaSourceTierView {
    PassiveFile,
    OfficialCli,
}

impl From<QuotaSourceTier> for QuotaSourceTierView {
    fn from(v: QuotaSourceTier) -> Self {
        match v {
            QuotaSourceTier::PassiveFile => Self::PassiveFile,
            QuotaSourceTier::OfficialCli => Self::OfficialCli,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum QuotaAvailabilityView {
    Ok,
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

impl From<QuotaAvailability> for QuotaAvailabilityView {
    fn from(v: QuotaAvailability) -> Self {
        match v {
            QuotaAvailability::Ok => Self::Ok,
            QuotaAvailability::NoSnapshot => Self::NoSnapshot,
            QuotaAvailability::Expired => Self::Expired,
            QuotaAvailability::UnsupportedPassive => Self::UnsupportedPassive,
            QuotaAvailability::NotAuthorized => Self::NotAuthorized,
            QuotaAvailability::CliNotFound => Self::CliNotFound,
            QuotaAvailability::NeedsLogin => Self::NeedsLogin,
            QuotaAvailability::BreakerTripped => Self::BreakerTripped,
            QuotaAvailability::UnsupportedPlatform => Self::UnsupportedPlatform,
            QuotaAvailability::Error => Self::Error,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum BreakerKindView {
    Normal,
    Backoff429,
    Tripped403,
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BreakerStateView {
    pub kind: BreakerKindView,
    pub tripped_at: Option<u64>,
    pub retry_after: Option<u64>,
    pub consecutive_hits: Option<u32>,
    pub tier_secs: Option<u64>,
    pub reason_code: Option<String>,
}

impl From<BreakerState> for BreakerStateView {
    fn from(b: BreakerState) -> Self {
        match b {
            BreakerState::Normal => Self {
                kind: BreakerKindView::Normal,
                tripped_at: None,
                retry_after: None,
                consecutive_hits: None,
                tier_secs: None,
                reason_code: None,
            },
            BreakerState::Backoff429 {
                tripped_at,
                retry_after,
                consecutive_hits,
                tier_secs,
                reason_code,
            } => Self {
                kind: BreakerKindView::Backoff429,
                tripped_at: Some(tripped_at),
                retry_after: Some(retry_after),
                consecutive_hits: Some(consecutive_hits),
                tier_secs: Some(tier_secs),
                reason_code: Some(reason_code),
            },
            BreakerState::Tripped403 {
                tripped_at,
                reason_code,
            } => Self {
                kind: BreakerKindView::Tripped403,
                tripped_at: Some(tripped_at),
                retry_after: None,
                consecutive_hits: None,
                tier_secs: None,
                reason_code: Some(reason_code),
            },
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct QuotaWindowView {
    pub group: Option<String>,
    pub label: Option<String>,
    pub minutes: u64,
    pub used_percent: f64,
    pub resets_at: Option<u64>,
}

impl From<QuotaWindowEntry> for QuotaWindowView {
    fn from(w: QuotaWindowEntry) -> Self {
        Self {
            group: w.group,
            label: w.label,
            minutes: w.minutes,
            used_percent: w.used_percent,
            resets_at: w.resets_at,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct AgentQuotaSnapshotView {
    pub endpoint_id: String,
    pub device_name: String,
    pub platform: String,
    pub agent_kind: String,
    pub agent_name: String,
    pub windows: Vec<QuotaWindowView>,
    pub source_tier: QuotaSourceTierView,
    pub availability: QuotaAvailabilityView,
    pub collected_at: Option<u64>,
    pub stale: bool,
    pub breaker_state: BreakerStateView,
    pub cooldown_until: Option<u64>,
    pub tier1_authorized: bool,
    pub last_error_code: Option<String>,
    pub is_local: bool,
}

impl From<AgentQuotaSnapshot> for AgentQuotaSnapshotView {
    fn from(s: AgentQuotaSnapshot) -> Self {
        Self {
            endpoint_id: s.endpoint_id,
            device_name: s.device_name,
            platform: s.platform,
            agent_kind: s.agent_kind,
            agent_name: s.agent_name,
            windows: s.windows.into_iter().map(Into::into).collect(),
            source_tier: s.source_tier.into(),
            availability: s.availability.into(),
            collected_at: s.collected_at,
            stale: s.stale,
            breaker_state: s.breaker_state.into(),
            cooldown_until: s.cooldown_until,
            tier1_authorized: s.tier1_authorized,
            last_error_code: s.last_error_code,
            is_local: s.is_local,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RemotePeerQuotaProbeStateView {
    Ok,
    ModuleDisabled,
    OldVersionOrUnsupported,
    NotPaired,
    Offline,
    Error,
}

impl From<RemotePeerQuotaProbeState> for RemotePeerQuotaProbeStateView {
    fn from(v: RemotePeerQuotaProbeState) -> Self {
        match v {
            RemotePeerQuotaProbeState::Ok => Self::Ok,
            RemotePeerQuotaProbeState::ModuleDisabled => Self::ModuleDisabled,
            RemotePeerQuotaProbeState::OldVersionOrUnsupported => Self::OldVersionOrUnsupported,
            RemotePeerQuotaProbeState::NotPaired => Self::NotPaired,
            RemotePeerQuotaProbeState::Offline => Self::Offline,
            RemotePeerQuotaProbeState::Error => Self::Error,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RemotePeerQuotaStatusView {
    pub endpoint_id: String,
    pub device_name: String,
    pub platform: String,
    pub state: RemotePeerQuotaProbeStateView,
    pub snapshot_count: u32,
    pub collected_at: u64,
    pub trusted: bool,
    pub can_remote_manage: bool,
    pub remote_version: Option<String>,
    pub remote_channel: Option<String>,
    pub tier1_antigravity_authorized: bool,
}

impl From<RemotePeerQuotaStatus> for RemotePeerQuotaStatusView {
    fn from(p: RemotePeerQuotaStatus) -> Self {
        Self {
            endpoint_id: p.endpoint_id,
            device_name: p.device_name,
            platform: p.platform,
            state: p.state.into(),
            snapshot_count: u32::try_from(p.snapshot_count).unwrap_or(u32::MAX),
            collected_at: p.collected_at,
            trusted: p.trusted,
            can_remote_manage: p.can_remote_manage,
            remote_version: p.remote_version,
            remote_channel: p.remote_channel,
            tier1_antigravity_authorized: p.tier1_antigravity_authorized,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct QuotaOverviewView {
    pub module_enabled: bool,
    pub generated_at: u64,
    pub auto_refresh_enabled: bool,
    pub auto_refresh_interval_secs: u64,
    pub min_cooldown_secs: u64,
    pub snapshots: Vec<AgentQuotaSnapshotView>,
    pub peers: Vec<RemotePeerQuotaStatusView>,
    pub skipped_reasons: Vec<String>,
}

impl From<QuotaOverview> for QuotaOverviewView {
    fn from(o: QuotaOverview) -> Self {
        let interval = o.config.effective_interval_secs();
        let min_cd = o.config.min_cooldown_secs;
        Self {
            module_enabled: o.module_enabled,
            generated_at: o.generated_at,
            auto_refresh_enabled: o.config.auto_refresh_enabled,
            auto_refresh_interval_secs: interval,
            min_cooldown_secs: min_cd,
            snapshots: o.snapshots.into_iter().map(Into::into).collect(),
            peers: o.peers.into_iter().map(Into::into).collect(),
            skipped_reasons: o.refresh_outcome.skipped_reasons,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ClaudeStatusLineGuideView {
    pub settings_path: String,
    pub output_path: String,
    pub summary: String,
    pub settings_snippet: String,
    pub unix_command: String,
    pub windows_command: String,
}

impl From<ClaudeStatusLineGuide> for ClaudeStatusLineGuideView {
    fn from(g: ClaudeStatusLineGuide) -> Self {
        Self {
            settings_path: g.settings_path,
            output_path: g.output_path,
            summary: g.summary,
            settings_snippet: g.settings_snippet,
            unix_command: g.unix_command,
            windows_command: g.windows_command,
        }
    }
}

#[uniffi::export]
impl P2p {
    /// 获取跨机 Agent 配额总览（受 `agent_quota` 开关与防封号护栏约束）
    pub async fn get_agent_quota_overview(
        &self,
        include_remote: bool,
        refresh: bool,
    ) -> Result<QuotaOverviewView, P2pError> {
        let node = self.node();
        self.run(async move {
            let trigger = if refresh {
                RefreshTrigger::Manual
            } else {
                RefreshTrigger::CachedOnly
            };
            let overview = node
                .quota_overview(include_remote, refresh, trigger, None)
                .await
                .map_err(P2pError::from_anyhow)?;
            Ok(overview.into())
        })
        .await
    }

    /// 读取 Claude Code statusLine 只读快照配置指引
    pub fn get_claude_statusline_guide(&self) -> ClaudeStatusLineGuideView {
        claude_setup_guide().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use p2pcli_core::node::NodeConfig;
    use crate::{AppListener, FileRequestView, TransferView};

    struct NoopListener;
    impl AppListener for NoopListener {
        fn on_overview_changed(&self) {}
        fn on_disconnected(&self, _conn_id: u64, _reason: String) {}
        fn on_transfers_changed(&self, _transfers: Vec<TransferView>) {}
        fn on_file_request(&self, _request: FileRequestView) {}
        fn on_file_request_cancelled(&self, _id: u64) {}
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("p2pcli-mobile-quota-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn mobile_ffi_agent_quota_disabled_zero_cost_and_enabled_overview() {
        let dir = temp_dir("overview");
        let phone = P2p::start_with(
            NodeConfig {
                data_dir: dir.clone(),
                device_name: Some("测试手机".into()),
                offline: true,
                ..Default::default()
            },
            Arc::new(NoopListener),
        )
        .unwrap();

        let disabled = phone
            .rt
            .block_on(phone.get_agent_quota_overview(true, false))
            .unwrap();
        assert!(!disabled.module_enabled);
        assert!(disabled.snapshots.is_empty());

        phone
            .set_module_enabled("agent_quota".into(), true, Some(true))
            .unwrap();
        let enabled = phone
            .rt
            .block_on(phone.get_agent_quota_overview(false, false))
            .unwrap();
        assert!(enabled.module_enabled);
        assert!(!enabled.auto_refresh_enabled);
        assert_eq!(enabled.min_cooldown_secs, 900);
        assert!(!enabled.snapshots.is_empty());

        let guide = phone.get_claude_statusline_guide();
        assert!(guide.output_path.contains(".statusline-ratelimits.json"));

        phone.shutdown();
        drop(phone);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
