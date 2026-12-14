//! 自托管二次验证（2FA）：
//! - 模式 A：既有受信设备 P2P 6 位短验证码（SAS）确认与 `DeviceEnrollmentCert` Ed25519 签章链
//! - 模式 B：离线 RFC 6238 TOTP（6 位、30 秒步长、SHA-1）与一次性离线恢复码
//! - 设备撤销：`SignedRevocation` 携带单调递增 `revocation_epoch`

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};
use data_encoding::BASE32_NOPAD;
use iroh::{PublicKey, SecretKey};
use ring::hmac;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;

use crate::external_sync::crypto::{sha256_hex, sign_bytes, verify_bytes};

/// P2P SAS 登记请求有效期（5 分钟）。
pub const SAS_REQUEST_TTL_SECS: u64 = 300;
/// 授权签发链最大深度（Root -> Peer1 -> Peer2 -> ...）。
pub const MAX_CERT_CHAIN_DEPTH: usize = 3;
/// TOTP 默认时间步长（RFC 6238 标准 30 秒）。
pub const TOTP_PERIOD_SECS: u64 = 30;
/// TOTP 默认位数。
pub const TOTP_DIGITS: u32 = 6;

const RECOVERY_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

/// 生成 160-bit（20 字节）Base32 TOTP 密钥（无填充）。
pub fn generate_totp_secret() -> String {
    let raw: [u8; 20] = rand::random();
    BASE32_NOPAD.encode(&raw)
}

/// 生成标准 `otpauth://totp/...` URI，可直接用于二维码生成与主流认证器导入。
pub fn build_otpauth_uri(issuer: &str, account: &str, secret_b32: &str) -> String {
    let label = format!("{issuer}:{account}");
    let encoded_label: String = url::form_urlencoded::byte_serialize(label.as_bytes()).collect();
    let encoded_issuer: String = url::form_urlencoded::byte_serialize(issuer.as_bytes()).collect();
    let clean_secret = secret_b32.trim().replace([' ', '-'], "").to_ascii_uppercase();
    format!(
        "otpauth://totp/{encoded_label}?secret={clean_secret}&issuer={encoded_issuer}&algorithm=SHA1&digits={TOTP_DIGITS}&period={TOTP_PERIOD_SECS}"
    )
}

fn decode_totp_secret(secret_b32: &str) -> Result<Vec<u8>> {
    let cleaned = secret_b32
        .trim()
        .trim_end_matches('=')
        .replace([' ', '-'], "")
        .to_ascii_uppercase();
    BASE32_NOPAD
        .decode(cleaned.as_bytes())
        .context("TOTP Base32 密钥无效")
}

/// 按 RFC 6238 计算指定 Unix 秒时间戳对应的 6 位 TOTP 验证码。
pub fn totp_code_at(secret_b32: &str, unix_secs: u64) -> Result<String> {
    let key_bytes = decode_totp_secret(secret_b32)?;
    let counter = unix_secs / TOTP_PERIOD_SECS;
    Ok(hotp_sha1(&key_bytes, counter))
}

fn hotp_sha1(key_bytes: &[u8], counter: u64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key_bytes);
    let tag = hmac::sign(&key, &counter.to_be_bytes());
    let digest = tag.as_ref();
    let offset = (digest[19] & 0x0f) as usize;
    let binary = ((u32::from(digest[offset]) & 0x7f) << 24)
        | (u32::from(digest[offset + 1]) << 16)
        | (u32::from(digest[offset + 2]) << 8)
        | u32::from(digest[offset + 3]);
    let otp = binary % 10u32.pow(TOTP_DIGITS);
    format!("{otp:06}")
}

/// 常量时间校验 6 位 TOTP 验证码（支持 ±`skew_steps` 个 30 秒窗口容错）。
pub fn verify_totp_code(
    secret_b32: &str,
    code: &str,
    unix_secs: u64,
    skew_steps: i64,
) -> Result<bool> {
    let normalized: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if normalized.len() != TOTP_DIGITS as usize {
        return Ok(false);
    }
    let key_bytes = decode_totp_secret(secret_b32)?;
    let base_counter = (unix_secs / TOTP_PERIOD_SECS) as i64;
    let mut matched = false;
    for delta in -skew_steps..=skew_steps {
        let c = base_counter + delta;
        if c < 0 {
            continue;
        }
        let expected = hotp_sha1(&key_bytes, c as u64);
        if expected
            .as_bytes()
            .ct_eq(normalized.as_bytes())
            .into()
        {
            matched = true;
        }
    }
    Ok(matched)
}

/// 生成一次性离线恢复码（`XXXX-XXXX-XXXX`）及其加盐 SHA-256 哈希。
pub fn generate_recovery_codes(vault_id: &str, count: usize) -> (Vec<String>, Vec<String>) {
    let mut plain = Vec::with_capacity(count);
    let mut hashes = Vec::with_capacity(count);
    for _ in 0..count {
        let mut chars = [0u8; 12];
        for slot in &mut chars {
            let idx = rand::random_range(0..RECOVERY_ALPHABET.len());
            *slot = RECOVERY_ALPHABET[idx];
        }
        let s = std::str::from_utf8(&chars).unwrap();
        let formatted = format!("{}-{}-{}", &s[0..4], &s[4..8], &s[8..12]);
        hashes.push(hash_recovery_code(vault_id, &formatted));
        plain.push(formatted);
    }
    (plain, hashes)
}

pub fn normalize_recovery_code(code: &str) -> String {
    code.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub fn hash_recovery_code(vault_id: &str, code: &str) -> String {
    let norm = normalize_recovery_code(code);
    let mut h = Sha256::new();
    h.update(b"p2pcli-recovery-v1\0");
    h.update(vault_id.as_bytes());
    h.update(b"\0");
    h.update(norm.as_bytes());
    hex::encode(h.finalize())
}

/// 常量时间核验一次性恢复码并返回命中的哈希值（仅当未被消耗时有效）。
pub fn verify_recovery_code_hash(
    vault_id: &str,
    code: &str,
    stored_hashes: &[String],
    consumed_hashes: &std::collections::BTreeSet<String>,
) -> Option<String> {
    let candidate = hash_recovery_code(vault_id, code);
    let mut matched: Option<String> = None;
    for h in stored_hashes {
        if h.as_bytes().ct_eq(candidate.as_bytes()).into() {
            matched = Some(h.clone());
        }
    }
    matched.filter(|h| !consumed_hashes.contains(h))
}

/// 计算 6 位数字短验证码（SAS：`123-456`），双方独立由 `(vault_id, candidate, approver, nonce)` 推导且一致。
pub fn compute_sas_code(
    vault_id: &str,
    candidate_endpoint_id: &str,
    approver_endpoint_id: &str,
    nonce_hex: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"p2pcli-sync-sas-v1\0");
    h.update(vault_id.as_bytes());
    h.update(b"\0");
    h.update(candidate_endpoint_id.as_bytes());
    h.update(b"\0");
    h.update(approver_endpoint_id.as_bytes());
    h.update(b"\0");
    h.update(nonce_hex.as_bytes());
    let digest = h.finalize();
    let num = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{:03}-{:03}", num / 1000, num % 1000)
}

/// 返回设备公钥的稳定短指纹摘要（`XXXX:XXXX:XXXX`）供界面人工比对。
pub fn device_fingerprint_short(endpoint_id: &str) -> String {
    let digest = sha256_hex(endpoint_id.as_bytes()).to_ascii_uppercase();
    format!("{}:{}:{}", &digest[0..4], &digest[4..8], &digest[8..12])
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentMethod {
    VaultRoot,
    P2pSas,
    Totp,
    RecoveryCode,
}

/// 新设备入网授权证书（Ed25519 签章链绑定至 Vault 根身份）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceEnrollmentCert {
    pub cert_id: String,
    pub vault_id: String,
    pub subject_endpoint_id: String,
    pub subject_name: String,
    pub subject_fingerprint: String,
    pub issuer_endpoint_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer_cert: Option<Box<DeviceEnrollmentCert>>,
    pub issued_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    pub method: EnrollmentMethod,
    pub signature_b64: String,
}

impl DeviceEnrollmentCert {
    pub fn canonical_digest(&self) -> Vec<u8> {
        let mut h = Sha256::new();
        h.update(b"p2pcli-enrollment-cert-v1\0");
        h.update(self.cert_id.as_bytes());
        h.update(b"\0");
        h.update(self.vault_id.as_bytes());
        h.update(b"\0");
        h.update(self.subject_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(self.subject_name.as_bytes());
        h.update(b"\0");
        h.update(self.subject_fingerprint.as_bytes());
        h.update(b"\0");
        h.update(self.issuer_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(
            self.issuer_cert
                .as_ref()
                .map(|c| c.cert_id.as_str())
                .unwrap_or(""),
        );
        h.update(b"\0");
        h.update(self.issued_at.to_be_bytes());
        h.update(self.expires_at.unwrap_or(0).to_be_bytes());
        h.update(format!("{:?}", self.method).as_bytes());
        h.finalize().to_vec()
    }
}

pub fn sign_enrollment_cert(
    issuer_key: &SecretKey,
    issuer_cert: Option<DeviceEnrollmentCert>,
    vault_id: &str,
    subject_endpoint_id: &str,
    subject_name: &str,
    issued_at: u64,
    expires_at: Option<u64>,
    method: EnrollmentMethod,
) -> Result<DeviceEnrollmentCert> {
    let issuer_endpoint_id = issuer_key.public().to_string();
    let cert_id = format!(
        "cert-{}",
        &sha256_hex(
            format!("{vault_id}|{subject_endpoint_id}|{issuer_endpoint_id}|{issued_at}").as_bytes()
        )[..20]
    );
    let mut cert = DeviceEnrollmentCert {
        cert_id,
        vault_id: vault_id.to_string(),
        subject_endpoint_id: subject_endpoint_id.to_string(),
        subject_name: subject_name.to_string(),
        subject_fingerprint: device_fingerprint_short(subject_endpoint_id),
        issuer_endpoint_id,
        issuer_cert: issuer_cert.map(Box::new),
        issued_at,
        expires_at,
        method,
        signature_b64: String::new(),
    };
    let digest = cert.canonical_digest();
    cert.signature_b64 = sign_bytes(issuer_key, &digest);
    Ok(cert)
}

/// 校验入网证书签章链、有效期与撤销状态。
pub fn verify_enrollment_cert(
    cert: &DeviceEnrollmentCert,
    root_public_key: &PublicKey,
    vault_id: &str,
    revoked_epochs: &BTreeMap<String, u64>,
    now_secs: u64,
    depth: usize,
) -> Result<()> {
    if depth > MAX_CERT_CHAIN_DEPTH {
        bail!("入网证书签章链深度超过上限");
    }
    if cert.vault_id != vault_id {
        bail!("入网证书 vault_id 不匹配");
    }
    if cert.subject_fingerprint != device_fingerprint_short(&cert.subject_endpoint_id) {
        bail!("入网证书设备指纹摘要不匹配");
    }
    if let Some(exp) = cert.expires_at
        && now_secs > exp
    {
        bail!("入网证书已过期");
    }
    if revoked_epochs.contains_key(&cert.subject_endpoint_id) {
        bail!("设备 {} 已被撤销，入网证书失效", cert.subject_endpoint_id);
    }
    let issuer_pk: PublicKey = cert
        .issuer_endpoint_id
        .parse()
        .context("证书签发方公钥无效")?;
    let digest = cert.canonical_digest();
    verify_bytes(&issuer_pk, &digest, &cert.signature_b64)?;

    if &issuer_pk == root_public_key {
        return Ok(());
    }
    let parent = cert
        .issuer_cert
        .as_deref()
        .ok_or_else(|| anyhow!("非根签发证书缺少上级证书链"))?;
    if parent.subject_endpoint_id != cert.issuer_endpoint_id {
        bail!("证书签发链 subject 与下级 issuer 不一致");
    }
    verify_enrollment_cert(
        parent,
        root_public_key,
        vault_id,
        revoked_epochs,
        now_secs,
        depth + 1,
    )
}

/// 新设备经 P2P 向既有受信设备发起的 SAS 核准请求（含请求方 Ed25519 签名）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SasEnrollRequest {
    pub request_id: String,
    pub vault_id: String,
    pub candidate_endpoint_id: String,
    pub candidate_name: String,
    pub candidate_platform: String,
    pub approver_endpoint_id: String,
    pub nonce_hex: String,
    pub created_at: u64,
    pub signature_b64: String,
}

impl SasEnrollRequest {
    pub fn canonical_digest(&self) -> Vec<u8> {
        let mut h = Sha256::new();
        h.update(b"p2pcli-sas-enroll-req-v1\0");
        h.update(self.request_id.as_bytes());
        h.update(b"\0");
        h.update(self.vault_id.as_bytes());
        h.update(b"\0");
        h.update(self.candidate_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(self.candidate_name.as_bytes());
        h.update(b"\0");
        h.update(self.candidate_platform.as_bytes());
        h.update(b"\0");
        h.update(self.approver_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(self.nonce_hex.as_bytes());
        h.update(self.created_at.to_be_bytes());
        h.finalize().to_vec()
    }

    pub fn new_signed(
        candidate_key: &SecretKey,
        vault_id: &str,
        candidate_name: &str,
        candidate_platform: &str,
        approver_endpoint_id: &str,
        created_at: u64,
    ) -> Self {
        let nonce: [u8; 16] = rand::random();
        let nonce_hex = hex::encode(nonce);
        let candidate_endpoint_id = candidate_key.public().to_string();
        let request_id = format!("sas-{}", &nonce_hex[..16]);
        let mut req = Self {
            request_id,
            vault_id: vault_id.to_string(),
            candidate_endpoint_id,
            candidate_name: candidate_name.to_string(),
            candidate_platform: candidate_platform.to_string(),
            approver_endpoint_id: approver_endpoint_id.to_string(),
            nonce_hex,
            created_at,
            signature_b64: String::new(),
        };
        let digest = req.canonical_digest();
        req.signature_b64 = sign_bytes(candidate_key, &digest);
        req
    }

    pub fn sas_code(&self) -> String {
        compute_sas_code(
            &self.vault_id,
            &self.candidate_endpoint_id,
            &self.approver_endpoint_id,
            &self.nonce_hex,
        )
    }

    pub fn fingerprint(&self) -> String {
        device_fingerprint_short(&self.candidate_endpoint_id)
    }

    pub fn verify(&self, expected_vault_id: &str, now_secs: u64) -> Result<()> {
        if self.vault_id != expected_vault_id {
            bail!("SAS 入网请求的 vault_id 不匹配");
        }
        if now_secs.saturating_sub(self.created_at) > SAS_REQUEST_TTL_SECS {
            bail!("SAS 入网请求已超时过期");
        }
        let pk: PublicKey = self
            .candidate_endpoint_id
            .parse()
            .context("SAS 请求方公钥无效")?;
        let digest = self.canonical_digest();
        verify_bytes(&pk, &digest, &self.signature_b64)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SasRequestState {
    Pending,
    Approved,
    Rejected,
    Expired,
}

/// 审校端保存的待核准 SAS 请求状态。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingSasRecord {
    pub request: SasEnrollRequest,
    pub sas_code: String,
    pub candidate_fingerprint: String,
    pub state: SasRequestState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issued_cert: Option<DeviceEnrollmentCert>,
}

/// 设备撤销记录（单调递增 `revocation_epoch`，并附带 Vault 根或授权设备签名）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SignedRevocation {
    pub vault_id: String,
    pub revocation_epoch: u64,
    pub revoked_endpoint_id: String,
    pub revoked_by_endpoint_id: String,
    pub revoked_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer_cert: Option<DeviceEnrollmentCert>,
    pub signature_b64: String,
}

impl SignedRevocation {
    pub fn canonical_digest(&self) -> Vec<u8> {
        let mut h = Sha256::new();
        h.update(b"p2pcli-revocation-v1\0");
        h.update(self.vault_id.as_bytes());
        h.update(b"\0");
        h.update(self.revocation_epoch.to_be_bytes());
        h.update(self.revoked_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(self.revoked_by_endpoint_id.as_bytes());
        h.update(b"\0");
        h.update(self.revoked_at.to_be_bytes());
        h.update(self.reason.as_deref().unwrap_or("").as_bytes());
        h.update(b"\0");
        h.update(
            self.issuer_cert
                .as_ref()
                .map(|c| c.cert_id.as_str())
                .unwrap_or(""),
        );
        h.finalize().to_vec()
    }

    pub fn sign(
        issuer_key: &SecretKey,
        issuer_cert: Option<DeviceEnrollmentCert>,
        vault_id: &str,
        revocation_epoch: u64,
        revoked_endpoint_id: &str,
        revoked_at: u64,
        reason: Option<String>,
    ) -> Self {
        let revoked_by_endpoint_id = issuer_key.public().to_string();
        let mut rev = Self {
            vault_id: vault_id.to_string(),
            revocation_epoch,
            revoked_endpoint_id: revoked_endpoint_id.to_string(),
            revoked_by_endpoint_id,
            revoked_at,
            reason,
            issuer_cert,
            signature_b64: String::new(),
        };
        let digest = rev.canonical_digest();
        rev.signature_b64 = sign_bytes(issuer_key, &digest);
        rev
    }

    pub fn verify(
        &self,
        root_public_key: &PublicKey,
        vault_id: &str,
        now_secs: u64,
    ) -> Result<()> {
        if self.vault_id != vault_id {
            bail!("撤销记录 vault_id 不匹配");
        }
        if self.revocation_epoch == 0 {
            bail!("撤销记录 revocation_epoch 必须大于 0");
        }
        let issuer_pk: PublicKey = self
            .revoked_by_endpoint_id
            .parse()
            .context("撤销发起者公钥无效")?;
        let digest = self.canonical_digest();
        verify_bytes(&issuer_pk, &digest, &self.signature_b64)?;
        if &issuer_pk == root_public_key {
            return Ok(());
        }
        let cert = self
            .issuer_cert
            .as_ref()
            .ok_or_else(|| anyhow!("非根撤销记录缺少签发者入网证书"))?;
        if cert.subject_endpoint_id != self.revoked_by_endpoint_id {
            bail!("撤销证书主体与签发者不一致");
        }
        let empty = BTreeMap::new();
        verify_enrollment_cert(cert, root_public_key, vault_id, &empty, now_secs, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn rfc6238_sha1_test_vectors_and_skew_verification() {
        // RFC 6238 Appendix B test secret: ASCII "12345678901234567890"
        let secret_b32 = BASE32_NOPAD.encode(b"12345678901234567890");
        // 标准 8 位向量在截断 mod 10^6 后等于最后 6 位
        assert_eq!(totp_code_at(&secret_b32, 59).unwrap(), "287082");
        assert_eq!(totp_code_at(&secret_b32, 1_111_111_109).unwrap(), "081804");
        assert_eq!(totp_code_at(&secret_b32, 1_234_567_890).unwrap(), "005924");
        assert_eq!(totp_code_at(&secret_b32, 2_000_000_000).unwrap(), "279037");

        assert!(verify_totp_code(&secret_b32, "005924", 1_234_567_890, 1).unwrap());
        // ±30s 步长容错生效，±90s 拒绝
        assert!(verify_totp_code(&secret_b32, "005924", 1_234_567_890 + 30, 1).unwrap());
        assert!(!verify_totp_code(&secret_b32, "005924", 1_234_567_890 + 90, 1).unwrap());

        let uri = build_otpauth_uri("P2PCLI", "StudioMac", &secret_b32);
        assert!(uri.starts_with("otpauth://totp/"));
        assert!(uri.contains(&format!("secret={secret_b32}")));
    }

    #[test]
    fn recovery_codes_are_one_time_only() {
        let (codes, hashes) = generate_recovery_codes("v1-abc", 8);
        assert_eq!(codes.len(), 8);
        assert_eq!(hashes.len(), 8);
        let mut consumed = BTreeSet::new();
        let hit = verify_recovery_code_hash("v1-abc", &codes[0].to_lowercase(), &hashes, &consumed)
            .expect("valid unused recovery code should match");
        consumed.insert(hit);
        assert!(
            verify_recovery_code_hash("v1-abc", &codes[0], &hashes, &consumed).is_none(),
            "reused recovery code must be rejected"
        );
    }

    #[test]
    fn sas_enrollment_cert_chain_and_revocation() {
        let root = SecretKey::generate();
        let root_pk = root.public();
        let peer1 = SecretKey::generate();
        let peer2 = SecretKey::generate();

        let now = 1_700_000_000u64;
        let cert1 = sign_enrollment_cert(
            &root,
            None,
            "v1-vault",
            &peer1.public().to_string(),
            "Peer1",
            now,
            None,
            EnrollmentMethod::VaultRoot,
        )
        .unwrap();

        let req = SasEnrollRequest::new_signed(
            &peer2,
            "v1-vault",
            "Peer2",
            "macos",
            &peer1.public().to_string(),
            now,
        );
        req.verify("v1-vault", now + 10).unwrap();
        let sas_a = req.sas_code();
        let sas_b = compute_sas_code(
            "v1-vault",
            &peer2.public().to_string(),
            &peer1.public().to_string(),
            &req.nonce_hex,
        );
        assert_eq!(sas_a, sas_b);

        let cert2 = sign_enrollment_cert(
            &peer1,
            Some(cert1.clone()),
            "v1-vault",
            &peer2.public().to_string(),
            "Peer2",
            now,
            Some(now + 86400),
            EnrollmentMethod::P2pSas,
        )
        .unwrap();

        let mut revoked = BTreeMap::new();
        verify_enrollment_cert(&cert2, &root_pk, "v1-vault", &revoked, now + 5, 0).unwrap();

        // 过期失效
        assert!(
            verify_enrollment_cert(&cert2, &root_pk, "v1-vault", &revoked, now + 90_000, 0)
                .is_err()
        );

        // 撤销 Peer2 后立即失效
        revoked.insert(peer2.public().to_string(), 1);
        assert!(
            verify_enrollment_cert(&cert2, &root_pk, "v1-vault", &revoked, now + 5, 0).is_err()
        );
    }
}
