//! 临时浏览器救援被控端控制面：管理 10 分钟救援口令会话、QR 链接、弹窗核对授权与一键吊销。

use tauri::State;

use crate::AppState;

#[cfg(desktop)]
use std::sync::Arc;

#[cfg(desktop)]
use p2pcli_core::rescue::{RESCUE_DEFAULT_TTL_SECS, build_rescue_urls};
#[cfg(desktop)]
use p2pcli_core::rescue_host::{
    RescueApprovalRequest, RescueHostCallbacks, RescueHostManager, RescueSessionStatus,
    RescueStartParams,
};
#[cfg(desktop)]
use serde::Serialize;
#[cfg(desktop)]
use tauri::{AppHandle, Emitter};
#[cfg(desktop)]
use tauri_plugin_notification::NotificationExt;

#[cfg(desktop)]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RescueStatusView {
    #[serde(flatten)]
    pub(crate) status: RescueSessionStatus,
    pub(crate) default_server_url: String,
    pub(crate) supported: bool,
}

#[cfg(desktop)]
pub(crate) struct DesktopRescueCallbacks {
    app: AppHandle,
}

#[cfg(desktop)]
impl RescueHostCallbacks for DesktopRescueCallbacks {
    fn on_approval_request(&self, req: RescueApprovalRequest) {
        let _ = self.app.emit("rescue-request", &req);
        crate::show_main(&self.app);
        if !crate::window_in_use(&self.app) {
            let _ = self
                .app
                .notification()
                .builder()
                .title("临时浏览器请求接入本机")
                .body(format!(
                    "{} 请求临时救援 · 安全校验码 {}",
                    req.viewer_label, req.sas_code
                ))
                .show();
        }
    }

    fn on_approval_cancelled(&self, id: u64) {
        let _ = self.app.emit("rescue-request-cancelled", id);
        let _ = self.app.emit("rescue-status-changed", ());
    }

    fn on_status_changed(&self) {
        let _ = self.app.emit("rescue-status-changed", ());
    }
}

#[cfg(desktop)]
pub(crate) fn create_manager(app: AppHandle) -> RescueHostManager {
    RescueHostManager::new(Arc::new(DesktopRescueCallbacks { app }))
}

#[cfg(desktop)]
fn normalize_server_origin(raw: &str) -> Result<String, String> {
    build_rescue_urls(raw.trim(), "23456789ABCD", RESCUE_DEFAULT_TTL_SECS)
        .map(|u| u.server_origin)
        .map_err(|e| format!("{e:#}"))
}

#[cfg(desktop)]
fn default_rescue_server_url(s: &crate::Settings) -> String {
    if let Some(custom) = s.rescue_server.as_deref().map(str::trim).filter(|v| !v.is_empty())
        && let Ok(origin) = normalize_server_origin(custom)
    {
        return origin;
    }
    if let Some(rdv) = crate::effective_server(s)
        && (rdv.starts_with("https://")
            || rdv.starts_with("http://")
            || rdv.starts_with("wss://")
            || rdv.starts_with("ws://"))
        && let Ok(origin) = normalize_server_origin(&rdv)
    {
        return origin;
    }
    String::new()
}

#[cfg(desktop)]
fn build_status_view(state: &AppState) -> RescueStatusView {
    let default_server_url = {
        let s = state.settings.lock().unwrap();
        default_rescue_server_url(&s)
    };
    RescueStatusView {
        status: state.rescue.status(),
        default_server_url,
        supported: true,
    }
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn rescue_status(state: State<'_, AppState>) -> Result<RescueStatusView, String> {
    Ok(build_status_view(&state))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn rescue_status(state: State<'_, AppState>) -> Result<(), String> {
    let _ = state;
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn rescue_start(
    state: State<'_, AppState>,
    server_url: Option<String>,
    view_only: bool,
    ttl_secs: Option<u64>,
) -> Result<RescueStatusView, String> {
    let explicit_url = server_url
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(normalize_server_origin)
        .transpose()?;

    let target_url = if let Some(url) = explicit_url.clone() {
        let _gate = state.config_gate.lock().await;
        let mut next = state.settings.lock().unwrap().clone();
        if next.rescue_server.as_deref() != Some(url.as_str()) {
            next.rescue_server = Some(url.clone());
            let bytes = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
            p2pcli_core::store::write_private(&crate::settings_path(&state.data_dir), &bytes)
                .map_err(|e| format!("保存救援服务器配置失败：{e:#}"))?;
            *state.settings.lock().unwrap() = next;
        }
        url
    } else {
        let s = state.settings.lock().unwrap();
        let def = default_rescue_server_url(&s);
        if def.is_empty() {
            return Err("请填写救援中继服务器地址（例如 https://relay.example.com）".into());
        }
        def
    };

    let node = state.node();
    let params = RescueStartParams {
        server_url: target_url,
        host: node.host.clone(),
        secret_key: node.endpoint.secret_key().clone(),
        host_name: node.me.name.clone(),
        host_platform: node.me.platform.clone(),
        proxy: node.http_proxy_url(),
        view_only,
        ttl_secs: ttl_secs.unwrap_or(RESCUE_DEFAULT_TTL_SECS),
    };

    state
        .rescue
        .start_session(params)
        .await
        .map_err(|e| format!("{e:#}"))?;

    Ok(build_status_view(&state))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn rescue_start(
    state: State<'_, AppState>,
    server_url: Option<String>,
    view_only: bool,
    ttl_secs: Option<u64>,
) -> Result<(), String> {
    let _ = (state, server_url, view_only, ttl_secs);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn rescue_respond(
    state: State<'_, AppState>,
    id: u64,
    allow: bool,
    control: bool,
) -> Result<bool, String> {
    Ok(state.rescue.respond_approval(id, allow, control))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn rescue_respond(
    state: State<'_, AppState>,
    id: u64,
    allow: bool,
    control: bool,
) -> Result<(), String> {
    let _ = (state, id, allow, control);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn rescue_kick_viewer(
    state: State<'_, AppState>,
    viewer_id: u32,
) -> Result<bool, String> {
    Ok(state.rescue.kick_viewer(viewer_id))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn rescue_kick_viewer(
    state: State<'_, AppState>,
    viewer_id: u32,
) -> Result<(), String> {
    let _ = (state, viewer_id);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn rescue_revoke(state: State<'_, AppState>) -> Result<RescueStatusView, String> {
    state.rescue.revoke();
    Ok(build_status_view(&state))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn rescue_revoke(state: State<'_, AppState>) -> Result<(), String> {
    let _ = state;
    Err(crate::MOBILE_UNSUPPORTED.into())
}
