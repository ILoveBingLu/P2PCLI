//! 桌面端「远程网页窗口」编排与打开方式管理（内置纯 Rust CDP 单标签页串流 + 确定性端口转发 + Chrome/Edge 独立应用窗口）。

use p2pcli_core::web_window::WebWindowStatus;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::AppState;

/// 主控端打开远程网页窗口的方式
#[cfg_attr(mobile, allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WebWindowOpenMode {
    /// 优先用 Chrome / Edge / Brave / Chromium `--app=` 独立无边框窗口（带 `--no-proxy-server`），找不到时回退系统默认浏览器
    #[default]
    AppWindow,
    Browser,
}

#[derive(Serialize)]
pub(crate) struct WebWindowStatusView {
    pub(crate) supported_by_remote: bool,
    pub(crate) app_window_available: bool,
    pub(crate) app_window_browser: Option<String>,
    pub(crate) status: Option<WebWindowStatus>,
    pub(crate) local_port: Option<u16>,
    pub(crate) url: Option<String>,
}

#[cfg_attr(mobile, allow(dead_code))]
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WebWindowStartParams {
    pub(crate) conn_id: u64,
    #[serde(default)]
    pub(crate) initial_url: Option<String>,
    #[serde(default)]
    pub(crate) cdp_port: Option<u16>,
    #[serde(default)]
    pub(crate) open_mode: WebWindowOpenMode,
}

#[derive(Serialize)]
pub(crate) struct WebWindowStartedView {
    pub(crate) url: String,
    pub(crate) local_port: u16,
    pub(crate) remote_port: u16,
    pub(crate) opened_with: &'static str,
    pub(crate) cdp_backend: String,
    pub(crate) cdp_connected: bool,
}

#[cfg(desktop)]
mod desktop_impl {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;

    use p2pcli_core::web_window::{WebWindowStartRequest, stable_local_port};
    use tracing::info;

    const PORTS_FILE: &str = "web_window_ports.json";

    fn ports_file(dir: &Path) -> PathBuf {
        dir.join(PORTS_FILE)
    }

    pub(crate) fn load_port_map(dir: &Path) -> BTreeMap<String, u16> {
        std::fs::read(ports_file(dir))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub(crate) fn preferred_port_for(dir: &Path, endpoint_id: &str) -> u16 {
        let mut map = load_port_map(dir);
        if let Some(&port) = map.get(endpoint_id)
            && port > 0
        {
            return port;
        }
        let port = stable_local_port(endpoint_id);
        map.insert(endpoint_id.to_string(), port);
        if let Ok(bytes) = serde_json::to_vec_pretty(&map) {
            let _ = p2pcli_core::store::write_private(&ports_file(dir), &bytes);
        }
        port
    }

    fn open_url_with_mode(
        data_dir: &Path,
        local_port: u16,
        mode: WebWindowOpenMode,
    ) -> Result<(String, &'static str), String> {
        if local_port == 0 {
            return Err("本地转发端口无效".into());
        }
        let direct_url = format!("http://127.0.0.1:{local_port}/");
        if matches!(mode, WebWindowOpenMode::AppWindow)
            && let Some((_label, bin)) = crate::web_ide::detect_app_window_browser()
        {
            let profile_dir = data_dir.join("web-window-profile");
            let _ = std::fs::create_dir_all(&profile_dir);
            let spawn_res = std::process::Command::new(&bin)
                .arg(format!("--app={direct_url}"))
                .arg("--no-proxy-server")
                .arg("--window-size=1280,860")
                .arg("--no-first-run")
                .arg("--no-default-browser-check")
                .arg(format!("--user-data-dir={}", profile_dir.display()))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            if spawn_res.is_ok() {
                return Ok((direct_url, "app_window"));
            }
        }
        crate::links::open_localhost(local_port, "/", false)?;
        let fallback_url = crate::links::localhost_url(local_port, "/", false)?;
        Ok((fallback_url, "browser"))
    }

    pub(crate) async fn status(state: State<'_, AppState>, conn_id: u64) -> Result<WebWindowStatusView, String> {
        let remote = state.remote(conn_id)?;
        let app_browser = crate::web_ide::detect_app_window_browser().map(|(label, _)| label);

        if !remote.supports_web_window() {
            return Ok(WebWindowStatusView {
                supported_by_remote: false,
                app_window_available: app_browser.is_some(),
                app_window_browser: app_browser,
                status: None,
                local_port: None,
                url: None,
            });
        }

        let st = remote.web_window_status().await.map_err(|e| format!("{e:#}"))?;
        let existing_local_port = st.server_port.and_then(|rp| {
            if remote.is_local() {
                Some(rp)
            } else {
                crate::forwards::find_local_port(&state, &remote.info.endpoint_id, rp)
            }
        });
        let url = existing_local_port.map(|lp| format!("http://127.0.0.1:{lp}/"));

        Ok(WebWindowStatusView {
            supported_by_remote: true,
            app_window_available: app_browser.is_some(),
            app_window_browser: app_browser,
            status: Some(st),
            local_port: existing_local_port,
            url,
        })
    }

    pub(crate) async fn start(
        app: AppHandle,
        state: State<'_, AppState>,
        params: WebWindowStartParams,
    ) -> Result<WebWindowStartedView, String> {
        let remote = state.remote(params.conn_id)?;
        if !remote.supports_web_window() {
            return Err("对方的 P2PCLI 版本较旧，不支持远程网页窗口，请更新对方的 P2PCLI".into());
        }

        let request = WebWindowStartRequest {
            initial_url: params.initial_url,
            cdp_port: params.cdp_port,
        };
        let ready = remote
            .web_window_start(request)
            .await
            .map_err(|e| format!("{e:#}"))?;

        let local_port = if remote.is_local() {
            ready.port
        } else {
            let preferred = preferred_port_for(&state.data_dir, &remote.info.endpoint_id);
            crate::forwards::ensure_forward(&app, &state, remote.clone(), ready.port, preferred).await?
        };

        let (url, opened_with) = open_url_with_mode(&state.data_dir, local_port, params.open_mode)?;
        info!(
            endpoint_id = %remote.info.endpoint_id,
            local_port,
            remote_port = ready.port,
            cdp_backend = %ready.cdp_backend,
            cdp_connected = ready.cdp_connected,
            opened_with,
            "已打开远程网页窗口"
        );

        Ok(WebWindowStartedView {
            url,
            local_port,
            remote_port: ready.port,
            opened_with,
            cdp_backend: ready.cdp_backend,
            cdp_connected: ready.cdp_connected,
        })
    }

    pub(crate) async fn stop(state: State<'_, AppState>, conn_id: u64) -> Result<(), String> {
        let remote = state.remote(conn_id)?;
        let st = remote.web_window_status().await.ok();
        remote.web_window_stop().await.map_err(|e| format!("{e:#}"))?;

        if let Some(rp) = st.and_then(|s| s.server_port) {
            crate::forwards::remove_unsaved_for_remote_port(&state, &remote.info.endpoint_id, rp);
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn preferred_port_for_web_window_is_deterministic_and_persisted() {
            let dir = std::env::temp_dir().join(format!("p2pcli-webwin-ports-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let p1 = preferred_port_for(&dir, "endpoint-web-1");
            assert!((49100..=54999).contains(&p1));
            assert_eq!(preferred_port_for(&dir, "endpoint-web-1"), p1);
            let map = load_port_map(&dir);
            assert_eq!(map.get("endpoint-web-1"), Some(&p1));
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_window_status(state: State<'_, AppState>, conn_id: u64) -> Result<WebWindowStatusView, String> {
    desktop_impl::status(state, conn_id).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_window_status(_state: State<'_, AppState>, _conn_id: u64) -> Result<WebWindowStatusView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_window_start(
    app: AppHandle,
    state: State<'_, AppState>,
    params: WebWindowStartParams,
) -> Result<WebWindowStartedView, String> {
    desktop_impl::start(app, state, params).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_window_start(
    _app: AppHandle,
    _state: State<'_, AppState>,
    _params: WebWindowStartParams,
) -> Result<WebWindowStartedView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_window_stop(state: State<'_, AppState>, conn_id: u64) -> Result<(), String> {
    desktop_impl::stop(state, conn_id).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_window_stop(_state: State<'_, AppState>, _conn_id: u64) -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}
