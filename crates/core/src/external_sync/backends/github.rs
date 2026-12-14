//! Git / GitHub 私有仓库后端：
//! - Fine-grained PAT（仅授权单仓库 `Contents: Read & Write`），经 GitHub REST Contents/Trees API 原子读写密文；
//! - Deploy Key / Git SSH 镜像模式（或本地 bare 仓库测试），在 `<module_data_dir>/git_mirror` 执行受控 git 同步。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::external_sync::backends::{
    BackendError, BackendFuture, BackendKind, BackendObject, BackendTestReport, GithubConfig,
    PutOptions, PutResult, SyncStorageBackend, join_prefix, normalize_rel_path,
};
use crate::external_sync::crypto::sha256_hex;

pub struct GithubBackend {
    cfg: GithubConfig,
    pat: Option<String>,
    deploy_key_path: Option<String>,
    client: Client,
    mirror_dir: PathBuf,
    git_lock: Mutex<()>,
}

impl GithubBackend {
    pub fn new(
        cfg: GithubConfig,
        pat: Option<String>,
        deploy_key_path: Option<String>,
        proxy_url: Option<&str>,
        mirror_dir: PathBuf,
    ) -> Result<Self, BackendError> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let pat = pat.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        let deploy_key_path = deploy_key_path
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if pat.is_none() && deploy_key_path.is_none() && !is_local_git_url(&cfg.repo_url) {
            return Err(BackendError::Unauthorized(
                "GitHub 仓库同步需要填写 Fine-grained PAT 或指定 Deploy Key 私钥路径".into(),
            ));
        }

        let mut builder = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30));
        if let Some(proxy) = proxy_url.map(str::trim).filter(|s| !s.is_empty()) {
            let p = reqwest::Proxy::all(proxy)
                .map_err(|e| BackendError::Unsupported(format!("代理地址无效：{e}")))?;
            builder = builder.proxy(p);
        }
        let client = builder
            .build()
            .map_err(|e| BackendError::Io(format!("初始化 HTTP 客户端失败：{e}")))?;

        Ok(Self {
            cfg,
            pat,
            deploy_key_path,
            client,
            mirror_dir,
            git_lock: Mutex::new(()),
        })
    }

    fn use_rest_api(&self) -> bool {
        self.pat.is_some() && self.deploy_key_path.is_none()
    }

    fn api_headers(&self) -> Result<HeaderMap, BackendError> {
        let pat = self
            .pat
            .as_deref()
            .ok_or_else(|| BackendError::Unauthorized("缺少 GitHub PAT".into()))?;
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static("P2PCLI-ExternalSync/1.0"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        headers.insert(
            HeaderName::from_static("x-github-api-version"),
            HeaderValue::from_static("2022-11-28"),
        );
        let auth = format!("Bearer {pat}");
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&auth)
                .map_err(|e| BackendError::Unsupported(format!("PAT 包含非法字符：{e}")))?,
        );
        Ok(headers)
    }

    fn owner_repo(&self) -> Result<(String, String), BackendError> {
        parse_github_owner_repo(&self.cfg.repo_url)
    }

    fn api_url(&self, suffix: &str) -> String {
        let base = self.cfg.api_base_url.trim().trim_end_matches('/');
        format!("{base}{suffix}")
    }

    fn strip_prefix<'a>(&self, full_path: &'a str) -> Option<&'a str> {
        let p = self.cfg.prefix.trim().trim_matches('/').replace('\\', "/");
        if p.is_empty() {
            Some(full_path.trim_start_matches('/'))
        } else {
            full_path
                .trim_start_matches('/')
                .strip_prefix(&format!("{p}/"))
        }
    }

    async fn api_get_file(
        &self,
        full_path: &str,
    ) -> Result<Option<(Vec<u8>, Option<String>)>, BackendError> {
        let (owner, repo) = self.owner_repo()?;
        let encoded_path = encode_path_segments(full_path);
        let url = self.api_url(&format!(
            "/repos/{owner}/{repo}/contents/{encoded_path}?ref={}",
            urlencoding_query(&self.cfg.branch)
        ));
        let resp = self
            .client
            .get(&url)
            .headers(self.api_headers()?)
            .send()
            .await
            .map_err(|e| BackendError::Io(format!("请求 GitHub API 失败：{e}")))?;
        match resp.status() {
            StatusCode::NOT_FOUND => Ok(None),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                let text = resp.text().await.unwrap_or_default();
                Err(BackendError::Unauthorized(format!(
                    "GitHub PAT 鉴权失败：{text}"
                )))
            }
            s if s.is_success() => {
                let parsed: GithubContentResp = resp
                    .json()
                    .await
                    .map_err(|e| BackendError::Io(format!("解析 GitHub 响应失败：{e}")))?;
                let cleaned: String = parsed
                    .content
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_ascii_whitespace())
                    .collect();
                let bytes = B64
                    .decode(cleaned)
                    .map_err(|e| BackendError::Io(format!("解码 GitHub 文件内容失败：{e}")))?;
                Ok(Some((bytes, parsed.sha)))
            }
            s => {
                let text = resp.text().await.unwrap_or_default();
                Err(BackendError::Io(format!("GitHub GET 返回 {s}：{text}")))
            }
        }
    }

    async fn api_put_file(
        &self,
        full_path: &str,
        bytes: &[u8],
        opts: PutOptions,
    ) -> Result<PutResult, BackendError> {
        let (owner, repo) = self.owner_repo()?;
        let encoded_path = encode_path_segments(full_path);
        let url = self.api_url(&format!("/repos/{owner}/{repo}/contents/{encoded_path}"));

        let sha = if opts.if_none_match {
            None
        } else if let Some(s) = opts.expected_etag {
            Some(s)
        } else {
            self.api_get_file(full_path).await?.and_then(|(_, s)| s)
        };

        let body = GithubPutReq {
            message: format!("p2pcli sync: update {full_path}"),
            content: B64.encode(bytes),
            branch: self.cfg.branch.clone(),
            sha,
        };
        let resp = self
            .client
            .put(&url)
            .headers(self.api_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(|e| BackendError::Io(format!("上传至 GitHub API 失败：{e}")))?;

        match resp.status() {
            StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY => {
                let text = resp.text().await.unwrap_or_default();
                Err(BackendError::Conflict(format!(
                    "GitHub 写入冲突（文件已存在或 SHA 过期）：{text}"
                )))
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                let text = resp.text().await.unwrap_or_default();
                Err(BackendError::Unauthorized(format!(
                    "GitHub PAT 写入被拒：{text}"
                )))
            }
            s if s.is_success() => {
                let parsed: GithubPutResp = resp
                    .json()
                    .await
                    .map_err(|e| BackendError::Io(format!("解析 GitHub PUT 响应失败：{e}")))?;
                Ok(PutResult {
                    etag: parsed.content.and_then(|c| c.sha),
                })
            }
            s => {
                let text = resp.text().await.unwrap_or_default();
                Err(BackendError::Io(format!("GitHub PUT 返回 {s}：{text}")))
            }
        }
    }

    async fn api_list_prefix(&self, prefix: &str) -> Result<Vec<BackendObject>, BackendError> {
        let (owner, repo) = self.owner_repo()?;
        let full_prefix = if prefix.trim().is_empty() {
            self.cfg.prefix.trim().trim_matches('/').to_string()
        } else {
            join_prefix(&self.cfg.prefix, prefix)?
        };
        let url = self.api_url(&format!(
            "/repos/{owner}/{repo}/git/trees/{}?recursive=1",
            urlencoding_query(&self.cfg.branch)
        ));
        let resp = self
            .client
            .get(&url)
            .headers(self.api_headers()?)
            .send()
            .await
            .map_err(|e| BackendError::Io(format!("读取 GitHub 文件树失败：{e}")))?;
        match resp.status() {
            StatusCode::NOT_FOUND | StatusCode::CONFLICT => {
                // 新建空仓库在 GitHub REST API 中常返回 409 Git Repository is empty
                return Ok(Vec::new());
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                let text = resp.text().await.unwrap_or_default();
                return Err(BackendError::Unauthorized(format!(
                    "GitHub 读取目录树被拒：{text}"
                )));
            }
            s if !s.is_success() => {
                let text = resp.text().await.unwrap_or_default();
                return Err(BackendError::Io(format!("GitHub Trees 返回 {s}：{text}")));
            }
            _ => {}
        }
        let parsed: GithubTreeResp = resp
            .json()
            .await
            .map_err(|e| BackendError::Io(format!("解析 GitHub 文件树失败：{e}")))?;
        let mut out = Vec::new();
        for item in parsed.tree {
            if item.kind != "blob" {
                continue;
            }
            if !full_prefix.is_empty()
                && !item.path.starts_with(&format!("{full_prefix}/"))
                && item.path != full_prefix
            {
                continue;
            }
            if let Some(rel) = self.strip_prefix(&item.path) {
                out.push(BackendObject {
                    path: rel.to_string(),
                    size: item.size.unwrap_or(0),
                    etag: item.sha,
                });
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    async fn api_delete_file(&self, full_path: &str) -> Result<(), BackendError> {
        let Some((_, Some(sha))) = self.api_get_file(full_path).await? else {
            return Ok(());
        };
        let (owner, repo) = self.owner_repo()?;
        let encoded_path = encode_path_segments(full_path);
        let url = self.api_url(&format!("/repos/{owner}/{repo}/contents/{encoded_path}"));
        let body = GithubDeleteReq {
            message: format!("p2pcli sync: delete {full_path}"),
            sha,
            branch: self.cfg.branch.clone(),
        };
        let resp = self
            .client
            .delete(&url)
            .headers(self.api_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(|e| BackendError::Io(format!("GitHub DELETE 失败：{e}")))?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        if resp.status() == StatusCode::UNAUTHORIZED || resp.status() == StatusCode::FORBIDDEN {
            let text = resp.text().await.unwrap_or_default();
            return Err(BackendError::Unauthorized(format!(
                "GitHub DELETE 被拒：{text}"
            )));
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(BackendError::Io(format!(
                "GitHub DELETE 返回 {status}：{text}"
            )));
        }
        Ok(())
    }

    async fn git_run(&self, args: &[&str], cwd: Option<&Path>) -> Result<String, BackendError> {
        let mut cmd = Command::new("git");
        cmd.args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        if let Some(key_path) = &self.deploy_key_path {
            let escaped = key_path.replace('\'', "'\\''");
            cmd.env(
                "GIT_SSH_COMMAND",
                format!("ssh -i '{escaped}' -o IdentitiesOnly=yes -o BatchMode=yes"),
            );
        }
        let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
            .await
            .map_err(|_| BackendError::Io("git 命令执行超时".into()))?
            .map_err(|e| BackendError::Io(format!("启动 git 失败：{e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            return Err(BackendError::Io(format!(
                "git {:?} 失败：{} {}",
                args,
                stderr.trim(),
                stdout.trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    async fn ensure_git_mirror(&self) -> Result<bool, BackendError> {
        let branch = self.cfg.branch.trim();
        let remote = self.cfg.repo_url.trim();
        if !self.mirror_dir.join(".git").exists() {
            if let Some(parent) = self.mirror_dir.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    BackendError::Io(format!("创建 git 镜像父目录失败：{e}"))
                })?;
            }
            let clone_res = self
                .git_run(
                    &[
                        "clone",
                        "--branch",
                        branch,
                        "--single-branch",
                        remote,
                        &self.mirror_dir.to_string_lossy(),
                    ],
                    None,
                )
                .await;
            if clone_res.is_err() {
                // 可能是空仓库，尝试初始化并拉取分支
                std::fs::create_dir_all(&self.mirror_dir)
                    .map_err(|e| BackendError::Io(format!("创建 git 目录失败：{e}")))?;
                self.git_run(&["init", "-b", branch], Some(&self.mirror_dir))
                    .await?;
                let _ = self
                    .git_run(&["remote", "remove", "origin"], Some(&self.mirror_dir))
                    .await;
                self.git_run(&["remote", "add", "origin", remote], Some(&self.mirror_dir))
                    .await?;
            }
        }
        self.git_run(
            &["config", "user.name", "P2PCLI Sync"],
            Some(&self.mirror_dir),
        )
        .await?;
        self.git_run(
            &["config", "user.email", "sync@p2pcli.local"],
            Some(&self.mirror_dir),
        )
        .await?;

        let fetched = self
            .git_run(&["fetch", "origin", branch], Some(&self.mirror_dir))
            .await;
        if fetched.is_ok() {
            let has_remote_ref = self
                .git_run(
                    &["rev-parse", "--verify", &format!("origin/{branch}")],
                    Some(&self.mirror_dir),
                )
                .await
                .is_ok();
            if has_remote_ref {
                self.git_run(
                    &["checkout", "-B", branch, &format!("origin/{branch}")],
                    Some(&self.mirror_dir),
                )
                .await?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn git_get_file(
        &self,
        full_path: &str,
    ) -> Result<Option<(Vec<u8>, Option<String>)>, BackendError> {
        let _guard = self.git_lock.lock().await;
        let _ = self.ensure_git_mirror().await?;
        let target = mirror_path(&self.mirror_dir, full_path)?;
        match std::fs::read(&target) {
            Ok(bytes) => Ok(Some((bytes.clone(), Some(sha256_hex(&bytes))))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(BackendError::Io(format!("读取镜像文件失败：{e}"))),
        }
    }

    async fn git_put_file(
        &self,
        full_path: &str,
        bytes: &[u8],
        opts: PutOptions,
    ) -> Result<PutResult, BackendError> {
        let _guard = self.git_lock.lock().await;
        let branch = self.cfg.branch.trim();
        for attempt in 0..2 {
            let _ = self.ensure_git_mirror().await?;
            let target = mirror_path(&self.mirror_dir, full_path)?;
            if opts.if_none_match && target.exists() {
                return Err(BackendError::Conflict(format!(
                    "Git 仓库中已存在 {full_path}，拒绝覆盖"
                )));
            }
            if let Some(expected) = opts.expected_etag.as_deref() {
                let current = std::fs::read(&target).ok().map(|b| sha256_hex(&b));
                if current.as_deref() != Some(expected) {
                    return Err(BackendError::Conflict(format!(
                        "Git 文件 {full_path} 已被其他设备更新"
                    )));
                }
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| BackendError::Io(format!("创建镜像子目录失败：{e}")))?;
            }
            std::fs::write(&target, bytes)
                .map_err(|e| BackendError::Io(format!("写入镜像文件失败：{e}")))?;
            self.git_run(&["add", full_path], Some(&self.mirror_dir))
                .await?;
            let staged_diff = self
                .git_run(
                    &["diff", "--cached", "--quiet", "--", full_path],
                    Some(&self.mirror_dir),
                )
                .await;
            if staged_diff.is_err() {
                self.git_run(
                    &["commit", "-m", &format!("p2pcli sync: update {full_path}")],
                    Some(&self.mirror_dir),
                )
                .await?;
                match self
                    .git_run(
                        &["push", "origin", &format!("HEAD:{branch}")],
                        Some(&self.mirror_dir),
                    )
                    .await
                {
                    Ok(_) => {
                        return Ok(PutResult {
                            etag: Some(sha256_hex(bytes)),
                        });
                    }
                    Err(e) if attempt == 0 => {
                        let msg = format!("{e}");
                        if msg.contains("rejected") || msg.contains("non-fast-forward") {
                            continue;
                        }
                        return Err(e);
                    }
                    Err(e) => return Err(e),
                }
            } else {
                return Ok(PutResult {
                    etag: Some(sha256_hex(bytes)),
                });
            }
        }
        Err(BackendError::Conflict("Git 推送冲突".into()))
    }

    async fn git_list_prefix(&self, prefix: &str) -> Result<Vec<BackendObject>, BackendError> {
        let _guard = self.git_lock.lock().await;
        let _ = self.ensure_git_mirror().await?;
        let full_prefix = if prefix.trim().is_empty() {
            self.cfg.prefix.trim().trim_matches('/').to_string()
        } else {
            join_prefix(&self.cfg.prefix, prefix)?
        };
        let start = if full_prefix.is_empty() {
            self.mirror_dir.clone()
        } else {
            mirror_path(&self.mirror_dir, &full_prefix)?
        };
        let mut out = Vec::new();
        if start.exists() {
            collect_mirror_files(&self.mirror_dir, &start, &mut out)?;
        }
        let filtered = out
            .into_iter()
            .filter_map(|obj| {
                self.strip_prefix(&obj.path).map(|rel| BackendObject {
                    path: rel.to_string(),
                    size: obj.size,
                    etag: obj.etag,
                })
            })
            .collect();
        Ok(filtered)
    }

    async fn git_delete_file(&self, full_path: &str) -> Result<(), BackendError> {
        let _guard = self.git_lock.lock().await;
        let branch = self.cfg.branch.trim();
        let _ = self.ensure_git_mirror().await?;
        let target = mirror_path(&self.mirror_dir, full_path)?;
        if !target.exists() {
            return Ok(());
        }
        self.git_run(&["rm", "-f", "--", full_path], Some(&self.mirror_dir))
            .await?;
        self.git_run(
            &["commit", "-m", &format!("p2pcli sync: delete {full_path}")],
            Some(&self.mirror_dir),
        )
        .await?;
        self.git_run(
            &["push", "origin", &format!("HEAD:{branch}")],
            Some(&self.mirror_dir),
        )
        .await?;
        Ok(())
    }
}

impl SyncStorageBackend for GithubBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Github
    }

    fn get_bytes<'a>(
        &'a self,
        rel_path: &'a str,
    ) -> BackendFuture<'a, Option<(Vec<u8>, Option<String>)>> {
        Box::pin(async move {
            let full_path = join_prefix(&self.cfg.prefix, rel_path)?;
            if self.use_rest_api() {
                self.api_get_file(&full_path).await
            } else {
                self.git_get_file(&full_path).await
            }
        })
    }

    fn put_bytes<'a>(
        &'a self,
        rel_path: &'a str,
        bytes: &'a [u8],
        opts: PutOptions,
    ) -> BackendFuture<'a, PutResult> {
        let data = bytes.to_vec();
        Box::pin(async move {
            let full_path = join_prefix(&self.cfg.prefix, rel_path)?;
            if self.use_rest_api() {
                self.api_put_file(&full_path, &data, opts).await
            } else {
                self.git_put_file(&full_path, &data, opts).await
            }
        })
    }

    fn list_prefix<'a>(&'a self, prefix: &'a str) -> BackendFuture<'a, Vec<BackendObject>> {
        Box::pin(async move {
            if self.use_rest_api() {
                self.api_list_prefix(prefix).await
            } else {
                self.git_list_prefix(prefix).await
            }
        })
    }

    fn delete_path<'a>(&'a self, rel_path: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let full_path = join_prefix(&self.cfg.prefix, rel_path)?;
            if self.use_rest_api() {
                self.api_delete_file(&full_path).await
            } else {
                self.git_delete_file(&full_path).await
            }
        })
    }

    fn test_connection<'a>(&'a self) -> BackendFuture<'a, BackendTestReport> {
        Box::pin(async move {
            let objects = self.list_prefix("events").await?;
            let probe = format!(".p2pcli-probe-{}.tmp", rand::random::<u32>());
            self.put_bytes(
                &probe,
                b"probe",
                PutOptions {
                    if_none_match: true,
                    expected_etag: None,
                },
            )
            .await?;
            let _ = self.delete_path(&probe).await;
            let mode = if self.use_rest_api() {
                "Fine-grained PAT (Contents API)"
            } else {
                "Git Deploy Key / 镜像仓库"
            };
            Ok(BackendTestReport {
                backend: BackendKind::Github,
                target: format!("{} ({})", self.cfg.repo_url.trim(), self.cfg.branch.trim()),
                readable: true,
                writable: true,
                object_count: objects.len(),
                warning: None,
                detail: format!("{mode} 读写、分支同步与条件创建验证通过"),
            })
        })
    }
}

#[derive(Debug, Deserialize)]
struct GithubContentResp {
    content: Option<String>,
    sha: Option<String>,
}

#[derive(Debug, Serialize)]
struct GithubPutReq {
    message: String,
    content: String,
    branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GithubPutResp {
    content: Option<GithubPutContent>,
}

#[derive(Debug, Deserialize)]
struct GithubPutContent {
    sha: Option<String>,
}

#[derive(Debug, Serialize)]
struct GithubDeleteReq {
    message: String,
    sha: String,
    branch: String,
}

#[derive(Debug, Deserialize)]
struct GithubTreeResp {
    tree: Vec<GithubTreeEntry>,
}

#[derive(Debug, Deserialize)]
struct GithubTreeEntry {
    path: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<u64>,
    sha: Option<String>,
}

pub fn parse_github_owner_repo(raw: &str) -> Result<(String, String), BackendError> {
    let trimmed = raw.trim().trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let path_part = if let Some(rest) = trimmed.strip_prefix("git@") {
        rest.split_once(':').map(|(_, p)| p).unwrap_or("")
    } else if trimmed.contains("://") {
        let u = url::Url::parse(trimmed)
            .map_err(|e| BackendError::Unsupported(format!("GitHub URL 无效：{e}")))?;
        return parse_two_segments(u.path().trim_matches('/'));
    } else {
        trimmed
    };
    parse_two_segments(path_part.trim_matches('/'))
}

fn parse_two_segments(path: &str) -> Result<(String, String), BackendError> {
    let mut parts = path.split('/').filter(|s| !s.is_empty());
    let owner = parts
        .next()
        .ok_or_else(|| BackendError::Unsupported("无法解析 GitHub 仓库 owner".into()))?;
    let repo = parts
        .next()
        .ok_or_else(|| BackendError::Unsupported("无法解析 GitHub 仓库名".into()))?;
    Ok((owner.to_string(), repo.to_string()))
}

fn is_local_git_url(raw: &str) -> bool {
    let t = raw.trim();
    t.starts_with("file://") || Path::new(t).is_absolute()
}

fn mirror_path(root: &Path, rel: &str) -> Result<PathBuf, BackendError> {
    let norm = normalize_rel_path(rel)?;
    let mut out = root.to_path_buf();
    for seg in norm.split('/') {
        out.push(seg);
    }
    Ok(out)
}

fn collect_mirror_files(
    root: &Path,
    cur: &Path,
    out: &mut Vec<BackendObject>,
) -> Result<(), BackendError> {
    if cur.is_file() {
        if let Ok(rel) = cur.strip_prefix(root) {
            let size = cur.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(BackendObject {
                path: rel.to_string_lossy().replace('\\', "/"),
                size,
                etag: None,
            });
        }
        return Ok(());
    }
    let entries = std::fs::read_dir(cur)
        .map_err(|e| BackendError::Io(format!("读取镜像目录失败：{e}")))?;
    for entry in entries.flatten() {
        if entry.file_name() == ".git" {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            collect_mirror_files(root, &p, out)?;
        } else if p.is_file() {
            collect_mirror_files(root, &p, out)?;
        }
    }
    Ok(())
}

fn encode_path_segments(path: &str) -> String {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            url::form_urlencoded::byte_serialize(s.as_bytes())
                .collect::<String>()
                .replace('+', "%20")
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn urlencoding_query(val: &str) -> String {
    url::form_urlencoded::byte_serialize(val.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_various_github_repo_formats() {
        assert_eq!(
            parse_github_owner_repo("https://github.com/hanshou101/my-vault.git").unwrap(),
            ("hanshou101".into(), "my-vault".into())
        );
        assert_eq!(
            parse_github_owner_repo("git@github.com:hanshou101/my-vault.git").unwrap(),
            ("hanshou101".into(), "my-vault".into())
        );
        assert_eq!(
            parse_github_owner_repo("hanshou101/my-vault").unwrap(),
            ("hanshou101".into(), "my-vault".into())
        );
    }
}
