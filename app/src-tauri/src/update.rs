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

/// 设置里配了 HTTP 代理就走代理；P2PCLI_UPDATE_URL 是测试用的，换成别的更新地址
fn updater(app: &AppHandle, proxy: Option<&str>) -> Result<Updater, String> {
    let mut builder = app.updater_builder().timeout(Duration::from_secs(30));
    if let Some(proxy) = proxy.and_then(|p| p.parse::<Url>().ok()) {
        builder = builder.proxy(proxy);
    }
    if let Some(url) = std::env::var("P2PCLI_UPDATE_URL").ok().and_then(|u| u.parse::<Url>().ok()) {
        builder = builder.endpoints(vec![url]).map_err(|e| format!("更新地址不对：{e}"))?;
    }
    builder.build().map_err(|e| format!("更新组件没准备好：{e}"))
}

pub async fn check(app: &AppHandle, proxy: Option<String>) -> Result<Option<UpdateView>, String> {
    let update = updater(app, proxy.as_deref())?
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

    let builder = match updater(&app, proxy.as_deref()) {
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
