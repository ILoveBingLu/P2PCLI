//! WebDAV 后端（兼容 Nextcloud / Alist / OpenList / 群晖 & QNAP NAS / 坚果云 / `rclone serve webdav`）：
//! - 强制默认 HTTPS；仅当目标明确为局域网 IP / 本机回环且用户显式确认时允许明文 HTTP
//! - 支持 Basic / Digest (MD5 & SHA-256) / Bearer 认证
//! - 使用临时文件 `PUT` + `MOVE`（`Overwrite: F` / `If-Match`）或条件 `PUT` 实现原子写入与冲突防护

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use reqwest::header::{
    AUTHORIZATION, CONTENT_TYPE, ETAG, HeaderMap, HeaderName, HeaderValue, IF_MATCH,
    IF_NONE_MATCH, WWW_AUTHENTICATE,
};
use reqwest::{Client, Method, StatusCode};
use sha2::{Digest, Sha256};
use url::Url;

use crate::external_sync::backends::{
    BackendError, BackendFuture, BackendKind, BackendObject, BackendTestReport, PutOptions,
    PutResult, SyncStorageBackend, WebDavConfig, join_prefix, validate_webdav_url,
};

pub struct WebDavBackend {
    cfg: WebDavConfig,
    base_url: Url,
    username: Option<String>,
    password: Option<String>,
    bearer_token: Option<String>,
    client: Client,
    digest_nc: AtomicU32,
}

impl WebDavBackend {
    pub fn new(
        cfg: WebDavConfig,
        username: Option<String>,
        password: Option<String>,
        bearer_token: Option<String>,
        proxy_url: Option<&str>,
    ) -> Result<Self, BackendError> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let base_url = validate_webdav_url(&cfg.base_url, cfg.allow_insecure_lan_http)
            .map_err(|e| BackendError::Unsupported(format!("{e:#}")))?;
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
            base_url,
            username: username.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            password: password.filter(|s| !s.is_empty()),
            bearer_token: bearer_token
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            client,
            digest_nc: AtomicU32::new(1),
        })
    }

    fn url_for_rel(&self, rel: &str, is_dir: bool) -> Result<Url, BackendError> {
        let full = if rel.trim().is_empty() {
            self.cfg.prefix.trim().trim_matches('/').replace('\\', "/")
        } else {
            join_prefix(&self.cfg.prefix, rel)?
        };
        self.url_for_full(&full, is_dir)
    }

    fn url_for_full(&self, full_path: &str, is_dir: bool) -> Result<Url, BackendError> {
        let mut u = self.base_url.clone();
        let base_segs: Vec<&str> = self
            .base_url
            .path()
            .split('/')
            .filter(|s| !s.is_empty())
            .collect();
        let mut all_segs: Vec<String> = base_segs.into_iter().map(str::to_string).collect();
        for seg in full_path.split('/').filter(|s| !s.is_empty()) {
            all_segs.push(seg.to_string());
        }
        let encoded = all_segs
            .iter()
            .map(|s| {
                url::form_urlencoded::byte_serialize(s.as_bytes())
                    .collect::<String>()
                    .replace('+', "%20")
            })
            .collect::<Vec<_>>()
            .join("/");
        let mut path = if encoded.is_empty() {
            "/".to_string()
        } else {
            format!("/{encoded}")
        };
        if is_dir && !path.ends_with('/') {
            path.push('/');
        }
        u.set_path(&path);
        Ok(u)
    }

    fn initial_auth_header(&self) -> Option<String> {
        if let Some(tok) = &self.bearer_token {
            return Some(format!("Bearer {tok}"));
        }
        if let (Some(user), Some(pass)) = (&self.username, &self.password) {
            let raw = format!("{user}:{pass}");
            return Some(format!("Basic {}", B64.encode(raw.as_bytes())));
        }
        None
    }

    async fn send_authed(
        &self,
        method: Method,
        url: &Url,
        extra: Vec<(HeaderName, HeaderValue)>,
        body: Option<Vec<u8>>,
    ) -> Result<reqwest::Response, BackendError> {
        let mut req = self.client.request(method.clone(), url.clone());
        let mut headers = HeaderMap::new();
        for (k, v) in &extra {
            headers.insert(k.clone(), v.clone());
        }
        if let Some(auth) = self.initial_auth_header()
            && let Ok(hv) = HeaderValue::from_str(&auth)
        {
            headers.insert(AUTHORIZATION, hv);
        }
        req = req.headers(headers);
        if let Some(ref b) = body {
            req = req.body(b.clone());
        }
        let resp = req
            .send()
            .await
            .map_err(|e| BackendError::Io(format!("WebDAV 请求失败：{e}")))?;

        if resp.status() == StatusCode::UNAUTHORIZED
            && let Some(www) = resp
                .headers()
                .get(WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
            && www.to_ascii_lowercase().starts_with("digest ")
            && let (Some(user), Some(pass)) = (&self.username, &self.password)
        {
            let uri_path = match url.query() {
                Some(q) => format!("{}?{q}", url.path()),
                None => url.path().to_string(),
            };
            let nc = self.digest_nc.fetch_add(1, Ordering::Relaxed);
            if let Some(digest_header) =
                build_digest_authorization(&www, method.as_str(), &uri_path, user, pass, nc)
            {
                let mut retry_headers = HeaderMap::new();
                for (k, v) in extra {
                    retry_headers.insert(k, v);
                }
                retry_headers.insert(
                    AUTHORIZATION,
                    HeaderValue::from_str(&digest_header)
                        .map_err(|e| BackendError::Io(format!("Digest 头无效：{e}")))?,
                );
                let mut retry = self.client.request(method, url.clone()).headers(retry_headers);
                if let Some(b) = body {
                    retry = retry.body(b);
                }
                return retry
                    .send()
                    .await
                    .map_err(|e| BackendError::Io(format!("WebDAV Digest 重试失败：{e}")));
            }
        }
        Ok(resp)
    }

    async fn ensure_parent_dirs(&self, rel_path: &str) -> Result<(), BackendError> {
        let full = join_prefix(&self.cfg.prefix, rel_path)?;
        let mut parts: Vec<&str> = full.split('/').filter(|s| !s.is_empty()).collect();
        if !parts.is_empty() {
            parts.pop();
        }
        let mkcol = Method::from_bytes(b"MKCOL").unwrap();
        let mut cur = String::new();
        for seg in parts {
            if !cur.is_empty() {
                cur.push('/');
            }
            cur.push_str(seg);
            let dir_url = self.url_for_full(&cur, true)?;
            let resp = self
                .send_authed(mkcol.clone(), &dir_url, Vec::new(), None)
                .await?;
            match resp.status() {
                s if s.is_success() => {}
                // 目录已存在时主流 WebDAV 服务端常返回 405 / 301 / 409
                StatusCode::METHOD_NOT_ALLOWED | StatusCode::MOVED_PERMANENTLY | StatusCode::CONFLICT => {}
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    let body = resp.text().await.unwrap_or_default();
                    return Err(BackendError::Unauthorized(format!(
                        "WebDAV MKCOL 鉴权失败：{body}"
                    )));
                }
                s => {
                    let body = resp.text().await.unwrap_or_default();
                    return Err(BackendError::Io(format!(
                        "WebDAV MKCOL {} 返回 {s}：{body}",
                        dir_url
                    )));
                }
            }
        }
        Ok(())
    }

    fn strip_base_and_prefix(&self, href: &str) -> Option<String> {
        let decoded_href = percent_decode_path(href);
        let decoded_base = percent_decode_path(self.base_url.path()).trim_matches('/').to_string();
        let full_path = if decoded_href.starts_with("http://") || decoded_href.starts_with("https://")
        {
            Url::parse(&decoded_href)
                .ok()
                .map(|u| percent_decode_path(u.path()))?
        } else {
            decoded_href
        };
        let mut rel = full_path.trim_matches('/').to_string();
        if !decoded_base.is_empty() {
            if rel == decoded_base {
                rel.clear();
            } else if let Some(rest) = rel.strip_prefix(&format!("{decoded_base}/")) {
                rel = rest.to_string();
            }
        }
        let prefix = self.cfg.prefix.trim().trim_matches('/').replace('\\', "/");
        if !prefix.is_empty() {
            if rel == prefix {
                return None;
            }
            rel = rel.strip_prefix(&format!("{prefix}/"))?.to_string();
        }
        if rel.is_empty() { None } else { Some(rel) }
    }

    async fn propfind_depth(
        &self,
        url: &Url,
        depth: &str,
    ) -> Result<Result<Vec<PropItem>, StatusCode>, BackendError> {
        let propfind = Method::from_bytes(b"PROPFIND").unwrap();
        let headers = vec![
            (
                HeaderName::from_static("depth"),
                HeaderValue::from_str(depth).unwrap(),
            ),
            (
                CONTENT_TYPE,
                HeaderValue::from_static("application/xml; charset=utf-8"),
            ),
        ];
        let body = br#"<?xml version="1.0" encoding="utf-8"?><D:propfind xmlns:D="DAV:"><D:prop><D:resourcetype/><D:getcontentlength/><D:getetag/></D:prop></D:propfind>"#.to_vec();
        let resp = self
            .send_authed(propfind, url, headers, Some(body))
            .await?;
        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED {
            let text = resp.text().await.unwrap_or_default();
            return Err(BackendError::Unauthorized(format!(
                "WebDAV PROPFIND 鉴权失败：{text}"
            )));
        }
        if status == StatusCode::NOT_FOUND {
            return Ok(Ok(Vec::new()));
        }
        if status == StatusCode::FORBIDDEN || status == StatusCode::BAD_REQUEST {
            return Ok(Err(status));
        }
        if !status.is_success() && status.as_u16() != 207 {
            let text = resp.text().await.unwrap_or_default();
            return Err(BackendError::Io(format!(
                "WebDAV PROPFIND 返回 {status}：{text}"
            )));
        }
        let xml = resp
            .text()
            .await
            .map_err(|e| BackendError::Io(format!("读取 PROPFIND XML 失败：{e}")))?;
        Ok(Ok(parse_propfind_xml(&xml)))
    }
}

impl SyncStorageBackend for WebDavBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::WebDav
    }

    fn get_bytes<'a>(
        &'a self,
        rel_path: &'a str,
    ) -> BackendFuture<'a, Option<(Vec<u8>, Option<String>)>> {
        Box::pin(async move {
            let url = self.url_for_rel(rel_path, false)?;
            let resp = self.send_authed(Method::GET, &url, Vec::new(), None).await?;
            match resp.status() {
                StatusCode::NOT_FOUND => Ok(None),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Unauthorized(format!(
                        "WebDAV GET 鉴权失败：{body}"
                    )))
                }
                s if s.is_success() => {
                    let etag = resp
                        .headers()
                        .get(ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.trim_matches('"').to_string());
                    let bytes = resp
                        .bytes()
                        .await
                        .map_err(|e| BackendError::Io(format!("读取 WebDAV 响应失败：{e}")))?
                        .to_vec();
                    Ok(Some((bytes, etag)))
                }
                s => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Io(format!("WebDAV GET 返回 {s}：{body}")))
                }
            }
        })
    }

    fn put_bytes<'a>(
        &'a self,
        rel_path: &'a str,
        bytes: &'a [u8],
        opts: PutOptions,
    ) -> BackendFuture<'a, PutResult> {
        let payload = bytes.to_vec();
        Box::pin(async move {
            self.ensure_parent_dirs(rel_path).await?;
            let dst_url = self.url_for_rel(rel_path, false)?;

            // 1. 先上传到同目录临时文件
            let tmp_rel = format!(
                "{}.tmp-{}-{}",
                rel_path.trim_start_matches('/'),
                std::process::id(),
                rand::random::<u32>()
            );
            let tmp_url = self.url_for_rel(&tmp_rel, false)?;
            let put_tmp_resp = self
                .send_authed(
                    Method::PUT,
                    &tmp_url,
                    vec![(
                        CONTENT_TYPE,
                        HeaderValue::from_static("application/octet-stream"),
                    )],
                    Some(payload.clone()),
                )
                .await?;
            match put_tmp_resp.status() {
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    let body = put_tmp_resp.text().await.unwrap_or_default();
                    return Err(BackendError::Unauthorized(format!(
                        "WebDAV PUT 鉴权失败：{body}"
                    )));
                }
                s if !s.is_success() => {
                    let body = put_tmp_resp.text().await.unwrap_or_default();
                    return Err(BackendError::Io(format!(
                        "WebDAV 临时文件 PUT 返回 {s}：{body}"
                    )));
                }
                _ => {}
            }

            // 2. 用 MOVE 原子提交（带 Overwrite / If-Match 锁）
            let move_method = Method::from_bytes(b"MOVE").unwrap();
            let mut move_headers = vec![
                (
                    HeaderName::from_static("destination"),
                    HeaderValue::from_str(dst_url.as_str())
                        .map_err(|e| BackendError::Io(format!("Destination 头无效：{e}")))?,
                ),
                (
                    HeaderName::from_static("overwrite"),
                    HeaderValue::from_static(if opts.if_none_match { "F" } else { "T" }),
                ),
            ];
            if let Some(etag) = opts.expected_etag.as_deref() {
                let quoted = format!("\"{}\"", etag.trim_matches('"'));
                move_headers.push((
                    IF_MATCH,
                    HeaderValue::from_str(&quoted)
                        .map_err(|e| BackendError::Unsupported(format!("ETag 无效：{e}")))?,
                ));
            }
            let move_resp = self
                .send_authed(move_method, &tmp_url, move_headers, None)
                .await?;
            match move_resp.status() {
                s if s.is_success() => {
                    let etag = move_resp
                        .headers()
                        .get(ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.trim_matches('"').to_string());
                    Ok(PutResult { etag })
                }
                StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
                    let _ = self
                        .send_authed(Method::DELETE, &tmp_url, Vec::new(), None)
                        .await;
                    let body = move_resp.text().await.unwrap_or_default();
                    Err(BackendError::Conflict(format!(
                        "WebDAV MOVE 条件冲突：{body}"
                    )))
                }
                StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
                    let _ = self
                        .send_authed(Method::DELETE, &tmp_url, Vec::new(), None)
                        .await;
                    // 个别极简 WebDAV 实现不支持 MOVE 时退回条件 PUT
                    let mut put_headers = vec![(
                        CONTENT_TYPE,
                        HeaderValue::from_static("application/octet-stream"),
                    )];
                    if opts.if_none_match {
                        put_headers.push((IF_NONE_MATCH, HeaderValue::from_static("*")));
                    }
                    if let Some(etag) = opts.expected_etag.as_deref() {
                        let quoted = format!("\"{}\"", etag.trim_matches('"'));
                        put_headers.push((
                            IF_MATCH,
                            HeaderValue::from_str(&quoted).map_err(|e| {
                                BackendError::Unsupported(format!("ETag 无效：{e}"))
                            })?,
                        ));
                    }
                    let direct_resp = self
                        .send_authed(Method::PUT, &dst_url, put_headers, Some(payload))
                        .await?;
                    match direct_resp.status() {
                        s if s.is_success() => {
                            let etag = direct_resp
                                .headers()
                                .get(ETAG)
                                .and_then(|v| v.to_str().ok())
                                .map(|s| s.trim_matches('"').to_string());
                            Ok(PutResult { etag })
                        }
                        StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
                            let body = direct_resp.text().await.unwrap_or_default();
                            Err(BackendError::Conflict(format!(
                                "WebDAV 条件 PUT 冲突：{body}"
                            )))
                        }
                        s => {
                            let body = direct_resp.text().await.unwrap_or_default();
                            Err(BackendError::Io(format!("WebDAV PUT 返回 {s}：{body}")))
                        }
                    }
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    let _ = self
                        .send_authed(Method::DELETE, &tmp_url, Vec::new(), None)
                        .await;
                    let body = move_resp.text().await.unwrap_or_default();
                    Err(BackendError::Unauthorized(format!(
                        "WebDAV MOVE 鉴权失败：{body}"
                    )))
                }
                s => {
                    let _ = self
                        .send_authed(Method::DELETE, &tmp_url, Vec::new(), None)
                        .await;
                    let body = move_resp.text().await.unwrap_or_default();
                    Err(BackendError::Io(format!("WebDAV MOVE 返回 {s}：{body}")))
                }
            }
        })
    }

    fn list_prefix<'a>(&'a self, prefix: &'a str) -> BackendFuture<'a, Vec<BackendObject>> {
        Box::pin(async move {
            let start_url = self.url_for_rel(prefix, true)?;
            let mut items = Vec::new();
            match self.propfind_depth(&start_url, "infinity").await? {
                Ok(found) => items = found,
                Err(_) => {
                    // 服务端禁止 Depth: infinity 时改用广度优先 Depth: 1 逐层扫描
                    let mut queue = VecDeque::new();
                    queue.push_back(start_url.clone());
                    let mut visited = 0usize;
                    while let Some(dir_url) = queue.pop_front() {
                        visited += 1;
                        if visited > 512 {
                            break;
                        }
                        if let Ok(found) = self.propfind_depth(&dir_url, "1").await? {
                            let dir_path = percent_decode_path(dir_url.path())
                                .trim_end_matches('/')
                                .to_string();
                            for item in found {
                                let item_path = percent_decode_path(&item.href)
                                    .trim_end_matches('/')
                                    .to_string();
                                if item_path == dir_path {
                                    continue;
                                }
                                if item.is_dir {
                                    if let Some(rel) = self.strip_base_and_prefix(&item.href)
                                        && let Ok(sub_url) = self.url_for_rel(&rel, true)
                                    {
                                        queue.push_back(sub_url);
                                    }
                                } else {
                                    items.push(item);
                                }
                            }
                        }
                    }
                }
            }

            let mut out = Vec::new();
            for item in items {
                if item.is_dir {
                    continue;
                }
                if let Some(rel) = self.strip_base_and_prefix(&item.href) {
                    let file_name = rel.rsplit('/').next().unwrap_or(&rel);
                    if file_name.starts_with(".tmp-") || file_name.starts_with(".p2pcli-probe-") {
                        continue;
                    }
                    out.push(BackendObject {
                        path: rel,
                        size: item.size,
                        etag: item.etag,
                    });
                }
            }
            out.sort_by(|a, b| a.path.cmp(&b.path));
            out.dedup_by(|a, b| a.path == b.path);
            Ok(out)
        })
    }

    fn delete_path<'a>(&'a self, rel_path: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let url = self.url_for_rel(rel_path, false)?;
            let resp = self
                .send_authed(Method::DELETE, &url, Vec::new(), None)
                .await?;
            match resp.status() {
                StatusCode::NOT_FOUND => Ok(()),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Unauthorized(format!(
                        "WebDAV DELETE 鉴权失败：{body}"
                    )))
                }
                s if s.is_success() => Ok(()),
                s => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Io(format!("WebDAV DELETE 返回 {s}：{body}")))
                }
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
            let warning = (self.base_url.scheme() == "http").then(|| {
                "当前仅因您明确开启了「允许局域网明文 HTTP」而使用 HTTP，切勿用于公网传输。".to_string()
            });
            Ok(BackendTestReport {
                backend: BackendKind::WebDav,
                target: self.base_url.to_string(),
                readable: true,
                writable: true,
                object_count: objects.len(),
                warning,
                detail: "WebDAV 鉴权、目录创建与临时文件 MOVE 原子锁验证通过".into(),
            })
        })
    }
}

struct PropItem {
    href: String,
    is_dir: bool,
    size: u64,
    etag: Option<String>,
}

fn parse_propfind_xml(xml: &str) -> Vec<PropItem> {
    let mut out = Vec::new();
    let lower = xml.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some((open_idx, tag_end)) = find_ns_tag(&lower, pos, "response", false) {
        let Some((close_idx, close_end)) = find_ns_tag(&lower, tag_end, "response", true) else {
            break;
        };
        let block = &xml[open_idx..close_end];
        let block_lower = &lower[open_idx..close_end];
        if let Some(href) = extract_ns_tag_value(block, block_lower, "href") {
            let is_dir = block_lower.contains(":collection")
                || block_lower.contains("<collection")
                || href.ends_with('/');
            let size = extract_ns_tag_value(block, block_lower, "getcontentlength")
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            let etag = extract_ns_tag_value(block, block_lower, "getetag")
                .map(|s| s.trim().trim_matches('"').to_string())
                .filter(|s| !s.is_empty());
            out.push(PropItem {
                href: href.trim().to_string(),
                is_dir,
                size,
                etag,
            });
        }
        pos = close_idx + (close_end - close_idx);
    }
    out
}

fn find_ns_tag(lower_xml: &str, start: usize, local: &str, closing: bool) -> Option<(usize, usize)> {
    let mut i = start;
    while let Some(rel) = lower_xml[i..].find('<') {
        let open = i + rel;
        let Some(gt_rel) = lower_xml[open..].find('>') else {
            return None;
        };
        let close = open + gt_rel + 1;
        let inside = lower_xml[open + 1..close - 1].trim();
        let name = if closing {
            let Some(rest) = inside.strip_prefix('/') else {
                i = close;
                continue;
            };
            rest.split_whitespace().next().unwrap_or("")
        } else {
            if inside.starts_with('/') || inside.starts_with('?') || inside.starts_with('!') {
                i = close;
                continue;
            }
            inside
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
        };
        let tag_local = name.rsplit(':').next().unwrap_or(name);
        if tag_local == local {
            return Some((open, close));
        }
        i = close;
    }
    None
}

fn extract_ns_tag_value(xml: &str, lower_xml: &str, local: &str) -> Option<String> {
    let (_, open_end) = find_ns_tag(lower_xml, 0, local, false)?;
    let (close_start, _) = find_ns_tag(lower_xml, open_end, local, true)?;
    Some(
        xml[open_end..close_start]
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'"),
    )
}

fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 解析 `WWW-Authenticate: Digest ...` 并构造 RFC 2617 / RFC 7616 Digest Authorization 头。
fn build_digest_authorization(
    www_authenticate: &str,
    method: &str,
    uri: &str,
    username: &str,
    password: &str,
    nc: u32,
) -> Option<String> {
    let body = www_authenticate
        .trim()
        .strip_prefix("Digest ")
        .or_else(|| www_authenticate.trim().strip_prefix("digest "))?;
    let params = parse_digest_params(body);
    let realm = params.get("realm")?.as_str();
    let nonce = params.get("nonce")?.as_str();
    let algo = params
        .get("algorithm")
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_else(|| "MD5".to_string());
    let use_sha256 = algo.starts_with("SHA-256");

    let hash_fn = |input: &str| -> String {
        if use_sha256 {
            hex::encode(Sha256::digest(input.as_bytes()))
        } else {
            md5_hex(input.as_bytes())
        }
    };

    let cnonce_bytes: [u8; 8] = rand::random();
    let cnonce = hex::encode(cnonce_bytes);
    let mut ha1 = hash_fn(&format!("{username}:{realm}:{password}"));
    if algo.ends_with("-SESS") {
        ha1 = hash_fn(&format!("{ha1}:{nonce}:{cnonce}"));
    }
    let ha2 = hash_fn(&format!("{method}:{uri}"));
    let nc_hex = format!("{nc:08x}");

    let qop = params.get("qop").and_then(|q| {
        q.split(',')
            .map(str::trim)
            .find(|t| t.eq_ignore_ascii_case("auth"))
    });

    let response = if let Some(qop_val) = qop {
        hash_fn(&format!("{ha1}:{nonce}:{nc_hex}:{cnonce}:{qop_val}:{ha2}"))
    } else {
        hash_fn(&format!("{ha1}:{nonce}:{ha2}"))
    };

    let mut header = format!(
        "Digest username=\"{username}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", algorithm={algo}, response=\"{response}\""
    );
    if let Some(qop_val) = qop {
        header.push_str(&format!(", qop={qop_val}, nc={nc_hex}, cnonce=\"{cnonce}\""));
    }
    if let Some(opaque) = params.get("opaque") {
        header.push_str(&format!(", opaque=\"{opaque}\""));
    }
    Some(header)
}

fn parse_digest_params(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut cur = raw.trim();
    while !cur.is_empty() {
        let Some((k, rest)) = cur.split_once('=') else {
            break;
        };
        let key = k.trim().trim_start_matches(',').trim().to_ascii_lowercase();
        let rest = rest.trim_start();
        if let Some(after_q) = rest.strip_prefix('"') {
            if let Some(end_q) = after_q.find('"') {
                map.insert(key, after_q[..end_q].to_string());
                cur = after_q[end_q + 1..].trim_start_matches(',').trim();
            } else {
                break;
            }
        } else if let Some((val, next)) = rest.split_once(',') {
            map.insert(key, val.trim().to_string());
            cur = next.trim();
        } else {
            map.insert(key, rest.trim().to_string());
            break;
        }
    }
    map
}

/// 轻量 RFC 1321 MD5（仅用于兼容老式 WebDAV Digest 质询）。
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in chunk.chunks_exact(4).enumerate() {
            m[i] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    hex::encode(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_and_digest_and_propfind_parsing() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");

        let auth = build_digest_authorization(
            r#"Digest realm="p2pcli", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", qop="auth", algorithm="MD5""#,
            "GET",
            "/dav/p2pcli-vault/vault.meta.json",
            "alice",
            "app-pass",
            1,
        )
        .unwrap();
        assert!(auth.starts_with("Digest username=\"alice\""));
        assert!(auth.contains("qop=auth, nc=00000001"));

        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
        <d:multistatus xmlns:d="DAV:">
          <d:response>
            <d:href>/dav/p2pcli-vault/events/</d:href>
            <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
          </d:response>
          <d:response>
            <d:href>/dav/p2pcli-vault/events/ep1/1.vault</d:href>
            <d:propstat><d:prop><d:resourcetype/><d:getcontentlength>42</d:getcontentlength><d:getetag>"e1"</d:getetag></d:prop></d:propstat>
          </d:response>
        </d:multistatus>"#;
        let items = parse_propfind_xml(xml);
        assert_eq!(items.len(), 2);
        assert!(items[0].is_dir);
        assert!(!items[1].is_dir);
        assert_eq!(items[1].size, 42);
        assert_eq!(items[1].etag.as_deref(), Some("e1"));
    }
}
