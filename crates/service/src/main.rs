//! P2PCLI optional Windows System Service (`p2pcli-service.exe`).
//! Preserves admin-free currentUser desktop usage when uninstalled; when opted in,
//! provides boot/lock-screen standby hosting, Session-0 elevated helper spawning,
//! UIPI/UAC input penetration, SendSAS, and elevated VDD settings reload.

mod handoff;
mod ipc;
#[cfg(windows)]
mod standby_host;
#[cfg(windows)]
mod win_scm;
#[cfg(windows)]
mod win_session;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "p2pcli-service", version, about = "P2PCLI Windows System Service & Elevated Helper")]
struct Cli {
    #[arg(long)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run inside Windows Service Control Manager (Session 0).
    RunService {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Run as the Session-0 spawned active-console elevated desktop helper.
    RunWorker {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Install the optional LocalSystem service (`P2PCLIService`).
    Install {
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        no_start: bool,
    },
    /// Stop and remove `P2PCLIService`.
    Uninstall,
    /// Start `P2PCLIService`.
    Start,
    /// Stop `P2PCLIService`.
    Stop,
    /// Restart `P2PCLIService` on this exe even if the running one is stuck: stop it (kill it if it
    /// does not stop), end leftover helpers, point the service at this exe and start it.
    Repair {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Print current service installation and runtime status.
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[cfg(windows)]
mod runtime {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use anyhow::Result;
    use tokio::sync::{mpsc, watch};
    use tracing::{info, warn};

    use crate::handoff::{HandoffAction, HandoffEvent, SessionHandoffMachine};
    use crate::ipc::{ServiceCtlReq, ServiceCtlResp, ServiceStatusSnapshot};
    use crate::standby_host::StandbyHost;
    use crate::win_scm::{self, ScmEvent};
    use crate::win_session::{
        self, WorkerProcess, active_console_session_id, call_helper_shutdown,
        current_desktop_kind, current_input_desktop_name, gui_pipe_present, is_process_alive,
        serve_control_pipe,
    };

    enum InternalMsg {
        Ctl(ServiceCtlReq, u32, std::sync::mpsc::Sender<ServiceCtlResp>),
        Scm(ScmEvent),
        Tick,
    }

    pub fn run_service_main(initial_data_dir: Option<PathBuf>) -> Result<()> {
        let exe = std::env::current_exe()?;
        win_scm::run_dispatcher(initial_data_dir, move |data_dir, stop_rx, mut scm_rx| {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(r) => r,
                Err(e) => {
                    tracing::error!("服务 Tokio 运行时启动失败：{e:#}");
                    return;
                }
            };
            rt.block_on(async move {
                run_supervisor(exe, data_dir, stop_rx, &mut scm_rx).await;
            });
        })
    }

    async fn run_supervisor(
        exe: PathBuf,
        initial_data_dir: Option<PathBuf>,
        mut stop_rx: watch::Receiver<bool>,
        scm_rx: &mut mpsc::UnboundedReceiver<ScmEvent>,
    ) {
        let active_data_dir = initial_data_dir
            .or_else(p2pcli_core::control::data_dir)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData\P2PCLI"));
        if let Err(e) = p2pcli_core::vdd::ensure_service_ipc_token(&active_data_dir) {
            warn!("初始化服务 IPC 认证令牌失败：{e:#}");
        }
        p2pcli_screen::set_win_service_data_dir(active_data_dir.clone());
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (tx, mut rx) = mpsc::unbounded_channel::<InternalMsg>();

        let ctl_tx = tx.clone();
        let ctl_stop = stop_flag.clone();
        let ctl_data_dir = active_data_dir.clone();
        std::thread::Builder::new()
            .name("p2pcli-svc-ctl".into())
            .spawn(move || {
                serve_control_pipe(ctl_stop, ctl_data_dir, move |req, client_pid| {
                    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
                    if ctl_tx.send(InternalMsg::Ctl(req, client_pid, reply_tx)).is_err() {
                        return ServiceCtlResp::Error {
                            message: "服务正在关闭".into(),
                        };
                    }
                    reply_rx
                        .recv_timeout(Duration::from_secs(12))
                        .unwrap_or_else(|_| ServiceCtlResp::Error {
                            message: "等待服务状态响应超时".into(),
                        })
                });
            })
            .ok();

        // 上一个服务进程是被看门狗结束、或者升级时换掉的：它留下的提权助手还占着管道，先请它退出
        call_helper_shutdown(&active_data_dir);

        // 看门狗：主循环每一拍都报一次平安，超过 WATCHDOG_STALE 没报就说明卡死了（比如以前状态查询的死锁）。
        // 卡死的服务收不到桌面版的报到，待命节点让不了位，同一台电脑会有两个身份一样的节点抢着在线。
        // 这时直接结束进程：没报“已停止”就退出，Windows 服务管理器当它崩溃，按恢复设置几秒后重新拉起来
        let beat = Arc::new(AtomicU64::new(now_secs()));
        spawn_watchdog(beat.clone(), stop_flag.clone());
        // 安装目录里的服务程序被换成新版（覆盖升级时旧文件被改名，新文件放到原来的位置）时自己重启换上新版
        let mut exe_stamp = ExeStamp::read(&exe);
        let mut exe_changed_seen: Option<ExeStamp> = None;

        let mut machine = SessionHandoffMachine::default();
        let mut standby: Option<StandbyHost> = None;
        let worker: Arc<Mutex<Option<WorkerProcess>>> = Arc::new(Mutex::new(None));
        let mut pending_standby_at: Option<Instant> = None;
        let mut pending_worker_at: Option<Instant> = None;
        let mut last_error: Option<String> = None;

        // 桌面版可能早就开着（比如刚在它里面装上服务）：看得到它的控制口就不开待命
        let mut gui_pipe_seen = gui_pipe_present(&active_data_dir);
        info!(gui_present = gui_pipe_seen, data_dir = %active_data_dir.display(), "P2PCLI 系统服务已启动");
        let init_acts = machine.handle(HandoffEvent::ServiceStarted {
            active_session_id: active_console_session_id(),
            desktop: current_desktop_kind(),
            gui_present: gui_pipe_seen,
        });
        apply_actions(
            &exe,
            &active_data_dir,
            init_acts,
            &worker,
            &mut standby,
            &mut pending_standby_at,
            &mut pending_worker_at,
            &mut last_error,
        )
        .await;

        let mut tick = tokio::time::interval(Duration::from_millis(400));
        let mut tick_count: u32 = 0;
        loop {
            beat.store(now_secs(), Ordering::Relaxed);
            let msg = tokio::select! {
                _ = stop_rx.changed() => {
                    stop_flag.store(true, Ordering::Relaxed);
                    let acts = machine.handle(HandoffEvent::ServiceStopping);
                    apply_actions(
                        &exe,
                        &active_data_dir,
                        acts,
                        &worker,
                        &mut standby,
                        &mut pending_standby_at,
                        &mut pending_worker_at,
                        &mut last_error,
                    ).await;
                    break;
                }
                Some(ev) = scm_rx.recv() => InternalMsg::Scm(ev),
                Some(m) = rx.recv() => m,
                _ = tick.tick() => InternalMsg::Tick,
            };

            match msg {
                InternalMsg::Scm(ScmEvent::Stop) => {
                    stop_flag.store(true, Ordering::Relaxed);
                    let acts = machine.handle(HandoffEvent::ServiceStopping);
                    apply_actions(
                        &exe,
                        &active_data_dir,
                        acts,
                        &worker,
                        &mut standby,
                        &mut pending_standby_at,
                        &mut pending_worker_at,
                        &mut last_error,
                    )
                    .await;
                    break;
                }
                InternalMsg::Scm(ev) => {
                    let handoff_ev = match ev {
                        ScmEvent::ConsoleConnect(_) | ScmEvent::ConsoleDisconnect(_) => {
                            HandoffEvent::ConsoleSessionChanged {
                                active_session_id: active_console_session_id(),
                            }
                        }
                        ScmEvent::SessionLock(_) => HandoffEvent::SessionLocked,
                        ScmEvent::SessionUnlock(_) | ScmEvent::SessionLogon(_) => {
                            HandoffEvent::SessionUnlocked
                        }
                        ScmEvent::SessionLogoff(_) => HandoffEvent::ConsoleSessionChanged {
                            active_session_id: active_console_session_id(),
                        },
                        ScmEvent::Stop => HandoffEvent::ServiceStopping,
                    };
                    let acts = machine.handle(handoff_ev);
                    apply_actions(
                        &exe,
                        &active_data_dir,
                        acts,
                        &worker,
                        &mut standby,
                        &mut pending_standby_at,
                        &mut pending_worker_at,
                        &mut last_error,
                    )
                    .await;
                }
                InternalMsg::Ctl(req, client_pid, reply) => {
                    let resp = match req {
                        ServiceCtlReq::Ping => ServiceCtlResp::Pong {
                            version: env!("CARGO_PKG_VERSION").to_string(),
                            standby_active: standby.is_some(),
                            helper_alive: worker.lock().unwrap().is_some(),
                            rev: p2pcli_core::channel::WIN_SERVICE_REV,
                        },
                        ServiceCtlReq::QueryAutostart => ServiceCtlResp::Autostart {
                            managed_by_service: true,
                        },
                        ServiceCtlReq::Status => {
                            // 锁只拿一次：同一个分支里拿两次，第一次的锁到分支结束才放，第二次会一直等，
                            // 整个服务主循环卡死（装好服务后桌面版查一次状态就卡住，报到也处理不了）
                            let (helper_alive, helper_session_id) = {
                                let w = worker.lock().unwrap();
                                (w.is_some(), w.as_ref().map(|w| w.session_id))
                            };
                            ServiceCtlResp::Status(ServiceStatusSnapshot {
                            running: true,
                            standby_active: standby.is_some(),
                            helper_alive,
                            helper_session_id,
                            gui_attached: machine.gui_pid(),
                            desktop_name: current_desktop_kind().label().to_string(),
                            data_dir: Some(active_data_dir.display().to_string()),
                            last_error: last_error.clone(),
                            })
                        }
                        ServiceCtlReq::GuiStarted { .. } => {
                            let acts = machine.handle(HandoffEvent::GuiAttached { pid: client_pid });
                            apply_actions(
                                &exe,
                                &active_data_dir,
                                acts,
                                &worker,
                                &mut standby,
                                &mut pending_standby_at,
                                &mut pending_worker_at,
                                &mut last_error,
                            )
                            .await;
                            ServiceCtlResp::Ok
                        }
                        ServiceCtlReq::GuiExiting { .. } => {
                            let acts = machine.handle(HandoffEvent::GuiDetached { pid: client_pid });
                            apply_actions(
                                &exe,
                                &active_data_dir,
                                acts,
                                &worker,
                                &mut standby,
                                &mut pending_standby_at,
                                &mut pending_worker_at,
                                &mut last_error,
                            )
                            .await;
                            ServiceCtlResp::Ok
                        }
                    };
                    let _ = reply.send(resp);
                }
                InternalMsg::Tick => {
                    // 每 5 拍（约 2 秒）看一眼桌面版的控制口：报到消息丢了、服务后启动，都靠它让位或接班
                    tick_count = tick_count.wrapping_add(1);
                    // 每 25 拍（约 10 秒）看一眼服务程序换没换。连着两次看到同一个新文件才算换好（免得赶上正在写）
                    if tick_count % 25 == 0 {
                        let now = ExeStamp::read(&exe);
                        if exe_stamp.is_none() {
                            exe_stamp = now;
                        } else if now.is_some() && now != exe_stamp {
                            if exe_changed_seen.is_some() && exe_changed_seen == now {
                                info!("服务程序换成了新版，重启换上");
                                stop_flag.store(true, Ordering::Relaxed);
                                let acts = machine.handle(HandoffEvent::ServiceStopping);
                                apply_actions(
                                    &exe,
                                    &active_data_dir,
                                    acts,
                                    &worker,
                                    &mut standby,
                                    &mut pending_standby_at,
                                    &mut pending_worker_at,
                                    &mut last_error,
                                )
                                .await;
                                // 不报“已停止”直接退出：服务管理器按恢复设置几秒后用新程序重新启动
                                std::process::exit(RESTART_EXIT_CODE);
                            }
                            exe_changed_seen = now;
                        }
                    }
                    if tick_count % 5 == 0 {
                        let present = gui_pipe_present(&active_data_dir);
                        if present != gui_pipe_seen {
                            gui_pipe_seen = present;
                            info!(present, "桌面版的控制口{}", if present { "出现了，待命节点让位" } else { "没了" });
                            let ev = if present { HandoffEvent::GuiPipeAppeared } else { HandoffEvent::GuiPipeGone };
                            let acts = machine.handle(ev);
                            apply_actions(
                                &exe,
                                &active_data_dir,
                                acts,
                                &worker,
                                &mut standby,
                                &mut pending_standby_at,
                                &mut pending_worker_at,
                                &mut last_error,
                            )
                            .await;
                        }
                    }
                    if let Some(pid) = machine.gui_pid()
                        && !is_process_alive(pid)
                    {
                        info!(pid, "检测到桌面主程序已退出，准备切回待命模式");
                        let acts = machine.handle(HandoffEvent::GuiProcessDied);
                        apply_actions(
                            &exe,
                            &active_data_dir,
                            acts,
                            &worker,
                            &mut standby,
                            &mut pending_standby_at,
                            &mut pending_worker_at,
                            &mut last_error,
                        )
                        .await;
                    }
                    let exited = worker
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(|w| w.try_wait_exit());
                    if let Some(code) = exited {
                        worker.lock().unwrap().take();
                        let acts = machine.handle(HandoffEvent::WorkerExited {
                            exit_code: Some(code),
                        });
                        apply_actions(
                            &exe,
                            &active_data_dir,
                            acts,
                            &worker,
                            &mut standby,
                            &mut pending_standby_at,
                            &mut pending_worker_at,
                            &mut last_error,
                        )
                        .await;
                    }
                    if let Some(at) = pending_standby_at
                        && Instant::now() >= at
                    {
                        pending_standby_at = None;
                        let acts = machine.handle(HandoffEvent::StandbyDebounceElapsed);
                        apply_actions(
                            &exe,
                            &active_data_dir,
                            acts,
                            &worker,
                            &mut standby,
                            &mut pending_standby_at,
                            &mut pending_worker_at,
                            &mut last_error,
                        )
                        .await;
                    }
                    if let Some(at) = pending_worker_at
                        && Instant::now() >= at
                    {
                        pending_worker_at = None;
                        let acts = machine.handle(HandoffEvent::WorkerRestartDue);
                        apply_actions(
                            &exe,
                            &active_data_dir,
                            acts,
                            &worker,
                            &mut standby,
                            &mut pending_standby_at,
                            &mut pending_worker_at,
                            &mut last_error,
                        )
                        .await;
                    }
                }
            }
        }

        let _ = current_input_desktop_name();
    }

    #[allow(clippy::too_many_arguments)]
    /// 自己退出、让服务管理器重新拉起来时用的退出码
    const RESTART_EXIT_CODE: i32 = 3;
    /// 主循环多久没报平安算卡死。开待命节点最多等 60 秒、关最多 15 秒，留足余量
    const WATCHDOG_STALE: u64 = 180;

    fn now_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn spawn_watchdog(beat: Arc<AtomicU64>, stop_flag: Arc<AtomicBool>) {
        let _ = std::thread::Builder::new()
            .name("p2pcli-svc-watchdog".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(15));
                    if stop_flag.load(Ordering::Relaxed) {
                        return;
                    }
                    let stale = now_secs().saturating_sub(beat.load(Ordering::Relaxed));
                    if stale > WATCHDOG_STALE {
                        tracing::error!(stale, "服务主循环卡住了，结束进程让 Windows 重新启动服务");
                        std::process::exit(RESTART_EXIT_CODE);
                    }
                }
            });
    }

    /// 服务程序文件的大小和修改时间：变了就是换了新版
    #[derive(Clone, Copy, PartialEq, Eq)]
    struct ExeStamp {
        len: u64,
        modified: Option<std::time::SystemTime>,
    }

    impl ExeStamp {
        fn read(exe: &std::path::Path) -> Option<Self> {
            let m = std::fs::metadata(exe).ok()?;
            Some(Self { len: m.len(), modified: m.modified().ok() })
        }
    }

    async fn apply_actions(
        exe: &PathBuf,
        data_dir: &PathBuf,
        actions: Vec<HandoffAction>,
        worker: &Arc<Mutex<Option<WorkerProcess>>>,
        standby: &mut Option<StandbyHost>,
        pending_standby_at: &mut Option<Instant>,
        pending_worker_at: &mut Option<Instant>,
        last_error: &mut Option<String>,
    ) {
        for act in actions {
            match act {
                // 开、关待命节点都限时：卡在这里主循环就收不到桌面版的报到、查不了状态
                HandoffAction::StopStandbyNode => {
                    *pending_standby_at = None;
                    if let Some(host) = standby.take() {
                        if tokio::time::timeout(Duration::from_secs(15), host.shutdown()).await.is_err() {
                            warn!("待命节点 15 秒没退干净，不再等");
                        }
                    }
                }
                HandoffAction::StartStandbyNode => {
                    if standby.is_none() {
                        info!("开待命节点（桌面版没在跑）");
                        match tokio::time::timeout(Duration::from_secs(60), StandbyHost::start(data_dir)).await {
                            Ok(Ok(h)) => {
                                *standby = Some(h);
                                *last_error = None;
                            }
                            Ok(Err(e)) => {
                                let msg = format!("{e:#}");
                                warn!("待命节点启动失败：{msg}");
                                *last_error = Some(msg);
                            }
                            Err(_) => {
                                let msg = "待命节点 60 秒没启动起来".to_string();
                                warn!("{msg}");
                                *last_error = Some(msg);
                            }
                        }
                    }
                }
                HandoffAction::ScheduleStandbyStart { delay_ms } => {
                    *pending_standby_at = Some(Instant::now() + Duration::from_millis(delay_ms));
                }
                HandoffAction::StopWorker => {
                    *pending_worker_at = None;
                    let taken = worker.lock().unwrap().take();
                    if let Some(w) = taken {
                        call_helper_shutdown(data_dir);
                        std::thread::sleep(Duration::from_millis(120));
                        w.kill();
                    }
                }
                HandoffAction::SpawnWorker { session_id } => {
                    if worker.lock().unwrap().is_none() {
                        match win_session::spawn_helper_worker(exe, session_id, data_dir) {
                            Ok(w) => {
                                info!(session_id, pid = w.pid, "已在活动控制台会话启动提权助手");
                                *worker.lock().unwrap() = Some(w);
                            }
                            Err(e) => {
                                let msg = format!("{e:#}");
                                warn!("启动提权助手失败：{msg}");
                                *last_error = Some(msg);
                            }
                        }
                    }
                }
                HandoffAction::ScheduleWorkerRestart { delay_ms } => {
                    *pending_worker_at = Some(Instant::now() + Duration::from_millis(delay_ms));
                }
            }
        }
    }
}

/// 后台跑的服务和提权助手没有终端，日志写进数据目录：p2pcli-service.log / p2pcli-service-helper.log。
/// 超过 4 MB 就把旧的改名成 .old 再开新的。没设 RUST_LOG 时记 info 及以上
fn init_logging(file: Option<PathBuf>) {
    let filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"))
    };
    let opened = file.and_then(|path| {
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 4 * 1024 * 1024) {
            let _ = std::fs::rename(&path, path.with_extension("log.old"));
        }
        std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()
    });
    match opened {
        Some(f) => tracing_subscriber::fmt()
            .with_env_filter(filter())
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(f))
            .try_init()
            .ok(),
        None => tracing_subscriber::fmt().with_env_filter(filter()).try_init().ok(),
    };
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let log_dir = || cli.data_dir.clone().or_else(p2pcli_core::control::data_dir);
    let log_file = match &cli.cmd {
        Command::RunService { data_dir } => data_dir.clone().or_else(log_dir).map(|d| d.join("p2pcli-service.log")),
        Command::RunWorker { data_dir } => data_dir.clone().or_else(log_dir).map(|d| d.join("p2pcli-service-helper.log")),
        _ => None,
    };
    init_logging(log_file);
    #[cfg(windows)]
    {
        let exe = std::env::current_exe()?;
        match cli.cmd {
            Command::RunService { data_dir } => {
                runtime::run_service_main(data_dir.or(cli.data_dir))
            }
            Command::RunWorker { data_dir } => {
                win_session::run_helper_worker(data_dir.or(cli.data_dir))
            }
            Command::Install { data_dir, no_start } => {
                let effective_dir = data_dir
                    .or(cli.data_dir)
                    .or_else(p2pcli_core::control::data_dir);
                if let Some(dir) = effective_dir.as_deref() {
                    let _ = p2pcli_core::vdd::ensure_service_ipc_token(dir);
                }
                win_scm::install_service(&exe, effective_dir.as_deref(), !no_start)
            }
            Command::Uninstall => win_scm::uninstall_service(),
            Command::Start => win_scm::start_service(),
            Command::Stop => win_scm::stop_service(),
            Command::Repair { data_dir } => {
                let effective_dir = data_dir
                    .or(cli.data_dir)
                    .or_else(p2pcli_core::control::data_dir);
                if let Some(dir) = effective_dir.as_deref() {
                    let _ = p2pcli_core::vdd::ensure_service_ipc_token(dir);
                }
                win_scm::repair_service(&exe, effective_dir.as_deref())
            }
            Command::Status { json } => {
                let st = win_scm::query_status();
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "installed": st.installed,
                            "running": st.running,
                            "auto_start": st.auto_start,
                            "pid": st.pid,
                            "bin_path": st.bin_path,
                        })
                    );
                } else {
                    println!(
                        "installed={} running={} auto_start={} pid={:?}",
                        st.installed, st.running, st.auto_start, st.pid
                    );
                }
                Ok(())
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = cli;
        anyhow::bail!("p2pcli-service 仅用于 Windows 系统服务与提权输入助手");
    }
}
