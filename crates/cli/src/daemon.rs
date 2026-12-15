//! 无头守护进程（`p2pcli daemon`）：在无桌面 GUI 的服务器、SSH 会话、Linux / 容器里持久运行 P2PCLI 节点与本机控制口。

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use p2pcli_core::control::{self, ControlMode, LocalInfo, Reply, Request, ServerMeta};
use p2pcli_core::headless::{
    ApprovePolicy, HeadlessDelegate, HeadlessOverrides, load_node_config,
};
use p2pcli_core::host::HostEvent;
use p2pcli_core::node::Node;
use p2pcli_core::rendezvous::RdvStatus;
use p2pcli_core::version_sync::apply_cli_self_update;
use tokio::sync::Notify;

#[derive(Args)]
pub struct DaemonArgs {
    #[command(subcommand)]
    pub cmd: DaemonCmd,
}

#[derive(Args, Clone)]
pub struct DaemonRunOpts {
    /// 未知/未带密码连入请求的审批策略：deny（默认拒绝）/ allow（放行一次）/ trust（放行并加入受信）
    #[arg(long, default_value = "deny")]
    pub approve: String,
    /// 覆盖本机显示设备名
    #[arg(long)]
    pub name: Option<String>,
    /// 覆盖牵线服务器地址（例如 wss://rdv.example.com 或 公钥@ip:端口）
    #[arg(long)]
    pub server: Option<String>,
    /// 启动前强制设置本机配对密码（4-32 位字母/数字/._-）
    #[arg(long)]
    pub password: Option<String>,
    /// 关闭局域网 mDNS 发现
    #[arg(long)]
    pub no_lan: bool,
    /// 不在局域网广播本机存在
    #[arg(long)]
    pub lan_hidden: bool,
}

#[derive(Subcommand)]
pub enum DaemonCmd {
    /// 在前台运行无头节点与控制口（适合 systemd / launchd / 容器入口，Ctrl-C 或 daemon stop 退出）
    Run(DaemonRunOpts),
    /// 在后台启动无头守护进程并等待控制口就绪
    Start(DaemonRunOpts),
    /// 停止正在运行的无头守护进程（拒绝关闭桌面 GUI 窗口）
    Stop,
    /// 查看当前数据目录下 GUI 或无头守护进程的运行状态
    Status,
}

pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("p2pcli-daemon.log")
}

pub async fn run(args: DaemonArgs, dir: &Path, json: bool) -> Result<()> {
    match args.cmd {
        DaemonCmd::Run(opts) => run_foreground(dir, opts, json).await,
        DaemonCmd::Start(opts) => start_background(dir, opts, json).await,
        DaemonCmd::Stop => stop(dir, json).await,
        DaemonCmd::Status => status(dir, json).await,
    }
}

fn init_daemon_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,iroh=warn,iroh_relay=warn,noq=warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}

async fn run_foreground(dir: &Path, opts: DaemonRunOpts, json: bool) -> Result<()> {
    if control::is_running(dir).await {
        bail!("数据目录 {} 已有运行中的 P2PCLI 实例", dir.display());
    }
    init_daemon_tracing();
    let policy = ApprovePolicy::from_str(&opts.approve)?;
    let shutdown = Arc::new(Notify::new());
    let update_running = Arc::new(AtomicBool::new(false));
    let opts_for_ev = opts.clone();
    let dir_for_ev = dir.to_path_buf();
    let shutdown_for_ev = shutdown.clone();
    let update_flag_ev = update_running.clone();
    let rt_handle = tokio::runtime::Handle::current();

    let delegate = Arc::new(HeadlessDelegate::with_event_handler(
        policy,
        Arc::new(move |ev| {
            if let HostEvent::RemoteUpdateRequested { notice } = ev
                && !update_flag_ev.swap(true, Ordering::AcqRel)
            {
                let d = dir_for_ev.clone();
                let o = opts_for_ev.clone();
                let sd = shutdown_for_ev.clone();
                let flag = update_flag_ev.clone();
                rt_handle.spawn(async move {
                    let res = handle_daemon_remote_update(&d, &o, &notice).await;
                    if !res {
                        flag.store(false, Ordering::Release);
                    } else {
                        sd.notify_one();
                    }
                });
            }
        }),
    ));

    let overrides = HeadlessOverrides {
        device_name: opts.name.clone(),
        server: opts.server.clone(),
        no_lan: opts.no_lan,
        lan_hidden: opts.lan_hidden,
        app_version: Some(p2pcli_core::channel::BUILD_VERSION.to_string()),
    };
    let mut cfg = load_node_config(dir, overrides)?;
    cfg.runtime_mode = Some("daemon".into());
    let node = Node::start(cfg, delegate).await?;
    let password = opts
        .password
        .clone()
        .or_else(|| std::env::var("P2PCLI_DAEMON_PASSWORD").ok());
    if let Some(pw) = password.as_deref()
        && !pw.trim().is_empty()
    {
        node.host.update_password(pw)?;
    }
    let node_source = node.clone();
    control::serve_daemon(dir, Arc::new(move || node_source.clone()), shutdown.clone()).await?;

    if !json {
        eprintln!(
            "p2pcli daemon ready: endpoint_id={} data_dir={}",
            node.id(),
            dir.display()
        );
    } else {
        println!(
            "{}",
            serde_json::json!({
                "status": "running",
                "mode": "daemon",
                "pid": std::process::id(),
                "endpoint_id": node.id().to_string(),
                "data_dir": dir.display().to_string(),
            })
        );
    }

    wait_for_shutdown(shutdown).await;
    node.shutdown().await;
    Ok(())
}

async fn handle_daemon_remote_update(
    dir: &Path,
    opts: &DaemonRunOpts,
    notice: &p2pcli_core::version_sync::ReceivedVersionNotice,
) -> bool {
    let proxy = load_node_config(dir, Default::default())
        .ok()
        .and_then(|c| c.proxy);
    let current_ver = p2pcli_core::channel::BUILD_VERSION;
    let res = match apply_cli_self_update(
        current_ver,
        None,
        Some(&notice.notice.target_channel),
        None,
        proxy.as_deref(),
        None,
        true,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(
                sender = %notice.notice.sender_name,
                target = %notice.notice.target_version,
                "守护进程自动更新失败：{e:#}"
            );
            return false;
        }
    };
    if !res.updated {
        tracing::info!(
            current = %res.from_version,
            remote = %res.to_version,
            "守护进程官方最新版本无需更新"
        );
        return false;
    }

    tracing::info!(
        from = %res.from_version,
        to = %res.to_version,
        path = %res.binary_path,
        "守护进程已完成官方 SHA256 校验更新，即将拉起新版本并退出旧进程"
    );

    spawn_updated_daemon(Path::new(&res.binary_path), dir, opts)
}

fn spawn_updated_daemon(new_exe: &Path, dir: &Path, opts: &DaemonRunOpts) -> bool {
    let mut restart_args: Vec<String> = vec![
        "--data-dir".into(),
        dir.to_string_lossy().into_owned(),
        "daemon".into(),
        "start".into(),
        "--approve".into(),
        opts.approve.clone(),
    ];
    if let Some(name) = &opts.name {
        restart_args.push("--name".into());
        restart_args.push(name.clone());
    }
    if let Some(server) = &opts.server {
        restart_args.push("--server".into());
        restart_args.push(server.clone());
    }
    if opts.no_lan {
        restart_args.push("--no-lan".into());
    }
    if opts.lan_hidden {
        restart_args.push("--lan-hidden".into());
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let old_pid = std::process::id().to_string();
        let mut cmd = std::process::Command::new("/bin/sh");
        let helper = r#"old_pid="$1"; exe="$2"; shift 2
i=0
while [ "$i" -lt 60 ] && kill -0 "$old_pid" 2>/dev/null; do sleep 0.1; i=$((i+1)); done
exec "$exe" "$@" "#;
        cmd.arg("-c")
            .arg(helper)
            .arg("p2pcli-daemon-relaunch")
            .arg(&old_pid)
            .arg(new_exe);
        for a in restart_args {
            cmd.arg(a);
        }
        let pw = opts
            .password
            .clone()
            .or_else(|| std::env::var("P2PCLI_DAEMON_PASSWORD").ok());
        if let Some(p) = pw.as_deref()
            && !p.trim().is_empty()
        {
            cmd.env("P2PCLI_DAEMON_PASSWORD", p);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        cmd.spawn().is_ok()
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let quote_ps = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let args_ps: Vec<String> = restart_args.iter().map(|a| quote_ps(a)).collect();
        let script = format!(
            "Start-Sleep -Seconds 1; & {} {}",
            quote_ps(&new_exe.to_string_lossy()),
            args_ps.join(" ")
        );
        std::process::Command::new("powershell.exe")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
            .spawn()
            .is_ok()
    }
}

async fn wait_for_shutdown(shutdown: Arc<Notify>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = shutdown.notified() => {}
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(s) = sigterm.as_mut() {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        tokio::select! {
            _ = shutdown.notified() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
}

async fn ping_and_info(dir: &Path) -> (Option<ServerMeta>, Option<LocalInfo>, bool) {
    let mut meta = None;
    let mut legacy_gui = false;
    let mut ping_err = None;
    let _ = control::request(dir, &Request::DaemonPing, |r| match r {
        Reply::DaemonPong { meta: m } => meta = Some(m),
        Reply::Error { message } => {
            if message.contains("请求看不懂") {
                legacy_gui = true;
            }
            ping_err = Some(message);
        }
        _ => {}
    })
    .await;

    let info = if !legacy_gui {
        let mut out = None;
        let _ = control::request(
            dir,
            &Request::Info {
                show_password: false,
                include_ticket: false,
                ticket_with_password: false,
            },
            |r| {
                if let Reply::Info { info } = r {
                    out = Some(info);
                }
            },
        )
        .await;
        out
    } else {
        None
    };
    let _ = ping_err;
    (meta, info, legacy_gui)
}

async fn start_background(dir: &Path, opts: DaemonRunOpts, json: bool) -> Result<()> {
    ApprovePolicy::from_str(&opts.approve)?;
    if control::is_running(dir).await {
        let (meta, info, legacy_gui) = ping_and_info(dir).await;
        return print_started(dir, meta, info, legacy_gui, true, json);
    }

    std::fs::create_dir_all(dir)
        .with_context(|| format!("创建数据目录失败：{}", dir.display()))?;
    let log_file_path = log_path(dir);
    let log_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_file_path)
        .with_context(|| format!("打开守护进程日志文件失败：{}", log_file_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&log_file_path, std::fs::Permissions::from_mode(0o600));
    }
    let stderr_file = log_file.try_clone()?;

    let exe = std::env::current_exe().context("获取当前 p2pcli 可执行文件路径失败")?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--data-dir")
        .arg(dir)
        .arg("daemon")
        .arg("run")
        .arg("--approve")
        .arg(&opts.approve);
    if let Some(name) = &opts.name {
        cmd.arg("--name").arg(name);
    }
    if let Some(server) = &opts.server {
        cmd.arg("--server").arg(server);
    }
    if let Some(password) = &opts.password {
        cmd.env("P2PCLI_DAEMON_PASSWORD", password);
    }
    if opts.no_lan {
        cmd.arg("--no-lan");
    }
    if opts.lan_hidden {
        cmd.arg("--lan-hidden");
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(stderr_file));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().context("启动无头守护进程失败")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(exit) = child.try_wait()? {
            let tail = read_log_tail(&log_file_path, 20);
            bail!(
                "守护进程启动后立即退出（退出码 {:?}，日志：{}）\n{tail}",
                exit.code(),
                log_file_path.display()
            );
        }
        if control::is_running(dir).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !control::is_running(dir).await {
        let _ = child.kill();
        let tail = read_log_tail(&log_file_path, 20);
        bail!(
            "等待守护进程控制口就绪超时（日志：{}）\n{tail}",
            log_file_path.display()
        );
    }

    // 简短等待设备码上线（最多 2 秒），离线或服务器未连时直接返回已有信息
    let code_deadline = Instant::now() + Duration::from_secs(2);
    let mut last = ping_and_info(dir).await;
    while Instant::now() < code_deadline {
        if let Some(info) = &last.1 {
            let all_offline = !info.servers.is_empty()
                && info
                    .servers
                    .iter()
                    .all(|s| matches!(s.status, RdvStatus::Offline { .. }));
            if info.code.is_some() || info.servers.is_empty() || all_offline {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        last = ping_and_info(dir).await;
    }

    print_started(dir, last.0, last.1, last.2, false, json)
}

fn read_log_tail(path: &Path, lines: usize) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return String::new();
    };
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..].join("\n")
}

fn print_started(
    dir: &Path,
    meta: Option<ServerMeta>,
    info: Option<LocalInfo>,
    legacy_gui: bool,
    already_running: bool,
    json: bool,
) -> Result<()> {
    let log = log_path(dir);
    let mode_str = if legacy_gui {
        "gui_legacy"
    } else {
        match meta.as_ref().map(|m| m.mode) {
            Some(ControlMode::Gui) => "gui",
            Some(ControlMode::Daemon) | None => "daemon",
        }
    };
    if json {
        println!(
            "{}",
            serde_json::json!({
                "running": true,
                "already_running": already_running,
                "mode": mode_str,
                "meta": meta,
                "info": info,
                "data_dir": dir.display().to_string(),
                "log_path": log.display().to_string(),
            })
        );
    } else {
        let prefix = if already_running {
            format!("P2PCLI 已在运行（{mode_str}）")
        } else {
            "P2PCLI 无头守护进程已启动".to_string()
        };
        println!("{prefix}");
        if let Some(m) = meta {
            println!("  PID：{}（{} {}）", m.pid, m.channel, m.version);
        }
        if let Some(i) = info {
            println!("  设备名：{}（{}）", i.name, i.platform);
            if let Some(code) = i.code {
                println!("  设备码：{code}");
            }
            println!("  公钥：{}", i.endpoint_id);
        }
        println!("  数据目录：{}", dir.display());
        println!("  日志：{}", log.display());
    }
    Ok(())
}

async fn stop(dir: &Path, json: bool) -> Result<()> {
    if !control::is_running(dir).await {
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "stopped": true,
                    "already_stopped": true,
                    "data_dir": dir.display().to_string(),
                })
            );
        } else {
            println!("P2PCLI 守护进程未运行（数据目录：{}）", dir.display());
        }
        return Ok(());
    }

    let mut err = None;
    let mut ack = None;
    control::request(dir, &Request::DaemonStop, |r| match r {
        Reply::Ack { message } => ack = Some(message),
        Reply::Error { message } => err = Some(message),
        _ => {}
    })
    .await?;
    if let Some(e) = err {
        if e.contains("请求看不懂") {
            bail!("当前运行的是旧版桌面端 P2PCLI 窗口，不支持通过命令行停止");
        }
        bail!(e);
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && control::is_running(dir).await {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if control::is_running(dir).await {
        bail!("已发送停止请求，但守护进程尚未退出（数据目录：{}）", dir.display());
    }

    if json {
        println!(
            "{}",
            serde_json::json!({
                "stopped": true,
                "already_stopped": false,
                "message": ack.unwrap_or_else(|| "已停止".into()),
                "data_dir": dir.display().to_string(),
            })
        );
    } else {
        println!("{}", ack.unwrap_or_else(|| "P2PCLI 守护进程已停止".into()));
    }
    Ok(())
}

async fn status(dir: &Path, json: bool) -> Result<()> {
    let log = log_path(dir);
    if !control::is_running(dir).await {
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "running": false,
                    "mode": "stopped",
                    "data_dir": dir.display().to_string(),
                    "log_path": log.display().to_string(),
                })
            );
        } else {
            println!("状态：未运行（可随时直接跑任意 p2pcli 命令，或用 `p2pcli daemon start` 后台常驻）");
            println!("数据目录：{}", dir.display());
        }
        return Ok(());
    }

    let (meta, info, legacy_gui) = ping_and_info(dir).await;
    let local_ver = meta
        .as_ref()
        .map(|m| m.version.as_str())
        .unwrap_or(p2pcli_core::channel::BUILD_VERSION);
    let local_ch = p2pcli_core::version_sync::infer_channel(local_ver);
    let pending_notice =
        p2pcli_core::version_sync::read_pending_notice_from_disk(dir, local_ver, local_ch);
    let mode_str = if legacy_gui {
        "gui_legacy"
    } else {
        match meta.as_ref().map(|m| m.mode) {
            Some(ControlMode::Gui) => "gui",
            Some(ControlMode::Daemon) => "daemon",
            None => "unknown",
        }
    };
    if json {
        println!(
            "{}",
            serde_json::json!({
                "running": true,
                "mode": mode_str,
                "meta": meta,
                "info": info,
                "pending_update_notice": pending_notice,
                "data_dir": dir.display().to_string(),
                "log_path": log.display().to_string(),
            })
        );
    } else {
        println!("状态：运行中（模式：{mode_str}）");
        if let Some(m) = meta {
            println!("  PID：{}（通道 {}，版本 {}）", m.pid, m.channel, m.version);
        }
        if let Some(i) = info {
            println!("  本机名称：{}（{}）", i.name, i.platform);
            println!("  设备码：{}", i.code.as_deref().unwrap_or("未分配"));
            println!("  公钥：{}", i.endpoint_id);
        }
        println!("  数据目录：{}", dir.display());
        if mode_str == "daemon" {
            println!("  日志：{}", log.display());
        }
        if let Some(n) = pending_notice {
            println!(
                "  ⚠ 版本更新提醒：{}（{}）建议升级到 v{}（运行 `p2pcli update status` 或 `p2pcli update apply`）",
                n.notice.sender_name, n.notice.sender_role, n.notice.target_version
            );
        }
    }
    Ok(())
}
