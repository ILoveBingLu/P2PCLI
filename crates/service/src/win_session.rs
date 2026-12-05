//! Session 0 worker spawning, SDDL named-pipe IPC servers, active input desktop
//! switching (`winsta0\default` / `Winlogon`), `SendSAS`, VDD XML reload, and UIPI input.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_SEM_TIMEOUT,
    FreeLibrary, GetLastError, HANDLE, HLOCAL, LocalFree, STILL_ACTIVE,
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
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_CREATEWINDOW,
    DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP, DESKTOP_WRITEOBJECTS, GetUserObjectInformationW,
    HDESK, OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess, OpenProcess,
    OpenProcessToken, PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, STARTUPINFOW, TerminateProcess,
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

const MAX_CONCURRENT_PIPE_CLIENTS: usize = 16;
const MAX_VDD_DISPLAY_COUNT: u32 = 8;

/// LocalSystem (SY) + Administrators (BA) get full control; Authenticated Users (AU) get R/W.
/// Mutating / privileged operations additionally require process identity + `service-ipc.token`.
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
unsafe impl Send for OwnedHandle {}

struct ActiveClientGuard(Arc<AtomicUsize>);
impl Drop for ActiveClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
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

fn is_handle_elevated(proc: HANDLE) -> bool {
    let mut tok = HANDLE::default();
    if unsafe { OpenProcessToken(proc, TOKEN_QUERY, &mut tok) }.is_err() {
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

pub fn is_process_elevated() -> bool {
    is_handle_elevated(unsafe { GetCurrentProcess() })
}

fn normalize_win_path_str(raw: &str) -> String {
    let mut s = raw.trim().replace('/', "\\");
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s.to_ascii_lowercase()
}

fn clean_windows_cli_dir(dir: &Path) -> String {
    let mut s = dir.to_string_lossy().to_string();
    while s.len() > 3 && (s.ends_with('\\') || s.ends_with('/')) {
        s.pop();
    }
    s
}

fn is_client_process_authorized(client_pid: u32, expected_dir: Option<&Path>) -> bool {
    if client_pid == 0 {
        return false;
    }
    let Ok(proc) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, client_pid) }) else {
        return false;
    };
    let _proc = OwnedHandle(proc);
    if is_handle_elevated(proc) {
        return true;
    }
    let mut buf = vec![0u16; 4096];
    let mut len = buf.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(
            proc,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .is_err()
    {
        return false;
    }
    let exe_path = PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
    if !p2pcli_core::vdd::is_allowed_ipc_client_exe_name(&exe_path) {
        return false;
    }
    if let Some(dir) = expected_dir {
        let Some(parent) = exe_path.parent() else {
            return false;
        };
        return normalize_win_path_str(&parent.to_string_lossy())
            == normalize_win_path_str(&dir.to_string_lossy());
    }
    true
}

fn verify_ipc_auth(
    client_pid: u32,
    expected_dir: Option<&Path>,
    data_dir: Option<&Path>,
    provided_token: Option<&str>,
) -> Result<()> {
    if !is_client_process_authorized(client_pid, expected_dir) {
        bail!("未授权的命名管道客户端进程（PID {client_pid}）");
    }
    let Some(dir) = data_dir else {
        bail!("服务未配置固定数据目录，拒绝特权 IPC 请求");
    };
    let Some(expected) = p2pcli_core::vdd::read_service_ipc_token(dir) else {
        bail!("服务认证令牌尚未就绪");
    };
    let provided = provided_token.map(str::trim).unwrap_or("");
    if provided.is_empty() || !p2pcli_core::vdd::constant_time_eq(&expected, provided) {
        bail!("命名管道 IPC 认证令牌校验失败");
    }
    Ok(())
}

fn get_pipe_client_pid(handle: HANDLE) -> Result<u32> {
    let mut pid = 0u32;
    unsafe { GetNamedPipeClientProcessId(handle, &mut pid) }
        .context("获取命名管道客户端进程 ID 失败")?;
    Ok(pid)
}

fn open_pipe_with_retry(name: &str) -> Result<OwnedHandle> {
    let name_w = to_wide(name);
    for attempt in 0..3 {
        match unsafe {
            CreateFileW(
                PCWSTR(name_w.as_ptr()),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        } {
            Ok(h) => return Ok(OwnedHandle(h)),
            Err(e) if e.code() == HRESULT::from_win32(ERROR_PIPE_BUSY.0) && attempt < 2 => {
                let _ = unsafe { WaitNamedPipeW(PCWSTR(name_w.as_ptr()), 1500) };
            }
            Err(e) => return Err(e).with_context(|| format!("连接管道失败：{name}")),
        }
    }
    bail!("连接管道超时：{name}")
}

/// 这个数据目录的桌面版开着没有：看它的本机控制口在不在。只问在不在（等 1 毫秒），不连上去，
/// 桌面版那边什么都不会收到。管道在但正忙（没有空闲实例）也算在
pub fn gui_pipe_present(data_dir: &Path) -> bool {
    let name = to_wide(&p2pcli_core::control::pipe_name(data_dir));
    if unsafe { WaitNamedPipeW(PCWSTR(name.as_ptr()), 1) }.as_bool() {
        return true;
    }
    let err = unsafe { GetLastError() };
    err == ERROR_SEM_TIMEOUT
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

pub fn spawn_helper_worker(exe: &Path, session_id: u32, data_dir: &Path) -> Result<WorkerProcess> {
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

    let mut cmd_w = to_wide(&format!(
        "\"{}\" run-worker --data-dir \"{}\"",
        exe.display(),
        clean_windows_cli_dir(data_dir)
    ));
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
    p2pcli_core::vdd::validate_vdd_settings_xml(xml_content)?;
    if let Some(count) = display_count
        && count > MAX_VDD_DISPLAY_COUNT
    {
        bail!("虚拟显示器数量超出上限（最大 {MAX_VDD_DISPLAY_COUNT}）");
    }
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

pub fn call_helper_shutdown(data_dir: &Path) {
    let Ok(h) = open_pipe_with_retry(ELEVATED_HELPER_PIPE) else {
        return;
    };
    let auth_token = p2pcli_core::vdd::read_service_ipc_token(data_dir);
    if let Ok(req) = encode_json_line(&HelperReq::Shutdown { auth_token }) {
        let _ = write_pipe_bytes(h.0, &req);
        let _ = read_pipe_line(h.0);
    }
}

fn handle_helper_client(
    pipe: OwnedHandle,
    stop: Arc<AtomicBool>,
    elevated: bool,
    data_dir: Option<PathBuf>,
    service_dir: Option<PathBuf>,
) {
    let client_pid = get_pipe_client_pid(pipe.0).unwrap_or(0);
    let mut thread_desktop: Option<HDESK> = None;
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let line = match read_pipe_line(pipe.0) {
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
            Ok(HelperReq::InjectInput {
                display,
                event,
                auth_token,
            }) => {
                match verify_ipc_auth(
                    client_pid,
                    service_dir.as_deref(),
                    data_dir.as_deref(),
                    auth_token.as_deref(),
                ) {
                    Ok(()) => match p2pcli_screen::win_inject_direct(&display, &event) {
                        Ok(()) => HelperResp::Ok,
                        Err(e) => HelperResp::Error {
                            message: format!("{e:#}"),
                        },
                    },
                    Err(e) => HelperResp::Error {
                        message: format!("{e:#}"),
                    },
                }
            }
            Ok(HelperReq::SendSas { auth_token }) => {
                match verify_ipc_auth(
                    client_pid,
                    service_dir.as_deref(),
                    data_dir.as_deref(),
                    auth_token.as_deref(),
                ) {
                    Ok(()) => match send_sas_ctrl_alt_del() {
                        Ok(()) => HelperResp::Ok,
                        Err(e) => HelperResp::Error {
                            message: format!("{e:#}"),
                        },
                    },
                    Err(e) => HelperResp::Error {
                        message: format!("{e:#}"),
                    },
                }
            }
            Ok(HelperReq::VddApplyXmlAndReload {
                xml_content,
                display_count,
                auth_token,
            }) => {
                match verify_ipc_auth(
                    client_pid,
                    service_dir.as_deref(),
                    data_dir.as_deref(),
                    auth_token.as_deref(),
                ) {
                    Ok(()) => match apply_vdd_xml_and_reload(&xml_content, display_count) {
                        Ok(()) => HelperResp::Ok,
                        Err(e) => HelperResp::Error {
                            message: format!("{e:#}"),
                        },
                    },
                    Err(e) => HelperResp::Error {
                        message: format!("{e:#}"),
                    },
                }
            }
            Ok(HelperReq::Shutdown { auth_token }) => {
                match verify_ipc_auth(
                    client_pid,
                    service_dir.as_deref(),
                    data_dir.as_deref(),
                    auth_token.as_deref(),
                ) {
                    Ok(()) => {
                        stop.store(true, Ordering::Release);
                        HelperResp::Ok
                    }
                    Err(e) => HelperResp::Error {
                        message: format!("{e:#}"),
                    },
                }
            }
            Err(e) => HelperResp::Error {
                message: format!("助手请求解析失败：{e:#}"),
            },
        };
        if let Ok(bytes) = encode_json_line(&resp) {
            if write_pipe_bytes(pipe.0, &bytes).is_err() {
                break;
            }
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
    }
    if let Some(d) = thread_desktop.take() {
        unsafe {
            let _ = CloseDesktop(d);
        }
    }
    unsafe {
        let _ = DisconnectNamedPipe(pipe.0);
    }
    if stop.load(Ordering::Acquire) {
        let _ = open_pipe_with_retry(ELEVATED_HELPER_PIPE);
    }
}

pub fn run_helper_worker(data_dir: Option<PathBuf>) -> Result<()> {
    let sec = PipeSecurity::create()?;
    let stop = Arc::new(AtomicBool::new(false));
    let active_clients = Arc::new(AtomicUsize::new(0));
    let elevated = is_process_elevated();
    let effective_data_dir = data_dir.or_else(p2pcli_core::control::data_dir);
    let service_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    while !stop.load(Ordering::Acquire) {
        let pipe = match create_pipe_server(ELEVATED_HELPER_PIPE, &sec.sa) {
            Ok(h) => OwnedHandle(h),
            Err(e) => {
                tracing::warn!("创建提权助手管道失败：{e:#}");
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        if accept_pipe_client(pipe.0).is_err() {
            continue;
        }
        if stop.load(Ordering::Acquire) {
            unsafe {
                let _ = DisconnectNamedPipe(pipe.0);
            }
            break;
        }
        if active_clients.load(Ordering::Acquire) >= MAX_CONCURRENT_PIPE_CLIENTS {
            unsafe {
                let _ = DisconnectNamedPipe(pipe.0);
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        let active_ref = active_clients.clone();
        let stop_ref = stop.clone();
        let data_dir_ref = effective_data_dir.clone();
        let service_dir_ref = service_dir.clone();
        std::thread::Builder::new()
            .name("p2pcli-helper-client".into())
            .spawn(move || {
                active_ref.fetch_add(1, Ordering::AcqRel);
                let _guard = ActiveClientGuard(active_ref);
                handle_helper_client(pipe, stop_ref, elevated, data_dir_ref, service_dir_ref);
            })
            .ok();
    }
    Ok(())
}

fn handle_ctl_client<F>(
    pipe: OwnedHandle,
    stop: Arc<AtomicBool>,
    handler: Arc<F>,
    data_dir: PathBuf,
    service_dir: Option<PathBuf>,
) where
    F: Fn(ServiceCtlReq, u32) -> ServiceCtlResp + Send + Sync + 'static,
{
    let client_pid = get_pipe_client_pid(pipe.0).unwrap_or(0);
    while !stop.load(Ordering::Acquire) {
        let line = match read_pipe_line(pipe.0) {
            Ok(Some(v)) => v,
            Ok(None) | Err(_) => break,
        };
        let resp = match decode_json_line::<ServiceCtlReq>(&line) {
            Ok(req) => {
                let requires_auth = matches!(
                    req,
                    ServiceCtlReq::GuiStarted { .. } | ServiceCtlReq::GuiExiting { .. }
                );
                if requires_auth {
                    match verify_ipc_auth(
                        client_pid,
                        service_dir.as_deref(),
                        Some(&data_dir),
                        req.auth_token(),
                    ) {
                        Ok(()) => handler(req, client_pid),
                        Err(e) => ServiceCtlResp::Error {
                            message: format!("{e:#}"),
                        },
                    }
                } else {
                    handler(req, client_pid)
                }
            }
            Err(e) => ServiceCtlResp::Error {
                message: format!("请求解析失败：{e:#}"),
            },
        };
        if let Ok(bytes) = encode_json_line(&resp) {
            if write_pipe_bytes(pipe.0, &bytes).is_err() {
                break;
            }
        }
    }
    unsafe {
        let _ = DisconnectNamedPipe(pipe.0);
    }
}

pub fn serve_control_pipe<F>(stop: Arc<AtomicBool>, data_dir: PathBuf, handler: F)
where
    F: Fn(ServiceCtlReq, u32) -> ServiceCtlResp + Send + Sync + 'static,
{
    let Ok(sec) = PipeSecurity::create() else {
        tracing::error!("无法初始化服务控制管道安全策略");
        return;
    };
    let handler = Arc::new(handler);
    let active_clients = Arc::new(AtomicUsize::new(0));
    let service_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));

    while !stop.load(Ordering::Acquire) {
        let pipe = match create_pipe_server(SERVICE_CTL_PIPE, &sec.sa) {
            Ok(h) => OwnedHandle(h),
            Err(e) => {
                tracing::warn!("创建服务控制管道失败：{e:#}");
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        if accept_pipe_client(pipe.0).is_err() {
            continue;
        }
        if stop.load(Ordering::Acquire) {
            unsafe {
                let _ = DisconnectNamedPipe(pipe.0);
            }
            break;
        }
        if active_clients.load(Ordering::Acquire) >= MAX_CONCURRENT_PIPE_CLIENTS {
            unsafe {
                let _ = DisconnectNamedPipe(pipe.0);
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }

        let active_ref = active_clients.clone();
        let stop_ref = stop.clone();
        let handler_ref = handler.clone();
        let data_dir_ref = data_dir.clone();
        let service_dir_ref = service_dir.clone();
        std::thread::Builder::new()
            .name("p2pcli-ctl-client".into())
            .spawn(move || {
                active_ref.fetch_add(1, Ordering::AcqRel);
                let _guard = ActiveClientGuard(active_ref);
                handle_ctl_client(pipe, stop_ref, handler_ref, data_dir_ref, service_dir_ref);
            })
            .ok();
    }
}
