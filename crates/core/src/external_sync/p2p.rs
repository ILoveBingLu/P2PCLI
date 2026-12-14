//! 单锚点 P2P 分发与 SAS 二次验证通道（基于 `ALPN_PRESENCE` / `PresenceReq::ModuleProbe`）：
//! - 只传输已签名或已端到端加密的 Vault 元数据、加密撤销/证书信封与事件增量
//! - 严禁携带任何云端凭据、OAuth Token、本机私钥或配对密码

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use iroh::endpoint::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::external_sync::assert_payload_clean;
use crate::external_sync::crypto::{
    EncryptedVaultEvent, MasterKey, VAULT_SCHEMA_VERSION, VaultMeta, aead_decrypt, aead_encrypt,
    sign_bytes, verify_bytes,
};
use crate::external_sync::totp::{DeviceEnrollmentCert, SasEnrollRequest};
use crate::external_sync::{EXTERNAL_SYNC_MODULE_ID, SyncRole};
use crate::presence::{ModuleProbeAnswer, ask_module_probe};

/// 加密封装 `certs.vault` 或 `revocations.vault` 的 AEAD + Ed25519 信封。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncryptedVaultBlob {
    pub schema_version: u32,
    pub vault_id: String,
    pub kind: String,
    pub revision: u64,
    pub author_endpoint_id: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub signature_b64: String,
}

impl EncryptedVaultBlob {
    pub fn aad(vault_id: &str, schema_version: u32, kind: &str, revision: u64) -> Vec<u8> {
        format!("p2pcli-sync-blob-v1|{vault_id}|{schema_version}|{kind}|{revision}").into_bytes()
    }

    pub fn canonical_digest(&self) -> Vec<u8> {
        let mut h = Sha256::new();
        h.update(b"p2pcli-sync-blob-sig-v1\0");
        h.update(self.schema_version.to_be_bytes());
        h.update(self.vault_id.as_bytes());
        h.update(b"\0");
        h.update(self.kind.as_bytes());
        h.update(b"\0");
        h.update(self.revision.to_be_bytes());
        h.update(self.author_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(self.nonce_b64.as_bytes());
        h.update(b"\0");
        h.update(self.ciphertext_b64.as_bytes());
        h.finalize().to_vec()
    }

    pub fn seal<T: Serialize>(
        master_key: &MasterKey,
        author_key: &iroh::SecretKey,
        vault_id: &str,
        kind: &str,
        revision: u64,
        value: &T,
        forbidden_literals: &[String],
    ) -> Result<Self> {
        let plain = serde_json::to_vec(value)?;
        assert_payload_clean(&plain, forbidden_literals)?;
        let aad = Self::aad(vault_id, VAULT_SCHEMA_VERSION, kind, revision);
        let (nonce_b64, ciphertext_b64) = aead_encrypt(master_key, &plain, &aad)?;
        let author_endpoint_id = author_key.public().to_string();
        let mut blob = Self {
            schema_version: VAULT_SCHEMA_VERSION,
            vault_id: vault_id.to_string(),
            kind: kind.to_string(),
            revision,
            author_endpoint_id,
            nonce_b64,
            ciphertext_b64,
            signature_b64: String::new(),
        };
        let digest = blob.canonical_digest();
        blob.signature_b64 = sign_bytes(author_key, &digest);
        Ok(blob)
    }

    pub fn verify_and_decrypt<T: for<'de> Deserialize<'de>>(
        &self,
        master_key: &MasterKey,
        expected_vault_id: &str,
        expected_kind: &str,
    ) -> Result<T> {
        if self.schema_version != VAULT_SCHEMA_VERSION {
            bail!("不支持的 Vault 信封版本：{}", self.schema_version);
        }
        if self.vault_id != expected_vault_id || self.kind != expected_kind {
            bail!("Vault 信封标识或类型不匹配");
        }
        let pk: iroh::PublicKey = self
            .author_endpoint_id
            .parse()
            .context("信封签发者公钥无效")?;
        let digest = self.canonical_digest();
        verify_bytes(&pk, &digest, &self.signature_b64)?;
        let aad = Self::aad(&self.vault_id, self.schema_version, &self.kind, self.revision);
        let plain = aead_decrypt(master_key, &self.nonce_b64, &self.ciphertext_b64, &aad)?;
        serde_json::from_slice(&plain).context("解析 Vault 信封正文失败")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SyncProbeMsg {
    Status,
    SasEnrollRequest {
        request: SasEnrollRequest,
    },
    SasEnrollPoll {
        request_id: String,
    },
    PullDelta {
        known_heads: BTreeMap<String, u64>,
        known_revocation_epoch: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_cert: Option<DeviceEnrollmentCert>,
    },
    PushDelta {
        vault_meta: VaultMeta,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revocations_blob: Option<EncryptedVaultBlob>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certs_blob: Option<EncryptedVaultBlob>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        events: Vec<EncryptedVaultEvent>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender_cert: Option<DeviceEnrollmentCert>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SyncProbeReply {
    Status {
        role: SyncRole,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault_id: Option<String>,
        revocation_epoch: u64,
        heads: BTreeMap<String, u64>,
    },
    SasPending {
        request_id: String,
        sas_code: String,
        candidate_fingerprint: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vault_meta: Option<VaultMeta>,
    },
    SasApproved {
        cert: DeviceEnrollmentCert,
        vault_meta: VaultMeta,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revocations_blob: Option<EncryptedVaultBlob>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certs_blob: Option<EncryptedVaultBlob>,
    },
    SasRejected {
        reason: String,
    },
    Delta {
        vault_meta: VaultMeta,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revocations_blob: Option<EncryptedVaultBlob>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certs_blob: Option<EncryptedVaultBlob>,
        events: Vec<EncryptedVaultEvent>,
        revocation_epoch: u64,
    },
    PushAck {
        accepted: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rejected: Vec<String>,
        revocation_epoch: u64,
    },
    Rejected {
        reason: String,
    },
}

/// 在既有 `ALPN_PRESENCE` 探测连接上发送一条经过防泄露检查的 `external_sync` 消息。
pub async fn send_sync_probe(
    conn: &Connection,
    msg: &SyncProbeMsg,
    forbidden_literals: &[String],
) -> Result<Option<SyncProbeReply>> {
    let serialized = serde_json::to_vec(msg)?;
    assert_payload_clean(&serialized, forbidden_literals)?;
    let value: serde_json::Value = serde_json::from_slice(&serialized)?;
    match ask_module_probe(conn, EXTERNAL_SYNC_MODULE_ID, Some(value)).await? {
        None => Ok(None),
        Some(ModuleProbeAnswer::Disabled) => {
            bail!("对方设备尚未启用「外置加密同步与二次验证」可选子模块")
        }
        Some(ModuleProbeAnswer::NotPaired) => {
            bail!("对方设备未将本机加入配对或受信名单，拒绝同步请求")
        }
        Some(ModuleProbeAnswer::Available { payload: None }) => Ok(None),
        Some(ModuleProbeAnswer::Available {
            payload: Some(val),
        }) => {
            let reply: SyncProbeReply =
                serde_json::from_value(val).context("解析对方同步模块响应失败")?;
            Ok(Some(reply))
        }
    }
}

pub fn serialize_clean_reply(
    reply: &SyncProbeReply,
    forbidden_literals: &[String],
) -> Result<serde_json::Value> {
    let serialized = serde_json::to_vec(reply)?;
    assert_payload_clean(&serialized, forbidden_literals)?;
    Ok(serde_json::from_slice(&serialized)?)
}
