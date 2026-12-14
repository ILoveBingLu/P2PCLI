//! 多中继节点池、口令分享、桌面二维码图片识别的 Tauri 命令（一键部署在 relay_deploy.rs）。

use p2pcli_core::relay::{RelayEntry, RelayPoolConfig, RelayProbeResult, build_relay_link, parse_relay_link};
use tauri::{AppHandle, State};

use crate::AppState;

#[tauri::command]
pub(crate) async fn relay_probe_pool(
    state: State<'_, AppState>,
    pool: Option<RelayPoolConfig>,
) -> Result<Vec<RelayProbeResult>, String> {
    if let Some(ref p) = pool {
        p.validate().map_err(|e| format!("{e:#}"))?;
    }
    let node = state.node();
    Ok(node.probe_relays(pool.as_ref()).await)
}

#[tauri::command]
pub(crate) fn relay_parse_link(text: String) -> Result<RelayEntry, String> {
    parse_relay_link(&text).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub(crate) fn relay_build_link(entry: RelayEntry) -> Result<String, String> {
    build_relay_link(&entry).map_err(|e| format!("{e:#}"))
}

#[cfg(desktop)]
fn decode_qr_from_bytes(bytes: &[u8]) -> Result<String, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("读取二维码图片失败：{e}"))?;
    let luma = img.to_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(luma);
    let grids = prepared.detect_grids();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                if let Some(link) = p2pcli_core::relay::extract_relay_link(trimmed) {
                    return Ok(link.to_string());
                }
                return Ok(trimmed.to_string());
            }
        }
    }
    Err("图片里没有识别到有效的二维码".into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn relay_decode_qr_bytes(bytes: Vec<u8>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || decode_qr_from_bytes(&bytes))
        .await
        .map_err(|e| format!("解码任务出错：{e}"))?
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn relay_decode_qr_bytes(bytes: Vec<u8>) -> Result<String, String> {
    let _ = bytes;
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn relay_pick_qr_image(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("选择中继分享二维码图片")
        .add_filter("图片", &["png", "jpg", "jpeg", "webp", "bmp"])
        .pick_file(move |picked| {
            let _ = tx.send(picked);
        });
    let Some(picked) = rx.await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| format!("读取图片失败：{e}"))?;
    let decoded = tokio::task::spawn_blocking(move || decode_qr_from_bytes(&bytes))
        .await
        .map_err(|e| format!("解码任务出错：{e}"))??;
    Ok(Some(decoded))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn relay_pick_qr_image(app: AppHandle) -> Result<Option<String>, String> {
    let _ = app;
    Err(crate::MOBILE_UNSUPPORTED.into())
}

/// 一键部署自建中继在 relay_deploy.rs（桌面端）；手机上没有
#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn relay_easy_deploy(req: serde_json::Value) -> Result<serde_json::Value, String> {
    let _ = req;
    Err(crate::MOBILE_UNSUPPORTED.into())
}

/// 连接过的设备共享给本机的中继（只读；可以拿掉）
#[tauri::command]
pub(crate) fn relay_shared_list(state: State<'_, AppState>) -> Vec<p2pcli_core::relay_share::SharedRelay> {
    state.node().shared_relays()
}

#[tauri::command]
pub(crate) async fn relay_shared_remove(state: State<'_, AppState>, url: String) -> Result<bool, String> {
    let node = state.node();
    Ok(node.remove_shared_relay(&url).await)
}
