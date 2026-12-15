//! 外置存储统一抽象（`SyncStorageBackend`）：
//! 1. S3 兼容对象存储（Cloudflare R2 / B2 / AWS S3 / MinIO / OSS / COS）
//! 2. Git / GitHub 私有仓库（Fine-grained PAT / Deploy Key）
//! 3. WebDAV（应用专用密码，强制 HTTPS 默认＋仅限明确局域网 IP 例外 HTTP）
//! 4. 本地同步文件夹（Google Drive Desktop / iCloud Drive / OneDrive / Syncthing）

use std::fmt;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::pin::Pin;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::external_sync::keyring::BackendSecrets;

pub mod folder;
#[cfg(feature = "host")]
pub mod github;
#[cfg(feature = "host")]
pub mod s3;
#[cfg(feature = "host")]
pub mod webdav;

pub type BackendFuture<'a, T> = Pin<Box<dyn Future<Output = std::result::Result<T, BackendError>> + Send + 'a>>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    S3,
    Github,
    WebDav,
    Folder,
}

impl BackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::Github => "github",
            Self::WebDav => "webdav",
            Self::Folder => "folder",
        }
    }
}

impl fmt::Display for BackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct S3Config {
    pub endpoint: String,
    pub bucket: String,
    #[serde(default = "default_s3_region")]
    pub region: String,
    #[serde(default = "default_prefix")]
    pub prefix: String,
    #[serde(default = "default_true")]
    pub path_style: bool,
}

fn default_s3_region() -> String {
    "auto".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubConfig {
    pub repo_url: String,
    #[serde(default = "default_github_branch")]
    pub branch: String,
    #[serde(default = "default_prefix")]
    pub prefix: String,
    #[serde(default = "default_github_api_base")]
    pub api_base_url: String,
}

fn default_github_branch() -> String {
    "main".into()
}

fn default_github_api_base() -> String {
    "https://api.github.com".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebDavConfig {
    pub base_url: String,
    #[serde(default = "default_prefix")]
    pub prefix: String,
    /// 仅当目标明确为局域网 IP / 本机回环时才允许勾选举明文 HTTP（必须经用户显式确认）。
    #[serde(default)]
    pub allow_insecure_lan_http: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FolderConfig {
    pub path: String,
}

fn default_prefix() -> String {
    "p2pcli-vault".into()
}

fn default_true() -> bool {
    true
}

/// 不含任何密钥与密码的外置后端公开配置（安全落盘于 `<data_dir>/modules/external_sync/config.json`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendConfig {
    S3(S3Config),
    Github(GithubConfig),
    WebDav(WebDavConfig),
    Folder(FolderConfig),
}

impl BackendConfig {
    pub fn kind(&self) -> BackendKind {
        match self {
            Self::S3(_) => BackendKind::S3,
            Self::Github(_) => BackendKind::Github,
            Self::WebDav(_) => BackendKind::WebDav,
            Self::Folder(_) => BackendKind::Folder,
        }
    }

    /// 返回用户可见的安全摘要（绝对不含密钥或口令）。
    pub fn display_target(&self) -> String {
        match self {
            Self::S3(c) => format!("{} / {}", c.endpoint.trim(), c.bucket.trim()),
            Self::Github(c) => format!("{} ({})", c.repo_url.trim(), c.branch.trim()),
            Self::WebDav(c) => c.base_url.trim().to_string(),
            Self::Folder(c) => c.path.trim().to_string(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            Self::S3(c) => {
                let url = Url::parse(c.endpoint.trim())
                    .map_err(|e| anyhow!("S3 Endpoint URL 无效：{e}"))?;
                if !matches!(url.scheme(), "https" | "http") {
                    bail!("S3 Endpoint 必须以 https:// 或 http:// 开头");
                }
                if c.bucket.trim().is_empty() {
                    bail!("S3 Bucket 名称不能为空");
                }
                if c.region.trim().is_empty() {
                    bail!("S3 Region 不能为空（Cloudflare R2 可填 auto）");
                }
                Ok(())
            }
            Self::Github(c) => {
                if c.repo_url.trim().is_empty() {
                    bail!("Git / GitHub 仓库地址不能为空");
                }
                if c.branch.trim().is_empty() {
                    bail!("分支名不能为空");
                }
                Ok(())
            }
            Self::WebDav(c) => {
                validate_webdav_url(&c.base_url, c.allow_insecure_lan_http)?;
                Ok(())
            }
            Self::Folder(c) => {
                if c.path.trim().is_empty() {
                    bail!("本地同步文件夹路径不能为空");
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PutOptions {
    /// 若为 `true`，要求目标键不存在（对应 S3 `If-None-Match: *`、GitHub 无 `sha` 创建、WebDAV `Overwrite: F`）。
    pub if_none_match: bool,
    /// 乐观锁 ETag / SHA（更新可变索引时使用）。
    pub expected_etag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutResult {
    pub etag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendObject {
    pub path: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackendTestReport {
    pub backend: BackendKind,
    pub target: String,
    pub readable: bool,
    pub writable: bool,
    pub object_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    Conflict(String),
    NotFound(String),
    Unauthorized(String),
    Unsupported(String),
    Io(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict(m) => write!(f, "写入冲突（条件锁拒绝覆盖）：{m}"),
            Self::NotFound(m) => write!(f, "对象不存在：{m}"),
            Self::Unauthorized(m) => write!(f, "外置存储鉴权失败：{m}"),
            Self::Unsupported(m) => write!(f, "不支持的存储配置：{m}"),
            Self::Io(m) => write!(f, "外置存储读写失败：{m}"),
        }
    }
}

impl std::error::Error for BackendError {}

impl From<anyhow::Error> for BackendError {
    fn from(err: anyhow::Error) -> Self {
        Self::Io(format!("{err:#}"))
    }
}

/// 统一外置存储后端接口：所有并发写入与冲突保护都通过此接口抽象。
pub trait SyncStorageBackend: Send + Sync {
    fn kind(&self) -> BackendKind;

    fn get_bytes<'a>(&'a self, rel_path: &'a str) -> BackendFuture<'a, Option<(Vec<u8>, Option<String>)>>;

    fn put_bytes<'a>(
        &'a self,
        rel_path: &'a str,
        bytes: &'a [u8],
        opts: PutOptions,
    ) -> BackendFuture<'a, PutResult>;

    fn list_prefix<'a>(&'a self, prefix: &'a str) -> BackendFuture<'a, Vec<BackendObject>>;

    fn delete_path<'a>(&'a self, rel_path: &'a str) -> BackendFuture<'a, ()>;

    fn test_connection<'a>(&'a self) -> BackendFuture<'a, BackendTestReport>;
}

/// 规范化相对存储路径并禁止目录逃逸（`..`、控制字符、前导斜杠）。
pub fn normalize_rel_path(rel_path: &str) -> std::result::Result<String, BackendError> {
    let trimmed = rel_path.trim().replace('\\', "/");
    let parts: Vec<&str> = trimmed
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if parts.is_empty() {
        return Err(BackendError::Unsupported("存储路径不能为空".into()));
    }
    for seg in &parts {
        if *seg == ".." || seg.contains('\0') || seg.chars().any(|c| c.is_control()) {
            return Err(BackendError::Unsupported(format!(
                "非法存储路径片段：{seg}"
            )));
        }
    }
    Ok(parts.join("/"))
}

pub fn join_prefix(prefix: &str, rel_path: &str) -> std::result::Result<String, BackendError> {
    let rel = normalize_rel_path(rel_path)?;
    let p = prefix.trim().trim_matches('/').replace('\\', "/");
    if p.is_empty() {
        Ok(rel)
    } else {
        Ok(format!("{p}/{rel}"))
    }
}

/// 校验 WebDAV URL：强制默认 HTTPS；仅当目标主机明确为本机回环 / 局域网私有地址且显式勾选时放行 HTTP。
pub fn validate_webdav_url(raw: &str, allow_insecure_lan_http: bool) -> Result<Url> {
    let url = Url::parse(raw.trim()).map_err(|e| anyhow!("WebDAV 地址无效：{e}"))?;
    match url.scheme() {
        "https" => Ok(url),
        "http" => {
            if !allow_insecure_lan_http {
                bail!(
                    "WebDAV 默认强制使用 HTTPS；如确定连接内网 NAS/局域网设备，请显式开启「允许局域网明文 HTTP」"
                );
            }
            let host = url
                .host_str()
                .ok_or_else(|| anyhow!("WebDAV URL 缺少主机名"))?;
            if !is_explicit_lan_or_loopback_host(host) {
                bail!(
                    "安全限制：仅当 WebDAV 目标为明确局域网 IP（RFC1918/ULA/链路本地）或本机回环地址时才允许明文 HTTP，拒绝公网地址 {host}"
                );
            }
            Ok(url)
        }
        other => bail!("WebDAV 仅支持 https://（或局域网例外 http://），不支持协议：{other}"),
    }
}

pub fn is_explicit_lan_or_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") || trimmed.to_ascii_lowercase().ends_with(".local")
    {
        return true;
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => is_lan_v4(v4),
            IpAddr::V6(v6) => is_lan_v6(v6),
        };
    }
    false
}

fn is_lan_v4(v4: Ipv4Addr) -> bool {
    v4.is_loopback() || v4.is_private() || v4.is_link_local()
}

fn is_lan_v6(v6: Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_lan_v4(mapped);
    }
    let seg0 = v6.segments()[0];
    v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
}

pub fn expand_tilde_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(home) = std::env::home_dir() {
        if trimmed == "~" {
            return home;
        }
        if let Some(rest) = trimmed
            .strip_prefix("~/")
            .or_else(|| trimmed.strip_prefix("~\\"))
        {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

pub fn build_backend(
    config: &BackendConfig,
    secrets: Option<&BackendSecrets>,
    proxy_url: Option<&str>,
    module_data_dir: &Path,
) -> std::result::Result<Box<dyn SyncStorageBackend>, BackendError> {
    config
        .validate()
        .map_err(|e| BackendError::Unsupported(format!("{e:#}")))?;
    match config {
        BackendConfig::Folder(cfg) => Ok(Box::new(folder::FolderBackend::new(expand_tilde_path(
            &cfg.path,
        )))),
        #[cfg(feature = "host")]
        BackendConfig::S3(cfg) => {
            let (ak, sk, st) = match secrets {
                Some(BackendSecrets::S3 {
                    access_key_id,
                    secret_access_key,
                    session_token,
                }) => (
                    access_key_id.clone(),
                    secret_access_key.clone(),
                    session_token.clone(),
                ),
                _ => {
                    return Err(BackendError::Unauthorized(
                        "尚未配置 S3 AccessKey / SecretKey".into(),
                    ));
                }
            };
            Ok(Box::new(s3::S3Backend::new(
                cfg.clone(),
                ak,
                sk,
                st,
                proxy_url,
            )?))
        }
        #[cfg(feature = "host")]
        BackendConfig::Github(cfg) => {
            let (pat, deploy_key_path) = match secrets {
                Some(BackendSecrets::Github {
                    pat,
                    deploy_key_path,
                }) => (
                    pat.clone(),
                    deploy_key_path
                        .as_deref()
                        .map(|p| expand_tilde_path(p).to_string_lossy().into_owned()),
                ),
                _ => (None, None),
            };
            Ok(Box::new(github::GithubBackend::new(
                cfg.clone(),
                pat,
                deploy_key_path,
                proxy_url,
                module_data_dir.join("git_mirror"),
            )?))
        }
        #[cfg(feature = "host")]
        BackendConfig::WebDav(cfg) => {
            let (username, password, bearer_token) = match secrets {
                Some(BackendSecrets::WebDav {
                    username,
                    password,
                    bearer_token,
                }) => (username.clone(), password.clone(), bearer_token.clone()),
                _ => (None, None, None),
            };
            Ok(Box::new(webdav::WebDavBackend::new(
                cfg.clone(),
                username,
                password,
                bearer_token,
                proxy_url,
            )?))
        }
        #[cfg(not(feature = "host"))]
        BackendConfig::S3(_) | BackendConfig::Github(_) | BackendConfig::WebDav(_) => {
            let _ = (secrets, proxy_url, module_data_dir);
            Err(BackendError::Unsupported(
                "当前移动精简构建不包含直连云端 HTTP 后端；请保持角色为 Peer 并通过桌面 Anchor 锚点机进行 P2P 同步，或使用本地同步文件夹".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webdav_enforces_https_and_lan_only_http_guard() {
        assert!(validate_webdav_url("https://dav.example.com/p2pcli", false).is_ok());
        assert!(validate_webdav_url("http://192.168.1.10:5005/dav", false).is_err());
        assert!(validate_webdav_url("http://192.168.1.10:5005/dav", true).is_ok());
        assert!(validate_webdav_url("http://127.0.0.1:8080/dav", true).is_ok());
        assert!(validate_webdav_url("http://nas.local/dav", true).is_ok());
        // 公网 IP / 公网域名即使勾选允许局域网 HTTP 也必须被拒绝
        assert!(validate_webdav_url("http://8.8.8.8/dav", true).is_err());
        assert!(validate_webdav_url("http://dav.public.example.com/dav", true).is_err());
    }

    #[test]
    fn normalize_rel_path_blocks_traversal() {
        assert_eq!(
            normalize_rel_path("/events\\abc/1.vault").unwrap(),
            "events/abc/1.vault"
        );
        assert!(normalize_rel_path("../secret").is_err());
        assert!(normalize_rel_path("events/../../etc/passwd").is_err());
    }
}
