//! Tauri 可选子模块指令（桌面端与手机端共用同一套注册表与启停接口）。

use p2pcli_core::modules::{ModuleId, ModuleView};
use tauri::{AppHandle, Emitter, State};

use crate::AppState;

fn parse_module_id(id: &str) -> Result<ModuleId, String> {
    id.parse::<ModuleId>().map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub(crate) fn modules_list(state: State<'_, AppState>) -> Vec<ModuleView> {
    state.node().host.modules.list_modules()
}

#[tauri::command]
pub(crate) fn modules_get(state: State<'_, AppState>, id: String) -> Result<ModuleView, String> {
    let id = parse_module_id(&id)?;
    Ok(state.node().host.modules.get_module(id))
}

#[tauri::command]
pub(crate) async fn modules_set_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
    risk_acknowledged: Option<bool>,
) -> Result<ModuleView, String> {
    let id = parse_module_id(&id)?;
    let view = state
        .node()
        .host
        .modules
        .set_module_enabled_with_ack(id, enabled, risk_acknowledged)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("modules-changed", ());
    Ok(view)
}

#[tauri::command]
pub(crate) async fn modules_purge_data(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<ModuleView, String> {
    let id = parse_module_id(&id)?;
    let view = state
        .node()
        .host
        .modules
        .purge_module_data(id)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("modules-changed", ());
    Ok(view)
}
