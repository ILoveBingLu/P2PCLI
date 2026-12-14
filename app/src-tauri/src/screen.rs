//! 远程画面：本机被看时的设置和同意，看别的设备时的窗口和收发。
//! 画面只走直连，中继只给终端用；抓屏、编解码都用硬件，见 p2pcli-screen 和 core 的 screen 模块。

use p2pcli_core::host::{BoxFuture, ScreenDecision, ScreenRequest};
use p2pcli_core::screen::{HostMsg, PrivacyBackground, PrivacyStyle, Quality, ScreenEvent, ScreenOpen, ScreenStarted, ViewerMsg};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

use std::sync::Arc;
use std::sync::atomic::Ordering;

use p2pcli_core::screen_clip::ViewerClip;

use crate::{AppState, UiDelegate, settings_path};

/// 画面窗口的标题栏高度，和主窗口、前端 .screen-toolbar 一致
#[cfg(target_os = "windows")]
const TITLEBAR_HEIGHT: u32 = 44;

/// 发给画面窗口的二进制消息：第一个字节是类型
const EV_JSON: u8 = 1;
const EV_FRAME: u8 = 2;
/// 一段解好的声音：[3, 0, 0, 0] + 48 kHz 立体声左右交错的 f32（小端）。前面补齐 4 字节，页面那边直接当 Float32Array 用
const EV_AUDIO: u8 = 3;

// ---------------------------------------------------------------- 本机被看

/// 谁能让本机盖上隐私屏
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PrivacyAllow {
    /// 只有受信设备（一般是自己的另一台电脑）
    #[default]
    Trusted,
    /// 能操作本机的都能开（没配对过的设备要先在弹窗里点允许）
    All,
    Off,
}

/// 隐私屏的设置：谁能开、盖上时显示什么
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct PrivacySettings {
    #[serde(default)]
    pub allow: PrivacyAllow,
    /// 背景："black"、"preset0" ~ "preset10"（内置主题）、"image"（自己选的图片，存在数据目录里）
    #[serde(default)]
    pub background: String,
    /// 不显示时钟；默认显示
    #[serde(default)]
    pub clock_off: bool,
    /// 自己写的那行字；空就用默认的（写着谁在操作）
    #[serde(default)]
    pub message: String,
    /// 关闭本机显示：本机屏幕整个变黑（macOS、Windows 支持）
    #[serde(default)]
    pub blackout: bool,
}

/// 自己选的隐私屏图片拷到这里（格式按内容认，不看扩展名）
fn privacy_image_path(state: &AppState) -> std::path::PathBuf {
    state.data_dir.join("privacy-background")
}

/// 按设置拼出隐私屏的样式；viewer 是在看的设备的名字，默认那行字里用
pub(crate) fn privacy_style(state: &AppState, viewer: &str) -> PrivacyStyle {
    let p = state.settings.lock().unwrap().screen_privacy.clone();
    let image = privacy_image_path(state);
    let background = match p.background.as_str() {
        "image" if image.is_file() => PrivacyBackground::Image { path: image },
        s => match s.strip_prefix("preset").and_then(|n| n.parse::<u8>().ok()) {
            Some(index) => PrivacyBackground::Preset { index: index.min(p2pcli_core::screen::PRIVACY_PRESETS - 1) },
            None => PrivacyBackground::Black,
        },
    };
    let message = match p.message.trim() {
        "" => p2pcli_core::screen::privacy_message(viewer),
        m => m.to_string(),
    };
    PrivacyStyle { background, clock: !p.clock_off, message, blackout: p.blackout && privacy_blackout_supported() }
}

impl UiDelegate {
    pub(crate) fn approve_screen_request(&self, req: ScreenRequest) -> BoxFuture<ScreenDecision> {
        let deny = ScreenDecision { allow: false, control: false, privacy: false };
        let Some(state) = self.app.try_state::<AppState>() else {
            return Box::pin(async move { deny });
        };
        let (off, view_only, privacy) = {
            let s = state.settings.lock().unwrap();
            (s.screen_off, s.screen_view_only, s.screen_privacy.allow)
        };
        if off {
            info!("别的设备要看本机画面，设置里关掉了，直接拒绝");
            return Box::pin(async move { deny });
        }
        // 受信设备（一般是自己的另一台电脑）直接放行，界面上照样亮“正在被查看”
        if req.trusted {
            return Box::pin(async move { ScreenDecision { allow: true, control: !view_only, privacy: privacy != PrivacyAllow::Off } });
        }
        // 输对配对密码连进来的：密码就是主人的许可，不再弹窗；隐私屏还是按“所有设备”那一档
        if req.by_password {
            return Box::pin(async move { ScreenDecision { allow: true, control: !view_only, privacy: privacy == PrivacyAllow::All } });
        }
        let (tx, rx) = oneshot::channel();
        self.pending_screens.lock().unwrap().insert(req.id, tx);
        crate::show_main(&self.app);
        #[cfg(desktop)]
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
        }
        let _ = self
            .app
            .notification()
            .builder()
            .title(format!("{} 想查看本机画面", req.name))
            .body("回到 P2PCLI 选择允许或拒绝")
            .show();
        let _ = self.app.emit("screen-request", ScreenRequestView { req, view_only });
        Box::pin(async move {
            let decision = rx.await.unwrap_or(deny);
            ScreenDecision { allow: decision.allow, control: decision.control && !view_only, privacy: privacy == PrivacyAllow::All }
        })
    }
}

#[derive(Serialize, Clone)]
struct ScreenRequestView {
    #[serde(flatten)]
    req: ScreenRequest,
    /// 设置里只允许看：弹窗里不给“允许操作”
    view_only: bool,
}

#[tauri::command]
pub(crate) fn respond_screen(state: State<'_, AppState>, id: u64, allow: bool, control: bool) {
    if let Some(tx) = state.delegate.pending_screens.lock().unwrap().remove(&id) {
        let _ = tx.send(ScreenDecision { allow, control, privacy: false });
    }
}

/// 停止别人看本机画面；id 不写就全停
#[tauri::command]
pub(crate) fn stop_screen_share(state: State<'_, AppState>, id: Option<u64>) {
    state.node().host.stop_screen(id);
}

const DEFAULT_CLIP_HDROP_MAX_MB: u32 = 100;
const MAX_CLIP_HDROP_MAX_MB: u32 = 512;

#[cfg(desktop)]
pub(crate) fn apply_win_clip_config(s: &crate::Settings) {
    let mb = s
        .screen_clip_hdrop_max_mb
        .unwrap_or(DEFAULT_CLIP_HDROP_MAX_MB)
        .clamp(1, MAX_CLIP_HDROP_MAX_MB);
    p2pcli_screen::set_win_clip_hdrop_config(p2pcli_screen::WinClipHdropConfig::from_settings(
        !s.screen_clip_hdrop_off,
        mb,
    ));
}

#[derive(Serialize)]
pub(crate) struct ScreenSettingsView {
    /// 这个系统能不能让别人看画面
    supported: bool,
    enabled: bool,
    view_only: bool,
    /// 这个系统能不能开隐私屏
    privacy_supported: bool,
    /// 这个系统能不能开增强隐私屏（本机屏幕整个变黑）
    privacy_blackout_supported: bool,
    privacy: PrivacySettings,
    /// 选过自己的图片
    privacy_has_image: bool,
    /// macOS 的录屏、辅助功能权限
    capture_permission: bool,
    control_permission: bool,
    /// 录屏是这次打开以后才允许的：要重开 P2PCLI 才生效
    capture_needs_restart: bool,
    /// 用户在第一次打开时的权限引导里点过“以后再说”或“完成”，不再自动弹
    guide_done: bool,
    /// 是否支持 Windows 远程剪贴板 CF_HDROP 实体文件落地兼容（仅 Windows 显示开关）
    clip_hdrop_supported: bool,
    clip_hdrop_enabled: bool,
    clip_hdrop_max_mb: u32,
    /// 远控结束/断线超时后自动锁定本机屏幕（仅桌面端支持）
    disconnect_lock_supported: bool,
    disconnect_lock_enabled: bool,
    disconnect_lock_delay_secs: u32,
    /// 多台设备远控画面默认合并到单窗口分页（支持 Ctrl+Tab 切换与拖出拆分）
    single_window_tabs: bool,
    /// 配对过的设备能在首页卡片上看到本机壁纸
    wallpaper_share: bool,
}

#[cfg(desktop)]
fn disconnect_lock_supported() -> bool {
    p2pcli_screen::backend().is_some_and(|b| b.lock_screen_supported())
}

#[cfg(mobile)]
fn disconnect_lock_supported() -> bool {
    false
}

/// 打开 P2PCLI 时有没有录屏权限。录屏权限要重开才生效，拿它判断现在是不是该提示重开
#[cfg(desktop)]
static CAPTURE_AT_LAUNCH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// 本机能不能被看画面，和系统给没给录屏、辅助功能权限。手机只当连接的一方，没有这些
#[cfg(desktop)]
fn platform() -> (bool, bool, bool) {
    let perms = p2pcli_screen::permissions();
    (p2pcli_screen::backend().is_some(), perms.capture, perms.control)
}

#[cfg(mobile)]
fn platform() -> (bool, bool, bool) {
    (false, false, false)
}

fn screen_settings_view(state: &AppState) -> ScreenSettingsView {
    let s = state.settings.lock().unwrap();
    let (supported, capture_permission, control_permission) = platform();
    #[cfg(desktop)]
    let capture_needs_restart = capture_permission && !*CAPTURE_AT_LAUNCH.get_or_init(|| capture_permission);
    #[cfg(mobile)]
    let capture_needs_restart = false;
    ScreenSettingsView {
        supported,
        enabled: !s.screen_off,
        view_only: s.screen_view_only,
        privacy_supported: privacy_supported(),
        privacy_blackout_supported: privacy_blackout_supported(),
        privacy: s.screen_privacy.clone(),
        privacy_has_image: privacy_image_path(state).is_file(),
        capture_permission,
        control_permission,
        capture_needs_restart,
        guide_done: s.screen_guide_done,
        clip_hdrop_supported: cfg!(target_os = "windows"),
        clip_hdrop_enabled: !s.screen_clip_hdrop_off,
        clip_hdrop_max_mb: s
            .screen_clip_hdrop_max_mb
            .unwrap_or(DEFAULT_CLIP_HDROP_MAX_MB)
            .clamp(1, MAX_CLIP_HDROP_MAX_MB),
        disconnect_lock_supported: disconnect_lock_supported(),
        disconnect_lock_enabled: s.screen_disconnect_lock.enabled,
        disconnect_lock_delay_secs: s.screen_disconnect_lock.normalized().delay_secs,
        single_window_tabs: !s.screen_single_window_off,
        wallpaper_share: !s.wallpaper_share_off,
    }
}

#[tauri::command]
pub(crate) fn screen_settings(state: State<'_, AppState>) -> ScreenSettingsView {
    screen_settings_view(&state)
}

#[tauri::command]
pub(crate) async fn set_screen_settings(state: State<'_, AppState>, enabled: bool, view_only: bool) -> Result<ScreenSettingsView, String> {
    let _gate = state.config_gate.lock().await;
    let s = {
        let mut s = state.settings.lock().unwrap().clone();
        s.screen_off = !enabled;
        s.screen_view_only = view_only;
        s
    };
    let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    p2pcli_core::store::write_private(&settings_path(&state.data_dir), &bytes).map_err(|e| format!("保存设置失败：{e:#}"))?;
    *state.settings.lock().unwrap() = s;
    let host = state.node().host.clone();
    if !enabled {
        host.stop_screen(None);
    } else if view_only {
        // 改成只许看：正在操作的立刻断开，要再看得重新打开（这回只给看）
        for v in host.screen_viewers().into_iter().filter(|v| v.control) {
            host.stop_screen(Some(v.id));
        }
    }
    Ok(screen_settings_view(&state))
}

/// 改 Windows 远程剪贴板粘贴兼容策略（CF_HDROP 小文件落地开关和上限）
#[tauri::command]
pub(crate) async fn set_screen_clip_settings(state: State<'_, AppState>, enabled: bool, max_mb: u32) -> Result<ScreenSettingsView, String> {
    let _gate = state.config_gate.lock().await;
    let clamped = max_mb.clamp(1, MAX_CLIP_HDROP_MAX_MB);
    let mut s = state.settings.lock().unwrap().clone();
    s.screen_clip_hdrop_off = !enabled;
    s.screen_clip_hdrop_max_mb = Some(clamped);
    #[cfg(desktop)]
    let applied = s.clone();
    save_settings(&state, s)?;
    #[cfg(desktop)]
    apply_win_clip_config(&applied);
    Ok(screen_settings_view(&state))
}

/// 改远控结束/断线超时后自动锁定本机屏幕开关与延迟
#[tauri::command]
pub(crate) async fn set_screen_disconnect_lock(
    state: State<'_, AppState>,
    enabled: bool,
    delay_secs: u32,
) -> Result<ScreenSettingsView, String> {
    let _gate = state.config_gate.lock().await;
    let cfg = p2pcli_core::screen::DisconnectLockConfig {
        enabled,
        delay_secs,
    }
    .normalized();
    let mut s = state.settings.lock().unwrap().clone();
    s.screen_disconnect_lock = cfg;
    save_settings(&state, s)?;
    state.node().host.set_disconnect_lock(cfg);
    Ok(screen_settings_view(&state))
}

#[tauri::command]
pub(crate) async fn screen_set_wallpaper_share(state: State<'_, AppState>, enabled: bool) -> Result<ScreenSettingsView, String> {
    let _gate = state.config_gate.lock().await;
    let mut s = state.settings.lock().unwrap().clone();
    s.wallpaper_share_off = !enabled;
    save_settings(&state, s)?;
    Ok(screen_settings_view(&state))
}

#[tauri::command]
pub(crate) async fn screen_set_tabbed_mode(state: State<'_, AppState>, enabled: bool) -> Result<ScreenSettingsView, String> {
    let _gate = state.config_gate.lock().await;
    let mut s = state.settings.lock().unwrap().clone();
    s.screen_single_window_off = !enabled;
    save_settings(&state, s)?;
    Ok(screen_settings_view(&state))
}

#[cfg(desktop)]
fn privacy_supported() -> bool {
    p2pcli_screen::backend().is_some_and(|b| b.privacy_supported())
}

#[cfg(mobile)]
fn privacy_supported() -> bool {
    false
}

#[cfg(desktop)]
fn privacy_blackout_supported() -> bool {
    p2pcli_screen::backend().is_some_and(|b| b.privacy_blackout_supported())
}

#[cfg(mobile)]
fn privacy_blackout_supported() -> bool {
    false
}

/// 保存设置（拿着 config_gate 调）
fn save_settings(state: &AppState, s: crate::Settings) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    p2pcli_core::store::write_private(&settings_path(&state.data_dir), &bytes).map_err(|e| format!("保存设置失败：{e:#}"))?;
    *state.settings.lock().unwrap() = s;
    Ok(())
}

/// 改隐私屏设置：谁能开、背景、要不要时钟、那行字
#[tauri::command]
pub(crate) async fn set_screen_privacy(state: State<'_, AppState>, privacy: PrivacySettings) -> Result<ScreenSettingsView, String> {
    let _gate = state.config_gate.lock().await;
    let mut s = state.settings.lock().unwrap().clone();
    let mut privacy = privacy;
    privacy.message = privacy.message.trim().chars().take(200).collect();
    s.screen_privacy = privacy;
    save_settings(&state, s)?;
    Ok(screen_settings_view(&state))
}

/// 选一张图片当隐私屏背景：拷进数据目录（原图挪走、删掉都不影响），背景换成它。没选就是 None
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn screen_privacy_pick_image(app: AppHandle, state: State<'_, AppState>) -> Result<Option<ScreenSettingsView>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .set_title("选一张图片当隐私屏背景")
        .add_filter("图片", &["png", "jpg", "jpeg", "bmp", "webp", "gif"])
        .pick_file(move |picked| {
            let _ = tx.send(picked);
        });
    let Some(picked) = rx.await.map_err(|e| e.to_string())? else { return Ok(None) };
    let src = picked.into_path().map_err(|e| e.to_string())?;
    let size = tokio::fs::metadata(&src).await.map_err(|e| format!("读不了这张图片：{e}"))?.len();
    if size > 50 * 1024 * 1024 {
        return Err("图片太大了（超过 50 MB），换一张小一点的".into());
    }
    let check = src.clone();
    tokio::task::spawn_blocking(move || p2pcli_screen::check_privacy_image(&check))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))?;
    let dest = privacy_image_path(&state);
    tokio::fs::copy(&src, &dest).await.map_err(|e| format!("图片存不下来：{e}"))?;
    let _gate = state.config_gate.lock().await;
    let mut s = state.settings.lock().unwrap().clone();
    s.screen_privacy.background = "image".into();
    save_settings(&state, s)?;
    Ok(Some(screen_settings_view(&state)))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn screen_privacy_pick_image() -> Result<Option<ScreenSettingsView>, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

/// 隐私屏背景的小样（PNG 的 data URL）：内置主题按顺序，再加自己选的图片（没选是空）
#[derive(Serialize)]
pub(crate) struct PrivacyThumbnails {
    presets: Vec<String>,
    image: Option<String>,
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn screen_privacy_thumbnails(state: State<'_, AppState>) -> Result<PrivacyThumbnails, String> {
    let image = privacy_image_path(&state);
    tokio::task::spawn_blocking(move || {
        let url = |bg: &PrivacyBackground| p2pcli_screen::privacy_thumbnail(bg, 240, 135).ok();
        let presets = (0..p2pcli_core::screen::PRIVACY_PRESETS).filter_map(|index| url(&PrivacyBackground::Preset { index })).collect();
        let image = image.is_file().then(|| url(&PrivacyBackground::Image { path: image })).flatten();
        PrivacyThumbnails { presets, image }
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn screen_privacy_thumbnails() -> Result<PrivacyThumbnails, String> {
    Ok(PrivacyThumbnails { presets: Vec::new(), image: None })
}

/// 预览隐私屏：按现在的设置在本机盖 5 秒（不拦键鼠），自己看看效果
#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn screen_privacy_preview(state: State<'_, AppState>) -> Result<(), String> {
    let backend = p2pcli_screen::backend().ok_or("这台电脑不支持隐私屏")?;
    let style = privacy_style(&state, "某台设备");
    let guard = tokio::task::spawn_blocking(move || backend.start_privacy(&style, false))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))?;
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        drop(guard);
    });
    Ok(())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn screen_privacy_preview() -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

/// 弹系统的授权提示（macOS）：capture 为真是录屏，否则是辅助功能
#[tauri::command]
pub(crate) fn screen_request_permission(state: State<'_, AppState>, capture: bool) -> ScreenSettingsView {
    #[cfg(desktop)]
    p2pcli_screen::request_permission(capture);
    #[cfg(mobile)]
    let _ = capture;
    screen_settings_view(&state)
}

/// 直接打开系统设置里录屏或辅助功能那一页（macOS）：系统的授权提示只弹一次，被关掉以后从这里去
#[tauri::command]
pub(crate) fn screen_open_permission_settings(capture: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let pane = if capture { "Privacy_ScreenCapture" } else { "Privacy_Accessibility" };
        return std::process::Command::new("open")
            .arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}"))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开系统设置失败：{e}"));
    }
    #[allow(unreachable_code)]
    {
        let _ = capture;
        Err("只有 macOS 要在系统设置里授权".into())
    }
}

/// 第一次打开时的权限引导：点过“以后再说”或“完成”就记下来，不再自动弹
#[tauri::command]
pub(crate) async fn screen_guide_done(state: State<'_, AppState>) -> Result<(), String> {
    let _gate = state.config_gate.lock().await;
    let s = {
        let mut s = state.settings.lock().unwrap().clone();
        s.screen_guide_done = true;
        s
    };
    let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    p2pcli_core::store::write_private(&settings_path(&state.data_dir), &bytes).map_err(|e| format!("保存设置失败：{e:#}"))?;
    *state.settings.lock().unwrap() = s;
    Ok(())
}

// ---------------------------------------------------------------- 看别的设备

/// 对方支不支持远程画面（新版本、macOS 或 Windows）
#[tauri::command]
pub(crate) fn remote_supports_screen(state: State<'_, AppState>, conn_id: u64) -> bool {
    state.remote(conn_id).map(|r| r.supports_screen()).unwrap_or(false)
}

#[cfg(desktop)]
pub(crate) const SCREEN_HUB_LABEL: &str = "screen-hub";
#[cfg(desktop)]
const SCREEN_HUB_BOUNDS_KEY: &str = "__hub__";
#[cfg(desktop)]
const PIP_MIN_WIDTH: f64 = 240.0;
#[cfg(desktop)]
const PIP_MIN_HEIGHT: f64 = 150.0;
#[cfg(desktop)]
const PIP_OPACITY_MIN: f64 = 0.35;
#[cfg(desktop)]
const PIP_OPACITY_MAX: f64 = 1.0;
#[cfg(desktop)]
const PIP_DEFAULT_OPACITY: f64 = 0.92;
#[cfg(desktop)]
const PIP_MARGIN: f64 = 20.0;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(mobile, allow(dead_code))]
pub(crate) struct ScreenTabEntry {
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(mobile, allow(dead_code))]
pub(crate) struct ScreenWindowStateView {
    pub window_label: String,
    pub is_hub: bool,
    pub tabs: Vec<ScreenTabEntry>,
    pub active_endpoint_id: String,
    pub pip: bool,
    pub pip_opacity: f64,
    pub native_opacity_supported: bool,
}

pub(crate) struct ScreenWindow {
    endpoint_id: String,
    device_name: String,
    platform: String,
    display: Option<String>,
    display_name: Option<String>,
    #[cfg_attr(mobile, allow(dead_code))]
    fullscreen: bool,
    #[cfg_attr(mobile, allow(dead_code))]
    is_hub: bool,
    #[cfg_attr(mobile, allow(dead_code))]
    tabs: Vec<ScreenTabEntry>,
    #[cfg_attr(mobile, allow(dead_code))]
    active_endpoint_id: String,
    #[cfg_attr(mobile, allow(dead_code))]
    pip: bool,
    #[cfg_attr(mobile, allow(dead_code))]
    pip_opacity: f64,
    #[cfg(desktop)]
    pre_pip_bounds: Option<WindowBounds>,
}

#[cfg(desktop)]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct WindowBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub maximized: bool,
}

#[cfg(desktop)]
#[derive(Default)]
struct BoundsInner {
    map: std::collections::HashMap<String, WindowBounds>,
    last_flush: Option<std::time::Instant>,
    dirty: bool,
}

/// 桌面端按设备（含多屏分窗 key）记住远程画面窗口尺寸与位置，关闭或限频落盘
#[cfg(desktop)]
pub(crate) struct ScreenBoundsStore {
    path: std::path::PathBuf,
    inner: std::sync::Mutex<BoundsInner>,
}

#[cfg(desktop)]
impl ScreenBoundsStore {
    fn key(endpoint_id: &str, display: Option<&str>) -> String {
        match display.map(str::trim).filter(|d| !d.is_empty()) {
            None => endpoint_id.to_string(),
            Some(d) => format!("{endpoint_id}::{d}"),
        }
    }

    pub(crate) fn load(data_dir: &std::path::Path) -> Self {
        let path = data_dir.join("screen_window_bounds.json");
        let map = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            path,
            inner: std::sync::Mutex::new(BoundsInner {
                map,
                last_flush: None,
                dirty: false,
            }),
        }
    }

    pub(crate) fn get(&self, endpoint_id: &str, display: Option<&str>) -> Option<WindowBounds> {
        let key = Self::key(endpoint_id, display);
        self.inner.lock().unwrap().map.get(&key).copied()
    }

    pub(crate) fn record(&self, endpoint_id: &str, display: Option<&str>, bounds: WindowBounds, force_flush: bool) {
        if !bounds.x.is_finite()
            || !bounds.y.is_finite()
            || !bounds.width.is_finite()
            || !bounds.height.is_finite()
            || bounds.width < 480.0
            || bounds.height < 320.0
            || bounds.width > 16_384.0
            || bounds.height > 16_384.0
        {
            return;
        }
        let key = Self::key(endpoint_id, display);
        let write_bytes = {
            let mut inner = self.inner.lock().unwrap();
            let changed = inner.map.get(&key).copied() != Some(bounds);
            if changed {
                inner.map.insert(key, bounds);
                inner.dirty = true;
            }
            let due = force_flush
                || inner
                    .last_flush
                    .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(450));
            if inner.dirty && due {
                inner.dirty = false;
                inner.last_flush = Some(std::time::Instant::now());
                serde_json::to_vec_pretty(&inner.map).ok()
            } else {
                None
            }
        };
        if let Some(bytes) = write_bytes
            && let Err(e) = p2pcli_core::store::write_private(&self.path, &bytes)
        {
            debug!("保存远程画面窗口几何位置失败：{e:#}");
        }
    }

    pub(crate) fn flush_if_dirty(&self) {
        let write_bytes = {
            let mut inner = self.inner.lock().unwrap();
            if !inner.dirty {
                return;
            }
            inner.dirty = false;
            inner.last_flush = Some(std::time::Instant::now());
            serde_json::to_vec_pretty(&inner.map).ok()
        };
        if let Some(bytes) = write_bytes
            && let Err(e) = p2pcli_core::store::write_private(&self.path, &bytes)
        {
            debug!("冲刷远程画面窗口几何位置失败：{e:#}");
        }
    }
}

#[cfg(desktop)]
fn bounds_on_screen(app: &AppHandle, b: WindowBounds) -> bool {
    if !b.x.is_finite() || !b.y.is_finite() || !b.width.is_finite() || !b.height.is_finite() {
        return false;
    }
    if b.width < 480.0 || b.height < 320.0 {
        return false;
    }
    let Ok(monitors) = app.available_monitors() else {
        return false;
    };
    let (left, top, right, bottom) = (b.x, b.y, b.x + b.width, b.y + b.height);
    monitors.into_iter().any(|m| {
        let scale = m.scale_factor().max(0.5);
        let mp = m.position().to_logical::<f64>(scale);
        let ms = m.size().to_logical::<f64>(scale);
        let m_left = mp.x;
        let m_top = mp.y;
        let m_right = m_left + ms.width;
        let m_bottom = m_top + ms.height;
        let overlap_w = right.min(m_right) - left.max(m_left);
        let overlap_h = bottom.min(m_bottom) - top.max(m_top);
        overlap_w >= 120.0 && overlap_h >= 120.0
    })
}

#[cfg(desktop)]
pub(crate) fn window_bounds_changed(state: &AppState, window: &tauri::Window, force_flush: bool) {
    let label = window.label();
    let (bounds_ep, display, fullscreen, pip) = {
        let wins = state.screen_windows.lock().unwrap();
        let Some(w) = wins.get(label) else { return };
        let key_ep = if w.is_hub { SCREEN_HUB_BOUNDS_KEY.to_string() } else { w.endpoint_id.clone() };
        (key_ep, w.display.clone(), w.fullscreen, w.pip)
    };
    // 画中画缩小到角落时不覆盖正常远程画面保存的尺寸与位置
    if pip || fullscreen || window.is_fullscreen().unwrap_or(false) || window.is_minimized().unwrap_or(false) {
        return;
    }
    let maximized = window.is_maximized().unwrap_or(false);
    if maximized {
        if let Some(mut prev) = state.screen_bounds.get(&bounds_ep, display.as_deref()) {
            prev.maximized = true;
            state.screen_bounds.record(&bounds_ep, display.as_deref(), prev, force_flush);
        }
        return;
    }
    let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
    let Ok(pos) = window.outer_position() else { return };
    let Ok(size) = window.inner_size() else { return };
    let lp = pos.to_logical::<f64>(scale);
    let ls = size.to_logical::<f64>(scale);
    let bounds = WindowBounds {
        x: lp.x,
        y: lp.y,
        width: ls.width,
        height: ls.height,
        maximized: false,
    };
    state.screen_bounds.record(&bounds_ep, display.as_deref(), bounds, force_flush);
}

#[derive(Serialize)]
pub(crate) struct ScreenWindowInfo {
    endpoint_id: String,
    device_name: String,
    /// 对方的系统：两边不一样时对调 ⌘ 和 Ctrl
    platform: String,
    /// 若从多屏分窗打开，指定初始锁定的显示器编号与名称
    display: Option<String>,
    display_name: Option<String>,
    window_label: String,
    is_hub: bool,
    single_window_tabs: bool,
}

#[cfg(desktop)]
fn fnv1a_32(input: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for b in input.as_bytes() {
        hash ^= u32::from(*b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

#[cfg(desktop)]
fn screen_label(endpoint_id: &str, display: Option<&str>) -> String {
    let id: String = endpoint_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(24).collect();
    match display.map(str::trim).filter(|d| !d.is_empty()) {
        None => format!("screen-{id}"),
        Some(d) => format!("screen-{id}-d-{:08x}", fnv1a_32(d)),
    }
}

#[cfg(desktop)]
fn native_opacity_supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

#[cfg(desktop)]
fn state_view(label: &str, w: &ScreenWindow) -> ScreenWindowStateView {
    ScreenWindowStateView {
        window_label: label.to_string(),
        is_hub: w.is_hub,
        tabs: w.tabs.clone(),
        active_endpoint_id: w.active_endpoint_id.clone(),
        pip: w.pip,
        pip_opacity: w.pip_opacity,
        native_opacity_supported: native_opacity_supported(),
    }
}

#[cfg(desktop)]
fn emit_tabs_state(window: &tauri::WebviewWindow, view: &ScreenWindowStateView) {
    let _ = window.emit("screen-tabs-updated", view);
}

#[cfg(desktop)]
fn apply_window_opacity(window: &tauri::WebviewWindow, alpha: f64) {
    let clamped = alpha.clamp(PIP_OPACITY_MIN, PIP_OPACITY_MAX);
    #[cfg(target_os = "macos")]
    {
        if let Ok(ptr) = window.ns_window() {
            let ns_win_ptr = ptr as usize;
            let _ = window.run_on_main_thread(move || {
                use objc2_app_kit::NSWindow;
                if ns_win_ptr != 0 {
                    // SAFETY: `ns_win_ptr` comes from Tauri's `WebviewWindow::ns_window()` on the main thread.
                    unsafe { &*(ns_win_ptr as *const NSWindow) }.setAlphaValue(clamped);
                }
            });
        }
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            #[cfg(target_pointer_width = "64")]
            fn GetWindowLongPtrW(h_wnd: isize, n_index: i32) -> isize;
            #[cfg(target_pointer_width = "64")]
            fn SetWindowLongPtrW(h_wnd: isize, n_index: i32, dw_new_long: isize) -> isize;
            #[cfg(not(target_pointer_width = "64"))]
            fn GetWindowLongW(h_wnd: isize, n_index: i32) -> i32;
            #[cfg(not(target_pointer_width = "64"))]
            fn SetWindowLongW(h_wnd: isize, n_index: i32, dw_new_long: i32) -> i32;
            fn SetLayeredWindowAttributes(hwnd: isize, cr_key: u32, b_alpha: u8, dw_flags: u32) -> i32;
        }
        #[cfg(target_pointer_width = "64")]
        unsafe fn get_ex_style(hwnd: isize, index: i32) -> isize {
            unsafe { GetWindowLongPtrW(hwnd, index) }
        }
        #[cfg(target_pointer_width = "64")]
        unsafe fn set_ex_style(hwnd: isize, index: i32, value: isize) -> isize {
            unsafe { SetWindowLongPtrW(hwnd, index, value) }
        }
        #[cfg(not(target_pointer_width = "64"))]
        unsafe fn get_ex_style(hwnd: isize, index: i32) -> isize {
            unsafe { GetWindowLongW(hwnd, index) as isize }
        }
        #[cfg(not(target_pointer_width = "64"))]
        unsafe fn set_ex_style(hwnd: isize, index: i32, value: isize) -> isize {
            unsafe { SetWindowLongW(hwnd, index, value as i32) as isize }
        }
        const GWL_EXSTYLE: i32 = -20;
        const WS_EX_LAYERED: isize = 0x0008_0000;
        const LWA_ALPHA: u32 = 0x0000_0002;
        if let Ok(hwnd) = window.hwnd() {
            let raw = hwnd.0 as isize;
            let byte = (clamped * 255.0).round().clamp(1.0, 255.0) as u8;
            unsafe {
                let style = get_ex_style(raw, GWL_EXSTYLE);
                if clamped >= 0.999 {
                    SetLayeredWindowAttributes(raw, 0, 255, LWA_ALPHA);
                    if (style & WS_EX_LAYERED) != 0 {
                        set_ex_style(raw, GWL_EXSTYLE, style & !WS_EX_LAYERED);
                    }
                } else {
                    if (style & WS_EX_LAYERED) == 0 {
                        set_ex_style(raw, GWL_EXSTYLE, style | WS_EX_LAYERED);
                    }
                    SetLayeredWindowAttributes(raw, 0, byte, LWA_ALPHA);
                }
            }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (window, clamped);
}

#[cfg(desktop)]
fn clamp_pos_to_monitor(app: &AppHandle, x: f64, y: f64, width: f64, height: f64) -> (f64, f64) {
    let Ok(monitors) = app.available_monitors() else {
        return (x, y);
    };
    for m in monitors {
        let scale = m.scale_factor().max(0.5);
        let wa = m.work_area();
        let mp = wa.position.to_logical::<f64>(scale);
        let ms = wa.size.to_logical::<f64>(scale);
        if x >= mp.x - 80.0 && x <= mp.x + ms.width && y >= mp.y - 80.0 && y <= mp.y + ms.height {
            let cx = x.clamp(mp.x, (mp.x + ms.width - width.min(ms.width)).max(mp.x));
            let cy = y.clamp(mp.y, (mp.y + ms.height - height.min(ms.height)).max(mp.y));
            return (cx, cy);
        }
    }
    (x.max(0.0), y.max(0.0))
}

#[cfg(desktop)]
fn pip_corner_rect(window: &tauri::WebviewWindow) -> (f64, f64, f64, f64) {
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten());
    if let Some(m) = monitor {
        let scale = m.scale_factor().max(0.5);
        let wa = m.work_area();
        let mp = wa.position.to_logical::<f64>(scale);
        let ms = wa.size.to_logical::<f64>(scale);
        let w = (ms.width * 0.30)
            .clamp(320.0, 460.0)
            .min((ms.width - 2.0 * PIP_MARGIN).max(PIP_MIN_WIDTH));
        let h = (w * 9.0 / 16.0)
            .clamp(180.0, 270.0)
            .min((ms.height - 2.0 * PIP_MARGIN).max(PIP_MIN_HEIGHT));
        let x = mp.x + (ms.width - w - PIP_MARGIN).max(0.0);
        let y = mp.y + (ms.height - h - PIP_MARGIN).max(0.0);
        return (x, y, w, h);
    }
    (60.0, 60.0, 420.0, 252.0)
}

#[cfg(desktop)]
#[allow(clippy::too_many_arguments)]
async fn open_screen_window_internal(
    app: AppHandle,
    state: &AppState,
    endpoint_id: String,
    device_name: String,
    platform: String,
    display: Option<String>,
    display_name: Option<String>,
    standalone: Option<bool>,
    force_hub: bool,
    drop_pos: Option<(f64, f64)>,
) -> Result<(), String> {
    let display = display.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let display_name = display_name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let tabbed_mode = !state.settings.lock().unwrap().screen_single_window_off;
    let use_hub = display.is_none() && standalone != Some(true) && (force_hub || tabbed_mode);

    if use_hub {
        if !force_hub {
            let standalone_label = screen_label(&endpoint_id, None);
            if let Some(existing) = app.get_webview_window(&standalone_label) {
                let _ = existing.unminimize();
                let _ = existing.show();
                let _ = existing.set_focus();
                return Ok(());
            }
        }
        if let Some(hub_win) = app.get_webview_window(SCREEN_HUB_LABEL) {
            let view = {
                let mut wins = state.screen_windows.lock().unwrap();
                let w = wins
                    .entry(SCREEN_HUB_LABEL.to_string())
                    .or_insert_with(|| ScreenWindow {
                        endpoint_id: endpoint_id.clone(),
                        device_name: device_name.clone(),
                        platform: platform.clone(),
                        display: None,
                        display_name: None,
                        fullscreen: false,
                        is_hub: true,
                        tabs: Vec::new(),
                        active_endpoint_id: endpoint_id.clone(),
                        pip: false,
                        pip_opacity: PIP_DEFAULT_OPACITY,
                        pre_pip_bounds: None,
                    });
                if let Some(existing_tab) = w.tabs.iter_mut().find(|t| t.endpoint_id == endpoint_id) {
                    existing_tab.name = device_name.clone();
                    existing_tab.platform = platform.clone();
                } else {
                    w.tabs.push(ScreenTabEntry {
                        endpoint_id: endpoint_id.clone(),
                        name: device_name.clone(),
                        platform: platform.clone(),
                    });
                }
                w.is_hub = true;
                w.endpoint_id = endpoint_id.clone();
                w.device_name = device_name.clone();
                w.platform = platform.clone();
                w.active_endpoint_id = endpoint_id.clone();
                state_view(SCREEN_HUB_LABEL, w)
            };
            let _ = hub_win.set_title(&format!("{device_name} — 远程画面"));
            emit_tabs_state(&hub_win, &view);
            let _ = hub_win.unminimize();
            let _ = hub_win.show();
            let _ = hub_win.set_focus();
            return Ok(());
        }
    }

    let label = if use_hub {
        SCREEN_HUB_LABEL.to_string()
    } else {
        screen_label(&endpoint_id, display.as_deref())
    };
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }

    let bounds_ep = if use_hub {
        SCREEN_HUB_BOUNDS_KEY
    } else {
        &endpoint_id
    };
    let saved_bounds = state
        .screen_bounds
        .get(bounds_ep, display.as_deref())
        .filter(|b| bounds_on_screen(&app, *b));
    let tabs = vec![ScreenTabEntry {
        endpoint_id: endpoint_id.clone(),
        name: device_name.clone(),
        platform: platform.clone(),
    }];
    state.screen_windows.lock().unwrap().insert(
        label.clone(),
        ScreenWindow {
            endpoint_id: endpoint_id.clone(),
            device_name: device_name.clone(),
            platform,
            display,
            display_name: display_name.clone(),
            fullscreen: false,
            is_hub: use_hub,
            tabs,
            active_endpoint_id: endpoint_id,
            pip: false,
            pip_opacity: PIP_DEFAULT_OPACITY,
            pre_pip_bounds: None,
        },
    );
    let title = match &display_name {
        Some(dn) => format!("{device_name} · {dn} — 远程画面"),
        None => format!("{device_name} — 远程画面"),
    };
    let width = saved_bounds.map_or(1280.0, |b| b.width);
    let height = saved_bounds.map_or(800.0, |b| b.height);
    let mut builder = tauri::WebviewWindowBuilder::new(&app, &label, tauri::WebviewUrl::App("index.html?window=screen".into()))
        .title(title)
        .inner_size(width, height)
        .min_inner_size(480.0, 320.0)
        .zoom_hotkeys_enabled(false);
    if let Some((dx, dy)) = drop_pos {
        let (cx, cy) = clamp_pos_to_monitor(&app, dx - 200.0, dy - 24.0, width, height);
        builder = builder.position(cx, cy);
    } else if let Some(b) = saved_bounds {
        builder = builder.position(b.x, b.y);
        if b.maximized {
            builder = builder.maximized(true);
        }
    }
    // 标题栏和主窗口一样自己画（工具栏就是标题栏），窗口按钮用系统原生的：
    // macOS 留着红绿灯，Windows 由 window-controls 插件画原生的最小化、最大化、关闭
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(crate::TRAFFIC_LIGHTS.0, crate::TRAFFIC_LIGHTS.1));
    #[cfg(target_os = "windows")]
    let builder = {
        use tauri_plugin_window_controls::WindowControlsBuilderExt;
        builder.theme(Some(tauri::Theme::Dark)).window_controls_height(TITLEBAR_HEIGHT)
    };
    #[cfg(target_os = "windows")]
    let builder = match crate::portable_webview_dir() {
        Some(dir) => builder.data_directory(dir),
        None => builder,
    };
    let win = match builder.build() {
        Ok(w) => w,
        Err(e) => {
            state.screen_windows.lock().unwrap().remove(&label);
            return Err(format!("打不开远程画面窗口：{e}"));
        }
    };
    // 关闭 WebView2 内置浏览器热键（Ctrl+W / Ctrl+R / F5 / F12 等），让远程画面接管键盘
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

/// 打开（或叫到前面）某台设备的远程画面窗口。支持单窗分页整合、多屏独立窗口与强制独立拆分。
/// 必须是 async 命令：Windows 上在同步命令里建窗口会死锁（WebView2 的限制），新窗口卡住、关不掉
#[cfg(desktop)]
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn open_screen_window(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
    device_name: String,
    platform: String,
    display: Option<String>,
    display_name: Option<String>,
    standalone: Option<bool>,
) -> Result<(), String> {
    open_screen_window_internal(
        app,
        &state,
        endpoint_id,
        device_name,
        platform,
        display,
        display_name,
        standalone,
        false,
        None,
    )
    .await
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn screen_get_window_tabs(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
) -> Result<ScreenWindowStateView, String> {
    let wins = state.screen_windows.lock().unwrap();
    let w = wins.get(window.label()).ok_or("这个画面窗口没有登记")?;
    Ok(state_view(window.label(), w))
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn screen_set_active_tab(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<ScreenWindowStateView, String> {
    let view = {
        let mut wins = state.screen_windows.lock().unwrap();
        let w = wins.get_mut(window.label()).ok_or("这个画面窗口没有登记")?;
        let Some(tab) = w.tabs.iter().find(|t| t.endpoint_id == endpoint_id).cloned() else {
            return Err("未找到对应的远控分页".into());
        };
        w.active_endpoint_id = tab.endpoint_id.clone();
        w.endpoint_id = tab.endpoint_id;
        w.device_name = tab.name;
        w.platform = tab.platform;
        state_view(window.label(), w)
    };
    if let Some(tab) = view.tabs.iter().find(|t| t.endpoint_id == view.active_endpoint_id) {
        let _ = window.set_title(&format!("{} — 远程画面", tab.name));
    }
    emit_tabs_state(&window, &view);
    Ok(view)
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn screen_reorder_tabs(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    ordered_endpoint_ids: Vec<String>,
) -> Result<ScreenWindowStateView, String> {
    let view = {
        let mut wins = state.screen_windows.lock().unwrap();
        let w = wins.get_mut(window.label()).ok_or("这个画面窗口没有登记")?;
        let mut reordered = Vec::with_capacity(w.tabs.len());
        for id in &ordered_endpoint_ids {
            if let Some(tab) = w.tabs.iter().find(|t| &t.endpoint_id == id) {
                reordered.push(tab.clone());
            }
        }
        for tab in &w.tabs {
            if !reordered.iter().any(|t| t.endpoint_id == tab.endpoint_id) {
                reordered.push(tab.clone());
            }
        }
        w.tabs = reordered;
        state_view(window.label(), w)
    };
    emit_tabs_state(&window, &view);
    Ok(view)
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn screen_close_tab(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<Option<ScreenWindowStateView>, String> {
    let outcome = {
        let mut wins = state.screen_windows.lock().unwrap();
        let w = wins.get_mut(window.label()).ok_or("这个画面窗口没有登记")?;
        let Some(pos) = w.tabs.iter().position(|t| t.endpoint_id == endpoint_id) else {
            return Ok(Some(state_view(window.label(), w)));
        };
        w.tabs.remove(pos);
        if w.tabs.is_empty() {
            None
        } else {
            if w.active_endpoint_id == endpoint_id {
                let next = &w.tabs[pos.min(w.tabs.len() - 1)];
                w.active_endpoint_id = next.endpoint_id.clone();
                w.endpoint_id = next.endpoint_id.clone();
                w.device_name = next.name.clone();
                w.platform = next.platform.clone();
            }
            Some((w.device_name.clone(), state_view(window.label(), w)))
        }
    };
    match outcome {
        None => {
            let _ = window.close();
            Ok(None)
        }
        Some((title_name, view)) => {
            let _ = window.set_title(&format!("{title_name} — 远程画面"));
            emit_tabs_state(&window, &view);
            Ok(Some(view))
        }
    }
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn screen_detach_tab(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    endpoint_id: String,
    screen_x: Option<f64>,
    screen_y: Option<f64>,
) -> Result<(), String> {
    let (tab, remain_title_view, should_close_hub) = {
        let mut wins = state.screen_windows.lock().unwrap();
        let w = wins.get_mut(window.label()).ok_or("这个画面窗口没有登记")?;
        let Some(pos) = w.tabs.iter().position(|t| t.endpoint_id == endpoint_id) else {
            return Err("未找到对应的远控分页".into());
        };
        let tab = w.tabs.remove(pos);
        if w.tabs.is_empty() {
            (tab, None, true)
        } else {
            if w.active_endpoint_id == endpoint_id {
                let next = &w.tabs[pos.min(w.tabs.len() - 1)];
                w.active_endpoint_id = next.endpoint_id.clone();
                w.endpoint_id = next.endpoint_id.clone();
                w.device_name = next.name.clone();
                w.platform = next.platform.clone();
            }
            (tab, Some((w.device_name.clone(), state_view(window.label(), w))), false)
        }
    };
    if let Some((title_name, view)) = remain_title_view {
        let _ = window.set_title(&format!("{title_name} — 远程画面"));
        emit_tabs_state(&window, &view);
    }
    let drop_pos = screen_x.zip(screen_y).filter(|(x, y)| x.is_finite() && y.is_finite());
    open_screen_window_internal(
        app,
        &state,
        tab.endpoint_id,
        tab.name,
        tab.platform,
        None,
        None,
        Some(true),
        false,
        drop_pos,
    )
    .await?;
    if should_close_hub {
        let _ = window.close();
    }
    Ok(())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn screen_merge_to_hub(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    endpoint_id: String,
    device_name: String,
    platform: String,
) -> Result<(), String> {
    if window.label() == SCREEN_HUB_LABEL {
        return Ok(());
    }
    open_screen_window_internal(
        app,
        &state,
        endpoint_id,
        device_name,
        platform,
        None,
        None,
        Some(false),
        true,
        None,
    )
    .await?;
    let _ = window.close();
    Ok(())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn screen_set_pip(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    enabled: bool,
    opacity: Option<f64>,
) -> Result<ScreenWindowStateView, String> {
    let label = window.label().to_string();
    let requested_opacity = opacity.map(|v| v.clamp(PIP_OPACITY_MIN, PIP_OPACITY_MAX));

    if enabled {
        let (already_pip, was_simple_fs) = {
            let wins = state.screen_windows.lock().unwrap();
            let w = wins.get(&label).ok_or("这个画面窗口没有登记")?;
            (w.pip, w.fullscreen)
        };
        if !already_pip {
            if window.is_fullscreen().unwrap_or(false) {
                let _ = window.set_fullscreen(false);
            }
            #[cfg(target_os = "macos")]
            if was_simple_fs {
                let _ = window.set_simple_fullscreen(false);
            }
            #[cfg(not(target_os = "macos"))]
            let _ = was_simple_fs;
            let was_maximized = window.is_maximized().unwrap_or(false);
            if was_maximized {
                let _ = window.unmaximize();
            }
            let captured = {
                let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
                match (window.outer_position(), window.inner_size()) {
                    (Ok(pos), Ok(size)) => {
                        let lp = pos.to_logical::<f64>(scale);
                        let ls = size.to_logical::<f64>(scale);
                        Some(WindowBounds {
                            x: lp.x,
                            y: lp.y,
                            width: ls.width.max(480.0),
                            height: ls.height.max(320.0),
                            maximized: was_maximized,
                        })
                    }
                    _ => None,
                }
            };
            let mut wins = state.screen_windows.lock().unwrap();
            let w = wins.get_mut(&label).ok_or("这个画面窗口没有登记")?;
            w.fullscreen = false;
            w.pip = true;
            if let Some(op) = requested_opacity {
                w.pip_opacity = op;
            }
            if w.pre_pip_bounds.is_none() {
                w.pre_pip_bounds = captured;
            }
        } else if let Some(op) = requested_opacity
            && let Some(w) = state.screen_windows.lock().unwrap().get_mut(&label)
        {
            w.pip_opacity = op;
        }

        let (x, y, w_size, h_size) = pip_corner_rect(&window);
        let _ = window.set_min_size(Some(tauri::LogicalSize::new(PIP_MIN_WIDTH, PIP_MIN_HEIGHT)));
        let _ = window.set_resizable(true);
        let _ = window.set_always_on_top(true);
        #[cfg(not(target_os = "macos"))]
        let _ = window.set_decorations(false);
        let _ = window.set_size(tauri::LogicalSize::new(w_size, h_size));
        let _ = window.set_position(tauri::LogicalPosition::new(x, y));

        let view = {
            let wins = state.screen_windows.lock().unwrap();
            let w = wins.get(&label).ok_or("这个画面窗口没有登记")?;
            state_view(&label, w)
        };
        apply_window_opacity(&window, view.pip_opacity);
        #[cfg(target_os = "macos")]
        {
            let win = window.clone();
            let _ = window.run_on_main_thread(move || {
                if let Ok(ptr) = win.ns_window() {
                    crate::apply_macos_controls_visible(ptr as usize, false);
                }
            });
        }
        emit_tabs_state(&window, &view);
        return Ok(view);
    }

    // 退出画中画：先把窗口尺寸位置恢复，再清掉 w.pip，防止动画过程触发 bounds 覆写正常窗口尺寸
    let pre_bounds = state
        .screen_windows
        .lock()
        .unwrap()
        .get_mut(&label)
        .ok_or("这个画面窗口没有登记")?
        .pre_pip_bounds
        .take();

    let _ = window.set_always_on_top(false);
    #[cfg(not(target_os = "macos"))]
    let _ = window.set_decorations(true);
    apply_window_opacity(&window, 1.0);
    #[cfg(target_os = "macos")]
    {
        let win = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Ok(ptr) = win.ns_window() {
                crate::apply_macos_controls_visible(ptr as usize, true);
            }
        });
    }
    let _ = window.set_min_size(Some(tauri::LogicalSize::new(480.0, 320.0)));
    if let Some(b) = pre_bounds {
        let _ = window.set_size(tauri::LogicalSize::new(b.width, b.height));
        let _ = window.set_position(tauri::LogicalPosition::new(b.x, b.y));
        if b.maximized {
            let _ = window.maximize();
        }
    }
    let view = {
        let mut wins = state.screen_windows.lock().unwrap();
        let w = wins.get_mut(&label).ok_or("这个画面窗口没有登记")?;
        w.pip = false;
        state_view(&label, w)
    };
    emit_tabs_state(&window, &view);
    Ok(view)
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn screen_set_pip_opacity(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    opacity: f64,
) -> Result<ScreenWindowStateView, String> {
    let clamped = opacity.clamp(PIP_OPACITY_MIN, PIP_OPACITY_MAX);
    let view = {
        let mut wins = state.screen_windows.lock().unwrap();
        let w = wins.get_mut(window.label()).ok_or("这个画面窗口没有登记")?;
        w.pip_opacity = clamped;
        state_view(window.label(), w)
    };
    if view.pip {
        apply_window_opacity(&window, clamped);
    }
    emit_tabs_state(&window, &view);
    Ok(view)
}

/// 画面窗口进出全屏，返回现在是不是全屏。
/// macOS 用“简单全屏”（不新开桌面）并把菜单栏、程序坞整个藏掉：系统的全屏下鼠标碰到屏幕顶端会滑出菜单栏，
/// 正好盖住我们滑下来的工具栏，退不出全屏。别的系统就是普通全屏。
#[cfg(desktop)]
#[tauri::command]
pub(crate) fn screen_set_fullscreen(window: tauri::WebviewWindow, state: State<'_, AppState>, on: bool) -> Result<bool, String> {
    if on && let Some(w) = state.screen_windows.lock().unwrap().get_mut(window.label()) {
        w.fullscreen = true;
    }
    #[cfg(target_os = "macos")]
    {
        // 用户按绿灯进的是系统全屏，先退出来再说
        if !on && window.is_fullscreen().unwrap_or(false) {
            window.set_fullscreen(false).map_err(|e| e.to_string())?;
            if let Some(w) = state.screen_windows.lock().unwrap().get_mut(window.label()) {
                w.fullscreen = false;
            }
            return Ok(false);
        }
        window.set_simple_fullscreen(on).map_err(|e| {
            if !on && let Some(w) = state.screen_windows.lock().unwrap().get_mut(window.label()) {
                w.fullscreen = true;
            } else if on && let Some(w) = state.screen_windows.lock().unwrap().get_mut(window.label()) {
                w.fullscreen = false;
            }
            e.to_string()
        })?;
        if let Some(w) = state.screen_windows.lock().unwrap().get_mut(window.label()) {
            w.fullscreen = on;
        }
        if on {
            // 排在进简单全屏之后执行（它会把菜单栏设成“自动隐藏”），这里改成整个藏掉；退出时它自己恢复原样
            let _ = window.run_on_main_thread(|| {
                use objc2_app_kit::{NSApplication, NSApplicationPresentationOptions as P};
                if let Some(mtm) = objc2::MainThreadMarker::new() {
                    NSApplication::sharedApplication(mtm).setPresentationOptions(P::HideDock | P::HideMenuBar);
                }
            });
        }
        Ok(on)
    }
    #[cfg(not(target_os = "macos"))]
    {
        window.set_fullscreen(on).map_err(|e| {
            if let Some(w) = state.screen_windows.lock().unwrap().get_mut(window.label()) {
                w.fullscreen = !on;
            }
            e.to_string()
        })?;
        if let Some(w) = state.screen_windows.lock().unwrap().get_mut(window.label()) {
            w.fullscreen = on;
        }
        Ok(on)
    }
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_set_fullscreen() -> Result<bool, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn open_screen_window() -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_get_window_tabs() -> Result<ScreenWindowStateView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_set_active_tab() -> Result<ScreenWindowStateView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_reorder_tabs() -> Result<ScreenWindowStateView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_close_tab() -> Result<Option<ScreenWindowStateView>, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_detach_tab() -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_merge_to_hub() -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_set_pip() -> Result<ScreenWindowStateView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_set_pip_opacity() -> Result<ScreenWindowStateView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

/// 画面窗口启动时问自己是哪台设备的
#[tauri::command]
pub(crate) fn screen_window_info(window: tauri::WebviewWindow, state: State<'_, AppState>) -> Result<ScreenWindowInfo, String> {
    let windows = state.screen_windows.lock().unwrap();
    let w = windows.get(window.label()).ok_or("这个画面窗口没有登记")?;
    let single_window_tabs = !state.settings.lock().unwrap().screen_single_window_off;
    Ok(ScreenWindowInfo {
        endpoint_id: w.endpoint_id.clone(),
        device_name: w.device_name.clone(),
        platform: w.platform.clone(),
        display: w.display.clone(),
        display_name: w.display_name.clone(),
        window_label: window.label().to_string(),
        is_hub: w.is_hub,
        single_window_tabs,
    })
}

/// 观看端低阶系统键拦截状态
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(mobile, allow(dead_code))]
pub(crate) struct KeyGrabStatusView {
    active: bool,
    supported: bool,
    degraded_reason: Option<String>,
}

#[cfg(desktop)]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum KeyGrabPayload {
    Key {
        code: String,
        down: bool,
        shift: bool,
        ctrl: bool,
        alt: bool,
        meta: bool,
    },
    Escaped,
}

#[cfg(desktop)]
#[derive(Default, Clone, Copy)]
struct GrabWindowState {
    enabled: bool,
    paused: bool,
}

#[cfg(desktop)]
struct KeyGrabInner {
    windows: std::collections::HashMap<String, GrabWindowState>,
    focused: Option<String>,
    handle: Option<p2pcli_screen::key_grab::KeyGrabHandle>,
    active: bool,
    supported: bool,
    degraded_reason: Option<String>,
}

#[cfg(desktop)]
pub(crate) struct KeyGrabManager {
    inner: Arc<std::sync::Mutex<KeyGrabInner>>,
}

#[cfg(desktop)]
impl Default for KeyGrabManager {
    fn default() -> Self {
        Self {
            inner: Arc::new(std::sync::Mutex::new(KeyGrabInner {
                windows: std::collections::HashMap::new(),
                focused: None,
                handle: None,
                active: false,
                supported: matches!(
                    p2pcli_screen::key_grab::GrabPlatform::current(),
                    p2pcli_screen::key_grab::GrabPlatform::Windows | p2pcli_screen::key_grab::GrabPlatform::Macos
                ),
                degraded_reason: None,
            })),
        }
    }
}

#[cfg(desktop)]
impl KeyGrabManager {
    fn sync_active(inner: &mut KeyGrabInner) {
        let want = inner
            .focused
            .as_deref()
            .and_then(|f| inner.windows.get(f))
            .is_some_and(|w| w.enabled && !w.paused)
            && inner.supported
            && inner.handle.is_some();
        if want != inner.active {
            inner.active = want;
            if let Some(handle) = &inner.handle {
                handle.set_active(want);
            }
        }
    }

    pub(crate) fn set_focused(&self, label: &str, focused: bool) {
        let mut inner = self.inner.lock().unwrap();
        if focused {
            if inner.windows.contains_key(label) {
                inner.focused = Some(label.to_string());
            }
        } else if inner.focused.as_deref() == Some(label) {
            inner.focused = None;
        }
        Self::sync_active(&mut inner);
    }

    pub(crate) fn remove_window(&self, label: &str) {
        let retired = {
            let mut inner = self.inner.lock().unwrap();
            inner.windows.remove(label);
            if inner.focused.as_deref() == Some(label) {
                inner.focused = None;
            }
            Self::sync_active(&mut inner);
            if inner.windows.values().all(|w| !w.enabled) {
                inner.active = false;
                inner.handle.take()
            } else {
                None
            }
        };
        drop(retired);
    }

    pub(crate) fn set_window(&self, app: &AppHandle, label: &str, enabled: bool, paused: bool) -> KeyGrabStatusView {
        let need_start = {
            let mut inner = self.inner.lock().unwrap();
            inner.windows.insert(label.to_string(), GrabWindowState { enabled, paused });
            let retry_ax = enabled && inner.degraded_reason.as_deref() == Some("accessibility_required");
            enabled && inner.handle.is_none() && (inner.degraded_reason.is_none() || retry_ax)
        };
        if need_start {
            let app_cb = app.clone();
            let inner_cb = self.inner.clone();
            let cb: p2pcli_screen::key_grab::GrabCallback = Arc::new(move |ev| match ev {
                p2pcli_screen::key_grab::KeyGrabEvent::Key { code, down, mods } => {
                    let target = inner_cb.lock().unwrap().focused.clone();
                    if let Some(target) = target {
                        let _ = app_cb.emit_to(
                            &target,
                            "screen-grab-event",
                            KeyGrabPayload::Key {
                                code,
                                down,
                                shift: mods.shift,
                                ctrl: mods.ctrl,
                                alt: mods.alt,
                                meta: mods.meta,
                            },
                        );
                    }
                }
                p2pcli_screen::key_grab::KeyGrabEvent::Escaped => {
                    let target = {
                        let mut guard = inner_cb.lock().unwrap();
                        guard.active = false;
                        let target = guard.focused.clone();
                        if let Some(t) = &target
                            && let Some(w) = guard.windows.get_mut(t)
                        {
                            w.enabled = false;
                        }
                        target
                    };
                    if let Some(target) = target {
                        let _ = app_cb.emit_to(&target, "screen-grab-event", KeyGrabPayload::Escaped);
                    }
                }
            });
            let handle = p2pcli_screen::key_grab::KeyGrabHandle::start(cb);
            let mut inner = self.inner.lock().unwrap();
            inner.supported = handle.is_supported();
            inner.degraded_reason = handle.degraded_reason().map(str::to_string);
            if handle.is_supported() {
                inner.handle = Some(handle);
            }
        }
        let retired = {
            let mut inner = self.inner.lock().unwrap();
            Self::sync_active(&mut inner);
            if inner.windows.values().all(|w| !w.enabled) {
                inner.active = false;
                inner.handle.take()
            } else {
                None
            }
        };
        drop(retired);
        let inner = self.inner.lock().unwrap();
        KeyGrabStatusView {
            active: inner.active && inner.focused.as_deref() == Some(label),
            supported: inner.supported,
            degraded_reason: inner.degraded_reason.clone(),
        }
    }
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn screen_set_key_grab(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    enabled: bool,
    paused: Option<bool>,
) -> Result<KeyGrabStatusView, String> {
    let label = window.label().to_string();
    if window.is_focused().unwrap_or(false) {
        state.key_grab.set_focused(&label, true);
    }
    Ok(state.key_grab.set_window(&app, &label, enabled, paused.unwrap_or(false)))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn screen_set_key_grab() -> Result<KeyGrabStatusView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[tauri::command]
pub(crate) fn screen_local_lock_keys() -> Option<p2pcli_core::screen::LockKeys> {
    #[cfg(desktop)]
    return p2pcli_screen::local_lock_keys();
    #[cfg(mobile)]
    None
}

#[cfg(desktop)]
pub(crate) fn window_focused(state: &AppState, label: &str, focused: bool) {
    state.key_grab.set_focused(label, focused);
}

#[derive(Serialize)]
pub(crate) struct ScreenOpened {
    screen_id: u64,
    started: ScreenStarted,
}

fn json_event(value: &serde_json::Value) -> InvokeResponseBody {
    let mut buf = vec![EV_JSON];
    buf.extend_from_slice(&serde_json::to_vec(value).unwrap_or_default());
    InvokeResponseBody::Raw(buf)
}

/// 开始看：对方点了同意才返回。画面、解码配置、状态都从 events 推给窗口
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn screen_open(
    app: AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    conn_id: u64,
    quality: Option<Quality>,
    control: bool,
    display: Option<String>,
    codecs: Option<Vec<p2pcli_core::screen::VideoCodec>>,
    color_tags: Option<bool>,
    wide_gamut: Option<bool>,
    chroma444: Option<bool>,
    clipboard: Option<bool>,
    refresh_hz: Option<u32>,
    keyboard: Option<p2pcli_core::screen_keys::KeyboardKind>,
    translate_keys: Option<bool>,
    key_profile: Option<p2pcli_core::screen_keys::KeyProfile>,
    alt_shortcuts: Option<bool>,
    lock_sync: Option<bool>,
    audio_on: Option<bool>,
    still_crisp: Option<bool>,
    adaptive_resolution: Option<bool>,
    vdd_match: Option<p2pcli_core::vdd::VddMatchRequest>,
    events: Channel<InvokeResponseBody>,
) -> Result<ScreenOpened, String> {
    let remote = state.remote(conn_id)?;
    let open = ScreenOpen {
        display,
        quality: quality.unwrap_or_default(),
        control,
        codecs: codecs.unwrap_or_default(),
        color_tags: color_tags.unwrap_or(false),
        wide_gamut: wide_gamut.unwrap_or(false),
        chroma444: chroma444.unwrap_or(false),
        clipboard: clipboard.unwrap_or(false),
        refresh_hz: refresh_hz.unwrap_or(0),
        keyboard,
        translate_keys: translate_keys.unwrap_or(false),
        key_profile,
        alt_shortcuts: alt_shortcuts.unwrap_or(false),
        lock_sync: lock_sync.unwrap_or(false),
        // Opus 用纯 Rust 解，哪个平台都能放
        audio: true,
        // 反向麦克风能力按按需开流协商（默认关闭，只有用户在工具栏手动开麦才建流）
        mic_audio: true,
        privilege_hints: true,
        vdd_match,
        still_crisp,
        adaptive_resolution,
        // open_screen 自己按本机支持填
        webrtc: false,
    };
    let (started, mut input, mut output) = remote.open_screen(open).await.map_err(|e| format!("{e:#}"))?;
    let screen_id = state.next();
    let (tx, mut rx) = mpsc::unbounded_channel::<ViewerMsg>();
    // 剪贴板互通：对方同意了、本机读写得了剪贴板（只有桌面端）
    #[cfg(desktop)]
    let platform = p2pcli_screen::clipboard();
    #[cfg(mobile)]
    let platform: Option<Arc<dyn p2pcli_core::screen_clip::ClipPlatform>> = None;
    let clip = match platform {
        Some(p) if started.clipboard => Some(ViewerClip::new(p, remote.clone(), started.clip_token)),
        _ => None,
    };
    let endpoint_id = remote.info.endpoint_id.clone();
    state.screens.lock().unwrap().insert(
        screen_id,
        ScreenEntry {
            window: window.label().to_string(),
            conn_id,
            endpoint_id: endpoint_id.clone(),
            tx: tx.clone(),
            clip: clip.clone(),
            audio_token: started.audio_token,
            mic_token: started.mic_token,
            events: events.clone(),
            audio: None,
            mic_tx: None,
            mic_task: None,
        },
    );
    sync_endpoint_clip_pause(&state, &endpoint_id);
    if let Some(clip) = &clip {
        spawn_clip_poll(clip.clone(), tx.downgrade());
        // 剪贴板内容走中继传：窗口里提示会比较慢
        let events = events.clone();
        clip.on_relay(move || {
            let _ = events.send(json_event(&serde_json::json!({ "t": "notice", "kind": "clip_relay" })));
        });
    }
    // 对方的剪贴板清单按到达的先后放进本机剪贴板
    let (apply_tx, mut apply_rx) = mpsc::unbounded_channel::<p2pcli_core::screen_clip::ClipOffer>();
    if let Some(clip) = clip.clone() {
        tauri::async_runtime::spawn(async move {
            while let Some(offer) = apply_rx.recv().await {
                if !clip.enabled() {
                    continue;
                }
                let (sync, fetch) = (clip.sync.clone(), clip.fetcher());
                match tokio::task::spawn_blocking(move || sync.apply(offer, fetch)).await {
                    Ok(Err(e)) => warn!("放进对方的剪贴板内容失败：{e:#}"),
                    Err(e) => warn!("放进对方的剪贴板内容失败：{e}"),
                    Ok(Ok(())) => {}
                }
            }
        });
    }
    info!(conn_id, screen_id, control = started.control, audio = started.audio_token != 0, "开始看对方画面");
    if audio_on.unwrap_or(true) {
        set_audio(&state, screen_id, true);
    }

    // 发：确认、键鼠、换屏
    tauri::async_runtime::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if input.send(&msg).await.is_err() {
                break;
            }
        }
        input.close().await;
    });

    // 收：每帧马上回确认，再交给窗口去解码。这里只拿弱引用：窗口关掉（screen_close）后发送端没了，流就关上
    let ack = tx.downgrade();
    drop(tx);
    let remote = remote.clone();
    tauri::async_runtime::spawn(async move {
        // 诊断：每 5 秒记一行收到的帧率、码率、最长间隔，和对方报的、本机解码报的放在一起看
        let mut diag = Diag::default();
        let reason: Option<String> = loop {
            if diag.since.elapsed() >= DIAG_EVERY {
                let path = remote.path();
                diag.log(screen_id, &path);
            }
            let ev = tokio::select! {
                ev = output.next() => ev,
                reason = remote.closed() => break Some(reason),
            };
            match ev {
                Ok(Some(ScreenEvent::Frame { seq, key, data, .. })) => {
                    diag.frame(screen_id, seq, key, data.len());
                    match ack.upgrade() {
                        Some(tx) => { let _ = tx.send(ViewerMsg::Ack { seq }); }
                        None => break None,
                    }
                    let mut buf = Vec::with_capacity(10 + data.len());
                    buf.push(EV_FRAME);
                    buf.push(u8::from(key));
                    buf.extend_from_slice(&seq.to_be_bytes());
                    buf.extend_from_slice(&data);
                    if events.send(InvokeResponseBody::Raw(buf)).is_err() {
                        break None;
                    }
                }
                Ok(Some(ScreenEvent::Config(config))) => {
                    diag.codec = config.codec.clone();
                    let _ = events.send(json_event(&serde_json::json!({ "t": "config", "config": config })));
                }
                Ok(Some(ScreenEvent::Host(HostMsg::Error { message }))) => break Some(message),
                // 对方在画面里复制了东西：清单放进本机剪贴板，粘贴时才传
                Ok(Some(ScreenEvent::Host(HostMsg::ClipOffer { offer }))) => {
                    let _ = apply_tx.send(offer);
                }
                // 对方那边有程序要粘贴本机剪贴板里的内容：开一条流送过去
                Ok(Some(ScreenEvent::Host(HostMsg::ClipWant { req, offer, what }))) => {
                    if let Some(clip) = clip.clone() {
                        tauri::async_runtime::spawn(async move {
                            if let Err(e) = clip.put(req, offer, what).await {
                                warn!("给对方剪贴板内容失败：{e:#}");
                            }
                        });
                    }
                }
                Ok(Some(ScreenEvent::Host(msg))) => {
                    if let HostMsg::Stats { bitrate, fps, .. } = msg {
                        diag.host = Some((fps, bitrate));
                    }
                    let _ = events.send(json_event(&serde_json::json!({ "t": "host", "msg": msg })));
                }
                Ok(None) => break None,
                Err(e) => {
                    warn!("收对方画面出错：{e:#}");
                    break Some(format!("{e:#}"));
                }
            }
        };
        let _ = events.send(json_event(&serde_json::json!({ "t": "closed", "reason": reason })));
        let state = app.state::<AppState>();
        let removed_ep = state.screens.lock().unwrap().remove(&screen_id).map(|e| e.endpoint_id.clone());
        if let Some(ep) = removed_ep {
            sync_endpoint_clip_pause(&state, &ep);
        }
        // 主窗口早先要断这条连接：画面关了，别的也不用了就断
        crate::release_if_unused(&state, conn_id);
        info!(screen_id, "不再看对方画面");
    });
    Ok(ScreenOpened { screen_id, started })
}

/// 两帧之间隔这么久就单独记一行停顿
const STALL_LOG: std::time::Duration = std::time::Duration::from_millis(150);

/// 诊断日志隔多久记一次
const DIAG_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// 观看端的诊断计数：卡在哪一环（对方编码、网络、本机解码）从这里看
struct Diag {
    since: std::time::Instant,
    last_frame: Option<std::time::Instant>,
    frames: u32,
    bytes: usize,
    keys: u32,
    max_gap: std::time::Duration,
    /// 两帧之间隔了 STALL_LOG 以上的次数
    stalls: u32,
    codec: String,
    host: Option<(u32, u32)>,
}

impl Default for Diag {
    fn default() -> Self {
        Diag { since: std::time::Instant::now(), last_frame: None, frames: 0, bytes: 0, keys: 0, max_gap: Default::default(), stalls: 0, codec: String::new(), host: None }
    }
}

impl Diag {
    fn frame(&mut self, screen_id: u64, seq: u64, key: bool, bytes: usize) {
        let now = std::time::Instant::now();
        if let Some(last) = self.last_frame {
            let gap = now - last;
            self.max_gap = self.max_gap.max(gap);
            // 明显的停顿数一下，跟着每 5 秒的统计一起记。画面不动时本来就没有帧，所以只算个数不逐条记
            if gap >= STALL_LOG {
                self.stalls += 1;
                debug!(screen_id, seq, 间隔 = format!("{}ms", gap.as_millis()), 关键帧 = key, 大小 = format!("{}KB", bytes / 1024), "画面停顿");
            }
        }
        self.last_frame = Some(now);
        self.frames += 1;
        self.bytes += bytes;
        self.keys += u32::from(key);
    }

    fn log(&mut self, screen_id: u64, path: &p2pcli_core::path::PathInfo) {
        let secs = self.since.elapsed().as_secs_f64();
        info!(
            screen_id,
            收到帧率 = format!("{:.0}", self.frames as f64 / secs),
            收到码率 = format!("{:.2}Mbps", self.bytes as f64 * 8.0 / secs / 1e6),
            关键帧 = self.keys,
            最长间隔 = format!("{}ms", self.max_gap.as_millis()),
            停顿次数 = self.stalls,
            对方帧率 = self.host.map(|h| h.0),
            对方码率 = self.host.map(|h| format!("{:.2}Mbps", h.1 as f64 / 1e6)),
            格式 = %self.codec,
            线路 = ?path.kind,
            延时 = ?path.rtt_ms,
            "画面统计"
        );
        let codec = std::mem::take(&mut self.codec);
        *self = Diag { codec, host: self.host, ..Default::default() };
    }
}

/// 画面窗口每 5 秒报一次本机解码的情况，和收到的放在一起看卡在哪
#[tauri::command]
pub(crate) fn screen_report(screen_id: u64, decoded: u32, errors: u32, queue: u32, hardware: bool, seconds: f64) {
    info!(
        screen_id,
        解出帧率 = format!("{:.0}", decoded as f64 / seconds.max(0.1)),
        解码出错 = errors,
        积压 = queue,
        硬件解码 = hardware,
        "画面解码统计"
    );
}

/// 本机剪贴板：每隔一会儿看一眼，变了就把清单发给对方；画面关了就停
fn spawn_clip_poll(clip: Arc<ViewerClip>, tx: mpsc::WeakUnboundedSender<ViewerMsg>) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(p2pcli_core::screen_clip::POLL).await;
            let Some(tx) = tx.upgrade() else { return };
            if !clip.enabled() {
                continue;
            }
            let sync = clip.sync.clone();
            match tokio::task::spawn_blocking(move || sync.poll()).await {
                Ok(Ok(Some(offer))) => {
                    let _ = tx.send(ViewerMsg::ClipOffer { offer });
                }
                Ok(Err(e)) => debug!("读本机剪贴板失败：{e:#}"),
                _ => {}
            }
        }
    });
}

/// 窗口发来的消息：键鼠、要关键帧、换屏、换画质。
/// clipboard 为真（按了粘贴键）时，先看一眼本机剪贴板，刚复制了东西就先把清单发过去，
/// 排在这批键鼠前面：对方读到粘贴键时剪贴板已经是新的（不用等下一次定时看）
#[tauri::command]
pub(crate) fn screen_send(state: State<'_, AppState>, screen_id: u64, msgs: Vec<ViewerMsg>, clipboard: Option<bool>) {
    if let Some(ScreenEntry { tx, clip, .. }) = state.screens.lock().unwrap().get(&screen_id) {
        if clipboard == Some(true)
            && let Some(clip) = clip
            && clip.enabled()
        {
            match clip.sync.poll() {
                Ok(Some(offer)) => {
                    let _ = tx.send(ViewerMsg::ClipOffer { offer });
                }
                Ok(None) => {}
                Err(e) => debug!("读本机剪贴板失败：{e:#}"),
            }
        }
        for m in msgs {
            let _ = tx.send(m);
        }
    }
}

/// 观看窗口里开关剪贴板互通
#[tauri::command]
pub(crate) fn screen_set_clipboard(state: State<'_, AppState>, screen_id: u64, on: bool) {
    let endpoint_id = {
        let screens = state.screens.lock().unwrap();
        if let Some(entry) = screens.get(&screen_id) {
            if let Some(clip) = &entry.clip {
                clip.enabled.store(on, Ordering::Relaxed);
            }
            Some(entry.endpoint_id.clone())
        } else {
            None
        }
    };
    if let Some(ep) = endpoint_id {
        sync_endpoint_clip_pause(&state, &ep);
    }
}

/// 观看窗口里开关声音：关的时候把声音流关掉，对方就不录了，不白占带宽
#[tauri::command]
pub(crate) fn screen_set_audio(state: State<'_, AppState>, screen_id: u64, on: bool) {
    set_audio(&state, screen_id, on);
}

fn set_audio(state: &AppState, screen_id: u64, on: bool) {
    let mut screens = state.screens.lock().unwrap();
    let Some(entry) = screens.get_mut(&screen_id) else { return };
    if let Some(task) = entry.audio.take() {
        task.abort();
    }
    if !on || entry.audio_token == 0 {
        return;
    }
    let Ok(remote) = state.remote(entry.conn_id) else { return };
    let (token, events) = (entry.audio_token, entry.events.clone());
    entry.audio = Some(tauri::async_runtime::spawn(async move {
        if let Err(e) = play_audio(remote, token, events).await {
            warn!("收对方的声音出错：{e:#}");
        }
    }));
}

/// 收对方的声音、解成 PCM 交给窗口去放。任务被取消时收的流跟着丢掉，对方读到就停
async fn play_audio(remote: Arc<p2pcli_core::client::RemoteHost>, token: u64, events: Channel<InvokeResponseBody>) -> anyhow::Result<()> {
    let mut rx = remote.open_screen_audio(token).await?;
    let mut decoder = p2pcli_core::screen_audio::Decoder::new()?;
    info!("开始收对方的声音");
    while let Some((_ts, packet)) = rx.next().await? {
        let pcm = decoder.decode(&packet)?;
        let mut buf = Vec::with_capacity(4 + pcm.len() * 4);
        buf.extend_from_slice(&[EV_AUDIO, 0, 0, 0]);
        for v in pcm {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        if events.send(InvokeResponseBody::Raw(buf)).is_err() {
            break;
        }
    }
    info!("不再收对方的声音");
    Ok(())
}

/// 观看方手动开关反向麦克风：开启时建双向流并编码 48kHz 立体声 Opus 送往被控端虚拟麦克风
#[tauri::command]
pub(crate) async fn screen_set_mic(state: State<'_, AppState>, screen_id: u64, on: bool) -> Result<(), String> {
    let (conn_id, token, prev_task) = {
        let mut screens = state.screens.lock().unwrap();
        let Some(entry) = screens.get_mut(&screen_id) else {
            return Err("当前远控会话已关闭".into());
        };
        let prev = entry.mic_task.take();
        entry.mic_tx = None;
        (entry.conn_id, entry.mic_token, prev)
    };
    if let Some(task) = prev_task {
        task.abort();
    }
    if !on {
        return Ok(());
    }
    if token == 0 {
        return Err("被控端暂不支持或未开启远程麦克风接收".into());
    }
    let remote = state.remote(conn_id)?;
    let mut sender = remote
        .open_screen_mic(token)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let mut encoder = p2pcli_core::screen_audio::Encoder::new_mic().map_err(|e| format!("{e:#}"))?;
    let (tx, mut rx) = mpsc::channel::<Vec<f32>>(64);
    let task = tauri::async_runtime::spawn(async move {
        let frame_samples = p2pcli_core::screen_audio::FRAME * p2pcli_core::screen_audio::CHANNELS;
        let mut pending = Vec::<f32>::with_capacity(frame_samples * 2);
        let mut ts_us = 0u64;
        while let Some(pcm) = rx.recv().await {
            pending.extend_from_slice(&pcm);
            while pending.len() >= frame_samples {
                let frame: Vec<f32> = pending.drain(..frame_samples).collect();
                if let Err(e) = sender.send_pcm(&mut encoder, ts_us, &frame).await {
                    warn!("发送远程麦克风音频失败：{e:#}");
                    sender.close().await;
                    return;
                }
                ts_us = ts_us.saturating_add(20_000);
            }
        }
        sender.close().await;
    });
    let mut screens = state.screens.lock().unwrap();
    if let Some(entry) = screens.get_mut(&screen_id) {
        entry.mic_tx = Some(tx);
        entry.mic_task = Some(task);
        Ok(())
    } else {
        task.abort();
        Err("当前远控会话已结束".into())
    }
}

/// 接收前端采集的 48kHz 立体声 f32 PCM（前 8 字节为小端 u64 screen_id，后接交错 f32 样本）
#[tauri::command]
pub(crate) fn screen_push_mic_pcm(state: State<'_, AppState>, req: tauri::ipc::Request<'_>) -> Result<(), String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = req.body() else {
        return Ok(());
    };
    if bytes.len() < 12 {
        return Ok(());
    }
    let screen_id = u64::from_le_bytes(bytes[..8].try_into().map_err(|_| "mic payload header invalid".to_string())?);
    let mut samples = Vec::with_capacity((bytes.len() - 8) / 4);
    for chunk in bytes[8..].chunks_exact(4) {
        samples.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    if let Some(tx) = state
        .screens
        .lock()
        .unwrap()
        .get(&screen_id)
        .and_then(|e| e.mic_tx.clone())
    {
        let _ = tx.try_send(samples);
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct WinMicCandidateView {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual: bool,
    pub driver_kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct WinMicEndpointView {
    pub supported: bool,
    pub driver_ready: bool,
    pub selected_device: Option<String>,
    pub active_device: Option<String>,
    pub devices: Vec<WinMicCandidateView>,
    pub install_hint: Option<String>,
}

#[cfg(desktop)]
fn map_mic_view(v: p2pcli_screen::MicEndpointView) -> WinMicEndpointView {
    WinMicEndpointView {
        supported: v.supported,
        driver_ready: v.driver_ready,
        selected_device: v.selected_device,
        active_device: v.active_device,
        devices: v
            .devices
            .into_iter()
            .map(|d| WinMicCandidateView {
                id: d.id,
                name: d.name,
                is_default: d.is_default,
                is_virtual: d.is_virtual,
                driver_kind: match d.driver_kind {
                    p2pcli_screen::VirtualMicDriverKind::VirtualDriversAudio => "virtual_drivers_audio",
                    p2pcli_screen::VirtualMicDriverKind::VbCable => "vb_cable",
                    p2pcli_screen::VirtualMicDriverKind::VoiceMeeter => "voicemeeter",
                    p2pcli_screen::VirtualMicDriverKind::OtherVirtual => "other_virtual",
                    p2pcli_screen::VirtualMicDriverKind::Physical => "physical",
                }
                .to_string(),
            })
            .collect(),
        install_hint: v.install_hint,
    }
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn win_vdd_status() -> Result<p2pcli_core::vdd::VddStatusView, String> {
    tokio::task::spawn_blocking(p2pcli_screen::win_vdd_status)
        .await
        .map_err(|e| format!("{e}"))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn win_vdd_status() -> Result<p2pcli_core::vdd::VddStatusView, String> {
    Ok(p2pcli_core::vdd::VddStatusView::default())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn win_vdd_install() -> Result<p2pcli_core::vdd::VddStatusView, String> {
    tokio::task::spawn_blocking(p2pcli_screen::win_vdd_install)
        .await
        .map_err(|e| format!("{e}"))?
        .map_err(|e| format!("{e:#}"))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn win_vdd_install() -> Result<p2pcli_core::vdd::VddStatusView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn win_vdd_set_enabled(enabled: bool) -> Result<p2pcli_core::vdd::VddStatusView, String> {
    tokio::task::spawn_blocking(move || p2pcli_screen::win_vdd_set_enabled(enabled))
        .await
        .map_err(|e| format!("{e}"))?
        .map_err(|e| format!("{e:#}"))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn win_vdd_set_enabled(_enabled: bool) -> Result<p2pcli_core::vdd::VddStatusView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn win_mic_status() -> Result<WinMicEndpointView, String> {
    tokio::task::spawn_blocking(|| map_mic_view(p2pcli_screen::win_mic_status()))
        .await
        .map_err(|e| format!("{e}"))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn win_mic_status() -> Result<WinMicEndpointView, String> {
    Ok(WinMicEndpointView::default())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn win_mic_select(state: State<'_, AppState>, device: Option<String>) -> Result<WinMicEndpointView, String> {
    let cleaned = device.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    {
        let _gate = state.config_gate.lock().await;
        let mut s = state.settings.lock().unwrap().clone();
        s.screen_mic_device = cleaned.clone();
        let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
        p2pcli_core::store::write_private(&settings_path(&state.data_dir), &bytes)
            .map_err(|e| format!("保存虚拟麦克风设备选择失败：{e:#}"))?;
        *state.settings.lock().unwrap() = s;
    }
    tokio::task::spawn_blocking(move || map_mic_view(p2pcli_screen::win_mic_select(cleaned)))
        .await
        .map_err(|e| format!("{e}"))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn win_mic_select(_device: Option<String>) -> Result<WinMicEndpointView, String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[tauri::command]
pub(crate) fn screen_close(state: State<'_, AppState>, screen_id: u64) {
    // 丢掉发送端，对方读到流结束就停
    let removed_ep = state.screens.lock().unwrap().remove(&screen_id).map(|e| e.endpoint_id.clone());
    if let Some(ep) = removed_ep {
        sync_endpoint_clip_pause(&state, &ep);
    }
}

#[cfg(desktop)]
pub(crate) fn has_active_clip_for_endpoint(state: &AppState, endpoint_id: &str) -> bool {
    state
        .screens
        .lock()
        .unwrap()
        .values()
        .any(|e| e.endpoint_id == endpoint_id && e.clip.as_ref().is_some_and(|c| c.enabled()))
}

#[cfg(not(desktop))]
#[allow(dead_code)]
pub(crate) fn has_active_clip_for_endpoint(_state: &AppState, _endpoint_id: &str) -> bool {
    false
}

fn sync_endpoint_clip_pause(state: &AppState, endpoint_id: &str) {
    crate::sync_clip_pause_for_endpoint(state, endpoint_id, has_active_clip_for_endpoint(state, endpoint_id));
}

/// 桌面端启动时挂上本机的远程画面实现
#[cfg(desktop)]
pub(crate) fn attach_backend(node: &p2pcli_core::node::Node) {
    CAPTURE_AT_LAUNCH.get_or_init(|| p2pcli_screen::permissions().capture);
    if let Some(backend) = p2pcli_screen::backend() {
        node.host.set_screen_backend(backend);
    }
}

/// 一路正在看的画面
pub(crate) struct ScreenEntry {
    /// 哪个窗口在看：窗口关了就按窗口名停掉
    window: String,
    /// 走的哪条连接：画面开着时这条连接不断
    conn_id: u64,
    endpoint_id: String,
    /// 发给对方的消息（确认、键鼠）；丢掉就停
    tx: mpsc::UnboundedSender<ViewerMsg>,
    /// 剪贴板互通（对方同意了才有）
    clip: Option<Arc<ViewerClip>>,
    /// 对方给的声音号：0 是对方不传声音
    audio_token: u64,
    /// 对方给的反向麦克风接收号：0 是不支持或未开启
    mic_token: u64,
    /// 往窗口送画面、声音的通道
    events: Channel<InvokeResponseBody>,
    /// 正在收声音的任务（静音时没有）
    audio: Option<tauri::async_runtime::JoinHandle<()>>,
    /// 反向麦克风 PCM 上行通道（默认关闭，手动开麦才分配）
    mic_tx: Option<mpsc::Sender<Vec<f32>>>,
    mic_task: Option<tauri::async_runtime::JoinHandle<()>>,
}

impl Drop for ScreenEntry {
    fn drop(&mut self) {
        // 不看了：声音和反向麦克风流也一并停掉
        if let Some(task) = self.audio.take() {
            task.abort();
        }
        if let Some(task) = self.mic_task.take() {
            task.abort();
        }
    }
}

pub(crate) type ScreenSenders = std::collections::HashMap<u64, ScreenEntry>;

/// 画面窗口关掉了：丢掉它的发送端，对方读到流结束就停止抓屏
pub(crate) fn window_closed(state: &AppState, label: &str) {
    #[cfg(desktop)]
    state.screen_bounds.flush_if_dirty();
    state.screen_windows.lock().unwrap().remove(label);
    let mut removed_eps = Vec::new();
    {
        let mut screens = state.screens.lock().unwrap();
        screens.retain(|_, e| {
            if e.window == label {
                removed_eps.push(e.endpoint_id.clone());
                false
            } else {
                true
            }
        });
    }
    for ep in removed_eps {
        sync_endpoint_clip_pause(state, &ep);
    }
    #[cfg(desktop)]
    state.key_grab.remove_window(label);
}

/// 远控断线无感重连：复用还活着的连接，或者按历史设备信息直接重连已知/受信设备
#[tauri::command]
pub(crate) async fn screen_reconnect(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<crate::Connected, String> {
    {
        let remotes = state.remotes.lock().unwrap();
        if let Some((&conn_id, remote)) = remotes
            .iter()
            .filter(|(_, r)| r.info.endpoint_id == endpoint_id && !r.is_closed())
            .max_by_key(|(id, _)| *id)
        {
            return Ok(crate::Connected {
                conn_id,
                code: None,
                path: remote.path(),
                info: remote.info.clone(),
                mutual: false,
            });
        }
    }
    let id: iroh::EndpointId = endpoint_id
        .trim()
        .parse()
        .map_err(|_| "设备标识无效，无法重连".to_string())?;
    let node = state.node();
    let known = node.known_devices();
    if node.host.known_device(&endpoint_id).is_none()
        && !known.iter().any(|d| d.endpoint_id == endpoint_id)
    {
        return Err("denied: 非已知或受信设备，无法自动重连".to_string());
    }
    let known_code = known
        .into_iter()
        .find(|d| d.endpoint_id == endpoint_id)
        .and_then(|d| d.code);
    let mut used_code = None;
    let res = match known_code {
        Some(ref code) => match node.connect_code(code, None).await {
            Ok(r) => {
                used_code = Some(code.clone());
                Ok(r)
            }
            Err(p2pcli_core::client::ConnectError::Rejected(c)) => {
                Err(p2pcli_core::client::ConnectError::Rejected(c))
            }
            Err(_) => node.connect_endpoint(id, None).await,
        },
        None => node.connect_endpoint(id, None).await,
    };
    let remote = match res {
        Ok(r) => Arc::new(r),
        Err(p2pcli_core::client::ConnectError::Rejected(c)) => {
            return Err(format!("denied: {}", c.describe()));
        }
        Err(e) => return Err(format!("{e:#}")),
    };
    Ok(crate::register_remote_connection(app, &state, remote, used_code, false))
}

/// 这条连接上有没有正在看的画面。主窗口要断开时画面还在用就先不断，等画面关了再断：
/// 远程控制从设备进，不依赖终端标签，关掉标签、离开设备页都不影响正在看的画面
pub(crate) fn in_use(state: &AppState, conn_id: u64) -> bool {
    state.screens.lock().unwrap().values().any(|e| e.conn_id == conn_id)
}

/// 画面窗口用哪条连接：已经在用的那条还活着就一直用它（同一台设备后来又连了新的也不换，
/// 免得画面重开、对方再点一次同意）；断了才换成这台设备现在最新的一条
#[tauri::command]
pub(crate) fn screen_connection(state: State<'_, AppState>, endpoint_id: String, current: Option<u64>) -> Option<u64> {
    let remotes = state.remotes.lock().unwrap();
    if let Some(id) = current
        && remotes.get(&id).is_some_and(|r| r.info.endpoint_id == endpoint_id && !r.is_closed())
    {
        return Some(id);
    }
    remotes.iter().filter(|(_, r)| r.info.endpoint_id == endpoint_id && !r.is_closed()).map(|(id, _)| *id).max()
}
pub(crate) type ScreenWindows = std::collections::HashMap<String, ScreenWindow>;
