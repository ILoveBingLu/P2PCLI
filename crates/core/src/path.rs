//! 线路：按延迟和丢包打分的选路规则，以及当前连接走的是哪条路。

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use iroh::{Endpoint, EndpointId, TransportAddr, Watcher};
use iroh::endpoint::{Connection, LocalTransportAddr, Path};
use iroh::endpoint::transports::{
    FourTuple, PathSelection, PathSelectionContext, PathSelectionData, PathSelector,
};
use serde::{Deserialize, Serialize};

/// 两次选路之间发出的包少于这么多，丢包率不算数，只看延迟
const MIN_SAMPLE: u64 = 20;
/// 丢包率封顶，免得分数除到无穷大
const MAX_LOSS: f64 = 0.8;
/// 当前路的分数比最佳路高出这么多才换，免得来回跳；中继换直连不受这个限制
const SWITCH_MIN: Duration = Duration::from_millis(10);
/// 同级切路后的冷却时间：阻止多出口跨境直连在 60 秒重打洞时来回乒乓
const SAME_TIER_COOLDOWN: Duration = Duration::from_secs(30);
/// 路径丢包样本的有效期：超过此时间未再采样视为未验证，防止数小时前的零丢包旧样本劫持高峰期活跃路径
const SAMPLE_EXPIRE: Duration = Duration::from_secs(60);
/// 未验证直连挑战路径（发包不足 20）继承活跃直连丢包率时的封顶值：防无效乒乓，同时在原路严重丢包（>=60%）时仍可逃生
const UNPROVEN_LOSS_INHERIT_CAP: f64 = 0.40;
/// 当前路径丢包达到此阈值时视为严重劣化，豁免同级冷却立即逃生
const SEVERE_LOSS_BYPASS: f64 = 0.60;
/// 仅凭延迟翻倍触发严重劣化逃生时的绝对下限：
/// 避免局域网 Wi-Fi 在 8 ms ↔ 20 ms 之间正常抖动时误触发“延迟翻倍”并绕过冷却
const SEVERE_RTT_FLOOR: Duration = Duration::from_millis(60);
/// 延迟翻倍逃生所需的最小绝对差值
const SEVERE_RTT_DELTA: Duration = Duration::from_millis(30);
/// 活跃直连健康（丢包 < 5%）时，同级未验证新路径（发包 < 20）要抢占所需的最小分差，
/// 防止局域网 60 秒重打洞产生的 NAT 回环探测凭瞬时低 RTT 踢掉稳定直连并重置 QUIC 拥塞窗口
const UNPROVEN_SWITCH_MIN: Duration = Duration::from_millis(35);
/// 同网段已有物理局域网私网直连时，对公网 NAT 回环候选施加轻度惩罚，优先走局域网直连
const WAN_HAIRPIN_PENALTY: Duration = Duration::from_millis(15);
/// 最多记这么多条路的计数，超了丢最久没见的
const MAX_TRACKED: usize = 256;
/// 覆盖组网/TUN 隧道直连（如 WireGuard、Tailscale）的轻度分数惩罚：
/// 当同一对设备既能走物理公网 UDP 直连又能走 VPN 隧道直连且延迟相近时，优先选物理公网，
/// 避免二次封装、降 MTU 以及 VPN 保活重启打断远程画面；若物理直连不通或 VPN 快 30 ms 以上仍照常走 VPN
const OVERLAY_PENALTY: Duration = Duration::from_millis(30);
/// 刷新本机 TUN/覆盖组网网卡快照的最短间隔，避免在高频选路回调里反复枚举系统网卡
const OVERLAY_CACHE_TTL: Duration = Duration::from_secs(10);

/// 节点池选路偏好：按目标设备指定优先中继，并区分自建/分享中继与官方公共中继。
#[derive(Debug, Default, Clone)]
pub struct RelayPreferences {
    pub device_preferred: HashMap<EndpointId, String>,
    pub custom_relays: HashSet<String>,
}

impl RelayPreferences {
    pub fn from_pool(pool: &crate::relay::RelayPoolConfig) -> Self {
        Self {
            device_preferred: pool.device_preferred_map(),
            custom_relays: pool.custom_relay_keys(),
        }
    }

    fn relay_tier(&self, url: &str, endpoint_id: &EndpointId) -> u8 {
        let key = crate::relay::canonical_relay_key(url);
        if let Some(pref) = self.device_preferred.get(endpoint_id)
            && (key.as_deref() == Some(pref.as_str()) || url == pref.as_str())
        {
            return 1;
        }
        if key.as_ref().is_some_and(|k| self.custom_relays.contains(k))
            || !crate::relay::is_official_relay(url)
        {
            return 2;
        }
        3
    }
}

/// 本机隧道/覆盖组网网卡的本地 IP 与网段快照，用于判断某条 IP 直连是否套在 VPN 隧道里
#[derive(Debug, Default, Clone)]
struct OverlaySnapshot {
    local_ips: HashSet<IpAddr>,
    v4_nets: Vec<(u32, u32)>,
    v6_nets: Vec<(u128, u128)>,
}

impl OverlaySnapshot {
    fn capture() -> Self {
        let mut snap = Self::default();
        for iface in netdev::get_interfaces() {
            if !iface.is_up() || iface.is_loopback() {
                continue;
            }
            let is_tunnel = iface.is_tun()
                || iface.if_type == netdev::interface::types::InterfaceType::Tunnel
                || crate::net_env::classify_overlay_interface(&iface).is_some();
            if !is_tunnel {
                continue;
            }
            for net in &iface.ipv4 {
                let ip = net.addr();
                if ip.is_unspecified() || ip.is_loopback() {
                    continue;
                }
                snap.local_ips.insert(IpAddr::V4(ip));
                let prefix = net.prefix_len().min(32);
                if prefix == 0 {
                    continue;
                }
                let mask = u32::MAX << (32 - prefix);
                snap.v4_nets.push((u32::from(ip) & mask, mask));
            }
            for net in &iface.ipv6 {
                let ip = net.addr();
                if ip.is_unspecified() || ip.is_loopback() || ip.is_unicast_link_local() {
                    continue;
                }
                snap.local_ips.insert(IpAddr::V6(ip));
                let prefix = net.prefix_len().min(128);
                if prefix == 0 {
                    continue;
                }
                let mask = u128::MAX << (128 - prefix);
                snap.v6_nets.push((u128::from(ip) & mask, mask));
            }
        }
        snap
    }

    fn matches_ip(&self, local: Option<IpAddr>, remote: IpAddr) -> bool {
        if let Some(ip) = local
            && self.local_ips.contains(&ip)
        {
            return true;
        }
        match remote {
            IpAddr::V4(v4) => {
                // 典型点对点 WireGuard 隧道（如 10.8.0.2/32 对 10.8.0.1）常配成 /32，
                // 除子网包含外，对同一 /24 内的隧道本地地址也视为同隧道对端
                let raw = u32::from(v4);
                self.v4_nets.iter().any(|&(net, mask)| {
                    if mask == u32::MAX {
                        (raw & 0xFFFF_FF00) == (net & 0xFFFF_FF00)
                    } else {
                        (raw & mask) == net
                    }
                }) || crate::net_env::is_tailscale_v4(v4)
            }
            IpAddr::V6(v6) => {
                let raw = u128::from(v6);
                self.v6_nets.iter().any(|&(net, mask)| (raw & mask) == net)
                    || crate::net_env::is_tailscale_v6(v6)
            }
        }
    }
}

/// 选路：直连永远最高优先；无直连时优先走按设备指定的优先中继，其次走自建/分享中继，最后走官方公共中继保底；
/// 同级内算分数 = 延迟 / (1 - 最近丢包率)（若路径落在本机 VPN/TUN 隧道上再加 30 毫秒惩罚，避免物理公网可直通时白绕隧道），
/// 当前路高出 10 毫秒以上才换，升级层级则立刻切换。
#[derive(Debug, Default)]
pub struct Ipv6First {
    last: Mutex<Vec<Seen>>,
    prefs: Option<Arc<RwLock<RelayPreferences>>>,
    overlay_cache: Mutex<Option<(Instant, OverlaySnapshot)>>,
}

impl Ipv6First {
    pub fn with_preferences(prefs: Arc<RwLock<RelayPreferences>>) -> Self {
        Self {
            last: Mutex::new(Vec::new()),
            prefs: Some(prefs),
            overlay_cache: Mutex::new(None),
        }
    }

    fn overlay_snapshot(&self, now: Instant) -> OverlaySnapshot {
        let mut cache = self.overlay_cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, snap)) = cache.as_ref()
            && now.saturating_duration_since(*at) < OVERLAY_CACHE_TTL
        {
            return snap.clone();
        }
        let snap = OverlaySnapshot::capture();
        *cache = Some((now, snap.clone()));
        snap
    }
}

/// node.rs 里按单元结构体写的 `Ipv6First`，靠这个同名常量照样能用；每用一次都是一份空记录
#[allow(non_upper_case_globals, clippy::declare_interior_mutable_const)]
pub const Ipv6First: Ipv6First = Ipv6First {
    last: Mutex::new(Vec::new()),
    prefs: None,
    overlay_cache: Mutex::new(None),
};

/// 一条路上次选路时的累计计数与采样/选中状态
#[derive(Debug)]
struct Seen {
    path: FourTuple,
    counts: Counts,
    at: Instant,
    /// 最近一次满 20 包样本算出的丢包率（短间隔多次 PathEvent 未满 20 包时沿用，避免洗白真实丢包）
    last_loss: f64,
    /// 最近一次采到有效丢包样本的时刻
    sample_at: Option<Instant>,
    /// 最近一次因同级切路选中该路径的时刻（按 FourTuple 隔离，跨 peer 互不干扰）
    selected_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy)]
struct Counts {
    sent: u64,
    lost: u64,
}

/// 参与比较的一条路（tier: 0 直连，1 设备指定优先中继/Hop，2 自建/分享中继，3 官方公共中继）
#[derive(Debug, Clone, Copy)]
struct Candidate {
    tier: u8,
    rtt: Duration,
    loss: f64,
    penalty: Duration,
    score: Duration,
    /// 该路径近期是否有满 20 包的有效丢包样本
    proven: bool,
    /// 是否落在 VPN / TUN 覆盖组网上
    overlay: bool,
    /// 是否是非隧道的局域网私网 / 链路本地直连
    lan: bool,
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// 最近丢包率：这一小段丢掉的包 / 这一小段发出的包，最高按 0.8。
/// 没有上一次记录、计数倒退（连接换过）或这一小段发出的包不到 20 个，都按 0。
fn loss_rate(prev: Option<Counts>, now: Counts) -> f64 {
    let Some(prev) = prev else { return 0.0 };
    let Some(sent) = now.sent.checked_sub(prev.sent) else { return 0.0 };
    if sent < MIN_SAMPLE {
        return 0.0;
    }
    let lost = now.lost.saturating_sub(prev.lost);
    (lost as f64 / sent as f64).min(MAX_LOSS)
}

/// 分数 = 延迟 / (1 - 丢包率)，越低越好
fn score(rtt: Duration, loss: f64) -> Duration {
    rtt.div_f64(1.0 - loss.clamp(0.0, MAX_LOSS))
}

/// 挑要换去的路，返回下标；`None` 表示保持现状。`current` 是当前路在 `cands` 里的位置。
#[cfg(test)]
fn choose(cands: &[Candidate], current: Option<usize>) -> Option<usize> {
    choose_with_cooldown(cands, current, false)
}

fn choose_with_cooldown(cands: &[Candidate], current: Option<usize>, cooldown_active: bool) -> Option<usize> {
    let best_tier = cands.iter().map(|c| c.tier).min()?;
    let cur_direct_loss = current.and_then(|i| {
        let c = cands[i];
        (c.tier == 0).then_some(c.loss)
    });
    // 活跃直连存在时，刚打开的未验证直连候选（发包 < 20）不享受 0% 丢包特权：
    // 继承当前路丢包率（封顶 40%），避免 60 秒重打洞用零样本新路踢掉稳定直连，同时不挡真低延迟路径与严重劣化逃生
    let eff_score = |idx: usize, c: &Candidate| -> Duration {
        if let Some(cur_loss) = cur_direct_loss
            && current != Some(idx)
            && c.tier == 0
            && !c.proven
        {
            score(c.rtt, cur_loss.min(UNPROVEN_LOSS_INHERIT_CAP)) + c.penalty
        } else {
            c.score
        }
    };
    let (best, best_cand, best_score) = cands
        .iter()
        .enumerate()
        .filter(|(_, c)| c.tier == best_tier)
        .map(|(i, c)| (i, *c, eff_score(i, c)))
        .min_by_key(|(_, _, s)| *s)?;
    let Some(cur) = current else { return Some(best) };
    if cur == best {
        return None;
    }
    let cur_cand = cands[cur];
    // 升级到更高优先级层级（如官服中继→自建中继，或中继→直连）：零冷却零滞回立刻切
    if best_cand.tier < cur_cand.tier {
        return Some(best);
    }
    // 从 VPN/TUN 隧道直连逃逸到物理公网直连，或从公网/隧道直连升级到物理局域网直连：豁免冷却与高门槛
    let escape_overlay = cur_cand.overlay && !best_cand.overlay;
    let upgrade_to_lan = cur_cand.tier == 0 && !cur_cand.lan && best_cand.lan;
    // 当前走的是健康的局域网私网直连时，不允许因为 Wi-Fi 瞬时抖动退化到公网 NAT 回环或 VPN 隧道
    if cur_cand.tier == 0
        && cur_cand.lan
        && !best_cand.lan
        && cur_cand.rtt < SEVERE_RTT_FLOOR
        && cur_cand.loss < 0.05
    {
        return None;
    }
    let severe_degraded = cur_cand.loss >= SEVERE_LOSS_BYPASS
        || (cur_cand.rtt >= SEVERE_RTT_FLOOR
            && cur_cand.rtt.saturating_sub(best_cand.rtt) >= SEVERE_RTT_DELTA
            && cur_cand.rtt >= best_cand.rtt.saturating_mul(2));
    if cooldown_active && !escape_overlay && !upgrade_to_lan && !severe_degraded {
        return None;
    }
    let switch_gap = if escape_overlay || upgrade_to_lan {
        SWITCH_MIN
    } else if cur_cand.tier == 0 && cur_cand.proven && !best_cand.proven && cur_cand.loss < 0.05 {
        UNPROVEN_SWITCH_MIN.max(cur_cand.score / 10)
    } else {
        SWITCH_MIN.max(cur_cand.score / 10)
    };
    (cur_cand.score >= best_score + switch_gap).then_some(best)
}

/// 刷新单条路径的增量丢包记录：未满 20 包时不覆写基线并沿用近期丢包率，超过 60 秒过期
fn update_seen_loss(seen: &mut Seen, counts: Counts, now: Instant) -> (f64, bool) {
    seen.at = now;
    if counts.sent < seen.counts.sent || counts.lost < seen.counts.lost {
        seen.counts = counts;
        seen.last_loss = 0.0;
        seen.sample_at = None;
        seen.selected_at = None;
        return (0.0, false);
    }
    if counts.sent - seen.counts.sent >= MIN_SAMPLE {
        let loss = loss_rate(Some(seen.counts), counts);
        seen.counts = counts;
        seen.last_loss = loss;
        seen.sample_at = Some(now);
        return (loss, true);
    }
    let fresh = seen.sample_at.is_some_and(|t| now.saturating_duration_since(t) <= SAMPLE_EXPIRE);
    if fresh {
        (seen.last_loss, true)
    } else {
        (0.0, false)
    }
}

impl PathSelector for Ipv6First {
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
        // 同一条路可能出现在几个连接上：延迟取最小，计数加起来
        let mut paths: Vec<(PathSelectionData<'_>, Duration, Counts)> = Vec::new();
        for p in ctx.paths() {
            let Some(stats) = p.stats() else { continue };
            match paths.iter_mut().find(|(q, ..)| q.network_path() == p.network_path()) {
                Some((_, rtt, counts)) => {
                    *rtt = (*rtt).min(stats.rtt);
                    counts.sent += stats.sent_packets;
                    counts.lost += stats.lost_packets;
                }
                None => {
                    let counts = Counts { sent: stats.sent_packets, lost: stats.lost_packets };
                    paths.push((p, stats.rtt, counts));
                }
            }
        }

        let prefs = self
            .prefs
            .as_ref()
            .map(|p| p.read().unwrap_or_else(PoisonError::into_inner).clone())
            .unwrap_or_default();
        let now = Instant::now();
        let overlay = self.overlay_snapshot(now);
        let current = ctx.current().and_then(|c| paths.iter().position(|(p, ..)| p.network_path() == c));
        let mut selection = PathSelection::none();
        {
            let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
            let mut cands: Vec<Candidate> = paths
                .iter()
                .map(|(p, rtt, counts)| {
                    let path = p.network_path();
                    let (loss, proven) = match last.iter_mut().find(|s| &s.path == path) {
                        Some(seen) => update_seen_loss(seen, *counts, now),
                        None => {
                            last.push(Seen {
                                path: path.clone(),
                                counts: *counts,
                                at: now,
                                last_loss: 0.0,
                                sample_at: None,
                                selected_at: None,
                            });
                            (0.0, false)
                        }
                    };
                    let (tier, penalty, is_overlay, is_lan) = match path {
                        FourTuple::Ip { local, remote } => {
                            let ov = overlay.matches_ip(*local, remote.ip());
                            let lan = !ov && is_lan_ip(remote.ip());
                            (0, if ov { OVERLAY_PENALTY } else { Duration::ZERO }, ov, lan)
                        }
                        FourTuple::Custom { remote, .. } if remote.id() == crate::hop::HOP_TRANSPORT_ID => (1, Duration::ZERO, false, false),
                        FourTuple::Relay { url, endpoint_id } => (prefs.relay_tier(url.as_str(), endpoint_id).saturating_add(1), Duration::ZERO, false, false),
                        _ => (5, Duration::ZERO, false, false),
                    };
                    Candidate {
                        tier,
                        rtt: *rtt,
                        loss,
                        penalty,
                        score: score(*rtt, loss) + penalty,
                        proven,
                        overlay: is_overlay,
                        lan: is_lan,
                    }
                })
                .collect();

            // 同局域网已探测到私网直连时，给公网 NAT 回环候选加轻度惩罚，优先收敛到局域网直连
            if cands.iter().any(|c| c.tier == 0 && c.lan) {
                for c in &mut cands {
                    if c.tier == 0 && !c.lan && !c.overlay {
                        c.penalty += WAN_HAIRPIN_PENALTY;
                        c.score += WAN_HAIRPIN_PENALTY;
                    }
                }
            }

            let cooldown_active = current.is_some_and(|cur_idx| {
                let cur_path = paths[cur_idx].0.network_path();
                last.iter()
                    .find(|s| &s.path == cur_path)
                    .and_then(|s| s.selected_at)
                    .is_some_and(|t| now.saturating_duration_since(t) < SAME_TIER_COOLDOWN)
            });

            if let Some(best_idx) = choose_with_cooldown(&cands, current, cooldown_active) {
                let same_tier_switch = current.is_some_and(|cur_idx| cands[best_idx].tier == cands[cur_idx].tier);
                let best_path = paths[best_idx].0.network_path();
                if let Some(seen) = last.iter_mut().find(|s| &s.path == best_path) {
                    // 仅同级切路记录冷却起点；层级升级（如中继→直连）清除旧冷却，确保后续可立刻从 VPN 切物理直连
                    seen.selected_at = if same_tier_switch { Some(now) } else { None };
                }
                selection.set(&paths[best_idx].0);
            }

            while last.len() > MAX_TRACKED {
                let oldest = last.iter().enumerate().min_by_key(|(_, s)| s.at).map(|(i, _)| i);
                let Some(i) = oldest else { break };
                last.swap_remove(i);
            }
        }
        selection
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathKind {
    Ipv6,
    Ipv4,
    Relay,
    Hop,
    /// 本机自己，不走网络
    Local,
    Unknown,
}

impl PathKind {
    pub fn label(self) -> &'static str {
        match self {
            PathKind::Ipv6 => "IPv6 直连",
            PathKind::Ipv4 => "IPv4 直连",
            PathKind::Relay => "中继",
            PathKind::Hop => "好友跳转",
            PathKind::Local => "本机",
            PathKind::Unknown => "连接中",
        }
    }

    /// 直连（或本机自己），不是中继、也不是还没选好路
    pub fn is_direct(self) -> bool {
        matches!(self, PathKind::Ipv6 | PathKind::Ipv4 | PathKind::Local)
    }
}

/// 大流量开始前最多等多久直连：刚连上时常常先在中继上，几秒内打洞成功再切到直连
pub const DIRECT_WAIT: Duration = Duration::from_secs(3);

/// 直连优先、中继兜底：现在在中继上（或还没选好路）的话，最多等 max 看直连能不能接通，返回等完时的线路。
/// 给大流量、持续流量的功能（端口转发、借网、传大内容）开始前用；等不到直连照样返回，调用方接着走中继并提示
pub async fn wait_direct(conn: &Connection, max: Duration) -> PathInfo {
    let deadline = tokio::time::Instant::now() + max;
    loop {
        let info = current(conn);
        if info.kind.is_direct() || tokio::time::Instant::now() >= deadline {
            return info;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PathInfo {
    pub kind: PathKind,
    pub rtt_ms: Option<u64>,
    /// 对面的地址，给排查用
    pub remote: Option<String>,
}

/// 数据实际在走的那条路。iroh 标的「选中」有时是空的：选中的那条被放弃了，或者给这台设备选的路在这条连接上没开，
/// 连接照样在收发（跨境丢包大、线路来回换，连着几个小时就会碰上）。以前空了就当「连接中」，画面一直暂停成黑屏。
/// 空的时候从还开着的路里挑：直连优先，其次经第三台设备转的路，最后中继，同一类里延时低的优先；一条都没有才是真的还在连
pub fn active<'a>(paths: impl Iterator<Item = Path<'a>>) -> Option<Path<'a>> {
    let paths: Vec<Path<'a>> = paths.collect();
    let keys: Vec<(bool, u8, Duration)> = paths
        .iter()
        .map(|p| {
            let rank = match p.remote_addr() {
                TransportAddr::Ip(_) => 0,
                TransportAddr::Custom(addr) if addr.id() == crate::hop::HOP_TRANSPORT_ID => 1,
                _ => 2,
            };
            (p.is_selected(), rank, p.rtt())
        })
        .collect();
    pick(&keys).map(|i| paths[i].clone())
}

/// active 的挑法：(选中, 类别, 往返) 里先要选中的，没有就按类别（0 直连、1 转发、2 中继）再按往返挑最小的
fn pick(paths: &[(bool, u8, Duration)]) -> Option<usize> {
    if let Some(i) = paths.iter().position(|p| p.0) {
        return Some(i);
    }
    paths.iter().enumerate().min_by_key(|(_, p)| (p.1, p.2)).map(|(i, _)| i)
}

pub fn current(conn: &Connection) -> PathInfo {
    let paths = conn.paths();
    let Some(p) = active(paths.iter()) else {
        return PathInfo {
            kind: PathKind::Unknown,
            rtt_ms: None,
            remote: None,
        };
    };
    let (kind, remote) = match p.remote_addr() {
        TransportAddr::Ip(addr) => {
            // IPv4 映射成 IPv6 的地址也算 IPv4
            let v6 = match addr.ip() {
                std::net::IpAddr::V6(ip) => ip.to_ipv4_mapped().is_none(),
                std::net::IpAddr::V4(_) => false,
            };
            (
                if v6 { PathKind::Ipv6 } else { PathKind::Ipv4 },
                Some(addr.to_string()),
            )
        }
        TransportAddr::Relay(url) => (PathKind::Relay, Some(url.to_string())),
        TransportAddr::Custom(addr) if addr.id() == crate::hop::HOP_TRANSPORT_ID => {
            let remote = crate::hop::parse_hop_addr(addr)
                .map(|(helper, _)| format!("hop:{helper}"))
                .or_else(|| Some("hop".to_string()));
            (PathKind::Hop, remote)
        }
        TransportAddr::Custom(_) => (PathKind::Unknown, None),
        _ => (PathKind::Unknown, None),
    };
    PathInfo {
        kind,
        rtt_ms: Some(p.rtt().as_millis() as u64),
        remote,
    }
}

/// 连接信息卡片用的统计。字节数、包数都是从连上开始累计的，界面隔一秒取一次，自己算速率和丢包率
#[derive(Debug, Clone, Serialize)]
pub struct ConnStats {
    pub path: PathInfo,
    /// 本机这头的地址：IPv6 直连一般就是公网地址，IPv4 多半是内网地址；走中继时没有
    pub local: Option<String>,
    /// 本机对外的 IPv4 公网地址，打洞时探测到的；IPv4 走 NAT 时看这个
    pub public_v4: Option<String>,
    pub sent_bytes: u64,
    pub recv_bytes: u64,
    pub sent_packets: u64,
    pub lost_packets: u64,
}

impl ConnStats {
    /// 本机自己没有网络可统计
    pub fn local() -> Self {
        ConnStats {
            path: PathInfo { kind: PathKind::Local, rtt_ms: None, remote: None },
            local: None,
            public_v4: None,
            sent_bytes: 0,
            recv_bytes: 0,
            sent_packets: 0,
            lost_packets: 0,
        }
    }
}

pub fn stats(conn: &Connection, endpoint: &Endpoint) -> ConnStats {
    let paths = conn.paths();
    let local = active(paths.iter()).and_then(|p| match p.local_addr() {
        LocalTransportAddr::Ip(ip) => ip.map(|ip| ip.to_string()),
        _ => None,
    });
    let public_v4 = endpoint.net_report().get().and_then(|r| r.global_v4).map(|a| a.ip().to_string());
    let s = conn.stats();
    ConnStats {
        path: current(conn),
        local,
        public_v4,
        sent_bytes: s.udp_tx.bytes,
        recv_bytes: s.udp_rx.bytes,
        sent_packets: s.sent_packets,
        lost_packets: s.lost_packets,
    }
}

/// 排查用（环境变量 P2PCLI_PATHLOG）：每秒把这条连接上每一条路的收发、丢包、拥塞窗口记一行，
/// 只在这一秒发了不少东西时记。看数据实际走的是哪条路、慢的时候是丢包还是发送端自己没发
pub async fn log_paths(conn: Connection) {
    use std::collections::HashMap;
    let mut last: HashMap<String, (u64, u64, u64)> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = conn.closed() => return,
        }
        let mut lines = Vec::new();
        let mut busy = false;
        for p in conn.paths().iter() {
            let s = p.stats();
            let key = format!("{:?}/{:?}", p.id(), p.remote_addr());
            let now = (s.sent_packets, s.lost_packets, s.udp_tx.bytes);
            let prev = last.insert(key.clone(), now).unwrap_or(now);
            let (sent, lost, bytes) = (now.0.saturating_sub(prev.0), now.1.saturating_sub(prev.1), now.2.saturating_sub(prev.2));
            busy |= bytes > 50_000;
            lines.push(format!(
                "{key}{} 发包={sent} 丢包={lost} 发={}KB 延时={}ms 窗口={}KB 带宽估计={} 拥塞事件累计={}",
                if p.is_selected() { "[选中]" } else { "" },
                bytes / 1024,
                s.rtt.as_millis(),
                s.cwnd / 1024,
                s.bandwidth_estimate.map_or("-".into(), |b| format!("{:.2}Mbps", b as f64 / 1e6)),
                s.congestion_events,
            ));
        }
        if busy {
            tracing::info!(remote = %conn.remote_id().fmt_short(), "线路统计 {}", lines.join(" | "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn active_path_falls_back_when_none_selected() {
        // 有选中的就用选中的，哪怕它是中继
        assert_eq!(pick(&[(false, 0, ms(10)), (true, 2, ms(300))]), Some(1));
        // 没选中：直连里延时最低的，中继靠后
        assert_eq!(pick(&[(false, 2, ms(5)), (false, 0, ms(80)), (false, 0, ms(30))]), Some(2));
        // 没有直连时，经第三台设备转的路排在中继前面
        assert_eq!(pick(&[(false, 2, ms(20)), (false, 1, ms(90))]), Some(1));
        // 只剩中继也算一条路，不是「连接中」
        assert_eq!(pick(&[(false, 2, ms(300))]), Some(0));
        assert_eq!(pick(&[]), None);
    }

    /// 分数四舍五入到毫秒，避开浮点误差
    fn score_ms(rtt: u64, loss: f64) -> u64 {
        (score(ms(rtt), loss).as_secs_f64() * 1000.0).round() as u64
    }

    fn cand(tier: u8, rtt: u64, loss: f64, penalty: Duration, proven: bool, overlay: bool) -> Candidate {
        cand_full(tier, rtt, loss, penalty, proven, overlay, false)
    }

    fn cand_full(tier: u8, rtt: u64, loss: f64, penalty: Duration, proven: bool, overlay: bool, lan: bool) -> Candidate {
        Candidate {
            tier,
            rtt: ms(rtt),
            loss,
            penalty,
            score: score(ms(rtt), loss) + penalty,
            proven,
            overlay,
            lan,
        }
    }

    fn lan_direct(rtt: u64, loss: f64, proven: bool) -> Candidate {
        cand_full(0, rtt, loss, Duration::ZERO, proven, false, true)
    }

    fn direct(rtt: u64, loss: f64) -> Candidate {
        cand(0, rtt, loss, Duration::ZERO, true, false)
    }

    fn preferred_relay(rtt: u64, loss: f64) -> Candidate {
        cand(1, rtt, loss, Duration::ZERO, true, false)
    }

    fn custom_relay(rtt: u64, loss: f64) -> Candidate {
        cand(2, rtt, loss, Duration::ZERO, true, false)
    }

    fn relay(rtt: u64, loss: f64) -> Candidate {
        cand(3, rtt, loss, Duration::ZERO, true, false)
    }

    fn counts(sent: u64, lost: u64) -> Counts {
        Counts { sent, lost }
    }

    #[test]
    fn score_examples() {
        assert_eq!(score_ms(20, 0.0), 20);
        assert_eq!(score_ms(20, 0.5), 40);
        assert_eq!(score_ms(20, 0.8), 100);
        assert_eq!(score_ms(60, 0.0), 60);
        // 前三种里选不丢包的 20 毫秒
        assert_eq!(choose(&[direct(20, 0.5), direct(20, 0.8), direct(20, 0.0)], None), Some(2));
        // 60 毫秒不丢包胜过 20 毫秒丢 0.8，正在用丢包那条也要换
        let cands = [direct(20, 0.8), direct(60, 0.0)];
        assert_eq!(choose(&cands, None), Some(1));
        assert_eq!(choose(&cands, Some(0)), Some(1));
    }

    #[test]
    fn loss_rate_is_capped() {
        assert_eq!(loss_rate(Some(counts(100, 10)), counts(200, 60)), 0.5);
        assert_eq!(loss_rate(Some(counts(0, 0)), counts(100, 95)), MAX_LOSS);
        // 这一段丢的比发的还多（前面发的包这时才判丢）也按封顶
        assert_eq!(loss_rate(Some(counts(0, 0)), counts(20, 50)), MAX_LOSS);
        assert_eq!(score_ms(20, 1.0), 100);
    }

    #[test]
    fn loss_rate_needs_enough_samples() {
        // 没有上一次记录
        assert_eq!(loss_rate(None, counts(1000, 500)), 0.0);
        // 这一段只发了 19 个
        assert_eq!(loss_rate(Some(counts(100, 0)), counts(119, 19)), 0.0);
        // 刚好 20 个就算
        assert_eq!(loss_rate(Some(counts(100, 0)), counts(120, 10)), 0.5);
        // 计数倒退说明连接换过，当没有记录
        assert_eq!(loss_rate(Some(counts(500, 100)), counts(30, 30)), 0.0);
    }

    #[test]
    fn direct_ignores_relay() {
        // 中继再快，有直连就不看中继
        assert_eq!(choose(&[relay(5, 0.0), direct(100, 0.0)], None), Some(1));
        // 正在走中继，直连一出现立刻换，不受 10 毫秒限制
        assert_eq!(choose(&[relay(5, 0.0), direct(100, 0.0)], Some(0)), Some(1));
        // 没有直连才在中继里挑
        assert_eq!(choose(&[relay(50, 0.0), relay(30, 0.0)], None), Some(1));
        assert_eq!(choose(&[], None), None);
    }

    #[test]
    fn switch_needs_10ms_gap() {
        let cands = [direct(29, 0.0), direct(20, 0.0)];
        assert_eq!(choose(&cands, Some(1)), None);
        assert_eq!(choose(&cands, Some(0)), None);
        assert_eq!(choose(&[direct(30, 0.0), direct(20, 0.0)], Some(0)), Some(1));
        // 中继之间也一样
        assert_eq!(choose(&[relay(29, 0.0), relay(20, 0.0)], Some(0)), None);
        assert_eq!(choose(&[relay(30, 0.0), relay(20, 0.0)], Some(0)), Some(1));
    }

    #[test]
    fn relay_tiers_prefer_device_then_custom_then_official() {
        // 自建中继即使延迟略高也优先于官方公共中继，且立刻从官服切过去
        assert_eq!(choose(&[relay(15, 0.0), custom_relay(35, 0.0)], Some(0)), Some(1));
        // 按设备指定的优先中继优先于其他自建中继
        assert_eq!(choose(&[custom_relay(15, 0.0), preferred_relay(40, 0.0)], Some(0)), Some(1));
        // 只要直连出现，仍高于所有中继并立即切过去
        assert_eq!(choose(&[preferred_relay(5, 0.0), direct(80, 0.0)], Some(0)), Some(1));

        let peer = iroh::SecretKey::generate().public();
        let other = iroh::SecretKey::generate().public();
        let mut prefs = RelayPreferences::default();
        prefs.custom_relays.insert("https://my-relay.example.com:443".into());
        prefs.device_preferred.insert(peer, "https://my-relay.example.com:443".into());

        assert_eq!(prefs.relay_tier("https://my-relay.example.com", &peer), 1);
        assert_eq!(prefs.relay_tier("https://my-relay.example.com", &other), 2);
        assert_eq!(prefs.relay_tier("https://aps1-1.relay.n0.iroh.link.", &other), 3);

        // Hop（tier 1）击败所有中继（tier 2..4），但一旦直连（tier 0）打通仍立刻让路
        let hop = cand(1, 25, 0.0, Duration::ZERO, true, false);
        let pref_relay = cand(2, 10, 0.0, Duration::ZERO, true, false);
        assert_eq!(choose(&[pref_relay, hop], Some(0)), Some(1));
        assert_eq!(choose(&[hop, direct(40, 0.0)], Some(0)), Some(1));
    }

    #[test]
    fn overlay_penalty_prefers_physical_direct_on_tie_but_keeps_vpn_above_relay() {
        let mut snap = OverlaySnapshot::default();
        let wg_local: IpAddr = "10.8.0.2".parse().unwrap();
        snap.local_ips.insert(wg_local);
        snap.v4_nets.push((u32::from("10.8.0.2".parse::<std::net::Ipv4Addr>().unwrap()), u32::MAX));

        // 同 /24 内的 WireGuard 对端（10.8.0.1）与 Tailscale CGNAT 段被识别为覆盖组网隧道
        assert!(snap.matches_ip(None, "10.8.0.1".parse().unwrap()));
        assert!(snap.matches_ip(Some(wg_local), "10.8.0.1".parse().unwrap()));
        assert!(snap.matches_ip(None, "100.64.0.12".parse().unwrap()));
        // 物理公网地址与普通局域网地址不受影响
        assert!(!snap.matches_ip(None, "198.51.100.42".parse().unwrap()));
        assert!(!snap.matches_ip(None, "192.168.1.10".parse().unwrap()));

        // 同为 185 ms 延迟时，加 30 ms 惩罚后优先选物理公网直连；但 VPN 仍属于 tier 0，压过所有中继
        let vpn = cand(0, 185, 0.0, OVERLAY_PENALTY, true, true);
        let wan = direct(190, 0.0);
        assert_eq!(choose(&[vpn, wan], Some(0)), Some(1));
        assert_eq!(choose(&[relay(30, 0.0), vpn], Some(0)), Some(1));
        // 若 VPN 实际路线快超过 30 ms + 滞回（如 140 ms vs 190 ms），依然允许选 VPN
        let fast_vpn = cand(0, 140, 0.0, OVERLAY_PENALTY, true, true);
        assert_eq!(choose(&[wan, fast_vpn], Some(0)), Some(1));
    }

    #[test]
    fn unproven_challenger_cannot_hijack_active_lossy_direct_and_cooldown_stops_ping_pong() {
        // 180ms / 22% 丢包的活跃直连，遇到 60 秒重打洞产生的同延迟未验证新路（<20 包，loss=0）：绝不踢掉活跃路
        let active = direct(180, 0.22);
        let unproven_same = cand(0, 180, 0.0, Duration::ZERO, false, false);
        assert_eq!(choose(&[active, unproven_same], Some(0)), None);

        // 但如果新出现一条真局域网 2ms 未验证直连，即使继承 22% 丢包也远胜 180ms，立刻切过去
        let unproven_lan = cand(0, 2, 0.0, Duration::ZERO, false, false);
        assert_eq!(choose(&[active, unproven_lan], Some(0)), Some(1));

        // 原路严重恶化到 70% 丢包时，未验证新路按 40% 上限继承仍能果断接管逃生
        let dying = direct(180, 0.70);
        assert_eq!(choose_with_cooldown(&[dying, unproven_same], Some(0), true), Some(1));

        // 30 秒冷却期内阻止同级小幅波动乒乓（190ms vs 160ms），冷却结束后允许切
        let cur = direct(190, 0.0);
        let slightly_better = direct(160, 0.0);
        assert_eq!(choose_with_cooldown(&[cur, slightly_better], Some(0), true), None);
        assert_eq!(choose_with_cooldown(&[cur, slightly_better], Some(0), false), Some(1));

        // 190ms / 34% 丢包下从 WireGuard TUN 逃逸到物理公网直连：即使处于冷却期且 cur.score/10 (31.8ms) > OVERLAY_PENALTY (30ms)，仍立即切到物理公网
        let wg_lossy = cand(0, 190, 0.34, OVERLAY_PENALTY, true, true);
        let wan_unproven = cand(0, 190, 0.0, Duration::ZERO, false, false);
        assert_eq!(choose_with_cooldown(&[wg_lossy, wan_unproven], Some(0), true), Some(1));
    }

    #[test]
    fn seen_preserves_baseline_and_last_loss_across_rapid_events_until_expiry() {
        let t0 = Instant::now();
        let addr: std::net::SocketAddr = "198.51.100.1:4000".parse().unwrap();
        let mut seen = Seen {
            path: FourTuple::Ip { local: None, remote: addr },
            counts: counts(0, 0),
            at: t0,
            last_loss: 0.0,
            sample_at: None,
            selected_at: None,
        };
        // 连续两次各发 10 包：累计满 20 包时正确算出 25% 丢包（不因第一次 10 包把基线洗掉）
        assert_eq!(update_seen_loss(&mut seen, counts(10, 2), t0 + Duration::from_millis(50)), (0.0, false));
        let (loss, proven) = update_seen_loss(&mut seen, counts(20, 5), t0 + Duration::from_millis(100));
        assert!(proven);
        assert!((loss - 0.25).abs() < 1e-6);

        // 50ms 后再次触发 PathEvent 且只多了 3 包：保留上一次 25% 真实丢包率，不洗白成 0%
        let (loss2, proven2) = update_seen_loss(&mut seen, counts(23, 6), t0 + Duration::from_millis(150));
        assert!(proven2);
        assert!((loss2 - 0.25).abs() < 1e-6);

        // 超过 60 秒无新满样本：旧样本过期，回到未验证状态
        let (loss3, proven3) = update_seen_loss(&mut seen, counts(25, 6), t0 + Duration::from_secs(65));
        assert!(!proven3);
        assert_eq!(loss3, 0.0);
    }

    #[test]
    fn lan_wifi_jitter_and_hairpin_probes_do_not_cause_ping_pong() {
        assert!(is_lan_ip("127.0.0.1".parse().unwrap()));
        assert!(is_lan_ip("::1".parse().unwrap()));
        assert!(is_lan_ip("10.1.1.50".parse().unwrap()));
        assert!(is_lan_ip("192.168.1.20".parse().unwrap()));
        assert!(is_lan_ip("172.16.0.5".parse().unwrap()));
        assert!(is_lan_ip("169.254.1.2".parse().unwrap()));
        assert!(is_lan_ip("fd00::1".parse().unwrap()));
        assert!(is_lan_ip("fe80::1".parse().unwrap()));
        assert!(!is_lan_ip("198.51.100.42".parse().unwrap()));
        assert!(!is_lan_ip("100.64.0.12".parse().unwrap()));

        // 场景 1：局域网 Wi-Fi 活跃路径 RTT 抖到 24 ms，路由器 NAT 回环未验证探测为 7 ms：
        // 即使 24 >= 7*2，由于未达到 60 ms 绝对劣化下限且分差 < 35 ms，冷却内外都不应乒乓切路
        let lan_active = lan_direct(24, 0.0, true);
        let router_hairpin_unproven = lan_direct(7, 0.0, false);
        assert_eq!(choose_with_cooldown(&[lan_active, router_hairpin_unproven], Some(0), true), None);
        assert_eq!(choose_with_cooldown(&[lan_active, router_hairpin_unproven], Some(0), false), None);

        // 场景 2：局域网活跃路径瞬时抖到 45 ms（仍健康 <60ms、无丢包），公网 NAT 回环（加 15ms 惩罚后 22ms）也不得降级切去公网
        let lan_spike = lan_direct(45, 0.0, true);
        let wan_hairpin = cand(0, 7, 0.0, WAN_HAIRPIN_PENALTY, true, false);
        assert_eq!(choose_with_cooldown(&[lan_spike, wan_hairpin], Some(0), false), None);

        // 场景 3：初始落在公网 NAT 回环上，局域网私网直连一打通（即便未验证、冷却中、延迟相近）立刻升级切回局域网
        let wan_cur = cand(0, 10, 0.0, WAN_HAIRPIN_PENALTY, true, false);
        let lan_new = lan_direct(10, 0.0, false);
        assert_eq!(choose_with_cooldown(&[wan_cur, lan_new], Some(0), true), Some(1));

        // 场景 4：真正发生劣化（例如 180 ms 跨网直连或 70% 丢包）时，依然豁免冷却立刻逃生
        let slow_wan = direct(180, 0.0);
        let fast_direct = cand(0, 20, 0.0, Duration::ZERO, false, false);
        assert_eq!(choose_with_cooldown(&[slow_wan, fast_direct], Some(0), true), Some(1));
    }
}
