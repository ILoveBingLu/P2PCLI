//! 外置加密同步与自托管二次验证可选子模块（AME-1997）：
//! - 官方零托管：所有状态仅存于用户自有纯凭证外置存储（S3 / GitHub / WebDAV / 本地同步目录）或信任设备间 P2P 通道
//! - 单锚点桥接 + P2P 机群白名单分发：只分发密文 Vault，绝不分发云端凭据或本机私钥
//! - 端到端加密（Argon2id + XChaCha20-Poly1305）+ 自托管 2FA（P2P SAS + RFC 6238 TOTP + 一次性恢复码 + 撤销 Epoch）

use std::collections::BTreeMap;
use std::fmt;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

pub use backends::{BackendConfig, BackendKind, BackendTestReport};
use crate::external_sync::crypto::EncryptedVaultEvent;
use crate::external_sync::keyring::SecretStoreKind;
use crate::external_sync::totp::{
    DeviceEnrollmentCert, PendingSasRecord, SignedRevocation,
};
use crate::modules::ModuleId;
use crate::relay::RelayPoolConfig;

pub mod backends;
pub mod crypto;
pub mod keyring;
pub mod merge;
pub mod p2p;
pub mod service;
pub mod totp;

pub use service::{ExternalSyncHook, ExternalSyncService};

pub const EXTERNAL_SYNC_MODULE_ID: ModuleId = ModuleId::ExternalSync;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncRole {
    Anchor,
    Peer,
    #[default]
    Off,
}

impl SyncRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Anchor => "anchor",
            Self::Peer => "peer",
            Self::Off => "off",
        }
    }
}

impl std::str::FromStr for SyncRole {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "anchor" => Ok(Self::Anchor),
            "peer" => Ok(Self::Peer),
            "off" | "excluded" => Ok(Self::Off),
            other => bail!("未知同步角色：{other}（可选：anchor, peer, off）"),
        }
    }
}

impl fmt::Display for SyncRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TrustListKind {
    Trusted,
    Paired,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecentSyncRecord {
    pub endpoint_id: String,
    pub code: String,
    pub name: String,
    pub platform: String,
    pub sort_at: u64,
    pub last_used: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address_hint: Option<String>,
    #[serde(default)]
    pub forgotten: bool,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemarkSyncRecord {
    pub endpoint_id: String,
    pub device: String,
    #[serde(default)]
    pub sessions: BTreeMap<String, String>,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustSyncRecord {
    pub list_kind: TrustListKind,
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    pub added_at: u64,
    pub active: bool,
    pub updated_at: u64,
    pub revocation_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncPrefsRecord {
    pub auto_allow_enrolled_peers: bool,
    pub updated_at: u64,
}

/// Vault 密文内部负载：仅允许白名单拓扑与非敏感配置字段。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncEventBody {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<RecentSyncRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remarks: Vec<RemarkSyncRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trust_updates: Vec<TrustSyncRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_pool: Option<(RelayPoolConfig, u64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefs: Option<SyncPrefsRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub certs: Vec<DeviceEnrollmentCert>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revocations: Vec<SignedRevocation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumed_recovery_hashes: Vec<String>,
}

/// 硬性防泄露黑名单守卫：任何本机私钥、云端凭据、OAuth Token 或配对密码都绝不允许进入外置 Vault 或 P2P 同步包。
pub fn assert_payload_clean(serialized: &[u8], forbidden_literals: &[String]) -> Result<()> {
    let text = String::from_utf8_lossy(serialized);
    let lower = text.to_ascii_lowercase();
    const FORBIDDEN_MARKERS: &[&str] = &[
        "secret_access_key",
        "access_key_id",
        "session_token",
        "oauth_token",
        "refresh_token",
        "root_secret_key_hex",
        "totp_secret_b32",
        "pairing_password",
        "saved_passwords",
        "bearer_token",
        "deploy_key_path",
    ];
    for marker in FORBIDDEN_MARKERS {
        if lower.contains(marker) {
            bail!("安全拦截：待同步数据中检测到禁止同步的敏感字段标识 {marker}");
        }
    }
    for secret in forbidden_literals {
        let trimmed = secret.trim();
        if trimmed.len() >= 4 && text.contains(trimmed) {
            bail!("安全拦截：待同步数据中包含本机私钥或外部云端凭证字面量，已拒绝导出");
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncPeerView {
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    pub trusted: bool,
    pub paired: bool,
    pub online: bool,
    pub allowed_for_p2p: bool,
    pub enrolled: bool,
    pub revoked: bool,
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_status: Option<crate::version_sync::VersionCompareStatus>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerDistributeResult {
    pub endpoint_id: String,
    pub name: String,
    pub ok: bool,
    pub pushed_events: usize,
    pub pulled_events: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncStatusView {
    pub module_enabled: bool,
    pub role: SyncRole,
    pub vault_initialized: bool,
    pub vault_unlocked: bool,
    pub two_fa_enrolled: bool,
    pub two_fa_pending: bool,
    pub totp_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_endpoint_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_fingerprint: Option<String>,
    pub revocation_epoch: u64,
    pub local_seq: u64,
    pub known_event_count: usize,
    pub enrolled_count: usize,
    pub revoked_count: usize,
    pub auto_allow_enrolled_peers: bool,
    pub allow_encrypted_cache: bool,
    pub secret_store_kind: SecretStoreKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendConfig>,
    pub backend_has_secrets: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_endpoint_id: Option<String>,
    pub allowed_peers_count: usize,
    pub pending_sas_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncPushPullReport {
    pub action: String,
    pub uploaded_events: usize,
    pub downloaded_events: usize,
    pub applied_recent: usize,
    pub applied_remarks: usize,
    pub applied_trust: usize,
    pub applied_relays: bool,
    pub rejected_events: Vec<String>,
    pub revocation_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TwoFaSetupOutput {
    pub vault_id: String,
    pub totp_secret_b32: String,
    pub otpauth_uri: String,
    pub recovery_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SasRequestCreated {
    pub request_id: String,
    pub approver_endpoint_id: String,
    pub sas_code: String,
    pub local_fingerprint: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncSnapshotExport {
    pub enrolled_certs: Vec<DeviceEnrollmentCert>,
    pub revocations: Vec<SignedRevocation>,
    pub pending_sas: Vec<PendingSasRecord>,
    pub events: Vec<EncryptedVaultEvent>,
}

/// CLI / Control / Tauri / Mobile FFI 统一 RPC 请求。
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SyncRpcRequest {
    Status,
    Init {
        passphrase: String,
        #[serde(default)]
        enable_totp: bool,
        #[serde(default)]
        fast_kdf: bool,
        #[serde(default)]
        remember_unlock_key: bool,
    },
    Unlock {
        passphrase: String,
        #[serde(default)]
        remember_unlock_key: bool,
    },
    Lock,
    ConfigureBackend {
        config: BackendConfig,
        secrets: crate::external_sync::keyring::BackendSecrets,
        #[serde(default)]
        allow_encrypted_cache: bool,
    },
    TestBackend,
    ClearBackend,
    SetRole {
        role: SyncRole,
        #[serde(default)]
        anchor_endpoint_id: Option<String>,
    },
    PeersList,
    PeerAllow {
        target: String,
        allow: bool,
    },
    SetAutoAllowEnrolled {
        enabled: bool,
    },
    Push,
    Pull {
        #[serde(default)]
        peer_target: Option<String>,
    },
    Distribute {
        #[serde(default)]
        target: Option<String>,
    },
    Setup2fa {
        #[serde(default)]
        regenerate_recovery: bool,
    },
    RequestSas {
        target: String,
    },
    PollSas {
        target: String,
        request_id: String,
    },
    ListPendingSas,
    ApproveSas {
        request_id_or_device: String,
        #[serde(default)]
        approve: bool,
    },
    Verify2fa {
        code: String,
    },
    VerifyRecovery {
        code: String,
    },
    RevokeDevice {
        target: String,
        #[serde(default)]
        reason: Option<String>,
    },
    ListDetails,
}

impl fmt::Debug for SyncRpcRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Init { enable_totp, .. } => f
                .debug_struct("Init")
                .field("passphrase", &"[REDACTED]")
                .field("enable_totp", enable_totp)
                .finish(),
            Self::Unlock { .. } => f.write_str("Unlock { passphrase: [REDACTED] }"),
            Self::ConfigureBackend {
                config,
                secrets,
                allow_encrypted_cache,
            } => f
                .debug_struct("ConfigureBackend")
                .field("config", config)
                .field("secrets", secrets)
                .field("allow_encrypted_cache", allow_encrypted_cache)
                .finish(),
            Self::Verify2fa { .. } => f.write_str("Verify2fa { code: [REDACTED] }"),
            Self::VerifyRecovery { .. } => f.write_str("VerifyRecovery { code: [REDACTED] }"),
            Self::Status => f.write_str("Status"),
            Self::Lock => f.write_str("Lock"),
            Self::TestBackend => f.write_str("TestBackend"),
            Self::ClearBackend => f.write_str("ClearBackend"),
            Self::SetRole {
                role,
                anchor_endpoint_id,
            } => f
                .debug_struct("SetRole")
                .field("role", role)
                .field("anchor_endpoint_id", anchor_endpoint_id)
                .finish(),
            Self::PeersList => f.write_str("PeersList"),
            Self::PeerAllow { target, allow } => f
                .debug_struct("PeerAllow")
                .field("target", target)
                .field("allow", allow)
                .finish(),
            Self::SetAutoAllowEnrolled { enabled } => f
                .debug_struct("SetAutoAllowEnrolled")
                .field("enabled", enabled)
                .finish(),
            Self::Push => f.write_str("Push"),
            Self::Pull { peer_target } => f
                .debug_struct("Pull")
                .field("peer_target", peer_target)
                .finish(),
            Self::Distribute { target } => f
                .debug_struct("Distribute")
                .field("target", target)
                .finish(),
            Self::Setup2fa {
                regenerate_recovery,
            } => f
                .debug_struct("Setup2fa")
                .field("regenerate_recovery", regenerate_recovery)
                .finish(),
            Self::RequestSas { target } => f
                .debug_struct("RequestSas")
                .field("target", target)
                .finish(),
            Self::PollSas { target, request_id } => f
                .debug_struct("PollSas")
                .field("target", target)
                .field("request_id", request_id)
                .finish(),
            Self::ListPendingSas => f.write_str("ListPendingSas"),
            Self::ApproveSas {
                request_id_or_device,
                approve,
            } => f
                .debug_struct("ApproveSas")
                .field("request_id_or_device", request_id_or_device)
                .field("approve", approve)
                .finish(),
            Self::RevokeDevice { target, reason } => f
                .debug_struct("RevokeDevice")
                .field("target", target)
                .field("reason", reason)
                .finish(),
            Self::ListDetails => f.write_str("ListDetails"),
        }
    }
}

/// CLI / Control / Tauri / Mobile FFI 统一 RPC 响应。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "res", rename_all = "snake_case")]
pub enum SyncRpcResponse {
    Status { status: SyncStatusView },
    Initialized {
        status: SyncStatusView,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        two_fa: Option<TwoFaSetupOutput>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
    },
    BackendConfigured {
        status: SyncStatusView,
        secret_store_kind: SecretStoreKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
    },
    BackendTested { report: BackendTestReport },
    Peers { peers: Vec<SyncPeerView> },
    SyncReport {
        report: SyncPushPullReport,
        status: SyncStatusView,
    },
    Distributed {
        results: Vec<PeerDistributeResult>,
        status: SyncStatusView,
    },
    TwoFaSetup {
        setup: TwoFaSetupOutput,
        status: SyncStatusView,
    },
    SasRequested { request: SasRequestCreated },
    SasPending { pending: Vec<PendingSasRecord> },
    SasApproved {
        cert: DeviceEnrollmentCert,
        status: SyncStatusView,
    },
    SasRejected {
        request_id: String,
        reason: String,
        status: SyncStatusView,
    },
    SasPollResult {
        state: crate::external_sync::totp::SasRequestState,
        enrolled: bool,
        status: SyncStatusView,
    },
    Verified {
        cert: DeviceEnrollmentCert,
        status: SyncStatusView,
    },
    Revoked {
        revocation: SignedRevocation,
        status: SyncStatusView,
    },
    Details {
        status: SyncStatusView,
        enrolled_certs: Vec<DeviceEnrollmentCert>,
        revocations: Vec<SignedRevocation>,
        pending_sas: Vec<PendingSasRecord>,
    },
}
