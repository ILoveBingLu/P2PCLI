//! Optional Windows Session-0 system service (`p2pcli-service.exe`) control,
//! GUI/standby-host mutual-exclusion handoff, and autostart coordination.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct WinServiceStatusView {
    pub supported: bool,
    pub installed: bool,
    pub running: bool,
    pub auto_start: bool,
    pub helper_connected: bool,
    pub standby_active: bool,
    pub elevated: bool,
    pub bundled_available: bool,
    pub can_install: bool,
    pub data_dir: Option<String>,
    pub note: Option<String>,
}

#[cfg(windows)]
mod imp {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use serde::{Deserialize, Serialize};
    use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_BUSY, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
        FlushFileBuffers, OPEN_EXISTING, ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::WaitNamedPipeW;
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
        QueryServiceConfigW, SC_MANAGER_CONNECT, SERVICE_AUTO_START, SERVICE_QUERY_CONFIG,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows_core::{HRESULT, PCWSTR};

    use super::WinServiceStatusView;

    const SERVICE_CTL_PIPE: &str = p2pcli_core::channel::WIN_SERVICE_CTL_PIPE;
    const SERVICE_NAME: &str = p2pcli_core::channel::WIN_SERVICE_NAME;
    static SERVICE_DATA_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

    #[derive(Serialize)]
    #[serde(tag = "cmd", rename_all = "snake_case")]
    enum ServiceCtlReq {
        Ping,
        Status,
        GuiStarted {
            pid: u32,
            data_dir: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            auth_token: Option<String>,
        },
        GuiExiting {
            pid: u32,
            #[serde(skip_serializing_if = "Option::is_none")]
            auth_token: Option<String>,
        },
    }

    fn current_auth_token() -> Option<String> {
        SERVICE_DATA_DIR
            .lock()
            .unwrap()
            .clone()
            .or_else(p2pcli_core::control::data_dir)
            .and_then(|dir| p2pcli_core::vdd::read_service_ipc_token(&dir))
    }

    #[derive(Default, Deserialize)]
    struct ServiceStatusSnapshot {
        #[serde(default)]
        standby_active: bool,
        #[serde(default)]
        helper_alive: bool,
        #[serde(default)]
        data_dir: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum ServiceCtlResp {
        /// 旧版服务的回复里没有 rev，按 0 算
        Pong {
            #[serde(default)]
            rev: u32,
        },
        Status(ServiceStatusSnapshot),
        #[allow(dead_code)]
        Ok,
        #[allow(dead_code)]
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

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn bundled_service_exe() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let dir = exe.parent()?;
        let candidate = dir.join("p2pcli-service.exe");
        candidate.is_file().then_some(candidate)
    }

    fn pipe_call(req: &ServiceCtlReq) -> Option<ServiceCtlResp> {
        let pipe_w = to_wide(SERVICE_CTL_PIPE);
        let mut handle = None;
        for attempt in 0..3 {
            match unsafe {
                CreateFileW(
                    PCWSTR(pipe_w.as_ptr()),
                    (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            } {
                Ok(h) => {
                    handle = Some(h);
                    break;
                }
                Err(e) if e.code() == HRESULT::from_win32(ERROR_PIPE_BUSY.0) && attempt < 2 => {
                    let _ = unsafe { WaitNamedPipeW(PCWSTR(pipe_w.as_ptr()), 1500) };
                }
                Err(_) => return None,
            }
        }
        let h = handle?;
        let _h = OwnedHandle(h);
        let mut wire = serde_json::to_vec(req).ok()?;
        wire.push(b'\n');
        let mut off = 0usize;
        while off < wire.len() {
            let mut written = 0u32;
            if unsafe { WriteFile(h, Some(&wire[off..]), Some(&mut written), None) }.is_err()
                || written == 0
            {
                return None;
            }
            off += written as usize;
        }
        unsafe {
            let _ = FlushFileBuffers(h);
        }
        let mut line = Vec::with_capacity(256);
        let mut b = [0u8; 1];
        loop {
            let mut read = 0u32;
            if unsafe { ReadFile(h, Some(&mut b), Some(&mut read), None) }.is_err() || read == 0 {
                break;
            }
            line.push(b[0]);
            if b[0] == b'\n' || line.len() >= 1_048_576 {
                break;
            }
        }
        let text = std::str::from_utf8(&line).ok()?.trim();
        serde_json::from_str(text).ok()
    }

    fn query_service_auto_start() -> bool {
        let Ok(scm) = (unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }) else {
            return false;
        };
        let name_w = to_wide(SERVICE_NAME);
        let auto = if let Ok(svc) = unsafe {
            OpenServiceW(scm, PCWSTR(name_w.as_ptr()), SERVICE_QUERY_CONFIG)
        } {
            let mut needed = 0u32;
            let _ = unsafe { QueryServiceConfigW(svc, None, 0, &mut needed) };
            let mut is_auto = false;
            if needed > 0 {
                let mut buf = vec![0u8; needed as usize];
                if unsafe {
                    QueryServiceConfigW(
                        svc,
                        Some(buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
                        needed,
                        &mut needed,
                    )
                }
                .is_ok()
                {
                    let cfg = unsafe { &*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW) };
                    is_auto = cfg.dwStartType == SERVICE_AUTO_START;
                }
            }
            unsafe {
                let _ = CloseServiceHandle(svc);
            }
            is_auto
        } else {
            false
        };
        unsafe {
            let _ = CloseServiceHandle(scm);
        }
        auto
    }

    fn run_service_cli_elevated(args: &str) -> Result<(), String> {
        let exe = bundled_service_exe()
            .ok_or_else(|| "当前安装包目录未包含 p2pcli-service.exe，请重新安装完整版本。".to_string())?;
        let op = to_wide("runas");
        let file = to_wide(&exe.display().to_string());
        let params = to_wide(args);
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
            return Err(format!(
                "需要管理员权限才能操作 Windows 系统服务（UAC 已取消或被阻止，错误码 {}）",
                res.0 as isize
            ));
        }
        Ok(())
    }

    pub fn is_service_autostart_active() -> bool {
        let priv_st = p2pcli_screen::win_service_probe();
        priv_st.service_installed && query_service_auto_start()
    }

    pub fn notify_gui_started(data_dir: &Path) {
        *SERVICE_DATA_DIR.lock().unwrap() = Some(data_dir.to_path_buf());
        p2pcli_screen::set_win_service_data_dir(data_dir.to_path_buf());
        report_gui_started();
    }

    /// 告诉系统服务“桌面版在跑”，它就关掉无人值守的待命节点。返回服务有没有收下
    fn report_gui_started() -> bool {
        let req = ServiceCtlReq::GuiStarted {
            pid: std::process::id(),
            data_dir: None,
            auth_token: current_auth_token(),
        };
        matches!(pipe_call_within(req, Duration::from_secs(3)), Some(ServiceCtlResp::Ok))
    }

    /// 限时问服务：服务卡住时（比如旧版服务的死锁）它要 12 秒才回“超时”，
    /// 在界面主线程上等这么久窗口就“未响应”。放到别的线程问，超时就不等了，那个线程自己收尾
    fn pipe_call_within(req: ServiceCtlReq, timeout: Duration) -> Option<ServiceCtlResp> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("p2pcli-svc-call".into())
            .spawn(move || {
                let _ = tx.send(pipe_call(&req));
            })
            .ok()?;
        rx.recv_timeout(timeout).ok().flatten()
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Health {
        /// 没装或者没在跑：不用管
        NotRunning,
        Ok,
        /// 在跑，但是旧版：没有卡死自己重启、升级自己换新版的能力（rev 是它报的版本）
        Outdated(u32),
        /// 在跑，3 秒不回话：卡住了
        Unresponsive,
    }

    fn service_health() -> Health {
        if !p2pcli_screen::win_service_probe().service_running {
            return Health::NotRunning;
        }
        match pipe_call_within(ServiceCtlReq::Ping, Duration::from_secs(3)) {
            Some(ServiceCtlResp::Pong { rev }) if rev >= p2pcli_core::channel::WIN_SERVICE_REV => Health::Ok,
            Some(ServiceCtlResp::Pong { rev }) => Health::Outdated(rev),
            // 回了别的（比如报错）也算还活着
            Some(_) => Health::Ok,
            None => Health::Unresponsive,
        }
    }

    /// 后台服务是旧版或者卡住了：问用户要不要一键修复（弹一次管理员确认），这次运行只问一次。
    /// 旧版服务卡住时收不到桌面版的报到，待命节点让不了位，同一台电脑两个身份一样的节点抢着在线，
    /// 别的设备时连时断；它也不会自己换成新装的版本，只有重启电脑或者重启服务才行，普通用户不会弄
    fn offer_repair(app: &tauri::AppHandle, health: &Health) {
        use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
        let why = if *health == Health::Unresponsive {
            "这台电脑上的 P2PCLI 后台服务卡住了"
        } else {
            "这台电脑上的 P2PCLI 后台服务还是旧版本，升级后没有换上新版"
        };
        let msg = format!(
            "{why}，可能导致别的设备连这台电脑时连时断、关掉 P2PCLI 时卡住。\n\n点“修复”会弹出一次管理员确认，几秒钟就好。"
        );
        let yes = app
            .dialog()
            .message(msg)
            .title("修复 P2PCLI 后台服务")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom("修复".into(), "以后再说".into()))
            .blocking_show();
        if !yes {
            tracing::info!(?health, "用户暂不修复后台服务");
            return;
        }
        let dir = SERVICE_DATA_DIR.lock().unwrap().clone().or_else(p2pcli_core::control::data_dir);
        let args = match &dir {
            Some(d) => format!("repair --data-dir \"{}\"", d.display()),
            None => "repair".to_string(),
        };
        if let Err(e) = run_service_cli_elevated(&args) {
            tracing::warn!("修复后台服务没启动：{e}");
            return;
        }
        // 停旧服务最多 15 秒、再启动新的：等它回话
        let deadline = Instant::now() + Duration::from_secs(45);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(2));
            if service_health() == Health::Ok {
                tracing::info!("后台服务修好了");
                report_gui_started();
                return;
            }
        }
        tracing::warn!(health = ?service_health(), "修复后台服务后还是不正常");
        app.dialog()
            .message("后台服务还是没有恢复。重启一次电脑也能解决。")
            .title("修复 P2PCLI 后台服务")
            .kind(MessageDialogKind::Warning)
            .blocking_show();
    }

    /// 每 30 秒再报一次到：服务比桌面版后装上、重启过、或者上次报到没处理到，都能自己纠正过来，
    /// 不会两份同身份的节点同时在线。服务没装就什么都不做（连不上管道马上返回）。
    /// 顺带看服务是不是旧版或者卡住了：旧版第一次看到就问，不回话要连着两次才问（免得赶上它正在重启）
    pub fn keep_reporting_gui(app: tauri::AppHandle) {
        let _ = std::thread::Builder::new()
            .name("p2pcli-svc-report".into())
            .spawn(move || {
                let mut last_ok: Option<bool> = None;
                let mut offered = false;
                let mut unresponsive = 0u32;
                std::thread::sleep(Duration::from_secs(8));
                loop {
                    if !offered {
                        let health = service_health();
                        unresponsive = if health == Health::Unresponsive { unresponsive + 1 } else { 0 };
                        if matches!(health, Health::Outdated(_)) || unresponsive >= 2 {
                            offered = true;
                            tracing::warn!(?health, "后台服务需要修复，问用户");
                            offer_repair(&app, &health);
                        }
                    }
                    std::thread::sleep(Duration::from_secs(30));
                    let ok = report_gui_started();
                    if ok {
                        if last_ok != Some(true) {
                            tracing::info!("已向 P2PCLI 系统服务报到（桌面版在跑，待命节点让位）");
                        }
                        last_ok = Some(true);
                    } else if p2pcli_screen::win_service_probe().service_running {
                        if last_ok != Some(false) {
                            tracing::warn!("向 P2PCLI 系统服务报到没成功，30 秒后再试");
                        }
                        last_ok = Some(false);
                    } else {
                        last_ok = None;
                    }
                }
            });
    }

    /// 退出时告诉服务“桌面版走了”。在主线程上调：最多等 1.5 秒，服务卡住也不拖着不让退出。
    /// 没送到也没关系：服务每 2 秒看一眼桌面版的控制口，没了照样会接班
    pub fn notify_gui_exiting() {
        let req = ServiceCtlReq::GuiExiting {
            pid: std::process::id(),
            auth_token: current_auth_token(),
        };
        let _ = pipe_call_within(req, Duration::from_millis(1500));
    }

    pub fn status(data_dir: &Path) -> WinServiceStatusView {
        let probe = p2pcli_screen::win_service_probe();
        let bundled = bundled_service_exe().is_some();
        let auto_start = if probe.service_installed {
            query_service_auto_start()
        } else {
            false
        };
        let snap = if probe.service_running {
            // 设置页打开时在主线程上查：服务卡住也最多等 2 秒
            match pipe_call_within(ServiceCtlReq::Status, Duration::from_secs(2)) {
                Some(ServiceCtlResp::Status(s)) => Some(s),
                _ => None,
            }
        } else {
            None
        };
        let helper_connected = snap
            .as_ref()
            .map(|s| s.helper_alive)
            .unwrap_or(probe.elevated || (probe.service_running && !probe.uipi_blocked));
        let note = if crate::portable() {
            Some("当前为便携版运行；建议在安装版中启用系统服务（便携版启用时也会固定绑定当前目录路径）。".to_string())
        } else if !bundled && !probe.service_installed {
            Some("开发或精简目录中未找到 p2pcli-service.exe，请使用标准安装包。".to_string())
        } else if !probe.service_installed {
            Some("默认以普通用户权限运行（零 UAC 门槛）。安装可选系统服务后，可操作 UAC 弹窗、管理员窗口，并在重启或锁屏后直接远程接入。".to_string())
        } else {
            None
        };

        WinServiceStatusView {
            supported: true,
            installed: probe.service_installed,
            running: probe.service_running,
            auto_start,
            helper_connected,
            standby_active: snap.as_ref().is_some_and(|s| s.standby_active),
            elevated: probe.elevated,
            bundled_available: bundled,
            can_install: bundled && !crate::portable(),
            data_dir: snap
                .and_then(|s| s.data_dir)
                .or_else(|| Some(data_dir.display().to_string())),
            note,
        }
    }

    fn wait_until<F: Fn() -> WinServiceStatusView>(pred: F, done: impl Fn(&WinServiceStatusView) -> bool) -> WinServiceStatusView {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let st = pred();
            if done(&st) || Instant::now() >= deadline {
                return st;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub fn install(data_dir: &Path) -> Result<WinServiceStatusView, String> {
        let args = format!("install --data-dir \"{}\"", data_dir.display());
        run_service_cli_elevated(&args)?;
        let view = wait_until(|| status(data_dir), |s| s.installed && s.running);
        notify_gui_started(data_dir);
        if view.auto_start {
            let _ = crate::autostart::apply(true, true);
        }
        Ok(view)
    }

    pub fn uninstall(data_dir: &Path, restore_user_autostart: bool, silent: bool) -> Result<WinServiceStatusView, String> {
        run_service_cli_elevated("uninstall")?;
        let view = wait_until(|| status(data_dir), |s| !s.installed);
        if !view.installed && restore_user_autostart && !(cfg!(debug_assertions) || crate::portable()) {
            let _ = crate::autostart::apply(true, silent);
        }
        Ok(view)
    }

    pub fn start(data_dir: &Path) -> Result<WinServiceStatusView, String> {
        run_service_cli_elevated("start")?;
        let view = wait_until(|| status(data_dir), |s| s.running);
        notify_gui_started(data_dir);
        Ok(view)
    }

    pub fn stop(data_dir: &Path) -> Result<WinServiceStatusView, String> {
        run_service_cli_elevated("stop")?;
        Ok(wait_until(|| status(data_dir), |s| !s.running))
    }
}

#[cfg(not(windows))]
#[cfg_attr(mobile, allow(dead_code))]
mod imp {
    use std::path::Path;

    use super::WinServiceStatusView;

    pub fn is_service_autostart_active() -> bool {
        false
    }

    pub fn notify_gui_started(_data_dir: &Path) {}

    pub fn keep_reporting_gui<R: tauri::Runtime>(_app: tauri::AppHandle<R>) {}

    pub fn notify_gui_exiting() {}

    pub fn status(_data_dir: &Path) -> WinServiceStatusView {
        WinServiceStatusView {
            supported: false,
            note: Some("Windows 系统服务模式仅适用于 Windows 端。".to_string()),
            ..Default::default()
        }
    }

    pub fn install(_data_dir: &Path) -> Result<WinServiceStatusView, String> {
        Err("仅 Windows 支持安装 P2PCLI 系统服务".to_string())
    }

    pub fn uninstall(
        _data_dir: &Path,
        _restore_user_autostart: bool,
        _silent: bool,
    ) -> Result<WinServiceStatusView, String> {
        Err("仅 Windows 支持卸载 P2PCLI 系统服务".to_string())
    }

    pub fn start(_data_dir: &Path) -> Result<WinServiceStatusView, String> {
        Err("仅 Windows 支持启动 P2PCLI 系统服务".to_string())
    }

    pub fn stop(_data_dir: &Path) -> Result<WinServiceStatusView, String> {
        Err("仅 Windows 支持停止 P2PCLI 系统服务".to_string())
    }
}

#[cfg_attr(mobile, allow(unused_imports))]
pub(crate) use imp::{
    install, is_service_autostart_active, keep_reporting_gui, notify_gui_exiting, notify_gui_started, start, status,
    stop, uninstall,
};
