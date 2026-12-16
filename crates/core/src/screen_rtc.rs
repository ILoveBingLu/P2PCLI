//! 远程画面的视频走 WebRTC（ICE 打洞 + DTLS 握手 + SRTP 加密 + RTP，丢包按 NACK 重传）。
//!
//! 只换视频帧的传输：解码配置、指针、键鼠、剪贴板、声音、统计都还走原来那条 QUIC 流，
//! 码率和发帧节奏也还按观看方的帧确认来调（[`crate::screen`] 里的 RateControl）。
//! 两边都用 str0m（纯 Rust），收到的帧交给各平台原来的解码器，界面不用改。
//!
//! 打洞：每个网卡地址绑一个 UDP 口当本机候选，IPv4 再向公共 STUN 问一下出口地址当反射候选。
//! 打不通时走「隧道」：把这条 iroh 连接本身当 TURN 用——WebRTC 的包装进 QUIC 数据报（不可靠、不重传），
//! 跟着 iroh 选的路走（直连或者经中继转发），不用另搭 TURN、不多开端口，中继的口令鉴权也照旧。
//! 隧道候选是「中继」类型，优先级最低：能直连时 ICE 选直连那对。WebRTC 怎么都建不起来、或者中途断了，
//! 视频自动回到 QUIC 流上，和没有 WebRTC 时一样。
//!
//! iroh 连接本身在走中继时（多半两边都打不通），隧道就是绕我们自己的中继服务器，带宽有限。这时再向
//! Cloudflare 的 TURN 要一个中继地址（凭据由牵线服务器发，见 [`set_ice_source`]），排在隧道前面，ICE 先选它。
//! 只在本机位于海外时自动这样做（[`set_location`]）：国内到 Cloudflare 丢包严重，反而不如隧道。
//!
//! 信令（SDP、候选）借画面那条 QUIC 流传；观看方握完手回一个 Ready，被连方这才换路。
//!
//! 每个 RTP 包带一个自定义头扩展：帧序号、整帧字节数、关键帧标记、解码配置代号、时间戳。
//! 观看方靠它对上帧确认和解码配置，也靠字节数把 str0m 切成几段的 H.265 帧拼回来。
//!
//! 发包节奏用自己的 [`Pacer`]（目标码率的 2.5 倍匀速发），不用 str0m 的带宽估计：
//! 实测它在本机网卡上持续大码率时把发包压到几 Mbps，帧越堆越多。

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use str0m::bwe::{Bitrate, BweKind};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{Extension, ExtensionSerializer, ExtensionValues};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc};
use bytes::Bytes;
use iroh::endpoint::Connection;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tracing::{debug, info, trace, warn};

use crate::screen::VideoCodec;

/// 自定义头扩展的名字和编号（两边都是本程序，编号写死）
const FRAME_TAG_URI: &str = "urn:p2pcli:screen-frame:1";
const FRAME_TAG_ID: u8 = 14;
/// 一帧最多拆多少个包：4K 关键帧在高码率下几 MB，按 1100 字节一包算
const MAX_FRAME_PACKETS: usize = 16 * 1024;
/// 绑几个本机地址就够了（多网卡、虚拟网卡多的机器别绑一大堆）
const MAX_SOCKETS: usize = 8;
/// 公共 STUN：只用来问本机出口地址（IPv4，和 IPv6——手机热点之类会给 IPv6 也做地址转换），不转发数据。`P2PCLI_STUN` 可以换（逗号分隔）
const DEFAULT_STUN: &[&str] = &[
    "stun.miwifi.com:3478",
    "stun.chat.bilibili.com:3478",
    "stun.cloudflare.com:3478",
    "stun.l.google.com:19302",
];
/// 收到的帧排队多少个：解码跟不上时丢新帧并要关键帧，不越积越多
pub(crate) const FRAME_QUEUE: usize = 64;

/// 开关：`P2PCLI_SCREEN_WEBRTC=0` 关掉，视频只走 QUIC（排查用）
pub fn enabled() -> bool {
    !matches!(std::env::var("P2PCLI_SCREEN_WEBRTC").as_deref(), Ok("0") | Ok("off") | Ok("false"))
}

/// 两边之间传的信令
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum RtcSignal {
    Offer { sdp: String },
    Answer { sdp: String },
    Candidate { candidate: String },
    /// 观看方握手完成、能解密了：被连方收到这个才开始往 WebRTC 上发帧。
    /// 不等的话被连方先握完手就发，观看方还没拿到密钥，开头几帧白白丢掉
    Ready,
}

/// 一帧的身份：跟着 RTP 头扩展走（每个包都带）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameTag {
    pub seq: u64,
    pub ts_us: u64,
    pub key: bool,
    /// 解码配置代号：被连方每发一次解码配置加一，观看方等配置到了再交出这帧
    pub cfg_gen: u16,
    /// 整帧（Annex B）多少字节：发的时候填。str0m 收 H.265 时会把一帧在分片 NAL 的结尾处切成几段，
    /// 收的那头按帧号把几段拼起来，凑满这么多字节才算收全
    pub len: u32,
}

/// 头扩展 16 字节：帧号低 32 位、整帧字节数、时间戳低 48 位、解码配置代号（15 位）+ 关键帧标记
impl FrameTag {
    fn encode(&self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[..4].copy_from_slice(&(self.seq as u32).to_be_bytes());
        out[4..8].copy_from_slice(&self.len.to_be_bytes());
        out[8..14].copy_from_slice(&self.ts_us.to_be_bytes()[2..]);
        out[14..].copy_from_slice(&(((self.cfg_gen & 0x7FFF) << 1) | u16::from(self.key)).to_be_bytes());
        out
    }
    /// 帧号只带了低 32 位，高位由收的那头按上一帧补（[`extend_seq`]）
    fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() != 16 {
            return None;
        }
        let seq = u32::from_be_bytes(buf[..4].try_into().ok()?) as u64;
        let len = u32::from_be_bytes(buf[4..8].try_into().ok()?);
        let mut ts = [0u8; 8];
        ts[2..].copy_from_slice(&buf[8..14]);
        let last = u16::from_be_bytes(buf[14..16].try_into().ok()?);
        Some(FrameTag { seq, ts_us: u64::from_be_bytes(ts), key: last & 1 == 1, cfg_gen: last >> 1, len })
    }
}

/// 低 32 位的帧号补成完整的：取离上一帧最近的那个
fn extend_seq(low: u64, last: u64) -> u64 {
    let base = last & !0xFFFF_FFFF;
    [base.wrapping_sub(1 << 32), base, base + (1 << 32)]
        .into_iter()
        .map(|b| b | low)
        .min_by_key(|c| c.abs_diff(last))
        .unwrap()
}

#[derive(Debug)]
struct FrameTagSerializer;

impl ExtensionSerializer for FrameTagSerializer {
    fn write_to(&self, buf: &mut [u8], ev: &ExtensionValues) -> usize {
        match ev.user_values.get::<FrameTag>() {
            Some(tag) if buf.len() >= 16 => {
                buf[..16].copy_from_slice(&tag.encode());
                16
            }
            _ => 0,
        }
    }
    fn parse_value(&self, buf: &[u8], ev: &mut ExtensionValues) -> bool {
        match FrameTag::decode(buf) {
            Some(tag) => {
                ev.user_values.set(tag);
                true
            }
            None => false,
        }
    }
    fn is_video(&self) -> bool {
        true
    }
    fn is_audio(&self) -> bool {
        false
    }
}

/// 收到的一帧（Annex B 格式，00 00 00 01 分隔）
#[derive(Debug)]
pub(crate) struct RtcFrame {
    pub tag: FrameTag,
    /// 和上一帧之间 RTP 包是连着的（中间没丢）
    pub contiguous: bool,
    pub data: Vec<u8>,
}

/// 两边共用的连接状态，给画面主循环读
#[derive(Debug, Default)]
pub(crate) struct RtcState {
    connected: AtomicBool,
    /// 用不了了（打洞超时、中途断了太久）：这次画面不再用
    dead: AtomicBool,
    keyframe_wanted: AtomicBool,
    rtt_us: AtomicU64,
    min_rtt_us: AtomicU64,
    bwe_bps: AtomicU64,
    /// 视频这会儿经隧道走（iroh 连接，直连或中继），不是 UDP 直连
    via_tunnel: AtomicBool,
    /// 视频这会儿经 TURN 中继（Cloudflare）走
    via_turn: AtomicBool,
}

impl RtcState {
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Acquire) && !self.dead.load(Ordering::Acquire)
    }
    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::Acquire)
    }
    pub fn kill(&self) {
        self.dead.store(true, Ordering::Release);
    }
    /// 视频经隧道走（直连打不通，WebRTC 经 iroh 连接、多半是经中继转发）
    pub fn via_tunnel(&self) -> bool {
        self.via_tunnel.load(Ordering::Relaxed)
    }
    /// 视频经 TURN 中继（Cloudflare）走
    pub fn via_turn(&self) -> bool {
        self.via_turn.load(Ordering::Relaxed)
    }
    pub fn take_keyframe_request(&self) -> bool {
        self.keyframe_wanted.swap(false, Ordering::AcqRel)
    }
    /// （最小往返、当前往返、带宽估计）；还没量到时为空
    pub fn link(&self) -> Option<(Duration, Duration, u64)> {
        let rtt = self.rtt_us.load(Ordering::Relaxed);
        let min = self.min_rtt_us.load(Ordering::Relaxed);
        if rtt == 0 || min == 0 {
            return None;
        }
        Some((Duration::from_micros(min), Duration::from_micros(rtt), self.bwe_bps.load(Ordering::Relaxed)))
    }
    fn set_rtt(&self, rtt: Duration) {
        let us = (rtt.as_micros() as u64).max(1);
        self.rtt_us.store(us, Ordering::Relaxed);
        let min = self.min_rtt_us.load(Ordering::Relaxed);
        if min == 0 || us < min {
            self.min_rtt_us.store(us, Ordering::Relaxed);
        }
    }
}

enum Cmd {
    Remote(RtcSignal),
    Frame { tag: FrameTag, codec: VideoCodec, data: Vec<u8> },
    Desired(u32),
}

/// 一端的 WebRTC：后台任务跑着，丢掉就关
pub(crate) struct RtcLink {
    cmd: mpsc::UnboundedSender<Cmd>,
    pub state: Arc<RtcState>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for RtcLink {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl RtcLink {
    /// 被连方：等观看方的 offer。信令从 `sig_out` 发出去
    /// `tunnel` 是画面所在的那条 iroh 连接：打不通直连时 WebRTC 经它走（见模块说明）
    pub async fn host(sig_out: mpsc::UnboundedSender<RtcSignal>, start_bitrate: u32, tunnel: Option<Connection>) -> Result<Self> {
        Self::start(Role::Host { start_bitrate }, sig_out, None, tunnel, true).await
    }

    /// 观看方：发 offer，收到的帧从 `frames` 出来
    pub async fn viewer(sig_out: mpsc::UnboundedSender<RtcSignal>, frames: mpsc::Sender<RtcFrame>, tunnel: Option<Connection>) -> Result<Self> {
        Self::start(Role::Viewer, sig_out, Some(frames), tunnel, true).await
    }

    /// 测试用：不绑网卡，只走隧道（模拟两边都在 NAT 后面、只能经中继的情况）
    #[cfg(test)]
    async fn tunnel_only(role: Role, sig_out: mpsc::UnboundedSender<RtcSignal>, frames: Option<mpsc::Sender<RtcFrame>>, tunnel: Connection) -> Result<Self> {
        Self::start(role, sig_out, frames, Some(tunnel), false).await
    }

    /// 绑口、列网卡要一会儿（mac 上列网卡上百毫秒），放到后台做，不耽误开画面；
    /// 这期间来的信令排着队，准备好了再处理。开不起来就标成用不了，视频照走 QUIC
    async fn start(
        role: Role,
        sig_out: mpsc::UnboundedSender<RtcSignal>,
        frames: Option<mpsc::Sender<RtcFrame>>,
        tunnel: Option<Connection>,
        udp: bool,
    ) -> Result<Self> {
        let state = Arc::new(RtcState::default());
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let task_state = state.clone();
        let task = tokio::spawn(async move {
            let turn_mode = TurnMode::from_env();
            let want_turn = udp
                && match turn_mode {
                    TurnMode::Off => false,
                    TurnMode::Force | TurnMode::Only => true,
                    TurnMode::Auto => turn_allowed_here() && tunnel.as_ref().is_some_and(conn_is_relayed),
                };
            let bind = async { if udp && turn_mode != TurnMode::Only { bind_sockets().await } else { Vec::new() } };
            let (bound, turn) = tokio::join!(bind, async { if want_turn { allocate_turn().await } else { None } });
            let mut sockets: Vec<Sock> = bound.into_iter().map(Sock::Udp).collect();
            // TURN 排在隧道前面：同是中继候选时先加的优先级高，ICE 先选它
            if let Some(t) = turn {
                sockets.push(Sock::Turn(t));
            }
            let tunnel = if turn_mode == TurnMode::Only { None } else { tunnel.and_then(Tunnel::open) };
            if let Some(t) = &tunnel {
                sockets.push(Sock::Tunnel(t.clone()));
            }
            if sockets.is_empty() {
                info!("没有可用的网卡地址，画面不走 WebRTC");
                task_state.kill();
                return;
            }
            match Driver::new(role, sockets, tunnel, sig_out, frames, task_state.clone()) {
                Ok(driver) => driver.run(cmd_rx).await,
                Err(e) => {
                    warn!("开不了 WebRTC，画面只走 QUIC：{e:#}");
                    task_state.kill();
                }
            }
        });
        Ok(RtcLink { cmd: cmd_tx, state, task })
    }

    pub fn signal(&self, sig: RtcSignal) {
        let _ = self.cmd.send(Cmd::Remote(sig));
    }

    /// 发一帧（带 4 字节长度前缀的 NAL 格式，和走 QUIC 时一样）
    pub fn send_frame(&self, mut tag: FrameTag, codec: VideoCodec, data: &[u8]) {
        let data = lengths_to_annexb(data);
        tag.len = data.len() as u32;
        let _ = self.cmd.send(Cmd::Frame { tag, codec, data });
    }

    /// 被连方现在的目标码率：带宽估计按它去探
    pub fn set_desired_bitrate(&self, bps: u32) {
        let _ = self.cmd.send(Cmd::Desired(bps));
    }
}

#[derive(Clone, Copy)]
enum Role {
    Host { start_bitrate: u32 },
    Viewer,
}

struct Packet {
    sock: usize,
    from: SocketAddr,
    data: Vec<u8>,
}

struct Driver {
    rtc: Rtc,
    role: Role,
    sockets: Vec<Sock>,
    /// 只问 STUN 用的真网卡口（隧道不问）
    udp: Vec<Arc<UdpSocket>>,
    tunnel: Option<Arc<Tunnel>>,
    locals: Vec<SocketAddr>,
    sig_out: mpsc::UnboundedSender<RtcSignal>,
    frames: Option<mpsc::Sender<RtcFrame>>,
    state: Arc<RtcState>,
    mid: Option<Mid>,
    pending: Option<SdpPendingOffer>,
    stun: Stun,
    /// 发包节奏（被连方用；观看方只回少量控制包，不限速）
    pacer: Pacer,
    /// 观看方：帧队列满了丢过帧，下一帧要标成不连续
    dropped: bool,
    /// 观看方：还没收全的一帧（H.265 一帧可能分几段到）
    partial: Option<RtcFrame>,
    /// 观看方：上一段的完整帧号，用来补全头扩展里的低 32 位
    last_seq: u64,
    ever_connected: bool,
    /// 被连方：观看方说过准备好了（[`RtcSignal::Ready`]）
    remote_ready: bool,
    /// 上一帧的 RTP 时间：每帧必须不一样，不然收的那头会把两帧拼成一帧
    last_rtp: u64,
    started: Instant,
    disconnected_at: Option<Instant>,
}

/// 打洞多久不通就放弃（视频继续走 QUIC）
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 接通以后断开这么久还没恢复就放弃
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(8);

impl Driver {
    fn new(
        role: Role,
        sockets: Vec<Sock>,
        tunnel: Option<Arc<Tunnel>>,
        sig_out: mpsc::UnboundedSender<RtcSignal>,
        frames: Option<mpsc::Sender<RtcFrame>>,
        state: Arc<RtcState>,
    ) -> Result<Self> {
        let now = Instant::now();
        let mut cfg = Rtc::builder()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .clear_codecs()
            .enable_h264(true)
            .enable_h265(true)
            .set_extension(FRAME_TAG_ID, Extension::with_serializer(FRAME_TAG_URI, FrameTagSerializer))
            .set_stats_interval(Some(Duration::from_secs(1)))
            .set_reordering_size_video(MAX_FRAME_PACKETS)
            .set_send_buffer_video(MAX_FRAME_PACKETS);
        // str0m 自带的带宽估计默认不开：实测本机网卡上持续 48 Mbps 时它把发包速度压到 4 Mbps 左右，
        // 帧在它的队列里越堆越多（延迟到几十秒）。码率由画面那边按帧确认调，发包节奏用下面自己的 [`Pacer`]。
        // `P2PCLI_RTC_BWE=1` 打开它（试验用）
        if let Role::Host { start_bitrate } = role
            && matches!(std::env::var("P2PCLI_RTC_BWE").as_deref(), Ok("1") | Ok("on"))
        {
            cfg = cfg.enable_bwe(Some(Bitrate::bps(start_bitrate.max(300_000) as u64)));
        }
        // 走隧道时每个包要装得进一个 QUIC 数据报（经中继时一般 1150 左右），包按这个切
        if let Some(t) = &tunnel {
            cfg = cfg.set_mtu(t.mtu..=usize::MAX);
        }
        let mut rtc = cfg.build(now);
        let locals: Vec<SocketAddr> = sockets.iter().map(Sock::local_addr).collect();
        let udp: Vec<Arc<UdpSocket>> = sockets.iter().filter_map(|s| match s {
            Sock::Udp(u) => Some(u.clone()),
            Sock::Tunnel(_) | Sock::Turn(_) => None,
        }).collect();
        let mut cands = Vec::new();
        for (sock, addr) in sockets.iter().zip(&locals) {
            let cand = match sock {
                Sock::Udp(_) => Candidate::host(*addr, "udp"),
                // 隧道当成 TURN 分配的「中继」候选：优先级最低，直连通了 ICE 就不选它
                Sock::Tunnel(_) => Candidate::relayed(*addr, *addr, "udp"),
                Sock::Turn(_) => Candidate::relayed(*addr, *addr, "udp"),
            };
            match cand {
                Ok(c) => {
                    if let Some(c) = rtc.add_local_candidate(c) {
                        debug!(%addr, "WebRTC 本机候选");
                        cands.push(c.to_sdp_string());
                    }
                }
                Err(e) => debug!(%addr, "本机候选不能用：{e}"),
            }
        }
        let mut driver = Driver {
            rtc,
            role,
            sockets,
            udp,
            tunnel,
            locals,
            sig_out,
            frames,
            state,
            mid: None,
            pending: None,
            stun: Stun::default(),
            pacer: Pacer::new(match role {
                Role::Host { start_bitrate } => pacing_rate(start_bitrate),
                Role::Viewer => u64::MAX,
            }),
            dropped: false,
            partial: None,
            last_seq: 0,
            ever_connected: false,
            remote_ready: false,
            last_rtp: 0,
            started: now,
            disconnected_at: None,
        };
        if let Role::Viewer = role {
            let mut change = driver.rtc.sdp_api();
            let mid = change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
            let (offer, pending) = change.apply().ok_or_else(|| anyhow!("生成 WebRTC offer 失败"))?;
            driver.mid = Some(mid);
            driver.pending = Some(pending);
            let _ = driver.sig_out.send(RtcSignal::Offer { sdp: offer.to_sdp_string() });
        }
        for c in cands {
            let _ = driver.sig_out.send(RtcSignal::Candidate { candidate: c });
        }
        Ok(driver)
    }

    async fn run(mut self, mut cmd_rx: mpsc::UnboundedReceiver<Cmd>) {
        let (pkt_tx, mut pkt_rx) = mpsc::channel::<Packet>(1024);
        let mut readers = Vec::new();
        for (i, s) in self.sockets.iter().enumerate() {
            let s = match s {
                Sock::Udp(u) => u.clone(),
                Sock::Turn(t) => {
                    // 中继口收到的是服务器转来的包：拆开交出对方地址和内容；顺带按时续期
                    let t = t.clone();
                    let tx = pkt_tx.clone();
                    readers.push(tokio::spawn(async move {
                        let mut buf = vec![0u8; 2048];
                        let mut tick = tokio::time::interval(Duration::from_secs(20));
                        loop {
                            tokio::select! {
                                r = t.sock.recv_from(&mut buf) => match r {
                                    Ok((n, from)) if from == t.server => {
                                        if let Some((from, data)) = t.on_packet(&buf[..n])
                                            && tx.send(Packet { sock: i, from, data }).await.is_err()
                                        {
                                            return;
                                        }
                                    }
                                    Ok(_) => {}
                                    Err(e) => {
                                        debug!("TURN 收包出错：{e}");
                                        tokio::time::sleep(Duration::from_millis(5)).await;
                                    }
                                },
                                _ = tick.tick() => t.tick(),
                            }
                        }
                    }));
                    continue;
                }
                Sock::Tunnel(t) => {
                    // 隧道收到的包从连接的数据报里分出来
                    let Some(mut rx) = t.take_receiver() else { continue };
                    let tx = pkt_tx.clone();
                    readers.push(tokio::spawn(async move {
                        while let Some((from, data)) = rx.recv().await {
                            if tx.send(Packet { sock: i, from, data: data.to_vec() }).await.is_err() {
                                return;
                            }
                        }
                    }));
                    continue;
                }
            };
            let tx = pkt_tx.clone();
            readers.push(tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                loop {
                    match s.recv_from(&mut buf).await {
                        Ok((n, from)) => {
                            if tx.send(Packet { sock: i, from, data: buf[..n].to_vec() }).await.is_err() {
                                return;
                            }
                        }
                        // Windows 上对面口不通会收到 ICMP 引起的错误，忽略接着收
                        Err(e) => {
                            debug!("WebRTC 收包出错：{e}");
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    }
                }
            }));
        }
        drop(pkt_tx);
        self.stun.start(&self.udp).await;
        let mut stun_tick = tokio::time::interval(Duration::from_millis(500));
        let mut last_forced = Instant::now();
        self.kick();
        loop {
            let deadline = match self.drain() {
                Ok(t) => t,
                Err(e) => {
                    warn!("WebRTC 出错，视频回到 QUIC：{e:#}");
                    break;
                }
            };
            if self.check_dead() {
                break;
            }
            // 到点了直接处理，不靠下面的 sleep：别的分支（发帧、码率变化）来得勤时，每圈重建的 sleep
            // 永远轮不上——Windows 上定时器最短约 15.6 ms，发帧比它还勤，打洞检查一次都发不出去
            // 一毫秒内最多这样处理一次，str0m 万一一直给过去的时间也不会空转
            let now = Instant::now();
            if deadline <= now && now.duration_since(last_forced) >= Duration::from_millis(1) {
                last_forced = now;
                if let Err(e) = self.rtc.handle_input(Input::Timeout(now)) {
                    warn!("WebRTC 出错，视频回到 QUIC：{e:#}");
                    break;
                }
                continue;
            }
            let pace_at = self.pacer.flush(&self.sockets);
            let wait_until = deadline.max(now + Duration::from_millis(1));
            let pace_wait = pace_at.map(|t| t.saturating_duration_since(Instant::now()));
            tokio::select! {
                _ = async { tokio::time::sleep(pace_wait.unwrap_or_default()).await }, if pace_wait.is_some() => {}
                cmd = cmd_rx.recv() => match cmd {
                    Some(cmd) => self.handle_cmd(cmd),
                    None => break,
                },
                pkt = pkt_rx.recv() => match pkt {
                    Some(p) => self.handle_packet(p),
                    None => break,
                },
                _ = tokio::time::sleep_until(wait_until.into()) => {
                    if let Err(e) = self.rtc.handle_input(Input::Timeout(Instant::now())) {
                        warn!("WebRTC 出错，视频回到 QUIC：{e:#}");
                        break;
                    }
                }
                _ = stun_tick.tick(), if self.stun.active() => self.stun.retry(&self.udp),
            }
        }
        self.state.kill();
        self.state.connected.store(false, Ordering::Release);
        self.rtc.disconnect();
        drop(self.tunnel.take());
        for r in readers {
            r.abort();
        }
    }

    /// 超时没打通、或者断了太久：放弃，视频走 QUIC
    fn check_dead(&mut self) -> bool {
        if self.state.is_dead() {
            return true;
        }
        let now = Instant::now();
        if !self.ever_connected && now.duration_since(self.started) > CONNECT_TIMEOUT {
            info!("WebRTC 打洞 {} 秒没接通，画面继续走 QUIC", CONNECT_TIMEOUT.as_secs());
            return true;
        }
        if let Some(t) = self.disconnected_at
            && now.duration_since(t) > RECONNECT_TIMEOUT
        {
            info!("WebRTC 断开 {} 秒没恢复，画面改走 QUIC", RECONNECT_TIMEOUT.as_secs());
            return true;
        }
        false
    }

    /// 把 str0m 要发的包、事件都处理完，返回下次要叫醒它的时间
    fn drain(&mut self) -> Result<Instant> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(t) => return Ok(t),
                Output::Transmit(t) => {
                    let Some(i) = self.locals.iter().position(|a| *a == t.source) else {
                        debug!(source = %t.source, "WebRTC 要从不认识的本机地址发包，跳过");
                        continue;
                    };
                    // 接通以后的媒体包从哪条路出去，就是视频走的路（打洞检查包小，不算）
                    if self.ever_connected && t.contents.len() > 300 {
                        let sock = self.sockets.get(i);
                        self.state.via_tunnel.store(matches!(sock, Some(Sock::Tunnel(_))), Ordering::Relaxed);
                        let turn = matches!(sock, Some(Sock::Turn(_)));
                        if self.state.via_turn.swap(turn, Ordering::Relaxed) != turn {
                            info!("WebRTC 视频{}", if turn { "改走 TURN 中继（Cloudflare）" } else { "不再走 TURN 中继" });
                        }
                    }
                    self.pacer.push(i, t.destination, t.contents.to_vec());
                }
                Output::Event(e) => self.handle_event(e),
            }
        }
    }

    fn handle_event(&mut self, e: Event) {
        match e {
            Event::Connected => {
                self.ever_connected = true;
                self.disconnected_at = None;
                match self.role {
                    Role::Viewer => {
                        let _ = self.sig_out.send(RtcSignal::Ready);
                        self.state.connected.store(true, Ordering::Release);
                    }
                    Role::Host { .. } => self.mark_usable(),
                }
            }
            Event::IceConnectionStateChange(s) => {
                debug!(?s, "WebRTC 连接状态");
                match s {
                    IceConnectionState::Disconnected => {
                        if self.state.connected.swap(false, Ordering::AcqRel) {
                            info!("WebRTC 断开，画面暂时回到 QUIC");
                        }
                        self.disconnected_at.get_or_insert_with(Instant::now);
                    }
                    IceConnectionState::Connected | IceConnectionState::Completed
                        if self.ever_connected && (matches!(self.role, Role::Viewer) || self.remote_ready) =>
                    {
                        self.disconnected_at = None;
                        if !self.state.connected.swap(true, Ordering::AcqRel) {
                            info!("WebRTC 恢复，画面改回 WebRTC");
                        }
                    }
                    _ => {}
                }
            }
            Event::MediaAdded(m) => {
                if m.kind == MediaKind::Video && self.mid.is_none() {
                    self.mid = Some(m.mid);
                }
            }
            Event::MediaData(d) => self.on_media(d),
            Event::KeyframeRequest(_) => self.state.keyframe_wanted.store(true, Ordering::Release),
            Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                self.state.bwe_bps.store(estimate.as_u64(), Ordering::Relaxed);
            }
            Event::PeerStats(s) => {
                if let Some(rtt) = s.rtt {
                    self.state.set_rtt(rtt);
                }
            }
            Event::MediaEgressStats(s) => {
                if let Some(rtt) = s.rtt {
                    self.state.set_rtt(rtt);
                }
            }
            _ => {}
        }
    }

    /// 被连方：自己握完手、观看方也说准备好了，才算能用
    fn mark_usable(&mut self) {
        if self.ever_connected && self.remote_ready && !self.state.connected.swap(true, Ordering::AcqRel) {
            info!("WebRTC 接通了，画面改走 WebRTC");
        }
    }

    fn on_media(&mut self, d: str0m::media::MediaData) {
        if self.frames.is_none() {
            return;
        }
        let Some(mut tag) = d.ext_vals.user_values.get::<FrameTag>().copied() else {
            // 帧头扩展没收到：这段对不上号，当丢了
            self.partial = None;
            self.dropped = true;
            return;
        };
        tag.seq = extend_seq(tag.seq, self.last_seq);
        self.last_seq = tag.seq;
        let mut frame = match self.partial.take() {
            // 同一帧的后一段：接上
            Some(mut f) if f.tag.seq == tag.seq => {
                f.contiguous &= d.contiguous;
                f.data.extend_from_slice(&d.data);
                f
            }
            prev => {
                if prev.is_some() {
                    // 上一帧没收全就来了新帧：上一帧丢了
                    self.dropped = true;
                }
                RtcFrame { tag, contiguous: d.contiguous && !self.dropped, data: d.data.to_vec() }
            }
        };
        if frame.data.len() < tag.len as usize {
            self.partial = Some(frame);
            return;
        }
        if frame.data.len() > tag.len as usize {
            debug!(got = frame.data.len(), want = tag.len, "WebRTC 收到的帧比说好的长");
            frame.contiguous = false;
        }
        let Some(frames) = &self.frames else { return };
        match frames.try_send(frame) {
            Ok(()) => self.dropped = false,
            Err(mpsc::error::TrySendError::Full(_)) => self.dropped = true,
            Err(mpsc::error::TrySendError::Closed(_)) => self.state.kill(),
        }
    }

    fn handle_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Remote(sig) => {
                if let Err(e) = self.handle_signal(sig) {
                    warn!("WebRTC 信令处理失败：{e:#}");
                    self.state.kill();
                }
            }
            Cmd::Frame { tag, codec, data } => {
                if !self.state.connected() {
                    return;
                }
                let Some(mid) = self.mid else { return };
                let Some(writer) = self.rtc.writer(mid) else { return };
                let want = match codec {
                    VideoCodec::H264 => Codec::H264,
                    VideoCodec::H265 => Codec::H265,
                };
                let Some(pt) = writer.payload_params().find(|p| p.spec().codec == want).map(|p| p.pt()) else {
                    warn!(?codec, "WebRTC 没协商到这个编码格式，这次画面改走 QUIC");
                    self.state.kill();
                    return;
                };
                // RTP 时间按发出的时刻算（90 kHz），保证一帧一个
                let mut rtp = (self.started.elapsed().as_micros() as u64).saturating_mul(9) / 100;
                if rtp <= self.last_rtp {
                    rtp = self.last_rtp + 1;
                }
                self.last_rtp = rtp;
                let rtp_time = MediaTime::from_90khz(rtp);
                if let Err(e) = writer.user_extension_value(tag).write(pt, Instant::now(), rtp_time, data) {
                    debug!("WebRTC 发帧失败：{e}");
                }
            }
            Cmd::Desired(bps) => {
                if let Role::Host { .. } = self.role {
                    self.pacer.rate_bps = pacing_rate(bps);
                    let bps = bps as u64;
                    // 最低不填：画面静止时不要拿填充包去探带宽
                    self.rtc.bwe().set_bitrate(Bitrate::bps(0), Bitrate::bps(bps * 3 / 2));
                }
            }
        }
    }

    /// 主动推 str0m 一下。ICE 没被推过就不会自己定下次什么时候发打洞检查，
    /// 只能等对方的检查包来叫醒；对方的包被防火墙、NAT 挡住时两边就干等到超时
    fn kick(&mut self) {
        if let Err(e) = self.rtc.handle_input(Input::Timeout(Instant::now())) {
            debug!("WebRTC 处理超时出错：{e}");
        }
    }

    fn handle_signal(&mut self, sig: RtcSignal) -> Result<()> {
        match sig {
            RtcSignal::Offer { sdp } => {
                let offer = SdpOffer::from_sdp_string(&sdp).context("解析 offer")?;
                let answer = self.rtc.sdp_api().accept_offer(offer).context("接受 offer")?;
                let _ = self.sig_out.send(RtcSignal::Answer { sdp: answer.to_sdp_string() });
                self.kick();
            }
            RtcSignal::Answer { sdp } => {
                let answer = SdpAnswer::from_sdp_string(&sdp).context("解析 answer")?;
                let pending = self.pending.take().ok_or_else(|| anyhow!("没发过 offer 却收到 answer"))?;
                self.rtc.sdp_api().accept_answer(pending, answer).context("接受 answer")?;
                self.kick();
            }
            RtcSignal::Candidate { candidate } => match Candidate::from_sdp_string(&candidate) {
                Ok(c) => {
                    debug!(%candidate, "WebRTC 对方候选");
                    self.rtc.add_remote_candidate(c)
                }
                Err(e) => debug!("对方的候选解析不了：{e}"),
            },
            RtcSignal::Ready => {
                self.remote_ready = true;
                self.mark_usable();
            }
        }
        Ok(())
    }

    fn handle_packet(&mut self, p: Packet) {
        let Some(&local) = self.locals.get(p.sock) else { return };
        let from_udp = matches!(self.sockets.get(p.sock), Some(Sock::Udp(_)));
        if from_udp && let Some(mapped) = self.stun.on_packet(&p.data) {
            match Candidate::server_reflexive(mapped, local, "udp") {
                Ok(c) => {
                    if let Some(c) = self.rtc.add_local_candidate(c) {
                        debug!(%mapped, %local, "STUN 问到出口地址");
                        let _ = self.sig_out.send(RtcSignal::Candidate { candidate: c.to_sdp_string() });
                    }
                }
                Err(e) => debug!("反射候选不能用：{e}"),
            }
            return;
        }
        let Ok(recv) = Receive::new(Protocol::Udp, p.from, local, &p.data) else {
            trace!(from = %p.from, %local, len = p.data.len(), "WebRTC 收到认不出的包");
            return;
        };
        let input = Input::Receive(Instant::now(), recv);
        if !self.rtc.accepts(&input) {
            trace!(from = %p.from, %local, len = p.data.len(), "WebRTC 收到的包不归这个连接");
            return;
        }
        trace!(from = %p.from, %local, len = p.data.len(), "WebRTC 收包");
        if let Err(e) = self.rtc.handle_input(input) {
            debug!("WebRTC 处理收到的包出错：{e}");
        }
    }
}

// ---------------------------------------------------------------- 发包节奏

/// 匀速发包的速度：目标码率的 2.5 倍，最低 8 Mbps。编码器平均出的就是目标码率，
/// 按这个速度发不会越积越多，只是把关键帧这种一下子出来的大块摊开几十毫秒，免得把路由器的队列一下子塞满丢包
fn pacing_rate(bitrate: u32) -> u64 {
    (bitrate as u64 * 5 / 2).max(8_000_000)
}

/// 一次最多连着发多少字节（约 16 个包）
const PACER_BURST: f64 = 20_000.0;
/// 醒晚了最多补发多少时间的量。Windows 上定时器最短约 15.6 ms，每次醒来只发 20 KB 的话
/// 最多只有 10 Mbps；醒晚多久就补多久该发的，补够 20 ms 也够 Windows 一个定时器周期
const PACER_CATCH_UP: f64 = 0.02;
/// 排队超过这么多字节就丢最早的包（靠重传补，码率控制那边早就看到确认变慢在降码率了）
const PACER_MAX_QUEUE: usize = 8 << 20;

/// 量进来的速度的窗口
const PACER_INPUT_WINDOW: Duration = Duration::from_millis(250);

struct Pacer {
    /// 按目标码率定的速度
    rate_bps: u64,
    tokens: f64,
    last: Instant,
    queue: std::collections::VecDeque<(usize, SocketAddr, Vec<u8>)>,
    queued: usize,
    /// 实际进来的速度：编码器常常比目标码率出得多（画面动得厉害时好几倍），只按目标码率发会越积越多、
    /// 确认越来越慢，码率控制当成堵了把帧率压下去。发的速度不低于实际进来的两倍
    in_bytes: usize,
    in_since: Instant,
    input_bps: u64,
}

impl Pacer {
    fn new(rate_bps: u64) -> Self {
        let now = Instant::now();
        Pacer {
            rate_bps,
            tokens: PACER_BURST,
            last: now,
            queue: Default::default(),
            queued: 0,
            in_bytes: 0,
            in_since: now,
            input_bps: 0,
        }
    }

    /// 现在按多快发
    fn effective_rate(&self) -> u64 {
        self.rate_bps.max(self.input_bps.saturating_mul(2))
    }

    /// 每个窗口结一次进来的速度：涨了马上跟，降了每个窗口减一半
    fn measure_input(&mut self, now: Instant) {
        let elapsed = now.duration_since(self.in_since);
        if elapsed < PACER_INPUT_WINDOW {
            return;
        }
        let bps = (self.in_bytes as f64 * 8.0 / elapsed.as_secs_f64()) as u64;
        self.input_bps = bps.max(self.input_bps / 2);
        self.in_bytes = 0;
        self.in_since = now;
    }

    fn push(&mut self, sock: usize, to: SocketAddr, data: Vec<u8>) {
        self.in_bytes += data.len();
        self.queued += data.len();
        self.queue.push_back((sock, to, data));
        while self.queued > PACER_MAX_QUEUE {
            let Some((_, _, d)) = self.queue.pop_front() else { break };
            self.queued -= d.len();
        }
    }

    /// 能发的发掉；还有没发完的，返回什么时候再来
    fn flush(&mut self, sockets: &[Sock]) -> Option<Instant> {
        let now = Instant::now();
        self.measure_input(now);
        let rate = self.effective_rate();
        if rate == u64::MAX {
            self.tokens = f64::MAX;
        } else {
            let per_sec = rate as f64 / 8.0;
            let add = now.duration_since(self.last).as_secs_f64() * per_sec;
            self.tokens = (self.tokens + add).min(PACER_BURST.max(add.min(per_sec * PACER_CATCH_UP)));
        }
        self.last = now;
        while let Some((sock, to, data)) = self.queue.front() {
            if self.tokens <= 0.0 {
                let need = -self.tokens + 1.0;
                return Some(now + Duration::from_secs_f64(need * 8.0 / rate as f64));
            }
            match sockets[*sock].try_send_to(data, *to) {
                // 系统发送缓冲满了：等一下再发这个包
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Some(now + Duration::from_millis(1)),
                // 别的错（对方地址不可达之类）：这个包算丢了
                Err(e) => trace!(%to, "WebRTC 发包失败：{e}"),
                Ok(_) => {}
            }
            let (_, _, data) = self.queue.pop_front().unwrap();
            self.queued -= data.len();
            if rate != u64::MAX {
                self.tokens -= data.len() as f64;
            }
        }
        None
    }
}

// ---------------------------------------------------------------- 发包的口：真网卡或隧道

enum Sock {
    Udp(Arc<UdpSocket>),
    Tunnel(Arc<Tunnel>),
    /// TURN 服务器上申请的中继地址
    Turn(Arc<crate::turn::TurnAlloc>),
}

impl Sock {
    fn local_addr(&self) -> SocketAddr {
        match self {
            // 绑定成功的口一定有地址
            Sock::Udp(u) => u.local_addr().unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0))),
            Sock::Tunnel(t) => t.local,
            Sock::Turn(t) => t.relayed,
        }
    }

    fn try_send_to(&self, data: &[u8], to: SocketAddr) -> std::io::Result<usize> {
        match self {
            Sock::Udp(u) => u.try_send_to(data, to),
            Sock::Tunnel(t) => t.send(to, data),
            Sock::Turn(t) => t.send_to(data, to),
        }
    }
}

// ---------------------------------------------------------------- 隧道：WebRTC 经 iroh 连接的数据报走

/// 隧道数据报开头：标记 + 收包方隧道地址（6 字节）+ 发包方隧道地址（6 字节）
const TUNNEL_MAGIC: [u8; 2] = *b"W1";
const TUNNEL_HEADER: usize = 2 + 6 + 6;
/// 隧道地址取在 198.18.0.0/15（网络测试保留段，公网上不路由）：老版本收到这种候选也只是白试一下
const TUNNEL_NET: [u8; 2] = [198, 18];

/// 一端的隧道：本机隧道地址和收包队列。同一条连接上可能有好几路画面（多屏各开一个窗口），按地址分
pub(crate) struct Tunnel {
    conn: Connection,
    hub: Arc<TunnelHub>,
    local: SocketAddr,
    /// str0m 一个包最大多少（装进数据报后不超过连接允许的大小）
    mtu: usize,
    rx: std::sync::Mutex<Option<mpsc::Receiver<(SocketAddr, Bytes)>>>,
}

impl Tunnel {
    /// 对方不收数据报（老版本关了、或者连接不支持）就不开
    fn open(conn: Connection) -> Option<Arc<Tunnel>> {
        let max = conn.max_datagram_size()?;
        let mtu = max.checked_sub(TUNNEL_HEADER + 16)?.min(str0m::DATAGRAM_MTU_TARGET);
        if mtu < str0m::DATAGRAM_MTU_TARGET_MIN {
            debug!(max, "连接的数据报太小，画面不走隧道");
            return None;
        }
        let hub = TunnelHub::for_conn(&conn);
        let (tx, rx) = mpsc::channel(4096);
        let local = loop {
            let r: [u8; 4] = rand::random();
            let addr = SocketAddr::from(([TUNNEL_NET[0], TUNNEL_NET[1] | (r[0] & 1), r[1], r[2].max(1)], 1024 + (u16::from(r[3]) << 6)));
            if hub.register(addr, tx.clone()) {
                break addr;
            }
        };
        debug!(%local, mtu, "WebRTC 隧道候选");
        Some(Arc::new(Tunnel { conn, hub, local, mtu, rx: std::sync::Mutex::new(Some(rx)) }))
    }

    fn take_receiver(&self) -> Option<mpsc::Receiver<(SocketAddr, Bytes)>> {
        self.rx.lock().unwrap().take()
    }

    fn send(&self, to: SocketAddr, data: &[u8]) -> std::io::Result<usize> {
        let (Some(to_b), Some(from_b)) = (addr_bytes(to), addr_bytes(self.local)) else {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "隧道只认 IPv4 隧道地址"));
        };
        let mut buf = Vec::with_capacity(TUNNEL_HEADER + data.len());
        buf.extend_from_slice(&TUNNEL_MAGIC);
        buf.extend_from_slice(&to_b);
        buf.extend_from_slice(&from_b);
        buf.extend_from_slice(data);
        // 数据报不重传：丢了靠 WebRTC 自己的重传（NACK）补，和走 UDP 一样
        self.conn
            .send_datagram(Bytes::from(buf))
            .map(|_| data.len())
            .map_err(|e| std::io::Error::other(e.to_string()))
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.hub.unregister(self.local);
    }
}

fn addr_bytes(addr: SocketAddr) -> Option<[u8; 6]> {
    let SocketAddr::V4(v4) = addr else { return None };
    let ip = v4.ip().octets();
    let port = v4.port().to_be_bytes();
    Some([ip[0], ip[1], ip[2], ip[3], port[0], port[1]])
}

fn bytes_addr(b: &[u8]) -> SocketAddr {
    SocketAddr::from(([b[0], b[1], b[2], b[3]], u16::from_be_bytes([b[4], b[5]])))
}

/// 一条连接一个：读这条连接的数据报，按收包方隧道地址分给各路画面
struct TunnelHub {
    stable_id: usize,
    routes: std::sync::Mutex<HashMap<SocketAddr, mpsc::Sender<(SocketAddr, Bytes)>>>,
    reader: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

static TUNNEL_HUBS: std::sync::LazyLock<std::sync::Mutex<HashMap<usize, std::sync::Weak<TunnelHub>>>> =
    std::sync::LazyLock::new(Default::default);

impl TunnelHub {
    fn for_conn(conn: &Connection) -> Arc<TunnelHub> {
        let id = conn.stable_id();
        let mut hubs = TUNNEL_HUBS.lock().unwrap();
        if let Some(hub) = hubs.get(&id).and_then(std::sync::Weak::upgrade) {
            return hub;
        }
        let hub = Arc::new(TunnelHub { stable_id: id, routes: Default::default(), reader: Default::default() });
        let weak = Arc::downgrade(&hub);
        let conn = conn.clone();
        let task = tokio::spawn(async move {
            while let Ok(dgram) = conn.read_datagram().await {
                if dgram.len() < TUNNEL_HEADER || dgram[..2] != TUNNEL_MAGIC {
                    continue;
                }
                let Some(hub) = weak.upgrade() else { return };
                let to = bytes_addr(&dgram[2..8]);
                let from = bytes_addr(&dgram[8..14]);
                let route = hub.routes.lock().unwrap().get(&to).cloned();
                if let Some(tx) = route {
                    // 收的那头忙不过来就丢（和 UDP 一样，靠重传补）
                    let _ = tx.try_send((from, dgram.slice(TUNNEL_HEADER..)));
                }
            }
        });
        *hub.reader.lock().unwrap() = Some(task);
        hubs.retain(|_, w| w.strong_count() > 0);
        hubs.insert(id, Arc::downgrade(&hub));
        hub
    }

    fn register(&self, addr: SocketAddr, tx: mpsc::Sender<(SocketAddr, Bytes)>) -> bool {
        let mut routes = self.routes.lock().unwrap();
        if routes.contains_key(&addr) {
            return false;
        }
        routes.insert(addr, tx);
        true
    }

    fn unregister(&self, addr: SocketAddr) {
        self.routes.lock().unwrap().remove(&addr);
    }
}

impl Drop for TunnelHub {
    fn drop(&mut self) {
        if let Some(task) = self.reader.lock().unwrap().take() {
            task.abort();
        }
        if let Ok(mut hubs) = TUNNEL_HUBS.lock() {
            hubs.retain(|id, w| *id != self.stable_id || w.strong_count() > 0);
        }
    }
}

// ---------------------------------------------------------------- 本机地址

// ---------------------------------------------------------------- TURN 中继（Cloudflare）兜底

/// `P2PCLI_SCREEN_TURN`：不设是自动（本机在海外、画面的 iroh 连接走中继时才要）；`0` 关掉；
/// `force` 总要一个；`only` 只用 TURN（不绑网卡、不走隧道，测试中继本身用）
#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnMode {
    Auto,
    Off,
    Force,
    Only,
}

impl TurnMode {
    fn from_env() -> Self {
        match std::env::var("P2PCLI_SCREEN_TURN").as_deref() {
            Ok("0") | Ok("off") | Ok("false") => TurnMode::Off,
            Ok("force") | Ok("1") => TurnMode::Force,
            Ok("only") => TurnMode::Only,
            _ => TurnMode::Auto,
        }
    }
}

/// 本机在不在中国大陆：0 还不知道，1 不在，2 在（见 [`set_location`]）
static REGION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 查到本机所在地时告诉这里：在中国大陆就不自动用 TURN。实测国内到 Cloudflare 的 TURN 丢包两成左右、
/// 接通要十几秒、大的关键帧几秒都收不全，比走自己的中继还差；海外用它兜底才划算
pub fn set_location(loc: &crate::rendezvous::GeoLoc) {
    REGION.store(if loc.in_mainland_china() { 2 } else { 1 }, Ordering::Relaxed);
}

/// 自动模式下这里能不能用 TURN：知道本机在海外才用；还没查到位置（服务器没装 IP 库、刚启动）也不用
fn turn_allowed_here() -> bool {
    REGION.load(Ordering::Relaxed) == 1
}

/// iroh 连接这会儿走的是中继（不是直连）：多半两边都打不通，WebRTC 直连也够呛，值得要一个 TURN 地址
fn conn_is_relayed(conn: &Connection) -> bool {
    let paths = conn.paths();
    let selected = paths.iter().find(|p| p.is_selected());
    selected.is_some_and(|p| !matches!(p.remote_addr(), iroh::TransportAddr::Ip(_)))
}

/// 去牵线服务器要 TURN 凭据的办法（节点启动时登记，见 [`crate::node`]）
pub type IceSource = Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(Vec<crate::rendezvous::IceServer>, u64)>> + Send>>
        + Send
        + Sync,
>;

static ICE_SOURCE: std::sync::Mutex<Option<IceSource>> = std::sync::Mutex::new(None);
/// 要到的凭据先留着（几小时有效），下次开画面不再问
static ICE_CACHE: std::sync::Mutex<Option<(Vec<crate::rendezvous::IceServer>, Instant)>> = std::sync::Mutex::new(None);

/// 登记要 TURN 凭据的办法；换了牵线服务器（改设置）时再登记一次，旧的缓存作废
pub fn set_ice_source(source: IceSource) {
    *ICE_SOURCE.lock().unwrap() = Some(source);
    *ICE_CACHE.lock().unwrap() = None;
}

/// 要到凭据、挑一个 UDP 的 TURN 地址、申请中继。哪一步不成都是 None（画面照样能用，只是少一条兜底）
async fn allocate_turn() -> Option<Arc<crate::turn::TurnAlloc>> {
    let cached = ICE_CACHE.lock().unwrap().clone();
    let servers = match cached {
        Some((servers, expires)) if expires > Instant::now() => servers,
        _ => {
            let source = ICE_SOURCE.lock().unwrap().clone()?;
            match tokio::time::timeout(Duration::from_secs(5), source()).await {
                Ok(Ok((servers, ttl))) if !servers.is_empty() => {
                    // 提前十分钟当过期，免得用到一半凭据失效续不了期
                    let keep = Duration::from_secs(ttl.saturating_sub(600));
                    if !keep.is_zero() {
                        *ICE_CACHE.lock().unwrap() = Some((servers.clone(), Instant::now() + keep));
                    }
                    servers
                }
                Ok(Ok(_)) => {
                    debug!("牵线服务器没配 TURN，画面不走 TURN 中继");
                    return None;
                }
                Ok(Err(e)) => {
                    debug!("要不到 TURN 凭据：{e:#}");
                    return None;
                }
                Err(_) => {
                    debug!("要 TURN 凭据超时");
                    return None;
                }
            }
        }
    };
    let server = crate::turn::TurnServer::pick(&servers).await?;
    match crate::turn::TurnAlloc::allocate(&server).await {
        Ok(a) => Some(a),
        Err(e) => {
            info!("TURN 中继申请不到，画面不走 TURN：{e:#}");
            None
        }
    }
}

fn usable_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_unspecified() && !v4.is_link_local() && !v4.is_multicast(),
        // IPv6 只要全局地址（2000::/3）：链路本地要带网卡号，跨网也用不上
        IpAddr::V6(v6) => (v6.segments()[0] & 0xE000) == 0x2000,
    }
}

async fn bind_sockets() -> Vec<Arc<UdpSocket>> {
    let ips: Vec<IpAddr> = tokio::task::spawn_blocking(|| {
        let mut ips = Vec::new();
        for iface in netdev::get_interfaces() {
            if !iface.is_up() || iface.is_loopback() {
                continue;
            }
            ips.extend(iface.ipv4.iter().map(|n| IpAddr::V4(n.addr())));
            ips.extend(iface.ipv6.iter().map(|n| IpAddr::V6(n.addr())));
        }
        ips
    })
    .await
    .unwrap_or_default();
    let mut seen = Vec::new();
    // IPv4 排前面（一般有私网地址，局域网直接通；公网 IPv4 再靠 STUN），IPv6 全局地址随后
    let mut ordered: Vec<IpAddr> = ips.iter().filter(|ip| ip.is_ipv4()).chain(ips.iter().filter(|ip| ip.is_ipv6())).copied().collect();
    ordered.retain(usable_ip);
    let mut out = Vec::new();
    for ip in ordered {
        if seen.contains(&ip) || out.len() >= MAX_SOCKETS {
            continue;
        }
        seen.push(ip);
        match bind_udp(SocketAddr::new(ip, 0)) {
            Ok(s) => out.push(Arc::new(s)),
            Err(e) => debug!(%ip, "WebRTC 绑本机地址失败：{e}"),
        }
    }
    out
}

/// 收发缓冲：一个 4K 关键帧几 MB，按发包节奏也会成串到，缓冲太小就丢
const SOCKET_BUFFER: usize = 8 << 20;

fn bind_udp(addr: SocketAddr) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(socket2::Protocol::UDP))?;
    if addr.is_ipv6() {
        let _ = socket.set_only_v6(true);
    }
    // 系统不给这么大就用它给的
    let _ = socket.set_recv_buffer_size(SOCKET_BUFFER);
    let _ = socket.set_send_buffer_size(SOCKET_BUFFER);
    socket.bind(&addr.into())?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket.into())
}

/// 是不是规规矩矩的“4 字节长度 + NAL”序列（长度刚好把整帧切完、没有空 NAL）。不是的话转不成 Annex B，不能走 WebRTC
pub(crate) fn is_length_prefixed(data: &[u8]) -> bool {
    let mut i = 0;
    while i < data.len() {
        let Some(head) = data.get(i..i + 4) else { return false };
        let len = u32::from_be_bytes(head.try_into().unwrap()) as usize;
        if len == 0 || i + 4 + len > data.len() {
            return false;
        }
        i += 4 + len;
    }
    !data.is_empty()
}

/// 带 4 字节长度前缀的 NAL 转成 Annex B（长度换成 00 00 00 01，长度一样，原地换）
fn lengths_to_annexb(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    let mut i = 0;
    while i + 4 <= out.len() {
        let len = u32::from_be_bytes(out[i..i + 4].try_into().unwrap()) as usize;
        out[i..i + 4].copy_from_slice(&[0, 0, 0, 1]);
        i += 4 + len;
    }
    out
}

// ---------------------------------------------------------------- STUN：问本机 IPv4 出口地址

const STUN_MAGIC: u32 = 0x2112_A442;

#[derive(Default)]
struct Stun {
    servers: Vec<SocketAddr>,
    /// 事务号 → 第几次发
    pending: HashMap<[u8; 12], u8>,
    tries: u8,
    found: Vec<SocketAddr>,
}

impl Stun {
    async fn start(&mut self, sockets: &[Arc<UdpSocket>]) {
        let list: Vec<String> = match std::env::var("P2PCLI_STUN") {
            Ok(v) if !v.trim().is_empty() => v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            _ => DEFAULT_STUN.iter().map(|s| s.to_string()).collect(),
        };
        let lookups = list.into_iter().map(|host| async move {
            tokio::time::timeout(Duration::from_secs(2), tokio::net::lookup_host(host)).await.ok().and_then(|r| r.ok())
        });
        for addrs in futures_util::future::join_all(lookups).await.into_iter().flatten() {
            // IPv4、IPv6 各留一个：IPv6 的出口地址也要问，本机看到的 IPv6 地址不一定是外面看到的
            let addrs: Vec<SocketAddr> = addrs.collect();
            self.servers.extend(addrs.iter().find(|a| a.is_ipv4()));
            self.servers.extend(addrs.iter().find(|a| a.is_ipv6()));
        }
        if self.servers.is_empty() {
            debug!("STUN 服务器一个都解析不出来，只用本机地址打洞");
        }
        self.retry(sockets);
    }

    fn active(&self) -> bool {
        !self.servers.is_empty() && self.tries < 4
    }

    fn retry(&mut self, sockets: &[Arc<UdpSocket>]) {
        if !self.active() {
            return;
        }
        self.tries += 1;
        for s in sockets {
            let Ok(local) = s.local_addr() else { continue };
            for server in self.servers.iter().filter(|a| a.is_ipv4() == local.is_ipv4()) {
                let txid: [u8; 12] = rand::random();
                let mut req = Vec::with_capacity(20);
                req.extend_from_slice(&0x0001u16.to_be_bytes());
                req.extend_from_slice(&0u16.to_be_bytes());
                req.extend_from_slice(&STUN_MAGIC.to_be_bytes());
                req.extend_from_slice(&txid);
                if s.try_send_to(&req, *server).is_ok() {
                    self.pending.insert(txid, self.tries);
                }
            }
        }
    }

    /// 是自己问的 STUN 回复：返回问到的出口地址（问到过的不再报）
    fn on_packet(&mut self, buf: &[u8]) -> Option<SocketAddr> {
        if buf.len() < 20 || u16::from_be_bytes([buf[0], buf[1]]) != 0x0101 || u32::from_be_bytes(buf[4..8].try_into().ok()?) != STUN_MAGIC {
            return None;
        }
        let txid: [u8; 12] = buf[8..20].try_into().ok()?;
        self.pending.remove(&txid)?;
        let addr = parse_mapped(buf, &txid)?;
        if self.found.contains(&addr) {
            return None;
        }
        self.found.push(addr);
        // 问到一个以后少问几次
        self.tries = self.tries.max(3);
        Some(addr)
    }
}

fn parse_mapped(buf: &[u8], txid: &[u8; 12]) -> Option<SocketAddr> {
    let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let body = buf.get(20..20 + len)?;
    let mut i = 0;
    let mut plain = None;
    while i + 4 <= body.len() {
        let ty = u16::from_be_bytes([body[i], body[i + 1]]);
        let alen = u16::from_be_bytes([body[i + 2], body[i + 3]]) as usize;
        let v = body.get(i + 4..i + 4 + alen)?;
        if (ty == 0x0020 || ty == 0x0001) && v.len() >= 20 && v[1] == 0x02 {
            let mut port = u16::from_be_bytes([v[2], v[3]]);
            let mut ip: [u8; 16] = v[4..20].try_into().ok()?;
            if ty == 0x0020 {
                port ^= (STUN_MAGIC >> 16) as u16;
                let mask: Vec<u8> = STUN_MAGIC.to_be_bytes().into_iter().chain(txid.iter().copied()).collect();
                for (b, m) in ip.iter_mut().zip(mask) {
                    *b ^= m;
                }
                return Some(SocketAddr::from((ip, port)));
            }
            plain = Some(SocketAddr::from((ip, port)));
        } else if (ty == 0x0020 || ty == 0x0001) && v.len() >= 8 && v[1] == 0x01 {
            let mut port = u16::from_be_bytes([v[2], v[3]]);
            let mut ip = [v[4], v[5], v[6], v[7]];
            if ty == 0x0020 {
                port ^= (STUN_MAGIC >> 16) as u16;
                for (b, m) in ip.iter_mut().zip(STUN_MAGIC.to_be_bytes()) {
                    *b ^= m;
                }
                return Some(SocketAddr::from((ip, port)));
            }
            plain = Some(SocketAddr::from((ip, port)));
        }
        i += 4 + alen.div_ceil(4) * 4;
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_tag_round_trip() {
        let tag = FrameTag { seq: 123_456_789, ts_us: 9_876_543_210, key: true, cfg_gen: 77, len: 300_000 };
        assert_eq!(FrameTag::decode(&tag.encode()), Some(tag));
        let tag = FrameTag { seq: u32::MAX as u64, ts_us: (1 << 48) - 1, key: false, cfg_gen: 0x7FFF, len: u32::MAX };
        assert_eq!(FrameTag::decode(&tag.encode()), Some(tag));
        // 帧号补高位：跨过 32 位边界前后都对
        assert_eq!(extend_seq(5, 0), 5);
        assert_eq!(extend_seq(2, (1 << 32) - 3), (1 << 32) + 2);
        assert_eq!(extend_seq(0xFFFF_FFFE, (1 << 32) + 1), 0xFFFF_FFFE);
    }

    #[test]
    fn lengths_annexb_round_trip() {
        let mut data = Vec::new();
        for nal in [&[0x65u8, 1, 2, 3][..], &[0x41, 9, 9][..]] {
            data.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            data.extend_from_slice(nal);
        }
        assert!(is_length_prefixed(&data));
        assert!(!is_length_prefixed(&[0x65; 32]));
        assert!(!is_length_prefixed(&[]));
        let annexb = lengths_to_annexb(&data);
        assert_eq!(annexb, vec![0, 0, 0, 1, 0x65, 1, 2, 3, 0, 0, 0, 1, 0x41, 9, 9]);
        let back = crate::screen::annexb_to_lengths(&annexb, VideoCodec::H264);
        assert_eq!(back.data, data);
        assert!(back.key);
    }

    /// 随机内容加上防竞争字节（00 00 后面跟 0~3 时插一个 03），像真编码器出的 NAL
    fn nal(header: &[u8], len: usize) -> Vec<u8> {
        let mut out = header.to_vec();
        let mut zeros = 0;
        while out.len() < len {
            // 多来点 0，逼出防竞争的情况
            let b: u8 = if rand::random::<u8>() < 40 { 0 } else { rand::random() };
            if zeros >= 2 && b <= 3 {
                out.push(3);
                zeros = 0;
            }
            out.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        // NAL 不以 0 结尾（真码流最后有 rbsp 停止位）
        out.push(0x80);
        out
    }

    fn frame(nals: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for n in nals {
            out.extend_from_slice(&(n.len() as u32).to_be_bytes());
            out.extend_from_slice(n);
        }
        out
    }

    fn nal_lens(mut d: &[u8]) -> Vec<usize> {
        let mut out = Vec::new();
        while d.len() >= 4 {
            let n = u32::from_be_bytes(d[..4].try_into().unwrap()) as usize;
            out.push(n);
            d = &d[(4 + n).min(d.len())..];
        }
        out
    }

    fn has_lan_address() -> bool {
        let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") else { return false };
        if s.connect("192.0.2.1:9").is_err() {
            return false;
        }
        s.local_addr().is_ok_and(|a| !a.ip().is_loopback() && !a.ip().is_unspecified())
    }

    /// 两头真的打通 WebRTC：H.264、H.265 的帧（含要分片的大关键帧、多个 NAL、防竞争字节）一字不差地到，帧号对得上
    #[tokio::test(flavor = "multi_thread")]
    async fn frames_arrive_byte_exact_over_webrtc() {
        if !has_lan_address() {
            eprintln!("本机没有网卡地址，跳过");
            return;
        }
        let (hs_tx, mut hs_rx) = mpsc::unbounded_channel();
        let (vs_tx, mut vs_rx) = mpsc::unbounded_channel();
        let (f_tx, mut f_rx) = mpsc::channel(FRAME_QUEUE);
        let host = Arc::new(RtcLink::host(hs_tx, 8_000_000, None).await.unwrap());
        let viewer = Arc::new(RtcLink::viewer(vs_tx, f_tx, None).await.unwrap());
        let (h, v) = (host.clone(), viewer.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(sig) = hs_rx.recv() => v.signal(sig),
                    Some(sig) = vs_rx.recv() => h.signal(sig),
                    else => break,
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(host.state.connected() && viewer.state.connected()) {
            assert!(Instant::now() < deadline, "10 秒内要打通");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let mut seq = 0u64;
        for codec in [VideoCodec::H264, VideoCodec::H265] {
            let (idr, p, sei): (&[u8], &[u8], &[u8]) = match codec {
                VideoCodec::H264 => (&[0x65], &[0x41], &[0x06]),
                VideoCodec::H265 => (&[0x26, 0x01], &[0x02, 0x01], &[0x4E, 0x01]),
            };
            for i in 0..30 {
                seq += 1;
                let key = i % 10 == 0;
                let data = if key {
                    frame(&[nal(sei, 40), nal(idr, 300_000)])
                } else {
                    frame(&[nal(p, 5_000 + i * 700), nal(p, 900)])
                };
                let tag = FrameTag { seq, ts_us: seq * 16_667, key, cfg_gen: 1, len: 0 };
                host.send_frame(tag, codec, &data);
                let got = tokio::time::timeout(Duration::from_secs(5), f_rx.recv()).await.expect("5 秒内要收到").unwrap();
                assert_eq!(got.tag, FrameTag { len: data.len() as u32, ..tag }, "{codec:?} 第 {i} 帧帧号对不上");
                assert!(got.contiguous);
                let back = crate::screen::annexb_to_lengths_any(&got.data);
                if back != data {
                    let at = back.iter().zip(&data).position(|(a, b)| a != b);
                    panic!(
                        "{codec:?} 第 {i} 帧内容不一样：收到 {} 字节（Annex B {} 字节，开头 {:02x?}），发的 {} 字节，第一个不同在 {at:?}；收到的 NAL 长度 {:?}",
                        back.len(),
                        got.data.len(),
                        &got.data[..got.data.len().min(12)],
                        data.len(),
                        nal_lens(&back),
                    );
                }
            }
        }
    }

    /// 搭一对接通的 WebRTC（信令在进程里转）
    /// 两个本机 iroh 端点连起来，画面的 WebRTC 不绑网卡、只走连接的数据报（隧道），帧要逐字节到
    #[tokio::test]
    async fn frames_arrive_over_tunnel_only() {
        use iroh::Endpoint;
        const ALPN: &[u8] = b"p2pcli/test-tunnel";
        let ep = || async {
            Endpoint::builder(iroh::endpoint::presets::N0)
                .alpns(vec![ALPN.to_vec()])
                .clear_address_lookup()
                .relay_mode(iroh::RelayMode::Disabled)
                .bind_addr((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap()
                .bind().await.unwrap()
        };
        let (server, client) = (ep().await, ep().await);
        let mut addr = iroh::EndpointAddr::new(server.id());
        for a in server.bound_sockets() {
            addr = addr.with_ip_addr(a);
        }
        let accept = {
            let server = server.clone();
            tokio::spawn(async move { server.accept().await.unwrap().await.unwrap() })
        };
        let viewer_conn = client.connect(addr, ALPN).await.unwrap();
        let host_conn = accept.await.unwrap();

        let (hs_tx, mut hs_rx) = mpsc::unbounded_channel();
        let (vs_tx, mut vs_rx) = mpsc::unbounded_channel();
        let (f_tx, mut f_rx) = mpsc::channel(FRAME_QUEUE);
        let host = Arc::new(RtcLink::tunnel_only(Role::Host { start_bitrate: 8_000_000 }, hs_tx, None, host_conn).await.unwrap());
        let viewer = Arc::new(RtcLink::tunnel_only(Role::Viewer, vs_tx, Some(f_tx), viewer_conn).await.unwrap());
        let (h, v) = (host.clone(), viewer.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(sig) = hs_rx.recv() => v.signal(sig),
                    Some(sig) = vs_rx.recv() => h.signal(sig),
                    else => break,
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !(host.state.connected() && viewer.state.connected()) {
            assert!(Instant::now() < deadline, "10 秒内隧道要接通");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for i in 0..40u64 {
            let key = i % 10 == 0;
            let data = if key { frame(&[nal(&[0x26, 0x01], 200_000)]) } else { frame(&[nal(&[0x02, 0x01], 3_000 + i as usize * 500)]) };
            let tag = FrameTag { seq: i + 1, ts_us: i * 16_667, key, cfg_gen: 1, len: 0 };
            host.send_frame(tag, VideoCodec::H265, &data);
            let got = tokio::time::timeout(Duration::from_secs(5), f_rx.recv()).await.expect("5 秒内要收到").unwrap();
            assert_eq!(got.tag.seq, i + 1);
            assert_eq!(crate::screen::annexb_to_lengths_any(&got.data), data, "第 {i} 帧内容不一样");
        }
        drop((host, viewer));
        client.close().await;
        server.close().await;
    }

    /// 两边都只走 TURN（不绑网卡、不走隧道）：视频帧经 Cloudflare 中继两次才到，打洞检查、DTLS、发收帧全走 TURN。
    /// 凭据从牵线服务器要（`P2PCLI_TEST_RDV_URL`，国内要连 Worker 可设 `HTTPS_PROXY`），平时不跑：
    /// `cargo test -p p2pcli-core --lib frames_over_turn -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn frames_over_turn() {
        let _ = tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::from_default_env()).with_test_writer().try_init();
        let url = std::env::var("P2PCLI_TEST_RDV_URL").expect("要设 P2PCLI_TEST_RDV_URL");
        // SAFETY: 只在这个测试里设，测试开头、别的线程还没读环境变量
        unsafe { std::env::set_var("P2PCLI_SCREEN_TURN", "only") };
        let proxy = std::env::var("HTTPS_PROXY").ok().and_then(|p| p.parse::<url::Url>().ok());
        let key = iroh::SecretKey::generate();
        let (push_tx, _push_rx) = mpsc::unbounded_channel();
        let link = crate::rdv_ws::WsLink::connect(&url, &key, push_tx, proxy.as_ref()).await.expect("连不上牵线服务器");
        set_ice_source(Arc::new(move || {
            let link = link.clone();
            Box::pin(async move {
                match link.request(&crate::rendezvous::RdvRequest::IceServers).await? {
                    crate::rendezvous::RdvResponse::IceServers { servers, ttl } => Ok((servers, ttl)),
                    other => Err(anyhow!("牵线服务器回的不对：{other:?}")),
                }
            })
        }));

        let started = Instant::now();
        let (host, viewer, mut f_rx) = connected_pair_within(8_000_000, Duration::from_secs(30)).await;
        println!("经 TURN 接通用时 {:?}", started.elapsed());
        let mut seq = 0u64;
        let mut lat = Vec::new();
        // 帧从一个包大小逐步加到关键帧大小：哪一档开始收不到，一眼能看出来
        let sizes = [800usize, 800, 3_000, 10_000, 30_000, 60_000, 120_000];
        for i in 0..40u64 {
            seq += 1;
            let size = sizes[(i as usize).min(sizes.len() - 1)];
            let key = i == 0 || size >= 60_000;
            let data = frame(&[nal(if key { &[0x65] } else { &[0x41] }, size)]);
            println!("发第 {i} 帧 {size} 字节");
            let tag = FrameTag { seq, ts_us: seq * 16_667, key, cfg_gen: 1, len: 0 };
            let sent = Instant::now();
            host.send_frame(tag, VideoCodec::H264, &data);
            let got = tokio::time::timeout(Duration::from_secs(5), f_rx.recv()).await.expect("5 秒内要收到").unwrap();
            assert_eq!(got.tag.seq, seq, "帧号对不上");
            assert_eq!(crate::screen::annexb_to_lengths_any(&got.data), data, "第 {i} 帧内容对不上");
            lat.push(sent.elapsed());
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        assert!(host.state.via_turn(), "被连方的视频应该走 TURN");
        lat.sort();
        println!("40 帧都对，单帧延迟中位 {:?}、最慢 {:?}；往返 {:?}", lat[lat.len() / 2], lat.last().unwrap(), host.state.link().map(|l| l.1));
        drop(viewer);
    }

    async fn connected_pair(start_bitrate: u32) -> (Arc<RtcLink>, Arc<RtcLink>, mpsc::Receiver<RtcFrame>) {
        connected_pair_within(start_bitrate, Duration::from_secs(10)).await
    }

    async fn connected_pair_within(start_bitrate: u32, within: Duration) -> (Arc<RtcLink>, Arc<RtcLink>, mpsc::Receiver<RtcFrame>) {
        let (hs_tx, mut hs_rx) = mpsc::unbounded_channel();
        let (vs_tx, mut vs_rx) = mpsc::unbounded_channel();
        let (f_tx, f_rx) = mpsc::channel(FRAME_QUEUE);
        let host = Arc::new(RtcLink::host(hs_tx, start_bitrate, None).await.unwrap());
        let viewer = Arc::new(RtcLink::viewer(vs_tx, f_tx, None).await.unwrap());
        let (h, v) = (host.clone(), viewer.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(sig) = hs_rx.recv() => v.signal(sig),
                    Some(sig) = vs_rx.recv() => h.signal(sig),
                    else => break,
                }
            }
        });
        let deadline = Instant::now() + within;
        while !(host.state.connected() && viewer.state.connected()) {
            assert!(Instant::now() < deadline, "{within:?} 内要打通");
            assert!(!host.state.is_dead() && !viewer.state.is_dead(), "WebRTC 放弃了（打不通）");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (host, viewer, f_rx)
    }

    /// 持续大码率（60 帧、每帧约 100 KB，约 48 Mbps）：本机网卡上收得过来，延迟不越积越大。
    /// 一种是起步就按大码率估（清晰档），一种是从小码率起步、中途要大码率（均衡档往上爬）
    #[tokio::test(flavor = "multi_thread")]
    // 调试版的纯 Rust 加解密太慢，48 Mbps 收发不过来；只在 release 下跑：
    // cargo test --release -p p2pcli-core --lib sustained_high_bitrate
    #[cfg_attr(debug_assertions, ignore = "压力测试要用 --release 跑")]
    async fn sustained_high_bitrate_keeps_up() {
        if !has_lan_address() {
            eprintln!("本机没有网卡地址，跳过");
            return;
        }
        for start in [60_000_000u32, 5_000_000] {
            let (host, _viewer, mut f_rx) = connected_pair(start).await;
            host.set_desired_bitrate(60_000_000);
            let sent_at = Arc::new(std::sync::Mutex::new(HashMap::<u64, Instant>::new()));
            let (h, sent) = (host.clone(), sent_at.clone());
            let sender = tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_micros(16_667));
                for seq in 1..=300u64 {
                    tick.tick().await;
                    let key = seq % 120 == 1;
                    let data = frame(&[nal(if key { &[0x65] } else { &[0x41] }, if key { 400_000 } else { 100_000 })]);
                    sent.lock().unwrap().insert(seq, Instant::now());
                    h.send_frame(FrameTag { seq, ts_us: seq, key, cfg_gen: 1, len: 0 }, VideoCodec::H264, &data);
                }
            });
            let mut delays = Vec::new();
            let mut got = 0;
            while let Ok(Some(f)) = tokio::time::timeout(Duration::from_secs(3), f_rx.recv()).await {
                got += 1;
                let at = sent_at.lock().unwrap()[&f.tag.seq];
                delays.push((f.tag.seq, at.elapsed()));
                if f.tag.seq == 300 {
                    break;
                }
            }
            sender.await.unwrap();
            // 第 2 秒以后的延迟（起步那一秒带宽估计还在往上探）
            let mut late: Vec<Duration> = delays.iter().filter(|(s, _)| *s > 60).map(|(_, d)| *d).collect();
            late.sort();
            let p95 = late.get(late.len() * 95 / 100).copied().unwrap_or_default();
            let max = late.last().copied().unwrap_or_default();
            eprintln!("起步 {} Mbps：收到 {got}/300 帧，第 2 秒起延迟 95% {p95:?}、最长 {max:?}", start / 1_000_000);
            assert!(got >= 290, "起步 {start}：300 帧只收到 {got}");
            assert!(p95 < Duration::from_millis(150), "起步 {start}：延迟太大 {p95:?}");
        }
    }

    #[test]
    fn stun_xor_mapped_address() {
        let txid = [7u8; 12];
        let ip = [203u8, 0, 113, 9];
        let port = 54321u16;
        let mut attr = vec![0x00, 0x01];
        attr.extend_from_slice(&(port ^ (STUN_MAGIC >> 16) as u16).to_be_bytes());
        for (b, m) in ip.iter().zip(STUN_MAGIC.to_be_bytes()) {
            attr.push(b ^ m);
        }
        let mut msg = vec![0x01, 0x01];
        msg.extend_from_slice(&((4 + attr.len()) as u16).to_be_bytes());
        msg.extend_from_slice(&STUN_MAGIC.to_be_bytes());
        msg.extend_from_slice(&txid);
        msg.extend_from_slice(&0x0020u16.to_be_bytes());
        msg.extend_from_slice(&(attr.len() as u16).to_be_bytes());
        msg.extend_from_slice(&attr);
        let mut stun = Stun::default();
        stun.pending.insert(txid, 1);
        assert_eq!(stun.on_packet(&msg), Some(SocketAddr::from((ip, port))));
        // 同一个事务号不认第二次
        assert_eq!(stun.on_packet(&msg), None);
    }

    /// 编码器出得比目标码率多时，发的速度跟着实际进来的速度走；进来的少了再慢慢降回去
    #[test]
    fn pacer_follows_input_rate() {
        let mut p = Pacer::new(pacing_rate(4_000_000));
        assert_eq!(p.effective_rate(), 10_000_000);
        let t0 = Instant::now();
        p.in_since = t0;
        p.in_bytes = 1_000_000; // 250 ms 进来 1 MB = 32 Mbps
        p.measure_input(t0 + Duration::from_millis(250));
        assert_eq!(p.effective_rate(), 64_000_000);
        // 后面一个窗口没东西进来：减一半，不是一下掉到底
        p.measure_input(t0 + Duration::from_millis(500));
        assert_eq!(p.effective_rate(), 32_000_000);
    }

    /// RFC 5769 2.3 的 IPv6 样例：XOR-MAPPED-ADDRESS 是 [2001:db8:1234:5678:11:2233:4455:6677]:32853
    #[test]
    fn stun_xor_mapped_address_v6() {
        let txid = [0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6, 0x86, 0xfa, 0x87, 0xdf, 0xae];
        let attr = [
            0x00, 0x20, 0x00, 0x14, 0x00, 0x02, 0xa1, 0x47, 0x01, 0x13, 0xa9, 0xfa, 0xa5, 0xd3, 0xf1, 0x79, 0xbc, 0x25, 0xf4, 0xb5, 0xbe,
            0xd2, 0xb9, 0xd9,
        ];
        let mut msg = vec![0x01, 0x01];
        msg.extend_from_slice(&(attr.len() as u16).to_be_bytes());
        msg.extend_from_slice(&STUN_MAGIC.to_be_bytes());
        msg.extend_from_slice(&txid);
        msg.extend_from_slice(&attr);
        let mut stun = Stun::default();
        stun.pending.insert(txid, 1);
        assert_eq!(stun.on_packet(&msg), Some("[2001:db8:1234:5678:11:2233:4455:6677]:32853".parse().unwrap()));
    }
}
