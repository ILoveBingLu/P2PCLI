//! 发 TURN 中继的临时凭据（Cloudflare Realtime TURN）：远程画面打洞失败时，客户端拿它向
//! turn.cloudflare.com 要一个中继地址兜底。
//!
//! 长期密钥（TURN Key ID 和 API Token）只放在服务器上，用环境变量 `P2PCLI_TURN_KEY_ID`、
//! `P2PCLI_TURN_API_TOKEN` 给；客户端每次拿到的是几小时后过期的用户名、密码。没配就不发（回空列表）。
//!
//! 国内服务器常连不上 rtc.live.cloudflare.com：`P2PCLI_TURN_API_BASE` 换成转发地址，比如 Worker 版牵线服务的
//! `https://p2pcli.yscopy.cn/v1/turn-proxy`（只转发这一个接口，不存密钥，见 cloudflare/src/index.ts）。
//!
//! 同一台设备在凭据还新鲜时来要，给它上次那一组，不再去问 Cloudflare；全局每分钟最多问 Cloudflare 这么多次，
//! 防止有人刷接口。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use iroh::EndpointId;
use p2pcli_core::rendezvous::IceServer;
use serde::Deserialize;
use tracing::{info, warn};

/// 凭据有效期：一次远程画面最多开这么久，中途过期了已经建好的中继不受影响（只是续不了）
const TTL: Duration = Duration::from_secs(6 * 3600);
/// 剩不到这么久就重新要一组，免得客户端拿到快过期的
const MIN_LEFT: Duration = Duration::from_secs(2 * 3600);
/// 全局每分钟最多问 Cloudflare 几次
const PER_MINUTE: usize = 60;

/// 默认直接问 Cloudflare
const DEFAULT_API_BASE: &str = "https://rtc.live.cloudflare.com/v1/turn";

pub struct TurnIssuer {
    api_base: String,
    key_id: String,
    token: String,
    http: reqwest::Client,
    cache: Mutex<HashMap<EndpointId, (Vec<IceServer>, Instant)>>,
    recent: Mutex<Vec<Instant>>,
}

#[derive(Deserialize)]
struct CfResponse {
    #[serde(rename = "iceServers")]
    ice_servers: Vec<CfIceServer>,
}

#[derive(Deserialize)]
struct CfIceServer {
    urls: Urls,
    username: Option<String>,
    credential: Option<String>,
}

/// Cloudflare 的 urls 可能是一个字符串，也可能是数组
#[derive(Deserialize)]
#[serde(untagged)]
enum Urls {
    One(String),
    Many(Vec<String>),
}

impl TurnIssuer {
    /// 环境变量里配了就开，没配是 None
    pub fn from_env() -> Option<Arc<Self>> {
        let get = |name: &str| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let (key_id, token) = (get("P2PCLI_TURN_KEY_ID")?, get("P2PCLI_TURN_API_TOKEN")?);
        let api_base = get("P2PCLI_TURN_API_BASE").unwrap_or_else(|| DEFAULT_API_BASE.into()).trim_end_matches('/').to_string();
        match crate::push::http_client() {
            Ok(http) => {
                info!(key = %&key_id[..key_id.len().min(8)], %api_base, "TURN 凭据已开：远程画面打洞失败时经 Cloudflare 中继");
                Some(Arc::new(Self { api_base, key_id, token, http, cache: Mutex::default(), recent: Mutex::default() }))
            }
            Err(e) => {
                warn!("TURN 凭据没开：{e:#}");
                None
            }
        }
    }

    /// 给这台设备一组凭据和还剩几秒有效
    pub async fn issue(&self, device: EndpointId) -> Result<(Vec<IceServer>, u64)> {
        let now = Instant::now();
        if let Some((servers, expires)) = self.cache.lock().unwrap().get(&device)
            && expires.saturating_duration_since(now) > MIN_LEFT
        {
            return Ok((servers.clone(), expires.saturating_duration_since(now).as_secs()));
        }
        {
            let mut recent = self.recent.lock().unwrap();
            recent.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
            if recent.len() >= PER_MINUTE {
                bail!("TURN 凭据要得太频繁，稍后再试");
            }
            recent.push(now);
        }
        let servers = self.generate().await?;
        let expires = now + TTL;
        let mut cache = self.cache.lock().unwrap();
        cache.retain(|_, (_, e)| *e > now);
        cache.insert(device, (servers.clone(), expires));
        Ok((servers, TTL.as_secs()))
    }

    async fn generate(&self) -> Result<Vec<IceServer>> {
        let url = format!("{}/keys/{}/credentials/generate-ice-servers", self.api_base, self.key_id);
        let resp = self
            .http
            .post(url)
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "ttl": TTL.as_secs() }))
            .send()
            .await
            .context("连不上 Cloudflare")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            bail!("Cloudflare 拒绝发 TURN 凭据（{status}）：{}", body.chars().take(200).collect::<String>());
        }
        let body: CfResponse = resp.json().await.context("Cloudflare 回的 TURN 凭据看不懂")?;
        Ok(body
            .ice_servers
            .into_iter()
            .map(|s| IceServer {
                urls: match s.urls {
                    Urls::One(u) => vec![u],
                    Urls::Many(v) => v,
                },
                username: s.username,
                credential: s.credential,
            })
            .collect())
    }
}
