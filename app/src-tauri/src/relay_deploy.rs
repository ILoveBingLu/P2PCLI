//! 一键部署自建中继（桌面端）：软件里直接 SSH 登录服务器（密码或密钥都行，不依赖本机 OpenSSH），
//! 分四步做完并实时汇报：连接服务器 → 检查服务器 → 安装并启动 → 测试能不能连上。
//! 每一步出错都换成能看懂的话（哪里不对、去哪改），装好后把口令交给界面自动导入。
//! 服务器上跑的还是 crates/server/install.sh，这里只负责登录、检查、收口令和装好后的连通测试。

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use p2pcli_core::relay::{RelayEntry, RelayPoolConfig, extract_relay_link, parse_relay_link};
use russh::client;
use russh::ChannelMsg;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::State;

use crate::AppState;

const INSTALL_SH_URL: &str = "https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/crates/server/install.sh";
/// 装完以后等证书签下来、服务起来的最长时间
const VERIFY_WINDOW: Duration = Duration::from_secs(75);
/// 安装脚本最多跑这么久（下载慢的服务器也够了）
const INSTALL_TIMEOUT: Duration = Duration::from_secs(420);
/// 服务器的 SSH 指纹记在数据目录里：第一次连记下，之后变了就不连（防止连到冒充的服务器、把密码交出去）
const KNOWN_HOSTS_FILE: &str = "relay_deploy_known_hosts.json";

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum DeployAuth {
    Password { password: String },
    /// 私钥文件；不填路径时依次试 ~/.ssh/id_ed25519、id_ecdsa、id_rsa。passphrase 是私钥自己的密码
    Key {
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        passphrase: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
pub(crate) struct EasyDeployRequest {
    host: String,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    user: Option<String>,
    auth: DeployAuth,
    /// 自己的域名；不填就用免费的 IP 证书方案
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    name: Option<String>,
    /// 远程画面走这个中继时的最高码率（Mbps）
    #[serde(default)]
    max_screen_mbps: Option<u32>,
    /// 同时当牵线服务器（多占一个 UDP 7788）
    #[serde(default)]
    with_rendezvous: bool,
    /// GitHub 下载加速前缀（国内服务器连不上 GitHub 时用）
    #[serde(default)]
    mirror: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    Connect,
    Check,
    Install,
    Verify,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StepState {
    Running,
    Done,
    Failed,
}

/// 实时送给界面的进度
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum DeployEvent {
    Step { step: Step, state: StepState },
    Log { line: String },
}

#[derive(Debug, Serialize)]
pub(crate) struct EasyDeployResult {
    share_link: String,
    entry: RelayEntry,
    /// 从这台电脑连上了、口令也通过了
    verified: bool,
    /// 装好了但没测通时的说明（多半是安全组没放行）
    warning: Option<String>,
}

struct Progress {
    events: Channel<DeployEvent>,
}

impl Progress {
    fn step(&self, step: Step, state: StepState) {
        let _ = self.events.send(DeployEvent::Step { step, state });
    }
    fn log(&self, line: impl Into<String>) {
        let _ = self.events.send(DeployEvent::Log { line: line.into() });
    }
}

// ---------- SSH ----------

struct HostKeyCheck {
    /// 之前记下的指纹；None 表示第一次连
    expected: Option<String>,
    seen: Arc<Mutex<Option<String>>>,
}

impl client::Handler for HostKeyCheck {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let fp = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        *self.seen.lock().unwrap() = Some(fp.clone());
        Ok(self.expected.as_ref().is_none_or(|want| *want == fp))
    }
}

fn load_known_hosts(file: &Path) -> std::collections::BTreeMap<String, String> {
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn remember_host(file: &Path, key: &str, fp: &str) {
    let mut map = load_known_hosts(file);
    map.insert(key.to_string(), fp.to_string());
    if let Ok(bytes) = serde_json::to_vec_pretty(&map) {
        let _ = p2pcli_core::store::write_private(file, &bytes);
    }
}

fn default_key_paths() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    home.map(|h| ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|n| h.join(".ssh").join(n)).collect())
        .unwrap_or_default()
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}

async fn ssh_login(
    known_hosts: &Path,
    host: &str,
    port: u16,
    user: &str,
    auth: &DeployAuth,
    progress: &Progress,
) -> Result<client::Handle<HostKeyCheck>, String> {
    let host_key = format!("{host}:{port}");
    let expected = load_known_hosts(known_hosts).get(&host_key).cloned();
    let seen = Arc::new(Mutex::new(None));
    let handler = HostKeyCheck { expected: expected.clone(), seen: seen.clone() };
    let config = Arc::new(client::Config {
        inactivity_timeout: Some(Duration::from_secs(120)),
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 4,
        ..Default::default()
    });
    let connect = client::connect(config, (host, port), handler);
    let mut session = match tokio::time::timeout(Duration::from_secs(20), connect).await {
        Err(_) => return Err(format!("连不上服务器 {host} 的 SSH（端口 {port}）：20 秒没有响应。检查 IP 是否填对、服务器是否开机，以及服务商后台有没有放行 TCP {port}。")),
        Ok(Err(russh::Error::UnknownKey)) => {
            let got = seen.lock().unwrap().clone().unwrap_or_default();
            return Err(format!(
                "服务器 {host} 的身份和上次连接时不一样（之前 {}，现在 {got}），为了安全已停止，没有发送密码。\
                 如果你重装过服务器系统，这是正常的：到数据目录删掉 {KNOWN_HOSTS_FILE} 里这台服务器的记录再试。",
                expected.unwrap_or_default()
            ));
        }
        Ok(Err(e)) => {
            let msg = e.to_string();
            return Err(if msg.contains("refused") || msg.contains("拒绝") {
                format!("服务器 {host} 拒绝了 SSH 连接（端口 {port}）。确认 SSH 端口是不是 {port}，或者服务器的 SSH 服务有没有开。")
            } else {
                format!("连不上服务器 {host} 的 SSH（端口 {port}）：{msg}")
            });
        }
        Ok(Ok(s)) => s,
    };
    let fingerprint = seen.lock().unwrap().clone();
    if let Some(fp) = fingerprint
        && expected.is_none()
    {
        remember_host(known_hosts, &host_key, &fp);
        progress.log(format!("服务器指纹 {fp}（已记下，之后变了会提醒）"));
    }

    let ok = match auth {
        DeployAuth::Password { password } => {
            if password.is_empty() {
                return Err("请填写服务器的登录密码".into());
            }
            session
                .authenticate_password(user, password.clone())
                .await
                .map_err(|e| format!("登录失败：{e}"))?
                .success()
        }
        DeployAuth::Key { path, passphrase } => {
            let candidates = match path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(p) => vec![expand_home(p)],
                None => default_key_paths().into_iter().filter(|p| p.is_file()).collect(),
            };
            if candidates.is_empty() {
                return Err("这台电脑上没找到 SSH 私钥（~/.ssh/id_ed25519、id_ecdsa、id_rsa）。在高级选项里填私钥路径，或者改用密码登录。".into());
            }
            let pass = passphrase.as_deref().filter(|s| !s.is_empty());
            let mut ok = false;
            let mut last_err = String::new();
            for file in candidates {
                let key = match russh::keys::load_secret_key(&file, pass) {
                    Ok(k) => k,
                    Err(e) => {
                        last_err = if pass.is_none() && e.to_string().to_lowercase().contains("encrypted") {
                            format!("私钥 {} 有密码，在高级选项里填上私钥密码", file.display())
                        } else {
                            format!("读不了私钥 {}：{e}", file.display())
                        };
                        continue;
                    }
                };
                let hash = session.best_supported_rsa_hash().await.ok().flatten().flatten();
                let res = session
                    .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                    .await
                    .map_err(|e| format!("登录失败：{e}"))?;
                if res.success() {
                    ok = true;
                    break;
                }
                last_err = format!("服务器不认这把私钥（{}）", file.display());
            }
            if !ok && !last_err.is_empty() {
                return Err(last_err);
            }
            ok
        }
    };
    if !ok {
        return Err(match auth {
            DeployAuth::Password { .. } => format!("用户名或密码不对（用户 {user}）。有的服务商默认不让 root 用密码登录，可以在服务商后台重置密码或改用密钥登录。"),
            DeployAuth::Key { .. } => format!("服务器不认这台电脑的私钥（用户 {user}），改用密码登录试试。"),
        });
    }
    Ok(session)
}

struct ExecOutput {
    code: Option<u32>,
    text: String,
}

/// 在服务器上跑一条命令；stdin 给了就写进去再关掉。每行输出都送给 on_line
async fn ssh_exec(
    session: &client::Handle<HostKeyCheck>,
    command: &str,
    stdin: Option<String>,
    mut on_line: impl FnMut(&str),
) -> Result<ExecOutput, String> {
    let mut channel = session.channel_open_session().await.map_err(|e| format!("打开 SSH 会话失败：{e}"))?;
    channel.exec(true, command).await.map_err(|e| format!("在服务器上执行命令失败：{e}"))?;
    if let Some(input) = stdin {
        let _ = channel.data_bytes(input.into_bytes()).await;
    }
    let _ = channel.eof().await;
    let mut text = String::new();
    let mut pending = String::new();
    let mut code = None;
    while let Some(msg) = channel.wait().await {
        match msg {
            ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                pending.push_str(&String::from_utf8_lossy(&data));
                while let Some(pos) = pending.find('\n') {
                    let line: String = pending.drain(..=pos).collect();
                    let line = line.trim_end_matches(['\r', '\n']);
                    on_line(line);
                    text.push_str(line);
                    text.push('\n');
                }
            }
            ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
            _ => {}
        }
    }
    if !pending.is_empty() {
        on_line(&pending);
        text.push_str(&pending);
    }
    Ok(ExecOutput { code, text })
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn clean_arg(label: &str, value: &str) -> Result<String, String> {
    let v = value.trim();
    if v.is_empty() || v.chars().any(char::is_control) {
        return Err(format!("{label}格式不对"));
    }
    Ok(v.to_string())
}

/// 二维码那几行（全是方块字符）不进日志
fn is_qr_line(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.chars().all(|c| matches!(c, '█' | '▀' | '▄' | ' '))
}

// ---------- 域名、端口 ----------

/// Cloudflare 代理（橙色小云朵）的 IPv4 段：解析到这些说明开着代理，中继要关掉代理才能用
fn is_cloudflare_ip(ip: IpAddr) -> bool {
    const RANGES: &[(u32, u8)] = &[
        (0xAD_F5_30_00, 20), // 173.245.48.0/20
        (0x67_15_F4_00, 22), // 103.21.244.0/22
        (0x67_16_C8_00, 22), // 103.22.200.0/22
        (0x67_1F_04_00, 22), // 103.31.4.0/22
        (0x8D_65_40_00, 18), // 141.101.64.0/18
        (0x6C_A2_C0_00, 18), // 108.162.192.0/18
        (0xBE_5D_F0_00, 20), // 190.93.240.0/20
        (0xBC_72_60_00, 20), // 188.114.96.0/20
        (0xC5_EA_F0_00, 22), // 197.234.240.0/22
        (0xC6_29_80_00, 17), // 198.41.128.0/17
        (0xA2_9E_00_00, 15), // 162.158.0.0/15
        (0x68_10_00_00, 13), // 104.16.0.0/13
        (0x68_18_00_00, 14), // 104.24.0.0/14
        (0xAC_40_00_00, 13), // 172.64.0.0/13
        (0x83_00_48_00, 22), // 131.0.72.0/22
    ];
    let IpAddr::V4(v4) = ip else { return false };
    let n = u32::from(v4);
    RANGES.iter().any(|&(base, bits)| n >> (32 - bits) == base >> (32 - bits))
}

async fn resolve(host: &str) -> Vec<IpAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return vec![ip];
    }
    match tokio::time::timeout(Duration::from_secs(8), tokio::net::lookup_host((host, 443))).await {
        Ok(Ok(addrs)) => {
            let mut ips: Vec<IpAddr> = addrs.map(|a| a.ip()).collect();
            ips.dedup();
            ips
        }
        _ => Vec::new(),
    }
}

fn normalize_domain(raw: &str) -> Result<String, String> {
    let d = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let d = d.strip_prefix("https://").or_else(|| d.strip_prefix("http://")).unwrap_or(&d);
    let d = d.split('/').next().unwrap_or("").to_string();
    let valid = d.contains('.')
        && d.len() <= 253
        && d.split('.').all(|l| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    if !valid {
        return Err(format!("域名「{}」格式不对，应该像 relay.example.com 这样", raw.trim()));
    }
    Ok(d)
}

/// 域名有没有解析到这台服务器
async fn check_domain(domain: &str, server_ips: &[IpAddr], server_public: Option<IpAddr>) -> Result<(), String> {
    let ips = resolve(domain).await;
    if ips.is_empty() {
        return Err(format!(
            "域名 {domain} 还没有解析。请到域名后台加一条 A 记录，把它指向服务器的 IP{}，生效后再部署（一般几分钟）。",
            server_public.map(|ip| format!(" {ip}")).unwrap_or_default()
        ));
    }
    let matches = ips.iter().any(|ip| server_ips.contains(ip) || Some(*ip) == server_public);
    if matches {
        return Ok(());
    }
    let shown = ips.iter().map(ToString::to_string).collect::<Vec<_>>().join("、");
    if ips.iter().any(|ip| is_cloudflare_ip(*ip)) {
        return Err(format!(
            "域名 {domain} 开着 Cloudflare 代理（解析到 {shown}）。中继要直连服务器：到 Cloudflare 后台把这条记录的代理关掉（橙色小云朵点成灰色），等一两分钟再部署。"
        ));
    }
    Err(format!(
        "域名 {domain} 现在解析到 {shown}，不是这台服务器{}。请到域名后台把它改成指向服务器的 IP，生效后再部署。",
        server_public.map(|ip| format!("（{ip}）")).unwrap_or_default()
    ))
}

/// 服务器上的基本情况：是不是 root、能不能用 systemd、下载工具、80/443 被谁占着、公网 IP
const CHECK_SCRIPT: &str = r#"
echo "uid=$(id -u)"
echo "os=$(uname -s)"
echo "arch=$(uname -m)"
if command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ]; then echo systemd=1; else echo systemd=0; fi
if command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1; then echo dl=1; else echo dl=0; fi
if [ "$(id -u)" -ne 0 ]; then
  if command -v sudo >/dev/null 2>&1; then
    if sudo -n true >/dev/null 2>&1; then echo sudo=nopass; else echo sudo=pass; fi
  else echo sudo=none; fi
fi
if command -v ss >/dev/null 2>&1; then
  for p in 80 443; do
    who=$(ss -ltnpH "sport = :$p" 2>/dev/null | grep -o 'users:(("[^"]*"' | head -n1 | sed 's/users:(("//;s/"//')
    [ -z "$who" ] && ss -ltnH "sport = :$p" 2>/dev/null | grep -q . && who=unknown
    echo "port$p=$who"
  done
fi
ip=$( (curl -4 -fsS -m 5 https://api.ipify.org || wget -4 -qO- -T 5 https://api.ipify.org) 2>/dev/null )
echo "public_ip=$ip"
"#;

fn kv<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('='))).map(str::trim)
}

// ---------- 主流程 ----------

#[tauri::command]
pub(crate) async fn relay_easy_deploy(
    state: State<'_, AppState>,
    req: EasyDeployRequest,
    events: Channel<DeployEvent>,
) -> Result<EasyDeployResult, String> {
    let progress = Progress { events };
    let mut current = Step::Connect;
    let res = run(&state, &req, &progress, &mut current).await;
    if let Err(e) = &res {
        progress.step(current, StepState::Failed);
        progress.log(e.clone());
    }
    res
}

async fn run(state: &AppState, req: &EasyDeployRequest, progress: &Progress, current: &mut Step) -> Result<EasyDeployResult, String> {
    let host = clean_arg("服务器地址", &req.host)?;
    if host.starts_with('-') || host.chars().any(char::is_whitespace) {
        return Err("服务器地址格式不对，填 IP（比如 1.2.3.4）或服务器的域名".into());
    }
    let port = req.port.filter(|&p| p > 0).unwrap_or(22);
    let user = req.user.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("root").to_string();
    if user.starts_with('-') || user.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("用户名格式不对".into());
    }
    let domain = req.domain.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(normalize_domain).transpose()?;

    // 1. 连接服务器
    *current = Step::Connect;
    progress.step(Step::Connect, StepState::Running);
    progress.log(format!("正在连接 {user}@{host}:{port}…"));
    let session = ssh_login(&state.data_dir.join(KNOWN_HOSTS_FILE), &host, port, &user, &req.auth, progress).await?;
    progress.step(Step::Connect, StepState::Done);

    // 2. 检查服务器
    *current = Step::Check;
    progress.step(Step::Check, StepState::Running);
    let check = ssh_exec(&session, CHECK_SCRIPT, None, |_| {}).await?.text;
    if kv(&check, "os") != Some("Linux") {
        return Err("只支持 Linux 服务器（推荐 Ubuntu、Debian、CentOS）".into());
    }
    if kv(&check, "systemd") != Some("1") {
        return Err("服务器没有 systemd（常见于很老的系统或容器），装不了。换成 Ubuntu 20.04 以后、Debian 11 以后这类系统再试。".into());
    }
    if !matches!(kv(&check, "arch"), Some("x86_64" | "amd64" | "aarch64" | "arm64")) {
        return Err(format!("不支持这种服务器 CPU：{}，只支持 x86_64 和 ARM64", kv(&check, "arch").unwrap_or("?")));
    }
    if kv(&check, "dl") != Some("1") {
        return Err("服务器上没有 curl 也没有 wget，先装一个（Ubuntu/Debian：apt install -y curl；CentOS：yum install -y curl）".into());
    }
    let is_root = kv(&check, "uid") == Some("0");
    let sudo = kv(&check, "sudo").unwrap_or("");
    if !is_root {
        match sudo {
            "none" => return Err(format!("用户 {user} 不是 root，服务器上也没有 sudo。改用 root 登录。")),
            "pass" if !matches!(req.auth, DeployAuth::Password { .. }) => {
                return Err(format!("用户 {user} 用 sudo 要输密码，改用密码登录（软件会用这个密码执行 sudo）。"));
            }
            _ => {}
        }
    }
    let server_public = kv(&check, "public_ip").and_then(|s| s.parse::<IpAddr>().ok());
    if let Some(ip) = server_public {
        progress.log(format!("服务器公网 IP：{ip}"));
    }
    let busy = |p: u16| kv(&check, &format!("port{p}")).filter(|w| !w.is_empty() && *w != "p2pcli-server").map(str::to_string);
    if let Some(domain) = &domain {
        let server_ips = resolve(&host).await;
        check_domain(domain, &server_ips, server_public).await?;
        progress.log(format!("域名 {domain} 已解析到这台服务器"));
        for p in [443u16, 80] {
            if let Some(who) = busy(p) {
                let who = if who == "unknown" { "别的程序".to_string() } else { who };
                return Err(format!(
                    "服务器的 {p} 端口被 {who} 占着，用自己的域名时中继要用 80 和 443。先停掉它（比如 systemctl stop nginx），或者不填域名（会改用 8443 端口）。"
                ));
            }
        }
    } else if busy(443).is_some() {
        progress.log("443 端口已被占用，将改用 8443 端口和自签证书");
    }
    progress.step(Step::Check, StepState::Done);

    // 3. 安装并启动
    *current = Step::Install;
    progress.step(Step::Install, StepState::Running);
    let mut args: Vec<String> = vec![if req.with_rendezvous { "--with-relay" } else { "--relay-only" }.into()];
    match &domain {
        Some(d) => args.extend(["--relay-mode".into(), "domain".into(), "--relay-domain".into(), d.clone()]),
        None => args.extend(["--relay-mode".into(), "auto".into()]),
    }
    let name = match req.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => clean_arg("节点名称", n)?,
        None => domain.clone().unwrap_or_else(|| host.clone()),
    };
    args.extend(["--relay-name".into(), name]);
    if let Some(m) = req.max_screen_mbps.filter(|&m| m > 0) {
        args.extend(["--relay-max-screen-mbps".into(), m.to_string()]);
    }
    let mut script_url = INSTALL_SH_URL.to_string();
    if let Some(prefix) = req.mirror.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let p = clean_arg("下载加速前缀", prefix)?;
        script_url = format!("{p}{INSTALL_SH_URL}");
        args.extend(["--mirror".into(), p]);
    }
    let runner = if is_root {
        Runner::Root
    } else if sudo == "nopass" {
        Runner::SudoNoPassword
    } else {
        Runner::SudoPassword
    };
    let command = install_command(&script_url, &args, runner);
    // sudo 要密码时从 stdin 给（不进命令行、不留在服务器上）
    let stdin = match (&req.auth, is_root, sudo) {
        (DeployAuth::Password { password }, false, "pass") => Some(format!("{password}\n")),
        _ => None,
    };
    let output = tokio::time::timeout(
        INSTALL_TIMEOUT,
        ssh_exec(&session, &command, stdin, |line| {
            if !is_qr_line(line) && !line.trim().is_empty() {
                progress.log(line);
            }
        }),
    )
    .await
    .map_err(|_| "安装超过 7 分钟还没完成，多半是服务器下载太慢。国内服务器在高级选项里填下载加速前缀再试。".to_string())??;
    let _ = session.disconnect(russh::Disconnect::ByApplication, "", "").await;

    if output.code != Some(0) {
        let text = &output.text;
        let hint = if text.contains("incorrect password") || text.contains("密码不正确") {
            format!("sudo 不认这个密码（用户 {user}）")
        } else if text.contains("连不上 api.github.com") || text.contains("下载失败") || output.code == Some(90) {
            "服务器连不上 GitHub，下载不了程序。国内服务器在高级选项里填下载加速前缀再试。".into()
        } else if let Some(line) = text.lines().rev().map(str::trim).find(|l| l.starts_with("错误") || l.contains("失败") || l.contains("不支持")) {
            line.to_string()
        } else {
            format!("安装脚本出错退出（退出码 {}），详细日志见下方", output.code.map_or("?".into(), |c| c.to_string()))
        };
        return Err(hint);
    }
    let share_link = output
        .text
        .lines()
        .find_map(|l| l.trim().strip_prefix("RELAY_SHARE_LINK=").map(|s| s.trim().to_string()))
        .or_else(|| extract_relay_link(&output.text).map(str::to_string))
        .ok_or("装好了，但没拿到中继口令。到服务器上运行 journalctl -u p2pcli-server -n 80 找 p2pcli://relay 开头的口令，手动导入。")?;
    let entry = parse_relay_link(&share_link).map_err(|e| format!("中继口令解析失败：{e:#}"))?;
    progress.step(Step::Install, StepState::Done);

    // 4. 从这台电脑测一测（自动申请证书要一点时间，失败就多等等再试）
    *current = Step::Verify;
    progress.step(Step::Verify, StepState::Running);
    let pool = RelayPoolConfig { include_official: false, entries: vec![entry.clone()], ..Default::default() };
    let node = state.node();
    let deadline = tokio::time::Instant::now() + VERIFY_WINDOW;
    let mut last_error = None;
    let verified = loop {
        let probe = node.probe_relays(Some(&pool)).await.into_iter().find(|p| !p.official);
        match probe {
            Some(p) if p.online && p.auth_ok != Some(false) => {
                progress.log(match p.rtt_ms {
                    Some(ms) => format!("从这台电脑连上了，延迟 {ms} 毫秒"),
                    None => "从这台电脑连上了".to_string(),
                });
                break true;
            }
            Some(p) if p.auth_ok == Some(false) => {
                last_error = Some("中继口令没通过验证".to_string());
                break false;
            }
            Some(p) => last_error = p.error,
            None => {}
        }
        if tokio::time::Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    };

    let warning = (!verified).then(|| {
        let ports = ports_hint(&entry, req.with_rendezvous);
        let detail = last_error.map(|e| format!("（{e}）")).unwrap_or_default();
        format!(
            "服务器上已经装好并在运行，但从这台电脑连不上{detail}。多半是服务商后台的安全组 / 防火墙没放行端口：请放行 {ports}。放行后不用重装，中继列表里点「测速刷新」看看。"
        )
    });
    progress.step(Step::Verify, if verified { StepState::Done } else { StepState::Failed });
    Ok(EasyDeployResult { share_link, entry, verified, warning })
}

#[derive(Clone, Copy)]
enum Runner {
    Root,
    SudoNoPassword,
    /// sudo 要密码：密码从 stdin 给（不进命令行、不留在服务器上）
    SudoPassword,
}

/// 下载安装脚本到临时文件再执行（不用管道，sudo 才能从 stdin 读密码）
fn install_command(script_url: &str, args: &[String], runner: Runner) -> String {
    let args = args.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" ");
    let runner = match runner {
        Runner::Root => "bash",
        Runner::SudoNoPassword => "sudo -n bash",
        Runner::SudoPassword => "sudo -S -p '' bash",
    };
    format!(
        "set -e; tmp=$(mktemp); trap 'rm -f \"$tmp\"' EXIT; \
         if command -v curl >/dev/null 2>&1; then curl -fsSL {url} -o \"$tmp\"; else wget -qO \"$tmp\" {url}; fi \
         || {{ echo '下载安装脚本失败：服务器连不上 GitHub。国内服务器在高级选项里填下载加速前缀。' >&2; exit 90; }}; \
         {runner} \"$tmp\" {args}",
        url = shell_quote(script_url),
    )
}

/// 安全组要放行哪些端口，按装出来的中继地址说
fn ports_hint(entry: &RelayEntry, with_rendezvous: bool) -> String {
    // https://host[:port][/...]
    let authority = entry.url.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("");
    let https = authority.rsplit_once(':').and_then(|(_, p)| p.parse::<u16>().ok()).unwrap_or(443);
    let mut parts = vec![format!("TCP {https}")];
    if https == 443 {
        parts.push("TCP 80".into());
    }
    parts.push(format!("UDP {}", entry.quic_port.unwrap_or(7842)));
    if with_rendezvous {
        parts.push("UDP 7788".into());
    }
    parts.join("、")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn cloudflare_ranges_match() {
        assert!(is_cloudflare_ip("104.21.32.1".parse().unwrap()));
        assert!(is_cloudflare_ip("172.67.1.1".parse().unwrap()));
        assert!(is_cloudflare_ip("162.159.0.1".parse().unwrap()));
        assert!(!is_cloudflare_ip("103.234.62.49".parse().unwrap()));
        assert!(!is_cloudflare_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }

    #[test]
    fn domain_is_normalized() {
        assert_eq!(normalize_domain(" https://Relay.Example.com/ ").unwrap(), "relay.example.com");
        assert_eq!(normalize_domain("zjlink.p2pcli.cn.").unwrap(), "zjlink.p2pcli.cn");
        assert!(normalize_domain("localhost").is_err());
        assert!(normalize_domain("bad domain.com").is_err());
    }

    #[test]
    fn check_output_is_parsed() {
        let out = "uid=0\nos=Linux\nport80=\nport443=nginx\npublic_ip=1.2.3.4\n";
        assert_eq!(kv(out, "uid"), Some("0"));
        assert_eq!(kv(out, "port80"), Some(""));
        assert_eq!(kv(out, "port443"), Some("nginx"));
        assert_eq!(kv(out, "public_ip"), Some("1.2.3.4"));
        assert_eq!(kv(out, "sudo"), None);
    }

    /// 拿真服务器试登录和检查：DEPLOY_TEST_HOST、DEPLOY_TEST_PASSWORD（可选 DEPLOY_TEST_USER）。不装任何东西
    #[tokio::test]
    #[ignore]
    async fn real_server_login_and_check() {
        let host = std::env::var("DEPLOY_TEST_HOST").expect("DEPLOY_TEST_HOST");
        let password = std::env::var("DEPLOY_TEST_PASSWORD").expect("DEPLOY_TEST_PASSWORD");
        let user = std::env::var("DEPLOY_TEST_USER").unwrap_or_else(|_| "root".into());
        let dir = std::env::temp_dir().join(format!("p2pcli-deploy-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let known = dir.join(KNOWN_HOSTS_FILE);
        let (tx, _rx) = std::sync::mpsc::channel::<()>();
        let progress = Progress { events: Channel::new(move |_| { let _ = tx.send(()); Ok(()) }) };
        let session = ssh_login(&known, &host, 22, &user, &DeployAuth::Password { password: password.clone() }, &progress).await.unwrap();
        let out = ssh_exec(&session, CHECK_SCRIPT, None, |_| {}).await.unwrap();
        println!("{}", out.text);
        assert_eq!(out.code, Some(0));
        assert_eq!(kv(&out.text, "os"), Some("Linux"));
        assert_eq!(kv(&out.text, "systemd"), Some("1"));
        // 指纹记下了；第二次用同一个文件还能连
        assert!(load_known_hosts(&known).contains_key(&format!("{host}:22")));
        ssh_login(&known, &host, 22, &user, &DeployAuth::Password { password }, &progress).await.unwrap();
        // 密码错了要说清楚
        let bad = ssh_login(&known, &host, 22, &user, &DeployAuth::Password { password: "wrong-password".into() }, &progress).await;
        assert!(bad.err().unwrap().contains("用户名或密码不对"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 在真服务器上按 zjlink 现在的参数重装一次（口令存在服务器上，重装不变），看安装命令拼得对不对、能拿到口令
    #[tokio::test]
    #[ignore]
    async fn real_server_reinstall() {
        let host = std::env::var("DEPLOY_TEST_HOST").expect("DEPLOY_TEST_HOST");
        let password = std::env::var("DEPLOY_TEST_PASSWORD").expect("DEPLOY_TEST_PASSWORD");
        let known = std::env::temp_dir().join(format!("p2pcli-deploy-test-{}.json", std::process::id()));
        let progress = Progress { events: Channel::new(|_| Ok(())) };
        let session = ssh_login(&known, &host, 22, "root", &DeployAuth::Password { password }, &progress).await.unwrap();
        let args: Vec<String> = ["--relay-only", "--relay-mode", "domain", "--relay-domain", "zjlink.p2pcli.cn", "--relay-name", "zjlink"]
            .iter().map(|s| s.to_string()).collect();
        let cmd = install_command(INSTALL_SH_URL, &args, Runner::Root);
        let out = ssh_exec(&session, &cmd, None, |l| if !is_qr_line(l) { println!("{l}") }).await.unwrap();
        assert_eq!(out.code, Some(0));
        let link = out.text.lines().find_map(|l| l.trim().strip_prefix("RELAY_SHARE_LINK=")).expect("share link");
        let entry = parse_relay_link(link).unwrap();
        assert_eq!(entry.url.trim_end_matches('/'), "https://zjlink.p2pcli.cn");
        assert_eq!(ports_hint(&entry, false), "TCP 443、TCP 80、UDP 7842");
        let _ = std::fs::remove_file(&known);
    }

    /// 真域名：解析到服务器的通过，开着 Cloudflare 代理的要提示关掉
    #[tokio::test]
    #[ignore]
    async fn real_domain_checks() {
        let server: IpAddr = "103.234.62.49".parse().unwrap();
        check_domain("zjlink.p2pcli.cn", &[server], Some(server)).await.unwrap();
        let err = check_domain("www.p2pcli.cn", &[server], Some(server)).await.unwrap_err();
        println!("{err}");
        assert!(err.contains("Cloudflare"));
        let err = check_domain("not-exist-zz9.p2pcli.cn", &[server], Some(server)).await.unwrap_err();
        assert!(err.contains("还没有解析"));
    }

    #[test]
    fn qr_lines_are_skipped() {
        assert!(is_qr_line("  █▀▀▀▀▀█ ▄ █▀▀▀▀▀█"));
        assert!(!is_qr_line("RELAY_SHARE_LINK=p2pcli://relay?url=x"));
        assert!(!is_qr_line(""));
    }
}
