//! ScreenCaptureKit 抓屏：在 GPU 里缩放、转成 NV12（视频范围、BT.709），画面一直在 IOSurface 里，
//! 编码器直接拿去用。屏幕没变化时系统不给新帧，不占带宽。
//!
//! Mac 的硬件编码器（VideoToolbox）没有 4:4:4 的档次，所以一直是 4:2:0；观看方要 4:4:4 也照实给 4:2:0，
//! 解码配置里不标 4:4:4。
//!
//! 抓到的画面交给 [`super::flow`]：单独的编码线程边排边编，不等上一帧编完。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayCopyColorSpace, CGDisplayCopyDisplayMode, CGDisplayIsAsleep, CGDisplayIsBuiltin,
    CGDisplayMode, CGDisplayVendorNumber, CGGetActiveDisplayList, CGGetOnlineDisplayList, CGMainDisplayID,
    kCGColorSpaceDisplayP3, kCGColorSpaceSRGB, kCGDisplayStreamYCbCrMatrix_ITU_R_709_2,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCCaptureDynamicRange, SCCaptureResolutionType, SCContentFilter, SCDisplay, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamOutput, SCStreamOutputType, SCWindow,
};
use p2pcli_core::host::BoxFuture;
use p2pcli_core::screen::{CaptureOptions, CaptureStats, ColorFormat, DisplayInfo, EncodedFrame, Primaries, ScreenCapture, VideoCodec};
use tracing::{debug, info, warn};

use super::encode::Encoder;
use super::flow::{Frames, PIPELINED, Pipe};

/// kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange（'420v'）：硬件编码器最喜欢的格式
const PIXEL_FORMAT_NV12: u32 = 0x3432_3076;
/// kCVPixelFormatType_420YpCbCr8BiPlanarFullRange（'420f'）：同样的排法，用满 0~255
const PIXEL_FORMAT_NV12_FULL: u32 = 0x3432_3066;

define_class!(
    // SAFETY: 只继承 NSObject，没有重写 dealloc
    #[unsafe(super(NSObject))]
    #[name = "P2PCLIScreenSink"]
    #[ivars = Arc<Frames>]
    struct Sink;

    unsafe impl NSObjectProtocol for Sink {}

    unsafe impl SCStreamOutput for Sink {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn did_output(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            // 屏幕没变化（idle）、黑屏等状态帧不带画面
            if let Some(image) = unsafe { sample.image_buffer() } {
                self.ivars().deliver(image);
            }
        }
    }

    unsafe impl SCStreamDelegate for Sink {
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn did_stop(&self, _stream: &SCStream, error: &NSError) {
            let message = error.localizedDescription().to_string();
            warn!("抓屏停止了：{message}");
            self.ivars().stop(message);
        }
    }
);

impl Sink {
    fn new(shared: Arc<Frames>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        unsafe { msg_send![super(this), init] }
    }
}

/// 屏幕的刷新率（Hz）。ProMotion 报 120；老的内建屏报 0（读不到），那时按 60 算
pub(crate) fn refresh_hz(id: CGDirectDisplayID) -> u32 {
    let mode = CGDisplayCopyDisplayMode(id);
    let hz = CGDisplayMode::refresh_rate(mode.as_deref());
    if hz.is_finite() && hz >= 1.0 { hz.round() as u32 } else { 0 }
}

/// 一块屏幕的像素尺寸（Retina 屏是实际像素，不是点）。
/// 显示模式读不到时（刚挂上的虚拟显示器有时这样）退回按像素读、再退回按点读
pub(crate) fn pixel_size(id: CGDirectDisplayID) -> (u32, u32) {
    // 自己建的虚拟屏：进程里先查过屏幕信息以后，系统不再更新新屏幕的模式（读到的是空的），按抓屏框架给的算
    if objc2_core_graphics::CGDisplayVendorNumber(id) == super::virtual_display::VENDOR
        && let Some(size) = screen_pixel_size(id)
    {
        return size;
    }
    let mode = CGDisplayCopyDisplayMode(id);
    let (w, h) = (CGDisplayMode::pixel_width(mode.as_deref()), CGDisplayMode::pixel_height(mode.as_deref()));
    if w > 0 && h > 0 {
        return (w as u32, h as u32);
    }
    let (w, h) = (objc2_core_graphics::CGDisplayPixelsWide(id), objc2_core_graphics::CGDisplayPixelsHigh(id));
    if w > 0 && h > 0 {
        return (w as u32, h as u32);
    }
    let b = objc2_core_graphics::CGDisplayBounds(id);
    (b.size.width.max(0.0) as u32, b.size.height.max(0.0) as u32)
}

pub(crate) fn online_display_ids() -> Vec<CGDirectDisplayID> {
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    let err = unsafe { CGGetOnlineDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err.0 != 0 {
        return Vec::new();
    }
    ids[..count as usize].to_vec()
}

pub(crate) fn active_display_ids() -> Vec<CGDirectDisplayID> {
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err.0 != 0 {
        return Vec::new();
    }
    ids[..count as usize].to_vec()
}

pub(crate) fn is_p2pcli_virtual_display(id: CGDirectDisplayID) -> bool {
    CGDisplayVendorNumber(id) == super::virtual_display::VENDOR
}

pub(crate) fn non_p2pcli_online_displays() -> Vec<CGDirectDisplayID> {
    online_display_ids().into_iter().filter(|&id| !is_p2pcli_virtual_display(id)).collect()
}

pub(crate) fn asleep_display_ids(ids: &[CGDirectDisplayID]) -> Vec<CGDirectDisplayID> {
    ids.iter().copied().filter(|&id| CGDisplayIsAsleep(id)).collect()
}

pub fn displays() -> Result<Vec<DisplayInfo>> {
    let mut ids = [0u32; 32];
    let mut count = 0u32;
    let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if err.0 != 0 {
        bail!("读不到屏幕列表（{}）", err.0);
    }
    let main = CGMainDisplayID();
    let mut external = 0;
    Ok(ids[..count as usize]
        .iter()
        .map(|&id| {
            let (width, height) = pixel_size(id);
            let name = if CGDisplayIsBuiltin(id) {
                "内建显示器".to_string()
            } else {
                external += 1;
                format!("显示器 {external}")
            };
            DisplayInfo { id: id.to_string(), name, width, height, primary: id == main, refresh_hz: refresh_hz(id), ..Default::default() }
        })
        .collect())
}

/// 等一个带完成回调的系统调用，最多等 timeout
pub(crate) fn wait<T: Send + 'static>(timeout: Duration, start: impl FnOnce(std::sync::mpsc::Sender<T>)) -> Result<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    start(tx);
    rx.recv_timeout(timeout).map_err(|_| anyhow!("系统没有及时响应"))
}

pub(crate) struct SendRetained<T>(pub(crate) T);
unsafe impl<T> Send for SendRetained<T> {}

fn shareable_content() -> Result<Retained<SCShareableContent>> {
    Ok(wait(Duration::from_secs(5), |tx| {
        let block = block2::RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = if content.is_null() {
                let message = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_default();
                Err(message)
            } else {
                Ok(SendRetained(unsafe { Retained::retain(content) }.unwrap()))
            };
            let _ = tx.send(result);
        });
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    })?
    .map_err(|e| anyhow!("读不到可以抓的屏幕：{e}"))?
    .0)
}

pub(crate) fn find_display(id: CGDirectDisplayID) -> Result<Retained<SCDisplay>> {
    let content = shareable_content()?;
    find_in(&content, id)
}

fn find_in(content: &SCShareableContent, id: CGDirectDisplayID) -> Result<Retained<SCDisplay>> {
    let displays = unsafe { content.displays() };
    displays
        .iter()
        .find(|d| unsafe { d.displayID() } == id)
        .ok_or_else(|| anyhow!("找不到这块屏幕，可能已经拔掉了"))
}

/// 抓屏时排除掉的窗口（隐私屏的遮挡窗口）：远程画面和截图里没有它们，看到的是底下的桌面
static EXCLUDED: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// 正在跑的抓屏底层句柄：退出或同步停止时通过取走 Option<StreamResources> 立刻释放 SCStream/Sink/DispatchQueue
struct StreamResources {
    stream: Retained<SCStream>,
    _sink: Retained<Sink>,
    _queue: DispatchRetained<DispatchQueue>,
}

unsafe impl Send for StreamResources {}

/// 正在跑的抓屏：排除的窗口变了要更新它们的过滤，退出时也要同步停掉并立刻释放底层句柄
struct LiveStream {
    key: u64,
    display_id: CGDirectDisplayID,
    resources: Arc<Mutex<Option<StreamResources>>>,
    frames: Arc<Frames>,
    stopped: Arc<AtomicBool>,
}
static STREAMS: Mutex<Vec<LiveStream>> = Mutex::new(Vec::new());
static NEXT_STREAM: AtomicU64 = AtomicU64::new(1);

/// 抓这块屏幕、排除掉隐私屏窗口的过滤
/// 抓屏框架眼里这块屏幕的像素：范围（点）× 每点几个像素（macOS 14 起才有，老系统是空）
pub(crate) fn screen_pixel_size(id: CGDirectDisplayID) -> Option<(u32, u32)> {
    objc2::rc::autoreleasepool(|_| {
        let filter = content_filter(id).ok()?;
        if !filter.respondsToSelector(objc2::sel!(pointPixelScale)) {
            return None;
        }
        let (rect, scale) = unsafe { (filter.contentRect(), filter.pointPixelScale() as f64) };
        let size = ((rect.size.width * scale).round() as u32, (rect.size.height * scale).round() as u32);
        (size.0 > 0 && size.1 > 0).then_some(size)
    })
}

pub(crate) fn content_filter(id: CGDirectDisplayID) -> Result<Retained<SCContentFilter>> {
    objc2::rc::autoreleasepool(|_| {
        let content = shareable_content()?;
        let display = find_in(&content, id)?;
        let excluded = EXCLUDED.lock().unwrap().clone();
        let windows: Vec<Retained<SCWindow>> = if excluded.is_empty() {
            Vec::new()
        } else {
            unsafe { content.windows() }.iter().filter(|w| excluded.contains(&unsafe { w.windowID() })).collect()
        };
        let windows = NSArray::from_retained_slice(&windows);
        Ok(unsafe { SCContentFilter::initWithDisplay_excludingWindows(SCContentFilter::alloc(), &display, &windows) })
    })
}

/// 抓屏时多排除、少排除一些窗口，正在跑的抓屏都换上新的过滤（等它们换好再返回）。
/// 窗口要已经在屏幕上（系统才列得出来）
pub(crate) fn set_excluded(add: &[u32], remove: &[u32]) {
    {
        let mut ex = EXCLUDED.lock().unwrap();
        ex.retain(|id| !remove.contains(id));
        ex.extend(add.iter().filter(|id| !remove.contains(id)));
    }
    let streams: Vec<(CGDirectDisplayID, SendRetained<Retained<SCStream>>)> = STREAMS
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| {
            let guard = e.resources.lock().unwrap();
            guard.as_ref().map(|r| (e.display_id, SendRetained(r.stream.clone())))
        })
        .collect();
    for (id, stream) in streams {
        let filter = match content_filter(id) {
            Ok(f) => f,
            Err(e) => {
                warn!(display = id, "抓屏换过滤失败：{e:#}");
                continue;
            }
        };
        let done = wait(Duration::from_secs(3), |tx| {
            let block = block2::RcBlock::new(move |error: *mut NSError| {
                let _ = tx.send(unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string()));
            });
            unsafe { stream.0.updateContentFilter_completionHandler(&filter, Some(&block)) };
        });
        match done {
            Ok(None) => {}
            Ok(Some(e)) => warn!(display = id, "抓屏换过滤失败：{e}"),
            Err(e) => warn!(display = id, "抓屏换过滤失败：{e:#}"),
        }
    }
}

/// 长边超过这么多（5K、6K 屏的原生分辨率）要先试开一下编码器：H.265 硬件编码器才编得了，开不了就缩到这么大
const LARGE_LONG_EDGE: u32 = 3840;

/// 这块屏幕自己的色彩空间是不是广色域（Display P3 等）：
/// 只有屏幕本身是广色域时按 P3 抓才有意义；普通 sRGB 外接屏 / 虚拟屏按 P3 抓不会多出任何颜色，
/// 反而压缩 8 位 sRGB 色阶并容易触发观看端解码器的 P3 兼容性色偏
pub(crate) fn display_is_wide_gamut(id: CGDirectDisplayID) -> bool {
    CGDisplayCopyColorSpace(id).is_wide_gamut_rgb()
}

/// 按长边上限等比缩小，宽高取偶数（H.264 要求）
fn fit(w: u32, h: u32, max_long_edge: u32) -> (u32, u32) {
    let long = w.max(h).max(1);
    let scale = (max_long_edge as f64 / long as f64).min(1.0);
    let even = |v: f64| ((v.round() as u32) & !1).max(2);
    (even(w as f64 * scale), even(h as f64 * scale))
}

pub struct MacCapture {
    /// 在 [`STREAMS`] 里的编号
    key: u64,
    display_id: CGDirectDisplayID,
    resources: Arc<Mutex<Option<StreamResources>>>,
    frames: Arc<Frames>,
    stopped: Arc<AtomicBool>,
}

// SCStream 等对象只在创建和停止时碰，系统允许跨线程调用
unsafe impl Send for MacCapture {}
unsafe impl Sync for MacCapture {}

impl MacCapture {
    pub fn start(opts: CaptureOptions) -> Result<Self> {
        let id: CGDirectDisplayID = opts.display.parse().context("屏幕编号不对")?;
        let filter = content_filter(id)?;
        let (pw, ph) = pixel_size(id);
        let (mut width, mut height) = fit(pw, ph, opts.max_long_edge);
        // 只有观看方与本机屏幕双方都是广色域时才按 Display P3 抓，兑现 CaptureOptions::wide_gamut 的约定
        let p3 = opts.wide_gamut && display_is_wide_gamut(id);
        let mut encoder = None;
        // 5K、6K 的原生分辨率：只有 H.265 硬件编码器编得了（H.264 最多 4096 宽，观看方也多半解不了）。
        // 先开好留给编码线程用，开不了就缩到 3840
        if width.max(height) > LARGE_LONG_EDGE {
            match Encoder::open_hevc(width as usize, height as usize, opts.fps, opts.bitrate, p3) {
                Ok(enc) if opts.codec == VideoCodec::H265 => encoder = Some(enc),
                result => {
                    if let Err(e) = result {
                        warn!(width, height, "编不了原生分辨率，缩到 {LARGE_LONG_EDGE}：{e:#}");
                    }
                    (width, height) = fit(pw, ph, LARGE_LONG_EDGE);
                }
            }
        }

        let config = unsafe { SCStreamConfiguration::new() };
        unsafe {
            config.setWidth(width as usize);
            config.setHeight(height as usize);
            config.setPixelFormat(if opts.full_range { PIXEL_FORMAT_NV12_FULL } else { PIXEL_FORMAT_NV12 });
            config.setColorMatrix(kCGDisplayStreamYCbCrMatrix_ITU_R_709_2);
            // Mac 内建屏多是广色域（Display P3），但外接普通显示器多是 sRGB：只有双方都支持广色域才按 P3 抓，
            // 否则让系统抓屏时直接输出 sRGB，避免白做色域转换或触发观看端解码器丢 P3 标记造成二次偏色
            config.setColorSpaceName(if p3 { kCGColorSpaceDisplayP3 } else { kCGColorSpaceSRGB });
            // macOS 15+ 显式锁定 SDR 动态范围，防止 Liquid Retina XDR 等 EDR 屏把 HDR 色调映射带进 8 位 SDR 码流
            if config.respondsToSelector(objc2::sel!(setCaptureDynamicRange:)) {
                config.setCaptureDynamicRange(SCCaptureDynamicRange::SDR);
            }
            // macOS 14+ 显式要求最佳采集分辨率，与 Sunshine / OBS 的 ScreenCaptureKit 配置保持一致
            if config.respondsToSelector(objc2::sel!(setCaptureResolution:)) {
                config.setCaptureResolution(SCCaptureResolutionType::Best);
            }
            // 最短间隔比一帧短一成：正好卡在 1/60 秒时，屏幕刷新稍微早一点的那帧会被系统扔掉（120 Hz 的屏幕
            // 上隔一帧取一帧，抖一下就变成隔两帧），帧率到不了 60。短一成以后最多比 fps 多一成
            config.setMinimumFrameInterval(CMTime::new(9, 10 * opts.fps.max(1) as i32));
            // 能单独读指针时不画进画面：观看方用本机的系统指针画，跟手
            config.setShowsCursor(opts.show_cursor);
            config.setScalesToFit(true);
            // 流水线最多同时占住 5 帧缓冲（2 帧在编 + 1 帧待编 + 1 帧末帧留底 + 1 帧回调交接），
            // 参照 Sunshine / OBS 将队列深度设为 8，避免 WindowServer 侧缓冲枯竭丢帧
            config.setQueueDepth(8);
        }
        let color = ColorFormat { full_range: opts.full_range, primaries: if p3 { Primaries::P3 } else { Primaries::Bt709 }, ..Default::default() };
        let pipe = Pipe { encoder, fps: opts.fps, codec: opts.codec, p3 };
        let frames = Frames::start(pipe, color, opts.bitrate, PIPELINED)?;
        let sink = Sink::new(frames.clone());
        let queue = DispatchQueue::new("cn.p2pcli.screen", None);
        let delegate = ProtocolObject::from_ref(&*sink);
        let stream = unsafe { SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &config, Some(delegate)) };
        unsafe {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(ProtocolObject::from_ref(&*sink), SCStreamOutputType::Screen, Some(&queue))
                .map_err(|e| anyhow!("抓屏开不起来：{}", e.localizedDescription()))?;
        }
        let started = wait(Duration::from_secs(5), |tx| {
            let block = block2::RcBlock::new(move |error: *mut NSError| {
                let result = match unsafe { error.as_ref() } {
                    Some(e) => Err(e.localizedDescription().to_string()),
                    None => Ok(()),
                };
                let _ = tx.send(result);
            });
            unsafe { stream.startCaptureWithCompletionHandler(Some(&block)) };
        })?;
        if let Err(e) = started {
            bail!("抓屏开不起来：{e}");
        }
        info!(display = id, width, height, fps = opts.fps, p3, full_range = opts.full_range, "开始抓屏");
        let key = NEXT_STREAM.fetch_add(1, Ordering::Relaxed);
        let stopped = Arc::new(AtomicBool::new(false));
        let resources = Arc::new(Mutex::new(Some(StreamResources {
            stream,
            _sink: sink,
            _queue: queue,
        })));
        STREAMS.lock().unwrap().push(LiveStream {
            key,
            display_id: id,
            resources: resources.clone(),
            frames: frames.clone(),
            stopped: stopped.clone(),
        });
        Ok(MacCapture { key, display_id: id, resources, frames, stopped })
    }
}

fn stop_capture_once(
    stopped: &AtomicBool,
    resources: &Mutex<Option<StreamResources>>,
    frames: &Frames,
    display_id: CGDirectDisplayID,
) -> bool {
    if stopped.swap(true, Ordering::AcqRel) {
        return false;
    }
    let res = resources.lock().unwrap().take();
    if let Some(res) = res {
        let started = Instant::now();
        let stop_res = wait(Duration::from_millis(1500), |tx| {
            let block = block2::RcBlock::new(move |error: *mut NSError| {
                let result = match unsafe { error.as_ref() } {
                    Some(e) => Err(e.localizedDescription().to_string()),
                    None => Ok(()),
                };
                let _ = tx.send(result);
            });
            unsafe { res.stream.stopCaptureWithCompletionHandler(Some(&block)) };
        });
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match stop_res {
            Ok(Ok(())) => info!(display = display_id, elapsed_ms, "同步停止 SCStream 完成"),
            Ok(Err(e)) => warn!(display = display_id, elapsed_ms, "同步停止 SCStream 返回错误：{e}"),
            Err(e) => warn!(display = display_id, elapsed_ms, "等待 SCStream 停止完成回调超时：{e:#}"),
        }
        frames.close();
        objc2::rc::autoreleasepool(|_| drop(res));
    } else {
        frames.close();
    }
    true
}

/// 同步停止当前全部活跃的 `SCStream`，确保在销毁任何 `CGVirtualDisplay` 前采流管线与 IOSurface 引用已彻底释放。
pub(crate) fn stop_all_streams_sync() -> usize {
    let entries = {
        let mut guard = STREAMS.lock().unwrap();
        std::mem::take(&mut *guard)
    };
    let mut stopped_count = 0usize;
    for entry in entries {
        if stop_capture_once(&entry.stopped, &entry.resources, &entry.frames, entry.display_id) {
            stopped_count += 1;
        }
    }
    stopped_count
}

impl Drop for MacCapture {
    fn drop(&mut self) {
        STREAMS.lock().unwrap().retain(|e| e.key != self.key);
        stop_capture_once(&self.stopped, &self.resources, &self.frames, self.display_id);
        debug!(display = self.display_id, "MacCapture 已清理");
    }
}

impl ScreenCapture for MacCapture {
    fn next_frame(&self) -> BoxFuture<Result<EncodedFrame>> {
        self.frames.next_frame()
    }

    fn request_keyframe(&self) {
        self.frames.request_keyframe();
    }

    fn request_crisp_frame(&self, boost_bitrate: u32) {
        self.frames.request_crisp_frame(boost_bitrate);
    }

    fn set_bitrate(&self, bps: u32) {
        self.frames.set_bitrate(bps);
    }

    fn set_expected_fps(&self, fps: u32) {
        self.frames.set_expected_fps(fps);
    }

    fn color(&self) -> ColorFormat {
        self.frames.color()
    }

    fn stats(&self) -> Option<CaptureStats> {
        Some(self.frames.stats())
    }

    fn encoder(&self) -> Option<p2pcli_core::screen::EncoderInfo> {
        self.frames.encoder()
    }
}

#[cfg(test)]
mod tests {
    use objc2_core_graphics::{CGColorSpace, kCGColorSpaceDisplayP3, kCGColorSpaceSRGB};

    use super::fit;

    #[test]
    fn fit_keeps_aspect_and_even() {
        assert_eq!(fit(2880, 1800, 1920), (1920, 1200));
        assert_eq!(fit(1280, 720, 1920), (1280, 720));
        assert_eq!(fit(3025, 1965, 1920), (1920, 1246));
        // 清晰档不缩小：5K 屏原样
        assert_eq!(fit(5120, 2880, 8192), (5120, 2880));
    }

    #[test]
    fn wide_gamut_detection_distinguishes_p3_and_srgb() {
        let p3 = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceDisplayP3 })).expect("Display P3 colorspace");
        let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).expect("sRGB colorspace");
        assert!(p3.is_wide_gamut_rgb());
        assert!(!srgb.is_wide_gamut_rgb());
    }
}
