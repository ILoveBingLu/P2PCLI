//! QUIC 传输参数：除了拥塞控制，都沿用 iroh 的默认值。
//!
//! 拥塞控制默认用 Resilient（先跑 Cubic，保证局域网和干净广域网零回归；一旦在往返 40 ms 以上的
//! 跨境链路上观察到非拥塞高丢包导致 Cubic 窗口塌陷，自动切到带延迟护栏的 Brutal 抗丢包模式）。
//!
//! 背景：
//! - 以前往返 20 ms 以上自动换成 BBR3，但真实跨境链路上 noq 1.4.0 的 BBR3 在零星丢包后带宽估计
//!   会一路跌到 0.5 Mbps 且恢复不了，且 BBRv3 自身 2% 的丢包阈值在晚高峰 15%~30% 跨境丢包下也会持续回退。
//! - 纯 Cubic 在干净或偶尔突发丢包的链路很稳，但遇到上海↔新加坡晚高峰这种 RTT ~200 ms、
//!   随机丢包 15%~30% 但延迟不膨胀的跨境链路时，窗口会被打死到 2~6 KB，码率跌到 0.05 Mbps，
//!   远程画面卡成幻灯片。
//! - 带延迟护栏的 Brutal 借鉴 Hysteria2 思路，通过 `ControllerMetrics::pacing_rate` 直接驱动 noq 的
//!   Pacer，按最近 5 秒实测丢包率补偿发送速率；同时用 RTT 膨胀护栏和交付率校准防浅队列正反馈风暴，
//!   窗口封顶在 768 KB 以内，守住 noq 接收缓冲 1024 个不连续数据块的红线。
//!
//! 环境变量 `P2PCLI_CC` 可手动覆盖：
//! - `resilient`（默认）：Cubic 起步，跨境非拥塞高丢包自动切 Brutal
//! - `cubic`：始终用 Cubic
//! - `brutal` / `brutal:<Mbps>`：始终用 Brutal（可指定目标带宽上限，单位 Mbps，如 `brutal:30`）
//! - `bbr3`：始终用 BBR3
//! - `auto`：旧按延迟选（往返 20 ms 以上用 BBR3，否则 Cubic）
//!
//! 流量窗口别放大：noq 的接收缓冲最多容纳 1024 个不连续的数据块，默认的 1.25 MB 窗口刚好在这条线以内；
//! 放大以后，丢包交错时会超过这个数，对方直接把连接掐断（实测复现过）。

use std::any::Any;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iroh::endpoint::{AckFrequencyConfig, Controller, ControllerFactory, ControllerMetrics, QuicTransportConfig, VarInt};
use noq_proto::RttEstimator;
use noq_proto::congestion::{Bbr3Config, CubicConfig};

/// auto 模式下最小往返延迟到这个值就当作广域网链路，改用 BBR3
const WAN_RTT: Duration = Duration::from_millis(20);
/// auto 模式攒够这么多次确认再判断：刚开始往返延迟的估计还没有真实采样
const DECIDE_AFTER_ACKS: u32 = 16;

/// Resilient 模式下触发 Cubic → Brutal 切换的最低往返延迟（避开局域网与近距离国内线）
const RESILIENT_MIN_RTT: Duration = Duration::from_millis(40);
/// 切换前最近 5 秒至少要有这么多包样本，避免刚建连的几帧误判
const RESILIENT_MIN_SAMPLES: u64 = 40;
/// 切换前最近 5 秒丢包率阈值（1.5% 以上在长往返链路上 Cubic 已严重掉速）
const RESILIENT_LOSS_THRESHOLD: f64 = 0.015;
/// 只有 Cubic 拥塞窗口确实已被丢包压低到该值以下时才切换，避免干扰跑得很好的 Cubic
const RESILIENT_CUBIC_CWND_THRESHOLD: u64 = 128 * 1024;

/// Brutal 滑动窗口槽数（每槽 1 秒，共 5 秒，与 Hysteria2 Brutal 一致）
const PKT_SLOTS: usize = 5;
/// 丢包率参与补偿所需的最小包数
const BRUTAL_MIN_SAMPLES: u64 = 20;
/// 最低有效送达率（对应最多 5 倍丢包补偿，防止 80%+ 极端丢包时发包失控）
const BRUTAL_MIN_ACK_RATE: f64 = 0.20;
/// Brutal 窗口倍率（2 × BDP，确保丢包触发快速重传而不是掉进 PTO 超时）
const BRUTAL_CWND_MULTIPLIER: f64 = 2.0;
/// 拥塞窗口上限：严格低于 noq 1.25 MB 接收窗口与 1024 个不连续块上限
const BRUTAL_MAX_CWND: u64 = 768 * 1024;
/// 自适应 Brutal 的初始目标有效带宽（16 Mbps，对应均衡档满码率）
const BRUTAL_INITIAL_BPS: u64 = 16_000_000;
/// 自适应 Brutal 的最低/最高目标有效带宽与发送速率封顶
const BRUTAL_MIN_BPS: u64 = 2_000_000;
const BRUTAL_MIN_PROBED_BPS: u64 = 8_000_000;
const BRUTAL_MAX_TARGET_BPS: u64 = 160_000_000;
const BRUTAL_MAX_SEND_BPS: u64 = 240_000_000;
/// 环境变量 brutal:<Mbps> 允许填写的合理范围
const BRUTAL_ENV_MIN_MBPS: u64 = 1;
const BRUTAL_ENV_MAX_MBPS: u64 = 500;

pub fn transport_config() -> QuicTransportConfig {
    transport_config_with(Mode::from_env())
}

/// 指定拥塞控制的做法，测试对比用
pub fn transport_config_with(mode: Mode) -> QuicTransportConfig {
    let config = AdaptiveConfig { mode, ..Default::default() };
    // 高丢包跨境链路上缩短延迟确认并立刻回报乱序空洞，减少单次重传额外等待（旧对端不支持该扩展时自动忽略）
    let mut ack_freq = AckFrequencyConfig::default();
    ack_freq
        .ack_eliciting_threshold(VarInt::from_u32(1))
        .reordering_threshold(VarInt::from_u32(1))
        .max_ack_delay(Some(Duration::from_millis(5)));
    QuicTransportConfig::builder()
        .congestion_controller_factory(Arc::new(config))
        .ack_frequency_config(Some(ack_freq))
        .build()
}

/// 拥塞控制用哪种
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// 默认：Cubic 起步，跨境非拥塞高丢包时自动切到带延迟护栏的 Brutal
    #[default]
    Resilient,
    /// 始终用 Cubic
    Cubic,
    /// 始终用 BBR3
    Bbr3,
    /// 旧按延迟选：往返 20 ms 以上用 BBR3，否则 Cubic
    Auto,
    /// 始终用带延迟护栏的 Brutal；`Some(bps)` 表示固定目标带宽，`None` 表示自适应探测
    Brutal(Option<u64>),
}

impl Mode {
    /// 解析环境变量 `P2PCLI_CC`：
    /// `resilient`（默认）、`cubic`、`bbr3`、`auto`、`brutal` 或 `brutal:<Mbps>`
    pub fn from_env() -> Mode {
        match std::env::var("P2PCLI_CC") {
            Ok(v) => Self::parse(&v),
            Err(_) => Mode::default(),
        }
    }

    pub fn parse(raw: &str) -> Mode {
        let s = raw.trim().to_ascii_lowercase();
        if let Some(rest) = s.strip_prefix("brutal:") {
            if let Ok(mbps) = rest.trim().parse::<u64>() {
                let clamped = mbps.clamp(BRUTAL_ENV_MIN_MBPS, BRUTAL_ENV_MAX_MBPS);
                return Mode::Brutal(Some(clamped * 1_000_000));
            }
            return Mode::Brutal(None);
        }
        match s.as_str() {
            "cubic" => Mode::Cubic,
            "bbr3" => Mode::Bbr3,
            "auto" => Mode::Auto,
            "brutal" => Mode::Brutal(None),
            "resilient" | "" => Mode::Resilient,
            _ => Mode::default(),
        }
    }
}

/// 这条路量到的最小往返；还没有确认时是空
pub fn min_rtt(controller: Box<dyn Controller>) -> Option<Duration> {
    let adaptive = controller.into_any().downcast::<Adaptive>().ok()?;
    adaptive.min_rtt
}

/// 这条连接现在用的拥塞控制算法，调试和测试用
pub fn algorithm(controller: Box<dyn Controller>) -> Option<&'static str> {
    let adaptive = controller.into_any().downcast::<Adaptive>().ok()?;
    Some(match adaptive.active {
        Active::Cubic => "cubic",
        Active::Bbr3 => "bbr3",
        Active::Brutal => "brutal",
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Active {
    Cubic,
    Bbr3,
    Brutal,
}

#[derive(Debug, Default)]
struct AdaptiveConfig {
    cubic: Arc<CubicConfig>,
    bbr: Arc<Bbr3Config>,
    mode: Mode,
}

impl ControllerFactory for AdaptiveConfig {
    fn build(self: Arc<Self>, now: Instant, current_mtu: u16) -> Box<dyn Controller> {
        let fixed_brutal = match self.mode {
            Mode::Brutal(bps) => bps,
            _ => None,
        };
        let active = match self.mode {
            Mode::Bbr3 => Active::Bbr3,
            Mode::Brutal(_) => Active::Brutal,
            Mode::Resilient | Mode::Cubic | Mode::Auto => Active::Cubic,
        };
        Box::new(Adaptive {
            cubic: self.cubic.clone().build(now, current_mtu),
            bbr: self.bbr.clone().build(now, current_mtu),
            brutal: Brutal::new(now, current_mtu, fixed_brutal),
            mode: self.mode,
            active,
            acks: if self.mode == Mode::Auto { 0 } else { DECIDE_AFTER_ACKS },
            min_rtt: None,
            pkts: PktWindow::new(now),
            mtu: current_mtu,
        })
    }
}

/// 5 秒滑动窗口的确认/丢包计数器（零分配固定数组）
#[derive(Debug, Clone)]
struct PktSlot {
    sec: u64,
    acked: u64,
    lost: u64,
}

#[derive(Debug, Clone)]
struct PktWindow {
    origin: Instant,
    slots: [PktSlot; PKT_SLOTS],
}

impl PktWindow {
    fn new(now: Instant) -> Self {
        Self {
            origin: now,
            slots: std::array::from_fn(|_| PktSlot { sec: u64::MAX, acked: 0, lost: 0 }),
        }
    }

    fn slot_mut(&mut self, now: Instant) -> &mut PktSlot {
        let sec = now.saturating_duration_since(self.origin).as_secs();
        let idx = (sec as usize) % PKT_SLOTS;
        let slot = &mut self.slots[idx];
        if slot.sec != sec {
            slot.sec = sec;
            slot.acked = 0;
            slot.lost = 0;
        }
        slot
    }

    fn on_ack(&mut self, now: Instant) {
        self.slot_mut(now).acked += 1;
    }

    fn on_loss(&mut self, now: Instant) {
        self.slot_mut(now).lost += 1;
    }

    /// 返回最近 5 秒窗口内的 `(已确认包数, 丢包数)`
    fn counts(&self, now: Instant) -> (u64, u64) {
        let cur = now.saturating_duration_since(self.origin).as_secs();
        let (mut acked, mut lost) = (0u64, 0u64);
        for s in &self.slots {
            if s.sec != u64::MAX && cur.saturating_sub(s.sec) < PKT_SLOTS as u64 {
                acked += s.acked;
                lost += s.lost;
            }
        }
        (acked, lost)
    }

    fn ack_rate(&self, now: Instant, min_samples: u64) -> f64 {
        let (acked, lost) = self.counts(now);
        let total = acked + lost;
        if total < min_samples {
            return 1.0;
        }
        (acked as f64 / total as f64).clamp(BRUTAL_MIN_ACK_RATE, 1.0)
    }

    fn loss_rate(&self, now: Instant, min_samples: u64) -> f64 {
        1.0 - self.ack_rate(now, min_samples)
    }
}

/// 带延迟护栏的 Brutal 拥塞控制（类似 Hysteria2 Brutal + 延迟退让与交付率防风暴）：
/// - 发包速率 = `target_bps / ack_rate`，通过 `ControllerMetrics::pacing_rate` 直接驱动 noq Pacer。
/// - 拥塞窗口 = `pacing_bytes_per_sec * srtt * 2`，封顶 768 KB 以免撑爆 noq 的 1024 乱序块上限。
/// - 自适应模式（未固定目标带宽）下：
///   1) `srtt - min_rtt` 明显膨胀时视为真排队拥塞，回调 `target_bps`；
///   2) 持续饱和发包却交付不足（`delivered_bps < target_bps * 0.72` 且有丢包）时视为撞上浅队列瓶颈，
///      将 `target_bps` 贴回实测交付速率，杜绝浅队列丢尾引发的丢包补偿正反馈风暴；
///   3) 无排队且饱和发包时缓慢上探；app 受限（如静止桌面）时维持 `target_bps` 不塌陷。
#[derive(Debug, Clone)]
struct Brutal {
    mtu: u16,
    fixed_bps: Option<u64>,
    target_bps: u64,
    srtt: Duration,
    min_rtt: Duration,
    /// 最近一次刷新最低往返的时间（每 15 秒允许缓慢放宽，适配中途换路）
    min_rtt_at: Instant,
    pkts: PktWindow,
    last_adapt: Instant,
    last_ecn_backoff: Instant,
    /// 近期交付速率与发送饱和度统计窗口
    delivery_since: Instant,
    delivery_bytes: u64,
    sent_bytes_in_window: u64,
    saturated_in_window: bool,
    cwnd_limited_in_window: bool,
    last_delivered_bps: u64,
    last_sent_bps: u64,
    last_delivered_saturated: bool,
    /// 连续命中浅队列瓶颈条件的刷新窗口数（需连续 2 窗确认，消除静止→突发首窗的 1-RTT 管线滞后假阳性）
    shallow_bad_windows: u8,
    /// 最近一次事件时间戳（单调递增，供 window()/metrics() 使用以保持时间确定性）
    last_now: Instant,
}

impl Brutal {
    fn new(now: Instant, mtu: u16, fixed_bps: Option<u64>) -> Self {
        let initial = fixed_bps.unwrap_or(BRUTAL_INITIAL_BPS).clamp(BRUTAL_MIN_BPS, BRUTAL_MAX_TARGET_BPS);
        Self {
            mtu,
            fixed_bps,
            target_bps: initial,
            srtt: Duration::from_millis(100),
            min_rtt: Duration::ZERO,
            min_rtt_at: now,
            pkts: PktWindow::new(now),
            last_adapt: now,
            last_ecn_backoff: now,
            delivery_since: now,
            delivery_bytes: 0,
            sent_bytes_in_window: 0,
            saturated_in_window: false,
            cwnd_limited_in_window: false,
            last_delivered_bps: 0,
            last_sent_bps: 0,
            last_delivered_saturated: false,
            shallow_bad_windows: 0,
            last_now: now,
        }
    }

    /// 从 Cubic 热切换进来时承接已采集的丢包窗口与往返估计，避免冷启动再等几秒
    fn seed_from(&mut self, now: Instant, pkts: PktWindow, min_rtt: Duration, srtt: Duration, mtu: u16) {
        self.mtu = mtu;
        self.pkts = pkts;
        self.min_rtt = min_rtt;
        self.min_rtt_at = now;
        self.srtt = srtt.max(min_rtt);
        self.last_adapt = now;
        self.delivery_since = now;
        self.delivery_bytes = 0;
        self.sent_bytes_in_window = 0;
        self.saturated_in_window = false;
        self.cwnd_limited_in_window = false;
        self.last_delivered_bps = 0;
        self.last_sent_bps = 0;
        self.last_delivered_saturated = false;
        self.shallow_bad_windows = 0;
        self.last_now = now;
    }

    fn touch_now(&mut self, now: Instant) {
        self.last_now = self.last_now.max(now);
    }

    fn on_sent(&mut self, now: Instant, bytes: u64) {
        self.touch_now(now);
        self.sent_bytes_in_window = self.sent_bytes_in_window.saturating_add(bytes);
    }

    fn pacing_bytes_per_sec(&self, now: Instant) -> u64 {
        let ack_rate = self.pkts.ack_rate(now, BRUTAL_MIN_SAMPLES);
        let send_bps = (self.target_bps as f64 / ack_rate).clamp(BRUTAL_MIN_BPS as f64, BRUTAL_MAX_SEND_BPS as f64);
        (send_bps / 8.0) as u64
    }

    fn cwnd_for(&self, pacing_bytes_per_sec: u64) -> u64 {
        let min_cwnd = (u64::from(self.mtu) * 10).max(16 * 1024);
        let srtt = self.srtt.max(Duration::from_millis(10));
        let raw = (pacing_bytes_per_sec as f64 * srtt.as_secs_f64() * BRUTAL_CWND_MULTIPLIER) as u64;
        raw.clamp(min_cwnd, BRUTAL_MAX_CWND)
    }

    fn adapt(&mut self, now: Instant) {
        self.touch_now(now);
        if self.fixed_bps.is_some() || self.min_rtt.is_zero() {
            return;
        }
        let interval = self.srtt.clamp(Duration::from_millis(200), Duration::from_millis(500));
        if now.saturating_duration_since(self.last_adapt) < interval {
            return;
        }
        self.last_adapt = now;

        // 统计窗口随 RTT 伸缩（至少 0.8 秒或 4 个 RTT），避免单帧突发受 1-RTT 管线滞后影响
        let mut delivery_refreshed = false;
        let min_span = Duration::from_millis(800).max(self.srtt.saturating_mul(4));
        let del_span = now.saturating_duration_since(self.delivery_since);
        if del_span >= min_span {
            let pacing_bytes_s = self.pacing_bytes_per_sec(now);
            let pacing_bps = pacing_bytes_s.saturating_mul(8);
            let srtt_s = self.srtt.max(Duration::from_millis(10)).as_secs_f64();
            let cwnd_bps = (self.cwnd_for(pacing_bytes_s) as f64 * 8.0 / srtt_s) as u64;
            let send_cap_bps = pacing_bps.min(cwnd_bps).max(BRUTAL_MIN_BPS);

            self.last_delivered_bps = (self.delivery_bytes as f64 * 8.0 / del_span.as_secs_f64()) as u64;
            self.last_sent_bps = (self.sent_bytes_in_window as f64 * 8.0 / del_span.as_secs_f64()) as u64;

            // 仅凭单次多包帧的 !app_limited 不足以判定链路打满：需窗口内真实发包速率逼近当前发送上限
            let pacing_saturated =
                self.saturated_in_window && self.last_sent_bps >= (send_cap_bps as f64 * 0.78) as u64;
            let cwnd_saturated =
                self.cwnd_limited_in_window && self.last_sent_bps >= (cwnd_bps as f64 * 0.75) as u64;
            self.last_delivered_saturated = pacing_saturated || cwnd_saturated;

            self.delivery_since = now;
            self.delivery_bytes = 0;
            self.sent_bytes_in_window = 0;
            self.saturated_in_window = false;
            self.cwnd_limited_in_window = false;
            delivery_refreshed = true;
        }

        let queue = self.srtt.saturating_sub(self.min_rtt);
        let queue_high = (self.min_rtt / 3).clamp(Duration::from_millis(25), Duration::from_millis(80));
        let queue_low = (self.min_rtt / 5).clamp(Duration::from_millis(12), Duration::from_millis(45));
        let ack_rate = self.pkts.ack_rate(now, BRUTAL_MIN_SAMPLES);

        if queue > queue_high {
            // 队列明显膨胀：真拥塞，主动回退目标速率；未打满发送上限时仅温和回退 15%，避免低码率视频抖动一刀跌回 2 Mbps
            self.shallow_bad_windows = 0;
            let mut next = (self.target_bps as f64 * 0.85) as u64;
            if self.last_delivered_saturated && self.last_delivered_bps > 0 {
                next = next.min((self.last_delivered_bps as f64 * 1.15) as u64);
            }
            self.target_bps = next.max(BRUTAL_MIN_BPS);
            return;
        }

        if !delivery_refreshed {
            return;
        }

        // 浅队列瓶颈防风暴：若链路持续打满发送上限且丢包明显，但实测交付速率远低于目标有效带宽，
        // 说明撞上了小缓冲的物理带宽上限。连续 2 个统计窗口确认后再钳回实测交付速率，避开静止→突发首窗的 1-RTT 管线滞后
        if self.last_delivered_saturated
            && self.last_delivered_bps > 0
            && ack_rate < 0.90
            && (self.last_delivered_bps as f64) < (self.target_bps as f64) * 0.72
        {
            self.shallow_bad_windows = self.shallow_bad_windows.saturating_add(1);
            if self.shallow_bad_windows >= 2 {
                let clamped = (self.last_delivered_bps as f64 * 1.15) as u64;
                self.target_bps = clamped.clamp(BRUTAL_MIN_BPS, self.target_bps);
                self.shallow_bad_windows = 0;
            }
            return;
        }
        self.shallow_bad_windows = 0;

        // 延迟平稳且确实在用满当前额度（非 app 受限）：温和上探带宽，且上探分支绝不反向压低 target_bps
        let active_enough = self.last_delivered_saturated
            || (self.last_delivered_bps > 0 && (self.last_delivered_bps as f64) >= (self.target_bps as f64) * 0.65);
        if queue <= queue_low && active_enough {
            let mut next = (self.target_bps as f64 * 1.15) as u64;
            if self.last_delivered_bps > 0 {
                let probe_cap = ((self.last_delivered_bps as f64 * 1.45) as u64).max(BRUTAL_MIN_PROBED_BPS);
                next = next.min(probe_cap);
            }
            next = next.max(self.target_bps);
            self.target_bps = next.clamp(BRUTAL_MIN_BPS, BRUTAL_MAX_TARGET_BPS);
        }
    }

    fn on_cwnd_limited(&mut self) {
        self.cwnd_limited_in_window = true;
        self.saturated_in_window = true;
    }

    fn on_ack(&mut self, now: Instant, bytes: u64, app_limited: bool, rtt: &RttEstimator) {
        self.touch_now(now);
        self.pkts.on_ack(now);
        self.delivery_bytes = self.delivery_bytes.saturating_add(bytes);
        if !app_limited {
            self.saturated_in_window = true;
        }
        let srtt = rtt.get();
        let rtt_min = rtt.min();
        self.srtt = srtt;
        if self.min_rtt.is_zero() || rtt_min < self.min_rtt {
            self.min_rtt = rtt_min;
            self.min_rtt_at = now;
        } else if now.saturating_duration_since(self.min_rtt_at) >= Duration::from_secs(15) {
            // 缓慢跟踪换路后的新底线延迟，避免历史更低的 min_rtt 造成永久误判排队
            self.min_rtt = (self.min_rtt + srtt) / 2;
            self.min_rtt_at = now;
        }
        self.adapt(now);
    }

    fn on_packet_lost(&mut self, now: Instant) {
        self.touch_now(now);
        self.pkts.on_loss(now);
    }

    fn on_congestion_event(&mut self, now: Instant, is_persistent_congestion: bool, is_ecn: bool) {
        self.touch_now(now);
        if self.fixed_bps.is_some() {
            return;
        }
        if is_persistent_congestion {
            self.target_bps = (self.target_bps / 2).clamp(BRUTAL_MIN_BPS, BRUTAL_INITIAL_BPS);
        } else if is_ecn && now.saturating_duration_since(self.last_ecn_backoff) >= self.srtt.max(Duration::from_millis(100)) {
            self.last_ecn_backoff = now;
            self.target_bps = ((self.target_bps as f64) * 0.85) as u64;
            self.target_bps = self.target_bps.max(BRUTAL_MIN_BPS);
        }
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.mtu = new_mtu;
    }

    fn window(&self) -> u64 {
        let pacing = self.pacing_bytes_per_sec(self.last_now);
        self.cwnd_for(pacing)
    }

    fn metrics(&self) -> ControllerMetrics {
        let pacing = self.pacing_bytes_per_sec(self.last_now);
        let cwnd = self.cwnd_for(pacing);
        let mut m = ControllerMetrics::default();
        m.congestion_window = cwnd;
        m.pacing_rate = Some(pacing);
        m.bandwidth_estimate = Some(self.target_bps);
        m
    }

    fn initial_window(&self) -> u64 {
        let min_cwnd = (u64::from(self.mtu) * 10).max(16 * 1024);
        let initial_bytes = (self.target_bps / 8) * self.srtt.as_millis() as u64 / 1000 * 2;
        initial_bytes.clamp(min_cwnd, BRUTAL_MAX_CWND)
    }
}

/// 统一拥塞控制包装层：
/// - `Mode::Resilient`（默认）：Cubic 起步，同时轻量统计 5 秒丢包窗口；跨境非拥塞高丢包且 Cubic 窗口受压时热切 Brutal。
/// - `Mode::Auto`：保留旧按延迟切 BBR3 的对照行为，同时喂 Cubic 与 BBR3。
/// - 其余固定模式只驱动选中的算法，避免多余开销。
#[derive(Debug)]
struct Adaptive {
    cubic: Box<dyn Controller>,
    bbr: Box<dyn Controller>,
    brutal: Brutal,
    mode: Mode,
    active: Active,
    acks: u32,
    /// 最小往返，给远程画面的码率控制当底线
    min_rtt: Option<Duration>,
    /// Resilient 模式在 Cubic 阶段维护的 5 秒丢包滑窗
    pkts: PktWindow,
    mtu: u16,
}

impl Adaptive {
    fn feed_cubic(&self) -> bool {
        self.active == Active::Cubic || self.mode == Mode::Auto
    }

    fn feed_bbr(&self) -> bool {
        self.active == Active::Bbr3 || self.mode == Mode::Auto
    }

    fn feed_brutal(&self) -> bool {
        self.active == Active::Brutal
    }

    fn maybe_switch_to_brutal(&mut self, now: Instant, rtt: &RttEstimator) {
        if self.mode != Mode::Resilient || self.active != Active::Cubic {
            return;
        }
        let min_rtt = rtt.min();
        if min_rtt < RESILIENT_MIN_RTT {
            return;
        }
        if self.cubic.window() >= RESILIENT_CUBIC_CWND_THRESHOLD {
            return;
        }
        let loss = self.pkts.loss_rate(now, RESILIENT_MIN_SAMPLES);
        if loss < RESILIENT_LOSS_THRESHOLD {
            return;
        }
        // 只在延迟未明显膨胀（非排队拥塞）时切 Brutal
        let max_queue = (min_rtt / 2).max(Duration::from_millis(40));
        if rtt.get().saturating_sub(min_rtt) > max_queue {
            return;
        }
        self.brutal.seed_from(now, self.pkts.clone(), min_rtt, rtt.get(), self.mtu);
        self.active = Active::Brutal;
        tracing::info!(
            min_rtt_ms = min_rtt.as_millis() as u64,
            srtt_ms = rtt.get().as_millis() as u64,
            loss_pct = format!("{:.1}%", loss * 100.0),
            cubic_cwnd_kb = self.cubic.window() / 1024,
            "检测到跨境非拥塞高丢包，QUIC 拥塞控制自动切换为 Brutal 抗丢包模式"
        );
    }
}

impl Controller for Adaptive {
    fn on_sent(&mut self, now: Instant, bytes: u64, largest_pn: u64) {
        if self.feed_cubic() {
            self.cubic.on_sent(now, bytes, largest_pn);
        }
        if self.feed_bbr() {
            self.bbr.on_sent(now, bytes, largest_pn);
        }
        if self.feed_brutal() {
            self.brutal.on_sent(now, bytes);
        }
    }

    fn on_packet_sent(&mut self, now: Instant, bytes: u16, pn: u64) {
        if self.feed_cubic() {
            self.cubic.on_packet_sent(now, bytes, pn);
        }
        if self.feed_bbr() {
            self.bbr.on_packet_sent(now, bytes, pn);
        }
        if self.feed_brutal() {
            self.brutal.touch_now(now);
        }
    }

    fn on_cwnd_limited(&mut self) {
        if self.feed_cubic() {
            self.cubic.on_cwnd_limited();
        }
        if self.feed_bbr() {
            self.bbr.on_cwnd_limited();
        }
        if self.feed_brutal() {
            self.brutal.on_cwnd_limited();
        }
    }

    fn on_ack(&mut self, now: Instant, sent: Instant, bytes: u64, pn: u64, app_limited: bool, rtt: &RttEstimator) {
        if self.feed_cubic() {
            self.cubic.on_ack(now, sent, bytes, pn, app_limited, rtt);
        }
        if self.feed_bbr() {
            self.bbr.on_ack(now, sent, bytes, pn, app_limited, rtt);
        }
        if self.feed_brutal() {
            self.brutal.on_ack(now, bytes, app_limited, rtt);
        } else if self.mode == Mode::Resilient {
            self.pkts.on_ack(now);
            self.maybe_switch_to_brutal(now, rtt);
        }
        self.min_rtt = Some(rtt.min());
        if self.mode == Mode::Auto && self.acks < DECIDE_AFTER_ACKS {
            self.acks += 1;
            if self.acks == DECIDE_AFTER_ACKS && rtt.min() >= WAN_RTT {
                self.active = Active::Bbr3;
            }
        }
    }

    fn on_end_acks(&mut self, now: Instant, in_flight: u64, app_limited: bool, largest_packet_num_acked: Option<u64>) {
        if self.feed_cubic() {
            self.cubic.on_end_acks(now, in_flight, app_limited, largest_packet_num_acked);
        }
        if self.feed_bbr() {
            self.bbr.on_end_acks(now, in_flight, app_limited, largest_packet_num_acked);
        }
        if self.feed_brutal() {
            self.brutal.touch_now(now);
        }
    }

    fn on_congestion_event(&mut self, now: Instant, sent: Instant, is_persistent_congestion: bool, is_ecn: bool, lost_bytes: u64, largest_lost_pn: u64) {
        if self.feed_cubic() {
            self.cubic.on_congestion_event(now, sent, is_persistent_congestion, is_ecn, lost_bytes, largest_lost_pn);
        }
        if self.feed_bbr() {
            self.bbr.on_congestion_event(now, sent, is_persistent_congestion, is_ecn, lost_bytes, largest_lost_pn);
        }
        if self.feed_brutal() {
            self.brutal.on_congestion_event(now, is_persistent_congestion, is_ecn);
        }
    }

    fn on_packet_lost(&mut self, lost_bytes: u16, pn: u64, now: Instant) {
        if self.feed_cubic() {
            self.cubic.on_packet_lost(lost_bytes, pn, now);
        }
        if self.feed_bbr() {
            self.bbr.on_packet_lost(lost_bytes, pn, now);
        }
        if self.feed_brutal() {
            self.brutal.on_packet_lost(now);
        } else if self.mode == Mode::Resilient {
            self.pkts.on_loss(now);
        }
    }

    fn on_spurious_congestion_event(&mut self) {
        if self.feed_cubic() {
            self.cubic.on_spurious_congestion_event();
        }
        if self.feed_bbr() {
            self.bbr.on_spurious_congestion_event();
        }
    }

    fn on_mtu_update(&mut self, new_mtu: u16) {
        self.mtu = new_mtu;
        if self.feed_cubic() {
            self.cubic.on_mtu_update(new_mtu);
        }
        if self.feed_bbr() {
            self.bbr.on_mtu_update(new_mtu);
        }
        self.brutal.on_mtu_update(new_mtu);
    }

    fn on_ack_frequency_update(&mut self, ack_eliciting_threshold: u64, requested_max_ack_delay: Duration) {
        if self.feed_cubic() {
            self.cubic.on_ack_frequency_update(ack_eliciting_threshold, requested_max_ack_delay);
        }
        if self.feed_bbr() {
            self.bbr.on_ack_frequency_update(ack_eliciting_threshold, requested_max_ack_delay);
        }
    }

    fn window(&self) -> u64 {
        match self.active {
            Active::Cubic => self.cubic.window(),
            Active::Bbr3 => self.bbr.window(),
            Active::Brutal => self.brutal.window(),
        }
    }

    fn metrics(&self) -> ControllerMetrics {
        match self.active {
            Active::Cubic => self.cubic.metrics(),
            Active::Bbr3 => self.bbr.metrics(),
            Active::Brutal => self.brutal.metrics(),
        }
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Adaptive {
            cubic: self.cubic.clone_box(),
            bbr: self.bbr.clone_box(),
            brutal: self.brutal.clone(),
            mode: self.mode,
            active: self.active,
            acks: self.acks,
            min_rtt: self.min_rtt,
            pkts: self.pkts.clone(),
            mtu: self.mtu,
        })
    }

    fn initial_window(&self) -> u64 {
        match self.active {
            Active::Cubic => self.cubic.initial_window(),
            Active::Bbr3 => self.bbr.initial_window(),
            Active::Brutal => self.brutal.initial_window(),
        }
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mode_variants() {
        assert_eq!(Mode::parse(""), Mode::Resilient);
        assert_eq!(Mode::parse("resilient"), Mode::Resilient);
        assert_eq!(Mode::parse("cubic"), Mode::Cubic);
        assert_eq!(Mode::parse("bbr3"), Mode::Bbr3);
        assert_eq!(Mode::parse("auto"), Mode::Auto);
        assert_eq!(Mode::parse("brutal"), Mode::Brutal(None));
        assert_eq!(Mode::parse("brutal:30"), Mode::Brutal(Some(30_000_000)));
        assert_eq!(Mode::parse("BRUTAL:9999"), Mode::Brutal(Some(500_000_000)));
        assert_eq!(Mode::parse("brutal:0"), Mode::Brutal(Some(1_000_000)));
        assert_eq!(Mode::parse("unknown"), Mode::Resilient);
    }

    #[test]
    fn pkt_window_tracks_loss_and_expires_old_slots() {
        let t0 = Instant::now();
        let mut w = PktWindow::new(t0);
        // 丢 25%（30 收 10 丢）
        for _ in 0..30 {
            w.on_ack(t0);
        }
        for _ in 0..10 {
            w.on_loss(t0);
        }
        let rate = w.ack_rate(t0, BRUTAL_MIN_SAMPLES);
        assert!((rate - 0.75).abs() < 0.001, "expected 0.75, got {rate}");
        assert!((w.loss_rate(t0, BRUTAL_MIN_SAMPLES) - 0.25).abs() < 0.001);

        // 超过 5 秒后旧样本过期，新窗口全收到，ack_rate 回到 1.0
        let t6 = t0 + Duration::from_secs(6);
        for _ in 0..25 {
            w.on_ack(t6);
        }
        assert!((w.ack_rate(t6, BRUTAL_MIN_SAMPLES) - 1.0).abs() < 0.001);
    }

    #[test]
    fn brutal_compensates_loss_and_caps_cwnd() {
        let t0 = Instant::now();
        let mut b = Brutal::new(t0, 1452, Some(30_000_000));
        b.srtt = Duration::from_millis(200);
        b.min_rtt = Duration::from_millis(190);
        for _ in 0..75 {
            b.pkts.on_ack(t0);
        }
        for _ in 0..25 {
            b.pkts.on_loss(t0);
        }
        // 目标 30 Mbps、25% 丢包 → 发包速率约 40 Mbps = 5_000_000 B/s
        let pacing = b.pacing_bytes_per_sec(t0);
        assert!(pacing >= 4_900_000 && pacing <= 5_100_000, "unexpected pacing {pacing}");
        // cwnd 必须封顶在 768 KB 以内，不越过 noq 1024 乱序块红线
        let cwnd = b.cwnd_for(pacing);
        assert_eq!(cwnd, BRUTAL_MAX_CWND);
    }

    #[test]
    fn brutal_backs_off_on_rtt_inflation_and_shallow_queue_cap() {
        let t0 = Instant::now();
        let mut b = Brutal::new(t0, 1452, None);
        b.min_rtt = Duration::from_millis(100);
        b.srtt = Duration::from_millis(200); // queue = 100ms > queue_high (33ms)
        let before = b.target_bps;
        b.adapt(t0 + Duration::from_millis(600));
        assert!(b.target_bps < before, "RTT 膨胀时应主动降速");

        // 浅队列瓶颈：RTT 没膨胀，但连续 2 个统计窗口都打满发送上限却交付远低于目标带宽且在丢包 → 钳回实测交付速率附近
        let t1 = t0 + Duration::from_secs(2);
        let mut b2 = Brutal::new(t1, 1452, None);
        b2.target_bps = 60_000_000;
        b2.min_rtt = Duration::from_millis(80);
        b2.srtt = Duration::from_millis(86); // 浅队列仅涨 6ms
        for w in 0..2 {
            let tw = t1 + Duration::from_millis(900 * (w + 1));
            for _ in 0..70 {
                b2.pkts.on_ack(tw);
            }
            for _ in 0..30 {
                b2.pkts.on_loss(tw);
            }
            // 目标 60M / ack_rate 0.70 ≈ 85.7M 发包，但受 768 KB cwnd (≈71.5M) 限速，打满 70M 发送仅交付 20M
            b2.on_sent(tw, 7_875_000); // 70 Mbps * 0.9s / 8
            b2.delivery_bytes = 2_250_000; // 20 Mbps * 0.9s / 8
            b2.saturated_in_window = true;
            b2.adapt(tw);
            if w == 0 {
                assert_eq!(b2.target_bps, 60_000_000, "首个异常窗口只累加确认，不立刻砍速");
            }
        }
        assert!(b2.target_bps <= 25_000_000, "连续两窗命中浅队列瓶颈应钳回实测交付速率附近，实际 {}", b2.target_bps);
    }

    #[test]
    fn brutal_bursty_desktop_video_does_not_pin_to_min_bps() {
        // 模拟上海↔新加坡 190ms / 30% 随机丢包下的突发桌面视频（1~8.5 Mbps），
        // 即使每帧多包突发都会把 app_limited 拉成 false，也不得误触发浅队列钳制把带宽估计砍死到 2 Mbps
        let t0 = Instant::now();
        let mut b = Brutal::new(t0, 1452, None);
        b.target_bps = 16_000_000;
        b.min_rtt = Duration::from_millis(180);
        b.srtt = Duration::from_millis(190);
        for w in 0..12 {
            let tw = t0 + Duration::from_millis(900 * (w + 1));
            for _ in 0..70 {
                b.pkts.on_ack(tw);
            }
            for _ in 0..30 {
                b.pkts.on_loss(tw);
            }
            let delivered_bps = if w % 3 == 0 { 8_500_000.0 } else { 1_800_000.0 };
            let sent_bps = delivered_bps / 0.70;
            b.on_sent(tw, (sent_bps * 0.9 / 8.0) as u64);
            b.delivery_bytes = (delivered_bps * 0.9 / 8.0) as u64;
            b.saturated_in_window = true; // 模拟 noq PathBlocked::Pacing 锁存
            b.adapt(tw);
        }
        assert!(
            b.target_bps >= 16_000_000,
            "突发桌面视频不应把 Brutal 带宽估计压垮到 2 Mbps，实际 {}",
            b.target_bps
        );
    }

    #[test]
    fn brutal_idle_to_burst_single_window_does_not_false_clamp() {
        // 静止→突发首窗因 1-RTT 管线滞后，可能出现 sent 接近满载但 delivered 暂低于 0.72*target；
        // 次窗在途 ACK 补齐后交付回正，绝不误砍 target_bps
        let t0 = Instant::now();
        let mut b = Brutal::new(t0, 1452, None);
        b.target_bps = 16_000_000;
        b.min_rtt = Duration::from_millis(185);
        b.srtt = Duration::from_millis(190);
        // 窗口 1：刚从静止起步，sent ≈ 0.94 * pacing_bps (20M)，但末尾 190ms 仍在途导致 delivered 只有 11M (< 11.52M)
        let t1 = t0 + Duration::from_millis(900);
        for _ in 0..75 {
            b.pkts.on_ack(t1);
        }
        for _ in 0..25 {
            b.pkts.on_loss(t1);
        }
        b.on_sent(t1, (20_000_000.0 * 0.9 / 8.0) as u64);
        b.delivery_bytes = (11_000_000.0 * 0.9 / 8.0) as u64;
        b.saturated_in_window = true;
        b.adapt(t1);
        assert_eq!(b.target_bps, 16_000_000);
        assert_eq!(b.shallow_bad_windows, 1);

        // 窗口 2：管线稳定，delivered 达到 15M (>= 11.52M)，清零计数器且保持 target_bps 不降
        let t2 = t1 + Duration::from_millis(900);
        for _ in 0..75 {
            b.pkts.on_ack(t2);
        }
        for _ in 0..25 {
            b.pkts.on_loss(t2);
        }
        b.on_sent(t2, (20_000_000.0 * 0.9 / 8.0) as u64);
        b.delivery_bytes = (15_000_000.0 * 0.9 / 8.0) as u64;
        b.saturated_in_window = true;
        b.adapt(t2);
        assert!(b.target_bps >= 16_000_000);
        assert_eq!(b.shallow_bad_windows, 0);
    }

    #[test]
    fn brutal_probe_up_never_reduces_target_bps_and_unsaturated_rtt_spike_is_gentle() {
        let t0 = Instant::now();
        let mut b = Brutal::new(t0, 1452, None);
        b.target_bps = 16_000_000;
        b.min_rtt = Duration::from_millis(180);
        b.srtt = Duration::from_millis(190);
        // 触发上探（delivered = 10.5M >= 0.65*16M），但 probe_cap = 10.5M*1.45 = 15.225M < 16M：不得反向降速
        let t1 = t0 + Duration::from_millis(900);
        b.on_sent(t1, (10_500_000.0 * 0.9 / 8.0) as u64);
        b.delivery_bytes = (10_500_000.0 * 0.9 / 8.0) as u64;
        b.adapt(t1);
        assert_eq!(b.target_bps, 16_000_000, "上探分支绝不应把 target_bps 压低");

        // 低负载（非饱和）时遇到偶发 RTT 毛刺：温和退 15%，不按低视频交付率一刀跌回 2 Mbps
        b.last_delivered_bps = 800_000;
        b.last_delivered_saturated = false;
        b.srtt = Duration::from_millis(280); // queue = 100ms > queue_high (60ms)
        b.adapt(t1 + Duration::from_millis(600));
        assert!(b.target_bps >= 13_000_000, "非饱和 RTT 毛刺不应跌回 2 Mbps，实际 {}", b.target_bps);
    }
}
