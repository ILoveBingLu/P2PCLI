//! 端到端加密原语：`Argon2id` 主密钥衍生、`XChaCha20-Poly1305`（24-byte 随机 nonce + AAD 绑定）与 Ed25519 签名。

use std::fmt;

use anyhow::{Context, Result, anyhow, bail};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;
use iroh::{PublicKey, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Vault 格式版本（绑定于 AEAD Additional Data 中防跨版本降级）。
pub const VAULT_SCHEMA_VERSION: u32 = 1;
/// 生产默认 Argon2id 参数：64 MiB、3 轮、1 并发。
pub const DEFAULT_ARGON2_M_COST_KIB: u32 = 65_536;
pub const DEFAULT_ARGON2_T_COST: u32 = 3;
pub const DEFAULT_ARGON2_P_COST: u32 = 1;
/// 测试用快速 Argon2id 参数，避免单测在循环中耗时过长。
pub const FAST_ARGON2_M_COST_KIB: u32 = 1_024;
pub const FAST_ARGON2_T_COST: u32 = 1;
pub const FAST_ARGON2_P_COST: u32 = 1;

/// Argon2id 密钥衍生参数（随 `vault.meta.json` 持久化）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KdfParams {
    pub algorithm: String,
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    pub salt_b64: String,
}

impl KdfParams {
    pub fn default_production() -> Self {
        let salt: [u8; 16] = rand::random();
        Self {
            algorithm: "argon2id".into(),
            m_cost_kib: DEFAULT_ARGON2_M_COST_KIB,
            t_cost: DEFAULT_ARGON2_T_COST,
            p_cost: DEFAULT_ARGON2_P_COST,
            salt_b64: B64.encode(salt),
        }
    }

    pub fn fast_for_test() -> Self {
        let salt: [u8; 16] = rand::random();
        Self {
            algorithm: "argon2id".into(),
            m_cost_kib: FAST_ARGON2_M_COST_KIB,
            t_cost: FAST_ARGON2_T_COST,
            p_cost: FAST_ARGON2_P_COST,
            salt_b64: B64.encode(salt),
        }
    }

    pub fn validate(&self) -> Result<Vec<u8>> {
        if self.algorithm != "argon2id" {
            bail!("不支持的 KDF 算法：{}", self.algorithm);
        }
        if self.m_cost_kib < 64 {
            bail!("Argon2id 内存参数过低：{}", self.m_cost_kib);
        }
        if self.t_cost < 1 || self.p_cost < 1 {
            bail!("Argon2id 轮数或并行度无效");
        }
        let salt = B64
            .decode(self.salt_b64.trim())
            .context("KDF salt Base64 格式无效")?;
        if salt.len() < 8 {
            bail!("KDF salt 长度不足 8 字节");
        }
        Ok(salt)
    }
}

/// 32 字节 Vault 主密钥；离开作用域自动擦零，`Debug` 输出脱敏。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MasterKey([u8; 32]);

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

impl MasterKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_b64(&self) -> String {
        B64.encode(self.0)
    }

    pub fn from_b64(encoded: &str) -> Result<Self> {
        let mut raw = B64
            .decode(encoded.trim())
            .context("主密钥 Base64 格式无效")?;
        if raw.len() != 32 {
            raw.zeroize();
            bail!("主密钥长度必须为 32 字节");
        }
        let mut out = [0u8; 32];
        out.copy_from_slice(&raw);
        raw.zeroize();
        Ok(Self(out))
    }
}

/// 由主口令和 `KdfParams` 衍生 256-bit `MasterKey`。
pub fn derive_master_key(passphrase: &str, kdf: &KdfParams) -> Result<MasterKey> {
    if passphrase.is_empty() {
        bail!("Vault 主口令不能为空");
    }
    let salt = kdf.validate()?;
    let params = Params::new(kdf.m_cost_kib, kdf.t_cost, kdf.p_cost, Some(32))
        .map_err(|e| anyhow!("构建 Argon2id 参数失败：{e}"))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = [0u8; 32];
    argon2
        .hash_password_into(passphrase.as_bytes(), &salt, &mut key)
        .map_err(|e| anyhow!("Argon2id 密钥衍生失败：{e}"))?;
    Ok(MasterKey(key))
}

/// 构造事件增量包的 AEAD Additional Data，绑定 `(vault_id, schema_version, author_endpoint_id, seq)`。
pub fn event_aad(
    vault_id: &str,
    schema_version: u32,
    author_endpoint_id: &str,
    seq: u64,
) -> Vec<u8> {
    format!("p2pcli-sync-v1|{vault_id}|{schema_version}|{author_endpoint_id}|{seq}").into_bytes()
}

/// 构造 Epoch 快照包的 AEAD Additional Data。
pub fn snapshot_aad(
    vault_id: &str,
    schema_version: u32,
    author_endpoint_id: &str,
    epoch: u64,
) -> Vec<u8> {
    format!("p2pcli-sync-snap-v1|{vault_id}|{schema_version}|{author_endpoint_id}|{epoch}")
        .into_bytes()
}

/// 构造 Vault 根密钥包的 AEAD Additional Data。
pub fn root_bundle_aad(vault_id: &str, schema_version: u32, meta_revision: u64) -> Vec<u8> {
    format!("p2pcli-vault-v1|root|{vault_id}|{schema_version}|{meta_revision}").into_bytes()
}

/// 使用 `XChaCha20-Poly1305` 与随机 24-byte nonce 加密明文并绑定 AAD。
pub fn aead_encrypt(key: &MasterKey, plaintext: &[u8], aad: &[u8]) -> Result<(String, String)> {
    let nonce_bytes: [u8; 24] = rand::random();
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    let ciphertext = cipher
        .encrypt(
            (&nonce_bytes).into(),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| anyhow!("XChaCha20-Poly1305 加密失败"))?;
    Ok((B64.encode(nonce_bytes), B64.encode(ciphertext)))
}

/// 解密并校验 `XChaCha20-Poly1305` 密文及 AAD。
pub fn aead_decrypt(
    key: &MasterKey,
    nonce_b64: &str,
    ciphertext_b64: &str,
    aad: &[u8],
) -> Result<Vec<u8>> {
    let nonce_raw = B64
        .decode(nonce_b64.trim())
        .context("AEAD nonce Base64 无效")?;
    if nonce_raw.len() != 24 {
        bail!("AEAD nonce 长度必须为 24 字节，实际 {} 字节", nonce_raw.len());
    }
    let mut nonce_arr = [0u8; 24];
    nonce_arr.copy_from_slice(&nonce_raw);
    let ciphertext = B64
        .decode(ciphertext_b64.trim())
        .context("AEAD 密文 Base64 无效")?;
    let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
    cipher
        .decrypt(
            (&nonce_arr).into(),
            Payload {
                msg: &ciphertext,
                aad,
            },
        )
        .map_err(|_| anyhow!("Vault 解密或完整校验失败（口令错误、数据被篡改或上下文不匹配）"))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub fn sign_bytes(key: &SecretKey, msg: &[u8]) -> String {
    let sig = key.sign(msg);
    B64.encode(sig.to_bytes())
}

pub fn verify_bytes(pub_key: &PublicKey, msg: &[u8], sig_b64: &str) -> Result<()> {
    let raw = B64
        .decode(sig_b64.trim())
        .context("Ed25519 签名 Base64 无效")?;
    let sig = Signature::try_from(raw.as_slice()).map_err(|_| anyhow!("Ed25519 签名格式无效"))?;
    pub_key
        .verify(msg, &sig)
        .map_err(|_| anyhow!("Ed25519 签名验证失败"))
}

pub fn secret_key_from_hex(hex_str: &str) -> Result<SecretKey> {
    let mut raw = hex::decode(hex_str.trim()).context("密钥十六进制格式无效")?;
    if raw.len() != 32 {
        raw.zeroize();
        bail!("Ed25519 私钥必须为 32 字节");
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&raw);
    raw.zeroize();
    let key = SecretKey::from_bytes(&arr);
    arr.zeroize();
    Ok(key)
}

pub fn secret_key_to_hex(key: &SecretKey) -> String {
    let mut bytes = key.to_bytes();
    let out = hex::encode(bytes);
    bytes.zeroize();
    out
}

/// 每台设备的单调递增已签章加密增量文件（`events/<endpoint_id>/<seq>.vault`）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncryptedVaultEvent {
    pub schema_version: u32,
    pub vault_id: String,
    pub author_endpoint_id: String,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_hash: Option<String>,
    pub created_at: u64,
    pub revocation_epoch: u64,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub signature_b64: String,
}

impl EncryptedVaultEvent {
    pub fn canonical_digest(&self) -> Vec<u8> {
        let mut h = Sha256::new();
        h.update(b"p2pcli-sync-event-sig-v1\0");
        h.update(self.schema_version.to_be_bytes());
        h.update(self.vault_id.as_bytes());
        h.update(b"\0");
        h.update(self.author_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(self.seq.to_be_bytes());
        h.update(self.prev_hash.as_deref().unwrap_or("").as_bytes());
        h.update(b"\0");
        h.update(self.created_at.to_be_bytes());
        h.update(self.revocation_epoch.to_be_bytes());
        h.update(self.nonce_b64.as_bytes());
        h.update(b"\0");
        h.update(self.ciphertext_b64.as_bytes());
        h.finalize().to_vec()
    }

    pub fn content_hash(&self) -> String {
        sha256_hex(&self.canonical_digest())
    }

    pub fn seal(
        master_key: &MasterKey,
        author_key: &SecretKey,
        vault_id: &str,
        seq: u64,
        prev_hash: Option<String>,
        created_at: u64,
        revocation_epoch: u64,
        plaintext: &[u8],
    ) -> Result<Self> {
        let author_endpoint_id = author_key.public().to_string();
        let aad = event_aad(vault_id, VAULT_SCHEMA_VERSION, &author_endpoint_id, seq);
        let (nonce_b64, ciphertext_b64) = aead_encrypt(master_key, plaintext, &aad)?;
        let mut ev = Self {
            schema_version: VAULT_SCHEMA_VERSION,
            vault_id: vault_id.to_string(),
            author_endpoint_id,
            seq,
            prev_hash,
            created_at,
            revocation_epoch,
            nonce_b64,
            ciphertext_b64,
            signature_b64: String::new(),
        };
        let digest = ev.canonical_digest();
        ev.signature_b64 = sign_bytes(author_key, &digest);
        Ok(ev)
    }

    pub fn verify_and_decrypt(&self, master_key: &MasterKey) -> Result<Vec<u8>> {
        if self.schema_version != VAULT_SCHEMA_VERSION {
            bail!("不支持的 Vault 事件版本：{}", self.schema_version);
        }
        let pub_key: PublicKey = self
            .author_endpoint_id
            .parse()
            .context("事件作者公钥无效")?;
        let digest = self.canonical_digest();
        verify_bytes(&pub_key, &digest, &self.signature_b64)?;
        let aad = event_aad(
            &self.vault_id,
            self.schema_version,
            &self.author_endpoint_id,
            self.seq,
        );
        aead_decrypt(master_key, &self.nonce_b64, &self.ciphertext_b64, &aad)
    }
}

/// 加密存储在 `vault.meta.json` 内的 Vault 根身份与自托管 TOTP/恢复码校验信息。
/// 绝不与外置凭据或设备本机 `identity.key` 混淆。
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct VaultRootBundle {
    pub root_secret_key_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totp_secret_b32: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_code_hashes: Vec<String>,
}

impl fmt::Debug for VaultRootBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VaultRootBundle")
            .field("root_secret_key_hex", &"[REDACTED]")
            .field(
                "totp_secret_b32",
                &self.totp_secret_b32.as_ref().map(|_| "[REDACTED]"),
            )
            .field("recovery_code_hashes_len", &self.recovery_code_hashes.len())
            .finish()
    }
}

impl VaultRootBundle {
    pub fn root_secret_key(&self) -> Result<SecretKey> {
        secret_key_from_hex(&self.root_secret_key_hex)
    }
}

/// Vault 根元数据（`vault.meta.json`），所有核心秘密均被 `MasterKey` AEAD 加密并由 Vault 根公钥签章。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultMeta {
    pub schema_version: u32,
    pub vault_id: String,
    pub created_at: u64,
    #[serde(default)]
    pub meta_revision: u64,
    pub creator_endpoint_id: String,
    pub root_public_key: String,
    pub kdf: KdfParams,
    pub root_nonce_b64: String,
    pub encrypted_root_bundle_b64: String,
    pub signature_b64: String,
}

impl VaultMeta {
    pub fn canonical_digest(&self) -> Vec<u8> {
        let mut h = Sha256::new();
        h.update(b"p2pcli-vault-meta-sig-v1\0");
        h.update(self.schema_version.to_be_bytes());
        h.update(self.vault_id.as_bytes());
        h.update(b"\0");
        h.update(self.created_at.to_be_bytes());
        h.update(self.meta_revision.to_be_bytes());
        h.update(self.creator_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(self.root_public_key.as_bytes());
        h.update(b"\0");
        h.update(self.kdf.algorithm.as_bytes());
        h.update(self.kdf.m_cost_kib.to_be_bytes());
        h.update(self.kdf.t_cost.to_be_bytes());
        h.update(self.kdf.p_cost.to_be_bytes());
        h.update(self.kdf.salt_b64.as_bytes());
        h.update(b"\0");
        h.update(self.root_nonce_b64.as_bytes());
        h.update(b"\0");
        h.update(self.encrypted_root_bundle_b64.as_bytes());
        h.finalize().to_vec()
    }

    pub fn create(
        master_key: &MasterKey,
        kdf: KdfParams,
        creator_endpoint_id: &str,
        created_at: u64,
        bundle: &VaultRootBundle,
    ) -> Result<Self> {
        let root_key = bundle.root_secret_key()?;
        let root_public_key = root_key.public().to_string();
        let vault_id = format!("v1-{}", &sha256_hex(root_public_key.as_bytes())[..24]);
        let meta_revision = 1;
        let aad = root_bundle_aad(&vault_id, VAULT_SCHEMA_VERSION, meta_revision);
        let mut raw_bundle = serde_json::to_vec(bundle)?;
        let res = aead_encrypt(master_key, &raw_bundle, &aad);
        raw_bundle.zeroize();
        let (root_nonce_b64, encrypted_root_bundle_b64) = res?;
        let mut meta = Self {
            schema_version: VAULT_SCHEMA_VERSION,
            vault_id,
            created_at,
            meta_revision,
            creator_endpoint_id: creator_endpoint_id.to_string(),
            root_public_key,
            kdf,
            root_nonce_b64,
            encrypted_root_bundle_b64,
            signature_b64: String::new(),
        };
        let digest = meta.canonical_digest();
        meta.signature_b64 = sign_bytes(&root_key, &digest);
        Ok(meta)
    }

    pub fn rewrap_bundle(&self, master_key: &MasterKey, bundle: &VaultRootBundle) -> Result<Self> {
        let root_key = bundle.root_secret_key()?;
        if root_key.public().to_string() != self.root_public_key {
            bail!("Vault 根密钥与现有 root_public_key 不匹配");
        }
        let next_rev = self.meta_revision.saturating_add(1);
        let aad = root_bundle_aad(&self.vault_id, self.schema_version, next_rev);
        let mut raw_bundle = serde_json::to_vec(bundle)?;
        let res = aead_encrypt(master_key, &raw_bundle, &aad);
        raw_bundle.zeroize();
        let (root_nonce_b64, encrypted_root_bundle_b64) = res?;
        let mut next = Self {
            meta_revision: next_rev,
            root_nonce_b64,
            encrypted_root_bundle_b64,
            signature_b64: String::new(),
            ..self.clone()
        };
        let digest = next.canonical_digest();
        next.signature_b64 = sign_bytes(&root_key, &digest);
        Ok(next)
    }

    pub fn verify_signature(&self) -> Result<PublicKey> {
        if self.schema_version != VAULT_SCHEMA_VERSION {
            bail!("不支持的 Vault 元数据版本：{}", self.schema_version);
        }
        let root_pk: PublicKey = self
            .root_public_key
            .parse()
            .context("Vault 根公钥格式无效")?;
        let digest = self.canonical_digest();
        verify_bytes(&root_pk, &digest, &self.signature_b64)?;
        Ok(root_pk)
    }

    pub fn decrypt_bundle(&self, master_key: &MasterKey) -> Result<VaultRootBundle> {
        self.verify_signature()?;
        let aad = root_bundle_aad(&self.vault_id, self.schema_version, self.meta_revision);
        let mut plaintext = aead_decrypt(
            master_key,
            &self.root_nonce_b64,
            &self.encrypted_root_bundle_b64,
            &aad,
        )?;
        let bundle: VaultRootBundle =
            serde_json::from_slice(&plaintext).context("解析 Vault 根密钥包失败")?;
        plaintext.zeroize();
        let pk = bundle.root_secret_key()?.public().to_string();
        if pk != self.root_public_key {
            bail!("Vault 根私钥与元数据公钥不一致");
        }
        Ok(bundle)
    }
}

/// Epoch 快照索引对象（用于校验同步状态并加速新设备拉取）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotIndex {
    pub schema_version: u32,
    pub vault_id: String,
    pub epoch: u64,
    pub revocation_epoch: u64,
    pub author_endpoint_id: String,
    pub created_at: u64,
    pub per_device_seq: std::collections::BTreeMap<String, u64>,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub signature_b64: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2id_and_xchacha_roundtrip_and_aad_tamper_rejected() {
        let kdf = KdfParams::fast_for_test();
        let key = derive_master_key("correct horse battery staple", &kdf).unwrap();
        let wrong_key = derive_master_key("wrong passphrase", &kdf).unwrap();
        assert_eq!(format!("{key:?}"), "MasterKey([REDACTED])");

        let author = SecretKey::generate();
        let payload = br#"{"hello":"world"}"#;
        let ev = EncryptedVaultEvent::seal(
            &key,
            &author,
            "v1-test",
            1,
            None,
            1_700_000_000,
            0,
            payload,
        )
        .unwrap();

        // 密文中绝不出现明文
        let encoded = serde_json::to_string(&ev).unwrap();
        assert!(!encoded.contains("hello"));
        assert!(!encoded.contains("world"));

        let decrypted = ev.verify_and_decrypt(&key).unwrap();
        assert_eq!(decrypted, payload);
        assert!(ev.verify_and_decrypt(&wrong_key).is_err());

        // 篡改 seq（AAD 重放/回滚攻击）必须被签名与 AAD 拒绝
        let mut tampered_seq = ev.clone();
        tampered_seq.seq = 2;
        assert!(tampered_seq.verify_and_decrypt(&key).is_err());

        // 即使伪造签名重新签，篡改 seq 仍会被 AAD 校验拒绝
        let mut forged = ev.clone();
        forged.seq = 2;
        forged.signature_b64 = sign_bytes(&author, &forged.canonical_digest());
        assert!(forged.verify_and_decrypt(&key).is_err());
    }

    #[test]
    fn vault_meta_create_rewrap_and_decrypt() {
        let kdf = KdfParams::fast_for_test();
        let key = derive_master_key("vault-pass", &kdf).unwrap();
        let root_key = SecretKey::generate();
        let bundle = VaultRootBundle {
            root_secret_key_hex: secret_key_to_hex(&root_key),
            totp_secret_b32: Some("JBSWY3DPEHPK3PXP".into()),
            recovery_code_hashes: vec!["hash1".into()],
        };
        assert!(!format!("{bundle:?}").contains("JBSWY3DPEHPK3PXP"));
        assert!(!format!("{bundle:?}").contains(&bundle.root_secret_key_hex));

        let meta = VaultMeta::create(&key, kdf, "creator-ep", 100, &bundle).unwrap();
        let raw_meta = serde_json::to_string(&meta).unwrap();
        assert!(!raw_meta.contains(&bundle.root_secret_key_hex));
        assert!(!raw_meta.contains("JBSWY3DPEHPK3PXP"));

        let dec = meta.decrypt_bundle(&key).unwrap();
        assert_eq!(dec, bundle);

        let updated = meta.rewrap_bundle(&key, &bundle).unwrap();
        assert_eq!(updated.meta_revision, 2);
        assert_eq!(updated.decrypt_bundle(&key).unwrap(), bundle);
    }
}
