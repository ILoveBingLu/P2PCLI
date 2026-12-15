//! Tauri 机群版本一致性与更新通知指令（桌面端与手机端共用同一核心引擎）。

use p2pcli_core::version_sync::{
    FleetNotifyScope, FleetVersionsPayload, UpdateNoticePolicy, VersionNotifyPayload,
    VersionSyncStatusView,
};
use tauri::{AppHandle, Emitter, State};

use crate::AppState;

#[tauri::command]
pub(crate) async fn version_sync_status(
    state: State<'_, AppState>,
) -> Result<VersionSyncStatusView, String> {
    Ok(state.node().host.version_sync.status())
}

#[tauri::command]
pub(crate) async fn version_sync_fleet(
    state: State<'_, AppState>,
    scope: Option<FleetNotifyScope>,
) -> Result<FleetVersionsPayload, String> {
    let node = state.node();
    let local = node
        .host
        .version_sync
        .local_info(node.external_sync.role_string_if_enabled());
    let peers = node
        .fleet_versions(scope.unwrap_or(FleetNotifyScope::AllKnown))
        .await;
    Ok(FleetVersionsPayload { local, peers })
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn version_sync_notify(
    app: AppHandle,
    state: State<'_, AppState>,
    target: Option<String>,
    scope: Option<FleetNotifyScope>,
    message: Option<String>,
    force: Option<bool>,
    allow_channel_mismatch: Option<bool>,
    queue_offline: Option<bool>,
) -> Result<VersionNotifyPayload, String> {
    let node = state.node();
    let results = node
        .push_version_update_notice(
            target,
            scope.unwrap_or(FleetNotifyScope::AllKnown),
            message,
            force.unwrap_or(false),
            allow_channel_mismatch.unwrap_or(false),
            queue_offline.unwrap_or(true),
        )
        .await
        .map_err(|e| format!("{e:#}"))?;
    let status = node.host.version_sync.status();
    let _ = app.emit("version-sync-changed", ());
    Ok(VersionNotifyPayload { results, status })
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub(crate) async fn version_sync_remote_update(
    app: AppHandle,
    state: State<'_, AppState>,
    target: Option<String>,
    scope: Option<FleetNotifyScope>,
    message: Option<String>,
    force: Option<bool>,
    allow_channel_mismatch: Option<bool>,
    queue_offline: Option<bool>,
    allow_exec_fallback: Option<bool>,
    notify_only: Option<bool>,
) -> Result<VersionNotifyPayload, String> {
    let node = state.node();
    let results = node
        .remote_update_fleet(
            target,
            scope.unwrap_or(FleetNotifyScope::AllKnown),
            message,
            force.unwrap_or(false),
            allow_channel_mismatch.unwrap_or(false),
            queue_offline.unwrap_or(true),
            allow_exec_fallback.unwrap_or(true),
            notify_only.unwrap_or(false),
        )
        .await
        .map_err(|e| format!("{e:#}"))?;
    let status = node.host.version_sync.status();
    let _ = app.emit("version-sync-changed", ());
    Ok(VersionNotifyPayload { results, status })
}

#[tauri::command]
pub(crate) async fn version_sync_dismiss(
    app: AppHandle,
    state: State<'_, AppState>,
    version: Option<String>,
) -> Result<VersionSyncStatusView, String> {
    let status = state
        .node()
        .host
        .version_sync
        .dismiss_pending(version)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("version-sync-changed", ());
    Ok(status)
}

#[tauri::command]
pub(crate) async fn version_sync_set_policy(
    app: AppHandle,
    state: State<'_, AppState>,
    policy: UpdateNoticePolicy,
) -> Result<VersionSyncStatusView, String> {
    let status = state
        .node()
        .host
        .version_sync
        .set_receive_policy(policy)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("version-sync-changed", ());
    Ok(status)
}

#[tauri::command]
pub(crate) async fn version_sync_set_auto_notify(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<VersionSyncStatusView, String> {
    let status = state
        .node()
        .host
        .version_sync
        .set_auto_notify_peers(enabled)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("version-sync-changed", ());
    Ok(status)
}
