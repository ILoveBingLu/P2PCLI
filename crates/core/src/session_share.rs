//! 会话分享：A 在 B 上开的会话，A 主动分享以后，C 才能用。
//!
//! 授权都记在 B（跑会话的电脑）上，按 C 的设备公钥认人，和 A 在不在线无关：
//! - 分享先生成一条一次性链接（[`crate::ticket::build_share_link`]），[`INVITE_TTL_SECS`] 秒内有效，只留在内存里，
//!   只记口令的哈希；
//! - C 拿着链接连上 B，口令换成一条授权，存进 session_shares.json，以后 C 直接连，不用再扫；
//! - 授权只管这一个会话。C 没有别的权限时，它的连接是“受限”的（见 `host::allowed_when_limited`）；
//! - 会话的主人（A）或者 B 本机随时能取消，取消后 C 开着的终端马上断开。

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tracing::warn;

use crate::store::{now_secs, write_private};

/// 分享链接多久内有效
pub const INVITE_TTL_SECS: u64 = 10 * 60;
/// 还没用的链接最多留几条、一台电脑上最多几条授权：防止无限攒下去
const MAX_INVITES: usize = 64;
const MAX_GRANTS: usize = 256;
/// 会话自己退出了（没经过“结束会话”），它的分享过这么久再清掉：刚开机、会话管理器还没起来时别误删
const GONE_AFTER_SECS: u64 = 24 * 60 * 60;

/// 连接方用分享连上来（Hello 里带着）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ShareJoin {
    /// 链接里的一次性口令；没有就是以前用过分享、现在直接接回来
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// 用上了分享的设备
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShareGuest {
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
}

/// 一个会话的一条分享：给了谁，或者还没人用的链接
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SessionShare {
    pub id: String,
    /// 空着是链接还没人用
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<ShareGuest>,
    pub created_at: u64,
    /// 没人用的链接什么时候失效；已经有人用的不过期
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// 新生成的分享链接
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShareLink {
    /// 分享编号，取消时用；有人用了以后授权也是这个编号
    pub id: String,
    pub link: String,
    pub expires_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Grant {
    id: String,
    /// 会话是谁开的（公钥）和会话编号
    owner: String,
    session: String,
    guest: ShareGuest,
    created_at: u64,
}

struct Invite {
    id: String,
    owner: String,
    session: String,
    created_at: u64,
    expires_at: u64,
    /// 谁用掉的：同一台设备连接断了重试时还认，别的设备就不认了
    used_by: Option<String>,
}

#[derive(Default)]
struct State {
    /// 口令的 SHA-256 → 链接
    invites: HashMap<String, Invite>,
    grants: Vec<Grant>,
}

impl State {
    fn drop_expired(&mut self, now: u64) {
        self.invites.retain(|_, i| i.expires_at > now);
    }
}

pub struct ShareStore {
    path: PathBuf,
    state: Mutex<State>,
    /// 授权变了就加一：开着的共享终端据此重新核对自己还有没有授权
    changed: watch::Sender<u64>,
}

fn hash(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

impl ShareStore {
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join("session_shares.json");
        let grants = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Self { path, state: Mutex::new(State { invites: HashMap::new(), grants }), changed: watch::channel(0).0 }
    }

    /// 新生成一条链接的口令：(分享编号, 口令, 失效时间)
    pub fn invite(&self, owner: &str, session: &str) -> Result<(String, String, u64)> {
        self.invite_at(owner, session, now_secs())
    }

    fn invite_at(&self, owner: &str, session: &str, now: u64) -> Result<(String, String, u64)> {
        let mut state = self.state.lock().unwrap();
        state.drop_expired(now);
        if state.invites.len() >= MAX_INVITES {
            bail!("还没用的分享链接太多了，过几分钟再试");
        }
        let id = format!("{:016x}", rand::random::<u64>());
        let token = format!("{:032x}", rand::random::<u128>());
        let expires_at = now + INVITE_TTL_SECS;
        state.invites.insert(
            hash(&token),
            Invite { id: id.clone(), owner: owner.into(), session: session.into(), created_at: now, expires_at, used_by: None },
        );
        Ok((id, token, expires_at))
    }

    /// 用口令换授权，返回会话是谁开的和会话编号；口令不对、过期、被别的设备用过、已取消都是 None
    pub fn redeem(&self, token: &str, guest: ShareGuest) -> Option<(String, String)> {
        self.redeem_at(token, guest, now_secs())
    }

    fn redeem_at(&self, token: &str, guest: ShareGuest, now: u64) -> Option<(String, String)> {
        let mut state = self.state.lock().unwrap();
        state.drop_expired(now);
        let invite = state.invites.get_mut(&hash(token.trim()))?;
        // 自己的会话不用分享给自己，也别把链接用掉
        if invite.owner == guest.endpoint_id {
            return None;
        }
        let target = (invite.owner.clone(), invite.session.clone());
        match &invite.used_by {
            Some(by) => return (*by == guest.endpoint_id).then_some(target),
            None => invite.used_by = Some(guest.endpoint_id.clone()),
        }
        let grant = Grant { id: invite.id.clone(), owner: target.0.clone(), session: target.1.clone(), guest, created_at: now };
        // 同一个会话再分享给同一台设备：换成新的这条
        state.grants.retain(|g| !(g.owner == grant.owner && g.session == grant.session && g.guest.endpoint_id == grant.guest.endpoint_id));
        if state.grants.len() >= MAX_GRANTS {
            state.grants.remove(0);
        }
        state.grants.push(grant);
        self.save(&state);
        drop(state);
        self.bump();
        Some(target)
    }

    /// 这台设备能不能用这个会话
    pub fn allowed(&self, guest: &str, owner: &str, session: &str) -> bool {
        self.state.lock().unwrap().grants.iter().any(|g| g.guest.endpoint_id == guest && g.owner == owner && g.session == session)
    }

    /// 有没有会话分享给了这台设备
    pub fn has_guest(&self, guest: &str) -> bool {
        self.state.lock().unwrap().grants.iter().any(|g| g.guest.endpoint_id == guest)
    }

    /// 分享给这台设备的会话：(谁开的, 会话编号)
    pub fn shared_with(&self, guest: &str) -> Vec<(String, String)> {
        let state = self.state.lock().unwrap();
        state.grants.iter().filter(|g| g.guest.endpoint_id == guest).map(|g| (g.owner.clone(), g.session.clone())).collect()
    }

    /// 这个会话现在分享给了几台设备（没人用的链接不算）
    pub fn count(&self, owner: &str, session: &str) -> u32 {
        self.state.lock().unwrap().grants.iter().filter(|g| g.owner == owner && g.session == session).count() as u32
    }

    /// 这个会话的分享：已经在用的设备在前，还没人用的链接在后
    pub fn list(&self, owner: &str, session: &str) -> Vec<SessionShare> {
        let mut state = self.state.lock().unwrap();
        state.drop_expired(now_secs());
        let mut out: Vec<SessionShare> = state
            .grants
            .iter()
            .filter(|g| g.owner == owner && g.session == session)
            .map(|g| SessionShare { id: g.id.clone(), guest: Some(g.guest.clone()), created_at: g.created_at, expires_at: None })
            .collect();
        let mut links: Vec<SessionShare> = state
            .invites
            .values()
            .filter(|i| i.owner == owner && i.session == session && i.used_by.is_none())
            .map(|i| SessionShare { id: i.id.clone(), guest: None, created_at: i.created_at, expires_at: Some(i.expires_at) })
            .collect();
        links.sort_by_key(|l| l.created_at);
        out.extend(links);
        out
    }

    /// 取消一条分享（链接或授权）；只能取消这个会话自己的。返回受影响的设备
    pub fn revoke(&self, owner: &str, session: &str, id: &str) -> Vec<String> {
        self.remove(|o, s, i| o == owner && s == session && i == id)
    }

    /// 会话结束了：它的分享都不要了。返回受影响的设备
    pub fn forget_session(&self, owner: &str, session: &str) -> Vec<String> {
        self.remove(|o, s, _| o == owner && s == session)
    }

    /// 会话已经不在了、授权又是很久以前的：清掉，免得一直留着。alive 是现在还在的（谁开的, 会话编号）
    pub fn prune(&self, guest: &str, alive: &[(String, String)]) -> Vec<String> {
        self.prune_at(guest, alive, now_secs())
    }

    fn prune_at(&self, guest: &str, alive: &[(String, String)], now: u64) -> Vec<String> {
        let gone: Vec<String> = {
            let state = self.state.lock().unwrap();
            let old = |g: &&Grant| g.created_at + GONE_AFTER_SECS < now && !alive.iter().any(|(o, s)| *o == g.owner && *s == g.session);
            state.grants.iter().filter(|g| g.guest.endpoint_id == guest).filter(old).map(|g| g.id.clone()).collect()
        };
        if gone.is_empty() { Vec::new() } else { self.remove(|_, _, id| gone.iter().any(|g| g == id)) }
    }

    fn remove(&self, gone: impl Fn(&str, &str, &str) -> bool) -> Vec<String> {
        let mut state = self.state.lock().unwrap();
        state.invites.retain(|_, i| !gone(&i.owner, &i.session, &i.id));
        let (removed, kept): (Vec<Grant>, Vec<Grant>) =
            std::mem::take(&mut state.grants).into_iter().partition(|g| gone(&g.owner, &g.session, &g.id));
        state.grants = kept;
        if removed.is_empty() {
            return Vec::new();
        }
        self.save(&state);
        drop(state);
        self.bump();
        removed.into_iter().map(|g| g.guest.endpoint_id).collect()
    }

    /// 等到这台设备不能再用这个会话为止
    pub fn revoked(self: &Arc<Self>, guest: &str, owner: &str, session: &str) -> impl Future<Output = ()> + Send + 'static {
        let (store, guest, owner, session) = (self.clone(), guest.to_string(), owner.to_string(), session.to_string());
        // 先订阅再核对，中间取消的也不会漏
        let mut changed = self.changed.subscribe();
        async move {
            while store.allowed(&guest, &owner, &session) {
                if changed.changed().await.is_err() {
                    return;
                }
            }
        }
    }

    fn bump(&self) {
        self.changed.send_modify(|v| *v += 1);
    }

    fn save(&self, state: &State) {
        let saved = serde_json::to_vec_pretty(&state.grants).map_err(Into::into).and_then(|b| write_private(&self.path, &b));
        if let Err(e) = saved {
            warn!("保存会话分享失败：{e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(tag: &str) -> (Arc<ShareStore>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("p2pcli-share-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Arc::new(ShareStore::open(&dir)), dir)
    }

    fn guest(id: &str) -> ShareGuest {
        ShareGuest { endpoint_id: id.into(), name: "手机".into(), platform: "ios".into() }
    }

    #[test]
    fn link_works_once_and_grant_survives_restart() {
        let (s, dir) = store("once");
        let (_, token, _) = s.invite("a", "s1").unwrap();
        assert!(!s.has_guest("c"), "没分享成之前什么都看不到");
        assert_eq!(s.redeem(&token, guest("c")), Some(("a".into(), "s1".into())));
        assert_eq!(s.redeem(&token, guest("c")), Some(("a".into(), "s1".into())), "同一台设备重试还认");
        assert_eq!(s.redeem(&token, guest("d")), None, "别的设备不能再用");
        assert!(s.allowed("c", "a", "s1"));
        assert!(!s.allowed("c", "a", "s2") && !s.allowed("d", "a", "s1"));
        let reopened = ShareStore::open(&dir);
        assert!(reopened.allowed("c", "a", "s1"));
        assert_eq!(reopened.redeem(&token, guest("d")), None);
        let text = std::fs::read_to_string(dir.join("session_shares.json")).unwrap();
        assert!(!text.contains(&token), "口令不能写进文件");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn links_expire_and_owner_cannot_use_own_link() {
        let (s, dir) = store("expire");
        let (_, token, expires) = s.invite_at("a", "s1", 1000).unwrap();
        assert_eq!(expires, 1000 + INVITE_TTL_SECS);
        assert_eq!(s.redeem_at(&token, guest("a"), 1001), None);
        assert_eq!(s.redeem_at(&token, guest("c"), expires), None);
        assert_eq!(s.redeem_at("", guest("c"), 1001), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn grants_of_vanished_sessions_are_pruned_after_a_day() {
        let (s, dir) = store("prune");
        for session in ["gone", "alive"] {
            let (_, token, _) = s.invite_at("a", session, 1000).unwrap();
            s.redeem_at(&token, guest("c"), 1001).unwrap();
        }
        let alive = [("a".to_string(), "alive".to_string())];
        assert!(s.prune_at("c", &alive, 2000).is_empty(), "刚不见的先留着");
        assert_eq!(s.prune_at("c", &alive, 1002 + GONE_AFTER_SECS), vec!["c".to_string()]);
        assert!(s.allowed("c", "a", "alive") && !s.allowed("c", "a", "gone"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn revoking_wakes_open_terminals_and_kills_the_link() {
        let (s, dir) = store("revoke");
        let (id, token, _) = s.invite("a", "s1").unwrap();
        s.redeem(&token, guest("c")).unwrap();
        let (other, unused, _) = s.invite("a", "s1").unwrap();
        assert_eq!(s.list("a", "s1").len(), 2);
        assert_eq!(s.count("a", "s1"), 1);
        assert!(s.revoke("b", "s1", &id).is_empty(), "不是自己的会话取消不了");
        let waiting = tokio::spawn(s.revoked("c", "a", "s1"));
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        assert_eq!(s.revoke("a", "s1", &id), vec!["c".to_string()]);
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting).await.unwrap().unwrap();
        assert_eq!(s.redeem(&token, guest("c")), None, "取消以后拿旧链接也回不来");
        s.revoke("a", "s1", &other);
        assert_eq!(s.redeem(&unused, guest("c")), None);
        assert!(s.list("a", "s1").is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
