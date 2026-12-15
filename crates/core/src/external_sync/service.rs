//! 外置加密同步与自托管二次验证核心服务与宿主钩子实现。
//! 严格恪守 Stage 1 零侵入契约：模块关闭或未配置时不触盘创建目录、不派生网络请求、不读取额外凭据。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, Weak};

use anyhow::{Context, Result, anyhow, bail};
use iroh::endpoint::Connection;
use iroh::{EndpointAddr, EndpointId, PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tracing::{debug, info, warn};
use zeroize::Zeroize;

use crate::external_sync::backends::{
    BackendConfig, BackendError, BackendTestReport, PutOptions, SyncStorageBackend, build_backend,
    normalize_rel_path,
};
use crate::external_sync::crypto::{
    EncryptedVaultEvent, KdfParams, MasterKey, SnapshotIndex, VAULT_SCHEMA_VERSION, VaultMeta,
    VaultRootBundle, aead_encrypt, derive_master_key, secret_key_to_hex, sha256_hex, sign_bytes,
    snapshot_aad,
};
use crate::external_sync::keyring::{BackendSecrets, SecretStore, SecretStoreKind};
use crate::external_sync::merge::{MergedVaultState, merge_vault_events};
use crate::external_sync::p2p::{
    EncryptedVaultBlob, SyncProbeMsg, SyncProbeReply, send_sync_probe, serialize_clean_reply,
};
use crate::external_sync::totp::{
    DeviceEnrollmentCert, EnrollmentMethod, PendingSasRecord, SAS_REQUEST_TTL_SECS,
    SasEnrollRequest, SasRequestState, SignedRevocation, build_otpauth_uri,
    device_fingerprint_short, generate_recovery_codes, generate_totp_secret, sign_enrollment_cert,
    verify_enrollment_cert, verify_recovery_code_hash, verify_totp_code,
};
use crate::external_sync::{
    EXTERNAL_SYNC_MODULE_ID, PeerDistributeResult, RecentSyncRecord, RemarkSyncRecord,
    SasRequestCreated, SyncEventBody, SyncPeerView, SyncPrefsRecord, SyncPushPullReport, SyncRole,
    SyncRpcRequest, SyncRpcResponse, SyncStatusView, TrustListKind, TrustSyncRecord,
    TwoFaSetupOutput, assert_payload_clean,
};
use crate::headless::{load_node_config, load_relay_pool, save_relay_pool};
use crate::identity::load_or_create_key;
use crate::modules::{ModuleContext, ModuleHook, ModuleHost};
use crate::node::Node;
use crate::presence::connect as connect_presence;
use crate::store::{RecentDevice, RecentStore, TrustStore, now_secs, write_private};

const STATE_FILE: &str = "state.json";
const VAULT_META_FILE: &str = "vault.meta.json";
const CERTS_BLOB_FILE: &str = "certs.vault";
const REVOCATIONS_BLOB_FILE: &str = "revocations.vault";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedSyncState {
    #[serde(default)]
    role: SyncRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor_endpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backend: Option<BackendConfig>,
    #[serde(default)]
    allow_encrypted_cache: bool,
    #[serde(default)]
    auto_allow_enrolled_peers: bool,
    #[serde(default)]
    allowed_peers: BTreeSet<String>,
    #[serde(default)]
    denied_peers: BTreeSet<String>,
    #[serde(default)]
    local_seq: u64,
    #[serde(default)]
    snapshot_epoch: u64,
    #[serde(default)]
    revocation_epoch: u64,
    #[serde(default)]
    certs_revision: u64,
    #[serde(default)]
    revocations_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_cert: Option<DeviceEnrollmentCert>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_sync_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    #[serde(default)]
    totp_enabled_hint: bool,
}

#[derive(Default)]
struct InMemoryVault {
    master_key: Option<MasterKey>,
    root_bundle: Option<VaultRootBundle>,
    two_fa_pending: bool,
    certs: BTreeMap<String, DeviceEnrollmentCert>,
    revocations: BTreeMap<String, SignedRevocation>,
    consumed_recovery_hashes: BTreeSet<String>,
    pending_sas: BTreeMap<String, PendingSasRecord>,
}

impl InMemoryVault {
    fn clear_secrets(&mut self) {
        self.master_key = None;
        self.root_bundle = None;
        self.two_fa_pending = false;
        self.pending_sas.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SasApproveResult {
    Approved(DeviceEnrollmentCert),
    Rejected {
        request_id: String,
        reason: String,
    },
}

pub struct ExternalSyncService {
    root_data_dir: PathBuf,
    module_dir: PathBuf,
    modules: Arc<ModuleHost>,
    recent: Arc<RecentStore>,
    trust: Arc<TrustStore>,
    paired: Arc<TrustStore>,
    secrets: SecretStore,
    state: Mutex<PersistedSyncState>,
    vault: Mutex<InMemoryVault>,
    node: RwLock<Weak<Node>>,
    peer_addrs: Mutex<BTreeMap<String, EndpointAddr>>,
    anchor_relay_notify: Arc<Notify>,
    op_lock: tokio::sync::Mutex<()>,
}

impl ExternalSyncService {
    /// 懒惰构造同步服务：绝不提前创建目录、写入磁盘或触碰 OS Keyring。
    pub fn new(
        root_data_dir: &Path,
        modules: Arc<ModuleHost>,
        recent: Arc<RecentStore>,
        trust: Arc<TrustStore>,
        paired: Arc<TrustStore>,
    ) -> Arc<Self> {
        Self::new_inner(root_data_dir, modules, recent, trust, paired, false)
    }

    pub fn new_without_os_keyring(
        root_data_dir: &Path,
        modules: Arc<ModuleHost>,
        recent: Arc<RecentStore>,
        trust: Arc<TrustStore>,
        paired: Arc<TrustStore>,
    ) -> Arc<Self> {
        Self::new_inner(root_data_dir, modules, recent, trust, paired, true)
    }

    fn new_inner(
        root_data_dir: &Path,
        modules: Arc<ModuleHost>,
        recent: Arc<RecentStore>,
        trust: Arc<TrustStore>,
        paired: Arc<TrustStore>,
        disable_os_keyring: bool,
    ) -> Arc<Self> {
        let module_dir = modules.module_data_dir(EXTERNAL_SYNC_MODULE_ID);
        let state_path = module_dir.join(STATE_FILE);
        let state = if state_path.exists() {
            std::fs::read(&state_path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        } else {
            PersistedSyncState::default()
        };
        let secrets = if disable_os_keyring {
            SecretStore::new_without_os_keyring(root_data_dir, &module_dir)
        } else {
            SecretStore::new(root_data_dir, &module_dir)
        };
        Arc::new(Self {
            root_data_dir: root_data_dir.to_path_buf(),
            module_dir,
            modules,
            recent,
            trust,
            paired,
            secrets,
            state: Mutex::new(state),
            vault: Mutex::new(InMemoryVault::default()),
            node: RwLock::new(Weak::new()),
            peer_addrs: Mutex::new(BTreeMap::new()),
            anchor_relay_notify: Arc::new(Notify::new()),
            op_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// 供纯 CLI 在未运行守护进程时直接打开本机同步状态（仅在需要读写时按需触盘）。
    pub fn open_direct(root_data_dir: &Path) -> Arc<Self> {
        let modules = Arc::new(ModuleHost::open(root_data_dir));
        let recent = Arc::new(RecentStore::open(root_data_dir));
        let trust = Arc::new(TrustStore::open(root_data_dir));
        let paired = Arc::new(TrustStore::open_file(root_data_dir, "paired.json"));
        Self::new(root_data_dir, modules, recent, trust, paired)
    }

    pub fn attach_node(&self, node: Weak<Node>) {
        *self.node.write().unwrap() = node;
    }

    fn emit_host_event(&self, ev: crate::host::HostEvent) {
        if let Some(node) = self.node.read().unwrap().upgrade() {
            node.host.notify(ev);
        }
    }

    pub fn set_os_keyring_disabled(&self, disabled: bool) {
        self.secrets.set_os_keyring_disabled(disabled);
    }

    pub fn hook(self: &Arc<Self>) -> Arc<ExternalSyncHook> {
        Arc::new(ExternalSyncHook {
            service: self.clone(),
        })
    }

    pub fn register_peer_addr(&self, addr: EndpointAddr) {
        self.peer_addrs
            .lock()
            .unwrap()
            .insert(addr.id.to_string(), addr);
    }

    pub fn registered_peer_addr(&self, endpoint_id: &str) -> Option<EndpointAddr> {
        self.peer_addrs.lock().unwrap().get(endpoint_id).cloned()
    }

    pub fn is_anchor_active(&self) -> bool {
        self.modules.is_enabled(EXTERNAL_SYNC_MODULE_ID)
            && self.state.lock().unwrap().role == SyncRole::Anchor
    }

    pub fn role_string_if_enabled(&self) -> Option<String> {
        if !self.modules.is_enabled(EXTERNAL_SYNC_MODULE_ID) {
            return None;
        }
        Some(self.state.lock().unwrap().role.as_str().to_string())
    }

    pub fn is_peer_revoked(&self, endpoint_id: &str) -> bool {
        self.modules.is_enabled(EXTERNAL_SYNC_MODULE_ID) && self.is_device_revoked(endpoint_id)
    }

    /// 当「外置加密同步与二次验证」已启用、本机持有同 Vault 有效入组证书、且开启了
    /// `auto_allow_enrolled_peers` 时，对持有同 Vault 有效未撤销证书且未被拒绝的同组成员放行免密直连。
    pub fn is_enrolled_auto_trusted(&self, endpoint_id: &str) -> bool {
        if !self.modules.is_enabled(EXTERNAL_SYNC_MODULE_ID) {
            return false;
        }
        if self.is_device_revoked(endpoint_id) {
            return false;
        }
        let (auto_allow, denied, local_vault_id) = {
            let st = self.state.lock().unwrap();
            (
                st.auto_allow_enrolled_peers,
                st.denied_peers.contains(endpoint_id),
                st.local_cert.as_ref().map(|c| c.vault_id.clone()),
            )
        };
        if !auto_allow || denied {
            return false;
        }
        let Some(local_vault_id) = local_vault_id else {
            return false;
        };
        let v = self.vault.lock().unwrap();
        if v.revocations.contains_key(endpoint_id) {
            return false;
        }
        v.certs
            .get(endpoint_id)
            .is_some_and(|cert| cert.vault_id == local_vault_id)
    }

    pub fn allowed_peer_ids(&self) -> Vec<String> {
        if !self.modules.is_enabled(EXTERNAL_SYNC_MODULE_ID) {
            return Vec::new();
        }
        let allowed: Vec<String> = self.state.lock().unwrap().allowed_peers.iter().cloned().collect();
        allowed
            .into_iter()
            .filter(|ep| !self.is_device_revoked(ep))
            .collect()
    }

    fn require_enabled(&self) -> Result<()> {
        if !self.modules.is_enabled(EXTERNAL_SYNC_MODULE_ID) {
            bail!("可选子模块「外置加密同步与二次验证」尚未启用，请先执行 `p2pcli module enable external_sync` 或在设置页启用");
        }
        Ok(())
    }

    fn ensure_enabled_for_setup(&self) -> Result<()> {
        if !self.modules.is_enabled(EXTERNAL_SYNC_MODULE_ID) {
            self.modules
                .set_module_enabled_with_ack(EXTERNAL_SYNC_MODULE_ID, true, Some(true))?;
        }
        Ok(())
    }

    fn local_secret_key_existing(&self) -> Option<SecretKey> {
        let path = self.root_data_dir.join("identity.key");
        if !path.exists() {
            return None;
        }
        load_or_create_key(&self.root_data_dir).ok()
    }

    fn local_secret_key_or_create(&self) -> Result<SecretKey> {
        if let Some(node) = self.node.read().unwrap().upgrade() {
            let _ = node;
        }
        load_or_create_key(&self.root_data_dir)
    }

    fn local_endpoint_id_opt(&self) -> Option<String> {
        if let Some(node) = self.node.read().unwrap().upgrade() {
            return Some(node.id().to_string());
        }
        self.local_secret_key_existing()
            .map(|k| k.public().to_string())
    }

    fn local_device_name(&self) -> String {
        if let Some(node) = self.node.read().unwrap().upgrade() {
            return node.me.name.clone();
        }
        load_node_config(&self.root_data_dir, Default::default())
            .ok()
            .and_then(|c| c.device_name)
            .unwrap_or_else(|| "本机设备".into())
    }

    fn http_proxy_url(&self) -> Option<String> {
        if let Some(node) = self.node.read().unwrap().upgrade() {
            return node.http_proxy_url().map(|u| u.to_string());
        }
        load_node_config(&self.root_data_dir, Default::default())
            .ok()
            .and_then(|c| c.proxy)
    }

    fn save_state(&self, st: &PersistedSyncState) -> Result<()> {
        std::fs::create_dir_all(&self.module_dir)?;
        let bytes = serde_json::to_vec_pretty(st)?;
        write_private(&self.module_dir.join(STATE_FILE), &bytes)
    }

    fn read_vault_meta(&self) -> Option<VaultMeta> {
        let path = self.module_dir.join(VAULT_META_FILE);
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_vault_meta(&self, meta: &VaultMeta) -> Result<()> {
        std::fs::create_dir_all(&self.module_dir)?;
        let bytes = serde_json::to_vec_pretty(meta)?;
        write_private(&self.module_dir.join(VAULT_META_FILE), &bytes)
    }

    fn read_certs_blob(&self) -> Option<EncryptedVaultBlob> {
        let bytes = std::fs::read(self.module_dir.join(CERTS_BLOB_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_certs_blob(&self, blob: &EncryptedVaultBlob) -> Result<()> {
        std::fs::create_dir_all(&self.module_dir)?;
        write_private(
            &self.module_dir.join(CERTS_BLOB_FILE),
            &serde_json::to_vec_pretty(blob)?,
        )
    }

    fn read_revocations_blob(&self) -> Option<EncryptedVaultBlob> {
        let bytes = std::fs::read(self.module_dir.join(REVOCATIONS_BLOB_FILE)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_revocations_blob(&self, blob: &EncryptedVaultBlob) -> Result<()> {
        std::fs::create_dir_all(&self.module_dir)?;
        write_private(
            &self.module_dir.join(REVOCATIONS_BLOB_FILE),
            &serde_json::to_vec_pretty(blob)?,
        )
    }

    fn event_rel_path(author_ep: &str, seq: u64) -> String {
        format!("events/{author_ep}/{seq:010}.vault")
    }

    fn snapshot_rel_path(author_ep: &str, epoch: u64) -> String {
        format!("snapshots/{author_ep}-{epoch:010}.idx")
    }

    fn save_local_event(&self, ev: &EncryptedVaultEvent) -> Result<PathBuf> {
        let rel = Self::event_rel_path(&ev.author_endpoint_id, ev.seq);
        let norm = normalize_rel_path(&rel).map_err(|e| anyhow!("{e}"))?;
        let path = self.module_dir.join(norm);
        write_private(&path, &serde_json::to_vec_pretty(ev)?)?;
        Ok(path)
    }

    fn load_local_events(&self) -> Vec<EncryptedVaultEvent> {
        let root = self.module_dir.join("events");
        if !root.exists() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let Ok(authors) = std::fs::read_dir(&root) else {
            return out;
        };
        for author in authors.flatten() {
            let p = author.path();
            if !p.is_dir() {
                continue;
            }
            let Ok(files) = std::fs::read_dir(&p) else {
                continue;
            };
            for f in files.flatten() {
                let fp = f.path();
                if fp.extension().and_then(|e| e.to_str()) != Some("vault") {
                    continue;
                }
                if let Ok(bytes) = std::fs::read(&fp)
                    && let Ok(ev) = serde_json::from_slice::<EncryptedVaultEvent>(&bytes)
                {
                    out.push(ev);
                }
            }
        }
        out.sort_by_key(|e| (e.author_endpoint_id.clone(), e.seq));
        out
    }

    fn local_heads(&self) -> BTreeMap<String, u64> {
        let mut heads = BTreeMap::<String, u64>::new();
        for ev in self.load_local_events() {
            heads
                .entry(ev.author_endpoint_id)
                .and_modify(|s| *s = (*s).max(ev.seq))
                .or_insert(ev.seq);
        }
        heads
    }

    fn forbidden_literals(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(sk) = self.local_secret_key_existing() {
            out.push(secret_key_to_hex(&sk));
        }
        let allow_cache = self.state.lock().unwrap().allow_encrypted_cache;
        if let Ok(Some(secrets)) = self.secrets.load_backend_secrets(allow_cache) {
            out.extend(secrets.sensitive_literals());
        }
        if let Ok(bytes) = std::fs::read(self.root_data_dir.join("saved_passwords.json"))
            && let Ok(map) = serde_json::from_slice::<BTreeMap<String, String>>(&bytes)
        {
            for v in map.values() {
                let t = v.trim();
                if t.len() >= 4 {
                    out.push(t.to_string());
                }
            }
        }
        out
    }

    fn ensure_unlocked_and_enrolled(&self) -> Result<(MasterKey, VaultMeta, Option<VaultRootBundle>)> {
        self.require_enabled()?;
        let meta = self
            .read_vault_meta()
            .ok_or_else(|| anyhow!("Vault 尚未初始化，请先执行初始化或从锚点/外置存储拉取"))?;
        self.try_auto_unlock_from_store(&meta)?;

        let vault = self.vault.lock().unwrap();
        let key = vault
            .master_key
            .clone()
            .ok_or_else(|| anyhow!("Vault 处于锁定状态，请先解锁主口令"))?;
        if vault.two_fa_pending {
            bail!(
                "当前设备尚未通过自托管二次验证（2FA）：请输入 TOTP 验证码、一次性恢复码，或向在线受信设备发起 P2P SAS 核准"
            );
        }
        let bundle = vault.root_bundle.clone();
        drop(vault);

        if let Some(ep) = self.local_endpoint_id_opt()
            && self.is_device_revoked(&ep)
        {
            bail!("本机设备已被同步群组撤销，禁止写入或分发数据");
        }
        Ok((key, meta, bundle))
    }

    fn try_auto_unlock_from_store(&self, meta: &VaultMeta) -> Result<()> {
        let already = self.vault.lock().unwrap().master_key.is_some();
        if already {
            return Ok(());
        }
        let allow_cache = self.state.lock().unwrap().allow_encrypted_cache;
        if let Some(key) = self.secrets.load_master_key(allow_cache)? {
            self.finish_unlock_with_key(meta, key)?;
        }
        Ok(())
    }

    fn finish_unlock_with_key(&self, meta: &VaultMeta, key: MasterKey) -> Result<bool> {
        let bundle = meta.decrypt_bundle(&key)?;

        let revocations_list: Vec<SignedRevocation> = match self.read_revocations_blob() {
            Some(blob) => blob
                .verify_and_decrypt(&key, &meta.vault_id, "revocations")
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let certs_list: Vec<DeviceEnrollmentCert> = match self.read_certs_blob() {
            Some(blob) => blob
                .verify_and_decrypt(&key, &meta.vault_id, "certs")
                .unwrap_or_default(),
            None => Vec::new(),
        };

        let root_pk = meta.verify_signature()?;
        let now = now_secs();

        let mut revoked_map = BTreeMap::new();
        let mut max_rev_epoch = self.state.lock().unwrap().revocation_epoch;
        for rev in revocations_list {
            if rev.verify(&root_pk, &meta.vault_id, now).is_ok() {
                max_rev_epoch = max_rev_epoch.max(rev.revocation_epoch);
                revoked_map.insert(rev.revoked_endpoint_id.clone(), rev);
            }
        }
        let revoked_epochs: BTreeMap<String, u64> = revoked_map
            .iter()
            .map(|(k, v)| (k.clone(), v.revocation_epoch))
            .collect();

        let mut certs_map = BTreeMap::new();
        for cert in certs_list {
            if verify_enrollment_cert(&cert, &root_pk, &meta.vault_id, &revoked_epochs, now, 0)
                .is_ok()
            {
                certs_map.insert(cert.subject_endpoint_id.clone(), cert);
            }
        }
        if let Some(local_cert) = self.state.lock().unwrap().local_cert.clone()
            && verify_enrollment_cert(&local_cert, &root_pk, &meta.vault_id, &revoked_epochs, now, 0)
                .is_ok()
        {
            certs_map.insert(local_cert.subject_endpoint_id.clone(), local_cert);
        }

        let self_ep = self.local_endpoint_id_opt().unwrap_or_default();
        if !self_ep.is_empty() && revoked_map.contains_key(&self_ep) {
            let mut v = self.vault.lock().unwrap();
            v.clear_secrets();
            bail!("本机设备已被同步群组撤销，拒绝解锁");
        }

        let enrolled = !self_ep.is_empty()
            && (self_ep == meta.creator_endpoint_id || certs_map.contains_key(&self_ep));

        {
            let mut st = self.state.lock().unwrap();
            st.revocation_epoch = st.revocation_epoch.max(max_rev_epoch);
            st.totp_enabled_hint = bundle.totp_secret_b32.is_some();
            if let Some(c) = certs_map.get(&self_ep) {
                st.local_cert = Some(c.clone());
            }
            for rev_ep in revoked_map.keys() {
                st.allowed_peers.remove(rev_ep);
                let _ = self.trust.remove(rev_ep);
                let _ = self.paired.remove(rev_ep);
            }
            let _ = self.save_state(&st);
        }

        let mut v = self.vault.lock().unwrap();
        v.master_key = Some(key);
        v.root_bundle = Some(bundle);
        v.revocations = revoked_map;
        v.certs = certs_map;
        v.two_fa_pending = !enrolled;
        Ok(enrolled)
    }

    fn is_device_revoked(&self, endpoint_id: &str) -> bool {
        self.vault
            .lock()
            .unwrap()
            .revocations
            .contains_key(endpoint_id)
    }

    fn is_device_enrolled_local(&self, endpoint_id: &str, meta: Option<&VaultMeta>) -> bool {
        if self.is_device_revoked(endpoint_id) {
            return false;
        }
        if let Some(m) = meta
            && (endpoint_id == m.creator_endpoint_id || endpoint_id == m.root_public_key)
        {
            return true;
        }
        self.vault.lock().unwrap().certs.contains_key(endpoint_id)
    }

    fn seal_certs_and_revocations(&self, key: &MasterKey, meta: &VaultMeta) -> Result<()> {
        let sk = self.local_secret_key_or_create()?;
        let forbidden = self.forbidden_literals();
        let (certs, revs, c_rev, r_rev) = {
            let v = self.vault.lock().unwrap();
            let mut st = self.state.lock().unwrap();
            st.certs_revision = st.certs_revision.saturating_add(1);
            st.revocations_revision = st.revocations_revision.saturating_add(1);
            let _ = self.save_state(&st);
            (
                v.certs.values().cloned().collect::<Vec<_>>(),
                v.revocations.values().cloned().collect::<Vec<_>>(),
                st.certs_revision,
                st.revocations_revision,
            )
        };
        let certs_blob = EncryptedVaultBlob::seal(
            key,
            &sk,
            &meta.vault_id,
            "certs",
            c_rev,
            &certs,
            &forbidden,
        )?;
        let revs_blob = EncryptedVaultBlob::seal(
            key,
            &sk,
            &meta.vault_id,
            "revocations",
            r_rev,
            &revs,
            &forbidden,
        )?;
        self.write_certs_blob(&certs_blob)?;
        self.write_revocations_blob(&revs_blob)?;
        Ok(())
    }

    fn build_backend_instance(&self) -> Result<Box<dyn SyncStorageBackend>> {
        let (cfg, allow_cache) = {
            let st = self.state.lock().unwrap();
            (
                st.backend
                    .clone()
                    .ok_or_else(|| anyhow!("尚未配置外置存储后端"))?,
                st.allow_encrypted_cache,
            )
        };
        let secrets = self.secrets.load_backend_secrets(allow_cache)?;
        let proxy = self.http_proxy_url();
        build_backend(&cfg, secrets.as_ref(), proxy.as_deref(), &self.module_dir)
            .map_err(|e| anyhow!("{e}"))
    }

    fn capture_local_event_body(&self) -> Result<SyncEventBody> {
        let now = now_secs();
        let self_ep = self.local_endpoint_id_opt().unwrap_or_default();
        let recent: Vec<RecentSyncRecord> = self
            .recent
            .list()
            .into_iter()
            .filter(|d| d.endpoint_id != self_ep)
            .map(|d| RecentSyncRecord {
                endpoint_id: d.endpoint_id,
                code: d.code,
                name: d.name,
                platform: d.platform,
                sort_at: d.sort_at,
                last_used: d.last_used,
                address_hint: None,
                forgotten: false,
                updated_at: now,
            })
            .collect();

        let remarks: Vec<RemarkSyncRecord> = self
            .recent
            .remarks()
            .into_iter()
            .map(|(endpoint_id, r)| RemarkSyncRecord {
                endpoint_id,
                device: r.device,
                sessions: r.sessions,
                updated_at: now,
            })
            .collect();

        let rev_epoch = self.state.lock().unwrap().revocation_epoch;
        let revoked_set: BTreeSet<String> = self
            .vault
            .lock()
            .unwrap()
            .revocations
            .keys()
            .cloned()
            .collect();

        let mut trust_updates = Vec::new();
        for (ep, dev) in self.trust.list() {
            if revoked_set.contains(&ep) || ep == self_ep {
                continue;
            }
            trust_updates.push(TrustSyncRecord {
                list_kind: TrustListKind::Trusted,
                endpoint_id: ep,
                name: dev.name,
                platform: dev.platform,
                added_at: dev.added_at,
                active: true,
                updated_at: now,
                revocation_epoch: rev_epoch,
            });
        }
        for (ep, dev) in self.paired.list() {
            if revoked_set.contains(&ep) || ep == self_ep {
                continue;
            }
            trust_updates.push(TrustSyncRecord {
                list_kind: TrustListKind::Paired,
                endpoint_id: ep,
                name: dev.name,
                platform: dev.platform,
                added_at: dev.added_at,
                active: true,
                updated_at: now,
                revocation_epoch: rev_epoch,
            });
        }

        let relay_pool = load_relay_pool(&self.root_data_dir).ok().map(|p| (p, now));
        let auto_allow = self.state.lock().unwrap().auto_allow_enrolled_peers;
        let (certs, revocations, consumed) = {
            let v = self.vault.lock().unwrap();
            (
                v.certs.values().cloned().collect(),
                v.revocations.values().cloned().collect(),
                v.consumed_recovery_hashes.iter().cloned().collect(),
            )
        };

        Ok(SyncEventBody {
            recent,
            remarks,
            trust_updates,
            relay_pool,
            prefs: Some(SyncPrefsRecord {
                auto_allow_enrolled_peers: auto_allow,
                updated_at: now,
            }),
            certs,
            revocations,
            consumed_recovery_hashes: consumed,
        })
    }

    fn apply_merged_state(&self, merged: &MergedVaultState) -> Result<(usize, usize, usize, bool)> {
        let self_ep = self.local_endpoint_id_opt().unwrap_or_default();
        let mut applied_recent = 0usize;
        let mut applied_remarks = 0usize;
        let mut applied_trust = 0usize;
        let mut applied_relays = false;

        for (ep, (rec, _)) in &merged.recent {
            if ep == &self_ep || merged.revoked_devices.contains_key(ep) {
                continue;
            }
            if rec.forgotten {
                let _ = self.recent.remove(ep);
                applied_recent += 1;
            } else {
                let dev = RecentDevice {
                    code: rec.code.clone(),
                    endpoint_id: rec.endpoint_id.clone(),
                    name: rec.name.clone(),
                    platform: rec.platform.clone(),
                    sort_at: rec.sort_at,
                    last_used: rec.last_used,
                };
                self.recent.upsert(dev)?;
                applied_recent += 1;
            }
        }

        for (ep, rem) in &merged.remarks {
            if ep == &self_ep {
                continue;
            }
            if !rem.device.is_empty() {
                let _ = self.recent.set_device_remark(ep, &rem.device);
                applied_remarks += 1;
            }
            for (sid, (val, _)) in &rem.sessions {
                let _ = self.recent.set_session_remark(ep, sid, val);
                applied_remarks += 1;
            }
        }

        for ((kind, ep), (tr, _)) in &merged.trust {
            if ep == &self_ep || merged.revoked_devices.contains_key(ep) {
                continue;
            }
            let Ok(id) = ep.parse::<EndpointId>() else {
                continue;
            };
            let store = match kind {
                TrustListKind::Trusted => &self.trust,
                TrustListKind::Paired => &self.paired,
            };
            if tr.active {
                store.add(&id, &tr.name, &tr.platform)?;
            } else {
                let _ = store.remove(ep);
            }
            applied_trust += 1;
        }

        if let Some((pool, _)) = &merged.relay_pool {
            let current = load_relay_pool(&self.root_data_dir).ok();
            if current.as_ref() != Some(pool) {
                save_relay_pool(&self.root_data_dir, pool.clone())?;
                applied_relays = true;
            }
        }

        // 强制剥离全部已撤销设备
        for rev_ep in merged.revoked_devices.keys() {
            let _ = self.trust.remove(rev_ep);
            let _ = self.paired.remove(rev_ep);
        }

        {
            let mut v = self.vault.lock().unwrap();
            for (ep, rev) in &merged.revoked_devices {
                v.revocations.insert(ep.clone(), rev.clone());
                v.certs.remove(ep);
            }
            for (ep, cert) in &merged.valid_certs {
                if !v.revocations.contains_key(ep) {
                    v.certs.insert(ep.clone(), cert.clone());
                }
            }
            for h in &merged.consumed_recovery_hashes {
                v.consumed_recovery_hashes.insert(h.clone());
            }
        }

        {
            let mut st = self.state.lock().unwrap();
            st.revocation_epoch = st.revocation_epoch.max(merged.max_revocation_epoch);
            if let Some((prefs, _)) = &merged.prefs {
                st.auto_allow_enrolled_peers = prefs.auto_allow_enrolled_peers;
            }
            if st.auto_allow_enrolled_peers {
                for (ep, cert) in &merged.valid_certs {
                    if ep != &self_ep
                        && !merged.revoked_devices.contains_key(ep)
                        && !st.denied_peers.contains(ep)
                    {
                        st.allowed_peers.insert(ep.clone());
                        if let Ok(id) = ep.parse::<EndpointId>()
                            && !self.trust.contains(&id)
                        {
                            let platform = merged
                                .recent
                                .get(ep)
                                .map(|(r, _)| r.platform.as_str())
                                .or_else(|| {
                                    self.paired.get(ep).map(|_| "")
                                })
                                .filter(|p| !p.is_empty())
                                .unwrap_or("unknown");
                            let name = if cert.subject_name.trim().is_empty() {
                                ep.chars().take(8).collect::<String>()
                            } else {
                                cert.subject_name.clone()
                            };
                            let _ = self.trust.add(&id, &name, platform);
                            applied_trust += 1;
                        }
                    }
                }
            }
            for rev_ep in merged.revoked_devices.keys() {
                st.allowed_peers.remove(rev_ep);
            }
            st.last_sync_at = Some(now_secs());
            st.last_error = None;
            self.save_state(&st)?;
        }

        Ok((applied_recent, applied_remarks, applied_trust, applied_relays))
    }

    fn apply_local_events_if_ready(&self) -> Result<Option<(MergedVaultState, usize, usize, usize, bool)>> {
        let meta = match self.read_vault_meta() {
            Some(m) => m,
            None => return Ok(None),
        };
        let (key, two_fa_pending) = {
            let v = self.vault.lock().unwrap();
            (v.master_key.clone(), v.two_fa_pending)
        };
        let Some(key) = key else {
            return Ok(None);
        };
        if two_fa_pending {
            return Ok(None);
        }
        let events = self.load_local_events();
        let (mut known_certs, mut known_revs) = {
            let v = self.vault.lock().unwrap();
            (
                v.certs.values().cloned().collect::<Vec<_>>(),
                v.revocations.values().cloned().collect::<Vec<_>>(),
            )
        };
        if let Some(blob) = self.read_certs_blob()
            && let Ok(extra) = blob.verify_and_decrypt::<Vec<DeviceEnrollmentCert>>(&key, &meta.vault_id, "certs")
        {
            known_certs.extend(extra);
        }
        if let Some(blob) = self.read_revocations_blob()
            && let Ok(extra) = blob.verify_and_decrypt::<Vec<SignedRevocation>>(&key, &meta.vault_id, "revocations")
        {
            known_revs.extend(extra);
        }
        let merged = merge_vault_events(&meta, &key, &events, &known_certs, &known_revs, now_secs())?;
        let stats = self.apply_merged_state(&merged)?;
        Ok(Some((merged, stats.0, stats.1, stats.2, stats.3)))
    }

    pub fn status(&self) -> SyncStatusView {
        let module_enabled = self.modules.is_enabled(EXTERNAL_SYNC_MODULE_ID);
        let st = self.state.lock().unwrap().clone();
        let meta = module_enabled.then(|| self.read_vault_meta()).flatten();
        let local_ep = if module_enabled {
            self.local_endpoint_id_opt()
        } else {
            None
        };
        let local_fp = local_ep.as_deref().map(device_fingerprint_short);
        let v = self.vault.lock().unwrap();
        let vault_unlocked = v.master_key.is_some() && !v.two_fa_pending;
        let two_fa_enrolled = local_ep
            .as_deref()
            .is_some_and(|ep| {
                meta.as_ref().is_some_and(|m| ep == m.creator_endpoint_id)
                    || v.certs.contains_key(ep)
                    || st.local_cert.as_ref().is_some_and(|c| c.subject_endpoint_id == ep)
            });
        let known_event_count = if module_enabled {
            self.load_local_events().len()
        } else {
            0
        };
        let backend_has_secrets = if module_enabled && st.backend.is_some() {
            match &st.backend {
                Some(BackendConfig::Folder(_)) => true,
                Some(_) => self
                    .secrets
                    .load_backend_secrets(st.allow_encrypted_cache)
                    .ok()
                    .flatten()
                    .is_some_and(|s| !s.is_empty()),
                None => false,
            }
        } else {
            false
        };
        SyncStatusView {
            module_enabled,
            role: st.role,
            vault_initialized: meta.is_some(),
            vault_unlocked,
            two_fa_enrolled,
            two_fa_pending: v.two_fa_pending,
            totp_enabled: v
                .root_bundle
                .as_ref()
                .is_some_and(|b| b.totp_secret_b32.is_some())
                || st.totp_enabled_hint,
            vault_id: meta.map(|m| m.vault_id),
            local_endpoint_id: local_ep,
            local_fingerprint: local_fp,
            revocation_epoch: st.revocation_epoch,
            local_seq: st.local_seq,
            known_event_count,
            enrolled_count: v.certs.len(),
            revoked_count: v.revocations.len(),
            auto_allow_enrolled_peers: st.auto_allow_enrolled_peers,
            allow_encrypted_cache: st.allow_encrypted_cache,
            secret_store_kind: self.secrets.last_kind(),
            backend: st.backend,
            backend_has_secrets,
            anchor_endpoint_id: st.anchor_endpoint_id,
            allowed_peers_count: st.allowed_peers.len(),
            pending_sas_count: v
                .pending_sas
                .values()
                .filter(|p| p.state == SasRequestState::Pending)
                .count(),
            last_sync_at: st.last_sync_at,
            last_error: st.last_error,
        }
    }

    pub async fn init_vault(
        &self,
        passphrase: String,
        enable_totp: bool,
        fast_kdf: bool,
        remember_unlock_key: bool,
    ) -> Result<(SyncStatusView, Option<TwoFaSetupOutput>)> {
        let (status, two_fa, _warning) = self
            .init_vault_with_warning(passphrase, enable_totp, fast_kdf, remember_unlock_key)
            .await?;
        Ok((status, two_fa))
    }

    pub async fn init_vault_with_warning(
        &self,
        passphrase: String,
        enable_totp: bool,
        fast_kdf: bool,
        remember_unlock_key: bool,
    ) -> Result<(SyncStatusView, Option<TwoFaSetupOutput>, Option<String>)> {
        let _guard = self.op_lock.lock().await;
        self.ensure_enabled_for_setup()?;
        if self.read_vault_meta().is_some() {
            bail!("本机已存在 Vault 元数据，请直接解锁；如需重建请先执行清除模块数据");
        }
        let sk = self.local_secret_key_or_create()?;
        let self_ep = sk.public().to_string();
        let kdf = if fast_kdf {
            KdfParams::fast_for_test()
        } else {
            KdfParams::default_production()
        };
        let master_key = derive_master_key(&passphrase, &kdf)?;
        let root_sk = SecretKey::generate();
        let now = now_secs();

        let temp_vault_id = format!("v1-{}", &sha256_hex(root_sk.public().to_string().as_bytes())[..24]);
        let (totp_secret, recovery_plain, recovery_hashes) = if enable_totp {
            let sec = generate_totp_secret();
            let (plain, hashes) = generate_recovery_codes(&temp_vault_id, 8);
            (Some(sec), Some(plain), hashes)
        } else {
            (None, None, Vec::new())
        };

        let bundle = VaultRootBundle {
            root_secret_key_hex: secret_key_to_hex(&root_sk),
            totp_secret_b32: totp_secret.clone(),
            recovery_code_hashes: recovery_hashes,
        };
        let meta = VaultMeta::create(&master_key, kdf, &self_ep, now, &bundle)?;
        let creator_cert = sign_enrollment_cert(
            &root_sk,
            None,
            &meta.vault_id,
            &self_ep,
            &self.local_device_name(),
            now,
            None,
            EnrollmentMethod::VaultRoot,
        )?;

        self.write_vault_meta(&meta)?;
        {
            let mut v = self.vault.lock().unwrap();
            v.master_key = Some(master_key.clone());
            v.root_bundle = Some(bundle);
            v.two_fa_pending = false;
            v.certs.clear();
            v.certs.insert(self_ep.clone(), creator_cert.clone());
            v.revocations.clear();
        }
        let allow_cache = {
            let mut st = self.state.lock().unwrap();
            st.local_cert = Some(creator_cert);
            st.totp_enabled_hint = enable_totp;
            if st.role == SyncRole::Off {
                st.role = SyncRole::Anchor;
            }
            st.last_error = None;
            self.save_state(&st)?;
            st.allow_encrypted_cache
        };
        self.seal_certs_and_revocations(&master_key, &meta)?;
        let mut warning = None;
        if remember_unlock_key {
            let save_res = self.secrets.save_master_key(&master_key, allow_cache)?;
            if let Some(err) = save_res.os_keyring_error {
                warn!("记住 Vault 解锁密钥写入系统凭据区失败：{err}");
                if save_res.kind == SecretStoreKind::MemoryOnly {
                    warning = Some(format!(
                        "系统凭据区不可用（{err}），本次已仅在内存缓存；若需重启免输口令请在存储设置中开启加密缓存"
                    ));
                }
            }
        }

        let two_fa = totp_secret.zip(recovery_plain).map(|(sec, codes)| TwoFaSetupOutput {
            vault_id: meta.vault_id.clone(),
            otpauth_uri: build_otpauth_uri("P2PCLI", &self.local_device_name(), &sec),
            totp_secret_b32: sec,
            recovery_codes: codes,
        });
        Ok((self.status(), two_fa, warning))
    }

    pub async fn unlock_vault(
        &self,
        passphrase: String,
        remember_unlock_key: bool,
    ) -> Result<SyncStatusView> {
        let _guard = self.op_lock.lock().await;
        self.require_enabled()?;
        let meta = self
            .read_vault_meta()
            .ok_or_else(|| anyhow!("Vault 尚未初始化或尚未从外置/锚点同步元数据"))?;
        let key = derive_master_key(&passphrase, &meta.kdf)?;
        let enrolled = self.finish_unlock_with_key(&meta, key.clone())?;
        if remember_unlock_key {
            let allow_cache = self.state.lock().unwrap().allow_encrypted_cache;
            let save_res = self.secrets.save_master_key(&key, allow_cache)?;
            if let Some(err) = save_res.os_keyring_error {
                warn!("记住 Vault 解锁密钥写入系统凭据区失败：{err}");
            }
        }
        if enrolled {
            let _ = self.apply_local_events_if_ready()?;
        }
        Ok(self.status())
    }

    pub fn lock_vault(&self) -> SyncStatusView {
        self.vault.lock().unwrap().clear_secrets();
        self.secrets.clear_memory();
        self.status()
    }

    pub async fn configure_backend(
        &self,
        config: BackendConfig,
        secrets: BackendSecrets,
        allow_encrypted_cache: bool,
    ) -> Result<(SyncStatusView, SecretStoreKind, Option<String>)> {
        let _guard = self.op_lock.lock().await;
        self.ensure_enabled_for_setup()?;
        config.validate()?;
        if matches!(config, BackendConfig::Folder(_)) && !secrets.is_empty() {
            bail!("本地同步文件夹无需配置账号密码或密钥");
        }
        let save_res = if secrets.is_empty() {
            crate::external_sync::keyring::SecretSaveResult {
                kind: self.secrets.last_kind(),
                os_keyring_error: None,
            }
        } else {
            self.secrets
                .save_backend_secrets(&secrets, allow_encrypted_cache)?
        };
        {
            let mut st = self.state.lock().unwrap();
            st.backend = Some(config);
            st.allow_encrypted_cache = allow_encrypted_cache;
            if st.role == SyncRole::Off {
                st.role = SyncRole::Anchor;
            }
            st.last_error = None;
            self.save_state(&st)?;
        }
        let warning = save_res.os_keyring_error.map(|err| {
            if allow_encrypted_cache {
                format!("系统凭据区不可用（{err}），已按您的授权加密缓存至 secrets.enc")
            } else {
                format!("系统凭据区不可用（{err}），凭证仅保存在当前运行内存（重启需重新输入或开启加密缓存）")
            }
        });
        Ok((self.status(), save_res.kind, warning))
    }

    pub async fn test_backend(&self) -> Result<BackendTestReport> {
        self.require_enabled()?;
        let backend = self.build_backend_instance()?;
        backend
            .test_connection()
            .await
            .map_err(|e| anyhow!("{e}"))
    }

    pub async fn clear_backend(&self) -> Result<SyncStatusView> {
        let _guard = self.op_lock.lock().await;
        self.require_enabled()?;
        self.secrets.clear_backend_only()?;
        {
            let mut st = self.state.lock().unwrap();
            st.backend = None;
            self.save_state(&st)?;
        }
        Ok(self.status())
    }

    pub async fn set_role(
        &self,
        role: SyncRole,
        anchor_endpoint_id: Option<String>,
    ) -> Result<SyncStatusView> {
        let _guard = self.op_lock.lock().await;
        self.ensure_enabled_for_setup()?;
        let resolved_anchor = match anchor_endpoint_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(target) => Some(self.resolve_known_endpoint(target)?),
            None => None,
        };
        {
            let mut st = self.state.lock().unwrap();
            st.role = role;
            st.anchor_endpoint_id = resolved_anchor;
            self.save_state(&st)?;
        }
        Ok(self.status())
    }

    fn resolve_known_endpoint(&self, query: &str) -> Result<String> {
        let q = query.trim();
        if q.parse::<EndpointId>().is_ok() {
            return Ok(q.to_string());
        }
        if let Some(node) = self.node.read().unwrap().upgrade()
            && let Ok(dev) = node.find_device(q)
        {
            return Ok(dev.endpoint_id);
        }
        if let Some(ep) = self.recent.endpoint_for(q) {
            return Ok(ep);
        }
        let lower = q.to_ascii_lowercase();
        let all: Vec<(String, String)> = self
            .recent
            .list()
            .into_iter()
            .map(|d| (d.endpoint_id, d.name))
            .chain(self.trust.list().into_iter().map(|(id, d)| (id, d.name)))
            .chain(self.paired.list().into_iter().map(|(id, d)| (id, d.name)))
            .collect();
        for (id, name) in &all {
            if name.eq_ignore_ascii_case(q) || (q.len() >= 6 && id.starts_with(&lower)) {
                return Ok(id.clone());
            }
        }
        bail!("未找到匹配的设备：{q}")
    }

    pub fn list_peers(&self) -> Vec<SyncPeerView> {
        let st = self.state.lock().unwrap().clone();
        let v = self.vault.lock().unwrap();
        let self_ep = self.local_endpoint_id_opt().unwrap_or_default();
        let node_opt = self.node.read().unwrap().upgrade();
        let online_ids: BTreeSet<String> = node_opt
            .as_ref()
            .map(|n| {
                n.prober
                    .live_connections()
                    .into_iter()
                    .map(|(id, _, _)| id.to_string())
                    .collect()
            })
            .unwrap_or_default();
        let version_sync = node_opt.as_ref().map(|n| n.host.version_sync.clone());
        let local_info = version_sync.as_ref().map(|vs| vs.local_info(None));

        let mut map = BTreeMap::<String, SyncPeerView>::new();
        for (ep, dev) in self.trust.list() {
            if ep == self_ep {
                continue;
            }
            map.insert(
                ep.clone(),
                SyncPeerView {
                    fingerprint: device_fingerprint_short(&ep),
                    endpoint_id: ep.clone(),
                    name: dev.name,
                    platform: dev.platform,
                    trusted: true,
                    paired: self.paired.list().iter().any(|(id, _)| id == &ep),
                    online: online_ids.contains(&ep),
                    allowed_for_p2p: st.allowed_peers.contains(&ep),
                    enrolled: v.certs.contains_key(&ep),
                    revoked: v.revocations.contains_key(&ep),
                    app_version: None,
                    app_channel: None,
                    version_status: None,
                },
            );
        }
        for (ep, dev) in self.paired.list() {
            if ep == self_ep {
                continue;
            }
            map.entry(ep.clone()).or_insert_with(|| SyncPeerView {
                fingerprint: device_fingerprint_short(&ep),
                endpoint_id: ep.clone(),
                name: dev.name,
                platform: dev.platform,
                trusted: false,
                paired: true,
                online: online_ids.contains(&ep),
                allowed_for_p2p: st.allowed_peers.contains(&ep),
                enrolled: v.certs.contains_key(&ep),
                revoked: v.revocations.contains_key(&ep),
                app_version: None,
                app_channel: None,
                version_status: None,
            });
        }
        for (ep, cert) in &v.certs {
            if ep == &self_ep {
                continue;
            }
            map.entry(ep.clone()).or_insert_with(|| SyncPeerView {
                fingerprint: cert.subject_fingerprint.clone(),
                endpoint_id: ep.clone(),
                name: cert.subject_name.clone(),
                platform: "unknown".into(),
                trusted: false,
                paired: false,
                online: online_ids.contains(ep),
                allowed_for_p2p: st.allowed_peers.contains(ep),
                enrolled: true,
                revoked: v.revocations.contains_key(ep),
                app_version: None,
                app_channel: None,
                version_status: None,
            });
        }
        for d in self.recent.list() {
            if d.endpoint_id == self_ep || self.recent.is_forgotten(&d.endpoint_id) {
                continue;
            }
            map.entry(d.endpoint_id.clone())
                .and_modify(|p| {
                    if p.name.is_empty() && !d.name.is_empty() {
                        p.name = d.name.clone();
                    }
                    if p.platform == "unknown" && !d.platform.is_empty() {
                        p.platform = d.platform.clone();
                    }
                })
                .or_insert_with(|| SyncPeerView {
                    fingerprint: device_fingerprint_short(&d.endpoint_id),
                    endpoint_id: d.endpoint_id.clone(),
                    name: d.name,
                    platform: d.platform,
                    trusted: false,
                    paired: false,
                    online: online_ids.contains(&d.endpoint_id),
                    allowed_for_p2p: st.allowed_peers.contains(&d.endpoint_id),
                    enrolled: v.certs.contains_key(&d.endpoint_id),
                    revoked: v.revocations.contains_key(&d.endpoint_id),
                    app_version: None,
                    app_channel: None,
                    version_status: None,
                });
        }
        if let Some(ref node) = node_opt {
            for (ep, dev) in node.host.connected.list() {
                if ep == self_ep || self.recent.is_forgotten(&ep) {
                    continue;
                }
                map.entry(ep.clone())
                    .and_modify(|p| {
                        if p.name.is_empty() && !dev.name.is_empty() {
                            p.name = dev.name.clone();
                        }
                        if p.platform == "unknown" && !dev.platform.is_empty() {
                            p.platform = dev.platform.clone();
                        }
                    })
                    .or_insert_with(|| SyncPeerView {
                        fingerprint: device_fingerprint_short(&ep),
                        endpoint_id: ep.clone(),
                        name: dev.name,
                        platform: dev.platform,
                        trusted: false,
                        paired: false,
                        online: online_ids.contains(&ep),
                        allowed_for_p2p: st.allowed_peers.contains(&ep),
                        enrolled: v.certs.contains_key(&ep),
                        revoked: v.revocations.contains_key(&ep),
                        app_version: None,
                        app_channel: None,
                        version_status: None,
                    });
            }
        }
        if let (Some(vs), Some(local)) = (version_sync, local_info) {
            for peer in map.values_mut() {
                if let Some(cached) = vs.cached_peer_info(&peer.endpoint_id) {
                    peer.version_status = Some(crate::version_sync::compare_peer_version(
                        &local.version,
                        &local.channel,
                        &cached.version,
                        &cached.channel,
                    ));
                    peer.app_version = Some(cached.version);
                    peer.app_channel = Some(cached.channel);
                }
            }
        }
        map.into_values().collect()
    }

    pub async fn set_peer_allowed(&self, target: &str, allow: bool) -> Result<Vec<SyncPeerView>> {
        self.require_enabled()?;
        let ep = self.resolve_known_endpoint(target)?;
        if allow && self.is_device_revoked(&ep) {
            bail!("设备 {ep} 已被撤销，无法重新纳入 P2P 同步白名单");
        }
        {
            let mut st = self.state.lock().unwrap();
            if allow {
                st.denied_peers.remove(&ep);
                st.allowed_peers.insert(ep);
            } else {
                st.allowed_peers.remove(&ep);
                st.denied_peers.insert(ep);
            }
            self.save_state(&st)?;
        }
        Ok(self.list_peers())
    }

    pub async fn set_auto_allow_enrolled(&self, enabled: bool) -> Result<SyncStatusView> {
        self.require_enabled()?;
        {
            let mut st = self.state.lock().unwrap();
            st.auto_allow_enrolled_peers = enabled;
            if enabled {
                let self_ep = self.local_endpoint_id_opt().unwrap_or_default();
                let v = self.vault.lock().unwrap();
                for (ep, cert) in &v.certs {
                    if ep != &self_ep
                        && !v.revocations.contains_key(ep)
                        && !st.denied_peers.contains(ep)
                    {
                        st.allowed_peers.insert(ep.clone());
                        if let Ok(id) = ep.parse::<EndpointId>()
                            && !self.trust.contains(&id)
                        {
                            let platform = self
                                .recent
                                .list()
                                .into_iter()
                                .find(|d| d.endpoint_id == *ep)
                                .map(|d| d.platform)
                                .unwrap_or_else(|| "unknown".into());
                            let _ = self.trust.add(&id, &cert.subject_name, &platform);
                        }
                    }
                }
            }
            self.save_state(&st)?;
        }
        Ok(self.status())
    }

    pub async fn push(&self) -> Result<SyncPushPullReport> {
        let _guard = self.op_lock.lock().await;
        let (key, meta, _) = self.ensure_unlocked_and_enrolled()?;
        let sk = self.local_secret_key_or_create()?;
        let self_ep = sk.public().to_string();
        let forbidden = self.forbidden_literals();

        let body = self.capture_local_event_body()?;
        let mut plain = serde_json::to_vec(&body)?;
        assert_payload_clean(&plain, &forbidden)?;

        let prev_hash = self
            .load_local_events()
            .into_iter()
            .filter(|e| e.author_endpoint_id == self_ep)
            .max_by_key(|e| e.seq)
            .map(|e| e.content_hash());

        let (seq, rev_epoch, snap_epoch) = {
            let mut st = self.state.lock().unwrap();
            st.local_seq = st.local_seq.saturating_add(1);
            st.snapshot_epoch = st.snapshot_epoch.saturating_add(1);
            (st.local_seq, st.revocation_epoch, st.snapshot_epoch)
        };
        let now = now_secs();
        let ev = EncryptedVaultEvent::seal(
            &key,
            &sk,
            &meta.vault_id,
            seq,
            prev_hash,
            now,
            rev_epoch,
            &plain,
        )?;
        plain.zeroize();
        self.save_local_event(&ev)?;
        self.seal_certs_and_revocations(&key, &meta)?;

        // 生成加密 Epoch 快照索引
        let heads = self.local_heads();
        let snap_plain = serde_json::to_vec(&heads)?;
        assert_payload_clean(&snap_plain, &forbidden)?;
        let snap_aad = snapshot_aad(&meta.vault_id, VAULT_SCHEMA_VERSION, &self_ep, snap_epoch);
        let (snap_nonce, snap_ct) = aead_encrypt(&key, &snap_plain, &snap_aad)?;
        let snap_sig = sign_bytes(&sk, snap_ct.as_bytes());
        let snap = SnapshotIndex {
            schema_version: VAULT_SCHEMA_VERSION,
            vault_id: meta.vault_id.clone(),
            epoch: snap_epoch,
            revocation_epoch: rev_epoch,
            author_endpoint_id: self_ep.clone(),
            created_at: now,
            per_device_seq: heads,
            nonce_b64: snap_nonce,
            ciphertext_b64: snap_ct,
            signature_b64: snap_sig,
        };
        let snap_rel = Self::snapshot_rel_path(&self_ep, snap_epoch);
        let snap_local = self.module_dir.join(&snap_rel);
        write_private(&snap_local, &serde_json::to_vec_pretty(&snap)?)?;

        {
            let mut st = self.state.lock().unwrap();
            st.last_sync_at = Some(now);
            st.last_error = None;
            self.save_state(&st)?;
        }

        let (role, has_backend) = {
            let st = self.state.lock().unwrap();
            (st.role, st.backend.is_some())
        };
        let mut uploaded = 0usize;
        if role == SyncRole::Anchor && has_backend {
            uploaded = self.upload_all_to_backend(&meta, Some((&snap_rel, &snap))).await?;
        } else if role == SyncRole::Peer {
            let _ = self.push_to_anchor_if_configured(&meta).await;
        }

        Ok(SyncPushPullReport {
            action: "push".into(),
            uploaded_events: uploaded,
            downloaded_events: 0,
            applied_recent: 0,
            applied_remarks: 0,
            applied_trust: 0,
            applied_relays: false,
            rejected_events: Vec::new(),
            revocation_epoch: rev_epoch,
        })
    }

    async fn upload_all_to_backend(
        &self,
        meta: &VaultMeta,
        snapshot: Option<(&str, &SnapshotIndex)>,
    ) -> Result<usize> {
        let backend = self.build_backend_instance()?;
        let forbidden = self.forbidden_literals();

        let meta_bytes = serde_json::to_vec_pretty(meta)?;
        assert_payload_clean(&meta_bytes, &forbidden)?;
        let remote_meta = backend
            .get_bytes(VAULT_META_FILE)
            .await
            .map_err(|e| anyhow!("{e}"))?;
        match remote_meta {
            None => {
                match backend
                    .put_bytes(
                        VAULT_META_FILE,
                        &meta_bytes,
                        PutOptions {
                            if_none_match: true,
                            expected_etag: None,
                        },
                    )
                    .await
                {
                    Ok(_) | Err(BackendError::Conflict(_)) => {}
                    Err(e) => return Err(anyhow!("{e}")),
                }
            }
            Some((raw, etag)) => {
                if let Ok(parsed) = serde_json::from_slice::<VaultMeta>(&raw)
                    && parsed.vault_id == meta.vault_id
                    && parsed.meta_revision < meta.meta_revision
                {
                    backend
                        .put_bytes(
                            VAULT_META_FILE,
                            &meta_bytes,
                            PutOptions {
                                if_none_match: false,
                                expected_etag: etag,
                            },
                        )
                        .await
                        .map_err(|e| anyhow!("{e}"))?;
                }
            }
        }

        if let Some(certs_blob) = self.read_certs_blob() {
            let bytes = serde_json::to_vec_pretty(&certs_blob)?;
            assert_payload_clean(&bytes, &forbidden)?;
            backend
                .put_bytes(CERTS_BLOB_FILE, &bytes, PutOptions::default())
                .await
                .map_err(|e| anyhow!("{e}"))?;
        }
        if let Some(revs_blob) = self.read_revocations_blob() {
            let bytes = serde_json::to_vec_pretty(&revs_blob)?;
            assert_payload_clean(&bytes, &forbidden)?;
            backend
                .put_bytes(REVOCATIONS_BLOB_FILE, &bytes, PutOptions::default())
                .await
                .map_err(|e| anyhow!("{e}"))?;
        }

        let existing: BTreeSet<String> = backend
            .list_prefix("events")
            .await
            .map_err(|e| anyhow!("{e}"))?
            .into_iter()
            .map(|o| o.path)
            .collect();

        let mut uploaded = 0usize;
        for ev in self.load_local_events() {
            let rel = Self::event_rel_path(&ev.author_endpoint_id, ev.seq);
            if existing.contains(&rel) {
                continue;
            }
            let bytes = serde_json::to_vec_pretty(&ev)?;
            assert_payload_clean(&bytes, &forbidden)?;
            match backend
                .put_bytes(
                    &rel,
                    &bytes,
                    PutOptions {
                        if_none_match: true,
                        expected_etag: None,
                    },
                )
                .await
            {
                Ok(_) => uploaded += 1,
                Err(BackendError::Conflict(_)) => {}
                Err(e) => return Err(anyhow!("{e}")),
            }
        }

        if let Some((snap_rel, snap)) = snapshot {
            let bytes = serde_json::to_vec_pretty(snap)?;
            assert_payload_clean(&bytes, &forbidden)?;
            let _ = backend
                .put_bytes(
                    snap_rel,
                    &bytes,
                    PutOptions {
                        if_none_match: true,
                        expected_etag: None,
                    },
                )
                .await;
        }
        Ok(uploaded)
    }

    pub async fn pull(&self, peer_target: Option<String>) -> Result<SyncPushPullReport> {
        let _guard = self.op_lock.lock().await;
        self.require_enabled()?;

        let (role, has_backend, anchor_ep, allowed_peers) = {
            let st = self.state.lock().unwrap();
            (
                st.role,
                st.backend.is_some(),
                st.anchor_endpoint_id.clone(),
                st.allowed_peers.iter().cloned().collect::<Vec<_>>(),
            )
        };

        let mut downloaded = 0usize;
        if let Some(target) = peer_target.as_deref() {
            let ep = self.resolve_known_endpoint(target)?;
            downloaded += self.pull_from_peer_endpoint(&ep).await?;
            let mut st = self.state.lock().unwrap();
            let mut changed = false;
            if st.role == SyncRole::Off {
                st.role = SyncRole::Peer;
                changed = true;
            }
            if st.anchor_endpoint_id.is_none() {
                st.anchor_endpoint_id = Some(ep.clone());
                changed = true;
            }
            if st.allowed_peers.insert(ep) {
                changed = true;
            }
            if changed {
                let _ = self.save_state(&st);
            }
        } else if role == SyncRole::Anchor && has_backend {
            downloaded += self.pull_from_backend().await?;
        } else if role == SyncRole::Peer {
            if let Some(anchor) = anchor_ep {
                downloaded += self.pull_from_peer_endpoint(&anchor).await?;
            } else if let Some(first) = allowed_peers.first() {
                downloaded += self.pull_from_peer_endpoint(first).await?;
            } else if has_backend {
                downloaded += self.pull_from_backend().await?;
            } else {
                bail!("Peer 尚未绑定 Anchor 锚点设备且未配置直连外置存储");
            }
        } else if has_backend {
            downloaded += self.pull_from_backend().await?;
        } else {
            bail!("请先将本机设为 Anchor 并配置外置存储，或设为 Peer 并指定锚点设备");
        }

        let mut applied_recent = 0;
        let mut applied_remarks = 0;
        let mut applied_trust = 0;
        let mut applied_relays = false;
        let mut rejected_events = Vec::new();
        if let Some((merged, r, rm, t, rel)) = self.apply_local_events_if_ready()? {
            applied_recent = r;
            applied_remarks = rm;
            applied_trust = t;
            applied_relays = rel;
            rejected_events = merged.rejected_events;
        }
        let rev_epoch = self.state.lock().unwrap().revocation_epoch;
        Ok(SyncPushPullReport {
            action: "pull".into(),
            uploaded_events: 0,
            downloaded_events: downloaded,
            applied_recent,
            applied_remarks,
            applied_trust,
            applied_relays,
            rejected_events,
            revocation_epoch: rev_epoch,
        })
    }

    async fn pull_from_backend(&self) -> Result<usize> {
        let backend = self.build_backend_instance()?;
        let mut downloaded = 0usize;

        if let Some((raw, _)) = backend
            .get_bytes(VAULT_META_FILE)
            .await
            .map_err(|e| anyhow!("{e}"))?
        {
            let remote_meta: VaultMeta =
                serde_json::from_slice(&raw).context("解析远端 vault.meta.json 失败")?;
            remote_meta.verify_signature()?;
            let should_write = match self.read_vault_meta() {
                None => true,
                Some(local) => {
                    local.vault_id == remote_meta.vault_id
                        && remote_meta.meta_revision >= local.meta_revision
                }
            };
            if should_write {
                self.write_vault_meta(&remote_meta)?;
            }
        }

        if let Some((raw, _)) = backend
            .get_bytes(REVOCATIONS_BLOB_FILE)
            .await
            .map_err(|e| anyhow!("{e}"))?
            && let Ok(blob) = serde_json::from_slice::<EncryptedVaultBlob>(&raw)
        {
            let accept = self
                .read_revocations_blob()
                .is_none_or(|cur| blob.revision >= cur.revision);
            if accept {
                self.write_revocations_blob(&blob)?;
            }
        }

        if let Some((raw, _)) = backend
            .get_bytes(CERTS_BLOB_FILE)
            .await
            .map_err(|e| anyhow!("{e}"))?
            && let Ok(blob) = serde_json::from_slice::<EncryptedVaultBlob>(&raw)
        {
            let accept = self
                .read_certs_blob()
                .is_none_or(|cur| blob.revision >= cur.revision);
            if accept {
                self.write_certs_blob(&blob)?;
            }
        }

        let objs = backend
            .list_prefix("events")
            .await
            .map_err(|e| anyhow!("{e}"))?;
        let existing_keys: BTreeSet<(String, u64)> = self
            .load_local_events()
            .into_iter()
            .map(|e| (e.author_endpoint_id, e.seq))
            .collect();

        for obj in objs {
            if !obj.path.ends_with(".vault") {
                continue;
            }
            let Some((raw, _)) = backend
                .get_bytes(&obj.path)
                .await
                .map_err(|e| anyhow!("{e}"))?
            else {
                continue;
            };
            let Ok(ev) = serde_json::from_slice::<EncryptedVaultEvent>(&raw) else {
                continue;
            };
            if existing_keys.contains(&(ev.author_endpoint_id.clone(), ev.seq)) {
                continue;
            }
            self.save_local_event(&ev)?;
            downloaded += 1;
        }
        Ok(downloaded)
    }

    async fn connect_peer(&self, endpoint_id: &str) -> Result<Connection> {
        let ep_id: EndpointId = endpoint_id
            .parse()
            .map_err(|_| anyhow!("对端 EndpointId 格式无效：{endpoint_id}"))?;
        let node = self
            .node
            .read()
            .unwrap()
            .upgrade()
            .ok_or_else(|| anyhow!("当前 P2P 节点未运行，请在守护进程或桌面应用中执行 P2P 同步"))?;

        for (id, conn, _) in node.prober.live_connections() {
            if id == ep_id && conn.close_reason().is_none() {
                return Ok(conn);
            }
        }
        let registered_addr = self.peer_addrs.lock().unwrap().get(endpoint_id).cloned();
        if let Some(addr) = registered_addr {
            return connect_presence(&node.endpoint, addr)
                .await
                .map_err(|e| anyhow!("P2P 连接失败：{e:?}"));
        }
        node.presence_connect(ep_id).await
    }

    async fn pull_from_peer_endpoint(&self, peer_ep: &str) -> Result<usize> {
        let conn = self.connect_peer(peer_ep).await?;
        let forbidden = self.forbidden_literals();
        let (known_heads, known_rev_epoch, local_cert) = {
            let st = self.state.lock().unwrap();
            (
                self.local_heads(),
                st.revocation_epoch,
                st.local_cert.clone(),
            )
        };
        let reply = send_sync_probe(
            &conn,
            &SyncProbeMsg::PullDelta {
                known_heads,
                known_revocation_epoch: known_rev_epoch,
                sender_cert: local_cert,
            },
            &forbidden,
        )
        .await?
        .ok_or_else(|| anyhow!("对方未响应 P2P 同步请求"))?;

        match reply {
            SyncProbeReply::Delta {
                vault_meta,
                revocations_blob,
                certs_blob,
                events,
                revocation_epoch,
            } => {
                vault_meta.verify_signature()?;
                let accept_meta = match self.read_vault_meta() {
                    None => true,
                    Some(cur) => {
                        cur.vault_id == vault_meta.vault_id
                            && vault_meta.meta_revision >= cur.meta_revision
                    }
                };
                if accept_meta {
                    self.write_vault_meta(&vault_meta)?;
                }
                if let Some(blob) = revocations_blob {
                    let accept = self
                        .read_revocations_blob()
                        .is_none_or(|cur| blob.revision >= cur.revision);
                    if accept {
                        self.write_revocations_blob(&blob)?;
                    }
                }
                if let Some(blob) = certs_blob {
                    let accept = self
                        .read_certs_blob()
                        .is_none_or(|cur| blob.revision >= cur.revision);
                    if accept {
                        self.write_certs_blob(&blob)?;
                    }
                }
                let mut downloaded = 0usize;
                let existing: BTreeSet<(String, u64)> = self
                    .load_local_events()
                    .into_iter()
                    .map(|e| (e.author_endpoint_id, e.seq))
                    .collect();
                for ev in events {
                    if ev.vault_id == vault_meta.vault_id
                        && !existing.contains(&(ev.author_endpoint_id.clone(), ev.seq))
                    {
                        self.save_local_event(&ev)?;
                        downloaded += 1;
                    }
                }
                {
                    let mut st = self.state.lock().unwrap();
                    st.revocation_epoch = st.revocation_epoch.max(revocation_epoch);
                    st.last_sync_at = Some(now_secs());
                    self.save_state(&st)?;
                }
                Ok(downloaded)
            }
            SyncProbeReply::Rejected { reason } => bail!("对方拒绝 P2P 同步拉取：{reason}"),
            other => bail!("对方返回意外响应：{other:?}"),
        }
    }

    async fn push_to_anchor_if_configured(&self, meta: &VaultMeta) -> Result<()> {
        let anchor_ep = self.state.lock().unwrap().anchor_endpoint_id.clone();
        let Some(anchor) = anchor_ep else {
            return Ok(());
        };
        let _ = self.distribute_one(&anchor, meta).await?;
        Ok(())
    }

    pub async fn distribute(&self, target: Option<String>) -> Result<Vec<PeerDistributeResult>> {
        let _guard = self.op_lock.lock().await;
        let (_, meta, _) = self.ensure_unlocked_and_enrolled()?;
        let targets: Vec<String> = match target.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) => vec![self.resolve_known_endpoint(t)?],
            None => self
                .state
                .lock()
                .unwrap()
                .allowed_peers
                .iter()
                .cloned()
                .collect(),
        };
        if targets.is_empty() {
            bail!("P2P 同步白名单为空，请先通过 `p2pcli sync peers allow <device>` 放行至少一台设备");
        }
        let mut results = Vec::new();
        for ep in targets {
            if self.is_device_revoked(&ep) {
                results.push(PeerDistributeResult {
                    endpoint_id: ep.clone(),
                    name: ep[..8.min(ep.len())].to_string(),
                    ok: false,
                    pushed_events: 0,
                    pulled_events: 0,
                    error: Some("设备已被撤销，已跳过分发".into()),
                });
                continue;
            }
            let allowed = self.state.lock().unwrap().allowed_peers.contains(&ep);
            if !allowed {
                results.push(PeerDistributeResult {
                    endpoint_id: ep.clone(),
                    name: ep[..8.min(ep.len())].to_string(),
                    ok: false,
                    pushed_events: 0,
                    pulled_events: 0,
                    error: Some("设备不在 P2P 同步白名单内".into()),
                });
                continue;
            }
            let name = self
                .trust
                .get(&ep)
                .or_else(|| self.paired.get(&ep))
                .map(|d| d.name)
                .unwrap_or_else(|| ep[..8.min(ep.len())].to_string());
            match self.distribute_one(&ep, &meta).await {
                Ok((pushed, pulled)) => results.push(PeerDistributeResult {
                    endpoint_id: ep,
                    name,
                    ok: true,
                    pushed_events: pushed,
                    pulled_events: pulled,
                    error: None,
                }),
                Err(e) => results.push(PeerDistributeResult {
                    endpoint_id: ep,
                    name,
                    ok: false,
                    pushed_events: 0,
                    pulled_events: 0,
                    error: Some(format!("{e:#}")),
                }),
            }
        }
        let (role, has_backend) = {
            let st = self.state.lock().unwrap();
            (st.role, st.backend.is_some())
        };
        if role == SyncRole::Anchor && has_backend {
            let _ = self.upload_all_to_backend(&meta, None).await;
        }
        Ok(results)
    }

    async fn distribute_one(&self, peer_ep: &str, meta: &VaultMeta) -> Result<(usize, usize)> {
        let conn = self.connect_peer(peer_ep).await?;
        let forbidden = self.forbidden_literals();
        let local_events = self.load_local_events();
        let rev_blob = self.read_revocations_blob();
        let certs_blob = self.read_certs_blob();
        let local_cert = self.state.lock().unwrap().local_cert.clone();

        let push_reply = send_sync_probe(
            &conn,
            &SyncProbeMsg::PushDelta {
                vault_meta: meta.clone(),
                revocations_blob: rev_blob,
                certs_blob,
                events: local_events,
                sender_cert: local_cert,
            },
            &forbidden,
        )
        .await?
        .ok_or_else(|| anyhow!("对方未响应 P2P PushDelta"))?;

        let pushed = match push_reply {
            SyncProbeReply::PushAck { accepted, .. } => accepted,
            SyncProbeReply::Rejected { reason } => bail!("{reason}"),
            other => bail!("意外响应：{other:?}"),
        };

        let pulled = self.pull_from_peer_endpoint(peer_ep).await.unwrap_or(0);
        if pulled > 0 {
            let _ = self.apply_local_events_if_ready()?;
        }
        Ok((pushed, pulled))
    }

    pub async fn setup_2fa(&self, _regenerate_recovery: bool) -> Result<TwoFaSetupOutput> {
        let _guard = self.op_lock.lock().await;
        let (key, meta, bundle_opt) = self.ensure_unlocked_and_enrolled()?;
        let mut bundle = bundle_opt.ok_or_else(|| anyhow!("缺少 Vault 根密钥包"))?;
        let totp_secret = generate_totp_secret();
        let (recovery_plain, recovery_hashes) = generate_recovery_codes(&meta.vault_id, 8);
        bundle.totp_secret_b32 = Some(totp_secret.clone());
        bundle.recovery_code_hashes = recovery_hashes;
        let next_meta = meta.rewrap_bundle(&key, &bundle)?;
        self.write_vault_meta(&next_meta)?;
        {
            let mut v = self.vault.lock().unwrap();
            v.root_bundle = Some(bundle);
            v.consumed_recovery_hashes.clear();
        }
        {
            let mut st = self.state.lock().unwrap();
            st.totp_enabled_hint = true;
            self.save_state(&st)?;
        }
        let (role, has_backend) = {
            let st = self.state.lock().unwrap();
            (st.role, st.backend.is_some())
        };
        if role == SyncRole::Anchor && has_backend {
            self.upload_all_to_backend(&next_meta, None).await?;
        }
        Ok(TwoFaSetupOutput {
            vault_id: next_meta.vault_id.clone(),
            otpauth_uri: build_otpauth_uri("P2PCLI", &self.local_device_name(), &totp_secret),
            totp_secret_b32: totp_secret,
            recovery_codes: recovery_plain,
        })
    }

    pub async fn request_sas_enrollment(&self, target: &str) -> Result<SasRequestCreated> {
        let _guard = self.op_lock.lock().await;
        self.ensure_enabled_for_setup()?;
        let approver_ep = self.resolve_known_endpoint(target)?;
        let sk = self.local_secret_key_or_create()?;
        let conn = self.connect_peer(&approver_ep).await?;
        let forbidden = self.forbidden_literals();

        // 先通过 Status 探测对方 vault_id
        let vault_id = match self.read_vault_meta() {
            Some(m) => m.vault_id,
            None => {
                let status_reply = send_sync_probe(&conn, &SyncProbeMsg::Status, &forbidden)
                    .await?
                    .ok_or_else(|| anyhow!("对方未启用同步模块"))?;
                match status_reply {
                    SyncProbeReply::Status {
                        vault_id: Some(vid),
                        ..
                    } => vid,
                    SyncProbeReply::Status { vault_id: None, .. } => {
                        bail!("对方尚未初始化同步 Vault")
                    }
                    SyncProbeReply::Rejected { reason } => bail!("{reason}"),
                    other => bail!("意外响应：{other:?}"),
                }
            }
        };

        let now = now_secs();
        let req = SasEnrollRequest::new_signed(
            &sk,
            &vault_id,
            &self.local_device_name(),
            std::env::consts::OS,
            &approver_ep,
            now,
        );
        let reply = send_sync_probe(
            &conn,
            &SyncProbeMsg::SasEnrollRequest {
                request: req.clone(),
            },
            &forbidden,
        )
        .await?
        .ok_or_else(|| anyhow!("对方未响应 SAS 请求"))?;

        match reply {
            SyncProbeReply::SasPending {
                request_id,
                sas_code,
                candidate_fingerprint,
                vault_meta,
            } => {
                if let Some(meta) = vault_meta {
                    meta.verify_signature()?;
                    self.write_vault_meta(&meta)?;
                }
                Ok(SasRequestCreated {
                    request_id,
                    approver_endpoint_id: approver_ep,
                    sas_code,
                    local_fingerprint: candidate_fingerprint,
                    expires_at: now + SAS_REQUEST_TTL_SECS,
                })
            }
            SyncProbeReply::SasRejected { reason } | SyncProbeReply::Rejected { reason } => {
                bail!("对方拒绝 SAS 请求：{reason}")
            }
            other => bail!("意外 SAS 响应：{other:?}"),
        }
    }

    pub async fn poll_sas_enrollment(
        &self,
        target: &str,
        request_id: &str,
    ) -> Result<(SasRequestState, bool, SyncStatusView)> {
        let _guard = self.op_lock.lock().await;
        self.require_enabled()?;
        let approver_ep = self.resolve_known_endpoint(target)?;
        let conn = self.connect_peer(&approver_ep).await?;
        let forbidden = self.forbidden_literals();
        let reply = send_sync_probe(
            &conn,
            &SyncProbeMsg::SasEnrollPoll {
                request_id: request_id.to_string(),
            },
            &forbidden,
        )
        .await?
        .ok_or_else(|| anyhow!("对方未响应 SAS 轮询"))?;

        match reply {
            SyncProbeReply::SasPending { .. } => Ok((SasRequestState::Pending, false, self.status())),
            SyncProbeReply::SasRejected { reason } | SyncProbeReply::Rejected { reason } => {
                bail!("SAS 申请被拒绝：{reason}")
            }
            SyncProbeReply::SasApproved {
                cert,
                vault_meta,
                revocations_blob,
                certs_blob,
            } => {
                let root_pk = vault_meta.verify_signature()?;
                verify_enrollment_cert(
                    &cert,
                    &root_pk,
                    &vault_meta.vault_id,
                    &BTreeMap::new(),
                    now_secs(),
                    0,
                )?;
                self.write_vault_meta(&vault_meta)?;
                if let Some(b) = revocations_blob {
                    self.write_revocations_blob(&b)?;
                }
                if let Some(b) = certs_blob {
                    self.write_certs_blob(&b)?;
                }
                {
                    let mut st = self.state.lock().unwrap();
                    st.local_cert = Some(cert.clone());
                    if st.anchor_endpoint_id.is_none() {
                        st.anchor_endpoint_id = Some(approver_ep.clone());
                    }
                    if st.role == SyncRole::Off {
                        st.role = SyncRole::Peer;
                    }
                    st.allowed_peers.insert(approver_ep);
                    self.save_state(&st)?;
                }
                {
                    let mut v = self.vault.lock().unwrap();
                    v.certs.insert(cert.subject_endpoint_id.clone(), cert);
                    if v.master_key.is_some() {
                        v.two_fa_pending = false;
                    }
                }
                let _ = self.apply_local_events_if_ready()?;
                Ok((SasRequestState::Approved, true, self.status()))
            }
            other => bail!("意外 SAS 轮询响应：{other:?}"),
        }
    }

    pub fn list_pending_sas(&self) -> Vec<PendingSasRecord> {
        let now = now_secs();
        let mut v = self.vault.lock().unwrap();
        let mut out = Vec::new();
        for rec in v.pending_sas.values_mut() {
            if rec.state == SasRequestState::Pending
                && now.saturating_sub(rec.request.created_at) > SAS_REQUEST_TTL_SECS
            {
                rec.state = SasRequestState::Expired;
            }
            out.push(rec.clone());
        }
        out
    }

    pub async fn approve_sas(
        &self,
        request_id_or_device: &str,
        approve: bool,
    ) -> Result<DeviceEnrollmentCert> {
        match self.decide_sas(request_id_or_device, approve).await? {
            SasApproveResult::Approved(cert) => Ok(cert),
            SasApproveResult::Rejected { reason, .. } => bail!("{reason}"),
        }
    }

    pub async fn decide_sas(
        &self,
        request_id_or_device: &str,
        approve: bool,
    ) -> Result<SasApproveResult> {
        let _guard = self.op_lock.lock().await;
        let (key, meta, _) = self.ensure_unlocked_and_enrolled()?;
        let sk = self.local_secret_key_or_create()?;
        let self_ep = sk.public().to_string();
        let now = now_secs();

        let target_key = {
            let v = self.vault.lock().unwrap();
            v.pending_sas
                .iter()
                .find(|(id, rec)| {
                    *id == request_id_or_device
                        || rec.request.candidate_endpoint_id == request_id_or_device
                        || rec.request.candidate_name.eq_ignore_ascii_case(request_id_or_device)
                        || (request_id_or_device.len() >= 6
                            && rec
                                .request
                                .candidate_endpoint_id
                                .starts_with(request_id_or_device))
                })
                .map(|(k, _)| k.clone())
                .ok_or_else(|| anyhow!("未找到待核准的 SAS 入网请求：{request_id_or_device}"))?
        };

        if !approve {
            let candidate_name = {
                let mut v = self.vault.lock().unwrap();
                let rec = v.pending_sas.get_mut(&target_key).unwrap();
                rec.state = SasRequestState::Rejected;
                rec.request.candidate_name.clone()
            };
            self.emit_host_event(crate::host::HostEvent::ExternalSyncChanged {
                reason: "sas_rejected".into(),
                peer_name: Some(candidate_name.clone()),
                sas_code: None,
            });
            return Ok(SasApproveResult::Rejected {
                request_id: target_key,
                reason: format!("已拒绝设备 {candidate_name} 的入网请求"),
            });
        }

        let req = {
            let v = self.vault.lock().unwrap();
            let rec = v.pending_sas.get(&target_key).unwrap();
            rec.request.verify(&meta.vault_id, now)?;
            rec.request.clone()
        };

        if self.is_device_revoked(&req.candidate_endpoint_id) {
            bail!("目标设备已被撤销，禁止核准入网");
        }

        // 用 Vault 根密钥（若可用）或本机授权证书链签发 DeviceEnrollmentCert
        let cert = {
            let v = self.vault.lock().unwrap();
            let issuer_cert = self
                .state
                .lock()
                .unwrap()
                .local_cert
                .clone()
                .or_else(|| v.certs.get(&self_ep).cloned());
            if let Some(ic) = issuer_cert {
                sign_enrollment_cert(
                    &sk,
                    Some(ic),
                    &meta.vault_id,
                    &req.candidate_endpoint_id,
                    &req.candidate_name,
                    now,
                    None,
                    EnrollmentMethod::P2pSas,
                )?
            } else if let Some(bundle) = v.root_bundle.as_ref() {
                let root_sk = bundle.root_secret_key()?;
                sign_enrollment_cert(
                    &root_sk,
                    None,
                    &meta.vault_id,
                    &req.candidate_endpoint_id,
                    &req.candidate_name,
                    now,
                    None,
                    EnrollmentMethod::P2pSas,
                )?
            } else {
                bail!("本机缺少有效签发证书链");
            }
        };

        {
            let mut v = self.vault.lock().unwrap();
            v.certs.insert(req.candidate_endpoint_id.clone(), cert.clone());
            if let Some(rec) = v.pending_sas.get_mut(&target_key) {
                rec.state = SasRequestState::Approved;
                rec.issued_cert = Some(cert.clone());
            }
        }
        {
            let mut st = self.state.lock().unwrap();
            if st.auto_allow_enrolled_peers && !st.denied_peers.contains(&req.candidate_endpoint_id) {
                st.allowed_peers.insert(req.candidate_endpoint_id.clone());
            }
            self.save_state(&st)?;
        }
        if let Ok(ep_id) = req.candidate_endpoint_id.parse::<EndpointId>() {
            let _ = self
                .trust
                .add(&ep_id, &req.candidate_name, &req.candidate_platform);
        }
        self.seal_certs_and_revocations(&key, &meta)?;
        self.emit_host_event(crate::host::HostEvent::ExternalSyncChanged {
            reason: "sas_approved".into(),
            peer_name: Some(cert.subject_name.clone()),
            sas_code: None,
        });
        Ok(SasApproveResult::Approved(cert))
    }

    pub async fn verify_totp(&self, code: &str) -> Result<DeviceEnrollmentCert> {
        let _guard = self.op_lock.lock().await;
        self.require_enabled()?;
        let meta = self
            .read_vault_meta()
            .ok_or_else(|| anyhow!("Vault 尚未初始化"))?;
        let sk = self.local_secret_key_or_create()?;
        let self_ep = sk.public().to_string();
        if self.is_device_revoked(&self_ep) {
            bail!("本机已被撤销，禁止二次验证");
        }
        let (key, bundle) = {
            let v = self.vault.lock().unwrap();
            (
                v.master_key
                    .clone()
                    .ok_or_else(|| anyhow!("请先输入主口令解锁 Vault"))?,
                v.root_bundle
                    .clone()
                    .ok_or_else(|| anyhow!("缺少 Vault 根密钥包"))?,
            )
        };
        let secret_b32 = bundle
            .totp_secret_b32
            .as_deref()
            .ok_or_else(|| anyhow!("当前 Vault 未启用 TOTP 二次验证"))?;
        let now = now_secs();
        if !verify_totp_code(secret_b32, code, now, 1)? {
            bail!("TOTP 验证码错误或已过期");
        }
        let root_sk = bundle.root_secret_key()?;
        let cert = sign_enrollment_cert(
            &root_sk,
            None,
            &meta.vault_id,
            &self_ep,
            &self.local_device_name(),
            now,
            None,
            EnrollmentMethod::Totp,
        )?;
        {
            let mut v = self.vault.lock().unwrap();
            v.two_fa_pending = false;
            v.certs.insert(self_ep, cert.clone());
        }
        {
            let mut st = self.state.lock().unwrap();
            st.local_cert = Some(cert.clone());
            if st.role == SyncRole::Off {
                st.role = SyncRole::Peer;
            }
            self.save_state(&st)?;
        }
        self.seal_certs_and_revocations(&key, &meta)?;
        let _ = self.apply_local_events_if_ready()?;
        Ok(cert)
    }

    pub async fn verify_recovery_code(&self, code: &str) -> Result<DeviceEnrollmentCert> {
        let _guard = self.op_lock.lock().await;
        self.require_enabled()?;
        let meta = self
            .read_vault_meta()
            .ok_or_else(|| anyhow!("Vault 尚未初始化"))?;
        let sk = self.local_secret_key_or_create()?;
        let self_ep = sk.public().to_string();
        if self.is_device_revoked(&self_ep) {
            bail!("本机已被撤销，禁止使用恢复码接管");
        }
        let (key, bundle) = {
            let v = self.vault.lock().unwrap();
            (
                v.master_key
                    .clone()
                    .ok_or_else(|| anyhow!("请先输入主口令解锁 Vault"))?,
                v.root_bundle
                    .clone()
                    .ok_or_else(|| anyhow!("缺少 Vault 根密钥包"))?,
            )
        };
        // 先跑一次本地已拉取事件中的 consumed_recovery_hashes 合并，防止跨设备重放已消耗恢复码
        {
            let events = self.load_local_events();
            let (known_certs, known_revs) = {
                let v = self.vault.lock().unwrap();
                (
                    v.certs.values().cloned().collect::<Vec<_>>(),
                    v.revocations.values().cloned().collect::<Vec<_>>(),
                )
            };
            if let Ok(merged) =
                merge_vault_events(&meta, &key, &events, &known_certs, &known_revs, now_secs())
            {
                let mut v = self.vault.lock().unwrap();
                for h in merged.consumed_recovery_hashes {
                    v.consumed_recovery_hashes.insert(h);
                }
            }
        }
        let hit_hash = {
            let v = self.vault.lock().unwrap();
            verify_recovery_code_hash(
                &meta.vault_id,
                code,
                &bundle.recovery_code_hashes,
                &v.consumed_recovery_hashes,
            )
        }
        .ok_or_else(|| anyhow!("一次性恢复码无效或已被使用"))?;

        let now = now_secs();
        let root_sk = bundle.root_secret_key()?;
        let cert = sign_enrollment_cert(
            &root_sk,
            None,
            &meta.vault_id,
            &self_ep,
            &self.local_device_name(),
            now,
            None,
            EnrollmentMethod::RecoveryCode,
        )?;
        {
            let mut v = self.vault.lock().unwrap();
            v.two_fa_pending = false;
            v.certs.insert(self_ep.clone(), cert.clone());
            v.consumed_recovery_hashes.insert(hit_hash.clone());
        }
        {
            let mut st = self.state.lock().unwrap();
            st.local_cert = Some(cert.clone());
            if st.role == SyncRole::Off {
                st.role = SyncRole::Peer;
            }
            self.save_state(&st)?;
        }
        self.seal_certs_and_revocations(&key, &meta)?;
        let _ = self.apply_local_events_if_ready()?;

        // 写一条已消耗恢复码的事件，避免该恢复码再次被其他设备重放
        let forbidden = self.forbidden_literals();
        let body = SyncEventBody {
            certs: vec![cert.clone()],
            consumed_recovery_hashes: vec![hit_hash],
            ..Default::default()
        };
        let plain = serde_json::to_vec(&body)?;
        assert_payload_clean(&plain, &forbidden)?;
        let (seq, rev_epoch) = {
            let mut st = self.state.lock().unwrap();
            st.local_seq = st.local_seq.saturating_add(1);
            self.save_state(&st)?;
            (st.local_seq, st.revocation_epoch)
        };
        let ev = EncryptedVaultEvent::seal(
            &key,
            &sk,
            &meta.vault_id,
            seq,
            None,
            now,
            rev_epoch,
            &plain,
        )?;
        self.save_local_event(&ev)?;
        let (role, has_backend) = {
            let st = self.state.lock().unwrap();
            (st.role, st.backend.is_some())
        };
        if role == SyncRole::Anchor && has_backend {
            let _ = self.upload_all_to_backend(&meta, None).await;
        }
        Ok(cert)
    }

    pub async fn revoke_device(
        &self,
        target: &str,
        reason: Option<String>,
    ) -> Result<SignedRevocation> {
        let _guard = self.op_lock.lock().await;
        let (key, meta, bundle_opt) = self.ensure_unlocked_and_enrolled()?;
        let revoked_ep = self.resolve_known_endpoint(target)?;
        let sk = self.local_secret_key_or_create()?;
        let self_ep = sk.public().to_string();
        if revoked_ep == self_ep {
            bail!("不能撤销当前正在操作的本机设备");
        }
        let now = now_secs();
        let next_epoch = {
            let mut st = self.state.lock().unwrap();
            st.revocation_epoch = st.revocation_epoch.saturating_add(1);
            st.allowed_peers.remove(&revoked_ep);
            st.denied_peers.insert(revoked_ep.clone());
            self.save_state(&st)?;
            st.revocation_epoch
        };

        let rev = if let Some(bundle) = bundle_opt {
            let root_sk = bundle.root_secret_key()?;
            SignedRevocation::sign(
                &root_sk,
                None,
                &meta.vault_id,
                next_epoch,
                &revoked_ep,
                now,
                reason,
            )
        } else {
            let local_cert = self.state.lock().unwrap().local_cert.clone();
            SignedRevocation::sign(
                &sk,
                local_cert,
                &meta.vault_id,
                next_epoch,
                &revoked_ep,
                now,
                reason,
            )
        };
        rev.verify(&meta.verify_signature()?, &meta.vault_id, now)?;

        let _ = self.trust.remove(&revoked_ep);
        let _ = self.paired.remove(&revoked_ep);
        {
            let mut v = self.vault.lock().unwrap();
            v.revocations.insert(revoked_ep.clone(), rev.clone());
            v.certs.remove(&revoked_ep);
        }
        self.seal_certs_and_revocations(&key, &meta)?;

        // 追加撤销与移除 trust 的增量事件
        let forbidden = self.forbidden_literals();
        let body = SyncEventBody {
            trust_updates: vec![
                TrustSyncRecord {
                    list_kind: TrustListKind::Trusted,
                    endpoint_id: revoked_ep.clone(),
                    name: String::new(),
                    platform: String::new(),
                    added_at: now,
                    active: false,
                    updated_at: now,
                    revocation_epoch: next_epoch,
                },
                TrustSyncRecord {
                    list_kind: TrustListKind::Paired,
                    endpoint_id: revoked_ep,
                    name: String::new(),
                    platform: String::new(),
                    added_at: now,
                    active: false,
                    updated_at: now,
                    revocation_epoch: next_epoch,
                },
            ],
            revocations: vec![rev.clone()],
            ..Default::default()
        };
        let plain = serde_json::to_vec(&body)?;
        assert_payload_clean(&plain, &forbidden)?;
        let seq = {
            let mut st = self.state.lock().unwrap();
            st.local_seq = st.local_seq.saturating_add(1);
            self.save_state(&st)?;
            st.local_seq
        };
        let ev = EncryptedVaultEvent::seal(
            &key,
            &sk,
            &meta.vault_id,
            seq,
            None,
            now,
            next_epoch,
            &plain,
        )?;
        self.save_local_event(&ev)?;

        let (role, has_backend) = {
            let st = self.state.lock().unwrap();
            (st.role, st.backend.is_some())
        };
        if role == SyncRole::Anchor && has_backend {
            let _ = self.upload_all_to_backend(&meta, None).await;
        }
        Ok(rev)
    }

    pub async fn handle_rpc(&self, req: SyncRpcRequest) -> Result<SyncRpcResponse> {
        match req {
            SyncRpcRequest::Status => Ok(SyncRpcResponse::Status {
                status: self.status(),
            }),
            SyncRpcRequest::Init {
                passphrase,
                enable_totp,
                fast_kdf,
                remember_unlock_key,
            } => {
                let (status, two_fa, warning) = self
                    .init_vault_with_warning(passphrase, enable_totp, fast_kdf, remember_unlock_key)
                    .await?;
                Ok(SyncRpcResponse::Initialized {
                    status,
                    two_fa,
                    warning,
                })
            }
            SyncRpcRequest::Unlock {
                passphrase,
                remember_unlock_key,
            } => {
                let status = self.unlock_vault(passphrase, remember_unlock_key).await?;
                Ok(SyncRpcResponse::Status { status })
            }
            SyncRpcRequest::Lock => Ok(SyncRpcResponse::Status {
                status: self.lock_vault(),
            }),
            SyncRpcRequest::ConfigureBackend {
                config,
                secrets,
                allow_encrypted_cache,
            } => {
                let (status, secret_store_kind, warning) = self
                    .configure_backend(config, secrets, allow_encrypted_cache)
                    .await?;
                Ok(SyncRpcResponse::BackendConfigured {
                    status,
                    secret_store_kind,
                    warning,
                })
            }
            SyncRpcRequest::TestBackend => {
                let report = self.test_backend().await?;
                Ok(SyncRpcResponse::BackendTested { report })
            }
            SyncRpcRequest::ClearBackend => {
                let status = self.clear_backend().await?;
                Ok(SyncRpcResponse::Status { status })
            }
            SyncRpcRequest::SetRole {
                role,
                anchor_endpoint_id,
            } => {
                let status = self.set_role(role, anchor_endpoint_id).await?;
                Ok(SyncRpcResponse::Status { status })
            }
            SyncRpcRequest::PeersList => {
                self.require_enabled()?;
                Ok(SyncRpcResponse::Peers {
                    peers: self.list_peers(),
                })
            }
            SyncRpcRequest::PeerAllow { target, allow } => {
                let peers = self.set_peer_allowed(&target, allow).await?;
                Ok(SyncRpcResponse::Peers { peers })
            }
            SyncRpcRequest::SetAutoAllowEnrolled { enabled } => {
                let status = self.set_auto_allow_enrolled(enabled).await?;
                Ok(SyncRpcResponse::Status { status })
            }
            SyncRpcRequest::Push => {
                let report = self.push().await?;
                Ok(SyncRpcResponse::SyncReport {
                    report,
                    status: self.status(),
                })
            }
            SyncRpcRequest::Pull { peer_target } => {
                let report = self.pull(peer_target).await?;
                Ok(SyncRpcResponse::SyncReport {
                    report,
                    status: self.status(),
                })
            }
            SyncRpcRequest::Distribute { target } => {
                let results = self.distribute(target).await?;
                Ok(SyncRpcResponse::Distributed {
                    results,
                    status: self.status(),
                })
            }
            SyncRpcRequest::Setup2fa {
                regenerate_recovery,
            } => {
                let setup = self.setup_2fa(regenerate_recovery).await?;
                Ok(SyncRpcResponse::TwoFaSetup {
                    setup,
                    status: self.status(),
                })
            }
            SyncRpcRequest::RequestSas { target } => {
                let request = self.request_sas_enrollment(&target).await?;
                Ok(SyncRpcResponse::SasRequested { request })
            }
            SyncRpcRequest::PollSas { target, request_id } => {
                let (state, enrolled, status) =
                    self.poll_sas_enrollment(&target, &request_id).await?;
                Ok(SyncRpcResponse::SasPollResult {
                    state,
                    enrolled,
                    status,
                })
            }
            SyncRpcRequest::ListPendingSas => Ok(SyncRpcResponse::SasPending {
                pending: self.list_pending_sas(),
            }),
            SyncRpcRequest::ApproveSas {
                request_id_or_device,
                approve,
            } => match self.decide_sas(&request_id_or_device, approve).await? {
                SasApproveResult::Approved(cert) => Ok(SyncRpcResponse::SasApproved {
                    cert,
                    status: self.status(),
                }),
                SasApproveResult::Rejected { request_id, reason } => {
                    Ok(SyncRpcResponse::SasRejected {
                        request_id,
                        reason,
                        status: self.status(),
                    })
                }
            },
            SyncRpcRequest::Verify2fa { code } => {
                let cert = self.verify_totp(&code).await?;
                Ok(SyncRpcResponse::Verified {
                    cert,
                    status: self.status(),
                })
            }
            SyncRpcRequest::VerifyRecovery { code } => {
                let cert = self.verify_recovery_code(&code).await?;
                Ok(SyncRpcResponse::Verified {
                    cert,
                    status: self.status(),
                })
            }
            SyncRpcRequest::RevokeDevice { target, reason } => {
                let revocation = self.revoke_device(&target, reason).await?;
                Ok(SyncRpcResponse::Revoked {
                    revocation,
                    status: self.status(),
                })
            }
            SyncRpcRequest::ListDetails => {
                let pending = self.list_pending_sas();
                let (certs, revs) = {
                    let v = self.vault.lock().unwrap();
                    (
                        v.certs.values().cloned().collect(),
                        v.revocations.values().cloned().collect(),
                    )
                };
                Ok(SyncRpcResponse::Details {
                    status: self.status(),
                    enrolled_certs: certs,
                    revocations: revs,
                    pending_sas: pending,
                })
            }
        }
    }

    /// 同步处理来自已配对设备的 P2P 探针（由 `ModuleHook::on_probe` 调度，仅在模块 `Running` 时调用）。
    pub fn handle_p2p_probe(
        &self,
        peer_id: &str,
        payload: Option<serde_json::Value>,
    ) -> Option<serde_json::Value> {
        let val = payload?;
        let msg: SyncProbeMsg = serde_json::from_value(val).ok()?;
        let forbidden = self.forbidden_literals();
        let reply = self.dispatch_probe_msg(peer_id, msg);
        match serialize_clean_reply(&reply, &forbidden) {
            Ok(v) => Some(v),
            Err(e) => {
                warn!("P2P 同步响应防泄露校验拦截：{e:#}");
                Some(
                    serde_json::to_value(SyncProbeReply::Rejected {
                        reason: "安全防泄露检查拦截了异常响应".into(),
                    })
                    .unwrap_or(serde_json::Value::Null),
                )
            }
        }
    }

    fn dispatch_probe_msg(&self, peer_id: &str, msg: SyncProbeMsg) -> SyncProbeReply {
        let now = now_secs();
        let meta = self.read_vault_meta();
        let st = self.state.lock().unwrap().clone();

        if self.is_device_revoked(peer_id) {
            return SyncProbeReply::Rejected {
                reason: "设备已被同步群组撤销".into(),
            };
        }

        match msg {
            SyncProbeMsg::Status => SyncProbeReply::Status {
                role: st.role,
                vault_id: meta.as_ref().map(|m| m.vault_id.clone()),
                revocation_epoch: st.revocation_epoch,
                heads: if st.allowed_peers.contains(peer_id) {
                    self.local_heads()
                } else {
                    BTreeMap::new()
                },
            },
            SyncProbeMsg::SasEnrollRequest { request } => {
                let Some(meta) = meta else {
                    return SyncProbeReply::SasRejected {
                        reason: "本机尚未初始化同步 Vault".into(),
                    };
                };
                if request.candidate_endpoint_id != peer_id {
                    return SyncProbeReply::SasRejected {
                        reason: "SAS 请求公钥与 P2P 传输层身份不一致".into(),
                    };
                }
                if let Err(e) = request.verify(&meta.vault_id, now) {
                    return SyncProbeReply::SasRejected {
                        reason: format!("{e:#}"),
                    };
                }
                let sas_code = request.sas_code();
                let candidate_fingerprint = request.fingerprint();
                let request_id = request.request_id.clone();
                let peer_name = request.candidate_name.clone();
                let rec = PendingSasRecord {
                    request,
                    sas_code: sas_code.clone(),
                    candidate_fingerprint: candidate_fingerprint.clone(),
                    state: SasRequestState::Pending,
                    issued_cert: None,
                };
                self.vault
                    .lock()
                    .unwrap()
                    .pending_sas
                    .insert(request_id.clone(), rec);
                self.emit_host_event(crate::host::HostEvent::ExternalSyncChanged {
                    reason: "sas_request_received".into(),
                    peer_name: Some(peer_name),
                    sas_code: Some(sas_code.clone()),
                });
                SyncProbeReply::SasPending {
                    request_id,
                    sas_code,
                    candidate_fingerprint,
                    vault_meta: Some(meta),
                }
            }
            SyncProbeMsg::SasEnrollPoll { request_id } => {
                let Some(meta) = meta else {
                    return SyncProbeReply::SasRejected {
                        reason: "Vault 未初始化".into(),
                    };
                };
                let mut v = self.vault.lock().unwrap();
                let Some(rec) = v.pending_sas.get_mut(&request_id) else {
                    return SyncProbeReply::SasRejected {
                        reason: "SAS 请求不存在或已清理".into(),
                    };
                };
                if rec.request.candidate_endpoint_id != peer_id {
                    return SyncProbeReply::SasRejected {
                        reason: "轮询设备身份不匹配".into(),
                    };
                }
                if rec.state == SasRequestState::Pending
                    && now.saturating_sub(rec.request.created_at) > SAS_REQUEST_TTL_SECS
                {
                    rec.state = SasRequestState::Expired;
                }
                match rec.state {
                    SasRequestState::Pending => SyncProbeReply::SasPending {
                        request_id,
                        sas_code: rec.sas_code.clone(),
                        candidate_fingerprint: rec.candidate_fingerprint.clone(),
                        vault_meta: None,
                    },
                    SasRequestState::Approved => {
                        let Some(cert) = rec.issued_cert.clone() else {
                            return SyncProbeReply::SasRejected {
                                reason: "缺少已签发证书".into(),
                            };
                        };
                        drop(v);
                        SyncProbeReply::SasApproved {
                            cert,
                            vault_meta: meta,
                            revocations_blob: self.read_revocations_blob(),
                            certs_blob: self.read_certs_blob(),
                        }
                    }
                    SasRequestState::Rejected => SyncProbeReply::SasRejected {
                        reason: "已被持有设备拒绝".into(),
                    },
                    SasRequestState::Expired => SyncProbeReply::SasRejected {
                        reason: "SAS 验证请求已超时过期".into(),
                    },
                }
            }
            SyncProbeMsg::PullDelta {
                known_heads,
                known_revocation_epoch: _,
                sender_cert,
            } => {
                let Some(meta) = meta else {
                    return SyncProbeReply::Rejected {
                        reason: "本机 Vault 尚未初始化".into(),
                    };
                };
                if st.role == SyncRole::Off {
                    return SyncProbeReply::Rejected {
                        reason: "本机同步角色为 Off（已排除）".into(),
                    };
                }
                if !self.verify_peer_authorized(peer_id, &meta, sender_cert.as_ref(), now) {
                    return SyncProbeReply::Rejected {
                        reason: "设备未通过 2FA 入网认证或证书已失效".into(),
                    };
                }
                if !self.check_or_auto_allow_peer(peer_id) {
                    return SyncProbeReply::Rejected {
                        reason: "设备不在 P2P 同步白名单中".into(),
                    };
                }
                let delta_events: Vec<EncryptedVaultEvent> = self
                    .load_local_events()
                    .into_iter()
                    .filter(|ev| {
                        let known = known_heads.get(&ev.author_endpoint_id).copied().unwrap_or(0);
                        ev.seq > known
                    })
                    .collect();
                SyncProbeReply::Delta {
                    vault_meta: meta,
                    revocations_blob: self.read_revocations_blob(),
                    certs_blob: self.read_certs_blob(),
                    events: delta_events,
                    revocation_epoch: st.revocation_epoch,
                }
            }
            SyncProbeMsg::PushDelta {
                vault_meta,
                revocations_blob,
                certs_blob,
                events,
                sender_cert,
            } => {
                let Some(local_meta) = meta else {
                    return SyncProbeReply::Rejected {
                        reason: "本机 Vault 尚未初始化".into(),
                    };
                };
                if vault_meta.vault_id != local_meta.vault_id {
                    return SyncProbeReply::Rejected {
                        reason: "Vault ID 不匹配".into(),
                    };
                }
                if st.role == SyncRole::Off {
                    return SyncProbeReply::Rejected {
                        reason: "本机同步角色为 Off（已排除）".into(),
                    };
                }
                if !self.verify_peer_authorized(peer_id, &local_meta, sender_cert.as_ref(), now) {
                    return SyncProbeReply::Rejected {
                        reason: "发送设备未通过 2FA 入网认证或已被撤销".into(),
                    };
                }
                if !self.check_or_auto_allow_peer(peer_id) {
                    return SyncProbeReply::Rejected {
                        reason: "设备不在 P2P 同步白名单中".into(),
                    };
                }

                if vault_meta.meta_revision > local_meta.meta_revision
                    && vault_meta.verify_signature().is_ok()
                {
                    let _ = self.write_vault_meta(&vault_meta);
                }
                if let Some(blob) = revocations_blob
                    && self
                        .read_revocations_blob()
                        .is_none_or(|cur| blob.revision > cur.revision)
                {
                    let _ = self.write_revocations_blob(&blob);
                }
                if let Some(blob) = certs_blob
                    && self
                        .read_certs_blob()
                        .is_none_or(|cur| blob.revision > cur.revision)
                {
                    let _ = self.write_certs_blob(&blob);
                }

                let existing: BTreeSet<(String, u64)> = self
                    .load_local_events()
                    .into_iter()
                    .map(|e| (e.author_endpoint_id, e.seq))
                    .collect();
                let mut accepted = 0usize;
                let mut rejected = Vec::new();
                for ev in events {
                    if ev.vault_id != local_meta.vault_id {
                        rejected.push(format!("{}:{}: vault_id 不匹配", ev.author_endpoint_id, ev.seq));
                        continue;
                    }
                    if self.is_device_revoked(&ev.author_endpoint_id) {
                        rejected.push(format!("{}:{}: 作者已被撤销", ev.author_endpoint_id, ev.seq));
                        continue;
                    }
                    if existing.contains(&(ev.author_endpoint_id.clone(), ev.seq)) {
                        continue;
                    }
                    let Ok(pk) = ev.author_endpoint_id.parse::<PublicKey>() else {
                        rejected.push(format!("{}:{}: 公钥格式无效", ev.author_endpoint_id, ev.seq));
                        continue;
                    };
                    if crate::external_sync::crypto::verify_bytes(
                        &pk,
                        &ev.canonical_digest(),
                        &ev.signature_b64,
                    )
                    .is_err()
                    {
                        rejected.push(format!("{}:{}: 签名无效", ev.author_endpoint_id, ev.seq));
                        continue;
                    }
                    if self.save_local_event(&ev).is_ok() {
                        accepted += 1;
                    }
                }

                if accepted > 0 {
                    let _ = self.apply_local_events_if_ready();
                    if st.role == SyncRole::Anchor && st.backend.is_some() {
                        self.anchor_relay_notify.notify_one();
                    }
                    self.emit_host_event(crate::host::HostEvent::ExternalSyncChanged {
                        reason: "push_delta_received".into(),
                        peer_name: None,
                        sas_code: None,
                    });
                }
                let updated_epoch = self.state.lock().unwrap().revocation_epoch;
                SyncProbeReply::PushAck {
                    accepted,
                    rejected,
                    revocation_epoch: updated_epoch,
                }
            }
        }
    }

    fn check_or_auto_allow_peer(&self, peer_id: &str) -> bool {
        if self.is_device_revoked(peer_id) {
            return false;
        }
        let mut st = self.state.lock().unwrap();
        if st.allowed_peers.contains(peer_id) {
            return true;
        }
        if st.auto_allow_enrolled_peers && !st.denied_peers.contains(peer_id) {
            st.allowed_peers.insert(peer_id.to_string());
            let _ = self.save_state(&st);
            return true;
        }
        false
    }

    fn verify_peer_authorized(
        &self,
        peer_id: &str,
        meta: &VaultMeta,
        sender_cert: Option<&DeviceEnrollmentCert>,
        now: u64,
    ) -> bool {
        if self.is_device_revoked(peer_id) {
            return false;
        }
        if self.is_device_enrolled_local(peer_id, Some(meta)) {
            return true;
        }
        if let Some(cert) = sender_cert
            && cert.subject_endpoint_id == peer_id
            && let Ok(root_pk) = meta.verify_signature()
        {
            let rev_epochs: BTreeMap<String, u64> = self
                .vault
                .lock()
                .unwrap()
                .revocations
                .iter()
                .map(|(k, v)| (k.clone(), v.revocation_epoch))
                .collect();
            if verify_enrollment_cert(cert, &root_pk, &meta.vault_id, &rev_epochs, now, 0).is_ok() {
                self.vault
                    .lock()
                    .unwrap()
                    .certs
                    .insert(peer_id.to_string(), cert.clone());
                return true;
            }
        }
        false
    }
}

/// 挂接至 `ModuleHost` 的可热启停生命周期钩子（默认禁用时零背景任务、零磁盘、零网络）。
pub struct ExternalSyncHook {
    service: Arc<ExternalSyncService>,
}

impl ModuleHook for ExternalSyncHook {
    fn on_start(&self, ctx: ModuleContext) -> Result<()> {
        let svc = self.service.clone();
        let notify = self.service.anchor_relay_notify.clone();
        let token = ctx.token.clone();
        ctx.spawn(async move {
            if let Some(meta) = svc.read_vault_meta() {
                let _ = svc.try_auto_unlock_from_store(&meta);
            }
            loop {
                tokio::select! {
                    _ = token.cancelled() => break,
                    _ = notify.notified() => {
                        if let Some(meta) = svc.read_vault_meta() {
                            let (role, has_backend) = {
                                let st = svc.state.lock().unwrap();
                                (st.role, st.backend.is_some())
                            };
                            if role == SyncRole::Anchor && has_backend {
                                if let Err(e) = svc.upload_all_to_backend(&meta, None).await {
                                    debug!("Anchor 自动中继上传外置密文失败：{e:#}");
                                } else {
                                    info!("Anchor 已自动将收到的新密文增量中继上传至外置存储");
                                }
                            }
                        }
                    }
                }
            }
        });
        Ok(())
    }

    fn on_stop(&self) {
        self.service.vault.lock().unwrap().clear_secrets();
        self.service.secrets.clear_memory();
    }

    fn on_probe(
        &self,
        peer_id: &str,
        payload: Option<serde_json::Value>,
    ) -> Option<serde_json::Value> {
        self.service.handle_p2p_probe(peer_id, payload)
    }

    fn on_purge(&self) {
        self.service.vault.lock().unwrap().clear_secrets();
        let _ = self.service.secrets.clear_all();
        *self.service.state.lock().unwrap() = PersistedSyncState::default();
    }
}
