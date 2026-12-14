//! Tauri 外置加密同步与自托管二次验证指令（桌面端与手机端共用同一核心协议）。

use p2pcli_core::external_sync::{SyncRpcRequest, SyncRpcResponse};
use tauri::{AppHandle, Emitter, State};

use crate::AppState;

#[tauri::command]
pub(crate) async fn external_sync_rpc(
    app: AppHandle,
    state: State<'_, AppState>,
    request: SyncRpcRequest,
) -> Result<SyncRpcResponse, String> {
    let mutates_host_state = !matches!(
        request,
        SyncRpcRequest::Status
            | SyncRpcRequest::PeersList
            | SyncRpcRequest::ListPendingSas
            | SyncRpcRequest::ListDetails
            | SyncRpcRequest::TestBackend
    );
    let resp = state
        .node()
        .external_sync
        .handle_rpc(request)
        .await
        .map_err(|e| format!("{e:#}"))?;
    if mutates_host_state {
        let _ = app.emit("external-sync-changed", ());
        let _ = app.emit("modules-changed", ());
    }
    Ok(resp)
}
