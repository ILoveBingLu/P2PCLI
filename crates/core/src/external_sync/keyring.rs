//! 外置凭证与可选主密钥的安全存放：
//! - 优先写入系统安全凭证区（macOS Keychain / Windows Credential Manager / Linux Secret Service）
//! - 无系统 Keyring 的无头环境默认仅驻留进程内存（`MemoryOnly`），仅在用户显式授权 `allow_encrypted_cache` 后写入 `0600` 权限的 `XChaCha20-Poly1305` 加密缓存 `secrets.enc`
//! - 全路径禁止明文打印或写入 `config.json` / Vault / 日志。

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow, bail};
#[cfg(target_os = "macos")]
use base64::Engine as _;
#[cfg(target_os = "macos")]
use base64::engine::general_purpose::STANDARD as B64;
use ring::hkdf;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::external_sync::crypto::{
    MasterKey, aead_decrypt, aead_encrypt, secret_key_to_hex, sha256_hex,
};
use crate::identity::load_or_create_key;
use crate::store::write_private;

const SECRETS_CACHE_FILE: &str = "secrets.enc";
const ACCOUNT_BACKEND: &str = "backend";
const ACCOUNT_MASTER_KEY: &str = "master_key";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SecretStoreKind {
    MacosKeychain,
    WindowsCredentialManager,
    LinuxSecretService,
    EncryptedCache,
    MemoryOnly,
}

impl SecretStoreKind {
    pub fn is_os_keyring(self) -> bool {
        matches!(
            self,
            Self::MacosKeychain | Self::WindowsCredentialManager | Self::LinuxSecretService
        )
    }
}

/// 各存储后端的敏感凭证（离开作用域自动擦零，`Debug` 输出脱敏）。
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendSecrets {
    #[default]
    None,
    S3 {
        access_key_id: String,
        secret_access_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_token: Option<String>,
    },
    Github {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pat: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deploy_key_path: Option<String>,
    },
    WebDav {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bearer_token: Option<String>,
    },
}

impl fmt::Debug for BackendSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("BackendSecrets::None"),
            Self::S3 { .. } => f.write_str("BackendSecrets::S3([REDACTED])"),
            Self::Github {
                deploy_key_path, ..
            } => f
                .debug_struct("BackendSecrets::Github")
                .field("pat", &"[REDACTED]")
                .field("deploy_key_path", deploy_key_path)
                .finish(),
            Self::WebDav { .. } => f.write_str("BackendSecrets::WebDav([REDACTED])"),
        }
    }
}

impl BackendSecrets {
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::None)
    }

    /// 返回所有不得出现在外置 Vault 或 P2P 封包中的敏感字面量，供防泄露守卫校验。
    pub fn sensitive_literals(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push_nonempty = |s: &str| {
            let t = s.trim();
            if t.len() >= 4 {
                out.push(t.to_string());
            }
        };
        match self {
            Self::None => {}
            Self::S3 {
                access_key_id,
                secret_access_key,
                session_token,
            } => {
                push_nonempty(access_key_id);
                push_nonempty(secret_access_key);
                if let Some(tok) = session_token {
                    push_nonempty(tok);
                }
            }
            Self::Github {
                pat,
                deploy_key_path,
            } => {
                if let Some(p) = pat {
                    push_nonempty(p);
                }
                if let Some(k) = deploy_key_path {
                    push_nonempty(k);
                }
            }
            Self::WebDav {
                username,
                password,
                bearer_token,
            } => {
                if let Some(u) = username {
                    if u.trim().len() >= 6 {
                        push_nonempty(u);
                    }
                }
                if let Some(p) = password {
                    push_nonempty(p);
                }
                if let Some(t) = bearer_token {
                    push_nonempty(t);
                }
            }
        }
        out
    }
}

#[derive(Clone, Default, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
struct CachedSecretsFile {
    backend: Option<BackendSecrets>,
    master_key_b64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EncryptedCacheEnvelope {
    version: u32,
    nonce_b64: String,
    ciphertext_b64: String,
}

#[derive(Debug, Clone)]
pub struct SecretSaveResult {
    pub kind: SecretStoreKind,
    pub os_keyring_error: Option<String>,
}

/// 进程内 + OS Keyring + 可选加密缓存的统一凭据存储管理器。
pub struct SecretStore {
    root_data_dir: PathBuf,
    module_data_dir: PathBuf,
    service_tag: String,
    disable_os_keyring: AtomicBool,
    memory: Mutex<HashMap<String, String>>,
    last_kind: Mutex<SecretStoreKind>,
}

impl SecretStore {
    pub fn new(root_data_dir: &Path, module_data_dir: &Path) -> Self {
        Self::new_inner(root_data_dir, module_data_dir, keyring_disabled_by_env())
    }

    pub fn new_without_os_keyring(root_data_dir: &Path, module_data_dir: &Path) -> Self {
        Self::new_inner(root_data_dir, module_data_dir, true)
    }

    fn new_inner(
        root_data_dir: &Path,
        module_data_dir: &Path,
        disable_os_keyring: bool,
    ) -> Self {
        let canonical = std::fs::canonicalize(root_data_dir)
            .unwrap_or_else(|_| root_data_dir.to_path_buf());
        let tag = sha256_hex(canonical.to_string_lossy().as_bytes())[..16].to_string();
        Self {
            root_data_dir: root_data_dir.to_path_buf(),
            module_data_dir: module_data_dir.to_path_buf(),
            service_tag: format!("p2pcli.extsync.{tag}"),
            disable_os_keyring: AtomicBool::new(disable_os_keyring),
            memory: Mutex::new(HashMap::new()),
            last_kind: Mutex::new(if disable_os_keyring {
                SecretStoreKind::MemoryOnly
            } else {
                default_kind_for_os()
            }),
        }
    }

    pub fn set_os_keyring_disabled(&self, disabled: bool) {
        self.disable_os_keyring.store(disabled, Ordering::Release);
        *self.last_kind.lock().unwrap() = if disabled {
            SecretStoreKind::MemoryOnly
        } else {
            default_kind_for_os()
        };
    }

    pub fn last_kind(&self) -> SecretStoreKind {
        *self.last_kind.lock().unwrap()
    }

    pub fn encrypted_cache_path(&self) -> PathBuf {
        self.module_data_dir.join(SECRETS_CACHE_FILE)
    }

    pub fn save_backend_secrets(
        &self,
        secrets: &BackendSecrets,
        allow_encrypted_cache: bool,
    ) -> Result<SecretSaveResult> {
        let mut json = serde_json::to_string(secrets)?;
        let res = self.save_raw(ACCOUNT_BACKEND, &json, allow_encrypted_cache);
        json.zeroize();
        res
    }

    pub fn load_backend_secrets(
        &self,
        allow_encrypted_cache: bool,
    ) -> Result<Option<BackendSecrets>> {
        let Some(mut json) = self.load_raw(ACCOUNT_BACKEND, allow_encrypted_cache)? else {
            return Ok(None);
        };
        let parsed: BackendSecrets =
            serde_json::from_str(&json).context("解析已保存的外置存储凭证失败")?;
        json.zeroize();
        Ok(Some(parsed))
    }

    pub fn save_master_key(
        &self,
        key: &MasterKey,
        allow_encrypted_cache: bool,
    ) -> Result<SecretSaveResult> {
        let mut b64 = key.to_b64();
        let res = self.save_raw(ACCOUNT_MASTER_KEY, &b64, allow_encrypted_cache);
        b64.zeroize();
        res
    }

    pub fn load_master_key(&self, allow_encrypted_cache: bool) -> Result<Option<MasterKey>> {
        let Some(mut b64) = self.load_raw(ACCOUNT_MASTER_KEY, allow_encrypted_cache)? else {
            return Ok(None);
        };
        let parsed = MasterKey::from_b64(&b64);
        b64.zeroize();
        parsed.map(Some)
    }

    pub fn clear_memory(&self) {
        let mut mem = self.memory.lock().unwrap();
        for (_, v) in mem.iter_mut() {
            v.zeroize();
        }
        mem.clear();
    }

    pub fn clear_all(&self) -> Result<()> {
        self.clear_memory();
        if !self.disable_os_keyring.load(Ordering::Acquire) {
            let _ = os_delete(&self.service_tag, ACCOUNT_BACKEND);
            let _ = os_delete(&self.service_tag, ACCOUNT_MASTER_KEY);
        }
        let cache = self.encrypted_cache_path();
        if cache.exists() {
            let _ = std::fs::remove_file(cache);
        }
        Ok(())
    }

    pub fn clear_backend_only(&self) -> Result<()> {
        if let Some(mut v) = self.memory.lock().unwrap().remove(ACCOUNT_BACKEND) {
            v.zeroize();
        }
        if !self.disable_os_keyring.load(Ordering::Acquire) {
            let _ = os_delete(&self.service_tag, ACCOUNT_BACKEND);
        }
        let cache = self.encrypted_cache_path();
        if cache.exists()
            && let Ok(mut file) = self.read_encrypted_cache()
        {
            file.backend = None;
            if file.master_key_b64.is_none() {
                let _ = std::fs::remove_file(cache);
            } else {
                let _ = self.write_encrypted_cache(&file);
            }
        }
        Ok(())
    }

    fn save_raw(
        &self,
        account: &str,
        value: &str,
        allow_encrypted_cache: bool,
    ) -> Result<SecretSaveResult> {
        self.memory
            .lock()
            .unwrap()
            .insert(account.to_string(), value.to_string());

        let os_err = if self.disable_os_keyring.load(Ordering::Acquire) {
            "系统凭据区已禁用".to_string()
        } else {
            match os_store(&self.service_tag, account, value) {
                Ok(kind) => {
                    *self.last_kind.lock().unwrap() = kind;
                    return Ok(SecretSaveResult {
                        kind,
                        os_keyring_error: None,
                    });
                }
                Err(err) => format!("{err:#}"),
            }
        };

        if allow_encrypted_cache {
            let mut cache = self.read_encrypted_cache().unwrap_or_default();
            match account {
                ACCOUNT_BACKEND => {
                    let parsed: BackendSecrets = serde_json::from_str(value)?;
                    cache.backend = Some(parsed);
                }
                ACCOUNT_MASTER_KEY => {
                    cache.master_key_b64 = Some(value.to_string());
                }
                _ => bail!("未知凭证键：{account}"),
            }
            self.write_encrypted_cache(&cache)?;
            *self.last_kind.lock().unwrap() = SecretStoreKind::EncryptedCache;
            return Ok(SecretSaveResult {
                kind: SecretStoreKind::EncryptedCache,
                os_keyring_error: Some(os_err),
            });
        }

        *self.last_kind.lock().unwrap() = SecretStoreKind::MemoryOnly;
        Ok(SecretSaveResult {
            kind: SecretStoreKind::MemoryOnly,
            os_keyring_error: Some(os_err),
        })
    }

    fn load_raw(&self, account: &str, allow_encrypted_cache: bool) -> Result<Option<String>> {
        if let Some(val) = self.memory.lock().unwrap().get(account).cloned() {
            return Ok(Some(val));
        }

        if !self.disable_os_keyring.load(Ordering::Acquire) {
            match os_load(&self.service_tag, account) {
                Ok(Some((kind, val))) => {
                    *self.last_kind.lock().unwrap() = kind;
                    self.memory
                        .lock()
                        .unwrap()
                        .insert(account.to_string(), val.clone());
                    return Ok(Some(val));
                }
                Ok(None) => {}
                Err(_) => {}
            }
        }

        if allow_encrypted_cache && self.encrypted_cache_path().exists() {
            let cache = self.read_encrypted_cache()?;
            let found = match account {
                ACCOUNT_BACKEND => cache
                    .backend
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                ACCOUNT_MASTER_KEY => cache.master_key_b64.clone(),
                _ => None,
            };
            if let Some(val) = found {
                *self.last_kind.lock().unwrap() = SecretStoreKind::EncryptedCache;
                self.memory
                    .lock()
                    .unwrap()
                    .insert(account.to_string(), val.clone());
                return Ok(Some(val));
            }
        }
        Ok(None)
    }

    fn derive_cache_key(&self) -> Result<MasterKey> {
        let sk = load_or_create_key(&self.root_data_dir)?;
        let mut sk_hex = secret_key_to_hex(&sk);
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, self.service_tag.as_bytes());
        let prk = salt.extract(sk_hex.as_bytes());
        sk_hex.zeroize();
        let info = [b"p2pcli-sync-secrets-cache-v1".as_slice()];
        let okm = prk
            .expand(&info, HkdfLen32)
            .map_err(|_| anyhow!("HKDF 扩展加密缓存密钥失败"))?;
        let mut bytes = [0u8; 32];
        okm.fill(&mut bytes)
            .map_err(|_| anyhow!("HKDF 填充加密缓存密钥失败"))?;
        Ok(MasterKey::from_bytes(bytes))
    }

    fn read_encrypted_cache(&self) -> Result<CachedSecretsFile> {
        let path = self.encrypted_cache_path();
        let bytes = std::fs::read(&path)
            .with_context(|| format!("读取加密凭证缓存失败：{}", path.display()))?;
        let env: EncryptedCacheEnvelope =
            serde_json::from_slice(&bytes).context("解析加密凭证缓存格式失败")?;
        if env.version != 1 {
            bail!("不支持的凭证缓存版本：{}", env.version);
        }
        let key = self.derive_cache_key()?;
        let aad = format!("p2pcli-sync-secrets-cache-v1|{}", self.service_tag);
        let mut plain = aead_decrypt(&key, &env.nonce_b64, &env.ciphertext_b64, aad.as_bytes())?;
        let parsed: CachedSecretsFile =
            serde_json::from_slice(&plain).context("反序列化加密凭证缓存失败")?;
        plain.zeroize();
        Ok(parsed)
    }

    fn write_encrypted_cache(&self, cache: &CachedSecretsFile) -> Result<()> {
        std::fs::create_dir_all(&self.module_data_dir).with_context(|| {
            format!("创建子模块目录失败：{}", self.module_data_dir.display())
        })?;
        let key = self.derive_cache_key()?;
        let aad = format!("p2pcli-sync-secrets-cache-v1|{}", self.service_tag);
        let mut plain = serde_json::to_vec(cache)?;
        let enc = aead_encrypt(&key, &plain, aad.as_bytes());
        plain.zeroize();
        let (nonce_b64, ciphertext_b64) = enc?;
        let env = EncryptedCacheEnvelope {
            version: 1,
            nonce_b64,
            ciphertext_b64,
        };
        let bytes = serde_json::to_vec_pretty(&env)?;
        write_private(&self.encrypted_cache_path(), &bytes)
    }
}

struct HkdfLen32;

impl hkdf::KeyType for HkdfLen32 {
    fn len(&self) -> usize {
        32
    }
}

fn keyring_disabled_by_env() -> bool {
    std::env::var("P2PCLI_SYNC_KEYRING")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "disabled" | "off" | "0" | "false"))
}

fn default_kind_for_os() -> SecretStoreKind {
    if keyring_disabled_by_env() {
        return SecretStoreKind::MemoryOnly;
    }
    #[cfg(target_os = "macos")]
    {
        SecretStoreKind::MacosKeychain
    }
    #[cfg(target_os = "windows")]
    {
        SecretStoreKind::WindowsCredentialManager
    }
    #[cfg(target_os = "linux")]
    {
        SecretStoreKind::LinuxSecretService
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        SecretStoreKind::MemoryOnly
    }
}

fn os_store(service: &str, account: &str, value: &str) -> Result<SecretStoreKind> {
    if keyring_disabled_by_env() {
        bail!("已通过 P2PCLI_SYNC_KEYRING=disabled 禁用系统凭据区");
    }
    #[cfg(target_os = "macos")]
    {
        macos_store(service, account, value)?;
        Ok(SecretStoreKind::MacosKeychain)
    }
    #[cfg(target_os = "windows")]
    {
        windows_store(service, account, value)?;
        Ok(SecretStoreKind::WindowsCredentialManager)
    }
    #[cfg(target_os = "linux")]
    {
        linux_store(service, account, value)?;
        Ok(SecretStoreKind::LinuxSecretService)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (service, account, value);
        bail!("当前平台无原生系统凭据区支持")
    }
}

fn os_load(service: &str, account: &str) -> Result<Option<(SecretStoreKind, String)>> {
    if keyring_disabled_by_env() {
        return Ok(None);
    }
    #[cfg(target_os = "macos")]
    {
        return Ok(macos_load(service, account)?.map(|v| (SecretStoreKind::MacosKeychain, v)));
    }
    #[cfg(target_os = "windows")]
    {
        return Ok(
            windows_load(service, account)?.map(|v| (SecretStoreKind::WindowsCredentialManager, v))
        );
    }
    #[cfg(target_os = "linux")]
    {
        return Ok(
            linux_load(service, account)?.map(|v| (SecretStoreKind::LinuxSecretService, v))
        );
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (service, account);
        Ok(None)
    }
}

fn os_delete(service: &str, account: &str) -> Result<()> {
    if keyring_disabled_by_env() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        return macos_delete(service, account);
    }
    #[cfg(target_os = "windows")]
    {
        return windows_delete(service, account);
    }
    #[cfg(target_os = "linux")]
    {
        return linux_delete(service, account);
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (service, account);
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn macos_store(service: &str, account: &str, value: &str) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut encoded = B64.encode(value.as_bytes());
    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("启动 macOS security 失败")?;
    if let Some(mut stdin) = child.stdin.take() {
        let mut cmd = format!("add-generic-password -U -a {account} -s {service} -w {encoded}\n");
        let write_res = stdin.write_all(cmd.as_bytes());
        cmd.zeroize();
        encoded.zeroize();
        write_res?;
    } else {
        encoded.zeroize();
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!("写入 macOS Keychain 失败：{}", err.trim());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_load(service: &str, account: &str) -> Result<Option<String>> {
    use std::process::Command;

    let output = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-a", account, "-s", service, "-w"])
        .output()
        .context("调用 macOS security 失败")?;
    if !output.status.success() {
        if output.status.code() == Some(44) {
            return Ok(None);
        }
        return Ok(None);
    }
    let encoded = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if encoded.is_empty() {
        return Ok(None);
    }
    let mut raw = match B64.decode(&encoded) {
        Ok(b) => b,
        Err(_) => return Ok(Some(encoded)),
    };
    let text = String::from_utf8(raw.clone()).context("Keychain 数据不是 UTF-8")?;
    raw.zeroize();
    Ok(Some(text))
}

#[cfg(target_os = "macos")]
fn macos_delete(service: &str, account: &str) -> Result<()> {
    use std::process::Command;
    let _ = Command::new("/usr/bin/security")
        .args(["delete-generic-password", "-a", account, "-s", service])
        .output();
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_store(service: &str, account: &str, value: &str) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let label = format!("P2PCLI ExternalSync ({account})");
    let mut child = Command::new("secret-tool")
        .args(["store", "--label", &label, "service", service, "account", account])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("未找到或无法启动 secret-tool")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(value.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!("写入 Secret Service 失败：{}", err.trim());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_load(service: &str, account: &str) -> Result<Option<String>> {
    use std::process::Command;

    let output = Command::new("secret-tool")
        .args(["lookup", "service", service, "account", account])
        .output()
        .context("调用 secret-tool 失败")?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8(output.stdout).context("Secret Service 内容非 UTF-8")?;
    let trimmed = text.trim_end_matches('\n').to_string();
    Ok((!trimmed.is_empty()).then_some(trimmed))
}

#[cfg(target_os = "linux")]
fn linux_delete(service: &str, account: &str) -> Result<()> {
    use std::process::Command;
    let _ = Command::new("secret-tool")
        .args(["clear", "service", service, "account", account])
        .output();
    Ok(())
}

#[cfg(target_os = "windows")]
fn win_target(service: &str, account: &str) -> Vec<u16> {
    format!("{service}:{account}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(target_os = "windows")]
fn windows_store(service: &str, account: &str, value: &str) -> Result<()> {
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
    };

    let target = win_target(service, account);
    let user: Vec<u16> = account.encode_utf16().chain(std::iter::once(0)).collect();
    let mut blob = value.as_bytes().to_vec();
    let cred = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_ptr() as *mut u16,
        CredentialBlobSize: u32::try_from(blob.len()).context("凭证内容过大")?,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: user.as_ptr() as *mut u16,
        ..Default::default()
    };
    let ok = unsafe { CredWriteW(&cred, 0) };
    blob.zeroize();
    if ok == 0 {
        return Err(std::io::Error::last_os_error()).context("写入 Windows 凭据管理器失败");
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_load(service: &str, account: &str) -> Result<Option<String>> {
    use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
    use windows_sys::Win32::Security::Credentials::{
        CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
    };

    let target = win_target(service, account);
    let mut ptr: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
            return Ok(None);
        }
        return Err(err).context("读取 Windows 凭据管理器失败");
    }
    let result = unsafe {
        let cred = &*ptr;
        let len = cred.CredentialBlobSize as usize;
        if cred.CredentialBlob.is_null() || len == 0 {
            Ok(None)
        } else {
            let slice = std::slice::from_raw_parts(cred.CredentialBlob, len);
            Ok(Some(
                String::from_utf8(slice.to_vec()).context("Windows 凭据内容不是 UTF-8")?,
            ))
        }
    };
    unsafe { CredFree(ptr as *const core::ffi::c_void) };
    result
}

#[cfg(target_os = "windows")]
fn windows_delete(service: &str, account: &str) -> Result<()> {
    use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
    let target = win_target(service, account);
    unsafe {
        CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_debug_redacted_and_encrypted_cache_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-keyring-test-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        let mod_dir = dir.join("modules").join("external_sync");
        std::fs::create_dir_all(&dir).unwrap();

        let s = BackendSecrets::S3 {
            access_key_id: "AKIA_TEST_KEY".into(),
            secret_access_key: "SUPER_SECRET_ACCESS_KEY".into(),
            session_token: Some("SESSION_TOK_999".into()),
        };
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("SUPER_SECRET_ACCESS_KEY"));
        assert!(!dbg.contains("AKIA_TEST_KEY"));

        // 未启用 OS Keyring 时默认仅驻留内存（不落盘 secrets.enc）
        let store = SecretStore::new_without_os_keyring(&dir, &mod_dir);
        let saved = store.save_backend_secrets(&s, false).unwrap();
        assert_eq!(saved.kind, SecretStoreKind::MemoryOnly);
        assert!(!store.encrypted_cache_path().exists());

        // 显式授权 allow_encrypted_cache 后落盘为密文且无任何明文密钥
        let saved2 = store.save_backend_secrets(&s, true).unwrap();
        assert_eq!(saved2.kind, SecretStoreKind::EncryptedCache);
        let raw_cache = std::fs::read_to_string(store.encrypted_cache_path()).unwrap();
        assert!(!raw_cache.contains("SUPER_SECRET_ACCESS_KEY"));
        assert!(!raw_cache.contains("AKIA_TEST_KEY"));

        // 清内存后重新加载加密缓存
        store.clear_memory();
        let loaded = store.load_backend_secrets(true).unwrap().unwrap();
        assert_eq!(loaded, s);

        store.clear_all().unwrap();
        assert!(!store.encrypted_cache_path().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
