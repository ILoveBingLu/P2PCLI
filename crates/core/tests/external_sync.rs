#![cfg(feature = "host")]

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use iroh::{EndpointAddr, SecretKey, TransportAddr};
use p2pcli_core::external_sync::backends::github::GithubBackend;
use p2pcli_core::external_sync::backends::s3::S3Backend;
use p2pcli_core::external_sync::backends::webdav::{WebDavBackend, md5_hex};
use p2pcli_core::external_sync::backends::{
    BackendConfig, BackendError, FolderConfig, GithubConfig, PutOptions, S3Config,
    SyncStorageBackend, WebDavConfig, validate_webdav_url,
};
use p2pcli_core::external_sync::crypto::{
    EncryptedVaultEvent, KdfParams, VaultMeta, aead_decrypt, aead_encrypt, derive_master_key,
    event_aad, secret_key_to_hex, sha256_hex, sign_bytes,
};
use p2pcli_core::external_sync::keyring::BackendSecrets;
use p2pcli_core::external_sync::merge::merge_vault_events;
use p2pcli_core::external_sync::totp::{
    EnrollmentMethod, SasRequestState, build_otpauth_uri, compute_sas_code, totp_code_at,
    verify_enrollment_cert,
};
use p2pcli_core::external_sync::{
    ExternalSyncService, RecentSyncRecord, SyncEventBody, SyncRole, assert_payload_clean,
};
use p2pcli_core::headless::{load_relay_pool, save_relay_pool};
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::identity::load_or_create_key;
use p2pcli_core::modules::{ModuleHost, ModuleId, modules_file_path};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::relay::{RelayEntry, RelayPoolConfig};
use p2pcli_core::store::{RecentDevice, RecentStore, TrustStore, now_secs};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-extsync-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct TestDelegate;

impl HostDelegate for TestDelegate {
    fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async move { Decision::Deny })
    }

    fn event(&self, _ev: HostEvent) {}
}

fn local_addr(node: &Node) -> EndpointAddr {
    let addrs = node
        .endpoint
        .bound_sockets()
        .into_iter()
        .filter(|s| s.is_ipv4())
        .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())));
    EndpointAddr::from_parts(node.id(), addrs)
}

async fn start_offline_node(dir: &Path, name: &str) -> Arc<Node> {
    let node = Node::start(
        NodeConfig {
            data_dir: dir.to_path_buf(),
            device_name: Some(name.into()),
            offline: true,
            lan: false,
            lan_visible: false,
            bind_ip: Some(Ipv4Addr::LOCALHOST.into()),
            ..Default::default()
        },
        Arc::new(TestDelegate),
    )
    .await
    .unwrap();
    node.external_sync.set_os_keyring_disabled(true);
    node
}

fn build_direct_service(dir: &Path) -> Arc<ExternalSyncService> {
    let modules = Arc::new(ModuleHost::open(dir));
    let recent = Arc::new(RecentStore::open(dir));
    let trust = Arc::new(TrustStore::open(dir));
    let paired = Arc::new(TrustStore::open_file(dir, "paired.json"));
    ExternalSyncService::new_without_os_keyring(dir, modules, recent, trust, paired)
}

fn collect_all_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            out.extend(collect_all_files(&p));
        } else if let Ok(bytes) = std::fs::read(&p) {
            out.push((p, bytes));
        }
    }
    out
}

fn bytes_contain_subseq(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[derive(Clone, Debug)]
struct HttpReq {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl HttpReq {
    fn path_only(&self) -> &str {
        self.target.split('?').next().unwrap_or(&self.target)
    }

    fn query_param(&self, key: &str) -> Option<String> {
        let q = self.target.split_once('?')?.1;
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=')
                && k == key
            {
                return Some(percent_decode(v));
            }
        }
        None
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(&name.to_ascii_lowercase()).map(String::as_str)
    }
}

#[derive(Clone, Debug)]
struct HttpResp {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResp {
    fn new(status: u16, reason: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            reason,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    fn with_header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
}

fn percent_decode(raw: &str) -> String {
    let mut out = Vec::with_capacity(raw.len());
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (
                (b[i + 1] as char).to_digit(16),
                (b[i + 2] as char).to_digit(16),
            )
        {
            out.push(((h << 4) | l) as u8);
            i += 3;
            continue;
        }
        if b[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(b[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<HttpReq> {
    let mut buf = Vec::<u8>::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let head_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head_str.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);

    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    Some(HttpReq {
        method,
        target,
        headers,
        body,
    })
}

async fn spawn_mock_http<F>(handler: F) -> (SocketAddr, tokio::task::JoinHandle<()>)
where
    F: Fn(HttpReq) -> HttpResp + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let h = handler.clone();
            tokio::spawn(async move {
                while let Some(req) = read_http_request(&mut stream).await {
                    let resp = h(req);
                    let mut raw = format!(
                        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: keep-alive\r\n",
                        resp.status,
                        resp.reason,
                        resp.body.len()
                    );
                    for (k, v) in resp.headers {
                        raw.push_str(&format!("{k}: {v}\r\n"));
                    }
                    raw.push_str("\r\n");
                    if stream.write_all(raw.as_bytes()).await.is_err() {
                        break;
                    }
                    if !resp.body.is_empty() && stream.write_all(&resp.body).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (addr, task)
}

#[tokio::test(flavor = "multi_thread")]
async fn e2ee_aad_tampering_and_hard_exclusion_guards() {
    // 1. Argon2id + XChaCha20-Poly1305 加解密、错误口令拒绝与 AAD 篡改拒绝
    let kdf = KdfParams::fast_for_test();
    let key = derive_master_key("correct-horse-battery-staple", &kdf).unwrap();
    let wrong_key = derive_master_key("wrong-passphrase-123", &kdf).unwrap();
    let sk = SecretKey::generate();
    let ep = sk.public().to_string();
    let bundle = p2pcli_core::external_sync::crypto::VaultRootBundle {
        root_secret_key_hex: secret_key_to_hex(&sk),
        totp_secret_b32: None,
        recovery_code_hashes: Vec::new(),
    };
    let meta = VaultMeta::create(&key, kdf, &ep, 1_700_000_000, &bundle).unwrap();
    assert!(meta.decrypt_bundle(&wrong_key).is_err());

    let plain = br#"{"hello":"vault"}"#;
    let mut ev = EncryptedVaultEvent::seal(
        &key,
        &sk,
        &meta.vault_id,
        1,
        None,
        1_700_000_001,
        0,
        plain,
    )
    .unwrap();
    assert_eq!(ev.verify_and_decrypt(&key).unwrap(), plain);
    assert!(ev.verify_and_decrypt(&wrong_key).is_err());

    // 同时验证 AEAD AAD 严格绑定 `(vault_id, schema_version, author_endpoint_id, seq)`：
    // 即便用合法密钥对修改后的 `seq` 重新签章，未同步改写 ciphertext 的 AEAD AAD 仍必然拒绝！
    let mut tampered_seq = ev.clone();
    tampered_seq.seq = 2;
    tampered_seq.signature_b64 = sign_bytes(&sk, &tampered_seq.canonical_digest());
    assert!(tampered_seq.verify_and_decrypt(&key).is_err());

    let mut tampered_vid = ev.clone();
    tampered_vid.vault_id = "v1-other-vault".into();
    tampered_vid.signature_b64 = sign_bytes(&sk, &tampered_vid.canonical_digest());
    assert!(tampered_vid.verify_and_decrypt(&key).is_err());

    // 直接校验 AAD 字符串改变导致 XChaCha20-Poly1305 解密失败
    let (nonce_b64, ct_b64) =
        aead_encrypt(&key, plain, &event_aad(&meta.vault_id, 1, &ep, 1)).unwrap();
    assert!(aead_decrypt(&key, &nonce_b64, &ct_b64, &event_aad(&meta.vault_id, 2, &ep, 1)).is_err());
    assert!(aead_decrypt(&key, &nonce_b64, &ct_b64, &event_aad(&meta.vault_id, 1, "other-ep", 1)).is_err());
    ev.seq = 1;

    // 2. 硬性防泄露黑名单守卫校验
    for forbidden_json in [
        br#"{"secret_access_key":"abc"}"#.as_slice(),
        br#"{"oauth_token":"tok"}"#.as_slice(),
        br#"{"root_secret_key_hex":"0011"}"#.as_slice(),
        br#"{"totp_secret_b32":"JBSW"}"#.as_slice(),
        br#"{"pairing_password":"pw"}"#.as_slice(),
        br#"{"saved_passwords":{"a":"b"}}"#.as_slice(),
    ] {
        assert!(assert_payload_clean(forbidden_json, &[]).is_err());
    }
    assert!(
        assert_payload_clean(
            br#"{"name":"AKIA_LITERAL_SECRET"}"#,
            &["AKIA_LITERAL_SECRET".to_string()],
        )
        .is_err()
    );

    // 3. 端到端写入外置目录后逐文件扫盘：外部存储中不得存在任何明文设备名/备注/中继、本机私钥或配对密码
    let local_dir = TempDirGuard::new("e2ee-local");
    let ext_dir = TempDirGuard::new("e2ee-ext");
    let local_sk = load_or_create_key(local_dir.path()).unwrap();
    let local_sk_hex = secret_key_to_hex(&local_sk);
    let peer_sk = SecretKey::generate();
    let peer_ep = peer_sk.public().to_string();

    let svc = build_direct_service(local_dir.path());
    svc.modules_ref_enable_for_test();
    let recent = RecentStore::open(local_dir.path());
    recent
        .upsert(RecentDevice {
            code: "998877665".into(),
            endpoint_id: peer_ep.clone(),
            name: "SECRET-DEV-ALPHA".into(),
            platform: "macos".into(),
            sort_at: 10,
            last_used: 10,
        })
        .unwrap();
    recent
        .set_device_remark(&peer_ep, "TOP-SECRET-REMARK-X9")
        .unwrap();
    recent
        .save_password(&peer_ep, "PAIR-PASS-DO-NOT-SYNC-777")
        .unwrap();
    save_relay_pool(
        local_dir.path(),
        RelayPoolConfig {
            include_official: true,
            entries: vec![
                RelayEntry {
                    id: "priv".into(),
                    name: "MyPrivateRelay".into(),
                    url: "https://my-private-relay.internal:8443".into(),
                    token: Some("relay-tok-123".into()),
                    tls_fingerprint: None,
                    enabled: true,
                    allow_screen: true,
                    max_screen_mbps: None,
                    quic_port: None,
                }
                .normalized(),
            ],
            device_preferred: BTreeMap::new(),
        },
    )
    .unwrap();

    // 重新通过同一 data_dir 构建 Service 并推送加密 Vault 到外置文件夹
    let svc = build_direct_service(local_dir.path());
    svc.init_vault("pass-e2ee-strong".into(), true, true, false)
        .await
        .unwrap();
    svc.configure_backend(
        BackendConfig::Folder(FolderConfig {
            path: ext_dir.path().to_string_lossy().to_string(),
        }),
        BackendSecrets::None,
        false,
    )
    .await
    .unwrap();
    let report = svc.push().await.unwrap();
    assert!(report.uploaded_events >= 1);

    let files = collect_all_files(ext_dir.path());
    assert!(!files.is_empty());
    let mut saw_event = false;
    let mut saw_snap = false;
    for (path, content) in &files {
        let pstr = path.to_string_lossy();
        if pstr.contains("events/") && pstr.ends_with(".vault") {
            saw_event = true;
        }
        if pstr.contains("snapshots/") && pstr.ends_with(".idx") {
            saw_snap = true;
        }
        for secret in [
            "SECRET-DEV-ALPHA",
            "998877665",
            "TOP-SECRET-REMARK-X9",
            "my-private-relay.internal",
            "PAIR-PASS-DO-NOT-SYNC-777",
            &local_sk_hex,
            &B64.encode(local_sk.to_bytes()),
        ] {
            assert!(
                !bytes_contain_subseq(content, secret.as_bytes()),
                "外置文件 {} 意外出现明文或私钥字面量: {secret}",
                path.display()
            );
        }
    }
    assert!(saw_event, "应生成加密事件文件 events/<ep>/<seq>.vault");
    assert!(saw_snap, "应生成加密快照索引 snapshots/<ep>-<epoch>.idx");
}

trait ServiceTestExt {
    fn modules_ref_enable_for_test(&self);
}

impl ServiceTestExt for ExternalSyncService {
    fn modules_ref_enable_for_test(&self) {
        let _ = ModuleHost::open_and_enable_for_test(self);
    }
}

trait ModuleHostTestExt {
    fn open_and_enable_for_test(svc: &ExternalSyncService) -> anyhow::Result<()>;
}

impl ModuleHostTestExt for ModuleHost {
    fn open_and_enable_for_test(_svc: &ExternalSyncService) -> anyhow::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn four_pure_credential_backends_and_concurrent_conflict_free_merge() {
    // =========================================================================
    // 1. Folder 后端：双设备离线各自追加写入 -> 零冲突收敛合并 + SnapshotIndex
    // =========================================================================
    let shared_folder = TempDirGuard::new("folder-shared");
    let dev_a_dir = TempDirGuard::new("folder-a");
    let dev_b_dir = TempDirGuard::new("folder-b");

    let svc_a = build_direct_service(dev_a_dir.path());
    let (st_a, two_fa) = svc_a
        .init_vault("folder-pass-88".into(), true, true, false)
        .await
        .unwrap();
    let two_fa = two_fa.unwrap();
    svc_a
        .configure_backend(
            BackendConfig::Folder(FolderConfig {
                path: shared_folder.path().to_string_lossy().to_string(),
            }),
            BackendSecrets::None,
            false,
        )
        .await
        .unwrap();

    // 写入 A 设备私有联系人与备注并推送（创建基础 Vault 与快照）
    let dev_alpha_ep = SecretKey::generate().public().to_string();
    let dev_beta_ep = SecretKey::generate().public().to_string();
    let recent_a = RecentStore::open(dev_a_dir.path());
    recent_a
        .upsert(RecentDevice {
            code: "111222333".into(),
            endpoint_id: dev_alpha_ep.clone(),
            name: "AlphaBox".into(),
            platform: "macos".into(),
            sort_at: 100,
            last_used: 100,
        })
        .unwrap();
    recent_a.set_device_remark(&dev_alpha_ep, "RemarkFromA").unwrap();
    let svc_a = build_direct_service(dev_a_dir.path());
    svc_a
        .unlock_vault("folder-pass-88".into(), false)
        .await
        .unwrap();
    svc_a.push().await.unwrap();

    // B 设备加入同一 Folder Vault（先配置 Folder 并拉取，然后解锁＋完成 TOTP 2FA）
    let svc_b = build_direct_service(dev_b_dir.path());
    svc_b
        .configure_backend(
            BackendConfig::Folder(FolderConfig {
                path: shared_folder.path().to_string_lossy().to_string(),
            }),
            BackendSecrets::None,
            false,
        )
        .await
        .unwrap();
    svc_b.pull(None).await.unwrap();
    svc_b
        .unlock_vault("folder-pass-88".into(), false)
        .await
        .unwrap();
    let code = totp_code_at(&two_fa.totp_secret_b32, now_secs()).unwrap();
    svc_b.verify_totp(&code).await.unwrap();

    // 现在离线模拟 A、B 并发写入各自变更后再推送到同一 Folder（零覆盖冲突）
    RecentStore::open(dev_b_dir.path())
        .upsert(RecentDevice {
            code: "444555666".into(),
            endpoint_id: dev_beta_ep.clone(),
            name: "BetaBox".into(),
            platform: "linux".into(),
            sort_at: 200,
            last_used: 200,
        })
        .unwrap();
    RecentStore::open(dev_b_dir.path())
        .set_device_remark(&dev_beta_ep, "RemarkFromB")
        .unwrap();

    let svc_b = build_direct_service(dev_b_dir.path());
    svc_b
        .unlock_vault("folder-pass-88".into(), false)
        .await
        .unwrap();
    svc_b.push().await.unwrap();

    // A 也独立追加新事件再推送
    RecentStore::open(dev_a_dir.path())
        .set_device_remark(&dev_alpha_ep, "RemarkFromA-v2")
        .unwrap();
    let svc_a = build_direct_service(dev_a_dir.path());
    svc_a
        .unlock_vault("folder-pass-88".into(), false)
        .await
        .unwrap();
    svc_a.push().await.unwrap();

    // 验证两台设备各自独立文件 events/<ep>/0000000001.vault 共存且双方 pull 后完全收敛
    let ep_a = st_a.local_endpoint_id.unwrap();
    let ep_b = svc_b.status().local_endpoint_id.unwrap();
    assert!(
        shared_folder
            .path()
            .join(format!("events/{ep_a}/0000000001.vault"))
            .exists()
    );
    assert!(
        shared_folder
            .path()
            .join(format!("events/{ep_b}/0000000001.vault"))
            .exists()
    );
    svc_a.pull(None).await.unwrap();
    svc_b.pull(None).await.unwrap();
    assert_eq!(RecentStore::open(dev_a_dir.path()).get("444555666").unwrap().name, "BetaBox");
    assert_eq!(RecentStore::open(dev_b_dir.path()).get("111222333").unwrap().name, "AlphaBox");
    assert_eq!(
        RecentStore::open(dev_a_dir.path()).remarks().get(&dev_beta_ep).unwrap().device,
        "RemarkFromB"
    );

    // =========================================================================
    // 2. S3 兼容后端：SigV4、If-None-Match 并发锁、分页 ListObjectsV2 XML 与全量推拉
    // =========================================================================
    let s3_store: Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>> = Default::default();
    let s3_sig_ok = Arc::new(Mutex::new(false));
    let s3_store_c = s3_store.clone();
    let s3_sig_c = s3_sig_ok.clone();
    let (s3_addr, s3_task) = spawn_mock_http(move |req| {
        let auth = req.header("authorization").unwrap_or("");
        if !auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIA_MOCK_TEST/")
            || req.header("x-amz-content-sha256").is_none()
            || req.header("x-amz-date").is_none()
        {
            return HttpResp::new(403, "Forbidden", "Missing SigV4");
        }
        *s3_sig_c.lock().unwrap() = true;
        let path = req.path_only().trim_start_matches('/');
        if req.method == "GET" && req.query_param("list-type").as_deref() == Some("2") {
            let prefix = req.query_param("prefix").unwrap_or_default();
            let store = s3_store_c.lock().unwrap();
            let matched: Vec<_> = store
                .iter()
                .filter(|(k, _)| {
                    let clean = k.strip_prefix("mock-bucket/").unwrap_or(k);
                    prefix.is_empty() || clean.starts_with(&prefix)
                })
                .map(|(k, (v, etag))| (k.clone(), v.len(), etag.clone()))
                .collect();
            let token = req.query_param("continuation-token");
            let (slice, next_tok) = if matched.len() > 2 && token.is_none() {
                (&matched[..2], Some("page2"))
            } else if token.as_deref() == Some("page2") && matched.len() > 2 {
                (&matched[2..], None)
            } else {
                (&matched[..], None)
            };
            let mut xml = String::from(r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult>"#);
            xml.push_str(&format!(
                "<IsTruncated>{}</IsTruncated>",
                if next_tok.is_some() { "true" } else { "false" }
            ));
            if let Some(nt) = next_tok {
                xml.push_str(&format!("<NextContinuationToken>{nt}</NextContinuationToken>"));
            }
            for (k, sz, etag) in slice {
                xml.push_str(&format!(
                    "<Contents><Key>{}</Key><Size>{}</Size><ETag>&quot;{}&quot;</ETag></Contents>",
                    xml_escape(k.strip_prefix("mock-bucket/").unwrap_or(k)),
                    sz,
                    xml_escape(etag)
                ));
            }
            xml.push_str("</ListBucketResult>");
            return HttpResp::new(200, "OK", xml);
        }

        let key = path.to_string();
        match req.method.as_str() {
            "GET" => {
                let store = s3_store_c.lock().unwrap();
                match store.get(&key) {
                    Some((bytes, etag)) => {
                        HttpResp::new(200, "OK", bytes.clone()).with_header("ETag", format!("\"{etag}\""))
                    }
                    None => HttpResp::new(404, "Not Found", ""),
                }
            }
            "PUT" => {
                let mut store = s3_store_c.lock().unwrap();
                if req.header("if-none-match") == Some("*") && store.contains_key(&key) {
                    return HttpResp::new(412, "Precondition Failed", "Exists");
                }
                if let Some(if_match) = req.header("if-match") {
                    let expected = if_match.trim_matches('"');
                    match store.get(&key) {
                        Some((_, cur)) if cur == expected => {}
                        _ => return HttpResp::new(412, "Precondition Failed", "ETag mismatch"),
                    }
                }
                let etag = sha256_hex(&req.body)[..16].to_string();
                store.insert(key, (req.body, etag.clone()));
                HttpResp::new(200, "OK", "").with_header("ETag", format!("\"{etag}\""))
            }
            "DELETE" => {
                s3_store_c.lock().unwrap().remove(&key);
                HttpResp::new(204, "No Content", "")
            }
            _ => HttpResp::new(405, "Method Not Allowed", ""),
        }
    })
    .await;

    let s3_cfg = S3Config {
        endpoint: format!("http://{s3_addr}"),
        bucket: "mock-bucket".into(),
        region: "auto".into(),
        prefix: "p2pcli-vault".into(),
        path_style: true,
    };
    let s3_backend = S3Backend::new(
        s3_cfg.clone(),
        "AKIA_MOCK_TEST".into(),
        "SECRET_MOCK_TEST".into(),
        None,
        None,
    )
    .unwrap();
    let put1 = s3_backend
        .put_bytes(
            "events/ep1/0000000001.vault",
            b"cipher-1",
            PutOptions {
                if_none_match: true,
                expected_etag: None,
            },
        )
        .await
        .unwrap();
    assert!(put1.etag.is_some());
    // 并发写同键必须触发 BackendError::Conflict
    let conflict = s3_backend
        .put_bytes(
            "events/ep1/0000000001.vault",
            b"cipher-dup",
            PutOptions {
                if_none_match: true,
                expected_etag: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(conflict, BackendError::Conflict(_)));
    // 插入多个对象触发 ListObjectsV2 分页（>2 个对象）
    s3_backend
        .put_bytes("events/ep1/0000000002.vault", b"c2", PutOptions::default())
        .await
        .unwrap();
    s3_backend
        .put_bytes("events/ep1/0000000003.vault", b"c3", PutOptions::default())
        .await
        .unwrap();
    let listed = s3_backend.list_prefix("events").await.unwrap();
    assert_eq!(listed.len(), 3);
    assert!(listed[0].etag.is_some());
    let s3_report = s3_backend.test_connection().await.unwrap();
    assert!(s3_report.readable && s3_report.writable);
    assert!(*s3_sig_ok.lock().unwrap());

    // 通过 ExternalSyncService 全流程推送并由第二节点从 S3 拉回
    let s3_node1 = TempDirGuard::new("s3-n1");
    let s3_node2 = TempDirGuard::new("s3-n2");
    let s3_svc1 = build_direct_service(s3_node1.path());
    s3_svc1.init_vault("s3-pass-99".into(), false, true, false).await.unwrap();
    s3_svc1
        .configure_backend(
            BackendConfig::S3(s3_cfg.clone()),
            BackendSecrets::S3 {
                access_key_id: "AKIA_MOCK_TEST".into(),
                secret_access_key: "SECRET_MOCK_TEST".into(),
                session_token: None,
            },
            false,
        )
        .await
        .unwrap();
    s3_svc1.push().await.unwrap();
    let s3_svc2 = build_direct_service(s3_node2.path());
    s3_svc2
        .configure_backend(
            BackendConfig::S3(s3_cfg),
            BackendSecrets::S3 {
                access_key_id: "AKIA_MOCK_TEST".into(),
                secret_access_key: "SECRET_MOCK_TEST".into(),
                session_token: None,
            },
            false,
        )
        .await
        .unwrap();
    let pulled_s3 = s3_svc2.pull(None).await.unwrap();
    assert!(pulled_s3.downloaded_events >= 1);
    s3_task.abort();

    // =========================================================================
    // 3. GitHub 私有仓库后端：Fine-grained PAT Mock API + 本地 bare git（Deploy Key/镜像模式）
    // =========================================================================
    let gh_files: Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>> = Default::default();
    let gh_files_c = gh_files.clone();
    let (gh_addr, gh_task) = spawn_mock_http(move |req| {
        if req.header("authorization") != Some("Bearer ghp_MOCK_PAT_999") {
            return HttpResp::new(401, "Unauthorized", "Bad PAT");
        }
        let path = req.path_only();
        if let Some(rel) = path.strip_prefix("/repos/hans/vault/contents/") {
            let decoded_rel = percent_decode(rel);
            let mut store = gh_files_c.lock().unwrap();
            match req.method.as_str() {
                "GET" => match store.get(&decoded_rel) {
                    Some((bytes, sha)) => {
                        let json = serde_json::json!({
                            "content": B64.encode(bytes),
                            "sha": sha,
                        });
                        HttpResp::new(200, "OK", json.to_string())
                    }
                    None => HttpResp::new(404, "Not Found", "{}"),
                },
                "PUT" => {
                    let v: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
                    let raw = B64.decode(v["content"].as_str().unwrap()).unwrap();
                    let req_sha = v.get("sha").and_then(|s| s.as_str());
                    match (store.get(&decoded_rel), req_sha) {
                        (Some(_), None) => return HttpResp::new(422, "Unprocessable Entity", "already exists"),
                        (Some((_, cur_sha)), Some(sent_sha)) if cur_sha != sent_sha => {
                            return HttpResp::new(409, "Conflict", "sha mismatch");
                        }
                        _ => {}
                    }
                    let new_sha = sha256_hex(&raw)[..16].to_string();
                    store.insert(decoded_rel, (raw, new_sha.clone()));
                    let json = serde_json::json!({ "content": { "sha": new_sha } });
                    HttpResp::new(201, "Created", json.to_string())
                }
                "DELETE" => {
                    store.remove(&decoded_rel);
                    HttpResp::new(200, "OK", "{}")
                }
                _ => HttpResp::new(405, "Method Not Allowed", ""),
            }
        } else if path.starts_with("/repos/hans/vault/git/trees/") {
            let store = gh_files_c.lock().unwrap();
            let tree: Vec<serde_json::Value> = store
                .iter()
                .map(|(p, (bytes, sha))| {
                    serde_json::json!({
                        "path": p,
                        "type": "blob",
                        "size": bytes.len(),
                        "sha": sha,
                    })
                })
                .collect();
            let json = serde_json::json!({ "tree": tree });
            HttpResp::new(200, "OK", json.to_string())
        } else {
            HttpResp::new(404, "Not Found", "")
        }
    })
    .await;

    let gh_mirror_tmp = TempDirGuard::new("gh-mirror");
    let gh_cfg = GithubConfig {
        repo_url: "hans/vault".into(),
        branch: "main".into(),
        prefix: "p2pcli-vault".into(),
        api_base_url: format!("http://{gh_addr}"),
    };
    let gh_backend = GithubBackend::new(
        gh_cfg.clone(),
        Some("ghp_MOCK_PAT_999".into()),
        None,
        None,
        gh_mirror_tmp.path().to_path_buf(),
    )
    .unwrap();
    gh_backend
        .put_bytes(
            "events/ep1/0000000001.vault",
            b"gh-cipher-1",
            PutOptions {
                if_none_match: true,
                expected_etag: None,
            },
        )
        .await
        .unwrap();
    let gh_conflict = gh_backend
        .put_bytes(
            "events/ep1/0000000001.vault",
            b"gh-cipher-dup",
            PutOptions {
                if_none_match: true,
                expected_etag: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(gh_conflict, BackendError::Conflict(_)));
    let gh_rep = gh_backend.test_connection().await.unwrap();
    assert!(gh_rep.readable && gh_rep.writable && gh_rep.object_count == 1);
    gh_task.abort();

    // Bare Git 仓库路径测试（对应 Deploy Key / Git 镜像同步路径）
    let bare_repo = TempDirGuard::new("bare-git");
    let status = Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(bare_repo.path())
        .status()
        .unwrap();
    assert!(status.success());
    let mirror_a = TempDirGuard::new("mirror-a");
    let mirror_b = TempDirGuard::new("mirror-b");
    let git_cfg = GithubConfig {
        repo_url: bare_repo.path().to_string_lossy().to_string(),
        branch: "main".into(),
        prefix: "p2pcli-vault".into(),
        api_base_url: "https://api.github.com".into(),
    };
    let g_a = GithubBackend::new(git_cfg.clone(), None, None, None, mirror_a.path().to_path_buf())
        .unwrap();
    let g_b = GithubBackend::new(git_cfg, None, None, None, mirror_b.path().to_path_buf())
        .unwrap();
    g_a.put_bytes(
        "events/ep_git/0000000001.vault",
        b"git-blob-1",
        PutOptions {
            if_none_match: true,
            expected_etag: None,
        },
    )
    .await
    .unwrap();
    let fetched_git = g_b.get_bytes("events/ep_git/0000000001.vault").await.unwrap();
    assert_eq!(fetched_git.unwrap().0, b"git-blob-1");
    let git_conflict = g_b
        .put_bytes(
            "events/ep_git/0000000001.vault",
            b"git-dup",
            PutOptions {
                if_none_match: true,
                expected_etag: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(git_conflict, BackendError::Conflict(_)));

    // =========================================================================
    // 4. WebDAV 后端：HTTPS 默认 / 公网 HTTP 拦截 / 仅内网 opt-in + Digest/Basic + MOVE Overwrite: F
    // =========================================================================
    assert!(validate_webdav_url("http://public.example.com/dav", false).is_err());
    assert!(validate_webdav_url("http://public.example.com/dav", true).is_err());
    assert!(validate_webdav_url("http://192.168.1.10/dav", false).is_err());
    assert!(validate_webdav_url("http://192.168.1.10/dav", true).is_ok());
    assert!(validate_webdav_url("https://dav.example.com/dav", false).is_ok());

    let dav_files: Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>> = Default::default();
    let dav_dirs: Arc<Mutex<BTreeSet<String>>> = Default::default();
    let dav_digest_used = Arc::new(Mutex::new(false));
    let dav_files_c = dav_files.clone();
    let dav_dirs_c = dav_dirs.clone();
    let dav_dig_c = dav_digest_used.clone();

    let (dav_addr, dav_task) = spawn_mock_http(move |req| {
        let auth = req.header("authorization").unwrap_or("");
        let expected_ha1 = md5_hex(b"alice:p2pcli:app-pass-dav");
        if auth.starts_with("Digest ") {
            // 校验响应摘要包含 username="alice" 与有效的 MD5 response
            if !auth.contains("username=\"alice\"") || !auth.contains("nonce=\"nonce123\"") {
                return HttpResp::new(401, "Unauthorized", "Bad Digest");
            }
            let mut resp_hex = "";
            let mut nc = "";
            let mut cnonce = "";
            let mut uri = "";
            for part in auth.trim_start_matches("Digest ").split(',') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    let val = v.trim().trim_matches('"');
                    match k.trim() {
                        "response" => resp_hex = val,
                        "nc" => nc = val,
                        "cnonce" => cnonce = val,
                        "uri" => uri = val,
                        _ => {}
                    }
                }
            }
            let ha2 = md5_hex(format!("{}:{uri}", req.method).as_bytes());
            let expected = md5_hex(format!("{expected_ha1}:nonce123:{nc}:{cnonce}:auth:{ha2}").as_bytes());
            if resp_hex != expected {
                return HttpResp::new(401, "Unauthorized", "Digest Mismatch");
            }
            *dav_dig_c.lock().unwrap() = true;
        } else if auth == "Bearer dav-tok-ok" {
            // allow bearer path too
        } else {
            return HttpResp::new(401, "Unauthorized", "Auth Required").with_header(
                "WWW-Authenticate",
                r#"Digest realm="p2pcli", nonce="nonce123", algorithm=MD5, qop="auth""#,
            );
        }

        let path = req.path_only().to_string();
        match req.method.as_str() {
            "MKCOL" => {
                dav_dirs_c.lock().unwrap().insert(path);
                HttpResp::new(201, "Created", "")
            }
            "PUT" => {
                let mut f = dav_files_c.lock().unwrap();
                let etag = sha256_hex(&req.body)[..12].to_string();
                f.insert(path, (req.body, etag.clone()));
                HttpResp::new(201, "Created", "").with_header("ETag", format!("\"{etag}\""))
            }
            "MOVE" => {
                let dst = req.header("destination").unwrap();
                let dst_path = url::Url::parse(dst)
                    .map(|u| u.path().to_string())
                    .unwrap_or_else(|_| dst.to_string());
                let overwrite = req.header("overwrite").unwrap_or("T");
                let mut f = dav_files_c.lock().unwrap();
                if overwrite == "F" && f.contains_key(&dst_path) {
                    return HttpResp::new(412, "Precondition Failed", "Target exists");
                }
                if let Some(if_match) = req.header("if-match") {
                    let expected = if_match.trim_matches('"');
                    match f.get(&dst_path) {
                        Some((_, cur)) if cur == expected => {}
                        _ => return HttpResp::new(412, "Precondition Failed", "ETag mismatch"),
                    }
                }
                let Some(val) = f.remove(&path) else {
                    return HttpResp::new(404, "Not Found", "");
                };
                let etag = val.1.clone();
                f.insert(dst_path, val);
                HttpResp::new(201, "Created", "").with_header("ETag", format!("\"{etag}\""))
            }
            "GET" => match dav_files_c.lock().unwrap().get(&path).cloned() {
                Some((bytes, etag)) => {
                    HttpResp::new(200, "OK", bytes).with_header("ETag", format!("\"{etag}\""))
                }
                None => HttpResp::new(404, "Not Found", ""),
            },
            "DELETE" => {
                dav_files_c.lock().unwrap().remove(&path);
                HttpResp::new(204, "No Content", "")
            }
            "PROPFIND" => {
                let prefix = path.trim_end_matches('/');
                let files = dav_files_c.lock().unwrap();
                let mut xml = String::from(r#"<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:">"#);
                xml.push_str(&format!(
                    "<D:response><D:href>{prefix}/</D:href><D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response>"
                ));
                for (p, (bytes, etag)) in files.iter() {
                    if p.starts_with(&format!("{prefix}/")) || prefix.is_empty() {
                        xml.push_str(&format!(
                            "<D:response><D:href>{}</D:href><D:propstat><D:prop><D:resourcetype/><D:getcontentlength>{}</D:getcontentlength><D:getetag>&quot;{}&quot;</D:getetag></D:prop></D:propstat></D:response>",
                            xml_escape(p),
                            bytes.len(),
                            xml_escape(etag),
                        ));
                    }
                }
                xml.push_str("</D:multistatus>");
                HttpResp::new(207, "Multi-Status", xml)
            }
            _ => HttpResp::new(405, "Method Not Allowed", ""),
        }
    })
    .await;

    let dav_cfg = WebDavConfig {
        base_url: format!("http://{dav_addr}/dav"),
        prefix: "p2pcli-vault".into(),
        allow_insecure_lan_http: true,
    };
    let dav_digest_backend = WebDavBackend::new(
        dav_cfg.clone(),
        Some("alice".into()),
        Some("app-pass-dav".into()),
        None,
        None,
    )
    .unwrap();
    dav_digest_backend
        .put_bytes(
            "events/ep_dav/0000000001.vault",
            b"dav-cipher-1",
            PutOptions {
                if_none_match: true,
                expected_etag: None,
            },
        )
        .await
        .unwrap();
    assert!(*dav_digest_used.lock().unwrap(), "必须完成 RFC HTTP Digest 质询握手");
    let dav_conflict = dav_digest_backend
        .put_bytes(
            "events/ep_dav/0000000001.vault",
            b"dav-dup",
            PutOptions {
                if_none_match: true,
                expected_etag: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(dav_conflict, BackendError::Conflict(_)));
    let dav_rep = dav_digest_backend.test_connection().await.unwrap();
    assert!(dav_rep.warning.is_some());
    assert!(dav_rep.readable && dav_rep.writable && dav_rep.object_count == 1);

    let dav_bearer_backend = WebDavBackend::new(
        dav_cfg,
        None,
        None,
        Some("dav-tok-ok".into()),
        None,
    )
    .unwrap();
    let dav_got = dav_bearer_backend
        .get_bytes("events/ep_dav/0000000001.vault")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(dav_got.0, b"dav-cipher-1");
    dav_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn single_anchor_p2p_whitelist_and_zero_credential_leakage() {
    let anchor_dir = TempDirGuard::new("p2p-anchor");
    let peer1_dir = TempDirGuard::new("p2p-peer1");
    let peer2_dir = TempDirGuard::new("p2p-peer2");

    // 起一个本地 S3 Mock 让 Anchor 使用极具辨识度的云端凭据字面量
    let s3_store: Arc<Mutex<BTreeMap<String, (Vec<u8>, String)>>> = Default::default();
    let s3_store_c = s3_store.clone();
    let (s3_addr, s3_task) = spawn_mock_http(move |req| {
        let path = req.path_only().trim_start_matches('/').to_string();
        if req.method == "GET" && req.query_param("list-type").as_deref() == Some("2") {
            let prefix = req.query_param("prefix").unwrap_or_default();
            let store = s3_store_c.lock().unwrap();
            let mut xml = String::from(r#"<?xml version="1.0"?><ListBucketResult><IsTruncated>false</IsTruncated>"#);
            for (k, (v, etag)) in store.iter() {
                let clean = k.strip_prefix("anchor-bkt/").unwrap_or(k);
                if prefix.is_empty() || clean.starts_with(&prefix) {
                    xml.push_str(&format!(
                        "<Contents><Key>{}</Key><Size>{}</Size><ETag>&quot;{}&quot;</ETag></Contents>",
                        xml_escape(clean),
                        v.len(),
                        xml_escape(etag),
                    ));
                }
            }
            xml.push_str("</ListBucketResult>");
            return HttpResp::new(200, "OK", xml);
        }
        match req.method.as_str() {
            "GET" => match s3_store_c.lock().unwrap().get(&path) {
                Some((b, e)) => HttpResp::new(200, "OK", b.clone()).with_header("ETag", format!("\"{e}\"")),
                None => HttpResp::new(404, "Not Found", ""),
            },
            "PUT" => {
                let mut st = s3_store_c.lock().unwrap();
                if req.header("if-none-match") == Some("*") && st.contains_key(&path) {
                    return HttpResp::new(412, "Precondition Failed", "");
                }
                let etag = sha256_hex(&req.body)[..12].to_string();
                st.insert(path, (req.body, etag.clone()));
                HttpResp::new(200, "OK", "").with_header("ETag", format!("\"{etag}\""))
            }
            "DELETE" => {
                s3_store_c.lock().unwrap().remove(&path);
                HttpResp::new(204, "No Content", "")
            }
            _ => HttpResp::new(405, "Method Not Allowed", ""),
        }
    })
    .await;

    let anchor = start_offline_node(anchor_dir.path(), "AnchorBox").await;
    let peer1 = start_offline_node(peer1_dir.path(), "Peer1Box").await;
    let peer2 = start_offline_node(peer2_dir.path(), "Peer2Unapproved").await;

    let anchor_id = anchor.id().to_string();
    let peer1_id = peer1.id().to_string();
    let peer2_id = peer2.id().to_string();

    anchor.external_sync.register_peer_addr(local_addr(&peer1));
    anchor.external_sync.register_peer_addr(local_addr(&peer2));
    peer1.external_sync.register_peer_addr(local_addr(&anchor));
    peer2.external_sync.register_peer_addr(local_addr(&anchor));

    // 开启模块 & 在底层传输允许 ALPN_PRESENCE 握手，外置同步边界由 2FA 与白名单独立把关
    for n in [&anchor, &peer1, &peer2] {
        n.modules()
            .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
            .unwrap();
    }
    anchor.host.trust.add(&peer1.id(), "Peer1Box", "macos").unwrap();
    anchor.host.trust.add(&peer2.id(), "Peer2Unapproved", "linux").unwrap();
    peer1.host.trust.add(&anchor.id(), "AnchorBox", "macos").unwrap();
    peer2.host.trust.add(&anchor.id(), "AnchorBox", "macos").unwrap();

    // Anchor 初始化 Vault 并配置哨兵云端凭据
    let anchor_ak = "AKIA_SENTINEL_ANCHOR_KEY_991";
    let anchor_sk = "SK_SENTINEL_ANCHOR_SECRET_882";
    anchor
        .external_sync
        .init_vault("cluster-pass-99".into(), false, true, false)
        .await
        .unwrap();
    anchor
        .external_sync
        .configure_backend(
            BackendConfig::S3(S3Config {
                endpoint: format!("http://{s3_addr}"),
                bucket: "anchor-bkt".into(),
                region: "auto".into(),
                prefix: "p2pcli-vault".into(),
                path_style: true,
            }),
            BackendSecrets::S3 {
                access_key_id: anchor_ak.into(),
                secret_access_key: anchor_sk.into(),
                session_token: None,
            },
            false,
        )
        .await
        .unwrap();

    // 通过 P2P SAS 让 Peer1 合法入网并加入 Anchor 分发白名单；Peer1 全程不配置云端后端
    let sas = peer1
        .external_sync
        .request_sas_enrollment(&anchor_id)
        .await
        .unwrap();
    anchor.external_sync.approve_sas(&sas.request_id, true).await.unwrap();
    let (_, enrolled, _) = peer1
        .external_sync
        .poll_sas_enrollment(&anchor_id, &sas.request_id)
        .await
        .unwrap();
    assert!(enrolled);
    peer1
        .external_sync
        .unlock_vault("cluster-pass-99".into(), false)
        .await
        .unwrap();
    peer1
        .external_sync
        .set_role(SyncRole::Peer, Some(anchor_id.clone()))
        .await
        .unwrap();
    anchor.external_sync.set_peer_allowed(&peer1_id, true).await.unwrap();

    // 在 Anchor 写入设备、备注与自建中继，推送外置并 P2P 分发给白名单成员
    let extra_ep = SecretKey::generate().public().to_string();
    anchor
        .recent
        .upsert(RecentDevice {
            code: "777888999".into(),
            endpoint_id: extra_ep.clone(),
            name: "StudioWorkstation".into(),
            platform: "linux".into(),
            sort_at: 300,
            last_used: 300,
        })
        .unwrap();
    anchor
        .recent
        .set_device_remark(&extra_ep, "AnchorNoteToPeer1")
        .unwrap();
    save_relay_pool(
        anchor_dir.path(),
        RelayPoolConfig {
            include_official: false,
            entries: vec![
                RelayEntry {
                    id: "anchor-r1".into(),
                    name: "AnchorCustomRelay".into(),
                    url: "https://anchor-relay.example:8443".into(),
                    token: None,
                    tls_fingerprint: None,
                    enabled: true,
                    allow_screen: true,
                    max_screen_mbps: None,
                    quic_port: None,
                }
                .normalized(),
            ],
            device_preferred: BTreeMap::new(),
        },
    )
    .unwrap();

    anchor.external_sync.push().await.unwrap();
    let dist = anchor.external_sync.distribute(None).await.unwrap();
    assert_eq!(dist.len(), 1);
    assert!(dist[0].ok && dist[0].endpoint_id == peer1_id);

    // 校验 Peer1 收齐明文合并状态且零云端凭证泄露
    let p1_st = peer1.external_sync.status();
    assert_eq!(p1_st.role, SyncRole::Peer);
    assert!(p1_st.backend.is_none());
    assert!(!p1_st.backend_has_secrets);
    assert_eq!(peer1.recent.get("777888999").unwrap().name, "StudioWorkstation");
    assert_eq!(
        peer1.recent.remarks().get(&extra_ep).unwrap().device,
        "AnchorNoteToPeer1"
    );
    let p1_relays = load_relay_pool(peer1_dir.path()).unwrap();
    assert!(
        p1_relays
            .entries
            .iter()
            .any(|e| e.url == "https://anchor-relay.example:8443")
    );
    for (p, content) in collect_all_files(peer1_dir.path()) {
        assert!(
            !bytes_contain_subseq(&content, anchor_ak.as_bytes()),
            "Peer1 文件 {} 泄露了 Anchor AccessKey!",
            p.display()
        );
        assert!(
            !bytes_contain_subseq(&content, anchor_sk.as_bytes()),
            "Peer1 文件 {} 泄露了 Anchor SecretKey!",
            p.display()
        );
    }

    // Peer1 离线修改备注并 Push -> 经 Anchor 加密中继落入 S3
    peer1
        .recent
        .set_device_remark(&extra_ep, "Peer1EditedNote")
        .unwrap();
    peer1.external_sync.push().await.unwrap();
    let expected_s3_key_suffix = format!("events/{peer1_id}/0000000001.vault");
    let mut relayed = false;
    for _ in 0..40 {
        if s3_store
            .lock()
            .unwrap()
            .keys()
            .any(|k| k.ends_with(&expected_s3_key_suffix))
        {
            relayed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(relayed, "Anchor 应自动将 Peer1 的密文事件中继上传到 S3");

    // 未授权 / 未入白名单的 Peer2 拉取或探测必须被拒绝
    let peer2_pull_err = peer2
        .external_sync
        .pull(Some(anchor_id.clone()))
        .await
        .unwrap_err();
    assert!(format!("{peer2_pull_err:#}").contains("2FA") || format!("{peer2_pull_err:#}").contains("拒绝"));
    let _ = peer2_id;
    s3_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn self_hosted_2fa_sas_totp_recovery_and_revocation_epoch() {
    let anchor_dir = TempDirGuard::new("2fa-anchor");
    let sas_dir = TempDirGuard::new("2fa-sas");
    let totp_dir = TempDirGuard::new("2fa-totp");
    let rec_dir = TempDirGuard::new("2fa-rec");
    let replay_dir = TempDirGuard::new("2fa-replay");
    let ext_backup = TempDirGuard::new("2fa-ext");

    let anchor = start_offline_node(anchor_dir.path(), "Anchor2FA").await;
    let sas_node = start_offline_node(sas_dir.path(), "SasJoiner").await;
    let anchor_id = anchor.id().to_string();
    let sas_id = sas_node.id().to_string();

    anchor.external_sync.register_peer_addr(local_addr(&sas_node));
    sas_node.external_sync.register_peer_addr(local_addr(&anchor));
    anchor
        .modules()
        .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
        .unwrap();
    sas_node
        .modules()
        .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
        .unwrap();
    anchor.host.trust.add(&sas_node.id(), "SasJoiner", "macos").unwrap();
    sas_node.host.trust.add(&anchor.id(), "Anchor2FA", "macos").unwrap();

    let (_, two_fa) = anchor
        .external_sync
        .init_vault("pass-2fa-test".into(), true, true, false)
        .await
        .unwrap();
    let two_fa = two_fa.unwrap();
    assert!(two_fa.otpauth_uri.starts_with("otpauth://totp/"));
    assert_eq!(two_fa.recovery_codes.len(), 8);
    assert_eq!(
        two_fa.otpauth_uri,
        build_otpauth_uri("P2PCLI", "Anchor2FA", &two_fa.totp_secret_b32)
    );

    anchor
        .external_sync
        .configure_backend(
            BackendConfig::Folder(FolderConfig {
                path: ext_backup.path().to_string_lossy().to_string(),
            }),
            BackendSecrets::None,
            false,
        )
        .await
        .unwrap();
    anchor
        .recent
        .set_device_remark(&sas_id, "BeforeRevoke")
        .unwrap();
    anchor.external_sync.push().await.unwrap();

    // 模式 A：P2P 6 位 SAS 核准
    let created = sas_node
        .external_sync
        .request_sas_enrollment(&anchor_id)
        .await
        .unwrap();
    let pending = anchor.external_sync.list_pending_sas();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].request.request_id, created.request_id);
    assert_eq!(pending[0].sas_code, created.sas_code);
    assert_eq!(
        created.sas_code,
        compute_sas_code(
            &two_fa.vault_id,
            &sas_id,
            &anchor_id,
            &pending[0].request.nonce_hex
        )
    );
    // 核准前无法入网与拉取
    let (state_before, enrolled_before, _) = sas_node
        .external_sync
        .poll_sas_enrollment(&anchor_id, &created.request_id)
        .await
        .unwrap();
    assert_eq!(state_before, SasRequestState::Pending);
    assert!(!enrolled_before);
    assert!(sas_node.external_sync.pull(Some(anchor_id.clone())).await.is_err());

    // 核准签发证书并验证
    let cert = anchor
        .external_sync
        .approve_sas(&created.request_id, true)
        .await
        .unwrap();
    assert_eq!(cert.method, EnrollmentMethod::P2pSas);
    let raw_meta: VaultMeta = serde_json::from_slice(
        &std::fs::read(ext_backup.path().join("vault.meta.json")).unwrap(),
    )
    .unwrap();
    let root_pk = raw_meta.verify_signature().unwrap();
    verify_enrollment_cert(&cert, &root_pk, &raw_meta.vault_id, &BTreeMap::new(), now_secs(), 0)
        .unwrap();

    let (state_after, enrolled_after, _) = sas_node
        .external_sync
        .poll_sas_enrollment(&anchor_id, &created.request_id)
        .await
        .unwrap();
    assert_eq!(state_after, SasRequestState::Approved);
    assert!(enrolled_after);
    sas_node
        .external_sync
        .unlock_vault("pass-2fa-test".into(), false)
        .await
        .unwrap();
    anchor.external_sync.set_peer_allowed(&sas_id, true).await.unwrap();
    sas_node.external_sync.pull(None).await.unwrap();

    // 模式 B：全新节点 TOTP 验证灾难恢复
    let rec_totp_node = start_offline_node(totp_dir.path(), "RecoveryTotpBox").await;
    rec_totp_node
        .external_sync
        .configure_backend(
            BackendConfig::Folder(FolderConfig {
                path: ext_backup.path().to_string_lossy().to_string(),
            }),
            BackendSecrets::None,
            false,
        )
        .await
        .unwrap();
    rec_totp_node.external_sync.pull(None).await.unwrap();
    let locked_st = rec_totp_node
        .external_sync
        .unlock_vault("pass-2fa-test".into(), false)
        .await
        .unwrap();
    assert!(locked_st.two_fa_pending && !locked_st.vault_unlocked);
    // 处于 two_fa_pending 时严禁 push
    assert!(rec_totp_node.external_sync.push().await.is_err());

    let valid_totp = totp_code_at(&two_fa.totp_secret_b32, now_secs()).unwrap();
    let bad_totp = if valid_totp == "000000" { "999999" } else { "000000" };
    assert!(rec_totp_node.external_sync.verify_totp(bad_totp).await.is_err());
    let totp_cert = rec_totp_node
        .external_sync
        .verify_totp(&valid_totp)
        .await
        .unwrap();
    assert_eq!(totp_cert.method, EnrollmentMethod::Totp);
    assert!(rec_totp_node.external_sync.status().vault_unlocked);

    // 模式 B：全新节点一次性恢复码验证 + 重放拦截
    let rec_code_node = build_direct_service(rec_dir.path());
    rec_code_node
        .configure_backend(
            BackendConfig::Folder(FolderConfig {
                path: ext_backup.path().to_string_lossy().to_string(),
            }),
            BackendSecrets::None,
            false,
        )
        .await
        .unwrap();
    rec_code_node.pull(None).await.unwrap();
    rec_code_node
        .unlock_vault("pass-2fa-test".into(), false)
        .await
        .unwrap();
    assert!(
        rec_code_node
            .verify_recovery_code("WRONG-RECOVERY-0000")
            .await
            .is_err()
    );
    let rec_cert = rec_code_node
        .verify_recovery_code(&two_fa.recovery_codes[0])
        .await
        .unwrap();
    assert_eq!(rec_cert.method, EnrollmentMethod::RecoveryCode);

    // 另一台设备从同一外置存储拉取后尝试重放同一恢复码 -> 必须拒绝
    let replay_node = build_direct_service(replay_dir.path());
    replay_node
        .configure_backend(
            BackendConfig::Folder(FolderConfig {
                path: ext_backup.path().to_string_lossy().to_string(),
            }),
            BackendSecrets::None,
            false,
        )
        .await
        .unwrap();
    replay_node.pull(None).await.unwrap();
    replay_node
        .unlock_vault("pass-2fa-test".into(), false)
        .await
        .unwrap();
    assert!(
        replay_node
            .verify_recovery_code(&two_fa.recovery_codes[0])
            .await
            .is_err()
    );

    // 设备撤销（revocation_epoch 单调递增）：踢除 SasJoiner
    let rev = anchor
        .external_sync
        .revoke_device(&sas_id, Some("Lost laptop".into()))
        .await
        .unwrap();
    assert!(rev.revocation_epoch >= 1);
    assert!(!anchor.host.trust.contains(&sas_node.id()));
    assert!(!anchor.host.paired.contains(&sas_node.id()));

    // 被撤销的 SasJoiner 不能再 pull，Anchor distribute 也拒绝向其分发
    assert!(sas_node.external_sync.pull(Some(anchor_id.clone())).await.is_err());
    let dist_revoked = anchor
        .external_sync
        .distribute(Some(sas_id.clone()))
        .await
        .unwrap();
    assert!(!dist_revoked[0].ok);

    // 其他组成员拉取后同样移除 SasJoiner，且在 merge 层拒绝对方后续篡改或写入事件
    rec_totp_node.external_sync.pull(None).await.unwrap();
    assert!(!rec_totp_node.host.trust.contains(&sas_node.id()));

    let sas_sk = load_or_create_key(sas_dir.path()).unwrap();
    let master = derive_master_key("pass-2fa-test", &raw_meta.kdf).unwrap();
    let forged_body = serde_json::to_vec(&SyncEventBody {
        recent: vec![RecentSyncRecord {
            endpoint_id: SecretKey::generate().public().to_string(),
            code: "123123123".into(),
            name: "InjectedAfterRevoke".into(),
            platform: "linux".into(),
            sort_at: 9999,
            last_used: 9999,
            address_hint: None,
            forgotten: false,
            updated_at: now_secs() + 100,
        }],
        ..Default::default()
    })
    .unwrap();
    let post_revoke_ev = EncryptedVaultEvent::seal(
        &master,
        &sas_sk,
        &raw_meta.vault_id,
        99,
        None,
        now_secs() + 100,
        0,
        &forged_body,
    )
    .unwrap();
    let merged = merge_vault_events(
        &raw_meta,
        &master,
        &[post_revoke_ev],
        &[],
        std::slice::from_ref(&rev),
        now_secs(),
    )
    .unwrap();
    assert!(!merged.rejected_events.is_empty());
    assert!(merged.recent.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_cost_default_and_clean_purge() {
    let dir = TempDirGuard::new("zero-cost-purge");
    let node = start_offline_node(dir.path(), "ZeroBox").await;

    // 1. 默认禁用状态：零触盘、无 modules/external_sync 目录
    let list = node.modules().list_modules();
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|m| !m.enabled && !m.data_exists));
    assert!(!modules_file_path(dir.path()).exists());
    assert!(!dir.path().join("modules").exists());

    // 2. 启用并写入加密状态与加密缓存后，执行 purge_module_data 彻底清除
    node.modules()
        .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
        .unwrap();
    node.external_sync
        .init_vault("purge-pass-123".into(), false, true, true)
        .await
        .unwrap();
    let ext_dir = TempDirGuard::new("purge-ext");
    node.external_sync
        .configure_backend(
            BackendConfig::S3(S3Config {
                endpoint: "https://example.r2.cloudflarestorage.com".into(),
                bucket: "bkt".into(),
                region: "auto".into(),
                prefix: "p2pcli-vault".into(),
                path_style: true,
            }),
            BackendSecrets::S3 {
                access_key_id: "AK".into(),
                secret_access_key: "SK".into(),
                session_token: None,
            },
            true,
        )
        .await
        .unwrap();
    let _ = ext_dir;
    assert!(dir.path().join("modules/external_sync").exists());
    assert!(dir.path().join("modules/external_sync/secrets.enc").exists());

    let purged = node
        .modules()
        .purge_module_data(ModuleId::ExternalSync)
        .unwrap();
    assert!(!purged.enabled);
    assert!(!purged.data_exists);
    assert!(!dir.path().join("modules/external_sync").exists());

    let st = node.external_sync.status();
    assert!(!st.module_enabled);
    assert!(!st.vault_initialized);
    assert!(!st.vault_unlocked);
}

#[tokio::test(flavor = "multi_thread")]
async fn tilde_paths_expand_and_peer_role_can_clear_pinned_anchor() {
    use p2pcli_core::external_sync::backends::expand_tilde_path;

    if let Some(home) = std::env::home_dir() {
        assert_eq!(expand_tilde_path("~"), home);
        assert_eq!(
            expand_tilde_path("  ~/Library/CloudStorage/GoogleDrive/vault "),
            home.join("Library/CloudStorage/GoogleDrive/vault")
        );
    }

    let dir = TempDirGuard::new("clear-anchor");
    let anchor = TempDirGuard::new("clear-anchor-peer");
    let node = start_offline_node(dir.path(), "PeerBox").await;
    let anchor_node = start_offline_node(anchor.path(), "AnchorBox").await;
    node.host
        .trust
        .add(&anchor_node.id(), "AnchorBox", "macos")
        .unwrap();

    node.modules()
        .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
        .unwrap();
    node.external_sync
        .set_role(SyncRole::Peer, Some(anchor_node.id().to_string()))
        .await
        .unwrap();
    assert_eq!(
        node.external_sync.status().anchor_endpoint_id.as_deref(),
        Some(anchor_node.id().to_string().as_str())
    );

    // 留空保存 Peer 角色时必须清空此前绑定的主 Anchor
    let cleared = node
        .external_sync
        .set_role(SyncRole::Peer, None)
        .await
        .unwrap();
    assert_eq!(cleared.role, SyncRole::Peer);
    assert_eq!(cleared.anchor_endpoint_id, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn e1_e5_auto_anchor_sas_reject_recent_merge_and_event() {
    use p2pcli_core::external_sync::service::SasApproveResult;

    struct SyncSpyDelegate {
        events: Mutex<Vec<String>>,
    }
    impl HostDelegate for SyncSpyDelegate {
        fn approve(&self, _req: IncomingRequest) -> BoxFuture<Decision> {
            Box::pin(async move { Decision::Allow { trust: false } })
        }
        fn event(&self, ev: HostEvent) {
            if let HostEvent::ExternalSyncChanged { reason, .. } = ev {
                self.events.lock().unwrap().push(reason);
            }
        }
    }

    let d_anchor = TempDirGuard::new("sync-e1-anchor");
    let d_peer = TempDirGuard::new("sync-e1-peer");
    let anchor_spy = Arc::new(SyncSpyDelegate {
        events: Mutex::new(Vec::new()),
    });
    let anchor = Node::start(
        NodeConfig {
            data_dir: d_anchor.path().to_path_buf(),
            device_name: Some("AnchorAuto".into()),
            offline: true,
            lan: false,
            lan_visible: false,
            bind_ip: Some(Ipv4Addr::LOCALHOST.into()),
            ..Default::default()
        },
        anchor_spy.clone(),
    )
    .await
    .unwrap();
    anchor.external_sync.set_os_keyring_disabled(true);

    let peer = start_offline_node(d_peer.path(), "PeerRecentOnly").await;
    // E4: peer 仅存在于 recent/paired，未加入 trusted.json，list_peers 仍须将其纳入可选锚点/成员列表
    anchor
        .recent
        .upsert_endpoint(&peer.id().to_string(), "PeerRecentOnly", "macos")
        .unwrap();
    anchor.host.paired.add(&peer.id(), "PeerRecentOnly", "macos").unwrap();

    anchor
        .modules()
        .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
        .unwrap();
    peer.modules()
        .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
        .unwrap();

    // E1: 新建 Vault 且 OS Keychain 禁用时，返回 degraded warning 且自动由 Off 升为 Anchor
    let (st, _two_fa, warning) = anchor
        .external_sync
        .init_vault_with_warning("auto-anchor-pass-99".into(), false, true, true)
        .await
        .unwrap();
    assert_eq!(st.role, SyncRole::Anchor);
    assert!(warning.is_some(), "disabled keyring must report fallback warning");

    let peers_list = anchor.external_sync.list_peers();
    assert!(
        peers_list.iter().any(|p| p.endpoint_id == peer.id().to_string()),
        "E4: recent/paired peer must appear in list_peers()"
    );

    // 锚点机与 peer 注册本地直连地址以发起真实 P2P SAS 请求
    anchor.external_sync.register_peer_addr(local_addr(&peer));
    peer.external_sync.register_peer_addr(local_addr(&anchor));
    anchor.host.trust.add(&peer.id(), "PeerRecentOnly", "macos").unwrap();
    peer.host.trust.add(&anchor.id(), "AnchorAuto", "macos").unwrap();

    let anchor_id = anchor.id().to_string();
    let created_rej = peer
        .external_sync
        .request_sas_enrollment(&anchor_id)
        .await
        .unwrap();
    assert!(
        anchor_spy
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e == "sas_request_received"),
        "Anchor receiving SAS enrollment request must emit ExternalSyncChanged"
    );

    let pending = anchor.external_sync.list_pending_sas();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].request.request_id, created_rej.request_id);

    // E5: 拒绝 SAS 必须返回 SasApproveResult::Rejected，触发 sas_rejected 事件，并让从机轮询看到 Rejected
    let rej = anchor
        .external_sync
        .decide_sas(&created_rej.request_id, false)
        .await
        .unwrap();
    assert!(matches!(rej, SasApproveResult::Rejected { .. }));
    assert!(
        anchor_spy
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e == "sas_rejected")
    );
    let poll_err = peer
        .external_sync
        .poll_sas_enrollment(&anchor_id, &created_rej.request_id)
        .await
        .expect_err("peer polling rejected SAS request must surface explicit rejection error");
    assert!(
        poll_err.to_string().contains("拒绝"),
        "unexpected error: {poll_err}"
    );

    // 二次申请并核准 -> Approved 且发出 sas_approved 事件，从机自动入网为 Peer
    let created_ok = peer
        .external_sync
        .request_sas_enrollment(&anchor_id)
        .await
        .unwrap();
    let ok = anchor
        .external_sync
        .decide_sas(&created_ok.request_id, true)
        .await
        .unwrap();
    assert!(matches!(ok, SasApproveResult::Approved(_)));
    assert!(
        anchor_spy
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e == "sas_approved")
    );
    let (state_ok, enrolled_ok, _) = peer
        .external_sync
        .poll_sas_enrollment(&anchor_id, &created_ok.request_id)
        .await
        .unwrap();
    assert_eq!(state_ok, SasRequestState::Approved);
    assert!(enrolled_ok);
    assert_eq!(peer.external_sync.status().role, SyncRole::Peer);
}

#[tokio::test(flavor = "multi_thread")]
async fn enrolled_auto_trust_grants_passwordless_access_and_revocation_immediately_denies() {
    use p2pcli_core::external_sync::service::SasApproveResult;

    let d_anchor = TempDirGuard::new("sync-autotrust-anchor");
    let d_peer_a = TempDirGuard::new("sync-autotrust-peera");
    let d_peer_b = TempDirGuard::new("sync-autotrust-peerb");
    let vault_dir = TempDirGuard::new("sync-autotrust-vault");

    let anchor = start_offline_node(d_anchor.path(), "AnchorWin").await;
    let peer_a = start_offline_node(d_peer_a.path(), "MacA").await;
    let peer_b = start_offline_node(d_peer_b.path(), "MacB").await;

    for n in [&anchor, &peer_a, &peer_b] {
        n.modules()
            .set_module_enabled_with_ack(ModuleId::ExternalSync, true, Some(true))
            .unwrap();
    }

    // 1. Anchor 初始化外置加密 Vault 并开启“新入网设备自动信任”
    anchor
        .external_sync
        .configure_backend(
            BackendConfig::Folder(FolderConfig {
                path: vault_dir.path().to_string_lossy().to_string(),
            }),
            BackendSecrets::None,
            false,
        )
        .await
        .unwrap();
    anchor
        .external_sync
        .init_vault("autotrust-pass-42".into(), false, true, false)
        .await
        .unwrap();
    anchor
        .external_sync
        .set_auto_allow_enrolled(true)
        .await
        .unwrap();

    // 确认三台机器的 trusted.json 初始均为空，且 TestDelegate 默认 Deny
    assert!(anchor.host.trust.list().is_empty());
    assert!(peer_a.host.trust.list().is_empty());
    assert!(peer_b.host.trust.list().is_empty());

    // 未入网前，Peer A 无密码连 Peer B 必须被拒绝（两者从未互相配对）
    let err_before = match peer_a.connect_addr(local_addr(&peer_b), None).await {
        Ok(_) => panic!("untrusted peer A must not connect to peer B passwordlessly before enrollment"),
        Err(e) => format!("{e:?}"),
    };
    assert!(
        err_before.contains("NeedPassword") || err_before.contains("Denied"),
        "unexpected pre-enrollment error: {err_before}"
    );

    // 2. 星型拓扑：Peer A 与 Peer B 各自仅与 Anchor 做过一次基础配对（A 与 B 之间完全未配对、且三方 trusted.json 均为空）
    anchor.host.paired.add(&peer_a.id(), "MacA", "macos").unwrap();
    anchor.host.paired.add(&peer_b.id(), "MacB", "macos").unwrap();
    peer_a.host.paired.add(&anchor.id(), "AnchorWin", "windows").unwrap();
    peer_b.host.paired.add(&anchor.id(), "AnchorWin", "windows").unwrap();
    anchor.external_sync.register_peer_addr(local_addr(&peer_a));
    anchor.external_sync.register_peer_addr(local_addr(&peer_b));
    peer_a.external_sync.register_peer_addr(local_addr(&anchor));
    peer_b.external_sync.register_peer_addr(local_addr(&anchor));

    let anchor_id = anchor.id().to_string();
    for peer in [&peer_a, &peer_b] {
        let req = peer
            .external_sync
            .request_sas_enrollment(&anchor_id)
            .await
            .unwrap();
        let res = anchor
            .external_sync
            .decide_sas(&req.request_id, true)
            .await
            .unwrap();
        assert!(matches!(res, SasApproveResult::Approved(_)));
        let (st, enrolled, _) = peer
            .external_sync
            .poll_sas_enrollment(&anchor_id, &req.request_id)
            .await
            .unwrap();
        assert_eq!(st, SasRequestState::Approved);
        assert!(enrolled);
    }

    // Anchor 推送最新入网成员证书，Peer A 与 Peer B 各自配置同一 Folder 后端并拉取合并
    anchor.external_sync.push().await.unwrap();
    for peer in [&peer_a, &peer_b] {
        peer.external_sync
            .configure_backend(
                BackendConfig::Folder(FolderConfig {
                    path: vault_dir.path().to_string_lossy().to_string(),
                }),
                BackendSecrets::None,
                false,
            )
            .await
            .unwrap();
        peer.external_sync
            .unlock_vault("autotrust-pass-42".into(), false)
            .await
            .unwrap();
        peer.external_sync.pull(None).await.unwrap();
    }

    // 3. 验证 auto_allow_enrolled_peers 已自动将 Anchor 与已入网兄弟机器写入信任并允许免密直连
    assert!(
        anchor
            .external_sync
            .is_enrolled_auto_trusted(&peer_a.id().to_string()),
        "anchor must auto-trust enrolled peer A"
    );
    assert!(
        peer_a
            .external_sync
            .is_enrolled_auto_trusted(&peer_b.id().to_string()),
        "peer A must auto-trust enrolled sibling peer B"
    );
    assert!(
        peer_a
            .external_sync
            .is_enrolled_auto_trusted(&anchor.id().to_string()),
        "peer A must auto-trust vault anchor"
    );
    assert!(
        peer_a.host.trust.contains(&peer_b.id()),
        "apply_merged_state must also populate trusted.json for enrolled sibling"
    );
    assert!(
        peer_a.host.trust.contains(&anchor.id()),
        "apply_merged_state must also populate trusted.json for anchor"
    );

    // 真实 QUIC 连接测试：Peer A -> Anchor 与 Peer A -> Peer B 无需配对密码直接放行
    let conn_a_anchor = match peer_a.connect_addr(local_addr(&anchor), None).await {
        Ok(c) => c,
        Err(e) => panic!("enrolled peer A must connect to anchor without pairing password: {e:?}"),
    };
    drop(conn_a_anchor);

    let conn_a_b = match peer_a.connect_addr(local_addr(&peer_b), None).await {
        Ok(c) => c,
        Err(e) => panic!("enrolled peer A must connect to sibling peer B without pairing password: {e:?}"),
    };
    drop(conn_a_b);

    // 4. Anchor 撤销 Peer B 后推送，Peer A 拉取后必须立刻拒绝 Peer B（即使残留 trust.json 条目）
    anchor
        .external_sync
        .revoke_device(&peer_b.id().to_string(), Some("compromised".into()))
        .await
        .unwrap();
    anchor.external_sync.push().await.unwrap();
    peer_a.external_sync.pull(None).await.unwrap();

    assert!(
        !peer_a
            .external_sync
            .is_enrolled_auto_trusted(&peer_b.id().to_string()),
        "revoked peer must not be auto-trusted"
    );
    // 即使人为在 trusted.json 遗留旧条目，host.rs 也必须因 is_peer_revoked 立即拒绝
    peer_a
        .host
        .trust
        .add(&peer_b.id(), "StaleMacB", "macos")
        .unwrap();
    let denied = match peer_b.connect_addr(local_addr(&peer_a), None).await {
        Ok(_) => panic!("revoked peer B must be denied even with stale trusted.json entry"),
        Err(e) => format!("{e:?}"),
    };
    assert!(
        denied.contains("Denied"),
        "expected Denied rejection for revoked peer, got: {denied}"
    );

    anchor.shutdown().await;
    peer_a.shutdown().await;
    peer_b.shutdown().await;
}
