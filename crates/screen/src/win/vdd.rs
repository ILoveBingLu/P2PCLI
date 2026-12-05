//! Windows Virtual Display Driver (`VirtualDrivers/Virtual-Display-Driver`, `Root\MttVDD`)
//! detection, guided elevation install, `vdd_settings.xml` + pipe control, Apollo-style dynamic
//! display matching, and mandatory safe topology restoration before virtual display detachment.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use p2pcli_core::vdd::{
    VDD_DEFAULT_CONFIG_PATH, VDD_PIPE_NAME, VDD_RELEASE_URL, VddDriverState,
    VddLifecycleStateMachine, VddMatchRequest, VddPlannedMode, VddStatusView, VddTopologyBackup,
    patch_vdd_settings_xml, plan_vdd_mode,
};
use tracing::{info, warn};
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo,
    GetDisplayConfigBufferSizes, QDC_ALL_PATHS, QueryDisplayConfig, SDC_ALLOW_CHANGES, SDC_APPLY,
    SDC_USE_SUPPLIED_DISPLAY_CONFIG, SetDisplayConfig,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Gdi::{
    CDS_TYPE, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DISPLAY_DEVICEW,
    DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    ENUM_DISPLAY_SETTINGS_MODE, EnumDisplayDevicesW, EnumDisplaySettingsW,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    FlushFileBuffers, OPEN_EXISTING, WriteFile,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW};
use windows_core::PCWSTR;

use super::service_bridge::{self, to_wide};

const VDD_DIR: &str = r"C:\VirtualDisplayDriver";
const VDD_RELEASE_VERSION: &str = "25.7.23";
const VDD_X86_SHA256: &str = "e24210692b442b39af763536330ce78b423f19342b7a7792c26de3944e418b3a";
const VDD_ARM64_SHA256: &str = "dcd487161469c726bab60f174a7e7f70ee02afd437cad0d5c0e6755953de5a25";
const NEFCON_VERSION: &str = "v1.14.0";
const NEFCON_ASSET: &str = "nefcon_v1.14.0.zip";
const NEFCON_SHA256: &str = "a15557da24a9efca203158de3b43b0eaf982db231f0194031f1ed428bc13e669";
const DISPLAYCONFIG_PATH_ACTIVE: u32 = 0x0000_0001;
const DISPLAY_DEVICE_ACTIVE: u32 = 0x0000_0001;
const BACKUP_FILE_NAME: &str = "vdd-topology-backup.json";

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[derive(Clone)]
struct TopologySnapshot {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}

#[derive(Default)]
struct VddManagerState {
    machine: VddLifecycleStateMachine,
    topology_backup: Option<TopologySnapshot>,
    backup_path: Option<PathBuf>,
    had_existing_virtual_before: bool,
    manual_guards: Vec<(String, VddSessionGuard)>,
}

static MANAGER: Mutex<Option<VddManagerState>> = Mutex::new(None);

fn with_manager<R>(f: impl FnOnce(&mut VddManagerState) -> R) -> R {
    let mut guard = MANAGER.lock().unwrap();
    let st = guard.get_or_insert_with(VddManagerState::default);
    f(st)
}

fn wide_str(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}

fn is_vdd_adapter_or_name(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("mttvdd")
        || lower.contains("virtual display driver")
        || lower.contains("iddsampledriver")
        || lower.contains("virtualdrivers")
}

fn enumerate_virtual_gdi_displays() -> (Vec<String>, Vec<String>, Option<String>) {
    let mut active = Vec::new();
    let mut all_matching = Vec::new();
    let mut driver_name = None;

    for i in 0u32..64 {
        let mut dev = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut dev, 0) }.as_bool() {
            break;
        }
        let dev_name = wide_str(&dev.DeviceName);
        let dev_str = wide_str(&dev.DeviceString);
        let dev_id = wide_str(&dev.DeviceID);
        let mut mon = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let mon_str = if unsafe { EnumDisplayDevicesW(PCWSTR(dev.DeviceName.as_ptr()), 0, &mut mon, 0) }.as_bool() {
            wide_str(&mon.DeviceString)
        } else {
            String::new()
        };

        if is_vdd_adapter_or_name(&dev_str)
            || is_vdd_adapter_or_name(&dev_id)
            || is_vdd_adapter_or_name(&mon_str)
        {
            if driver_name.is_none() && !dev_str.trim().is_empty() {
                driver_name = Some(dev_str.clone());
            }
            if !all_matching.contains(&dev_name) {
                all_matching.push(dev_name.clone());
            }
            if (dev.StateFlags.0 & DISPLAY_DEVICE_ACTIVE) != 0 && !active.contains(&dev_name) {
                active.push(dev_name);
            }
        }
    }
    (active, all_matching, driver_name)
}

fn check_vdd_pipe_reachable() -> bool {
    let pipe_w = to_wide(VDD_PIPE_NAME);
    if unsafe { WaitNamedPipeW(PCWSTR(pipe_w.as_ptr()), 120) }.as_bool() {
        return true;
    }
    send_pipe_command("PING").is_ok()
}

fn send_pipe_command(cmd: &str) -> Result<()> {
    let pipe_w = to_wide(VDD_PIPE_NAME);
    let h = unsafe {
        CreateFileW(
            PCWSTR(pipe_w.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .with_context(|| format!("连接 VDD 命名管道失败：{VDD_PIPE_NAME}"))?;
    let _h = OwnedHandle(h);
    let utf16: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let mut bytes = Vec::with_capacity(utf16.len() * 2);
    for u in utf16 {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let mut off = 0;
    while off < bytes.len() {
        let mut written = 0u32;
        unsafe { WriteFile(h, Some(&bytes[off..]), Some(&mut written), None) }
            .context("写入 VDD 命名管道失败")?;
        if written == 0 {
            bail!("写入 VDD 管道返回 0 字节");
        }
        off += written as usize;
    }
    unsafe {
        let _ = FlushFileBuffers(h);
    }
    Ok(())
}

fn reg_key_exists(subkey: &str) -> bool {
    let w = to_wide(subkey);
    let mut hkey = HKEY::default();
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(w.as_ptr()), None, KEY_READ, &mut hkey) };
    if rc.0 == 0 {
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        true
    } else {
        false
    }
}

fn is_vdd_driver_present() -> bool {
    Path::new(VDD_DEFAULT_CONFIG_PATH).is_file()
        || Path::new(r"C:\VirtualDisplayDriver\MttVDD.inf").is_file()
        || Path::new(r"C:\VirtualDisplayDriver\MttVDD.dll").is_file()
        || reg_key_exists(r"SYSTEM\CurrentControlSet\Services\MttVDD")
        || reg_key_exists(r"SOFTWARE\VirtualDisplayDriver")
}

pub fn status() -> VddStatusView {
    let (active_virtual, all_virtual, mut driver_name) = enumerate_virtual_gdi_displays();
    let pipe_connected = check_vdd_pipe_reachable();
    let files_or_reg = is_vdd_driver_present();
    let installed = pipe_connected || !all_virtual.is_empty() || files_or_reg;

    if driver_name.is_none() && installed {
        driver_name = Some("Virtual Display Driver (Root\\MttVDD)".to_string());
    }
    let state = if !installed {
        VddDriverState::NotInstalled
    } else if pipe_connected || !active_virtual.is_empty() {
        VddDriverState::Ready
    } else {
        VddDriverState::Disabled
    };
    let config_path = Path::new(VDD_DEFAULT_CONFIG_PATH)
        .is_file()
        .then(|| VDD_DEFAULT_CONFIG_PATH.to_string());

    let arch = std::env::consts::ARCH.to_string();
    let note = match (state, cfg!(target_arch = "aarch64")) {
        (VddDriverState::NotInstalled, true) => Some(
            "ARM64 Windows 将下载 VirtualDisplayDriver-ARM64.Driver.Only.zip；若遇 Windows 11 驱动签名校验阻止加载，请按提示完成证书信任或确认系统策略。"
                .to_string(),
        ),
        (VddDriverState::NotInstalled, false) => Some(
            "未检测到虚拟显示器驱动，可一键下载安装开源 Virtual-Display-Driver（支持无物理显示器运行、自适应比例与 HiDPI）。"
                .to_string(),
        ),
        (VddDriverState::Disabled, _) => Some(
            "检测到虚拟显示器驱动已安装但尚未激活（无可用虚拟屏或管道未就绪），可点击启用。"
                .to_string(),
        ),
        (VddDriverState::Ready, _) => None,
    };

    VddStatusView {
        supported: true,
        state,
        driver_name,
        pipe_connected,
        config_path,
        virtual_display_ids: if active_virtual.is_empty() {
            all_virtual
        } else {
            active_virtual
        },
        release_url: VDD_RELEASE_URL.to_string(),
        arch,
        note,
    }
}

pub fn virtual_displays_supported() -> bool {
    status().state == VddDriverState::Ready
}

pub fn dynamic_virtual_display_supported() -> bool {
    virtual_displays_supported()
}

fn apply_xml_and_count(xml: &str, count: Option<u32>) -> Result<()> {
    if service_bridge::try_helper_vdd_reload(xml, count)? {
        return Ok(());
    }
    std::fs::create_dir_all(VDD_DIR)
        .with_context(|| format!("创建 {VDD_DIR} 失败（需要管理员权限或已安装系统服务）"))?;
    std::fs::write(VDD_DEFAULT_CONFIG_PATH, xml)
        .with_context(|| format!("写入 {VDD_DEFAULT_CONFIG_PATH} 失败（需要管理员权限或已安装系统服务）"))?;
    if let Some(c) = count {
        send_pipe_command(&format!("SETDISPLAYCOUNT {c}"))?;
    }
    send_pipe_command("RELOAD_DRIVER")?;
    Ok(())
}

fn capture_topology() -> Result<TopologySnapshot> {
    let mut num_paths = 0u32;
    let mut num_modes = 0u32;
    let rc = unsafe { GetDisplayConfigBufferSizes(QDC_ALL_PATHS, &mut num_paths, &mut num_modes) };
    if rc.0 != 0 {
        bail!("查询显示拓扑缓冲区大小失败（错误码 {}）", rc.0);
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes as usize];
    let rc = unsafe {
        QueryDisplayConfig(
            QDC_ALL_PATHS,
            &mut num_paths,
            paths.as_mut_ptr(),
            &mut num_modes,
            modes.as_mut_ptr(),
            None,
        )
    };
    if rc.0 != 0 {
        bail!("读取系统显示拓扑失败（错误码 {}）", rc.0);
    }
    paths.truncate(num_paths as usize);
    modes.truncate(num_modes as usize);
    Ok(TopologySnapshot { paths, modes })
}

fn source_gdi_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
    let mut info = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    info.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
        adapterId: path.sourceInfo.adapterId,
        id: path.sourceInfo.id,
    };
    let rc = unsafe { DisplayConfigGetDeviceInfo(&mut info.header) };
    (rc == 0).then(|| wide_str(&info.viewGdiDeviceName))
}

fn target_friendly_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
    let mut info = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    info.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
        adapterId: path.targetInfo.adapterId,
        id: path.targetInfo.id,
    };
    let rc = unsafe { DisplayConfigGetDeviceInfo(&mut info.header) };
    (rc == 0).then(|| wide_str(&info.monitorFriendlyDeviceName))
}

fn apply_topology(snap: &TopologySnapshot) -> Result<()> {
    let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES;
    let rc = unsafe { SetDisplayConfig(Some(&snap.paths), Some(&snap.modes), flags) };
    if rc != 0 {
        bail!("恢复/应用 Windows 显示拓扑失败（SetDisplayConfig 返回 {rc}）");
    }
    Ok(())
}

fn pause_physical_monitors(virtual_gdi: &str) -> Result<bool> {
    let snap = capture_topology()?;
    let mut next = snap.clone();
    let mut virtual_kept_active = false;
    let mut paused_any = false;
    let mut active_names = Vec::new();

    for path in &mut next.paths {
        if (path.flags & DISPLAYCONFIG_PATH_ACTIVE) == 0 {
            continue;
        }
        let gdi = source_gdi_name(path).unwrap_or_default();
        let friendly = target_friendly_name(path).unwrap_or_default();
        if gdi.eq_ignore_ascii_case(virtual_gdi) || is_vdd_adapter_or_name(&friendly) {
            virtual_kept_active = true;
        } else {
            if !gdi.is_empty() && !active_names.contains(&gdi) {
                active_names.push(gdi);
            }
            path.flags &= !DISPLAYCONFIG_PATH_ACTIVE;
            paused_any = true;
        }
    }

    if !virtual_kept_active || !paused_any {
        return Ok(false);
    }

    if let Some(dir) = p2pcli_core::control::data_dir() {
        let backup_path = dir.join(BACKUP_FILE_NAME);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup = VddTopologyBackup {
            created_at_secs: now,
            active_display_ids: active_names,
            opaque_snapshot: format!("paths={},modes={}", snap.paths.len(), snap.modes.len()),
        };
        let _ = backup.save_to(&backup_path);
        with_manager(|st| st.backup_path = Some(backup_path));
    }

    with_manager(|st| {
        if st.topology_backup.is_none() {
            st.topology_backup = Some(snap);
        }
    });

    if let Err(e) = apply_topology(&next) {
        warn!("暂停物理显示器未生效（将保持原双屏模式）：{e:#}");
        return Ok(false);
    }
    Ok(true)
}

fn set_vdd_mode_exact(display_id: &str, planned: &VddPlannedMode) -> Result<()> {
    let name_w = to_wide(display_id);
    let mut cur = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    if !unsafe { EnumDisplaySettingsW(PCWSTR(name_w.as_ptr()), ENUM_CURRENT_SETTINGS, &mut cur) }.as_bool() {
        bail!("找不到虚拟屏显示设备：{display_id}");
    }
    if cur.dmPelsWidth == planned.width
        && cur.dmPelsHeight == planned.height
        && cur.dmDisplayFrequency == planned.refresh_hz
    {
        return Ok(());
    }

    let mut matched: Option<DEVMODEW> = None;
    for i in 0u32.. {
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !unsafe { EnumDisplaySettingsW(PCWSTR(name_w.as_ptr()), ENUM_DISPLAY_SETTINGS_MODE(i), &mut mode) }.as_bool() {
            break;
        }
        if mode.dmBitsPerPel == 32
            && mode.dmPelsWidth == planned.width
            && mode.dmPelsHeight == planned.height
        {
            if mode.dmDisplayFrequency == planned.refresh_hz {
                matched = Some(mode);
                break;
            }
            if matched
                .as_ref()
                .is_none_or(|m| m.dmDisplayFrequency < mode.dmDisplayFrequency)
            {
                matched = Some(mode);
            }
        }
    }

    let mut mode = matched.unwrap_or(cur);
    mode.dmPelsWidth = planned.width;
    mode.dmPelsHeight = planned.height;
    mode.dmDisplayFrequency = planned.refresh_hz;
    mode.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    let rc = unsafe {
        ChangeDisplaySettingsExW(
            PCWSTR(name_w.as_ptr()),
            Some(&mode as *const DEVMODEW),
            None,
            CDS_TYPE(0),
            None,
        )
    };
    if rc != DISP_CHANGE_SUCCESSFUL {
        bail!(
            "切换虚拟屏分辨率至 {}x{}@{}Hz 失败（{}）",
            planned.width,
            planned.height,
            planned.refresh_hz,
            rc.0
        );
    }
    Ok(())
}

pub struct VddSessionGuard {
    session_id: u64,
    released: bool,
}

impl VddSessionGuard {
    fn teardown(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let (plan, backup, backup_path, had_existing) = with_manager(|st| {
            let plan = st.machine.release(self.session_id);
            let backup = if st.machine.active_count() == 0 {
                st.topology_backup.take()
            } else if plan.restore_physical_first {
                st.topology_backup.clone()
            } else {
                None
            };
            let backup_path = if st.machine.active_count() == 0 {
                st.backup_path.take()
            } else {
                None
            };
            let had_existing = st.had_existing_virtual_before;
            (plan, backup, backup_path, had_existing)
        });

        // CRITICAL INVARIANT: ALWAYS restore physical display topology FIRST before detaching VDD.
        if plan.restore_physical_first
            && let Some(snap) = backup
        {
            if let Err(e) = apply_topology(&snap) {
                warn!("还原物理显示器拓扑失败：{e:#}");
            } else {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        if let Some(p) = backup_path {
            VddTopologyBackup::remove_file(&p);
        }

        if let Some(vdd_id) = plan.detach_virtual_display {
            if !had_existing {
                if let Err(e) = detach_virtual_display_internal(&vdd_id) {
                    warn!(vdd_id, "卸载动态虚拟屏失败：{e:#}");
                }
            }
        }
    }
}

impl Drop for VddSessionGuard {
    fn drop(&mut self) {
        self.teardown();
    }
}

fn detach_virtual_display_internal(_vdd_id: &str) -> Result<()> {
    let existing = std::fs::read_to_string(VDD_DEFAULT_CONFIG_PATH).ok();
    let patched = patch_vdd_settings_xml(existing.as_deref(), 1, &[]);
    if service_bridge::try_helper_vdd_reload(&patched, Some(0))? {
        return Ok(());
    }
    send_pipe_command("SETDISPLAYCOUNT 0")?;
    Ok(())
}

pub fn add_virtual_display(mode: &p2pcli_core::screen::DisplayMode) -> Result<String> {
    let req = VddMatchRequest {
        width: mode.width,
        height: mode.height,
        scale_percent: if mode.hidpi { 200 } else { 100 },
        refresh_hz: 60,
        pause_physical: false,
    };
    let (id, guard) = open_matched_virtual_display_guard(&req)?;
    with_manager(|st| st.manual_guards.push((id.clone(), guard)));
    Ok(id)
}

pub fn remove_virtual_display(display: &str) -> Result<()> {
    // Drop manual guards AFTER releasing MANAGER mutex to avoid re-entrancy deadlock in teardown().
    let extracted: Vec<VddSessionGuard> = with_manager(|st| {
        let mut kept = Vec::new();
        let mut taken = Vec::new();
        for (id, g) in std::mem::take(&mut st.manual_guards) {
            if id == display {
                taken.push(g);
            } else {
                kept.push((id, g));
            }
        }
        st.manual_guards = kept;
        taken
    });
    if !extracted.is_empty() {
        drop(extracted);
        return Ok(());
    }

    let sid_opt = with_manager(|st| {
        st.machine
            .virtual_display_id()
            .filter(|id| *id == display)
            .map(|_| ())
    });
    if sid_opt.is_some() {
        let backup = with_manager(|st| st.topology_backup.take());
        if let Some(snap) = backup {
            let _ = apply_topology(&snap);
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    detach_virtual_display_internal(display)
}

pub fn open_matched_virtual_display(
    req: &VddMatchRequest,
) -> Result<(String, Box<dyn std::any::Any + Send + Sync>)> {
    let (id, guard) = open_matched_virtual_display_guard(req)?;
    let boxed: Box<dyn std::any::Any + Send + Sync> = Box::new(guard);
    Ok((id, boxed))
}

fn open_matched_virtual_display_guard(req: &VddMatchRequest) -> Result<(String, VddSessionGuard)> {
    let st = status();
    if st.state == VddDriverState::NotInstalled {
        bail!("尚未安装 Virtual-Display-Driver，请先在 设置 → 远程控制 中进行一键安装");
    }

    let planned = plan_vdd_mode(req);
    let (active_before, _, _) = enumerate_virtual_gdi_displays();
    let had_existing = !active_before.is_empty();

    let existing_xml = std::fs::read_to_string(VDD_DEFAULT_CONFIG_PATH).ok();
    let patched_xml = patch_vdd_settings_xml(
        existing_xml.as_deref(),
        1,
        &[(planned.width, planned.height, planned.refresh_hz)],
    );
    apply_xml_and_count(&patched_xml, Some(1))?;

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut vdd_display: Option<String> = None;
    let active_set: HashSet<String> = active_before.iter().cloned().collect();
    while Instant::now() < deadline {
        let (now_active, _, _) = enumerate_virtual_gdi_displays();
        if let Some(found) = now_active.iter().find(|d| !active_set.contains(*d)) {
            vdd_display = Some(found.clone());
            break;
        }
        if let Some(first) = now_active.first() {
            vdd_display = Some(first.clone());
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }

    let display_id = vdd_display
        .ok_or_else(|| anyhow!("已通知 VDD 创建虚拟屏，但在等待超时内未检测到新的虚拟显示器"))?;
    let _ = set_vdd_mode_exact(&display_id, &planned);

    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    let paused = if req.pause_physical {
        pause_physical_monitors(&display_id).unwrap_or(false)
    } else {
        false
    };

    with_manager(|mgr| {
        if mgr.machine.active_count() == 0 {
            mgr.had_existing_virtual_before = had_existing;
        }
        mgr.machine.acquire(
            session_id,
            display_id.clone(),
            &VddMatchRequest {
                pause_physical: paused,
                ..*req
            },
            st.state == VddDriverState::Disabled,
        );
    });

    info!(
        display = %display_id,
        width = planned.width,
        height = planned.height,
        hz = planned.refresh_hz,
        paused_physical = paused,
        "已就绪动态匹配虚拟显示器"
    );

    Ok((
        display_id,
        VddSessionGuard {
            session_id,
            released: false,
        },
    ))
}

pub fn resize_matched_virtual_display(display: &str, req: &VddMatchRequest) -> Result<()> {
    let planned = plan_vdd_mode(req);
    let existing_xml = std::fs::read_to_string(VDD_DEFAULT_CONFIG_PATH).ok();
    let patched_xml = patch_vdd_settings_xml(
        existing_xml.as_deref(),
        1,
        &[(planned.width, planned.height, planned.refresh_hz)],
    );
    apply_xml_and_count(&patched_xml, None)?;
    set_vdd_mode_exact(display, &planned)
}

pub fn launch_guided_install() -> Result<VddStatusView> {
    let (asset, expected_vdd_sha256) = if cfg!(target_arch = "aarch64") {
        ("VirtualDisplayDriver-ARM64.Driver.Only.zip", VDD_ARM64_SHA256)
    } else {
        ("VirtualDisplayDriver-x86.Driver.Only.zip", VDD_X86_SHA256)
    };
    let nefcon_arch = if cfg!(target_arch = "aarch64") {
        "ARM64"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else {
        "x64"
    };

    let ps_script = format!(
        r#"$ErrorActionPreference = 'Stop'
$vddDir = 'C:\VirtualDisplayDriver'
$tmp = Join-Path $env:TEMP ('p2pcli-vdd-setup-' + $PID)
try {{
  New-Item -ItemType Directory -Force -Path $vddDir, $tmp | Out-Null

  Write-Host 'Downloading Virtual-Display-Driver ({VDD_RELEASE_VERSION}, {asset})...'
  $vddZip = Join-Path $tmp '{asset}'
  Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/{VDD_RELEASE_VERSION}/{asset}' -OutFile $vddZip
  $vddActualHash = (Get-FileHash -Path $vddZip -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($vddActualHash -ne '{expected_vdd_sha256}') {{
    throw "Virtual-Display-Driver SHA-256 mismatch: expected {expected_vdd_sha256}, got $vddActualHash"
  }}

  $vddExtract = Join-Path $tmp 'vdd-extract'
  Expand-Archive -Force -Path $vddZip -DestinationPath $vddExtract
  $inf = Get-ChildItem -Path $vddExtract -Filter 'MttVDD.inf' -Recurse | Select-Object -First 1
  if (-not $inf) {{ throw 'MttVDD.inf not found inside archive' }}

  Get-ChildItem -Path $inf.Directory.FullName | ForEach-Object {{
    if (-not $_.PSIsContainer -and ($_.Name -ieq 'vdd_settings.xml') -and (Test-Path (Join-Path $vddDir 'vdd_settings.xml'))) {{
      return
    }}
    Copy-Item -Path $_.FullName -Destination (Join-Path $vddDir $_.Name) -Recurse -Force
  }}

  $infTarget = Join-Path $vddDir 'MttVDD.inf'
  if (-not (Test-Path $infTarget)) {{
    throw 'MttVDD.inf missing after staging into C:\VirtualDisplayDriver'
  }}

  $cat = Get-ChildItem -Path $vddDir -Filter '*.cat' -Recurse | Select-Object -First 1
  if ($cat) {{
    $sig = Get-AuthenticodeSignature $cat.FullName
    if ($sig.SignerCertificate) {{
      $cerPath = Join-Path $tmp 'vdd-signer.cer'
      Export-Certificate -Cert $sig.SignerCertificate -FilePath $cerPath -Force | Out-Null
      Import-Certificate -FilePath $cerPath -CertStoreLocation 'Cert:\LocalMachine\TrustedPublisher' | Out-Null
    }}
  }}

  Write-Host 'Downloading nefcon ({NEFCON_VERSION}, {nefcon_arch})...'
  $nefZip = Join-Path $tmp '{NEFCON_ASSET}'
  Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/nefarius/nefcon/releases/download/{NEFCON_VERSION}/{NEFCON_ASSET}' -OutFile $nefZip
  $nefActualHash = (Get-FileHash -Path $nefZip -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($nefActualHash -ne '{NEFCON_SHA256}') {{
    throw "nefcon SHA-256 mismatch: expected {NEFCON_SHA256}, got $nefActualHash"
  }}

  Expand-Archive -Force -Path $nefZip -DestinationPath (Join-Path $tmp 'nefcon')
  $nefExe = Join-Path $tmp 'nefcon\{nefcon_arch}\nefconw.exe'
  if (-not (Test-Path $nefExe)) {{
    throw "nefconw.exe missing for arch {nefcon_arch}"
  }}

  & $nefExe --remove-device-node --hardware-id Root\MttVDD --class-guid 4d36e968-e325-11ce-bfc1-08002be10318 | Out-Null
  & $nefExe --create-device-node --hardware-id Root\MttVDD --class-name Display --class-guid 4d36e968-e325-11ce-bfc1-08002be10318 | Out-Null
  & $nefExe --install-driver --inf-path $infTarget
  Write-Host 'Virtual Display Driver installed. Returning to P2PCLI...'
}} finally {{
  Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $tmp
}}
"#
    );

    service_bridge::run_elevated_powershell(&ps_script, false)?;
    Ok(status())
}

pub fn set_enabled(enabled: bool) -> Result<VddStatusView> {
    let count = if enabled { 1 } else { 0 };
    if send_pipe_command(&format!("SETDISPLAYCOUNT {count}")).is_err() {
        let xml = patch_vdd_settings_xml(
            std::fs::read_to_string(VDD_DEFAULT_CONFIG_PATH).ok().as_deref(),
            1,
            &[],
        );
        if !service_bridge::try_helper_vdd_reload(&xml, Some(count))? {
            let action_flag = if enabled {
                "/enable-device"
            } else {
                "/disable-device"
            };
            let ps = format!(
                "Get-PnpDevice -FriendlyName '*Virtual Display*','*MttVDD*' -ErrorAction SilentlyContinue | ForEach-Object {{ pnputil {action_flag} $_.InstanceId }}\n"
            );
            service_bridge::run_elevated_powershell(&ps, true)?;
        }
    }
    Ok(status())
}

