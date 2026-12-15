//! 桌面端：把核心库包成界面能调的命令，管弹窗、托盘和窗口。

mod agent_quota;
mod ai_hint;
#[cfg(desktop)]
mod autostart;
mod cli;
mod friend_relay;
mod links;
mod permissions;
mod forwards;
mod relay;
#[cfg(desktop)]
mod relay_deploy;
mod rescue;
mod screen;
mod ssh;
#[cfg(desktop)]
mod update;
mod logging;
mod modules;
mod external_sync;
mod net_fix;
mod version_sync;
mod web_ide;
mod web_window;
mod win_service;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
#[cfg(desktop)]
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use p2pcli_core::client::{ConnectError, LspEvent, RemoteHost, RemoteInfo, TermEvent};
use p2pcli_core::files::Transfer;
use p2pcli_core::host::{
    BoxFuture, Decision, FileRequest, HopRequest, HostDelegate, HostEvent, IncomingRequest,
    RelayOfferRequest, SessionSummary,
};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::path::PathInfo;
use p2pcli_core::proto::RejectCode;
pub(crate) use p2pcli_core::rendezvous::{normalize_code, parse_server};
use p2pcli_core::lan::NearbyDevice;
use p2pcli_core::presence::DeviceStatus;
use p2pcli_core::store::{RecentDevice, TrustedDevice};
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
#[cfg(desktop)]
use tauri::menu::{Menu, MenuItem};
#[cfg(desktop)]
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, oneshot};
#[cfg(desktop)]
use tracing::debug;
use tracing::{info, warn};

/// 每批推给界面的终端输出上限，太碎会拖慢界面
const OUTPUT_BATCH: usize = 64 * 1024;
/// 后端定时扫描，窗口隐藏后也继续检测；界面通过现有状态事件获取变化。
const NEARBY_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

/// Tauri externalBin is next to the app executable in both development and
/// installed builds (Contents/MacOS on macOS). It is selected at package time.
/// 软件版本（tauri.conf.json 里的），启动时记下，连接时告诉对方
static APP_VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// 便携版（程序旁边有 portable 标记文件）的数据目录；不是便携版是空
static PORTABLE_DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

/// 是不是便携版：数据放在程序旁边，不往系统里写东西（不自动加 PATH、不自动装 AI 使用说明），更新要自己下载新的 zip
pub(crate) fn portable() -> bool {
    PORTABLE_DIR.get().is_some_and(Option::is_some)
}

/// 便携版的网页缓存也放在程序旁边（不然 WebView2 默认写到系统的用户目录）
#[cfg(target_os = "windows")]
pub(crate) fn portable_webview_dir() -> Option<PathBuf> {
    PORTABLE_DIR.get()?.as_ref().map(|d| d.join("webview"))
}

/// 手机端调到桌面专用功能时的回复
#[cfg(mobile)]
pub(crate) const MOBILE_UNSUPPORTED: &str = "手机上暂不支持这个功能";

fn bundled_session_program() -> std::io::Result<Option<PathBuf>> {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    {
        let name = if cfg!(windows) { "psmux.exe" }
            else if cfg!(target_os = "linux") { "p2pcli-tmux" }
            else { "tmux" };
        Ok(Some(std::env::current_exe()?.with_file_name(name)))
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    { Ok(None) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProxyMode {
    #[default]
    Off,
    System,
    Manual,
}

fn default_autostart_off() -> bool {
    !p2pcli_core::channel::default_autostart_enabled(p2pcli_core::channel::current())
}

fn default_ai_hint_off() -> bool {
    !p2pcli_core::channel::default_ai_hint_auto(p2pcli_core::channel::current())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Settings {
    #[serde(default)]
    proxy: Option<String>,
    /// 代理模式（off / system / manual）；旧配置缺省时按是否填过 manual proxy 推断
    #[serde(default)]
    proxy_mode: Option<ProxyMode>,
    /// 关掉开机自动启动；正式版默认开启自启（`!autostart_off == true`），Canary 默认关闭
    #[serde(default = "default_autostart_off")]
    autostart_off: bool,
    /// 开机自启时弹出主窗口；默认 false（静默收敛至系统托盘）
    #[serde(default)]
    autostart_show_window: bool,
    /// 多台远控关闭单窗分页整合、每次均新开独立窗口；默认 false（开启分页整合）
    #[serde(default)]
    pub(crate) screen_single_window_off: bool,
    /// 不让配对过的设备在首页卡片上看到本机壁纸；默认给看
    #[serde(default)]
    pub(crate) wallpaper_share_off: bool,
    /// 不自动采用受信任设备借出的中继（改成什么也不做，想要可以让对方手动借）；默认自动采用
    #[serde(default)]
    pub(crate) relay_auto_adopt_off: bool,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    relay: Option<String>,
    /// 多中继节点池（官方保底＋自建/分享节点＋指纹钉选＋设备偏好）
    #[serde(default)]
    relay_pool: Option<p2pcli_core::relay::RelayPoolConfig>,
    /// 不让局域网里的其他设备看到本机；默认看得到
    #[serde(default)]
    lan_hidden: bool,
    /// 本机作为被控端时，各 AI 的自定义启动命令
    #[serde(default)]
    agent_commands: BTreeMap<String, String>,
    /// 不给本机的 AI 自动安装 p2pcli 使用说明；正式版默认装，Canary 默认不自动装
    #[serde(default = "default_ai_hint_off")]
    ai_hint_off: bool,
    /// 不让别的设备看本机画面；默认能看（受信设备直接看，别的设备要本机点同意）
    #[serde(default)]
    screen_off: bool,
    /// 别的设备只能看本机画面，不能操作键盘鼠标
    #[serde(default)]
    screen_view_only: bool,
    /// 收到的文件放在哪；不写就是系统“下载”文件夹里的 P2PCLI
    #[serde(default)]
    inbox_dir: Option<String>,
    /// macOS 第一次打开时的录屏、辅助功能权限引导已经点过“以后再说”或“完成”
    #[serde(default)]
    screen_guide_done: bool,
    /// 隐私屏：谁能开、盖上时显示什么
    #[serde(default)]
    screen_privacy: screen::PrivacySettings,
    /// 远控断开超时自动锁定本机屏幕配置（默认关闭）
    #[serde(default)]
    screen_disconnect_lock: p2pcli_core::screen::DisconnectLockConfig,
    /// 已读并同意网页版 VS Code 微软许可条款
    #[serde(default)]
    web_ide_license_accepted: bool,
    /// 关掉伴随双活牵线服务器，只连主选中的这一台
    #[serde(default)]
    dual_rendezvous_off: bool,
    /// 关掉 Windows 远程剪贴板粘贴兼容模式（CF_HDROP 智能落地）
    #[serde(default)]
    screen_clip_hdrop_off: bool,
    /// Windows 远程剪贴板 CF_HDROP 临时落地大小上限（MB）
    #[serde(default)]
    screen_clip_hdrop_max_mb: Option<u32>,
    /// 直连流量自动绑定物理网卡绕过代理 TUN
    #[serde(default)]
    bind_physical_nic: bool,
    /// 将 Tailscale / EasyTier / WireGuard 等覆盖组网虚拟网卡纳入直连候选
    #[serde(default)]
    trust_overlay_nics: bool,
    /// Windows 被控端默认写入的虚拟麦克风设备标识或名称
    #[serde(default)]
    pub(crate) screen_mic_device: Option<String>,
    /// 好友本机共享中继配置（仅桌面端可用，默认关闭且严格白名单护栏）
    #[cfg(desktop)]
    #[serde(default)]
    pub(crate) friend_relay: Option<p2pcli_core::friend_relay::FriendRelayConfig>,
    /// 临时浏览器救援默认使用的服务器地址
    #[serde(default)]
    pub(crate) rescue_server: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            proxy: None,
            proxy_mode: None,
            autostart_off: default_autostart_off(),
            autostart_show_window: false,
            screen_single_window_off: false,
            wallpaper_share_off: false,
            relay_auto_adopt_off: false,
            server: None,
            device_name: None,
            relay: None,
            relay_pool: None,
            lan_hidden: false,
            agent_commands: BTreeMap::new(),
            ai_hint_off: default_ai_hint_off(),
            screen_off: false,
            screen_view_only: false,
            inbox_dir: None,
            screen_guide_done: false,
            screen_privacy: Default::default(),
            screen_disconnect_lock: Default::default(),
            web_ide_license_accepted: false,
            dual_rendezvous_off: false,
            screen_clip_hdrop_off: false,
            screen_clip_hdrop_max_mb: None,
            bind_physical_nic: false,
            trust_overlay_nics: false,
            screen_mic_device: None,
            #[cfg(desktop)]
            friend_relay: None,
            rescue_server: None,
        }
    }
}

pub(crate) fn settings_path(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

fn load_settings(dir: &Path) -> Settings {
    std::fs::read(settings_path(dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub(crate) fn effective_proxy_mode(s: &Settings) -> ProxyMode {
    match s.proxy_mode {
        Some(m) => m,
        None => {
            if s.proxy.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                ProxyMode::Manual
            } else {
                ProxyMode::Off
            }
        }
    }
}

pub(crate) fn resolve_proxy_settings(
    s: &Settings,
) -> Result<(Option<String>, Option<p2pcli_core::proxy::SystemProxyInfo>), String> {
    match effective_proxy_mode(s) {
        ProxyMode::Off => Ok((None, None)),
        ProxyMode::System => {
            let sys = p2pcli_core::proxy::detect_system_proxy();
            let valid = sys
                .url
                .as_deref()
                .and_then(|u| p2pcli_core::proxy::parse_proxy(u).ok())
                .map(|u| u.to_string());
            Ok((valid, Some(sys)))
        }
        ProxyMode::Manual => match s.proxy.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            Some(raw) => {
                p2pcli_core::proxy::parse_proxy(raw).map_err(|e| format!("{e:#}"))?;
                Ok((Some(raw.to_string()), None))
            }
            None => Ok((None, None)),
        },
    }
}

#[cfg(desktop)]
fn desktop_autostart_registered() -> bool {
    autostart::is_registered()
}

#[cfg(not(desktop))]
fn desktop_autostart_registered() -> bool {
    false
}

/// 编译时默认的牵线服务器，打包时可以用 P2PCLI_DEFAULT_SERVER 换掉
fn default_server() -> &'static str {
    option_env!("P2PCLI_DEFAULT_SERVER").unwrap_or(p2pcli_core::rendezvous::DEFAULT_SERVER)
}

/// 牵线服务器：环境变量 > 配置文件 > 编译时默认
pub(crate) fn effective_server(s: &Settings) -> Option<String> {
    std::env::var("P2PCLI_SERVER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| s.server.clone())
        .or_else(|| Some(default_server().to_string()))
        .filter(|s| !s.trim().is_empty())
}

/// 伴随双活牵线服务器：环境变量强制单台或设置里关闭时为空，其余按主选的内置服务器自动搭配同组伴随节点
fn effective_extra_servers(s: &Settings) -> Vec<String> {
    if s.dual_rendezvous_off || std::env::var("P2PCLI_SERVER").ok().is_some_and(|v| !v.trim().is_empty()) {
        return Vec::new();
    }
    effective_server(s)
        .map(|p| p2pcli_core::rendezvous::companion_presets(&p))
        .unwrap_or_default()
}

#[derive(Serialize)]
struct ServerPreset {
    address: &'static str,
    label: &'static str,
    note: &'static str,
}

/// 设置页可选的牵线服务器；打包时换了默认服务器而它不在列表里，就放在最前面
fn server_presets() -> Vec<ServerPreset> {
    let mut list: Vec<ServerPreset> = p2pcli_core::rendezvous::SERVER_PRESETS
        .iter()
        .map(|&(address, label, note)| ServerPreset { address, label, note })
        .collect();
    let default = default_server();
    if !default.trim().is_empty() && !list.iter().any(|p| p.address == default) {
        list.insert(0, ServerPreset { address: default, label: "默认服务器", note: "安装包内置的牵线服务器" });
    }
    list
}

pub(crate) fn effective_relay_pool(s: &Settings) -> p2pcli_core::relay::RelayPoolConfig {
    if let Ok(env) = std::env::var("P2PCLI_RELAY")
        && !env.trim().is_empty()
    {
        let mut p = p2pcli_core::relay::RelayPoolConfig::from_legacy_lossy(&env);
        // 环境变量是显式覆盖：只走指定的中继，不混入官方中继（和核心里 cfg.relays 的处理一致）。
        // 全都解析不了时留着官方中继，免得一个中继都没有
        p.include_official = p.entries.is_empty();
        p.normalize();
        return p;
    }
    if let Some(pool) = &s.relay_pool {
        let mut p = pool.clone();
        p.normalize();
        return p;
    }
    if let Some(raw) = s
        .relay
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .or_else(|| option_env!("P2PCLI_DEFAULT_RELAY"))
        .filter(|r| !r.trim().is_empty())
    {
        let mut p = p2pcli_core::relay::RelayPoolConfig::from_legacy_lossy(raw);
        p.normalize();
        return p;
    }
    p2pcli_core::relay::RelayPoolConfig::default()
}

/// 中继同样：环境变量 > 节点池 / 配置文件 > 编译时默认；都没有就用 iroh 公共中继
fn effective_relay(s: &Settings) -> Option<String> {
    if let Ok(env) = std::env::var("P2PCLI_RELAY")
        && !env.trim().is_empty()
    {
        return Some(env);
    }
    if let Some(pool) = &s.relay_pool {
        let urls: Vec<&str> = pool
            .entries
            .iter()
            .filter(|e| e.enabled)
            .map(|e| e.url.trim())
            .filter(|u| !u.is_empty())
            .collect();
        if !urls.is_empty() {
            return Some(urls.join(", "));
        }
    }
    s.relay
        .clone()
        .or_else(|| option_env!("P2PCLI_DEFAULT_RELAY").map(String::from))
        .filter(|s| !s.trim().is_empty())
}

pub(crate) struct UiDelegate {
    app: AppHandle,
    pending: Mutex<HashMap<u64, oneshot::Sender<Decision>>>,
    /// 等主人决定收不收的文件
    pending_files: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
    /// 等主人决定给不给看画面
    pending_screens: Mutex<HashMap<u64, oneshot::Sender<p2pcli_core::host::ScreenDecision>>>,
    /// 等主人决定是否采用好友推送过来的中继名片
    pub(crate) pending_relay_offers: Mutex<HashMap<u64, (RelayOfferRequest, oneshot::Sender<bool>)>>,
    /// 等主人决定是否允许作为两个对称 NAT 好友的应用层加密跳板
    pub(crate) pending_hops: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
}

impl HostDelegate for UiDelegate {
    fn approve(&self, req: IncomingRequest) -> BoxFuture<Decision> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(req.id, tx);
        // 要在把窗口带到前面之前看：用户正看着软件就只弹窗；没在看（在别的软件里、窗口最小化或藏在托盘）才发系统通知
        let in_use = window_in_use(&self.app);
        show_main(&self.app);
        // 任务栏、程序坞里闪一下；手机上没有
        #[cfg(desktop)]
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
        }
        if !in_use {
            let (title, body) = if req.known {
                (
                    format!("{} 请求控制本机", req.name),
                    format!("这是你连接过的设备（{}），它现在要反过来使用本机终端。回到 P2PCLI 选择允许或拒绝。", platform_label(&req.platform)),
                )
            } else {
                ("有人请求使用你的终端".to_string(), format!("{}（{}）", req.name, platform_label(&req.platform)))
            };
            let _ = self.app.notification().builder().title(title).body(body).show();
        }
        let _ = self.app.emit("host-request", &req);
        Box::pin(async move { rx.await.unwrap_or(Decision::Deny) })
    }

    fn event(&self, ev: HostEvent) {
        if let HostEvent::RequestCancelled { id } = &ev {
            self.pending.lock().unwrap().remove(id);
            self.pending_files.lock().unwrap().remove(id);
            self.pending_screens.lock().unwrap().remove(id);
            self.pending_relay_offers.lock().unwrap().remove(id);
            self.pending_hops.lock().unwrap().remove(id);
        }
        if let HostEvent::ScreenStarted { viewer } = &ev {
            let what = if viewer.control { "正在查看并操作本机画面" } else { "正在查看本机画面" };
            let _ = self.app.notification().builder().title(format!("{} {what}", viewer.name)).body("可以在 P2PCLI 标题栏右边随时停止").show();
        }
        if let HostEvent::ScreenshotTaken { name } = &ev {
            let _ = self.app.notification().builder().title(format!("{name} 截了一张本机屏幕")).body("一般是它那边的 AI 要看你的屏幕；不想让它看，可以在 设置 → 远程控制 里关掉").show();
        }
        if let HostEvent::Connected { name, .. } = &ev {
            let _ = self
                .app
                .notification()
                .builder()
                .title("已有设备连上本机")
                .body(format!("{name} 正在使用你的终端"))
                .show();
        }
        if let HostEvent::FilesReceived { from_name, files, total, dir, .. } = &ev {
            let _ = self
                .app
                .notification()
                .builder()
                .title(format!("收到 {from_name} 发来的文件"))
                .body(format!("{files} 个文件，{}，放在 {dir}", human_size(*total)))
                .show();
        }
        if let HostEvent::VersionUpdateNotified { notice } = &ev {
            let role_label = if notice.notice.sender_role == "anchor" {
                "锚点机"
            } else {
                "主控机"
            };
            let _ = self
                .app
                .notification()
                .builder()
                .title(format!("{}（{role_label}）提醒更新 P2PCLI", notice.notice.sender_name))
                .body(format!(
                    "建议更新至 v{}（当前 v{}）。请回到 P2PCLI 确认检查更新。",
                    notice.notice.target_version, notice.current_version_when_received
                ))
                .show();
            let _ = self.app.emit("version-sync-changed", ());
        }
        if let HostEvent::RemoteUpdateRequested { notice } = &ev {
            let role_label = if notice.notice.sender_role == "anchor" {
                "锚点机"
            } else {
                "主控机"
            };
            let _ = self
                .app
                .notification()
                .builder()
                .title(format!(
                    "正执行 {}（{role_label}）的官方更新指令",
                    notice.notice.sender_name
                ))
                .body(format!(
                    "正在从官方签名通道更新至 v{}，完成后自动重启…",
                    notice.notice.target_version
                ))
                .show();
            let _ = self.app.emit("version-sync-changed", ());
            #[cfg(desktop)]
            {
                let app = self.app.clone();
                let sender_name = notice.notice.sender_name.clone();
                let target_ch = notice.notice.target_channel.clone();
                let target_ver = notice.notice.target_version.clone();
                let proxy = app
                    .try_state::<AppState>()
                    .and_then(|st| {
                        let s = st.settings.lock().unwrap().clone();
                        resolve_proxy_settings(&s).ok().and_then(|(p, _)| p)
                    });
                tauri::async_runtime::spawn(async move {
                    update::apply_official_update_headless(
                        app,
                        proxy,
                        sender_name,
                        target_ch,
                        target_ver,
                    )
                    .await;
                });
            }
        }
        if let HostEvent::ExternalSyncChanged {
            reason,
            peer_name,
            sas_code,
        } = &ev
        {
            if reason == "sas_request_received"
                && let (Some(name), Some(code)) = (peer_name, sas_code)
            {
                let _ = self
                    .app
                    .notification()
                    .builder()
                    .title(format!("收到来自 {name} 的 2FA 入网申请"))
                    .body(format!(
                        "请回到 P2PCLI「外置加密同步」核对 6 位验证码 {code} 并决定是否核准。"
                    ))
                    .show();
            }
            let _ = self.app.emit("external-sync-changed", ());
        }
        let _ = self.app.emit("host-event", &ev);
    }

    fn approve_files(&self, req: FileRequest) -> BoxFuture<bool> {
        let (tx, rx) = oneshot::channel();
        self.pending_files.lock().unwrap().insert(req.id, tx);
        show_main(&self.app);
        // 任务栏、程序坞里闪一下；手机上没有
        #[cfg(desktop)]
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
        }
        let _ = self
            .app
            .notification()
            .builder()
            .title("有设备要发文件给你")
            .body(format!("{} 想发 {} 个文件（{}）", req.name, req.files, human_size(req.total)))
            .show();
        let _ = self.app.emit("file-request", &req);
        Box::pin(async move { rx.await.unwrap_or(false) })
    }

    fn approve_screen(&self, req: p2pcli_core::host::ScreenRequest) -> BoxFuture<p2pcli_core::host::ScreenDecision> {
        self.approve_screen_request(req)
    }

    /// 本机壁纸小图：主人没关分享才给；手机、没有桌面的系统读不到就是没有
    fn wallpaper(&self, fresh: bool) -> Option<p2pcli_core::host::WallpaperImage> {
        let state = self.app.try_state::<AppState>()?;
        if state.settings.lock().unwrap().wallpaper_share_off {
            return None;
        }
        #[cfg(desktop)]
        {
            p2pcli_screen::wallpaper::thumbnail(fresh).map(|w| p2pcli_core::host::WallpaperImage { tag: w.tag, jpeg: w.jpeg })
        }
        #[cfg(mobile)]
        {
            let _ = fresh;
            None
        }
    }

    fn privacy_style(&self, viewer: &str) -> p2pcli_core::screen::PrivacyStyle {
        match self.app.try_state::<AppState>() {
            Some(state) => screen::privacy_style(&state, viewer),
            None => p2pcli_core::screen::PrivacyStyle::new(viewer),
        }
    }

    fn approve_relay_offer(&self, req: RelayOfferRequest) -> BoxFuture<bool> {
        let (tx, rx) = oneshot::channel();
        let id = req.id;
        let payload = req.clone();
        self.pending_relay_offers.lock().unwrap().insert(id, (req, tx));
        show_main(&self.app);
        #[cfg(desktop)]
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
        }
        let _ = self
            .app
            .notification()
            .builder()
            .title("好友向你借出他的中继节点")
            .body(format!(
                "{} 想共享节点「{}」，确认采用后即可接通画面与终端",
                payload.name, payload.offer.name
            ))
            .show();
        let _ = self.app.emit("relay-offer-request", &payload);
        Box::pin(async move { rx.await.unwrap_or(false) })
    }

    fn auto_adopt_relay_offer(&self, req: RelayOfferRequest) -> BoxFuture<p2pcli_core::presence::OfferReply> {
        Box::pin(friend_relay::auto_adopt(self.app.clone(), req))
    }

    fn withdraw_relay(&self, remote: String, url: String) -> BoxFuture<()> {
        Box::pin(friend_relay::withdraw(self.app.clone(), remote, url))
    }

    /// 开着“让好友借用我的网络”时，两边都是受信任设备的加密跳板直接放行（只有桌面版能开这个开关）
    fn auto_allow_hop(&self) -> bool {
        #[cfg(desktop)]
        return self
            .app
            .try_state::<AppState>()
            .is_some_and(|state| state.settings.lock().unwrap().friend_relay.as_ref().is_some_and(|c| c.enabled));
        #[cfg(mobile)]
        false
    }

    fn approve_hop(&self, req: HopRequest) -> BoxFuture<bool> {
        let (tx, rx) = oneshot::channel();
        self.pending_hops.lock().unwrap().insert(req.id, tx);
        show_main(&self.app);
        #[cfg(desktop)]
        if let Some(w) = self.app.get_webview_window("main") {
            let _ = w.request_user_attention(Some(tauri::UserAttentionType::Critical));
        }
        let _ = self
            .app
            .notification()
            .builder()
            .title("好友请求通过本机加密跳板连接")
            .body(format!(
                "{} 想经由本机仅转发端到端密文连向 {}",
                req.requester_name, req.target_name
            ))
            .show();
        let _ = self.app.emit("hop-request", &req);
        Box::pin(async move { rx.await.unwrap_or(false) })
    }
}

/// 用户正在看着 P2PCLI：窗口可见、没最小化、有键盘焦点
fn window_in_use(app: &AppHandle) -> bool {
    app.get_webview_window("main").is_some_and(|w| {
        w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false) && w.is_focused().unwrap_or(false)
    })
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn platform_label(p: &str) -> &str {
    match p {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}

enum TermCmd {
    Input(Vec<u8>),
    Resize(u16, u16),
    Close,
}

#[cfg(desktop)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
#[allow(dead_code)]
pub(crate) enum ExitReason {
    Unknown = 0,
    TrayQuit = 1,
    UserQuit = 2,
    UpdateRestart = 3,
    AppRestart = 4,
    SignalTerm = 5,
    SignalInt = 6,
    SystemLogoutOrRestart = 7,
    SystemPowerOff = 8,
}

#[cfg(desktop)]
impl ExitReason {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::TrayQuit,
            2 => Self::UserQuit,
            3 => Self::UpdateRestart,
            4 => Self::AppRestart,
            5 => Self::SignalTerm,
            6 => Self::SignalInt,
            7 => Self::SystemLogoutOrRestart,
            8 => Self::SystemPowerOff,
            _ => Self::Unknown,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::TrayQuit => "tray_quit",
            Self::UserQuit => "user_quit",
            Self::UpdateRestart => "update_restart",
            Self::AppRestart => "app_restart",
            Self::SignalTerm => "signal_term",
            Self::SignalInt => "signal_int",
            Self::SystemLogoutOrRestart => "system_logout_or_restart",
            Self::SystemPowerOff => "system_power_off",
        }
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_apple_event_quit_reason() -> Option<u32> {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};

    objc2::rc::autoreleasepool(|_| unsafe {
        let cls = AnyClass::get(c"NSAppleEventManager")?;
        let mgr: Option<Retained<AnyObject>> = msg_send![cls, sharedAppleEventManager];
        let mgr = mgr?;
        let event: Option<Retained<AnyObject>> = msg_send![&mgr, currentAppleEvent];
        let event = event?;
        // kAEQuitReason ('why?') = 0x7768_793f
        let attr: Option<Retained<AnyObject>> = msg_send![&event, attributeDescriptorForKeyword: 0x7768_793fu32];
        let attr = attr?;
        let code: u32 = msg_send![&attr, enumCodeValue];
        Some(code)
    })
}

#[cfg(target_os = "macos")]
pub(crate) fn classify_macos_exit_reason(
    recorded: ExitReason,
    ae_quit_reason: Option<u32>,
    power_off_notified: bool,
) -> ExitReason {
    if recorded != ExitReason::Unknown {
        return recorded;
    }
    if power_off_notified {
        return ExitReason::SystemPowerOff;
    }
    // kAELogOut ('logo'), kAEReallyLogOut ('rlgo'), kAERestart ('rest'),
    // kAEShutDown ('shut'), kAERestartToUpdate ('rrst'), kAEReallyShutDown ('rsdn')
    if let Some(
        0x6c6f_676f | 0x726c_676f | 0x7265_7374 | 0x7368_7574 | 0x7272_7374 | 0x7273_646e,
    ) = ae_quit_reason
    {
        return ExitReason::SystemLogoutOrRestart;
    }
    ExitReason::UserQuit
}

#[cfg(target_os = "macos")]
fn install_macos_poweroff_observer(flag: Arc<AtomicBool>) {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};

    unsafe {
        let Some(ws_cls) = AnyClass::get(c"NSWorkspace") else {
            return;
        };
        let ws: Option<Retained<AnyObject>> = msg_send![ws_cls, sharedWorkspace];
        let Some(ws) = ws else {
            return;
        };
        let center: Option<Retained<AnyObject>> = msg_send![&ws, notificationCenter];
        let Some(center) = center else {
            return;
        };
        let Some(str_cls) = AnyClass::get(c"NSString") else {
            return;
        };
        let name: Option<Retained<AnyObject>> =
            msg_send![str_cls, stringWithUTF8String: c"NSWorkspaceWillPowerOffNotification".as_ptr()];
        let Some(name) = name else {
            return;
        };
        let block = block2::RcBlock::new(move |_notif: *mut AnyObject| {
            flag.store(true, Ordering::Release);
            info!("收到 macOS NSWorkspaceWillPowerOffNotification，系统正在关机或注销");
        });
        let block_ptr: &block2::Block<dyn Fn(*mut AnyObject)> = &*block;
        let observer: Option<Retained<AnyObject>> = msg_send![
            &center,
            addObserverForName: &*name,
            object: std::ptr::null::<AnyObject>(),
            queue: std::ptr::null::<AnyObject>(),
            usingBlock: block_ptr
        ];
        if let Some(obs) = observer {
            std::mem::forget(obs);
            std::mem::forget(block);
        }
    }
}

pub(crate) struct AppState {
    pub(crate) node: RwLock<Arc<Node>>,
    pub(crate) config_gate: tokio::sync::Mutex<()>,
    pub(crate) delegate: Arc<UiDelegate>,
    pub(crate) data_dir: PathBuf,
    pub(crate) settings: Mutex<Settings>,
    pub(crate) remotes: Mutex<HashMap<u64, Arc<RemoteHost>>>,
    terms: Mutex<HashMap<u64, mpsc::UnboundedSender<TermCmd>>>,
    /// 编辑器开着的语言服务：发给它的消息走这个通道，丢掉通道它就结束
    lsps: Mutex<HashMap<u64, mpsc::UnboundedSender<String>>>,
    /// 端口转发：编号 → 转发。按设备记，关标签、断网都不停，丢掉才停（见 forwards.rs）
    forwards: Mutex<HashMap<u64, forwards::Entry>>,
    /// 反向端口转发（本机的端口接到对方电脑上，借网也是它）：编号 → (连接, 设备公钥, 转发)。连接断了一起清掉
    pub(crate) reverses: Mutex<HashMap<u64, (u64, String, p2pcli_core::reverse::ReverseForward)>>,
    /// 代码编辑器窗口：窗口标签 → 它是哪台设备的、还没取走的请求（打开哪个文件、换根目录）
    editor_windows: Mutex<HashMap<String, EditorWindow>>,
    /// 正在看的远程画面：编号 → 发给对方的消息（键鼠、确认）。丢掉就停
    screens: Mutex<screen::ScreenSenders>,
    /// 远程画面窗口：窗口标签 → 哪台设备
    screen_windows: Mutex<screen::ScreenWindows>,
    #[cfg(desktop)]
    screen_bounds: Arc<screen::ScreenBoundsStore>,
    #[cfg(desktop)]
    key_grab: screen::KeyGrabManager,
    /// 不开远程画面时的独立双向剪贴板同步会话（key = endpoint_id）
    #[cfg(desktop)]
    clip_syncs: Mutex<HashMap<String, ClipSyncEntry>>,
    /// 临时浏览器救援会话管理器（仅桌面端可用）
    #[cfg(desktop)]
    pub(crate) rescue: p2pcli_core::rescue_host::RescueHostManager,
    #[cfg(desktop)]
    exit_reason: AtomicU8,
    #[cfg(desktop)]
    exit_cleanup_done: AtomicBool,
    #[cfg(target_os = "macos")]
    power_off_notified: Arc<AtomicBool>,
    /// 主窗口已经不要、但画面、端口转发、反向转发还在用的连接：都不用了再断（见 release_if_unused）
    pub(crate) held: Mutex<std::collections::HashSet<u64>>,
    next: AtomicU64,
    /// 本机自己那条常驻连接的编号：启动时建好，一直在 remotes 里，侧边栏的“本机”用它开终端、读会话
    local_conn: AtomicU64,
}

#[cfg(desktop)]
pub(crate) struct ClipSyncEntry {
    conn_id: u64,
    endpoint_id: String,
    client: Arc<p2pcli_core::screen_clip::StandaloneClipClient>,
}

impl AppState {
    pub(crate) fn node(&self) -> Arc<Node> { self.node.read().unwrap().clone() }
    pub(crate) fn next(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn remote(&self, id: u64) -> Result<Arc<RemoteHost>, String> {
        self.remotes
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| "连接已断开".to_string())
    }
}

#[derive(Serialize)]
struct TrustedView {
    endpoint_id: String,
    #[serde(flatten)]
    device: TrustedDevice,
}

#[tauri::command]
async fn collab_request(
    state: State<'_, AppState>,
    target: Option<String>,
    request: p2pcli_core::collaboration::Request,
) -> Result<p2pcli_core::collaboration::Reply, String> {
    let node = state.node();
    p2pcli_core::collaboration::delivery::dispatch(&node, target.as_deref(), request)
        .await
        .map_err(|error| format!("{error:#}"))
}

#[tauri::command]
async fn collab_deliveries(
    state: State<'_, AppState>,
) -> Result<Vec<p2pcli_core::collaboration::delivery::Delivery>, String> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || p2pcli_core::collaboration::delivery::list(&data_dir))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("{error:#}"))
}

/// 侧边栏里的“本机”：常驻连接的编号和本机的信息
#[derive(Serialize)]
struct LocalView {
    conn_id: u64,
    info: RemoteInfo,
}

#[derive(Serialize)]
struct Overview {
    /// 本机自己，用它开本地终端
    local: Option<LocalView>,
    name: String,
    platform: String,
    endpoint_id: String,
    code: Option<String>,
    password: String,
    /// 配对密码固定了，重启也不变
    password_fixed: bool,
    /// none 表示没配牵线服务器
    server: serde_json::Value,
    /// 各牵线服务器的逐台登记状态（双活时有多条）
    servers: Vec<p2pcli_core::rendezvous::RdvServerState>,
    sessions: Vec<SessionSummary>,
    recent: Vec<RecentDevice>,
    remarks: std::collections::BTreeMap<String, p2pcli_core::store::Remarks>,
    /// 局域网里发现的设备
    nearby: Vec<NearbyDevice>,
    /// 连接历史里各台设备的在线、线路、延迟、会话列表
    devices: Vec<DeviceStatus>,
    trusted: Vec<TrustedView>,
    /// 同意过一次的设备：能在后台看延迟和自己的会话列表
    paired: Vec<TrustedView>,
    /// 收到的文件放在哪
    inbox_dir: String,
    /// 正在看本机画面的设备
    screen_viewers: Vec<p2pcli_core::screen::ScreenViewerSummary>,
}

/// UI language from the process environment: LC_ALL, then LC_MESSAGES, then LANG.
/// C and POSIX are not a user language. macOS and Windows GUI apps often leave
/// these unset; the webview language is the fallback in that case.
#[tauri::command]
fn system_locale() -> Option<String> {
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(value) = std::env::var(key) else { continue };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let lower = value.to_ascii_lowercase();
        if lower == "c" || lower == "posix" || lower.starts_with("c.") {
            continue;
        }
        return Some(value.to_string());
    }
    None
}

#[cfg(target_os = "macos")]
pub(crate) fn apply_macos_controls_visible(ns_win_ptr: usize, visible: bool) {
    use objc2_app_kit::{NSWindow, NSWindowButton};
    if ns_win_ptr == 0 {
        return;
    }
    // SAFETY: `ns_win_ptr` comes from Tauri's `WebviewWindow::ns_window()` on the main thread.
    let ns_win = unsafe { &*(ns_win_ptr as *const NSWindow) };
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(btn) = ns_win.standardWindowButton(kind) {
            btn.setHidden(!visible);
        }
    }
    if visible {
        apply_macos_traffic_lights(ns_win_ptr);
    }
}

/// macOS 红绿灯的位置（逻辑像素）：x 是左边距；y 让按钮的中心对上 44 像素高标题栏的中线
/// （实测 y=30 时中心在 28，低了 6 像素）。tauri.macos.conf.json 里主窗口的 trafficLightPosition 要和这里一样
#[cfg(target_os = "macos")]
pub(crate) const TRAFFIC_LIGHTS: (f64, f64) = (14.0, 24.0);

/// 把红绿灯摆回设好的位置。tao 只在建窗口、改标题、退出全屏时摆；别的时候（比如换屏幕、换分辨率）系统会把它们
/// 挪回默认位置，看着比标题栏里的内容高一截。启动屏结束、窗口获得焦点、改大小、换缩放比例时再摆一次。
/// 算法和 tao 的 inset_traffic_lights 一样：按钮所在的那层高度设成“按钮高 + y”，按钮横着按 x 排开
#[cfg(target_os = "macos")]
pub(crate) fn apply_macos_traffic_lights(ns_win_ptr: usize) {
    use objc2_app_kit::{NSWindow, NSWindowButton};
    if ns_win_ptr == 0 {
        return;
    }
    // SAFETY: 同上，指针来自 Tauri 的 ns_window()，在主线程上调
    let ns_win = unsafe { &*(ns_win_ptr as *const NSWindow) };
    let (x, y) = TRAFFIC_LIGHTS;
    let (Some(close), Some(mini), Some(zoom)) = (
        ns_win.standardWindowButton(NSWindowButton::CloseButton),
        ns_win.standardWindowButton(NSWindowButton::MiniaturizeButton),
        ns_win.standardWindowButton(NSWindowButton::ZoomButton),
    ) else {
        return;
    };
    // SAFETY: 只在主线程上读视图层级，按钮由窗口持有
    let Some(container) = (unsafe { close.superview() }).and_then(|v| unsafe { v.superview() }) else {
        return;
    };
    let close_rect = close.frame();
    let height = close_rect.size.height + y;
    let mut rect = container.frame();
    rect.size.height = height;
    rect.origin.y = ns_win.frame().size.height - height;
    container.setFrame(rect);
    let space = mini.frame().origin.x - close_rect.origin.x;
    for (i, button) in [close, mini, zoom].iter().enumerate() {
        let mut r = button.frame();
        r.origin.x = x + i as f64 * space;
        button.setFrameOrigin(r.origin);
    }
}

/// 窗口事件里用：全屏时红绿灯归系统管，不动
#[cfg(target_os = "macos")]
fn reapply_traffic_lights<R: tauri::Runtime>(window: &tauri::Window<R>) {
    if window.is_fullscreen().unwrap_or(false) {
        return;
    }
    let win = window.clone();
    let _ = window.run_on_main_thread(move || {
        if let Ok(ptr) = win.ns_window() {
            apply_macos_traffic_lights(ptr as usize);
        }
    });
}

/// 启动屏期间隐藏/恢复主窗口的原生窗口控件（macOS 红绿灯）。
#[tauri::command]
fn set_window_controls_visible(window: tauri::WebviewWindow, visible: bool) {
    #[cfg(target_os = "macos")]
    {
        let win = window.clone();
        let _ = window.run_on_main_thread(move || {
            if let Ok(ptr) = win.ns_window() {
                apply_macos_controls_visible(ptr as usize, visible);
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (window, visible);
}

#[tauri::command]
fn overview(state: State<'_, AppState>) -> Overview {
    let node = state.node();
    let server = match &node.rdv {
        None => serde_json::json!({ "state": "none" }),
        Some(r) => serde_json::to_value(r.status()).unwrap_or_default(),
    };
    let local = {
        let conn_id = state.local_conn.load(Ordering::Relaxed);
        state.remotes.lock().unwrap().get(&conn_id).map(|r| {
            // 设备名可以在设置里改，这里取最新的
            let mut info = r.info.clone();
            info.name = node.me.name.clone();
            LocalView { conn_id, info }
        })
    };
    Overview {
        local,
        name: node.me.name.clone(),
        platform: node.me.platform.clone(),
        endpoint_id: node.id().to_string(),
        code: node.rdv.as_ref().and_then(|r| r.code()),
        password: node.host.password(),
        password_fixed: node.host.password_fixed(),
        server,
        servers: node.rdv.as_ref().map(|r| r.servers()).unwrap_or_default(),
        sessions: node.host.sessions(),
        screen_viewers: node.host.screen_viewers(),
        recent: node.recent.list(),
        remarks: node.recent.remarks(),
        nearby: node.nearby(),
        devices: node.devices(),
        inbox_dir: node.files.inbox_root().display().to_string(),
        paired: node
            .host
            .paired
            .list()
            .into_iter()
            .map(|(endpoint_id, device)| TrustedView { endpoint_id, device })
            .collect(),
        trusted: node
            .host
            .trust
            .list()
            .into_iter()
            .map(|(endpoint_id, device)| TrustedView {
                endpoint_id,
                device,
            })
            .collect(),
    }
}

#[tauri::command]
async fn scan_nearby(state: State<'_, AppState>) -> Result<Vec<NearbyDevice>, String> {
    let node = state.node();
    let lan = node.lan.as_ref().ok_or_else(|| "局域网发现未启用".to_string())?;
    lan.scan(node.id()).await.map_err(|error| format!("{error:#}"))
}

#[tauri::command]
fn system_permissions() -> Vec<permissions::SystemPermission> {
    permissions::list()
}

#[tauri::command]
async fn request_system_permission(state: State<'_, AppState>, permission: String) -> Result<Vec<permissions::SystemPermission>, String> {
    permissions::request(&permission, &state).await
}

#[tauri::command]
fn open_system_settings(permission: String) -> Result<(), String> {
    if permission != "local_network" {
        return Err(format!("未知的系统权限：{permission}"));
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork")
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("打开系统设置失败：{e}"))?;
        return Ok(());
    }
    #[allow(unreachable_code)]
    Err("当前系统没有可打开的系统权限设置".into())
}

/// 记住的某台设备的壁纸小图（JPEG 原始字节），首页卡片用；没有就是空的
#[tauri::command]
fn device_wallpaper(state: State<'_, AppState>, endpoint_id: String) -> tauri::ipc::Response {
    tauri::ipc::Response::new(state.node().recent.wallpaper(&endpoint_id).unwrap_or_default())
}

#[tauri::command]
async fn diagnose(state: State<'_, AppState>) -> Result<p2pcli_core::diag::Diagnosis, String> {
    let mut d = p2pcli_core::diag::diagnose(&state.node()).await;
    d.os_ipv6 = net_fix::inspect_os_ipv6(&d.interfaces).await;
    p2pcli_core::diag::recompute_checkup(&mut d);
    Ok(d)
}

#[tauri::command]
async fn repair_os_ipv6() -> Result<net_fix::OsFixResult, String> {
    net_fix::repair_os_ipv6().await
}

#[tauri::command]
fn open_router_admin(url: String) -> Result<(), String> {
    links::open_router_admin(&url)
}

#[derive(Serialize)]
struct NetworkBoostSettings {
    bind_physical_nic: bool,
    trust_overlay_nics: bool,
}

#[tauri::command]
fn get_network_boost(state: State<'_, AppState>) -> NetworkBoostSettings {
    let s = state.settings.lock().unwrap();
    NetworkBoostSettings {
        bind_physical_nic: s.bind_physical_nic,
        trust_overlay_nics: s.trust_overlay_nics,
    }
}

pub(crate) async fn persist_and_apply_settings(
    state: &AppState,
    _gate: &tokio::sync::MutexGuard<'_, ()>,
    s: Settings,
    err_prefix: &str,
) -> Result<(), String> {
    let resolved_pool = effective_relay_pool(&s);
    resolved_pool.validate().map_err(|e| format!("{e:#}"))?;
    let s_for_proxy = s.clone();
    let (resolved_proxy, _) = tokio::task::spawn_blocking(move || resolve_proxy_settings(&s_for_proxy))
        .await
        .map_err(|e| format!("{err_prefix}：{e}"))??;
    let cfg = NodeConfig {
        data_dir: state.data_dir.clone(),
        session_program: bundled_session_program().map_err(|e| e.to_string())?,
        device_name: s.device_name.clone(),
        server: effective_server(&s),
        extra_servers: effective_extra_servers(&s),
        proxy: resolved_proxy,
        bind_physical_nic: s.bind_physical_nic,
        trust_overlay_nics: s.trust_overlay_nics,
        relay_pool: Some(resolved_pool),
        lan: true,
        lan_visible: cfg!(desktop) && !s.lan_hidden,
        agent_commands: s.agent_commands.clone(),
        app_version: APP_VERSION.get().cloned(),
        portable: portable(),
        runtime_mode: Some(if cfg!(mobile) { "mobile" } else { "gui" }.into()),
        inbox_dir: s.inbox_dir.as_ref().map(PathBuf::from),
        ..Default::default()
    };
    let old = state.node();
    let transport_changed = old.transport_changed(&cfg);
    let next = old
        .prepare_update(cfg, state.delegate.clone())
        .await
        .map_err(|e| format!("{err_prefix}：{e:#}"))?;
    let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    if let Err(e) = p2pcli_core::store::write_private(&settings_path(&state.data_dir), &bytes) {
        if transport_changed {
            if !Arc::ptr_eq(&old.hop, &next.hop) {
                next.hop.shutdown();
            }
            next.endpoint.close().await;
        }
        return Err(format!("保存设置失败，当前配置未更改：{e:#}"));
    }
    old.stop_rendezvous().await;
    next.activate();
    *state.node.write().unwrap() = next;
    *state.settings.lock().unwrap() = s;
    if transport_changed {
        let current_hop = state.node().hop.clone();
        if !Arc::ptr_eq(&old.hop, &current_hop) {
            old.hop.shutdown();
        }
        old.endpoint.close().await;
    }
    Ok(())
}

#[tauri::command]
async fn set_network_boost(
    state: State<'_, AppState>,
    bind_physical_nic: bool,
    trust_overlay_nics: bool,
) -> Result<NetworkBoostSettings, String> {
    let gate = state.config_gate.lock().await;
    let mut s = state.settings.lock().unwrap().clone();
    s.bind_physical_nic = bind_physical_nic;
    s.trust_overlay_nics = trust_overlay_nics;
    persist_and_apply_settings(&state, &gate, s, "应用直连加速设置失败").await?;
    Ok(NetworkBoostSettings {
        bind_physical_nic,
        trust_overlay_nics,
    })
}

/// 开了“直连绑定物理网卡”后 socket 绑的是具体 IP：换 Wi-Fi、DHCP 换地址后那个 socket 就废了，
/// 直连全挂只剩中继。定时看一眼，地址没了就用同一份配置重建网络
fn watch_physical_nic(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let state = app.state::<AppState>();
            if !state.node().physical_binding_stale() {
                continue;
            }
            let _gate = state.config_gate.lock().await;
            let old = state.node();
            // 拿锁期间可能刚被设置页重建过
            if !old.physical_binding_stale() {
                continue;
            }
            info!("物理网卡地址变了，重新绑定直连网络");
            match old.prepare_update(old.config().clone(), state.delegate.clone()).await {
                Ok(next) => {
                    let hop_changed = !Arc::ptr_eq(&old.hop, &next.hop);
                    old.stop_rendezvous().await;
                    next.activate();
                    *state.node.write().unwrap() = next;
                    if hop_changed {
                        old.hop.shutdown();
                    }
                    old.endpoint.close().await;
                }
                Err(e) => warn!("重新绑定物理网卡失败，稍后再试：{e:#}"),
            }
        }
    });
}

#[tauri::command]
async fn show_logs(state: State<'_, AppState>) -> Result<(), String> {
    let path = state.data_dir.join("p2pcli.log");
    if !path.is_file() { return Err("日志文件尚未生成".into()); }
    #[cfg(windows)]
    {
        // Explorer is a persistent UI process; do not wait for it to exit.
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display())).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        let mut command = tokio::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
        if cfg!(target_os = "macos") { command.arg("-R").arg(&path); }
        else { command.arg(&state.data_dir); }
        command.kill_on_drop(true);
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), command.status()).await
            .map_err(|_| "打开日志位置超时".to_string())?.map_err(|e| e.to_string())?;
        if !status.success() { return Err(format!("打开日志位置失败：{status}")); }
    }
    Ok(())
}

#[tauri::command]
fn refresh_password(state: State<'_, AppState>) -> String {
    state.node().host.regenerate_password()
}

#[cfg(desktop)]
#[tauri::command]
async fn check_update(app: AppHandle, state: State<'_, AppState>) -> Result<Option<update::UpdateView>, String> {
    let proxy = state.node().http_proxy_url().map(|u| u.to_string());
    update::check(&app, proxy).await
}

/// 手机上的更新走应用商店，软件自己不查
#[cfg(mobile)]
#[tauri::command]
async fn check_update() -> Result<Option<()>, String> {
    Ok(None)
}

#[cfg(desktop)]
#[tauri::command]
async fn install_update(app: AppHandle, progress: Channel<update::UpdateProgress>) -> Result<(), String> {
    update::install(&app, progress).await
}

#[cfg(mobile)]
#[tauri::command]
async fn install_update() -> Result<(), String> {
    Err(MOBILE_UNSUPPORTED.into())
}

#[tauri::command]
fn set_password_fixed(state: State<'_, AppState>, fixed: bool) -> Result<(), String> {
    state.node().host.set_password_fixed(fixed).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn respond_request(state: State<'_, AppState>, id: u64, allow: bool, trust: bool) {
    if let Some(tx) = state.delegate.pending.lock().unwrap().remove(&id) {
        let _ = tx.send(if allow {
            Decision::Allow { trust }
        } else {
            Decision::Deny
        });
    }
}

#[tauri::command]
fn respond_files(state: State<'_, AppState>, id: u64, accept: bool) {
    if let Some(tx) = state.delegate.pending_files.lock().unwrap().remove(&id) {
        let _ = tx.send(accept);
    }
}

/// 在后台给一台设备发文件，返回传输编号；进度从 transfers 事件里看
#[tauri::command]
async fn send_files(state: State<'_, AppState>, target: String, paths: Vec<String>) -> Result<String, String> {
    let node = state.node();
    let device = node.find_device(&target).map_err(|e| format!("{e:#}"))?;
    node.start_send(&device, paths.into_iter().map(PathBuf::from).collect()).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn transfers(state: State<'_, AppState>) -> Vec<Transfer> {
    state.node().files.transfers()
}

/// 生成自包含连接票据（不依赖牵线服务器，可贴给对方直接连）
#[tauri::command]
async fn connect_ticket(state: State<'_, AppState>, include_password: Option<bool>) -> Result<String, String> {
    state
        .node()
        .connect_ticket(include_password.unwrap_or(false))
        .await
        .map_err(|e| format!("{e:#}"))
}

/// 选一个本地文件夹用来存放拉回来的文件
#[cfg(desktop)]
#[tauri::command]
async fn pick_local_dir(app: AppHandle, title: Option<String>) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = oneshot::channel();
    let heading = title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("选存到本地哪个文件夹");
    app.dialog().file().set_title(heading).pick_folder(move |picked| {
        let _ = tx.send(picked);
    });
    let Some(picked) = rx.await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let dir = picked.into_path().map_err(|e| e.to_string())?;
    Ok(Some(dir.display().to_string()))
}

#[cfg(mobile)]
#[tauri::command]
async fn pick_local_dir() -> Result<Option<String>, String> {
    Err(MOBILE_UNSUPPORTED.into())
}

/// 从已连上的远程设备拉取选中的文件或目录到本地 `local_dir`
#[tauri::command]
async fn pull_files(state: State<'_, AppState>, conn_id: u64, remote_paths: Vec<String>, local_dir: String) -> Result<String, String> {
    let remote = state.remote(conn_id)?;
    let dir = local_dir.trim();
    if dir.is_empty() {
        return Err("没选本地保存目录".into());
    }
    state
        .node()
        .start_pull_with_remote(remote, remote_paths, PathBuf::from(dir))
        .map_err(|e| format!("{e:#}"))
}

/// 通过当前连接把本地文件或目录推到远程设备的 `remote_dir`
#[tauri::command]
async fn put_files(
    state: State<'_, AppState>,
    conn_id: u64,
    local_paths: Vec<String>,
    remote_dir: String,
    overwrite: Option<bool>,
) -> Result<String, String> {
    let remote = state.remote(conn_id)?;
    let dest = remote_dir.trim().to_string();
    if dest.is_empty() {
        return Err("没写要放到远程哪个目录".into());
    }
    state
        .node()
        .start_put_with_remote(
            remote,
            local_paths.into_iter().map(PathBuf::from).collect(),
            dest,
            overwrite.unwrap_or(true),
        )
        .map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
struct ScreenDropResult {
    transfer_id: String,
    conn_id: Option<u64>,
    mode: String,
    target: String,
    source: Option<p2pcli_core::drop_target::DropTargetSource>,
    clipboard_will_set: bool,
}

fn active_remote_for(state: &AppState, endpoint_id: &str, conn_id: Option<u64>) -> Option<(u64, Arc<RemoteHost>)> {
    let remotes = state.remotes.lock().unwrap();
    if let Some(cid) = conn_id
        && let Some(r) = remotes.get(&cid)
        && !r.is_closed()
        && !r.is_local()
        && r.info.endpoint_id == endpoint_id
    {
        return Some((cid, r.clone()));
    }
    remotes
        .iter()
        .filter(|(_, r)| !r.is_closed() && !r.is_local() && r.info.endpoint_id == endpoint_id)
        .max_by_key(|(cid, _)| *cid)
        .map(|(cid, r)| (*cid, r.clone()))
}

/// 远程画面窗口拖放文件：`mode = "inbox"` 进收件夹；`mode = "focus"` 时尽量直达对方焦点文件夹/桌面，
/// 不覆盖重名文件，并在传完后把保存路径写入对方剪贴板（旧版本或未建立终端连接时自动回退收件夹）
#[tauri::command]
async fn screen_drop_files(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
    conn_id: Option<u64>,
    paths: Vec<String>,
    mode: String,
) -> Result<ScreenDropResult, String> {
    if paths.is_empty() {
        return Err("没有可发送的文件".into());
    }
    let node = state.node();
    if mode.trim().eq_ignore_ascii_case("focus")
        && let Some((cid, remote)) = active_remote_for(&state, &endpoint_id, conn_id)
        && remote.supports_smart_drop()
        && let Ok((dest, source)) = remote.resolve_drop_target().await
    {
        let transfer_id = node
            .start_put_with_remote(
                remote.clone(),
                paths.iter().map(PathBuf::from).collect(),
                dest.clone(),
                false,
            )
            .map_err(|e| format!("{e:#}"))?;
        let watch_node = node.clone();
        let watch_remote = remote.clone();
        let watch_id = transfer_id.clone();
        let watch_dest = dest.clone();
        let watch_app = app.clone();
        tauri::async_runtime::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_millis(150));
            for _ in 0..12_000 {
                tick.tick().await;
                let Some(t) = watch_node.files.transfer(&watch_id) else {
                    break;
                };
                if t.finished() {
                    if t.state == p2pcli_core::files::TransferState::Done && !t.paths.is_empty() {
                        let count = t.paths.len();
                        let (ok, err) = match watch_remote.set_clipboard_files(t.paths).await {
                            Ok((ok, err)) => (ok, err),
                            Err(e) => (false, Some(format!("{e:#}"))),
                        };
                        let _ = watch_app.emit(
                            "screen-drop-clipboard",
                            serde_json::json!({
                                "transfer_id": watch_id,
                                "conn_id": cid,
                                "ok": ok,
                                "count": count,
                                "target": watch_dest,
                                "source": source,
                                "error": err,
                            }),
                        );
                    }
                    break;
                }
                if watch_remote.is_closed() {
                    break;
                }
            }
        });
        return Ok(ScreenDropResult {
            transfer_id,
            conn_id: Some(cid),
            mode: "focus".into(),
            target: dest,
            source: Some(source),
            clipboard_will_set: true,
        });
    }
    let device = node.find_device(&endpoint_id).map_err(|e| format!("{e:#}"))?;
    let transfer_id = node
        .start_send(&device, paths.into_iter().map(PathBuf::from).collect())
        .map_err(|e| format!("{e:#}"))?;
    Ok(ScreenDropResult {
        transfer_id,
        conn_id: None,
        mode: "inbox".into(),
        target: String::new(),
        source: None,
        clipboard_will_set: false,
    })
}

/// 手机上选好要发的文件：界面把文件内容整个传过来（文件名放在 x-file-name 头里，URL 编码），
/// 先存进缓存目录，返回存好的路径，再像普通文件一样发。安卓的系统选择框给的是 content:// 地址，
/// 不是文件路径，发文件那一套直接用不了
#[cfg(mobile)]
#[tauri::command]
fn stage_file(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<String, String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("文件内容不对".into());
    };
    let name = request.headers().get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .and_then(percent_decode)
        .ok_or("没有文件名")?;
    // 只要最后一段，不让文件名带着目录跑到缓存目录外面去
    let name = Path::new(&name).file_name().and_then(|n| n.to_str()).filter(|n| !n.is_empty() && *n != "." && *n != "..")
        .ok_or("文件名不对")?.to_string();
    // 每个文件一个子目录：同名的文件各放各的，发过去还是原来的名字
    let dir = outgoing_dir(&app)?.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| format!("存不下这个文件：{e}"))?;
    Ok(path.display().to_string())
}

#[cfg(desktop)]
#[tauri::command]
fn stage_file() -> Result<String, String> {
    Err("桌面端直接按路径发文件".into())
}

/// 手机上等着发的文件放在这；每次启动清空，发完的不会一直占地方
#[cfg(mobile)]
fn outgoing_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_cache_dir().map_err(|e| e.to_string())?.join("outgoing"))
}

/// 解开 encodeURIComponent 编出来的文件名
#[cfg(mobile)]
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 弹系统的选择框选要发的文件或文件夹，没选返回空
#[tauri::command]
async fn pick_paths(app: AppHandle, folders: bool) -> Result<Vec<String>, String> {
    use tauri_plugin_dialog::{DialogExt, FilePath};
    let (tx, rx) = oneshot::channel();
    let dialog = app.dialog().file().set_title(if folders { "选要发的文件夹" } else { "选要发的文件" });
    let done = move |picked: Option<Vec<FilePath>>| {
        let _ = tx.send(picked.unwrap_or_default());
    };
    #[cfg(desktop)]
    if folders { dialog.pick_folders(done) } else { dialog.pick_files(done) }
    // 手机的系统选择框不能选文件夹
    #[cfg(mobile)]
    if folders { return Err(MOBILE_UNSUPPORTED.into()) } else { dialog.pick_files(done) }
    let picked = rx.await.map_err(|e| e.to_string())?;
    Ok(picked.into_iter().filter_map(|p| p.into_path().ok()).map(|p| p.display().to_string()).collect())
}

/// 换收件目录：弹系统的选择框选一个文件夹；reset 是改回默认（系统“下载”文件夹里的 P2PCLI）。
/// 返回现在的收件目录，没选就是 None。只影响以后收的文件，已经收到的不挪
#[cfg(desktop)]
#[tauri::command]
async fn set_inbox_dir(app: AppHandle, state: State<'_, AppState>, reset: bool) -> Result<Option<String>, String> {
    let dir = if reset {
        None
    } else {
        use tauri_plugin_dialog::DialogExt;
        let (tx, rx) = oneshot::channel();
        let mut dialog = app.dialog().file().set_title("选收到的文件放在哪");
        let current = state.node().files.inbox_root();
        if let Some(start) = current.ancestors().find(|p| p.is_dir()) {
            dialog = dialog.set_directory(start);
        }
        dialog.pick_folder(move |picked| {
            let _ = tx.send(picked);
        });
        let Some(picked) = rx.await.map_err(|e| e.to_string())? else { return Ok(None) };
        let dir = picked.into_path().map_err(|e| e.to_string())?;
        // 先试着写一下：选了没权限的地方，现在就报，别等别人发文件来才失败
        let probe = dir.join(".p2pcli-write-test");
        tokio::fs::write(&probe, b"").await.map_err(|e| format!("这个文件夹写不进去：{}（{e}）", dir.display()))?;
        let _ = tokio::fs::remove_file(&probe).await;
        Some(dir.display().to_string())
    };
    let _gate = state.config_gate.lock().await;
    let s = {
        let mut s = state.settings.lock().unwrap().clone();
        s.inbox_dir = dir;
        s
    };
    let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    p2pcli_core::store::write_private(&settings_path(&state.data_dir), &bytes).map_err(|e| format!("保存设置失败：{e:#}"))?;
    let root = s.inbox_dir.as_ref().map(PathBuf::from).unwrap_or_else(p2pcli_core::files::default_inbox_dir);
    *state.settings.lock().unwrap() = s;
    state.node().files.set_inbox_root(root.clone());
    Ok(Some(root.display().to_string()))
}

#[cfg(mobile)]
#[tauri::command]
async fn set_inbox_dir(reset: bool) -> Result<Option<String>, String> {
    let _ = reset;
    Err(MOBILE_UNSUPPORTED.into())
}

/// 前端要发的系统通知，比如远程会话里的 AI 停下来等你确认
#[tauri::command]
fn notify(app: AppHandle, title: String, body: String) {
    let _ = app.notification().builder().title(title).body(body).show();
}

/// 在访达或资源管理器里选中这个文件；只是显示位置，不打开它
#[tauri::command]
fn reveal_path(path: String) -> Result<(), String> {
    let path = PathBuf::from(path);
    if !path.exists() {
        return Err(format!("找不到 {}", path.display()));
    }
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg("-R").arg(&path).spawn();
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(format!("/select,{}", path.display())).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(&path)).spawn();
    r.map(|_| ()).map_err(|e| format!("打不开：{e}"))
}

/// 打开一个文件夹；只认文件夹，免得误把程序当文件夹打开
#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    let path = PathBuf::from(path);
    std::fs::create_dir_all(&path).map_err(|e| format!("建文件夹失败：{e}"))?;
    if !path.is_dir() {
        return Err(format!("{} 不是文件夹", path.display()));
    }
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg("-a").arg("Finder").arg(&path).spawn();
    #[cfg(windows)]
    let r = std::process::Command::new("explorer").arg(&path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(&path).spawn();
    r.map(|_| ()).map_err(|e| format!("打不开：{e}"))
}

/// 在默认浏览器里打开本项目的 GitHub 页面；别的链接一律不开
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    links::open(&url)
}

#[tauri::command]
async fn cli_status(state: State<'_, AppState>) -> Result<cli::CliStatus, String> {
    let dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || cli::status(&dir)).await.map_err(|e| e.to_string())
}

/// 装命令行工具并加进 PATH
#[tauri::command]
async fn install_cli(state: State<'_, AppState>) -> Result<cli::CliStatus, String> {
    let dir = state.data_dir.clone();
    tauri::async_runtime::spawn_blocking(move || cli::install(&dir, true))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
struct AiHintView {
    /// 启动时自动安装和更新
    auto: bool,
    /// 本机检测到的每个 AI（按技能目录合并）和各自的情况
    rows: Vec<ai_hint::Row>,
}

fn ai_hint_view(auto: bool) -> AiHintView {
    AiHintView { auto, rows: ai_hint::rows(&ai_hint::local_targets()) }
}

/// 本机 AI 使用说明的状态：自动安装开没开、检测到哪些 AI、各装没装
#[tauri::command]
async fn ai_hint_status(state: State<'_, AppState>) -> Result<AiHintView, String> {
    let auto = !state.settings.lock().unwrap().ai_hint_off;
    tauri::async_runtime::spawn_blocking(move || ai_hint_view(auto)).await.map_err(|e| e.to_string())
}

/// 开或关“启动时自动安装”；只改这个开关，不动已经装好的文件
#[tauri::command]
async fn set_ai_hint_auto(state: State<'_, AppState>, enabled: bool) -> Result<AiHintView, String> {
    let _gate = state.config_gate.lock().await;
    let s = {
        let mut s = state.settings.lock().unwrap().clone();
        s.ai_hint_off = !enabled;
        s
    };
    let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    p2pcli_core::store::write_private(&settings_path(&state.data_dir), &bytes).map_err(|e| format!("保存设置失败：{e:#}"))?;
    *state.settings.lock().unwrap() = s;
    tauri::async_runtime::spawn_blocking(move || ai_hint_view(enabled)).await.map_err(|e| e.to_string())
}

/// 手动装、更新或删除使用说明。path 是列表里某一行的路径，不写就是全部
#[tauri::command]
async fn ai_hint_apply(state: State<'_, AppState>, action: String, path: Option<String>) -> Result<AiHintView, String> {
    let auto = !state.settings.lock().unwrap().ai_hint_off;
    tauri::async_runtime::spawn_blocking(move || {
        let all = ai_hint::local_targets();
        // 只认检测到的目标，界面传来的路径不当真，免得被拿去写别的地方
        let chosen: Vec<ai_hint::Target> = match &path {
            Some(p) => {
                let found: Vec<_> = all.iter().filter(|t| ai_hint::file_of(t).display().to_string() == *p).cloned().collect();
                if found.is_empty() {
                    return Err("没找到这个位置，可能那个 AI 已经卸载了，点重新检测".to_string());
                }
                found
            }
            None => all,
        };
        let errors = match (action.as_str(), path.is_some()) {
            ("install", true) => chosen.iter().filter_map(|t| ai_hint::install_target(t).err()).collect(),
            ("remove", true) => chosen.iter().filter_map(|t| ai_hint::remove_target(t).err()).collect(),
            ("install", false) => ai_hint::install(&chosen),
            ("remove", false) => ai_hint::remove(&chosen),
            _ => return Err(format!("不认识的操作：{action}")),
        };
        if errors.is_empty() { Ok(ai_hint_view(auto)) } else { Err(errors.join("；")) }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn kick(state: State<'_, AppState>, session: u64) -> bool {
    state.node().host.kick(session)
}

#[tauri::command]
fn remove_trusted(state: State<'_, AppState>, endpoint_id: String) -> Result<(), String> {
    state
        .node()
        .host
        .trust
        .remove(&endpoint_id)
        .map(|_| ())
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn remove_paired(state: State<'_, AppState>, endpoint_id: String) -> Result<(), String> {
    state.node().host.paired.remove(&endpoint_id).map(|_| ()).map_err(|e| format!("{e:#}"))
}

/// 马上把连接历史里的设备探一遍
#[tauri::command]
fn refresh_devices(state: State<'_, AppState>) {
    // 用户手动点的刷新：壁纸也一起重新拿
    state.node().prober.refresh_with_wallpapers();
}

#[tauri::command]
fn forget_recent(state: State<'_, AppState>, code: String) -> Result<(), String> {
    state.node().forget_recent(&code).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn set_device_remark(state: State<'_, AppState>, endpoint_id: String, remark: String) -> Result<String, String> {
    state
        .node()
        .recent
        .set_device_remark(&endpoint_id, &remark)
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn set_session_remark(
    state: State<'_, AppState>,
    endpoint_id: String,
    session_id: String,
    remark: String,
) -> Result<String, String> {
    state
        .node()
        .recent
        .set_session_remark(&endpoint_id, &session_id, &remark)
        .map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
pub(crate) struct Connected {
    pub(crate) conn_id: u64,
    pub(crate) code: Option<String>,
    pub(crate) info: RemoteInfo,
    pub(crate) path: PathInfo,
    /// 连接时勾了互相信任，并且已经记下：对方以后可以直接连本机
    pub(crate) mutual: bool,
}

#[derive(Serialize)]
pub(crate) struct ConnectFail {
    reject: Option<RejectCode>,
    message: String,
}

pub(crate) fn register_remote_connection(
    app: AppHandle,
    state: &AppState,
    remote: Arc<RemoteHost>,
    code: Option<String>,
    mutual: bool,
) -> Connected {
    // 互相信任：连上的这一刻主人明确勾了，才把对方记进本机的受信设备，它以后连本机不用密码也不用点同意
    let mutual_done = mutual
        && match remote.info.endpoint_id.parse::<iroh::EndpointId>() {
            Ok(id) => match state
                .node()
                .host
                .trust
                .add(&id, &remote.info.name, &remote.info.platform)
            {
                Ok(()) => true,
                Err(e) => {
                    warn!("记互相信任失败：{e:#}");
                    false
                }
            },
            Err(_) => false,
        };
    let conn_id = state.next();
    state.remotes.lock().unwrap().insert(conn_id, remote.clone());
    // 命令行（p2pcli exec、pull）对这台设备办事时复用这条连接，不用再弹一次同意
    state.node().adopt_remote(remote.clone());
    info!(conn_id, name = %remote.info.name, "已连上对方");
    let watch = remote.clone();
    tauri::async_runtime::spawn(async move {
        let reason = watch.closed().await;
        let state = app.state::<AppState>();
        state.remotes.lock().unwrap().remove(&conn_id);
        state.held.lock().unwrap().remove(&conn_id);
        // 端口转发不跟着连接走（下一个连接进来时重连）；反向转发挂在这条连接上，一起没了
        state.reverses.lock().unwrap().retain(|_, (conn, _, _)| *conn != conn_id);
        #[cfg(desktop)]
        {
            let mut stopped = Vec::new();
            let active = {
                let mut map = state.clip_syncs.lock().unwrap();
                map.retain(|_, entry| {
                    let drop_it = entry.conn_id == conn_id || entry.client.is_finished();
                    if drop_it {
                        stopped.push(entry.client.clone());
                    }
                    !drop_it
                });
                let mut ids: Vec<String> = map.values().map(|e| e.endpoint_id.clone()).collect();
                ids.sort();
                ids
            };
            for c in stopped {
                c.stop();
            }
            let _ = app.emit("clip-sync-changed", &active);
        }
        let _ = app.emit(
            "remote-closed",
            serde_json::json!({ "conn_id": conn_id, "reason": reason }),
        );
    });
    Connected {
        conn_id,
        code,
        path: remote.path(),
        info: remote.info.clone(),
        mutual: mutual_done,
    }
}

#[tauri::command]
async fn connect(
    app: AppHandle,
    state: State<'_, AppState>,
    target: String,
    password: Option<String>,
    mutual: Option<bool>,
) -> Result<Connected, ConnectFail> {
    let password = password.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
    let ticket = p2pcli_core::ticket::is_connect_ticket(&target);
    let code = if ticket { None } else { normalize_code(&target) };
    let res = if ticket {
        state.node().connect_ticket_str(&target, password).await
    } else {
        match &code {
            Some(c) => state.node().connect_code(c, password).await,
            // 局域网设备，或者在局域网在线的历史设备：按公钥连，不经过牵线服务器
            None if !target.contains('@') && target.trim().parse::<iroh::EndpointId>().is_ok() => {
                let id = target.trim().parse::<iroh::EndpointId>().expect("上面刚检查过");
                state.node().connect_endpoint(id, password).await
            }
            // 开发测试：直接填 公钥@地址
            None => match parse_server(&target) {
                Ok(addr) => state.node().connect_addr(addr, password).await,
                Err(_) => {
                    return Err(ConnectFail {
                        reject: None,
                        message: "设备码是 9 位数字".into(),
                    });
                }
            },
        }
    };
    let remote = match res {
        Ok(r) => Arc::new(r),
        Err(ConnectError::Rejected(c)) => {
            return Err(ConnectFail {
                reject: Some(c),
                message: c.describe().into(),
            });
        }
        Err(e) => {
            return Err(ConnectFail {
                reject: None,
                message: e.to_string(),
            });
        }
    };
    Ok(register_remote_connection(
        app,
        &state,
        remote,
        code,
        mutual.unwrap_or(false),
    ))
}

#[tauri::command]
fn disconnect(state: State<'_, AppState>, conn_id: u64) {
    // 本机那条是常驻的：标签都关了它也留着，侧边栏的“本机”还要用
    if conn_id == state.local_conn.load(Ordering::Relaxed) {
        return;
    }
    // 远程画面、端口转发、反向转发（借网）还在用：先留着，都不用了再断
    state.held.lock().unwrap().insert(conn_id);
    release_if_unused(&state, conn_id);
}

#[cfg(desktop)]
fn clip_sync_in_use(state: &AppState, conn_id: u64) -> bool {
    let mut map = state.clip_syncs.lock().unwrap();
    map.retain(|_, e| !e.client.is_finished());
    map.values().any(|e| e.conn_id == conn_id)
}

#[cfg(not(desktop))]
fn clip_sync_in_use(_state: &AppState, _conn_id: u64) -> bool {
    false
}

#[cfg(desktop)]
pub(crate) fn sync_clip_pause_for_endpoint(state: &AppState, endpoint_id: &str, paused: bool) {
    let client = state
        .clip_syncs
        .lock()
        .unwrap()
        .get(endpoint_id)
        .filter(|e| !e.client.is_finished())
        .map(|e| e.client.clone());
    if let Some(client) = client {
        client.set_paused(paused);
    }
}

#[cfg(not(desktop))]
pub(crate) fn sync_clip_pause_for_endpoint(_state: &AppState, _endpoint_id: &str, _paused: bool) {}

/// 主窗口不要了的连接：画面、端口转发、反向转发、独立剪贴板同步都不用了就断开
pub(crate) fn release_if_unused(state: &AppState, conn_id: u64) {
    if !state.held.lock().unwrap().contains(&conn_id) {
        return;
    }
    let reversing = state.reverses.lock().unwrap().values().any(|(c, _, _)| *c == conn_id);
    if screen::in_use(state, conn_id) || reversing || forwards::needs(state, conn_id) || clip_sync_in_use(state, conn_id) {
        return;
    }
    state.held.lock().unwrap().remove(&conn_id);
    info!(conn_id, "这条连接没人用了，断开");
    close_connection(state, conn_id);
}

fn close_connection(state: &AppState, conn_id: u64) {
    if let Some(r) = state.remotes.lock().unwrap().remove(&conn_id) {
        r.close();
    }
    state.reverses.lock().unwrap().retain(|_, (conn, _, _)| *conn != conn_id);
}

/// 这条连接的对方是谁：版本、系统等（远程画面窗口的连接详情用）
#[tauri::command]
fn remote_info(state: State<'_, AppState>, conn_id: u64) -> Result<RemoteInfo, String> {
    Ok(state.remote(conn_id)?.info.clone())
}

#[tauri::command]
fn path_info(state: State<'_, AppState>, conn_id: u64) -> Result<PathInfo, String> {
    Ok(state.remote(conn_id)?.path())
}

/// 连接信息卡片：线路、两头地址、收发字节和丢包计数
#[tauri::command]
fn connection_stats(state: State<'_, AppState>, conn_id: u64) -> Result<p2pcli_core::path::ConnStats, String> {
    let remote = state.remote(conn_id)?;
    Ok(remote.stats(&state.node().endpoint))
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TermStatus {
    Exited { code: Option<u32> },
    Closed { reason: Option<String> },
}

#[derive(Serialize)]
struct OpenedTerminal { term_id: u64, session_id: String }

#[tauri::command]
async fn list_terminals(state: State<'_, AppState>, conn_id: u64) -> Result<Vec<p2pcli_core::proto::TerminalSession>, String> {
    let remote = state.remote(conn_id)?;
    let sessions = remote.list_terminals().await.map_err(|e| format!("{e:#}"))?;
    // 记下来，断开以后侧边栏还能显示这台设备上有哪些会话
    if let Err(e) = state.node().recent.save_sessions(&remote.info.endpoint_id, &sessions) {
        warn!("记会话列表失败：{e:#}");
    }
    Ok(sessions)
}

#[tauri::command]
async fn end_terminal(state: State<'_, AppState>, conn_id: u64, session_id: String) -> Result<(), String> {
    state.remote(conn_id)?.end_terminal(session_id).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn list_dir(state: State<'_, AppState>, conn_id: u64, path: String) -> Result<p2pcli_core::dirs::DirListing, String> {
    state.remote(conn_id)?.list_dir(path).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn change_dir(state: State<'_, AppState>, conn_id: u64, session_id: String, path: String) -> Result<(), String> {
    state.remote(conn_id)?.change_dir(session_id, path).await.map_err(|e| format!("{e:#}"))
}

#[derive(serde::Serialize)]
struct OpenedFile {
    meta: p2pcli_core::remote_fs::FileMeta,
    text: String,
}

#[tauri::command]
async fn list_entries(state: State<'_, AppState>, conn_id: u64, path: String) -> Result<p2pcli_core::remote_fs::EntryListing, String> {
    state.remote(conn_id)?.list_entries(path).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn read_file(state: State<'_, AppState>, conn_id: u64, path: String, head: Option<bool>) -> Result<OpenedFile, String> {
    let (meta, text) = state.remote(conn_id)?.read_file(path, head.unwrap_or(false)).await.map_err(|e| format!("{e:#}"))?;
    Ok(OpenedFile { meta, text })
}

#[tauri::command]
async fn edit_op(state: State<'_, AppState>, conn_id: u64, request: p2pcli_core::remote_ops::EditRequest) -> Result<p2pcli_core::remote_ops::EditReply, String> {
    state.remote(conn_id)?.edit(request).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn write_file(state: State<'_, AppState>, conn_id: u64, path: String, text: String, bom: bool, expected: Option<String>, force: bool) -> Result<p2pcli_core::remote_fs::FileMeta, String> {
    state.remote(conn_id)?.write_file(path, text, bom, expected, force).await.map_err(|e| format!("{e:#}"))
}

/// 给编辑器窗口的一个请求：换根目录，和/或打开一个文件跳到某行
#[derive(Clone, Default, Serialize, serde::Deserialize)]
struct EditorRequest {
    #[serde(default)]
    root: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    line: Option<u32>,
    #[serde(default)]
    col: Option<u32>,
}

struct EditorWindow {
    endpoint_id: String,
    device_name: String,
    pending: Vec<EditorRequest>,
}

#[derive(Serialize)]
struct EditorBootstrap {
    endpoint_id: String,
    device_name: String,
    requests: Vec<EditorRequest>,
}

/// 编辑器窗口按设备开，同一台设备只开一个
#[cfg(desktop)]
fn editor_label(endpoint_id: &str) -> String {
    let id: String = endpoint_id.chars().filter(|c| c.is_ascii_alphanumeric()).take(24).collect();
    format!("editor-{id}")
}

/// 打开（或叫到前面）某台设备的代码编辑器窗口。initial_root 只在新开窗口时用；
/// request 是要它做的事（终端里点了文件、目录选择里点了“在编辑器中打开”）
#[cfg(mobile)]
#[tauri::command]
fn open_editor_window() -> Result<(), String> {
    // 手机上只有一个窗口，编辑器以后做成整页
    Err(MOBILE_UNSUPPORTED.into())
}

/// 必须是 async 命令：Windows 上在同步命令里建窗口会死锁（WebView2 的限制），新窗口卡住、关不掉
#[cfg(desktop)]
#[tauri::command]
async fn open_editor_window(app: AppHandle, state: State<'_, AppState>, endpoint_id: String, device_name: String, initial_root: Option<String>, request: Option<EditorRequest>) -> Result<(), String> {
    let label = editor_label(&endpoint_id);
    if let Some(window) = app.get_webview_window(&label) {
        if let Some(request) = request {
            if let Some(entry) = state.editor_windows.lock().unwrap().get_mut(&label) { entry.pending.push(request); }
            // 窗口自己来取，免得它还在加载时把事件丢了
            let _ = app.emit_to(label.as_str(), "editor-request", ());
        }
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }
    let mut pending = vec![EditorRequest { root: initial_root, ..Default::default() }];
    pending.extend(request);
    state.editor_windows.lock().unwrap().insert(label.clone(), EditorWindow { endpoint_id, device_name: device_name.clone(), pending });
    let title = format!("{device_name} — 代码编辑器");
    let builder = tauri::WebviewWindowBuilder::new(&app, &label, tauri::WebviewUrl::App("index.html?window=editor".into()))
        .title(title)
        .inner_size(1200.0, 820.0)
        .min_inner_size(640.0, 420.0);
    // 标题栏和主窗口、远程画面窗口一样自己画（编辑器顶上那一栏就是标题栏），窗口按钮用系统原生的：
    // macOS 留着红绿灯，Windows 由 window-controls 插件画原生的最小化、最大化、关闭。高度和 styles.css 里一致
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .traffic_light_position(tauri::LogicalPosition::new(TRAFFIC_LIGHTS.0, TRAFFIC_LIGHTS.1));
    #[cfg(target_os = "windows")]
    let builder = {
        use tauri_plugin_window_controls::WindowControlsBuilderExt;
        // 不写死深色：跟随系统，前端按“外观”设置再调（lib/theme.ts）
        builder.window_controls_height(44)
    };
    #[cfg(target_os = "windows")]
    let builder = match portable_webview_dir() {
        Some(dir) => builder.data_directory(dir),
        None => builder,
    };
    let built = builder.build();
    if let Err(e) = built {
        state.editor_windows.lock().unwrap().remove(&label);
        return Err(format!("打不开编辑器窗口：{e}"));
    }
    Ok(())
}

/// 编辑器窗口启动时、收到 editor-request 时调：拿到自己是哪台设备的、取走排队的请求
#[tauri::command]
fn editor_take_requests(window: tauri::WebviewWindow, state: State<'_, AppState>) -> Result<EditorBootstrap, String> {
    let mut windows = state.editor_windows.lock().unwrap();
    let entry = windows.get_mut(window.label()).ok_or("这个编辑器窗口没有登记")?;
    Ok(EditorBootstrap { endpoint_id: entry.endpoint_id.clone(), device_name: entry.device_name.clone(), requests: std::mem::take(&mut entry.pending) })
}

/// 这台设备现在用哪条连接：断开时为空，重连后换成新的
#[tauri::command]
fn editor_connection(state: State<'_, AppState>, endpoint_id: String) -> Option<u64> {
    state.remotes.lock().unwrap().iter()
        .filter(|(_, r)| r.info.endpoint_id == endpoint_id && !r.is_closed())
        .map(|(id, _)| *id)
        .max()
}

/// 对方电脑上正在监听的端口
#[tauri::command]
async fn list_ports(state: State<'_, AppState>, conn_id: u64) -> Result<Vec<p2pcli_core::ports::ListeningPort>, String> {
    state.remote(conn_id)?.list_ports().await.map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
struct ReverseView {
    id: u64,
    conn_id: u64,
    endpoint_id: String,
    /// 对方电脑上监听的端口（127.0.0.1）
    remote_port: u16,
    /// 本机的目标，主机:端口
    target: String,
    /// 借网时是代理的种类
    proxy: Option<p2pcli_core::reverse::ProxyKind>,
    connections: usize,
}

fn reverse_view(id: u64, conn_id: u64, endpoint_id: &str, f: &p2pcli_core::reverse::ReverseForward) -> ReverseView {
    ReverseView { id, conn_id, endpoint_id: endpoint_id.to_string(), remote_port: f.remote_port, target: f.target.clone(), proxy: f.proxy, connections: f.connections() }
}

#[derive(Serialize)]
struct ReverseInfo {
    /// 对方支不支持反向转发
    supported: bool,
    /// 设置里填的代理（主机:端口），借网时默认用它
    proxy: Option<String>,
}

#[tauri::command]
fn reverse_info(state: State<'_, AppState>, conn_id: u64) -> Result<ReverseInfo, String> {
    let supported = state.remote(conn_id)?.supports_reverse_forward();
    let proxy = state
        .node()
        .config()
        .proxy
        .as_deref()
        .and_then(|p| p2pcli_core::proxy::parse_proxy(p).ok())
        .and_then(|u| {
            let host = u.host_str()?.to_string();
            Some(format!("{host}:{}", u.port_or_known_default()?))
        });
    Ok(ReverseInfo { supported, proxy })
}

/// 把本机的 target（主机:端口）接到对方电脑的 127.0.0.1 上；proxy 有值时是借网，同一条连接只借一份
#[tauri::command]
async fn reverse_forward(state: State<'_, AppState>, conn_id: u64, remote_port: Option<u16>, target: String, proxy: Option<p2pcli_core::reverse::ProxyKind>) -> Result<ReverseView, String> {
    if proxy.is_some()
        && let Some((id, (_, endpoint, f))) = state.reverses.lock().unwrap().iter().find(|(_, (c, _, f))| *c == conn_id && f.proxy.is_some())
    {
        return Ok(reverse_view(*id, conn_id, endpoint, f));
    }
    let remote = state.remote(conn_id)?;
    let endpoint_id = remote.info.endpoint_id.clone();
    let forward = p2pcli_core::reverse::ReverseForward::start(remote, remote_port.unwrap_or(0), target, proxy).await.map_err(|e| format!("{e:#}"))?;
    let id = state.next();
    let view = reverse_view(id, conn_id, &endpoint_id, &forward);
    state.reverses.lock().unwrap().insert(id, (conn_id, endpoint_id, forward));
    Ok(view)
}

#[tauri::command]
fn stop_reverse(state: State<'_, AppState>, id: u64) {
    let stopped = state.reverses.lock().unwrap().remove(&id);
    if let Some((conn_id, _, forward)) = stopped {
        drop(forward);
        release_if_unused(&state, conn_id);
    }
}

/// 正在进行的反向转发；对方那边停了的顺手清掉
#[tauri::command]
fn reverse_forwards(state: State<'_, AppState>) -> Vec<ReverseView> {
    let (mut list, ended) = {
        let mut map = state.reverses.lock().unwrap();
        let ended: Vec<u64> = map.values().filter(|(_, _, f)| f.is_finished()).map(|(c, _, _)| *c).collect();
        map.retain(|_, (_, _, f)| !f.is_finished());
        (map.iter().map(|(id, (conn, endpoint, f))| reverse_view(*id, *conn, endpoint, f)).collect::<Vec<_>>(), ended)
    };
    for conn_id in ended {
        release_if_unused(&state, conn_id);
    }
    list.sort_by_key(|f| f.id);
    list
}

/// 本机自己的服务（终端里点了本机的 localhost 地址）：直接打开，不用转发
#[tauri::command]
fn open_localhost(port: u16, path: String, https: Option<bool>) -> Result<(), String> {
    links::open_localhost(port, &path, https.unwrap_or(false))
}

#[derive(Serialize)]
struct LspOpened {
    lsp_id: u64,
    server: String,
    root: String,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum LspView {
    /// 语言服务发来的一条 JSON-RPC 消息，原样转给编辑器
    Message { message: String },
    /// 语言服务结束了：自己退出、断线或出错
    Closed { reason: Option<String> },
}

/// 在对方电脑上启动语言服务（补全、跳转、报错），它发来的消息从 messages 送给编辑器
#[tauri::command]
async fn lsp_start(app: AppHandle, state: State<'_, AppState>, conn_id: u64, language: String, file: String, root: String, messages: Channel<LspView>) -> Result<LspOpened, String> {
    let (started, mut input, mut output) = state.remote(conn_id)?.open_lsp(language, file, root).await.map_err(|e| format!("{e:#}"))?;
    let lsp_id = state.next();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    state.lsps.lock().unwrap().insert(lsp_id, tx);
    tauri::async_runtime::spawn(async move {
        while let Some(message) = rx.recv().await {
            if input.send(message.as_bytes()).await.is_err() { break; }
        }
        // 编辑器不要它了：关掉输入，对方会结束语言服务
        input.close();
    });
    tauri::async_runtime::spawn(async move {
        let reason = loop {
            match output.next().await {
                Ok(Some(LspEvent::Message(message))) => {
                    if messages.send(LspView::Message { message }).is_err() { break None; }
                }
                Ok(Some(LspEvent::Exited(message))) => break Some(message),
                Ok(None) => break None,
                Err(e) => break Some(format!("{e:#}")),
            }
        };
        let _ = messages.send(LspView::Closed { reason });
        app.state::<AppState>().lsps.lock().unwrap().remove(&lsp_id);
    });
    Ok(LspOpened { lsp_id, server: started.server, root: started.root })
}

/// 按顺序发几条消息给语言服务；编辑器攒成一批发，保证改动和随后的补全请求不会乱序
#[tauri::command]
fn lsp_send(state: State<'_, AppState>, lsp_id: u64, messages: Vec<String>) -> Result<(), String> {
    let lsps = state.lsps.lock().unwrap();
    let tx = lsps.get(&lsp_id).ok_or("语言服务已经关了")?;
    for message in messages {
        tx.send(message).map_err(|_| "语言服务已经关了".to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn lsp_stop(state: State<'_, AppState>, lsp_id: u64) {
    state.lsps.lock().unwrap().remove(&lsp_id);
}

#[tauri::command]
async fn installed_agents(state: State<'_, AppState>, conn_id: u64, refresh: bool) -> Result<Vec<p2pcli_core::launchers::InstalledAgent>, String> {
    state.remote(conn_id)?.installed_agents(refresh).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn local_installed_agents(state: State<'_, AppState>, refresh: bool) -> Result<Vec<p2pcli_core::launchers::InstalledAgent>, String> {
    // 手机上没有命令行 AI，core 那边直接回空列表
    state.node().host.terminals.installed_agents(refresh).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn launch_agent(state: State<'_, AppState>, conn_id: u64, session_id: String, kind: String, allow_bypass: bool) -> Result<(), String> {
    state.remote(conn_id)?.launch_agent(session_id, kind, allow_bypass).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn choose_agent_option(state: State<'_, AppState>, conn_id: u64, session_id: String, approval_id: String, option_id: usize) -> Result<(), String> {
    state.remote(conn_id)?.choose_agent_option(session_id, approval_id, option_id).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn send_agent_message(state: State<'_, AppState>, conn_id: u64, session_id: String, kind: String, request_id: String, text: String) -> Result<(), String> {
    state.remote(conn_id)?.send_agent_message(session_id, kind, request_id, text).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn collab_bind_terminal(
    state: State<'_, AppState>,
    conn_id: u64,
    coordinator: Option<String>,
    project_id: String,
    session_id: String,
    name: String,
    agent_kind: String,
) -> Result<p2pcli_core::collaboration::model::AgentSession, String> {
    state
        .remote(conn_id)?
        .collab_bind_terminal(coordinator, project_id, session_id, name, agent_kind)
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn collab_wake_terminal(
    state: State<'_, AppState>,
    conn_id: u64,
    project_id: String,
    session_id: String,
) -> Result<(), String> {
    state
        .remote(conn_id)?
        .collab_wake_terminal(project_id, session_id)
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn collab_reconcile_artifacts(
    state: State<'_, AppState>,
    project_id: String,
    task_id: String,
) -> Result<usize, String> {
    let node = state.node();
    let groups: Vec<(String, Vec<String>)> = node
        .files
        .inbox(100)
        .into_iter()
        .map(|item| (item.from, item.paths))
        .collect();
    let store = node.host.collaboration.clone();
    tokio::task::spawn_blocking(move || store.reconcile_task_artifacts(&project_id, &task_id, &groups))
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn open_terminal(
    app: AppHandle,
    state: State<'_, AppState>,
    conn_id: u64,
    cols: u16,
    rows: u16,
    session_id: Option<String>,
    output: Channel<InvokeResponseBody>,
    status: Channel<TermStatus>,
) -> Result<OpenedTerminal, String> {
    let remote = state.remote(conn_id)?;
    // 请对方用 tmux 控制模式接会话：历史在本机，滚动不走网络；对方是旧版本或 Windows 时照旧
    let (mut input, mut out) = remote
        .attach_terminal_control(session_id, cols, rows)
        .await
        .map_err(|e| format!("{e:#}"))?;
    let session_id = out.session_id.clone();
    let term_id = state.next();
    let (tx, mut rx) = mpsc::unbounded_channel::<TermCmd>();
    state.terms.lock().unwrap().insert(term_id, tx);

    tauri::async_runtime::spawn(async move {
        while let Some(cmd) = rx.recv().await {
            let ok = match cmd {
                TermCmd::Input(b) => input.write(&b).await.is_ok(),
                TermCmd::Resize(c, r) => input.resize(c, r).await.is_ok(),
                TermCmd::Close => {
                    input.close();
                    false
                }
            };
            if !ok {
                break;
            }
        }
    });

    // 读和转发分开：读帧不能被打断，转发时把攒下的输出合成一批
    let (chunk_tx, mut chunk_rx) = mpsc::unbounded_channel::<Result<TermEvent, String>>();
    tauri::async_runtime::spawn(async move {
        loop {
            let ev = match out.next().await {
                Ok(Some(ev)) => Ok(ev),
                Ok(None) => break,
                Err(e) => Err(format!("{e:#}")),
            };
            let stop = !matches!(ev, Ok(TermEvent::Output(_)));
            if chunk_tx.send(ev).is_err() || stop {
                break;
            }
        }
    });
    tauri::async_runtime::spawn(async move {
        let mut final_status = TermStatus::Closed { reason: None };
        'outer: while let Some(first) = chunk_rx.recv().await {
            let mut next = Some(first);
            let mut batch = Vec::new();
            while let Some(item) = next.take() {
                match item {
                    Ok(TermEvent::Output(d)) => batch.extend_from_slice(&d),
                    Ok(TermEvent::Exit(code)) => {
                        final_status = TermStatus::Exited { code };
                        let _ = output.send(InvokeResponseBody::Raw(batch));
                        break 'outer;
                    }
                    Err(reason) => {
                        final_status = TermStatus::Closed {
                            reason: Some(reason),
                        };
                        let _ = output.send(InvokeResponseBody::Raw(batch));
                        break 'outer;
                    }
                }
                if batch.len() < OUTPUT_BATCH {
                    next = chunk_rx.try_recv().ok();
                }
            }
            if output.send(InvokeResponseBody::Raw(batch)).is_err() {
                break;
            }
        }
        let _ = status.send(final_status);
        app.state::<AppState>().terms.lock().unwrap().remove(&term_id);
    });
    Ok(OpenedTerminal { term_id, session_id })
}

fn send_term(state: &AppState, term_id: u64, cmd: TermCmd) {
    if let Some(tx) = state.terms.lock().unwrap().get(&term_id) {
        let _ = tx.send(cmd);
    }
}

#[tauri::command]
fn term_input(state: State<'_, AppState>, term_id: u64, data: String, binary: bool) {
    let bytes = if binary {
        // xterm 的 onBinary 给的是每个字符一个字节
        data.chars().map(|c| c as u32 as u8).collect()
    } else {
        data.into_bytes()
    };
    send_term(&state, term_id, TermCmd::Input(bytes));
}

#[tauri::command]
fn term_resize(state: State<'_, AppState>, term_id: u64, cols: u16, rows: u16) {
    send_term(&state, term_id, TermCmd::Resize(cols, rows));
}

#[tauri::command]
fn term_close(state: State<'_, AppState>, term_id: u64) {
    send_term(&state, term_id, TermCmd::Close);
}

#[derive(Serialize)]
struct SettingsView {
    proxy: Option<String>,
    proxy_mode: ProxyMode,
    detected_system_proxy: Option<String>,
    detected_system_proxy_source: String,
    effective_proxy: Option<String>,
    autostart_supported: bool,
    autostart_enabled: bool,
    autostart_silent: bool,
    autostart_registered: bool,
    autostart_managed_by_service: bool,
    server: Option<String>,
    device_name: Option<String>,
    relay: Option<String>,
    relay_pool: p2pcli_core::relay::RelayPoolConfig,
    official_relays: Vec<String>,
    effective_server: Option<String>,
    effective_relay: Option<String>,
    default_server: &'static str,
    server_presets: Vec<ServerPreset>,
    lan_visible: bool,
    /// 本机作为被控端时，各 AI 的自定义启动命令
    agent_commands: BTreeMap<String, String>,
    /// 收到的文件放在哪
    inbox_dir: String,
    /// 收件目录是自己选的，不是默认的
    inbox_custom: bool,
    /// 是否启用伴随双活牵线服务器（内置预设互通，默认开启）
    dual_rendezvous: bool,
    /// 当前主牵线服务器是否支持自动搭配内置双活
    dual_rendezvous_available: bool,
}

async fn build_settings_view(state: &AppState) -> SettingsView {
    let s = state.settings.lock().unwrap().clone();
    let node = state.node();
    let (sys_proxy, autostart_registered, autostart_managed_by_service) =
        tokio::task::spawn_blocking(|| {
            (
                p2pcli_core::proxy::detect_system_proxy(),
                desktop_autostart_registered(),
                win_service::is_service_autostart_active(),
            )
        })
        .await
        .unwrap_or_default();
    let mode = effective_proxy_mode(&s);
    let effective_proxy = node
        .config()
        .proxy
        .as_deref()
        .and_then(|p| p2pcli_core::proxy::parse_proxy(p).ok())
        .map(|u| p2pcli_core::proxy::redact_proxy_url(&u));
    SettingsView {
        proxy: s.proxy.clone(),
        proxy_mode: mode,
        detected_system_proxy: sys_proxy.url,
        detected_system_proxy_source: sys_proxy.source,
        effective_proxy,
        autostart_supported: cfg!(desktop),
        autostart_enabled: !s.autostart_off,
        autostart_silent: !s.autostart_show_window,
        autostart_registered,
        autostart_managed_by_service,
        effective_server: effective_server(&s),
        effective_relay: effective_relay(&s),
        relay_pool: effective_relay_pool(&s),
        official_relays: p2pcli_core::relay::official_relay_urls(),
        default_server: default_server(),
        server_presets: server_presets(),
        lan_visible: !s.lan_hidden,
        agent_commands: s.agent_commands.clone(),
        inbox_dir: node.files.inbox_root().display().to_string(),
        inbox_custom: s.inbox_dir.is_some(),
        dual_rendezvous: !s.dual_rendezvous_off,
        dual_rendezvous_available: effective_server(&s)
            .is_some_and(|p| !p2pcli_core::rendezvous::companion_presets(&p).is_empty()),
        server: s.server,
        device_name: s.device_name,
        relay: s.relay,
    }
}

#[tauri::command]
async fn get_settings(state: State<'_, AppState>) -> Result<SettingsView, String> {
    Ok(build_settings_view(&state).await)
}

#[tauri::command]
async fn detect_system_proxy() -> p2pcli_core::proxy::SystemProxyInfo {
    tokio::task::spawn_blocking(p2pcli_core::proxy::detect_system_proxy)
        .await
        .unwrap_or_default()
}

#[cfg(desktop)]
#[tauri::command]
async fn set_autostart(
    state: State<'_, AppState>,
    enabled: bool,
    silent: bool,
) -> Result<SettingsView, String> {
    let _gate = state.config_gate.lock().await;
    let mut s = state.settings.lock().unwrap().clone();
    s.autostart_off = !enabled;
    s.autostart_show_window = !silent;
    if !(cfg!(debug_assertions) || portable()) {
        tokio::task::spawn_blocking(move || autostart::apply(enabled, silent))
            .await
            .map_err(|e| format!("更新开机自启任务失败：{e}"))??;
    }
    let bytes = serde_json::to_vec_pretty(&s).map_err(|e| e.to_string())?;
    p2pcli_core::store::write_private(&settings_path(&state.data_dir), &bytes)
        .map_err(|e| format!("保存设置失败：{e:#}"))?;
    *state.settings.lock().unwrap() = s;
    Ok(build_settings_view(&state).await)
}

#[cfg(mobile)]
#[tauri::command]
async fn set_autostart() -> Result<SettingsView, String> {
    Err(MOBILE_UNSUPPORTED.into())
}

#[tauri::command]
async fn win_service_status(state: State<'_, AppState>) -> Result<win_service::WinServiceStatusView, String> {
    let dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || win_service::status(&dir))
        .await
        .map_err(|e| format!("{e}"))
}

#[cfg(desktop)]
#[tauri::command]
async fn win_service_install(state: State<'_, AppState>) -> Result<win_service::WinServiceStatusView, String> {
    let dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || win_service::install(&dir))
        .await
        .map_err(|e| format!("{e}"))?
}

#[cfg(mobile)]
#[tauri::command]
async fn win_service_install() -> Result<win_service::WinServiceStatusView, String> {
    Err(MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
async fn win_service_uninstall(state: State<'_, AppState>) -> Result<win_service::WinServiceStatusView, String> {
    let dir = state.data_dir.clone();
    let (restore, silent) = {
        let s = state.settings.lock().unwrap();
        (!s.autostart_off, !s.autostart_show_window)
    };
    tokio::task::spawn_blocking(move || win_service::uninstall(&dir, restore, silent))
        .await
        .map_err(|e| format!("{e}"))?
}

#[cfg(mobile)]
#[tauri::command]
async fn win_service_uninstall() -> Result<win_service::WinServiceStatusView, String> {
    Err(MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
async fn win_service_start(state: State<'_, AppState>) -> Result<win_service::WinServiceStatusView, String> {
    let dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || win_service::start(&dir))
        .await
        .map_err(|e| format!("{e}"))?
}

#[cfg(mobile)]
#[tauri::command]
async fn win_service_start() -> Result<win_service::WinServiceStatusView, String> {
    Err(MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
async fn win_service_stop(state: State<'_, AppState>) -> Result<win_service::WinServiceStatusView, String> {
    let dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || win_service::stop(&dir))
        .await
        .map_err(|e| format!("{e}"))?
}

#[cfg(mobile)]
#[tauri::command]
async fn win_service_stop() -> Result<win_service::WinServiceStatusView, String> {
    Err(MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
fn active_clip_sync_endpoints(state: &AppState) -> Vec<String> {
    let mut map = state.clip_syncs.lock().unwrap();
    map.retain(|_, e| !e.client.is_finished());
    let mut ids: Vec<String> = map.values().map(|e| e.endpoint_id.clone()).collect();
    ids.sort();
    ids
}

#[cfg(desktop)]
#[tauri::command]
fn clip_sync_list(state: State<'_, AppState>) -> Vec<String> {
    active_clip_sync_endpoints(&state)
}

#[cfg(mobile)]
#[tauri::command]
fn clip_sync_list() -> Vec<String> {
    Vec::new()
}

#[cfg(desktop)]
#[tauri::command]
async fn clip_sync_start(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
    conn_id: Option<u64>,
) -> Result<Vec<String>, String> {
    let endpoint_id = endpoint_id.trim().to_string();
    if endpoint_id.is_empty() {
        return Err("缺少目标设备标识".into());
    }
    {
        let mut map = state.clip_syncs.lock().unwrap();
        map.retain(|_, e| !e.client.is_finished());
        if map.contains_key(&endpoint_id) {
            let mut ids: Vec<String> = map.values().map(|e| e.endpoint_id.clone()).collect();
            ids.sort();
            return Ok(ids);
        }
    }
    let local_id = state.local_conn.load(Ordering::Relaxed);
    let picked = {
        let remotes = state.remotes.lock().unwrap();
        conn_id
            .filter(|&id| id != local_id)
            .and_then(|id| {
                remotes
                    .get(&id)
                    .filter(|r| r.info.endpoint_id == endpoint_id && !r.is_closed())
                    .map(|r| (id, r.clone()))
            })
            .or_else(|| {
                remotes
                    .iter()
                    .filter(|(id, r)| {
                        **id != local_id && r.info.endpoint_id == endpoint_id && !r.is_closed()
                    })
                    .max_by_key(|(id, _)| *id)
                    .map(|(id, r)| (*id, r.clone()))
            })
    };
    let (resolved_conn_id, remote) = picked.ok_or_else(|| "请先连接这台设备后再开启独立剪贴板同步".to_string())?;
    let platform = p2pcli_screen::clipboard().ok_or_else(|| "当前系统不支持剪贴板同步".to_string())?;
    let client = Arc::new(
        remote
            .open_clipboard_sync(platform)
            .await
            .map_err(|e| format!("{e:#}"))?,
    );
    if screen::has_active_clip_for_endpoint(&state, &endpoint_id) {
        client.set_paused(true);
    }
    state.clip_syncs.lock().unwrap().insert(
        endpoint_id.clone(),
        ClipSyncEntry {
            conn_id: resolved_conn_id,
            endpoint_id,
            client,
        },
    );
    let list = active_clip_sync_endpoints(&state);
    let _ = app.emit("clip-sync-changed", &list);
    Ok(list)
}

#[cfg(mobile)]
#[tauri::command]
async fn clip_sync_start() -> Result<Vec<String>, String> {
    Err(MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
fn clip_sync_stop(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<Vec<String>, String> {
    let removed = state.clip_syncs.lock().unwrap().remove(endpoint_id.trim());
    if let Some(entry) = removed {
        entry.client.stop();
        let conn_id = entry.conn_id;
        drop(entry);
        release_if_unused(&state, conn_id);
    }
    let list = active_clip_sync_endpoints(&state);
    let _ = app.emit("clip-sync-changed", &list);
    Ok(list)
}

#[cfg(mobile)]
#[tauri::command]
fn clip_sync_stop() -> Result<Vec<String>, String> {
    Err(MOBILE_UNSUPPORTED.into())
}

/// Prepare a new runtime, persist, then atomically swap the active configuration.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn save_settings(
    state: State<'_, AppState>,
    server: Option<String>,
    device_name: Option<String>,
    relay: Option<String>,
    relay_pool: Option<p2pcli_core::relay::RelayPoolConfig>,
    proxy: Option<String>,
    proxy_mode: Option<ProxyMode>,
    lan_visible: Option<bool>,
    agent_commands: Option<BTreeMap<String, String>>,
    dual_rendezvous: Option<bool>,
) -> Result<(), String> {
    let gate = state.config_gate.lock().await;
    let clean = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let agent_commands = p2pcli_core::launchers::normalize_commands(agent_commands.unwrap_or_default()).map_err(|e| format!("{e:#}"))?;
    // 先拷一份再放锁：同一条语句里连着 lock() 会等自己手里的锁，卡死
    let cur = state.settings.lock().unwrap().clone();
    let cleaned_legacy = clean(relay);
    let next_proxy = clean(proxy);
    let next_proxy_mode = match proxy_mode {
        Some(m) => Some(m),
        None => {
            if next_proxy.is_some() {
                Some(ProxyMode::Manual)
            } else if matches!(cur.proxy_mode, Some(ProxyMode::System)) {
                Some(ProxyMode::System)
            } else {
                Some(ProxyMode::Off)
            }
        }
    };
    let (next_relay, next_pool) = match relay_pool {
        Some(mut pool) => {
            pool.validate().map_err(|e| format!("{e:#}"))?;
            pool.normalize();
            let urls: Vec<&str> = pool
                .entries
                .iter()
                .filter(|e| e.enabled)
                .map(|e| e.url.trim())
                .filter(|u| !u.is_empty())
                .collect();
            let synced_legacy = (!urls.is_empty()).then(|| urls.join(", "));
            (synced_legacy, Some(pool))
        }
        None => {
            let pool = if cleaned_legacy == cur.relay && cur.relay_pool.is_some() {
                cur.relay_pool.clone()
            } else if let Some(ref raw) = cleaned_legacy {
                let mut migrated = p2pcli_core::relay::RelayPoolConfig::from_legacy_str(raw)
                    .map_err(|e| format!("{e:#}"))?;
                migrated.normalize();
                Some(migrated)
            } else {
                None
            };
            (cleaned_legacy, pool)
        }
    };
    let s = Settings {
        proxy: next_proxy,
        proxy_mode: next_proxy_mode,
        autostart_off: cur.autostart_off,
        autostart_show_window: cur.autostart_show_window,
        screen_single_window_off: cur.screen_single_window_off,
        wallpaper_share_off: cur.wallpaper_share_off,
        relay_auto_adopt_off: cur.relay_auto_adopt_off,
        server: clean(server),
        device_name: clean(device_name),
        relay: next_relay,
        relay_pool: next_pool,
        lan_hidden: !lan_visible.unwrap_or(true),
        agent_commands,
        ai_hint_off: cur.ai_hint_off,
        screen_off: cur.screen_off,
        screen_view_only: cur.screen_view_only,
        inbox_dir: cur.inbox_dir,
        screen_guide_done: cur.screen_guide_done,
        screen_privacy: cur.screen_privacy,
        screen_disconnect_lock: cur.screen_disconnect_lock,
        web_ide_license_accepted: cur.web_ide_license_accepted,
        dual_rendezvous_off: !dual_rendezvous.unwrap_or(!cur.dual_rendezvous_off),
        screen_clip_hdrop_off: cur.screen_clip_hdrop_off,
        screen_clip_hdrop_max_mb: cur.screen_clip_hdrop_max_mb,
        bind_physical_nic: cur.bind_physical_nic,
        trust_overlay_nics: cur.trust_overlay_nics,
        screen_mic_device: cur.screen_mic_device,
        #[cfg(desktop)]
        friend_relay: cur.friend_relay,
        rescue_server: cur.rescue_server,
    };
    if matches!(effective_proxy_mode(&s), ProxyMode::Manual)
        && let Some(proxy) = &s.proxy
    {
        p2pcli_core::proxy::parse_proxy(proxy).map_err(|e| format!("{e:#}"))?;
    }
    if let Some(srv) = &s.server {
        p2pcli_core::rendezvous::parse_rdv_server(srv).map_err(|e| format!("{e:#}"))?;
    }
    persist_and_apply_settings(&state, &gate, s, "应用网络配置失败").await?;

    Ok(())
}

#[cfg(desktop)]
pub(crate) fn cleanup_before_exit(app: &AppHandle, reason: ExitReason) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    if reason != ExitReason::Unknown {
        let _ = state.exit_reason.compare_exchange(
            ExitReason::Unknown as u8,
            reason as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
    if state.exit_cleanup_done.swap(true, Ordering::AcqRel) {
        debug!(reason = reason.as_str(), "退出清理已执行过，跳过重复清理");
        return;
    }

    let final_reason = {
        let stored = ExitReason::from_u8(state.exit_reason.load(Ordering::Acquire));
        if stored != ExitReason::Unknown { stored } else { reason }
    };
    let started = std::time::Instant::now();
    let host = &state.node().host;
    let active_screen_sessions = host.active_screen_count();
    let virtual_displays_before = host
        .screen_backend()
        .map_or(0, |b| b.virtual_display_count());

    state.rescue.revoke();
    let report = host.shutdown_screen_sync();
    win_service::notify_gui_exiting();

    #[cfg(target_os = "macos")]
    let keepalive_action = match final_reason {
        ExitReason::TrayQuit | ExitReason::UserQuit => {
            autostart::mark_user_quit(&state.data_dir);
            "clean_exit_no_restart"
        }
        ExitReason::SystemLogoutOrRestart => {
            autostart::clear_user_quit(&state.data_dir);
            if !portable() && autostart::spawn_aborted_quit_recovery(&state.data_dir) {
                "aborted_quit_recover_scheduled"
            } else {
                "system_logout_no_autostart"
            }
        }
        ExitReason::SystemPowerOff => "system_power_off_no_restart",
        ExitReason::UpdateRestart | ExitReason::AppRestart => {
            autostart::clear_user_quit(&state.data_dir);
            "app_restart"
        }
        ExitReason::SignalTerm | ExitReason::SignalInt | ExitReason::Unknown => {
            autostart::clear_user_quit(&state.data_dir);
            "signal_exit_keepalive_eligible"
        }
    };
    #[cfg(not(target_os = "macos"))]
    let keepalive_action = "not_applicable";

    info!(
        pid = std::process::id(),
        reason = final_reason.as_str(),
        active_screen_sessions,
        stopped_captures = report.active_captures,
        virtual_displays_before,
        cleaned_virtual_displays = report.virtual_displays,
        cleanup_elapsed_ms = started.elapsed().as_millis() as u64,
        keepalive_action,
        "应用进程退出清理完成；保留后台会话"
    );
}

#[cfg(desktop)]
pub(crate) fn window_is_visible(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .is_some_and(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
}

#[cfg(desktop)]
pub(crate) fn restart_show_window(app: &AppHandle) -> ! {
    restart_after_update(app, true);
}

#[cfg(desktop)]
pub(crate) fn restart_after_update(app: &AppHandle, show_window: bool) -> ! {
    let state = app.state::<AppState>();
    let effective_reason = {
        let stored = ExitReason::from_u8(state.exit_reason.load(Ordering::Acquire));
        if stored != ExitReason::Unknown { stored } else { ExitReason::AppRestart }
    };
    if show_window {
        autostart::mark_restart_show_window(&state.data_dir);
    }
    cleanup_before_exit(app, effective_reason);
    #[cfg(target_os = "macos")]
    if !portable() {
        let (enabled, silent) = {
            let s = state.settings.lock().unwrap();
            (!s.autostart_off, !s.autostart_show_window)
        };
        autostart::sync_macos_plist_if_registered(enabled, silent);
        if let Ok(exe) = std::env::current_exe()
            && autostart::spawn_launchd_relaunch(&exe)
        {
            info!(
                reason = effective_reason.as_str(),
                show_window,
                "已交由 LaunchAgent 重启新进程"
            );
            std::process::exit(0);
        }
    }
    app.restart();
}

#[tauri::command]
async fn restart(app: AppHandle) {
    #[cfg(desktop)]
    {
        let _ = tokio::task::spawn_blocking(move || restart_show_window(&app)).await;
    }
    #[cfg(not(desktop))]
    app.restart();
}

/// 自测脚本配置，只有调试版认 P2PCLI_SELFTEST，发给用户的正式版永远返回空
#[tauri::command]
fn selftest_config() -> Option<serde_json::Value> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let path = std::env::var_os("P2PCLI_SELFTEST")?;
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[tauri::command]
fn selftest_report(path: String, report: serde_json::Value) -> Result<(), String> {
    if !cfg!(debug_assertions) {
        return Err("正式版不支持自测".into());
    }
    let bytes = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        #[cfg(desktop)]
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 便携版的单实例：锁住数据目录里的 instance.lock，锁到程序退出（文件留着不删，下次照样锁）。
/// 锁不上说明这个便携文件夹已经有一份在跑
#[cfg(desktop)]
fn lock_portable(dir: &Path) -> bool {
    static LOCK: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();
    if std::fs::create_dir_all(dir).is_err() {
        return true;
    }
    let Ok(file) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("instance.lock")) else { return true };
    match file.try_lock() {
        Ok(()) => {
            let _ = LOCK.set(file);
            true
        }
        Err(std::fs::TryLockError::WouldBlock) => false,
        // 文件系统不支持锁（比如某些网络盘）：不拦
        Err(_) => true,
    }
}

fn init_logging(dir: &Path) {
    let file = logging::LogWriter::open(dir).ok();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "p2pcli_core=info,p2pcli_app_lib=info,p2pcli_screen=info".into());
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false);
    match file {
        Some(f) => {
            let _ = builder.with_writer(Mutex::new(f)).try_init();
        }
        None => {
            let _ = builder.try_init();
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "windows")]
    let builder = builder.plugin(tauri_plugin_window_controls::init());

    // 单实例和自动更新只有桌面端有：手机系统自己保证只开一份，更新走应用商店
    #[cfg(desktop)]
    let builder = {
        // 便携版不用单实例插件：它按软件标识认，装着安装版、安装版开着时，便携版一启动就被当成第二份退出了。
        // 便携版改成锁住自己数据目录里的一个文件：同一个便携文件夹开两份时后开的退出，和安装版能同时开
        let portable = std::env::var_os("P2PCLI_DATA_DIR").is_none().then(p2pcli_core::control::portable_data_dir).flatten();
        let builder = match portable {
            Some(dir) => {
                if !lock_portable(&dir) {
                    eprintln!("这个便携版已经开着了（{}）", dir.display());
                    std::process::exit(0);
                }
                builder
            }
            None => builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
                if !autostart::is_autostart_arg_present(&args) {
                    show_main(app);
                }
            })),
        };
        builder.plugin(tauri_plugin_updater::Builder::new().build()).manage(update::PendingUpdate::default())
    };

    // 手机：链接交给系统浏览器打开；扫桌面端显示的二维码连接
    #[cfg(mobile)]
    let builder = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_barcode_scanner::init());

    let app = builder
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // 数据目录可以用环境变量指定，方便一台机器上开两份做测试；便携版放在程序旁边
            #[cfg(desktop)]
            let portable_dir = if std::env::var_os("P2PCLI_DATA_DIR").is_none() { p2pcli_core::control::portable_data_dir() } else { None };
            #[cfg(mobile)]
            let portable_dir: Option<PathBuf> = None;
            let _ = PORTABLE_DIR.set(portable_dir.clone());
            let data_dir = match (std::env::var_os("P2PCLI_DATA_DIR"), portable_dir) {
                (Some(d), _) => PathBuf::from(d),
                (None, Some(d)) => d,
                (None, None) => app.path().app_data_dir()?,
            };
            std::fs::create_dir_all(&data_dir)?;
            init_logging(&data_dir);
            #[cfg(mobile)]
            {
                links::init(app.handle());
                // 上次没发完或者发完留下的暂存文件
                if let Ok(dir) = outgoing_dir(app.handle()) { let _ = std::fs::remove_dir_all(dir); }
            }
            let _ = APP_VERSION.set(app.package_info().version.to_string());
            info!(
                pid = std::process::id(),
                version = p2pcli_core::channel::BUILD_VERSION,
                development = cfg!(debug_assertions),
                executable = ?std::env::current_exe(),
                "应用进程启动（新一次运行）"
            );
            let settings = load_settings(&data_dir);
            #[cfg(desktop)]
            {
                // tauri.windows.conf.json 禁用了自动建窗，main 窗稍后才通过 OleInitialize 初始化 STA COM；
                // 此处绝不能提前触发 CoInitializeEx(COINIT_MULTITHREADED)，否则 builder.build() 会因 RPC_E_CHANGED_MODE 崩溃。
                p2pcli_screen::set_win_mic_device(settings.screen_mic_device.clone());
                p2pcli_screen::set_win_service_data_dir(data_dir.clone());
                // 若启用了 Windows 系统服务，先通知其停止无人值守待命 Node，确保单一 Node 互不冲突
                win_service::notify_gui_started(&data_dir);
                win_service::keep_reporting_gui(app.handle().clone());
                update::start_installer_exit_listener(app.handle().clone());
            }
            #[cfg(target_os = "macos")]
            let power_off_notified = {
                autostart::clear_user_quit(&data_dir);
                let flag = Arc::new(AtomicBool::new(false));
                install_macos_poweroff_observer(flag.clone());
                flag
            };
            #[cfg(desktop)]
            let (autostart_enabled, autostart_silent, silent_launch) = {
                let args: Vec<String> = std::env::args().collect();
                let enabled = !settings.autostart_off;
                let silent_pref = !settings.autostart_show_window;
                let force_show = autostart::consume_restart_show_window(&data_dir);
                (
                    enabled,
                    silent_pref,
                    !force_show && autostart::should_launch_silent(&args, silent_pref),
                )
            };
            let initial_proxy = match resolve_proxy_settings(&settings) {
                Ok((p, _)) => p,
                Err(e) => {
                    warn!("忽略无效代理配置，回退直连：{e}");
                    None
                }
            };
            let delegate = Arc::new(UiDelegate {
                app: app.handle().clone(),
                pending: Mutex::new(HashMap::new()),
                pending_files: Mutex::new(HashMap::new()),
                pending_screens: Mutex::new(HashMap::new()),
                pending_relay_offers: Mutex::new(HashMap::new()),
                pending_hops: Mutex::new(HashMap::new()),
            });
            let cfg = NodeConfig {
                data_dir: data_dir.clone(),
                session_program: bundled_session_program()?,
                device_name: settings.device_name.clone(),
                server: effective_server(&settings),
                extra_servers: effective_extra_servers(&settings),
                proxy: initial_proxy,
                bind_physical_nic: settings.bind_physical_nic,
                trust_overlay_nics: settings.trust_overlay_nics,
                relay_pool: Some(effective_relay_pool(&settings)),
                lan: true,
                // 手机不在局域网里显示自己：它不能被连，显示出来别人点了也连不上
                lan_visible: cfg!(desktop) && !settings.lan_hidden,
                agent_commands: settings.agent_commands.clone(),
                app_version: APP_VERSION.get().cloned(),
                portable: portable(),
                runtime_mode: Some(if cfg!(mobile) { "mobile" } else { "gui" }.into()),
                inbox_dir: settings.inbox_dir.as_ref().map(PathBuf::from),
                ..Default::default()
            };
            let node = tauri::async_runtime::block_on(Node::start(cfg, delegate.clone()))?;
            info!(id = %node.id(), "P2PCLI 已启动");
            // 远程画面的硬件实现挂到被连方上；换网络配置时 Host 沿用同一个，挂一次就够
            #[cfg(desktop)]
            {
                screen::attach_backend(&node);
                screen::apply_win_clip_config(&settings);
                node.host.set_disconnect_lock(settings.screen_disconnect_lock);
            }

            app.manage(AppState {
                node: RwLock::new(node),
                config_gate: tokio::sync::Mutex::new(()),
                delegate,
                data_dir: data_dir.clone(),
                settings: Mutex::new(settings),
                remotes: Mutex::new(HashMap::new()),
                terms: Mutex::new(HashMap::new()),
                lsps: Mutex::new(HashMap::new()),
                forwards: Mutex::new(HashMap::new()),
                reverses: Mutex::new(HashMap::new()),
                editor_windows: Mutex::new(HashMap::new()),
                screens: Mutex::new(HashMap::new()),
                screen_windows: Mutex::new(HashMap::new()),
                #[cfg(desktop)]
                screen_bounds: Arc::new(screen::ScreenBoundsStore::load(&data_dir)),
                #[cfg(desktop)]
                key_grab: screen::KeyGrabManager::default(),
                #[cfg(desktop)]
                clip_syncs: Mutex::new(HashMap::new()),
                #[cfg(desktop)]
                rescue: rescue::create_manager(app.handle().clone()),
                #[cfg(desktop)]
                exit_reason: AtomicU8::new(ExitReason::Unknown as u8),
                #[cfg(desktop)]
                exit_cleanup_done: AtomicBool::new(false),
                #[cfg(target_os = "macos")]
                power_off_notified: power_off_notified.clone(),
                held: Mutex::new(Default::default()),
                next: AtomicU64::new(1),
                local_conn: AtomicU64::new(0),
            });

            #[cfg(desktop)]
            {
                friend_relay::auto_start(app.handle());
                friend_relay::spawn_auto_share(app.handle());
            }

            // 本机自己也是一台能开终端的设备：建一条常驻连接，不走网络。手机上没有本机终端，local_conn 留 0
            #[cfg(desktop)]
            {
                let state = app.state::<AppState>();
                let local = tauri::async_runtime::block_on(state.node().local_remote());
                let conn_id = state.next();
                state.remotes.lock().unwrap().insert(conn_id, Arc::new(local));
                state.local_conn.store(conn_id, Ordering::Relaxed);
            }

            // 记住的端口转发：本机端口先听起来，有连接进来再连对方
            forwards::restore(app.handle());

            watch_physical_nic(app.handle().clone());

            #[cfg(desktop)]
            update::auto_install_for_test(app.handle());

            // 本机控制口：终端里的 p2pcli 通过它让软件发文件、列设备
            let handle = app.handle().clone();
            let source: p2pcli_core::control::NodeSource = Arc::new(move || handle.state::<AppState>().node());
            if let Err(e) = tauri::async_runtime::block_on(p2pcli_core::control::serve(&data_dir, source)) {
                warn!("本机控制口没起来，命令行 p2pcli 用不了：{e:#}");
            }
            // 装命令行 p2pcli、给本机的 AI 装使用说明，它们新开的会话就知道怎么用。手机上没有终端和命令行 AI
            #[cfg(desktop)]
            {
                let dir = data_dir.clone();
                // 便携版与 Canary 不在启动时自动覆写全局命令行、SSH 配置与 AI 使用说明
                let portable = portable();
                let canary = p2pcli_core::channel::is_canary();
                let auto_global = p2pcli_core::channel::should_auto_install_global_entries(
                    p2pcli_core::channel::current(),
                    portable,
                );
                if portable {
                    info!(dir = %data_dir.display(), "便携版：数据放在程序旁边");
                }
                if canary {
                    info!("Canary 通道：跳过启动时自动覆写全局命令行、SSH 配置与 AI 使用说明");
                }
                std::thread::spawn(move || {
                    if auto_global {
                        cli::auto_install(&dir);
                    } else if canary && !portable {
                        // Canary 不覆写正式版 p2pcli，仅安装不冲突的 p2pcli-canary 独立入口
                        cli::auto_install_canary_alias(&dir);
                    }
                    // 命令行装好以后：已经生成过的 SSH 配置按现在的格式重写一遍（Canary 不碰全局 ~/.ssh/p2pcli_hosts）
                    if !canary {
                        ssh::refresh(&dir);
                    }
                });
                let hint_on = auto_global && !app.state::<AppState>().settings.lock().unwrap().ai_hint_off;
                std::thread::spawn(move || ai_hint::auto_install(hint_on));
                autostart::auto_sync_on_startup(autostart_enabled, autostart_silent, portable);
            }

            #[cfg(all(desktop, unix))]
            {
                let sig_app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use tokio::signal::unix::{SignalKind, signal};
                    let mut sigterm = signal(SignalKind::terminate()).ok();
                    let mut sigint = signal(SignalKind::interrupt()).ok();
                    let (reason, raw_code) = tokio::select! {
                        _ = async {
                            match sigterm.as_mut() {
                                Some(s) => s.recv().await,
                                None => std::future::pending().await,
                            }
                        } => (ExitReason::SignalTerm, 143),
                        _ = async {
                            match sigint.as_mut() {
                                Some(s) => s.recv().await,
                                None => std::future::pending().await,
                            }
                        } => (ExitReason::SignalInt, 130),
                    };
                    #[cfg(target_os = "macos")]
                    let (effective_reason, exit_code) = {
                        let power_off = sig_app
                            .try_state::<AppState>()
                            .is_some_and(|st| st.power_off_notified.load(Ordering::Acquire));
                        if power_off {
                            (ExitReason::SystemPowerOff, 0)
                        } else {
                            (reason, raw_code)
                        }
                    };
                    #[cfg(not(target_os = "macos"))]
                    let (effective_reason, exit_code) = (reason, raw_code);

                    info!(reason = effective_reason.as_str(), exit_code, "收到 Unix 退出信号，开始同步清理");
                    let cleanup_app = sig_app.clone();
                    let _ = tokio::task::spawn_blocking(move || cleanup_before_exit(&cleanup_app, effective_reason)).await;
                    if let Some(st) = sig_app.try_state::<AppState>() {
                        let node = st.node();
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), node.shutdown()).await;
                    }
                    std::process::exit(exit_code);
                });
            }

            // 传输进度：有变化就推给界面
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut previous = serde_json::Value::Null;
                let mut tick = tokio::time::interval(std::time::Duration::from_millis(500));
                loop {
                    tick.tick().await;
                    let current = serde_json::to_value(handle.state::<AppState>().node().files.transfers()).unwrap_or_default();
                    if current != previous {
                        let _ = handle.emit("transfers", &current);
                        previous = current;
                    }
                }
            });

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut tick = tokio::time::interval(NEARBY_REFRESH_INTERVAL);
                // 睡眠恢复或扫描耗时较长时跳过错过的轮次，不集中补扫。
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    // 每轮读取当前节点，配置更新后不再扫描旧网络实例。
                    let node = handle.state::<AppState>().node();
                    if let Some(lan) = &node.lan {
                        if let Err(error) = lan.scan(node.id()).await {
                            tracing::debug!("附近设备自动刷新失败：{error:#}");
                        }
                    }
                }
            });

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut previous = serde_json::Value::Null;
                let mut last_modules_rev = handle.state::<AppState>().node().host.modules.revision();
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
                loop {
                    tick.tick().await;
                    let node = handle.state::<AppState>().node();
                    let current = serde_json::json!({ "status": node.rdv.as_ref().map(|r| r.status()), "servers": node.rdv.as_ref().map(|r| r.servers()).unwrap_or_default(), "code": node.rdv.as_ref().and_then(|r| r.code()), "name": node.me.name, "lan": node.nearby(), "devices": node.devices() });
                    if current != previous { let _ = handle.emit("server-status", &current); previous = current; }
                    let modules_rev = node.host.modules.revision();
                    if modules_rev != last_modules_rev {
                        last_modules_rev = modules_rev;
                        let _ = handle.emit("modules-changed", ());
                    }
                }
            });

            // macOS / Linux Canary 更新主窗口标题以便与正式版区分
            #[cfg(all(desktop, not(windows)))]
            if p2pcli_core::channel::is_canary()
                && let Some(win) = app.get_webview_window("main")
            {
                let _ = win.set_title(p2pcli_core::channel::APP_NAME);
                // 改标题会让系统把红绿灯挪回默认位置，排在改标题后面摆回来
                #[cfg(target_os = "macos")]
                {
                    let w = win.clone();
                    let _ = win.run_on_main_thread(move || {
                        if let Ok(ptr) = w.ns_window() {
                            apply_macos_traffic_lights(ptr as usize);
                        }
                    });
                }
            }

            // macOS 主窗口一创建先隐藏红绿灯，等前端启动屏淡出后再恢复显示
            #[cfg(target_os = "macos")]
            if let Some(win) = app.get_webview_window("main") {
                if let Ok(ptr) = win.ns_window() {
                    apply_macos_controls_visible(ptr as usize, false);
                }
            }

            // Windows 必须通过插件的 builder 创建窗口；平台配置禁用了自动创建。
            #[cfg(target_os = "windows")]
            {
                use tauri_plugin_window_controls::WindowControlsBuilderExt;

                let config = app
                    .config()
                    .app
                    .windows
                    .iter()
                    .find(|window| window.label == "main")
                    .ok_or_else(|| anyhow::anyhow!("缺少主窗口配置"))?;
                let mut builder = tauri::WebviewWindowBuilder::from_config(app, config)?
                    .title(p2pcli_core::channel::APP_NAME)
                    .visible(false)
                    // 与 styles.css 的标题栏高度一致，控件由 Win32 层承载。
                    .window_controls_height(44);
                if let Some(dir) = portable_webview_dir() {
                    builder = builder.data_directory(dir);
                }
                builder.build()?;
            }

            // 托盘图标：只有桌面端有
            #[cfg(desktop)]
            {
            let show_label = format!("显示 {}", p2pcli_core::channel::APP_NAME);
            let show = MenuItem::with_id(app, "show", &show_label, true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show, &quit])?;
            let mut tray = TrayIconBuilder::with_id("main")
                .tooltip(p2pcli_core::channel::APP_NAME)
                .menu(&menu)
                .on_menu_event(|app, ev| match ev.id().as_ref() {
                    "show" => show_main(app),
                    "quit" => {
                        let app_quit = app.clone();
                        let _ = std::thread::Builder::new().name("p2pcli-tray-quit".into()).spawn(move || {
                            cleanup_before_exit(&app_quit, ExitReason::TrayQuit);
                            let node = app_quit.state::<AppState>().node();
                            tauri::async_runtime::block_on(async move {
                                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), node.shutdown()).await;
                            });
                            app_quit.exit(0);
                        });
                    }
                    _ => {}
                });
            // Mac 菜单栏按苹果的规矩用单色模板图，系统按菜单栏深浅自动染色；Windows 托盘用彩色图标
            #[cfg(target_os = "macos")]
            {
                let tray_icon = if p2pcli_core::channel::is_canary() {
                    tauri::include_image!("icons/canary/tray-template.png")
                } else {
                    tauri::include_image!("icons/tray-template.png")
                };
                tray = tray.icon(tray_icon).icon_as_template(true);
            }
            #[cfg(not(target_os = "macos"))]
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            // Windows 的习惯：左键点托盘直接打开主窗口，右键才出菜单（Mac 菜单栏左键就该弹菜单，不动）
            #[cfg(target_os = "windows")]
            {
                tray = tray.show_menu_on_left_click(false).on_tray_icon_event(|tray, ev| {
                    if let tauri::tray::TrayIconEvent::Click {
                        button: tauri::tray::MouseButton::Left,
                        button_state: tauri::tray::MouseButtonState::Up,
                        ..
                    } = ev
                    {
                        show_main(tray.app_handle());
                    }
                });
            }
            let tray_ok = match tray.build(app) {
                Ok(_) => true,
                Err(e) => {
                    warn!("托盘图标创建失败：{e}");
                    false
                }
            };
            if silent_launch && tray_ok {
                info!("检测到 --autostart 且已启用静默启动，主窗口收敛至系统托盘");
            } else {
                show_main(app.handle());
            }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // 所有窗口（主窗口、远程画面、编辑器）都是自己画标题栏、留着系统红绿灯的：被系统挪回默认位置时摆回来
            #[cfg(target_os = "macos")]
            if matches!(event, WindowEvent::Focused(true) | WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }) {
                reapply_traffic_lights(window);
            }
            // 编辑器窗口照常关；关掉以后它排队的请求也不要了
            if window.label() != "main" {
                match event {
                    #[cfg(desktop)]
                    WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                        screen::window_bounds_changed(&window.app_handle().state::<AppState>(), window, false);
                    }
                    #[cfg(desktop)]
                    WindowEvent::CloseRequested { .. } => {
                        screen::window_bounds_changed(&window.app_handle().state::<AppState>(), window, true);
                    }
                    WindowEvent::Destroyed => {
                        window.app_handle().state::<AppState>().editor_windows.lock().unwrap().remove(window.label());
                        screen::window_closed(&window.app_handle().state::<AppState>(), window.label());
                        #[cfg(desktop)]
                        web_window::window_closed(window.label());
                    }
                    #[cfg(desktop)]
                    WindowEvent::Focused(focused) => {
                        screen::window_focused(&window.app_handle().state::<AppState>(), window.label(), *focused);
                    }
                    _ => {}
                }
                return;
            }
            // 关窗口只是藏起来，别人还要能连进来
            if let WindowEvent::CloseRequested { api, .. } = event {
                // If tray creation failed, closing must not hide an unreachable window.
                #[cfg(target_os = "linux")]
                if window.app_handle().tray_by_id("main").is_none() {
                    return;
                }
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            system_locale,
            set_window_controls_visible,
            screen::respond_screen,
            screen::stop_screen_share,
            screen::screen_settings,
            screen::set_screen_settings,
            screen::set_screen_clip_settings,
            screen::set_screen_disconnect_lock,
            screen::set_screen_privacy,
            screen::screen_privacy_pick_image,
            screen::screen_privacy_preview,
            screen::screen_privacy_thumbnails,
            screen::screen_request_permission,
            screen::screen_open_permission_settings,
            screen::screen_guide_done,
            screen::remote_supports_screen,
            screen::open_screen_window,
            screen::screen_window_info,
            screen::screen_reconnect,
            screen::screen_set_key_grab,
            screen::screen_local_lock_keys,
            screen::screen_set_fullscreen,
            screen::screen_get_window_tabs,
            screen::screen_set_active_tab,
            screen::screen_reorder_tabs,
            screen::screen_close_tab,
            screen::screen_detach_tab,
            screen::screen_merge_to_hub,
            screen::screen_set_tabbed_mode,
            screen::screen_set_wallpaper_share,
            device_wallpaper,
            screen::screen_set_pip,
            screen::screen_set_pip_opacity,
            screen::screen_open,
            screen::screen_send,
            screen::screen_set_clipboard,
            screen::screen_set_audio,
            screen::screen_set_mic,
            screen::screen_push_mic_pcm,
            screen::win_vdd_status,
            screen::win_vdd_install,
            screen::win_vdd_set_enabled,
            screen::win_mic_status,
            screen::win_mic_select,
            screen::screen_close,
            screen::screen_connection,
            screen::screen_report,
            clip_sync_list,
            clip_sync_start,
            clip_sync_stop,
            remote_info,
            overview,
            collab_request,
            collab_deliveries,
            system_permissions,
            request_system_permission,
            open_system_settings,
            notify,
            scan_nearby,
            diagnose,
            repair_os_ipv6,
            open_router_admin,
            get_network_boost,
            set_network_boost,
            show_logs,
            refresh_password,
            remove_paired,
            refresh_devices,
            set_password_fixed,
            check_update,
            install_update,
            respond_request,
            respond_files,
            send_files,
            transfers,
            connect_ticket,
            pick_local_dir,
            pull_files,
            put_files,
            screen_drop_files,
            pick_paths,
            set_inbox_dir,
            stage_file,
            reveal_path,
            open_folder,
            cli_status,
            open_url,
            ai_hint_status,
            set_ai_hint_auto,
            ai_hint_apply,
            install_cli,
            ssh::ssh_status,
            ssh::ssh_add_include,
            ssh::open_in_editor,
            web_ide::web_ide_status,
            web_ide::web_ide_start,
            web_ide::web_ide_set_proxy,
            web_ide::web_ide_stop,
            web_ide::web_ide_open_license,
            web_window::web_window_status,
            web_window::web_window_start,
            web_window::web_window_stop,
            web_window::web_window_boot,
            web_window::web_window_ws_open,
            web_window::web_window_ws_send,
            web_window::web_window_ws_close,
            web_window::web_window_http,
            kick,
            remove_trusted,
            forget_recent,
            set_device_remark,
            set_session_remark,
            connect,
            disconnect,
            path_info,
            connection_stats,
            open_terminal,
            list_terminals,
            installed_agents,
            local_installed_agents,
            launch_agent,
            choose_agent_option,
            send_agent_message,
            collab_bind_terminal,
            collab_wake_terminal,
            collab_reconcile_artifacts,
            end_terminal,
            list_dir,
            change_dir,
            list_entries,
            read_file,
            write_file,
            edit_op,
            lsp_start,
            lsp_send,
            lsp_stop,
            open_editor_window,
            editor_take_requests,
            editor_connection,
            list_ports,
            forwards::forward_port,
            forwards::keep_forward,
            forwards::stop_forward,
            forwards::port_forwards,
            forwards::open_forward,
            reverse_info,
            reverse_forward,
            stop_reverse,
            reverse_forwards,
            open_localhost,
            term_input,
            term_resize,
            term_close,
            get_settings,
            save_settings,
            modules::modules_list,
            modules::modules_get,
            modules::modules_set_enabled,
            modules::modules_purge_data,
            agent_quota::agent_quota_overview,
            agent_quota::agent_quota_set_provider_enabled,
            agent_quota::agent_quota_set_auto_refresh,
            agent_quota::agent_quota_reset_breaker,
            agent_quota::agent_quota_claude_guide,
            agent_quota::agent_quota_remote_control,
            agent_quota::agent_quota_install_claude_statusline,
            external_sync::external_sync_rpc,
            version_sync::version_sync_status,
            version_sync::version_sync_fleet,
            version_sync::version_sync_notify,
            version_sync::version_sync_remote_update,
            version_sync::version_sync_dismiss,
            version_sync::version_sync_set_policy,
            version_sync::version_sync_set_auto_notify,
            detect_system_proxy,
            set_autostart,
            win_service_status,
            win_service_install,
            win_service_uninstall,
            win_service_start,
            win_service_stop,
            relay::relay_probe_pool,
            relay::relay_parse_link,
            relay::relay_build_link,
            relay::relay_pick_qr_image,
            relay::relay_decode_qr_bytes,
            relay::relay_shared_list,
            relay::relay_shared_remove,
            #[cfg(desktop)]
            relay_deploy::relay_easy_deploy,
            #[cfg(mobile)]
            relay::relay_easy_deploy,
            friend_relay::friend_relay_status,
            friend_relay::friend_relay_set_enabled,
            friend_relay::friend_relay_update_config,
            friend_relay::friend_relay_create_token,
            friend_relay::friend_relay_revoke_token,
            friend_relay::friend_relay_kick_peer,
            friend_relay::friend_relay_unblock_peer,
            friend_relay::friend_relay_reset_quota,
            friend_relay::friend_relay_lend_to_peer,
            friend_relay::respond_relay_offer,
            friend_relay::relay_auto_adopt,
            friend_relay::set_relay_auto_adopt,
            friend_relay::friend_relay_recheck,
            friend_relay::friend_relay_share_link,
            friend_relay::respond_hop_request,
            friend_relay::friend_hop_stop_session,
            friend_relay::friend_hop_register_standby,
            friend_relay::connect_via_hop,
            rescue::rescue_status,
            rescue::rescue_start,
            rescue::rescue_respond,
            rescue::rescue_kick_viewer,
            rescue::rescue_revoke,
            restart,
            selftest_config,
            selftest_report,
        ])
        .build(tauri::generate_context!())
        .expect("P2PCLI 启动失败");

    app.run(|app, event| {
        if let tauri::RunEvent::Exit = &event {
            #[cfg(desktop)]
            {
                let recorded = app
                    .try_state::<AppState>()
                    .map_or(ExitReason::Unknown, |st| ExitReason::from_u8(st.exit_reason.load(Ordering::Acquire)));
                #[cfg(target_os = "macos")]
                let reason = {
                    let power_off = app
                        .try_state::<AppState>()
                        .is_some_and(|st| st.power_off_notified.load(Ordering::Acquire));
                    classify_macos_exit_reason(recorded, detect_macos_apple_event_quit_reason(), power_off)
                };
                #[cfg(not(target_os = "macos"))]
                let reason = recorded;
                cleanup_before_exit(app, reason);
            }
            #[cfg(not(desktop))]
            {
                win_service::notify_gui_exiting();
                info!(pid = std::process::id(), "应用进程正常退出；保留后台会话");
            }
        }
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Reopen { .. } = event {
            show_main(app);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (app, event);
    });
}

#[cfg(test)]
mod channel_tests {
    use super::*;

    #[test]
    fn settings_defaults_follow_release_channel() {
        let s = Settings::default();
        let parsed: Settings = serde_json::from_str("{}").unwrap();
        let expect_canary = p2pcli_core::channel::is_canary();
        assert_eq!(s.autostart_off, expect_canary);
        assert_eq!(s.ai_hint_off, expect_canary);
        assert_eq!(parsed.autostart_off, expect_canary);
        assert_eq!(parsed.ai_hint_off, expect_canary);
    }

    #[cfg(desktop)]
    #[test]
    fn exit_reason_roundtrip_is_exact() {
        for r in [
            ExitReason::Unknown,
            ExitReason::TrayQuit,
            ExitReason::UserQuit,
            ExitReason::UpdateRestart,
            ExitReason::AppRestart,
            ExitReason::SignalTerm,
            ExitReason::SignalInt,
            ExitReason::SystemLogoutOrRestart,
            ExitReason::SystemPowerOff,
        ] {
            assert_eq!(ExitReason::from_u8(r as u8), r);
            assert!(!r.as_str().is_empty());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_exit_reason_distinguishes_user_quit_logout_and_power_off() {
        assert_eq!(classify_macos_exit_reason(ExitReason::TrayQuit, Some(0x6c6f_676f), true), ExitReason::TrayQuit);
        assert_eq!(classify_macos_exit_reason(ExitReason::Unknown, Some(0x6c6f_676f), true), ExitReason::SystemPowerOff);
        for code in [0x6c6f_676f, 0x726c_676f, 0x7265_7374, 0x7368_7574, 0x7272_7374, 0x7273_646e] {
            assert_eq!(classify_macos_exit_reason(ExitReason::Unknown, Some(code), false), ExitReason::SystemLogoutOrRestart);
        }
        assert_eq!(classify_macos_exit_reason(ExitReason::Unknown, None, false), ExitReason::UserQuit);
        assert_eq!(classify_macos_exit_reason(ExitReason::Unknown, Some(0x706c_6561), false), ExitReason::UserQuit);
        assert!(detect_macos_apple_event_quit_reason().is_none());
    }
}
