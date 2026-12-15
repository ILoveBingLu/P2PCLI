//! 远程画面：看对方电脑的屏幕，也可以用键盘鼠标操作它。终端是主体，这个是附带的功能。
//!
//! 画面只走直连（IPv6、IPv4、局域网）。连接落到中继上时被连方暂停发画面，直连恢复后自动接着发；
//! 中继只给终端这种小流量用，视频不能占它。
//!
//! 抓屏、编码、注入键鼠全在被连方用系统的硬件接口做（macOS 是 ScreenCaptureKit + VideoToolbox，
//! Windows 是 Windows.Graphics.Capture + 显卡的 H.264 编码器），这里只定协议和收发节奏，
//! 具体实现由桌面端通过 [`ScreenBackend`] 接进来。编码统一成 H.264（AVCC 格式，带 avcC 描述），
//! 观看方用 WebCodecs 硬件解码。
//!
//! 流上的帧：1 字节类型 + 4 字节长度（大端）+ 内容。类型 1 是 JSON 控制消息，类型 2 是一帧画面：
//! 8 字节序号 + 8 字节时间戳（微秒）+ 1 字节标志（第 0 位是关键帧）+ H.264 数据。
//!
//! 节奏：观看方每收到一帧就回一个确认。被连方只在“最早没确认的那帧排队不超过一点点”时才去要下一帧，
//! 等的这段时间抓到的画面直接被新的覆盖，编码器根本不碰，所以不会越积越卡。码率按确认回来的延迟自动调。

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};
use tracing::{debug, error, info, warn};

#[cfg(test)]
use crate::path::PathKind;
use crate::path;
use crate::relay::{ScreenPathAllowance, ScreenRelayPolicy};
pub use crate::screen_keys::LockKeys;

/// 能力名：两边都有才显示远程画面的按钮
pub const SCREEN_V1: &str = "screen_v1";
/// 单帧截屏（给 AI 看对方屏幕）：被连方有远程画面实现时才报
pub const SCREENSHOT_V1: &str = "screenshot_v1";

/// 截的一张图
#[derive(Debug, Clone)]
pub struct Screenshot {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

const KIND_MSG: u8 = 1;
const KIND_VIDEO: u8 = 2;
/// 视频帧二进制头部里 flags（第 0 位为关键帧标记）的字节偏移：1B kind + 4B len + 8B seq + 8B ts_us
const VIDEO_FLAGS_OFFSET: usize = 1 + 4 + 8 + 8;
/// 切路瞬间路径短暂为空（PathKind::Unknown / Connecting）的防抖宽限期
const PAUSE_CONNECTING_GRACE: Duration = Duration::from_millis(2500);
/// 从直连短暂跌落到受限中继的防抖宽限期（期间 writer 仍保证 0 字节视频流向中继）
const PAUSE_DIRECT_TO_RELAY_GRACE: Duration = Duration::from_millis(1200);
/// 一帧画面最大多少字节。4K 关键帧在高码率下也就几 MB
const MAX_SCREEN_FRAME: usize = 16 << 20;
/// 走 WebRTC 时最早没确认的帧等这么久，就当这条路断了，回到 QUIC
const RTC_STALL: Duration = Duration::from_secs(3);
/// 视频流的优先级比终端低：同一条连接上终端的字先走
pub const VIDEO_PRIORITY: i32 = -10;

/// 最早没确认的帧排队超过这么久就不再要新帧（在最小延迟之上）。
/// 笔记本 Wi-Fi 省电时确认会周期性晚到 100 多毫秒，上限要比这个抖动宽；
/// 高往返跨境链路上还会按 1.5 倍最小延迟放宽到上限 `MAX_QUEUE_CAP`，容忍单次 QUIC 快速重传
const MAX_QUEUE: Duration = Duration::from_millis(200);
const MAX_QUEUE_CAP: Duration = Duration::from_millis(600);
/// 跨境随机丢包且 QUIC srtt 平稳、带宽裕量充足时允许的排队上限（覆盖 2-RTT 连续丢包重传，避免卡停抓屏并拖慢 QUIC 3 包快速重传）
const FLAT_RTT_MAX_QUEUE_CAP: Duration = Duration::from_millis(900);
/// 一段时间里连最快的确认都排队超过这么久，才算真的堵了
const CONGESTED_QUEUE: Duration = Duration::from_millis(60);
/// 单流丢包重传容忍上限：仅当 QUIC 自身未见排队膨胀且带宽裕量充足时生效（覆盖 180~250ms 跨境 1~2 次快速重传）
const RETRANSMIT_QUEUE_CAP: Duration = Duration::from_millis(550);
/// 一段时间里至少有这么多次确认，才按最快的那次判断
const MIN_SAMPLES: usize = 3;
/// 多久读一次指针：60 帧每秒
const CURSOR_POLL: Duration = Duration::from_millis(16);
/// 最少隔这么久降一次码率
const DECREASE_GAP: Duration = Duration::from_millis(600);
/// 这么久没堵才往上加码率
const INCREASE_AFTER: Duration = Duration::from_secs(2);
const MIN_BITRATE: u32 = 300_000;

/// 画质档位。长边上限、帧率、码率上限
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// 清晰：原生分辨率（Retina、4K、5K 屏都按实际像素传，不缩小），适合看小字。
    /// H.264 最多到 3840（再大很多解码器解不了），H.265 到 8192
    Sharp,
    /// 均衡：长边最多 1920
    #[default]
    Balanced,
    /// 流畅：长边最多 1280、30 帧，网差时用
    Smooth,
}

/// 屏幕报不出刷新率（老版本、系统读不到）时按这个算
pub const DEFAULT_REFRESH_HZ: u32 = 60;
/// 流畅档固定的帧率
const SMOOTH_FPS: u32 = 30;

impl Quality {
    /// 长边上限。清晰档不缩小，只受编码格式限制
    pub fn max_long_edge(self, codec: VideoCodec) -> u32 {
        match self {
            Quality::Sharp => match codec {
                VideoCodec::H265 => 8192,
                VideoCodec::H264 => 3840,
            },
            Quality::Balanced => 1920,
            Quality::Smooth => 1280,
        }
    }
    /// 帧率跟着两边的屏幕走：取被连方屏幕和观看方屏幕刷新率里小的那个，不另外封顶
    /// （两边都是 144 Hz 就按 144 帧抓）。哪边报不出来就只看另一边，都报不出来按 60。
    /// 编码、网络跟不上时由确认的节奏自然少发，不用在这里压。流畅档是给网差时用的，固定 30 帧
    pub fn fps(self, host_hz: u32, viewer_hz: u32) -> u32 {
        if self == Quality::Smooth {
            return SMOOTH_FPS;
        }
        match (host_hz, viewer_hz) {
            (0, 0) => DEFAULT_REFRESH_HZ,
            (h, 0) => h,
            (0, v) => v,
            (h, v) => h.min(v),
        }
    }
    /// 60 帧时的码率上限；帧率更高时按 [`scaled_bitrate`] 同比放大
    pub fn max_bitrate(self) -> u32 {
        match self {
            Quality::Sharp => 60_000_000,
            Quality::Balanced => 16_000_000,
            Quality::Smooth => 4_000_000,
        }
    }
    /// 一开始用多少码率。清晰档直接拉满，不爬坡；只有真的堵了（确认回来的延迟一直在涨）才往下降。
    /// 别的档从三分之一起步，网络确认没堵再慢慢往上加
    pub fn start_bitrate(self) -> u32 {
        match self {
            Quality::Sharp => self.max_bitrate(),
            _ => (self.max_bitrate() / 3).clamp(MIN_BITRATE, 8_000_000),
        }
    }
}

/// 帧率高于 60 时码率上限同比放大：每帧分到的码率不变，高刷不会更糊
pub fn scaled_bitrate(bps: u32, fps: u32) -> u32 {
    (bps as u64 * fps.max(DEFAULT_REFRESH_HZ) as u64 / DEFAULT_REFRESH_HZ as u64).min(u32::MAX as u64) as u32
}

/// 屏幕的一种分辨率，按系统界面的大小算：macOS 的 HiDPI 档字和界面一样大，实际像素是两倍，更细
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidpi: bool,
}

/// 被连方的一块屏幕
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DisplayInfo {
    /// 系统里的编号，转成字符串
    pub id: String,
    pub name: String,
    /// 像素尺寸
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    /// 刷新率（Hz），读不到是 0。老版本不带
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub refresh_hz: u32,
    /// 能换成的分辨率：只在观看方能操作、被连方能换时带
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<DisplayMode>,
    /// 现在的分辨率（带了 modes 时才有）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<DisplayMode>,
    /// P2PCLI 建的虚拟屏（本机看不见，远程用）
    #[serde(default, rename = "virtual", skip_serializing_if = "std::ops::Not::not")]
    pub is_virtual: bool,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// 解码器配置：WebCodecs 的 VideoDecoderConfig 直接能用
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VideoConfig {
    /// 比如 avc1.640033
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// avcC（AVCDecoderConfigurationRecord），base64
    pub description: String,
    /// 全范围（0~255）；假是视频范围（16~235）。老版本不带，就是视频范围
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub full_range: bool,
    /// 色域；老版本不带，就是 sRGB（BT.709 原色）
    #[serde(default, skip_serializing_if = "Primaries::is_default")]
    pub primaries: Primaries,
    /// 码流本身就是 4:4:4（H.265 的 4:4:4 档次）：每个像素都有自己的颜色。假是普通的 4:2:0
    /// （四个像素共用一份颜色，彩色小字、细线会发虚）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chroma444: bool,
}

/// 画面的色域
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Primaries {
    /// sRGB、BT.709 的原色：一般的屏幕
    #[default]
    Bt709,
    /// Display P3：Mac 这类广色域屏幕
    P3,
}

impl Primaries {
    fn is_default(&self) -> bool {
        *self == Primaries::Bt709
    }
}

/// 编码器实际出的颜色格式，被连方按它给解码配置打标记
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ColorFormat {
    pub full_range: bool,
    pub primaries: Primaries,
    /// 编出来的是真正的 4:4:4
    pub chroma444: bool,
}

/// BT.709 的亮度系数
const KR: f64 = 0.2126;
const KB: f64 = 0.0722;
const KG: f64 = 1.0 - KR - KB;

/// 一个 RGB 像素（0~255）转成全范围 BT.709 的 Y、Cb、Cr（0~255，Cb、Cr 以 128 为零）。
/// Windows 上 4:4:4 时着色器把画面转成 AYUV，要和这里一模一样，测试拿它当标准答案
pub fn rgb_to_yuv444(r: u8, g: u8, b: u8) -> [u8; 3] {
    let (r, g, b) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let y = KR * r + KG * g + KB * b;
    let cb = (b - y) / (2.0 * (1.0 - KB)) + 0.5;
    let cr = (r - y) / (2.0 * (1.0 - KR)) + 0.5;
    let q = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    [q(y), q(cb), q(cr)]
}

/// Windows HDR 桌面默认 SDR 白电平（nit）：读不到系统滑块值时的兜底（200 nit，对应内容缩放 2.5）
pub const DEFAULT_HDR_SDR_WHITE_NITS: f32 = 200.0;
/// Windows HDR 屏幕默认峰值亮度（nit）
pub const DEFAULT_HDR_MAX_LUMINANCE_NITS: f32 = 1000.0;
/// 色调映射膝点（低于此亮度严格保真线性，高于此亮度平滑压缩高光防发白）
pub const HDR_TONEMAP_KNEE: f32 = 0.85;

/// 将 Windows HDR 桌面（scRGB 线性 FP16，1.0 = 80 nit）色调映射为标准 sRGB（BT.709，0~255）。
/// Windows 捕获端着色器（`win/hdr.rs`）采用与本函数完全一致的公式，测试拿它做数学校验。
pub fn tonemap_scrgb_to_srgb(rgb: [f32; 3], sdr_white_nits: f32, max_luminance_nits: f32) -> [u8; 3] {
    let sdr_nits = if sdr_white_nits.is_finite() {
        sdr_white_nits.clamp(80.0, 1000.0)
    } else {
        DEFAULT_HDR_SDR_WHITE_NITS
    };
    let max_nits = if max_luminance_nits.is_finite() {
        max_luminance_nits
    } else {
        DEFAULT_HDR_MAX_LUMINANCE_NITS
    };
    let sdr_scale = sdr_nits / 80.0;
    let peak_ratio = (max_nits.max(sdr_nits * 1.5) / sdr_nits).clamp(1.5, 16.0);
    let mut lin = [0.0f32; 3];
    for (dst, src) in lin.iter_mut().zip(rgb) {
        let v = if src.is_finite() && src > 0.0 { src } else { 0.0 };
        *dst = v / sdr_scale;
    }
    let l = 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
    if l > HDR_TONEMAP_KNEE {
        let h = 1.0 - HDR_TONEMAP_KNEE;
        let w = (peak_ratio - HDR_TONEMAP_KNEE).max(0.5);
        let x = l - HDR_TONEMAP_KNEE;
        let f = (x * (1.0 + x * (h / (w * w)))) / (h + x);
        let l_out = (HDR_TONEMAP_KNEE + h * f).min(1.0);
        let ratio = l_out / l;
        lin[0] *= ratio;
        lin[1] *= ratio;
        lin[2] *= ratio;
    }
    let encode = |c: f32| -> u8 {
        let c = c.clamp(0.0, 1.0);
        let v = if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (v * 255.0).round().clamp(0.0, 255.0) as u8
    };
    [encode(lin[0]), encode(lin[1]), encode(lin[2])]
}

/// 编码好的一帧
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub key: bool,
    /// 抓到这帧时的时间，微秒，只用来排查
    pub ts_us: u64,
    /// H.264，AVCC 格式（每个 NAL 前面 4 字节长度）
    pub data: Vec<u8>,
    /// 关键帧带上；尺寸或参数变了观看方要重新配置解码器
    pub config: Option<VideoConfig>,
}

/// 开始抓屏的参数
#[derive(Debug, Clone)]
pub struct CaptureOptions {
    pub display: String,
    /// 画面长边最多多大，屏幕比它大就等比缩小
    pub max_long_edge: u32,
    /// 目标帧率：两边屏幕刷新率里小的那个（流畅档 30）。系统按它限抓屏的间隔，编码器按它分码率
    pub fps: u32,
    pub bitrate: u32,
    /// 把鼠标指针画进画面。能单独读指针时为假：指针由观看方用本机的系统指针画，零延迟、跟手
    pub show_cursor: bool,
    /// 想用的编码格式；这台电脑编不了 H.265 时实现自己退回 H.264，观看方按解码配置里的格式解
    pub codec: VideoCodec,
    /// 用全范围（0~255）：观看方认得解码配置里的范围标记时才开，色阶多一成多，渐变不容易出色带
    pub full_range: bool,
    /// 观看方的屏幕是广色域：本机屏幕也是的话按 Display P3 传，不压成 sRGB
    pub wide_gamut: bool,
    /// 想用真正的 4:4:4（H.265 的 4:4:4 档次，码流里每个像素都有自己的颜色）：只在观看方能硬件解这种码流时才为真。
    /// 本机硬件编码器编得了就用，编不了就是普通的 4:2:0，不拿别的办法凑；通过 [`ScreenCapture::color`] 报实际用的。
    /// 用的时候一定是全范围
    pub yuv444: bool,
}

/// 鼠标指针的样子：RGBA（不预乘透明度），观看方拿它当本机指针的图案
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CursorShape {
    /// 图案变了编号就变
    pub id: u64,
    pub width: u32,
    pub height: u32,
    /// 热点（点击的那个点），按图片像素算
    pub hot_x: f64,
    pub hot_y: f64,
    /// 图片像素和屏幕上的点的比例：Retina 是 2
    pub scale: f64,
    /// base64 的 RGBA
    pub rgba: String,
}

/// 指针现在在哪、什么样
#[derive(Debug, Clone)]
pub struct CursorInfo {
    /// 相对当前屏幕的 0~1
    pub x: f64,
    pub y: f64,
    /// 在这块屏幕上、没被藏起来
    pub visible: bool,
    pub shape: Option<Arc<CursorShape>>,
}

/// 同步关闭桌面端抓屏与虚拟屏资源的结果统计（用于退出诊断日志）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenShutdownReport {
    pub active_captures: usize,
    pub virtual_displays: usize,
    pub elapsed_ms: u64,
}

/// 平台实现：桌面端在 macOS、Windows 上各接一个
pub trait ScreenBackend: Send + Sync + 'static {
    fn displays(&self) -> Result<Vec<DisplayInfo>>;
    /// 能不能抓屏；不能时返回给对方看的原因（比如没给屏幕录制权限），同时在本机弹系统的授权提示
    fn check_capture(&self) -> Result<()>;
    /// 能不能注入键盘鼠标；不能时返回原因（比如没给辅助功能权限）
    fn check_control(&self) -> Result<()>;
    fn start(&self, opts: CaptureOptions) -> Result<Arc<dyn ScreenCapture>>;
    /// 注入一个键鼠事件，坐标是相对 display 的 0~1
    fn inject(&self, display: &str, ev: &InputEvent) -> Result<()>;
    /// 单独读鼠标指针的位置和样子。读不了就是空，那时指针画在画面里
    fn cursor(&self, _display: &str) -> Option<CursorInfo> {
        None
    }
    /// 本机剪贴板：远程控制时和观看方互通。不支持就是空
    fn clipboard(&self) -> Option<Arc<dyn crate::screen_clip::ClipPlatform>> {
        None
    }
    /// 能抓本机正在放的声音
    fn audio_supported(&self) -> bool {
        false
    }
    /// 开始抓本机正在放的声音，一段段送进 sink（48 kHz、立体声、交错的 f32，见 [`crate::screen_audio::AudioSink`]）。
    /// 返回的东西丢掉就停。会阻塞，别在异步任务里直接调
    fn start_audio(&self, _sink: crate::screen_audio::AudioSink) -> Result<Box<dyn std::any::Any + Send>> {
        bail!("这台电脑还不能传声音")
    }
    /// 前台程序是不是终端：Windows 的人在 Mac 的终端里按 Ctrl+C 是想中断，不是复制。读不了就是假
    fn frontmost_terminal(&self) -> bool {
        false
    }
    /// 前台程序属于哪种交互场景（一般 / 终端 / IDE）。默认沿用 frontmost_terminal()
    fn frontmost_scene(&self) -> crate::screen_keys::FrontmostScene {
        if self.frontmost_terminal() {
            crate::screen_keys::FrontmostScene::Terminal
        } else {
            crate::screen_keys::FrontmostScene::General
        }
    }
    /// 读取本机锁定键（CapsLock / NumLock / ScrollLock）当前状态；不支持就是空
    fn lock_keys(&self) -> Option<LockKeys> {
        None
    }
    /// 把本机锁定键对齐到 want，返回调整后的实际状态
    fn sync_lock_keys(&self, _want: LockKeys) -> Result<LockKeys> {
        Ok(LockKeys::default())
    }
    /// 认得 [`InputEvent`] 里后加的几种：送文字、相对移动、原地按键和滚轮。认得才告诉观看方，观看方才发
    /// （老版本的被连方读到认不得的事件会断开画面）
    fn input_v2(&self) -> bool {
        false
    }
    /// 截一张屏幕，宽度不超过 max_width（等比缩小），编成 PNG。会阻塞，别在异步任务里直接调
    fn screenshot(&self, _display: &str, _max_width: u32) -> Result<Screenshot> {
        bail!("这台电脑还不支持截屏")
    }
    /// 能开隐私屏
    fn privacy_supported(&self) -> bool {
        false
    }
    /// 这块屏幕能换成的分辨率和现在用的；不能换时是空的
    fn display_modes(&self, _display: &str) -> (Vec<DisplayMode>, Option<DisplayMode>) {
        (Vec::new(), None)
    }
    /// 把这块屏幕换成这个分辨率，换好（系统认了新尺寸）才返回。会阻塞
    fn set_display_mode(&self, _display: &str, _mode: &DisplayMode) -> Result<()> {
        bail!("这台电脑不支持远程换分辨率")
    }
    /// 能建虚拟屏
    fn virtual_displays_supported(&self) -> bool {
        false
    }
    /// 建一块这个分辨率的虚拟屏，返回它的编号。没人看一阵子以后自己收掉。会阻塞
    fn add_virtual_display(&self, _mode: &DisplayMode) -> Result<String> {
        bail!("这台电脑不支持虚拟屏")
    }
    /// 删掉一块虚拟屏。会阻塞
    fn remove_virtual_display(&self, _display: &str) -> Result<()> {
        bail!("这台电脑不支持虚拟屏")
    }
    /// 隐私屏能开增强模式（本机屏幕整个变黑）
    fn privacy_blackout_supported(&self) -> bool {
        false
    }
    /// 盖上隐私屏：本机每块屏幕盖上 style 的画面，远程画面和截图里没有它（看到的是底下的桌面）；
    /// block_input 时拦住本机的键盘鼠标，只有远程注入的能用。返回的东西丢掉就撤掉，丢的时候不阻塞。
    /// 开的时候会阻塞，别在异步任务里直接调
    fn start_privacy(&self, _style: &PrivacyStyle, _block_input: bool) -> Result<Box<dyn std::any::Any + Send>> {
        bail!("这台电脑还不支持隐私屏")
    }
    /// 若当前前台窗口是系统文件管理器（Finder / Windows 资源管理器），返回它正在浏览的目录。会阻塞，别在异步任务里直接调
    fn focused_explorer_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// 将本机已保存的文件路径列表直接写入系统剪贴板，方便远程用户在目标窗口直接 Ctrl+V / Cmd+V
    fn set_clipboard_files(&self, _paths: &[std::path::PathBuf]) -> Result<()> {
        bail!("这台电脑暂不支持把文件路径写入系统剪贴板")
    }
    /// 是否支持在远控断开超时后自动锁定本机屏幕
    fn lock_screen_supported(&self) -> bool {
        false
    }
    /// 锁定本机屏幕（Windows `LockWorkStation` / macOS 锁屏）。会阻塞，别在异步任务里直接调
    fn lock_screen(&self) -> Result<()> {
        bail!("这台电脑暂不支持自动锁屏")
    }
    /// 是否支持依观看端视窗比例动态创建与回收专属虚拟显示器（Windows VDD）
    fn dynamic_virtual_display_supported(&self) -> bool {
        false
    }
    /// 建立并套用匹配观看端视窗比例的专属虚拟屏，返回 `(display_id, guard)`；丢掉 `guard` 时自动恢复原桌面布局并移除虚拟屏
    fn open_matched_virtual_display(&self, _req: &crate::vdd::VddMatchRequest) -> Result<(String, Box<dyn std::any::Any + Send + Sync>)> {
        bail!("这台电脑不支持动态匹配虚拟屏")
    }
    /// 动态调整既有所匹配虚拟屏的解析度、DPI 缩放与实体屏暂停状态
    fn resize_matched_virtual_display(&self, _display: &str, _req: &crate::vdd::VddMatchRequest) -> Result<()> {
        bail!("这台电脑不支持动态调整虚拟屏分辨率")
    }
    /// 本机是否已就绪可将观看端麦克风注入的系统虚拟麦克风驱动
    fn mic_playback_supported(&self) -> bool {
        false
    }
    /// 当前选中的虚拟麦克风输出设备名称
    fn mic_device_name(&self) -> Option<String> {
        None
    }
    /// 打开虚拟麦克风播放通道（接收 48kHz 立体声交错 f32 PCM）
    fn start_mic_playback(&self) -> Result<crate::screen_audio::MicPlaybackHandle> {
        bail!("这台电脑未就绪虚拟麦克风驱动")
    }
    /// 探测当前被控端权限、系统服务运行态与 UIPI / 安全桌面阻塞状态
    fn privilege_status(&self) -> Option<crate::vdd::HostPrivilegeStatus> {
        None
    }
    /// 弹出被控端本机提权窗口引导安装系统服务
    fn prompt_service_install(&self) -> Result<()> {
        bail!("这台电脑不支持一键安装系统服务")
    }
    /// 当前由本后端托管且仍存活的临时/远程虚拟屏数量（退出观测与排查用）
    fn virtual_display_count(&self) -> usize {
        0
    }
    /// 同步停止所有活跃抓屏并安全回收临时虚拟屏（进程退出、更新重启或信号终止前调用）
    fn shutdown(&self) -> ScreenShutdownReport {
        ScreenShutdownReport::default()
    }
    /// 抓屏持续 0 帧时尝试唤醒显示器、检查活跃与镜像状态，返回供日志/观看端使用的简短诊断
    fn recover_zero_frame_capture(&self, _display: &str) -> Option<String> {
        None
    }
}

/// 远控结束或断线超时自动锁屏默认延迟（秒）
pub const DEFAULT_DISCONNECT_LOCK_SECS: u32 = 30;
/// 自动锁屏延迟上限（秒）
pub const MAX_DISCONNECT_LOCK_SECS: u32 = 3600;

fn default_disconnect_lock_secs() -> u32 {
    DEFAULT_DISCONNECT_LOCK_SECS
}

/// 被控端配置：远控结束或断线超时后自动锁定本机桌面
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisconnectLockConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_disconnect_lock_secs")]
    pub delay_secs: u32,
}

impl Default for DisconnectLockConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            delay_secs: DEFAULT_DISCONNECT_LOCK_SECS,
        }
    }
}

impl DisconnectLockConfig {
    pub fn normalized(self) -> Self {
        Self {
            enabled: self.enabled,
            delay_secs: self.delay_secs.min(MAX_DISCONNECT_LOCK_SECS),
        }
    }
}

/// 远控断开自动锁屏状态机：跟踪当前观看会话数与待触发代次，重连或关闭开关时自动取消
#[derive(Debug, Default)]
pub struct DisconnectLockState {
    config: DisconnectLockConfig,
    active_viewers: usize,
    pending_generation: Option<u64>,
    next_gen: u64,
}

impl DisconnectLockState {
    pub fn new(config: DisconnectLockConfig) -> Self {
        Self {
            config: config.normalized(),
            active_viewers: 0,
            pending_generation: None,
            next_gen: 0,
        }
    }

    pub fn config(&self) -> DisconnectLockConfig {
        self.config
    }

    /// 更新配置；若关闭开关且已有待触发倒计时，返回 true 表示需取消既有任务
    pub fn set_config(&mut self, config: DisconnectLockConfig) -> bool {
        self.config = config.normalized();
        if !self.config.enabled {
            self.pending_generation.take().is_some()
        } else {
            false
        }
    }

    /// 有新观看方连入：若存在待锁屏倒计时则撤销，返回是否撤销了倒计时
    pub fn on_viewer_started(&mut self) -> bool {
        self.active_viewers += 1;
        self.pending_generation.take().is_some()
    }

    /// 有观看方断开：仅当最后一个观看方退出、功能已启用且平台支持时返回 `(代次, 延迟)`
    pub fn on_viewer_stopped(&mut self, supported: bool) -> Option<(u64, Duration)> {
        self.active_viewers = self.active_viewers.saturating_sub(1);
        if self.active_viewers == 0 && self.config.enabled && supported {
            self.next_gen = self.next_gen.wrapping_add(1).max(1);
            let gen_id = self.next_gen;
            self.pending_generation = Some(gen_id);
            Some((gen_id, Duration::from_secs(u64::from(self.config.delay_secs))))
        } else {
            None
        }
    }

    /// 倒计时到期时核验代次、当前观看方数量与开关状态；仅全部满足才返回 true
    pub fn should_fire(&mut self, gen_id: u64) -> bool {
        if self.pending_generation == Some(gen_id) && self.active_viewers == 0 && self.config.enabled {
            self.pending_generation = None;
            true
        } else {
            false
        }
    }
}

/// 隐私屏盖上时被连方屏幕上显示什么（被连方的主人在设置里选）
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PrivacyStyle {
    #[serde(default)]
    pub background: PrivacyBackground,
    /// 中间显示一个大时钟
    #[serde(default)]
    pub clock: bool,
    /// 屏幕中间的一行字，空就不写
    #[serde(default)]
    pub message: String,
    /// 增强：本机屏幕整个变黑（指针、通知、锁屏都看不见），上面的画面也不显示。
    /// 只在 [`ScreenBackend::privacy_blackout_supported`] 的系统上管用，别的系统照普通的盖
    #[serde(default)]
    pub blackout: bool,
}

impl PrivacyStyle {
    /// 默认样式：黑底，写着谁在操作
    pub fn new(viewer: &str) -> Self {
        PrivacyStyle { message: privacy_message(viewer), ..Default::default() }
    }
}

/// 默认的那行字
pub fn privacy_message(viewer: &str) -> String {
    format!("这台电脑正在被「{viewer}」远程操作，屏幕已隐藏")
}

/// 隐私屏的背景
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PrivacyBackground {
    #[default]
    Black,
    /// 内置的背景主题，0 到 [`PRIVACY_PRESETS`] - 1
    Preset { index: u8 },
    /// 主人自己选的图片，铺满屏幕
    Image { path: std::path::PathBuf },
}

/// 内置背景主题有几种（深海、暮色、森林、极光、星空、日落、晨雾、石墨、樱花、海湾）
pub const PRIVACY_PRESETS: u8 = 11;

/// 一路正在抓的画面。丢掉就停止
pub trait ScreenCapture: Send + Sync {
    /// 等下一帧画面（上次取走以后屏幕有变化才会有），编码好返回。同一时间只会有一个调用
    fn next_frame(&self) -> crate::host::BoxFuture<Result<EncodedFrame>>;
    fn request_keyframe(&self);
    fn set_bitrate(&self, bps: u32);
    /// 画面静止后请求补编一帧高画质关键帧（默认退化为普通关键帧请求）
    fn request_crisp_frame(&self, _boost_bitrate: u32) {
        self.request_keyframe();
    }
    /// 弱网时动态调整抓屏/缩放长边上限；不支持热调整时返回 false，由主循环重启抓屏
    fn set_max_long_edge(&self, _max_long_edge: u32) -> bool {
        false
    }
    /// 动态告知编码器当前期望发帧率，使低延迟码控按真实发帧节奏分配每帧预算，避免高丢包降帧时码率饥饿
    fn set_expected_fps(&self, _fps: u32) {}
    /// 实际出的颜色格式（范围、色域）；老实现不管这个，就是视频范围、sRGB
    fn color(&self) -> ColorFormat {
        ColorFormat::default()
    }
    /// 抓屏和编码的累计计数，诊断用：屏幕出了多少帧、编了多少、没来得及编被跳过多少、处理用了多久。
    /// 老实现不报，就是空
    fn stats(&self) -> Option<CaptureStats> {
        None
    }
    /// 现在在用的编码器。还没开起来、或者老实现不报就是空
    fn encoder(&self) -> Option<EncoderInfo> {
        None
    }
}

/// 在用的编码器：观看方的诊断面板里显示，看得出对方是不是退回了软件编码
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderInfo {
    /// 编码器的名字，比如“NVIDIA HEVC Encoder MFT”、“VideoToolbox H.265”
    pub name: String,
    /// 显卡硬件编码；假是软件编码（会卡、费 CPU）
    pub hardware: bool,
}

/// 抓屏和编码的累计计数（从开始抓起算）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureStats {
    /// 系统送来的新画面
    pub source_frames: u64,
    /// 编好交出去的
    pub encoded_frames: u64,
    /// 还没来得及编就被更新的画面盖掉的
    pub skipped_frames: u64,
    /// 从画面到手到编好，累计多少微秒（除以编好的帧数是平均）
    pub busy_us: u64,
    /// 这一段里最慢的一帧，微秒；每次读走以后清零
    pub max_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// 键鼠事件。坐标是相对当前屏幕的 0~1；键是浏览器 KeyboardEvent.code（按物理位置，不管输入法和布局）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum InputEvent {
    Move { x: f64, y: f64 },
    Button { button: MouseButton, down: bool, x: f64, y: f64 },
    /// 滚轮，像素；dy 正数往下
    Wheel { dx: f64, dy: f64, x: f64, y: f64 },
    Key { code: String, down: bool },
    /// 窗口失焦时把按着的键和鼠标都松开，免得对面一直按着 Shift
    ReleaseAll,
    // 下面几种只在 [`ScreenStarted::input_v2`] 为真时发
    /// 直接把一段文字打进去，不经过对方的输入法（本机用中文输入法打好，对方没装也行）。换行按回车键发
    Text { text: String },
    /// 相对移动（像素，按对方屏幕算）：锁定鼠标玩游戏时用，游戏要的是移动量，不是位置
    RelativeMove { dx: f64, dy: f64 },
    /// 在指针现在的位置按下或松开，不先移过去（锁定鼠标时用）
    ButtonHere { button: MouseButton, down: bool },
    /// 在指针现在的位置滚动（锁定鼠标时用）
    WheelHere { dx: f64, dy: f64 },
}

/// 一次送的文字最多这么多个字符，多了截掉
pub const MAX_TEXT_INPUT: usize = 10_000;

/// 开始看画面的请求
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ScreenOpen {
    /// 不写就是主屏
    #[serde(default)]
    pub display: Option<String>,
    #[serde(default)]
    pub quality: Quality,
    /// 想不想操作；被连方可能只给看
    #[serde(default)]
    pub control: bool,
    /// 观看方能硬件解码的格式。有 H.265 而被连方也能硬件编码就用 H.265，不然用 H.264；
    /// 老版本不带这项，就是 H.264
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codecs: Vec<VideoCodec>,
    /// 观看方认得解码配置里的范围、色域标记：被连方这时才用全范围、广色域
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub color_tags: bool,
    /// 观看方的屏幕是广色域（Display P3），画布也能画出来
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wide_gamut: bool,
    /// 观看方能用显卡解 H.265 的 4:4:4 档次：被连方的硬件编码器也编得了时用真正的 4:4:4。
    /// （老版本的 `yuv444` 是另一种“叠成灰度图”的做法，已经不用了，收到也不理）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chroma444: bool,
    /// 观看方想和被连方互通剪贴板。老版本不带这项，就不互通
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clipboard: bool,
    /// 观看方屏幕的刷新率（Hz）：帧率不超过它，多了也显示不出来。0 是不知道（老版本不带），只看被连方的屏幕
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub refresh_hz: u32,
    /// 观看方的键盘习惯（⌘ 还是 Ctrl 当命令键）。带了就由被连方按 [`crate::screen_keys`] 转换快捷键，
    /// 观看方发原样的键；老版本不带，自己在观看方对调 ⌘ 和 Ctrl
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard: Option<crate::screen_keys::KeyboardKind>,
    /// 一开始要不要转换快捷键（画面窗口里的开关）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub translate_keys: bool,
    /// 快捷键场景档位（Auto / General / Terminal / Ide / Raw）；不带时按 translate_keys 决定
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_profile: Option<crate::screen_keys::KeyProfile>,
    /// 启用防系统抢键替代映射（Win/⌘+CapsLock、Ctrl+\ 等）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alt_shortcuts: bool,
    /// 会话开始与失焦恢复时双向同步 CapsLock / NumLock / ScrollLock
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lock_sync: bool,
    /// 观看方能放声音（认得 [`crate::screen_audio`] 的 Opus 流）。老版本不带，就不传声音
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audio: bool,
    /// 静止画面自动无损补清晰（None 时默认开启；显式传 Some(false) 时关闭）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub still_crisp: Option<bool>,
    /// 弱网拥堵时自动暂降分辨率保流畅（None 时默认开启；显式传 Some(false) 时关闭）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adaptive_resolution: Option<bool>,
    /// 观看方支持双向麦克风穿透（认得 `ScreenStarted.mic_token` 与 `Msg::ScreenMicAudio`）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mic_audio: bool,
    /// 观看方认得 `HostMsg::PrivilegeBlocked` 与系统服务安装引导（老版本不带时不发送新 HostMsg）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub privilege_hints: bool,
    /// 可选：会话启动即创建匹配观看端比例与 DPI 的专属虚拟显示器
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vdd_match: Option<crate::vdd::VddMatchRequest>,
    /// 观看方能用 WebRTC 收视频（[`crate::screen_rtc`]）。`open_screen` 自己填，调用方不用管
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub webrtc: bool,
}

impl ScreenOpen {
    pub fn still_crisp_enabled(&self) -> bool {
        self.still_crisp.unwrap_or(true)
    }

    pub fn adaptive_resolution_enabled(&self) -> bool {
        self.adaptive_resolution.unwrap_or(true)
    }
}

/// 视频编码格式。H.265 同样画质码率省三到五成，同样码率更清楚；H.264 哪儿都能用，兜底
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    #[default]
    H264,
    H265,
}

/// 被连方同意以后回的第一条消息
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenStarted {
    pub displays: Vec<DisplayInfo>,
    pub display: String,
    /// 能不能操作：对方只给看、或者本机没给辅助功能权限时为假
    pub control: bool,
    /// 不能操作的原因
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_note: Option<String>,
    /// 剪贴板互通：观看方要了、能操作、被连方也读写得了剪贴板时为真。
    /// 为假时观看方不发剪贴板消息（老版本的被连方认不得，会断开）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clipboard: bool,
    /// 剪贴板内容流（[`crate::screen_clip::ClipStreamReq`]）里带上，被连方按它找到这一路画面
    #[serde(default, skip_serializing_if = "is_zero")]
    pub clip_token: u64,
    /// 能操作、被连方也认得 [`InputEvent`] 里后加的几种（送文字、锁定鼠标）。为假时观看方不发这几种
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input_v2: bool,
    /// 被连方在转换快捷键（观看方带了键盘习惯、能操作）：观看方发原样的键，开关用 [`ViewerMsg::TranslateKeys`]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub translate_keys: bool,
    /// 被连方支持动态切换快捷键场景（KeyConfig）和直发系统组合键（SendChord）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub key_config: bool,
    /// 会话开始时被连方的锁定键状态；支持且请求了 lock_sync 时带上
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_keys: Option<LockKeys>,
    /// 被连方能传声音：观看方开一条 [`crate::proto::Msg::ScreenAudio`] 流带上这个号来收。0 是没有声音
    #[serde(default, skip_serializing_if = "is_zero")]
    pub audio_token: u64,
    /// 观看方可以开隐私屏（被连方主人允许、能操作、本机做得到）。为假时观看方不发 [`ViewerMsg::Privacy`]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub privacy: bool,
    /// 观看方可以换屏幕的分辨率（能操作、被连方做得到）：displays 里带着能选的分辨率。为假时不发 [`ViewerMsg::SetMode`]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub display_modes: bool,
    /// 观看方可以建、删虚拟屏（能操作、被连方做得到）。为假时不发 [`ViewerMsg::AddVirtual`]、[`ViewerMsg::RemoveVirtual`]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub virtual_displays: bool,
    /// 被连方认得动态画质开关 [`ViewerMsg::AdaptiveConfig`]（老版本不认得，观看方不得发送）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adaptive_quality: bool,
    /// 观看方手动开麦时携带的反向麦克风流令牌；0 表示不可用（无控制权或未安装虚拟麦克风驱动）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub mic_token: u64,
    /// 被连方是否已检测到可用的虚拟麦克风驱动（即使暂时只看也可告知状态）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mic_driver_ready: bool,
    /// 被连方选定的虚拟麦克风输出设备名
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_device_name: Option<String>,
    /// 被连方支持依观看端视窗比例动态建立/调整专属虚拟屏
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vdd_dynamic_match: bool,
    /// 若本次会话开屏时已建立专属虚拟屏，返回其显示编号
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vdd_matched_display: Option<String>,
    /// 被连方支持远程触发系统服务安装提示
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub service_control: bool,
    /// 初始被控端权限与服务状态
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_privilege: Option<crate::vdd::HostPrivilegeStatus>,
    /// 被连方要用 WebRTC 发视频：观看方发 offer 过来。为假时视频只走这条 QUIC 流
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub webrtc: bool,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

fn default_true() -> bool {
    true
}

fn default_scale_percent() -> u8 {
    100
}

fn is_full_scale(v: &u8) -> bool {
    *v == 0 || *v >= 100
}

/// 观看方发给被连方
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ViewerMsg {
    /// 收到了这一帧（和它之前的所有帧）
    Ack { seq: u64 },
    /// WebRTC 信令（offer、候选）。只有被连方回了 `ScreenStarted.webrtc` 才发
    Rtc { sig: crate::screen_rtc::RtcSignal },
    /// 解码出错或刚重新配置，要一个关键帧
    KeyFrame,
    Switch { display: String },
    SetQuality { quality: Quality },
    Input { ev: InputEvent },
    /// 观看方的剪贴板变了：被连方放进自己的剪贴板，排在后面的粘贴键读到的就是它。
    /// 只在 [`ScreenStarted::clipboard`] 为真时发
    ClipOffer { offer: crate::screen_clip::ClipOffer },
    /// 打开、关掉快捷键转换。只在 [`ScreenStarted::translate_keys`] 为真时发
    TranslateKeys { on: bool },
    /// 动态切换快捷键场景档位和防抢键替代映射
    KeyConfig {
        profile: crate::screen_keys::KeyProfile,
        #[serde(default)]
        alt_shortcuts: bool,
    },
    /// 原样按下再松开一组物理按键（菜单里的系统组合键，绕过 KeyTranslator 直接注入）
    SendChord { codes: Vec<String> },
    /// 请求把被连方的锁定键（CapsLock / NumLock / ScrollLock）对齐到 state
    SyncLockKeys { state: LockKeys },
    /// 打开、关掉隐私屏。只在 [`ScreenStarted::privacy`] 为真时发；被连方回 [`HostMsg::Privacy`]
    Privacy { on: bool },
    /// 把一块屏幕换成这个分辨率。只在 [`ScreenStarted::display_modes`] 为真时发；被连方回 [`HostMsg::Displays`]
    SetMode { display: String, mode: DisplayMode },
    /// 建一块虚拟屏并切过去看。只在 [`ScreenStarted::virtual_displays`] 为真时发；被连方回 [`HostMsg::Displays`]、[`HostMsg::Switched`]
    AddVirtual { mode: DisplayMode },
    /// 删掉一块虚拟屏（正在看它就先切回主屏）。被连方回 [`HostMsg::Displays`]
    RemoveVirtual { display: String },
    /// 动态切换静止补清晰与弱网降分辨率策略；仅在 [`ScreenStarted::adaptive_quality`] 为真时发
    AdaptiveConfig {
        #[serde(default = "default_true")]
        still_crisp: bool,
        #[serde(default = "default_true")]
        adaptive_resolution: bool,
    },
    /// 按观看端视窗几何与 HiDPI 比例动态建立或调整专属虚拟屏；仅在 [`ScreenStarted::vdd_dynamic_match`] 为真时发
    MatchVirtualDisplay { req: crate::vdd::VddMatchRequest },
    /// 关闭动态匹配虚拟屏，优先恢复实体显示器布局并切回主实体屏
    DisableMatchedVirtualDisplay,
    /// 在被控端拉起系统服务一键安装提权引导；仅在 [`ScreenStarted::service_control`] 为真时发
    PromptServiceInstall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    /// 连接走了中继：画面不走中继
    Relay,
    /// 还没确定走哪条路
    Connecting,
}

/// 被连方发给观看方的控制消息
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum HostMsg {
    Paused { reason: PauseReason },
    Resumed,
    /// 换了屏幕
    Switched { display: String },
    /// 屏幕列表变了（换了分辨率、建了或删了虚拟屏）。note 是没办成的原因
    Displays {
        displays: Vec<DisplayInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// 每秒一次：当前码率、实际帧率，和按两边屏幕定的目标帧率（老版本不带）
    Stats {
        bitrate: u32,
        fps: u32,
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        target_fps: u32,
        /// 在用的编码器
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encoder: Option<EncoderInfo>,
        /// 这一秒里每帧从画面到手到编好平均多少微秒，观看方拿它估延迟
        #[serde(default, skip_serializing_if = "is_zero_u32")]
        encode_us: u32,
        /// 弱网动态分辨率缩放比例（100 = 原比例，75 / 55 = 降采样；100 时省略以兼容旧协议）
        #[serde(default = "default_scale_percent", skip_serializing_if = "is_full_scale")]
        scale_percent: u8,
        /// 这一秒视频走的是 WebRTC（假是走 QUIC）
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        webrtc: bool,
        /// WebRTC 经隧道走（直连打不通，经 iroh 连接、多半是中继转发）。老版本不带
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        webrtc_relay: bool,
    },
    /// 指针挪了：相对当前屏幕的 0~1
    Cursor { x: f64, y: f64, visible: bool },
    /// 指针换样子了（箭头、文本光标、手形……）
    CursorShape { shape: CursorShape },
    /// 被连方的剪贴板变了（在画面里复制了东西）
    ClipOffer { offer: crate::screen_clip::ClipOffer },
    /// 被连方这边有程序要粘贴观看方剪贴板里的内容：观看方开一条 Put 流送来
    ClipWant { req: u64, offer: u64, what: crate::screen_clip::ClipWhat },
    /// 被连方的锁定键状态（对齐后或本机按键变化时推回观看方）
    LockKeys { state: LockKeys },
    /// 隐私屏现在盖没盖着。观看方开关以后回，画面暂停时被连方自己撤掉、恢复后盖回去时也发。
    /// note 是没开成或者被撤掉的原因
    Privacy {
        on: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    },
    /// 被连方出现 UIPI 管理员窗口 / UAC / 安全桌面输入拦截变化时推给支持 `privilege_hints` 的观看方
    PrivilegeBlocked { status: crate::vdd::HostPrivilegeStatus },
    /// 出错了，画面结束
    Error { message: String },
}

/// 观看方收到的东西
#[derive(Debug, Clone)]
pub enum ScreenEvent {
    Host(HostMsg),
    Config(VideoConfig),
    Frame { seq: u64, ts_us: u64, key: bool, data: Bytes },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Wire {
    Host { msg: HostMsg },
    Config {
        config: VideoConfig,
        /// 解码配置代号：WebRTC 那条路上的帧带着它，观看方据此等配置先到
        #[serde(default, rename = "gen", skip_serializing_if = "is_zero_u16")]
        cfg_gen: u16,
    },
    /// WebRTC 信令（answer、候选）
    Rtc { sig: crate::screen_rtc::RtcSignal },
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

/// 视频帧在流上的头：1 字节类型 + 4 字节长度 + 8 字节序号 + 8 字节时间戳 + 1 字节标志
const VIDEO_HEADER_LEN: usize = VIDEO_FLAGS_OFFSET + 1;

fn wire_buf(w: &Wire) -> Vec<u8> {
    let body = serde_json::to_vec(w).unwrap_or_default();
    let mut buf = Vec::with_capacity(5 + body.len());
    buf.push(KIND_MSG);
    buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
    buf.extend_from_slice(&body);
    buf
}

/// 被连方发给写任务的东西：控制消息原样写进 QUIC 流；视频帧由写任务决定走 WebRTC 还是 QUIC
enum Out {
    Raw(Vec<u8>),
    Video { buf: Vec<u8>, tag: crate::screen_rtc::FrameTag, codec: VideoCodec },
}

async fn write_raw<W: AsyncWrite + Unpin>(w: &mut W, kind: u8, parts: &[&[u8]]) -> Result<()> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    if len > MAX_SCREEN_FRAME {
        bail!("画面帧太大：{len} 字节");
    }
    let mut buf = Vec::with_capacity(5 + len);
    buf.push(kind);
    buf.extend_from_slice(&(len as u32).to_be_bytes());
    for p in parts {
        buf.extend_from_slice(p);
    }
    w.write_all(&buf).await?;
    Ok(())
}

async fn write_json<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, v: &T) -> Result<()> {
    write_raw(w, KIND_MSG, &[&serde_json::to_vec(v)?]).await
}

async fn read_raw<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 5];
    match r.read_exact(&mut head).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(head[1..].try_into().unwrap()) as usize;
    if len > MAX_SCREEN_FRAME {
        bail!("画面帧太大：{len} 字节");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await.context("画面帧没读完连接就断了")?;
    Ok(Some((head[0], body)))
}

async fn read_viewer_msg<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<ViewerMsg>> {
    loop {
        match read_raw(r).await? {
            Some((KIND_MSG, body)) => match serde_json::from_slice(&body) {
                Ok(msg) => return Ok(Some(msg)),
                // 一帧是完整读完才解析的，解析不了流也还是对齐的：多半是新版观看方发了本机不认识的消息，跳过这条接着看
                Err(e) => {
                    debug!("观看方发来不认识的消息，跳过：{e:#}");
                    continue;
                }
            },
            Some((k, _)) => {
                debug!("观看方发来不认识的控制帧类型 {k}，跳过");
                continue;
            }
            None => return Ok(None),
        }
    }
}

/// 画面能不能走这条路：直连（含本机）总是放行；中继仅按策略在非官服/授权节点上放行
#[cfg(test)]
fn direct(kind: PathKind) -> Result<(), PauseReason> {
    match kind {
        PathKind::Ipv4 | PathKind::Ipv6 | PathKind::Local => Ok(()),
        PathKind::Relay | PathKind::Hop => Err(PauseReason::Relay),
        PathKind::Unknown => Err(PauseReason::Connecting),
    }
}

#[cfg(test)]
fn is_video_keyframe_packet(buf: &[u8]) -> bool {
    buf.first() == Some(&KIND_VIDEO) && buf.get(VIDEO_FLAGS_OFFSET).is_some_and(|f| f & 1 == 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PauseAction {
    NoChange,
    Pause(PauseReason),
    Resume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PauseUpdate {
    action: PauseAction,
    /// 从宽限期（尚未向观看方发 Paused）直接恢复为可用线路：通知主循环清在途帧并补关键帧
    recovered_from_pending: bool,
}

impl PauseUpdate {
    fn no_change() -> Self {
        Self { action: PauseAction::NoChange, recovered_from_pending: false }
    }
}

/// 画面暂停防抖状态机：吸收切路瞬间的短暂 Connecting/Relay 毛刺，避免观看端弹出假「正在找直连线路」遮罩；
/// 宽限期间 `is_holding_video()` 为真以暂停抓屏并配合 writer 守住 0 字节官方中继红线；
/// 已在中继上被策略关闭画面（`!last_was_direct`）以及恢复可用线路一律 0ms 立即生效
#[derive(Debug, Clone)]
struct PauseDebouncer {
    published: Option<PauseReason>,
    pending: Option<(PauseReason, Instant)>,
    last_was_direct: bool,
}

impl PauseDebouncer {
    fn new(now: Instant, initial_eval: std::result::Result<ScreenPathAllowance, PauseReason>) -> Self {
        match initial_eval {
            Ok(allowance) => Self {
                published: None,
                pending: None,
                last_was_direct: matches!(allowance, ScreenPathAllowance::Direct),
            },
            Err(PauseReason::Relay) => Self {
                published: Some(PauseReason::Relay),
                pending: None,
                last_was_direct: false,
            },
            Err(PauseReason::Connecting) => Self {
                published: None,
                pending: Some((PauseReason::Connecting, now + PAUSE_CONNECTING_GRACE)),
                last_was_direct: false,
            },
        }
    }

    fn published(&self) -> Option<PauseReason> {
        self.published
    }

    /// 处于已暂停或宽限期均暂停抓屏拉帧，确保不白编码、不让在途帧假超时、不往不可用路径堆帧
    fn is_holding_video(&self) -> bool {
        self.published.is_some() || self.pending.is_some()
    }

    fn update(&mut self, now: Instant, eval: std::result::Result<ScreenPathAllowance, PauseReason>) -> PauseUpdate {
        match eval {
            Ok(allowance) => {
                self.last_was_direct = matches!(allowance, ScreenPathAllowance::Direct);
                let had_pending = self.pending.take().is_some();
                if self.published.take().is_some() {
                    PauseUpdate { action: PauseAction::Resume, recovered_from_pending: false }
                } else {
                    PauseUpdate { action: PauseAction::NoChange, recovered_from_pending: had_pending }
                }
            }
            Err(PauseReason::Connecting) => match self.published {
                Some(PauseReason::Connecting) => {
                    self.pending = None;
                    PauseUpdate::no_change()
                }
                Some(PauseReason::Relay) => {
                    let deadline = match self.pending {
                        Some((PauseReason::Connecting, dl)) => dl,
                        _ => now + PAUSE_CONNECTING_GRACE,
                    };
                    if now >= deadline {
                        self.published = Some(PauseReason::Connecting);
                        self.pending = None;
                        PauseUpdate { action: PauseAction::Pause(PauseReason::Connecting), recovered_from_pending: false }
                    } else {
                        self.pending = Some((PauseReason::Connecting, deadline));
                        PauseUpdate::no_change()
                    }
                }
                None => {
                    // 若之前已在 Relay/Connecting 宽限期，绝不因二者震荡把截止时刻无限延后
                    let deadline = match self.pending {
                        Some((_, old_dl)) => old_dl.min(now + PAUSE_CONNECTING_GRACE),
                        None => now + PAUSE_CONNECTING_GRACE,
                    };
                    if now >= deadline {
                        self.published = Some(PauseReason::Connecting);
                        self.pending = None;
                        PauseUpdate { action: PauseAction::Pause(PauseReason::Connecting), recovered_from_pending: false }
                    } else {
                        self.pending = Some((PauseReason::Connecting, deadline));
                        PauseUpdate::no_change()
                    }
                }
            },
            Err(PauseReason::Relay) => match self.published {
                Some(PauseReason::Relay) => {
                    self.pending = None;
                    PauseUpdate::no_change()
                }
                Some(PauseReason::Connecting) => {
                    self.published = Some(PauseReason::Relay);
                    self.pending = None;
                    PauseUpdate { action: PauseAction::Pause(PauseReason::Relay), recovered_from_pending: false }
                }
                None if !self.last_was_direct => {
                    self.published = Some(PauseReason::Relay);
                    self.pending = None;
                    PauseUpdate { action: PauseAction::Pause(PauseReason::Relay), recovered_from_pending: false }
                }
                None => {
                    let deadline = match self.pending {
                        Some((_, old_dl)) => old_dl.min(now + PAUSE_DIRECT_TO_RELAY_GRACE),
                        None => now + PAUSE_DIRECT_TO_RELAY_GRACE,
                    };
                    if now >= deadline {
                        self.published = Some(PauseReason::Relay);
                        self.pending = None;
                        PauseUpdate { action: PauseAction::Pause(PauseReason::Relay), recovered_from_pending: false }
                    } else {
                        self.pending = Some((PauseReason::Relay, deadline));
                        PauseUpdate::no_change()
                    }
                }
            },
        }
    }
}

/// 观看方先查一下：官方公共中继或已关闭画面权限的中继就不开；自建/授权中继放行
pub fn check_path_with_policy(info: &path::PathInfo, policy: &ScreenRelayPolicy) -> Result<()> {
    match policy.check(info) {
        Err(PauseReason::Relay) => bail!(
            "relay: 当前连接走的是官方公共中继（或未允许画面的中继），为保护公共带宽远程画面已暂停。可等待直连接通，或在 设置 → 中继 中添加自建/分享中继并开启「允许画面」"
        ),
        _ => Ok(()),
    }
}

/// 兼容旧调用的默认检查（无自定义节点池上下文时）
pub fn check_path(info: &path::PathInfo) -> Result<()> {
    check_path_with_policy(info, &ScreenRelayPolicy::default())
}

// ---------------------------------------------------------------- 被连方

/// 一路画面在被连方的样子，给界面显示“谁在看本机画面”、随时断开
#[derive(Debug, Clone, Serialize)]
pub struct ScreenViewerSummary {
    pub id: u64,
    pub session: u64,
    pub remote: String,
    pub name: String,
    pub control: bool,
    pub since: u64,
}

/// 码率控制：按确认回来的延迟估排队，排队多了降，长时间不堵慢慢往上加。
///
/// 判断堵没堵看一段时间里排队最少的那次确认：真堵的时候队列压在每个包上，连最快的也慢；
/// Wi-Fi 省电、系统调度这类抖动只让一部分确认晚到，最快的那次照样快。
///
/// 一帧本身的传输时间要从延迟里扣掉，按链路能跑多快估（QUIC 的拥塞窗口 / 往返），不能只按编码码率估：
/// 码率压低以后按码率估的传输时间远比实际长，扣多了“最小延迟”就掉到真实往返的一半，
/// 之后每个小帧都像在排队，码率越降越低，最后贴着下限出不来（跨境 80 ms 的线路上实测过）。
/// 最小延迟也不会低于 QUIC 量到的最小往返
/// 高延迟或持续积压时的发帧节奏阶梯（始终不超过屏幕原生目标帧率，干净链路零介入）
const FPS_LADDER: [u32; 5] = [120, 60, 30, 20, 15];

struct RateControl {
    quality: Quality,
    bitrate: u32,
    max: u32,
    relay_cap: Option<u32>,
    min_delay: Duration,
    /// QUIC 量到的最小往返：一帧的确认不可能比这还快
    floor: Duration,
    /// QUIC 当前平滑往返：与 floor 对比可区分「路由器真排队」和「单流丢包重传」
    srtt: Duration,
    /// 链路大概能跑多快（优先取 QUIC 可交付带宽估计，Cubic 回退拥塞窗口 / 往返），比特每秒；还不知道时为 0
    link_bps: u64,
    min_delay_at: Instant,
    last_decrease: Instant,
    last_congested: Instant,
    /// 最近一次发生拥塞/重传退让的时刻（区分于新建或爬坡期重置的 last_congested）
    last_real_congested: Option<Instant>,
    /// 最近一次发生真实排队拥塞（非平 RTT 随机丢包）的时刻，供自适应分辨率控制器判断是否需要缩分
    last_queue_congested: Option<Instant>,
    /// 平 RTT 丢包链路下连续触发超阈值的周期计数（满 3 周期才退让，避开单次重传毛刺）
    flat_rtt_bad_ticks: u8,
    /// 这一段里排队最少的一次，和确认了几次
    best_queue: Option<Duration>,
    samples: usize,
    /// 至少收到过一次观看方帧确认后才允许跨境平 RTT 放宽排队窗口（防止观看方失联/不回确认时持续往外塞帧）
    has_acked: bool,
    /// 屏幕协商目标帧率：高于 60 时码率上限同比放大
    fps: u32,
    /// 当前生效发帧节奏（干净链路等于 fps；高延迟持续积压时阶梯下调以保单帧清晰度、压低队头排队）
    effective_fps: u32,
    pace_bad_ticks: u8,
    pace_good_since: Option<Instant>,
}

impl RateControl {
    fn new(quality: Quality, rtt: Duration) -> Self {
        let now = Instant::now();
        RateControl {
            quality,
            bitrate: quality.start_bitrate(),
            max: quality.max_bitrate(),
            relay_cap: None,
            min_delay: rtt,
            floor: Duration::ZERO,
            srtt: Duration::ZERO,
            link_bps: 0,
            min_delay_at: now,
            last_decrease: now - DECREASE_GAP,
            last_congested: now,
            last_real_congested: None,
            last_queue_congested: None,
            flat_rtt_bad_ticks: 0,
            best_queue: None,
            samples: 0,
            has_acked: false,
            fps: DEFAULT_REFRESH_HZ,
            effective_fps: DEFAULT_REFRESH_HZ,
            pace_bad_ticks: 0,
            pace_good_since: None,
        }
    }

    fn is_congested_recently(&self, now: Instant) -> bool {
        self.last_real_congested.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(3))
    }

    fn is_queue_congested_recently(&self, now: Instant) -> bool {
        self.last_queue_congested.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(3))
    }

    fn effective_max(&self) -> u32 {
        self.relay_cap.map_or(self.max, |cap| self.max.min(cap))
    }

    /// 判断当前是否为「平 RTT 跨境随机丢包」：QUIC 自身延迟平稳且可交付带宽估计有充足裕量
    fn is_flat_rtt_lossy(&self) -> bool {
        !self.floor.is_zero()
            && !self.srtt.is_zero()
            && self.srtt.saturating_sub(self.floor) <= CONGESTED_QUEUE
            && self.link_bps >= (self.bitrate as u64).saturating_mul(3) / 2
    }

    /// 文本可读码率保底：直连场景避免把 1080p/原生画面压进 300 kbps 糊泥；
    /// 中继限速时旁路档位保底，确保 1 Mbps 自定义中继仍能正常拥塞退让与自适应降分
    fn min_bitrate(&self) -> u32 {
        if self.relay_cap.is_some() {
            return MIN_BITRATE.min(self.effective_max());
        }
        let base = if self.is_flat_rtt_lossy() {
            match self.quality {
                Quality::Sharp => 2_000_000,
                Quality::Balanced => 1_200_000,
                Quality::Smooth => MIN_BITRATE,
            }
        } else {
            match self.quality {
                Quality::Sharp => 1_000_000,
                Quality::Balanced => 400_000,
                Quality::Smooth => MIN_BITRATE,
            }
        };
        base.min(self.effective_max())
    }

    fn is_degraded_for_crisp(&self, scale_tier: ScaleTier) -> bool {
        (self.floor >= Duration::from_millis(80) && self.bitrate < self.effective_max() / 4)
            || scale_tier != ScaleTier::Full
    }

    fn set_relay_cap(&mut self, cap: Option<u32>) -> Option<u32> {
        self.relay_cap = cap;
        let clamped = self.bitrate.min(self.effective_max());
        if clamped != self.bitrate {
            self.bitrate = clamped;
            Some(clamped)
        } else {
            None
        }
    }

    /// 码率上限：4:4:4 的颜色多一倍数据，放宽一半，但不超过 80 Mbps（家用宽带的直连一般就这么多）；帧率高于 60 再同比放大
    fn set_max(&mut self, quality: Quality, yuv444: bool) {
        self.quality = quality;
        let base = if yuv444 { (quality.max_bitrate() / 2 * 3).min(80_000_000).max(quality.max_bitrate()) } else { quality.max_bitrate() };
        self.max = scaled_bitrate(base, self.fps);
        self.bitrate = self.bitrate.min(self.effective_max());
    }

    /// 换了帧率（开始抓、换屏、换档以后按新的屏幕算）：码率上限跟着按新帧率放大或缩回
    fn set_fps(&mut self, fps: u32) {
        let base = self.max as u64 * DEFAULT_REFRESH_HZ as u64 / self.fps.max(DEFAULT_REFRESH_HZ) as u64;
        self.fps = fps;
        self.effective_fps = fps.max(1);
        self.pace_bad_ticks = 0;
        self.pace_good_since = None;
        self.max = scaled_bitrate(base as u32, fps);
        self.bitrate = self.bitrate.min(self.effective_max());
    }

    fn set_quality(&mut self, quality: Quality) {
        self.quality = quality;
        self.max = scaled_bitrate(quality.max_bitrate(), self.fps);
        // 切到清晰档马上拉满（仍受中继上限约束）；切到别的档不超过它的上限
        let cap = self.effective_max();
        self.bitrate = if quality == Quality::Sharp { quality.start_bitrate().min(cap) } else { self.bitrate.min(cap) };
    }

    /// QUIC 那边的链路情况：最小往返、当前平滑往返、可交付链路速度
    fn set_link(&mut self, min_rtt: Duration, srtt: Duration, link_bps: u64) {
        self.floor = min_rtt;
        self.srtt = srtt;
        self.link_bps = link_bps;
        self.min_delay = self.min_delay.max(min_rtt);
    }

    /// 随 RTT 缩放的排队窗口上限：
    /// - 常规/真拥堵/尚未收到确认的链路维持 1.5 倍 min_delay（200..=600 ms）；
    /// - 跨境高往返（>= 80ms）随机丢包且 QUIC srtt 平稳、带宽充裕时放宽到 3.5 倍 min_delay（封顶 900 ms），
    ///   吸收 20%~30% 丢包下偶发的 2-RTT 连续丢包重传，避免 `may_send` 卡停抓屏反过来拖慢 QUIC 快速重传
    fn max_queue(&self) -> Duration {
        if self.has_acked && self.floor >= Duration::from_millis(80) && self.is_flat_rtt_lossy() {
            self.min_delay.mul_f64(3.5).clamp(MAX_QUEUE, FLAT_RTT_MAX_QUEUE_CAP)
        } else {
            self.min_delay.mul_f64(1.5).clamp(MAX_QUEUE, MAX_QUEUE_CAP)
        }
    }

    /// 本周期的拥堵排队阈值：若 QUIC 自身 srtt 没有明显膨胀且链路带宽裕量充足（>= 1.5 倍当前码率），
    /// 视频流上 1~2 个 RTT 的确认晚到通常是单流随机丢包重传而非带宽耗尽，放宽阈值避免把码率误杀到下限
    fn congested_threshold(&self) -> Duration {
        if self.is_flat_rtt_lossy() {
            (self.floor.saturating_mul(2) + CONGESTED_QUEUE).clamp(CONGESTED_QUEUE, RETRANSMIT_QUEUE_CAP)
        } else {
            CONGESTED_QUEUE
        }
    }

    /// 一帧被确认了：从发出到确认用了 delay，帧有 bytes 大
    fn on_ack(&mut self, delay: Duration, bytes: usize) {
        // 一帧本身要占的传输时间不算排队：按链路速度估，不知道链路速度时按码率估
        let rate = self.link_bps.max(self.bitrate.max(MIN_BITRATE) as u64);
        let send_time = Duration::from_secs_f64(bytes as f64 * 8.0 / rate as f64);
        let base = delay.saturating_sub(send_time.min(delay / 2));
        // 最小延迟 10 秒内没刷新就慢慢放宽，网络换路以后能跟上
        if base < self.min_delay || self.min_delay_at.elapsed() > Duration::from_secs(10) {
            self.min_delay = if base < self.min_delay { base } else { (self.min_delay + base) / 2 };
            self.min_delay_at = Instant::now();
        }
        self.min_delay = self.min_delay.max(self.floor);
        let queue = base.saturating_sub(self.min_delay);
        self.best_queue = Some(self.best_queue.map_or(queue, |q| q.min(queue)));
        self.samples += 1;
        self.has_acked = true;
    }

    /// 最早没确认的帧发出去这么久了：已经超过最小延迟加上排队上限就别再要新帧
    fn may_send(&self, oldest_age: Option<Duration>) -> bool {
        oldest_age.is_none_or(|age| age < self.min_delay + self.max_queue())
    }

    /// 定时调；返回新码率（有变化时）
    fn tick(&mut self, oldest_age: Option<Duration>) -> Option<u32> {
        let flat_rtt = self.is_flat_rtt_lossy();
        let max_q = self.max_queue();
        let stalled_limit = if flat_rtt {
            self.min_delay + max_q.mul_f64(2.0).min(Duration::from_millis(1500))
        } else {
            self.min_delay + max_q * 2
        };
        let stalled = oldest_age.is_some_and(|age| age > stalled_limit);
        let queue = self.best_queue.take().unwrap_or_default();
        let samples = std::mem::take(&mut self.samples);
        let threshold = self.congested_threshold();
        // 确认太少（屏幕几乎不动）时，要排得更久才算堵
        let congested = if samples >= MIN_SAMPLES { queue > threshold } else { queue > threshold * 3 };
        tracing::trace!(?queue, samples, stalled, flat_rtt, ?oldest_age, min_delay = ?self.min_delay, bitrate = self.bitrate, "码率控制");
        let now = Instant::now();
        if congested || stalled {
            let trigger_backoff = if flat_rtt {
                self.flat_rtt_bad_ticks = self.flat_rtt_bad_ticks.saturating_add(1);
                self.flat_rtt_bad_ticks >= 3
            } else {
                self.flat_rtt_bad_ticks = 0;
                true
            };
            self.last_congested = now;
            if !trigger_backoff {
                return None;
            }
            self.last_real_congested = Some(now);
            if !flat_rtt {
                self.last_queue_congested = Some(now);
            }
            if now - self.last_decrease >= DECREASE_GAP {
                self.last_decrease = now;
                let floor = self.min_bitrate();
                let next = ((self.bitrate as f64) * 0.75) as u32;
                let next = next.max(floor).min(self.bitrate);
                if next != self.bitrate {
                    self.bitrate = next;
                    return Some(next);
                }
            }
            return None;
        }
        self.flat_rtt_bad_ticks = 0;
        let cap = self.effective_max();
        if now - self.last_congested >= INCREASE_AFTER && self.bitrate < cap {
            // 每个周期加 15%，从最低涨到均衡档的最高大概十几秒
            self.bitrate = (((self.bitrate as f64) * 1.15) as u32).min(cap);
            self.last_congested = now - INCREASE_AFTER + Duration::from_millis(500);
            return Some(self.bitrate);
        }
        None
    }

    /// 高延迟/持续积压时阶梯下调发帧节奏（不改屏幕目标 `self.fps`），让单帧分到更多码率并压低 QUIC 队头排队；
    /// 连续 4 秒健康后逐档回升，干净局域网与低延迟链路零介入
    fn update_effective_fps(
        &mut self,
        now: Instant,
        blocked_this_tick: bool,
        inflight_len: usize,
        oldest_age: Option<Duration>,
    ) -> Option<u32> {
        let flat_lossy_with_headroom = self.is_flat_rtt_lossy() && self.bitrate > 2_500_000;
        let under_pressure = if flat_lossy_with_headroom {
            // 带宽充裕、仅因跨境随机丢包产生单流重传尾延迟时，主动降帧率既损失流畅度，
            // 又会拉长 QUIC 3 包快速重传触发间隔；仅在确实触发 may_send 阻塞时才退让
            blocked_this_tick
        } else {
            blocked_this_tick
                || (self.floor >= Duration::from_millis(80)
                    && inflight_len >= 6
                    && oldest_age.is_some_and(|a| a > self.min_delay + Duration::from_millis(120)))
                || (self.is_congested_recently(now) && self.bitrate <= 2_500_000)
        };
        if under_pressure {
            self.pace_good_since = None;
            self.pace_bad_ticks = self.pace_bad_ticks.saturating_add(1);
            if self.pace_bad_ticks >= 4 {
                self.pace_bad_ticks = 0;
                if let Some(&next) = FPS_LADDER.iter().find(|&&step| step < self.effective_fps) {
                    self.effective_fps = next;
                    return Some(next);
                }
            }
            return None;
        }
        self.pace_bad_ticks = 0;
        let target = self.fps.max(1);
        let healthy = !self.is_congested_recently(now)
            && (flat_lossy_with_headroom
                || inflight_len <= 3
                || oldest_age.is_none_or(|a| a <= self.min_delay + CONGESTED_QUEUE));
        if self.effective_fps < target && healthy {
            let since = *self.pace_good_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= Duration::from_secs(4) {
                self.pace_good_since = None;
                let next = FPS_LADDER
                    .iter()
                    .rev()
                    .copied()
                    .find(|&step| step > self.effective_fps && step < target)
                    .unwrap_or(target);
                if next != self.effective_fps {
                    self.effective_fps = next;
                    return Some(next);
                }
            }
        } else {
            self.pace_good_since = None;
        }
        None
    }
}

/// 静止补清晰：画面与键鼠输入静止 400ms 后触发一次高画质关键帧
const STILL_CRISP_IDLE: Duration = Duration::from_millis(400);
/// 两次补清晰之间至少隔 2 秒，避免高画质帧频繁冲击带宽
const STILL_CRISP_COOLDOWN: Duration = Duration::from_secs(2);
/// 弱网/跨境限速态下将补清晰冷却拉长到 5 秒，避免反复轰大关键帧
const STILL_CRISP_DEGRADED_COOLDOWN: Duration = Duration::from_secs(5);
/// 拥塞或在途积压时将补清晰推迟 250ms（同步推进 next_deadline，杜绝 select 忙等）
const STILL_CRISP_DEFER: Duration = Duration::from_millis(250);
/// 刚补完清晰后，小于此字节数的极小 P 帧（如光标闪烁）不重新触发下一轮补清晰
const STILL_CRISP_REARM_MIN_BYTES: usize = 2048;

/// 控制画面静止后的高画质关键帧补刷（默认开启，可热开关）
#[derive(Debug, Clone)]
struct StillCrispController {
    enabled: bool,
    idle_since: Option<Instant>,
    needs_crisp: bool,
    last_triggered: Option<Instant>,
    crisp_in_flight: bool,
    defer_until: Option<Instant>,
    post_crisp_quiet: bool,
}

impl StillCrispController {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            idle_since: None,
            needs_crisp: false,
            last_triggered: None,
            crisp_in_flight: false,
            defer_until: None,
            post_crisp_quiet: false,
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.reset();
        }
    }

    fn reset(&mut self) {
        self.idle_since = None;
        self.needs_crisp = false;
        self.crisp_in_flight = false;
        self.defer_until = None;
        self.post_crisp_quiet = false;
    }

    /// 收到新的远控键鼠输入时解除刚补完清晰的静默期，并推迟静止补刷新计时
    fn on_input(&mut self, now: Instant) {
        self.post_crisp_quiet = false;
        if self.enabled && self.needs_crisp && !self.crisp_in_flight {
            self.idle_since = Some(now);
        }
    }

    /// 每发出一帧后更新静止等待状态：只有非高码率帧/降分辨率帧才需要静止补清晰，且收到目标关键帧后立即收手
    fn on_frame_sent(&mut self, now: Instant, key: bool, bitrate: u32, quality: Quality, scale_percent: u8, frame_bytes: usize) {
        if !self.enabled {
            return;
        }
        if key && self.crisp_in_flight {
            self.crisp_in_flight = false;
            self.needs_crisp = false;
            self.idle_since = None;
            self.defer_until = None;
            self.post_crisp_quiet = true;
            return;
        }
        if self.post_crisp_quiet && !key && frame_bytes < STILL_CRISP_REARM_MIN_BYTES {
            return;
        }
        if !key && frame_bytes >= STILL_CRISP_REARM_MIN_BYTES {
            self.post_crisp_quiet = false;
        }
        let compressed = !key || scale_percent < 100 || bitrate < quality.max_bitrate() / 2;
        if key && !compressed {
            self.needs_crisp = false;
            self.idle_since = None;
            self.defer_until = None;
            return;
        }
        if scale_percent < 100 || bitrate <= 20_000_000 {
            self.needs_crisp = true;
            if !self.crisp_in_flight {
                self.idle_since = Some(now);
            }
        } else if self.needs_crisp && !self.crisp_in_flight {
            self.idle_since = Some(now);
        }
    }

    fn next_deadline(&self, paused: bool, degraded: bool) -> Option<Instant> {
        if paused || !self.enabled || !self.needs_crisp || self.crisp_in_flight {
            return None;
        }
        let cooldown = if degraded { STILL_CRISP_DEGRADED_COOLDOWN } else { STILL_CRISP_COOLDOWN };
        let mut dl = self.idle_since? + STILL_CRISP_IDLE;
        if let Some(t) = self.last_triggered {
            dl = dl.max(t + cooldown);
        }
        if let Some(d) = self.defer_until {
            dl = dl.max(d);
        }
        Some(dl)
    }

    fn poll(
        &mut self,
        now: Instant,
        paused: bool,
        bitrate: u32,
        effective_max: u32,
        congested_or_backlogged: bool,
        degraded: bool,
    ) -> Option<u32> {
        let deadline = self.next_deadline(paused, degraded)?;
        if now < deadline {
            return None;
        }
        if congested_or_backlogged {
            self.defer_until = Some(now + STILL_CRISP_DEFER);
            return None;
        }
        self.defer_until = None;
        self.crisp_in_flight = true;
        self.needs_crisp = false;
        self.idle_since = None;
        self.last_triggered = Some(now);
        if degraded {
            Some(bitrate.saturating_mul(3).clamp(3_000_000, effective_max).max(bitrate))
        } else {
            Some(bitrate.max(effective_max))
        }
    }
}

/// 弱网动态分辨率档位（按原目标长边百分比缩放）
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ScaleTier {
    Half55 = 55,
    Reduced75 = 75,
    Full = 100,
}

impl ScaleTier {
    fn percent(self) -> u8 {
        self as u8
    }

    fn step_down(self) -> Option<Self> {
        match self {
            ScaleTier::Full => Some(ScaleTier::Reduced75),
            ScaleTier::Reduced75 => Some(ScaleTier::Half55),
            ScaleTier::Half55 => None,
        }
    }

    fn step_up(self) -> Option<Self> {
        match self {
            ScaleTier::Full => None,
            ScaleTier::Reduced75 => Some(ScaleTier::Full),
            ScaleTier::Half55 => Some(ScaleTier::Reduced75),
        }
    }
}

const ADAPTIVE_MIN_LONG_EDGE: u32 = 640;
const ADAPTIVE_DOWN_CONGESTED_FOR: Duration = Duration::from_secs(8);
const ADAPTIVE_UP_HEALTHY_FOR: Duration = Duration::from_secs(6);
const ADAPTIVE_STEP_COOLDOWN: Duration = Duration::from_secs(6);

/// 弱网自适应分辨率控制器：持续低码率拥塞时按 100% -> 75% -> 55% 阶梯降长边，带宽稳定恢复后按滞回窗口自动回升
#[derive(Debug, Clone)]
struct AdaptiveScaleController {
    enabled: bool,
    tier: ScaleTier,
    congested_since: Option<Instant>,
    healthy_since: Option<Instant>,
    last_transition: Option<Instant>,
}

impl AdaptiveScaleController {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            tier: ScaleTier::Full,
            congested_since: None,
            healthy_since: None,
            last_transition: None,
        }
    }

    fn tier(&self) -> ScaleTier {
        self.tier
    }

    fn set_enabled(&mut self, enabled: bool, now: Instant) -> Option<ScaleTier> {
        self.enabled = enabled;
        self.congested_since = None;
        self.healthy_since = None;
        if !enabled && self.tier != ScaleTier::Full {
            self.tier = ScaleTier::Full;
            self.last_transition = Some(now);
            return Some(ScaleTier::Full);
        }
        None
    }

    fn reset_to_full(&mut self, now: Instant) {
        self.tier = ScaleTier::Full;
        self.congested_since = None;
        self.healthy_since = None;
        self.last_transition = Some(now);
    }

    /// 计算当前质量档位和分辨率档位下应该传给后端的最大长边（降档时不低于 640px）
    fn effective_long_edge(&self, quality: Quality, codec: VideoCodec, host_long_edge: u32) -> u32 {
        let quality_cap = quality.max_long_edge(codec);
        if self.tier == ScaleTier::Full {
            return quality_cap;
        }
        let base = if host_long_edge > 0 { host_long_edge.min(quality_cap) } else { quality_cap };
        let scaled = ((base as u64 * self.tier.percent() as u64) / 100) as u32;
        let aligned = scaled & !1;
        aligned.clamp(ADAPTIVE_MIN_LONG_EDGE.min(base), quality_cap)
    }

    fn tick(
        &mut self,
        now: Instant,
        quality: Quality,
        bitrate: u32,
        effective_max: u32,
        queue_congested_recently: bool,
        paused: bool,
    ) -> Option<ScaleTier> {
        // 清晰档明确以原生分辨率看小字为目标，永不自动缩小分辨率
        if !self.enabled || paused || quality == Quality::Sharp {
            self.congested_since = None;
            self.healthy_since = None;
            return None;
        }
        if let Some(last) = self.last_transition
            && now.saturating_duration_since(last) < ADAPTIVE_STEP_COOLDOWN
        {
            return None;
        }
        let low_threshold = (effective_max / 16)
            .clamp(500_000, 900_000)
            .min(effective_max.saturating_mul(3) / 4)
            .max(MIN_BITRATE);
        let recover_threshold = (low_threshold.saturating_mul(3) / 2)
            .clamp(900_000, 1_500_000)
            .min(effective_max.saturating_mul(4) / 5)
            .max(low_threshold.saturating_add(100_000))
            .min(effective_max);

        if queue_congested_recently && bitrate <= low_threshold {
            self.healthy_since = None;
            let since = *self.congested_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= ADAPTIVE_DOWN_CONGESTED_FOR
                && let Some(next) = self.tier.step_down()
            {
                self.tier = next;
                self.congested_since = None;
                self.last_transition = Some(now);
                return Some(next);
            }
            return None;
        }
        self.congested_since = None;

        if self.tier != ScaleTier::Full && !queue_congested_recently && bitrate >= recover_threshold {
            let since = *self.healthy_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= ADAPTIVE_UP_HEALTHY_FOR
                && let Some(next) = self.tier.step_up()
            {
                self.tier = next;
                self.healthy_since = None;
                self.last_transition = Some(now);
                return Some(next);
            }
        } else {
            self.healthy_since = None;
        }
        None
    }
}

/// 选中那条路的最小往返、当前平滑往返，以及可交付链路速度（Brutal/BBR3 优先取真实带宽估计，Cubic 回退窗口/往返）
fn link_info(conn: &iroh::endpoint::Connection) -> Option<(Duration, Duration, u64)> {
    let paths = conn.paths();
    let p = path::active(paths.iter())?;
    let srtt = p.rtt();
    if srtt.is_zero() {
        return None;
    }
    let controller = conn.congestion_state(p.id())?;
    let bw_est = controller.metrics().bandwidth_estimate;
    let window = controller.window();
    let min_rtt = crate::quic::min_rtt(controller)?;
    let cwnd_bps = (window as f64 * 8.0 / srtt.as_secs_f64()) as u64;
    let link_bps = bw_est.unwrap_or(cwnd_bps);
    Some((min_rtt, srtt, link_bps))
}

struct Inflight {
    seq: u64,
    sent: Instant,
    bytes: usize,
}

/// 被连方的诊断日志隔多久记一行
const HOST_DIAG_EVERY: Duration = Duration::from_secs(5);

/// 被连方的诊断：每 5 秒记一行线路、丢包、拥塞窗口和确认延迟，和观看方记的停顿对着看，
/// 判断卡顿是丢包重传、路径切换还是码率控制造成的
struct HostDiag {
    since: Instant,
    /// 上一次记录时选中路径的累计计数
    sent: u64,
    lost: u64,
    lost_bytes: u64,
    congestion: u64,
    remote: Option<String>,
    frames: u32,
    keys: u32,
    bytes: usize,
    max_frame: usize,
    max_ack: Duration,
    max_oldest: Duration,
    /// 想要新帧但因为排队太久没要的次数（按 250 毫秒一次的检查算）
    blocked: u32,
    /// 上一次记录时抓屏的累计计数
    capture: Option<CaptureStats>,
}

impl HostDiag {
    fn new(conn: &iroh::endpoint::Connection) -> Self {
        let mut d = HostDiag {
            since: Instant::now(),
            sent: 0,
            lost: 0,
            lost_bytes: 0,
            congestion: 0,
            remote: None,
            frames: 0,
            keys: 0,
            bytes: 0,
            max_frame: 0,
            max_ack: Duration::ZERO,
            max_oldest: Duration::ZERO,
            blocked: 0,
            capture: None,
        };
        if let Some(p) = path::active(conn.paths().iter()) {
            let s = p.stats();
            (d.sent, d.lost, d.lost_bytes, d.congestion) = (s.sent_packets, s.lost_packets, s.lost_bytes, s.congestion_events);
        }
        d.remote = path::current(conn).remote;
        d
    }

    fn frame(&mut self, key: bool, bytes: usize) {
        self.frames += 1;
        self.keys += u32::from(key);
        self.bytes += bytes;
        self.max_frame = self.max_frame.max(bytes);
    }

    fn log(&mut self, conn: &iroh::endpoint::Connection, bitrate: u32, inflight: usize, capture: Option<CaptureStats>) {
        // 抓屏这一段：屏幕出了多少、编了多少、跳过多少、平均和最慢处理多久
        let cap = capture.map(|now| {
            let prev = self.capture.unwrap_or_default();
            let encoded = now.encoded_frames.saturating_sub(prev.encoded_frames);
            let busy = now.busy_us.saturating_sub(prev.busy_us);
            format!(
                "屏幕出 {} 帧、编 {encoded} 帧、跳过 {}，处理平均 {:.1} ms、最慢 {:.1} ms",
                now.source_frames.saturating_sub(prev.source_frames),
                now.skipped_frames.saturating_sub(prev.skipped_frames),
                if encoded > 0 { busy as f64 / encoded as f64 / 1000.0 } else { 0.0 },
                now.max_us as f64 / 1000.0,
            )
        });
        self.capture = capture;
        let secs = self.since.elapsed().as_secs_f64().max(0.001);
        let info = path::current(conn);
        let selected = path::active(conn.paths().iter()).map(|p| p.stats());
        let (sent, lost, lost_bytes, congestion, cwnd, mtu, bw) = selected
            .as_ref()
            .map(|s| (s.sent_packets, s.lost_packets, s.lost_bytes, s.congestion_events, s.cwnd, s.current_mtu, s.bandwidth_estimate))
            .unwrap_or_default();
        if info.remote != self.remote {
            // 换了路：计数是按路算的，从新路的累计值重新起算
            info!(from = ?self.remote, to = ?info.remote, kind = ?info.kind, "远程画面诊断：线路切换");
            self.remote = info.remote.clone();
            (self.sent, self.lost, self.lost_bytes, self.congestion) = (sent, lost, lost_bytes, congestion);
        }
        let d_sent = sent.saturating_sub(self.sent);
        let d_lost = lost.saturating_sub(self.lost);
        info!(
            线路 = ?info.kind,
            延时 = ?info.rtt_ms,
            发包 = d_sent,
            丢包 = d_lost,
            丢包率 = format!("{:.2}%", if d_sent > 0 { d_lost as f64 * 100.0 / d_sent as f64 } else { 0.0 }),
            丢字节 = lost_bytes.saturating_sub(self.lost_bytes),
            拥塞事件 = congestion.saturating_sub(self.congestion),
            拥塞窗口 = format!("{}KB", cwnd / 1024),
            mtu,
            带宽估计 = bw.map(|b| format!("{:.2}Mbps", b as f64 / 1e6)),
            发帧率 = format!("{:.0}", self.frames as f64 / secs),
            发码率 = format!("{:.2}Mbps", self.bytes as f64 * 8.0 / secs / 1e6),
            目标码率 = format!("{:.2}Mbps", bitrate as f64 / 1e6),
            关键帧 = self.keys,
            最大帧 = format!("{}KB", self.max_frame / 1024),
            最慢确认 = format!("{}ms", self.max_ack.as_millis()),
            最久未确认 = format!("{}ms", self.max_oldest.as_millis()),
            在途帧 = inflight,
            排队没要帧 = self.blocked,
            抓屏 = cap.as_deref().unwrap_or("-"),
            "远程画面诊断"
        );
        (self.sent, self.lost, self.lost_bytes, self.congestion) = (sent, lost, lost_bytes, congestion);
        self.since = Instant::now();
        self.frames = 0;
        self.keys = 0;
        self.bytes = 0;
        self.max_frame = 0;
        self.max_ack = Duration::ZERO;
        self.max_oldest = Duration::ZERO;
        self.blocked = 0;
    }
}

/// 抓屏任务：主循环要一帧就给它发个信号，它取一帧编码好送回来。
/// 单独跑是因为编码时不能被打断（打断了丢的是编码好的帧，后面的帧就解不出来了）
fn spawn_capture(capture: Arc<dyn ScreenCapture>, frames: mpsc::Sender<Result<EncodedFrame>>) -> (mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (demand_tx, mut demand_rx) = mpsc::channel::<()>(1);
    let task = tokio::spawn(async move {
        while demand_rx.recv().await.is_some() {
            let frame = capture.next_frame().await;
            let failed = frame.is_err();
            if frames.send(frame).await.is_err() || failed {
                break;
            }
        }
    });
    (demand_tx, task)
}

/// 观看方要的编码格式和颜色
#[derive(Debug, Clone, Copy)]
struct Format {
    codec: VideoCodec,
    full_range: bool,
    wide_gamut: bool,
    yuv444: bool,
    /// 观看方屏幕的刷新率，0 是不知道
    viewer_hz: u32,
}

struct Running {
    capture: Arc<dyn ScreenCapture>,
    demand: mpsc::Sender<()>,
    task: tokio::task::JoinHandle<()>,
    frames: mpsc::Receiver<Result<EncodedFrame>>,
    /// 已经要了一帧，还没拿到
    waiting: bool,
    /// 按多少帧抓
    fps: u32,
}

/// 抓屏启动后持续 0 帧触发一次自动唤醒+重连的阈值
const ZERO_FRAME_RETRY_AFTER: Duration = Duration::from_secs(5);
/// 自动唤醒+重建抓屏后仍持续 0 帧，判定为采集异常并推送故障提示的阈值
const ZERO_FRAME_FAIL_AFTER: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZeroFrameAction {
    None,
    RecoverAndRestart,
    ReportFailure,
}

#[derive(Debug, Clone)]
struct ZeroFrameWatchdog {
    started_at: Instant,
    retry_after: Duration,
    fail_after: Duration,
    healthy: bool,
    retried: bool,
    failed: bool,
}

impl ZeroFrameWatchdog {
    fn with_timeouts(now: Instant, retry_after: Duration, fail_after: Duration) -> Self {
        Self {
            started_at: now,
            retry_after,
            fail_after,
            healthy: false,
            retried: false,
            failed: false,
        }
    }

    fn reset(&mut self, now: Instant) {
        self.started_at = now;
        self.healthy = false;
        self.retried = false;
        self.failed = false;
    }

    fn on_frame_received(&mut self) {
        self.healthy = true;
    }

    fn poll(&mut self, now: Instant, paused: bool, source_frames: u64) -> ZeroFrameAction {
        if self.healthy || self.failed {
            return ZeroFrameAction::None;
        }
        if source_frames > 0 {
            self.healthy = true;
            return ZeroFrameAction::None;
        }
        if paused {
            self.started_at = now;
            return ZeroFrameAction::None;
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        if !self.retried {
            if elapsed >= self.retry_after {
                self.retried = true;
                self.started_at = now;
                return ZeroFrameAction::RecoverAndRestart;
            }
        } else if elapsed >= self.fail_after {
            self.failed = true;
            return ZeroFrameAction::ReportFailure;
        }
        ZeroFrameAction::None
    }
}

impl Running {
    /// 开抓屏要等系统回应（最多几秒），放到阻塞线程上，不占异步运行时
    async fn start(backend: &Arc<dyn ScreenBackend>, display: &str, quality: Quality, max_long_edge: u32, bitrate: u32, show_cursor: bool, format: Format) -> Result<Self> {
        let backend = backend.clone();
        let display = display.to_string();
        let (capture, fps) = tokio::task::spawn_blocking(move || {
            // 帧率按这块屏幕现在的刷新率和观看方屏幕的算（换屏、换分辨率后刷新率可能不一样，每次开抓都重新读）
            let host_hz = backend.displays().ok().and_then(|ds| ds.into_iter().find(|d| d.id == display)).map_or(0, |d| d.refresh_hz);
            let fps = quality.fps(host_hz, format.viewer_hz);
            info!(host_hz, viewer_hz = format.viewer_hz, fps, ?quality, max_long_edge, "远程画面帧率");
            let opts = CaptureOptions {
                display,
                max_long_edge,
                fps,
                bitrate,
                show_cursor,
                codec: format.codec,
                full_range: format.full_range,
                wide_gamut: format.wide_gamut,
                // 流畅档是给网差的时候用的，4:4:4 要多花码率，不用
                yuv444: format.yuv444 && quality != Quality::Smooth,
            };
            backend.start(opts).map(|c| (c, fps))
        })
        .await
        .map_err(|e| anyhow!("抓屏线程出错：{e}"))??;
        let (tx, frames) = mpsc::channel(1);
        let (demand, task) = spawn_capture(capture.clone(), tx);
        Ok(Running { capture, demand, task, frames, waiting: false, fps })
    }

    async fn restart(
        &mut self,
        backend: &Arc<dyn ScreenBackend>,
        display: &str,
        quality: Quality,
        max_long_edge: u32,
        rate: &mut RateControl,
        show_cursor: bool,
        format: Format,
    ) -> Result<()> {
        let next = Self::start(backend, display, quality, max_long_edge, rate.bitrate, show_cursor, format).await?;
        let old = std::mem::replace(self, next);
        let _ = tokio::task::spawn_blocking(move || drop(old)).await;
        rate.set_fps(self.fps);
        self.capture.set_expected_fps(rate.effective_fps);
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 盖上或撤掉隐私屏；没盖成返回原因
async fn set_privacy(backend: &Arc<dyn ScreenBackend>, style: &PrivacyStyle, on: bool, guard: &mut Option<Box<dyn std::any::Any + Send>>) -> Option<String> {
    if !on {
        if guard.take().is_some() {
            info!("撤掉隐私屏");
        }
        return None;
    }
    if guard.is_some() {
        return None;
    }
    let (backend, style) = (backend.clone(), style.clone());
    match tokio::task::spawn_blocking(move || backend.start_privacy(&style, true)).await {
        Ok(Ok(g)) => {
            info!("盖上隐私屏");
            *guard = Some(g);
            None
        }
        Ok(Err(e)) => {
            warn!("隐私屏没盖上：{e:#}");
            Some(format!("{e:#}"))
        }
        Err(e) => Some(format!("{e}")),
    }
}

/// 被连方：把画面发给观看方，收它的确认和键鼠事件。返回时画面结束。
/// `control` 为假时键鼠事件一律丢掉。`stop` 被通知就结束（本机的人点了断开）
#[allow(clippy::too_many_arguments)]
/// 发给观看方的屏幕列表：with_modes 时带上每块屏幕能选的分辨率。会阻塞
fn describe(backend: &dyn ScreenBackend, with_modes: bool) -> Result<Vec<DisplayInfo>> {
    let mut list = backend.displays()?;
    if with_modes {
        for d in &mut list {
            (d.modes, d.mode) = backend.display_modes(&d.id);
        }
    }
    Ok(list)
}

/// 在阻塞线程上调后端（换分辨率、建虚拟屏这些要等系统）
async fn blocking<T: Send + 'static>(backend: &Arc<dyn ScreenBackend>, f: impl FnOnce(&dyn ScreenBackend) -> Result<T> + Send + 'static) -> Result<T> {
    let backend = backend.clone();
    tokio::task::spawn_blocking(move || f(backend.as_ref())).await.map_err(|e| anyhow!("{e}"))?
}

#[allow(clippy::too_many_arguments)]
async fn apply_adaptive_scale(
    running: &mut Running,
    backend: &Arc<dyn ScreenBackend>,
    display: &str,
    quality: Quality,
    adaptive_scale: &AdaptiveScaleController,
    host_long_edge: u32,
    current_max_long_edge: &mut u32,
    rate: &mut RateControl,
    show_cursor: bool,
    format: Format,
    last_capture: &mut Option<CaptureStats>,
    inflight: &mut VecDeque<Inflight>,
    still_crisp: &mut StillCrispController,
    need_key: &mut bool,
    last_config: &mut Option<VideoConfig>,
) -> Result<bool> {
    let next_edge = adaptive_scale.effective_long_edge(quality, format.codec, host_long_edge);
    if next_edge == *current_max_long_edge {
        return Ok(false);
    }
    *current_max_long_edge = next_edge;
    let mut restarted = false;
    if !running.capture.set_max_long_edge(next_edge) {
        running.restart(backend, display, quality, next_edge, rate, show_cursor, format).await?;
        *last_capture = None;
        inflight.clear();
        still_crisp.reset();
        restarted = true;
    }
    *need_key = true;
    *last_config = None;
    Ok(restarted)
}

#[allow(clippy::too_many_arguments)]
pub async fn serve<S, R>(
    conn: iroh::endpoint::Connection,
    backend: Arc<dyn ScreenBackend>,
    open: ScreenOpen,
    control: bool,
    control_note: Option<String>,
    privacy: Option<PrivacyStyle>,
    send: S,
    recv: R,
    stop: Arc<Notify>,
    policy: Arc<std::sync::RwLock<ScreenRelayPolicy>>,
) -> Result<()>
where
    S: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send + 'static,
{
    serve_with_watchdog(
        conn,
        backend,
        open,
        control,
        control_note,
        privacy,
        send,
        recv,
        stop,
        policy,
        ZERO_FRAME_RETRY_AFTER,
        ZERO_FRAME_FAIL_AFTER,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn serve_with_watchdog<S, R>(
    conn: iroh::endpoint::Connection,
    backend: Arc<dyn ScreenBackend>,
    open: ScreenOpen,
    control: bool,
    control_note: Option<String>,
    privacy: Option<PrivacyStyle>,
    mut send: S,
    mut recv: R,
    stop: Arc<Notify>,
    policy: Arc<std::sync::RwLock<ScreenRelayPolicy>>,
    zero_frame_retry_after: Duration,
    zero_frame_fail_after: Duration,
) -> Result<()>
where
    S: AsyncWrite + Unpin + Send + 'static,
    R: AsyncRead + Unpin + Send + 'static,
{
    let mut matched_vdd_guard: Option<Box<dyn std::any::Any + Send + Sync>> = None;
    let mut matched_vdd_display: Option<String> = None;
    let mut startup_vdd_note: Option<String> = None;
    if control && let Some(req) = open.vdd_match && backend.dynamic_virtual_display_supported() {
        match blocking(&backend, move |b| b.open_matched_virtual_display(&req)).await {
            Ok((id, guard)) => {
                matched_vdd_display = Some(id);
                matched_vdd_guard = Some(guard);
            }
            Err(e) => {
                warn!("启动时动态匹配虚拟屏失败，回退默认屏幕：{e:#}");
                startup_vdd_note = Some(format!("动态虚拟屏未启用，已使用默认屏幕：{e:#}"));
            }
        }
    }

    let displays = blocking(&backend, |b| b.displays()).await?;
    let mut display = matched_vdd_display
        .as_ref()
        .and_then(|want| displays.iter().find(|d| &d.id == want))
        .or_else(|| open.display.as_ref().and_then(|want| displays.iter().find(|d| &d.id == want)))
        .or_else(|| displays.iter().find(|d| d.primary))
        .or(displays.first())
        .map(|d| d.id.clone())
        .ok_or_else(|| anyhow!("对方电脑现在没有可用的显示器（没接显示器，或者显示器都关了），看不了画面"))?;
    let mut host_long_edge = displays
        .iter()
        .find(|d| d.id == display)
        .map_or(0, |d| d.width.max(d.height));

    let initial_eval = policy.read().unwrap().check(&path::current(&conn));
    let mut current_relay_cap = match initial_eval {
        Ok(ScreenPathAllowance::Relay { max_bitrate_bps }) => Some(max_bitrate_bps),
        _ => None,
    };
    let mut quality = match (open.quality, current_relay_cap) {
        (Quality::Sharp, Some(cap)) if cap <= 4_000_000 => Quality::Smooth,
        (Quality::Sharp, Some(_)) => Quality::Balanced,
        (q, _) => q,
    };

    // 先把抓屏开起来，开不起来就按普通错误回给观看方，让它看到原因
    let rtt = Duration::from_millis(path::current(&conn).rtt_ms.unwrap_or(50));
    let mut rate = RateControl::new(quality, rtt);
    if let Some(cap) = current_relay_cap {
        rate.set_relay_cap(Some(cap));
        let initial_bps = (cap / 2).clamp(MIN_BITRATE, rate.effective_max());
        if rate.bitrate > initial_bps {
            rate.bitrate = initial_bps;
        }
    }
    // 观看方能硬件解码 H.265 就请编码器用 H.265（这台编不了时实现自己退回 H.264）
    let codec = if open.codecs.contains(&VideoCodec::H265) { VideoCodec::H265 } else { VideoCodec::H264 };
    // 观看方认得颜色标记才用全范围、广色域；老观看方一律按视频范围、sRGB 解
    let format = Format {
        codec,
        full_range: open.color_tags,
        wide_gamut: open.color_tags && open.wide_gamut,
        // 4:4:4 只有 H.265 有能用的硬件编码器
        yuv444: open.color_tags && open.chroma444 && codec == VideoCodec::H265,
        viewer_hz: open.refresh_hz,
    };
    // 能单独读指针就不把指针画进画面：观看方用本机的系统指针画，跟手
    let separate_cursor = {
        let (backend, display) = (backend.clone(), display.clone());
        tokio::task::spawn_blocking(move || backend.cursor(&display).is_some()).await.unwrap_or(false)
    };
    // 剪贴板互通只在能操作时开：只给看的人拿不到这边复制的东西。只发会话里新复制的，不把原有的塞给观看方
    let (clip_tx, mut clip_rx) = mpsc::unbounded_channel::<crate::screen_clip::ClipSyncMsg>();
    let clip = match backend.clipboard() {
        Some(platform) if open.clipboard && control => {
            let sync = tokio::task::spawn_blocking(move || crate::screen_clip::ClipSync::new(platform, tokio::runtime::Handle::current(), false)).await?;
            let clip = crate::screen_clip::HostClip::register(conn.clone(), sync, clip_tx.clone());
            clip.spawn_poll();
            Some(clip)
        }
        _ => None,
    };
    drop(clip_tx);
    // 声音：观看方能放、本机能抓才有。观看方另开一条流来收
    let host_audio = (open.audio && backend.audio_supported()).then(|| crate::screen_audio::HostAudio::register(conn.remote_id(), backend.clone()));
    // 双向麦克风：允许操作、观看方支持、被控端已就绪虚拟麦克风驱动才发放令牌
    let mic_driver_ready = blocking(&backend, |b| Ok(b.mic_playback_supported())).await.unwrap_or(false);
    let mic_device_name = if mic_driver_ready {
        blocking(&backend, |b| Ok(b.mic_device_name())).await.ok().flatten()
    } else {
        None
    };
    let host_mic = (control && open.mic_audio && mic_driver_ready)
        .then(|| crate::screen_audio::HostMic::register(conn.remote_id(), backend.clone()));
    let mut still_crisp = StillCrispController::new(open.still_crisp_enabled());
    let mut adaptive_scale = AdaptiveScaleController::new(open.adaptive_resolution_enabled());
    let mut current_max_long_edge = adaptive_scale.effective_long_edge(quality, format.codec, host_long_edge);
    let mut running = match Running::start(&backend, &display, quality, current_max_long_edge, rate.bitrate, !separate_cursor, format).await {
        Ok(r) => Some(r),
        Err(e) => {
            if let Some(guard) = matched_vdd_guard.take() {
                let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
            }
            let _ = crate::proto::write_msg(&mut send, &crate::proto::Msg::Error { message: format!("{e:#}") }).await;
            let _ = send.shutdown().await;
            return Err(e);
        }
    };
    if let Some(r) = running.as_ref() {
        rate.set_fps(r.fps);
        r.capture.set_expected_fps(rate.effective_fps);
    }

    // 能操作时带上能选的分辨率、锁定键、VDD 与权限状态
    let shown = blocking(&backend, move |b| describe(b, control)).await.unwrap_or_else(|_| displays.clone());
    let vdd_dynamic_match = control && blocking(&backend, |b| Ok(b.dynamic_virtual_display_supported())).await.unwrap_or(false);
    let vdd_supported = control && blocking(&backend, |b| Ok(b.virtual_displays_supported())).await.unwrap_or(false);
    let display_modes = control && (shown.iter().any(|d| !d.modes.is_empty()) || vdd_supported || vdd_dynamic_match);
    let initial_locks = if control && open.lock_sync { blocking(&backend, |b| Ok(b.lock_keys())).await.ok().flatten() } else { None };
    let host_privilege = if control && open.privilege_hints {
        blocking(&backend, |b| Ok(b.privilege_status())).await.ok().flatten()
    } else {
        None
    };
    let service_control = control && open.privilege_hints && host_privilege.as_ref().is_some_and(|p| p.can_install_service);
    let initial_profile = open.key_profile.unwrap_or(if open.translate_keys {
        crate::screen_keys::KeyProfile::Auto
    } else {
        crate::screen_keys::KeyProfile::Raw
    });
    // 视频走 WebRTC：观看方支持、本机没关掉才开；开不起来就只走 QUIC
    let (rtc_sig_tx, mut rtc_sig_rx) = mpsc::unbounded_channel::<crate::screen_rtc::RtcSignal>();
    let rtc: Option<Arc<crate::screen_rtc::RtcLink>> = if open.webrtc && crate::screen_rtc::enabled() {
        match crate::screen_rtc::RtcLink::host(rtc_sig_tx, rate.bitrate, Some(conn.clone())).await {
            Ok(link) => Some(Arc::new(link)),
            Err(e) => {
                warn!("开不了 WebRTC，画面只走 QUIC：{e:#}");
                None
            }
        }
    } else {
        drop(rtc_sig_tx);
        None
    };
    // 第一条用普通的控制消息格式回，观看方的 open_stream 按普通消息读
    crate::proto::write_msg(
        &mut send,
        &crate::proto::Msg::ScreenStarted {
            started: ScreenStarted {
                displays: shown.clone(),
                display: display.clone(),
                control,
                control_note,
                clipboard: clip.is_some(),
                clip_token: clip.as_ref().map_or(0, |c| c.token()),
                input_v2: control && backend.input_v2(),
                translate_keys: control && open.keyboard.is_some(),
                key_config: control && open.keyboard.is_some(),
                lock_keys: initial_locks,
                audio_token: host_audio.as_ref().map_or(0, |a| a.token()),
                privacy: privacy.is_some(),
                display_modes,
                virtual_displays: vdd_supported,
                adaptive_quality: true,
                mic_token: host_mic.as_ref().map_or(0, |m| m.token()),
                mic_driver_ready,
                mic_device_name,
                vdd_dynamic_match,
                vdd_matched_display: matched_vdd_display.clone(),
                service_control,
                host_privilege: host_privilege.clone(),
                webrtc: rtc.is_some(),
            },
        },
    )
    .await?;
    // 隐私屏：观看方想不想盖、现在盖没盖着。画面暂停（走了中继）时撤掉，免得本机的人被锁在黑屏外面，对面又看不到
    let privacy = privacy.filter(|_| control);
    let mut privacy_want = false;
    let mut privacy_guard: Option<Box<dyn std::any::Any + Send>> = None;

    // 收：确认和换屏、换画质交给主循环；键鼠事件直接注入，不排在编码后面
    let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<ViewerMsg>();
    let current_display = Arc::new(std::sync::Mutex::new(display.clone()));
    let served_at = Instant::now();
    let last_input_us = Arc::new(AtomicU64::new(0));
    let mut last_seen_input_us = 0u64;
    let inject_failed = Arc::new(AtomicBool::new(false));
    let reader = {
        let backend = backend.clone();
        let reader_rtc = rtc.clone();
        let current_display = current_display.clone();
        let clip = clip.clone();
        let last_input_us = last_input_us.clone();
        let inject_failed = inject_failed.clone();
        // 快捷键转换：观看方报了键盘习惯才做，同系统开了替代映射也会处理
        let mut keys = open.keyboard.filter(|_| control).map(|kind| {
            crate::screen_keys::KeyTranslator::with_options(
                kind,
                crate::screen_keys::KeyboardKind::local(),
                initial_profile,
                open.alt_shortcuts,
            )
        });
        tokio::spawn(async move {
            loop {
                match read_viewer_msg(&mut recv).await {
                    // 放进剪贴板以后才读下一条：紧跟着的粘贴键读到的就是新的
                    Ok(Some(ViewerMsg::ClipOffer { offer })) => {
                        let Some(clip) = &clip else { continue };
                        let (sync, fetch) = (clip.sync.clone(), clip.fetcher());
                        match tokio::task::spawn_blocking(move || sync.apply(offer, fetch)).await {
                            Ok(Err(e)) => debug!("放进观看方的剪贴板内容失败：{e:#}"),
                            Err(e) => debug!("放进观看方的剪贴板内容失败：{e}"),
                            Ok(Ok(())) => {}
                        }
                    }
                    Ok(Some(ViewerMsg::Input { mut ev })) => {
                        if !control {
                            continue;
                        }
                        if !matches!(ev, InputEvent::ReleaseAll) {
                            last_input_us.store((served_at.elapsed().as_micros() as u64).saturating_add(1), Ordering::Relaxed);
                        }
                        if let InputEvent::Text { text } = &mut ev
                            && let Some((cut, _)) = text.char_indices().nth(MAX_TEXT_INPUT)
                        {
                            text.truncate(cut);
                        }
                        let display = current_display.lock().unwrap().clone();
                        let events = match keys.as_mut() {
                            Some(keys) => keys.feed_scene(ev, || backend.frontmost_scene()),
                            None => vec![ev],
                        };
                        for ev in &events {
                            if let Err(e) = backend.inject(&display, ev) {
                                inject_failed.store(true, Ordering::Relaxed);
                                debug!("注入键鼠事件失败：{e:#}");
                            }
                        }
                    }
                    Ok(Some(ViewerMsg::Rtc { sig })) => {
                        if let Some(link) = &reader_rtc {
                            link.signal(sig);
                        }
                    }
                    Ok(Some(ViewerMsg::TranslateKeys { on })) => {
                        let Some(keys) = keys.as_mut() else { continue };
                        let display = current_display.lock().unwrap().clone();
                        for ev in keys.set_enabled(on) {
                            let _ = backend.inject(&display, &ev);
                        }
                    }
                    Ok(Some(ViewerMsg::KeyConfig { profile, alt_shortcuts })) => {
                        let Some(keys) = keys.as_mut() else { continue };
                        let display = current_display.lock().unwrap().clone();
                        for ev in keys.set_config(profile, alt_shortcuts) {
                            let _ = backend.inject(&display, &ev);
                        }
                    }
                    Ok(Some(ViewerMsg::SendChord { codes })) => {
                        if !control {
                            continue;
                        }
                        if !codes.is_empty() {
                            last_input_us.store((served_at.elapsed().as_micros() as u64).saturating_add(1), Ordering::Relaxed);
                        }
                        let display = current_display.lock().unwrap().clone();
                        if let Some(keys) = keys.as_mut() {
                            for ev in keys.release_pending() {
                                if let Err(e) = backend.inject(&display, &ev) {
                                    debug!("注入键鼠事件失败：{e:#}");
                                }
                            }
                        }
                        let limited: Vec<&str> = codes.iter().take(8).map(|s| s.as_str()).collect();
                        for code in &limited {
                            if let Err(e) = backend.inject(&display, &InputEvent::Key { code: (*code).to_string(), down: true }) {
                                inject_failed.store(true, Ordering::Relaxed);
                                debug!("注入组合键按下失败：{e:#}");
                            }
                        }
                        for code in limited.iter().rev() {
                            if let Err(e) = backend.inject(&display, &InputEvent::Key { code: (*code).to_string(), down: false }) {
                                inject_failed.store(true, Ordering::Relaxed);
                                debug!("注入组合键松开失败：{e:#}");
                            }
                        }
                    }
                    Ok(Some(msg)) => {
                        if msg_tx.send(msg).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    // 一帧是完整读完才解析的，解析不了流也还是对齐的：多半是新版观看方发了本机不认识的消息，跳过这条接着看
                    Err(e) if e.downcast_ref::<serde_json::Error>().is_some() => {
                        debug!("观看方发来不认识的消息，跳过：{e:#}");
                    }
                    Err(e) => {
                        debug!("读观看方消息失败：{e:#}");
                        break;
                    }
                }
            }
            // 观看方走了：把按着的键松开
            if control {
                let display = current_display.lock().unwrap().clone();
                let _ = backend.inject(&display, &InputEvent::ReleaseAll);
            }
        })
    };

    // 发：单独的任务，写满时只卡它自己
    // 写之前再看一眼线路：任何不可用状态（含 Relay 与 Connecting）均丢弃视频帧，绝不往 QUIC 不可撤回缓冲塞视频；
    // 一旦丢过视频帧，writer 本地在放行下一帧关键帧前持续跳过后续 P 帧并通知主循环补关键帧，防止参考链撕裂
    let (out_tx, mut out_rx) = mpsc::channel::<Out>(4);
    let writer_conn = conn.clone();
    let writer_policy = policy.clone();
    let writer_paused = Arc::new(AtomicBool::new(false));
    let writer_dropped_video = Arc::new(AtomicBool::new(false));
    let writer_paused_flag = writer_paused.clone();
    let writer_dropped_flag = writer_dropped_video.clone();
    let writer_rtc = rtc.clone();
    let writer = tokio::spawn(async move {
        let mut wait_key = false;
        // 上一帧走的是不是 WebRTC：换路时要从关键帧重新开始
        let mut last_via_rtc = false;
        while let Some(out) = out_rx.recv().await {
            let buf = match out {
                Out::Raw(buf) => buf,
                Out::Video { buf, tag, codec } => {
                    let blocked = writer_paused_flag.load(Ordering::Acquire)
                        || writer_policy.read().unwrap().check(&path::current(&writer_conn)).is_err();
                    if blocked {
                        wait_key = true;
                        writer_dropped_flag.store(true, Ordering::Release);
                        continue;
                    }
                    let via_rtc = writer_rtc.as_ref().is_some_and(|r| r.state.connected());
                    if via_rtc != last_via_rtc {
                        last_via_rtc = via_rtc;
                        // WebRTC 断了回到 QUIC：路上的帧多半丢了，从关键帧重新开始。
                        // 刚接通改走 WebRTC 不用：观看方按帧序号合并两条路，真乱了序它自己要关键帧
                        if !via_rtc && !tag.key {
                            wait_key = true;
                            writer_dropped_flag.store(true, Ordering::Release);
                            continue;
                        }
                    }
                    if wait_key {
                        if !tag.key {
                            continue;
                        }
                        wait_key = false;
                    }
                    if via_rtc && let Some(link) = &writer_rtc {
                        let data = &buf[VIDEO_HEADER_LEN..];
                        if crate::screen_rtc::is_length_prefixed(data) {
                            link.send_frame(tag, codec, data);
                            continue;
                        }
                        // 编码器吐的不是“长度 + NAL”，拆不成 RTP 包：这次画面不用 WebRTC
                        warn!("画面帧格式不对，WebRTC 拆不了包，改走 QUIC");
                        link.state.kill();
                        last_via_rtc = false;
                        if !tag.key {
                            wait_key = true;
                            writer_dropped_flag.store(true, Ordering::Release);
                            continue;
                        }
                    }
                    buf
                }
            };
            if send.write_all(&buf).await.is_err() {
                return;
            }
        }
        let _ = send.shutdown().await;
    });
    // WebRTC 信令（answer、候选）借这条流发给观看方。
    // 这个任务拿着发送口，WebRTC 又拿着它的信令口：结束时要先把它停掉，不然互相拖着谁都不退
    let rtc_sig_task = if rtc.is_some() {
        let out_tx = out_tx.clone();
        Some(tokio::spawn(async move {
            while let Some(sig) = rtc_sig_rx.recv().await {
                if out_tx.send(Out::Raw(wire_buf(&Wire::Rtc { sig }))).await.is_err() {
                    break;
                }
            }
        }))
    } else {
        None
    };
    // 指针：单独一个线程每 16 毫秒读一次（macOS 读指针样子要碰 AppKit，可能会阻塞一下），有变化才报
    let (cursor_tx, mut cursor_rx) = mpsc::channel::<CursorInfo>(4);
    if separate_cursor {
        let backend = backend.clone();
        let current_display = current_display.clone();
        std::thread::Builder::new()
            .name("p2pcli-cursor".into())
            .spawn(move || {
                let mut last: Option<(i64, i64, bool, u64)> = None;
                while !cursor_tx.is_closed() {
                    let display = current_display.lock().unwrap().clone();
                    if let Some(c) = backend.cursor(&display) {
                        // 位置按万分之一比较，抖一点点不报
                        let key = ((c.x * 10000.0) as i64, (c.y * 10000.0) as i64, c.visible, c.shape.as_ref().map_or(0, |s| s.id));
                        if last != Some(key) {
                            last = Some(key);
                            if cursor_tx.blocking_send(c).is_err() {
                                break;
                            }
                        }
                    }
                    std::thread::sleep(CURSOR_POLL);
                }
            })?;
    } else {
        drop(cursor_tx);
    }
    let mut last_shape: Option<u64> = None;
    let mut inflight: VecDeque<Inflight> = VecDeque::new();
    let mut seq: u64 = 0;
    let mut paused: Option<PauseReason> = None;
    let mut need_key = true;
    let mut last_config: Option<VideoConfig> = None;
    // 解码配置代号：每发一次解码配置加一（WebRTC 帧带着它）
    let mut cfg_gen: u16 = 0;
    // 视频现在走不走 WebRTC：换路时清掉在途帧、从关键帧开始
    let mut rtc_route = false;
    let mut last_desired: u32 = 0;
    let mut frames_this_second = 0u32;
    let mut last_stats = Instant::now();
    // 上一秒读到的抓屏计数，和两次诊断日志之间最慢的一帧
    let mut last_capture: Option<CaptureStats> = None;
    let mut slowest_us = 0u64;
    let mut diag = HostDiag::new(&conn);
    let mut last_locks: Option<LockKeys> = initial_locks;
    let mut lock_ticks: u32 = 0;
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let encode = |kind: u8, parts: &[&[u8]]| -> Vec<u8> {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        let mut buf = Vec::with_capacity(5 + len);
        buf.push(kind);
        buf.extend_from_slice(&(len as u32).to_be_bytes());
        for p in parts {
            buf.extend_from_slice(p);
        }
        buf
    };
    let json = |w: &Wire| Out::Raw(wire_buf(w));

    // 抓屏启动耗时后重读一次最新线路，同步修正中继码率上限并初始化暂停防抖状态机
    let post_start_eval = policy.read().unwrap().check(&path::current(&conn));
    let post_relay_cap = match post_start_eval {
        Ok(ScreenPathAllowance::Relay { max_bitrate_bps }) => Some(max_bitrate_bps),
        _ => None,
    };
    if post_relay_cap != current_relay_cap {
        current_relay_cap = post_relay_cap;
        if let Some(b) = rate.set_relay_cap(post_relay_cap)
            && let Some(r) = running.as_ref()
        {
            debug!(bitrate = b, ?post_relay_cap, "启动后按最新线路上限调整画面码率");
            r.capture.set_bitrate(b);
        }
    }
    let mut debouncer = PauseDebouncer::new(Instant::now(), post_start_eval);
    if let Some(reason) = debouncer.published() {
        paused = Some(reason);
        writer_paused.store(true, Ordering::Release);
        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Paused { reason } })).await;
    }
    if let Some(note) = startup_vdd_note {
        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Displays { displays: shown, note: Some(note) } })).await;
    }
    // 声音（上下行）跟着画面暂停、恢复
    let set_audio_paused = |p: bool| {
        if let Some(a) = &host_audio {
            a.set_paused(p);
        }
        if let Some(m) = &host_mic {
            m.set_paused(p);
        }
    };
    set_audio_paused(paused.is_some());
    let mut last_priv_alert: Option<(bool, bool, Option<String>)> = host_privilege
        .as_ref()
        .filter(|p| p.uipi_blocked || p.secure_desktop)
        .map(|p| (p.uipi_blocked, p.secure_desktop, p.blocked_process.clone()));
    let mut last_priv_check = Instant::now();
    let mut next_demand_at: Option<Instant> = None;
    let mut zero_frame = ZeroFrameWatchdog::with_timeouts(Instant::now(), zero_frame_retry_after, zero_frame_fail_after);
    let mut last_zero_frame_diag: Option<String> = None;

    let result: Result<()> = loop {
        // 若 writer 在两次 250ms tick 之间因瞬时路径切换丢过视频帧，立刻补关键帧并清理在途队列
        if writer_dropped_video.swap(false, Ordering::AcqRel) {
            need_key = true;
            inflight.clear();
        }
        // WebRTC 接通、断开：视频换路。断了回 QUIC 时路上的帧都丢了，清掉在途帧、从关键帧重新开始
        if let Some(link) = &rtc {
            let now_rtc = link.state.connected();
            if now_rtc != rtc_route {
                rtc_route = now_rtc;
                info!(webrtc = now_rtc, "远程画面换路：{}", if now_rtc { "视频改走 WebRTC" } else { "视频走 QUIC" });
                if !now_rtc {
                    need_key = true;
                    inflight.clear();
                }
            }
            if link.state.take_keyframe_request() {
                need_key = true;
            }
        }
        let holding_video = debouncer.is_holding_video();
        // 能发就要下一帧（单次采样 loop_now，保证就绪判断与 pace_sleep 定时一致，无 250ms 空转缝隙）
        let loop_now = Instant::now();
        let oldest = inflight.front().map(|f| f.sent.elapsed());
        if let Some(r) = running.as_mut() {
            if rate.effective_fps >= r.fps {
                next_demand_at = None;
            }
            let pace_ready = next_demand_at.is_none_or(|t| loop_now >= t);
            if !holding_video && !r.waiting && rate.may_send(oldest) && pace_ready {
                if need_key {
                    r.capture.request_keyframe();
                    need_key = false;
                }
                if r.demand.try_send(()).is_ok() {
                    r.waiting = true;
                    if rate.effective_fps < r.fps {
                        next_demand_at = Some(loop_now + Duration::from_secs_f64(1.0 / rate.effective_fps.max(1) as f64));
                    }
                }
            }
        }
        let cur_input = last_input_us.load(Ordering::Relaxed);
        if cur_input != last_seen_input_us {
            last_seen_input_us = cur_input;
            still_crisp.on_input(loop_now);
        }
        let pace_wait_until = running
            .as_ref()
            .filter(|r| !holding_video && !r.waiting && rate.may_send(oldest) && rate.effective_fps < r.fps)
            .and_then(|_| next_demand_at.filter(|&dl| dl > loop_now));
        let pace_sleep = async {
            match pace_wait_until {
                Some(dl) => tokio::time::sleep_until(tokio::time::Instant::from_std(dl)).await,
                None => std::future::pending::<()>().await,
            }
        };
        let crisp_degraded = rate.is_degraded_for_crisp(adaptive_scale.tier());
        let crisp_sleep = async {
            match still_crisp.next_deadline(holding_video, crisp_degraded) {
                Some(dl) => tokio::time::sleep_until(tokio::time::Instant::from_std(dl)).await,
                None => std::future::pending::<()>().await,
            }
        };
        let next_frame = async {
            match running.as_mut() {
                Some(r) => r.frames.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = pace_sleep => {}
            _ = crisp_sleep => {
                let now = Instant::now();
                let cur_input = last_input_us.load(Ordering::Relaxed);
                if cur_input != last_seen_input_us {
                    last_seen_input_us = cur_input;
                    still_crisp.on_input(now);
                }
                let oldest_now = inflight.front().map(|f| f.sent.elapsed());
                let backlogged = rate.is_congested_recently(now) || inflight.len() > 2 || !rate.may_send(oldest_now);
                let degraded = rate.is_degraded_for_crisp(adaptive_scale.tier());
                if let Some(boost) = still_crisp.poll(now, debouncer.is_holding_video(), rate.bitrate, rate.effective_max(), backlogged, degraded)
                    && let Some(r) = running.as_ref()
                {
                    debug!(boost, degraded, "画面静止补清晰关键帧");
                    r.capture.request_crisp_frame(boost);
                }
            }
            frame = next_frame => {
                let Some(r) = running.as_mut() else { continue };
                r.waiting = false;
                let frame = match frame {
                    Some(Ok(f)) => f,
                    Some(Err(e)) => break Err(e.context("抓屏或编码失败")),
                    None => break Err(anyhow!("抓屏停止了")),
                };
                zero_frame.on_frame_received();
                if writer_dropped_video.swap(false, Ordering::AcqRel) {
                    need_key = true;
                    inflight.clear();
                }
                if debouncer.is_holding_video() || (need_key && !frame.key) {
                    // 暂停/宽限期间或等待关键帧恢复时，非关键帧直接丢弃，恢复时从关键帧起播
                    need_key = true;
                    continue;
                }
                let config = frame.config.map(|mut c| {
                    let color = r.capture.color();
                    c.full_range = color.full_range;
                    c.primaries = color.primaries;
                    c.chroma444 = color.chroma444;
                    c
                });
                if let Some(config) = &config {
                    // 4:4:4 要编三倍的像素（Cb、Cr 平面很平滑，好压），码率上限放宽一半
                    rate.set_max(quality, config.chroma444);
                }
                if let Some(config) = &config
                    && last_config.as_ref() != Some(config)
                {
                    last_config = Some(config.clone());
                    cfg_gen = (cfg_gen + 1) & 0x7FFF;
                    if cfg_gen == 0 {
                        cfg_gen = 1;
                    }
                    if out_tx.send(json(&Wire::Config { config: config.clone(), cfg_gen })).await.is_err() { break Ok(()); }
                }
                if last_config.is_none() {
                    // 还没有解码配置，这帧没法解，要关键帧
                    need_key = true;
                    continue;
                }
                seq += 1;
                let head_seq = seq.to_be_bytes();
                let ts = frame.ts_us.to_be_bytes();
                let flags = [u8::from(frame.key)];
                let buf = encode(KIND_VIDEO, &[&head_seq, &ts, &flags, &frame.data]);
                let bytes = buf.len();
                let tag = crate::screen_rtc::FrameTag { seq, ts_us: frame.ts_us, key: frame.key, cfg_gen, len: 0 };
                let codec = last_config.as_ref().map_or(format.codec, |c| {
                    if c.codec.starts_with("hvc1") || c.codec.starts_with("hev1") { VideoCodec::H265 } else { VideoCodec::H264 }
                });
                if out_tx.send(Out::Video { buf, tag, codec }).await.is_err() { break Ok(()); }
                diag.frame(frame.key, bytes);
                inflight.push_back(Inflight { seq, sent: Instant::now(), bytes });
                frames_this_second += 1;
                let now = Instant::now();
                let cur_input = last_input_us.load(Ordering::Relaxed);
                if cur_input != last_seen_input_us {
                    last_seen_input_us = cur_input;
                    still_crisp.on_input(now);
                }
                still_crisp.on_frame_sent(now, frame.key, rate.bitrate, quality, adaptive_scale.tier().percent(), bytes);
            }
            msg = msg_rx.recv() => match msg {
                Some(ViewerMsg::Ack { seq: acked }) => {
                    while let Some(front) = inflight.front() {
                        if front.seq > acked { break; }
                        let f = inflight.pop_front().unwrap();
                        let delay = f.sent.elapsed();
                        diag.max_ack = diag.max_ack.max(delay);
                        rate.on_ack(delay, f.bytes);
                    }
                }
                // 观看方解码出错或刚重建解码器：关键帧前面带上解码配置，让它重新配一遍
                // 读消息的任务已经交给 WebRTC 了，到不了这里
                Some(ViewerMsg::Rtc { .. }) => {}
                Some(ViewerMsg::KeyFrame) => {
                    need_key = true;
                    last_config = None;
                }
                Some(ViewerMsg::Switch { display: want }) => {
                    if want == display { continue; }
                    let Some(target) = blocking(&backend, |b| b.displays()).await.ok().and_then(|ds| ds.into_iter().find(|d| d.id == want)) else {
                        // 没有这块屏幕（可能刚拔掉）：告诉观看方还在看原来那块
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Switched { display: display.clone() } })).await;
                        continue;
                    };
                    let mut released_matched = false;
                    if matched_vdd_display.as_deref() != Some(want.as_str()) && matched_vdd_guard.is_some() {
                        if let Some(old) = running.take() {
                            let _ = tokio::task::spawn_blocking(move || drop(old)).await;
                        }
                        matched_vdd_display = None;
                        if let Some(guard) = matched_vdd_guard.take() {
                            let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
                        }
                        released_matched = true;
                    }
                    host_long_edge = target.width.max(target.height);
                    adaptive_scale.reset_to_full(Instant::now());
                    current_max_long_edge = adaptive_scale.effective_long_edge(quality, format.codec, host_long_edge);
                    if let Some(r) = running.as_mut() {
                        if let Err(e) = r.restart(&backend, &want, quality, current_max_long_edge, &mut rate, !separate_cursor, format).await {
                            break Err(e);
                        }
                    } else {
                        let next = match Running::start(&backend, &want, quality, current_max_long_edge, rate.bitrate, !separate_cursor, format).await {
                            Ok(r) => r,
                            Err(e) => break Err(e),
                        };
                        rate.set_fps(next.fps);
                        next.capture.set_expected_fps(rate.effective_fps);
                        running = Some(next);
                    }
                    zero_frame.reset(Instant::now());
                    last_capture = None;
                    display = want;
                    *current_display.lock().unwrap() = display.clone();
                    inflight.clear();
                    still_crisp.reset();
                    need_key = true;
                    last_config = None;
                    if released_matched {
                        let displays = blocking(&backend, |b| describe(b, true)).await.unwrap_or_default();
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Displays { displays, note: None } })).await;
                    }
                    let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Switched { display: display.clone() } })).await;
                }
                Some(ViewerMsg::SetQuality { quality: q }) => {
                    if q == quality { continue; }
                    quality = q;
                    rate.set_quality(q);
                    adaptive_scale.reset_to_full(Instant::now());
                    current_max_long_edge = adaptive_scale.effective_long_edge(quality, format.codec, host_long_edge);
                    if let Some(r) = running.as_mut() {
                        if let Err(e) = r.restart(&backend, &display, quality, current_max_long_edge, &mut rate, !separate_cursor, format).await {
                            break Err(e);
                        }
                        zero_frame.reset(Instant::now());
                    }
                    last_capture = None;
                    inflight.clear();
                    still_crisp.reset();
                    need_key = true;
                    last_config = None;
                }
                Some(ViewerMsg::Privacy { on }) => {
                    let Some(style) = &privacy else { continue };
                    privacy_want = on;
                    let note = if on && paused.is_some() {
                        Some("画面暂停着，恢复后再盖上隐私屏".to_string())
                    } else {
                        set_privacy(&backend, style, on, &mut privacy_guard).await
                    };
                    let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Privacy { on: privacy_guard.is_some(), note } })).await;
                }
                Some(ViewerMsg::SetMode { display: which, mode }) => {
                    if !control { continue; }
                    let target = which.clone();
                    let note = blocking(&backend, move |b| b.set_display_mode(&target, &mode)).await.err().map(|e| format!("{e:#}"));
                    let displays = blocking(&backend, |b| describe(b, true)).await.unwrap_or_default();
                    if note.is_none() && which == display {
                        host_long_edge = displays.iter().find(|d| d.id == display).map_or(host_long_edge, |d| d.width.max(d.height));
                        current_max_long_edge = adaptive_scale.effective_long_edge(quality, format.codec, host_long_edge);
                        // 尺寸变了：重新开抓屏，观看方按新的解码配置解
                        if let Some(r) = running.as_mut() {
                            if let Err(e) = r.restart(&backend, &display, quality, current_max_long_edge, &mut rate, !separate_cursor, format).await {
                                break Err(e);
                            }
                            zero_frame.reset(Instant::now());
                        }
                        last_capture = None;
                        inflight.clear();
                        still_crisp.reset();
                        need_key = true;
                        last_config = None;
                    }
                    let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Displays { displays, note } })).await;
                }
                Some(ViewerMsg::AddVirtual { mode }) => {
                    if !control { continue; }
                    let mut switched = false;
                    let next_host_edge = mode.width.max(mode.height);
                    let mut next_adaptive = adaptive_scale.clone();
                    next_adaptive.reset_to_full(Instant::now());
                    let next_edge = next_adaptive.effective_long_edge(quality, format.codec, next_host_edge);
                    let note = match blocking(&backend, move |b| b.add_virtual_display(&mode)).await {
                        Err(e) => Some(format!("{e:#}")),
                        // 建好就切过去看；抓不了它就还看原来的
                        Ok(id) => {
                            let res = match running.as_mut() {
                                Some(r) => r.restart(&backend, &id, quality, next_edge, &mut rate, !separate_cursor, format).await,
                                None => match Running::start(&backend, &id, quality, next_edge, rate.bitrate, !separate_cursor, format).await {
                                    Ok(r) => {
                                        rate.set_fps(r.fps);
                                        r.capture.set_expected_fps(rate.effective_fps);
                                        running = Some(r);
                                        zero_frame.reset(Instant::now());
                                        Ok(())
                                    }
                                    Err(e) => Err(e),
                                },
                            };
                            match res {
                                Err(e) => Some(format!("虚拟屏建好了，但抓不了它的画面：{e:#}")),
                                Ok(()) => {
                                    zero_frame.reset(Instant::now());
                                    host_long_edge = next_host_edge;
                                    adaptive_scale = next_adaptive;
                                    current_max_long_edge = next_edge;
                                    last_capture = None;
                                    inflight.clear();
                                    still_crisp.reset();
                                    need_key = true;
                                    last_config = None;
                                    display = id;
                                    *current_display.lock().unwrap() = display.clone();
                                    switched = true;
                                    None
                                }
                            }
                        }
                    };
                    let displays = blocking(&backend, |b| describe(b, true)).await.unwrap_or_default();
                    let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Displays { displays, note } })).await;
                    if switched {
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Switched { display: display.clone() } })).await;
                    }
                }
                Some(ViewerMsg::RemoveVirtual { display: which }) => {
                    if !control { continue; }
                    let mut switched = false;
                    let mut note = None;
                    if which == display {
                        // 正在看它：先切到主屏（没有就随便一块真屏幕）
                        let all = blocking(&backend, |b| b.displays()).await.unwrap_or_default();
                        let others: Vec<&DisplayInfo> = all.iter().filter(|d| d.id != which).collect();
                        let fallback = others
                            .iter()
                            .find(|d| d.primary && !d.is_virtual)
                            .or_else(|| others.iter().find(|d| !d.is_virtual))
                            .or_else(|| others.first())
                            .cloned();
                        match fallback {
                            None => note = Some("这是现在唯一的屏幕，删掉就没有画面了".to_string()),
                            Some(to) => {
                                let to_edge = to.width.max(to.height);
                                let mut next_adaptive = adaptive_scale.clone();
                                next_adaptive.reset_to_full(Instant::now());
                                let next_max_edge = next_adaptive.effective_long_edge(quality, format.codec, to_edge);
                                let res = match running.as_mut() {
                                    Some(r) => r.restart(&backend, &to.id, quality, next_max_edge, &mut rate, !separate_cursor, format).await,
                                    None => match Running::start(&backend, &to.id, quality, next_max_edge, rate.bitrate, !separate_cursor, format).await {
                                        Ok(r) => {
                                            rate.set_fps(r.fps);
                                            r.capture.set_expected_fps(rate.effective_fps);
                                            running = Some(r);
                                            Ok(())
                                        }
                                        Err(e) => Err(e),
                                    },
                                };
                                match res {
                                    Err(e) => note = Some(format!("切不到别的屏幕，先不删：{e:#}")),
                                    Ok(()) => {
                                        zero_frame.reset(Instant::now());
                                        host_long_edge = to_edge;
                                        adaptive_scale = next_adaptive;
                                        current_max_long_edge = next_max_edge;
                                        last_capture = None;
                                        inflight.clear();
                                        still_crisp.reset();
                                        need_key = true;
                                        last_config = None;
                                        display = to.id.clone();
                                        *current_display.lock().unwrap() = display.clone();
                                        switched = true;
                                    }
                                }
                            }
                        }
                    }
                    if note.is_none() {
                        if matched_vdd_display.as_deref() == Some(which.as_str()) && matched_vdd_guard.is_some() {
                            matched_vdd_display = None;
                            if let Some(guard) = matched_vdd_guard.take() {
                                let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
                            }
                        } else {
                            note = blocking(&backend, move |b| b.remove_virtual_display(&which)).await.err().map(|e| format!("{e:#}"));
                        }
                    }
                    let displays = blocking(&backend, |b| describe(b, true)).await.unwrap_or_default();
                    let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Displays { displays, note } })).await;
                    if switched {
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Switched { display: display.clone() } })).await;
                    }
                }
                Some(ViewerMsg::MatchVirtualDisplay { req }) => {
                    if !control || !vdd_dynamic_match { continue; }
                    let planned = crate::vdd::plan_vdd_mode(&req);
                    let mut switched = false;
                    let note = if matched_vdd_guard.is_some() && matched_vdd_display.as_deref() == Some(display.as_str()) {
                        let target = display.clone();
                        match blocking(&backend, move |b| b.resize_matched_virtual_display(&target, &req)).await {
                            Err(e) => Some(format!("{e:#}")),
                            Ok(()) => {
                                let next_edge = planned.width.max(planned.height);
                                adaptive_scale.reset_to_full(Instant::now());
                                host_long_edge = next_edge;
                                current_max_long_edge = adaptive_scale.effective_long_edge(quality, format.codec, host_long_edge);
                                if let Some(r) = running.as_mut() {
                                    if let Err(e) = r.restart(&backend, &display, quality, current_max_long_edge, &mut rate, !separate_cursor, format).await {
                                        break Err(e);
                                    }
                                    zero_frame.reset(Instant::now());
                                }
                                last_capture = None;
                                inflight.clear();
                                still_crisp.reset();
                                need_key = true;
                                last_config = None;
                                None
                            }
                        }
                    } else {
                        if let Some(old) = running.take() {
                            let _ = tokio::task::spawn_blocking(move || drop(old)).await;
                        }
                        matched_vdd_display = None;
                        if let Some(guard) = matched_vdd_guard.take() {
                            let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
                        }
                        match blocking(&backend, move |b| b.open_matched_virtual_display(&req)).await {
                            Err(e) => {
                                if let Ok(r) = Running::start(&backend, &display, quality, current_max_long_edge, rate.bitrate, !separate_cursor, format).await {
                                    rate.set_fps(r.fps);
                                    r.capture.set_expected_fps(rate.effective_fps);
                                    running = Some(r);
                                }
                                Some(format!("{e:#}"))
                            }
                            Ok((id, guard)) => {
                                matched_vdd_guard = Some(guard);
                                matched_vdd_display = Some(id.clone());
                                let next_edge = planned.width.max(planned.height);
                                let mut next_adaptive = adaptive_scale.clone();
                                next_adaptive.reset_to_full(Instant::now());
                                let next_max_edge = next_adaptive.effective_long_edge(quality, format.codec, next_edge);
                                match Running::start(&backend, &id, quality, next_max_edge, rate.bitrate, !separate_cursor, format).await {
                                    Err(e) => {
                                        if let Some(guard) = matched_vdd_guard.take() {
                                            let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
                                        }
                                        matched_vdd_display = None;
                                        if let Ok(r) = Running::start(&backend, &display, quality, current_max_long_edge, rate.bitrate, !separate_cursor, format).await {
                                            rate.set_fps(r.fps);
                                            r.capture.set_expected_fps(rate.effective_fps);
                                            running = Some(r);
                                        }
                                        Some(format!("动态虚拟屏已建立但无法抓屏：{e:#}"))
                                    }
                                    Ok(r) => {
                                        rate.set_fps(r.fps);
                                        r.capture.set_expected_fps(rate.effective_fps);
                                        running = Some(r);
                                        zero_frame.reset(Instant::now());
                                        host_long_edge = next_edge;
                                        adaptive_scale = next_adaptive;
                                        current_max_long_edge = next_max_edge;
                                        last_capture = None;
                                        inflight.clear();
                                        still_crisp.reset();
                                        need_key = true;
                                        last_config = None;
                                        display = id;
                                        *current_display.lock().unwrap() = display.clone();
                                        switched = true;
                                        None
                                    }
                                }
                            }
                        }
                    };
                    let displays = blocking(&backend, |b| describe(b, true)).await.unwrap_or_default();
                    let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Displays { displays, note } })).await;
                    if switched {
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Switched { display: display.clone() } })).await;
                    }
                }
                Some(ViewerMsg::DisableMatchedVirtualDisplay) => {
                    if !control || matched_vdd_guard.is_none() { continue; }
                    let prev_vdd = matched_vdd_display.take();
                    if let Some(old) = running.take() {
                        let _ = tokio::task::spawn_blocking(move || drop(old)).await;
                    }
                    if let Some(guard) = matched_vdd_guard.take() {
                        let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
                    }
                    let displays = blocking(&backend, |b| describe(b, true)).await.unwrap_or_default();
                    let fallback = displays
                        .iter()
                        .find(|d| d.primary && !d.is_virtual && Some(&d.id) != prev_vdd.as_ref())
                        .or_else(|| displays.iter().find(|d| !d.is_virtual && Some(&d.id) != prev_vdd.as_ref()))
                        .or_else(|| displays.first());
                    let mut switched = false;
                    let note = match fallback {
                        None => Some("已移除动态虚拟屏，但未检测到可切换的实体显示器".to_string()),
                        Some(to) => {
                            let to_edge = to.width.max(to.height);
                            let mut next_adaptive = adaptive_scale.clone();
                            next_adaptive.reset_to_full(Instant::now());
                            let next_max_edge = next_adaptive.effective_long_edge(quality, format.codec, to_edge);
                            match Running::start(&backend, &to.id, quality, next_max_edge, rate.bitrate, !separate_cursor, format).await {
                                Err(e) => Some(format!("已恢复实体桌面但抓屏失败：{e:#}")),
                                Ok(r) => {
                                    rate.set_fps(r.fps);
                                    r.capture.set_expected_fps(rate.effective_fps);
                                    running = Some(r);
                                    zero_frame.reset(Instant::now());
                                    host_long_edge = to_edge;
                                    adaptive_scale = next_adaptive;
                                    current_max_long_edge = next_max_edge;
                                    last_capture = None;
                                    inflight.clear();
                                    still_crisp.reset();
                                    need_key = true;
                                    last_config = None;
                                    display = to.id.clone();
                                    *current_display.lock().unwrap() = display.clone();
                                    switched = true;
                                    None
                                }
                            }
                        }
                    };
                    let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Displays { displays, note } })).await;
                    if switched {
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Switched { display: display.clone() } })).await;
                    }
                }
                Some(ViewerMsg::PromptServiceInstall) => {
                    if !control || !service_control { continue; }
                    if let Err(e) = blocking(&backend, |b| b.prompt_service_install()).await {
                        warn!("拉起系统服务安装引导失败：{e:#}");
                    }
                    if open.privilege_hints
                        && let Ok(Some(status)) = blocking(&backend, |b| Ok(b.privilege_status())).await
                    {
                        last_priv_alert = (status.uipi_blocked || status.secure_desktop)
                            .then(|| (status.uipi_blocked, status.secure_desktop, status.blocked_process.clone()));
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::PrivilegeBlocked { status } })).await;
                    }
                }
                Some(ViewerMsg::SyncLockKeys { state: want }) => {
                    if !control {
                        continue;
                    }
                    if let Ok(actual) = blocking(&backend, move |b| b.sync_lock_keys(want)).await {
                        last_locks = Some(actual);
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::LockKeys { state: actual } })).await;
                    }
                }
                Some(ViewerMsg::AdaptiveConfig { still_crisp: sc, adaptive_resolution: ar }) => {
                    still_crisp.set_enabled(sc);
                    if let Some(r) = running.as_mut()
                        && adaptive_scale.set_enabled(ar, Instant::now()).is_some()
                        && let Err(e) = apply_adaptive_scale(
                            r,
                            &backend,
                            &display,
                            quality,
                            &adaptive_scale,
                            host_long_edge,
                            &mut current_max_long_edge,
                            &mut rate,
                            !separate_cursor,
                            format,
                            &mut last_capture,
                            &mut inflight,
                            &mut still_crisp,
                            &mut need_key,
                            &mut last_config,
                        )
                        .await
                    {
                        break Err(e);
                    }
                }
                Some(
                    ViewerMsg::Input { .. }
                    | ViewerMsg::ClipOffer { .. }
                    | ViewerMsg::TranslateKeys { .. }
                    | ViewerMsg::KeyConfig { .. }
                    | ViewerMsg::SendChord { .. },
                ) => {}
                None => break Ok(()),
            },
            _ = tick.tick() => {
                lock_ticks = lock_ticks.wrapping_add(1);
                if open.lock_sync
                    && control
                    && lock_ticks % 2 == 0
                    && let Ok(Some(now_locks)) = blocking(&backend, |b| Ok(b.lock_keys())).await
                    && last_locks != Some(now_locks)
                {
                    last_locks = Some(now_locks);
                    let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::LockKeys { state: now_locks } })).await;
                }
                if open.privilege_hints
                    && control
                    && (inject_failed.swap(false, Ordering::Relaxed) || last_priv_check.elapsed() >= Duration::from_secs(1))
                {
                    last_priv_check = Instant::now();
                    if let Ok(Some(status)) = blocking(&backend, |b| Ok(b.privilege_status())).await {
                        let key = (status.uipi_blocked || status.secure_desktop)
                            .then(|| (status.uipi_blocked, status.secure_desktop, status.blocked_process.clone()));
                        if key != last_priv_alert {
                            last_priv_alert = key;
                            let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::PrivilegeBlocked { status } })).await;
                        }
                    }
                }
                // 路：官方公共中继或禁用画面的中继暂停；直连或自建/授权中继放行并按上限调整码率（短时毛刺由防抖吸收）
                let eval = policy.read().unwrap().check(&path::current(&conn));
                let next_relay_cap = match eval {
                    Ok(ScreenPathAllowance::Relay { max_bitrate_bps }) => Some(max_bitrate_bps),
                    _ => None,
                };
                if next_relay_cap != current_relay_cap {
                    current_relay_cap = next_relay_cap;
                    if let Some(b) = rate.set_relay_cap(next_relay_cap)
                        && let Some(r) = running.as_ref()
                    {
                        debug!(bitrate = b, ?next_relay_cap, "按中继上限调整画面码率");
                        r.capture.set_bitrate(b);
                    }
                }
                let pause_upd = debouncer.update(Instant::now(), eval);
                if pause_upd.recovered_from_pending {
                    debug!("切路宽限期内恢复可用线路，补发关键帧平滑续播");
                    need_key = true;
                    inflight.clear();
                }
                match pause_upd.action {
                    PauseAction::Pause(reason) => {
                        info!(?reason, "远程画面暂停：当前线路不允许画面串流");
                        paused = Some(reason);
                        writer_paused.store(true, Ordering::Release);
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Paused { reason } })).await;
                        set_audio_paused(true);
                        if let Some(style) = privacy.as_ref().filter(|_| privacy_want) {
                            let note = set_privacy(&backend, style, false, &mut privacy_guard).await;
                            let note = note.or_else(|| Some("画面暂停了，先撤掉隐私屏，恢复后自动盖回".to_string()));
                            let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Privacy { on: privacy_guard.is_some(), note } })).await;
                        }
                    }
                    PauseAction::Resume => {
                        info!("远程画面恢复：可用线路已接通");
                        paused = None;
                        writer_paused.store(false, Ordering::Release);
                        need_key = true;
                        inflight.clear();
                        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Resumed })).await;
                        set_audio_paused(false);
                        if let Some(style) = privacy.as_ref().filter(|_| privacy_want) {
                            let note = set_privacy(&backend, style, true, &mut privacy_guard).await;
                            let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Privacy { on: privacy_guard.is_some(), note } })).await;
                        }
                    }
                    PauseAction::NoChange => {}
                }
                // 走 WebRTC 时按 WebRTC 那条路量到的往返和带宽估计算；还没量到就先用 QUIC 的
                let rtc_link = rtc.as_ref().filter(|_| rtc_route).and_then(|l| l.state.link());
                if let Some((min_rtt, srtt, link_bps)) = rtc_link.or_else(|| link_info(&conn)) {
                    rate.set_link(min_rtt, srtt, link_bps);
                }
                if let Some(link) = &rtc
                    && rate.bitrate != last_desired
                {
                    last_desired = rate.bitrate;
                    link.set_desired_bitrate(rate.bitrate);
                }
                let oldest = inflight.front().map(|f| f.sent.elapsed());
                // 走 WebRTC 却好几秒没有确认：这条路可能悄悄断了，这次画面不再用它，回到 QUIC
                if rtc_route
                    && let Some(link) = &rtc
                    && oldest.is_some_and(|age| age > RTC_STALL)
                {
                    warn!("WebRTC 上的画面 {} 秒没有确认，改走 QUIC", RTC_STALL.as_secs());
                    link.state.kill();
                }
                if let Some(age) = oldest {
                    diag.max_oldest = diag.max_oldest.max(age);
                }
                let holding_video_now = debouncer.is_holding_video();
                let blocked_this_tick = !holding_video_now && !rate.may_send(oldest);
                if blocked_this_tick {
                    diag.blocked += 1;
                }
                if diag.since.elapsed() >= HOST_DIAG_EVERY {
                    // 每秒读计数时已经把“最慢的一帧”读走了，这里补回这一段里最慢的
                    let capture = running.as_ref().and_then(|r| r.capture.stats()).map(|mut s| {
                        s.max_us = s.max_us.max(std::mem::take(&mut slowest_us));
                        s
                    });
                    diag.log(&conn, rate.bitrate, inflight.len(), capture);
                }
                if let Some(b) = rate.tick(oldest)
                    && let Some(r) = running.as_ref()
                {
                    debug!(bitrate = b, "远程画面调码率");
                    r.capture.set_bitrate(b);
                }
                let now = Instant::now();
                if !holding_video_now
                    && let Some(efps) = rate.update_effective_fps(now, blocked_this_tick, inflight.len(), oldest)
                    && let Some(r) = running.as_ref()
                {
                    debug!(effective_fps = efps, target_fps = r.fps, inflight = inflight.len(), "远程画面动态调整期望帧率");
                    r.capture.set_expected_fps(efps);
                    if efps >= r.fps {
                        next_demand_at = None;
                    }
                }
                if let Some(r) = running.as_mut()
                    && let Some(new_tier) = adaptive_scale.tick(
                        now,
                        quality,
                        rate.bitrate,
                        rate.effective_max(),
                        rate.is_queue_congested_recently(now),
                        holding_video_now,
                    )
                {
                    info!(percent = new_tier.percent(), bitrate = rate.bitrate, "弱网自适应调整捕获分辨率");
                    match apply_adaptive_scale(
                        r,
                        &backend,
                        &display,
                        quality,
                        &adaptive_scale,
                        host_long_edge,
                        &mut current_max_long_edge,
                        &mut rate,
                        !separate_cursor,
                        format,
                        &mut last_capture,
                        &mut inflight,
                        &mut still_crisp,
                        &mut need_key,
                        &mut last_config,
                    )
                    .await
                    {
                        Ok(restarted) => {
                            if restarted {
                                zero_frame.reset(Instant::now());
                            }
                        }
                        Err(e) => break Err(e),
                    }
                }
                if running.is_some() {
                    let source_frames = running
                        .as_ref()
                        .and_then(|r| r.capture.stats())
                        .map_or(0, |s| s.source_frames);
                    match zero_frame.poll(
                        Instant::now(),
                        paused.is_some() || debouncer.is_holding_video(),
                        source_frames,
                    ) {
                        ZeroFrameAction::None => {}
                        ZeroFrameAction::RecoverAndRestart => {
                            let disp = display.as_str();
                            warn!(
                                display = %disp,
                                "抓屏启动后持续 0 帧，尝试唤醒显示器并重建抓屏会话"
                            );
                            let d = display.clone();
                            let recover_diag = blocking(&backend, move |b| Ok(b.recover_zero_frame_capture(&d)))
                                .await
                                .ok()
                                .flatten();
                            let disp = display.as_str();
                            info!(
                                display = %disp,
                                diag = ?recover_diag,
                                "0 帧自愈唤醒完成，开始重建抓屏"
                            );
                            if let Some(old) = running.take() {
                                let _ = tokio::task::spawn_blocking(move || drop(old)).await;
                            }
                            match Running::start(
                                &backend,
                                &display,
                                quality,
                                current_max_long_edge,
                                rate.bitrate,
                                !separate_cursor,
                                format,
                            )
                            .await
                            {
                                Ok(next) => {
                                    rate.set_fps(next.fps);
                                    next.capture.set_expected_fps(rate.effective_fps);
                                    running = Some(next);
                                    last_capture = None;
                                    inflight.clear();
                                    still_crisp.reset();
                                    need_key = true;
                                    last_config = None;
                                    last_zero_frame_diag = recover_diag;
                                }
                                Err(e) => {
                                    break Err(anyhow!(
                                        "capture_zero_frame: 被控端抓屏持续 0 帧，尝试唤醒并重建抓屏失败：{e:#}"
                                    ));
                                }
                            }
                        }
                        ZeroFrameAction::ReportFailure => {
                            let d = display.clone();
                            let diag = blocking(&backend, move |b| Ok(b.recover_zero_frame_capture(&d)))
                                .await
                                .ok()
                                .flatten()
                                .or(last_zero_frame_diag.take());
                            let disp = display.as_str();
                            error!(
                                display = %disp,
                                diag = ?diag,
                                "抓屏重建后仍持续 0 帧：疑似显示服务或虚拟屏异常，向观看端推送诊断错误"
                            );
                            let detail = diag.map(|d| format!("（诊断：{d}）")).unwrap_or_default();
                            break Err(anyhow!(
                                "capture_zero_frame: 被控端屏幕采集持续 0 帧，自动唤醒并重建一次后仍无画面（macOS ScreenCaptureKit / WindowServer 或虚拟显示器可能处于异常状态，请检查被控端显示器状态或重启显示/虚拟屏服务后重试）{detail}"
                            ));
                        }
                    }
                }
                if last_stats.elapsed() >= Duration::from_secs(1) {
                    let secs = last_stats.elapsed().as_secs_f64();
                    let fps = (frames_this_second as f64 / secs).round() as u32;
                    frames_this_second = 0;
                    last_stats = Instant::now();
                    // 这一秒里平均每帧编了多久：累计数的差
                    let mut encode_us = 0;
                    if let Some(now) = running.as_ref().and_then(|r| r.capture.stats()) {
                        slowest_us = slowest_us.max(now.max_us);
                        if let Some(before) = last_capture
                            && now.encoded_frames > before.encoded_frames
                            && now.busy_us >= before.busy_us
                        {
                            encode_us = ((now.busy_us - before.busy_us) / (now.encoded_frames - before.encoded_frames)).min(u32::MAX as u64) as u32;
                        }
                        last_capture = Some(now);
                    }
                    let msg = HostMsg::Stats {
                        bitrate: rate.bitrate,
                        fps,
                        target_fps: running.as_ref().map_or(DEFAULT_REFRESH_HZ, |r| r.fps),
                        encoder: running.as_ref().and_then(|r| r.capture.encoder()),
                        encode_us,
                        scale_percent: adaptive_scale.tier().percent(),
                        webrtc: rtc_route,
                        webrtc_relay: rtc_route && rtc.as_ref().is_some_and(|l| l.state.via_tunnel()),
                    };
                    let _ = out_tx.try_send(json(&Wire::Host { msg }));
                }
            }
            // 剪贴板：本机新复制的清单、要观看方剪贴板里的内容
            Some(msg) = clip_rx.recv() => {
                if out_tx.send(json(&Wire::Host { msg: msg.into_screen_host_msg() })).await.is_err() { break Ok(()); }
            }
            Some(c) = cursor_rx.recv() => {
                // 暂停时画面整个不发，指针也不发
                if paused.is_some() { continue; }
                if let Some(shape) = &c.shape
                    && last_shape != Some(shape.id)
                {
                    last_shape = Some(shape.id);
                    if out_tx.send(json(&Wire::Host { msg: HostMsg::CursorShape { shape: (**shape).clone() } })).await.is_err() { break Ok(()); }
                }
                // 位置发不出去就丢掉，反正下一次的更新
                let _ = out_tx.try_send(json(&Wire::Host { msg: HostMsg::Cursor { x: c.x, y: c.y, visible: c.visible } }));
            }
            _ = stop.notified() => break Ok(()),
            _ = conn.closed() => break Ok(()),
        }
    };

    if let Err(e) = &result {
        warn!("远程画面出错：{e:#}");
        let _ = out_tx.send(json(&Wire::Host { msg: HostMsg::Error { message: format!("{e:#}") } })).await;
    }
    if let Some(old) = running.take() {
        let _ = tokio::task::spawn_blocking(move || drop(old)).await;
    }
    drop(host_mic);
    if let Some(t) = rtc_sig_task {
        t.abort();
    }
    drop(rtc);
    drop(out_tx);
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
    reader.abort();
    if control {
        let _ = backend.inject(&display, &InputEvent::ReleaseAll);
    }
    if let Some(guard) = privacy_guard.take() {
        let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
    }
    if let Some(guard) = matched_vdd_guard.take() {
        let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
    }
    Ok(())
}

// ---------------------------------------------------------------- 观看方

/// 观看方发消息的一头
pub struct ScreenInput<S> {
    /// 和 WebRTC 信令、观看方自己补的确认共用这条流，一条消息整个写完才放开
    send: Arc<tokio::sync::Mutex<S>>,
}

impl<S: AsyncWrite + Unpin> ScreenInput<S> {
    pub fn new(send: S) -> Self {
        ScreenInput { send: Arc::new(tokio::sync::Mutex::new(send)) }
    }
    pub async fn send(&mut self, msg: &ViewerMsg) -> Result<()> {
        write_json(&mut *self.send.lock().await, msg).await
    }
    pub async fn close(&mut self) {
        let _ = self.send.lock().await.shutdown().await;
    }
}

/// 观看方收画面的一头
pub struct ScreenOutput<R> {
    recv: Option<R>,
    merged: Option<Merged>,
}

/// 从 QUIC 流上读到的一条
enum Incoming {
    Host(HostMsg),
    Config(VideoConfig, u16),
    Rtc(crate::screen_rtc::RtcSignal),
    Frame { seq: u64, ts_us: u64, key: bool, data: Bytes },
}

/// 读一条；不认识的跳过，流结束返回空
async fn read_incoming<R: AsyncRead + Unpin>(recv: &mut R) -> Result<Option<Incoming>> {
    loop {
        let Some((kind, body)) = read_raw(recv).await? else { return Ok(None) };
        match kind {
            KIND_MSG => match serde_json::from_slice::<Wire>(&body) {
                Ok(Wire::Host { msg }) => return Ok(Some(Incoming::Host(msg))),
                Ok(Wire::Config { config, cfg_gen }) => return Ok(Some(Incoming::Config(config, cfg_gen))),
                Ok(Wire::Rtc { sig }) => return Ok(Some(Incoming::Rtc(sig))),
                Err(e) => {
                    debug!("被连方发来不认识的控制消息，跳过：{e:#}");
                    continue;
                }
            },
            KIND_VIDEO => {
                if body.len() < 17 {
                    bail!("画面帧太短");
                }
                let seq = u64::from_be_bytes(body[0..8].try_into().unwrap());
                let ts_us = u64::from_be_bytes(body[8..16].try_into().unwrap());
                let key = body[16] & 1 == 1;
                let data = Bytes::from(body).slice(17..);
                return Ok(Some(Incoming::Frame { seq, ts_us, key, data }));
            }
            k => {
                debug!("收到不认识的画面帧类型 {k}，跳过");
                continue;
            }
        }
    }
}

impl<R: AsyncRead + Unpin> ScreenOutput<R> {
    pub fn new(recv: R) -> Self {
        ScreenOutput { recv: Some(recv), merged: None }
    }

    pub async fn next(&mut self) -> Result<Option<ScreenEvent>> {
        if let Some(m) = self.merged.as_mut() {
            return m.next().await;
        }
        let Some(recv) = self.recv.as_mut() else { return Ok(None) };
        loop {
            match read_incoming(recv).await? {
                None => return Ok(None),
                Some(Incoming::Host(msg)) => return Ok(Some(ScreenEvent::Host(msg))),
                Some(Incoming::Config(config, _)) => return Ok(Some(ScreenEvent::Config(config))),
                Some(Incoming::Rtc(_)) => continue,
                Some(Incoming::Frame { seq, ts_us, key, data }) => return Ok(Some(ScreenEvent::Frame { seq, ts_us, key, data })),
            }
        }
    }
}

impl<R: AsyncRead + Unpin + Send + 'static> ScreenOutput<R> {
    /// 被连方要用 WebRTC 发视频：开本机这头，视频从 WebRTC 和 QUIC 两条路上收，按帧序号合成一路。
    /// 开不起来就只收 QUIC（被连方等不到 offer，过一会儿自己放弃 WebRTC）
    /// `tunnel` 是画面所在的 iroh 连接：直连打不通时 WebRTC 经它走（直连或中继都行）
    pub async fn with_rtc<S: AsyncWrite + Unpin + Send + 'static>(
        recv: R,
        input: &ScreenInput<S>,
        tunnel: Option<iroh::endpoint::Connection>,
    ) -> Self {
        let (frames_tx, frames_rx) = mpsc::channel(crate::screen_rtc::FRAME_QUEUE);
        let (sig_tx, mut sig_rx) = mpsc::unbounded_channel::<crate::screen_rtc::RtcSignal>();
        let link = match crate::screen_rtc::RtcLink::viewer(sig_tx, frames_tx, tunnel).await {
            Ok(l) => l,
            Err(e) => {
                warn!("开不了 WebRTC，画面只走 QUIC：{e:#}");
                return ScreenOutput::new(recv);
            }
        };
        // 观看方自己要发的：信令、替丢掉的帧补确认、要关键帧
        let (msg_tx, mut msg_rx) = mpsc::unbounded_channel::<ViewerMsg>();
        let send = input.send.clone();
        let msg_task = tokio::spawn(async move {
            while let Some(msg) = msg_rx.recv().await {
                if write_json(&mut *send.lock().await, &msg).await.is_err() {
                    break;
                }
            }
        });
        let sig_msg = msg_tx.clone();
        let sig_task = tokio::spawn(async move {
            while let Some(sig) = sig_rx.recv().await {
                if sig_msg.send(ViewerMsg::Rtc { sig }).is_err() {
                    break;
                }
            }
        });
        // QUIC 流单独一个任务读，next() 里两边一起等也不会读断一半
        let (quic_tx, quic_rx) = mpsc::channel::<Result<Incoming>>(8);
        let mut recv = recv;
        let reader = tokio::spawn(async move {
            loop {
                match read_incoming(&mut recv).await {
                    Ok(Some(inc)) => {
                        if quic_tx.send(Ok(inc)).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => return,
                    Err(e) => {
                        let _ = quic_tx.send(Err(e)).await;
                        return;
                    }
                }
            }
        });
        ScreenOutput {
            recv: None,
            merged: Some(Merged {
                quic: quic_rx,
                frames: frames_rx,
                link: Some(link),
                msg: msg_tx,
                tasks: vec![msg_task, sig_task, reader],
                last_seq: 0,
                wait_key: false,
                cfg_gen: 0,
                held: VecDeque::new(),
                last_key_req: None,
            }),
        }
    }
}

/// 收到新解码配置之前先压着的 WebRTC 帧，最多这么多
const MAX_HELD_FRAMES: usize = 120;
/// 丢了帧要关键帧，最少隔这么久要一次
const KEY_REQUEST_GAP: Duration = Duration::from_millis(500);

/// WebRTC 和 QUIC 两条路收到的帧合成一路
struct Merged {
    quic: mpsc::Receiver<Result<Incoming>>,
    frames: mpsc::Receiver<crate::screen_rtc::RtcFrame>,
    link: Option<crate::screen_rtc::RtcLink>,
    msg: mpsc::UnboundedSender<ViewerMsg>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    /// 交出去（或替它确认过）的最后一帧
    last_seq: u64,
    /// 丢过帧，等关键帧
    wait_key: bool,
    /// 收到的最新解码配置代号
    cfg_gen: u16,
    held: VecDeque<crate::screen_rtc::RtcFrame>,
    last_key_req: Option<Instant>,
}

impl Drop for Merged {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// 15 位代号 a 比 b 新
fn gen_newer(a: u16, b: u16) -> bool {
    let d = a.wrapping_sub(b) & 0x7FFF;
    d != 0 && d < 0x4000
}

impl Merged {
    async fn next(&mut self) -> Result<Option<ScreenEvent>> {
        loop {
            if let Some(ev) = self.flush_held() {
                return Ok(Some(ev));
            }
            tokio::select! {
                biased;
                inc = self.quic.recv() => match inc {
                    None => return Ok(None),
                    Some(Err(e)) => return Err(e),
                    Some(Ok(Incoming::Rtc(sig))) => {
                        if let Some(link) = &self.link {
                            link.signal(sig);
                        }
                    }
                    Some(Ok(Incoming::Host(msg))) => return Ok(Some(ScreenEvent::Host(msg))),
                    Some(Ok(Incoming::Config(config, cfg_gen))) => {
                        // 老被连方不带代号（0）：只会走 QUIC，代号用不上
                        if cfg_gen != 0 {
                            self.cfg_gen = cfg_gen;
                        }
                        return Ok(Some(ScreenEvent::Config(config)));
                    }
                    Some(Ok(Incoming::Frame { seq, ts_us, key, data })) => {
                        if let Some(ev) = self.accept(seq, ts_us, key, true, data) {
                            return Ok(Some(ev));
                        }
                    }
                },
                f = self.frames.recv(), if self.link.is_some() => match f {
                    None => self.link = None,
                    Some(f) => {
                        if f.tag.cfg_gen != self.cfg_gen {
                            if gen_newer(f.tag.cfg_gen, self.cfg_gen) && self.held.len() < MAX_HELD_FRAMES {
                                self.held.push_back(f);
                            } else {
                                self.skip(f.tag.seq);
                            }
                            continue;
                        }
                        if let Some(ev) = self.accept_rtc(f) {
                            return Ok(Some(ev));
                        }
                    }
                },
            }
        }
    }

    /// 解码配置到了以后，把压着的帧放出来；比现在的配置还旧的扔掉
    fn flush_held(&mut self) -> Option<ScreenEvent> {
        while let Some(f) = self.held.front() {
            if f.tag.cfg_gen == self.cfg_gen {
                let f = self.held.pop_front().unwrap();
                if let Some(ev) = self.accept_rtc(f) {
                    return Some(ev);
                }
            } else if gen_newer(f.tag.cfg_gen, self.cfg_gen) {
                return None;
            } else {
                let f = self.held.pop_front().unwrap();
                self.skip(f.tag.seq);
            }
        }
        None
    }

    fn accept_rtc(&mut self, f: crate::screen_rtc::RtcFrame) -> Option<ScreenEvent> {
        // WebRTC 收到的是 Annex B，转回和 QUIC 上一样的带长度格式（不带参数集，参数集在解码配置里）
        let data = annexb_to_lengths_any(&f.data);
        self.accept(f.tag.seq, f.tag.ts_us, f.tag.key, f.contiguous, Bytes::from(data))
    }

    fn accept(&mut self, seq: u64, ts_us: u64, key: bool, contiguous: bool, data: Bytes) -> Option<ScreenEvent> {
        if seq <= self.last_seq {
            // 另一条路上已经交过更新的帧：这帧过时了
            return None;
        }
        let gap = seq != self.last_seq + 1 || !contiguous;
        if !key && (self.wait_key || gap) {
            // 中间丢了帧，后面的 P 帧解不了：替它确认，等关键帧
            self.wait_key = true;
            self.skip(seq);
            self.want_key();
            return None;
        }
        self.wait_key = false;
        self.last_seq = seq;
        Some(ScreenEvent::Frame { seq, ts_us, key, data })
    }

    /// 不交给界面的帧也要确认，不然被连方以为还在路上，不再发新帧
    fn skip(&mut self, seq: u64) {
        if seq > self.last_seq {
            self.last_seq = seq;
            let _ = self.msg.send(ViewerMsg::Ack { seq });
        }
    }

    fn want_key(&mut self) {
        if self.last_key_req.is_some_and(|t| t.elapsed() < KEY_REQUEST_GAP) {
            return;
        }
        self.last_key_req = Some(Instant::now());
        debug!("WebRTC 丢了帧，要关键帧");
        let _ = self.msg.send(ViewerMsg::KeyFrame);
    }
}

/// Annex B 转成每个 NAL 带 4 字节长度，原样保留所有 NAL（不挑参数集，H.264、H.265 都适用）
pub(crate) fn annexb_to_lengths_any(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 16);
    for nal in split_annexb(data) {
        if nal.is_empty() {
            continue;
        }
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

// ---------------------------------------------------------------- H.264 小工具（各平台的编码器都用）

/// 从 SPS、PPS 拼出 avcC（AVCDecoderConfigurationRecord）和 WebCodecs 的 codec 字符串
pub fn avcc_config(sps: &[u8], pps: &[u8], width: u32, height: u32) -> Result<VideoConfig> {
    use base64::Engine as _;
    if sps.len() < 4 {
        bail!("SPS 太短");
    }
    let (profile, compat, level) = (sps[1], sps[2], sps[3]);
    let mut rec = vec![1, profile, compat, level, 0xFF, 0xE1];
    rec.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    rec.extend_from_slice(sps);
    rec.push(1);
    rec.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    rec.extend_from_slice(pps);
    // High 及以上的 profile 按规范要带 chroma_format 等字段；4:2:0、8 位
    if matches!(profile, 100 | 110 | 122 | 144) {
        rec.extend_from_slice(&[0xFC | 1, 0xF8, 0xF8, 0]);
    }
    Ok(VideoConfig {
        codec: format!("avc1.{profile:02x}{compat:02x}{level:02x}"),
        width,
        height,
        description: base64::engine::general_purpose::STANDARD.encode(rec),
        full_range: false,
        primaries: Primaries::Bt709,
        chroma444: false,
    })
}

/// [`annexb_to_avcc`] 的结果
#[derive(Debug, Default)]
pub struct Avcc {
    /// 每个 NAL 前面 4 字节长度的帧数据，不含参数集
    pub data: Vec<u8>,
    /// 只有 H.265 有
    pub vps: Option<Vec<u8>>,
    pub sps: Option<Vec<u8>>,
    pub pps: Option<Vec<u8>>,
    /// 含 IDR（H.265 还有 CRA 这类随机访问帧），是关键帧
    pub key: bool,
}

/// Annex B（00 00 00 01 分隔）转成每个 NAL 带 4 字节长度的格式，顺便把参数集挑出来。
/// Windows 的编码器吐 Annex B，WebCodecs 配了 description（avcC、hvcC）就要带长度的
pub fn annexb_to_avcc(data: &[u8]) -> Avcc {
    annexb_to_lengths(data, VideoCodec::H264)
}

pub fn annexb_to_lengths(data: &[u8], codec: VideoCodec) -> Avcc {
    let mut out = Avcc { data: Vec::with_capacity(data.len() + 16), ..Default::default() };
    for nal in split_annexb(data) {
        if nal.is_empty() {
            continue;
        }
        match codec {
            VideoCodec::H264 => match nal[0] & 0x1F {
                7 => { out.sps = Some(nal.to_vec()); continue; }
                8 => { out.pps = Some(nal.to_vec()); continue; }
                // 访问单元分隔符，WebCodecs 不需要
                9 => continue,
                5 => out.key = true,
                _ => {}
            },
            VideoCodec::H265 => match (nal[0] >> 1) & 0x3F {
                32 => { out.vps = Some(nal.to_vec()); continue; }
                33 => { out.sps = Some(nal.to_vec()); continue; }
                34 => { out.pps = Some(nal.to_vec()); continue; }
                35 => continue,
                // BLA、IDR、CRA：解码器能从这里开始解
                16..=21 => out.key = true,
                _ => {}
            },
        }
        out.data.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.data.extend_from_slice(nal);
    }
    out
}

/// 去掉防竞争字节（00 00 03 里的 03），得到 RBSP
fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// 从 VPS、SPS、PPS 拼出 hvcC（HEVCDecoderConfigurationRecord）和 WebCodecs 的 codec 字符串。
/// Windows 的 H.265 编码器只吐原始码流，没有现成的 hvcC。按 8 位 4:2:0 的 Main 写，硬件编码器出的就是这种
pub fn hvcc_config(vps: &[u8], sps: &[u8], pps: &[u8], width: u32, height: u32) -> Result<VideoConfig> {
    // SPS：2 字节 NAL 头，1 字节（VPS 编号、子层数、时域嵌套），后面 12 字节就是 general profile_tier_level，
    // 正好是 hvcC 里第 1~12 字节
    let r = rbsp(sps);
    if r.len() < 15 {
        bail!("H.265 的 SPS 太短");
    }
    let ptl = &r[3..15];
    let mut rec = vec![1u8];
    rec.extend_from_slice(ptl);
    rec.extend_from_slice(&[0xF0, 0x00, 0xFC, 0xFD, 0xF8, 0xF8, 0x00, 0x00, 0x0F, 3]);
    for (kind, nal) in [(32u8, vps), (33, sps), (34, pps)] {
        rec.push(0x80 | kind);
        rec.extend_from_slice(&1u16.to_be_bytes());
        rec.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        rec.extend_from_slice(nal);
    }
    hevc_config(&rec, width, height)
}

/// 已经有 hvcC（macOS 的编码器给现成的），算出 codec 字符串（ISO/IEC 14496-15 附录 E）
pub fn hevc_config(hvcc: &[u8], width: u32, height: u32) -> Result<VideoConfig> {
    use base64::Engine as _;
    if hvcc.len() < 23 {
        bail!("hvcC 太短");
    }
    let space = ["", "A", "B", "C"][(hvcc[1] >> 6) as usize];
    let tier = if hvcc[1] & 0x20 != 0 { 'H' } else { 'L' };
    let profile = hvcc[1] & 0x1F;
    // 兼容标志按位倒过来写成十六进制
    let compat = u32::from_be_bytes(hvcc[2..6].try_into().unwrap()).reverse_bits();
    let level = hvcc[12];
    let mut constraints: Vec<u8> = hvcc[6..12].to_vec();
    while constraints.last() == Some(&0) {
        constraints.pop();
    }
    let mut codec = format!("hvc1.{space}{profile}.{compat:X}.{tier}{level}");
    for c in constraints {
        codec.push_str(&format!(".{c:X}"));
    }
    Ok(VideoConfig { codec, width, height, description: base64::engine::general_purpose::STANDARD.encode(hvcc), full_range: false, primaries: Primaries::Bt709, chroma444: false })
}

fn split_annexb(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::with_capacity(starts.len());
    for (n, &(_, body)) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).map(|&(s, _)| s).unwrap_or(data.len());
        // 4 字节起始码前面多一个 0，属于下一个起始码
        while end > body && data[end - 1] == 0 && n + 1 < starts.len() {
            end -= 1;
        }
        nals.push(&data[body..end]);
    }
    nals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annexb_round_trip() {
        let sps = [0x67, 0x64, 0x00, 0x28, 0xAC];
        let pps = [0x68, 0xEE, 0x3C, 0x80];
        let idr = [0x65, 0x88, 0x84, 0x00, 0x00, 0x03, 0x01];
        let mut data = vec![0, 0, 0, 1, 9, 0x10];
        data.extend_from_slice(&[0, 0, 0, 1]);
        data.extend_from_slice(&sps);
        data.extend_from_slice(&[0, 0, 1]);
        data.extend_from_slice(&pps);
        data.extend_from_slice(&[0, 0, 0, 1]);
        data.extend_from_slice(&idr);
        let Avcc { data: avcc, sps: s, pps: p, key, .. } = annexb_to_avcc(&data);
        assert!(key);
        assert_eq!(s.as_deref(), Some(&sps[..]));
        assert_eq!(p.as_deref(), Some(&pps[..]));
        let mut want = (idr.len() as u32).to_be_bytes().to_vec();
        want.extend_from_slice(&idr);
        assert_eq!(avcc, want);
        let cfg = avcc_config(&sps, &pps, 1920, 1080).unwrap();
        assert_eq!(cfg.codec, "avc1.640028");
    }

    #[test]
    fn hevc_record_and_codec_string() {
        // 硬件编码器常见的 Main、4.1 级、只有逐行标志的参数集
        let vps = [0x40, 0x01, 0x0C, 0x01, 0xFF, 0xFF];
        let mut sps = vec![0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7B];
        sps.extend_from_slice(&[0xA0, 0x03]);
        let pps = [0x44, 0x01, 0xC1, 0x72];
        let cfg = hvcc_config(&vps, &sps, &pps, 1920, 1080).unwrap();
        assert_eq!(cfg.codec, "hvc1.1.6.L123.90");
        // 带长度的转换：参数集挑出来，IDR 算关键帧
        let mut data = Vec::new();
        for nal in [&vps[..], &sps[..], &pps[..], &[0x26, 0x01, 0xAF, 0x05][..], &[0x02, 0x01, 0xD0][..]] {
            data.extend_from_slice(&[0, 0, 0, 1]);
            data.extend_from_slice(nal);
        }
        let out = annexb_to_lengths(&data, VideoCodec::H265);
        assert!(out.key);
        assert_eq!(out.vps.as_deref(), Some(&vps[..]));
        assert_eq!(out.sps.as_deref(), Some(&sps[..]));
        assert_eq!(out.data.len(), 4 + 4 + 4 + 3);
        // 防竞争字节要去掉
        assert_eq!(rbsp(&[0, 0, 3, 1, 0, 0, 3, 0]), vec![0, 0, 1, 0, 0, 0]);
        // 老版本观看方不带格式：默认 H.264
        let open: ScreenOpen = serde_json::from_str(r#"{"quality":"balanced"}"#).unwrap();
        assert!(open.codecs.is_empty());
        let open: ScreenOpen = serde_json::from_str(r#"{"codecs":["h265","h264"]}"#).unwrap();
        assert_eq!(open.codecs, vec![VideoCodec::H265, VideoCodec::H264]);
    }

    /// macOS 硬件编码器给的真实 hvcC：从里面取出参数集，用 Windows 那边拼 hvcC 的办法再拼一次，结果要对得上
    #[test]
    fn hevc_record_matches_videotoolbox() {
        use base64::Engine as _;
        let real = base64::engine::general_purpose::STANDARD
            .decode("AQFgAAAAsAAAAAAAe/AA/P34+AAACwOgAAEAGkABDAP//wFgAAADALAAAAMAAAMAewAAGwJAoQABADBCAQMBYAAAAwCwAAADAAADAHsAAKADwIARB8uIG7kUjLn4T0L6hvVKagIaAgfwgEGiAAEAB0QBwHLwWyQ=")
            .unwrap();
        assert_eq!(hevc_config(&real, 1920, 1080).unwrap().codec, "hvc1.1.6.L123.B0");
        let mut nals = Vec::new();
        let mut i = 23;
        for _ in 0..real[22] {
            let n = u16::from_be_bytes([real[i + 1], real[i + 2]]) as usize;
            i += 3;
            for _ in 0..n {
                let len = u16::from_be_bytes([real[i], real[i + 1]]) as usize;
                nals.push(real[i + 2..i + 2 + len].to_vec());
                i += 2 + len;
            }
        }
        let rebuilt = hvcc_config(&nals[0], &nals[1], &nals[2], 1920, 1080).unwrap();
        assert_eq!(rebuilt.codec, "hvc1.1.6.L123.B0");
        let rebuilt = base64::engine::general_purpose::STANDARD.decode(rebuilt.description).unwrap();
        // profile、tier、level 那 12 字节和三组参数集都要一样
        assert_eq!(rebuilt[1..13], real[1..13]);
        assert_eq!(rebuilt[22..], real[22..]);
    }

    #[test]
    fn only_direct_or_authorized_relays_carry_video() {
        assert!(direct(PathKind::Ipv4).is_ok());
        assert!(direct(PathKind::Ipv6).is_ok());
        assert!(direct(PathKind::Local).is_ok());
        assert_eq!(direct(PathKind::Unknown), Err(PauseReason::Connecting));
        assert_eq!(direct(PathKind::Relay), Err(PauseReason::Relay));
        assert!(check_path(&path::PathInfo { kind: PathKind::Relay, rtt_ms: None, remote: None }).is_err());

        let policy = ScreenRelayPolicy::default();
        assert!(check_path_with_policy(&path::PathInfo {
            kind: PathKind::Relay,
            rtt_ms: Some(40),
            remote: Some("https://aps1-1.relay.n0.iroh.link.".into()),
        }, &policy).is_err());
        assert!(check_path_with_policy(&path::PathInfo {
            kind: PathKind::Relay,
            rtt_ms: Some(25),
            remote: Some("https://self-relay.example.com".into()),
        }, &policy).is_ok());
        assert!(check_path_with_policy(&path::PathInfo {
            kind: PathKind::Hop,
            rtt_ms: Some(30),
            remote: Some("hop:friend".into()),
        }, &policy).is_ok());

        let mut rate = RateControl::new(Quality::Sharp, Duration::from_millis(20));
        assert!(rate.bitrate > 12_000_000);
        assert_eq!(rate.set_relay_cap(Some(8_000_000)), Some(8_000_000));
        assert_eq!(rate.bitrate, 8_000_000);
        rate.last_congested = Instant::now() - INCREASE_AFTER;
        assert!(rate.tick(None).is_none(), "中继码率不应突破中继上限");
        assert_eq!(rate.set_relay_cap(None), None);
        assert_eq!(rate.effective_max(), Quality::Sharp.max_bitrate());
    }

    #[test]
    fn rate_backs_off_when_queue_grows() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(20));
        let start = rate.bitrate;
        rate.on_ack(Duration::from_millis(20), 1000);
        assert!(rate.tick(None).is_none());
        // 这一段里每次确认都排了很久：真的堵了
        for _ in 0..5 {
            rate.on_ack(Duration::from_millis(300), 1000);
        }
        assert!(rate.tick(None).unwrap() < start);
        // 刚降过，不会马上再降
        for _ in 0..5 {
            rate.on_ack(Duration::from_millis(300), 1000);
        }
        assert!(rate.tick(None).is_none());
        // 排队太久就别要新帧
        assert!(!rate.may_send(Some(Duration::from_millis(500))));
        assert!(rate.may_send(Some(Duration::from_millis(30))));
    }

    /// Wi-Fi 省电那种抖动：大部分确认按时到，隔一阵有几个晚到 100 多毫秒，不算堵
    /// 清晰档一开始就是最高码率，中途切过去也马上拉满；真的堵了照样往下降
    #[test]
    fn sharp_starts_at_full_rate() {
        let mut rate = RateControl::new(Quality::Sharp, Duration::from_millis(20));
        assert_eq!(rate.bitrate, Quality::Sharp.max_bitrate());
        let mut rate2 = RateControl::new(Quality::Balanced, Duration::from_millis(20));
        rate2.set_quality(Quality::Sharp);
        assert_eq!(rate2.bitrate, Quality::Sharp.max_bitrate());
        rate2.set_quality(Quality::Smooth);
        assert_eq!(rate2.bitrate, Quality::Smooth.max_bitrate());
        for _ in 0..5 {
            rate.on_ack(Duration::from_millis(400), 1000);
        }
        assert!(rate.tick(None).unwrap() < Quality::Sharp.max_bitrate());
    }

    #[test]
    fn fps_follows_both_screens() {
        // 取两边小的，不封顶
        assert_eq!(Quality::Sharp.fps(144, 144), 144);
        assert_eq!(Quality::Balanced.fps(240, 165), 165);
        assert_eq!(Quality::Balanced.fps(60, 144), 60);
        // 哪边报不出来只看另一边，都报不出来按 60
        assert_eq!(Quality::Sharp.fps(120, 0), 120);
        assert_eq!(Quality::Sharp.fps(0, 144), 144);
        assert_eq!(Quality::Sharp.fps(0, 0), 60);
        // 流畅档固定 30
        assert_eq!(Quality::Smooth.fps(144, 144), 30);
    }

    #[test]
    fn sharp_keeps_native_resolution_with_h265() {
        assert!(Quality::Sharp.max_long_edge(VideoCodec::H265) >= 6016);
        assert_eq!(Quality::Sharp.max_long_edge(VideoCodec::H264), 3840);
        assert_eq!(Quality::Balanced.max_long_edge(VideoCodec::H265), 1920);
    }

    #[test]
    fn bitrate_cap_scales_with_fps() {
        assert_eq!(scaled_bitrate(16_000_000, 30), 16_000_000);
        assert_eq!(scaled_bitrate(16_000_000, 60), 16_000_000);
        assert_eq!(scaled_bitrate(16_000_000, 144), 38_400_000);
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(20));
        rate.set_fps(120);
        assert_eq!(rate.max, 32_000_000);
        rate.set_max(Quality::Balanced, false);
        assert_eq!(rate.max, 32_000_000);
        // 换回 60 帧缩回去，码率跟着不超过上限
        rate.bitrate = rate.max;
        rate.set_fps(60);
        assert_eq!(rate.max, 16_000_000);
        assert_eq!(rate.bitrate, 16_000_000);
        rate.set_fps(144);
        rate.set_quality(Quality::Sharp);
        assert_eq!(rate.max, 144_000_000);
    }

    #[test]
    fn jitter_is_not_congestion() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(70));
        let start = rate.bitrate;
        for round in 0..20 {
            for i in 0..14 {
                let late = round % 2 == 0 && i < 3;
                rate.on_ack(Duration::from_millis(if late { 190 } else { 72 }), 200);
            }
            let before = rate.bitrate;
            if let Some(b) = rate.tick(Some(Duration::from_millis(70))) {
                assert!(b >= before, "第 {round} 轮被当成堵了");
            }
        }
        assert!(rate.bitrate >= start);
    }

    /// 跨境 80 ms、链路很快、码率已经掉到下限：大帧的传输时间按链路速度扣，最小延迟不会掉到往返以下，
    /// 小帧不再像在排队，码率能涨回去
    #[test]
    fn low_bitrate_does_not_spiral_down() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(80));
        rate.bitrate = MIN_BITRATE;
        rate.set_link(Duration::from_millis(78), Duration::from_millis(82), 50_000_000);
        for round in 0..30 {
            for i in 0..14 {
                // 偶尔有 30 KB 的大帧，链路 50 Mbps 只要 5 毫秒；小帧有 Wi-Fi 那种几十毫秒的抖动
                let (delay, bytes) = if i % 7 == 0 { (90, 30_000) } else { (82 + (i * 9 % 50), 2_000) };
                rate.on_ack(Duration::from_millis(delay as u64), bytes);
            }
            assert!(rate.min_delay >= Duration::from_millis(78), "第 {round} 轮最小延迟掉到了 {:?}", rate.min_delay);
            // 测试里不等真实时间：当作上次堵已经过去很久
            rate.last_congested = Instant::now() - INCREASE_AFTER;
            rate.tick(Some(Duration::from_millis(90)));
        }
        assert!(rate.bitrate > MIN_BITRATE * 10, "码率没涨起来：{}", rate.bitrate);
    }

    /// 不知道链路速度时（还没有确认）照旧按码率估，真堵了照样降
    #[test]
    fn link_floor_still_detects_real_queue() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(80));
        rate.set_link(Duration::from_millis(78), Duration::from_millis(200), 50_000_000);
        let start = rate.bitrate;
        for _ in 0..6 {
            rate.on_ack(Duration::from_millis(400), 2_000);
        }
        assert!(rate.tick(None).unwrap() < start);
    }

    /// 跨境 200 ms 链路：QUIC 自身延迟平稳、带宽裕量充足时，单次 QUIC 快速重传（+1 RTT ≈ 200 ms）
    /// 不应立刻卡停抓屏，也不应把码率误杀到下限；一旦 srtt 真膨胀或排队越过容忍上限仍立刻降码率
    #[test]
    fn high_rtt_single_retransmit_does_not_crush_bitrate() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(190));
        rate.set_link(Duration::from_millis(190), Duration::from_millis(205), 30_000_000);
        let start = rate.bitrate;
        // 收到至少一次正常确认后进入高 RTT 平稳丢包放宽窗口：190 + 3.5*190 = 855ms，容忍 1~2 次快速重传不卡停抓屏
        rate.on_ack(Duration::from_millis(200), 8_000);
        let _ = rate.tick(None);
        assert!(rate.may_send(Some(Duration::from_millis(420))));
        assert!(rate.may_send(Some(Duration::from_millis(750))));
        assert!(!rate.may_send(Some(Duration::from_millis(900))));
        // 本周期 4 帧都在单次重传后面，确认耗时 390 ms（queue = 200 ms <= 190+60），不应触发降码率
        for _ in 0..4 {
            rate.on_ack(Duration::from_millis(390), 8_000);
        }
        assert!(rate.tick(Some(Duration::from_millis(400))).is_none(), "单次重传不应误杀码率");
        assert_eq!(rate.bitrate, start);

        // 一旦 QUIC 自身 srtt 膨胀（真排队拥塞），排队上限立即收紧回 190 + 1.5*190 = 475ms 且立刻降码率
        rate.set_link(Duration::from_millis(190), Duration::from_millis(310), 30_000_000);
        assert!(!rate.may_send(Some(Duration::from_millis(500))));
        for _ in 0..4 {
            rate.on_ack(Duration::from_millis(390), 8_000);
        }
        assert!(rate.tick(None).unwrap() < start, "真实排队拥塞必须降码率");
    }

    #[test]
    fn messages_are_tagged() {
        let json = serde_json::to_string(&ViewerMsg::Input { ev: InputEvent::Key { code: "KeyA".into(), down: true } }).unwrap();
        assert_eq!(json, r#"{"t":"input","ev":{"k":"key","code":"KeyA","down":true}}"#);
    }

    #[test]
    fn still_crisp_waits_for_idle_and_input_debounce() {
        let mut ctrl = StillCrispController::new(true);
        let t0 = Instant::now();
        ctrl.on_frame_sent(t0, false, 2_000_000, Quality::Balanced, 100, 8_000);
        // 200ms 时还没满 400ms
        assert_eq!(ctrl.poll(t0 + Duration::from_millis(200), false, 2_000_000, 16_000_000, false, false), None);
        // 键鼠操作重置静止计时
        let t_input = t0 + Duration::from_millis(250);
        ctrl.on_input(t_input);
        assert_eq!(ctrl.poll(t0 + Duration::from_millis(450), false, 2_000_000, 16_000_000, false, false), None);
        // 暂停期间不触发
        assert_eq!(ctrl.poll(t_input + STILL_CRISP_IDLE + Duration::from_millis(10), true, 2_000_000, 16_000_000, false, false), None);
        // 恢复后满静止窗口，触发一次且给出增强码率
        let boost = ctrl.poll(t_input + STILL_CRISP_IDLE + Duration::from_millis(20), false, 2_000_000, 16_000_000, false, false);
        assert_eq!(boost, Some(16_000_000));
        // 在途未完成前、及补清晰关键帧发出后，不再重复触发
        assert_eq!(ctrl.poll(t_input + Duration::from_secs(5), false, 2_000_000, 16_000_000, false, false), None);
        ctrl.on_frame_sent(t_input + Duration::from_millis(450), true, 16_000_000, Quality::Balanced, 100, 40_000);
        assert_eq!(ctrl.poll(t_input + Duration::from_secs(6), false, 2_000_000, 16_000_000, false, false), None);
    }

    #[test]
    fn still_crisp_skips_when_disabled() {
        let mut ctrl = StillCrispController::new(false);
        let t0 = Instant::now();
        ctrl.on_frame_sent(t0, false, 1_000_000, Quality::Smooth, 100, 8_000);
        assert_eq!(ctrl.poll(t0 + Duration::from_secs(5), false, 1_000_000, 4_000_000, false, false), None);
        ctrl.set_enabled(true);
        ctrl.on_frame_sent(t0 + Duration::from_secs(6), false, 1_000_000, Quality::Smooth, 100, 8_000);
        assert!(ctrl.poll(t0 + Duration::from_secs(7), false, 1_000_000, 4_000_000, false, false).is_some());
    }

    #[test]
    fn still_crisp_defers_without_busy_spin_and_ignores_cursor_blink() {
        let mut ctrl = StillCrispController::new(true);
        let t0 = Instant::now();
        ctrl.on_frame_sent(t0, false, 1_500_000, Quality::Balanced, 100, 8_000);
        let ready_at = t0 + STILL_CRISP_IDLE + Duration::from_millis(10);
        // 拥塞/积压时推迟触发，且必须把 next_deadline 推进到未来，防止 select 100% 忙等
        assert_eq!(ctrl.poll(ready_at, false, 1_500_000, 16_000_000, true, true), None);
        let deferred = ctrl.next_deadline(false, true).expect("应存在推迟后的截止时间");
        assert!(deferred >= ready_at + STILL_CRISP_DEFER, "推迟后 next_deadline 必须严格前进");

        // 链路恢复干净后触发，弱网/高往返限速态封顶 3x (4.5M) 而不是 16M
        let boost = ctrl.poll(deferred + Duration::from_millis(1), false, 1_500_000, 16_000_000, false, true);
        assert_eq!(boost, Some(4_500_000));
        ctrl.on_frame_sent(deferred + Duration::from_millis(50), true, 4_500_000, Quality::Balanced, 100, 35_000);

        // 刚补完清晰后，光标闪烁（<2048 字节微小 P 帧）不应重新武装补清晰循环
        ctrl.on_frame_sent(deferred + Duration::from_secs(1), false, 1_500_000, Quality::Balanced, 100, 400);
        assert_eq!(ctrl.next_deadline(false, true), None);

        // 收到键鼠输入后即使随后画面只变动 500 字节，也重新武装
        let t_in = deferred + Duration::from_secs(2);
        ctrl.on_input(t_in);
        ctrl.on_frame_sent(t_in + Duration::from_millis(50), false, 1_500_000, Quality::Balanced, 100, 500);
        assert!(ctrl.next_deadline(false, true).is_some());
    }

    #[test]
    fn adaptive_scale_steps_down_and_recovers_with_hysteresis() {
        let mut ctrl = AdaptiveScaleController::new(true);
        assert_eq!(ctrl.tier(), ScaleTier::Full);
        let mut now = Instant::now();
        // 初态拥塞未满 8 秒不降
        assert_eq!(ctrl.tick(now, Quality::Balanced, 700_000, 16_000_000, true, false), None);
        now += ADAPTIVE_DOWN_CONGESTED_FOR;
        assert_eq!(ctrl.tick(now, Quality::Balanced, 700_000, 16_000_000, true, false), Some(ScaleTier::Reduced75));
        // 冷却期内即使持续拥塞也不连跳
        now += Duration::from_secs(2);
        assert_eq!(ctrl.tick(now, Quality::Balanced, 600_000, 16_000_000, true, false), None);
        // 冷却+持续窗口后降到 55%
        now += ADAPTIVE_STEP_COOLDOWN;
        assert_eq!(ctrl.tick(now, Quality::Balanced, 600_000, 16_000_000, true, false), None);
        now += ADAPTIVE_DOWN_CONGESTED_FOR;
        assert_eq!(ctrl.tick(now, Quality::Balanced, 600_000, 16_000_000, true, false), Some(ScaleTier::Half55));
        // 带宽恢复不足 6 秒不回升
        now += ADAPTIVE_STEP_COOLDOWN + Duration::from_secs(3);
        assert_eq!(ctrl.tick(now, Quality::Balanced, 1_500_000, 16_000_000, false, false), None);
        // 满恢复窗口回升到 75%，再满窗口回到 100%
        now += ADAPTIVE_UP_HEALTHY_FOR;
        assert_eq!(ctrl.tick(now, Quality::Balanced, 1_500_000, 16_000_000, false, false), Some(ScaleTier::Reduced75));
        now += ADAPTIVE_STEP_COOLDOWN;
        assert_eq!(ctrl.tick(now, Quality::Balanced, 1_500_000, 16_000_000, false, false), None);
        now += ADAPTIVE_UP_HEALTHY_FOR;
        assert_eq!(ctrl.tick(now, Quality::Balanced, 1_500_000, 16_000_000, false, false), Some(ScaleTier::Full));
        // 关闭开关时立即重置回 Full
        ctrl.tier = ScaleTier::Half55;
        assert_eq!(ctrl.set_enabled(false, now), Some(ScaleTier::Full));
        assert_eq!(ctrl.tier(), ScaleTier::Full);
    }

    #[test]
    fn adaptive_scale_never_downscales_sharp_or_flat_rtt_loss() {
        let mut ctrl = AdaptiveScaleController::new(true);
        let t0 = Instant::now();
        // 清晰档无论码率多低都维持 100% 原生分辨率
        assert_eq!(ctrl.tick(t0, Quality::Sharp, 400_000, 60_000_000, true, false), None);
        assert_eq!(ctrl.tick(t0 + Duration::from_secs(20), Quality::Sharp, 400_000, 60_000_000, true, false), None);
        assert_eq!(ctrl.tier(), ScaleTier::Full);

        // 均衡档在 1.2 Mbps（> 900 kbps）或无真排队拥塞（平 RTT 随机丢包）下不缩分辨率
        assert_eq!(ctrl.tick(t0, Quality::Balanced, 1_200_000, 16_000_000, true, false), None);
        assert_eq!(ctrl.tick(t0 + Duration::from_secs(20), Quality::Balanced, 1_200_000, 16_000_000, true, false), None);
        assert_eq!(ctrl.tick(t0 + Duration::from_secs(40), Quality::Balanced, 500_000, 16_000_000, false, false), None);
        assert_eq!(ctrl.tier(), ScaleTier::Full);
    }

    #[test]
    fn flat_rtt_retransmit_requires_three_ticks_and_1m_relay_can_still_back_off() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(180));
        rate.set_link(Duration::from_millis(180), Duration::from_millis(195), 16_000_000);
        let start = rate.bitrate;
        // 2 RTT 重传（delay 560ms -> queue ~380ms <= 420ms）：不算拥堵
        for _ in 0..4 {
            rate.on_ack(Duration::from_millis(560), 8_000);
        }
        assert!(rate.tick(Some(Duration::from_millis(560))).is_none());
        assert_eq!(rate.bitrate, start);

        // 超过 2 RTT 容忍上限（delay 800ms -> queue ~620ms）：前两周期只累加不砍速，第 3 周期才降速且不标真排队拥塞
        for round in 0..3 {
            rate.last_decrease = Instant::now() - DECREASE_GAP;
            for _ in 0..4 {
                rate.on_ack(Duration::from_millis(800), 8_000);
            }
            let res = rate.tick(None);
            if round < 2 {
                assert!(res.is_none(), "第 {} 个平 RTT 超阈值周期不应立刻砍码率", round + 1);
            } else {
                assert!(res.is_some(), "连续第 3 个周期应温和退让");
                assert!(rate.is_congested_recently(Instant::now()));
                assert!(!rate.is_queue_congested_recently(Instant::now()), "平 RTT 丢包不应触发真排队降分");
            }
        }

        // 1 Mbps 自定义中继：即使在清晰档下也必须旁路直连保底，允许真排队拥塞正常降速且绝不反向拉高
        let mut relay_rate = RateControl::new(Quality::Sharp, Duration::from_millis(40));
        relay_rate.set_relay_cap(Some(1_000_000));
        assert_eq!(relay_rate.bitrate, 1_000_000);
        for _ in 0..5 {
            relay_rate.on_ack(Duration::from_millis(300), 4_000);
        }
        let next = relay_rate.tick(None).expect("1M 中继真拥堵必须允许降码率");
        assert!(next < 1_000_000 && next >= MIN_BITRATE, "1M 中继退让结果异常：{next}");
    }

    #[test]
    fn effective_fps_paces_down_on_backlog_and_recovers() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(180));
        rate.set_fps(60);
        rate.set_link(Duration::from_millis(180), Duration::from_millis(190), 16_000_000);
        let t0 = Instant::now();
        // 连续 4 个阻塞周期（1 秒）：60 -> 30
        for i in 0..3 {
            assert_eq!(rate.update_effective_fps(t0 + Duration::from_millis(250 * i), true, 8, Some(Duration::from_millis(400))), None);
        }
        assert_eq!(rate.update_effective_fps(t0 + Duration::from_millis(750), true, 8, Some(Duration::from_millis(400))), Some(30));
        assert_eq!(rate.fps, 60, "屏幕目标帧率不变，避免破坏高刷码率上限");
        // 再持续阻塞 4 周期：30 -> 20
        for i in 0..3 {
            assert_eq!(rate.update_effective_fps(t0 + Duration::from_millis(1000 + 250 * i), true, 8, Some(Duration::from_millis(400))), None);
        }
        assert_eq!(rate.update_effective_fps(t0 + Duration::from_millis(1750), true, 8, Some(Duration::from_millis(400))), Some(20));
        // 连续 4 秒健康（即使在途 4 帧但延迟平稳）回升：20 -> 30 -> 60
        let t_ok = t0 + Duration::from_secs(3);
        assert_eq!(rate.update_effective_fps(t_ok, false, 4, Some(Duration::from_millis(200))), None);
        assert_eq!(rate.update_effective_fps(t_ok + Duration::from_secs(4), false, 4, Some(Duration::from_millis(200))), Some(30));
        assert_eq!(rate.update_effective_fps(t_ok + Duration::from_secs(5), false, 2, Some(Duration::from_millis(190))), None);
        assert_eq!(rate.update_effective_fps(t_ok + Duration::from_secs(9), false, 2, Some(Duration::from_millis(190))), Some(60));
    }

    #[test]
    fn flat_rtt_lossy_link_with_headroom_keeps_fps_and_absorbs_double_retransmit() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(200));
        rate.set_fps(60);
        rate.bitrate = 6_000_000;
        rate.set_link(Duration::from_millis(200), Duration::from_millis(215), 12_000_000);
        // 尚未收到任何确认时保持保守上限（防止观看方失联时无脑堆帧）
        assert_eq!(rate.max_queue(), Duration::from_millis(300));
        rate.on_ack(Duration::from_millis(210), 4_000);
        // 收到确认后 200ms 跨境平 RTT 随机丢包下：max_queue = 700ms，总窗口 900ms，容忍 2-RTT 连续丢包不卡停抓屏
        assert_eq!(rate.max_queue(), Duration::from_millis(700));
        assert!(rate.may_send(Some(Duration::from_millis(750))));
        assert!(!rate.may_send(Some(Duration::from_millis(950))));
        // 仅因随机丢包重传导致的在途 8 帧 / 550ms 尾延迟，不应主动压低帧率
        let t0 = Instant::now();
        for i in 0..8 {
            assert_eq!(
                rate.update_effective_fps(t0 + Duration::from_millis(250 * i), false, 8, Some(Duration::from_millis(550))),
                None
            );
        }
        assert_eq!(rate.effective_fps, 60);
        // 若此前因短暂黑洞降过档，链路回到带宽充裕的平 RTT 丢包态后也能正常回升，不被 45ms 严格阈值锁死
        rate.effective_fps = 20;
        let t_rec = t0 + Duration::from_secs(3);
        assert_eq!(rate.update_effective_fps(t_rec, false, 6, Some(Duration::from_millis(450))), None);
        assert_eq!(rate.update_effective_fps(t_rec + Duration::from_secs(4), false, 6, Some(Duration::from_millis(450))), Some(30));
        assert_eq!(rate.update_effective_fps(t_rec + Duration::from_secs(5), false, 6, Some(Duration::from_millis(450))), None);
        assert_eq!(rate.update_effective_fps(t_rec + Duration::from_secs(9), false, 6, Some(Duration::from_millis(450))), Some(60));
    }

    #[test]
    fn adaptive_scale_enforces_640px_floor() {
        let mut ctrl = AdaptiveScaleController::new(true);
        assert_eq!(ctrl.effective_long_edge(Quality::Balanced, VideoCodec::H265, 1920), 1920);
        ctrl.tier = ScaleTier::Reduced75;
        assert_eq!(ctrl.effective_long_edge(Quality::Balanced, VideoCodec::H265, 1920), 1440);
        ctrl.tier = ScaleTier::Half55;
        assert_eq!(ctrl.effective_long_edge(Quality::Balanced, VideoCodec::H265, 1920), 1056);
        assert_eq!(ctrl.effective_long_edge(Quality::Smooth, VideoCodec::H264, 960), 640);
    }

    #[test]
    fn rate_control_new_is_not_falsely_congested() {
        let mut rate = RateControl::new(Quality::Balanced, Duration::from_millis(30));
        assert!(!rate.is_congested_recently(Instant::now()));
        for _ in 0..5 {
            rate.on_ack(Duration::from_millis(400), 2_000);
        }
        rate.tick(None);
        assert!(rate.is_congested_recently(Instant::now()));
    }

    #[test]
    fn tonemap_scrgb_to_srgb_preserves_midtones_and_compresses_highlights() {
        // 负数、NaN 与零统一钳位为黑
        assert_eq!(tonemap_scrgb_to_srgb([0.0, -0.5, f32::NAN], 200.0, 1000.0), [0, 0, 0]);
        // SDR 白电平 200 nit (2.5 scRGB) 以下线性区严格保真：0.8 * sdr_scale = 2.0 -> 0.8^(1/2.4) sRGB ≈ 231
        let linear_80pct = tonemap_scrgb_to_srgb([2.0, 2.0, 2.0], 200.0, 1000.0);
        assert_eq!(linear_80pct[0], linear_80pct[1]);
        assert_eq!(linear_80pct[1], linear_80pct[2]);
        assert!((229..=233).contains(&linear_80pct[0]), "got {:?}", linear_80pct);
        // 超白高光（12.0 scRGB ≈ 960 nit）被柔和压缩而不直接死白削顶过饱和，且保持中性灰阶比例
        let peak = tonemap_scrgb_to_srgb([12.0, 12.0, 12.0], 200.0, 1000.0);
        assert_eq!(peak[0], peak[1]);
        assert_eq!(peak[1], peak[2]);
        assert!(peak[0] >= 245, "got {:?}", peak);
        // 非中性高光保持色相比例 (R > G > B)
        let sunset = tonemap_scrgb_to_srgb([10.0, 4.0, 1.0], 200.0, 1000.0);
        assert!(sunset[0] > sunset[1] && sunset[1] > sunset[2]);
    }

    #[test]
    fn disconnect_lock_state_lifecycle_and_generation_guard() {
        let mut st = DisconnectLockState::default();
        assert!(!st.config().enabled);
        // 仅一个观看方断开且功能未开时不触发
        st.on_viewer_started();
        assert_eq!(st.on_viewer_stopped(true), None);

        st.set_config(DisconnectLockConfig { enabled: true, delay_secs: 99_999 });
        assert_eq!(st.config().delay_secs, MAX_DISCONNECT_LOCK_SECS);
        st.set_config(DisconnectLockConfig { enabled: true, delay_secs: 15 });

        // 两个观看方同时在线：第一个退出不触发，第二个退出才计时
        assert!(!st.on_viewer_started());
        assert!(!st.on_viewer_started());
        assert_eq!(st.on_viewer_stopped(true), None);
        let (gen1, delay) = st.on_viewer_stopped(true).expect("最后一个退出应安排锁屏");
        assert_eq!(delay, Duration::from_secs(15));

        // 期间重连：撤销倒计时，旧代次失效
        assert!(st.on_viewer_started());
        assert!(!st.should_fire(gen1));

        // 再次断开后若手动关闭开关，同样撤销待触发任务
        let (gen2, _) = st.on_viewer_stopped(true).unwrap();
        assert!(st.set_config(DisconnectLockConfig { enabled: false, delay_secs: 15 }));
        assert!(!st.should_fire(gen2));
    }

    #[test]
    fn protocol_compat_defaults() {
        let legacy_open: ScreenOpen = serde_json::from_str("{}").unwrap();
        assert!(legacy_open.still_crisp_enabled());
        assert!(legacy_open.adaptive_resolution_enabled());

        let legacy_started: ScreenStarted = serde_json::from_str(r#"{"displays":[],"display":"1","control":true}"#).unwrap();
        assert!(!legacy_started.adaptive_quality);

        let full_stats = HostMsg::Stats { bitrate: 1_000_000, fps: 60, target_fps: 60, encoder: None, encode_us: 0, scale_percent: 100, webrtc: false, webrtc_relay: false };
        let s = serde_json::to_string(&full_stats).unwrap();
        assert!(!s.contains("scale_percent"));
        let decoded: HostMsg = serde_json::from_str(r#"{"t":"stats","bitrate":1000000,"fps":60}"#).unwrap();
        match decoded {
            HostMsg::Stats { scale_percent, .. } => assert_eq!(scale_percent, 100),
            _ => panic!("expected stats"),
        }
    }

    #[tokio::test]
    async fn read_viewer_msg_skips_unknown_json_and_unknown_frame_kind() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, mut rx) = tokio::io::duplex(4096);
        let writer = tokio::spawn(async move {
            // 1. 未來版本觀看方發出的未知 JSON ViewerMsg
            write_raw(&mut tx, KIND_MSG, &[br#"{"t":"future_viewer_msg_v99","flag":true}"#])
                .await
                .unwrap();
            // 2. 未來版本擴展的未知幀類型
            write_raw(&mut tx, 99, &[b"\x01\x02\x03future-binary"])
                .await
                .unwrap();
            // 3. 緊隨其後的合法訊息仍能對齊並被完整解析
            write_json(&mut tx, &ViewerMsg::KeyFrame).await.unwrap();
            tx.shutdown().await.unwrap();
        });

        let msg = read_viewer_msg(&mut rx).await.unwrap();
        assert!(matches!(msg, Some(ViewerMsg::KeyFrame)));
        assert!(read_viewer_msg(&mut rx).await.unwrap().is_none());
        writer.await.unwrap();
    }

    #[test]
    fn video_keyframe_packet_offset_matches_wire_encoding() {
        let make = |key: bool| {
            let seq = 42u64.to_be_bytes();
            let ts = 123_456u64.to_be_bytes();
            let flags = [u8::from(key)];
            let body = [0xAAu8, 0xBB];
            let len = (seq.len() + ts.len() + flags.len() + body.len()) as u32;
            let mut buf = Vec::new();
            buf.push(KIND_VIDEO);
            buf.extend_from_slice(&len.to_be_bytes());
            buf.extend_from_slice(&seq);
            buf.extend_from_slice(&ts);
            buf.extend_from_slice(&flags);
            buf.extend_from_slice(&body);
            buf
        };
        assert!(is_video_keyframe_packet(&make(true)));
        assert!(!is_video_keyframe_packet(&make(false)));
        assert!(!is_video_keyframe_packet(&[KIND_MSG, 0, 0, 0, 2, b'{', b'}']));
    }

    #[test]
    fn pause_debouncer_absorbs_glitches_and_immediately_pauses_disallowed_relay() {
        let t0 = Instant::now();
        // 1. 直连上出现 1.5s 短暂 Connecting 毛刺后恢复：全程不发 Paused，且标 recovered_from_pending 补关键帧
        let mut d = PauseDebouncer::new(t0, Ok(ScreenPathAllowance::Direct));
        assert!(!d.is_holding_video());
        let u1 = d.update(t0 + Duration::from_millis(250), Err(PauseReason::Connecting));
        assert_eq!(u1.action, PauseAction::NoChange);
        assert!(d.is_holding_video());
        let u2 = d.update(t0 + Duration::from_millis(1500), Err(PauseReason::Connecting));
        assert_eq!(u2.action, PauseAction::NoChange);
        let u3 = d.update(t0 + Duration::from_millis(1800), Ok(ScreenPathAllowance::Direct));
        assert_eq!(u3, PauseUpdate { action: PauseAction::NoChange, recovered_from_pending: true });
        assert!(!d.is_holding_video());

        // 2. 直连跌落到 Connecting 后紧接着转 Relay：截止缩短到 1200ms 而不是傻等 2500ms；期间震荡回 Connecting 也不延后
        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(d.update(t1, Err(PauseReason::Connecting)).action, PauseAction::NoChange);
        assert_eq!(d.update(t1 + Duration::from_millis(300), Err(PauseReason::Relay)).action, PauseAction::NoChange);
        assert_eq!(d.update(t1 + Duration::from_millis(600), Err(PauseReason::Connecting)).action, PauseAction::NoChange);
        assert_eq!(
            d.update(t1 + Duration::from_millis(1600), Err(PauseReason::Relay)).action,
            PauseAction::Pause(PauseReason::Relay)
        );
        // 已暂停在 Relay 上时短暂 Connecting 不闪遮罩，恢复直连 0ms 立即 Resume
        assert_eq!(d.update(t1 + Duration::from_millis(2000), Err(PauseReason::Connecting)).action, PauseAction::NoChange);
        assert_eq!(d.update(t1 + Duration::from_millis(2200), Err(PauseReason::Relay)).action, PauseAction::NoChange);
        assert_eq!(d.update(t1 + Duration::from_millis(2300), Ok(ScreenPathAllowance::Direct)).action, PauseAction::Resume);

        // 3. 原本就在自建中继上，策略关闭 allow_screen -> Err(Relay)：0ms 立即发 Paused(Relay)
        let mut d_relay = PauseDebouncer::new(t0, Ok(ScreenPathAllowance::Relay { max_bitrate_bps: 8_000_000 }));
        assert_eq!(
            d_relay.update(t0 + Duration::from_millis(250), Err(PauseReason::Relay)).action,
            PauseAction::Pause(PauseReason::Relay)
        );
        assert_eq!(
            d_relay.update(t0 + Duration::from_millis(500), Ok(ScreenPathAllowance::Relay { max_bitrate_bps: 8_000_000 })).action,
            PauseAction::Resume
        );
    }

    #[test]
    fn zero_frame_watchdog_retries_once_then_fails_and_ignores_paused_or_healthy() {
        let t0 = Instant::now();
        let mut wd = ZeroFrameWatchdog::with_timeouts(t0, Duration::from_secs(5), Duration::from_secs(5));
        assert_eq!(wd.poll(t0 + Duration::from_secs(4), false, 0), ZeroFrameAction::None);
        // 暂停期间重置倒计时
        assert_eq!(wd.poll(t0 + Duration::from_secs(6), true, 0), ZeroFrameAction::None);
        assert_eq!(wd.poll(t0 + Duration::from_secs(10), false, 0), ZeroFrameAction::None);
        // 超过 retry_after 触发一次重建
        assert_eq!(wd.poll(t0 + Duration::from_secs(11), false, 0), ZeroFrameAction::RecoverAndRestart);
        assert_eq!(wd.poll(t0 + Duration::from_secs(15), false, 0), ZeroFrameAction::None);
        // 重建后仍持续 0 帧超过 fail_after -> 上报故障
        assert_eq!(wd.poll(t0 + Duration::from_secs(16), false, 0), ZeroFrameAction::ReportFailure);
        assert_eq!(wd.poll(t0 + Duration::from_secs(20), false, 0), ZeroFrameAction::None);

        // 只要出现任意 source_frames > 0 即标健康，不再误报
        wd.reset(t0);
        assert_eq!(wd.poll(t0 + Duration::from_secs(2), false, 1), ZeroFrameAction::None);
        assert_eq!(wd.poll(t0 + Duration::from_secs(30), false, 1), ZeroFrameAction::None);
    }

    struct ZeroFrameTestCapture {
        emit_frame: bool,
    }

    impl ScreenCapture for ZeroFrameTestCapture {
        fn next_frame(&self) -> crate::host::BoxFuture<Result<EncodedFrame>> {
            if self.emit_frame {
                Box::pin(async {
                    Ok(EncodedFrame {
                        ts_us: 1000,
                        key: true,
                        data: vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1e, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80],
                        config: Some(VideoConfig {
                            codec: "avc1.42001e".to_string(),
                            width: 1280,
                            height: 720,
                            description: "AAAA".to_string(),
                            full_range: false,
                            primaries: Primaries::Bt709,
                            chroma444: false,
                        }),
                    })
                })
            } else {
                Box::pin(std::future::pending())
            }
        }
        fn request_keyframe(&self) {}
        fn set_bitrate(&self, _bps: u32) {}
        fn stats(&self) -> Option<CaptureStats> {
            Some(CaptureStats {
                source_frames: u64::from(self.emit_frame),
                encoded_frames: u64::from(self.emit_frame),
                ..Default::default()
            })
        }
    }

    struct ZeroFrameTestBackend {
        succeed_on_attempt: usize,
        starts: std::sync::atomic::AtomicUsize,
        recovers: std::sync::atomic::AtomicUsize,
    }

    impl ScreenBackend for ZeroFrameTestBackend {
        fn displays(&self) -> Result<Vec<DisplayInfo>> {
            Ok(vec![DisplayInfo {
                id: "1".to_string(),
                name: "主屏".to_string(),
                width: 1280,
                height: 720,
                primary: true,
                refresh_hz: 60,
                ..Default::default()
            }])
        }
        fn check_capture(&self) -> Result<()> {
            Ok(())
        }
        fn check_control(&self) -> Result<()> {
            Ok(())
        }
        fn start(&self, _opts: CaptureOptions) -> Result<Arc<dyn ScreenCapture>> {
            let n = self.starts.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Arc::new(ZeroFrameTestCapture {
                emit_frame: n >= self.succeed_on_attempt,
            }))
        }
        fn inject(&self, _display: &str, _ev: &InputEvent) -> Result<()> {
            Ok(())
        }
        fn recover_zero_frame_capture(&self, display: &str) -> Option<String> {
            self.recovers.fetch_add(1, Ordering::SeqCst);
            Some(format!("display={display}, active=true, asleep=false, mirror=false"))
        }
    }

    async fn loopback_conn_pair() -> (iroh::Endpoint, iroh::Endpoint, iroh::endpoint::Connection, iroh::endpoint::Connection) {
        use std::net::{Ipv4Addr, SocketAddr};
        use iroh::{EndpointAddr, SecretKey, TransportAddr};
        let ep1 = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .secret_key(SecretKey::from_bytes(&[11u8; 32]))
            .alpns(vec![b"test/zero-frame".to_vec()])
            .bind()
            .await
            .unwrap();
        let ep2 = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .secret_key(SecretKey::from_bytes(&[22u8; 32]))
            .bind()
            .await
            .unwrap();
        let addrs: Vec<TransportAddr> = ep1
            .addr()
            .ip_addrs()
            .filter(|s| s.is_ipv4())
            .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())))
            .collect();
        let target = EndpointAddr::from_parts(ep1.id(), addrs);
        let accept = tokio::spawn({
            let ep1 = ep1.clone();
            async move {
                let inc = ep1.accept().await.unwrap();
                inc.accept().unwrap().await.unwrap()
            }
        });
        let c2 = ep2.connect(target, b"test/zero-frame").await.unwrap();
        let c1 = accept.await.unwrap();
        (ep1, ep2, c1, c2)
    }

    #[tokio::test]
    async fn serve_zero_frame_watchdog_recovers_and_reports_clear_error() {
        // Case 1: 第 1 次抓屏 0 帧，看门狗唤醒并重建第 2 次后成功出帧
        let (ep1, ep2, c1, c2) = loopback_conn_pair().await;
        let backend_ok = Arc::new(ZeroFrameTestBackend {
            succeed_on_attempt: 2,
            starts: std::sync::atomic::AtomicUsize::new(0),
            recovers: std::sync::atomic::AtomicUsize::new(0),
        });
        let (host_send, mut viewer_recv) = tokio::io::duplex(65536);
        let (_viewer_send, host_recv) = tokio::io::duplex(4096);
        let stop = Arc::new(Notify::new());
        let policy = Arc::new(std::sync::RwLock::new(ScreenRelayPolicy::default()));
        let task = tokio::spawn({
            let backend: Arc<dyn ScreenBackend> = backend_ok.clone();
            let stop = stop.clone();
            async move {
                serve_with_watchdog(
                    c1,
                    backend,
                    ScreenOpen::default(),
                    false,
                    None,
                    None,
                    host_send,
                    host_recv,
                    stop,
                    policy,
                    Duration::from_millis(80),
                    Duration::from_millis(80),
                )
                .await
            }
        });
        // 读过 ScreenStarted
        let _ = crate::proto::read_msg(&mut viewer_recv).await.unwrap();
        let mut out = ScreenOutput::new(&mut viewer_recv);
        let mut saw_frame = false;
        let dl = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < dl {
            match tokio::time::timeout(Duration::from_secs(3), out.next()).await {
                Ok(Ok(Some(ScreenEvent::Frame { .. }))) => {
                    saw_frame = true;
                    break;
                }
                Ok(Ok(Some(ScreenEvent::Host(HostMsg::Error { message })))) => {
                    panic!("恢复成功场景不应收到错误：{message}");
                }
                Ok(Ok(Some(_))) => continue,
                _ => break,
            }
        }
        assert!(saw_frame, "唤醒重建后应成功收到画面帧");
        assert_eq!(backend_ok.starts.load(Ordering::SeqCst), 2);
        assert_eq!(backend_ok.recovers.load(Ordering::SeqCst), 1);
        stop.notify_one();
        let _ = task.await;
        drop(c2);
        ep1.close().await;
        ep2.close().await;

        // Case 2: 两次都持续 0 帧 -> 唤醒重拉一次后仍失败，必须向观看端发出明确可读故障提示
        let (ep1, ep2, c1, c2) = loopback_conn_pair().await;
        let backend_fail = Arc::new(ZeroFrameTestBackend {
            succeed_on_attempt: 99,
            starts: std::sync::atomic::AtomicUsize::new(0),
            recovers: std::sync::atomic::AtomicUsize::new(0),
        });
        let (host_send, mut viewer_recv) = tokio::io::duplex(65536);
        let (_viewer_send, host_recv) = tokio::io::duplex(4096);
        let stop = Arc::new(Notify::new());
        let policy = Arc::new(std::sync::RwLock::new(ScreenRelayPolicy::default()));
        let task = tokio::spawn({
            let backend: Arc<dyn ScreenBackend> = backend_fail.clone();
            let stop = stop.clone();
            async move {
                serve_with_watchdog(
                    c1,
                    backend,
                    ScreenOpen::default(),
                    false,
                    None,
                    None,
                    host_send,
                    host_recv,
                    stop,
                    policy,
                    Duration::from_millis(80),
                    Duration::from_millis(80),
                )
                .await
            }
        });
        let _ = crate::proto::read_msg(&mut viewer_recv).await.unwrap();
        let mut out = ScreenOutput::new(&mut viewer_recv);
        let mut err_msg = None;
        let dl = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < dl {
            match tokio::time::timeout(Duration::from_secs(3), out.next()).await {
                Ok(Ok(Some(ScreenEvent::Host(HostMsg::Error { message })))) => {
                    err_msg = Some(message);
                    break;
                }
                Ok(Ok(Some(_))) => continue,
                _ => break,
            }
        }
        let msg = err_msg.expect("持续 0 帧后必须向观看端推送 Error 诊断提示");
        assert!(msg.starts_with("capture_zero_frame:"), "got: {msg}");
        assert!(msg.contains("持续 0 帧"), "got: {msg}");
        assert!(msg.contains("active=true"), "got: {msg}");
        assert_eq!(backend_fail.starts.load(Ordering::SeqCst), 2);
        assert!(backend_fail.recovers.load(Ordering::SeqCst) >= 1);
        let _ = task.await;
        drop(c2);
        ep1.close().await;
        ep2.close().await;
    }
}
