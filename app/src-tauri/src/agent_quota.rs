//! Tauri 跨机 Agent 配额总览与防封号护栏命令（桌面端与手机端 WebView 共用）。

use p2pcli_core::agent_quota::{
    AgentQuotaConfig, ClaudeStatusLineGuide, ClaudeStatusLineInstallReport, QuotaOverview,
    RefreshTrigger, RemoteQuotaControlAction, RemoteQuotaControlResult, claude_setup_guide,
};
use tauri::{AppHandle, Emitter, State};

use crate::AppState;

fn parse_trigger(raw: Option<String>) -> RefreshTrigger {
    match raw.as_deref().map(str::trim) {
        Some("manual") => RefreshTrigger::Manual,
        Some("auto_foreground") => RefreshTrigger::AutoForeground,
        _ => RefreshTrigger::CachedOnly,
    }
}

#[tauri::command]
pub(crate) async fn agent_quota_overview(
    state: State<'_, AppState>,
    include_remote: bool,
    refresh: bool,
    trigger: Option<String>,
) -> Result<QuotaOverview, String> {
    let node = state.node();
    let trigger = if refresh {
        match parse_trigger(trigger) {
            RefreshTrigger::CachedOnly => RefreshTrigger::Manual,
            other => other,
        }
    } else {
        RefreshTrigger::CachedOnly
    };
    node.quota_overview(include_remote, refresh, trigger, None)
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub(crate) async fn agent_quota_set_provider_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: String,
    enabled: bool,
) -> Result<AgentQuotaConfig, String> {
    let cfg = state
        .node()
        .host
        .agent_quota
        .set_provider_enabled(&provider, enabled)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("modules-changed", ());
    Ok(cfg)
}

#[tauri::command]
pub(crate) async fn agent_quota_set_auto_refresh(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
    interval_secs: Option<u64>,
) -> Result<AgentQuotaConfig, String> {
    let cfg = state
        .node()
        .host
        .agent_quota
        .set_auto_refresh(enabled, interval_secs)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("modules-changed", ());
    Ok(cfg)
}

#[tauri::command]
pub(crate) async fn agent_quota_reset_breaker(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: String,
) -> Result<AgentQuotaConfig, String> {
    let cfg = state
        .node()
        .host
        .agent_quota
        .reset_breaker(&provider)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("modules-changed", ());
    Ok(cfg)
}

#[tauri::command]
pub(crate) fn agent_quota_claude_guide() -> ClaudeStatusLineGuide {
    claude_setup_guide()
}

#[tauri::command]
pub(crate) async fn agent_quota_remote_control(
    app: AppHandle,
    state: State<'_, AppState>,
    target: String,
    action: RemoteQuotaControlAction,
) -> Result<RemoteQuotaControlResult, String> {
    let res = state
        .node()
        .remote_quota_control(&target, action)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("modules-changed", ());
    Ok(res)
}

#[tauri::command]
pub(crate) async fn agent_quota_install_claude_statusline(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ClaudeStatusLineInstallReport, String> {
    let report = state
        .node()
        .host
        .agent_quota
        .install_claude_statusline()
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("modules-changed", ());
    Ok(report)
}
