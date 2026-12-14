//! 好友本机共享中继、P2P 一键借出/采用名片，以及 Peer-Assisted 加密跳板（ALPN_HOP）的 Tauri 命令。

use std::net::SocketAddr;

#[cfg(desktop)]
use p2pcli_core::friend_relay::{FriendRelayConfig, FriendRelayStatus, IssuedTokenRecord};
use p2pcli_core::host::RelayOfferRequest;
use p2pcli_core::presence::OfferReply;
use p2pcli_core::relay::{RelayOfferCard, RelayPoolConfig, canonical_relay_key, relay_token_expires_at as token_expires_at};
use p2pcli_core::rendezvous::RdvResponse;
#[cfg(desktop)]
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri::Manager;
use tracing::{info, warn};

use crate::{AppState, ConnectFail, Connected};

#[cfg(desktop)]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CreateTokenResult {
    record: IssuedTokenRecord,
    share_link: Option<String>,
    offer: Option<RelayOfferCard>,
}

#[cfg(desktop)]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct LendRelayResult {
    accepted: bool,
    message: Option<String>,
    offer: RelayOfferCard,
}

fn persist_settings_only(state: &AppState, next: crate::Settings) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
    p2pcli_core::store::write_private(&crate::settings_path(&state.data_dir), &bytes)
        .map_err(|e| format!("保存好友中继设置失败：{e:#}"))?;
    *state.settings.lock().unwrap() = next;
    Ok(())
}

/// 桌面端启动时：若配置里已开启好友共享中继，则后台自动拉起。
#[cfg(desktop)]
pub(crate) fn auto_start(app: &AppHandle) {
    let initial_enabled = {
        let state = app.state::<AppState>();
        let s = state.settings.lock().unwrap();
        s.friend_relay.as_ref().is_some_and(|c| c.enabled)
    };
    if !initial_enabled {
        return;
    }
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app_handle.state::<AppState>();
        let _gate = state.config_gate.lock().await;
        let cfg = {
            let s = state.settings.lock().unwrap();
            s.friend_relay.clone().filter(|c| c.enabled)
        };
        let Some(cfg) = cfg else {
            return;
        };
        let mgr = state.node().friend_relay().clone();
        match mgr.start(cfg).await {
            Ok(st) => {
                info!(url = ?st.primary_url, "启动时已自动开启好友共享中继");
                let _ = app_handle.emit("friend-relay-changed", ());
                // 等探测连上在线的设备再请它们测
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                wake_auto_share(true);
            }
            Err(e) => {
                warn!("自动开启好友共享中继失败：{e:#}");
            }
        }
    });
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn friend_relay_status(state: State<'_, AppState>) -> FriendRelayStatus {
    let node = state.node();
    node.friend_relay().status(Some(&node))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn friend_relay_status(state: State<'_, AppState>) -> Result<(), String> {
    let _ = state;
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn friend_relay_set_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<FriendRelayStatus, String> {
    let _gate = state.config_gate.lock().await;
    let cur_settings = state.settings.lock().unwrap().clone();
    let mut cfg = cur_settings
        .friend_relay
        .clone()
        .unwrap_or_default()
        .normalized();
    cfg.enabled = enabled;

    let mut next_settings = cur_settings.clone();
    next_settings.friend_relay = Some(cfg.clone());
    persist_settings_only(&state, next_settings)?;

    let node = state.node();
    let mgr = node.friend_relay().clone();
    if enabled {
        if let Err(e) = mgr.start(cfg).await {
            // 启动失败时回退 persisted 中的 enabled 状态，避免 UI 与实际运行态不一致
            let _ = persist_settings_only(&state, cur_settings);
            let _ = app.emit("friend-relay-changed", ());
            return Err(format!("启动好友共享中继失败：{e:#}"));
        }
        wake_auto_share(true);
    } else {
        withdraw_before_stop(&node).await;
        mgr.stop().await;
        wake_auto_share(false);
    }

    let _ = app.emit("friend-relay-changed", ());
    Ok(mgr.status(Some(&node)))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn friend_relay_set_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<(), String> {
    let _ = (app, state, enabled);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn friend_relay_update_config(
    app: AppHandle,
    state: State<'_, AppState>,
    config: FriendRelayConfig,
) -> Result<FriendRelayStatus, String> {
    let _gate = state.config_gate.lock().await;
    let clean_cfg = config.normalized();
    let cur_settings = state.settings.lock().unwrap().clone();
    let mut next_settings = cur_settings.clone();
    next_settings.friend_relay = Some(clean_cfg.clone());
    persist_settings_only(&state, next_settings)?;

    let node = state.node();
    let mgr = node.friend_relay().clone();
    if let Err(e) = mgr.apply_config(clean_cfg).await {
        let _ = persist_settings_only(&state, cur_settings);
        let _ = app.emit("friend-relay-changed", ());
        return Err(format!("更新好友共享中继设置失败：{e:#}"));
    }
    let _ = app.emit("friend-relay-changed", ());
    Ok(mgr.status(Some(&node)))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn friend_relay_update_config(
    app: AppHandle,
    state: State<'_, AppState>,
    config: serde_json::Value,
) -> Result<(), String> {
    let _ = (app, state, config);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn friend_relay_create_token(
    app: AppHandle,
    state: State<'_, AppState>,
    label: String,
    bound_endpoint_id: Option<String>,
    ttl_secs: u64,
) -> Result<CreateTokenResult, String> {
    let (record, share_link, offer) = state
        .node()
        .friend_relay()
        .issue_token(&label, bound_endpoint_id.as_deref(), ttl_secs)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("friend-relay-changed", ());
    Ok(CreateTokenResult {
        record,
        share_link,
        offer,
    })
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn friend_relay_create_token(
    app: AppHandle,
    state: State<'_, AppState>,
    label: String,
    bound_endpoint_id: Option<String>,
    ttl_secs: u64,
) -> Result<(), String> {
    let _ = (app, state, label, bound_endpoint_id, ttl_secs);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn friend_relay_revoke_token(
    app: AppHandle,
    state: State<'_, AppState>,
    token_id: String,
) -> Result<bool, String> {
    let changed = state
        .node()
        .friend_relay()
        .revoke_token(&token_id)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("friend-relay-changed", ());
    Ok(changed)
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn friend_relay_revoke_token(
    app: AppHandle,
    state: State<'_, AppState>,
    token_id: String,
) -> Result<bool, String> {
    let _ = (app, state, token_id);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn friend_relay_kick_peer(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
    revoke_tokens: Option<bool>,
    block_peer: Option<bool>,
) -> Result<bool, String> {
    let ok = state
        .node()
        .friend_relay()
        .kick_peer(
            &endpoint_id,
            revoke_tokens.unwrap_or(true),
            block_peer.unwrap_or(false),
        )
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("friend-relay-changed", ());
    Ok(ok)
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn friend_relay_kick_peer(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
    revoke_tokens: Option<bool>,
    block_peer: Option<bool>,
) -> Result<bool, String> {
    let _ = (app, state, endpoint_id, revoke_tokens, block_peer);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn friend_relay_unblock_peer(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<bool, String> {
    let ok = state
        .node()
        .friend_relay()
        .unblock_peer(&endpoint_id)
        .map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("friend-relay-changed", ());
    Ok(ok)
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn friend_relay_unblock_peer(
    app: AppHandle,
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<bool, String> {
    let _ = (app, state, endpoint_id);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn friend_relay_reset_quota(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<FriendRelayStatus, String> {
    let node = state.node();
    let mgr = node.friend_relay();
    mgr.reset_daily_quota().map_err(|e| format!("{e:#}"))?;
    let _ = app.emit("friend-relay-changed", ());
    Ok(mgr.status(Some(&node)))
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn friend_relay_reset_quota(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let _ = (app, state);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn friend_relay_lend_to_peer(
    app: AppHandle,
    state: State<'_, AppState>,
    conn_id: u64,
    peer_name: Option<String>,
    ttl_secs: Option<u64>,
) -> Result<LendRelayResult, String> {
    let remote = state.remote(conn_id)?;
    let mut node = state.node();
    let mut mgr = node.friend_relay().clone();

    if !mgr.is_running() {
        let gate = state.config_gate.lock().await;
        node = state.node();
        mgr = node.friend_relay().clone();
        if !mgr.is_running() {
            let prev_settings = state.settings.lock().unwrap().clone();
            let mut cfg = prev_settings
                .friend_relay
                .clone()
                .unwrap_or_default()
                .normalized();
            cfg.enabled = true;
            let mut next_settings = prev_settings.clone();
            next_settings.friend_relay = Some(cfg.clone());
            persist_settings_only(&state, next_settings)?;
            if let Err(e) = mgr.start(cfg).await {
                let _ = persist_settings_only(&state, prev_settings);
                let _ = app.emit("friend-relay-changed", ());
                return Err(format!("自动开启本机好友共享中继失败：{e:#}"));
            }
            wake_auto_share(true);
            let _ = app.emit("friend-relay-changed", ());
        }
        drop(gate);
    }

    let display_peer_name = peer_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&remote.info.name);
    let ttl = ttl_secs.unwrap_or(86_400).clamp(300, 30 * 24 * 3600);
    let offer = mgr
        .build_offer_for_peer(
            &remote.info.endpoint_id,
            display_peer_name,
            ttl,
            Some(node.me.name.clone()),
        )
        .map_err(|e| format!("{e:#}"))?;

    let (accepted, message) = remote
        .offer_relay(offer.clone())
        .await
        .map_err(|e| format!("推送中继名片给 {} 失败：{e:#}", display_peer_name))?;
    let _ = app.emit("friend-relay-changed", ());
    Ok(LendRelayResult {
        accepted,
        message,
        offer,
    })
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) async fn friend_relay_lend_to_peer(
    app: AppHandle,
    state: State<'_, AppState>,
    conn_id: u64,
    peer_name: Option<String>,
    ttl_secs: Option<u64>,
) -> Result<(), String> {
    let _ = (app, state, conn_id, peer_name, ttl_secs);
    Err(crate::MOBILE_UNSUPPORTED.into())
}

#[tauri::command]
pub(crate) async fn respond_relay_offer(
    app: AppHandle,
    state: State<'_, AppState>,
    id: u64,
    accept: bool,
) -> Result<(), String> {
    let Some((req, tx)) = state
        .delegate
        .pending_relay_offers
        .lock()
        .unwrap()
        .remove(&id)
    else {
        return Ok(());
    };
    if !accept {
        let _ = tx.send(false);
        return Ok(());
    }

    let result = apply_adopt(&app, &req.offer, &req.remote, "采用好友中继并刷新网络失败").await;

    match result {
        Ok(()) => {
            let _ = tx.send(true);
            Ok(())
        }
        Err(e) => {
            let _ = tx.send(false);
            Err(e)
        }
    }
}

/// 节点池写回设置：旧版的 relay 字段跟着节点池里启用的地址走
fn set_pool(next: &mut crate::Settings, pool: RelayPoolConfig) {
    let urls: Vec<&str> = pool
        .entries
        .iter()
        .filter(|e| e.enabled)
        .map(|e| e.url.trim())
        .filter(|u| !u.is_empty())
        .collect();
    next.relay = (!urls.is_empty()).then(|| urls.join(", "));
    next.relay_pool = Some(pool);
}

/// 采用一张中继名片：放进节点池、这台设备优先走它，保存并按新设置重建网络
async fn apply_adopt(app: &AppHandle, offer: &RelayOfferCard, remote: &str, err_prefix: &str) -> Result<(), String> {
    let state = app.state::<AppState>();
    let gate = state.config_gate.lock().await;
    let mut next = state.settings.lock().unwrap().clone();
    let mut pool = crate::effective_relay_pool(&next);
    pool.adopt_offer(offer, Some(remote)).map_err(|e| format!("{e:#}"))?;
    pool.validate().map_err(|e| format!("{e:#}"))?;
    pool.normalize();
    set_pool(&mut next, pool);
    crate::persist_and_apply_settings(&state, &gate, next, err_prefix).await?;
    let _ = app.emit("settings-changed", ());
    Ok(())
}

/// 口令剩这么久以内才换新的：换口令要按新设置重建网络，正在用的连接会断一下，口令还早着过期就留着旧的
const RENEW_BEFORE: u64 = 2 * 86_400;

/// 受信任的设备自动借出了中继：按设置直接采用，不弹窗。
/// 手里已有同一个中继（地址、证书都一样）、口令还早着过期，就留着不动，回给对方手里那张口令的过期时间
pub(crate) async fn auto_adopt(app: AppHandle, req: RelayOfferRequest) -> OfferReply {
    let refuse = |message: String| OfferReply { accepted: false, message: Some(message), expires_at: None };
    let state = app.state::<AppState>();
    if state.settings.lock().unwrap().relay_auto_adopt_off {
        return refuse("对方关了“自动采用信任设备借出的中继”".into());
    }
    let entry = match req.offer.to_entry() {
        Ok(entry) => entry,
        Err(e) => return refuse(format!("名片不对：{e:#}")),
    };
    let offered_exp = req.offer.expires_at_unix.or_else(|| token_expires_at(&req.offer.token));
    let fresh = {
        let _gate = state.config_gate.lock().await;
        let settings = state.settings.lock().unwrap().clone();
        let pool = crate::effective_relay_pool(&settings);
        let key = canonical_relay_key(&entry.url);
        match pool.entries.iter().find(|e| key.is_some() && canonical_relay_key(&e.url) == key) {
            Some(old) if !old.enabled => return refuse("对方在设置里停用了这个中继".into()),
            Some(old) => {
                let old_exp = old.token.as_deref().and_then(token_expires_at);
                let same_server = old.tls_fingerprint == entry.tls_fingerprint;
                let preferred = pool.device_preferred.get(&req.remote) == Some(&old.id);
                if same_server && preferred && old_exp.is_some_and(|t| t > p2pcli_core::store::now_secs() + RENEW_BEFORE) {
                    return OfferReply { accepted: true, message: None, expires_at: old_exp };
                }
                false
            }
            None => true,
        }
    };
    // 先回答对方再应用：应用时按新设置重建网络，这条探测连接也会断
    let app2 = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        match apply_adopt(&app2, &req.offer, &req.remote, "自动采用好友中继失败").await {
            Ok(()) => {
                info!(from = %req.name, relay = %req.offer.url, "已自动采用信任设备借出的中继");
                if fresh {
                    use tauri_plugin_notification::NotificationExt;
                    let _ = app2
                        .notification()
                        .builder()
                        .title(format!("已自动采用 {} 借出的中继", req.name))
                        .body("连不上直连时，会先走这个中继；不想要可以在 设置 → 中继 里停用")
                        .show();
                }
            }
            Err(e) => warn!("自动采用好友中继失败：{e}"),
        }
    });
    OfferReply { accepted: true, message: None, expires_at: offered_exp }
}

/// 借给本机中继的设备说不再借了：只拿掉从这台设备借来的那一个（它是这台设备的优先中继、地址也对得上）
pub(crate) async fn withdraw(app: AppHandle, remote: String, url: String) {
    let state = app.state::<AppState>();
    let changed = {
        let _gate = state.config_gate.lock().await;
        let settings = state.settings.lock().unwrap().clone();
        let pool = crate::effective_relay_pool(&settings);
        let key = canonical_relay_key(&url);
        pool.device_preferred
            .get(&remote)
            .is_some_and(|id| pool.entries.iter().any(|e| &e.id == id && key.is_some() && canonical_relay_key(&e.url) == key))
    };
    if !changed {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let state = app.state::<AppState>();
        let gate = state.config_gate.lock().await;
        let mut next = state.settings.lock().unwrap().clone();
        let mut pool = crate::effective_relay_pool(&next);
        let key = canonical_relay_key(&url);
        let Some(id) = pool.device_preferred.get(&remote).cloned() else { return };
        if !pool.entries.iter().any(|e| e.id == id && canonical_relay_key(&e.url) == key) {
            return;
        }
        pool.entries.retain(|e| e.id != id);
        pool.device_preferred.retain(|_, v| v != &id);
        pool.normalize();
        set_pool(&mut next, pool);
        match crate::persist_and_apply_settings(&state, &gate, next, "拿掉好友收回的中继失败").await {
            Ok(()) => {
                info!(relay = %url, "好友收回了借出的中继，已从节点池拿掉");
                let _ = app.emit("settings-changed", ());
            }
            Err(e) => warn!("{e}"),
        }
    });
}

/// 好友那边：受信任的设备借出的中继自动采用（默认开）
#[tauri::command]
pub(crate) fn relay_auto_adopt(state: State<'_, AppState>) -> bool {
    !state.settings.lock().unwrap().relay_auto_adopt_off
}

#[tauri::command]
pub(crate) async fn set_relay_auto_adopt(state: State<'_, AppState>, enabled: bool) -> Result<bool, String> {
    let _gate = state.config_gate.lock().await;
    let mut next = state.settings.lock().unwrap().clone();
    next.relay_auto_adopt_off = !enabled;
    persist_settings_only(&state, next)?;
    Ok(enabled)
}

// ---- 一键借出：请外面的好友测通、自动借给受信任的设备 ----

/// 多久看一次：有没有好友上线、地址变没变、口令要不要续
#[cfg(desktop)]
const AUTO_TICK: std::time::Duration = std::time::Duration::from_secs(60);
/// 测通以后多久再测一次（地址可能悄悄失效）
#[cfg(desktop)]
const RECHECK_OK: u64 = 30 * 60;
/// 测不通以后多久再试
#[cfg(desktop)]
const RECHECK_FAIL: u64 = 5 * 60;
/// 自动借出的口令有效多久；剩 [`RENEW_BEFORE`] 以内续上
#[cfg(desktop)]
const LEND_TTL: u64 = 7 * 86_400;
/// 对方没收（关了自动采用、没信任本机、版本旧）以后多久再问
#[cfg(desktop)]
const RETRY_REFUSED: u64 = 6 * 3600;
/// 推送出错（连接抖了）以后多久再推
#[cfg(desktop)]
const RETRY_ERROR: u64 = 2 * 60;
/// 每个地址最多请几台设备测：IPv4 的设备测不了 IPv6 地址，一台测不通不一定是真不通
#[cfg(desktop)]
const WITNESSES_PER_URL: usize = 2;

#[cfg(desktop)]
#[derive(Clone)]
struct LentRecord {
    name: String,
    url: String,
    accepted: bool,
    message: Option<String>,
    at: u64,
    expires_at: u64,
    retry_at: u64,
}

#[cfg(desktop)]
#[derive(Default)]
struct AutoShareMem {
    /// 外面的好友测通了的地址
    verified: Option<String>,
    checked_at: Option<u64>,
    /// 上次测的是哪些地址：地址变了要重测
    candidates: Vec<String>,
    lent: std::collections::BTreeMap<String, LentRecord>,
}

#[cfg(desktop)]
struct AutoShare {
    mem: tokio::sync::Mutex<AutoShareMem>,
    wake: tokio::sync::Notify,
    force: std::sync::atomic::AtomicBool,
}

#[cfg(desktop)]
static AUTO_SHARE: std::sync::OnceLock<AutoShare> = std::sync::OnceLock::new();

#[cfg(desktop)]
fn auto_share() -> &'static AutoShare {
    AUTO_SHARE.get_or_init(|| AutoShare {
        mem: tokio::sync::Mutex::new(AutoShareMem::default()),
        wake: tokio::sync::Notify::new(),
        force: std::sync::atomic::AtomicBool::new(false),
    })
}

/// 马上重新测一次、重新借出（刚打开分享、用户点了“重新检测”）
#[cfg(desktop)]
pub(crate) fn wake_auto_share(force: bool) {
    let a = auto_share();
    if force {
        a.force.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    a.wake.notify_one();
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) fn friend_relay_recheck() {
    wake_auto_share(true);
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn friend_relay_recheck() -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

/// 「复制给好友」的分享口令
#[cfg(desktop)]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ShareLinkResult {
    link: String,
    expires_at: u64,
    /// 外面的好友实测连通过；假是还没人帮忙测过（没有能测的设备在线），好友导入时会自己测
    verified: bool,
}

/// 拿一条复制给好友的分享口令：外面测通了用测通的地址；还没人能帮忙测时先用第一个公网地址；
/// 测过连不进来、或者根本没有公网地址时不给（给了好友也连不上）
#[cfg(desktop)]
#[tauri::command]
pub(crate) fn friend_relay_share_link(state: State<'_, AppState>) -> Result<ShareLinkResult, String> {
    use p2pcli_core::friend_relay::ReachState;
    let node = state.node();
    let mgr = node.friend_relay();
    let (url, verified) = match mgr.auto_share().reach {
        ReachState::Reachable { url, .. } => (url, true),
        ReachState::Unreachable { hint, .. } => return Err(format!("外面连不进本机，复制给好友也用不了：{hint}")),
        ReachState::Checking | ReachState::Idle => return Err("正在测外面能不能连进来，稍等几秒再复制".into()),
        ReachState::NoWitness { .. } => match mgr.share_candidates().into_iter().next() {
            Some(url) => (url, false),
            None => return Err(mgr.unreachable_hint()),
        },
    };
    let (link, expires_at) = mgr.share_link(&url).map_err(|e| format!("{e:#}"))?;
    Ok(ShareLinkResult { link, expires_at, verified })
}

#[cfg(mobile)]
#[tauri::command]
pub(crate) fn friend_relay_share_link() -> Result<(), String> {
    Err(crate::MOBILE_UNSUPPORTED.into())
}

/// 设备在本机这边叫什么：受信任、配对过的名单，或者连接历史里的名字
#[cfg(desktop)]
fn device_name(node: &p2pcli_core::node::Node, id: &str) -> String {
    node.host
        .trust
        .get(id)
        .or_else(|| node.host.paired.get(id))
        .map(|d| d.name)
        .or_else(|| node.recent.list().into_iter().find(|d| d.endpoint_id == id).map(|d| d.name))
        .unwrap_or_else(|| id.chars().take(8).collect())
}

/// 后台任务：分享开着时，请不在同一局域网的在线设备从外面连一次本机中继，测通了就把名片推给在线的受信任电脑，
/// 口令快过期时续上，地址变了先收回旧的；测不通或者关了分享，把借出去的都收回
#[cfg(desktop)]
pub(crate) fn spawn_auto_share(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let a = auto_share();
        loop {
            tokio::select! {
                _ = tokio::time::sleep(AUTO_TICK) => {}
                _ = a.wake.notified() => {}
            }
            let force = a.force.swap(false, std::sync::atomic::Ordering::Relaxed);
            let state = app.state::<AppState>();
            let node = state.node();
            let mgr = node.friend_relay().clone();
            let mut mem = a.mem.lock().await;
            if !mgr.is_running() {
                // 关分享时没来得及收回的（那时这里正忙着），现在补上
                let _ = tokio::time::timeout(std::time::Duration::from_secs(8), withdraw_lent(&node, &mut mem)).await;
                if mgr.auto_share() != Default::default() {
                    mgr.set_reach(p2pcli_core::friend_relay::ReachState::Idle);
                    mgr.set_lent(Vec::new());
                    let _ = app.emit("friend-relay-changed", ());
                }
                *mem = AutoShareMem::default();
                continue;
            }
            let now = p2pcli_core::store::now_secs();
            let mut candidates = mgr.share_candidates();
            // IPv4 地址排前面：谁都能连；只有 IPv6 地址测得通时才借 IPv6 的
            candidates.sort_by_key(|u| u.contains('['));
            let no_witness = matches!(mgr.auto_share().reach, p2pcli_core::friend_relay::ReachState::NoWitness { .. });
            let due = match mem.checked_at {
                None => true,
                Some(_) if no_witness => node.prober.live_connections().iter().any(|(_, _, lan)| !lan),
                Some(t) => now >= t + if mem.verified.is_some() { RECHECK_OK } else { RECHECK_FAIL },
            };
            if force || due || candidates != mem.candidates {
                check_reach(&app, &node, &mgr, &mut mem, candidates).await;
            }
            match mem.verified.clone() {
                Some(url) => lend_all(&node, &mgr, &mut mem, &url).await,
                None => withdraw_lent(&node, &mut mem).await,
            }
            mgr.set_lent(lent_view(&mem));
            let _ = app.emit("friend-relay-changed", ());
        }
    });
}

#[cfg(desktop)]
fn lent_view(mem: &AutoShareMem) -> Vec<p2pcli_core::friend_relay::LentPeerView> {
    mem.lent
        .iter()
        .map(|(id, r)| p2pcli_core::friend_relay::LentPeerView {
            endpoint_id: id.clone(),
            name: r.name.clone(),
            url: r.url.clone(),
            accepted: r.accepted,
            message: r.message.clone(),
            at: r.at,
            expires_at: r.expires_at,
        })
        .collect()
}

/// 请外面的好友测：每个地址最多问两台不在同一局域网的设备（受信任的优先），有一台连通就算通
#[cfg(desktop)]
async fn check_reach(
    app: &AppHandle,
    node: &p2pcli_core::node::Node,
    mgr: &p2pcli_core::friend_relay::FriendRelayManager,
    mem: &mut AutoShareMem,
    candidates: Vec<String>,
) {
    use p2pcli_core::friend_relay::{ReachAttempt, ReachState};
    use p2pcli_core::presence::{RelayCheckAnswer, ask_relay_check};
    let now = p2pcli_core::store::now_secs();
    mgr.set_reach(ReachState::Checking);
    let _ = app.emit("friend-relay-changed", ());
    mem.candidates = candidates.clone();
    mem.checked_at = Some(now);
    let mut witnesses: Vec<_> = node.prober.live_connections().into_iter().filter(|(_, _, lan)| !lan).collect();
    witnesses.sort_by_key(|(id, _, _)| !node.host.trust.contains(id));
    let mut tried = Vec::new();
    let mut answered = 0usize;
    for url in &candidates {
        let mut failed_here = 0usize;
        for (id, conn, _) in &witnesses {
            if failed_here >= WITNESSES_PER_URL {
                break;
            }
            let id_str = id.to_string();
            let name = device_name(node, &id_str);
            let Ok(card) = mgr.auto_card(&id_str, &format!("连通测试 · {name}"), url, 600, None) else {
                continue;
            };
            match ask_relay_check(conn, card).await {
                Ok(Some(RelayCheckAnswer::Reached { rtt_ms })) => {
                    info!(url, witness = %name, "好友从外面连通了本机中继");
                    mem.verified = Some(url.clone());
                    mgr.set_reach(ReachState::Reachable { url: url.clone(), witness: name, rtt_ms, at: now });
                    return;
                }
                Ok(Some(RelayCheckAnswer::Failed { error })) => {
                    answered += 1;
                    failed_here += 1;
                    tried.push(ReachAttempt { url: url.clone(), witness: name, error });
                }
                // 没跟本机配对、版本太旧、连接抖了：这台不算数，换一台
                Ok(Some(RelayCheckAnswer::NotPaired)) | Ok(None) => {}
                Err(e) => tracing::debug!(witness = %name, "请好友测中继失败：{e:#}"),
            }
        }
    }
    mem.verified = None;
    if candidates.is_empty() || answered > 0 {
        let hint = mgr.unreachable_hint();
        info!(hint, "外面的好友连不进本机中继");
        mgr.set_reach(ReachState::Unreachable { hint, tried, at: now });
    } else {
        mgr.set_reach(ReachState::NoWitness { at: now });
    }
}

/// 把测通了的中继借给在线的受信任电脑：没借过的、地址变了的、口令快过期的才推
#[cfg(desktop)]
async fn lend_all(
    node: &p2pcli_core::node::Node,
    mgr: &p2pcli_core::friend_relay::FriendRelayManager,
    mem: &mut AutoShareMem,
    url: &str,
) {
    use p2pcli_core::presence::{push_relay_offer, withdraw_relay};
    let live: std::collections::HashMap<_, _> =
        node.prober.live_connections().into_iter().map(|(id, conn, _)| (id, conn)).collect();
    let now = p2pcli_core::store::now_secs();
    let me = node.endpoint.id();
    for (id_str, dev) in node.host.trust.list() {
        // 手机只借用别人的网络时不走这条路，也不会收自动借出
        if matches!(dev.platform.as_str(), "ios" | "android" | "harmonyos") {
            continue;
        }
        let Ok(id) = id_str.parse::<iroh::EndpointId>() else { continue };
        if id == me {
            continue;
        }
        let Some(conn) = live.get(&id) else { continue };
        let prev = mem.lent.get(&id_str).cloned();
        let due = match &prev {
            None => true,
            Some(r) if r.url != url => true,
            Some(r) if r.accepted => r.expires_at <= now + RENEW_BEFORE,
            Some(r) => now >= r.retry_at,
        };
        if !due {
            continue;
        }
        if let Some(r) = &prev
            && r.accepted
            && r.url != url
        {
            let _ = withdraw_relay(conn, &r.url).await;
        }
        let card = match mgr.auto_card(&id_str, &format!("借给 {}", dev.name), url, LEND_TTL, Some(node.me.name.clone())) {
            Ok(card) => card,
            Err(e) => {
                warn!("签自动借出的名片失败：{e:#}");
                return;
            }
        };
        let offered_exp = card.expires_at_unix.unwrap_or(now + LEND_TTL);
        let record = match push_relay_offer(conn, card).await {
            Ok(Some(reply)) => LentRecord {
                name: dev.name.clone(),
                url: url.to_string(),
                accepted: reply.accepted,
                message: reply.message,
                at: now,
                expires_at: reply.expires_at.unwrap_or(offered_exp),
                retry_at: if reply.accepted { 0 } else { now + RETRY_REFUSED },
            },
            Ok(None) => LentRecord {
                name: dev.name.clone(),
                url: url.to_string(),
                accepted: false,
                message: Some("对方的 P2PCLI 版本太旧，不支持自动借出".into()),
                at: now,
                expires_at: 0,
                retry_at: now + RETRY_REFUSED,
            },
            Err(e) => LentRecord {
                message: Some(format!("推送失败，稍后再试：{e:#}")),
                retry_at: now + RETRY_ERROR,
                ..prev.unwrap_or(LentRecord {
                    name: dev.name.clone(),
                    url: url.to_string(),
                    accepted: false,
                    message: None,
                    at: now,
                    expires_at: 0,
                    retry_at: 0,
                })
            },
        };
        if record.accepted {
            info!(to = %record.name, url, "已自动借出中继");
        }
        mem.lent.insert(id_str, record);
    }
}

/// 收回借出去的中继：测不通了、关了分享。对方不在线的没法通知，它那边连不上会自己用别的中继
#[cfg(desktop)]
async fn withdraw_lent(node: &p2pcli_core::node::Node, mem: &mut AutoShareMem) {
    if mem.lent.is_empty() {
        return;
    }
    let live: std::collections::HashMap<String, _> = node
        .prober
        .live_connections()
        .into_iter()
        .map(|(id, conn, _)| (id.to_string(), conn))
        .collect();
    for (id, r) in std::mem::take(&mut mem.lent) {
        if r.accepted
            && let Some(conn) = live.get(&id)
        {
            let _ = p2pcli_core::presence::withdraw_relay(conn, &r.url).await;
            info!(to = %r.name, "已收回借出的中继");
        }
    }
}

/// 关分享之前：把借出去的都收回（最多等几秒，不耽误关）。后台任务正忙着请好友测、占着记录时不等它，
/// 它下一轮看到中继停了会自己收回
#[cfg(desktop)]
pub(crate) async fn withdraw_before_stop(node: &p2pcli_core::node::Node) {
    let Ok(mut mem) = tokio::time::timeout(std::time::Duration::from_secs(3), auto_share().mem.lock()).await else {
        return;
    };
    let _ = tokio::time::timeout(std::time::Duration::from_secs(8), withdraw_lent(node, &mut mem)).await;
    *mem = AutoShareMem::default();
}

#[tauri::command]
pub(crate) fn respond_hop_request(state: State<'_, AppState>, id: u64, allow: bool) {
    if let Some(tx) = state.delegate.pending_hops.lock().unwrap().remove(&id) {
        let _ = tx.send(allow);
    }
}

#[tauri::command]
pub(crate) fn friend_hop_stop_session(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: u64,
) -> bool {
    let stopped = state.node().stop_hop_session(session_id);
    let _ = app.emit("friend-relay-changed", ());
    stopped
}

async fn resolve_peer_input(
    node: &p2pcli_core::node::Node,
    raw: &str,
) -> Result<(iroh::EndpointAddr, Option<String>, Option<String>, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请填写设备码、公钥或连接票据".into());
    }
    if p2pcli_core::ticket::is_connect_ticket(trimmed) {
        let ticket = p2pcli_core::ticket::parse_connect_ticket(trimmed)
            .map_err(|e| format!("连接票据格式不对：{e:#}"))?;
        let name = ticket
            .name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let password = ticket
            .password
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        return Ok((ticket.to_endpoint_addr(), name, None, password));
    }
    if let Some(code) = crate::normalize_code(trimmed) {
        let recent = node.recent.get(&code);
        let expected = recent
            .as_ref()
            .and_then(|d| d.endpoint_id.parse::<iroh::EndpointId>().ok());
        if let Some(rdv) = &node.rdv {
            match rdv.lookup_expected(&code, expected).await {
                Ok(RdvResponse::Found {
                    endpoint_id,
                    name,
                    online,
                    addr,
                    ..
                }) => {
                    if let Some(prev) = &recent
                        && prev.endpoint_id != endpoint_id.to_string()
                    {
                        return Err("这个设备码对应的设备身份与历史记录不一致，已阻止连接".into());
                    }
                    if !online {
                        return Err("目标设备当前不在线".into());
                    }
                    let resolved = addr
                        .filter(|a| a.id == endpoint_id)
                        .unwrap_or_else(|| iroh::EndpointAddr::new(endpoint_id));
                    return Ok((resolved, Some(name), Some(code), None));
                }
                Ok(RdvResponse::NotFound) => {
                    if let Some(prev) = recent
                        && let Ok(ep_id) = prev.endpoint_id.parse::<iroh::EndpointId>()
                    {
                        return Ok((
                            iroh::EndpointAddr::new(ep_id),
                            Some(prev.name),
                            Some(code),
                            None,
                        ));
                    }
                    return Err("牵线服务器上查不到该设备码".into());
                }
                Ok(RdvResponse::Error { message }) => return Err(message),
                Ok(other) => return Err(format!("牵线服务器返回意外结果：{other:?}")),
                Err(e) => {
                    if let Some(prev) = recent
                        && let Ok(ep_id) = prev.endpoint_id.parse::<iroh::EndpointId>()
                    {
                        return Ok((
                            iroh::EndpointAddr::new(ep_id),
                            Some(prev.name),
                            Some(code),
                            None,
                        ));
                    }
                    return Err(format!("{e:#}"));
                }
            }
        }
        if let Some(prev) = recent
            && let Ok(ep_id) = prev.endpoint_id.parse::<iroh::EndpointId>()
        {
            return Ok((
                iroh::EndpointAddr::new(ep_id),
                Some(prev.name),
                Some(code),
                None,
            ));
        }
        return Err("没有配置牵线服务器，且连接历史里找不到该设备码".into());
    }
    if !trimmed.contains('@')
        && let Ok(ep_id) = trimmed.parse::<iroh::EndpointId>()
    {
        let recent = node
            .recent
            .list()
            .into_iter()
            .find(|d| d.endpoint_id == ep_id.to_string());
        let name = recent.as_ref().map(|d| d.name.clone());
        let code = recent.map(|d| d.code).filter(|c| !c.is_empty());
        return Ok((iroh::EndpointAddr::new(ep_id), name, code, None));
    }
    let addr = crate::parse_server(trimmed).map_err(|_| "请填写有效的 9 位设备码、64 位公钥或连接票据".to_string())?;
    Ok((addr, None, None, None))
}

#[tauri::command]
pub(crate) async fn friend_hop_register_standby(
    state: State<'_, AppState>,
    helper: String,
) -> Result<(), String> {
    let node = state.node();
    let (helper_addr, _, _, _) = resolve_peer_input(&node, &helper).await?;
    node.register_hop_standby(helper_addr)
        .await
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub(crate) async fn connect_via_hop(
    app: AppHandle,
    state: State<'_, AppState>,
    helper: String,
    target: String,
    password: Option<String>,
    mutual: Option<bool>,
) -> Result<Connected, ConnectFail> {
    let node = state.node();
    let (helper_addr, _, _, _) = resolve_peer_input(&node, &helper)
        .await
        .map_err(|message| ConnectFail {
            reject: None,
            message,
        })?;
    let (target_addr, target_name, target_code, ticket_pw) = resolve_peer_input(&node, &target)
        .await
        .map_err(|message| ConnectFail {
            reject: None,
            message,
        })?;
    let effective_pw = password
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .or(ticket_pw);
    let target_addrs: Vec<SocketAddr> = target_addr.ip_addrs().copied().collect();
    let remote = node
        .connect_via_hop(
            helper_addr,
            target_addr.id,
            target_addrs,
            effective_pw,
            target_name,
        )
        .await
        .map_err(|e| match e {
            p2pcli_core::client::ConnectError::Rejected(c) => ConnectFail {
                reject: Some(c),
                message: c.describe().into(),
            },
            other => ConnectFail {
                reject: None,
                message: other.to_string(),
            },
        })?;
    let connected = crate::register_remote_connection(
        app,
        &state,
        std::sync::Arc::new(remote),
        target_code,
        mutual.unwrap_or(false),
    );
    Ok(connected)
}
