//! 锚点机／主控机版本一致性巡检与受信任 P2P 更新通知引擎（AME-2010）：
//! - 纯通告协议：只传递建议更新的目标版本号与通道，绝不携带可执行代码、未签名下载链接或任意脚本
//! - 严格渠道隔离：`stable` 与 `canary` 互不误推（除非显式跨渠道确认），严格拒绝版本降级
//! - 受信校验与速率限制：仅接受 `trust` 名单（且未在 `external_sync` 撤销）设备的通知，内置防刷屏窗口与持久化状态
//! - 独立 CLI 自更新（仅 `host` feature）：从官方 Release 与 `SHA256SUMS` 校验下载，禁止覆写桌面版内建 sidecar

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

#[cfg(feature = "host")]
use anyhow::Context;
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::channel::{self, ReleaseChannel};
use crate::host::clean_name;
use crate::store::{now_secs, write_private};

/// 本机版本通知持久化文件名（仅在状态变化时创建，默认零触盘）。
pub const VERSION_SYNC_FILE_NAME: &str = "version_sync.json";
/// 离线子设备排队的通知保留期（7 天）。
pub const OFFLINE_NOTICE_TTL_SECS: u64 = 7 * 86_400;
/// 同一发送方＋同一目标版本的防刷屏间隔（秒，未带 `force` 时生效）。
const RATE_LIMIT_SECS: u64 = 30;
/// 通知附言最大字符数。
const MAX_MESSAGE_LEN: usize = 240;
/// 最多保留多少条已忽略历史版本。
const MAX_DISMISSED_VERSIONS: usize = 32;

/// 严格遵循 SemVer 2.0.0（与 `scripts/app-release.mjs` 的 `compareSemver` 完全对齐）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<String>,
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            bail!("版本号为空或长度超出限制");
        }
        if trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | ':' | '?' | '#'))
        {
            bail!("版本号包含非法字符：{trimmed}");
        }
        let main_part = match trimmed.split_once('+') {
            Some((before, build)) => {
                if build.is_empty()
                    || !build
                        .split('.')
                        .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                {
                    bail!("版本号 build metadata 无效：{trimmed}");
                }
                before
            }
            None => trimmed,
        };
        let (core, pre_str) = match main_part.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (main_part, None),
        };
        let mut core_parts = core.split('.');
        let parse_num = |seg: Option<&str>| -> Result<u64> {
            let s = seg.ok_or_else(|| anyhow!("版本号缺少主次修订段：{trimmed}"))?;
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                bail!("版本号主次修订段必须为非负整数：{trimmed}");
            }
            if s.len() > 1 && s.starts_with('0') {
                bail!("版本号整数段不能带前导零：{trimmed}");
            }
            s.parse::<u64>()
                .map_err(|_| anyhow!("版本号数值溢出：{trimmed}"))
        };
        let major = parse_num(core_parts.next())?;
        let minor = parse_num(core_parts.next())?;
        let patch = parse_num(core_parts.next())?;
        if core_parts.next().is_some() {
            bail!("版本号主次修订段过多：{trimmed}");
        }
        let mut pre = Vec::new();
        if let Some(p) = pre_str {
            if p.is_empty() {
                bail!("版本号预发布段不能为空：{trimmed}");
            }
            for seg in p.split('.') {
                if seg.is_empty()
                    || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    bail!("版本号预发布段无效：{trimmed}");
                }
                if seg.bytes().all(|b| b.is_ascii_digit()) && seg.len() > 1 && seg.starts_with('0') {
                    bail!("版本号纯数字预发布段不能带前导零：{trimmed}");
                }
                pre.push(seg.to_string());
            }
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.pre.is_empty() {
            write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
        } else {
            write!(
                f,
                "{}.{}.{}-{}",
                self.major,
                self.minor,
                self.patch,
                self.pre.join(".")
            )
        }
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match self.major.cmp(&other.major) {
            Ordering::Equal => {}
            ord => return ord,
        }
        match self.minor.cmp(&other.minor) {
            Ordering::Equal => {}
            ord => return ord,
        }
        match self.patch.cmp(&other.patch) {
            Ordering::Equal => {}
            ord => return ord,
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Greater,
            (false, true) => return Ordering::Less,
            (false, false) => {}
        }
        for (a, b) in self.pre.iter().zip(other.pre.iter()) {
            if a == b {
                continue;
            }
            let a_num = a.parse::<u128>().ok();
            let b_num = b.parse::<u128>().ok();
            return match (a_num, b_num) {
                (Some(na), Some(nb)) => na.cmp(&nb),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => a.cmp(b),
            };
        }
        self.pre.len().cmp(&other.pre.len())
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// 标准化渠道字符串（仅允许 `"stable"` / `"canary"`）。
pub fn normalize_channel(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stable" => Some("stable"),
        "canary" => Some("canary"),
        _ => None,
    }
}

/// 按版本号推断发布渠道；带 `-canary` 预发布标识一律判定为 `canary`。
pub fn infer_channel(version: &str) -> &'static str {
    let lower = version.trim().to_ascii_lowercase();
    if lower.contains("-canary.") || lower.ends_with("-canary") {
        "canary"
    } else {
        "stable"
    }
}

pub fn release_page_for_channel(ch: &str) -> &'static str {
    match normalize_channel(ch) {
        Some("canary") => channel::release_page_url(ReleaseChannel::Canary),
        _ => channel::release_page_url(ReleaseChannel::Stable),
    }
}

/// 清洗通知附言：去除控制字符并限制长度。
pub fn sanitize_notice_message(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let cleaned: String = raw
        .chars()
        .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_MESSAGE_LEN)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// 对比「目标对端设备版本」相对「本机参考版本」的一致性状态。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VersionCompareStatus {
    UpToDate,
    Behind,
    Ahead,
    ChannelMismatch,
    UnsupportedLegacy,
    Offline,
    Unknown,
}

/// 比较对端版本与参考版本：
/// - `Behind`：同渠道且对端 `<` 参考版本（需推送更新）
/// - `UpToDate`：同渠道且对端 `==` 参考版本
/// - `Ahead`：同渠道且对端 `>` 参考版本（严禁降级）
/// - `ChannelMismatch`：双方渠道不一致（`stable` vs `canary`）
pub fn compare_peer_version(
    reference_version: &str,
    reference_channel: &str,
    peer_version: &str,
    peer_channel: &str,
) -> VersionCompareStatus {
    let Some(ref_ch) = normalize_channel(reference_channel) else {
        return VersionCompareStatus::Unknown;
    };
    let Some(peer_ch) = normalize_channel(peer_channel) else {
        return VersionCompareStatus::Unknown;
    };
    if ref_ch != peer_ch {
        return VersionCompareStatus::ChannelMismatch;
    }
    let Ok(ref_sv) = SemVer::parse(reference_version) else {
        return VersionCompareStatus::Unknown;
    };
    let Ok(peer_sv) = SemVer::parse(peer_version) else {
        return VersionCompareStatus::Unknown;
    };
    match peer_sv.cmp(&ref_sv) {
        std::cmp::Ordering::Less => VersionCompareStatus::Behind,
        std::cmp::Ordering::Equal => VersionCompareStatus::UpToDate,
        std::cmp::Ordering::Greater => VersionCompareStatus::Ahead,
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateNoticePolicy {
    /// 收到已配对／受信主控或锚点机的同通道新版指令时，自动向官方签名通道拉取更新并重启（默认）
    #[default]
    AutoApply,
    /// 仅弹窗／灵动岛提醒，由本机人工确认点击更新
    Notify,
    /// 静默忽略所有远端版本更新提醒与自动更新指令
    Ignore,
}

impl std::str::FromStr for UpdateNoticePolicy {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto_apply" | "auto-apply" | "auto" | "apply" => Ok(Self::AutoApply),
            "notify" | "prompt" | "manual" | "accept" | "allow" | "on" => Ok(Self::Notify),
            "ignore" | "deny" | "off" => Ok(Self::Ignore),
            other => bail!("未知更新通知接收策略：{other}（可选：auto-apply, notify, ignore）"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerVersionInfo {
    pub version: String,
    pub channel: String,
    pub platform: String,
    pub arch: String,
    pub mode: String,
    #[serde(default)]
    pub portable: bool,
    #[serde(default = "default_proto_version")]
    pub proto_version: u32,
    #[serde(default)]
    pub update_policy: UpdateNoticePolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_role: Option<String>,
}

fn default_proto_version() -> u32 {
    crate::PROTO_VERSION
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionUpdateNotice {
    pub notice_id: String,
    pub sender_endpoint_id: String,
    pub sender_name: String,
    pub sender_role: String,
    pub target_version: String,
    pub target_channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub sent_at: u64,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub allow_channel_mismatch: bool,
    /// `true`: 请求从机按其策略从官方签名源自动更新并重启；`false`: 仅提醒。
    #[serde(default)]
    pub trigger_apply: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VersionUpdateAckStatus {
    UpdateStarted,
    ManualRequired,
    Notified,
    AlreadyUpToDate,
    Dismissed,
    PolicyIgnored,
    ChannelMismatch,
    RejectedNotTrusted,
    RejectedInvalid,
    RateLimited,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionUpdateAck {
    pub status: VersionUpdateAckStatus,
    pub current_version: String,
    pub current_channel: String,
    #[serde(default)]
    pub portable: bool,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl VersionUpdateAck {
    pub fn rejected_not_trusted(local: &PeerVersionInfo, detail: impl Into<String>) -> Self {
        Self {
            status: VersionUpdateAckStatus::RejectedNotTrusted,
            current_version: local.version.clone(),
            current_channel: local.channel.clone(),
            portable: local.portable,
            mode: local.mode.clone(),
            detail: Some(detail.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReceivedVersionNotice {
    pub notice: VersionUpdateNotice,
    pub received_at: u64,
    pub current_version_when_received: String,
    pub channel_mismatch: bool,
    pub release_page_url: String,
    pub cli_install_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueuedFleetNotice {
    pub notice_id: String,
    pub target_version: String,
    pub target_channel: String,
    pub sender_role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub allow_channel_mismatch: bool,
    #[serde(default)]
    pub trigger_apply: bool,
    pub created_at: u64,
    pub expires_at: u64,
    #[serde(default)]
    pub pending_endpoints: BTreeSet<String>,
    #[serde(default)]
    pub delivered_endpoints: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FleetNotifyScope {
    #[default]
    Trusted,
    AnchorPeers,
    AllKnown,
}

impl std::str::FromStr for FleetNotifyScope {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "trusted" => Ok(Self::Trusted),
            "anchor_peers" | "anchor" | "whitelist" => Ok(Self::AnchorPeers),
            "all" | "all_known" | "known" => Ok(Self::AllKnown),
            other => bail!("未知设备范围：{other}（可选：trusted, anchor-peers, all）"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetPeerVersionView {
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    pub trusted: bool,
    pub paired: bool,
    pub online: bool,
    pub in_sync_whitelist: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_policy: Option<UpdateNoticePolicy>,
    pub status: VersionCompareStatus,
    pub queued_for_delivery: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_update_hint: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NotifyDeliveryOutcome {
    UpdateStarted,
    ManualRequired,
    Notified,
    AlreadyUpToDate,
    Ahead,
    Dismissed,
    PolicyIgnored,
    ChannelMismatch,
    RejectedNotTrusted,
    RateLimited,
    UnsupportedLegacy,
    OfflineQueued,
    OfflineSkipped,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PeerNotifyDeliveryResult {
    pub endpoint_id: String,
    pub name: String,
    pub outcome: NotifyDeliveryOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionSyncStatusView {
    pub local_version: String,
    pub local_channel: String,
    pub local_mode: String,
    pub portable: bool,
    pub release_page_url: String,
    pub receive_policy: UpdateNoticePolicy,
    pub auto_notify_peers: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_announced_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_notice: Option<ReceivedVersionNotice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_fleet_notice: Option<QueuedFleetNotice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed_versions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetVersionsPayload {
    pub local: PeerVersionInfo,
    pub peers: Vec<FleetPeerVersionView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionNotifyPayload {
    pub results: Vec<PeerNotifyDeliveryResult>,
    pub status: VersionSyncStatusView,
}

/// 生成供目标设备用户执行的本地／手动升级提示指令（不通过 P2P 传递外部脚本）。
pub fn cli_update_hint_for(
    platform: &str,
    mode: Option<&str>,
    target_channel: &str,
    portable: bool,
) -> String {
    let ch = normalize_channel(target_channel).unwrap_or("stable");
    let ch_flag = if ch == "canary" { " --channel canary" } else { "" };
    let page = release_page_for_channel(ch);
    let plat = platform.to_ascii_lowercase();

    if matches!(mode, Some("daemon" | "cli")) {
        return format!(
            "p2pcli update apply{ch_flag}（旧版独立 CLI 若无 update 子命令，可前往发布页下载覆盖：{page}）"
        );
    }
    if portable {
        return format!(
            "便携版请前往发布页下载新版 portable.zip 解压覆盖（保留 data 目录与 portable 文件）：{page}"
        );
    }
    if matches!(plat.as_str(), "android" | "ios" | "harmonyos") {
        return format!("请在手机端安装包或对应应用商店渠道升级（发布页：{page}）");
    }
    format!(
        "请在对方桌面端打开「设置 → 关于 → 检查更新」（独立 CLI 可运行 `p2pcli update apply{ch_flag}`，发布页：{page}）"
    )
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedVersionSync {
    #[serde(default)]
    receive_policy: UpdateNoticePolicy,
    /// 是否由用户手动设定过接收策略；旧版默认写盘的 `notify` 在未手动定制时自动迁移为 `auto_apply`。
    #[serde(default)]
    policy_customized: bool,
    #[serde(default)]
    auto_notify_peers: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_announced_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_notice: Option<ReceivedVersionNotice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queued_fleet_notice: Option<QueuedFleetNotice>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dismissed_versions: Vec<String>,
}

#[derive(Debug, Clone)]
struct LocalRuntimeMeta {
    version: String,
    channel: String,
    platform: String,
    arch: String,
    mode: String,
    portable: bool,
}

/// 节点持有的版本同步与更新通知管理器。
pub struct VersionSyncManager {
    data_dir: PathBuf,
    meta: Mutex<LocalRuntimeMeta>,
    state: Mutex<PersistedVersionSync>,
    rate_limit: Mutex<HashMap<(String, String, bool), Instant>>,
    peer_cache: Mutex<HashMap<String, PeerVersionInfo>>,
}

impl VersionSyncManager {
    /// 打开管理器：仅在 `<data_dir>/version_sync.json` 已存在时读取，绝不在启动时主动写盘。
    pub fn open(
        data_dir: &Path,
        version: Option<String>,
        platform: &str,
        mode: &str,
        portable: bool,
    ) -> Self {
        let ver = version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(channel::BUILD_VERSION)
            .to_string();
        let ch = infer_channel(&ver).to_string();
        let state_path = data_dir.join(VERSION_SYNC_FILE_NAME);
        let mut persisted: PersistedVersionSync = match std::fs::read(&state_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => PersistedVersionSync::default(),
        };
        if !persisted.policy_customized && persisted.receive_policy == UpdateNoticePolicy::Notify {
            persisted.receive_policy = UpdateNoticePolicy::AutoApply;
        }
        let _ = Self::prune_persisted(&mut persisted, &ver, &ch);
        Self {
            data_dir: data_dir.to_path_buf(),
            meta: Mutex::new(LocalRuntimeMeta {
                version: ver,
                channel: ch,
                platform: platform.to_string(),
                arch: std::env::consts::ARCH.to_string(),
                mode: mode.to_string(),
                portable,
            }),
            state: Mutex::new(persisted),
            rate_limit: Mutex::new(HashMap::new()),
            peer_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_runtime_identity(
        &self,
        version: Option<String>,
        platform: &str,
        mode: &str,
        portable: bool,
    ) {
        let ver = version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(channel::BUILD_VERSION)
            .to_string();
        let ch = infer_channel(&ver).to_string();
        {
            let mut m = self.meta.lock().unwrap();
            m.version = ver.clone();
            m.channel = ch.clone();
            m.platform = platform.to_string();
            m.mode = mode.to_string();
            m.portable = portable;
        }
        let mut st = self.state.lock().unwrap();
        if Self::prune_persisted(&mut st, &ver, &ch) && self.data_dir.join(VERSION_SYNC_FILE_NAME).exists() {
            let _ = self.save_locked(&st);
        }
    }

    pub fn local_info(&self, sync_role: Option<String>) -> PeerVersionInfo {
        let m = self.meta.lock().unwrap();
        let policy = self.state.lock().unwrap().receive_policy;
        PeerVersionInfo {
            version: m.version.clone(),
            channel: m.channel.clone(),
            platform: m.platform.clone(),
            arch: m.arch.clone(),
            mode: m.mode.clone(),
            portable: m.portable,
            proto_version: crate::PROTO_VERSION,
            update_policy: policy,
            sync_role,
        }
    }

    pub fn status(&self) -> VersionSyncStatusView {
        let m = self.meta.lock().unwrap().clone();
        let mut st = self.state.lock().unwrap();
        if Self::prune_persisted(&mut st, &m.version, &m.channel)
            && self.data_dir.join(VERSION_SYNC_FILE_NAME).exists()
        {
            let _ = self.save_locked(&st);
        }
        VersionSyncStatusView {
            local_version: m.version,
            local_channel: m.channel.clone(),
            local_mode: m.mode,
            portable: m.portable,
            release_page_url: release_page_for_channel(&m.channel).to_string(),
            receive_policy: st.receive_policy,
            auto_notify_peers: st.auto_notify_peers,
            last_announced_version: st.last_announced_version.clone(),
            pending_notice: st.pending_notice.clone(),
            queued_fleet_notice: st.queued_fleet_notice.clone(),
            dismissed_versions: st.dismissed_versions.clone(),
        }
    }

    pub fn record_peer_info(&self, endpoint_id: &str, info: PeerVersionInfo) {
        self.peer_cache
            .lock()
            .unwrap()
            .insert(endpoint_id.to_string(), info);
    }

    pub fn cached_peer_info(&self, endpoint_id: &str) -> Option<PeerVersionInfo> {
        self.peer_cache.lock().unwrap().get(endpoint_id).cloned()
    }

    /// 接收来自已完成 iroh 认证且属于已配对／受信对端的更新通知。
    /// 调用方必须已校验 `conn.remote_id()` 已配对或受信；本函数强制覆盖 `sender_endpoint_id`。
    pub fn receive_notice(
        &self,
        remote_ep: &str,
        trusted_name: Option<&str>,
        mut notice: VersionUpdateNotice,
        is_revoked_in_sync: bool,
    ) -> (VersionUpdateAck, Option<ReceivedVersionNotice>) {
        let local = self.local_info(None);
        let ack_with = |status: VersionUpdateAckStatus, detail: Option<String>| VersionUpdateAck {
            status,
            current_version: local.version.clone(),
            current_channel: local.channel.clone(),
            portable: local.portable,
            mode: local.mode.clone(),
            detail,
        };

        if is_revoked_in_sync {
            return (
                ack_with(
                    VersionUpdateAckStatus::RejectedNotTrusted,
                    Some("发送设备已在同步安全名单中被撤销".into()),
                ),
                None,
            );
        }

        let Ok(target_sv) = SemVer::parse(&notice.target_version) else {
            return (
                ack_with(
                    VersionUpdateAckStatus::RejectedInvalid,
                    Some("目标版本号格式无效".into()),
                ),
                None,
            );
        };
        let Some(target_ch) = normalize_channel(&notice.target_channel) else {
            return (
                ack_with(
                    VersionUpdateAckStatus::RejectedInvalid,
                    Some("目标发布通道无效".into()),
                ),
                None,
            );
        };
        let inferred_ch = infer_channel(&notice.target_version);
        if target_ch != inferred_ch {
            return (
                ack_with(
                    VersionUpdateAckStatus::RejectedInvalid,
                    Some("目标版本号与通道标识不一致".into()),
                ),
                None,
            );
        }

        // 强制绑定认证公钥与已知设备显示名，绝不轻信消息体内自报身份
        notice.sender_endpoint_id = remote_ep.to_string();
        let display_sender = trusted_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&notice.sender_name);
        notice.sender_name = clean_name(display_sender);
        notice.sender_role = if notice.sender_role.eq_ignore_ascii_case("anchor") {
            "anchor".to_string()
        } else {
            "controller".to_string()
        };
        notice.target_version = target_sv.to_string();
        notice.target_channel = target_ch.to_string();
        notice.message = sanitize_notice_message(notice.message.as_deref());

        let mut st = self.state.lock().unwrap();
        let _ = Self::prune_persisted(&mut st, &local.version, &local.channel);

        if st.receive_policy == UpdateNoticePolicy::Ignore {
            return (
                ack_with(
                    VersionUpdateAckStatus::PolicyIgnored,
                    Some("接收端已关闭版本更新提醒与自动更新（policy=ignore）".into()),
                ),
                None,
            );
        }

        let channel_mismatch = local.channel != target_ch;
        if channel_mismatch && !notice.allow_channel_mismatch {
            return (
                ack_with(
                    VersionUpdateAckStatus::ChannelMismatch,
                    Some(format!(
                        "通道不一致：本机为 {} ({})，通知目标为 {} ({})",
                        local.channel, local.version, target_ch, notice.target_version
                    )),
                ),
                None,
            );
        }

        if !channel_mismatch
            && let Ok(local_sv) = SemVer::parse(&local.version)
            && target_sv <= local_sv
        {
            return (
                ack_with(
                    VersionUpdateAckStatus::AlreadyUpToDate,
                    Some(format!("本机已运行 v{}", local.version)),
                ),
                None,
            );
        }

        if !notice.force
            && st
                .dismissed_versions
                .iter()
                .any(|v| v == &notice.target_version)
        {
            return (
                ack_with(
                    VersionUpdateAckStatus::Dismissed,
                    Some(format!("接收端已忽略 v{} 的更新提醒", notice.target_version)),
                ),
                None,
            );
        }

        if !notice.force {
            let mut rl = self.rate_limit.lock().unwrap();
            let key = (
                remote_ep.to_string(),
                notice.target_version.clone(),
                notice.trigger_apply,
            );
            if let Some(last) = rl.get(&key)
                && last.elapsed().as_secs() < RATE_LIMIT_SECS
            {
                return (
                    ack_with(
                        VersionUpdateAckStatus::RateLimited,
                        Some("30 秒内已收到过相同版本指令，已防抖跳过".into()),
                    ),
                    None,
                );
            }
            rl.insert(key, Instant::now());
        }

        if notice.force {
            st.dismissed_versions.retain(|v| v != &notice.target_version);
        }

        let trigger_apply = notice.trigger_apply;
        let is_mobile_platform =
            matches!(local.platform.to_ascii_lowercase().as_str(), "android" | "ios" | "harmonyos");
        let (ack_status, ack_detail) = if trigger_apply && !channel_mismatch {
            match st.receive_policy {
                UpdateNoticePolicy::AutoApply => {
                    if local.portable {
                        (
                            VersionUpdateAckStatus::ManualRequired,
                            Some("便携版不支持覆盖自更新，请下载新版 portable.zip 手动覆盖".into()),
                        )
                    } else if is_mobile_platform {
                        (
                            VersionUpdateAckStatus::ManualRequired,
                            Some("手机端无法后台自更新，请在应用内／商店安装新版".into()),
                        )
                    } else {
                        (
                            VersionUpdateAckStatus::UpdateStarted,
                            Some(format!(
                                "已启动从官方签名通道自动更新至 v{}",
                                notice.target_version
                            )),
                        )
                    }
                }
                UpdateNoticePolicy::Notify => (
                    VersionUpdateAckStatus::ManualRequired,
                    Some("接收端当前策略为「仅弹窗提醒」（policy=notify），请在其界面确认更新".into()),
                ),
                UpdateNoticePolicy::Ignore => (
                    VersionUpdateAckStatus::PolicyIgnored,
                    Some("接收端已忽略远端更新".into()),
                ),
            }
        } else {
            (VersionUpdateAckStatus::Notified, None)
        };

        let received = ReceivedVersionNotice {
            release_page_url: release_page_for_channel(target_ch).to_string(),
            cli_install_hint: cli_update_hint_for(
                &local.platform,
                Some(&local.mode),
                target_ch,
                local.portable,
            ),
            notice,
            received_at: now_secs(),
            current_version_when_received: local.version.clone(),
            channel_mismatch,
        };
        st.pending_notice = Some(received.clone());
        let _ = self.save_locked(&st);

        (ack_with(ack_status, ack_detail), Some(received))
    }

    pub fn dismiss_pending(&self, version: Option<String>) -> Result<VersionSyncStatusView> {
        {
            let mut st = self.state.lock().unwrap();
            let target = version
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(|v| v.to_string())
                .or_else(|| {
                    st.pending_notice
                        .as_ref()
                        .map(|n| n.notice.target_version.clone())
                });
            if let Some(ver) = target {
                if !st.dismissed_versions.iter().any(|x| x == &ver) {
                    st.dismissed_versions.push(ver.clone());
                    if st.dismissed_versions.len() > MAX_DISMISSED_VERSIONS {
                        let drop_n = st.dismissed_versions.len() - MAX_DISMISSED_VERSIONS;
                        st.dismissed_versions.drain(0..drop_n);
                    }
                }
                if st
                    .pending_notice
                    .as_ref()
                    .is_some_and(|n| n.notice.target_version == ver)
                {
                    st.pending_notice = None;
                }
            } else {
                st.pending_notice = None;
            }
            self.save_locked(&st)?;
        }
        Ok(self.status())
    }

    pub fn set_receive_policy(&self, policy: UpdateNoticePolicy) -> Result<VersionSyncStatusView> {
        {
            let mut st = self.state.lock().unwrap();
            st.receive_policy = policy;
            st.policy_customized = true;
            self.save_locked(&st)?;
        }
        Ok(self.status())
    }

    pub fn set_auto_notify_peers(&self, enabled: bool) -> Result<VersionSyncStatusView> {
        {
            let mut st = self.state.lock().unwrap();
            st.auto_notify_peers = enabled;
            self.save_locked(&st)?;
        }
        Ok(self.status())
    }

    pub fn should_auto_announce_on_startup(&self) -> bool {
        let m = self.meta.lock().unwrap().clone();
        if SemVer::parse(&m.version).is_err() {
            return false;
        }
        let st = self.state.lock().unwrap();
        st.auto_notify_peers && st.last_announced_version.as_deref() != Some(m.version.as_str())
    }

    pub fn mark_last_announced_version(&self, version: &str) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        st.last_announced_version = Some(version.to_string());
        self.save_locked(&st)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_queued_fleet_notice(
        &self,
        notice_id: String,
        sender_role: String,
        message: Option<String>,
        force: bool,
        allow_channel_mismatch: bool,
        trigger_apply: bool,
        pending_endpoints: BTreeSet<String>,
        delivered_endpoints: BTreeSet<String>,
    ) -> Result<()> {
        let m = self.meta.lock().unwrap().clone();
        let now = now_secs();
        let mut st = self.state.lock().unwrap();
        if pending_endpoints.is_empty() {
            let mut dirty = Self::prune_persisted(&mut st, &m.version, &m.channel);
            if let Some(q) = st.queued_fleet_notice.as_mut()
                && q.target_version == m.version
                && q.target_channel == m.channel
            {
                for d in &delivered_endpoints {
                    if q.pending_endpoints.remove(d) {
                        q.delivered_endpoints.insert(d.clone());
                        dirty = true;
                    }
                }
                if q.pending_endpoints.is_empty() {
                    st.queued_fleet_notice = None;
                    dirty = true;
                }
            }
            if dirty && self.data_dir.join(VERSION_SYNC_FILE_NAME).exists() {
                self.save_locked(&st)?;
            }
            return Ok(());
        }
        // 同一目标版本合并排队列表；新版本覆盖旧版本排队记录
        let (merged_pending, merged_delivered) = match &st.queued_fleet_notice {
            Some(prev)
                if prev.target_version == m.version
                    && prev.target_channel == m.channel
                    && prev.expires_at > now =>
            {
                let mut p = prev.pending_endpoints.clone();
                for d in &delivered_endpoints {
                    p.remove(d);
                }
                p.extend(pending_endpoints);
                let mut d = prev.delivered_endpoints.clone();
                d.extend(delivered_endpoints);
                for x in &p {
                    d.remove(x);
                }
                (p, d)
            }
            _ => (pending_endpoints, delivered_endpoints),
        };
        st.queued_fleet_notice = Some(QueuedFleetNotice {
            notice_id,
            target_version: m.version,
            target_channel: m.channel,
            sender_role,
            message,
            force,
            allow_channel_mismatch,
            trigger_apply,
            created_at: now,
            expires_at: now.saturating_add(OFFLINE_NOTICE_TTL_SECS),
            pending_endpoints: merged_pending,
            delivered_endpoints: merged_delivered,
        });
        self.save_locked(&st)
    }

    pub fn take_due_offline_notice_for(&self, endpoint_id: &str) -> Option<QueuedFleetNotice> {
        let m = self.meta.lock().unwrap().clone();
        let mut st = self.state.lock().unwrap();
        if Self::prune_persisted(&mut st, &m.version, &m.channel)
            && self.data_dir.join(VERSION_SYNC_FILE_NAME).exists()
        {
            let _ = self.save_locked(&st);
        }
        let q = st.queued_fleet_notice.as_ref()?;
        if q.pending_endpoints.contains(endpoint_id) {
            Some(q.clone())
        } else {
            None
        }
    }

    pub fn mark_queued_delivered(&self, endpoint_id: &str, remove_only: bool) {
        let mut st = self.state.lock().unwrap();
        let Some(q) = st.queued_fleet_notice.as_mut() else {
            return;
        };
        let removed = q.pending_endpoints.remove(endpoint_id);
        if !remove_only && removed {
            q.delivered_endpoints.insert(endpoint_id.to_string());
        }
        if q.pending_endpoints.is_empty() {
            st.queued_fleet_notice = None;
        }
        if removed || st.queued_fleet_notice.is_none() {
            let _ = self.save_locked(&st);
        }
    }

    pub fn queued_endpoint_set(&self) -> BTreeSet<String> {
        let m = self.meta.lock().unwrap().clone();
        let mut st = self.state.lock().unwrap();
        if Self::prune_persisted(&mut st, &m.version, &m.channel)
            && self.data_dir.join(VERSION_SYNC_FILE_NAME).exists()
        {
            let _ = self.save_locked(&st);
        }
        st.queued_fleet_notice
            .as_ref()
            .map(|q| q.pending_endpoints.clone())
            .unwrap_or_default()
    }

    fn prune_persisted(
        st: &mut PersistedVersionSync,
        local_version: &str,
        local_channel: &str,
    ) -> bool {
        let mut changed = false;
        let now = now_secs();
        if let Some(pending) = &st.pending_notice
            && !pending.channel_mismatch
            && compare_peer_version(
                &pending.notice.target_version,
                &pending.notice.target_channel,
                local_version,
                local_channel,
            ) != VersionCompareStatus::Behind
        {
            st.pending_notice = None;
            changed = true;
        }
        if let Some(q) = &st.queued_fleet_notice
            && (q.expires_at <= now
                || q.pending_endpoints.is_empty()
                || q.target_version != local_version
                || q.target_channel != local_channel)
        {
            st.queued_fleet_notice = None;
            changed = true;
        }
        changed
    }

    fn save_locked(&self, st: &PersistedVersionSync) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(st)?;
        write_private(&self.data_dir.join(VERSION_SYNC_FILE_NAME), &bytes)
    }
}

/// 供无守护进程运行时的 `p2pcli daemon status` 等快速读取待处理通知（只读，不写盘）。
pub fn read_pending_notice_from_disk(
    data_dir: &Path,
    local_version: &str,
    local_channel: &str,
) -> Option<ReceivedVersionNotice> {
    let bytes = std::fs::read(data_dir.join(VERSION_SYNC_FILE_NAME)).ok()?;
    let mut persisted: PersistedVersionSync = serde_json::from_slice(&bytes).ok()?;
    let _ = VersionSyncManager::prune_persisted(&mut persisted, local_version, local_channel);
    persisted.pending_notice
}

#[cfg(feature = "host")]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteReleaseInfo {
    pub version: String,
    pub channel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    pub manifest_url: String,
    pub release_page_url: String,
    pub update_available: bool,
    pub current_version: String,
}

#[cfg(feature = "host")]
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CliSelfUpdateResult {
    pub updated: bool,
    pub from_version: String,
    pub to_version: String,
    pub channel: String,
    pub binary_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub restart_daemon_hint: bool,
}

#[cfg(feature = "host")]
fn build_http_client(http_proxy: Option<&str>, timeout_secs: u64) -> Result<reqwest::Client> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .user_agent(format!("p2pcli/{}", channel::BUILD_VERSION));
    if let Some(proxy) = http_proxy.map(str::trim).filter(|s| !s.is_empty()) {
        builder = builder.proxy(reqwest::Proxy::all(proxy).context("HTTP 代理地址无效")?);
    }
    builder.build().context("初始化 HTTP 客户端失败")
}

#[cfg(feature = "host")]
fn apply_mirror_prefix(mirror: Option<&str>, raw_url: &str) -> String {
    match mirror.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prefix) => format!("{}/{}", prefix.trim_end_matches('/'), raw_url),
        None => raw_url.to_string(),
    }
}

#[cfg(feature = "host")]
#[derive(Deserialize)]
struct ManifestJson {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    pub_date: Option<String>,
}

/// 查询官方 GitHub Release 清单（`latest.json`）是否有可用新版。
#[cfg(feature = "host")]
pub async fn check_remote_release(
    current_version: &str,
    channel_override: Option<&str>,
    mirror: Option<&str>,
    http_proxy: Option<&str>,
) -> Result<RemoteReleaseInfo> {
    check_remote_release_with_url(current_version, channel_override, mirror, http_proxy, None).await
}

/// 同 [`check_remote_release`]，额外支持显式传入 `manifest_url_override`（无需修改进程环境变量，便于测试隔离）。
#[cfg(feature = "host")]
pub async fn check_remote_release_with_url(
    current_version: &str,
    channel_override: Option<&str>,
    mirror: Option<&str>,
    http_proxy: Option<&str>,
    manifest_url_override: Option<&str>,
) -> Result<RemoteReleaseInfo> {
    let target_ch = channel_override
        .and_then(normalize_channel)
        .unwrap_or_else(|| infer_channel(current_version));
    let manifest_raw = manifest_url_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("P2PCLI_UPDATE_MANIFEST_URL")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            let rel_ch = if target_ch == "canary" {
                ReleaseChannel::Canary
            } else {
                ReleaseChannel::Stable
            };
            apply_mirror_prefix(mirror, channel::updater_endpoint_url(rel_ch))
        });

    let client = build_http_client(http_proxy, 20)?;
    let resp = client
        .get(&manifest_raw)
        .send()
        .await
        .with_context(|| format!("拉取更新清单失败：{manifest_raw}"))?;
    if !resp.status().is_success() {
        bail!("更新清单返回错误状态 {}（{}）", resp.status(), manifest_raw);
    }
    let text = resp.text().await.context("读取更新清单正文失败")?;
    let parsed: ManifestJson =
        serde_json::from_str(&text).context("解析更新清单 latest.json 失败")?;
    let remote_ver = SemVer::parse(&parsed.version)?.to_string();
    let remote_ch = infer_channel(&remote_ver).to_string();
    let cmp = compare_peer_version(&remote_ver, &remote_ch, current_version, target_ch);
    let update_available = cmp == VersionCompareStatus::Behind;

    Ok(RemoteReleaseInfo {
        version: remote_ver,
        channel: remote_ch.clone(),
        notes: parsed.notes.filter(|s| !s.trim().is_empty()),
        pub_date: parsed.pub_date.filter(|s| !s.trim().is_empty()),
        manifest_url: manifest_raw,
        release_page_url: release_page_for_channel(&remote_ch).to_string(),
        update_available,
        current_version: current_version.to_string(),
    })
}

/// 返回当前运行环境对应的独立 CLI 发布包三元组。
#[cfg(feature = "host")]
pub fn current_cli_target_triple() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Ok("aarch64-pc-windows-msvc"),
        ("windows", "x86") => Ok("i686-pc-windows-msvc"),
        (os, arch) => bail!("当前系统架构暂不支持独立 CLI 自更新：{os}/{arch}"),
    }
}

#[cfg(feature = "host")]
fn ensure_standalone_cli_binary(exe: &Path) -> Result<()> {
    let lossy = exe.to_string_lossy().to_ascii_lowercase();
    if lossy.contains(".app/contents/macos") || lossy.contains(".app\\contents\\macos") {
        bail!("当前运行的是 macOS 桌面应用内建的 p2pcli，请在「P2PCLI → 设置 → 关于」点击更新整包，避免破坏代码签名");
    }
    if let Some(parent) = exe.parent() {
        let has_desktop_sibling = parent.join("p2pcli-app").exists()
            || parent.join("p2pcli-app.exe").exists()
            || parent.join("portable").exists();
        if has_desktop_sibling {
            bail!("当前运行的是桌面安装包／便携版自带的 p2pcli 组件，请通过桌面端更新（或下载新版 portable.zip 覆盖），避免与主程序版本分裂");
        }
    }
    Ok(())
}

#[cfg(feature = "host")]
fn parse_sha256sums_entry(sums_text: &str, filename: &str) -> Result<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hash) = parts.next() else { continue };
        let Some(rest) = parts.next() else { continue };
        let candidate = rest.trim().trim_start_matches('*');
        if candidate == filename
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(hash.to_ascii_lowercase());
        }
    }
    bail!("SHA256SUMS 中未找到 {filename} 的校验记录，已中止更新");
}

#[cfg(feature = "host")]
fn extract_cli_from_archive(
    archive_bytes: &[u8],
    is_zip: bool,
    bin_name: &str,
    dest_tmp: &Path,
) -> Result<()> {
    use std::ffi::OsStr;
    use std::io::Read;

    let want = OsStr::new(bin_name);
    if is_zip {
        let cursor = std::io::Cursor::new(archive_bytes);
        let mut archive = zip::ZipArchive::new(cursor).context("解析 CLI zip 压缩包失败")?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if !entry.is_file() {
                continue;
            }
            let Some(name) = entry.mangled_name().file_name().map(|s| s.to_os_string()) else {
                continue;
            };
            if name == want {
                let mut out = std::fs::File::create(dest_tmp)?;
                std::io::copy(&mut entry, &mut out)?;
                return Ok(());
            }
        }
    } else {
        let cursor = std::io::Cursor::new(archive_bytes);
        let gz = flate2::read::GzDecoder::new(cursor);
        let mut archive = tar::Archive::new(gz);
        for item in archive.entries().context("解析 CLI tar.gz 压缩包失败")? {
            let mut entry = item?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let path = entry.path()?.into_owned();
            if path.file_name() == Some(want) {
                let mut buf = Vec::new();
                entry.read_to_end(&mut buf)?;
                std::fs::write(dest_tmp, &buf)?;
                return Ok(());
            }
        }
    }
    bail!("压缩包内未找到可执行文件 {bin_name}")
}

/// 独立纯命令行版 `p2pcli` 自更新（严格验证官方 Release `SHA256SUMS` 并拒绝覆盖桌面内建 sidecar）。
#[cfg(feature = "host")]
pub async fn apply_cli_self_update(
    current_version: &str,
    target_version: Option<&str>,
    channel_override: Option<&str>,
    mirror: Option<&str>,
    http_proxy: Option<&str>,
    current_exe_override: Option<&Path>,
    daemon_running: bool,
) -> Result<CliSelfUpdateResult> {
    apply_cli_self_update_with_base(
        current_version,
        target_version,
        channel_override,
        mirror,
        http_proxy,
        current_exe_override,
        daemon_running,
        None,
        None,
    )
    .await
}

/// 同 [`apply_cli_self_update`]，额外支持显式传入 `manifest_url_override` 与 `base_url_override`。
#[cfg(feature = "host")]
#[allow(clippy::too_many_arguments)]
pub async fn apply_cli_self_update_with_base(
    current_version: &str,
    target_version: Option<&str>,
    channel_override: Option<&str>,
    mirror: Option<&str>,
    http_proxy: Option<&str>,
    current_exe_override: Option<&Path>,
    daemon_running: bool,
    manifest_url_override: Option<&str>,
    base_url_override: Option<&str>,
) -> Result<CliSelfUpdateResult> {
    use sha2::{Digest, Sha256};

    let exe_path = match current_exe_override {
        Some(p) => p.to_path_buf(),
        None => std::env::current_exe().context("无法获取当前 p2pcli 可执行文件路径")?,
    };
    ensure_standalone_cli_binary(&exe_path)?;

    let local_ch = channel_override
        .and_then(normalize_channel)
        .unwrap_or_else(|| infer_channel(current_version));

    let resolved_ver = match target_version.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => {
            let stripped = v.strip_prefix("canary-v").or_else(|| v.strip_prefix('v')).unwrap_or(v);
            SemVer::parse(stripped)?.to_string()
        }
        None => {
            let info = check_remote_release_with_url(
                current_version,
                Some(local_ch),
                mirror,
                http_proxy,
                manifest_url_override,
            )
            .await?;
            if !info.update_available {
                return Ok(CliSelfUpdateResult {
                    updated: false,
                    from_version: current_version.to_string(),
                    to_version: info.version,
                    channel: info.channel,
                    binary_path: exe_path.display().to_string(),
                    sha256: None,
                    restart_daemon_hint: false,
                });
            }
            info.version
        }
    };

    let target_ch = infer_channel(&resolved_ver).to_string();
    if target_ch != local_ch && channel_override.is_none() {
        bail!(
            "拒绝跨渠道更新：当前为 {local_ch} ({current_version})，目标版本为 {target_ch} ({resolved_ver})；如确需切换请显式指定 --channel {target_ch}"
        );
    }
    if target_version.is_none()
        && compare_peer_version(&resolved_ver, &target_ch, current_version, local_ch)
            != VersionCompareStatus::Behind
    {
        return Ok(CliSelfUpdateResult {
            updated: false,
            from_version: current_version.to_string(),
            to_version: resolved_ver,
            channel: target_ch,
            binary_path: exe_path.display().to_string(),
            sha256: None,
            restart_daemon_hint: false,
        });
    }
    if let Ok(local_sv) = SemVer::parse(current_version)
        && let Ok(target_sv) = SemVer::parse(&resolved_ver)
        && target_sv < local_sv
    {
        bail!("拒绝降级：当前版本 v{current_version} 高于目标版本 v{resolved_ver}");
    }

    let triple = current_cli_target_triple()?;
    let is_zip = triple.contains("windows");
    let ext = if is_zip { "zip" } else { "tar.gz" };
    let archive_name = format!("p2pcli-cli_{resolved_ver}_{triple}.{ext}");
    let tag = if target_ch == "canary" {
        format!("canary-v{resolved_ver}")
    } else {
        format!("v{resolved_ver}")
    };

    let base_url = base_url_override
        .map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("P2PCLI_UPDATE_BASE_URL")
                .ok()
                .map(|s| s.trim().trim_end_matches('/').to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            apply_mirror_prefix(
                mirror,
                &format!("https://github.com/ILoveBingLu/P2PCLI/releases/download/{tag}"),
            )
        });

    let client = build_http_client(http_proxy, 180)?;
    let sums_url = format!("{base_url}/SHA256SUMS");
    let sums_resp = client
        .get(&sums_url)
        .send()
        .await
        .with_context(|| format!("下载 SHA256SUMS 失败：{sums_url}"))?;
    if !sums_resp.status().is_success() {
        bail!("下载 SHA256SUMS 返回错误状态 {}（{}）", sums_resp.status(), sums_url);
    }
    let sums_text = sums_resp.text().await.context("读取 SHA256SUMS 失败")?;
    let expected_sha = parse_sha256sums_entry(&sums_text, &archive_name)?;

    let archive_url = format!("{base_url}/{archive_name}");
    let arc_resp = client
        .get(&archive_url)
        .send()
        .await
        .with_context(|| format!("下载更新包失败：{archive_url}"))?;
    if !arc_resp.status().is_success() {
        bail!("下载更新包返回错误状态 {}（{}）", arc_resp.status(), archive_url);
    }
    let archive_bytes = arc_resp.bytes().await.context("读取更新包内容失败")?;

    let mut hasher = Sha256::new();
    hasher.update(&archive_bytes);
    let actual_sha = hex::encode(hasher.finalize());
    if actual_sha != expected_sha {
        bail!("SHA-256 校验失败（{archive_name}）：期望 {expected_sha}，实际 {actual_sha}");
    }

    let parent = exe_path
        .parent()
        .ok_or_else(|| anyhow!("无法确定目标目录：{}", exe_path.display()))?;
    std::fs::create_dir_all(parent)?;
    let tmp_path = parent.join(format!(".p2pcli.update.tmp.{}", std::process::id()));
    let bin_name = if cfg!(windows) { "p2pcli.exe" } else { "p2pcli" };
    if let Err(e) = extract_cli_from_archive(&archive_bytes, is_zip, bin_name, &tmp_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755))?;
    }

    #[cfg(windows)]
    {
        if exe_path.exists() {
            let old_backup = exe_path.with_extension("exe.old");
            let _ = std::fs::remove_file(&old_backup);
            std::fs::rename(&exe_path, &old_backup)
                .with_context(|| format!("备份旧版 p2pcli.exe 失败：{}", exe_path.display()))?;
        }
    }
    if let Err(e) = std::fs::rename(&tmp_path, &exe_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e).with_context(|| format!("替换二进制失败：{}", exe_path.display()));
    }

    Ok(CliSelfUpdateResult {
        updated: true,
        from_version: current_version.to_string(),
        to_version: resolved_ver,
        channel: target_ch,
        binary_path: exe_path.display().to_string(),
        sha256: Some(actual_sha),
        restart_daemon_hint: daemon_running,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "p2pcli-vsync-{tag}-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn semver_and_canary_ordering_match_release_rules() {
        let a = SemVer::parse("0.1.41-canary.9.alice").unwrap();
        let b = SemVer::parse("0.1.41-canary.10.bob").unwrap();
        let c = SemVer::parse("0.1.41-canary.99.z").unwrap();
        let d = SemVer::parse("0.1.41-canary.100.a").unwrap();
        let stable = SemVer::parse("0.1.41").unwrap();
        assert!(a < b);
        assert!(b < c);
        assert!(c < d);
        assert!(d < stable);
        assert_eq!(
            compare_peer_version("0.1.41-canary.10.bob", "canary", "0.1.41-canary.9.alice", "canary"),
            VersionCompareStatus::Behind
        );
        assert_eq!(
            compare_peer_version("0.1.41-canary.10.bob", "canary", "0.1.41", "stable"),
            VersionCompareStatus::ChannelMismatch
        );
        assert!(SemVer::parse("0.1.41/evil").is_err());
        assert!(SemVer::parse("0.1.041").is_err());
        assert!(SemVer::parse("0.1.41-canary.07").is_err());
    }

    #[test]
    fn manager_does_not_touch_disk_until_mutated() {
        let dir = temp_dir("lazy");
        let mgr = VersionSyncManager::open(
            &dir,
            Some("0.1.41-canary.20.hanshou101".into()),
            "macos",
            "gui",
            false,
        );
        assert!(!dir.join(VERSION_SYNC_FILE_NAME).exists());
        let st = mgr.status();
        assert_eq!(st.local_channel, "canary");
        assert!(!dir.join(VERSION_SYNC_FILE_NAME).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn receive_notice_enforces_trust_channel_downgrade_policy_and_rate_limit() {
        let dir = temp_dir("receive");
        let mgr = VersionSyncManager::open(
            &dir,
            Some("0.1.41-canary.20.hanshou101".into()),
            "linux",
            "daemon",
            false,
        );

        let make_notice = |ver: &str, ch: &str, force: bool| VersionUpdateNotice {
            notice_id: "n-1".into(),
            sender_endpoint_id: "spoofed".into(),
            sender_name: "AnchorMac\x07".into(),
            sender_role: "anchor".into(),
            target_version: ver.into(),
            target_channel: ch.into(),
            message: Some("请更新到最新 Canary\n测试".into()),
            sent_at: now_secs(),
            force,
            allow_channel_mismatch: false,
            trigger_apply: false,
        };

        // 1. 跨渠道拒绝
        let (ack, rec) = mgr.receive_notice("real-ep-1", Some("我的主力Mac"), make_notice("0.1.42", "stable", false), false);
        assert_eq!(ack.status, VersionUpdateAckStatus::ChannelMismatch);
        assert!(rec.is_none());

        // 2. 不得降级
        let (ack, rec) = mgr.receive_notice("real-ep-1", Some("我的主力Mac"), make_notice("0.1.41-canary.18.hanshou101", "canary", false), false);
        assert_eq!(ack.status, VersionUpdateAckStatus::AlreadyUpToDate);
        assert!(rec.is_none());

        // 3. 合法升级通知：强制覆盖 sender_endpoint_id 并写入持久化
        let (ack, rec) = mgr.receive_notice("real-ep-1", Some("我的主力Mac"), make_notice("0.1.41-canary.25.hanshou101", "canary", false), false);
        assert_eq!(ack.status, VersionUpdateAckStatus::Notified);
        let rec = rec.unwrap();
        assert_eq!(rec.notice.sender_endpoint_id, "real-ep-1");
        assert_eq!(rec.notice.sender_name, "我的主力Mac");
        assert!(dir.join(VERSION_SYNC_FILE_NAME).exists());

        // 4. 30 秒内同版本重复推送触发防抖限流
        let (ack, _) = mgr.receive_notice("real-ep-1", Some("我的主力Mac"), make_notice("0.1.41-canary.25.hanshou101", "canary", false), false);
        assert_eq!(ack.status, VersionUpdateAckStatus::RateLimited);

        // 5. 忽略后不重复打扰，除非带 force
        mgr.dismiss_pending(None).unwrap();
        let (ack, _) = mgr.receive_notice("real-ep-2", Some("备用机"), make_notice("0.1.41-canary.25.hanshou101", "canary", false), false);
        assert_eq!(ack.status, VersionUpdateAckStatus::Dismissed);
        let (ack, rec) = mgr.receive_notice("real-ep-2", Some("备用机"), make_notice("0.1.41-canary.25.hanshou101", "canary", true), false);
        assert_eq!(ack.status, VersionUpdateAckStatus::Notified);
        assert!(rec.is_some());

        // 6. 策略改为 ignore 后拒绝
        mgr.set_receive_policy(UpdateNoticePolicy::Ignore).unwrap();
        let (ack, _) = mgr.receive_notice("real-ep-2", Some("备用机"), make_notice("0.1.41-canary.26.hanshou101", "canary", true), false);
        assert_eq!(ack.status, VersionUpdateAckStatus::PolicyIgnored);

        // 7. 已被 external_sync 撤销的设备直接拒绝
        let (ack, _) = mgr.receive_notice("real-ep-2", Some("备用机"), make_notice("0.1.41-canary.26.hanshou101", "canary", true), true);
        assert_eq!(ack.status, VersionUpdateAckStatus::RejectedNotTrusted);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "host")]
    #[test]
    fn standalone_cli_guard_rejects_gui_sidecar_paths() {
        assert!(ensure_standalone_cli_binary(Path::new("/Applications/P2PCLI Canary.app/Contents/MacOS/p2pcli")).is_err());
        let dir = temp_dir("portable-guard");
        std::fs::write(dir.join("portable"), b"").unwrap();
        assert!(ensure_standalone_cli_binary(&dir.join("p2pcli")).is_err());
        let _ = std::fs::remove_dir_all(&dir);

        let clean = temp_dir("standalone-ok");
        assert!(ensure_standalone_cli_binary(&clean.join("p2pcli")).is_ok());
        let _ = std::fs::remove_dir_all(&clean);
    }
}
