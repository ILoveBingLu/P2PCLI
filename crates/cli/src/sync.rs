//! 外置加密同步与自托管二次验证命令行：`p2pcli sync ...`
//! 支持 `--json` 机器解析；运行中的 GUI / 无头守护进程存在时自动经控制口热操作。

use std::io::{IsTerminal, Read};
use std::path::Path;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use p2pcli_core::control::{self, Reply, Request};
use p2pcli_core::external_sync::backends::{
    BackendConfig, FolderConfig, GithubConfig, S3Config, WebDavConfig,
};
use p2pcli_core::external_sync::keyring::BackendSecrets;
use p2pcli_core::external_sync::{
    ExternalSyncService, SyncRole, SyncRpcRequest, SyncRpcResponse, SyncStatusView,
    TwoFaSetupOutput,
};

use crate::runtime;

#[derive(Args)]
pub struct SyncArgs {
    #[command(subcommand)]
    pub cmd: SyncCmd,
}

#[derive(Subcommand)]
pub enum SyncCmd {
    /// 初始化本机外置同步 Vault（Argon2id + XChaCha20-Poly1305）
    Init {
        /// 主口令（也可用 `--passphrase-stdin` 或环境变量 `P2PCLI_SYNC_PASSPHRASE`）
        #[arg(long)]
        passphrase: Option<String>,
        /// 从标准输入读取一行主口令
        #[arg(long)]
        passphrase_stdin: bool,
        /// 同时生成 RFC 6238 TOTP 二次验证密钥与 8 组一次性恢复码
        #[arg(long)]
        enable_totp: bool,
        /// 将衍生后的解锁密钥缓存在系统凭据区（Keychain / Credential Manager / Secret Service）
        #[arg(long)]
        remember_key: bool,
        /// 使用快速 Argon2id 参数（仅建议用于自动化测试）
        #[arg(long, hide = true)]
        fast_kdf: bool,
    },
    /// 解锁已有 Vault
    Unlock {
        #[arg(long)]
        passphrase: Option<String>,
        #[arg(long)]
        passphrase_stdin: bool,
        #[arg(long)]
        remember_key: bool,
    },
    /// 锁定 Vault 并从内存擦除主密钥
    Lock,
    /// 配置、测试或清除外置纯凭证存储后端
    Backend {
        #[command(subcommand)]
        cmd: BackendCmd,
    },
    /// 设置本机在多设备同步网络中的角色（anchor / peer / off）
    Role {
        #[command(subcommand)]
        cmd: RoleCmd,
    },
    /// 管理允许接收/推送 P2P 加密分发的设备白名单
    Peers {
        #[command(subcommand)]
        cmd: PeersCmd,
    },
    /// 打包、签章并加密推送最新拓扑与备注增量
    Push,
    /// 从外置存储（Anchor）或指定 P2P 锚点/成员拉取加密增量并合并应用
    Pull {
        /// 可选：指定从哪台已配对信任设备（Anchor 或 Peer）经 P2P 拉取
        #[arg(long)]
        from: Option<String>,
    },
    /// 经 P2P 加密通道向白名单内在线设备分发加密增量与撤销纪元
    Distribute {
        /// 可选：仅分发给指定设备
        #[arg(long)]
        target: Option<String>,
    },
    /// 查看当前同步角色、Vault 锁定/2FA 状态、后端配置与白名单概览
    Status,
    /// 自托管二次验证（TOTP 配置、P2P SAS 请求/核准、验证与设备撤销）
    #[command(name = "2fa")]
    TwoFa {
        #[command(subcommand)]
        cmd: TwoFaCmd,
    },
    /// 使用一次性离线恢复码在灾难恢复时解锁并接管 Vault
    Recovery {
        #[command(subcommand)]
        cmd: RecoveryCmd,
    },
    /// 向外置同步白名单中的落后子设备推送版本更新通知（AME-2010）
    NotifyVersion {
        /// 可选：仅推送给指定白名单成员（不填则推送全部落后成员）
        #[arg(long)]
        target: Option<String>,
        /// 可选：附带一句话更新说明
        #[arg(long)]
        message: Option<String>,
        /// 强制重新提醒已忽略过该版本的设备
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
pub enum BackendCmd {
    /// 配置外置存储后端
    Configure {
        #[command(subcommand)]
        kind: BackendConfigureCmd,
    },
    /// 验证当前配置的读写权限与条件锁
    Test,
    /// 清除本机保存的外置存储配置与凭据
    Clear,
}

#[derive(Subcommand)]
pub enum BackendConfigureCmd {
    /// 配置 S3 兼容对象存储（Cloudflare R2 / Backblaze B2 / AWS S3 / MinIO / 阿里云 OSS / 腾讯云 COS）
    S3 {
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        bucket: String,
        #[arg(long, default_value = "auto")]
        region: String,
        #[arg(long, default_value = "p2pcli-vault")]
        prefix: String,
        #[arg(long)]
        access_key: String,
        /// SecretKey（也可用 `--secret-key-stdin` 或环境变量 `P2PCLI_SYNC_SECRET_KEY`）
        #[arg(long)]
        secret_key: Option<String>,
        #[arg(long)]
        secret_key_stdin: bool,
        #[arg(long)]
        session_token: Option<String>,
        #[arg(long, default_value_t = true)]
        path_style: bool,
        /// 无系统 Keyring 时允许用本机加密文件 `secrets.enc` 持久化凭据
        #[arg(long)]
        allow_encrypted_cache: bool,
    },
    /// 配置 Git / GitHub 私有仓库（Fine-grained PAT 或 Deploy Key）
    Github {
        #[arg(long)]
        repo: String,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long, default_value = "p2pcli-vault")]
        prefix: String,
        /// Fine-grained PAT（也可用 `--pat-stdin` 或环境变量 `P2PCLI_SYNC_PAT`）
        #[arg(long)]
        pat: Option<String>,
        #[arg(long)]
        pat_stdin: bool,
        /// Deploy Key SSH 私钥路径
        #[arg(long)]
        deploy_key: Option<String>,
        #[arg(long, default_value = "https://api.github.com")]
        api_base: String,
        #[arg(long)]
        allow_encrypted_cache: bool,
    },
    /// 配置 WebDAV（默认强制 HTTPS；仅限局域网私有 IP 可显式允许 HTTP）
    Webdav {
        #[arg(long)]
        url: String,
        #[arg(long, default_value = "p2pcli-vault")]
        prefix: String,
        #[arg(long)]
        username: Option<String>,
        /// 应用专用密码（也可用 `--password-stdin` 或环境变量 `P2PCLI_SYNC_WEBDAV_PASSWORD`）
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        password_stdin: bool,
        #[arg(long)]
        bearer_token: Option<String>,
        /// 明确允许局域网私有 IP / 本机回环明文 HTTP（存在明文风险警告）
        #[arg(long)]
        allow_insecure_lan_http: bool,
        #[arg(long)]
        allow_encrypted_cache: bool,
    },
    /// 配置本地同步文件夹（Google Drive Desktop / iCloud Drive / OneDrive / Syncthing）
    Folder {
        #[arg(long)]
        path: String,
    },
}

#[derive(Subcommand)]
pub enum RoleCmd {
    /// 设置同步角色：anchor（锚点机，接外置存储并向 Peer 分发）、peer（纯 P2P 成员）或 off（排除）
    Set {
        role: SyncRoleArg,
        /// Peer 模式下可指定默认锚点设备（设备名、设备码或公钥）
        #[arg(long)]
        anchor: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum SyncRoleArg {
    Anchor,
    Peer,
    Off,
}

impl From<SyncRoleArg> for SyncRole {
    fn from(v: SyncRoleArg) -> Self {
        match v {
            SyncRoleArg::Anchor => SyncRole::Anchor,
            SyncRoleArg::Peer => SyncRole::Peer,
            SyncRoleArg::Off => SyncRole::Off,
        }
    }
}

#[derive(Subcommand)]
pub enum PeersCmd {
    /// 列出已配对/受信设备及 P2P 同步白名单、2FA 授权状态
    List,
    /// 将指定设备加入 P2P 同步分发白名单
    Allow { device: String },
    /// 将指定设备移出 P2P 同步分发白名单
    Disallow { device: String },
    /// 设置新设备通过 2FA 后是否自动加入 P2P 同步白名单（on / off）
    AutoAllow { state: String },
}

#[derive(Subcommand)]
pub enum TwoFaCmd {
    /// 为当前 Vault 生成/重置 RFC 6238 TOTP 密钥、二维码与 8 组一次性恢复码
    Setup {
        #[arg(long)]
        regenerate_recovery: bool,
    },
    /// 新设备向在线受信设备发起 P2P 6 位短验证码（SAS）入网申请
    Request {
        /// 目标在线受信/锚点设备
        peer: String,
    },
    /// 轮询自己先前发起的 SAS 入网申请是否已获批
    Poll {
        peer: String,
        request_id: String,
    },
    /// 查看本机收到的待核准 P2P SAS 入网请求
    Pending,
    /// 核准（或通过 `--reject` 拒绝）指定 SAS 入网请求，签发 Ed25519 入网证书
    Approve {
        /// 请求 ID、设备名或公钥前缀
        request_or_device: String,
        #[arg(long)]
        reject: bool,
    },
    /// 在本机输入当期 6 位 TOTP 验证码完成二次验证
    Verify { code: String },
    /// 撤销（踢除）一台设备并提升 revocation_epoch，立即从信任名单与白名单排除
    Revoke {
        device: String,
        #[arg(long)]
        reason: Option<String>,
    },
}

#[derive(Subcommand)]
pub enum RecoveryCmd {
    /// 使用一次性恢复码完成 2FA 校验并接管 Vault
    Verify { code: String },
}

fn read_secret_value(
    flag: Option<String>,
    from_stdin: bool,
    env_key: &str,
    prompt_label: &str,
    required: bool,
) -> Result<Option<String>> {
    if from_stdin {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .with_context(|| format!("从标准输入读取 {prompt_label} 失败"))?;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]).to_string();
        if trimmed.is_empty() && required {
            bail!("标准输入未提供 {prompt_label}");
        }
        return Ok((!trimmed.is_empty()).then_some(trimmed));
    }
    if let Some(val) = flag {
        return Ok((!val.is_empty()).then_some(val));
    }
    if let Ok(env) = std::env::var(env_key)
        && !env.is_empty()
    {
        return Ok(Some(env));
    }
    if required {
        if std::io::stdin().is_terminal() {
            bail!("请通过对应命令行参数、`--*-stdin` 或环境变量 `{env_key}` 提供{prompt_label}");
        }
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .with_context(|| format!("读取 {prompt_label} 失败"))?;
        let trimmed = buf.trim_end_matches(&['\r', '\n'][..]).to_string();
        if trimmed.is_empty() {
            bail!("未提供{prompt_label}");
        }
        return Ok(Some(trimmed));
    }
    Ok(None)
}

fn needs_p2p_node(req: &SyncRpcRequest) -> bool {
    matches!(
        req,
        SyncRpcRequest::Distribute { .. }
            | SyncRpcRequest::RequestSas { .. }
            | SyncRpcRequest::PollSas { .. }
            | SyncRpcRequest::Pull {
                peer_target: Some(_)
            }
    )
}

async fn execute_rpc(dir: &Path, req: SyncRpcRequest) -> Result<SyncRpcResponse> {
    let use_ipc = control::is_running(dir).await && !runtime::standalone_forced();
    if use_ipc || needs_p2p_node(&req) {
        return runtime::ask(dir, Request::SyncCommand { request: req }, |reply| match reply {
            Reply::SyncResult { response } => Some(response),
            _ => None,
        })
        .await;
    }

    let svc = ExternalSyncService::open_direct(dir);
    if matches!(
        req,
        SyncRpcRequest::Pull {
            peer_target: None
        }
    ) && svc.status().role == SyncRole::Peer
    {
        return runtime::ask(dir, Request::SyncCommand { request: req }, |reply| match reply {
            Reply::SyncResult { response } => Some(response),
            _ => None,
        })
        .await;
    }
    svc.handle_rpc(req).await
}

pub async fn run(dir: &Path, args: SyncArgs, json: bool) -> Result<()> {
    if let SyncCmd::NotifyVersion {
        target,
        message,
        force,
    } = args.cmd
    {
        return crate::update::run_notify(
            dir,
            target,
            true,
            p2pcli_core::version_sync::FleetNotifyScope::AnchorPeers,
            message,
            force,
            false,
            false,
            json,
        )
        .await;
    }
    let req = match args.cmd {
        SyncCmd::Init {
            passphrase,
            passphrase_stdin,
            enable_totp,
            remember_key,
            fast_kdf,
        } => {
            let pw = read_secret_value(
                passphrase,
                passphrase_stdin,
                "P2PCLI_SYNC_PASSPHRASE",
                "Vault 主口令",
                true,
            )?
            .unwrap();
            SyncRpcRequest::Init {
                passphrase: pw,
                enable_totp,
                fast_kdf,
                remember_unlock_key: remember_key,
            }
        }
        SyncCmd::Unlock {
            passphrase,
            passphrase_stdin,
            remember_key,
        } => {
            let pw = read_secret_value(
                passphrase,
                passphrase_stdin,
                "P2PCLI_SYNC_PASSPHRASE",
                "Vault 主口令",
                true,
            )?
            .unwrap();
            SyncRpcRequest::Unlock {
                passphrase: pw,
                remember_unlock_key: remember_key,
            }
        }
        SyncCmd::Lock => SyncRpcRequest::Lock,
        SyncCmd::Backend { cmd } => match cmd {
            BackendCmd::Configure { kind } => match kind {
                BackendConfigureCmd::S3 {
                    endpoint,
                    bucket,
                    region,
                    prefix,
                    access_key,
                    secret_key,
                    secret_key_stdin,
                    session_token,
                    path_style,
                    allow_encrypted_cache,
                } => {
                    let sk = read_secret_value(
                        secret_key,
                        secret_key_stdin,
                        "P2PCLI_SYNC_SECRET_KEY",
                        "S3 SecretKey",
                        true,
                    )?
                    .unwrap();
                    SyncRpcRequest::ConfigureBackend {
                        config: BackendConfig::S3(S3Config {
                            endpoint,
                            bucket,
                            region,
                            prefix,
                            path_style,
                        }),
                        secrets: BackendSecrets::S3 {
                            access_key_id: access_key,
                            secret_access_key: sk,
                            session_token,
                        },
                        allow_encrypted_cache,
                    }
                }
                BackendConfigureCmd::Github {
                    repo,
                    branch,
                    prefix,
                    pat,
                    pat_stdin,
                    deploy_key,
                    api_base,
                    allow_encrypted_cache,
                } => {
                    let pat_val = read_secret_value(
                        pat,
                        pat_stdin,
                        "P2PCLI_SYNC_PAT",
                        "GitHub Fine-grained PAT",
                        false,
                    )?;
                    SyncRpcRequest::ConfigureBackend {
                        config: BackendConfig::Github(GithubConfig {
                            repo_url: repo,
                            branch,
                            prefix,
                            api_base_url: api_base,
                        }),
                        secrets: BackendSecrets::Github {
                            pat: pat_val,
                            deploy_key_path: deploy_key,
                        },
                        allow_encrypted_cache,
                    }
                }
                BackendConfigureCmd::Webdav {
                    url,
                    prefix,
                    username,
                    password,
                    password_stdin,
                    bearer_token,
                    allow_insecure_lan_http,
                    allow_encrypted_cache,
                } => {
                    let pass_val = read_secret_value(
                        password,
                        password_stdin,
                        "P2PCLI_SYNC_WEBDAV_PASSWORD",
                        "WebDAV 密码",
                        false,
                    )?;
                    let token_val = bearer_token.or_else(|| {
                        std::env::var("P2PCLI_SYNC_BEARER_TOKEN")
                            .ok()
                            .filter(|s| !s.is_empty())
                    });
                    SyncRpcRequest::ConfigureBackend {
                        config: BackendConfig::WebDav(WebDavConfig {
                            base_url: url,
                            prefix,
                            allow_insecure_lan_http,
                        }),
                        secrets: BackendSecrets::WebDav {
                            username,
                            password: pass_val,
                            bearer_token: token_val,
                        },
                        allow_encrypted_cache,
                    }
                }
                BackendConfigureCmd::Folder { path } => SyncRpcRequest::ConfigureBackend {
                    config: BackendConfig::Folder(FolderConfig { path }),
                    secrets: BackendSecrets::None,
                    allow_encrypted_cache: false,
                },
            },
            BackendCmd::Test => SyncRpcRequest::TestBackend,
            BackendCmd::Clear => SyncRpcRequest::ClearBackend,
        },
        SyncCmd::Role { cmd } => match cmd {
            RoleCmd::Set { role, anchor } => SyncRpcRequest::SetRole {
                role: role.into(),
                anchor_endpoint_id: anchor,
            },
        },
        SyncCmd::Peers { cmd } => match cmd {
            PeersCmd::List => SyncRpcRequest::PeersList,
            PeersCmd::Allow { device } => SyncRpcRequest::PeerAllow {
                target: device,
                allow: true,
            },
            PeersCmd::Disallow { device } => SyncRpcRequest::PeerAllow {
                target: device,
                allow: false,
            },
            PeersCmd::AutoAllow { state } => {
                let enabled = match state.trim().to_ascii_lowercase().as_str() {
                    "on" | "true" | "1" | "yes" => true,
                    "off" | "false" | "0" | "no" => false,
                    other => bail!("无效开关值：{other}（请填 on 或 off）"),
                };
                SyncRpcRequest::SetAutoAllowEnrolled { enabled }
            }
        },
        SyncCmd::Push => SyncRpcRequest::Push,
        SyncCmd::Pull { from } => SyncRpcRequest::Pull { peer_target: from },
        SyncCmd::Distribute { target } => SyncRpcRequest::Distribute { target },
        SyncCmd::Status => SyncRpcRequest::Status,
        SyncCmd::TwoFa { cmd } => match cmd {
            TwoFaCmd::Setup {
                regenerate_recovery,
            } => SyncRpcRequest::Setup2fa {
                regenerate_recovery,
            },
            TwoFaCmd::Request { peer } => SyncRpcRequest::RequestSas { target: peer },
            TwoFaCmd::Poll { peer, request_id } => SyncRpcRequest::PollSas {
                target: peer,
                request_id,
            },
            TwoFaCmd::Pending => SyncRpcRequest::ListPendingSas,
            TwoFaCmd::Approve {
                request_or_device,
                reject,
            } => SyncRpcRequest::ApproveSas {
                request_id_or_device: request_or_device,
                approve: !reject,
            },
            TwoFaCmd::Verify { code } => SyncRpcRequest::Verify2fa { code },
            TwoFaCmd::Revoke { device, reason } => SyncRpcRequest::RevokeDevice {
                target: device,
                reason,
            },
        },
        SyncCmd::Recovery { cmd } => match cmd {
            RecoveryCmd::Verify { code } => SyncRpcRequest::VerifyRecovery { code },
        },
        SyncCmd::NotifyVersion { .. } => unreachable!(),
    };

    let resp = execute_rpc(dir, req).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&resp)?);
        return Ok(());
    }
    print_human_response(&resp);
    Ok(())
}

fn print_status(st: &SyncStatusView) {
    println!("外置加密同步模块：{}", if st.module_enabled { "已启用" } else { "未启用" });
    println!("同步角色：{}", st.role);
    println!(
        "Vault 状态：{} / {}（2FA：{}，TOTP：{}）",
        if st.vault_initialized {
            st.vault_id.as_deref().unwrap_or("已初始化")
        } else {
            "未初始化"
        },
        if st.vault_unlocked {
            "已解锁"
        } else if st.two_fa_pending {
            "待二次验证"
        } else {
            "已锁定"
        },
        if st.two_fa_enrolled { "已入网授权" } else { "未入网" },
        if st.totp_enabled { "已开启" } else { "未开启" }
    );
    if let (Some(ep), Some(fp)) = (&st.local_endpoint_id, &st.local_fingerprint) {
        println!("本机公钥：{ep}（指纹 {fp}）");
    }
    if let Some(backend) = &st.backend {
        println!(
            "外置后端：[{}] {}（凭证存放：{:?}，凭证就绪：{}）",
            backend.kind(),
            backend.display_target(),
            st.secret_store_kind,
            if st.backend_has_secrets { "是" } else { "否" }
        );
    } else {
        println!("外置后端：未配置（纯 P2P 成员模式无需配置）");
    }
    println!(
        "同步统计：local_seq={}，事件数={}，已授权设备={}，已撤销={}，revocation_epoch={}，P2P 白名单={} 台（新设备 2FA 后自动放行：{}）",
        st.local_seq,
        st.known_event_count,
        st.enrolled_count,
        st.revoked_count,
        st.revocation_epoch,
        st.allowed_peers_count,
        if st.auto_allow_enrolled_peers { "开" } else { "关" }
    );
}

fn print_two_fa_setup(setup: &TwoFaSetupOutput) {
    println!("Vault ID：{}", setup.vault_id);
    println!("TOTP 密钥（Base32）：{}", setup.totp_secret_b32);
    println!("otpauth URI：{}", setup.otpauth_uri);
    if let Ok(code) = qrcode::QrCode::new(setup.otpauth_uri.as_bytes()) {
        let rendered = code
            .render::<qrcode::render::unicode::Dense1x2>()
            .quiet_zone(true)
            .build();
        println!("请使用 1Password / Bitwarden / Google Authenticator 扫描：\n{rendered}");
    }
    println!("一次性离线恢复码（请妥善离线保存，每组仅可使用一次）：");
    for c in &setup.recovery_codes {
        println!("  - {c}");
    }
}

fn print_human_response(resp: &SyncRpcResponse) {
    match resp {
        SyncRpcResponse::Status { status } => print_status(status),
        SyncRpcResponse::Initialized {
            status,
            two_fa,
            warning,
        } => {
            println!("Vault 初始化完成。");
            if let Some(w) = warning {
                println!("提示：{w}");
            }
            print_status(status);
            if let Some(setup) = two_fa {
                print_two_fa_setup(setup);
            }
        }
        SyncRpcResponse::BackendConfigured {
            status,
            secret_store_kind,
            warning,
        } => {
            println!("外置存储配置已保存（凭证存储：{secret_store_kind:?}）。");
            if let Some(w) = warning {
                println!("提示：{w}");
            }
            print_status(status);
        }
        SyncRpcResponse::BackendTested { report } => {
            println!(
                "后端连通性测试通过：[{}] {}\n明细：{}（已有对象：{}）",
                report.backend, report.target, report.detail, report.object_count
            );
            if let Some(w) = &report.warning {
                println!("警告：{w}");
            }
        }
        SyncRpcResponse::Peers { peers } => {
            if peers.is_empty() {
                println!("暂无已知配对/受信设备。");
            } else {
                for p in peers {
                    println!(
                        "{}\t{}\t在线:{}\t白名单:{}\t2FA已授权:{}\t已撤销:{}\t{}",
                        p.name,
                        p.platform,
                        p.online,
                        p.allowed_for_p2p,
                        p.enrolled,
                        p.revoked,
                        p.endpoint_id
                    );
                }
            }
        }
        SyncRpcResponse::SyncReport { report, .. } => {
            println!(
                "{} 完成：上传 {} 份增量，下载 {} 份增量，应用最近设备 {} / 备注 {} / 受信 {} / 中继配置 {}，revocation_epoch={}",
                report.action,
                report.uploaded_events,
                report.downloaded_events,
                report.applied_recent,
                report.applied_remarks,
                report.applied_trust,
                report.applied_relays,
                report.revocation_epoch
            );
            if !report.rejected_events.is_empty() {
                println!("已拦截未授权或篡改事件：{}", report.rejected_events.join("; "));
            }
        }
        SyncRpcResponse::Distributed { results, .. } => {
            for r in results {
                if r.ok {
                    println!(
                        "✔ {} ({})：推送 {} 份，拉回 {} 份",
                        r.name, r.endpoint_id, r.pushed_events, r.pulled_events
                    );
                } else {
                    println!(
                        "✘ {} ({})：{}",
                        r.name,
                        r.endpoint_id,
                        r.error.as_deref().unwrap_or("失败")
                    );
                }
            }
        }
        SyncRpcResponse::TwoFaSetup { setup, .. } => print_two_fa_setup(setup),
        SyncRpcResponse::SasRequested { request } => {
            println!("已发送 P2P SAS 入网申请：{}", request.request_id);
            println!("6 位短验证码（SAS）：{}", request.sas_code);
            println!("本机指纹摘要：{}", request.local_fingerprint);
            println!(
                "请在对方在线设备上核对一致后执行：`p2pcli sync 2fa approve {}`，随后本机运行 `p2pcli sync 2fa poll {} {}`。",
                request.request_id, request.approver_endpoint_id, request.request_id
            );
        }
        SyncRpcResponse::SasPending { pending } => {
            if pending.is_empty() {
                println!("当前没有待核准的 SAS 入网申请。");
            } else {
                for rec in pending {
                    println!(
                        "{}\t状态:{:?}\tSAS:{}\t设备:{} ({})\t指纹:{}",
                        rec.request.request_id,
                        rec.state,
                        rec.sas_code,
                        rec.request.candidate_name,
                        rec.request.candidate_endpoint_id,
                        rec.candidate_fingerprint
                    );
                }
            }
        }
        SyncRpcResponse::SasApproved { cert, .. } => {
            println!(
                "已核准设备 {} 入网并签发证书 {}（方式：{:?}）",
                cert.subject_name, cert.cert_id, cert.method
            );
        }
        SyncRpcResponse::SasRejected { reason, .. } => {
            println!("{reason}");
        }
        SyncRpcResponse::SasPollResult {
            state,
            enrolled,
            ..
        } => {
            println!("SAS 申请状态：{state:?}（已授权入网：{enrolled}）");
        }
        SyncRpcResponse::Verified { cert, .. } => {
            println!(
                "二次验证通过，已签发本机入网证书 {}（方式：{:?}）",
                cert.cert_id, cert.method
            );
        }
        SyncRpcResponse::Revoked { revocation, status } => {
            println!(
                "已撤销设备 {}（revocation_epoch={}），已移出信任名单与 P2P 白名单。",
                revocation.revoked_endpoint_id, status.revocation_epoch
            );
        }
        SyncRpcResponse::Details {
            status,
            enrolled_certs,
            revocations,
            pending_sas,
        } => {
            print_status(status);
            println!(
                "明细：已授权证书 {} 条，撤销记录 {} 条，待审 SAS {} 条",
                enrolled_certs.len(),
                revocations.len(),
                pending_sas.len()
            );
        }
    }
}
