//! 在线更新：查 GitHub 发布页上的 latest.json，有新版就下载、核对签名、安装并重启。
//! 签名公钥写在 tauri.conf.json 里，只认用对应私钥签过的安装包，下载链路被人改了也装不上。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, Url};
use tauri_plugin_updater::{Update, Updater, UpdaterExt};
use tracing::{info, warn};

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

/// 下载更新包最多等这么久；检查更新还是 30 秒。
/// 国内直连 GitHub 有时只有每秒几十 KB，三四十 MB 的安装包要下二十多分钟，总时长不能卡太紧
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
/// 这么久一点数据都没收到，算下载卡住了
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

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
    let mut update = app
        .state::<PendingUpdate>()
        .0
        .lock()
        .unwrap()
        .take()
        .ok_or("没有待安装的新版本，请重新检查更新")?;
    // 检查更新的 30 秒超时会原样带到下载，而且算的是整个下载：网慢时下不完就报失败（以前定 10 分钟，
    // 每秒 50 KB 的网络下 37 MB 的安装包下到一大半就被掐断）。总时长放宽，改成看有没有卡住
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    info!(version = %update.version, "开始下载更新");
    let downloaded = Arc::new(AtomicU64::new(0));
    let last_data = Arc::new(Mutex::new(Instant::now()));
    let installing = Arc::new(AtomicBool::new(false));
    let (got, tick, on_chunk) = (downloaded.clone(), last_data.clone(), progress.clone());
    let done = installing.clone();
    let work = update.download_and_install(
        move |chunk, total| {
            let downloaded = got.fetch_add(chunk as u64, Ordering::Relaxed) + chunk as u64;
            *tick.lock().unwrap() = Instant::now();
            let _ = on_chunk.send(UpdateProgress::Downloading { downloaded, total });
        },
        move || {
            done.store(true, Ordering::Relaxed);
            let _ = progress.send(UpdateProgress::Installing);
        },
    );
    tokio::pin!(work);
    let result = loop {
        tokio::select! {
            r = &mut work => break r.map_err(|e| e.to_string()),
            _ = tokio::time::sleep(Duration::from_secs(5)) => {
                // 下完在安装：不算卡住
                if !installing.load(Ordering::Relaxed) && last_data.lock().unwrap().elapsed() > STALL_TIMEOUT {
                    break Err(format!("下载卡住了，{} 秒没收到数据", STALL_TIMEOUT.as_secs()));
                }
            }
        }
    };
    result.map_err(|e| {
        warn!(version = %update.version, downloaded = downloaded.load(Ordering::Relaxed), "更新失败：{e}");
        format!("更新失败：{e}")
    })?;
    info!(version = %update.version, "新版本已装好，重启");
    crate::restart_show_window(app);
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
