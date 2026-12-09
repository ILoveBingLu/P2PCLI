//! Windows：Windows.Graphics.Capture 抓成 D3D11 纹理 → GPU 视频处理器缩放、转 NV12 →
//! 显卡的硬件 H.264 编码器（NVENC、Quick Sync、AMF，经 Media Foundation）；SendInput 注入键鼠。

use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow, bail};
use p2pcli_core::screen::{CaptureOptions, DisplayInfo, InputEvent, LockKeys, ScreenBackend, ScreenCapture};
use p2pcli_core::screen_keys::FrontmostScene;
use windows::Graphics::Capture::GraphicsCaptureSession;
use windows::Win32::Foundation::{CloseHandle, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, MONITORINFOF_PRIMARY};
use windows::core::{BOOL, PCWSTR, PWSTR};

#[cfg(test)]
mod bench;
mod audio;
pub(crate) mod capture;
pub(crate) mod clip;
pub(crate) mod cursor;
mod encode;
mod explorer;
mod hdr;
pub(crate) mod input;
pub(crate) mod key_grab;
pub(crate) mod mic;
mod modes;
pub(crate) mod privacy;
pub(crate) mod service_bridge;
pub(crate) mod shot;
mod synthetic;
pub(crate) mod vdd;
mod yuv444;

pub fn backend() -> Option<Arc<dyn ScreenBackend>> {
    // 上次隐私屏没撤干净（程序崩了）：指针、屏幕恢复原样
    static RESTORE: std::sync::Once = std::sync::Once::new();
    RESTORE.call_once(privacy::restore_left_over);
    Some(Arc::new(WinBackend {
        input: Mutex::new(input::Injector::default()),
        cursor: cursor::CursorReader::default(),
        scene: Mutex::new(None),
    }))
}

/// 合成屏幕：定时出会动的画面，走和真抓屏一样的转换、编码和流控，给端到端测试用
pub fn synthetic_backend() -> Option<Arc<dyn ScreenBackend>> {
    Some(Arc::new(synthetic::SyntheticBackend))
}

pub struct WinBackend {
    input: Mutex<input::Injector>,
    cursor: cursor::CursorReader,
    scene: Mutex<Option<(std::time::Instant, FrontmostScene)>>,
}

const WIN_TERMINALS: &[&str] = &[
    "wt.exe",
    "windowsterminal.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "alacritty.exe",
    "wezterm-gui.exe",
    "mintty.exe",
    "conemu64.exe",
    "conemu.exe",
    "tabby.exe",
    "hyper.exe",
    "rio.exe",
    "kitty.exe",
    "putty.exe",
];

const WIN_IDES: &[&str] = &[
    "code.exe",
    "code - insiders.exe",
    "cursor.exe",
    "zed.exe",
    "idea64.exe",
    "pycharm64.exe",
    "webstorm64.exe",
    "clion64.exe",
    "goland64.exe",
    "rider64.exe",
    "rustrover64.exe",
    "phpstorm64.exe",
    "datagrip64.exe",
    "devenv.exe",
    "sublime_text.exe",
    "windsurf.exe",
    "antigravity.exe",
    "trae.exe",
];

fn frontmost_process_name() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(|s| s.to_ascii_lowercase())
    }
}

fn classify_exe(exe: &str) -> FrontmostScene {
    if WIN_TERMINALS.contains(&exe) {
        FrontmostScene::Terminal
    } else if WIN_IDES.contains(&exe) {
        FrontmostScene::Ide
    } else {
        FrontmostScene::General
    }
}

/// 一块屏幕：系统里的设备名（\\.\DISPLAY1）当编号，加上它在虚拟桌面里的位置（物理像素）
#[derive(Debug, Clone)]
pub(crate) struct Monitor {
    pub handle: HMONITOR,
    pub id: String,
    pub rect: RECT,
    pub primary: bool,
}

unsafe impl Send for Monitor {}

pub(crate) fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(handle: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<Monitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(handle, &mut info as *mut MONITORINFOEXW as *mut _) }.as_bool() {
            let name = String::from_utf16_lossy(&info.szDevice);
            let id = name.trim_end_matches('\0').to_string();
            list.push(Monitor { handle, id, rect: info.monitorInfo.rcMonitor, primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0 });
        }
        true.into()
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut list as *mut Vec<Monitor> as isize));
    }
    list
}

/// 屏幕当前的真实分辨率（像素）。程序没声明感知缩放时，显示器区域是按缩放换算过的，这里不受影响
fn pixel_size(m: &Monitor) -> (u32, u32) {
    let name: Vec<u16> = m.id.encode_utf16().chain(std::iter::once(0)).collect();
    let mut mode = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    if unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool() && mode.dmPelsWidth > 0 {
        return (mode.dmPelsWidth, mode.dmPelsHeight);
    }
    ((m.rect.right - m.rect.left).max(0) as u32, (m.rect.bottom - m.rect.top).max(0) as u32)
}

/// 屏幕当前的刷新率（Hz）；0、1 是“硬件默认”，当成读不到
fn refresh_hz(m: &Monitor) -> u32 {
    let name: Vec<u16> = m.id.encode_utf16().chain(std::iter::once(0)).collect();
    let mut mode = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    if unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) }.as_bool() && mode.dmDisplayFrequency > 1 {
        return mode.dmDisplayFrequency;
    }
    0
}

pub(crate) fn find_monitor(id: &str) -> Result<Monitor> {
    monitors().into_iter().find(|m| m.id == id).ok_or_else(|| anyhow!("找不到这块屏幕，可能已经拔掉了"))
}

impl ScreenBackend for WinBackend {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        let vdd_ids = vdd::status().virtual_display_ids;
        let mut n = 0;
        let mut list: Vec<DisplayInfo> = monitors()
            .into_iter()
            .map(|m| {
                n += 1;
                let (width, height) = pixel_size(&m);
                let is_virtual = vdd_ids.iter().any(|vid| vid.eq_ignore_ascii_case(&m.id));
                DisplayInfo {
                    name: if is_virtual {
                        format!("虚拟显示器 {n}")
                    } else if m.primary {
                        "主显示器".to_string()
                    } else {
                        format!("显示器 {n}")
                    },
                    width,
                    height,
                    primary: m.primary,
                    refresh_hz: refresh_hz(&m),
                    id: m.id,
                    is_virtual,
                    ..Default::default()
                }
            })
            .collect();
        if list.is_empty() && vdd::dynamic_virtual_display_supported() {
            // Headless Windows host with VDD installed: surface virtual fallback descriptor so viewer can bring up VDD.
            list.push(DisplayInfo {
                id: r"\\.\DISPLAY1".to_string(),
                name: "虚拟显示器（无物理屏待命）".to_string(),
                width: 1920,
                height: 1080,
                primary: true,
                refresh_hz: 60,
                is_virtual: true,
                ..Default::default()
            });
        }
        Ok(list)
    }

    fn check_capture(&self) -> Result<()> {
        if service_bridge::probe_privilege().secure_desktop {
            return Ok(());
        }
        // 系统服务的待命节点跑在 Session 0，没有桌面，抓不了屏。以前一律报“Windows 太旧”，误导人
        if current_session_id() == Some(0) {
            bail!("对方电脑现在是系统服务待命状态（桌面版 P2PCLI 没开或还没登录），看不了画面。打开对方的桌面版 P2PCLI 后再试");
        }
        match GraphicsCaptureSession::IsSupported() {
            Ok(true) => Ok(()),
            Ok(false) => bail!("对方的 Windows 版本太旧，不支持远程画面（需要 Windows 10 1903 或更新的版本）"),
            Err(e) => bail!("对方电脑检查屏幕捕获失败：{e}"),
        }
    }

    fn check_control(&self) -> Result<()> {
        Ok(())
    }

    fn start(&self, opts: CaptureOptions) -> Result<Arc<dyn ScreenCapture>> {
        crate::awake::KeepAwake::start(|| Ok(Arc::new(capture::WinCapture::start(opts)?)))
    }

    fn inject(&self, display: &str, ev: &InputEvent) -> Result<()> {
        self.input.lock().unwrap().inject(display, ev)
    }

    fn input_v2(&self) -> bool {
        true
    }

    fn frontmost_terminal(&self) -> bool {
        self.frontmost_scene() == FrontmostScene::Terminal
    }

    fn frontmost_scene(&self) -> FrontmostScene {
        let mut cache = self.scene.lock().unwrap();
        if let Some((at, scene)) = *cache
            && at.elapsed() < std::time::Duration::from_millis(300)
        {
            return scene;
        }
        let scene = frontmost_process_name().map_or(FrontmostScene::General, |exe| classify_exe(&exe));
        *cache = Some((std::time::Instant::now(), scene));
        scene
    }

    fn lock_keys(&self) -> Option<LockKeys> {
        Some(input::lock_keys())
    }

    fn sync_lock_keys(&self, want: LockKeys) -> Result<LockKeys> {
        Ok(self.input.lock().unwrap().sync_lock_keys(want))
    }

    fn audio_supported(&self) -> bool {
        true
    }

    fn start_audio(&self, sink: p2pcli_core::screen_audio::AudioSink) -> Result<Box<dyn std::any::Any + Send>> {
        Ok(Box::new(audio::WinAudio::start(sink)?))
    }

    fn cursor(&self, display: &str) -> Option<p2pcli_core::screen::CursorInfo> {
        self.cursor.read(display)
    }

    fn clipboard(&self) -> Option<Arc<dyn p2pcli_core::screen_clip::ClipPlatform>> {
        crate::clipboard()
    }

    fn screenshot(&self, display: &str, max_width: u32) -> Result<p2pcli_core::screen::Screenshot> {
        shot::capture(find_monitor(display)?.rect, max_width)
    }

    fn privacy_supported(&self) -> bool {
        true
    }

    fn display_modes(&self, display: &str) -> (Vec<p2pcli_core::screen::DisplayMode>, Option<p2pcli_core::screen::DisplayMode>) {
        modes::list(display)
    }

    fn set_display_mode(&self, display: &str, mode: &p2pcli_core::screen::DisplayMode) -> Result<()> {
        find_monitor(display)?;
        modes::set(display, mode)
    }

    fn privacy_blackout_supported(&self) -> bool {
        true
    }

    fn start_privacy(&self, style: &p2pcli_core::screen::PrivacyStyle, block_input: bool) -> Result<Box<dyn std::any::Any + Send>> {
        Ok(Box::new(privacy::WinPrivacy::start(style, block_input)?))
    }

    fn focused_explorer_dir(&self) -> Option<std::path::PathBuf> {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_invalid() {
            return None;
        }
        let mut buf = [0u16; 64];
        let n = unsafe { GetClassNameW(hwnd, &mut buf) };
        if n <= 0 {
            return None;
        }
        let class = String::from_utf16_lossy(&buf[..n as usize]);
        if class != "CabinetWClass" && class != "ExploreWClass" {
            return None;
        }
        explorer::folder_of(hwnd)
    }

    fn set_clipboard_files(&self, paths: &[std::path::PathBuf]) -> Result<()> {
        clip::write_local_files(paths)
    }

    fn lock_screen_supported(&self) -> bool {
        true
    }

    fn lock_screen(&self) -> Result<()> {
        unsafe { windows::Win32::System::Shutdown::LockWorkStation() }
            .map_err(|e| anyhow!("无法锁定 Windows 屏幕：{e}"))
    }

    fn virtual_displays_supported(&self) -> bool {
        vdd::virtual_displays_supported()
    }

    fn add_virtual_display(&self, mode: &p2pcli_core::screen::DisplayMode) -> Result<String> {
        vdd::add_virtual_display(mode)
    }

    fn remove_virtual_display(&self, display: &str) -> Result<()> {
        vdd::remove_virtual_display(display)
    }

    fn dynamic_virtual_display_supported(&self) -> bool {
        vdd::dynamic_virtual_display_supported()
    }

    fn open_matched_virtual_display(
        &self,
        req: &p2pcli_core::vdd::VddMatchRequest,
    ) -> Result<(String, Box<dyn std::any::Any + Send + Sync>)> {
        vdd::open_matched_virtual_display(req)
    }

    fn resize_matched_virtual_display(
        &self,
        display: &str,
        req: &p2pcli_core::vdd::VddMatchRequest,
    ) -> Result<()> {
        vdd::resize_matched_virtual_display(display, req)
    }

    fn mic_playback_supported(&self) -> bool {
        mic::mic_playback_supported()
    }

    fn mic_device_name(&self) -> Option<String> {
        mic::active_mic_device_name()
    }

    fn start_mic_playback(&self) -> Result<p2pcli_core::screen_audio::MicPlaybackHandle> {
        mic::WinMicOutput::start_playback()
    }

    fn privilege_status(&self) -> Option<p2pcli_core::vdd::HostPrivilegeStatus> {
        Some(service_bridge::probe_privilege())
    }

    fn prompt_service_install(&self) -> Result<()> {
        service_bridge::launch_service_install_prompt()
    }
}

/// 本进程在哪个 Windows 会话里：0 是系统服务专用的会话（没有桌面）
fn current_session_id() -> Option<u32> {
    let mut id = 0u32;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut id) }.ok()?;
    Some(id)
}
