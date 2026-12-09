//! 桌面端「远程网页窗口」：对方电脑上内置的 CDP 单标签页串流服务 + 确定性端口转发。
//! 默认用 P2PCLI 自己的窗口打开（和远程画面、编辑器窗口一样自己画标题栏），
//! 窗口里的界面在 app/src/components/webwindow/；窗口不直接连对方的服务，由这里代连、经 Channel 转发，
//! 这样不用放开 CSP，也不受对方服务的 Origin 检查限制（老版本的对方也能用）。
//! 也可以选「系统默认浏览器」，打开对方服务自带的网页。

use p2pcli_core::web_window::WebWindowStatus;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::AppState;

/// 主控端打开远程网页窗口的方式
#[cfg_attr(mobile, allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WebWindowOpenMode {
    /// P2PCLI 自己的窗口（自绘标题栏，界面跟软件一致）
    #[default]
    AppWindow,
    /// 系统默认浏览器打开对方服务自带的网页
    Browser,
}

#[derive(Serialize)]
pub(crate) struct WebWindowStatusView {
    pub(crate) supported_by_remote: bool,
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
    /// 窗口标题里显示的设备名
    #[serde(default)]
    pub(crate) device_name: Option<String>,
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

/// 窗口启动时取：自己是哪台设备的、本机转发端口
#[derive(Serialize)]
pub(crate) struct WebWindowBoot {
    pub(crate) endpoint_id: String,
    pub(crate) device_name: String,
    pub(crate) local_port: u16,
}

#[cfg(desktop)]
mod desktop_impl {
    use super::*;
    use std::collections::{BTreeMap, HashMap};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{LazyLock, Mutex};
    use std::time::Duration;

    use futures_util::{SinkExt, StreamExt};
    use p2pcli_core::web_window::{WebWindowStartRequest, stable_local_port};
    use tauri::ipc::{Channel, InvokeResponseBody};
    use tauri::{Emitter, Manager};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::Message;
    use tracing::{info, warn};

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

    /// 一台设备一个窗口：窗口标签 → 这台设备和本机转发端口
    struct NativeWindow {
        endpoint_id: String,
        device_name: String,
        local_port: u16,
    }

    static WINDOWS: LazyLock<Mutex<HashMap<String, NativeWindow>>> = LazyLock::new(Default::default);

    /// 窗口经这里连对方服务的 WebSocket：发给对方的文字从 tx 走，丢掉 tx 就关
    struct Socket {
        label: String,
        tx: mpsc::UnboundedSender<String>,
    }

    static SOCKETS: LazyLock<Mutex<HashMap<u64, Socket>>> = LazyLock::new(Default::default);
    static NEXT_SOCKET: AtomicU64 = AtomicU64::new(1);

    /// 送给窗口的每条消息前面加一个字节：0 文字，1 二进制，2 连接断了
    const TAG_TEXT: u8 = 0;
    const TAG_BINARY: u8 = 1;
    const TAG_CLOSED: u8 = 2;

    fn window_label(endpoint_id: &str) -> String {
        let id: String = endpoint_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(24).collect();
        format!("webwin-{id}")
    }

    fn window_port(label: &str) -> Result<u16, String> {
        WINDOWS
            .lock()
            .unwrap()
            .get(label)
            .map(|w| w.local_port)
            .ok_or_else(|| "这个远程网页窗口没有登记".to_string())
    }

    async fn open_native_window(app: &AppHandle, endpoint_id: &str, device_name: &str, local_port: u16) -> Result<(), String> {
        let label = window_label(endpoint_id);
        WINDOWS.lock().unwrap().insert(
            label.clone(),
            NativeWindow { endpoint_id: endpoint_id.to_string(), device_name: device_name.to_string(), local_port },
        );
        if let Some(window) = app.get_webview_window(&label) {
            // 已经开着：让它按新的端口、对方新打开的网页重连一次，然后叫到前面
            let _ = app.emit_to(label.as_str(), "web-window-reattached", ());
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            return Ok(());
        }
        let builder = tauri::WebviewWindowBuilder::new(app, &label, tauri::WebviewUrl::App("index.html?window=web".into()))
            .title(format!("{device_name} — 远程网页"))
            .inner_size(1280.0, 860.0)
            .min_inner_size(560.0, 400.0)
            .zoom_hotkeys_enabled(false);
        // 标题栏和远程画面、编辑器窗口一样自己画（工具栏就是标题栏），窗口按钮用系统原生的：
        // macOS 留着红绿灯，Windows 由 window-controls 插件画原生的最小化、最大化、关闭。高度和 styles.css 里一致
        #[cfg(target_os = "macos")]
        let builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true)
            .traffic_light_position(tauri::LogicalPosition::new(crate::TRAFFIC_LIGHTS.0, crate::TRAFFIC_LIGHTS.1));
        #[cfg(target_os = "windows")]
        let builder = {
            use tauri_plugin_window_controls::WindowControlsBuilderExt;
            builder.window_controls_height(44)
        };
        #[cfg(target_os = "windows")]
        let builder = match crate::portable_webview_dir() {
            Some(dir) => builder.data_directory(dir),
            None => builder,
        };
        let win = match builder.build() {
            Ok(w) => w,
            Err(e) => {
                WINDOWS.lock().unwrap().remove(&label);
                return Err(format!("打不开远程网页窗口：{e}"));
            }
        };
        // 关掉 WebView2 内置的浏览器热键（Ctrl+R / F5 / Ctrl+W 等），这些键要发给对方的网页
        #[cfg(target_os = "windows")]
        {
            let _ = win.with_webview(|wv| unsafe {
                use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Settings3;
                use windows_core::Interface;
                if let Ok(core) = wv.controller().CoreWebView2()
                    && let Ok(settings) = core.Settings()
                    && let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>()
                {
                    let _ = settings3.SetAreBrowserAcceleratorKeysEnabled(false);
                }
            });
        }
        #[cfg(not(target_os = "windows"))]
        let _ = win;
        Ok(())
    }

    /// 窗口关了：忘掉它，断开它的连接
    pub(crate) fn window_closed(label: &str) {
        if WINDOWS.lock().unwrap().remove(label).is_none() {
            return;
        }
        SOCKETS.lock().unwrap().retain(|_, s| s.label != label);
    }

    pub(crate) fn boot(window: &tauri::WebviewWindow) -> Result<WebWindowBoot, String> {
        let windows = WINDOWS.lock().unwrap();
        let w = windows.get(window.label()).ok_or("这个远程网页窗口没有登记")?;
        Ok(WebWindowBoot { endpoint_id: w.endpoint_id.clone(), device_name: w.device_name.clone(), local_port: w.local_port })
    }

    /// 转发断了（连接重连过、对方服务重启过）：按设备找现在的连接，重新拉起对方服务和转发
    async fn reattach(app: &AppHandle, state: &AppState, label: &str) -> Result<u16, String> {
        let endpoint_id = WINDOWS
            .lock()
            .unwrap()
            .get(label)
            .map(|w| w.endpoint_id.clone())
            .ok_or("这个远程网页窗口没有登记")?;
        let remote = state
            .remotes
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, r)| r.info.endpoint_id == endpoint_id && !r.is_closed())
            .max_by_key(|(id, _)| **id)
            .map(|(_, r)| r.clone())
            .ok_or("和这台设备的连接已断开，重新连接后再试")?;
        let ready = remote
            .web_window_start(WebWindowStartRequest { initial_url: None, cdp_port: None })
            .await
            .map_err(|e| format!("{e:#}"))?;
        let port = if remote.is_local() {
            ready.port
        } else {
            let preferred = preferred_port_for(&state.data_dir, &endpoint_id);
            crate::forwards::ensure_forward(app, state, remote.clone(), ready.port, preferred).await?
        };
        if let Some(w) = WINDOWS.lock().unwrap().get_mut(label) {
            w.local_port = port;
        }
        Ok(port)
    }

    type WsStream = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

    /// 不带 Origin 连对方服务（经本机转发端口），对方的 Host / Origin 检查都放行
    async fn connect_ws(port: u16, path: &str) -> Result<WsStream, String> {
        let url = format!("ws://127.0.0.1:{port}{path}");
        match tokio::time::timeout(Duration::from_secs(8), tokio_tungstenite::connect_async(url)).await {
            Ok(Ok((ws, _))) => Ok(ws),
            Ok(Err(e)) => Err(format!("连不上远程网页服务：{e}")),
            Err(_) => Err("连接远程网页服务超时".into()),
        }
    }

    fn tagged(tag: u8, bytes: &[u8]) -> InvokeResponseBody {
        let mut v = Vec::with_capacity(bytes.len() + 1);
        v.push(tag);
        v.extend_from_slice(bytes);
        InvokeResponseBody::Raw(v)
    }

    pub(crate) async fn ws_open(
        app: AppHandle,
        state: State<'_, AppState>,
        window: tauri::WebviewWindow,
        path: String,
        events: Channel<InvokeResponseBody>,
    ) -> Result<u64, String> {
        // 只代连对方服务的两条通道
        if path != "/ws" && !path.starts_with("/ws-ctrl?") {
            return Err("不支持的通道".into());
        }
        let label = window.label().to_string();
        let port = window_port(&label)?;
        let ws = match connect_ws(port, &path).await {
            Ok(ws) => ws,
            Err(first) => {
                // 控制通道跟着主通道走，只有主通道去重新拉起
                if path != "/ws" {
                    return Err(first);
                }
                let port = reattach(&app, &state, &label).await.map_err(|e| {
                    warn!(%first, error = %e, "远程网页窗口重新接上失败");
                    e
                })?;
                connect_ws(port, &path).await?
            }
        };
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let id = NEXT_SOCKET.fetch_add(1, Ordering::Relaxed);
        SOCKETS.lock().unwrap().insert(id, Socket { label, tx });
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::select! {
                    out = rx.recv() => match out {
                        Some(text) => {
                            if sink.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        None => {
                            let _ = sink.close().await;
                            break;
                        }
                    },
                    incoming = stream.next() => match incoming {
                        Some(Ok(Message::Binary(b))) => {
                            if events.send(tagged(TAG_BINARY, &b)).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Text(t))) => {
                            if events.send(tagged(TAG_TEXT, t.as_bytes())).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        Some(Ok(_)) => {}
                    },
                }
            }
            SOCKETS.lock().unwrap().remove(&id);
            let _ = events.send(InvokeResponseBody::Raw(vec![TAG_CLOSED]));
        });
        Ok(id)
    }

    pub(crate) fn ws_send(id: u64, text: String) -> Result<(), String> {
        let sockets = SOCKETS.lock().unwrap();
        let socket = sockets.get(&id).ok_or("连接已断开")?;
        socket.tx.send(text).map_err(|_| "连接已断开".to_string())
    }

    pub(crate) fn ws_close(id: u64) {
        SOCKETS.lock().unwrap().remove(&id);
    }

    /// 代发对方服务的几个 HTTP 接口（查状态、唤起浏览器授权、改用独立浏览器、把对方浏览器叫到前面）
    pub(crate) async fn http(window: tauri::WebviewWindow, method: String, path: String) -> Result<serde_json::Value, String> {
        let allowed = matches!(
            (method.as_str(), path.as_str()),
            ("GET", "/api/health") | ("POST", "/api/cdp/start" | "/api/cdp/use-managed" | "/api/window/wake")
        );
        if !allowed {
            return Err("不支持的请求".into());
        }
        let port = window_port(window.label())?;
        let fut = async {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| e.to_string())?;
            let req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            s.write_all(req.as_bytes()).await.map_err(|e| e.to_string())?;
            let mut buf = Vec::new();
            s.read_to_end(&mut buf).await.map_err(|e| e.to_string())?;
            Ok::<_, String>(buf)
        };
        // 改用独立浏览器要等对方把浏览器开起来，给足时间
        let buf = tokio::time::timeout(Duration::from_secs(45), fut)
            .await
            .map_err(|_| "远程网页服务没有响应".to_string())??;
        let body_at = buf.windows(4).position(|w| w == b"\r\n\r\n").map_or(buf.len(), |p| p + 4);
        let body = &buf[body_at..];
        Ok(serde_json::from_slice(body)
            .unwrap_or_else(|_| serde_json::json!({ "ok": false, "message": String::from_utf8_lossy(body).trim() })))
    }

    pub(crate) async fn status(state: State<'_, AppState>, conn_id: u64) -> Result<WebWindowStatusView, String> {
        let remote = state.remote(conn_id)?;

        if !remote.supports_web_window() {
            return Ok(WebWindowStatusView {
                supported_by_remote: false,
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
        if local_port == 0 {
            return Err("本地转发端口无效".into());
        }

        let url = crate::links::localhost_url(local_port, "/", false)?;
        let opened_with = match params.open_mode {
            WebWindowOpenMode::AppWindow => {
                let device_name = params
                    .device_name
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| remote.info.name.clone());
                open_native_window(&app, &remote.info.endpoint_id, &device_name, local_port).await?;
                "app_window"
            }
            WebWindowOpenMode::Browser => {
                crate::links::open_localhost(local_port, "/", false)?;
                "browser"
            }
        };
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

#[cfg(desktop)]
pub(crate) use desktop_impl::window_closed;

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn web_window_boot(window: tauri::WebviewWindow) -> Result<WebWindowBoot, String> {
    desktop_impl::boot(&window)
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn web_window_boot() -> Result<WebWindowBoot, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

/// 窗口经后端连对方服务的 WebSocket（path 是 /ws 或 /ws-ctrl?clientId=…），收到的消息从 events 送回
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_window_ws_open(
    app: AppHandle,
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    path: String,
    events: tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>,
) -> Result<u64, String> {
    desktop_impl::ws_open(app, state, window, path, events).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_window_ws_open(_path: String) -> Result<u64, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn web_window_ws_send(id: u64, text: String) -> Result<(), String> {
    desktop_impl::ws_send(id, text)
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn web_window_ws_send(_id: u64, _text: String) -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn web_window_ws_close(id: u64) {
    desktop_impl::ws_close(id);
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn web_window_ws_close(_id: u64) {}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn web_window_http(window: tauri::WebviewWindow, method: String, path: String) -> Result<serde_json::Value, String> {
    desktop_impl::http(window, method, path).await
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn web_window_http(_method: String, _path: String) -> Result<serde_json::Value, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}
