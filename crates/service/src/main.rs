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
    /// Print current service installation and runtime status.
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[cfg(windows)]
mod runtime {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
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
        current_desktop_kind, current_input_desktop_name, is_process_alive, serve_control_pipe,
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

        let mut machine = SessionHandoffMachine::default();
        let mut standby: Option<StandbyHost> = None;
        let worker: Arc<Mutex<Option<WorkerProcess>>> = Arc::new(Mutex::new(None));
        let mut pending_standby_at: Option<Instant> = None;
        let mut pending_worker_at: Option<Instant> = None;
        let mut last_error: Option<String> = None;

        let init_acts = machine.handle(HandoffEvent::ServiceStarted {
            active_session_id: active_console_session_id(),
            desktop: current_desktop_kind(),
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
        loop {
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
                        },
                        ServiceCtlReq::QueryAutostart => ServiceCtlResp::Autostart {
                            managed_by_service: true,
                        },
                        ServiceCtlReq::Status => ServiceCtlResp::Status(ServiceStatusSnapshot {
                            running: true,
                            standby_active: standby.is_some(),
                            helper_alive: worker.lock().unwrap().is_some(),
                            helper_session_id: worker
                                .lock()
                                .unwrap()
                                .as_ref()
                                .map(|w| w.session_id),
                            gui_attached: machine.gui_pid(),
                            desktop_name: current_desktop_kind().label().to_string(),
                            data_dir: Some(active_data_dir.display().to_string()),
                            last_error: last_error.clone(),
                        }),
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
                HandoffAction::StopStandbyNode => {
                    *pending_standby_at = None;
                    if let Some(host) = standby.take() {
                        host.shutdown().await;
                    }
                }
                HandoffAction::StartStandbyNode => {
                    if standby.is_none() {
                        match StandbyHost::start(data_dir).await {
                            Ok(h) => {
                                *standby = Some(h);
                                *last_error = None;
                            }
                            Err(e) => {
                                let msg = format!("{e:#}");
                                warn!("待命节点启动失败：{msg}");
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

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init()
        .ok();

    let cli = Cli::parse();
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
