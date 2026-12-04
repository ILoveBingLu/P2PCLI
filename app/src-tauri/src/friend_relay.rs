//! 好友本机共享中继、P2P 一键借出/采用名片，以及 Peer-Assisted 加密跳板（ALPN_HOP）的 Tauri 命令。

use std::net::SocketAddr;

#[cfg(desktop)]
use p2pcli_core::friend_relay::{FriendRelayConfig, FriendRelayStatus, IssuedTokenRecord};
#[cfg(desktop)]
use p2pcli_core::relay::RelayOfferCard;
use p2pcli_core::rendezvous::RdvResponse;
#[cfg(desktop)]
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
#[cfg(desktop)]
use tauri::Manager;
#[cfg(desktop)]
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

#[cfg(desktop)]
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
    } else {
        mgr.stop().await;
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

    let result: Result<(), String> = async {
        let gate = state.config_gate.lock().await;
        let mut next_settings = state.settings.lock().unwrap().clone();
        let mut pool = crate::effective_relay_pool(&next_settings);
        pool.adopt_offer(&req.offer, Some(&req.remote))
            .map_err(|e| format!("{e:#}"))?;
        pool.validate().map_err(|e| format!("{e:#}"))?;
        pool.normalize();
        let urls: Vec<&str> = pool
            .entries
            .iter()
            .filter(|e| e.enabled)
            .map(|e| e.url.trim())
            .filter(|u| !u.is_empty())
            .collect();
        next_settings.relay = (!urls.is_empty()).then(|| urls.join(", "));
        next_settings.relay_pool = Some(pool);
        crate::persist_and_apply_settings(&state, &gate, next_settings, "采用好友中继并刷新网络失败")
            .await?;
        let _ = app.emit("settings-changed", ());
        Ok(())
    }
    .await;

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
        let code = recent.map(|d| d.code);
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
