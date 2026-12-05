//! Windows Service Control Manager (SCM) lifecycle and registration.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::sync::{mpsc, watch};
use windows::Win32::Foundation::{ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST};
use windows::Win32::Storage::FileSystem::DELETE;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, RegCloseKey,
    RegCreateKeyExW, RegSetValueExW,
};
use windows::Win32::System::RemoteDesktop::WTSSESSION_NOTIFICATION;
use windows::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW,
    DeleteService, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW, QueryServiceConfigW,
    QueryServiceStatusEx, RegisterServiceCtrlHandlerExW, SC_ACTION, SC_ACTION_RESTART, SC_HANDLE,
    SC_MANAGER_ALL_ACCESS, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_SESSIONCHANGE,
    SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
    SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS, SERVICE_CONTROL_SESSIONCHANGE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL,
    SERVICE_FAILURE_ACTIONSW, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE,
    SERVICE_STATUS_HANDLE, SERVICE_STATUS_PROCESS, SERVICE_STOP, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, StartServiceCtrlDispatcherW,
    StartServiceW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_LOGOFF,
    WTS_SESSION_LOGON, WTS_SESSION_UNLOCK,
};
use windows_core::{HRESULT, PCWSTR, PWSTR};

pub const SERVICE_NAME: &str = p2pcli_core::channel::WIN_SERVICE_NAME;
pub const SERVICE_DISPLAY_NAME: &str = p2pcli_core::channel::WIN_SERVICE_DISPLAY_NAME;

#[derive(Debug, Clone, Default)]
pub struct WinScmStatus {
    pub installed: bool,
    pub running: bool,
    pub auto_start: bool,
    pub pid: Option<u32>,
    pub bin_path: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum ScmEvent {
    ConsoleConnect(u32),
    ConsoleDisconnect(u32),
    SessionLock(u32),
    SessionUnlock(u32),
    SessionLogon(u32),
    SessionLogoff(u32),
    Stop,
}

type RunnerFn = Box<dyn FnOnce(Option<PathBuf>, watch::Receiver<bool>, mpsc::UnboundedReceiver<ScmEvent>) + Send>;

struct DispatcherState {
    data_dir: Option<PathBuf>,
    runner: Mutex<Option<RunnerFn>>,
    status_handle: Mutex<Option<isize>>,
    stop_tx: Mutex<Option<watch::Sender<bool>>>,
    events_tx: Mutex<Option<mpsc::UnboundedSender<ScmEvent>>>,
}

static DISPATCHER: OnceLock<DispatcherState> = OnceLock::new();

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn build_service_bin_path(exe: &Path, data_dir: Option<&Path>) -> String {
    let mut cmd = format!("\"{}\" run-service", exe.display());
    if let Some(dir) = data_dir {
        cmd.push_str(&format!(" --data-dir \"{}\"", dir.display()));
    }
    cmd
}

struct ScHandle(SC_HANDLE);
impl Drop for ScHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

fn enable_software_sas() {
    let subkey = to_wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System");
    let value_name = to_wide("SoftwareSASGeneration");
    unsafe {
        let mut hkey = HKEY::default();
        let rc = RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        );
        if rc.0 == 0 {
            let val: u32 = 3;
            let _ = RegSetValueExW(
                hkey,
                PCWSTR(value_name.as_ptr()),
                None,
                REG_DWORD,
                Some(&val.to_le_bytes()),
            );
            let _ = RegCloseKey(hkey);
        }
    }
}

pub fn install_service(exe: &Path, data_dir: Option<&Path>, start_now: bool) -> Result<()> {
    enable_software_sas();
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS) }
        .context("打开 Windows 服务管理器失败（需要管理员权限）")?;
    let _scm = ScHandle(scm);

    let name_w = to_wide(SERVICE_NAME);
    let display_w = to_wide(SERVICE_DISPLAY_NAME);
    let bin_path = build_service_bin_path(exe, data_dir);
    let bin_w = to_wide(&bin_path);

    let svc = match unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_ALL_ACCESS) } {
        Ok(existing) => {
            unsafe {
                ChangeServiceConfigW(
                    existing,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    PCWSTR(bin_w.as_ptr()),
                    PCWSTR::null(),
                    None,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    PCWSTR(display_w.as_ptr()),
                )
            }
            .context("更新已存在的 P2PCLI 系统服务配置失败")?;
            existing
        }
        Err(_) => unsafe {
            CreateServiceW(
                scm,
                PCWSTR(name_w.as_ptr()),
                PCWSTR(display_w.as_ptr()),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                PCWSTR(bin_w.as_ptr()),
                PCWSTR::null(),
                None,
                PCWSTR::null(),
                PCWSTR::null(),
                PCWSTR::null(),
            )
        }
        .context("创建 P2PCLI 系统服务失败")?,
    };
    let _svc = ScHandle(svc);

    let mut desc_w = to_wide(
        "P2PCLI optional background host service (LocalSystem): supports boot/lock-screen standby, UAC/UIPI input injection, and virtual display driver reload.",
    );
    let desc = SERVICE_DESCRIPTIONW {
        lpDescription: PWSTR::from_raw(desc_w.as_mut_ptr()),
    };
    unsafe {
        let _ = ChangeServiceConfig2W(
            svc,
            SERVICE_CONFIG_DESCRIPTION,
            Some(&desc as *const _ as *const c_void),
        );
    }

    let mut actions = [
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 3_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 5_000,
        },
        SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: 10_000,
        },
    ];
    let failure = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86_400,
        lpRebootMsg: PWSTR::null(),
        lpCommand: PWSTR::null(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    unsafe {
        let _ = ChangeServiceConfig2W(
            svc,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            Some(&failure as *const _ as *const c_void),
        );
    }

    if start_now {
        if let Err(e) = unsafe { StartServiceW(svc, None) } {
            if e.code() != HRESULT::from_win32(ERROR_SERVICE_ALREADY_RUNNING.0) {
                return Err(e).context("启动 P2PCLI 系统服务失败");
            }
        }
    }
    Ok(())
}

pub fn uninstall_service() -> Result<()> {
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS) }
        .context("打开 Windows 服务管理器失败（需要管理员权限）")?;
    let _scm = ScHandle(scm);
    let name_w = to_wide(SERVICE_NAME);
    let svc = match unsafe {
        OpenServiceW(
            scm,
            PCWSTR(name_w.as_ptr()),
            SERVICE_STOP | SERVICE_QUERY_STATUS | DELETE.0,
        )
    } {
        Ok(h) => h,
        Err(e) if e.code() == HRESULT::from_win32(ERROR_SERVICE_DOES_NOT_EXIST.0) => return Ok(()),
        Err(e) => return Err(e).context("打开 P2PCLI 系统服务失败"),
    };
    let _svc = ScHandle(svc);

    let mut st = SERVICE_STATUS::default();
    unsafe {
        let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if matches!(query_process_status(svc), Ok(s) if s.dwCurrentState == SERVICE_STOPPED) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    unsafe { DeleteService(svc) }.context("删除 P2PCLI 系统服务失败")?;
    Ok(())
}

/// 修复卡住或旧版的服务（要管理员权限，桌面版弹一次 UAC 调过来）：
/// 先请它停，10 秒停不下来就强行结束它的进程；再结束别的 p2pcli-service 进程（旧服务留下的提权助手），
/// 最后让服务指向现在这个程序、重新启动
pub fn repair_service(exe: &Path, data_dir: Option<&Path>) -> Result<()> {
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_ALL_ACCESS) }
        .context("打开 Windows 服务管理器失败（需要管理员权限）")?;
    let _scm = ScHandle(scm);
    let name_w = to_wide(SERVICE_NAME);
    if let Ok(svc) = unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_STOP | SERVICE_QUERY_STATUS) } {
        let _svc = ScHandle(svc);
        let pid = query_process_status(svc).map(|s| s.dwProcessId).unwrap_or(0);
        let mut st = SERVICE_STATUS::default();
        unsafe {
            let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
        }
        let stopped = |svc| matches!(query_process_status(svc), Ok(s) if s.dwCurrentState == SERVICE_STOPPED);
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !stopped(svc) {
            std::thread::sleep(Duration::from_millis(200));
        }
        if !stopped(svc) && pid != 0 {
            tracing::warn!(pid, "服务 10 秒没停下来，强行结束");
            taskkill(&["/F", "/PID", &pid.to_string()]);
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline && !stopped(svc) {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    // 旧服务留下的提权助手（在用户桌面上跑的 p2pcli-service），不包括自己
    let me = std::process::id().to_string();
    taskkill(&["/F", "/IM", "p2pcli-service.exe", "/FI", &format!("PID ne {me}")]);
    install_service(exe, data_dir, true)
}

fn taskkill(args: &[&str]) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let sys = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let _ = std::process::Command::new(sys.join("System32").join("taskkill.exe"))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

pub fn start_service() -> Result<()> {
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .context("打开 Windows 服务管理器失败")?;
    let _scm = ScHandle(scm);
    let name_w = to_wide(SERVICE_NAME);
    let svc = unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_START | SERVICE_QUERY_STATUS) }
        .context("未安装 P2PCLI 系统服务")?;
    let _svc = ScHandle(svc);
    if let Err(e) = unsafe { StartServiceW(svc, None) } {
        if e.code() != HRESULT::from_win32(ERROR_SERVICE_ALREADY_RUNNING.0) {
            return Err(e).context("启动 P2PCLI 系统服务失败");
        }
    }
    Ok(())
}

pub fn stop_service() -> Result<()> {
    let scm = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .context("打开 Windows 服务管理器失败")?;
    let _scm = ScHandle(scm);
    let name_w = to_wide(SERVICE_NAME);
    let svc = unsafe { OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_STOP | SERVICE_QUERY_STATUS) }
        .context("未安装 P2PCLI 系统服务")?;
    let _svc = ScHandle(svc);
    let mut st = SERVICE_STATUS::default();
    unsafe {
        let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut st);
    }
    Ok(())
}

fn query_process_status(svc: SC_HANDLE) -> Result<SERVICE_STATUS_PROCESS> {
    let mut buf = vec![0u8; std::mem::size_of::<SERVICE_STATUS_PROCESS>()];
    let mut needed = 0u32;
    unsafe {
        QueryServiceStatusEx(
            svc,
            SC_STATUS_PROCESS_INFO,
            Some(&mut buf),
            &mut needed,
        )
    }?;
    let ssp = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const SERVICE_STATUS_PROCESS) };
    Ok(ssp)
}

pub fn query_status() -> WinScmStatus {
    let Ok(scm) = (unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }) else {
        return WinScmStatus::default();
    };
    let _scm = ScHandle(scm);
    let name_w = to_wide(SERVICE_NAME);
    let Ok(svc) = (unsafe {
        OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG)
    }) else {
        return WinScmStatus::default();
    };
    let _svc = ScHandle(svc);

    let ssp = query_process_status(svc).unwrap_or_default();
    let running = ssp.dwCurrentState == SERVICE_RUNNING;
    let pid = (ssp.dwProcessId != 0).then_some(ssp.dwProcessId);

    let mut needed = 0u32;
    let _ = unsafe { QueryServiceConfigW(svc, None, 0, &mut needed) };
    let mut auto_start = false;
    let mut bin_path = None;
    if needed > 0 {
        let mut cfg_buf = vec![0u8; needed as usize];
        if unsafe {
            QueryServiceConfigW(
                svc,
                Some(cfg_buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
                needed,
                &mut needed,
            )
        }
        .is_ok()
        {
            let cfg = unsafe { &*(cfg_buf.as_ptr() as *const QUERY_SERVICE_CONFIGW) };
            auto_start = cfg.dwStartType == SERVICE_AUTO_START;
            if !cfg.lpBinaryPathName.is_null() {
                bin_path = unsafe { cfg.lpBinaryPathName.to_string().ok() };
            }
        }
    }

    WinScmStatus {
        installed: true,
        running,
        auto_start,
        pid,
        bin_path,
    }
}

fn set_status(
    handle: SERVICE_STATUS_HANDLE,
    state: SERVICE_STATUS_CURRENT_STATE,
    controls: u32,
    wait_hint: u32,
) {
    let st = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint,
    };
    unsafe {
        let _ = windows::Win32::System::Services::SetServiceStatus(handle, &st);
    }
}

unsafe extern "system" fn ctrl_handler(
    control: u32,
    event_type: u32,
    event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    let Some(disp) = DISPATCHER.get() else {
        return 0;
    };
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(raw) = *disp.status_handle.lock().unwrap() {
                set_status(
                    SERVICE_STATUS_HANDLE(raw as *mut c_void),
                    SERVICE_STOP_PENDING,
                    0,
                    5_000,
                );
            }
            if let Some(tx) = disp.stop_tx.lock().unwrap().as_ref() {
                let _ = tx.send(true);
            }
            if let Some(tx) = disp.events_tx.lock().unwrap().as_ref() {
                let _ = tx.send(ScmEvent::Stop);
            }
            0
        }
        SERVICE_CONTROL_SESSIONCHANGE => {
            let sid = if !event_data.is_null() {
                unsafe { (*(event_data as *const WTSSESSION_NOTIFICATION)).dwSessionId }
            } else {
                0
            };
            let ev = match event_type {
                WTS_CONSOLE_CONNECT => Some(ScmEvent::ConsoleConnect(sid)),
                WTS_CONSOLE_DISCONNECT => Some(ScmEvent::ConsoleDisconnect(sid)),
                WTS_SESSION_LOCK => Some(ScmEvent::SessionLock(sid)),
                WTS_SESSION_UNLOCK => Some(ScmEvent::SessionUnlock(sid)),
                WTS_SESSION_LOGON => Some(ScmEvent::SessionLogon(sid)),
                WTS_SESSION_LOGOFF => Some(ScmEvent::SessionLogoff(sid)),
                _ => None,
            };
            if let (Some(ev), Some(tx)) = (ev, disp.events_tx.lock().unwrap().as_ref()) {
                let _ = tx.send(ev);
            }
            0
        }
        _ => 0,
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let Some(disp) = DISPATCHER.get() else {
        return;
    };
    let name_w = to_wide(SERVICE_NAME);
    let Ok(handle) = (unsafe {
        RegisterServiceCtrlHandlerExW(PCWSTR(name_w.as_ptr()), Some(ctrl_handler), None)
    }) else {
        return;
    };
    *disp.status_handle.lock().unwrap() = Some(handle.0 as isize);
    set_status(handle, SERVICE_START_PENDING, 0, 5_000);

    let (stop_tx, stop_rx) = watch::channel(false);
    let (events_tx, events_rx) = mpsc::unbounded_channel();
    *disp.stop_tx.lock().unwrap() = Some(stop_tx);
    *disp.events_tx.lock().unwrap() = Some(events_tx);

    set_status(
        handle,
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE,
        0,
    );

    if let Some(runner) = disp.runner.lock().unwrap().take() {
        runner(disp.data_dir.clone(), stop_rx, events_rx);
    }

    set_status(handle, SERVICE_STOPPED, 0, 0);
}

pub fn run_dispatcher(
    data_dir: Option<PathBuf>,
    runner: impl FnOnce(Option<PathBuf>, watch::Receiver<bool>, mpsc::UnboundedReceiver<ScmEvent>)
        + Send
        + 'static,
) -> Result<()> {
    let _ = DISPATCHER.set(DispatcherState {
        data_dir,
        runner: Mutex::new(Some(Box::new(runner))),
        status_handle: Mutex::new(None),
        stop_tx: Mutex::new(None),
        events_tx: Mutex::new(None),
    });

    let mut name_w = to_wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR::from_raw(name_w.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }
        .context("StartServiceCtrlDispatcherW 失败（请通过 Windows SCM 启动，或用 run-worker 运行助手）")?;
    Ok(())
}
