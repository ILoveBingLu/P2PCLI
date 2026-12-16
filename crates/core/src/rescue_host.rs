//! 被控端临时浏览器救援管理器：
//! - 生成 10 分钟有效的免安装救援口令与 URL（口令仅存在于 URL `#code=` 片段，永不发给中继）
//! - 经由 `p2pcli-server` 盲转接 WebSocket 通道与浏览器执行 ECDH P-256 + PSK 握手
//! - 强制人工点击确认（展示 6 位 E2E 安全校验码 SAS）才开放画面或终端，支持只看模式与随时一键吊销
//! - 吊销、超时或断开时立即释放按键状态、终止所有临时虚拟终端并清除内存中密钥

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use iroh::SecretKey;
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{Connector, client_async_tls_with_config, connect_async_tls_with_config};
use tracing::{debug, info, warn};

use crate::host::{Host, clean_name};
use crate::proto::{Frame, Msg, read_frame, write_data, write_msg};
use crate::pty::serve_terminal;
use crate::rdv_ws::{AUTH_HEADER, auth_header, tls_connector};
use crate::rescue::{
    FRAME_CONTROL, FRAME_TERM_DATA, FRAME_VIDEO, HostToRelay, RESCUE_MAX_TTL_SECS, RelayToHost,
    RescueDecryptor, RescueEncryptor, RescueHostMsg, RescueViewerMsg, RescueViewerText,
    build_rescue_urls, decode_term_payload, derive_psk, encode_term_payload, encode_video_payload,
    format_rescue_code, generate_rescue_code, host_accept_handshake,
};
use crate::screen::{
    CaptureOptions, ColorFormat, CursorInfo, DEFAULT_REFRESH_HZ, DisplayInfo, EncodedFrame,
    HostMsg, InputEvent, MAX_TEXT_INPUT, Quality, ScreenBackend, ScreenCapture, ScreenOpen,
    ScreenStarted, VideoCodec, VideoConfig, ViewerMsg,
};
use crate::screen_keys::{KeyProfile, KeyTranslator, KeyboardKind};
use crate::store::now_secs;

const APPROVAL_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ACTIVE_VIEWERS: usize = 4;
const MAX_TERMS_PER_VIEWER: usize = 4;
const MAX_INFLIGHT_VIDEO_FRAMES: usize = 4;

#[derive(Debug, Clone, Serialize)]
pub struct RescueApprovalRequest {
    pub id: u64,
    pub viewer_id: u32,
    pub viewer_label: String,
    pub remote_ip: Option<String>,
    pub sas_code: String,
    pub view_only_forced: bool,
    pub requested_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RescueApprovalDecision {
    Deny,
    Allow { control: bool },
}

#[derive(Debug, Clone, Serialize)]
pub struct RescueActiveViewer {
    pub viewer_id: u32,
    pub viewer_label: String,
    pub remote_ip: Option<String>,
    pub sas_code: String,
    pub control: bool,
    pub connected_at: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RescueSessionStatus {
    pub active: bool,
    pub server_url: Option<String>,
    pub viewer_url: Option<String>,
    pub passcode: Option<String>,
    pub room_id: Option<String>,
    pub created_at_unix: Option<u64>,
    pub expires_at_unix: Option<u64>,
    pub remaining_secs: u64,
    pub view_only: bool,
    pub viewers: Vec<RescueActiveViewer>,
    pub pending: Vec<RescueApprovalRequest>,
    pub error: Option<String>,
}

pub trait RescueHostCallbacks: Send + Sync + 'static {
    fn on_approval_request(&self, _req: RescueApprovalRequest) {}
    fn on_approval_cancelled(&self, _id: u64) {}
    fn on_status_changed(&self) {}
}

pub struct NoopRescueCallbacks;
impl RescueHostCallbacks for NoopRescueCallbacks {}

pub struct RescueStartParams {
    pub server_url: String,
    pub host: Arc<Host>,
    pub secret_key: SecretKey,
    pub host_name: String,
    pub host_platform: String,
    pub proxy: Option<url::Url>,
    pub view_only: bool,
    pub ttl_secs: u64,
}

enum OutFrame {
    Control(RescueHostMsg),
    Video(Vec<u8>),
    TermData { term_id: u32, data: Vec<u8> },
}

struct PendingApprovalEntry {
    req: RescueApprovalRequest,
    tx: oneshot::Sender<RescueApprovalDecision>,
}

struct ActiveSessionState {
    session_id: u64,
    server_url: String,
    viewer_url: Option<String>,
    passcode: Option<String>,
    room_id: String,
    psk: [u8; 32],
    created_at_unix: u64,
    expires_at_unix: u64,
    expires_at: Instant,
    passcode_expired: bool,
    view_only: bool,
    revoked: bool,
    viewers: HashMap<u32, RescueActiveViewer>,
    pending: HashMap<u64, PendingApprovalEntry>,
    ws_out: mpsc::UnboundedSender<Message>,
    viewer_outs: HashMap<u32, mpsc::UnboundedSender<OutFrame>>,
    task: Option<AbortHandle>,
    /// 开会话时所在的 tokio 运行时。吊销、踢人是从界面的同步命令（主线程，没有运行时）调过来的，
    /// 收尾的延时任务要放回这个运行时里跑，直接 tokio::spawn 会 panic，软件闪退
    rt: tokio::runtime::Handle,
}

struct Inner {
    next_session_id: AtomicU64,
    next_req_id: AtomicU64,
    callbacks: Arc<dyn RescueHostCallbacks>,
    session: Mutex<Option<ActiveSessionState>>,
    last_error: Mutex<Option<String>>,
}

pub struct RescueHostManager {
    inner: Arc<Inner>,
}

impl RescueHostManager {
    pub fn new(callbacks: Arc<dyn RescueHostCallbacks>) -> Self {
        Self {
            inner: Arc::new(Inner {
                next_session_id: AtomicU64::new(1),
                next_req_id: AtomicU64::new(1),
                callbacks,
                session: Mutex::new(None),
                last_error: Mutex::new(None),
            }),
        }
    }

    /// 发起新的 10 分钟免装临时救援会话（会先自动吊销旧会话）
    pub async fn start_session(&self, params: RescueStartParams) -> Result<RescueSessionStatus> {
        let clamped_secs = params.ttl_secs.clamp(1, RESCUE_MAX_TTL_SECS);
        self.start_session_with_duration(params, Duration::from_secs(clamped_secs))
            .await
    }

    /// 启动指定持续时间的救援会话（上限 600 秒；供短超时测试快速验证过期逻辑）
    pub async fn start_session_with_duration(
        &self,
        params: RescueStartParams,
        ttl: Duration,
    ) -> Result<RescueSessionStatus> {
        let max_dur = Duration::from_secs(RESCUE_MAX_TTL_SECS);
        let ttl = ttl.clamp(Duration::from_millis(50), max_dur);
        let server_ttl_secs = ttl.as_secs().max(1).min(RESCUE_MAX_TTL_SECS);

        self.revoke();

        let code = generate_rescue_code();
        let urls = build_rescue_urls(&params.server_url, &code, server_ttl_secs)?;
        let psk = derive_psk(&code);
        let formatted_code = format_rescue_code(&code);

        let ws = connect_rescue_host_ws(&urls.host_ws_url, &params.secret_key, params.proxy.as_ref()).await?;
        let (mut sink, mut stream) = ws.split();

        let (ws_out_tx, mut ws_out_rx) = mpsc::unbounded_channel::<Message>();
        let writer_handle = tokio::spawn(async move {
            while let Some(msg) = ws_out_rx.recv().await {
                let is_close = matches!(msg, Message::Close(_));
                if sink.send(msg).await.is_err() || is_close {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        // 等待服务器确认 RoomReady，确保口令返回界面时房间已可接入
        let server_expires_unix = loop {
            match tokio::time::timeout(Duration::from_secs(10), stream.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => {
                    match serde_json::from_str::<RelayToHost>(&text) {
                        Ok(RelayToHost::RoomReady { expires_at_unix, .. }) => break expires_at_unix,
                        Ok(RelayToHost::Error { message }) => {
                            writer_handle.abort();
                            bail!("{message}");
                        }
                        Ok(_) => {}
                        Err(e) => debug!("等待 RoomReady 时忽略无法解析的消息：{e}"),
                    }
                }
                Ok(Some(Ok(Message::Close(frame)))) => {
                    writer_handle.abort();
                    let reason = frame
                        .map(|f| f.reason.to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "救援中继关闭了连接".into());
                    bail!("{reason}");
                }
                Ok(Some(Ok(_))) => {}
                Ok(Some(Err(e))) => {
                    writer_handle.abort();
                    bail!("连接救援中继失败：{e}");
                }
                Ok(None) => {
                    writer_handle.abort();
                    bail!("救援中继连接已关闭");
                }
                Err(_) => {
                    writer_handle.abort();
                    bail!("等待救援中继分配房间超时");
                }
            }
        };

        let now_unix = now_secs();
        let now_inst = Instant::now();
        let expires_at = now_inst + ttl;
        let expires_at_unix = server_expires_unix.min(now_unix.saturating_add(server_ttl_secs));
        let session_id = self.inner.next_session_id.fetch_add(1, Ordering::Relaxed);

        {
            let mut err_slot = self.inner.last_error.lock().unwrap();
            *err_slot = None;
        }

        {
            let mut guard = self.inner.session.lock().unwrap();
            *guard = Some(ActiveSessionState {
                session_id,
                server_url: urls.server_origin.clone(),
                viewer_url: Some(urls.viewer_url.clone()),
                passcode: Some(formatted_code),
                room_id: urls.room_id.clone(),
                psk,
                created_at_unix: now_unix,
                expires_at_unix,
                expires_at,
                passcode_expired: false,
                view_only: params.view_only,
                revoked: false,
                viewers: HashMap::new(),
                pending: HashMap::new(),
                ws_out: ws_out_tx.clone(),
                viewer_outs: HashMap::new(),
                task: None,
                rt: tokio::runtime::Handle::current(),
            });
        }

        let inner = self.inner.clone();
        let host = params.host;
        let host_name = params.host_name;
        let host_platform = params.host_platform;
        let view_only = params.view_only;
        let room_id = urls.room_id;

        let task = tokio::spawn(async move {
            run_host_room_loop(
                inner,
                session_id,
                room_id,
                host,
                host_name,
                host_platform,
                view_only,
                expires_at,
                ws_out_tx,
                stream,
                writer_handle,
            )
            .await;
        });

        if let Some(s) = self.inner.session.lock().unwrap().as_mut()
            && s.session_id == session_id
        {
            s.task = Some(task.abort_handle());
        }

        self.inner.callbacks.on_status_changed();
        Ok(self.status())
    }

    pub fn respond_approval(&self, req_id: u64, allow: bool, control: bool) -> bool {
        let decision = if allow {
            RescueApprovalDecision::Allow { control }
        } else {
            RescueApprovalDecision::Deny
        };
        let entry = {
            let mut guard = self.inner.session.lock().unwrap();
            guard.as_mut().and_then(|s| s.pending.remove(&req_id))
        };
        let Some(entry) = entry else {
            return false;
        };
        let sent = entry.tx.send(decision).is_ok();
        self.inner.callbacks.on_status_changed();
        sent
    }

    pub fn kick_viewer(&self, viewer_id: u32) -> bool {
        let (ws_out, viewer_out, viewer_name, rt) = {
            let mut guard = self.inner.session.lock().unwrap();
            let Some(s) = guard.as_mut() else {
                return false;
            };
            let removed = s.viewers.remove(&viewer_id);
            let out = s.viewer_outs.remove(&viewer_id);
            let name = removed.map(|v| v.viewer_label);
            (s.ws_out.clone(), out, name, s.rt.clone())
        };
        if viewer_out.is_none() && viewer_name.is_none() {
            return false;
        }
        if let Some(tx) = viewer_out {
            let _ = tx.send(OutFrame::Control(RescueHostMsg::Revoked {
                reason: "被控端已断开当前救援连接".into(),
            }));
        }
        rt.spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            send_relay_text(
                &ws_out,
                &HostToRelay::KickViewer {
                    viewer_id,
                    reason: "被控端已踢出".into(),
                },
            );
        });
        self.inner.callbacks.on_status_changed();
        true
    }

    pub fn revoke(&self) {
        let removed = {
            let mut guard = self.inner.session.lock().unwrap();
            let Some(mut s) = guard.take() else {
                return;
            };
            s.revoked = true;
            s.psk.fill(0);
            s.passcode = None;
            s.viewer_url = None;
            Some(s)
        };
        if let Some(mut s) = removed {
            for (req_id, entry) in s.pending.drain() {
                let _ = entry.tx.send(RescueApprovalDecision::Deny);
                self.inner.callbacks.on_approval_cancelled(req_id);
            }
            for (_, tx) in s.viewer_outs.drain() {
                let _ = tx.send(OutFrame::Control(RescueHostMsg::Revoked {
                    reason: "临时救援口令已被被控端一键吊销".into(),
                }));
            }
            if let Ok(text) = serde_json::to_string(&HostToRelay::Revoke) {
                let _ = s.ws_out.send(Message::Text(text.into()));
            }
            let _ = s.ws_out.send(Message::Close(None));
            if let Some(abort) = s.task.take() {
                let ws_out = s.ws_out.clone();
                s.rt.spawn(async move {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    let _ = ws_out.send(Message::Close(None));
                    abort.abort();
                });
            }
            self.inner.callbacks.on_status_changed();
        }
    }

    pub fn status(&self) -> RescueSessionStatus {
        let error = self.inner.last_error.lock().unwrap().clone();
        let guard = self.inner.session.lock().unwrap();
        let Some(s) = guard.as_ref() else {
            return RescueSessionStatus {
                error,
                ..Default::default()
            };
        };
        let now = Instant::now();
        let remaining_secs = if s.passcode_expired || now >= s.expires_at {
            0
        } else {
            s.expires_at.duration_since(now).as_secs().max(1)
        };
        let mut viewers: Vec<_> = s.viewers.values().cloned().collect();
        viewers.sort_by_key(|v| v.viewer_id);
        let mut pending: Vec<_> = s.pending.values().map(|p| p.req.clone()).collect();
        pending.sort_by_key(|p| p.id);
        RescueSessionStatus {
            active: true,
            server_url: Some(s.server_url.clone()),
            viewer_url: if remaining_secs > 0 { s.viewer_url.clone() } else { None },
            passcode: if remaining_secs > 0 { s.passcode.clone() } else { None },
            room_id: Some(s.room_id.clone()),
            created_at_unix: Some(s.created_at_unix),
            expires_at_unix: Some(s.expires_at_unix),
            remaining_secs,
            view_only: s.view_only,
            viewers,
            pending,
            error,
        }
    }
}

async fn connect_rescue_host_ws(
    ws_url: &str,
    secret_key: &SecretKey,
    proxy: Option<&url::Url>,
) -> Result<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>> {
    let mut req = ws_url.into_client_request().context("救援服务器地址格式不对")?;
    let host_hdr = req
        .uri()
        .authority()
        .map(|a| a.as_str().to_string())
        .ok_or_else(|| anyhow!("救援服务器地址里没有主机名"))?;
    let auth = auth_header(secret_key, &host_hdr, now_secs());
    req.headers_mut().insert(AUTH_HEADER, auth.parse()?);
    let connector = if ws_url.starts_with("wss://") {
        tls_connector()?
    } else {
        Connector::Plain
    };
    let (ws, _) = if let Some(proxy) = proxy {
        let port = req
            .uri()
            .port_u16()
            .unwrap_or(if ws_url.starts_with("wss://") { 443 } else { 80 });
        let host = req.uri().host().ok_or_else(|| anyhow!("救援服务器地址缺少主机"))?;
        let authority = format!("{host}:{port}");
        let stream = crate::proxy::tunnel(proxy, &authority).await?;
        client_async_tls_with_config(req, stream, None, Some(connector))
            .await
            .map_err(|e| anyhow!("通过代理连接救援中继失败：{e}"))?
    } else {
        connect_async_tls_with_config(req, None, true, Some(connector))
            .await
            .map_err(|e| anyhow!("连不上救援中继服务器：{e}"))?
    };
    Ok(ws)
}

struct ViewerRuntime {
    dec: Option<RescueDecryptor>,
    approved: bool,
    control: bool,
    out_tx: mpsc::UnboundedSender<OutFrame>,
    dispatch_tx: Option<mpsc::UnboundedSender<RescueViewerMsg>>,
    term_inputs: HashMap<u32, mpsc::UnboundedSender<TermBridgeCmd>>,
    encrypt_task: Option<tokio::task::JoinHandle<()>>,
    dispatch_task: Option<AbortHandle>,
    remote_ip: Option<String>,
    pending_req_id: Option<u64>,
    approval_task: Option<AbortHandle>,
}

impl ViewerRuntime {
    fn shutdown(mut self) {
        if let Some(h) = self.approval_task.take() {
            h.abort();
        }
        if let Some(h) = self.dispatch_task.take() {
            h.abort();
        }
        self.term_inputs.clear();
        if let Some(h) = self.encrypt_task.take() {
            h.abort();
        }
    }

    fn reject_and_kick(
        mut self,
        reason: String,
        ws_out: mpsc::UnboundedSender<Message>,
        viewer_id: u32,
        kick_reason: String,
    ) {
        if let Some(h) = self.approval_task.take() {
            h.abort();
        }
        if let Some(h) = self.dispatch_task.take() {
            h.abort();
        }
        self.term_inputs.clear();
        let _ = self.out_tx.send(OutFrame::Control(RescueHostMsg::Rejected { reason }));
        drop(self.out_tx);
        let enc = self.encrypt_task.take();
        tokio::spawn(async move {
            if let Some(h) = enc {
                let _ = tokio::time::timeout(Duration::from_millis(250), h).await;
            }
            send_relay_text(
                &ws_out,
                &HostToRelay::KickViewer {
                    viewer_id,
                    reason: kick_reason,
                },
            );
        });
    }
}

enum TermBridgeCmd {
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

#[allow(clippy::too_many_arguments)]
async fn run_host_room_loop(
    inner: Arc<Inner>,
    session_id: u64,
    room_id: String,
    host: Arc<Host>,
    host_name: String,
    host_platform: String,
    view_only: bool,
    expires_at: Instant,
    ws_out: mpsc::UnboundedSender<Message>,
    mut stream: futures_util::stream::SplitStream<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
    writer_handle: tokio::task::JoinHandle<()>,
) {
    let (internal_tx, mut internal_rx) = mpsc::unbounded_channel::<InternalHostEvent>();
    let mut runtimes: HashMap<u32, ViewerRuntime> = HashMap::new();
    let mut expired_notified = false;
    let expiry_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(expires_at));
    tokio::pin!(expiry_sleep);

    loop {
        tokio::select! {
            _ = &mut expiry_sleep, if !expired_notified => {
                expired_notified = true;
                let mut should_close_room = false;
                let mut cancelled_reqs = Vec::new();
                {
                    let mut guard = inner.session.lock().unwrap();
                    if let Some(s) = guard.as_mut().filter(|s| s.session_id == session_id) {
                        s.passcode_expired = true;
                        s.psk.fill(0);
                        s.passcode = None;
                        s.viewer_url = None;
                        for (req_id, entry) in s.pending.drain() {
                            let _ = entry.tx.send(RescueApprovalDecision::Deny);
                            cancelled_reqs.push(req_id);
                        }
                        if s.viewers.is_empty() {
                            should_close_room = true;
                        }
                    }
                }
                for req_id in cancelled_reqs {
                    inner.callbacks.on_approval_cancelled(req_id);
                }
                let unapproved_ids: Vec<u32> = runtimes
                    .iter()
                    .filter(|(_, rt)| !rt.approved)
                    .map(|(id, _)| *id)
                    .collect();
                for vid in unapproved_ids {
                    if let Some(rt) = runtimes.remove(&vid) {
                        rt.reject_and_kick(
                            "救援口令已过期".into(),
                            ws_out.clone(),
                            vid,
                            "救援口令已过期".into(),
                        );
                    } else {
                        send_relay_text(&ws_out, &HostToRelay::KickViewer {
                            viewer_id: vid,
                            reason: "救援口令已过期".into(),
                        });
                    }
                }
                inner.callbacks.on_status_changed();
                if should_close_room {
                    info!(room = %room_id, "临时救援口令已过期，自动关闭房间");
                    send_relay_text(&ws_out, &HostToRelay::Revoke);
                    let _ = ws_out.send(Message::Close(None));
                    break;
                }
            }
            ev = internal_rx.recv() => {
                let Some(ev) = ev else { break };
                match ev {
                    InternalHostEvent::ApprovalDone { viewer_id, req_id, sas_code, viewer_label, decision } => {
                        let Some(rt) = runtimes.get_mut(&viewer_id) else {
                            continue;
                        };
                        rt.pending_req_id = None;
                        rt.approval_task = None;
                        match decision {
                            RescueApprovalDecision::Deny => {
                                if let Some(rt) = runtimes.remove(&viewer_id) {
                                    rt.reject_and_kick(
                                        "被控端已拒绝或超时未确认本次救援连接".into(),
                                        ws_out.clone(),
                                        viewer_id,
                                        "被控端已拒绝".into(),
                                    );
                                } else {
                                    send_relay_text(&ws_out, &HostToRelay::KickViewer {
                                        viewer_id,
                                        reason: "被控端已拒绝".into(),
                                    });
                                }
                                inner.callbacks.on_status_changed();
                            }
                            RescueApprovalDecision::Allow { control: allow_ctrl } => {
                                let final_ctrl = allow_ctrl && !view_only;
                                rt.approved = true;
                                rt.control = final_ctrl;
                                let screen_supported = host.screen_backend().is_some();
                                let (d_tx, d_rx) = mpsc::unbounded_channel();
                                let d_host = host.clone();
                                let d_out = rt.out_tx.clone();
                                let d_internal = internal_tx.clone();
                                let d_task = tokio::spawn(run_viewer_dispatch(
                                    viewer_id,
                                    final_ctrl,
                                    d_host,
                                    d_out,
                                    d_rx,
                                    d_internal,
                                ));
                                rt.dispatch_tx = Some(d_tx);
                                rt.dispatch_task = Some(d_task.abort_handle());

                                let active_view = RescueActiveViewer {
                                    viewer_id,
                                    viewer_label,
                                    remote_ip: rt.remote_ip.clone(),
                                    sas_code,
                                    control: final_ctrl,
                                    connected_at: now_secs(),
                                };
                                {
                                    let mut guard = inner.session.lock().unwrap();
                                    if let Some(s) = guard.as_mut().filter(|s| s.session_id == session_id) {
                                        s.pending.remove(&req_id);
                                        s.viewers.insert(viewer_id, active_view);
                                        s.viewer_outs.insert(viewer_id, rt.out_tx.clone());
                                    }
                                }
                                let _ = rt.out_tx.send(OutFrame::Control(RescueHostMsg::Approved {
                                    control: final_ctrl,
                                    transport: "wss_e2e".into(),
                                    host_name: host_name.clone(),
                                    host_platform: host_platform.clone(),
                                    screen_supported,
                                    term_supported: final_ctrl,
                                }));
                                inner.callbacks.on_status_changed();
                            }
                        }
                    }
                    InternalHostEvent::RegisterTerm { viewer_id, term_id, cmd_tx } => {
                        if let Some(rt) = runtimes.get_mut(&viewer_id) {
                            rt.term_inputs.insert(term_id, cmd_tx);
                        }
                    }
                    InternalHostEvent::UnregisterTerm { viewer_id, term_id } => {
                        if let Some(rt) = runtimes.get_mut(&viewer_id) {
                            rt.term_inputs.remove(&term_id);
                        }
                    }
                }
            }
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(text))) => {
                    let Ok(relay_msg) = serde_json::from_str::<RelayToHost>(&text) else {
                        debug!("忽略无法解析的中继文本消息");
                        continue;
                    };
                    match relay_msg {
                        RelayToHost::ViewerJoined { viewer_id, client_ip } => {
                            if runtimes.len() >= MAX_ACTIVE_VIEWERS {
                                send_relay_text(&ws_out, &HostToRelay::KickViewer {
                                    viewer_id,
                                    reason: "同时在线的临时救援连接已达上限".into(),
                                });
                                continue;
                            }
                            let (dummy_tx, _dummy_rx) = mpsc::unbounded_channel();
                            runtimes.insert(viewer_id, ViewerRuntime {
                                dec: None,
                                approved: false,
                                control: false,
                                out_tx: dummy_tx,
                                dispatch_tx: None,
                                term_inputs: HashMap::new(),
                                encrypt_task: None,
                                dispatch_task: None,
                                remote_ip: client_ip,
                                pending_req_id: None,
                                approval_task: None,
                            });
                        }
                        RelayToHost::ViewerText { viewer_id, payload } => {
                            match runtimes.get(&viewer_id) {
                                None => {
                                    continue;
                                }
                                Some(rt)
                                    if rt.dec.is_some()
                                        || rt.pending_req_id.is_some()
                                        || rt.approved =>
                                {
                                    send_viewer_error(
                                        &ws_out,
                                        viewer_id,
                                        "duplicate_handshake",
                                        "该连接已完成握手，忽略重复握手请求",
                                    );
                                    continue;
                                }
                                Some(_) => {}
                            }
                            let hello: RescueViewerText = match serde_json::from_str(&payload) {
                                Ok(h) => h,
                                Err(_) => {
                                    send_viewer_error(&ws_out, viewer_id, "bad_handshake", "握手报文格式错误");
                                    continue;
                                }
                            };
                            let (psk_opt, expired, active_count) = {
                                let guard = inner.session.lock().unwrap();
                                match guard.as_ref().filter(|s| s.session_id == session_id) {
                                    Some(s) => (
                                        Some(s.psk),
                                        s.passcode_expired || s.revoked || Instant::now() >= s.expires_at,
                                        s.viewers.len() + s.pending.len(),
                                    ),
                                    None => (None, true, 0),
                                }
                            };
                            if expired || psk_opt.is_none() {
                                send_viewer_error(&ws_out, viewer_id, "expired", "临时救援口令已过期或已吊销");
                                send_relay_text(&ws_out, &HostToRelay::KickViewer {
                                    viewer_id,
                                    reason: "救援口令已过期".into(),
                                });
                                if let Some(rt) = runtimes.remove(&viewer_id) {
                                    rt.shutdown();
                                }
                                continue;
                            }
                            if active_count >= MAX_ACTIVE_VIEWERS {
                                send_viewer_error(&ws_out, viewer_id, "room_full", "当前救援连接数已达上限");
                                continue;
                            }
                            let psk = psk_opt.unwrap();
                            match host_accept_handshake(
                                &psk,
                                &room_id,
                                &hello,
                                Some(host_name.clone()),
                                Some(host_platform.clone()),
                            ) {
                                Ok((server_hello, cipher, sas_code, raw_label)) => {
                                    let (enc, dec) = cipher.split();
                                    let (out_tx, out_rx) = mpsc::unbounded_channel();
                                    let enc_task = tokio::spawn(run_viewer_encrypt_writer(
                                        viewer_id,
                                        enc,
                                        out_rx,
                                        ws_out.clone(),
                                    ));
                                    let label = raw_label
                                        .as_deref()
                                        .map(clean_name)
                                        .unwrap_or_else(|| "临时浏览器".into());
                                    let req_id = inner.next_req_id.fetch_add(1, Ordering::Relaxed);
                                    let remote_ip = runtimes.get(&viewer_id).and_then(|r| r.remote_ip.clone());
                                    let approval_req = RescueApprovalRequest {
                                        id: req_id,
                                        viewer_id,
                                        viewer_label: label.clone(),
                                        remote_ip,
                                        sas_code: sas_code.clone(),
                                        view_only_forced: view_only,
                                        requested_at: now_secs(),
                                    };
                                    let (tx, rx) = oneshot::channel();
                                    {
                                        let mut guard = inner.session.lock().unwrap();
                                        if let Some(s) = guard.as_mut().filter(|s| s.session_id == session_id) {
                                            s.pending.insert(req_id, PendingApprovalEntry {
                                                req: approval_req.clone(),
                                                tx,
                                            });
                                        }
                                    }

                                    let cb_inner = inner.clone();
                                    let cb_tx = internal_tx.clone();
                                    let approval_task = tokio::spawn(async move {
                                        let decision = match tokio::time::timeout(APPROVAL_TIMEOUT, rx).await {
                                            Ok(Ok(d)) => d,
                                            _ => {
                                                let removed = {
                                                    let mut guard = cb_inner.session.lock().unwrap();
                                                    guard.as_mut().and_then(|s| s.pending.remove(&req_id)).is_some()
                                                };
                                                if removed {
                                                    cb_inner.callbacks.on_approval_cancelled(req_id);
                                                }
                                                RescueApprovalDecision::Deny
                                            }
                                        };
                                        let _ = cb_tx.send(InternalHostEvent::ApprovalDone {
                                            viewer_id,
                                            req_id,
                                            sas_code,
                                            viewer_label: label,
                                            decision,
                                        });
                                    });

                                    if let Some(prev) = runtimes.insert(viewer_id, ViewerRuntime {
                                        dec: Some(dec),
                                        approved: false,
                                        control: false,
                                        out_tx,
                                        dispatch_tx: None,
                                        term_inputs: HashMap::new(),
                                        encrypt_task: Some(enc_task),
                                        dispatch_task: None,
                                        remote_ip: approval_req.remote_ip.clone(),
                                        pending_req_id: Some(req_id),
                                        approval_task: Some(approval_task.abort_handle()),
                                    }) {
                                        prev.shutdown();
                                    }

                                    if let Ok(hello_json) = serde_json::to_string(&server_hello) {
                                        send_relay_text(&ws_out, &HostToRelay::HostText {
                                            viewer_id,
                                            payload: hello_json,
                                        });
                                    }
                                    inner.callbacks.on_approval_request(approval_req);
                                    inner.callbacks.on_status_changed();
                                }
                                Err(e) => {
                                    warn!(viewer_id, "临时浏览器 E2E 握手校验失败：{e:#}");
                                    send_viewer_error(&ws_out, viewer_id, "bad_passcode", &format!("{e:#}"));
                                    send_relay_text(&ws_out, &HostToRelay::KickViewer {
                                        viewer_id,
                                        reason: "口令校验失败".into(),
                                    });
                                    if let Some(rt) = runtimes.remove(&viewer_id) {
                                        rt.shutdown();
                                    }
                                }
                            }
                        }
                        RelayToHost::ViewerLeft { viewer_id, .. } => {
                            let mut cancelled_req = None;
                            let mut close_after = false;
                            if let Some(rt) = runtimes.remove(&viewer_id) {
                                cancelled_req = rt.pending_req_id;
                                rt.shutdown();
                            }
                            {
                                let mut guard = inner.session.lock().unwrap();
                                if let Some(s) = guard.as_mut().filter(|s| s.session_id == session_id) {
                                    s.viewers.remove(&viewer_id);
                                    s.viewer_outs.remove(&viewer_id);
                                    if let Some(rid) = cancelled_req {
                                        s.pending.remove(&rid);
                                    }
                                    if s.passcode_expired && s.viewers.is_empty() && s.pending.is_empty() {
                                        close_after = true;
                                    }
                                }
                            }
                            if let Some(rid) = cancelled_req {
                                inner.callbacks.on_approval_cancelled(rid);
                            }
                            inner.callbacks.on_status_changed();
                            if close_after {
                                send_relay_text(&ws_out, &HostToRelay::Revoke);
                                let _ = ws_out.send(Message::Close(None));
                                break;
                            }
                        }
                        RelayToHost::Error { message } => {
                            warn!("救援中继返回错误：{message}");
                            *inner.last_error.lock().unwrap() = Some(message);
                            break;
                        }
                        RelayToHost::RoomReady { .. } => {}
                    }
                }
                Some(Ok(Message::Binary(bin))) => {
                    if bin.len() < 4 {
                        continue;
                    }
                    let viewer_id = u32::from_be_bytes(bin[0..4].try_into().unwrap());
                    let wire = &bin[4..];
                    let Some(rt) = runtimes.get_mut(&viewer_id) else {
                        continue;
                    };
                    if !rt.approved {
                        // 未经被控端人工点允许前，严禁处理任何画面或终端控制包
                        continue;
                    }
                    let Some(dec) = rt.dec.as_mut() else {
                        continue;
                    };
                    let (frame_type, payload) = match dec.decrypt(wire) {
                        Ok(res) => res,
                        Err(e) => {
                            warn!(viewer_id, "密文解包失败，断开该救援连接：{e:#}");
                            if let Some(rt) = runtimes.remove(&viewer_id) {
                                rt.shutdown();
                            }
                            send_relay_text(&ws_out, &HostToRelay::KickViewer {
                                viewer_id,
                                reason: "密文校验失败".into(),
                            });
                            continue;
                        }
                    };
                    match frame_type {
                        FRAME_CONTROL => {
                            let Ok(cmd) = serde_json::from_slice::<RescueViewerMsg>(&payload) else {
                                debug!(viewer_id, "忽略未知救援控制消息");
                                continue;
                            };
                            match cmd {
                                RescueViewerMsg::Ping { ts } => {
                                    let _ = rt.out_tx.send(OutFrame::Control(RescueHostMsg::Pong { ts }));
                                }
                                RescueViewerMsg::Disconnect => {
                                    if let Some(rt) = runtimes.remove(&viewer_id) {
                                        rt.shutdown();
                                    }
                                    {
                                        let mut guard = inner.session.lock().unwrap();
                                        if let Some(s) = guard.as_mut().filter(|s| s.session_id == session_id) {
                                            s.viewers.remove(&viewer_id);
                                            s.viewer_outs.remove(&viewer_id);
                                        }
                                    }
                                    send_relay_text(&ws_out, &HostToRelay::KickViewer {
                                        viewer_id,
                                        reason: "浏览器主动断开".into(),
                                    });
                                    inner.callbacks.on_status_changed();
                                }
                                RescueViewerMsg::TermResize { term_id, cols, rows } => {
                                    if rt.control
                                        && let Some(tx) = rt.term_inputs.get(&term_id)
                                    {
                                        let _ = tx.send(TermBridgeCmd::Resize { cols, rows });
                                    }
                                }
                                other => {
                                    if let Some(tx) = &rt.dispatch_tx {
                                        let _ = tx.send(other);
                                    }
                                }
                            }
                        }
                        FRAME_TERM_DATA => {
                            if !rt.control {
                                continue;
                            }
                            if let Ok((term_id, bytes)) = decode_term_payload(&payload)
                                && let Some(tx) = rt.term_inputs.get(&term_id)
                            {
                                let _ = tx.send(TermBridgeCmd::Input(bytes.to_vec()));
                            }
                        }
                        _ => {}
                    }
                }
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                    break;
                }
                Some(Ok(_)) => {}
            }
        }
    }

    // 清理房间与全部在线观看方
    for (_, rt) in runtimes.drain() {
        rt.shutdown();
    }
    let cancelled = {
        let mut guard = inner.session.lock().unwrap();
        if guard.as_ref().is_some_and(|s| s.session_id == session_id) {
            let mut s = guard.take().unwrap();
            s.psk.fill(0);
            s.pending.into_iter().map(|(id, entry)| {
                let _ = entry.tx.send(RescueApprovalDecision::Deny);
                id
            }).collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    };
    for req_id in cancelled {
        inner.callbacks.on_approval_cancelled(req_id);
    }
    let _ = tokio::time::timeout(Duration::from_millis(200), writer_handle).await;
    inner.callbacks.on_status_changed();
}

fn send_relay_text(ws_out: &mpsc::UnboundedSender<Message>, msg: &HostToRelay) {
    if let Ok(text) = serde_json::to_string(msg) {
        let _ = ws_out.send(Message::Text(text.into()));
    }
}

fn send_viewer_error(ws_out: &mpsc::UnboundedSender<Message>, viewer_id: u32, code: &str, message: &str) {
    let err = RescueViewerText::Error {
        code: code.to_string(),
        message: message.to_string(),
    };
    if let Ok(payload) = serde_json::to_string(&err) {
        send_relay_text(ws_out, &HostToRelay::HostText { viewer_id, payload });
    }
}

enum InternalHostEvent {
    ApprovalDone {
        viewer_id: u32,
        req_id: u64,
        sas_code: String,
        viewer_label: String,
        decision: RescueApprovalDecision,
    },
    RegisterTerm {
        viewer_id: u32,
        term_id: u32,
        cmd_tx: mpsc::UnboundedSender<TermBridgeCmd>,
    },
    UnregisterTerm {
        viewer_id: u32,
        term_id: u32,
    },
}

async fn run_viewer_encrypt_writer(
    viewer_id: u32,
    mut enc: RescueEncryptor,
    mut rx: mpsc::UnboundedReceiver<OutFrame>,
    ws_out: mpsc::UnboundedSender<Message>,
) {
    let vid = viewer_id.to_be_bytes();
    while let Some(frame) = rx.recv().await {
        let encrypted = match frame {
            OutFrame::Control(msg) => {
                let Ok(json) = serde_json::to_vec(&msg) else {
                    continue;
                };
                enc.encrypt(FRAME_CONTROL, &json)
            }
            OutFrame::Video(payload) => enc.encrypt(FRAME_VIDEO, &payload),
            OutFrame::TermData { term_id, data } => {
                enc.encrypt(FRAME_TERM_DATA, &encode_term_payload(term_id, &data))
            }
        };
        let Ok(cipher) = encrypted else {
            break;
        };
        let mut wire = Vec::with_capacity(4 + cipher.len());
        wire.extend_from_slice(&vid);
        wire.extend_from_slice(&cipher);
        if ws_out.send(Message::Binary(wire.into())).is_err() {
            break;
        }
    }
}

async fn run_viewer_dispatch(
    viewer_id: u32,
    control: bool,
    host: Arc<Host>,
    out_tx: mpsc::UnboundedSender<OutFrame>,
    mut rx: mpsc::UnboundedReceiver<RescueViewerMsg>,
    internal_tx: mpsc::UnboundedSender<InternalHostEvent>,
) {
    let mut screen_tx: Option<mpsc::UnboundedSender<ViewerMsg>> = None;
    let mut screen_task: Option<AbortHandle> = None;
    let mut terms: HashMap<u32, AbortHandle> = HashMap::new();

    while let Some(cmd) = rx.recv().await {
        match cmd {
            RescueViewerMsg::ScreenStart { open } => {
                if let Some(h) = screen_task.take() {
                    h.abort();
                }
                screen_tx = None;
                let Some(backend) = host.screen_backend() else {
                    let _ = out_tx.send(OutFrame::Control(RescueHostMsg::ScreenEnded {
                        message: Some("当前设备不支持屏幕共享".into()),
                    }));
                    continue;
                };
                let (stx, srx) = mpsc::unbounded_channel();
                screen_tx = Some(stx);
                let out_clone = out_tx.clone();
                let handle = tokio::spawn(async move {
                    if let Err(e) = run_rescue_screen(backend, open, control, out_clone.clone(), srx).await {
                        let _ = out_clone.send(OutFrame::Control(RescueHostMsg::ScreenEnded {
                            message: Some(format!("{e:#}")),
                        }));
                    }
                });
                screen_task = Some(handle.abort_handle());
            }
            RescueViewerMsg::ScreenStop => {
                if let Some(h) = screen_task.take() {
                    h.abort();
                }
                screen_tx = None;
                if control && let Some(backend) = host.screen_backend() {
                    if let Ok(ds) = tokio::task::spawn_blocking({
                        let b = backend.clone();
                        move || b.displays()
                    }).await
                        && let Ok(list) = ds
                        && let Some(first) = list.first()
                    {
                        let _ = backend.inject(&first.id, &InputEvent::ReleaseAll);
                    }
                }
            }
            RescueViewerMsg::ScreenViewer { msg } => {
                if let Some(tx) = &screen_tx {
                    let _ = tx.send(msg);
                }
            }
            RescueViewerMsg::TermOpen { term_id, cols, rows } => {
                if !control {
                    let _ = out_tx.send(OutFrame::Control(RescueHostMsg::TermExit {
                        term_id,
                        code: None,
                        reason: Some("当前救援会话仅允许查看，禁止开启终端".into()),
                    }));
                    continue;
                }
                if terms.len() >= MAX_TERMS_PER_VIEWER && !terms.contains_key(&term_id) {
                    let _ = out_tx.send(OutFrame::Control(RescueHostMsg::TermExit {
                        term_id,
                        code: None,
                        reason: Some("单次救援会话最多同时打开 4 个终端".into()),
                    }));
                    continue;
                }
                if let Some(old) = terms.remove(&term_id) {
                    old.abort();
                }
                let h = spawn_rescue_terminal(
                    viewer_id,
                    term_id,
                    cols,
                    rows,
                    out_tx.clone(),
                    internal_tx.clone(),
                );
                terms.insert(term_id, h);
            }
            RescueViewerMsg::TermClose { term_id } => {
                let _ = internal_tx.send(InternalHostEvent::UnregisterTerm { viewer_id, term_id });
                if let Some(h) = terms.remove(&term_id) {
                    h.abort();
                }
            }
            RescueViewerMsg::TermResize { .. } | RescueViewerMsg::Ping { .. } | RescueViewerMsg::Disconnect => {}
        }
    }

    if let Some(h) = screen_task.take() {
        h.abort();
    }
    for (_, h) in terms.drain() {
        h.abort();
    }
}

fn spawn_rescue_terminal(
    viewer_id: u32,
    term_id: u32,
    cols: u16,
    rows: u16,
    out_tx: mpsc::UnboundedSender<OutFrame>,
    internal_tx: mpsc::UnboundedSender<InternalHostEvent>,
) -> AbortHandle {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<TermBridgeCmd>();
    let _ = internal_tx.send(InternalHostEvent::RegisterTerm {
        viewer_id,
        term_id,
        cmd_tx,
    });

    tokio::spawn(async move {
        let (pty_side, bridge_side) = tokio::io::duplex(256 * 1024);
        let (pty_r, pty_w) = tokio::io::split(pty_side);
        let (mut bridge_r, mut bridge_w) = tokio::io::split(bridge_side);

        let pty_task = tokio::spawn(serve_terminal(pty_r, pty_w, cols, rows, &[]));
        let writer_task = tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                match cmd {
                    TermBridgeCmd::Input(bytes) => {
                        if write_data(&mut bridge_w, &bytes).await.is_err() {
                            break;
                        }
                    }
                    TermBridgeCmd::Resize { cols, rows } => {
                        if write_msg(&mut bridge_w, &Msg::Resize { cols, rows }).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let mut exit_code: Option<u32> = None;
        let mut exit_reason: Option<String> = None;
        loop {
            match read_frame(&mut bridge_r).await {
                Ok(Some(Frame::Msg(Msg::Opened { shell, .. }))) => {
                    let _ = out_tx.send(OutFrame::Control(RescueHostMsg::TermOpened { term_id, shell }));
                }
                Ok(Some(Frame::Data(bytes))) => {
                    if out_tx
                        .send(OutFrame::TermData {
                            term_id,
                            data: bytes.to_vec(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(Some(Frame::Msg(Msg::Exit { code }))) => {
                    exit_code = code;
                    break;
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(e) => {
                    exit_reason = Some(format!("{e:#}"));
                    break;
                }
            }
        }

        writer_task.abort();
        pty_task.abort();
        let _ = internal_tx.send(InternalHostEvent::UnregisterTerm { viewer_id, term_id });
        let _ = out_tx.send(OutFrame::Control(RescueHostMsg::TermExit {
            term_id,
            code: exit_code,
            reason: exit_reason,
        }));
    })
    .abort_handle()
}

fn rescue_quality_max_bitrate(quality: Quality) -> u32 {
    match quality {
        Quality::Sharp => 16_000_000,
        Quality::Balanced => 8_000_000,
        Quality::Smooth => 3_000_000,
    }
}

struct CaptureSlot {
    capture: Arc<dyn ScreenCapture>,
    demand: mpsc::Sender<()>,
    task: AbortHandle,
    frames: mpsc::Receiver<Result<EncodedFrame>>,
    waiting: bool,
    fps: u32,
}

impl CaptureSlot {
    async fn start(
        backend: &Arc<dyn ScreenBackend>,
        display: &str,
        quality: Quality,
        bitrate: u32,
        show_cursor: bool,
        codec: VideoCodec,
        full_range: bool,
        wide_gamut: bool,
        viewer_hz: u32,
    ) -> Result<Self> {
        let b = backend.clone();
        let disp = display.to_string();
        let (capture, fps) = tokio::task::spawn_blocking(move || {
            let host_hz = b
                .displays()
                .ok()
                .and_then(|ds| ds.into_iter().find(|d| d.id == disp))
                .map_or(0, |d| d.refresh_hz);
            let fps = quality.fps(host_hz, viewer_hz);
            let opts = CaptureOptions {
                display: disp,
                max_long_edge: quality.max_long_edge(codec),
                fps,
                bitrate,
                show_cursor,
                codec,
                full_range,
                wide_gamut,
                yuv444: false,
            };
            b.start(opts).map(|c| (c, fps))
        })
        .await
        .map_err(|e| anyhow!("启动抓屏线程失败：{e}"))??;

        let (tx, frames) = mpsc::channel(1);
        let (demand, mut demand_rx) = mpsc::channel::<()>(1);
        let cap_clone = capture.clone();
        let task = tokio::spawn(async move {
            while demand_rx.recv().await.is_some() {
                let frame = cap_clone.next_frame().await;
                let failed = frame.is_err();
                if tx.send(frame).await.is_err() || failed {
                    break;
                }
            }
        })
        .abort_handle();

        Ok(Self {
            capture,
            demand,
            task,
            frames,
            waiting: false,
            fps,
        })
    }
}

impl Drop for CaptureSlot {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct RescueReleaseGuard {
    backend: Arc<dyn ScreenBackend>,
    display: Arc<Mutex<String>>,
    control: bool,
}

impl Drop for RescueReleaseGuard {
    fn drop(&mut self) {
        if self.control {
            let d = self.display.lock().unwrap().clone();
            let _ = self.backend.inject(&d, &InputEvent::ReleaseAll);
        }
    }
}

async fn run_rescue_screen(
    backend: Arc<dyn ScreenBackend>,
    open: ScreenOpen,
    allowed_control: bool,
    out_tx: mpsc::UnboundedSender<OutFrame>,
    mut msg_rx: mpsc::UnboundedReceiver<ViewerMsg>,
) -> Result<()> {
    tokio::task::spawn_blocking({
        let b = backend.clone();
        move || b.check_capture()
    })
    .await
    .map_err(|e| anyhow!("{e}"))??;

    let mut control = allowed_control && open.control;
    let mut control_note = None;
    if control {
        if let Err(e) = tokio::task::spawn_blocking({
            let b = backend.clone();
            move || b.check_control()
        })
        .await
        .map_err(|e| anyhow!("{e}"))?
        {
            control = false;
            control_note = Some(format!("{e:#}"));
        }
    }

    let displays: Vec<DisplayInfo> = tokio::task::spawn_blocking({
        let b = backend.clone();
        move || b.displays()
    })
    .await
    .map_err(|e| anyhow!("{e}"))??;

    let mut display = open
        .display
        .as_ref()
        .and_then(|want| displays.iter().find(|d| &d.id == want))
        .or_else(|| displays.iter().find(|d| d.primary))
        .or(displays.first())
        .map(|d| d.id.clone())
        .ok_or_else(|| anyhow!("被控端当前没有可用的显示器"))?;

    let codec = if open.codecs.contains(&VideoCodec::H265) {
        VideoCodec::H265
    } else {
        VideoCodec::H264
    };
    let mut quality = open.quality;
    let mut max_bitrate = rescue_quality_max_bitrate(quality);
    let mut bitrate = (max_bitrate / 2).max(400_000);

    let separate_cursor = tokio::task::spawn_blocking({
        let b = backend.clone();
        let d = display.clone();
        move || b.cursor(&d).is_some()
    })
    .await
    .unwrap_or(false);

    let mut slot = CaptureSlot::start(
        &backend,
        &display,
        quality,
        bitrate,
        !separate_cursor,
        codec,
        open.color_tags,
        open.color_tags && open.wide_gamut,
        open.refresh_hz,
    )
    .await?;

    let current_display = Arc::new(Mutex::new(display.clone()));
    let _release_guard = RescueReleaseGuard {
        backend: backend.clone(),
        display: current_display.clone(),
        control,
    };

    let initial_profile = open.key_profile.unwrap_or(if open.translate_keys {
        KeyProfile::Auto
    } else {
        KeyProfile::Raw
    });
    let mut keys = open.keyboard.filter(|_| control).map(|kind| {
        KeyTranslator::with_options(kind, KeyboardKind::local(), initial_profile, open.alt_shortcuts)
    });
    let initial_locks = if control && open.lock_sync {
        tokio::task::spawn_blocking({
            let b = backend.clone();
            move || b.lock_keys()
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    let started = ScreenStarted {
        displays: displays.clone(),
        display: display.clone(),
        control,
        control_note,
        clipboard: false,
        clip_token: 0,
        input_v2: control && backend.input_v2(),
        translate_keys: control && open.keyboard.is_some(),
        key_config: control && open.keyboard.is_some(),
        lock_keys: initial_locks,
        audio_token: 0,
        privacy: false,
        display_modes: false,
        virtual_displays: false,
        adaptive_quality: false,
        mic_token: 0,
        mic_driver_ready: false,
        mic_device_name: None,
        vdd_dynamic_match: false,
        vdd_matched_display: None,
        service_control: false,
        host_privilege: None,
        webrtc: false,
    };
    if out_tx
        .send(OutFrame::Control(RescueHostMsg::ScreenStarted { started }))
        .is_err()
    {
        return Ok(());
    }

    let (cursor_tx, mut cursor_rx) = mpsc::channel::<CursorInfo>(4);
    if separate_cursor {
        let b = backend.clone();
        let cd = current_display.clone();
        std::thread::Builder::new()
            .name("p2pcli-rescue-cursor".into())
            .spawn(move || {
                let mut last: Option<(i64, i64, bool, u64)> = None;
                while !cursor_tx.is_closed() {
                    let disp = cd.lock().unwrap().clone();
                    if let Some(c) = b.cursor(&disp) {
                        let key = (
                            (c.x * 10000.0) as i64,
                            (c.y * 10000.0) as i64,
                            c.visible,
                            c.shape.as_ref().map_or(0, |s| s.id),
                        );
                        if last != Some(key) {
                            last = Some(key);
                            if cursor_tx.blocking_send(c).is_err() {
                                break;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(16));
                }
            })?;
    } else {
        drop(cursor_tx);
    }

    let mut inflight: VecDeque<(u64, Instant)> = VecDeque::new();
    let mut seq = 0u64;
    let mut need_key = true;
    let mut last_config: Option<VideoConfig> = None;
    let mut last_shape: Option<u64> = None;
    let mut frames_this_sec = 0u32;
    let mut last_stats = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(250));

    loop {
        let oldest_ok = inflight
            .front()
            .is_none_or(|(_, sent)| sent.elapsed() < Duration::from_millis(350));
        if !slot.waiting && inflight.len() < MAX_INFLIGHT_VIDEO_FRAMES && oldest_ok {
            if need_key {
                slot.capture.request_keyframe();
                need_key = false;
            }
            if slot.demand.try_send(()).is_ok() {
                slot.waiting = true;
            }
        }

        tokio::select! {
            frame = slot.frames.recv() => {
                slot.waiting = false;
                let frame = match frame {
                    Some(Ok(f)) => f,
                    Some(Err(e)) => return Err(e.context("救援抓屏失败")),
                    None => bail!("救援抓屏已停止"),
                };
                let color: ColorFormat = slot.capture.color();
                let cfg = frame.config.map(|mut c| {
                    c.full_range = color.full_range;
                    c.primaries = color.primaries;
                    c.chroma444 = color.chroma444;
                    c
                });
                if let Some(cfg) = &cfg && last_config.as_ref() != Some(cfg) {
                    last_config = Some(cfg.clone());
                    if out_tx
                        .send(OutFrame::Control(RescueHostMsg::VideoConfig { config: cfg.clone() }))
                        .is_err()
                    {
                        break;
                    }
                }
                if last_config.is_none() {
                    need_key = true;
                    continue;
                }
                seq += 1;
                let payload = encode_video_payload(seq, frame.ts_us, frame.key, &frame.data);
                if out_tx.send(OutFrame::Video(payload)).is_err() {
                    break;
                }
                inflight.push_back((seq, Instant::now()));
                frames_this_sec += 1;
            }
            msg = msg_rx.recv() => match msg {
                Some(ViewerMsg::Ack { seq: acked }) => {
                    while let Some((s, _)) = inflight.front() {
                        if *s > acked {
                            break;
                        }
                        let (_, sent) = inflight.pop_front().unwrap();
                        let delay = sent.elapsed();
                        if delay > Duration::from_millis(220) && bitrate > 400_000 {
                            bitrate = ((bitrate as f64) * 0.8) as u32;
                            bitrate = bitrate.max(400_000);
                            slot.capture.set_bitrate(bitrate);
                        } else if delay < Duration::from_millis(70) && bitrate < max_bitrate {
                            bitrate = (((bitrate as f64) * 1.1) as u32).min(max_bitrate);
                            slot.capture.set_bitrate(bitrate);
                        }
                    }
                }
                Some(ViewerMsg::KeyFrame) => {
                    need_key = true;
                    last_config = None;
                }
                Some(ViewerMsg::Switch { display: want }) => {
                    if want == display {
                        continue;
                    }
                    let exists = displays.iter().any(|d| d.id == want);
                    if !exists {
                        let _ = out_tx.send(OutFrame::Control(RescueHostMsg::ScreenHost {
                            msg: HostMsg::Switched { display: display.clone() },
                        }));
                        continue;
                    }
                    slot = CaptureSlot::start(
                        &backend,
                        &want,
                        quality,
                        bitrate,
                        !separate_cursor,
                        codec,
                        open.color_tags,
                        open.color_tags && open.wide_gamut,
                        open.refresh_hz,
                    )
                    .await?;
                    display = want;
                    *current_display.lock().unwrap() = display.clone();
                    inflight.clear();
                    need_key = true;
                    last_config = None;
                    let _ = out_tx.send(OutFrame::Control(RescueHostMsg::ScreenHost {
                        msg: HostMsg::Switched { display: display.clone() },
                    }));
                }
                Some(ViewerMsg::SetQuality { quality: q }) => {
                    if q == quality {
                        continue;
                    }
                    quality = q;
                    max_bitrate = rescue_quality_max_bitrate(q);
                    bitrate = (max_bitrate / 2).max(400_000);
                    slot = CaptureSlot::start(
                        &backend,
                        &display,
                        quality,
                        bitrate,
                        !separate_cursor,
                        codec,
                        open.color_tags,
                        open.color_tags && open.wide_gamut,
                        open.refresh_hz,
                    )
                    .await?;
                    inflight.clear();
                    need_key = true;
                    last_config = None;
                }
                Some(ViewerMsg::Input { mut ev }) => {
                    if !control {
                        continue;
                    }
                    if let InputEvent::Text { text } = &mut ev
                        && let Some((cut, _)) = text.char_indices().nth(MAX_TEXT_INPUT)
                    {
                        text.truncate(cut);
                    }
                    let events = match keys.as_mut() {
                        Some(k) => k.feed_scene(ev, || backend.frontmost_scene()),
                        None => vec![ev],
                    };
                    for e in &events {
                        let _ = backend.inject(&display, e);
                    }
                }
                Some(ViewerMsg::TranslateKeys { on }) => {
                    if control && let Some(k) = keys.as_mut() {
                        for e in k.set_enabled(on) {
                            let _ = backend.inject(&display, &e);
                        }
                    }
                }
                Some(ViewerMsg::KeyConfig { profile, alt_shortcuts }) => {
                    if control && let Some(k) = keys.as_mut() {
                        for e in k.set_config(profile, alt_shortcuts) {
                            let _ = backend.inject(&display, &e);
                        }
                    }
                }
                Some(ViewerMsg::SendChord { codes }) => {
                    if !control {
                        continue;
                    }
                    if let Some(k) = keys.as_mut() {
                        for e in k.release_pending() {
                            let _ = backend.inject(&display, &e);
                        }
                    }
                    let limited: Vec<&str> = codes.iter().take(8).map(|s| s.as_str()).collect();
                    for code in &limited {
                        let _ = backend.inject(&display, &InputEvent::Key { code: (*code).to_string(), down: true });
                    }
                    for code in limited.iter().rev() {
                        let _ = backend.inject(&display, &InputEvent::Key { code: (*code).to_string(), down: false });
                    }
                }
                Some(ViewerMsg::SyncLockKeys { state: want }) => {
                    if !control {
                        continue;
                    }
                    if let Ok(Ok(actual)) = tokio::task::spawn_blocking({
                        let b = backend.clone();
                        move || b.sync_lock_keys(want)
                    }).await {
                        let _ = out_tx.send(OutFrame::Control(RescueHostMsg::ScreenHost {
                            msg: HostMsg::LockKeys { state: actual },
                        }));
                    }
                }
                Some(_) => {}
                None => break,
            },
            Some(c) = cursor_rx.recv() => {
                if let Some(shape) = &c.shape && last_shape != Some(shape.id) {
                    last_shape = Some(shape.id);
                    if out_tx
                        .send(OutFrame::Control(RescueHostMsg::ScreenHost {
                            msg: HostMsg::CursorShape { shape: (**shape).clone() },
                        }))
                        .is_err()
                    {
                        break;
                    }
                }
                let _ = out_tx.send(OutFrame::Control(RescueHostMsg::ScreenHost {
                    msg: HostMsg::Cursor {
                        x: c.x,
                        y: c.y,
                        visible: c.visible,
                    },
                }));
            }
            _ = tick.tick() => {
                if last_stats.elapsed() >= Duration::from_secs(1) {
                    let secs = last_stats.elapsed().as_secs_f64().max(0.001);
                    let fps = (frames_this_sec as f64 / secs).round() as u32;
                    frames_this_sec = 0;
                    last_stats = Instant::now();
                    let msg = HostMsg::Stats {
                        bitrate,
                        fps,
                        target_fps: if slot.fps > 0 { slot.fps } else { DEFAULT_REFRESH_HZ },
                        encoder: slot.capture.encoder(),
                        encode_us: 0,
                        scale_percent: 100,
                        webrtc: false,
                        webrtc_relay: false,
                        webrtc_turn: false,
                    };
                    if out_tx
                        .send(OutFrame::Control(RescueHostMsg::ScreenHost { msg }))
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 放一个“正在进行”的会话进去：后台任务在 rt 里挂着，带一个已连上的浏览器
    fn manager_with_session(rt: &tokio::runtime::Runtime) -> (RescueHostManager, mpsc::UnboundedReceiver<Message>, mpsc::UnboundedReceiver<OutFrame>, AbortHandle) {
        let m = RescueHostManager::new(Arc::new(NoopRescueCallbacks));
        let (ws_tx, ws_rx) = mpsc::unbounded_channel();
        let (viewer_tx, viewer_rx) = mpsc::unbounded_channel();
        let task = rt.spawn(async { tokio::time::sleep(Duration::from_secs(3600)).await }).abort_handle();
        let mut viewers = HashMap::new();
        viewers.insert(7, RescueActiveViewer { viewer_id: 7, viewer_label: "Chrome".into(), remote_ip: None, sas_code: "123456".into(), control: true, connected_at: 0 });
        let mut viewer_outs = HashMap::new();
        viewer_outs.insert(7, viewer_tx);
        *m.inner.session.lock().unwrap() = Some(ActiveSessionState {
            session_id: 1,
            server_url: "https://example.invalid".into(),
            viewer_url: None,
            passcode: Some("ABCD-EFGH-JKLM".into()),
            room_id: "room".into(),
            psk: [7; 32],
            created_at_unix: 0,
            expires_at_unix: 0,
            expires_at: Instant::now() + Duration::from_secs(600),
            passcode_expired: false,
            view_only: false,
            revoked: false,
            viewers,
            pending: HashMap::new(),
            ws_out: ws_tx,
            viewer_outs,
            task: Some(task.clone()),
            rt: rt.handle().clone(),
        });
        (m, ws_rx, viewer_rx, task)
    }

    /// 界面上点“一键吊销”走的是同步命令，在主线程上调，那里没有 tokio 运行时：以前直接 panic 闪退
    #[test]
    fn revoke_from_thread_without_runtime_does_not_panic() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let (m, mut ws_rx, mut viewer_rx, task) = manager_with_session(&rt);
        std::thread::spawn(move || {
            assert!(tokio::runtime::Handle::try_current().is_err(), "这个线程不该有运行时");
            m.revoke();
            assert!(!m.status().active);
        })
        .join()
        .expect("吊销不该 panic");
        // 通知了浏览器、告诉了中继，后台任务也被停掉
        assert!(matches!(viewer_rx.try_recv(), Ok(OutFrame::Control(RescueHostMsg::Revoked { .. }))));
        assert!(matches!(ws_rx.try_recv(), Ok(Message::Text(_))));
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(300)).await });
        assert!(task.is_finished(), "吊销后会话的后台任务要停掉");
    }

    #[test]
    fn kick_viewer_from_thread_without_runtime_does_not_panic() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let (m, mut ws_rx, mut viewer_rx, _task) = manager_with_session(&rt);
        let kicked = std::thread::spawn(move || m.kick_viewer(7)).join().expect("踢人不该 panic");
        assert!(kicked);
        assert!(matches!(viewer_rx.try_recv(), Ok(OutFrame::Control(RescueHostMsg::Revoked { .. }))));
        // 延时 60 毫秒后让中继断开这个浏览器
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(300)).await });
        assert!(matches!(ws_rx.try_recv(), Ok(Message::Text(t)) if t.as_str().contains("kick_viewer")));
    }
}
