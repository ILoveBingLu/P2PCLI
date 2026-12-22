//! 手机推送：手机在后台时连接会断，电脑盯着手机自己开的会话，AI 停下来等确认、干完了，
//! 经推送服务（阿里云牵线服务器的 /v1/push）推给手机，iPhone 的灵动岛、鸿蒙的实况窗也跟着变。
//! 三段怎么配合见 docs/push.md。安卓不走这套，App 自己常驻连接、自己发通知。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 手机交给电脑的订阅
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscription {
    /// apns、apns_sandbox、hms
    pub service: String,
    /// 设备的推送标识
    pub token: String,
    /// 正在显示的实时活动（灵动岛）/ 实况窗：会话编号 → 这个活动自己的推送标识
    #[serde(default)]
    pub live: BTreeMap<String, String>,
    /// zh 或 en：通知文字用哪种语言
    #[serde(default)]
    pub lang: String,
}

pub const SERVICES: [&str; 3] = ["apns", "apns_sandbox", "hms"];

impl PushSubscription {
    /// 订阅是对方发来的，先看看像不像样，免得存进一堆垃圾
    pub fn validate(&self) -> anyhow::Result<()> {
        let token_ok = |t: &str| !t.is_empty() && t.len() <= 512 && t.chars().all(|c| c.is_ascii_graphic());
        if !SERVICES.contains(&self.service.as_str()) {
            anyhow::bail!("不认识的推送服务：{}", self.service);
        }
        if !token_ok(&self.token) || self.live.len() > 16 || !self.live.iter().all(|(s, t)| s.len() <= 128 && token_ok(t)) {
            anyhow::bail!("推送标识不对");
        }
        Ok(())
    }
}

#[cfg(feature = "host")]
pub use hub::PushHub;

#[cfg(feature = "host")]
mod hub {
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, Weak};
    use std::time::Duration;

    use anyhow::{Context, Result, anyhow};
    use iroh::SecretKey;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use tracing::{debug, info, warn};

    use super::PushSubscription;
    use crate::agents::AgentState;
    use crate::host::Host;
    use crate::proto::TerminalSession;

    const DEFAULT_URL: &str = "https://p2pcli.aiqji.cn/v1/push";
    const TICK: Duration = Duration::from_secs(3);
    /// 干完了以后锁屏上的实时活动再留多久
    const DONE_LINGER_SECS: u64 = 15 * 60;

    /// 订阅按手机公钥存在 push.json，手机断开以后照样推
    pub struct PushHub {
        path: PathBuf,
        subs: Mutex<BTreeMap<String, PushSubscription>>,
        started: AtomicBool,
    }

    impl PushHub {
        pub fn open(data_dir: &Path) -> Self {
            let path = data_dir.join("push.json");
            let subs = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            Self { path, subs: Mutex::new(subs), started: AtomicBool::new(false) }
        }

        /// 手机订阅（None 是退订）；同一台手机再订阅就整个替换
        pub fn set(&self, remote: &str, sub: Option<PushSubscription>) -> Result<()> {
            if let Some(s) = &sub {
                s.validate()?;
            }
            let mut subs = self.subs.lock().unwrap();
            match sub {
                Some(s) => subs.insert(remote.to_string(), s),
                None => subs.remove(remote),
            };
            self.save(&subs)
        }

        fn save(&self, subs: &BTreeMap<String, PushSubscription>) -> Result<()> {
            crate::store::write_private(&self.path, &serde_json::to_vec_pretty(subs)?).context("保存推送订阅失败")
        }

        fn snapshot(&self) -> Vec<(String, PushSubscription)> {
            self.subs.lock().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        }

        /// 推送服务说这个标识失效了：是设备标识就整个订阅不要了，是实时活动的就只去掉那一个
        fn drop_token(&self, remote: &str, token: &str) {
            let mut subs = self.subs.lock().unwrap();
            let Some(sub) = subs.get_mut(remote) else { return };
            if sub.token == token {
                subs.remove(remote);
            } else {
                sub.live.retain(|_, t| t != token);
            }
            if let Err(e) = self.save(&subs) {
                warn!("{e:#}");
            }
        }

        /// 开始盯会话；一个 Host 只开一次（换网络设置时 Host 是复用的）
        pub fn start(host: &Arc<Host>) {
            if host.push.started.swap(true, Ordering::SeqCst) {
                return;
            }
            let weak = Arc::downgrade(host);
            tokio::spawn(run(weak));
        }
    }

    /// 一个会话里 AI 上次的样子
    #[derive(Debug, Clone, PartialEq)]
    pub(super) struct Seen {
        pub kind: String,
        pub name: String,
        pub state: AgentState,
        pub question: Option<String>,
        pub folder: Option<String>,
    }

    impl Seen {
        fn of(s: &TerminalSession) -> Option<Self> {
            let a = s.agent.as_ref()?;
            let folder = s.details.as_ref().and_then(|d| d.current_path.as_deref()).map(|p| {
                p.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(p).to_string()
            });
            Some(Self {
                kind: a.kind.clone(),
                name: a.name.clone(),
                state: a.state,
                question: a.approval.as_ref().map(|ap| ap.context.lines().next().unwrap_or_default().trim().to_string()).filter(|q| !q.is_empty()),
                folder: folder.filter(|f| !f.is_empty()),
            })
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) enum Status {
        Working,
        Waiting,
        Done,
    }

    /// 一次变化要推什么：普通通知、实时活动（更新还是结束）
    #[derive(Debug, PartialEq)]
    pub(super) struct Change {
        pub alert: Option<Status>,
        pub live: Option<(Status, bool)>,
    }

    /// 照 docs/push.md 第二节的表：prev 是 None 说明第一次看到这个会话，只记下来
    pub(super) fn change(prev: Option<&Option<Seen>>, now: Option<&Seen>) -> Change {
        let none = Change { alert: None, live: None };
        let Some(prev) = prev else { return none };
        use AgentState::*;
        match (prev.as_ref().map(|p| p.state), now.map(|n| n.state)) {
            (Some(Working), Some(Waiting)) => Change { alert: Some(Status::Waiting), live: Some((Status::Waiting, false)) },
            (Some(Working), Some(Idle)) => Change { alert: Some(Status::Done), live: Some((Status::Done, true)) },
            (Some(Waiting), Some(Idle)) => Change { alert: None, live: Some((Status::Done, true)) },
            (Some(Idle | Waiting) | None, Some(Working)) => Change { alert: None, live: Some((Status::Working, false)) },
            (Some(_), None) => Change { alert: None, live: Some((Status::Done, true)) },
            _ => none,
        }
    }

    fn text(lang: &str, status: Status, name: &str) -> (String, String) {
        let en = lang.starts_with("en");
        match (status, en) {
            (Status::Waiting, false) => (format!("{name} 在等你确认"), "在等你确认".into()),
            (Status::Waiting, true) => (format!("{name} needs your confirmation"), "Waiting for you".into()),
            (Status::Done, false) => (format!("{name} 干完了"), "干完了".into()),
            (Status::Done, true) => (format!("{name} is done"), "Done".into()),
            (Status::Working, false) => (format!("{name} 干活中"), "干活中".into()),
            (Status::Working, true) => (format!("{name} is working"), "Working".into()),
        }
    }

    fn status_name(s: Status) -> &'static str {
        match s {
            Status::Working => "working",
            Status::Waiting => "waiting",
            Status::Done => "done",
        }
    }

    /// 要发给推送服务的请求体（docs/push.md 第三节）
    pub(super) fn requests(sub: &PushSubscription, session: &str, device: &str, seen: Option<&Seen>, last: Option<&Seen>, change: &Change, now: u64) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        // AI 退出了用上次的名字
        let Some(s) = seen.or(last) else { return out };
        let detail = match (&s.question, &s.folder) {
            (Some(q), _) if change.alert == Some(Status::Waiting) || change.live.is_some_and(|(st, _)| st == Status::Waiting) => q.clone(),
            (_, Some(f)) => format!("{device} · {f}"),
            _ => device.to_string(),
        };
        let alert = change.alert.map(|st| {
            let (title, _) = text(&sub.lang, st, &s.name);
            json!({ "title": title, "body": detail, "thread": session })
        });
        if let Some(a) = &alert {
            out.push((sub.token.clone(), json!({ "service": sub.service, "token": sub.token, "kind": "alert", "alert": a })));
        }
        if let (Some((st, end)), Some(token)) = (change.live, sub.live.get(session)) {
            let (_, title) = text(&sub.lang, st, &s.name);
            let mut live = json!({
                "event": if end { "end" } else { "update" },
                "state": { "agent": s.name, "kind": s.kind, "status": status_name(st), "title": title, "detail": detail, "device": device, "since": now },
            });
            if end {
                live["dismiss_at"] = json!(now + DONE_LINGER_SECS);
            }
            out.push((token.clone(), json!({ "service": sub.service, "token": token, "kind": "live", "live": live })));
        }
        out
    }

    async fn run(host: Weak<Host>) {
        let client = match client(host.upgrade().and_then(|h| h.node()).and_then(|n| n.http_proxy_url())) {
            Ok(c) => c,
            Err(e) => {
                warn!("推送用的 HTTP 客户端建不起来：{e:#}");
                return;
            }
        };
        let url = std::env::var("P2PCLI_PUSH_URL").unwrap_or_else(|_| DEFAULT_URL.into());
        // (手机公钥, 会话编号) → 上次看到的 AI；里面是 None 说明那时会话里没有 AI
        let mut seen: HashMap<(String, String), Option<Seen>> = HashMap::new();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let Some(host) = host.upgrade() else { break };
            let subs = host.push.snapshot();
            if subs.is_empty() {
                seen.clear();
                continue;
            }
            let Some(node) = host.node() else { continue };
            let key = node.endpoint.secret_key().clone();
            let device = host.info().name;
            let now = crate::store::now_secs();
            let owners: HashSet<&str> = subs.iter().map(|(o, _)| o.as_str()).collect();
            seen.retain(|(o, _), _| owners.contains(o.as_str()));
            for (owner, sub) in &subs {
                // 自己开的，加上别的设备分享给它的
                let Ok(sessions) = host.sessions_for(owner, host.is_paired(owner)).await else { continue };
                let mut alive = HashSet::new();
                let mut sends = Vec::new();
                for s in &sessions {
                    alive.insert(s.id.clone());
                    let now_seen = Seen::of(s);
                    let prev = seen.insert((owner.clone(), s.id.clone()), now_seen.clone());
                    let c = change(prev.as_ref(), now_seen.as_ref());
                    let last = prev.as_ref().and_then(|p| p.as_ref());
                    sends.extend(requests(sub, &s.id, &device, now_seen.as_ref(), last, &c, now));
                }
                // 会话没了（被结束了）：实时活动跟着结束
                let gone: Vec<(String, Option<Seen>)> = seen
                    .iter()
                    .filter(|((o, id), _)| o == owner && !alive.contains(id))
                    .map(|((_, id), v)| (id.clone(), v.clone()))
                    .collect();
                for (id, last) in gone {
                    seen.remove(&(owner.clone(), id.clone()));
                    let c = change(Some(&last), None);
                    sends.extend(requests(sub, &id, &device, None, last.as_ref(), &c, now));
                }
                for (token, body) in sends {
                    match post(&client, &url, &key, &body).await {
                        Ok(410) => {
                            info!(remote = %short(owner), "推送标识失效，去掉");
                            host.push.drop_token(owner, &token);
                        }
                        Ok(200) => debug!(remote = %short(owner), kind = %body["kind"], "已推送"),
                        Ok(code) => warn!(remote = %short(owner), code, "推送服务没收下"),
                        Err(e) => warn!("推送失败：{e:#}"),
                    }
                }
            }
        }
    }

    fn short(s: &str) -> &str {
        s.get(..8).unwrap_or(s)
    }

    fn client(proxy: Option<url::Url>) -> Result<reqwest::Client> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let mut b = reqwest::Client::builder().tls_backend_preconfigured(tls).timeout(Duration::from_secs(15));
        if let Some(p) = proxy {
            b = b.proxy(reqwest::Proxy::all(p.as_str())?);
        }
        Ok(b.build()?)
    }

    /// 签名：p2pcli-push-v1|主机名|设备公钥|时间戳|请求体的 sha256
    pub(super) fn auth_header(key: &SecretKey, host: &str, ts: u64, body: &[u8]) -> String {
        let id = key.public();
        let digest = hex::encode(Sha256::digest(body));
        let msg = format!("p2pcli-push-v1|{}|{id}|{ts}|{digest}", host.to_ascii_lowercase());
        format!("{id}.{ts}.{}", hex::encode(key.sign(msg.as_bytes()).to_bytes()))
    }

    async fn post(client: &reqwest::Client, url: &str, key: &SecretKey, body: &Value) -> Result<u16> {
        let host = url::Url::parse(url)?.host_str().ok_or_else(|| anyhow!("推送地址没有主机名"))?.to_string();
        let bytes = serde_json::to_vec(body)?;
        let auth = auth_header(key, &host, crate::store::now_secs(), &bytes);
        let resp = client
            .post(url)
            .header("content-type", "application/json")
            .header("x-p2pcli-auth", auth)
            .body(bytes)
            .send()
            .await?;
        Ok(resp.status().as_u16())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn seen(state: AgentState) -> Option<Seen> {
            Some(Seen { kind: "claude".into(), name: "Claude Code".into(), state, question: Some("要改 main.rs 吗？".into()), folder: Some("proj".into()) })
        }

        fn sub() -> PushSubscription {
            PushSubscription { service: "apns".into(), token: "dev".into(), live: [("s1".to_string(), "act".to_string())].into(), lang: "zh".into() }
        }

        #[test]
        fn first_sighting_only_records() {
            assert_eq!(change(None, seen(AgentState::Waiting).as_ref()), Change { alert: None, live: None });
        }

        #[test]
        fn working_to_waiting_alerts_and_updates_live() {
            let prev = seen(AgentState::Working);
            let now = seen(AgentState::Waiting);
            let c = change(Some(&prev), now.as_ref());
            assert_eq!(c, Change { alert: Some(Status::Waiting), live: Some((Status::Waiting, false)) });
            let reqs = requests(&sub(), "s1", "Mac", now.as_ref(), prev.as_ref(), &c, 100);
            assert_eq!(reqs.len(), 2);
            assert_eq!(reqs[0].1["alert"]["title"], "Claude Code 在等你确认");
            assert_eq!(reqs[0].1["alert"]["body"], "要改 main.rs 吗？");
            assert_eq!(reqs[1].0, "act");
            assert_eq!(reqs[1].1["live"]["event"], "update");
            assert_eq!(reqs[1].1["live"]["state"]["status"], "waiting");
        }

        #[test]
        fn done_ends_live_and_no_live_without_token() {
            let prev = seen(AgentState::Working);
            let now = seen(AgentState::Idle);
            let c = change(Some(&prev), now.as_ref());
            let reqs = requests(&sub(), "s2", "Mac", now.as_ref(), prev.as_ref(), &c, 100);
            assert_eq!(reqs.len(), 1, "s2 没有实时活动，只发通知");
            assert_eq!(reqs[0].1["alert"]["body"], "Mac · proj");
            let reqs = requests(&sub(), "s1", "Mac", now.as_ref(), prev.as_ref(), &c, 100);
            assert_eq!(reqs[1].1["live"]["event"], "end");
            assert_eq!(reqs[1].1["live"]["dismiss_at"], 100 + DONE_LINGER_SECS);
        }

        #[test]
        fn working_again_only_updates_live() {
            let c = change(Some(&seen(AgentState::Waiting)), seen(AgentState::Working).as_ref());
            assert_eq!(c, Change { alert: None, live: Some((Status::Working, false)) });
            let gone = change(Some(&seen(AgentState::Working)), None);
            assert_eq!(gone, Change { alert: None, live: Some((Status::Done, true)) });
        }

        #[test]
        fn auth_header_signs_body() {
            let key = SecretKey::from_bytes(&[7u8; 32]);
            let h = auth_header(&key, "P2PCLI.aiqji.cn", 42, b"{}");
            let mut parts = h.split('.');
            assert_eq!(parts.next().unwrap(), key.public().to_string());
            assert_eq!(parts.next().unwrap(), "42");
            let sig = hex::decode(parts.next().unwrap()).unwrap();
            let digest = hex::encode(Sha256::digest(b"{}"));
            let msg = format!("p2pcli-push-v1|p2pcli.aiqji.cn|{}|42|{digest}", key.public());
            let sig = iroh::Signature::from_bytes(&sig.try_into().unwrap());
            key.public().verify(msg.as_bytes(), &sig).unwrap();
        }

        #[test]
        fn hub_validates_and_drops_tokens() {
            let dir = std::env::temp_dir().join(format!("p2pcli-push-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let hub = PushHub::open(&dir);
            assert!(hub.set("phone", Some(PushSubscription { service: "fcm".into(), ..sub() })).is_err());
            hub.set("phone", Some(sub())).unwrap();
            hub.drop_token("phone", "act");
            assert!(PushHub::open(&dir).snapshot()[0].1.live.is_empty());
            hub.drop_token("phone", "dev");
            assert!(PushHub::open(&dir).snapshot().is_empty());
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
