//! Windows privilege, elevation, UIPI detection, SCM probe, and named-pipe client bridge
//! connecting the desktop process (`crates/screen` / Tauri) with `p2pcli-service.exe`.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow, bail};
use p2pcli_core::screen::InputEvent;
use p2pcli_core::vdd::HostPrivilegeStatus;
use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, HANDLE};
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    FlushFileBuffers, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
    SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS_PROCESS,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, GetUserObjectInformationW,
    OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SW_HIDE, SW_SHOW,
};
use windows_core::{HRESULT, PCWSTR};

pub const SERVICE_CTL_PIPE: &str = p2pcli_core::channel::WIN_SERVICE_CTL_PIPE;
pub const ELEVATED_HELPER_PIPE: &str = p2pcli_core::channel::WIN_ELEVATED_HELPER_PIPE;
const SERVICE_NAME: &str = p2pcli_core::channel::WIN_SERVICE_NAME;

#[derive(Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum HelperReq<'a> {
    Ping,
    InjectInput {
        display: &'a str,
        event: &'a InputEvent,
        #[serde(skip_serializing_if = "Option::is_none")]
        auth_token: Option<String>,
    },
    SendSas {
        #[serde(skip_serializing_if = "Option::is_none")]
        auth_token: Option<String>,
    },
    VddApplyXmlAndReload {
        xml_content: &'a str,
        display_count: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        auth_token: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum HelperResp {
    Pong {
        #[allow(dead_code)]
        pid: u32,
        #[allow(dead_code)]
        session_id: u32,
        #[allow(dead_code)]
        desktop: String,
        #[allow(dead_code)]
        elevated: bool,
    },
    #[allow(dead_code)]
    DesktopInfo {
        session_id: u32,
        desktop: String,
        is_secure_desktop: bool,
        elevated: bool,
    },
    Ok,
    Error {
        #[allow(dead_code)]
        message: String,
    },
}

#[derive(Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum ServiceCtlReq {
    Ping,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServiceCtlResp {
    Pong {
        #[allow(dead_code)]
        version: String,
        #[allow(dead_code)]
        standby_active: bool,
        #[allow(dead_code)]
        helper_alive: bool,
    },
    Error {
        #[allow(dead_code)]
        message: String,
    },
}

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
unsafe impl Send for OwnedHandle {}

static PERSISTENT_HELPER: Mutex<Option<OwnedHandle>> = Mutex::new(None);
static SERVICE_DATA_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn set_service_data_dir(dir: PathBuf) {
    *SERVICE_DATA_DIR.lock().unwrap() = Some(dir);
}

fn current_service_data_dir() -> Option<PathBuf> {
    SERVICE_DATA_DIR
        .lock()
        .unwrap()
        .clone()
        .or_else(p2pcli_core::control::data_dir)
}

fn current_ipc_auth_token() -> Option<String> {
    current_service_data_dir().and_then(|dir| p2pcli_core::vdd::read_service_ipc_token(&dir))
}

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_process_elevated() -> bool {
    let mut tok = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) }.is_err() {
        return false;
    }
    let _tok = OwnedHandle(tok);
    let mut elev = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    unsafe {
        GetTokenInformation(
            tok,
            TokenElevation,
            Some(&mut elev as *mut _ as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    }
    .is_ok()
        && elev.TokenIsElevated != 0
}

pub fn active_desktop_name() -> String {
    let Ok(desk) = (unsafe {
        OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
    }) else {
        return "Default".to_string();
    };
    let mut buf = [0u16; 128];
    let mut needed = 0u32;
    let name = if unsafe {
        GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut c_void),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
    }
    .is_ok()
    {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    } else {
        "Default".to_string()
    };
    unsafe {
        let _ = CloseDesktop(desk);
    }
    name
}

pub fn query_scm_installed_running() -> (bool, bool) {
    let Ok(scm) = (unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }) else {
        return (false, false);
    };
    let name_w = to_wide(SERVICE_NAME);
    let svc = unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_STATUS) };
    let res = match svc {
        Ok(h) => {
            let mut buf = vec![0u8; std::mem::size_of::<SERVICE_STATUS_PROCESS>()];
            let mut needed = 0u32;
            let running = unsafe {
                QueryServiceStatusEx(h, SC_STATUS_PROCESS_INFO, Some(&mut buf), &mut needed)
            }
            .is_ok()
                && unsafe {
                    std::ptr::read_unaligned(buf.as_ptr() as *const SERVICE_STATUS_PROCESS)
                }
                .dwCurrentState
                    == SERVICE_RUNNING;
            unsafe {
                let _ = CloseServiceHandle(h);
            }
            (true, running)
        }
        Err(_) => (false, false),
    };
    unsafe {
        let _ = CloseServiceHandle(scm);
    }
    res
}

fn open_pipe(path: &str) -> Result<OwnedHandle> {
    let w = to_wide(path);
    for attempt in 0..3 {
        match unsafe {
            CreateFileW(
                PCWSTR(w.as_ptr()),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        } {
            Ok(h) => return Ok(OwnedHandle(h)),
            Err(e)
                if e.code() == HRESULT::from_win32(ERROR_PIPE_BUSY.0) && attempt < 2 =>
            {
                let _ = unsafe { WaitNamedPipeW(PCWSTR(w.as_ptr()), 1500) };
            }
            Err(e) => return Err(e).with_context(|| format!("连接管道失败：{path}")),
        }
    }
    bail!("连接管道超时：{path}")
}

fn pipe_exchange<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
    handle: HANDLE,
    req: &Req,
) -> Result<Resp> {
    let mut wire = serde_json::to_vec(req)?;
    wire.push(b'\n');
    let mut off = 0usize;
    while off < wire.len() {
        let mut written = 0u32;
        unsafe { WriteFile(handle, Some(&wire[off..]), Some(&mut written), None) }
            .context("写入管道失败")?;
        if written == 0 {
            bail!("管道写入返回 0 字节");
        }
        off += written as usize;
    }
    unsafe {
        let _ = FlushFileBuffers(handle);
    }
    let mut line = Vec::with_capacity(256);
    let mut b = [0u8; 1];
    loop {
        let mut read = 0u32;
        unsafe { ReadFile(handle, Some(&mut b), Some(&mut read), None) }.context("读取管道响应失败")?;
        if read == 0 {
            break;
        }
        line.push(b[0]);
        if b[0] == b'\n' || line.len() >= 1_048_576 {
            break;
        }
    }
    let text = std::str::from_utf8(&line)?.trim();
    Ok(serde_json::from_str(text)?)
}

fn helper_exchange_cached(req: &HelperReq<'_>) -> Result<Option<HelperResp>> {
    let mut guard = PERSISTENT_HELPER.lock().unwrap();
    for attempt in 0..2 {
        if guard.is_none() {
            match open_pipe(ELEVATED_HELPER_PIPE) {
                Ok(h) => *guard = Some(h),
                Err(_) => return Ok(None),
            }
        }
        let h = guard.as_ref().unwrap().0;
        match pipe_exchange::<_, HelperResp>(h, req) {
            Ok(resp) => return Ok(Some(resp)),
            Err(_) if attempt == 0 => {
                *guard = None;
                continue;
            }
            Err(_) => {
                *guard = None;
                return Ok(None);
            }
        }
    }
    Ok(None)
}

pub fn probe_privilege() -> HostPrivilegeStatus {
    let elevated = is_process_elevated();
    let (service_installed, scm_running) = query_scm_installed_running();
    let helper_alive = helper_exchange_cached(&HelperReq::Ping)
        .ok()
        .flatten()
        .is_some();
    let service_running = scm_running || ping_service_ctl() || helper_alive;
    let desktop = active_desktop_name();
    let secure_desktop =
        desktop.eq_ignore_ascii_case("Winlogon") || desktop.eq_ignore_ascii_case("Screen-saver");
    let blocked_process = if !elevated && !helper_alive {
        detect_uipi_foreground_block()
    } else {
        None
    };
    let uipi_blocked = (!elevated && !helper_alive) && (blocked_process.is_some() || secure_desktop);
    let can_install_service = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|dir| dir.join("p2pcli-service.exe")))
        .is_some_and(|p| p.is_file());
    HostPrivilegeStatus {
        elevated,
        service_installed,
        service_running,
        secure_desktop,
        uipi_blocked,
        blocked_process,
        can_install_service,
    }
}

pub fn ping_service_ctl() -> bool {
    let Ok(h) = open_pipe(SERVICE_CTL_PIPE) else {
        return false;
    };
    matches!(
        pipe_exchange::<_, ServiceCtlResp>(h.0, &ServiceCtlReq::Ping),
        Ok(ServiceCtlResp::Pong { .. })
    )
}

pub fn try_helper_inject(display: &str, event: &InputEvent) -> Result<bool> {
    let auth_token = current_ipc_auth_token();
    let Some(resp) = helper_exchange_cached(&HelperReq::InjectInput {
        display,
        event,
        auth_token,
    })?
    else {
        return Ok(false);
    };
    match resp {
        HelperResp::Ok => Ok(true),
        HelperResp::Error { message } => bail!("{message}"),
        _ => Ok(true),
    }
}

pub fn try_helper_send_sas() -> Result<()> {
    let auth_token = current_ipc_auth_token();
    let Some(resp) = helper_exchange_cached(&HelperReq::SendSas { auth_token })? else {
        bail!("未连接到提权系统服务助手，无法发送 Ctrl+Alt+Del (SAS)");
    };
    match resp {
        HelperResp::Ok => Ok(()),
        HelperResp::Error { message } => bail!("{message}"),
        _ => Ok(()),
    }
}

pub fn try_helper_vdd_reload(xml_content: &str, display_count: Option<u32>) -> Result<bool> {
    let auth_token = current_ipc_auth_token();
    let Some(resp) = helper_exchange_cached(&HelperReq::VddApplyXmlAndReload {
        xml_content,
        display_count,
        auth_token,
    })?
    else {
        return Ok(false);
    };
    match resp {
        HelperResp::Ok => Ok(true),
        HelperResp::Error { message } => bail!("{message}"),
        _ => Ok(true),
    }
}

/// Checks whether the current foreground window belongs to an elevated / higher-integrity
/// process that rejects standard-user `SendInput` (UIPI).
pub fn detect_uipi_foreground_block() -> Option<String> {
    if is_process_elevated() {
        return None;
    }
    if helper_exchange_cached(&HelperReq::Ping)
        .ok()
        .flatten()
        .is_some()
    {
        return None;
    }
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
        Ok(proc) => {
            let _proc = OwnedHandle(proc);
            let mut tok = HANDLE::default();
            if unsafe { OpenProcessToken(proc, TOKEN_QUERY, &mut tok) }.is_err() {
                return Some(
                    "被控端当前前台窗口权限高于 P2PCLI（UIPI 限制），鼠标和键盘可能无法操作该窗口；可一键安装并启用 P2PCLI 系统服务以穿透管理员窗口与 UAC。".to_string(),
                );
            }
            let _tok = OwnedHandle(tok);
            let mut elev = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            let elevated = unsafe {
                GetTokenInformation(
                    tok,
                    TokenElevation,
                    Some(&mut elev as *mut _ as *mut c_void),
                    std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                    &mut len,
                )
            }
            .is_ok()
                && elev.TokenIsElevated != 0;
            if elevated {
                Some(
                    "被控端前台窗口正以管理员身份运行（UIPI 隔离），未安装系统服务时无法直接操作管理员程序或 UAC 弹窗。".to_string(),
                )
            } else {
                None
            }
        }
        Err(e) if e.code() == HRESULT::from_win32(ERROR_ACCESS_DENIED.0) => Some(
            "被控端当前前台窗口处于高权限/安全桌面上下文，需要管理员权限或 P2PCLI 系统服务才能继续注入键鼠。".to_string(),
        ),
        Err(_) => None,
    }
}

pub fn run_elevated_powershell(script_content: &str, hidden: bool) -> Result<()> {
    let dir = std::env::temp_dir().join("p2pcli-admin");
    std::fs::create_dir_all(&dir)?;
    let script_path = dir.join(format!("task-{}.ps1", std::process::id()));
    std::fs::write(&script_path, script_content)?;

    let op = to_wide("runas");
    let file = to_wide("powershell.exe");
    let args = to_wide(&format!(
        "-NoProfile -ExecutionPolicy Bypass -File \"{}\"",
        script_path.display()
    ));
    let show = if hidden { SW_HIDE } else { SW_SHOW };
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(args.as_ptr()),
            PCWSTR::null(),
            show,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(anyhow!(
            "未能拉起管理员授权窗口（UAC 可能被取消，错误码 {}）",
            res.0 as isize
        ));
    }
    Ok(())
}

pub fn launch_service_install_prompt() -> Result<()> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| anyhow!("无法定位 P2PCLI 安装目录"))?;
    let svc = dir.join("p2pcli-service.exe");
    if !svc.is_file() {
        bail!("当前目录未找到 p2pcli-service.exe");
    }
    let data_dir_arg = current_service_data_dir()
        .map(|p| format!(" --data-dir \"{}\"", p.display()))
        .unwrap_or_default();
    let op = to_wide("runas");
    let file = to_wide(&svc.display().to_string());
    let params = to_wide(&format!("install{data_dir_arg}"));
    let res = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_HIDE,
        )
    };
    if (res.0 as isize) <= 32 {
        bail!("已取消管理员授权或拉起系统服务安装失败（{}）", res.0 as isize);
    }
    Ok(())
}
