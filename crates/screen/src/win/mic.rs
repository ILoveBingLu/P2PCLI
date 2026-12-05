//! Windows virtual microphone playback: feeds decoded viewer microphone PCM (48 kHz stereo f32)
//! into a selected WASAPI virtual audio render endpoint (e.g. VB-Audio Virtual Cable,
//! VirtualDrivers Virtual Audio Driver, or VoiceMeeter Input).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::channel as std_channel;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use p2pcli_core::screen_audio::{CHANNELS, MicPlaybackHandle, SAMPLE_RATE};
use tracing::{debug, info, warn};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, IAudioClient, IAudioRenderClient,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};
use windows::core::{HSTRING, PCWSTR};

use crate::mic_policy::{
    MicDeviceCandidate, MicEndpointView, classify_virtual_mic_driver, pick_preferred_mic_device,
};

const FLOAT_FORMAT: u16 = 3;
const BUFFER_HNS: i64 = 2_000_000;
const POLL_INTERVAL: Duration = Duration::from_millis(5);
/// Keep bounded buffering (~120 ms) so viewer speech never accumulates multi-second lag.
const MAX_QUEUED_SAMPLES: usize = (SAMPLE_RATE as usize * CHANNELS * 120) / 1_000;

static SELECTED_MIC_DEVICE: Mutex<Option<String>> = Mutex::new(None);

pub fn set_selected_mic_device(name: Option<String>) {
    *SELECTED_MIC_DEVICE.lock().unwrap() = name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
}

pub fn selected_mic_device() -> Option<String> {
    SELECTED_MIC_DEVICE.lock().unwrap().clone()
}

fn device_id_string(dev: &IMMDevice) -> Result<String> {
    let pw = unsafe { dev.GetId()? };
    let s = unsafe { pw.to_string() }.unwrap_or_default();
    unsafe {
        CoTaskMemFree(Some(pw.0 as _));
    }
    Ok(s)
}

fn device_friendly_name(dev: &IMMDevice) -> Result<String> {
    let store = unsafe { dev.OpenPropertyStore(STGM_READ)? };
    let mut prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName)? };
    let name = unsafe {
        if let Ok(pw) = PropVariantToStringAlloc(&prop) {
            let s = pw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pw.0 as _));
            s
        } else {
            String::new()
        }
    };
    unsafe {
        let _ = PropVariantClear(&mut prop);
    }
    Ok(name)
}

struct ComGuard(bool);

impl ComGuard {
    /// Ensure COM is initialized on caller threads (e.g. Tokio blocking pool) and balanced
    /// on drop so shared worker threads are not left pinned to MTA for subsequent STA callers.
    fn init_mta() -> Self {
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(init.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

pub fn enumerate_render_devices() -> Result<Vec<MicDeviceCandidate>> {
    let _com = ComGuard::init_mta();
    enumerate_render_devices_inner()
}

fn enumerate_render_devices_inner() -> Result<Vec<MicDeviceCandidate>> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .context("无法初始化 Windows 音频设备枚举器")?;
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .ok()
        .and_then(|d| device_id_string(&d).ok());

    let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
        .context("无法枚举 Windows 音频播放端点")?;
    let count = unsafe { collection.GetCount()? };
    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let Ok(dev) = (unsafe { collection.Item(idx) }) else {
            continue;
        };
        let Ok(id) = device_id_string(&dev) else {
            continue;
        };
        let name = device_friendly_name(&dev).unwrap_or_else(|_| id.clone());
        let driver_kind = classify_virtual_mic_driver(&name);
        let is_default = default_id.as_deref() == Some(id.as_str());
        out.push(MicDeviceCandidate {
            id,
            name,
            is_default,
            is_virtual: driver_kind != crate::mic_policy::VirtualMicDriverKind::Physical,
            driver_kind,
        });
    }
    Ok(out)
}

pub fn mic_status() -> MicEndpointView {
    let selected = selected_mic_device();
    match enumerate_render_devices() {
        Ok(devices) => {
            let chosen = pick_preferred_mic_device(&devices, selected.as_deref()).cloned();
            let driver_ready = chosen.is_some();
            let active_device = chosen.map(|d| d.name);
            let install_hint = if !driver_ready {
                Some("未检测到虚拟声卡写入端点（推荐安装 VB-Audio Virtual Cable 或 VirtualDrivers Virtual Audio Driver 后选择 CABLE Input 作为虚拟麦克风写入通道）。".to_string())
            } else {
                None
            };
            MicEndpointView {
                supported: true,
                driver_ready,
                selected_device: selected,
                active_device,
                devices,
                install_hint,
            }
        }
        Err(e) => MicEndpointView {
            supported: true,
            driver_ready: false,
            selected_device: selected,
            active_device: None,
            devices: Vec::new(),
            install_hint: Some(format!("枚举音频端点失败：{e:#}")),
        },
    }
}

pub fn active_mic_device_name() -> Option<String> {
    let devices = enumerate_render_devices().ok()?;
    let selected = selected_mic_device();
    pick_preferred_mic_device(&devices, selected.as_deref()).map(|d| d.name.clone())
}

struct RenderStream {
    client: IAudioClient,
    render: IAudioRenderClient,
    buf_frames: u32,
}

impl RenderStream {
    fn open(device_id: &str) -> Result<Self> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .context("创建音频设备管理器失败")?;
        let h_id = HSTRING::from(device_id);
        let dev = unsafe { enumerator.GetDevice(PCWSTR(h_id.as_ptr())) }
            .with_context(|| format!("找不到虚拟麦克风播放端点：{device_id}"))?;
        let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None) }
            .context("激活虚拟麦克风播放端点失败")?;
        let block = (CHANNELS * 4) as u16;
        let format = WAVEFORMATEX {
            wFormatTag: FLOAT_FORMAT,
            nChannels: CHANNELS as u16,
            nSamplesPerSec: SAMPLE_RATE,
            nAvgBytesPerSec: SAMPLE_RATE * block as u32,
            nBlockAlign: block,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, BUFFER_HNS, 0, &format, None)
        }
        .context("初始化虚拟麦克风音频流失败")?;
        let buf_frames = unsafe { client.GetBufferSize()? };
        let render: IAudioRenderClient =
            unsafe { client.GetService() }.context("获取 IAudioRenderClient 失败")?;
        unsafe { client.Start() }.context("启动虚拟麦克风输出流失败")?;
        Ok(Self {
            client,
            render,
            buf_frames,
        })
    }

    fn write_frames(&self, queue: &mut VecDeque<f32>) -> Result<()> {
        let padding = unsafe { self.client.GetCurrentPadding()? };
        let avail_frames = self.buf_frames.saturating_sub(padding);
        let queued_frames = (queue.len() / CHANNELS) as u32;
        let frames = avail_frames.min(queued_frames);
        if frames == 0 {
            return Ok(());
        }
        let ptr = unsafe { self.render.GetBuffer(frames)? };
        if ptr.is_null() {
            unsafe {
                let _ = self.render.ReleaseBuffer(0, 0);
            }
            return Ok(());
        }
        let samples = frames as usize * CHANNELS;
        let out = unsafe { std::slice::from_raw_parts_mut(ptr as *mut f32, samples) };
        for slot in out.iter_mut() {
            *slot = queue.pop_front().unwrap_or(0.0);
        }
        unsafe { self.render.ReleaseBuffer(frames, 0)? };
        Ok(())
    }
}

impl Drop for RenderStream {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

pub struct WinMicOutput {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WinMicOutput {
    pub fn start_playback() -> Result<MicPlaybackHandle> {
        let devices = enumerate_render_devices()?;
        let selected = selected_mic_device();
        let target = pick_preferred_mic_device(&devices, selected.as_deref())
            .cloned()
            .ok_or_else(|| {
                anyhow!("未找到可用的虚拟麦克风端点（请先安装 VB-Audio Virtual Cable 或 VirtualDrivers Virtual Audio Driver，并在设置中选择对应端点）")
            })?;

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<f32>>(32);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let (init_tx, init_rx) = std_channel::<Result<()>>();
        let target_id = target.id.clone();
        let target_name = target.name.clone();

        let thread = std::thread::Builder::new()
            .name("p2pcli-mic-out".into())
            .spawn(move || {
                let _com = ComGuard::init_mta();
                let stream = match RenderStream::open(&target_id) {
                    Ok(s) => {
                        let _ = init_tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };
                info!(device = %target_name, "已开启虚拟麦克风写入通道");
                let mut queue: VecDeque<f32> = VecDeque::with_capacity(MAX_QUEUED_SAMPLES);
                while !stop_flag.load(Ordering::Relaxed) {
                    while let Ok(pcm) = rx.try_recv() {
                        queue.extend(pcm);
                        if queue.len() > MAX_QUEUED_SAMPLES {
                            let excess = queue.len() - MAX_QUEUED_SAMPLES;
                            queue.drain(..excess);
                        }
                    }
                    if !queue.is_empty() {
                        if let Err(e) = stream.write_frames(&mut queue) {
                            warn!("写入虚拟麦克风音频失败：{e:#}");
                            break;
                        }
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                drop(stream);
                debug!(device = %target_name, "虚拟麦克风写入通道已停止");
            })
            .context("无法启动虚拟麦克风播放线程")?;

        init_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow!("虚拟麦克风输出线程初始化超时"))??;

        let out = WinMicOutput {
            stop,
            thread: Some(thread),
        };
        Ok(MicPlaybackHandle {
            sink: tx,
            _guard: Box::new(out),
        })
    }
}

impl Drop for WinMicOutput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn mic_playback_supported() -> bool {
    active_mic_device_name().is_some()
}
