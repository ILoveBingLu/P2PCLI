//! 手机端的中继：自己加的中继列表（导入口令、扫码、开关、删除）、连过的设备共享来的中继、测速。
//! 不做一键部署（那是电脑上的事）。列表存在数据目录的 mobile-relays.json，格式和桌面端的中继列表一样。

use std::path::Path;

use p2pcli_core::relay::{RelayEntry, RelayPoolConfig, build_relay_link, canonical_relay_key, extract_relay_link, official_relay_urls, parse_relay_link};
use tracing::info;

use crate::{P2p, P2pError, settings};

/// 一个中继
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MobileRelay {
    pub id: String,
    pub name: String,
    pub url: String,
    pub token: Option<String>,
    pub tls_fingerprint: Option<String>,
    pub enabled: bool,
    /// 走这个中继时允许远程画面
    pub allow_screen: bool,
    pub max_screen_mbps: Option<u32>,
    pub quic_port: Option<u16>,
}

impl From<RelayEntry> for MobileRelay {
    fn from(e: RelayEntry) -> Self {
        Self {
            id: e.id,
            name: e.name,
            url: e.url,
            token: e.token,
            tls_fingerprint: e.tls_fingerprint,
            enabled: e.enabled,
            allow_screen: e.allow_screen,
            max_screen_mbps: e.max_screen_mbps,
            quic_port: e.quic_port,
        }
    }
}

impl From<MobileRelay> for RelayEntry {
    fn from(r: MobileRelay) -> Self {
        RelayEntry {
            id: r.id,
            name: r.name,
            url: r.url,
            token: r.token,
            tls_fingerprint: r.tls_fingerprint,
            enabled: r.enabled,
            allow_screen: r.allow_screen,
            max_screen_mbps: r.max_screen_mbps,
            quic_port: r.quic_port,
        }
        .normalized()
    }
}

/// 连过的设备共享来的中继
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MobileSharedRelay {
    pub relay: MobileRelay,
    /// 共享它的设备名字
    pub from_name: String,
}

/// 中继页要显示的全部
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MobileRelayPool {
    /// 自己的中继都连不上时用官方公共中继保底（只走终端，不走远程画面）
    pub include_official: bool,
    pub entries: Vec<MobileRelay>,
    pub shared: Vec<MobileSharedRelay>,
    /// 官方公共中继有几个
    pub official_count: u32,
}

/// 测一个中继的结果
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct MobileRelayProbe {
    pub url: String,
    pub online: bool,
    pub rtt_ms: Option<u64>,
    /// 口令对不对；没带口令时是空
    pub auth_ok: Option<bool>,
    pub error: Option<String>,
}

/// 解析中继口令（p2pcli://relay?...，扫码、粘贴的一段话里能找出来就行）；不是中继口令时报错
#[uniffi::export]
pub fn parse_relay_link_text(text: String) -> Result<MobileRelay, P2pError> {
    let link = extract_relay_link(&text).ok_or_else(|| P2pError::failed("这不是中继口令（应以 p2pcli://relay 开头）"))?;
    parse_relay_link(link).map(Into::into).map_err(P2pError::from_anyhow)
}

/// 扫码、粘贴时先认一下是不是中继口令（不报错，只回是或不是）
#[uniffi::export]
pub fn is_relay_link(text: String) -> bool {
    extract_relay_link(&text).is_some()
}

/// 把一个中继做成分享口令（发给朋友、做二维码）
#[uniffi::export]
pub fn relay_share_link(relay: MobileRelay) -> Result<String, P2pError> {
    build_relay_link(&relay.into()).map_err(P2pError::from_anyhow)
}

#[uniffi::export]
impl P2p {
    /// 中继页：自己的列表、共享来的、官方中继开没开
    pub fn relay_pool(&self) -> MobileRelayPool {
        let node = self.node();
        let pool = node.relay_pool();
        MobileRelayPool {
            include_official: pool.include_official,
            entries: pool.entries.into_iter().map(Into::into).collect(),
            shared: node
                .shared_relays()
                .into_iter()
                .map(|s| MobileSharedRelay { relay: s.entry.into(), from_name: s.from_name })
                .collect(),
            official_count: official_relay_urls().len() as u32,
        }
    }

    /// 保存自己的中继列表并马上生效。改了会换一套网络，已有的连接会断开（对方电脑上的会话还在）
    pub async fn save_relay_pool(&self, include_official: bool, entries: Vec<MobileRelay>) -> Result<(), P2pError> {
        let current = self.node().relay_pool();
        let pool = RelayPoolConfig {
            include_official,
            entries: entries.into_iter().map(Into::into).collect(),
            // 按设备指定的中继手机上没有界面改，原样留着
            device_preferred: current.device_preferred,
        };
        self.apply_relays(pool).await
    }

    /// 导入一个中继口令（扫码、粘贴）：同一个地址已经有了就更新口令，没有就加上。返回导入的中继
    pub async fn import_relay_link(&self, text: String) -> Result<MobileRelay, P2pError> {
        let relay = parse_relay_link_text(text)?;
        let entry: RelayEntry = relay.clone().into();
        let mut pool = self.node().relay_pool();
        let key = canonical_relay_key(&entry.url);
        match pool.entries.iter_mut().find(|e| key.is_some() && canonical_relay_key(&e.url) == key) {
            Some(existing) => *existing = RelayEntry { id: existing.id.clone(), enabled: true, ..entry.clone() },
            None => pool.entries.push(entry.clone()),
        }
        self.apply_relays(pool).await?;
        info!(url = %entry.url, "导入了中继");
        Ok(entry.into())
    }

    /// 测一遍自己的和共享来的中继：在不在线、延迟、口令对不对
    pub async fn probe_relays(&self) -> Vec<MobileRelayProbe> {
        let node = self.node();
        let mut pool = node.network_pool();
        pool.include_official = false;
        self.run(async move {
            Ok(node
                .probe_relays(Some(&pool))
                .await
                .into_iter()
                .filter(|p| !p.official)
                .map(|p| MobileRelayProbe { url: p.url, online: p.online, rtt_ms: p.rtt_ms, auth_ok: p.auth_ok, error: p.error })
                .collect())
        })
        .await
        .unwrap_or_default()
    }

    /// 不用某个共享来的中继了
    pub async fn remove_shared_relay(&self, url: String) -> bool {
        let node = self.node();
        self.run(async move { Ok(node.remove_shared_relay(&url).await) }).await.unwrap_or(false)
    }
}

impl P2p {
    /// 存中继列表、换上新的网络配置
    async fn apply_relays(&self, pool: RelayPoolConfig) -> Result<(), P2pError> {
        pool.validate().map_err(P2pError::from_anyhow)?;
        let data_dir = self.base.data_dir.clone();
        let saved = settings::load(&data_dir);
        let cfg = settings::apply(&self.base, &saved, Some(&pool));
        let store_pool = pool.clone();
        self.swap_config(cfg, move || store_relays(&data_dir, &store_pool)).await
    }
}

const FILE: &str = "mobile-relays.json";

/// 自己的中继列表；没存过时，老版本在设置里填的那一串中继地址转成列表（那时不带官方保底）
pub(crate) fn load_relays(data_dir: &Path, legacy: &settings::MobileSettings) -> Option<RelayPoolConfig> {
    if let Ok(bytes) = std::fs::read(data_dir.join(FILE))
        && let Ok(pool) = serde_json::from_slice::<RelayPoolConfig>(&bytes)
    {
        return Some(pool);
    }
    let legacy = legacy.relay.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    RelayPoolConfig::from_legacy_str(legacy).ok()
}

pub(crate) fn store_relays(data_dir: &Path, pool: &RelayPoolConfig) -> anyhow::Result<()> {
    p2pcli_core::store::write_private(&data_dir.join(FILE), &serde_json::to_vec_pretty(pool)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_relay_link_from_pasted_text() {
        let r = parse_relay_link_text("快用这个：p2pcli://relay?url=https%3A%2F%2Fzjlink.p2pcli.cn&token=rly_x&name=zjlink&screen=1&quic_port=7842 谢谢".into()).unwrap();
        assert!(r.url.starts_with("https://zjlink.p2pcli.cn"));
        assert_eq!(r.token.as_deref(), Some("rly_x"));
        assert!(r.allow_screen);
        assert!(is_relay_link("p2pcli://relay?url=https%3A%2F%2Fa.example.com".into()));
        assert!(!is_relay_link("p2pcli://pair?code=123456789".into()));
        assert!(parse_relay_link_text("hello".into()).is_err());
        let link = relay_share_link(r.clone()).unwrap();
        assert_eq!(parse_relay_link_text(link).unwrap().url, r.url);
    }

    #[test]
    fn legacy_relay_string_migrates() {
        let dir = std::env::temp_dir().join(format!("p2pcli-mobile-relays-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = settings::MobileSettings { relay: Some("https://a.example.com, https://b.example.com".into()), ..Default::default() };
        let pool = load_relays(&dir, &legacy).unwrap();
        assert_eq!(pool.entries.len(), 2);
        // 和桌面端迁移一样：留着官方中继保底
        assert!(pool.include_official);
        assert!(load_relays(&dir, &settings::MobileSettings::default()).is_none());
        store_relays(&dir, &RelayPoolConfig::default()).unwrap();
        assert!(load_relays(&dir, &legacy).unwrap().include_official);
        let _ = std::fs::remove_dir_all(dir);
    }
}
