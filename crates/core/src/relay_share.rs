//! 连接过的设备之间自动共享自建中继。
//!
//! 为什么要：中继要口令时，没有口令的设备连不进去。对方的主中继换成了这种私人中继、两边又都在 NAT 后面打不通时，
//! 连接就建不起来（配对、信任只认公钥，从来不用重新输配对码，但路不通）。所以连接过的设备之间互相把自己的中继
//! （地址 + 口令）交给对方，对方就能经这个中继找到自己。
//!
//! 什么时候换：
//! - 每次连上一台设备，发起连接的一方顺带换一次（[`crate::node::Node::exchange_relays`]）；
//! - 自己的中继列表改了，主动推给所有连过的设备（[`crate::node::Node::share_relays_now`]）。
//!
//! 只和「连接过」的设备换：受信任、配对过（对方同意过连本机）、本机连过的。收到的单独存在
//! `shared_relays.json`，不进用户自己的中继列表；按来源整份同步，对方删了这边也删。
//! 只共享用户自己加的中继：别人共享来的、好友借来的不再往外转。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::relay::{RelayEntry, RelayPoolConfig, canonical_relay_key, is_official_relay};

/// 一台设备最多共享多少个
pub const MAX_CARDS_PER_DEVICE: usize = 8;
/// 总共最多收多少个
const MAX_SHARED_TOTAL: usize = 32;
const FILE: &str = "shared_relays.json";

/// 别的设备共享给本机的一个中继
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedRelay {
    pub entry: RelayEntry,
    /// 共享它的设备公钥
    pub from: String,
    /// 共享它的设备名字（界面显示「来自 xx」）
    pub from_name: String,
    pub added_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileData {
    #[serde(default)]
    relays: Vec<SharedRelay>,
    /// 上次推给连过的设备时自己那份中继的签名：没变就不用一开机又推一遍
    #[serde(default, skip_serializing_if = "Option::is_none")]
    broadcast_sig: Option<String>,
}

/// 合并一次的结果：新加或改了的要加进网络，拿掉的要从网络里撤掉
#[derive(Debug, Default)]
pub struct MergeOutcome {
    pub added: Vec<RelayEntry>,
    pub removed: Vec<RelayEntry>,
}

pub struct SharedRelayStore {
    path: PathBuf,
    data: Mutex<FileData>,
}

impl SharedRelayStore {
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join(FILE);
        let data = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { path, data: Mutex::new(data) }
    }

    pub fn list(&self) -> Vec<SharedRelay> {
        self.data.lock().unwrap().relays.clone()
    }

    pub fn entries(&self) -> Vec<RelayEntry> {
        self.data.lock().unwrap().relays.iter().filter(|r| r.entry.enabled).map(|r| r.entry.clone()).collect()
    }

    fn save(&self, data: &FileData) {
        match serde_json::to_vec_pretty(data) {
            Ok(bytes) => {
                if let Err(e) = crate::store::write_private(&self.path, &bytes) {
                    warn!("存共享来的中继失败：{e:#}");
                }
            }
            Err(e) => warn!("存共享来的中继失败：{e}"),
        }
    }

    /// 用某台设备最新的那份替换它之前共享的（它删了的这边也删）。
    /// 用户自己列表里已经有的地址、官方中继都不收；同一个地址别的设备先共享过的，留着先来的
    pub fn merge(&self, from: &str, from_name: &str, cards: Vec<RelayEntry>, own: &RelayPoolConfig, now: u64) -> MergeOutcome {
        let own_keys: Vec<String> = own.entries.iter().filter_map(|e| canonical_relay_key(&e.url)).collect();
        let mut incoming: Vec<RelayEntry> = Vec::new();
        for card in cards.into_iter().take(MAX_CARDS_PER_DEVICE) {
            let Some(entry) = sanitize(card) else { continue };
            let Some(key) = canonical_relay_key(&entry.url) else { continue };
            if own_keys.contains(&key) || is_official_relay(&entry.url) {
                continue;
            }
            if incoming.iter().any(|e| canonical_relay_key(&e.url).as_deref() == Some(key.as_str())) {
                continue;
            }
            incoming.push(entry);
        }

        let mut data = self.data.lock().unwrap();
        let mut out = MergeOutcome::default();
        // 这台设备不再共享的：拿掉
        let mut kept = Vec::with_capacity(data.relays.len());
        for r in std::mem::take(&mut data.relays) {
            let key = canonical_relay_key(&r.entry.url);
            let still = r.from != from || incoming.iter().any(|e| canonical_relay_key(&e.url) == key);
            if still {
                kept.push(r);
            } else {
                out.removed.push(r.entry);
            }
        }
        data.relays = kept;
        for entry in incoming {
            let key = canonical_relay_key(&entry.url);
            let total = data.relays.len();
            match data.relays.iter_mut().find(|r| canonical_relay_key(&r.entry.url) == key) {
                Some(existing) if existing.from == from => {
                    let enabled = existing.entry.enabled;
                    let next = RelayEntry { enabled, ..entry };
                    if existing.entry != next {
                        out.added.push(next.clone());
                        existing.entry = next;
                    }
                    existing.from_name = from_name.to_string();
                }
                Some(_) => {}
                None if total < MAX_SHARED_TOTAL => {
                    out.added.push(entry.clone());
                    data.relays.push(SharedRelay { entry, from: from.to_string(), from_name: from_name.to_string(), added_at: now });
                }
                None => {}
            }
        }
        if !out.added.is_empty() || !out.removed.is_empty() {
            let snapshot = FileData { relays: data.relays.clone(), broadcast_sig: data.broadcast_sig.clone() };
            drop(data);
            self.save(&snapshot);
        }
        out
    }

    /// 用户在界面上拿掉一个共享来的中继
    pub fn remove(&self, url: &str) -> Option<SharedRelay> {
        let key = canonical_relay_key(url);
        let mut data = self.data.lock().unwrap();
        let idx = data.relays.iter().position(|r| canonical_relay_key(&r.entry.url) == key || r.entry.url == url)?;
        let removed = data.relays.remove(idx);
        let snapshot = FileData { relays: data.relays.clone(), broadcast_sig: data.broadcast_sig.clone() };
        drop(data);
        self.save(&snapshot);
        Some(removed)
    }

    /// 自己那份中继和上次推出去的不一样（记下新的签名）
    pub fn take_broadcast_change(&self, sig: &str) -> bool {
        let mut data = self.data.lock().unwrap();
        if data.broadcast_sig.as_deref() == Some(sig) {
            return false;
        }
        data.broadcast_sig = Some(sig.to_string());
        let snapshot = FileData { relays: data.relays.clone(), broadcast_sig: data.broadcast_sig.clone() };
        drop(data);
        self.save(&snapshot);
        true
    }
}

/// 只收能用的：http(s) 地址，去掉对方本地的编号和开关，按本机的规则规范化
fn sanitize(card: RelayEntry) -> Option<RelayEntry> {
    let url = card.url.trim();
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.len() > 512 {
        return None;
    }
    let name = card.name.chars().take(64).collect::<String>();
    let token = card.token.filter(|t| t.len() <= 512);
    let entry = RelayEntry {
        id: String::new(),
        name,
        url: url.to_string(),
        token,
        tls_fingerprint: card.tls_fingerprint,
        enabled: true,
        allow_screen: card.allow_screen,
        max_screen_mbps: card.max_screen_mbps,
        quic_port: card.quic_port,
    }
    .normalized();
    canonical_relay_key(&entry.url)?;
    Some(entry)
}

/// 本机能共享出去的中继：用户自己加的、开着的自建中继。好友借来的不往外转：
/// 借来的口令是好友中继签给本机的（`frt1.` 开头）。用户把自己的中继指定给某台设备优先走，照样共享，
/// 不然那台设备拿不到口令、不在这个中继上，指定了也走不上
pub fn shareable_cards(pool: &RelayPoolConfig) -> Vec<RelayEntry> {
    pool.entries
        .iter()
        .filter(|e| e.enabled && !is_official_relay(&e.url))
        .filter(|e| !e.token.as_deref().is_some_and(|t| t.trim().starts_with(crate::relay::FRIEND_RELAY_TOKEN_PREFIX)))
        .take(MAX_CARDS_PER_DEVICE)
        .map(|e| RelayEntry { id: String::new(), ..e.clone() })
        .collect()
}

/// 自己那份中继的签名（地址、口令、指纹、端口、画面开关），用来判断要不要重新推
pub fn cards_signature(cards: &[RelayEntry]) -> String {
    use sha2::{Digest, Sha256};
    let mut keyed: Vec<String> = cards
        .iter()
        .map(|e| format!("{}|{:?}|{:?}|{:?}|{}|{:?}", e.url, e.token, e.tls_fingerprint, e.quic_port, e.allow_screen, e.max_screen_mbps))
        .collect();
    keyed.sort();
    let digest = Sha256::digest(keyed.join("\n").as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(url: &str, token: &str) -> RelayEntry {
        RelayEntry {
            id: String::new(),
            name: String::new(),
            url: url.into(),
            token: Some(token.into()),
            tls_fingerprint: None,
            enabled: true,
            allow_screen: true,
            max_screen_mbps: None,
            quic_port: Some(7842),
        }
        .normalized()
    }

    fn store() -> (SharedRelayStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("p2pcli-shared-relays-{}-{}", std::process::id(), rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        (SharedRelayStore::open(&dir), dir)
    }

    #[test]
    fn merge_adds_updates_and_withdraws_per_device() {
        let (s, dir) = store();
        let own = RelayPoolConfig::default();
        let out = s.merge("dev-a", "A", vec![entry("https://r1.example.com", "t1"), entry("https://r2.example.com", "t2")], &own, 1);
        assert_eq!(out.added.len(), 2);
        // 再来同一份：什么都不变
        let out = s.merge("dev-a", "A", vec![entry("https://r1.example.com", "t1"), entry("https://r2.example.com", "t2")], &own, 2);
        assert!(out.added.is_empty() && out.removed.is_empty());
        // 换了口令、删了一个
        let out = s.merge("dev-a", "A", vec![entry("https://r1.example.com", "t1-new")], &own, 3);
        assert_eq!(out.added.len(), 1);
        assert_eq!(out.removed.len(), 1);
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.list()[0].entry.token.as_deref(), Some("t1-new"));
        // 别的设备共享同一个地址：不抢；它不共享了也不影响 A 的
        let out = s.merge("dev-b", "B", vec![entry("https://r1.example.com", "other")], &own, 4);
        assert!(out.added.is_empty());
        let out = s.merge("dev-b", "B", vec![], &own, 5);
        assert!(out.removed.is_empty());
        // 重开还在
        let reopened = SharedRelayStore::open(&dir);
        assert_eq!(reopened.list().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn own_and_official_relays_are_not_taken() {
        let (s, dir) = store();
        let own = RelayPoolConfig { entries: vec![entry("https://mine.example.com", "x")], ..Default::default() };
        let official = crate::relay::official_relay_urls().into_iter().next().unwrap();
        let out = s.merge("dev-a", "A", vec![entry("https://mine.example.com", "y"), entry(&official, "z"), RelayEntry { url: "ftp://bad".into(), ..entry("https://ok.example.com", "t") }], &own, 1);
        assert!(out.added.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn friend_borrowed_relays_are_not_reshared() {
        let mut pool = RelayPoolConfig {
            entries: vec![entry("https://mine.example.com", "rly_x"), entry("https://friend.example.com", "frt1.abc.sig")],
            ..Default::default()
        };
        // 自己的中继指定给某台设备优先走：照样共享（那台设备要拿到口令才能在上面等着）
        let mine_id = pool.entries[0].id.clone();
        let friend_id = pool.entries[1].id.clone();
        pool.device_preferred.insert("peer".into(), mine_id);
        pool.device_preferred.insert("peer2".into(), friend_id);
        let cards = shareable_cards(&pool);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].url, "https://mine.example.com");
        assert_eq!(cards_signature(&cards), cards_signature(&shareable_cards(&pool)));
    }
}
