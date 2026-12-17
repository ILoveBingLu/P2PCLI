//! 备份：`backup.export` 读出本机的设备名单、备注、中继设置；`backup.import` 把导出来的合进本机。
//! 加密、存到哪是插件的事，这里只管读出和合并。
//!
//! 导入只加不改：本机已有的设备、备注、中继一概不动，只补没有的；指向本机自己的条目跳过。
//! 不导出：记住的设备密码、本机私钥和身份、缓存的会话列表、壁纸、位置。
//! 中继条目里的口令（`token`）会导出，中继要靠它才能用；插件要自己加密快照。
//!
//! 这里的类型是给插件看的稳定格式，和内部的 `RecentDevice`、`TrustedDevice`、`RelayEntry` 分开定义。

use std::collections::{BTreeMap, BTreeSet};

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use super::{CallError, ErrorCode};
use crate::node::Node;
use crate::relay::{RelayEntry, RelayPoolConfig, canonical_relay_key};
use crate::store::{RecentDevice, RecentStore, Remarks, TrustStore, TrustedDevice};

/// 快照的 `format`
pub const BACKUP_FORMAT: &str = "p2pcli-backup";
/// 快照的 `version`
pub const BACKUP_VERSION: u32 = 1;
/// 每个列表（和每个按设备 id 索引的表）最多多少项
pub const MAX_BACKUP_ENTRIES: usize = 5000;
/// 整个快照序列化以后最多多少字节
pub const MAX_BACKUP_BYTES: usize = 5 << 20;

/// `backup.export` 的结果，也是 `backup.import` 的参数。
/// 列表的每项都带设备 `id`（中继条目带中继 `id`），表都按设备 id 索引：几份快照可以按 id 去重拼起来
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupSnapshot {
    /// 固定是 `p2pcli-backup`
    #[serde(default)]
    pub format: String,
    /// 现在是 1
    #[serde(default)]
    pub version: u32,
    /// 导出它的设备
    #[serde(default)]
    pub source: BackupSource,
    /// 导出时间，毫秒
    #[serde(default)]
    pub exported_at: u64,
    /// 连接历史，一台设备一项
    #[serde(default)]
    pub recent: Vec<BackupRecentDevice>,
    /// 备注：设备 id → 这台设备的备注和它的会话备注
    #[serde(default)]
    pub remarks: BTreeMap<String, BackupRemarks>,
    /// 受信设备：来连本机不用密码、不弹窗
    #[serde(default)]
    pub trusted: Vec<BackupTrustedDevice>,
    /// 配对过的设备：能在后台看在线、延迟和自己的会话列表，开终端照常要同意
    #[serde(default)]
    pub paired: Vec<BackupTrustedDevice>,
    /// 自己加的中继
    #[serde(default)]
    pub relays: BackupRelays,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BackupSource {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub platform: String,
}

/// 连接历史里的一台设备
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupRecentDevice {
    /// 设备公钥
    pub id: String,
    /// 最近用的 9 位设备码
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub platform: String,
    /// 上次连的时间，毫秒
    #[serde(default)]
    pub last_used: u64,
}

/// 一台设备的备注
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BackupRemarks {
    /// 设备备注，没有是空字符串
    #[serde(default)]
    pub device: String,
    /// 会话编号 → 会话备注
    #[serde(default)]
    pub sessions: BTreeMap<String, String>,
}

/// 受信或配对过的一台设备
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupTrustedDevice {
    /// 设备公钥
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub platform: String,
    /// 加进名单的时间，毫秒
    #[serde(default)]
    pub added_at: u64,
}

/// 中继设置
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupRelays {
    /// 用不用官方中继保底（导入时不动本机的这一项）
    #[serde(default = "yes")]
    pub include_official: bool,
    #[serde(default)]
    pub entries: Vec<BackupRelayEntry>,
    /// 设备 id → 连它时优先走的中继（中继的 `id` 或地址）
    #[serde(default)]
    pub device_preferred: BTreeMap<String, String>,
}

impl Default for BackupRelays {
    fn default() -> Self {
        Self { include_official: true, entries: Vec::new(), device_preferred: BTreeMap::new() }
    }
}

/// 一个中继
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupRelayEntry {
    /// 中继编号（不是设备 id）；空的导入时按地址生成
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub url: String,
    /// 中继口令（是密码，快照要加密保存）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// 自签证书的 SHA-256 指纹
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_fingerprint: Option<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// 远程画面能不能走这个中继
    #[serde(default = "yes")]
    pub allow_screen: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_screen_mbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quic_port: Option<u16>,
}

fn yes() -> bool {
    true
}

/// `backup.import` 的结果：各加了多少
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    /// 新加进连接历史的设备
    pub recent_added: usize,
    /// 新加的设备备注和会话备注（各算一条）
    pub remarks_added: usize,
    /// 新加的受信设备
    pub trusted_added: usize,
    /// 新加的配对过的设备
    pub paired_added: usize,
    /// 新加的中继，加上新加的“设备优先中继”
    pub relays_added: usize,
    /// 指向本机自己、跳过的条目
    pub skipped_self: usize,
}

// ---------- 导出 ----------

/// 读出本机的数据
pub fn export(node: &Node) -> BackupSnapshot {
    let source = BackupSource { id: node.id().to_string(), name: node.me.name.clone(), platform: node.me.platform.clone() };
    snapshot(source, &node.recent, &node.host.trust, &node.host.paired, &node.relay_pool(), now_ms())
}

pub(crate) fn snapshot(
    source: BackupSource,
    recent: &RecentStore,
    trust: &TrustStore,
    paired: &TrustStore,
    pool: &RelayPoolConfig,
    now: u64,
) -> BackupSnapshot {
    // list() 按设备排好，同一台设备最近用的设备码在前：每台只留第一项
    let mut seen = BTreeSet::new();
    let devices = recent
        .list()
        .into_iter()
        .filter(|d| seen.insert(d.endpoint_id.clone()))
        .map(|d| BackupRecentDevice {
            id: d.endpoint_id,
            code: d.code,
            name: d.name,
            platform: d.platform,
            last_used: d.last_used.saturating_mul(1000),
        })
        .collect();
    let remarks = recent
        .remarks()
        .into_iter()
        .map(|(id, r)| (id, BackupRemarks { device: r.device, sessions: r.sessions }))
        .collect();
    let names = |store: &TrustStore| {
        store
            .list()
            .into_iter()
            .map(|(id, d)| BackupTrustedDevice { id, name: d.name, platform: d.platform, added_at: d.added_at.saturating_mul(1000) })
            .collect()
    };
    BackupSnapshot {
        format: BACKUP_FORMAT.into(),
        version: BACKUP_VERSION,
        source,
        exported_at: now,
        recent: devices,
        remarks,
        trusted: names(trust),
        paired: names(paired),
        relays: BackupRelays {
            include_official: pool.include_official,
            entries: pool.entries.iter().map(relay_dto).collect(),
            device_preferred: pool.device_preferred.clone(),
        },
    }
}

fn relay_dto(e: &RelayEntry) -> BackupRelayEntry {
    BackupRelayEntry {
        id: e.id.clone(),
        name: e.name.clone(),
        url: e.url.clone(),
        token: e.token.clone(),
        tls_fingerprint: e.tls_fingerprint.clone(),
        enabled: e.enabled,
        allow_screen: e.allow_screen,
        max_screen_mbps: e.max_screen_mbps,
        quic_port: e.quic_port,
    }
}

fn relay_entry(e: &BackupRelayEntry) -> RelayEntry {
    RelayEntry {
        id: e.id.clone(),
        name: e.name.clone(),
        url: e.url.clone(),
        token: e.token.clone(),
        tls_fingerprint: e.tls_fingerprint.clone(),
        enabled: e.enabled,
        allow_screen: e.allow_screen,
        max_screen_mbps: e.max_screen_mbps,
        quic_port: e.quic_port,
    }
    .normalized()
}

// ---------- 导入 ----------

/// 导入前算好要加什么。只读本机数据，不写
#[derive(Debug, Clone, Default)]
pub struct ImportPlan {
    pub summary: ImportSummary,
    /// 导入后连本机不用密码的设备：(设备 id, 名字)
    pub newly_trusted: Vec<(String, String)>,
    recent_add: Vec<RecentDevice>,
    /// 已有设备补空着的名字、系统：(设备码, 名字, 系统)
    recent_fill: Vec<(String, String, String)>,
    remarks: BTreeMap<String, Remarks>,
    trusted: Vec<(String, TrustedDevice)>,
    paired: Vec<(String, TrustedDevice)>,
    /// 要补进中继设置的：只用 entries 和 device_preferred
    relays: RelayPoolConfig,
}

impl ImportPlan {
    /// 要补进中继设置的中继和设备优先中继；没有就是 None
    pub fn relay_additions(&self) -> Option<&RelayPoolConfig> {
        (!self.relays.entries.is_empty() || !self.relays.device_preferred.is_empty()).then_some(&self.relays)
    }
}

/// 查格式、版本、大小，不碰本机数据。问用户之前就查，不合规报 `invalid_argument`
pub fn validate(snap: &BackupSnapshot) -> Result<(), CallError> {
    if snap.format != BACKUP_FORMAT {
        return Err(invalid(format!("不是 P2PCLI 的备份：format 要是 {BACKUP_FORMAT}")));
    }
    if snap.version != BACKUP_VERSION {
        return Err(invalid(format!("备份的版本是 {}，这个 P2PCLI 只认 {BACKUP_VERSION}", snap.version)));
    }
    let counts = [
        ("recent", snap.recent.len()),
        ("remarks", snap.remarks.len()),
        ("trusted", snap.trusted.len()),
        ("paired", snap.paired.len()),
        ("relays.entries", snap.relays.entries.len()),
        ("relays.device_preferred", snap.relays.device_preferred.len()),
    ];
    if let Some((name, n)) = counts.iter().find(|(_, n)| *n > MAX_BACKUP_ENTRIES) {
        return Err(invalid(format!("备份里的 {name} 有 {n} 项，最多 {MAX_BACKUP_ENTRIES} 项")));
    }
    let sessions: usize = snap.remarks.values().map(|r| r.sessions.len()).sum();
    if sessions > MAX_BACKUP_ENTRIES {
        return Err(invalid(format!("备份里的会话备注有 {sessions} 条，最多 {MAX_BACKUP_ENTRIES} 条")));
    }
    let size = serde_json::to_vec(snap).map(|b| b.len()).unwrap_or(usize::MAX);
    if size > MAX_BACKUP_BYTES {
        return Err(invalid(format!("备份太大了（最多 {} MB）", MAX_BACKUP_BYTES >> 20)));
    }
    Ok(())
}

/// 按本机现在的数据算出要加什么（给确认窗看，也是真正导入的依据）
pub fn preview(node: &Node, snap: &BackupSnapshot) -> Result<ImportPlan, CallError> {
    plan(&node.id().to_string(), snap, &node.recent, &node.host.trust, &node.host.paired, &node.relay_pool())
}

pub(crate) fn plan(
    me: &str,
    snap: &BackupSnapshot,
    recent: &RecentStore,
    trust: &TrustStore,
    paired: &TrustStore,
    pool: &RelayPoolConfig,
) -> Result<ImportPlan, CallError> {
    validate(snap)?;
    let mut plan = ImportPlan::default();

    // 连接历史：没有的设备加进来；有的只补空着的名字、系统
    let existing = recent.list();
    let mut done = BTreeSet::new();
    for d in &snap.recent {
        let id = device_id(&d.id)?;
        if id == me {
            plan.summary.skipped_self += 1;
            continue;
        }
        if !done.insert(id.clone()) {
            continue;
        }
        let name = clean_name(&d.name);
        let platform = clean_name(&d.platform);
        let mine: Vec<&RecentDevice> = existing.iter().filter(|r| r.endpoint_id == id).collect();
        if !mine.is_empty() {
            for r in mine {
                let fill_name = if r.name.is_empty() { name.clone() } else { String::new() };
                let fill_platform = if r.platform.is_empty() { platform.clone() } else { String::new() };
                if !fill_name.is_empty() || !fill_platform.is_empty() {
                    plan.recent_fill.push((r.code.clone(), fill_name, fill_platform));
                }
            }
            continue;
        }
        // 连接历史按设备码记，没有设备码、或者设备码已经是别的设备的，就加不进去
        let code = d.code.trim();
        let code_ok = !code.is_empty() && code.len() <= 32 && code.chars().all(|c| c.is_ascii_alphanumeric());
        if !code_ok || recent.get(code).is_some() || plan.recent_add.iter().any(|r| r.code == code) {
            continue;
        }
        let at = d.last_used / 1000;
        plan.recent_add.push(RecentDevice { code: code.into(), endpoint_id: id, name, platform, sort_at: at, last_used: at });
        plan.summary.recent_added += 1;
    }

    // 备注：只补没有的设备备注、会话备注，已有的不盖
    let have = recent.remarks();
    for (raw, r) in &snap.remarks {
        let id = device_id(raw)?;
        if id == me {
            plan.summary.skipped_self += 1;
            continue;
        }
        let old = have.get(&id);
        let add = plan.remarks.entry(id.clone()).or_default();
        let device = crate::store::clean_remark(&r.device);
        if !device.is_empty() && old.is_none_or(|o| o.device.is_empty()) && add.device.is_empty() {
            add.device = device;
            plan.summary.remarks_added += 1;
        }
        for (sid, text) in &r.sessions {
            let sid = sid.trim();
            let text = crate::store::clean_remark(text);
            let sid_ok = !sid.is_empty() && sid.len() <= 128 && !sid.chars().any(char::is_control);
            if !sid_ok || text.is_empty() || old.is_some_and(|o| o.sessions.contains_key(sid)) || add.sessions.contains_key(sid) {
                continue;
            }
            add.sessions.insert(sid.into(), text);
            plan.summary.remarks_added += 1;
        }
        if add.device.is_empty() && add.sessions.is_empty() {
            plan.remarks.remove(&id);
        }
    }

    // 受信、配对过的设备：只加没有的
    plan.trusted = missing_devices(me, &snap.trusted, trust, &mut plan.summary.skipped_self)?;
    plan.summary.trusted_added = plan.trusted.len();
    plan.newly_trusted = plan.trusted.iter().map(|(id, d)| (id.clone(), d.name.clone())).collect();
    plan.paired = missing_devices(me, &snap.paired, paired, &mut plan.summary.skipped_self)?;
    plan.summary.paired_added = plan.paired.len();

    // 中继：地址、编号都没有的才加；设备优先中继只补没设过的设备；不动“用不用官方中继”
    let mut merged = pool.clone();
    for e in &snap.relays.entries {
        let entry = relay_entry(e);
        RelayPoolConfig { entries: vec![entry.clone()], ..Default::default() }
            .validate()
            .map_err(|err| invalid(format!("备份里的中继 {} 不对：{err:#}", entry.url)))?;
        if !relay_present(&merged, &entry) {
            merged.entries.push(entry.clone());
            plan.relays.entries.push(entry);
        }
    }
    for (raw, target) in &snap.relays.device_preferred {
        let id = device_id(raw)?;
        if id == me {
            plan.summary.skipped_self += 1;
            continue;
        }
        let target = target.trim();
        if target.is_empty() || pool.device_preferred.contains_key(&id) {
            continue;
        }
        plan.relays.device_preferred.insert(id, target.to_string());
    }
    plan.summary.relays_added = plan.relays.entries.len() + plan.relays.device_preferred.len();
    Ok(plan)
}

fn missing_devices(
    me: &str,
    list: &[BackupTrustedDevice],
    store: &TrustStore,
    skipped_self: &mut usize,
) -> Result<Vec<(String, TrustedDevice)>, CallError> {
    let mut out: Vec<(String, TrustedDevice)> = Vec::new();
    for d in list {
        let id = device_id(&d.id)?;
        if id == me {
            *skipped_self += 1;
            continue;
        }
        if store.get(&id).is_some() || out.iter().any(|(x, _)| *x == id) {
            continue;
        }
        let added_at = if d.added_at == 0 { crate::store::now_secs() } else { d.added_at / 1000 };
        out.push((id, TrustedDevice { name: clean_name(&d.name), platform: clean_name(&d.platform), added_at }));
    }
    Ok(out)
}

/// 本机中继设置里已经有这个中继了（编号一样，或者地址一样）
fn relay_present(pool: &RelayPoolConfig, entry: &RelayEntry) -> bool {
    let key = canonical_relay_key(&entry.url);
    pool.entries.iter().any(|e| {
        (!entry.id.is_empty() && e.id == entry.id)
            || e.url.trim() == entry.url.trim()
            || (key.is_some() && canonical_relay_key(&e.url) == key)
    })
}

/// 把要补的中继、设备优先中继合进中继设置，只加不改，返回加了几项。
/// 桌面端保存设置时用它（在自己读到的最新设置上再合一次，免得盖掉这期间别处的修改）
pub fn merge_relays(pool: &mut RelayPoolConfig, additions: &RelayPoolConfig) -> usize {
    let mut added = 0;
    for e in &additions.entries {
        if !relay_present(pool, e) {
            pool.entries.push(e.clone());
            added += 1;
        }
    }
    for (id, target) in &additions.device_preferred {
        if !pool.device_preferred.contains_key(id) && !target.trim().is_empty() {
            pool.device_preferred.insert(id.clone(), target.clone());
            added += 1;
        }
    }
    if added > 0 {
        pool.normalize();
    }
    added
}

/// 把连接历史、备注、受信和配对名单写进本机（中继另走 [`merge_relays`]）。存储那头也是只加不改
pub(crate) fn apply_stores(plan: &ImportPlan, recent: &RecentStore, trust: &TrustStore, paired: &TrustStore) -> anyhow::Result<()> {
    if !plan.recent_add.is_empty() || !plan.recent_fill.is_empty() {
        recent.import_devices(&plan.recent_add, &plan.recent_fill)?;
    }
    if !plan.remarks.is_empty() {
        recent.import_remarks(&plan.remarks)?;
    }
    trust.insert_missing(&plan.trusted)?;
    paired.insert_missing(&plan.paired)?;
    Ok(())
}

/// 导入：先写设备名单、备注，再补中继（中继要经桌面端保存设置、重建网络）
pub(crate) async fn import(node: &Node, snap: &BackupSnapshot) -> Result<ImportSummary, CallError> {
    let mut plan = preview(node, snap)?;
    apply_stores(&plan, &node.recent, &node.host.trust, &node.host.paired)
        .map_err(|e| CallError::new(ErrorCode::Failed, format!("写入设备名单失败：{e:#}")))?;
    // 新加的设备马上探一次在线（补中继会换掉节点，要在那之前）
    if plan.summary.recent_added > 0 {
        node.prober.refresh_now();
    }
    if let Some(additions) = plan.relay_additions() {
        match node.host.import_relays(additions.clone()).await {
            Ok(true) => {}
            // 这台设备改不了中继设置（没有界面的）：中继这部分不算
            Ok(false) => plan.summary.relays_added = 0,
            Err(e) => {
                return Err(CallError::new(ErrorCode::Failed, format!("设备名单和备注已导入，中继设置没导进去：{e}")));
            }
        }
    }
    Ok(plan.summary)
}

/// 设备 id 要是合法的设备公钥；统一成标准写法再比
fn device_id(raw: &str) -> Result<String, CallError> {
    raw.trim()
        .parse::<EndpointId>()
        .map(|id| id.to_string())
        .map_err(|_| invalid(format!("备份里的设备 id 不对：{}", raw.chars().take(80).collect::<String>())))
}

/// 名字、系统名：去掉控制字符，最长 64 个字
fn clean_name(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(64).collect()
}

fn invalid(message: impl Into<String>) -> CallError {
    CallError::new(ErrorCode::InvalidArgument, message)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    struct Stores {
        dir: std::path::PathBuf,
        recent: RecentStore,
        trust: TrustStore,
        paired: TrustStore,
    }

    impl Stores {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("p2pcli-backup-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
            let _ = std::fs::remove_dir_all(&dir);
            Self {
                recent: RecentStore::open(&dir),
                trust: TrustStore::open(&dir),
                paired: TrustStore::open_file(&dir, "paired.json"),
                dir,
            }
        }

        fn export(&self, pool: &RelayPoolConfig) -> BackupSnapshot {
            snapshot(BackupSource { id: "me".into(), name: "本机".into(), platform: "macos".into() }, &self.recent, &self.trust, &self.paired, pool, 42)
        }

        fn plan(&self, me: &str, snap: &BackupSnapshot, pool: &RelayPoolConfig) -> Result<ImportPlan, CallError> {
            plan(me, snap, &self.recent, &self.trust, &self.paired, pool)
        }

        fn import(&self, me: &str, snap: &BackupSnapshot, pool: &mut RelayPoolConfig) -> ImportSummary {
            let p = self.plan(me, snap, pool).unwrap();
            apply_stores(&p, &self.recent, &self.trust, &self.paired).unwrap();
            if let Some(a) = p.relay_additions() {
                merge_relays(pool, a);
            }
            p.summary
        }
    }

    impl Drop for Stores {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn key() -> String {
        SecretKey::generate().public().to_string()
    }

    fn recent_dev(code: &str, id: &str, name: &str, at: u64) -> RecentDevice {
        RecentDevice { code: code.into(), endpoint_id: id.into(), name: name.into(), platform: "linux".into(), sort_at: at, last_used: at }
    }

    fn relay(url: &str, token: Option<&str>) -> RelayEntry {
        RelayEntry {
            id: String::new(),
            name: String::new(),
            url: url.into(),
            token: token.map(str::to_string),
            tls_fingerprint: None,
            enabled: true,
            allow_screen: true,
            max_screen_mbps: None,
            quic_port: None,
        }
        .normalized()
    }

    fn empty_snapshot() -> BackupSnapshot {
        BackupSnapshot {
            format: BACKUP_FORMAT.into(),
            version: BACKUP_VERSION,
            source: BackupSource::default(),
            exported_at: 0,
            recent: vec![],
            remarks: BTreeMap::new(),
            trusted: vec![],
            paired: vec![],
            relays: BackupRelays::default(),
        }
    }

    #[test]
    fn export_maps_stores_and_leaves_out_secrets() {
        let s = Stores::new("export");
        let a = key();
        let peer: EndpointId = a.parse().unwrap();
        // 同一台设备两个设备码，只导出最近的那个
        s.recent.upsert(recent_dev("111111111", &a, "旧名", 10)).unwrap();
        s.recent.upsert(recent_dev("222222222", &a, "书房", 20)).unwrap();
        s.recent.save_password(&a, "secret-password").unwrap();
        s.recent.set_device_remark(&a, "主力机").unwrap();
        s.recent.set_session_remark(&a, "7", "编译").unwrap();
        s.trust.add(&peer, "书房", "linux").unwrap();
        s.paired.add(&peer, "书房", "linux").unwrap();
        let mut pool = RelayPoolConfig { include_official: false, entries: vec![relay("https://relay.example.com", Some("tok"))], ..Default::default() };
        pool.device_preferred.insert(a.clone(), pool.entries[0].id.clone());

        let snap = s.export(&pool);
        assert_eq!(snap.format, "p2pcli-backup");
        assert_eq!(snap.version, 1);
        assert_eq!(snap.exported_at, 42);
        assert_eq!(snap.recent.len(), 1);
        assert_eq!(snap.recent[0].id, a);
        assert_eq!(snap.recent[0].code, "222222222");
        assert_eq!(snap.recent[0].last_used, 20_000);
        assert_eq!(snap.remarks[&a].device, "主力机");
        assert_eq!(snap.remarks[&a].sessions["7"], "编译");
        assert_eq!(snap.trusted.len(), 1);
        assert_eq!(snap.trusted[0].id, a);
        assert_eq!(snap.paired.len(), 1);
        assert!(!snap.relays.include_official);
        assert_eq!(snap.relays.entries[0].token.as_deref(), Some("tok"));
        assert_eq!(snap.relays.device_preferred[&a], pool.entries[0].id);
        // 记住的密码不出现在快照里
        let json = serde_json::to_string(&snap).unwrap();
        assert!(!json.contains("secret-password"), "{json}");
        // 线上 JSON 的字段名是给插件的格式，不是内部结构
        let v = serde_json::to_value(&snap).unwrap();
        assert!(v["recent"][0].get("endpoint_id").is_none());
        assert!(v["recent"][0].get("id").is_some());
    }

    #[test]
    fn import_only_adds_and_never_overwrites() {
        let src = Stores::new("src");
        let dst = Stores::new("dst");
        let me = key();
        let shared = key();
        let fresh = key();
        // 来源：两台设备，都有备注、都受信
        src.recent.upsert(recent_dev("111111111", &shared, "来源里的名字", 5)).unwrap();
        src.recent.upsert(recent_dev("333333333", &fresh, "新设备", 6)).unwrap();
        src.recent.set_device_remark(&shared, "来源备注").unwrap();
        src.recent.set_session_remark(&shared, "1", "来源会话备注").unwrap();
        src.recent.set_session_remark(&shared, "2", "新会话备注").unwrap();
        src.recent.set_device_remark(&fresh, "新设备备注").unwrap();
        src.trust.add(&fresh.parse().unwrap(), "新设备", "windows").unwrap();
        src.trust.add(&shared.parse().unwrap(), "来源里的名字", "linux").unwrap();
        src.paired.add(&fresh.parse().unwrap(), "新设备", "windows").unwrap();
        let mut src_pool = RelayPoolConfig {
            include_official: false,
            entries: vec![relay("https://a.example.com", Some("ta")), relay("https://b.example.com", Some("tb"))],
            ..Default::default()
        };
        src_pool.device_preferred.insert(shared.clone(), "https://b.example.com".into());
        src_pool.device_preferred.insert(fresh.clone(), "https://b.example.com".into());
        let snap = src.export(&src_pool);

        // 目标：已有 shared（名字、备注、受信、优先中继都有了）和中继 a
        dst.recent.upsert(recent_dev("111111111", &shared, "我起的名字", 9)).unwrap();
        dst.recent.set_device_remark(&shared, "我的备注").unwrap();
        dst.recent.set_session_remark(&shared, "1", "我的会话备注").unwrap();
        dst.trust.add(&shared.parse().unwrap(), "我起的名字", "linux").unwrap();
        let mut pool = RelayPoolConfig { include_official: true, entries: vec![relay("https://a.example.com/", Some("mine"))], ..Default::default() };
        pool.device_preferred.insert(shared.clone(), "mine".into());

        let summary = dst.import(&me, &snap, &mut pool);
        assert_eq!(
            summary,
            ImportSummary { recent_added: 1, remarks_added: 2, trusted_added: 1, paired_added: 1, relays_added: 2, skipped_self: 0 }
        );
        // 已有的一概没动
        let r = dst.recent.get("111111111").unwrap();
        assert_eq!(r.name, "我起的名字");
        let remarks = dst.recent.remarks();
        assert_eq!(remarks[&shared].device, "我的备注");
        assert_eq!(remarks[&shared].sessions["1"], "我的会话备注");
        assert_eq!(remarks[&shared].sessions["2"], "新会话备注");
        assert_eq!(remarks[&fresh].device, "新设备备注");
        assert_eq!(dst.trust.get(&shared).unwrap().name, "我起的名字");
        assert_eq!(pool.entries.len(), 2);
        assert_eq!(pool.entries[0].token.as_deref(), Some("mine"));
        assert_eq!(pool.entries[1].token.as_deref(), Some("tb"));
        assert_eq!(pool.device_preferred[&shared], "mine");
        assert_eq!(pool.device_preferred[&fresh], "https://b.example.com");
        assert!(pool.include_official);
        // 新设备加进来了，而且受信了
        let added = dst.recent.get("333333333").unwrap();
        assert_eq!((added.endpoint_id.as_str(), added.name.as_str(), added.last_used), (fresh.as_str(), "新设备", 6));
        assert!(dst.trust.contains(&fresh.parse().unwrap()));
        assert!(dst.paired.contains(&fresh.parse().unwrap()));

        // 再导一遍什么都不加
        let again = dst.import(&me, &snap, &mut pool);
        assert_eq!(again, ImportSummary::default());
    }

    #[test]
    fn import_names_newly_trusted_devices_and_fills_empty_fields() {
        let dst = Stores::new("trusted");
        let me = key();
        let a = key();
        let b = key();
        dst.recent.upsert(RecentDevice { name: String::new(), ..recent_dev("444444444", &a, "", 1) }).unwrap();
        let mut snap = empty_snapshot();
        snap.recent.push(BackupRecentDevice { id: a.clone(), code: "555555555".into(), name: "补上的名字".into(), platform: "macos".into(), last_used: 0 });
        snap.trusted.push(BackupTrustedDevice { id: a.clone(), name: "A".into(), platform: "macos".into(), added_at: 0 });
        snap.trusted.push(BackupTrustedDevice { id: b.clone(), name: "B\u{7}".into(), platform: "windows".into(), added_at: 3000 });
        let p = dst.plan(&me, &snap, &RelayPoolConfig::default()).unwrap();
        assert_eq!(p.newly_trusted, vec![(a.clone(), "A".into()), (b.clone(), "B".into())]);
        assert_eq!(p.summary.recent_added, 0);
        apply_stores(&p, &dst.recent, &dst.trust, &dst.paired).unwrap();
        // 已有的设备只补空着的名字，不加新的设备码
        assert_eq!(dst.recent.get("444444444").unwrap().name, "补上的名字");
        assert_eq!(dst.recent.get("444444444").unwrap().platform, "linux");
        assert!(dst.recent.get("555555555").is_none());
        assert_eq!(dst.trust.get(&b).unwrap().added_at, 3);
    }

    #[test]
    fn entries_about_this_device_are_skipped() {
        let dst = Stores::new("self");
        let me = key();
        let mut snap = empty_snapshot();
        snap.recent.push(BackupRecentDevice { id: me.clone(), code: "666666666".into(), name: "我".into(), platform: String::new(), last_used: 0 });
        snap.remarks.insert(me.clone(), BackupRemarks { device: "我".into(), sessions: BTreeMap::new() });
        snap.trusted.push(BackupTrustedDevice { id: me.clone(), name: "我".into(), platform: String::new(), added_at: 0 });
        snap.paired.push(BackupTrustedDevice { id: me.clone(), name: "我".into(), platform: String::new(), added_at: 0 });
        snap.relays.device_preferred.insert(me.clone(), "x".into());
        let mut pool = RelayPoolConfig::default();
        let summary = dst.import(&me, &snap, &mut pool);
        assert_eq!(summary, ImportSummary { skipped_self: 5, ..Default::default() });
        assert!(dst.recent.list().is_empty());
        assert!(dst.trust.list().is_empty());
        assert!(dst.recent.remarks().is_empty());
        assert!(pool.device_preferred.is_empty());
    }

    #[test]
    fn bad_snapshots_are_invalid_argument() {
        let dst = Stores::new("invalid");
        let me = key();
        let pool = RelayPoolConfig::default();
        let check = |snap: BackupSnapshot| {
            let err = dst.plan(&me, &snap, &pool).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidArgument, "{err:?}");
        };
        check(BackupSnapshot { format: "zip".into(), ..empty_snapshot() });
        check(BackupSnapshot { version: 2, ..empty_snapshot() });
        let mut many = empty_snapshot();
        many.paired = (0..=MAX_BACKUP_ENTRIES)
            .map(|_| BackupTrustedDevice { id: String::new(), name: String::new(), platform: String::new(), added_at: 0 })
            .collect();
        check(many);
        let mut big = empty_snapshot();
        big.remarks.insert(key(), BackupRemarks { device: "x".repeat(MAX_BACKUP_BYTES + 1), sessions: BTreeMap::new() });
        check(big);
        let mut bad_id = empty_snapshot();
        bad_id.trusted.push(BackupTrustedDevice { id: "../evil".into(), name: String::new(), platform: String::new(), added_at: 0 });
        check(bad_id);
        let mut bad_relay = empty_snapshot();
        bad_relay.relays.entries.push(relay_dto(&RelayEntry { url: "ftp://nope".into(), ..relay("https://ok.example.com", None) }));
        check(bad_relay);
        // 少了字段也能读（用默认值），format 不对照样拒
        let parsed: BackupSnapshot = serde_json::from_value(serde_json::json!({ "format": "p2pcli-backup", "version": 1 })).unwrap();
        assert!(validate(&parsed).is_ok());
        assert!(parsed.relays.include_official);
    }
}
