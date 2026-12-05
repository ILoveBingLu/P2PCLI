//! 多中继节点池、口令分享、桌面二维码图片识别与 SSH 一键部署的 Tauri 命令。

use p2pcli_core::relay::{RelayEntry, RelayPoolConfig, RelayProbeResult, build_relay_link, parse_relay_link};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::AppState;

#[derive(Debug, Deserialize)]
#[cfg_attr(mobile, allow(dead_code))]
pub(crate) struct SshDeployRequest {
    host: String,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    identity_file: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    domain: Option<String>,
    #[serde(default)]
    acme_email: Option<String>,
    #[serde(default)]
    https_port: Option<u16>,
    #[serde(default)]
    quic_port: Option<u16>,
    #[serde(default)]
    relay_name: Option<String>,
    #[serde(default)]
    max_conns: Option<u32>,
    #[serde(default)]
    max_screen_mbps: Option<u32>,
    #[serde(default)]
    mirror: Option<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(mobile, allow(dead_code))]
pub(crate) struct SshDeployResult {
    share_link: Option<String>,
    entry: Option<RelayEntry>,
    log: String,
}

#[tauri::command]
pub(crate) async fn relay_probe_pool(
    state: State<'_, AppState>,
    pool: Option<RelayPoolConfig>,
) -> Result<Vec<RelayProbeResult>, String> {
    if let Some(ref p) = pool {
        p.validate().map_err(|e| format!("{e:#}"))?;
    }
    let node = state.node();
    Ok(node.probe_relays(pool.as_ref()).await)
}

#[tauri::command]
pub(crate) fn relay_parse_link(text: String) -> Result<RelayEntry, String> {
    parse_relay_link(&text).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub(crate) fn relay_build_link(entry: RelayEntry) -> Result<String, String> {
    build_relay_link(&entry).map_err(|e| format!("{e:#}"))
}

#[cfg(desktop)]
fn decode_qr_from_bytes(bytes: &[u8]) -> Result<String, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("读取二维码图片失败：{e}"))?;
    let luma = img.to_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(luma);
    let grids = prepared.detect_grids();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                if let Some(link) = p2pcli_core::relay::extract_relay_link(trimmed) {
                    return Ok(link.to_string());
                }
                return Ok(trimmed.to_string());
            }
        }
    }
    Err("图片里没有识别到有效的二维码".into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn relay_decode_qr_bytes(bytes: Vec<u8>) -> Result<String, String> {
    tokio::task::spawn_blocking(move || decode_qr_from_bytes(&bytes))
        .await
        .map_err(|e| format!("解码任务出错：{e}"))?
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn relay_decode_qr_bytes(bytes: Vec<u8>) -> Result<String, String> {
    let _ = bytes;
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn relay_pick_qr_image(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;

    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("选择中继分享二维码图片")
        .add_filter("图片", &["png", "jpg", "jpeg", "webp", "bmp"])
        .pick_file(move |picked| {
            let _ = tx.send(picked);
        });
    let Some(picked) = rx.await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|e| format!("读取图片失败：{e}"))?;
    let decoded = tokio::task::spawn_blocking(move || decode_qr_from_bytes(&bytes))
        .await
        .map_err(|e| format!("解码任务出错：{e}"))??;
    Ok(Some(decoded))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn relay_pick_qr_image(app: AppHandle) -> Result<Option<String>, String> {
    let _ = app;
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(desktop)]
fn check_plain_arg(label: &str, value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} 不能为空"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(format!("{label} 不能包含控制字符"));
    }
    Ok(trimmed.to_string())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn relay_ssh_deploy(req: SshDeployRequest) -> Result<SshDeployResult, String> {
    use p2pcli_core::relay::extract_relay_link;
    use tokio::process::Command;

    let host = check_plain_arg("服务器地址", &req.host)?;
    if host.starts_with('-') || host.chars().any(char::is_whitespace) {
        return Err("服务器地址格式无效".into());
    }
    let user = req
        .user
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| check_plain_arg("SSH 用户名", s))
        .transpose()?;
    if user.as_deref().is_some_and(|u| u.starts_with('-') || u.chars().any(char::is_whitespace)) {
        return Err("SSH 用户名格式无效".into());
    }
    let target = match user {
        Some(u) => format!("{u}@{host}"),
        None => host,
    };

    let mode = req
        .mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto");
    if !matches!(mode, "auto" | "sslip" | "nip" | "domain" | "self-signed") {
        return Err(format!("不支持的 TLS 部署模式：{mode}"));
    }

    let mut script_args = vec!["--with-relay".to_string(), "--relay-mode".into(), mode.into()];
    if let Some(domain) = req.domain.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        script_args.push("--relay-domain".into());
        script_args.push(check_plain_arg("域名", domain)?);
    }
    if let Some(email) = req.acme_email.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        script_args.push("--relay-acme-email".into());
        script_args.push(check_plain_arg("联系邮箱", email)?);
    }
    if let Some(p) = req.https_port.filter(|&p| p > 0) {
        script_args.push("--relay-https-port".into());
        script_args.push(p.to_string());
    }
    if let Some(p) = req.quic_port {
        script_args.push("--relay-quic-port".into());
        script_args.push(p.to_string());
    }
    if let Some(name) = req.relay_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        script_args.push("--relay-name".into());
        script_args.push(check_plain_arg("节点名称", name)?);
    }
    if let Some(n) = req.max_conns {
        script_args.push("--relay-max-conns".into());
        script_args.push(n.to_string());
    }
    if let Some(m) = req.max_screen_mbps.filter(|&m| m > 0) {
        script_args.push("--relay-max-screen-mbps".into());
        script_args.push(m.to_string());
    }

    let raw_script_url = "https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/crates/server/install.sh";
    let install_url = match req.mirror.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(prefix) => {
            let p = check_plain_arg("加速前缀", prefix)?;
            script_args.push("--mirror".into());
            script_args.push(p.clone());
            format!("{p}{raw_script_url}")
        }
        None => raw_script_url.to_string(),
    };

    let quoted_args: Vec<String> = script_args.iter().map(|s| shell_quote(s)).collect();
    let args_str = quoted_args.join(" ");
    let remote_cmd = format!(
        "set -euo pipefail; \
         dl() {{ if command -v curl >/dev/null 2>&1; then curl -fsSL {url}; \
         elif command -v wget >/dev/null 2>&1; then wget -qO- {url}; \
         else echo '服务器缺少 curl 或 wget' >&2; exit 1; fi; }}; \
         if [ \"$(id -u)\" -eq 0 ]; then dl | bash -s -- {args}; \
         else dl | sudo -n bash -s -- {args}; fi",
        url = shell_quote(&install_url),
        args = args_str,
    );

    let mut cmd = Command::new("ssh");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "StrictHostKeyChecking=accept-new",
    ]);
    if let Some(port) = req.port.filter(|&p| p > 0) {
        cmd.args(["-p", &port.to_string()]);
    }
    if let Some(id_file) = req.identity_file.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["-i", &check_plain_arg("私钥文件", id_file)?]);
    }
    cmd.arg(&target).arg(remote_cmd);

    let output = tokio::time::timeout(std::time::Duration::from_secs(180), cmd.output())
        .await
        .map_err(|_| "SSH 一键部署超时（超过 180 秒），请检查服务器网络或改用终端手动安装".to_string())?
        .map_err(|e| format!("启动本机 ssh 失败（请确认已安装 OpenSSH 客户端）：{e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = if stderr.trim().is_empty() {
        stdout.to_string()
    } else if stdout.trim().is_empty() {
        stderr.to_string()
    } else {
        format!("{stdout}\n{stderr}")
    };

    if !output.status.success() {
        let tail: Vec<&str> = combined.lines().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect();
        return Err(format!(
            "SSH 部署失败（退出码 {}）：\n{}",
            output.status.code().unwrap_or(-1),
            tail.join("\n")
        ));
    }

    let share_link = combined
        .lines()
        .find_map(|line| {
            line.strip_prefix("RELAY_SHARE_LINK=")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(|| extract_relay_link(&combined).map(str::to_string));

    let entry = share_link
        .as_deref()
        .and_then(|link| parse_relay_link(link).ok());

    Ok(SshDeployResult {
        share_link,
        entry,
        log: combined,
    })
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn relay_ssh_deploy(req: SshDeployRequest) -> Result<SshDeployResult, String> {
    let _ = req;
    Err(crate::MOBILE_UNSUPPORTED.into())
}
