//! VideoToolbox 硬件 H.264 编码：低延迟码率控制、不重排帧（没有 B 帧）、只在要求时出关键帧。
//! 输入是 ScreenCaptureKit 给的 IOSurface 像素缓冲，硬件直接读，不拷贝。

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Result, anyhow, bail};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, kCFBooleanTrue,
};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetDimensions, kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
    CMVideoFormatDescriptionGetH264ParameterSetAtIndex, kCMSampleAttachmentKey_NotSync, kCMTimeInvalid,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBufferGetHeight, CVPixelBufferGetWidth, kCVImageBufferColorPrimaries_ITU_R_709_2,
    kCVImageBufferColorPrimaries_P3_D65,
    kCVImageBufferTransferFunction_sRGB, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSessionCopyProperty, VTSessionSetProperty,
    kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder, kVTCompressionPropertyKey_AllowFrameReordering,
    kVTCompressionPropertyKey_AverageBitRate, kVTCompressionPropertyKey_ColorPrimaries,
    kVTCompressionPropertyKey_DataRateLimits, kVTCompressionPropertyKey_ExpectedFrameRate,
    kVTCompressionPropertyKey_MaxKeyFrameInterval, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
    kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, kVTCompressionPropertyKey_ProfileLevel,
    kVTCompressionPropertyKey_Quality, kVTCompressionPropertyKey_RealTime, kVTCompressionPropertyKey_TransferFunction,
    kVTCompressionPropertyKey_YCbCrMatrix, kVTEncodeFrameOptionKey_ForceKeyFrame,
    kVTProfileLevel_H264_ConstrainedHigh_AutoLevel, kVTProfileLevel_H264_High_AutoLevel, kVTProfileLevel_HEVC_Main_AutoLevel,
    kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder,
    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};
use p2pcli_core::screen::{EncodedFrame, VideoCodec, avcc_config, hevc_config};
use tokio::sync::oneshot;
use tracing::{info, warn};


/// 'avc1'
const CODEC_H264: u32 = 0x6176_6331;
/// 'hvc1'
const CODEC_HEVC: u32 = 0x6876_6331;
/// 高分辨率 HEVC 像素阈值（高于 1080p / 1920×1242 的 2.5K/Retina/4K/5K 画面）：
/// 在 Apple Silicon（尤其是 M1 系列）上，给高像素 HEVC 启用 EnableLowLatencyRateControl 会让 VideoToolbox
/// 编码吞吐被压死在约 48 fps（单帧延迟 ~40 ms）；关闭该开关同时保留 RealTime=true、AllowFrameReordering=false、
/// PrioritizeEncodingSpeedOverQuality=true 与 DataRateLimits 后，M1 Max 在 3456×2234 下可跑满 60 fps（延迟 ~15 ms），
/// 而 1080p 及以下仍保留低延迟码控以兼顾弱网低码率场景
const HIGH_RES_HEVC_PIXELS: usize = 2_500_000;

fn should_skip_low_latency(codec: VideoCodec, width: usize, height: usize) -> bool {
    codec == VideoCodec::H265 && width.saturating_mul(height) > HIGH_RES_HEVC_PIXELS
}

/// 一帧的编码结果（编好、编码器丢了这帧、出错）交给它，正好一次，多半在 VideoToolbox 自己的线程上
pub type Reply = Box<dyn FnOnce(Result<Option<EncodedFrame>>) + Send>;

/// 编码回调要用的东西；回调在 VideoToolbox 自己的线程上跑
struct Context {
    /// 还在编码器里的帧：编号（当作 sourceFrameRefcon 传进去）和它的回调。可以同时有好几帧
    pending: Mutex<VecDeque<(usize, Reply)>>,
    next_id: AtomicUsize,
    /// 实际在用的格式：取解码配置时 H.264 和 H.265 不一样
    codec: VideoCodec,
}

pub struct Encoder {
    session: CFRetained<VTCompressionSession>,
    ctx: *mut Context,
    width: usize,
    height: usize,
    expected_fps: u32,
    bitrate: u32,
    crisp: bool,
    /// 实际用的格式（要 H.265 开不了时是 H.264）
    pub(super) codec: VideoCodec,
    /// 显卡硬件编码；假是系统的软件编码器
    pub(super) hardware: bool,
}

unsafe impl Send for Encoder {}

fn set(session: &VTCompressionSession, key: &CFString, value: &CFType) -> i32 {
    unsafe { VTSessionSetProperty(session.as_ref(), key, Some(value)) }
}

fn num(v: i32) -> CFRetained<CFNumber> {
    CFNumber::new_i32(v)
}

impl Encoder {
    /// 要 H.265 时先开 HEVC 硬件编码器（Apple 芯片、带 T2 的 Mac 才有），开不了就退回 H.264。
    /// hw_only：H.264 也只要硬件编码器（4:4:4 的画面有三倍高，软件编不动）
    pub(super) fn new(width: usize, height: usize, fps: u32, bitrate: u32, codec: VideoCodec, p3: bool, hw_only: bool) -> Result<Self> {
        if codec == VideoCodec::H265 {
            match Self::open(width, height, fps, bitrate, VideoCodec::H265, p3, hw_only) {
                Ok(enc) => return Ok(enc),
                Err(e) => warn!("开不了 H.265 硬件编码器，改用 H.264：{e:#}"),
            }
        }
        Self::open(width, height, fps, bitrate, VideoCodec::H264, p3, hw_only)
    }

    /// 只开 H.265 硬件编码器，不退回 H.264：5K 以上的大画面只有它编得了
    pub(super) fn open_hevc(width: usize, height: usize, fps: u32, bitrate: u32, p3: bool) -> Result<Self> {
        Self::open(width, height, fps, bitrate, VideoCodec::H265, p3, true)
    }

    /// p3：画面是按 Display P3 抓的，码流里标 P3 原色
    fn open(width: usize, height: usize, fps: u32, bitrate: u32, codec: VideoCodec, p3: bool, hw_only: bool) -> Result<Self> {
        let hevc = codec == VideoCodec::H265;
        let ctx = Box::into_raw(Box::new(Context { pending: Mutex::new(VecDeque::new()), next_id: AtomicUsize::new(1), codec }));
        let t = CFBoolean::new(true);
        // 先要硬件编码器 + 低延迟码率控制；老机器不支持时退到“能用硬件就用”
        let specs: [Vec<(&CFString, &CFBoolean)>; 3] = unsafe {
            [
                vec![
                    (kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder, t),
                    (kVTVideoEncoderSpecification_EnableLowLatencyRateControl, t),
                ],
                vec![(kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder, t)],
                vec![(kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder, t)],
            ]
        };
        let mut created = None;
        let mut last = 0;
        // H.265 只用硬件编码器（前两种）：软件编 H.265 太慢，不如退回 H.264
        let tries = if hevc || hw_only { &specs[..2] } else { &specs[..] };
        // 测试里比较用：P2PCLI_TEST_VT=nolowlat 强制不开，P2PCLI_TEST_VT=force_lowlat 强制开；
        // 默认高分辨率 HEVC（>250 万像素）跳过 EnableLowLatencyRateControl 以解锁 60 fps 硬件吞吐
        let test_vt = if cfg!(test) { std::env::var("P2PCLI_TEST_VT").ok() } else { None };
        let skip = if test_vt.as_deref().is_some_and(|v| v.contains("nolowlat")) {
            1
        } else if test_vt.as_deref().is_some_and(|v| v.contains("force_lowlat")) {
            0
        } else {
            usize::from(should_skip_low_latency(codec, width, height))
        };
        for (n, spec) in tries.iter().enumerate().skip(skip) {
            let keys: Vec<&CFString> = spec.iter().map(|(k, _)| *k).collect();
            let values: Vec<&CFBoolean> = spec.iter().map(|(_, v)| *v).collect();
            let dict = CFDictionary::from_slices(&keys, &values);
            let mut out: *mut VTCompressionSession = ptr::null_mut();
            let status = unsafe {
                VTCompressionSession::create(
                    None,
                    width as i32,
                    height as i32,
                    if hevc { CODEC_HEVC } else { CODEC_H264 },
                    Some(dict.as_opaque()),
                    None,
                    None,
                    Some(on_encoded),
                    ctx.cast(),
                    NonNull::from(&mut out),
                )
            };
            if status == 0
                && let Some(p) = NonNull::new(out)
            {
                if n > skip {
                    warn!(step = n, "硬件编码器不支持低延迟模式，退一步用");
                }
                created = Some((unsafe { CFRetained::from_raw(p) }, n == 0, n));
                break;
            }
            last = status;
        }
        let Some((session, low_latency, step)) = created else {
            drop(unsafe { Box::from_raw(ctx) });
            bail!("开不了 {} 硬件编码器（{last}）", if hevc { "H.265" } else { "H.264" });
        };


        unsafe {
            set(&session, kVTCompressionPropertyKey_RealTime, CFBoolean::new(true));
            set(&session, kVTCompressionPropertyKey_AllowFrameReordering, CFBoolean::new(false));
            if hevc {
                set(&session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_HEVC_Main_AutoLevel);
            } else {
                let profile = if low_latency { kVTProfileLevel_H264_ConstrainedHigh_AutoLevel } else { kVTProfileLevel_H264_High_AutoLevel };
                if set(&session, kVTCompressionPropertyKey_ProfileLevel, profile) != 0 {
                    set(&session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_AutoLevel);
                }
            }
            // 关键帧只在要的时候出（刚开始、解码出错、恢复直连）：可靠传输不会丢帧，定期关键帧只会白占带宽
            set(&session, kVTCompressionPropertyKey_MaxKeyFrameInterval, &num(i32::MAX / 2));
            set(&session, kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, &num(24 * 3600));
            set(&session, kVTCompressionPropertyKey_ExpectedFrameRate, &num(fps as i32));
            set(&session, kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, CFBoolean::new(true));
            set(&session, kVTCompressionPropertyKey_ColorPrimaries, if p3 { kCVImageBufferColorPrimaries_P3_D65 } else { kCVImageBufferColorPrimaries_ITU_R_709_2 });
            // 电脑屏幕用的是 sRGB 曲线，不是电视的 BT.709 曲线：标错了解码端的明暗会不一样
            set(&session, kVTCompressionPropertyKey_TransferFunction, kCVImageBufferTransferFunction_sRGB);
            set(&session, kVTCompressionPropertyKey_YCbCrMatrix, kCVImageBufferYCbCrMatrix_ITU_R_709_2);
        }
        // 前两种要求硬件编码器；最后一种“能用硬件就用”，问一下系统实际用的是不是硬件
        let hardware = step < 2 || unsafe {
            let mut value: *const CFType = ptr::null();
            let status = VTSessionCopyProperty(
                session.as_ref(),
                kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder,
                None,
                &mut value as *mut *const CFType as *mut c_void,
            );
            let used = status == 0 && kCFBooleanTrue.is_some_and(|t| ptr::eq(t as *const CFBoolean as *const c_void, value as *const c_void));
            if !value.is_null() {
                drop(CFRetained::from_raw(NonNull::new_unchecked(value as *mut CFType)));
            }
            used
        };
        let initial_fps = fps.max(1);
        let mut enc = Encoder { session, ctx, width, height, expected_fps: initial_fps, bitrate: 0, crisp: false, codec, hardware };
        enc.set_bitrate(bitrate);
        unsafe { enc.session.prepare_to_encode_frames() };
        info!(width, height, fps = initial_fps, bitrate, low_latency, codec = ?codec, "硬件编码器已就绪");
        Ok(enc)
    }

    fn set_crisp(&mut self, on: bool) {
        if on == self.crisp {
            return;
        }
        self.crisp = on;
        unsafe {
            set(&self.session, kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, CFBoolean::new(!on));
            let quality = CFNumber::new_f64(if on { 0.95 } else { 0.82 });
            set(&self.session, kVTCompressionPropertyKey_Quality, &quality);
        }
    }

    fn apply_bitrate(&self, bitrate: u32) {
        unsafe {
            set(&self.session, kVTCompressionPropertyKey_AverageBitRate, &num(bitrate as i32));
            // 2 秒窗口内允许 2.0 倍突发，避免一帧大关键帧把紧随其后的 P 帧码率桶彻底饿死
            let limit_bytes = ((bitrate as f64) * 2.0 * 2.0 / 8.0).clamp(1.0, i32::MAX as f64) as i32;
            let bytes = num(limit_bytes);
            let secs = num(2);
            let limits = CFArray::from_objects(&[&*bytes, &*secs]);
            set(&self.session, kVTCompressionPropertyKey_DataRateLimits, limits.as_ref());
        }
    }

    fn set_expected_fps(&mut self, fps: u32) {
        let fps = fps.max(1);
        if fps == self.expected_fps {
            return;
        }
        self.expected_fps = fps;
        unsafe {
            set(&self.session, kVTCompressionPropertyKey_ExpectedFrameRate, &num(fps as i32));
        }
        // 更新期望帧率后主动重设码率，促使 VideoToolbox 低延迟码控按新帧率重算每帧预算
        if self.bitrate > 0 {
            self.apply_bitrate(self.bitrate);
        }
    }

    fn set_bitrate(&mut self, bitrate: u32) {
        if bitrate == self.bitrate {
            return;
        }
        self.bitrate = bitrate;
        self.apply_bitrate(bitrate);
    }

    /// 把一帧送进编码器（尺寸变了就重建），返回等结果的接收端。只在一个线程上调
    #[allow(clippy::too_many_arguments)]
    pub fn encode(slot: &mut Option<Encoder>, image: &CVImageBuffer, pts: CMTime, fps: u32, bitrate: u32, key: bool, codec: VideoCodec, p3: bool) -> Result<oneshot::Receiver<Result<Option<EncodedFrame>>>> {
        let (tx, rx) = oneshot::channel();
        Self::submit(slot, image, pts, fps, bitrate, key, codec, p3, Box::new(move |r| {
            let _ = tx.send(r);
        }))?;
        Ok(rx)
    }

    /// 把一帧送进编码器（尺寸变了就重建），不等结果：上一帧还在编时就能送下一帧，结果按送进去的顺序回来。
    /// 返回错误（编码器开不起来）时 reply 不会被调；返回成功时 reply 正好被调一次，
    /// 送不进去也算（这时编码器坏了，已经扔掉，下次重建）。只在一个线程上调
    #[allow(clippy::too_many_arguments)]
    pub fn submit(slot: &mut Option<Encoder>, image: &CVImageBuffer, pts: CMTime, fps: u32, bitrate: u32, key: bool, codec: VideoCodec, p3: bool, reply: Reply) -> Result<()> {
        Self::submit_crisp(slot, image, pts, fps, bitrate, key, false, codec, p3, reply)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn submit_crisp(slot: &mut Option<Encoder>, image: &CVImageBuffer, pts: CMTime, fps: u32, bitrate: u32, key: bool, crisp: bool, codec: VideoCodec, p3: bool, reply: Reply) -> Result<()> {
        let (w, h) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
        let mut key = key;
        if slot.as_ref().is_none_or(|e| e.width != w || e.height != h) {
            *slot = None;
            *slot = Some(Encoder::new(w, h, fps, bitrate, codec, p3, false)?);
            key = true;
        }
        let enc = slot.as_mut().unwrap();
        let effective_fps = fps.max(1);
        enc.set_crisp(crisp);
        enc.set_expected_fps(effective_fps);
        enc.set_bitrate(bitrate);
        let ctx = unsafe { &*enc.ctx };
        let id = ctx.next_id.fetch_add(1, Ordering::Relaxed);
        ctx.pending.lock().unwrap().push_back((id, reply));
        let props = key.then(|| unsafe {
            CFDictionary::<CFString, CFBoolean>::from_slices(&[kVTEncodeFrameOptionKey_ForceKeyFrame], &[CFBoolean::new(true)])
        });
        let duration = unsafe { CMTime::new(1, effective_fps as i32) };
        let mut flags = VTEncodeInfoFlags(0);
        let status = unsafe {
            enc.session.encode_frame(image, pts, duration, props.as_deref().map(|d| d.as_opaque()), id as *mut c_void, &mut flags)
        };
        if status != 0 {
            // 回调可能已经带着错误来过了；没来过就在这里回
            let reply = ctx.take(id);
            // 编码器坏了就重建（扔掉时会等别的在编的帧都回调完）
            *slot = None;
            if let Some(reply) = reply {
                reply(Err(anyhow!("硬件编码失败（{status}）")));
            }
        }
        Ok(())
    }
}

impl Context {
    fn take(&self, id: usize) -> Option<Reply> {
        let mut pending = self.pending.lock().unwrap();
        let at = pending.iter().position(|(i, _)| *i == id)?;
        pending.remove(at).map(|(_, r)| r)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // 先等在编的帧都回调完，再作废、放掉回调用的上下文，免得回调还在别的线程上读它
        unsafe {
            self.session.complete_frames(kCMTimeInvalid);
            self.session.invalidate();
        }
        // 作废以后不会再有回调，可以放掉；万一还有没回的，按丢帧回掉
        let ctx = unsafe { Box::from_raw(self.ctx) };
        let left: Vec<_> = ctx.pending.lock().unwrap().drain(..).collect();
        for (_, reply) in left {
            reply(Ok(None));
        }
    }
}

unsafe extern "C-unwind" fn on_encoded(refcon: *mut c_void, frame: *mut c_void, status: i32, _flags: VTEncodeInfoFlags, sample: *mut CMSampleBuffer) {
    let ctx = unsafe { &*(refcon as *const Context) };
    let result = if status != 0 {
        Err(anyhow!("硬件编码失败（{status}）"))
    } else if let Some(sample) = unsafe { sample.as_ref() } {
        extract(sample, ctx.codec).map(Some)
    } else {
        Ok(None)
    };
    // 锁只在取回调时拿着：回调里可能还会碰别的锁
    if let Some(reply) = ctx.take(frame as usize) {
        reply(result);
    }
}

fn is_key(sample: &CMSampleBuffer) -> bool {
    let Some(array) = (unsafe { sample.sample_attachments_array(false) }) else { return true };
    let array: CFRetained<CFArray<CFDictionary<CFString, CFType>>> = unsafe { CFRetained::cast_unchecked(array) };
    let Some(dict) = array.get(0) else { return true };
    match dict.get(unsafe { kCMSampleAttachmentKey_NotSync }) {
        Some(v) => !unsafe { kCFBooleanTrue }.is_some_and(|t| ptr::eq(t as *const CFBoolean as *const c_void, &*v as *const CFType as *const c_void)),
        None => true,
    }
}

fn parameter_set(fd: &CMFormatDescription, index: usize) -> Result<Vec<u8>> {
    let mut p: *const u8 = ptr::null();
    let mut len = 0usize;
    let status = unsafe { CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fd, index, &mut p, &mut len, ptr::null_mut(), ptr::null_mut()) };
    if status != 0 || p.is_null() {
        bail!("读不到 H.264 参数集（{status}）");
    }
    Ok(unsafe { std::slice::from_raw_parts(p, len) }.to_vec())
}

/// H.265 的解码配置：系统的格式描述里直接带着 hvcC
fn hvcc(fd: &CMFormatDescription) -> Result<Vec<u8>> {
    let atoms = unsafe { fd.extension(kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms) }
        .ok_or_else(|| anyhow!("H.265 关键帧没有 hvcC"))?;
    let atoms: CFRetained<CFDictionary<CFString, CFData>> = unsafe { CFRetained::cast_unchecked(atoms) };
    let data = atoms.get(&CFString::from_static_str("hvcC")).ok_or_else(|| anyhow!("H.265 关键帧没有 hvcC"))?;
    Ok(data.to_vec())
}

fn extract(sample: &CMSampleBuffer, codec: VideoCodec) -> Result<EncodedFrame> {
    let block = unsafe { sample.data_buffer() }.ok_or_else(|| anyhow!("编码结果是空的"))?;
    let len = unsafe { block.data_length() };
    let mut data = vec![0u8; len];
    let status = unsafe { block.copy_data_bytes(0, len, NonNull::new(data.as_mut_ptr().cast()).unwrap()) };
    if status != 0 {
        bail!("读编码结果失败（{status}）");
    }
    let key = is_key(sample);
    let config = if key {
        let fd = unsafe { sample.format_description() }.ok_or_else(|| anyhow!("关键帧没有格式描述"))?;
        let dims = unsafe { CMVideoFormatDescriptionGetDimensions(&fd) };
        Some(match codec {
            VideoCodec::H265 => hevc_config(&hvcc(&fd)?, dims.width as u32, dims.height as u32)?,
            VideoCodec::H264 => {
                let sps = parameter_set(&fd, 0)?;
                let pps = parameter_set(&fd, 1)?;
                avcc_config(&sps, &pps, dims.width as u32, dims.height as u32)?
            }
        })
    } else {
        None
    };
    let pts: CMTime = unsafe { sample.presentation_time_stamp() };
    let ts_us = if pts.timescale > 0 { (pts.value as i128 * 1_000_000 / pts.timescale as i128) as u64 } else { 0 };
    Ok(EncodedFrame { key, ts_us, data, config })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use p2pcli_core::screen::VideoCodec;

    use super::super::pack::tests::Scene;
    use super::*;

    /// 硬件编码器编系统给的那种 NV12 画面：出关键帧和解码配置，记一下每帧多久。
    /// 要 GPU 和硬件编码器：cargo test -p p2pcli-screen -- --ignored nv12_encode --nocapture
    #[test]
    #[ignore = "要 GPU 和硬件编码器"]
    fn nv12_encode() {
        let mut scene = Scene::new();
        for (codec, w, h) in [(VideoCodec::H265, 1920, 1080), (VideoCodec::H265, 3840, 2160), (VideoCodec::H264, 1920, 1080)] {
            let mut slot = None;
            let mut config = None;
            let mut spent = Duration::ZERO;
            for i in 0..20 {
                let image = scene.render_nv12(w, h);
                let t = Instant::now();
                let rx = Encoder::encode(&mut slot, &image, unsafe { CMTime::new(i, 60) }, 60, 40_000_000, i == 0, codec, false).unwrap();
                let Some(f) = rx.blocking_recv().unwrap().unwrap() else { continue };
                if i > 0 {
                    spent += t.elapsed();
                }
                if let Some(c) = f.config {
                    config.get_or_insert(c);
                }
            }
            let c = config.expect("没出关键帧");
            println!("{codec:?} {w}×{h}：{} {}×{}，每帧 {:?}", c.codec, c.width, c.height, spent / 19);
            assert_eq!((c.width, c.height), (w as u32, h as u32));
            assert!(!c.chroma444, "Mac 只有 4:2:0");
        }
    }

    /// 验证动态更新 ExpectedFrameRate 后，20 fps 低码率下 VideoToolbox 能用足单帧预算（不再按 60 fps 饿死）
    /// cargo test -p p2pcli-screen --lib -- --ignored nv12_encode_dynamic_expected_fps --nocapture
    #[test]
    #[ignore = "要 GPU 和硬件编码器"]
    fn nv12_encode_dynamic_expected_fps() {
        let mut scene = Scene::new();
        let (w, h) = (1920, 1080);
        let bitrate = 1_500_000u32;

        // 对照 A：仍按 60 fps 报 ExpectedFrameRate 但实际只按 20 fps 送帧（旧行为）
        let mut slot_fixed = Some(Encoder::new(w, h, 60, bitrate, VideoCodec::H265, false, false).unwrap());
        let mut bytes_fixed = 0usize;
        for i in 0..30 {
            let image = scene.render_nv12(w, h);
            let rx = Encoder::encode(&mut slot_fixed, &image, unsafe { CMTime::new(i * 50_000, 1_000_000) }, 60, bitrate, i == 0, VideoCodec::H265, false).unwrap();
            if let Some(f) = rx.blocking_recv().unwrap().unwrap() && i >= 10 {
                bytes_fixed += f.data.len();
            }
        }

        // 对照 B：从 60 fps 起步，第 10 帧动态切到 expected_fps = 20
        let mut slot_dyn = Some(Encoder::new(w, h, 60, bitrate, VideoCodec::H265, false, false).unwrap());
        let mut bytes_dyn = 0usize;
        let mut spent_dyn = Duration::ZERO;
        let mut pts_us = 0i64;
        for i in 0..40 {
            let image = scene.render_nv12(w, h);
            let efps = if i < 10 { 60 } else { 20 };
            pts_us += 1_000_000 / efps as i64;
            let t = Instant::now();
            let rx = Encoder::encode(&mut slot_dyn, &image, unsafe { CMTime::new(pts_us, 1_000_000) }, efps, bitrate, i == 0, VideoCodec::H265, false).unwrap();
            if let Some(f) = rx.blocking_recv().unwrap().unwrap() && i >= 20 {
                bytes_dyn += f.data.len();
                spent_dyn += t.elapsed();
            }
        }

        let fixed_kbps = bytes_fixed as f64 * 8.0 / 1000.0; // 20 帧 @ 20fps = 1 秒
        let dyn_kbps = bytes_dyn as f64 * 8.0 / 1000.0;
        let avg_ms = spent_dyn.as_secs_f64() * 1000.0 / 20.0;
        // 核验动态更新 ExpectedFrameRate 与 AverageBitRate 在低延迟硬件编码器上返回 OSStatus = 0
        let enc_ref = slot_dyn.as_ref().unwrap();
        let st_fps = set(&enc_ref.session, unsafe { kVTCompressionPropertyKey_ExpectedFrameRate }, &num(20));
        let st_br = set(&enc_ref.session, unsafe { kVTCompressionPropertyKey_AverageBitRate }, &num(bitrate as i32));
        println!("H265 1080p @1.5Mbps 实送20fps：固定60fps预期={fixed_kbps:.0} kbps，动态20fps预期={dyn_kbps:.0} kbps，平均编码={avg_ms:.2} ms/帧（OSStatus fps={st_fps}, br={st_br}）");
        assert_eq!(st_fps, 0, "ExpectedFrameRate 应支持热更新");
        assert_eq!(st_br, 0, "AverageBitRate 应支持热更新");
        assert!(dyn_kbps > fixed_kbps * 1.15 || dyn_kbps >= 1100.0, "动态 20fps 未提升有效码率利用率：fixed={fixed_kbps:.0}, dyn={dyn_kbps:.0}");
        assert!(avg_ms < 12.0, "编码耗时过高：{avg_ms:.2} ms/帧");
    }

    #[test]
    fn high_res_hevc_skips_low_latency_rate_control() {
        // 1080p 与 16 寸均衡档（1920×1242）保留低延迟码控
        assert!(!should_skip_low_latency(VideoCodec::H265, 1920, 1080));
        assert!(!should_skip_low_latency(VideoCodec::H265, 1920, 1242));
        // 2.5K / Retina 清晰档 / 4K / 5K HEVC 关闭低延迟码控以释放 60 fps 吞吐
        assert!(should_skip_low_latency(VideoCodec::H265, 2560, 1440));
        assert!(should_skip_low_latency(VideoCodec::H265, 3456, 2234));
        assert!(should_skip_low_latency(VideoCodec::H265, 3840, 2160));
        assert!(should_skip_low_latency(VideoCodec::H265, 5120, 2880));
        // H.264 保持原有行为
        assert!(!should_skip_low_latency(VideoCodec::H264, 3456, 2234));
        assert!(!should_skip_low_latency(VideoCodec::H264, 1920, 1080));
    }
}
