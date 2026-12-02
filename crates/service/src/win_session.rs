//! Session 0 worker spawning, SDDL named-pipe IPC servers, active input desktop
//! switching (`winsta0\default` / `Winlogon`), `SendSAS`, VDD XML reload, and UIPI input.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_PIPE_CONNECTED, FreeLibrary, HANDLE, HLOCAL,
    LocalFree, STILL_ACTIVE,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    TokenPrimary, TokenSessionId,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEWINDOW,
    DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP, DESKTOP_WRITEOBJECTS, GetUserObjectInformationW,
    HDESK, OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcess,
    OpenProcessToken, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
    TerminateProcess,
};
use windows_core::{BOOL, HRESULT, PCWSTR, PWSTR, s, w};

use crate::handoff::DesktopKind;
use crate::ipc::{
    ELEVATED_HELPER_PIPE, HelperReq, HelperResp, SERVICE_CTL_PIPE, ServiceCtlReq, ServiceCtlResp,
    decode_json_line, encode_json_line,
};
use crate::win_scm::to_wide;

const VDD_PIPE_NAME: &str = r"\\.\pipe\MTTVirtualDisplayPipe";
const VDD_SETTINGS_DIR: &str = r"C:\VirtualDisplayDriver";
const VDD_SETTINGS_PATH: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";

/// LocalSystem (SY) + Administrators (BA) get full control; Authenticated Users (AU) get R/W.
const PIPE_SDDL: PCWSTR = w!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)");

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

pub struct WorkerProcess {
    handle: OwnedHandle,
    pub pid: u32,
    pub session_id: u32,
}

impl WorkerProcess {
    pub fn try_wait_exit(&self) -> Option<i32> {
        let mut code = 0u32;
        if unsafe { GetExitCodeProcess(self.handle.0, &mut code) }.is_ok()
            && code != STILL_ACTIVE.0 as u32
        {
            Some(code as i32)
        } else {
            None
        }
    }

    pub fn kill(&self) {
        unsafe {
            let _ = TerminateProcess(self.handle.0, 1);
        }
    }
}

unsafe impl Send for WorkerProcess {}
unsafe impl Sync for WorkerProcess {}

struct PipeSecurity {
    sd: PSECURITY_DESCRIPTOR,
    sa: SECURITY_ATTRIBUTES,
}

impl PipeSecurity {
    fn create() -> Result<Self> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PIPE_SDDL,
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
        }
        .context("构造服务命名管道安全描述符失败")?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: BOOL(0),
        };
        Ok(Self { sd, sa })
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        if !self.sd.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.sd.0)));
            }
        }
    }
}

pub fn active_console_session_id() -> Option<u32> {
    let id = unsafe { WTSGetActiveConsoleSessionId() };
    if id == 0xFFFF_FFFF { None } else { Some(id) }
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

pub fn is_process_alive(pid: u32) -> bool {
    let Ok(proc) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let _proc = OwnedHandle(proc);
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(proc, &mut code) }.is_ok() && code == STILL_ACTIVE.0 as u32
}

pub fn current_input_desktop_name() -> String {
    let Ok(desk) = (unsafe {
        OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS)
    }) else {
        return "Unknown".to_string();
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

pub fn current_desktop_kind() -> DesktopKind {
    if is_secure_desktop_name(&current_input_desktop_name()) {
        DesktopKind::Winlogon
    } else {
        DesktopKind::Default
    }
}

fn is_secure_desktop_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("Winlogon") || name.eq_ignore_ascii_case("Screen-saver")
}

/// Switches the calling worker thread onto whichever desktop currently receives user input
/// (normal `Default` desktop, UAC prompt, or `Winlogon` lock/login screen).
fn switch_to_input_desktop(prev_desk: &mut Option<HDESK>) -> String {
    let flags = DESKTOP_ACCESS_FLAGS(
        DESKTOP_READOBJECTS.0
            | DESKTOP_WRITEOBJECTS.0
            | DESKTOP_CREATEWINDOW.0
            | DESKTOP_SWITCHDESKTOP.0,
    );
    let Ok(desk) = (unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, flags) }) else {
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

    if unsafe { SetThreadDesktop(desk) }.is_ok() {
        if let Some(old) = prev_desk.replace(desk) {
            unsafe {
                let _ = CloseDesktop(old);
            }
        }
    } else {
        unsafe {
            let _ = CloseDesktop(desk);
        }
    }
    name
}

pub fn spawn_helper_worker(exe: &Path, session_id: u32) -> Result<WorkerProcess> {
    let mut sys_tok = HANDLE::default();
    let access = TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ASSIGN_PRIMARY
        | TOKEN_ADJUST_SESSIONID
        | TOKEN_ADJUST_DEFAULT;
    unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut sys_tok) }
        .context("打开服务主令牌失败")?;
    let _sys_tok = OwnedHandle(sys_tok);

    let mut dup_tok = HANDLE::default();
    unsafe {
        DuplicateTokenEx(
            sys_tok,
            access,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut dup_tok,
        )
    }
    .context("复制系统主令牌失败")?;
    let _dup_tok = OwnedHandle(dup_tok);

    unsafe {
        SetTokenInformation(
            dup_tok,
            TokenSessionId,
            &session_id as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        )
    }
    .context("设置助手令牌会话 ID 失败")?;

    let mut cmd_w = to_wide(&format!("\"{}\" run-worker", exe.display()));
    let mut desktop_w = to_wide(r"winsta0\default");
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR::from_raw(desktop_w.as_mut_ptr()),
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessAsUserW(
            Some(dup_tok),
            PCWSTR::null(),
            Some(PWSTR::from_raw(cmd_w.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        )
    }
    .with_context(|| format!("在控制台会话 {session_id} 启动提权助手进程失败"))?;

    unsafe {
        let _ = CloseHandle(pi.hThread);
    }
    Ok(WorkerProcess {
        handle: OwnedHandle(pi.hProcess),
        pid: pi.dwProcessId,
        session_id,
    })
}

fn send_sas_ctrl_alt_del() -> Result<()> {
    let module = unsafe { LoadLibraryW(w!("sas.dll")) }.context("加载 sas.dll 失败")?;
    let proc = unsafe { GetProcAddress(module, s!("SendSAS")) };
    let res = if let Some(f) = proc {
        let send_sas: unsafe extern "system" fn(BOOL) = unsafe { std::mem::transmute(f) };
        unsafe {
            send_sas(BOOL(0));
        }
        Ok(())
    } else {
        Err(anyhow::anyhow!("sas.dll 缺少 SendSAS 导出函数"))
    };
    unsafe {
        let _ = FreeLibrary(module);
    }
    res
}

fn send_vdd_pipe_command(cmd: &str) -> Result<()> {
    let pipe_w = to_wide(VDD_PIPE_NAME);
    let handle = unsafe {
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
    .context("连接虚拟显示器控制管道失败（MTTVirtualDisplayPipe）")?;
    let _handle = OwnedHandle(handle);

    let utf16: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
    let mut bytes = Vec::with_capacity(utf16.len() * 2);
    for unit in utf16 {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    write_pipe_bytes(handle, &bytes)?;
    Ok(())
}

fn apply_vdd_xml_and_reload(xml_content: &str, display_count: Option<u32>) -> Result<()> {
    std::fs::create_dir_all(VDD_SETTINGS_DIR)
        .with_context(|| format!("创建 {VDD_SETTINGS_DIR} 失败"))?;
    std::fs::write(VDD_SETTINGS_PATH, xml_content)
        .with_context(|| format!("写入 {VDD_SETTINGS_PATH} 失败"))?;
    if let Some(count) = display_count {
        send_vdd_pipe_command(&format!("SETDISPLAYCOUNT {count}"))?;
    }
    send_vdd_pipe_command("RELOAD_DRIVER")?;
    Ok(())
}

fn create_pipe_server(name: &str, sa: &SECURITY_ATTRIBUTES) -> Result<HANDLE> {
    let name_w = to_wide(name);
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name_w.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            65_536,
            65_536,
            1_000,
            Some(sa),
        )
    };
    if h.is_invalid() {
        return Err(windows_core::Error::from_thread())
            .with_context(|| format!("创建命名管道失败：{name}"));
    }
    Ok(h)
}

fn accept_pipe_client(handle: HANDLE) -> Result<()> {
    if let Err(e) = unsafe { ConnectNamedPipe(handle, None) } {
        if e.code() != HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) {
            return Err(e).context("等待命名管道连接失败");
        }
    }
    Ok(())
}

fn read_pipe_line(handle: HANDLE) -> Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let mut read = 0u32;
        match unsafe { ReadFile(handle, Some(&mut byte), Some(&mut read), None) } {
            Ok(()) if read == 0 => {
                return Ok((!buf.is_empty()).then_some(buf));
            }
            Ok(()) => {
                buf.push(byte[0]);
                if byte[0] == b'\n' || buf.len() >= 1_048_576 {
                    return Ok(Some(buf));
                }
            }
            Err(e) if e.code() == HRESULT::from_win32(ERROR_BROKEN_PIPE.0) => {
                return Ok((!buf.is_empty()).then_some(buf));
            }
            Err(e) => return Err(e).context("读取命名管道数据失败"),
        }
    }
}

fn write_pipe_bytes(handle: HANDLE, bytes: &[u8]) -> Result<()> {
    let mut offset = 0usize;
    while offset < bytes.len() {
        let mut written = 0u32;
        unsafe { WriteFile(handle, Some(&bytes[offset..]), Some(&mut written), None) }
            .context("写入命名管道数据失败")?;
        if written == 0 {
            bail!("写入命名管道时返回 0 字节");
        }
        offset += written as usize;
    }
    unsafe {
        let _ = FlushFileBuffers(handle);
    }
    Ok(())
}

pub fn call_helper_shutdown() {
    let name_w = to_wide(ELEVATED_HELPER_PIPE);
    let Ok(h) = (unsafe {
        CreateFileW(
            PCWSTR(name_w.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }) else {
        return;
    };
    let _h = OwnedHandle(h);
    if let Ok(req) = encode_json_line(&HelperReq::Shutdown) {
        let _ = write_pipe_bytes(h, &req);
        let _ = read_pipe_line(h);
    }
}

pub fn run_helper_worker() -> Result<()> {
    let sec = PipeSecurity::create()?;
    let stop = Arc::new(AtomicBool::new(false));
    let elevated = is_process_elevated();
    let mut thread_desktop: Option<HDESK> = None;

    while !stop.load(Ordering::Relaxed) {
        let pipe = create_pipe_server(ELEVATED_HELPER_PIPE, &sec.sa)?;
        let _pipe = OwnedHandle(pipe);
        if accept_pipe_client(pipe).is_err() {
            continue;
        }
        loop {
            let line = match read_pipe_line(pipe) {
                Ok(Some(v)) => v,
                Ok(None) | Err(_) => break,
            };
            let desktop = switch_to_input_desktop(&mut thread_desktop);
            let session_id = active_console_session_id().unwrap_or(0);
            let resp = match decode_json_line::<HelperReq>(&line) {
                Ok(HelperReq::Ping) => HelperResp::Pong {
                    pid: std::process::id(),
                    session_id,
                    desktop,
                    elevated,
                },
                Ok(HelperReq::DesktopInfo) => HelperResp::DesktopInfo {
                    session_id,
                    is_secure_desktop: is_secure_desktop_name(&desktop),
                    desktop,
                    elevated,
                },
                Ok(HelperReq::InjectInput { display, event }) => {
                    match p2pcli_screen::win_inject_direct(&display, &event) {
                        Ok(()) => HelperResp::Ok,
                        Err(e) => HelperResp::Error {
                            message: format!("{e:#}"),
                        },
                    }
                }
                Ok(HelperReq::SendSas) => match send_sas_ctrl_alt_del() {
                    Ok(()) => HelperResp::Ok,
                    Err(e) => HelperResp::Error {
                        message: format!("{e:#}"),
                    },
                },
                Ok(HelperReq::VddApplyXmlAndReload {
                    xml_content,
                    display_count,
                }) => match apply_vdd_xml_and_reload(&xml_content, display_count) {
                    Ok(()) => HelperResp::Ok,
                    Err(e) => HelperResp::Error {
                        message: format!("{e:#}"),
                    },
                },
                Ok(HelperReq::Shutdown) => {
                    stop.store(true, Ordering::Relaxed);
                    HelperResp::Ok
                }
                Err(e) => HelperResp::Error {
                    message: format!("助手请求解析失败：{e:#}"),
                },
            };
            if let Ok(bytes) = encode_json_line(&resp) {
                if write_pipe_bytes(pipe, &bytes).is_err() {
                    break;
                }
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
        }
        unsafe {
            let _ = DisconnectNamedPipe(pipe);
        }
    }
    if let Some(d) = thread_desktop.take() {
        unsafe {
            let _ = CloseDesktop(d);
        }
    }
    Ok(())
}

pub fn serve_control_pipe<F>(stop: Arc<AtomicBool>, handler: F)
where
    F: Fn(ServiceCtlReq) -> ServiceCtlResp + Send + Sync + 'static,
{
    let Ok(sec) = PipeSecurity::create() else {
        tracing::error!("无法初始化服务控制管道安全策略");
        return;
    };
    while !stop.load(Ordering::Relaxed) {
        let pipe = match create_pipe_server(SERVICE_CTL_PIPE, &sec.sa) {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!("创建服务控制管道失败：{e:#}");
                std::thread::sleep(std::time::Duration::from_millis(500));
                continue;
            }
        };
        let _pipe = OwnedHandle(pipe);
        if accept_pipe_client(pipe).is_err() {
            continue;
        }
        while !stop.load(Ordering::Relaxed) {
            let line = match read_pipe_line(pipe) {
                Ok(Some(v)) => v,
                Ok(None) | Err(_) => break,
            };
            let resp = match decode_json_line::<ServiceCtlReq>(&line) {
                Ok(req) => handler(req),
                Err(e) => ServiceCtlResp::Error {
                    message: format!("请求解析失败：{e:#}"),
                },
            };
            if let Ok(bytes) = encode_json_line(&resp) {
                if write_pipe_bytes(pipe, &bytes).is_err() {
                    break;
                }
            }
        }
        unsafe {
            let _ = DisconnectNamedPipe(pipe);
        }
    }
}
