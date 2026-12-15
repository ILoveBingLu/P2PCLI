//! p2pcli 命令行：让正在运行的 P2PCLI 发文件、拉文件、在别的设备上跑命令、直接读写别的设备上的文件、列设备、看收到的文件。
//! 给人用，也给 AI 用：加 --json 输出好解析的结果；出错时退出码不是 0。

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow, bail};
use clap::{Parser, Subcommand};
use p2pcli_core::channel::ReleaseChannel;
use p2pcli_core::control::{self, Reply, Request};
use p2pcli_core::files::{InboxItem, Transfer, TransferState};
use p2pcli_core::node::KnownDevice;
use p2pcli_core::presence::PresenceState;

mod collab;
mod daemon;
mod fs;
mod manage;
mod mcp;
mod module;
mod net;
mod quota;
mod runtime;
mod shell;
mod sync;
mod update;
mod worker;

/// 等对方同意超过这么久才提示，配对过的设备一般马上就收
const WAITING_HINT_AFTER: Duration = Duration::from_millis(1500);

#[derive(Parser)]
#[command(
    name = "p2pcli",
    version = p2pcli_core::channel::BUILD_VERSION,
    about = "纯命令行优先的 P2P 远控与开发协作工具：直接配对连接、管理无头守护进程、交互式终端、端口转发、远端命令执行与文件编辑"
)]
struct Cli {
    /// 输出 JSON，方便程序和 AI 读
    #[arg(long, global = true)]
    json: bool,
    /// P2PCLI 的数据目录，一般不用填；也可以用环境变量 P2PCLI_DATA_DIR
    #[arg(long, global = true, hide = true)]
    data_dir: Option<PathBuf>,
    /// 指定读取/启动哪一个通道的数据目录（stable 或 canary）
    #[arg(long, global = true, value_parser = ["stable", "canary"])]
    channel: Option<String>,
    /// 强制以纯命令行独立节点运行（若当前数据目录已有 GUI/守护进程则会直接报错，避免双实例冲突）
    #[arg(long, global = true)]
    standalone: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 项目、会话、任务、消息和产物协作
    Collab(collab::Cli),
    /// 首次配对或主动连接一台新设备（支持 9 位设备码、p2pcli://pair、p2pcli://connect、双码邀请文本、公钥）
    Connect {
        /// 连接目标：设备码、完整口令文本、pair/connect 链接、设备名或公钥
        target: String,
        /// 配对密码（也可用环境变量 P2PCLI_PASSWORD）
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 从标准输入读取一行配对密码（避免密码留在进程命令行）
        #[arg(long)]
        password_stdin: bool,
        /// 同时把对方加入本机受信名单（方便双向免密直连）
        #[arg(long)]
        mutual: bool,
    },
    /// 无头守护进程管理（start / stop / status / run）
    Daemon(daemon::DaemonArgs),
    /// 查看本机设备码、公钥、牵线服务器状态，可选输出配对口令或自包含连接票据
    Info {
        /// 显示本机当前配对密码
        #[arg(long)]
        show_password: bool,
        /// 输出一次性/固定配对链接（p2pcli://pair?...）
        #[arg(long)]
        pair_link: bool,
        /// 输出不绑定单个牵线服务器的自包含连接票据（p2pcli://connect?...）
        #[arg(long)]
        ticket: bool,
        /// 生成的连接票据内附带当前配对密码（需配合 --ticket 或自动启用 --ticket）
        #[arg(long)]
        include_password: bool,
    },
    /// 查看或管理本机配对密码
    Password {
        #[command(subcommand)]
        cmd: manage::PasswordCmd,
    },
    /// 列出知道的设备：在不在线、延迟、发文件要不要对方同意
    Devices,
    /// 扫描并列出同一局域网里发现的 P2PCLI 设备
    Nearby {
        /// 不触发新一轮主动扫描，只返回当前缓存列表
        #[arg(long)]
        no_scan: bool,
    },
    /// 管理已知设备的历史记录与备注
    Device {
        #[command(subcommand)]
        cmd: manage::DeviceCmd,
    },
    /// 管理受信设备名单（来连不用密码、不弹窗）
    Trust {
        #[command(subcommand)]
        cmd: manage::TrustCmd,
    },
    /// 管理已配对（同意过）设备名单
    Paired {
        #[command(subcommand)]
        cmd: manage::PairedCmd,
    },
    /// 查看当前连入本机的活跃远程会话
    Sessions,
    /// 强制断开一个连入本机的活跃会话
    Kick { session: u64 },
    /// 打开或附着对方（或 local）电脑上的交互式 PTY 终端
    Shell {
        /// 设备名、9 位设备码、公钥前缀，或写 local 连本机
        device: String,
        /// 附着到指定的持久化终端会话 ID（默认自动附着或新建）
        #[arg(long)]
        session: Option<String>,
        /// 使用临时 PTY（不进 tmux/psmux 持久化列表）
        #[arg(long)]
        ephemeral: bool,
    },
    /// 管理对方（或 local）电脑上的持久化终端会话
    Term {
        #[command(subcommand)]
        cmd: manage::TermCmd,
    },
    /// 列出对方（或 local）电脑上已安装的命令行 AI
    Agents {
        device: String,
        /// 忽略缓存，重新扫描系统路径
        #[arg(long)]
        refresh: bool,
    },
    /// 列出对方（或 local）正在监听的本地端口
    Ports {
        /// 目标设备（默认 local 查看本机）
        #[arg(default_value = "local")]
        target: String,
    },
    /// 把对方电脑上 localhost 的端口转发到本机 127.0.0.1（持续运行直到 Ctrl-C）
    Forward {
        device: String,
        /// 对方本机监听的端口
        remote_port: u16,
        /// 本机绑定端口（默认与 remote_port 相同）
        #[arg(long)]
        local: Option<u16>,
    },
    /// 把本机端口或本机出口网络（借网）反向分享给对方（持续运行直到 Ctrl-C）
    Reverse {
        device: String,
        /// 本机目标：写 `direct` 开启借网 HTTP 代理，或写端口号（如 7890）、host:port
        local_target: String,
        /// 让对方监听的端口（默认自动分配）
        #[arg(long)]
        remote: Option<u16>,
        /// 代理协议提示：http 或 socks5
        #[arg(long)]
        proxy: Option<String>,
    },
    /// 把文件或文件夹发给另一台设备，对方收好后打印文件在对方电脑上的路径
    Send {
        /// 设备名（可以只写一部分）、9 位设备码或公钥开头几位
        device: String,
        /// 要发的文件或文件夹，可以写多个
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// 放到对方电脑上的这个目录（不存在会建，同名文件会被盖掉）；不写就放进对方的收件目录。
        #[arg(long)]
        to: Option<String>,
    },
    /// 把另一台设备上的文件或文件夹拉到本机，同名文件会被盖掉
    Pull {
        /// 设备名（可以只写一部分）、9 位设备码或公钥开头几位
        device: String,
        /// 对方电脑上的路径，可以写多个；`~` 开头或相对路径从对方的用户目录算起
        #[arg(required = true)]
        paths: Vec<String>,
        /// 放到本机的这个目录，不存在会建；不写就是当前目录
        #[arg(long)]
        to: Option<PathBuf>,
    },
    /// 查看最近文件传输记录
    Transfers,
    /// 对另一台设备的屏幕截图并保存为本地 PNG 文件
    Screenshot {
        device: String,
        /// 显示器 ID（默认主屏）
        #[arg(long)]
        display: Option<String>,
        /// 按最大宽度缩放图片（像素）
        #[arg(long)]
        max_width: Option<u32>,
        /// 保存路径（默认 ./p2pcli-screenshot-<时间戳>.png）
        #[arg(short = 'o', long)]
        output: Option<PathBuf>,
    },
    /// 在另一台设备上跑一条命令，输出原样回来，退出码就是命令的退出码（超时 124，P2PCLI 自己出错 255）。
    /// 支持用 `-p <密码>` 首次直连免先配对；命令交给对方的 shell 去解析，前面可加 -- 隔开
    Exec {
        /// 设备名、9 位设备码、配对口令/链接或公钥
        device: String,
        /// 命令在对方电脑上的哪个目录跑，默认是对方的用户目录
        #[arg(long)]
        cwd: Option<String>,
        /// 跑超过这么多秒就结束它
        #[arg(long)]
        timeout: Option<u64>,
        /// 首次配对或免先 `connect` 时直接携带的配对密码（也可用 P2PCLI_PASSWORD）
        #[arg(short = 'p', long)]
        password: Option<String>,
        /// 从标准输入读取一行配对密码
        #[arg(long)]
        password_stdin: bool,
        /// 若本次触发首次连接，同时设为互相受信
        #[arg(long)]
        mutual: bool,
        /// 要跑的命令，前面加 -- 隔开
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    #[command(flatten)]
    Fs(fs::FsCmd),
    /// 把标准输入输出接到另一台设备 localhost 的某个端口上，原样传字节。给 OpenSSH 当 ProxyCommand 用：
    /// ssh -o ProxyCommand="p2pcli pipe 设备名 ssh" 用户名@设备名。提示只写标准错误
    Pipe {
        /// 设备名（可以只写一部分）、9 位设备码或公钥开头几位
        device: String,
        /// 对方电脑 localhost 上的端口；写 ssh 是接对方的 SSH 服务
        port: String,
    },
    /// 运行网络诊断与 IPv6 体检
    Diag,
    /// 管理与探测自建/分享中继节点池
    Relay {
        #[command(subcommand)]
        cmd: net::RelayCmd,
    },
    /// 读取或修改 P2PCLI 配置（config.json，与桌面端共享并保留所有 GUI 字段）
    Config {
        #[command(subcommand)]
        cmd: manage::ConfigCmd,
    },
    /// 管理外挂式可选子模块（启用、停用、查看状态与清除数据）
    Module {
        #[command(subcommand)]
        cmd: module::ModuleCmd,
    },
    /// 查看本机与跨机 Agent 配额总览、管理防封号护栏与熔断器（需启用 agent_quota 模块）
    Quota {
        #[command(subcommand)]
        cmd: quota::QuotaCmd,
    },
    /// 外置加密同步与自托管二次验证（S3 / GitHub PAT / WebDAV / 本地同步盘 + 单锚点 P2P 分发 + 2FA）
    Sync(sync::SyncArgs),
    /// 锚点机／主控机机群版本一致性巡检、更新通知推送与独立 CLI 自更新
    Update(update::UpdateArgs),
    /// 为本机检测到的命令行 AI（Claude Code / Codex / Gemini CLI / Antigravity / Qwen）管理 p2pcli 技能说明
    Skill {
        #[command(subcommand)]
        cmd: manage::SkillCmd,
    },
    /// 生成或安装 ~/.ssh/p2pcli_hosts SSH 代理配置
    Ssh {
        #[command(subcommand)]
        cmd: manage::SshCmd,
    },
    /// 作为 MCP 服务运行（stdio）：让 Cursor、Claude Desktop、Cline 这类 AI 直接操作别的设备
    Mcp,
    /// 看最近收到的文件
    Inbox {
        /// 最多列几条
        #[arg(short = 'n', long, default_value_t = 10)]
        limit: usize,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    // 跑命令时 p2pcli 自己出错用 255，和 ssh 一样，免得和命令自己的退出码混起来
    let failed = if matches!(cli.cmd, Cmd::Exec { .. }) { ExitCode::from(255) } else { ExitCode::FAILURE };
    let res = run(cli).await;
    runtime::shutdown_standalone().await;
    match res {
        Ok(code) => code,
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({ "error": format!("{e:#}") }));
            } else {
                eprintln!("p2pcli：{e:#}");
            }
            failed
        }
    }
}

async fn run(cli: Cli) -> Result<ExitCode> {
    let inferred_canary = std::env::args()
        .next()
        .and_then(|a| {
            Path::new(&a)
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase().starts_with("p2pcli-canary"))
        })
        .unwrap_or(false);
    let channel = match cli.channel.as_deref() {
        Some("stable") => Some(ReleaseChannel::Stable),
        Some("canary") => Some(ReleaseChannel::Canary),
        Some(other) => bail!("未知发布通道：{other}（可选 stable 或 canary）"),
        None if inferred_canary => Some(ReleaseChannel::Canary),
        None => None,
    };
    runtime::init(runtime::RuntimeOpts {
        data_dir: cli.data_dir,
        channel,
        standalone: cli.standalone,
    });
    let dir = runtime::resolve_data_dir()?;
    match cli.cmd {
        Cmd::Collab(options) => return collab::run(options, &dir, cli.json).await,
        Cmd::Connect { target, password, password_stdin, mutual } => {
            manage::connect(&dir, target, password, password_stdin, mutual, cli.json).await?;
        }
        Cmd::Daemon(args) => daemon::run(args, &dir, cli.json).await?,
        Cmd::Info { show_password, pair_link, ticket, include_password } => {
            manage::info(&dir, show_password, pair_link, ticket, include_password, cli.json).await?;
        }
        Cmd::Password { cmd } => manage::password(&dir, cmd, cli.json).await?,
        Cmd::Nearby { no_scan } => manage::nearby(&dir, no_scan, cli.json).await?,
        Cmd::Device { cmd } => manage::device(&dir, cmd, cli.json).await?,
        Cmd::Trust { cmd } => manage::trust(&dir, cmd, cli.json).await?,
        Cmd::Paired { cmd } => manage::paired(&dir, cmd, cli.json).await?,
        Cmd::Sessions => manage::sessions(&dir, cli.json).await?,
        Cmd::Kick { session } => manage::kick(&dir, session, cli.json).await?,
        Cmd::Shell { device, session, ephemeral } => {
            return shell::run(&dir, &device, session, ephemeral).await;
        }
        Cmd::Term { cmd } => manage::term(&dir, cmd, cli.json).await?,
        Cmd::Agents { device, refresh } => manage::agents(&dir, device, refresh, cli.json).await?,
        Cmd::Ports { target } => net::ports(&dir, target, cli.json).await?,
        Cmd::Forward { device, remote_port, local } => {
            net::forward(&dir, device, remote_port, local, cli.json).await?;
        }
        Cmd::Reverse { device, local_target, remote, proxy } => {
            net::reverse(&dir, device, local_target, remote, proxy, cli.json).await?;
        }
        Cmd::Transfers => manage::transfers(&dir, cli.json).await?,
        Cmd::Screenshot { device, display, max_width, output } => {
            manage::screenshot(&dir, device, display, max_width, output, cli.json).await?;
        }
        Cmd::Diag => net::diag(&dir, cli.json).await?,
        Cmd::Relay { cmd } => net::relay(&dir, cmd, cli.json).await?,
        Cmd::Config { cmd } => manage::config(&dir, cmd, cli.json).await?,
        Cmd::Module { cmd } => module::run(&dir, cmd, cli.json).await?,
        Cmd::Quota { cmd } => quota::run(&dir, cmd, cli.json).await?,
        Cmd::Sync(args) => sync::run(&dir, args, cli.json).await?,
        Cmd::Update(args) => update::run(&dir, args, cli.json).await?,
        Cmd::Skill { cmd } => manage::skill_cmd(cmd, cli.json)?,
        Cmd::Ssh { cmd } => manage::ssh(&dir, cmd, cli.json).await?,
        Cmd::Fs(cmd) => return fs::run(cmd, &dir, cli.json).await,
        Cmd::Mcp => mcp::run(&dir).await?,
        Cmd::Pipe { device, port } => {
            let to = if port.eq_ignore_ascii_case("ssh") {
                // 桌面版替本机管的 SSH 公钥：交给对方记下，免密码登录
                let pubkey = std::fs::read_to_string(dir.join("ssh").join("id_ed25519.pub")).ok().map(|k| k.trim().to_string());
                control::PipeTo::Ssh { pubkey }
            } else {
                control::PipeTo::Port(port.parse().map_err(|_| anyhow!("端口写数字，或者写 ssh"))?)
            };
            pipe(&dir, &device, to).await?
        }
        Cmd::Devices => {
            let devices = ask(&dir, Request::Devices, |r| match r {
                Reply::Devices { devices } => Some(devices),
                _ => None,
            })
            .await?;
            if cli.json {
                print_json(&devices);
            } else {
                print_devices(&devices);
            }
        }
        Cmd::Inbox { limit } => {
            let (items, root) = ask(&dir, Request::Inbox { limit }, |r| match r {
                Reply::Inbox { items, dir } => Some((items, dir)),
                _ => None,
            })
            .await?;
            if cli.json {
                print_json(&serde_json::json!({ "dir": root, "items": items }));
            } else {
                print_inbox(&items, &root);
            }
        }
        Cmd::Send { device, paths, to } => {
            // 软件的当前目录和这里不一样，先换成绝对路径；不存在的这里就报
            let mut absolute = Vec::with_capacity(paths.len());
            for p in &paths {
                let abs = std::path::absolute(p)?;
                if !abs.exists() {
                    bail!("找不到 {}", p.display());
                }
                absolute.push(abs);
            }
            transfer(&dir, Request::Send { target: device, paths: absolute, to }, Verb::Send, cli.json).await?
        }
        Cmd::Pull { device, paths, to } => {
            let to = std::path::absolute(to.unwrap_or_else(|| PathBuf::from(".")))?;
            transfer(&dir, Request::Pull { target: device, paths, to }, Verb::Pull, cli.json).await?
        }
        Cmd::Exec { device, cwd, timeout, password, password_stdin, mutual, command } => {
            let pw = manage::resolve_password(password, password_stdin)?;
            let request = Request::Exec {
                target: device,
                command: command.join(" "),
                cwd,
                timeout_secs: timeout,
                password: pw,
                mutual,
            };
            return exec(&dir, request, cli.json).await;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// 标准输入输出接到对方电脑的端口上，直到一边关掉。标准输出只放对方端口来的字节
async fn pipe(dir: &Path, device: &str, to: control::PipeTo) -> Result<()> {
    let mut hinted = false;
    let (mut stream, relay) = runtime::open_pipe(dir, device, to, |message| {
        // 对方可能要点同意：提示一次就好，免得刷屏
        if !hinted {
            eprintln!("p2pcli：{message}…");
            hinted = true;
        }
    })
    .await?;
    if relay {
        eprintln!("p2pcli：现在走的是中继，会比较慢；直连接通后会自动切过去");
    }
    let mut stdio = tokio::io::join(tokio::io::stdin(), tokio::io::stdout());
    // 一边读到头就把另一边关掉；对方断开、本机这头关掉都正常结束。
    // Windows 上控制口是命名管道，关不了单独一头：标准输入读完以后对方收不到“写完了”，
    // 要等对方自己关（SSH 不受影响：ssh 结束时直接结束这个进程）
    let _ = tokio::io::copy_bidirectional(&mut stdio, &mut stream).await;
    Ok(())
}

/// 发一个请求，取第一条想要的回复；软件回了错误就报错
async fn ask<T>(dir: &Path, req: Request, pick: impl FnMut(Reply) -> Option<T>) -> Result<T> {
    runtime::ask(dir, req, pick).await
}

#[derive(Clone, Copy, PartialEq)]
enum Verb {
    Send,
    Pull,
}

/// 发文件或拉文件：盯着进度，结束时打印结果
async fn transfer(dir: &Path, request: Request, verb: Verb, json: bool) -> Result<()> {
    let tty = !json && std::io::stderr().is_terminal();
    let started = Instant::now();
    let (mut done, mut err) = (None::<Transfer>, None);
    let (mut waiting_since, mut hinted) = (None::<Instant>, false);
    // 走中继时提示一次：中继只是兜底，会比较慢
    let mut relay_hinted = false;
    runtime::request(dir, &request, |reply| match reply {
        Reply::Progress { transfer } => match transfer.state {
            // 连接中也提示：用终端连接认证的操作，对方可能要点同意
            TransferState::Waiting | TransferState::Connecting => {
                let since = *waiting_since.get_or_insert_with(Instant::now);
                if !json && !hinted && since.elapsed() >= WAITING_HINT_AFTER {
                    eprintln!("等 {} 同意…", transfer.peer_name);
                    hinted = true;
                }
            }
            TransferState::Running => {
                if transfer.relay && !relay_hinted && !json {
                    relay_hinted = true;
                    if tty {
                        eprint!("\r\x1b[K");
                    }
                    eprintln!("现在走的是中继，会比较慢；直连接通后会自动切过去");
                }
                if tty {
                    eprint!("\r\x1b[K{}", progress_line(&transfer, started.elapsed(), verb));
                    let _ = std::io::stderr().flush();
                }
            }
            _ => {}
        },
        Reply::Done { transfer } => done = Some(transfer),
        Reply::Error { message } => err = Some(message),
        _ => {}
    })
    .await?;
    if tty {
        eprint!("\r\x1b[K");
    }
    if let Some(message) = err {
        bail!(message);
    }
    let t = done.ok_or_else(|| anyhow!("P2PCLI 没有回结果"))?;
    if json {
        print_json(&t);
        if t.state != TransferState::Done {
            let _ = std::io::stdout().flush();
            std::process::exit(1);
        }
        return Ok(());
    }
    if t.state != TransferState::Done {
        bail!(t.error.unwrap_or_else(|| if verb == Verb::Pull { "拉取失败".into() } else { "发送失败".into() }));
    }
    match verb {
        Verb::Send => println!(
            "已发到 {}，{} 个文件，{}，用时 {:.1} 秒。在对方电脑上的位置：",
            t.peer_name,
            t.files,
            size(t.total),
            started.elapsed().as_secs_f32()
        ),
        Verb::Pull => println!(
            "已从 {} 拉到本机，{} 个文件，{}，用时 {:.1} 秒。在本机的位置：",
            t.peer_name,
            t.files,
            size(t.total),
            started.elapsed().as_secs_f32()
        ),
    }
    for p in &t.paths {
        println!("{p}");
    }
    Ok(())
}

/// 在对方电脑上跑命令：输出随到随打印，退出码带回来
async fn exec(dir: &Path, request: Request, json: bool) -> Result<ExitCode> {
    let (mut stdout, mut stderr) = (std::io::stdout(), std::io::stderr());
    let (mut out_buf, mut err_buf) = (Vec::<u8>::new(), Vec::<u8>::new());
    let (mut done, mut err, mut write_err, mut hinted) = (None, None, None::<std::io::Error>, false);
    runtime::request_while(dir, &request, |reply| match reply {
        Reply::Status { message } => {
            if !json && !hinted {
                eprintln!("{message}…（对方可能要点同意）");
                hinted = true;
            }
            true
        }
        Reply::ExecOut { stderr: is_err, data } => {
            let bytes = control::decode_output(&data);
            if json {
                if is_err { err_buf.extend_from_slice(&bytes) } else { out_buf.extend_from_slice(&bytes) }
                return true;
            }
            let written = if is_err {
                stderr.write_all(&bytes).and_then(|_| stderr.flush())
            } else {
                stdout.write_all(&bytes).and_then(|_| stdout.flush())
            };
            // 写不出去（比如管道另一头关了）就别再等了，断开让对方也停掉命令
            match written {
                Ok(()) => true,
                Err(e) => {
                    write_err = Some(e);
                    false
                }
            }
        }
        Reply::ExecDone { code, signal, timed_out } => {
            done = Some((code, signal, timed_out));
            true
        }
        Reply::Error { message } => {
            err = Some(message);
            true
        }
        _ => true,
    })
    .await?;
    if let Some(e) = write_err {
        bail!("输出写不出去：{e}");
    }
    if let Some(message) = err {
        bail!(message);
    }
    let (code, signal, timed_out) = done.ok_or_else(|| anyhow!("P2PCLI 没有回结果，命令可能没跑完"))?;
    if json {
        print_json(&serde_json::json!({
            "stdout": String::from_utf8_lossy(&out_buf),
            "stderr": String::from_utf8_lossy(&err_buf),
            "code": code,
            "signal": signal,
            "timed_out": timed_out,
        }));
    } else if timed_out {
        eprintln!("p2pcli：命令超时，已被结束");
    }
    Ok(ExitCode::from(exit_code(code, signal, timed_out)))
}

/// 命令的退出情况换成本进程的退出码：超时 124，被信号结束 128 加信号编号，其余原样
fn exit_code(code: Option<i32>, signal: Option<i32>, timed_out: bool) -> u8 {
    if timed_out {
        return 124;
    }
    match (code, signal) {
        (Some(c), _) if (0..=255).contains(&c) => c as u8,
        (Some(_), _) => 1,
        (None, Some(s)) => (128 + s).clamp(1, 254) as u8,
        (None, None) => 1,
    }
}

fn progress_line(t: &Transfer, elapsed: Duration, verb: Verb) -> String {
    let percent = (t.done * 100).checked_div(t.total).unwrap_or(100);
    let speed = t.done as f64 / elapsed.as_secs_f64().max(0.1);
    let what = if verb == Verb::Pull { "拉取中" } else { "发送中" };
    let relay = if t.relay { "  经中继，较慢" } else { "" };
    format!("{what} {percent}%  {} / {}  {}/s{relay}", size(t.done), size(t.total), size(speed as u64))
}

fn print_devices(devices: &[KnownDevice]) {
    if devices.is_empty() {
        println!("还没有设备；请运行 `p2pcli connect <设备码或口令> -p <配对密码>` 连接，或 `p2pcli nearby` 扫描局域网");
        return;
    }
    for d in devices {
        println!("{}", device_line(d));
    }
}

/// 一台设备一行：名字、系统、在线和线路、发文件要不要同意、设备码、公钥开头
pub(crate) fn device_line(d: &KnownDevice) -> String {
    let state = match d.state {
        Some(PresenceState::Online) => match &d.path {
            Some(p) => match p.rtt_ms {
                Some(ms) => format!("在线 · {} · {ms} ms", p.kind.label()),
                None => format!("在线 · {}", p.kind.label()),
            },
            None => "在线".into(),
        },
        Some(PresenceState::Offline) => "离线".into(),
        Some(PresenceState::OldVersion) => "在线，但版本太旧，要先更新".into(),
        Some(PresenceState::Checking) | None => "状态未知".into(),
    };
    let mut line = format!("{}  {}  {state}", d.name, platform(&d.platform));
    if d.lan {
        line.push_str(" · 局域网");
    }
    match d.paired {
        Some(true) => line.push_str("  发文件直接收"),
        Some(false) => line.push_str("  发文件可能要对方同意"),
        None => {}
    }
    if let Some(code) = &d.code {
        line.push_str(&format!("  设备码 {code}"));
    }
    line.push_str(&format!("  公钥 {}", &d.endpoint_id[..8.min(d.endpoint_id.len())]));
    line
}

fn print_inbox(items: &[InboxItem], root: &str) {
    println!("收件目录：{root}");
    if items.is_empty() {
        println!("还没收到过文件");
    }
    for item in items {
        println!("{}  来自 {}  {} 个文件 {}", ago(item.at), item.from_name, item.files, size(item.total));
        for p in &item.paths {
            println!("  {p}");
        }
    }
}

fn print_json<T: serde::Serialize>(value: &T) {
    println!("{}", serde_json::to_string_pretty(value).unwrap_or_default());
}

fn platform(p: &str) -> &str {
    match p {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        "android" => "Android",
        "ios" => "iOS",
        "harmonyos" => "HarmonyOS",
        other => other,
    }
}

pub(crate) fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn ago(at: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    match now.saturating_sub(at) {
        s if s < 60 => "刚刚".into(),
        s if s < 3600 => format!("{} 分钟前", s / 60),
        s if s < 86400 => format!("{} 小时前", s / 3600),
        s => format!("{} 天前", s / 86400),
    }
}
