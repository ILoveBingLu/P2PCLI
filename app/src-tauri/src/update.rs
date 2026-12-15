//! 在线更新：查 GitHub 发布页上的 latest.json，有新版就下载、核对签名、安装并重启。
//! 签名公钥写在 tauri.conf.json 里，只认用对应私钥签过的安装包，下载链路被人改了也装不上。

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, Url};
use tauri_plugin_updater::{Update, Updater, UpdaterExt};
use tracing::{info, warn};

/// 全局防止手动更新与远程自动更新并发重入的原子锁
static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

struct UpdateBusyGuard;

impl UpdateBusyGuard {
    fn try_acquire() -> Result<Self, String> {
        UPDATE_IN_PROGRESS
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| "已有更新任务正在进行中，请稍候".to_string())
    }
}

impl Drop for UpdateBusyGuard {
    fn drop(&mut self) {
        UPDATE_IN_PROGRESS.store(false, Ordering::Release);
    }
}

#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RemoteUpdateStatusEvent {
    Checking {
        triggered_by: String,
        target_version: String,
    },
    Downloading {
        version: String,
        downloaded: u64,
        total: Option<u64>,
    },
    Installing {
        version: String,
    },
    UpToDate {
        version: String,
    },
    ManualRequired {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

/// 查到了、还没装的新版本
#[derive(Default)]
pub struct PendingUpdate(Mutex<Option<Update>>);

#[derive(Serialize)]
pub struct UpdateView {
    version: String,
    current_version: String,
    notes: Option<String>,
    /// 便携版：不能在软件里装（会装成安装版），打开发布页让用户自己下载新的 zip
    portable: bool,
    /// 发布页
    page: String,
}

/// 发布页：便携版有新版时打开这里下载
const RELEASE_PAGE: &str = p2pcli_core::channel::RELEASE_PAGE;

#[derive(Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum UpdateProgress {
    Downloading { downloaded: u64, total: Option<u64> },
    Installing,
}

/// 下载更新包最多等这么久；检查更新还是 30 秒
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// 安装程序通过该 Local 命名事件请求同用户（含高权限）旧版桌面进程优雅退出以完成覆盖安装
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn installer_exit_event_name_for(bundle_id: &str) -> String {
    format!(r"Local\P2PCLI-UpdateExit-{bundle_id}")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn installer_exit_event_name() -> String {
    installer_exit_event_name_for(p2pcli_core::channel::APP_IDENTIFIER)
}

/// 仅允许 LocalSystem、Administrators 与当前用户自身在中完整性（Medium IL）及以上级别打开并触发退出事件
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn build_installer_exit_sddl(user_sid: &str) -> String {
    format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100002;;;{user_sid})S:(ML;;NW;;;ME)")
}

#[cfg(windows)]
mod win_exit {
    use std::ffi::c_void;
    use std::time::Duration;

    use tauri::{AppHandle, Manager};
    use tracing::{info, warn};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
        TokenUser,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, ResetEvent,
        WaitForSingleObject,
    };
    use windows_core::{BOOL, PCWSTR, PWSTR};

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

    struct OwnedSd(PSECURITY_DESCRIPTOR);
    impl Drop for OwnedSd {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(self.0.0)));
                }
            }
        }
    }

    fn current_user_sid() -> Option<String> {
        let mut tok = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) }.ok()?;
        let _tok = OwnedHandle(tok);

        let mut needed = 0u32;
        let _ = unsafe { GetTokenInformation(tok, TokenUser, None, 0, &mut needed) };
        if needed < std::mem::size_of::<TOKEN_USER>() as u32 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        unsafe {
            GetTokenInformation(
                tok,
                TokenUser,
                Some(buf.as_mut_ptr() as *mut c_void),
                needed,
                &mut needed,
            )
        }
        .ok()?;
        let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
        let mut sid_ptr = PWSTR::null();
        unsafe { ConvertSidToStringSidW(tu.User.Sid, &mut sid_ptr) }.ok()?;
        let sid = unsafe { sid_ptr.to_string().ok() };
        if !sid_ptr.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(sid_ptr.0 as *mut c_void)));
            }
        }
        sid
    }

    fn create_installer_exit_event(name: &str) -> windows_core::Result<OwnedHandle> {
        let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut _sd_guard: Option<OwnedSd> = None;
        let mut sa: Option<SECURITY_ATTRIBUTES> = None;

        if let Some(sid) = current_user_sid() {
            let sddl = super::build_installer_exit_sddl(&sid);
            let sddl_w: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
            let mut sd = PSECURITY_DESCRIPTOR::default();
            match unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR(sddl_w.as_ptr()),
                    SDDL_REVISION_1,
                    &mut sd,
                    None,
                )
            } {
                Ok(()) => {
                    let guard = OwnedSd(sd);
                    sa = Some(SECURITY_ATTRIBUTES {
                        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                        lpSecurityDescriptor: guard.0.0,
                        bInheritHandle: BOOL(0),
                    });
                    _sd_guard = Some(guard);
                }
                Err(e) => {
                    warn!(%e, "构造更新退出事件安全描述符失败，将使用默认进程安全属性");
                }
            }
        } else {
            warn!("未能解析当前用户 SID，将使用默认进程安全属性创建更新退出事件");
        }

        let handle = unsafe {
            CreateEventW(
                sa.as_ref().map(|s| s as *const SECURITY_ATTRIBUTES),
                true,
                false,
                PCWSTR(name_w.as_ptr()),
            )
        }?;
        // 若更新重启瞬间旧句柄尚未完全释放导致打开了已触发的同名事件，先复位避免新实例启动即自退。
        let _ = unsafe { ResetEvent(handle) };
        Ok(OwnedHandle(handle))
    }

    pub(crate) fn start_installer_exit_listener(app: AppHandle) {
        if crate::portable() {
            return;
        }
        let event_name = super::installer_exit_event_name();
        let event = match create_installer_exit_event(&event_name) {
            Ok(h) => h,
            Err(e) => {
                warn!(%event_name, %e, "创建跨权限更新退出事件失败");
                return;
            }
        };
        if let Err(e) = std::thread::Builder::new()
            .name("p2pcli-update-exit".into())
            .spawn(move || {
                let _event = event;
                let res = unsafe { WaitForSingleObject(_event.0, INFINITE) };
                if res == WAIT_OBJECT_0 {
                    info!(%event_name, "收到安装程序优雅退出信号，正在清理并退出以完成更新");
                    crate::cleanup_before_exit(&app, crate::ExitReason::UpdateRestart);
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_secs(3));
                        std::process::exit(0);
                    });
                    if let Some(st) = app.try_state::<crate::AppState>() {
                        let node = st.node();
                        tauri::async_runtime::block_on(async move {
                            let _ = tokio::time::timeout(Duration::from_secs(1), node.shutdown())
                                .await;
                        });
                    }
                    app.exit(0);
                    std::thread::sleep(Duration::from_millis(500));
                    std::process::exit(0);
                }
            })
        {
            warn!(%e, "启动更新退出监听线程失败");
        }
    }
}

#[cfg(windows)]
pub(crate) use win_exit::start_installer_exit_listener;

#[cfg(not(windows))]
pub(crate) fn start_installer_exit_listener(_app: AppHandle) {}

/// 设置里配了 HTTP 代理就走代理；P2PCLI_UPDATE_URL 是测试用的，换成别的更新地址
fn updater(app: &AppHandle, proxy: Option<&str>, force_show_window: bool) -> Result<Updater, String> {
    let mut builder = app.updater_builder().timeout(Duration::from_secs(30));
    if let Some(proxy) = proxy.and_then(|p| p.parse::<Url>().ok()) {
        builder = builder.proxy(proxy);
    }
    if let Some(url) = std::env::var("P2PCLI_UPDATE_URL").ok().and_then(|u| u.parse::<Url>().ok()) {
        builder = builder.endpoints(vec![url]).map_err(|e| format!("更新地址不对：{e}"))?;
    }
    let app_exit = app.clone();
    builder = builder.on_before_exit(move || {
        if let Some(st) = app_exit.try_state::<crate::AppState>() {
            let show_window = force_show_window || crate::window_is_visible(&app_exit);
            if show_window {
                crate::autostart::mark_restart_show_window(&st.data_dir);
            }
        }
        crate::cleanup_before_exit(&app_exit, crate::ExitReason::UpdateRestart);
        app_exit.cleanup_before_exit();
    });
    builder.build().map_err(|e| format!("更新组件没准备好：{e}"))
}

pub async fn check(app: &AppHandle, proxy: Option<String>) -> Result<Option<UpdateView>, String> {
    let update = updater(app, proxy.as_deref(), true)?
        .check()
        .await
        .map_err(|e| {
            warn!("检查更新失败：{e}");
            format!("检查更新失败：{e}")
        })?;
    let view = update.as_ref().map(|u| UpdateView {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
        notes: u.body.clone().filter(|b| !b.trim().is_empty()),
        portable: crate::portable(),
        page: RELEASE_PAGE.into(),
    });
    *app.state::<PendingUpdate>().0.lock().unwrap() = update;
    Ok(view)
}

/// 下载、核对签名、安装，装好就重启；Windows 上安装程序接手后软件会自己退出
pub async fn install(app: &AppHandle, progress: Channel<UpdateProgress>) -> Result<(), String> {
    if cfg!(debug_assertions) {
        return Err("开发版不能在线更新，请用安装包装的正式版".into());
    }
    if crate::portable() {
        return Err("便携版不能在软件里更新：请到发布页下载新的便携版 zip，解压覆盖原来的文件夹".into());
    }
    let _guard = UpdateBusyGuard::try_acquire()?;
    let mut update = app
        .state::<PendingUpdate>()
        .0
        .lock()
        .unwrap()
        .take()
        .ok_or("没有待安装的新版本，请重新检查更新")?;
    // 检查更新的 30 秒超时会原样带到下载，而且算的是整个下载；网慢的时候十几 MB 下不完就报失败。下载放宽到 10 分钟
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    info!(version = %update.version, "开始下载更新");
    let mut downloaded = 0u64;
    let on_chunk = progress.clone();
    update
        .download_and_install(
            |chunk, total| {
                downloaded += chunk as u64;
                let _ = on_chunk.send(UpdateProgress::Downloading { downloaded, total });
            },
            || {
                let _ = progress.send(UpdateProgress::Installing);
            },
        )
        .await
        .map_err(|e| {
            warn!(version = %update.version, downloaded, "更新失败：{e}");
            format!("更新失败：{e}")
        })?;
    info!(version = %update.version, "新版本已装好，重启");
    crate::cleanup_before_exit(app, crate::ExitReason::UpdateRestart);
    let node = app.state::<crate::AppState>().node();
    let _ = tokio::time::timeout(Duration::from_secs(2), node.shutdown()).await;
    crate::restart_show_window(app);
}

/// 收到授权主控／锚点机的远程更新指令后，在后台静默检查并安装官方签名更新包，不强制弹窗。
pub async fn apply_official_update_headless(
    app: AppHandle,
    proxy: Option<String>,
    triggered_by: String,
    expected_channel: String,
    target_version: String,
) {
    use p2pcli_core::channel;
    use p2pcli_core::version_sync::{SemVer, infer_channel};

    if cfg!(debug_assertions) {
        let _ = app.emit(
            "remote-update-status",
            RemoteUpdateStatusEvent::ManualRequired {
                reason: "开发调试构建不支持在线签名覆盖更新".into(),
            },
        );
        return;
    }
    if crate::portable() {
        let _ = app.emit(
            "remote-update-status",
            RemoteUpdateStatusEvent::ManualRequired {
                reason: "便携版不支持自动覆盖更新，请手动下载新版 portable.zip 解压".into(),
            },
        );
        return;
    }
    let Ok(_guard) = UpdateBusyGuard::try_acquire() else {
        info!("已有更新任务在进行中，跳过重复的远程自动更新请求");
        return;
    };

    let _ = app.emit(
        "remote-update-status",
        RemoteUpdateStatusEvent::Checking {
            triggered_by: triggered_by.clone(),
            target_version: target_version.clone(),
        },
    );

    let builder = match updater(&app, proxy.as_deref(), false) {
        Ok(u) => u,
        Err(e) => {
            warn!(%e, "远程自动更新初始化更新器失败");
            let _ = app.emit(
                "remote-update-status",
                RemoteUpdateStatusEvent::Failed { reason: e },
            );
            return;
        }
    };

    let mut update = match builder.check().await {
        Ok(Some(u)) => u,
        Ok(None) => {
            info!("远程更新检查：官方通道暂无更高版本");
            let _ = app.emit(
                "remote-update-status",
                RemoteUpdateStatusEvent::UpToDate {
                    version: channel::BUILD_VERSION.to_string(),
                },
            );
            return;
        }
        Err(e) => {
            let reason = format!("远程自动检查官方更新失败：{e}");
            warn!("{reason}");
            let _ = app.emit(
                "remote-update-status",
                RemoteUpdateStatusEvent::Failed { reason },
            );
            return;
        }
    };

    let remote_ch = infer_channel(&update.version);
    if remote_ch != expected_channel {
        let reason = format!(
            "拒绝跨通道自动更新：预期 {expected_channel}，官方清单为 {remote_ch} ({})",
            update.version
        );
        warn!("{reason}");
        let _ = app.emit(
            "remote-update-status",
            RemoteUpdateStatusEvent::ManualRequired { reason },
        );
        return;
    }
    if let (Ok(rem_sv), Ok(cur_sv)) = (
        SemVer::parse(&update.version),
        SemVer::parse(channel::BUILD_VERSION),
    ) && rem_sv <= cur_sv
    {
        info!(
            current = channel::BUILD_VERSION,
            remote = %update.version,
            "本机已运行最新或更高版本，无需重复更新"
        );
        let _ = app.emit(
            "remote-update-status",
            RemoteUpdateStatusEvent::UpToDate {
                version: channel::BUILD_VERSION.to_string(),
            },
        );
        return;
    }

    update.timeout = Some(DOWNLOAD_TIMEOUT);
    let new_ver = update.version.clone();
    info!(
        version = %new_ver,
        triggered_by = %triggered_by,
        "开始执行远程触发的官方签名自动更新"
    );
    let mut downloaded = 0u64;
    let app_dl = app.clone();
    let ver_dl = new_ver.clone();
    let app_inst = app.clone();
    let ver_inst = new_ver.clone();
    if let Err(e) = update
        .download_and_install(
            move |chunk, total| {
                downloaded += chunk as u64;
                let _ = app_dl.emit(
                    "remote-update-status",
                    RemoteUpdateStatusEvent::Downloading {
                        version: ver_dl.clone(),
                        downloaded,
                        total,
                    },
                );
            },
            move || {
                let _ = app_inst.emit(
                    "remote-update-status",
                    RemoteUpdateStatusEvent::Installing {
                        version: ver_inst.clone(),
                    },
                );
            },
        )
        .await
    {
        let reason = format!("官方签名更新下载或安装失败：{e}");
        warn!(version = %new_ver, downloaded, "{reason}");
        let _ = app.emit(
            "remote-update-status",
            RemoteUpdateStatusEvent::Failed { reason },
        );
        return;
    }

    info!(version = %new_ver, "远程触发的官方签名更新安装完成，安全关闭节点并无感重启");
    crate::cleanup_before_exit(&app, crate::ExitReason::UpdateRestart);
    let node = app.state::<crate::AppState>().node();
    let _ = tokio::time::timeout(Duration::from_secs(2), node.shutdown()).await;
    crate::restart_after_update(&app, crate::window_is_visible(&app));
}

/// 测试用：P2PCLI_UPDATE_AUTO 设了就启动后自己检查并安装，不用点界面。
/// 只装签名对得上的包，和手动点更新走的是同一条路。
pub fn auto_install_for_test(app: &AppHandle) {
    if std::env::var_os("P2PCLI_UPDATE_AUTO").is_none() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        match check(&app, None).await {
            Ok(Some(u)) => {
                info!(version = %u.version, "测试：发现新版本，自动安装");
                if let Err(e) = install(&app, Channel::new(|_| Ok(()))).await {
                    warn!("测试：自动安装失败：{e}");
                }
            }
            Ok(None) => info!("测试：已经是最新版本"),
            Err(e) => warn!("测试：{e}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installer_exit_event_names_are_channel_isolated() {
        assert_eq!(
            installer_exit_event_name_for("io.github.ilovebinglu.p2pcli"),
            r"Local\P2PCLI-UpdateExit-io.github.ilovebinglu.p2pcli"
        );
        assert_eq!(
            installer_exit_event_name_for("io.github.ilovebinglu.p2pcli.canary"),
            r"Local\P2PCLI-UpdateExit-io.github.ilovebinglu.p2pcli.canary"
        );
        assert_eq!(
            installer_exit_event_name(),
            format!(r"Local\P2PCLI-UpdateExit-{}", p2pcli_core::channel::APP_IDENTIFIER)
        );
    }

    #[test]
    fn installer_exit_sddl_restricts_to_same_user_and_medium_il_or_above() {
        let sddl = build_installer_exit_sddl("S-1-5-21-1000-2000-3000-1001");
        assert!(sddl.contains("(A;;GA;;;SY)"));
        assert!(sddl.contains("(A;;GA;;;BA)"));
        assert!(sddl.contains("(A;;0x00100002;;;S-1-5-21-1000-2000-3000-1001)"));
        assert!(sddl.contains("S:(ML;;NW;;;ME)"));
        assert!(!sddl.contains(";;;AU)"));
        assert!(!sddl.contains(";;;WD)"));
    }
}
