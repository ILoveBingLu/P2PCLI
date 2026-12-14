//! S3 兼容对象存储后端（Cloudflare R2 / Backblaze B2 / AWS S3 / MinIO / 阿里云 OSS / 腾讯云 COS）。
//! 纯 Rust AWS Signature Version 4（HMAC-SHA256）实现，支持 `If-None-Match: *` 与 `If-Match` 原子条件锁。

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, ETAG, HOST, IF_MATCH, IF_NONE_MATCH, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, StatusCode};
use ring::hmac;
use sha2::{Digest, Sha256};
use url::Url;

use crate::external_sync::backends::{
    BackendError, BackendFuture, BackendKind, BackendObject, BackendTestReport, PutOptions,
    PutResult, S3Config, SyncStorageBackend, join_prefix,
};

pub struct S3Backend {
    cfg: S3Config,
    base_url: Url,
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    client: Client,
}

impl S3Backend {
    pub fn new(
        cfg: S3Config,
        access_key_id: String,
        secret_access_key: String,
        session_token: Option<String>,
        proxy_url: Option<&str>,
    ) -> Result<Self, BackendError> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let base_url = Url::parse(cfg.endpoint.trim())
            .map_err(|e| BackendError::Unsupported(format!("S3 Endpoint 无效：{e}")))?;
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
            access_key_id: access_key_id.trim().to_string(),
            secret_access_key: secret_access_key.trim().to_string(),
            session_token: session_token
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            client,
        })
    }

    fn build_object_request_parts(
        &self,
        object_key: Option<&str>,
        query_params: &[(&str, &str)],
    ) -> Result<(Url, String, String), BackendError> {
        let mut url = self.base_url.clone();
        let base_path = self.base_url.path().trim_matches('/');
        let bucket = self.cfg.bucket.trim();
        let host_header = if self.cfg.path_style {
            let host = self
                .base_url
                .host_str()
                .ok_or_else(|| BackendError::Unsupported("S3 Endpoint 缺少主机名".into()))?;
            match self.base_url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            }
        } else {
            let host = self
                .base_url
                .host_str()
                .ok_or_else(|| BackendError::Unsupported("S3 Endpoint 缺少主机名".into()))?;
            let virt_host = format!("{bucket}.{host}");
            url.set_host(Some(&virt_host))
                .map_err(|e| BackendError::Unsupported(format!("构建虚拟主机名失败：{e}")))?;
            match self.base_url.port() {
                Some(port) => format!("{virt_host}:{port}"),
                None => virt_host,
            }
        };

        let mut segments = Vec::new();
        if !base_path.is_empty() {
            segments.extend(base_path.split('/').filter(|s| !s.is_empty()));
        }
        if self.cfg.path_style {
            segments.push(bucket);
        }
        if let Some(key) = object_key {
            for seg in key.split('/').filter(|s| !s.is_empty()) {
                segments.push(seg);
            }
        }
        let encoded_path = if segments.is_empty() {
            "/".to_string()
        } else {
            let joined = segments
                .iter()
                .map(|s| uri_encode(s, true))
                .collect::<Vec<_>>()
                .join("/");
            format!("/{joined}")
        };
        url.set_path(&encoded_path);

        let mut sorted_q: Vec<(String, String)> = query_params
            .iter()
            .map(|(k, v)| (uri_encode(k, true), uri_encode(v, true)))
            .collect();
        sorted_q.sort();
        let canonical_query = sorted_q
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        if canonical_query.is_empty() {
            url.set_query(None);
        } else {
            url.set_query(Some(&canonical_query));
        }

        Ok((url, encoded_path, host_header))
    }

    fn sign_headers(
        &self,
        method: &Method,
        canonical_uri: &str,
        canonical_query: &str,
        host_header: &str,
        body: &[u8],
        extra: Vec<(HeaderName, HeaderValue)>,
    ) -> Result<HeaderMap, BackendError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (date_stamp, amz_date) = utc_amz_timestamps(now);
        let payload_hash = hex::encode(Sha256::digest(body));

        let mut headers = HeaderMap::new();
        headers.insert(
            HOST,
            HeaderValue::from_str(host_header)
                .map_err(|e| BackendError::Unsupported(format!("Host 请求头无效：{e}")))?,
        );
        headers.insert(
            HeaderName::from_static("x-amz-date"),
            HeaderValue::from_str(&amz_date).unwrap(),
        );
        headers.insert(
            HeaderName::from_static("x-amz-content-sha256"),
            HeaderValue::from_str(&payload_hash).unwrap(),
        );
        if let Some(tok) = &self.session_token {
            headers.insert(
                HeaderName::from_static("x-amz-security-token"),
                HeaderValue::from_str(tok)
                    .map_err(|e| BackendError::Unsupported(format!("SessionToken 无效：{e}")))?,
            );
        }
        for (k, v) in extra {
            headers.insert(k, v);
        }

        let mut signed_pairs: Vec<(String, String)> = headers
            .iter()
            .filter_map(|(k, v)| {
                let name = k.as_str().to_ascii_lowercase();
                if name == "host"
                    || name.starts_with("x-amz-")
                    || name == "content-type"
                    || name == "if-match"
                    || name == "if-none-match"
                {
                    let val = v.to_str().ok()?.trim().to_string();
                    Some((name, val))
                } else {
                    None
                }
            })
            .collect();
        signed_pairs.sort_by(|a, b| a.0.cmp(&b.0));

        let canonical_headers = signed_pairs
            .iter()
            .map(|(k, v)| format!("{k}:{v}\n"))
            .collect::<String>();
        let signed_headers = signed_pairs
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>()
            .join(";");

        let canonical_request = format!(
            "{}\n{}\n{}\n{}\n{}\n{}",
            method.as_str(),
            canonical_uri,
            canonical_query,
            canonical_headers,
            signed_headers,
            payload_hash
        );
        let region = self.cfg.region.trim();
        let scope = format!("{date_stamp}/{region}/s3/aws4_request");
        let canonical_hash = hex::encode(Sha256::digest(canonical_request.as_bytes()));
        let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{canonical_hash}");

        let k_secret = format!("AWS4{}", self.secret_access_key);
        let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes());
        let k_region = hmac_sha256(&k_date, region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"s3");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
            self.access_key_id, scope, signed_headers, signature
        );
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&auth)
                .map_err(|e| BackendError::Io(format!("构造 Authorization 失败：{e}")))?,
        );
        Ok(headers)
    }

    async fn send_signed(
        &self,
        method: Method,
        object_key: Option<&str>,
        query_params: &[(&str, &str)],
        body: Vec<u8>,
        extra: Vec<(HeaderName, HeaderValue)>,
    ) -> Result<reqwest::Response, BackendError> {
        let (url, canonical_uri, host_header) =
            self.build_object_request_parts(object_key, query_params)?;
        let canonical_query = url.query().unwrap_or("").to_string();
        let headers = self.sign_headers(
            &method,
            &canonical_uri,
            &canonical_query,
            &host_header,
            &body,
            extra,
        )?;
        self.client
            .request(method, url)
            .headers(headers)
            .body(body)
            .send()
            .await
            .map_err(|e| BackendError::Io(format!("S3 请求失败：{e}")))
    }

    fn strip_prefix<'a>(&self, full_key: &'a str) -> Option<&'a str> {
        let p = self.cfg.prefix.trim().trim_matches('/').replace('\\', "/");
        if p.is_empty() {
            Some(full_key.trim_start_matches('/'))
        } else {
            full_key
                .trim_start_matches('/')
                .strip_prefix(&format!("{p}/"))
        }
    }
}

impl SyncStorageBackend for S3Backend {
    fn kind(&self) -> BackendKind {
        BackendKind::S3
    }

    fn get_bytes<'a>(
        &'a self,
        rel_path: &'a str,
    ) -> BackendFuture<'a, Option<(Vec<u8>, Option<String>)>> {
        Box::pin(async move {
            let key = join_prefix(&self.cfg.prefix, rel_path)?;
            let resp = self
                .send_signed(Method::GET, Some(&key), &[], Vec::new(), Vec::new())
                .await?;
            match resp.status() {
                StatusCode::NOT_FOUND => Ok(None),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Unauthorized(format!("S3 拒绝访问：{body}")))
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
                        .map_err(|e| BackendError::Io(format!("读取 S3 响应失败：{e}")))?
                        .to_vec();
                    Ok(Some((bytes, etag)))
                }
                s => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Io(format!("S3 GET 返回 {s}：{body}")))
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
            let key = join_prefix(&self.cfg.prefix, rel_path)?;
            let mut extra = vec![(
                CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            )];
            if opts.if_none_match {
                extra.push((IF_NONE_MATCH, HeaderValue::from_static("*")));
            }
            if let Some(etag) = opts.expected_etag.as_deref() {
                let quoted = format!("\"{}\"", etag.trim_matches('"'));
                let hv = HeaderValue::from_str(&quoted)
                    .map_err(|e| BackendError::Unsupported(format!("ETag 格式无效：{e}")))?;
                extra.push((IF_MATCH, hv));
            }
            let resp = self
                .send_signed(Method::PUT, Some(&key), &[], payload, extra)
                .await?;
            match resp.status() {
                StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Conflict(format!("S3 条件写入冲突：{body}")))
                }
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Unauthorized(format!("S3 拒绝写入：{body}")))
                }
                s if s.is_success() => {
                    let etag = resp
                        .headers()
                        .get(ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.trim_matches('"').to_string());
                    Ok(PutResult { etag })
                }
                s => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Io(format!("S3 PUT 返回 {s}：{body}")))
                }
            }
        })
    }

    fn list_prefix<'a>(&'a self, prefix: &'a str) -> BackendFuture<'a, Vec<BackendObject>> {
        Box::pin(async move {
            let full_prefix = if prefix.trim().is_empty() {
                self.cfg.prefix.trim().trim_matches('/').to_string()
            } else {
                join_prefix(&self.cfg.prefix, prefix)?
            };
            let mut out = Vec::new();
            let mut token: Option<String> = None;
            loop {
                let mut params = vec![("list-type", "2"), ("prefix", full_prefix.as_str())];
                let token_owned;
                if let Some(t) = token.as_ref() {
                    token_owned = t.clone();
                    params.push(("continuation-token", token_owned.as_str()));
                }
                let resp = self
                    .send_signed(Method::GET, None, &params, Vec::new(), Vec::new())
                    .await?;
                if resp.status() == StatusCode::UNAUTHORIZED || resp.status() == StatusCode::FORBIDDEN
                {
                    let body = resp.text().await.unwrap_or_default();
                    return Err(BackendError::Unauthorized(format!("S3 列举拒绝：{body}")));
                }
                if !resp.status().is_success() {
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    return Err(BackendError::Io(format!(
                        "S3 ListObjectsV2 返回 {status}：{body}"
                    )));
                }
                let xml = resp
                    .text()
                    .await
                    .map_err(|e| BackendError::Io(format!("读取 S3 XML 失败：{e}")))?;
                let page = parse_list_objects_v2(&xml);
                for item in page.objects {
                    if let Some(rel) = self.strip_prefix(&item.path) {
                        out.push(BackendObject {
                            path: rel.to_string(),
                            size: item.size,
                            etag: item.etag,
                        });
                    }
                }
                if page.is_truncated && page.next_continuation_token.is_some() {
                    token = page.next_continuation_token;
                } else {
                    break;
                }
            }
            out.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(out)
        })
    }

    fn delete_path<'a>(&'a self, rel_path: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let key = join_prefix(&self.cfg.prefix, rel_path)?;
            let resp = self
                .send_signed(Method::DELETE, Some(&key), &[], Vec::new(), Vec::new())
                .await?;
            match resp.status() {
                StatusCode::NOT_FOUND => Ok(()),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Unauthorized(format!("S3 删除拒绝：{body}")))
                }
                s if s.is_success() => Ok(()),
                s => {
                    let body = resp.text().await.unwrap_or_default();
                    Err(BackendError::Io(format!("S3 DELETE 返回 {s}：{body}")))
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
            Ok(BackendTestReport {
                backend: BackendKind::S3,
                target: format!("{} / {}", self.cfg.endpoint.trim(), self.cfg.bucket.trim()),
                readable: true,
                writable: true,
                object_count: objects.len(),
                warning: None,
                detail: "S3 SigV4 鉴权、对象列表与条件原子写入（If-None-Match）验证通过".into(),
            })
        })
    }
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let k = hmac::Key::new(hmac::HMAC_SHA256, key);
    let tag = hmac::sign(&k, msg);
    let mut out = [0u8; 32];
    out.copy_from_slice(tag.as_ref());
    out
}

fn uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved || (!encode_slash && *b == b'/') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Howard Hinnant civil-from-days 算法：将 Unix 秒转换为 `(YYYYMMDD, YYYYMMDDTHHMMSSZ)`。
pub fn utc_amz_timestamps(unix_secs: u64) -> (String, String) {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    let date_stamp = format!("{year:04}{m:02}{d:02}");
    let amz_date = format!("{date_stamp}T{hour:02}{min:02}{sec:02}Z");
    (date_stamp, amz_date)
}

struct ListPage {
    objects: Vec<BackendObject>,
    is_truncated: bool,
    next_continuation_token: Option<String>,
}

fn parse_list_objects_v2(xml: &str) -> ListPage {
    let mut objects = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<Contents>") {
        let after = &rest[start + "<Contents>".len()..];
        let Some(end) = after.find("</Contents>") else {
            break;
        };
        let block = &after[..end];
        if let Some(key) = extract_xml_tag(block, "Key") {
            let size = extract_xml_tag(block, "Size")
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let etag = extract_xml_tag(block, "ETag")
                .map(|e| xml_unescape(e.trim()).trim_matches('"').to_string());
            objects.push(BackendObject {
                path: xml_unescape(&key),
                size,
                etag,
            });
        }
        rest = &after[end + "</Contents>".len()..];
    }
    let is_truncated = extract_xml_tag(xml, "IsTruncated")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    let next_continuation_token = extract_xml_tag(xml, "NextContinuationToken")
        .map(|s| xml_unescape(s.trim()))
        .filter(|s| !s.is_empty());
    ListPage {
        objects,
        is_truncated,
        next_continuation_token,
    }
}

pub(crate) fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].to_string())
}

pub(crate) fn xml_unescape(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_timestamp_and_xml_list_parser() {
        assert_eq!(
            utc_amz_timestamps(1_700_000_000),
            ("20231114".to_string(), "20231114T221320Z".to_string())
        );

        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <ListBucketResult>
          <IsTruncated>true</IsTruncated>
          <NextContinuationToken>tok&amp;1</NextContinuationToken>
          <Contents><Key>p2pcli-vault/events/ep1/1.vault</Key><Size>128</Size><ETag>&quot;abc&quot;</ETag></Contents>
        </ListBucketResult>"#;
        let page = parse_list_objects_v2(xml);
        assert!(page.is_truncated);
        assert_eq!(page.next_continuation_token.as_deref(), Some("tok&1"));
        assert_eq!(page.objects.len(), 1);
        assert_eq!(page.objects[0].path, "p2pcli-vault/events/ep1/1.vault");
        assert_eq!(page.objects[0].size, 128);
        assert_eq!(page.objects[0].etag.as_deref(), Some("abc"));
    }
}
