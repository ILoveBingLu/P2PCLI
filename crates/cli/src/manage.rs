//! 设备连接、配对、信任、密码、终端会话、配置、截图、技能与 SSH 管理命令。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use clap::Subcommand;
use p2pcli_core::control::{
    self, ConnectedInfo, LocalInfo, PasswordAction, Reply, Request, TrustedEntry,
};
use p2pcli_core::files::{Transfer, TransferState};
use p2pcli_core::headless::{
    SUPPORTED_CONFIG_KEYS, read_config_object, set_config_key, unset_config_key,
};
use p2pcli_core::host::SessionSummary;
use p2pcli_core::lan::NearbyDevice;
use p2pcli_core::launchers::InstalledAgent;
use p2pcli_core::node::KnownDevice;
use p2pcli_core::path::PathKind;
use p2pcli_core::proto::TerminalSession;
use p2pcli_core::rendezvous::RdvStatus;
use p2pcli_core::skill::{self, State as SkillState};
use p2pcli_core::store::write_private;
use serde::{Deserialize, Serialize};

use crate::runtime;

#[derive(Subcommand)]
pub enum PasswordCmd {
    /// 显示当前本机配对密码及固定状态
    Show,
    /// 立即刷新一个新配对密码
    Refresh,
    /// 固定当前配对密码（重启不变）
    Fix,
    /// 取消固定配对密码（下次随机）
    Unfix,
    /// 设置自定义配对密码（4-32 位字母/数字/._-）
    Set {
        password: String,
        /// 同时设为固定密码
        #[arg(long)]
        fix: bool,
    },
}

#[derive(Subcommand)]
pub enum DeviceCmd {
    /// 从连接历史里遗忘一台设备（若仅有一条记录，也会解除“曾连过”）
    Forget { device: String },
    /// 为设备设置或清空备注（传空字符串清空）
    Remark { device: String, remark: String },
}

#[derive(Subcommand)]
pub enum TrustCmd {
    /// 列出受信设备（来连不用密码、不弹窗）
    List,
    /// 将设备加入受信名单（可传设备名、9 位设备码或 64 位完整公钥）
    Add { device: String },
    /// 将设备移出受信名单
    Remove { device: String },
}

#[derive(Subcommand)]
pub enum PairedCmd {
    /// 列出已配对（同意过）设备
    List,
    /// 将设备移出已配对名单
    Remove { device: String },
}

#[derive(Subcommand)]
pub enum TermCmd {
    /// 列出对方（或 local）电脑上的持久化终端会话
    List { device: String },
    /// 结束指定持久化终端会话
    End { device: String, session_id: String },
}

#[derive(Subcommand)]
pub enum ConfigCmd {
    /// 显示当前 config.json 中的主要配置
    Show,
    /// 读取单个配置项
    Get { key: String },
    /// 修改受支持的配置项（保留同文件里的其他 GUI 配置）
    Set { key: String, value: String },
    /// 删除受支持的配置项并恢复默认
    Unset { key: String },
}

#[derive(Subcommand)]
pub enum SkillCmd {
    /// 检查本机各命令行 AI（Claude Code / Codex / Gemini CLI / Antigravity / Qwen 等）的 p2pcli 技能状态
    Status,
    /// 为本机检测到的命令行 AI 安装或更新 p2pcli 技能说明
    Install,
    /// 卸载由 P2PCLI 托管的 p2pcli 技能说明（不删除非 P2PCLI 创建的同名技能）
    Remove,
}

#[derive(Subcommand)]
pub enum SshCmd {
    /// 生成 ~/.ssh/p2pcli_hosts 别名（可传 --install 自动写入 ~/.ssh/config 的 Include 行）
    Config {
        /// 对方设备（设备名、9 位设备码或公钥开头）
        device: String,
        /// 登录对方用的用户名（默认取本机当前用户名）
        #[arg(long)]
        user: Option<String>,
        /// 写入 ~/.ssh/p2pcli_hosts，并在 ~/.ssh/config 最前面加入 Include 行
        #[arg(long)]
        install: bool,
    },
}

/// 统一读取 CLI 密码参数（`--password-stdin` > `-p/--password` > `P2PCLI_PASSWORD` 环境变量）
pub fn resolve_password(flag: Option<String>, from_stdin: bool) -> Result<Option<String>> {
    if from_stdin {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .context("从标准输入读取配对密码失败")?;
        let trimmed = buf
            .lines()
            .next()
            .unwrap_or("")
            .trim_end_matches(['\r', '\n'])
            .trim();
        if trimmed.is_empty() {
            bail!("--password-stdin 未读取到有效密码");
        }
        return Ok(Some(trimmed.to_string()));
    }
    let raw = flag.or_else(|| std::env::var("P2PCLI_PASSWORD").ok());
    Ok(raw
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty()))
}

pub async fn connect(
    dir: &Path,
    target: String,
    password: Option<String>,
    password_stdin: bool,
    mutual: bool,
    json: bool,
) -> Result<()> {
    let pw = resolve_password(password, password_stdin)?;
    let req = Request::Connect {
        target,
        password: pw,
        mutual,
    };
    let mut connected: Option<ConnectedInfo> = None;
    let mut err: Option<String> = None;
    let mut hinted = false;
    runtime::request(dir, &req, |reply| match reply {
        Reply::Connected { info } => connected = Some(info),
        Reply::Status { message } => {
            if !json && !hinted {
                eprintln!("p2pcli：{message}…");
                hinted = true;
            }
        }
        Reply::Error { message } => err = Some(message),
        _ => {}
    })
    .await?;

    if let Some(msg) = err {
        bail!(msg);
    }
    let info = connected.ok_or_else(|| anyhow!("P2PCLI 没有返回连接结果"))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&info)?);
    } else {
        let path = match info.path.kind {
            PathKind::Ipv4 | PathKind::Ipv6 | PathKind::Local => "直连",
            PathKind::Hop => "好友跳板",
            PathKind::Relay => "中继",
            PathKind::Unknown => "连接中",
        };
        let rtt = info
            .path
            .rtt_ms
            .map(|ms| format!(" ({ms}ms)"))
            .unwrap_or_default();
        let code = info.code.as_deref().unwrap_or("-");
        println!(
            "已连接：{}（{}，设备码 {}，线路：{}{}{}）",
            info.name,
            info.platform,
            code,
            path,
            rtt,
            if info.mutual { "，已设互信" } else { "" }
        );
        println!("公钥：{}", info.endpoint_id);
    }
    Ok(())
}

pub async fn info(
    dir: &Path,
    show_password: bool,
    pair_link: bool,
    ticket: bool,
    include_password: bool,
    json: bool,
) -> Result<()> {
    let req = Request::Info {
        show_password: show_password || pair_link,
        include_ticket: ticket || include_password,
        ticket_with_password: include_password,
    };
    let mut info: LocalInfo = runtime::ask(dir, req, |r| match r {
        Reply::Info { info } => Some(info),
        _ => None,
    })
    .await?;

    if !show_password {
        info.password = None;
        if !pair_link {
            info.pair_link = None;
        }
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    println!("设备名：{}（{}）", info.name, info.platform);
    println!("设备码：{}", info.code.as_deref().unwrap_or("未分配/离线"));
    println!("公钥：{}", info.endpoint_id);
    if let Some(pw) = &info.password {
        println!(
            "配对密码：{pw}（{}）",
            if info.password_fixed { "已固定" } else { "随机" }
        );
    }
    if let Some(link) = &info.pair_link {
        println!("配对口令：{link}");
    }
    if let Some(t) = &info.ticket {
        println!("连接票据：{t}");
    }
    if !info.servers.is_empty() {
        println!("牵线服务器：");
        for s in &info.servers {
            let st = match &s.status {
                RdvStatus::Online => "在线".to_string(),
                RdvStatus::Connecting => "连接中".to_string(),
                RdvStatus::Offline { error } => format!("离线 ({error})"),
            };
            let role = if s.primary { "主" } else { "备" };
            let code = s.code.as_deref().unwrap_or("-");
            println!("  [{role}] {} — {st}（设备码 {code}）", s.address);
        }
    }
    println!("数据目录：{}", info.data_dir);
    println!("收件目录：{}", info.inbox_dir);
    Ok(())
}

pub async fn password(dir: &Path, cmd: PasswordCmd, json: bool) -> Result<()> {
    let action = match cmd {
        PasswordCmd::Show => PasswordAction::Show,
        PasswordCmd::Refresh => PasswordAction::Refresh,
        PasswordCmd::Fix => PasswordAction::Fix,
        PasswordCmd::Unfix => PasswordAction::Unfix,
        PasswordCmd::Set { password, fix } => PasswordAction::Set { password, fix },
    };
    let (pw, fixed) = runtime::ask(dir, Request::Password { action }, |r| match r {
        Reply::Password { password, fixed } => Some((password, fixed)),
        _ => None,
    })
    .await?;

    if json {
        println!("{}", serde_json::json!({ "password": pw, "fixed": fixed }));
    } else {
        println!(
            "配对密码：{}（{}）",
            pw.as_deref().unwrap_or("-"),
            if fixed { "已固定" } else { "随机" }
        );
    }
    Ok(())
}

pub async fn nearby(dir: &Path, no_scan: bool, json: bool) -> Result<()> {
    let devices: Vec<NearbyDevice> =
        runtime::ask(dir, Request::Nearby { scan: !no_scan }, |r| match r {
            Reply::Nearby { devices } => Some(devices),
            _ => None,
        })
        .await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&devices)?);
        return Ok(());
    }
    if devices.is_empty() {
        println!("局域网暂未发现其他 P2PCLI 设备");
        return Ok(());
    }
    for d in devices {
        let short = &d.endpoint_id[..8.min(d.endpoint_id.len())];
        println!(
            "{}（{}，{}）{}",
            d.name,
            d.platform,
            short,
            if d.online { "在线" } else { "离线" }
        );
    }
    Ok(())
}

pub async fn device(dir: &Path, cmd: DeviceCmd, json: bool) -> Result<()> {
    let req = match cmd {
        DeviceCmd::Forget { device } => Request::ForgetDevice { target: device },
        DeviceCmd::Remark { device, remark } => Request::SetRemark {
            target: device,
            remark,
        },
    };
    let msg = ask_ack(dir, req).await?;
    if json {
        println!("{}", serde_json::json!({ "message": msg }));
    } else {
        println!("{msg}");
    }
    Ok(())
}

pub async fn trust(dir: &Path, cmd: TrustCmd, json: bool) -> Result<()> {
    match cmd {
        TrustCmd::List => {
            let entries: Vec<TrustedEntry> = runtime::ask(dir, Request::TrustList, |r| match r {
                Reply::TrustList { devices } => Some(devices),
                _ => None,
            })
            .await?;
            print_trusted(&entries, "受信设备", json)?;
        }
        TrustCmd::Add { device } => {
            let msg = ask_ack(dir, Request::TrustAdd { target: device }).await?;
            if json {
                println!("{}", serde_json::json!({ "message": msg }));
            } else {
                println!("{msg}");
            }
        }
        TrustCmd::Remove { device } => {
            let msg = ask_ack(dir, Request::TrustRemove { target: device }).await?;
            if json {
                println!("{}", serde_json::json!({ "message": msg }));
            } else {
                println!("{msg}");
            }
        }
    }
    Ok(())
}

pub async fn paired(dir: &Path, cmd: PairedCmd, json: bool) -> Result<()> {
    match cmd {
        PairedCmd::List => {
            let entries: Vec<TrustedEntry> =
                runtime::ask(dir, Request::PairedList, |r| match r {
                    Reply::TrustList { devices } => Some(devices),
                    _ => None,
                })
                .await?;
            print_trusted(&entries, "已配对设备", json)?;
        }
        PairedCmd::Remove { device } => {
            let msg = ask_ack(dir, Request::PairedRemove { target: device }).await?;
            if json {
                println!("{}", serde_json::json!({ "message": msg }));
            } else {
                println!("{msg}");
            }
        }
    }
    Ok(())
}

fn print_trusted(entries: &[TrustedEntry], label: &str, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(entries)?);
        return Ok(());
    }
    if entries.is_empty() {
        println!("暂无{label}");
        return Ok(());
    }
    for e in entries {
        println!("{}（{}）  {}", e.device.name, e.device.platform, e.endpoint_id);
    }
    Ok(())
}

pub async fn sessions(dir: &Path, json: bool) -> Result<()> {
    let list: Vec<SessionSummary> = runtime::ask(dir, Request::Sessions, |r| match r {
        Reply::Sessions { sessions } => Some(sessions),
        _ => None,
    })
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if list.is_empty() {
        println!("当前没有外部设备连入本机");
        return Ok(());
    }
    println!("{:<6} {:<16} {:<10} {}", "ID", "NAME", "PLATFORM", "TERMINALS");
    for s in list {
        println!(
            "{:<6} {:<16} {:<10} {}",
            s.session, s.name, s.platform, s.terminals
        );
    }
    Ok(())
}

pub async fn kick(dir: &Path, session: u64, json: bool) -> Result<()> {
    let msg = ask_ack(dir, Request::KickSession { session }).await?;
    if json {
        println!("{}", serde_json::json!({ "message": msg }));
    } else {
        println!("{msg}");
    }
    Ok(())
}

pub async fn term(dir: &Path, cmd: TermCmd, json: bool) -> Result<()> {
    match cmd {
        TermCmd::List { device } => {
            let list: Vec<TerminalSession> =
                runtime::ask(dir, Request::Terminals { target: device }, |r| match r {
                    Reply::Terminals { sessions } => Some(sessions),
                    _ => None,
                })
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
                return Ok(());
            }
            if list.is_empty() {
                println!("没有持久化终端会话");
                return Ok(());
            }
            for s in list {
                let attached = if s.attached { "已附着" } else { "后台" };
                println!("{}（{}，创建时间戳 {}）", s.id, attached, s.created_at);
            }
        }
        TermCmd::End { device, session_id } => {
            let msg = ask_ack(
                dir,
                Request::EndTerminal {
                    target: device,
                    session_id,
                },
            )
            .await?;
            if json {
                println!("{}", serde_json::json!({ "message": msg }));
            } else {
                println!("{msg}");
            }
        }
    }
    Ok(())
}

pub async fn agents(dir: &Path, device: String, refresh: bool, json: bool) -> Result<()> {
    let list: Vec<InstalledAgent> = runtime::ask(
        dir,
        Request::Agents {
            target: device,
            refresh,
        },
        |r| match r {
            Reply::Agents { agents } => Some(agents),
            _ => None,
        },
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if list.is_empty() {
        println!("未检测到已安装的命令行 AI");
        return Ok(());
    }
    for a in list {
        println!("{:<12} {:<16} {}", a.kind, a.name, a.command);
    }
    Ok(())
}

pub async fn transfers(dir: &Path, json: bool) -> Result<()> {
    let list: Vec<Transfer> = runtime::ask(dir, Request::Transfers, |r| match r {
        Reply::Transfers { transfers } => Some(transfers),
        _ => None,
    })
    .await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(());
    }
    if list.is_empty() {
        println!("暂无文件传输记录");
        return Ok(());
    }
    for t in list {
        let state = match t.state {
            TransferState::Connecting => "连接中",
            TransferState::Waiting => "等待同意",
            TransferState::Running => "传输中",
            TransferState::Done => "完成",
            TransferState::Failed => "失败",
        };
        println!(
            "{}  [{}]  {}  {} / {} 字节  ({})",
            t.id, state, t.label, t.done, t.total, t.peer_name
        );
    }
    Ok(())
}

pub async fn screenshot(
    dir: &Path,
    device: String,
    display: Option<String>,
    max_width: Option<u32>,
    output: Option<PathBuf>,
    json: bool,
) -> Result<()> {
    let (width, height, display_name, relay, png_b64) = runtime::ask(
        dir,
        Request::Screenshot {
            target: device,
            display,
            max_width,
        },
        |r| match r {
            Reply::Screenshot {
                width,
                height,
                display,
                relay,
                png,
            } => Some((width, height, display, relay, png)),
            _ => None,
        },
    )
    .await?;
    let bytes = control::decode_output(&png_b64);
    if bytes.is_empty() {
        bail!("截图解码失败（收到空 PNG 数据）");
    }
    let dest = match output {
        Some(p) => p,
        None => {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            PathBuf::from(format!("p2pcli-screenshot-{ts}.png"))
        }
    };
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&dest, &bytes)?;
    let abs = std::path::absolute(&dest).unwrap_or(dest);
    if json {
        println!(
            "{}",
            serde_json::json!({
                "path": abs.display().to_string(),
                "width": width,
                "height": height,
                "display": display_name,
                "relay": relay,
                "bytes": bytes.len(),
            })
        );
    } else {
        println!(
            "截图已保存：{}（屏幕 {}，{}×{}，{} 字节{}）",
            abs.display(),
            display_name,
            width,
            height,
            bytes.len(),
            if relay { "，走中继缩放" } else { "" }
        );
    }
    Ok(())
}

pub async fn config(dir: &Path, cmd: ConfigCmd, json: bool) -> Result<()> {
    match cmd {
        ConfigCmd::Show => {
            let map = read_config_object(dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&map)?);
            } else if map.is_empty() {
                println!(
                    "config.json 为空或不存在（支持配置键：{}）",
                    SUPPORTED_CONFIG_KEYS.join(", ")
                );
            } else {
                println!("{}", serde_json::to_string_pretty(&map)?);
            }
        }
        ConfigCmd::Get { key } => {
            let map = read_config_object(dir)?;
            let val = map.get(&key).cloned().unwrap_or(serde_json::Value::Null);
            if json {
                println!("{}", serde_json::json!({ "key": key, "value": val }));
            } else if val.is_null() {
                println!("{key}：（未设置）");
            } else {
                println!("{key} = {val}");
            }
        }
        ConfigCmd::Set { key, value } => {
            let map = set_config_key(dir, &key, &value)?;
            let saved = map.get(&key).cloned().unwrap_or(serde_json::Value::Null);
            if json {
                println!("{}", serde_json::json!({ "key": key, "value": saved }));
            } else {
                println!("已写入 {key} = {saved}（如桌面端或守护进程已启动，重启后生效）");
            }
        }
        ConfigCmd::Unset { key } => {
            let _ = unset_config_key(dir, &key)?;
            if json {
                println!("{}", serde_json::json!({ "unset": key }));
            } else {
                println!("已清除 {key}（恢复默认值）");
            }
        }
    }
    Ok(())
}

pub fn skill_cmd(cmd: SkillCmd, json: bool) -> Result<()> {
    let targets = skill::local_targets();
    match cmd {
        SkillCmd::Status => {
            let rows = skill::rows(&targets);
            print_skill_rows(&rows, json)?;
        }
        SkillCmd::Install => {
            let touched = skill::install(&targets);
            let rows = skill::rows(&targets);
            if json {
                println!("{}", serde_json::json!({ "installed": touched, "rows": rows }));
            } else if rows.is_empty() {
                println!("当前用户目录下未检测到受支持的命令行 AI（Claude Code / Codex / Gemini CLI / Antigravity CLI / Qwen 等）");
            } else {
                print_skill_rows(&rows, false)?;
            }
        }
        SkillCmd::Remove => {
            skill::remove(&targets);
            let rows = skill::rows(&targets);
            if json {
                println!("{}", serde_json::json!({ "rows": rows }));
            } else {
                print_skill_rows(&rows, false)?;
            }
        }
    }
    Ok(())
}

fn print_skill_rows(rows: &[skill::Row], json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("未检测到受支持的命令行 AI 目录");
        return Ok(());
    }
    for r in rows {
        let st = match r.state {
            SkillState::Missing => "未安装",
            SkillState::Current => "最新",
            SkillState::Outdated => "需更新",
            SkillState::Foreign => "外部技能(不覆盖)",
        };
        println!("[{}] {} -> {}", st, r.ais.join("/"), r.path);
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SshHost {
    alias: String,
    endpoint_id: String,
    user: String,
    name: String,
}

fn ssh_alias_for(name: &str, endpoint_id: &str, taken: &[SshHost]) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_string();
    let short = &endpoint_id[..6.min(endpoint_id.len())];
    let base = if slug.is_empty() {
        format!("p2p-{short}")
    } else {
        format!("p2p-{slug}")
    };
    if taken
        .iter()
        .any(|h| h.alias == base && h.endpoint_id != endpoint_id)
    {
        format!("{base}-{short}")
    } else {
        base
    }
}

fn quote_ssh_arg(path: &str) -> String {
    if path.contains(' ') {
        format!("\"{path}\"")
    } else {
        path.to_string()
    }
}

fn render_ssh_hosts(hosts: &[SshHost], cli: &str, key: Option<&Path>) -> String {
    let mut out = String::from(
        "# 由 P2PCLI 维护，会被整个重写，请不要手改。\n# SSH 走 P2PCLI 的加密通道（p2pcli pipe），要 P2PCLI 开着（或使用守护进程/独立命令行）。\n\n",
    );
    for h in hosts {
        out.push_str(&format!(
            "# {}\nHost {}\n  HostName {}\n  User {}\n  ProxyCommand {} pipe {} ssh\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n  LogLevel ERROR\n  ServerAliveInterval 30\n{}\n",
            h.name.replace('\n', " "),
            h.alias,
            h.alias,
            h.user,
            quote_ssh_arg(cli),
            h.endpoint_id,
            key.map(|k| format!("  IdentityFile {}\n", quote_ssh_arg(&k.display().to_string())))
                .unwrap_or_default(),
        ));
    }
    out
}

pub async fn ssh(dir: &Path, cmd: SshCmd, json: bool) -> Result<()> {
    let SshCmd::Config {
        device,
        user,
        install,
    } = cmd;
    let devices: Vec<KnownDevice> = runtime::ask(dir, Request::Devices, |r| match r {
        Reply::Devices { devices } => Some(devices),
        _ => None,
    })
    .await?;
    let needle = device.trim().to_ascii_lowercase();
    let matches: Vec<&KnownDevice> = devices
        .iter()
        .filter(|d| {
            d.endpoint_id.eq_ignore_ascii_case(&needle)
                || d.name.eq_ignore_ascii_case(&needle)
                || d.code.as_deref() == Some(device.trim())
                || (needle.len() >= 3 && d.endpoint_id.to_ascii_lowercase().starts_with(&needle))
                || d.name.to_ascii_lowercase().contains(&needle)
        })
        .collect();
    let dev = match matches.as_slice() {
        [only] => *only,
        [] => bail!("找不到设备 {device}；先用 `p2pcli connect` 连上，或运行 `p2pcli devices` 查看"),
        many => {
            let names: Vec<String> = many.iter().map(|d| d.name.clone()).collect();
            bail!("有多个设备匹配 {device}：{}", names.join("、"));
        }
    };

    let exe = std::env::current_exe().context("获取 p2pcli 路径失败")?;
    let cli_str = exe.display().to_string();
    let login_user = user
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .or_else(|| std::env::var("USER").ok())
        .or_else(|| std::env::var("USERNAME").ok())
        .unwrap_or_else(|| "root".into());
    let key_path = dir.join("ssh").join("id_ed25519");
    let key = key_path.exists().then_some(key_path.as_path());

    let store_path = dir.join("ssh_hosts.json");
    let mut hosts: Vec<SshHost> = std::fs::read(&store_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let alias = hosts
        .iter()
        .find(|h| h.endpoint_id == dev.endpoint_id)
        .map(|h| h.alias.clone())
        .unwrap_or_else(|| ssh_alias_for(&dev.name, &dev.endpoint_id, &hosts));
    hosts.retain(|h| h.endpoint_id != dev.endpoint_id);
    hosts.push(SshHost {
        alias: alias.clone(),
        endpoint_id: dev.endpoint_id.clone(),
        user: login_user.clone(),
        name: dev.name.clone(),
    });
    hosts.sort_by(|a, b| a.alias.cmp(&b.alias));

    let single = vec![SshHost {
        alias: alias.clone(),
        endpoint_id: dev.endpoint_id.clone(),
        user: login_user.clone(),
        name: dev.name.clone(),
    }];
    let snippet = render_ssh_hosts(&single, &cli_str, key);

    if install {
        let ssh_dir = std::env::home_dir()
            .ok_or_else(|| anyhow!("找不到当前用户主目录"))?
            .join(".ssh");
        std::fs::create_dir_all(&ssh_dir)?;
        write_private(&store_path, &serde_json::to_vec_pretty(&hosts)?)?;
        let hosts_path = ssh_dir.join("p2pcli_hosts");
        let rendered = render_ssh_hosts(&hosts, &cli_str, key);
        write_private(&hosts_path, rendered.as_bytes())?;

        let config_path = ssh_dir.join("config");
        let existing = std::fs::read_to_string(&config_path).unwrap_or_default();
        let has_include = existing.lines().any(|l| {
            let l = l.trim().to_ascii_lowercase();
            l.starts_with("include") && l.contains("p2pcli_hosts")
        });
        if !has_include {
            let updated = format!("# P2PCLI\nInclude ~/.ssh/p2pcli_hosts\n\n{existing}");
            write_private(&config_path, updated.as_bytes())?;
        }
        if json {
            println!(
                "{}",
                serde_json::json!({
                    "alias": alias,
                    "user": login_user,
                    "hosts_path": hosts_path.display().to_string(),
                    "config_path": config_path.display().to_string(),
                })
            );
        } else {
            println!("已写入 {} 并接入 ~/.ssh/config：现在可以直接执行 `ssh {alias}`", hosts_path.display());
        }
    } else if json {
        println!(
            "{}",
            serde_json::json!({
                "alias": alias,
                "user": login_user,
                "config": snippet,
            })
        );
    } else {
        print!("{snippet}");
    }
    Ok(())
}

async fn ask_ack(dir: &Path, req: Request) -> Result<String> {
    runtime::ask(dir, req, |r| match r {
        Reply::Ack { message } => Some(message),
        _ => None,
    })
    .await
}
