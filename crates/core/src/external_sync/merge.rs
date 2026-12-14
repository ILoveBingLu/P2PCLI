//! 无冲突增量合并引擎：
//! - 每台设备独立写 `events/<endpoint_id>/<seq>.vault`，消除同步盘同文件覆盖冲突
//! - 合并顺序确定性（LWW 按 `(updated_at, author_endpoint_id, seq)`）且撤销优先（Revocation-Wins）
//! - 严格验证 `DeviceEnrollmentCert`、Ed25519 签名、`revocation_epoch` 与 AEAD AAD 绑定

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use crate::external_sync::crypto::{EncryptedVaultEvent, MasterKey, VaultMeta};
use crate::external_sync::totp::{DeviceEnrollmentCert, SignedRevocation, verify_enrollment_cert};
use crate::external_sync::{
    RecentSyncRecord, SyncEventBody, SyncPrefsRecord, TrustListKind, TrustSyncRecord,
};
use crate::relay::RelayPoolConfig;

#[derive(Debug, Clone, Default)]
pub struct MergedVaultState {
    pub max_revocation_epoch: u64,
    pub revoked_devices: BTreeMap<String, SignedRevocation>,
    pub valid_certs: BTreeMap<String, DeviceEnrollmentCert>,
    pub recent: BTreeMap<String, (RecentSyncRecord, (u64, String, u64))>,
    pub remarks: BTreeMap<String, RemarkEntryMerged>,
    pub trust: BTreeMap<(TrustListKind, String), (TrustSyncRecord, (u64, u64, String, u64))>,
    pub relay_pool: Option<(RelayPoolConfig, (u64, String, u64))>,
    pub prefs: Option<(SyncPrefsRecord, (u64, String, u64))>,
    pub consumed_recovery_hashes: BTreeSet<String>,
    pub rejected_events: Vec<String>,
    pub accepted_count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct RemarkEntryMerged {
    pub device: String,
    pub device_order: (u64, String, u64),
    pub sessions: BTreeMap<String, (String, (u64, String, u64))>,
}

/// 确定性验证并合并全部增量事件、证书与撤销列表。
pub fn merge_vault_events(
    meta: &VaultMeta,
    master_key: &MasterKey,
    events: &[EncryptedVaultEvent],
    known_certs: &[DeviceEnrollmentCert],
    known_revocations: &[SignedRevocation],
    now_secs: u64,
) -> Result<MergedVaultState> {
    let root_pk = meta.verify_signature()?;
    let mut state = MergedVaultState::default();

    // 第 1 阶段：验证全部撤销记录，构建不可逆撤销表（Revocation-Wins）。
    for rev in known_revocations {
        if rev.verify(&root_pk, &meta.vault_id, now_secs).is_ok() {
            state.max_revocation_epoch = state.max_revocation_epoch.max(rev.revocation_epoch);
            let replace = state
                .revoked_devices
                .get(&rev.revoked_endpoint_id)
                .is_none_or(|cur| rev.revocation_epoch >= cur.revocation_epoch);
            if replace {
                state
                    .revoked_devices
                    .insert(rev.revoked_endpoint_id.clone(), rev.clone());
            }
        }
    }

    // 也先行尝试解密由已知未撤销创世者/已验证证书签发的事件中的额外撤销记录，确保撤销状态最优先传播。
    let revoked_ep_epochs: BTreeMap<String, u64> = state
        .revoked_devices
        .iter()
        .map(|(k, v)| (k.clone(), v.revocation_epoch))
        .collect();

    // 第 2 阶段：校验入网证书（同时收集随授权事件附带的证书）。
    for cert in known_certs {
        if verify_enrollment_cert(cert, &root_pk, &meta.vault_id, &revoked_ep_epochs, now_secs, 0)
            .is_ok()
        {
            let replace = state
                .valid_certs
                .get(&cert.subject_endpoint_id)
                .is_none_or(|cur| cert.issued_at >= cur.issued_at);
            if replace {
                state
                    .valid_certs
                    .insert(cert.subject_endpoint_id.clone(), cert.clone());
            }
        }
    }

    // 排序保证合并顺序完全确定性，不依赖网络或文件系统遍历顺序。
    let mut sorted: Vec<&EncryptedVaultEvent> = events.iter().collect();
    sorted.sort_by_key(|e| (e.created_at, e.author_endpoint_id.clone(), e.seq));

    // 先从已授权设备中提取任何新发布的撤销记录，再做正式应用，防止被撤销设备夹带后门事件。
    let mut decrypted: Vec<(&EncryptedVaultEvent, SyncEventBody)> = Vec::new();
    for ev in sorted {
        if ev.vault_id != meta.vault_id {
            state
                .rejected_events
                .push(format!("{}:{}: vault_id 不匹配", ev.author_endpoint_id, ev.seq));
            continue;
        }
        if state.revoked_devices.contains_key(&ev.author_endpoint_id) {
            state.rejected_events.push(format!(
                "{}:{}: 作者设备已被撤销，拒绝事件",
                ev.author_endpoint_id, ev.seq
            ));
            continue;
        }
        let plain = match ev.verify_and_decrypt(master_key) {
            Ok(p) => p,
            Err(e) => {
                state.rejected_events.push(format!(
                    "{}:{}: 验签或解密失败：{e:#}",
                    ev.author_endpoint_id, ev.seq
                ));
                continue;
            }
        };
        let body: SyncEventBody = match serde_json::from_slice(&plain) {
            Ok(b) => b,
            Err(e) => {
                state.rejected_events.push(format!(
                    "{}:{}: 事件正文 JSON 无效：{e}",
                    ev.author_endpoint_id, ev.seq
                ));
                continue;
            }
        };
        decrypted.push((ev, body));
    }

    // 先提取并校验全部有效撤销记录，再验证证书，避免受事件顺序影响。
    for (_, body) in &decrypted {
        for rev in &body.revocations {
            if rev.verify(&root_pk, &meta.vault_id, now_secs).is_ok() {
                state.max_revocation_epoch = state.max_revocation_epoch.max(rev.revocation_epoch);
                let replace = state
                    .revoked_devices
                    .get(&rev.revoked_endpoint_id)
                    .is_none_or(|cur| rev.revocation_epoch >= cur.revocation_epoch);
                if replace {
                    state
                        .revoked_devices
                        .insert(rev.revoked_endpoint_id.clone(), rev.clone());
                }
                state.valid_certs.remove(&rev.revoked_endpoint_id);
            }
        }
    }
    let final_revoked: BTreeMap<String, u64> = state
        .revoked_devices
        .iter()
        .map(|(k, v)| (k.clone(), v.revocation_epoch))
        .collect();
    for (_, body) in &decrypted {
        for cert in &body.certs {
            if verify_enrollment_cert(cert, &root_pk, &meta.vault_id, &final_revoked, now_secs, 0)
                .is_ok()
            {
                let replace = state
                    .valid_certs
                    .get(&cert.subject_endpoint_id)
                    .is_none_or(|cur| cert.issued_at >= cur.issued_at);
                if replace {
                    state
                        .valid_certs
                        .insert(cert.subject_endpoint_id.clone(), cert.clone());
                }
            }
        }
    }

    // 第 3 阶段：在最终撤销集合与有效证书集合上过滤作者身份并合并所有白名单状态。
    for (ev, body) in decrypted {
        if state.revoked_devices.contains_key(&ev.author_endpoint_id) {
            state.rejected_events.push(format!(
                "{}:{}: 作者设备在最新撤销纪元中已被撤销",
                ev.author_endpoint_id, ev.seq
            ));
            continue;
        }
        let author_authorized = ev.author_endpoint_id == meta.creator_endpoint_id
            || ev.author_endpoint_id == meta.root_public_key
            || state.valid_certs.contains_key(&ev.author_endpoint_id);
        if !author_authorized {
            state.rejected_events.push(format!(
                "{}:{}: 未通过 2FA 授权的设备无权写入群组同步状态",
                ev.author_endpoint_id, ev.seq
            ));
            continue;
        }

        state.accepted_count += 1;

        for r in body.recent {
            let ord = (r.updated_at, ev.author_endpoint_id.clone(), ev.seq);
            let replace = state
                .recent
                .get(&r.endpoint_id)
                .is_none_or(|(_, cur)| ord > *cur);
            if replace {
                state.recent.insert(r.endpoint_id.clone(), (r, ord));
            }
        }

        for rm in body.remarks {
            let ord = (rm.updated_at, ev.author_endpoint_id.clone(), ev.seq);
            let entry = state.remarks.entry(rm.endpoint_id.clone()).or_default();
            if ord > entry.device_order {
                entry.device = rm.device;
                entry.device_order = ord.clone();
            }
            for (sid, srem) in rm.sessions {
                let replace = entry
                    .sessions
                    .get(&sid)
                    .is_none_or(|(_, cur)| ord > *cur);
                if replace {
                    entry.sessions.insert(sid, (srem, ord.clone()));
                }
            }
        }

        for tr in body.trust_updates {
            if state.revoked_devices.contains_key(&tr.endpoint_id) {
                continue;
            }
            let key = (tr.list_kind, tr.endpoint_id.clone());
            let ord = (
                tr.revocation_epoch,
                tr.updated_at,
                ev.author_endpoint_id.clone(),
                ev.seq,
            );
            let replace = state.trust.get(&key).is_none_or(|(_, cur)| ord > *cur);
            if replace {
                state.trust.insert(key, (tr, ord));
            }
        }

        if let Some((pool, updated_at)) = body.relay_pool {
            let ord = (updated_at, ev.author_endpoint_id.clone(), ev.seq);
            if state
                .relay_pool
                .as_ref()
                .is_none_or(|(_, cur)| ord > *cur)
            {
                state.relay_pool = Some((pool, ord));
            }
        }

        if let Some(prefs) = body.prefs {
            let ord = (prefs.updated_at, ev.author_endpoint_id.clone(), ev.seq);
            if state.prefs.as_ref().is_none_or(|(_, cur)| ord > *cur) {
                state.prefs = Some((prefs, ord));
            }
        }

        for h in body.consumed_recovery_hashes {
            state.consumed_recovery_hashes.insert(h);
        }
    }

    // 撤销设备强行从合并后 trust/paired 中剔除
    state
        .trust
        .retain(|(_, ep), _| !state.revoked_devices.contains_key(ep));

    Ok(state)
}
