//! 桌面端网页版 VS Code（`code serve-web`）编排与打开方式管理。
//!
//! 职责：
//! 1. 根据设备公钥分配稳定本地端口（`39100..=48999`，持久化于 `web_ide_ports.json`），保持浏览器 Origin 稳定；
//! 2. 编排主控机智能借网（默认本机直出 HTTP CONNECT 代理、零填端口走系统 TUN/VPN，亦支持外部代理与免重启热切换）；
//! 3. 中继链路流量护栏：需要走主控机中继代理下载时要求用户确认；
//! 4. 优先用 Chromium `--app=` 独立无边框应用窗口打开，或回退到系统默认浏览器。

use p2pcli_core::web_ide::{WebIdeDataMode, WebIdeProxyMode, WebIdeStatus};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::AppState;

/// 主控端打开网页版 VS Code 的窗口形式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WebIdeOpenMode {
    /// 优先用 Chrome / Edge / Brave / Chromium `--app=` 独立窗口，找不到时回退系统默认浏览器
    #[default]
    AppWindow,
    Browser,
}

/// 主控机代理出口方式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ControllerProxyExit {
    /// 默认：由主控机操作系统网络栈直出（自动吃系统 TUN / VPN，零填端口）
    #[default]
    DirectExit,
    /// 使用设置中的代理或用户指定的 `host:port` 外部 HTTP 代理
    ExternalProxy,
}

#[derive(Serialize)]
pub(crate) struct WebIdeStatusView {
    pub(crate) supported_by_remote: bool,
    pub(crate) license_accepted: bool,
    pub(crate) app_window_available: bool,
    pub(crate) app_window_browser: Option<String>,
    pub(crate) configured_proxy: Option<String>,
    pub(crate) status: Option<WebIdeStatus>,
    pub(crate) local_port: Option<u16>,
    pub(crate) url: Option<String>,
    pub(crate) proxy_exit: ControllerProxyExit,
}

#[cfg_attr(mobile, allow(dead_code))]
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct WebIdeStartParams {
    pub(crate) conn_id: u64,
    #[serde(default)]
    pub(crate) folder: Option<String>,
    #[serde(default)]
    pub(crate) open_mode: WebIdeOpenMode,
    #[serde(default)]
    pub(crate) data_mode: WebIdeDataMode,
    #[serde(default)]
    pub(crate) proxy_mode: WebIdeProxyMode,
    #[serde(default)]
    pub(crate) proxy_exit: ControllerProxyExit,
    #[serde(default)]
    pub(crate) external_proxy: Option<String>,
    #[serde(default)]
    pub(crate) force_update: bool,
    #[serde(default)]
    pub(crate) accept_license: bool,
    #[serde(default)]
    pub(crate) allow_relay_download: bool,
}

#[derive(Serialize)]
pub(crate) struct WebIdeStartedView {
    pub(crate) url: String,
    pub(crate) local_port: u16,
    pub(crate) remote_port: u16,
    pub(crate) opened_with: &'static str,
    pub(crate) reused: bool,
    pub(crate) using_controller_proxy: bool,
    pub(crate) proxy_mode: WebIdeProxyMode,
    pub(crate) data_mode: WebIdeDataMode,
}

#[cfg(desktop)]
mod desktop_impl {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::sync::Arc;

    use p2pcli_core::client::{RemoteHost, WebIdeStartEvent};
    use p2pcli_core::reverse::{DIRECT_PROXY_TARGET, ProxyKind, ReverseForward};
    use p2pcli_core::web_ide::{WebIdeBackendKind, WebIdeProgress, WebIdeStage, WebIdeStartRequest, build_web_ide_url_path, stable_local_port};
    use tauri::Emitter;
    use tracing::info;

    const PORTS_FILE: &str = "web_ide_ports.json";
    const FALLBACK_PROXY: &str = "127.0.0.1:7890";

    #[derive(Clone, Serialize)]
    struct WebIdeProgressEvent {
        conn_id: u64,
        endpoint_id: String,
        progress: WebIdeProgress,
    }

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

    fn configured_proxy_addr(state: &AppState) -> Option<String> {
        state
            .node()
            .http_proxy_url()
            .filter(|u| u.password().is_none() && u.username().is_empty())
            .and_then(|u| Some(format!("{}:{}", u.host_str()?, u.port_or_known_default()?)))
            .or_else(|| {
                state
                    .node()
                    .config()
                    .proxy
                    .as_deref()
                    .and_then(|p| p2pcli_core::proxy::parse_proxy(p).ok())
                    .and_then(|u| Some(format!("{}:{}", u.host_str()?, u.port_or_known_default()?)))
            })
    }

    fn normalize_external_proxy(raw: Option<&str>, state: &AppState) -> Result<String, String> {
        if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            let url = p2pcli_core::proxy::parse_proxy(s).map_err(|e| format!("代理地址格式不对：{e:#}"))?;
            let host = url.host_str().ok_or("代理地址缺少主机名")?;
            let port = url.port_or_known_default().ok_or("代理地址缺少端口")?;
            return Ok(format!("{host}:{port}"));
        }
        Ok(configured_proxy_addr(state).unwrap_or_else(|| FALLBACK_PROXY.to_string()))
    }

    fn active_proxy_exit(state: &AppState, conn_id: u64) -> ControllerProxyExit {
        let map = state.reverses.lock().unwrap();
        for (_, (c, _, f)) in map.iter() {
            if *c == conn_id && !f.is_finished() && f.proxy == Some(ProxyKind::Http) {
                return if f.target == DIRECT_PROXY_TARGET {
                    ControllerProxyExit::DirectExit
                } else {
                    ControllerProxyExit::ExternalProxy
                };
            }
        }
        ControllerProxyExit::DirectExit
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn clean_registry_exe_path(raw: &str) -> Option<PathBuf> {
        let before_nul = raw.split('\0').next().unwrap_or(raw).trim();
        let unquoted = before_nul
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(before_nul)
            .trim();
        if unquoted.is_empty() {
            return None;
        }
        Some(PathBuf::from(unquoted))
    }

    #[cfg(windows)]
    fn query_registry_app_path(root: windows::Win32::System::Registry::HKEY, subkey: &str) -> Option<PathBuf> {
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
        use windows_core::PCWSTR;

        let subkey_wide = crate::links::to_wide_null(subkey).ok()?;
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
        let mut bytes: u32 = 0;
        let size_status = unsafe {
            RegGetValueW(
                root,
                PCWSTR(subkey_wide.as_ptr()),
                PCWSTR::null(),
                flags,
                None,
                None,
                Some(&mut bytes),
            )
        };
        if size_status != ERROR_SUCCESS || bytes < 2 || bytes > 32_768 {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize + 1) / 2];
        let mut buf_bytes = (buf.len() * std::mem::size_of::<u16>()) as u32;
        let read_status = unsafe {
            RegGetValueW(
                root,
                PCWSTR(subkey_wide.as_ptr()),
                PCWSTR::null(),
                flags,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut buf_bytes),
            )
        };
        if read_status != ERROR_SUCCESS {
            return None;
        }
        let u16_len = (buf_bytes as usize / 2).min(buf.len());
        let raw = String::from_utf16_lossy(&buf[..u16_len]);
        clean_registry_exe_path(&raw)
    }

    pub(crate) fn detect_app_window_browser() -> Option<(String, PathBuf)> {
        #[cfg(target_os = "macos")]
        {
            for (path, label) in [
                ("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "Google Chrome"),
                ("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge", "Microsoft Edge"),
                ("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser", "Brave"),
                ("/Applications/Chromium.app/Contents/MacOS/Chromium", "Chromium"),
            ] {
                let p = PathBuf::from(path);
                if p.is_file() {
                    return Some((label.to_string(), p));
                }
            }
            None
        }
        #[cfg(windows)]
        {
            for var in ["LOCALAPPDATA", "ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
                if let Some(base) = std::env::var_os(var) {
                    let root = PathBuf::from(base);
                    for (rel, label) in [
                        ("Google\\Chrome\\Application\\chrome.exe", "Google Chrome"),
                        ("Microsoft\\Edge\\Application\\msedge.exe", "Microsoft Edge"),
                        ("BraveSoftware\\Brave-Browser\\Application\\brave.exe", "Brave"),
                        ("Chromium\\Application\\chrome.exe", "Chromium"),
                    ] {
                        let p = root.join(rel);
                        if p.is_file() {
                            return Some((label.to_string(), p));
                        }
                    }
                }
            }
            for root in [
                windows::Win32::System::Registry::HKEY_CURRENT_USER,
                windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
            ] {
                for (subkey, label) in [
                    (r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\chrome.exe", "Google Chrome"),
                    (r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\msedge.exe", "Microsoft Edge"),
                    (r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\brave.exe", "Brave"),
                ] {
                    if let Some(p) = query_registry_app_path(root, subkey)
                        && p.is_file()
                    {
                        return Some((label.to_string(), p));
                    }
                }
            }
            None
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let candidates = [
                ("google-chrome", "Google Chrome"),
                ("microsoft-edge", "Microsoft Edge"),
                ("chromium", "Chromium"),
                ("chromium-browser", "Chromium"),
                ("brave-browser", "Brave"),
            ];
            let path_env = std::env::var_os("PATH")?;
            for (bin, label) in candidates {
                for dir in std::env::split_paths(&path_env) {
                    let p = dir.join(bin);
                    if p.is_file() {
                        return Some((label.to_string(), p));
                    }
                }
            }
            None
        }
    }

    fn open_url_with_mode(local_port: u16, url_path: &str, mode: WebIdeOpenMode) -> Result<(String, &'static str), String> {
        let url = crate::links::localhost_url(local_port, url_path, false)?;
        if matches!(mode, WebIdeOpenMode::AppWindow)
            && let Some((_label, bin)) = detect_app_window_browser()
        {
            let spawn_res = std::process::Command::new(&bin)
                .arg(format!("--app={url}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            if spawn_res.is_ok() {
                return Ok((url, "app_window"));
            }
        }
        crate::links::open_localhost(local_port, url_path, false)?;
        Ok((url, "browser"))
    }

    async fn ensure_controller_proxy(
        state: &AppState,
        conn_id: u64,
        remote: &Arc<RemoteHost>,
        proxy_exit: ControllerProxyExit,
        external_proxy: Option<&str>,
    ) -> Result<u16, String> {
        let target = match proxy_exit {
            ControllerProxyExit::DirectExit => DIRECT_PROXY_TARGET.to_string(),
            ControllerProxyExit::ExternalProxy => normalize_external_proxy(external_proxy, state)?,
        };
        let mut stale_ids = Vec::new();
        {
            let mut map = state.reverses.lock().unwrap();
            map.retain(|_, (_, _, f)| !f.is_finished());
            for (id, (c, _, f)) in map.iter() {
                if *c == conn_id && f.proxy == Some(ProxyKind::Http) {
                    if f.target == target {
                        return Ok(f.remote_port);
                    }
                    stale_ids.push(*id);
                }
            }
        }
        for id in stale_ids {
            if let Some((old_conn, _, fwd)) = state.reverses.lock().unwrap().remove(&id) {
                drop(fwd);
                crate::release_if_unused(state, old_conn);
            }
        }

        let endpoint_id = remote.info.endpoint_id.clone();
        let forward = ReverseForward::start(remote.clone(), 0, target, Some(ProxyKind::Http))
            .await
            .map_err(|e| format!("{e:#}"))?;
        let remote_port = forward.remote_port;
        let id = state.next();
        state.reverses.lock().unwrap().insert(id, (conn_id, endpoint_id, forward));
        Ok(remote_port)
    }

    fn persist_license_accepted(state: &AppState) -> Result<(), String> {
        let s = {
            let mut guard = state.settings.lock().unwrap();
            if guard.web_ide_license_accepted {
                return Ok(());
            }
            guard.web_ide_license_accepted = true;
            guard.clone()
        };
        let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
        p2pcli_core::store::write_private(&crate::settings_path(&state.data_dir), &bytes)
            .map_err(|e| format!("保存设置失败：{e:#}"))
    }

    pub(crate) async fn status(
        state: State<'_, AppState>,
        conn_id: u64,
        data_mode: Option<WebIdeDataMode>,
    ) -> Result<WebIdeStatusView, String> {
        let remote = state.remote(conn_id)?;
        let license_accepted = state.settings.lock().unwrap().web_ide_license_accepted;
        let app_browser = detect_app_window_browser().map(|(label, _)| label);
        let configured_proxy = configured_proxy_addr(&state);
        let proxy_exit = active_proxy_exit(&state, conn_id);

        if !remote.supports_web_ide() {
            return Ok(WebIdeStatusView {
                supported_by_remote: false,
                license_accepted,
                app_window_available: app_browser.is_some(),
                app_window_browser: app_browser,
                configured_proxy,
                status: None,
                local_port: None,
                url: None,
                proxy_exit,
            });
        }

        let st = remote
            .web_ide_status(WebIdeBackendKind::VscodeServeWeb, data_mode.unwrap_or_default())
            .await
            .map_err(|e| format!("{e:#}"))?;

        let existing_local_port = if st.running {
            if remote.is_local() {
                st.port
            } else {
                st.port
                    .and_then(|rp| crate::forwards::find_local_port(&state, &remote.info.endpoint_id, rp))
            }
        } else {
            None
        };
        let url = match (existing_local_port, st.token.as_deref()) {
            (Some(lp), Some(tok)) => crate::links::localhost_url(lp, &build_web_ide_url_path(tok, None), false).ok(),
            _ => None,
        };

        Ok(WebIdeStatusView {
            supported_by_remote: true,
            license_accepted,
            app_window_available: app_browser.is_some(),
            app_window_browser: app_browser,
            configured_proxy,
            status: Some(st),
            local_port: existing_local_port,
            url,
            proxy_exit,
        })
    }

    pub(crate) async fn start(
        app: AppHandle,
        state: State<'_, AppState>,
        params: WebIdeStartParams,
    ) -> Result<WebIdeStartedView, String> {
        let remote = state.remote(params.conn_id)?;
        if !remote.supports_web_ide() {
            return Err("对方的 P2PCLI 版本较旧，不支持网页版 VS Code，请更新对方的 P2PCLI".into());
        }
        let already_accepted = state.settings.lock().unwrap().web_ide_license_accepted;
        if !params.accept_license && !already_accepted {
            return Err("请先阅读并同意微软 VS Code 许可协议".into());
        }
        if params.accept_license {
            persist_license_accepted(&state)?;
        }

        // 先查受控机状态：若本次启动需要通过主控机代理下载（ControllerProxy 且本地缓存缺失/要求强制更新）且走中继，提前要求确认
        let pre_status = remote
            .web_ide_status(WebIdeBackendKind::VscodeServeWeb, params.data_mode)
            .await
            .map_err(|e| format!("{e:#}"))?;
        if !pre_status.supported {
            return Err(pre_status
                .unsupported_reason
                .unwrap_or_else(|| "受控机系统暂不支持网页版 VS Code CLI".into()));
        }

        let effective_proxy_mode = if remote.is_local() && params.proxy_mode == WebIdeProxyMode::Auto {
            WebIdeProxyMode::Direct
        } else {
            params.proxy_mode
        };

        let reverse_proxy_port = if effective_proxy_mode == WebIdeProxyMode::ControllerProxy {
            if remote.is_local() {
                return Err("本机请使用直连模式打开网页版 VS Code".into());
            }
            let needs_download = params.force_update || !pre_status.cli_installed || !pre_status.server_cached;
            if needs_download && !params.allow_relay_download {
                let path = remote.wait_direct(p2pcli_core::path::DIRECT_WAIT).await;
                if !path.kind.is_direct() {
                    return Err("web_ide_relay_confirm".into());
                }
            }
            Some(
                ensure_controller_proxy(
                    &state,
                    params.conn_id,
                    &remote,
                    params.proxy_exit,
                    params.external_proxy.as_deref(),
                )
                .await?,
            )
        } else {
            None
        };

        let request = WebIdeStartRequest {
            backend: WebIdeBackendKind::VscodeServeWeb,
            data_mode: params.data_mode,
            proxy_mode: effective_proxy_mode,
            reverse_proxy_port,
            force_update: params.force_update,
            accept_license: true,
        };
        let mut session = remote.web_ide_start(request).await.map_err(|e| format!("{e:#}"))?;

        let ready = loop {
            match session.next().await.map_err(|e| format!("{e:#}"))? {
                WebIdeStartEvent::Progress(progress) => {
                    let _ = app.emit(
                        "web-ide-progress",
                        &WebIdeProgressEvent {
                            conn_id: params.conn_id,
                            endpoint_id: remote.info.endpoint_id.clone(),
                            progress: progress.clone(),
                        },
                    );
                    if progress.stage == WebIdeStage::NeedProxyFallback {
                        if remote.is_local() {
                            session.reply_proxy(WebIdeProxyMode::Direct, None).await.map_err(|e| format!("{e:#}"))?;
                            continue;
                        }
                        if !params.allow_relay_download {
                            let path = remote.wait_direct(p2pcli_core::path::DIRECT_WAIT).await;
                            if !path.kind.is_direct() {
                                let _ = session.abort("web_ide_relay_confirm").await;
                                return Err("web_ide_relay_confirm".into());
                            }
                        }
                        match ensure_controller_proxy(
                            &state,
                            params.conn_id,
                            &remote,
                            params.proxy_exit,
                            params.external_proxy.as_deref(),
                        )
                        .await
                        {
                            Ok(port) => {
                                session
                                    .reply_proxy(WebIdeProxyMode::ControllerProxy, Some(port))
                                    .await
                                    .map_err(|e| format!("{e:#}"))?;
                            }
                            Err(e) => {
                                let _ = session.abort(e.clone()).await;
                                return Err(e);
                            }
                        }
                    }
                }
                WebIdeStartEvent::Ready(info) => break info,
            }
        };

        let local_port = if remote.is_local() {
            ready.port
        } else {
            let preferred = preferred_port_for(&state.data_dir, &remote.info.endpoint_id);
            crate::forwards::ensure_forward(&app, &state, remote.clone(), ready.port, preferred).await?
        };
        let url_path = build_web_ide_url_path(&ready.token, params.folder.as_deref());
        let (url, opened_with) = open_url_with_mode(local_port, &url_path, params.open_mode)?;
        info!(
            endpoint_id = %remote.info.endpoint_id,
            local_port,
            remote_port = ready.port,
            reused = ready.reused,
            using_controller_proxy = ready.using_controller_proxy,
            opened_with,
            "已打开网页版 VS Code"
        );

        Ok(WebIdeStartedView {
            url,
            local_port,
            remote_port: ready.port,
            opened_with,
            reused: ready.reused,
            using_controller_proxy: ready.using_controller_proxy,
            proxy_mode: ready.proxy_mode,
            data_mode: ready.data_mode,
        })
    }

    pub(crate) async fn set_proxy(
        state: State<'_, AppState>,
        conn_id: u64,
        proxy_mode: WebIdeProxyMode,
        proxy_exit: ControllerProxyExit,
        external_proxy: Option<String>,
    ) -> Result<(WebIdeProxyMode, bool), String> {
        let remote = state.remote(conn_id)?;
        let reverse_proxy_port = if matches!(proxy_mode, WebIdeProxyMode::ControllerProxy) {
            if remote.is_local() {
                return Err("本机无需反向借网".into());
            }
            Some(ensure_controller_proxy(&state, conn_id, &remote, proxy_exit, external_proxy.as_deref()).await?)
        } else {
            None
        };
        let res = remote
            .web_ide_set_proxy(proxy_mode, reverse_proxy_port)
            .await
            .map_err(|e| format!("{e:#}"))?;
        if matches!(proxy_mode, WebIdeProxyMode::Direct) {
            let drop_ids: Vec<u64> = state
                .reverses
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, (c, _, f))| *c == conn_id && f.target == DIRECT_PROXY_TARGET)
                .map(|(id, _)| *id)
                .collect();
            for id in drop_ids {
                if let Some((old_conn, _, fwd)) = state.reverses.lock().unwrap().remove(&id) {
                    drop(fwd);
                    crate::release_if_unused(&state, old_conn);
                }
            }
        }
        Ok(res)
    }

    pub(crate) async fn stop(state: State<'_, AppState>, conn_id: u64) -> Result<(), String> {
        let remote = state.remote(conn_id)?;
        let st = remote
            .web_ide_status(WebIdeBackendKind::VscodeServeWeb, WebIdeDataMode::Reuse)
            .await
            .ok();
        remote.web_ide_stop().await.map_err(|e| format!("{e:#}"))?;

        if let Some(rp) = st.and_then(|s| s.port) {
            crate::forwards::remove_unsaved_for_remote_port(&state, &remote.info.endpoint_id, rp);
        }
        let rev_ids: Vec<u64> = state
            .reverses
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, (c, _, f))| *c == conn_id && f.target == DIRECT_PROXY_TARGET)
            .map(|(id, _)| *id)
            .collect();
        for id in rev_ids {
            if let Some((_, _, fwd)) = state.reverses.lock().unwrap().remove(&id) {
                drop(fwd);
            }
        }
        crate::forwards::release_device(&state, &remote.info.endpoint_id);
        crate::release_if_unused(&state, conn_id);
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn preferred_port_is_deterministic_and_persisted() {
            let dir = std::env::temp_dir().join(format!("p2pcli-webide-ports-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let p1 = preferred_port_for(&dir, "endpoint-abc");
            assert!((39100..=48999).contains(&p1));
            assert_eq!(preferred_port_for(&dir, "endpoint-abc"), p1);
            let map = load_port_map(&dir);
            assert_eq!(map.get("endpoint-abc"), Some(&p1));
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn browser_detector_returns_label_if_present() {
            if let Some((label, path)) = detect_app_window_browser() {
                assert!(!label.is_empty());
                assert!(path.is_file());
            }
        }

        #[test]
        fn cleans_windows_registry_app_path() {
            assert_eq!(
                clean_registry_exe_path("\"D:\\Program Files\\Google\\Chrome\\Application\\chrome.exe\"\0\0"),
                Some(PathBuf::from("D:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"))
            );
            assert_eq!(
                clean_registry_exe_path("  C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe \0"),
                Some(PathBuf::from("C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"))
            );
            assert_eq!(clean_registry_exe_path("\0\0  "), None);
            assert_eq!(clean_registry_exe_path("\"\""), None);
            assert_eq!(clean_registry_exe_path(""), None);
        }
    }
}

#[cfg(desktop)]
pub(crate) use desktop_impl::detect_app_window_browser;

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_ide_status(
    state: State<'_, AppState>,
    conn_id: u64,
    data_mode: Option<WebIdeDataMode>,
) -> Result<WebIdeStatusView, String> {
    desktop_impl::status(state, conn_id, data_mode).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_ide_status(
    _state: State<'_, AppState>,
    _conn_id: u64,
    _data_mode: Option<WebIdeDataMode>,
) -> Result<WebIdeStatusView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_ide_start(
    app: AppHandle,
    state: State<'_, AppState>,
    params: WebIdeStartParams,
) -> Result<WebIdeStartedView, String> {
    desktop_impl::start(app, state, params).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_ide_start(
    _app: AppHandle,
    _state: State<'_, AppState>,
    _params: WebIdeStartParams,
) -> Result<WebIdeStartedView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_ide_set_proxy(
    state: State<'_, AppState>,
    conn_id: u64,
    proxy_mode: WebIdeProxyMode,
    proxy_exit: Option<ControllerProxyExit>,
    external_proxy: Option<String>,
) -> Result<(WebIdeProxyMode, bool), String> {
    desktop_impl::set_proxy(
        state,
        conn_id,
        proxy_mode,
        proxy_exit.unwrap_or_default(),
        external_proxy,
    )
    .await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_ide_set_proxy(
    _state: State<'_, AppState>,
    _conn_id: u64,
    _proxy_mode: WebIdeProxyMode,
    _proxy_exit: Option<ControllerProxyExit>,
    _external_proxy: Option<String>,
) -> Result<(WebIdeProxyMode, bool), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_ide_stop(state: State<'_, AppState>, conn_id: u64) -> Result<(), String> {
    desktop_impl::stop(state, conn_id).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_ide_stop(_state: State<'_, AppState>, _conn_id: u64) -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[tauri::command]
pub(crate) fn web_ide_open_license(which: String) -> Result<(), String> {
    crate::links::open_microsoft_license(&which)
}
