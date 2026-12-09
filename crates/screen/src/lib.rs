//! 远程画面的平台实现。全走系统的硬件接口：
//!
//! - macOS：ScreenCaptureKit 抓屏，画面在 GPU 里缩放、转成 NV12，留在 IOSurface 里直接交给
//!   VideoToolbox 的硬件 H.264 编码器，中间不经过 CPU；CGEvent 注入键鼠。
//! - Windows：Windows.Graphics.Capture 抓成 D3D11 纹理，GPU 上转 NV12，交给显卡的硬件编码器
//!   （NVENC、Quick Sync、AMF，经 Media Foundation）；SendInput 注入键鼠。
//!
//! 编码器都是系统自带的，不用另外带编解码库，也没有许可证和专利费的问题。

use std::sync::Arc;

use p2pcli_core::screen::ScreenBackend;

#[cfg(any(target_os = "macos", windows))]
mod awake;
#[cfg(any(target_os = "macos", windows))]
mod privacy;
pub mod clip_policy;
pub use clip_policy::{
    DEFAULT_WIN_HDROP_MAX_MB, MAX_WIN_HDROP_MAX_MB, WinClipHdropConfig, set_win_clip_hdrop_config,
    win_clip_hdrop_config,
};
pub mod key_grab;
pub mod keymap;
pub mod mic_policy;
/// 本机桌面壁纸的小图，给配对过的设备在首页卡片上显示
pub mod wallpaper;
pub use mic_policy::{MicDeviceCandidate, MicEndpointView, VirtualMicDriverKind};
#[cfg(target_os = "macos")]
mod mac;
/// 验证用：直接拿到硬件编码器
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub use mac::encode as mac_encode;
#[cfg(windows)]
mod win;
/// 验证用：抓屏框架眼里这块屏幕的像素
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn mac_screen_pixel_size(id: u32) -> Option<(u32, u32)> {
    mac::capture::screen_pixel_size(id)
}
/// 验证用：本机的真显示器是不是都被增强隐私屏弄黑了
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn mac_screens_black() -> bool {
    mac::blackout::all_black()
}

/// 验证用：远程画面的抓屏（Windows.Graphics.Capture）眼里这块屏幕的平均亮度
#[cfg(windows)]
#[doc(hidden)]
pub fn win_capture_brightness(display: &str) -> anyhow::Result<f64> {
    win::capture::wgc_mean_brightness(display)
}

/// 验证用：（本机屏幕整个变黑了，本机看到的箭头指针是透明的）
#[cfg(windows)]
#[doc(hidden)]
pub fn win_privacy_state() -> (bool, bool) {
    (win::privacy::screens_black(), win::cursor::arrow_is_blank())
}

/// 隐私屏背景的小样（PNG 的 data URL），设置页里给人挑
#[cfg(any(target_os = "macos", windows))]
pub fn privacy_thumbnail(background: &p2pcli_core::screen::PrivacyBackground, width: u32, height: u32) -> anyhow::Result<String> {
    use base64::Engine;
    let png = privacy::thumbnail(background, width, height)?;
    Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)))
}

/// 别的系统没有隐私屏
#[cfg(not(any(target_os = "macos", windows)))]
pub fn privacy_thumbnail(_background: &p2pcli_core::screen::PrivacyBackground, _width: u32, _height: u32) -> anyhow::Result<String> {
    anyhow::bail!("这个系统不支持隐私屏")
}

/// 看一张图片能不能当隐私屏背景（读得出来、是认得的格式）
pub fn check_privacy_image(path: &std::path::Path) -> anyhow::Result<()> {
    let (w, h) = image::ImageReader::open(path)?.with_guessed_format()?.into_dimensions().map_err(|e| anyhow::anyhow!("这不是认得的图片（支持 PNG、JPG、BMP、WebP、GIF）：{e}"))?;
    if w == 0 || h == 0 || (w as u64) * (h as u64) > 100_000_000 {
        anyhow::bail!("图片尺寸不对：{w}×{h}");
    }
    Ok(())
}

/// 本机剪贴板（远程控制时和对方互通）；这个系统还不支持就是空
pub fn clipboard() -> Option<Arc<dyn p2pcli_core::screen_clip::ClipPlatform>> {
    #[cfg(target_os = "macos")]
    return Some(Arc::new(mac::clip::MacClip));
    #[cfg(windows)]
    return Some(Arc::new(win::clip::WinClip));
    #[allow(unreachable_code)]
    None
}

/// 本机的远程画面实现；这个系统还不支持就是空
pub fn backend() -> Option<Arc<dyn ScreenBackend>> {
    #[cfg(target_os = "macos")]
    return Some(Arc::new(mac::MacBackend::new()));
    #[cfg(windows)]
    return win::backend();
    #[allow(unreachable_code)]
    None
}

/// 合成屏幕：不抓真屏幕，按帧率定时出会动的画面（假装是一块 2560×1600 的主屏幕），
/// 之后走和真抓屏一样的缩放、4:4:4、编码、流控和计数，给端到端的网络测试用。现在只有 Windows 有
pub fn synthetic_backend() -> Option<Arc<dyn ScreenBackend>> {
    #[cfg(windows)]
    return win::synthetic_backend();
    #[allow(unreachable_code)]
    None
}

/// 系统权限：能不能录屏、能不能控制键鼠。只有 macOS 要单独授权，别的系统总是能
#[derive(Debug, Clone, Copy)]
pub struct Permissions {
    pub capture: bool,
    pub control: bool,
}

pub fn permissions() -> Permissions {
    #[cfg(target_os = "macos")]
    return mac::permissions();
    #[allow(unreachable_code)]
    Permissions { capture: true, control: true }
}

/// 读取本机锁定键状态（CapsLock / NumLock / ScrollLock）；不支持的系统返回 None
pub fn local_lock_keys() -> Option<p2pcli_core::screen::LockKeys> {
    #[cfg(target_os = "macos")]
    return Some(mac::input::lock_keys());
    #[cfg(windows)]
    return Some(win::input::lock_keys());
    #[allow(unreachable_code)]
    None
}

/// 弹系统的授权提示（macOS）。capture 为真问录屏，否则问辅助功能
pub fn request_permission(capture: bool) {
    #[cfg(target_os = "macos")]
    mac::request_permission(capture);
    #[cfg(not(target_os = "macos"))]
    let _ = capture;
}

/// Windows 虚拟显示器驱动状态（非 Windows 返回不支持）。
pub fn win_vdd_status() -> p2pcli_core::vdd::VddStatusView {
    #[cfg(windows)]
    return win::vdd::status();
    #[cfg(not(windows))]
    p2pcli_core::vdd::VddStatusView {
        supported: false,
        state: p2pcli_core::vdd::VddDriverState::NotInstalled,
        driver_name: None,
        pipe_connected: false,
        config_path: None,
        virtual_display_ids: Vec::new(),
        release_url: p2pcli_core::vdd::VDD_RELEASE_URL.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        note: None,
    }
}

/// 引导下载并安装 Windows 开源 Virtual-Display-Driver（管理员提权 UAC）。
pub fn win_vdd_install() -> anyhow::Result<p2pcli_core::vdd::VddStatusView> {
    #[cfg(windows)]
    return win::vdd::launch_guided_install();
    #[cfg(not(windows))]
    anyhow::bail!("仅 Windows 支持安装虚拟显示器驱动")
}

/// 启用或停用已安装的 Windows 虚拟显示器驱动。
pub fn win_vdd_set_enabled(enabled: bool) -> anyhow::Result<p2pcli_core::vdd::VddStatusView> {
    #[cfg(windows)]
    return win::vdd::set_enabled(enabled);
    #[cfg(not(windows))]
    {
        let _ = enabled;
        anyhow::bail!("仅 Windows 支持切换虚拟显示器驱动")
    }
}

/// 列举本机虚拟麦克风写入端点与当前状态（Windows WASAPI Render）。
pub fn win_mic_status() -> MicEndpointView {
    #[cfg(windows)]
    return win::mic::mic_status();
    #[cfg(not(windows))]
    MicEndpointView {
        supported: false,
        ..Default::default()
    }
}

/// 仅记录已选的虚拟麦克风端点名称，不初始化 COM 或枚举音频设备（可在 UI 主线程启动阶段安全调用）。
pub fn set_win_mic_device(device: Option<String>) {
    #[cfg(windows)]
    win::mic::set_selected_mic_device(device);
    #[cfg(not(windows))]
    let _ = device;
}

/// 选择并应用远程麦克风写入的目标虚拟声卡端点。
pub fn win_mic_select(device: Option<String>) -> MicEndpointView {
    #[cfg(windows)]
    {
        win::mic::set_selected_mic_device(device);
        return win::mic::mic_status();
    }
    #[cfg(not(windows))]
    {
        let _ = device;
        MicEndpointView {
            supported: false,
            ..Default::default()
        }
    }
}

/// 設定 Windows 系統服務資料目錄（用於讀取命名管道認證權杖 `service-ipc.token`）。
pub fn set_win_service_data_dir(dir: std::path::PathBuf) {
    #[cfg(windows)]
    win::service_bridge::set_service_data_dir(dir);
    #[cfg(not(windows))]
    let _ = dir;
}

/// 探测 Windows 权限、系统服务与 UIPI 状态。
pub fn win_service_probe() -> p2pcli_core::vdd::HostPrivilegeStatus {
    #[cfg(windows)]
    return win::service_bridge::probe_privilege();
    #[cfg(not(windows))]
    p2pcli_core::vdd::HostPrivilegeStatus::default()
}

/// 供 `p2pcli-service` 提权助手在当前活动输入桌面上直接注入键鼠（不经过自身命名管道）。
#[cfg(windows)]
pub fn win_inject_direct(
    display: &str,
    ev: &p2pcli_core::screen::InputEvent,
) -> anyhow::Result<()> {
    win::input::inject_direct(display, ev)
}
