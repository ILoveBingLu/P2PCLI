//! 远程画面整条链路：同一进程里起两台设备，走真的 iroh 连接（本机回环，算直连）。
//! 抓屏和编码换成假的后端，只验协议：同意、解码配置、关键帧、确认节奏、码率、键鼠事件、停止。
#![cfg(feature = "host")]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use iroh::{EndpointAddr, TransportAddr};
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest, ScreenDecision, ScreenRequest};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::screen::{
    CaptureOptions, HostMsg, DisplayInfo, DisplayMode, EncodedFrame, InputEvent, Quality, ScreenBackend, ScreenCapture, ScreenEvent, ScreenOpen,
    VideoConfig, ViewerMsg,
};
use p2pcli_core::screen_clip::{ClipContent, ClipPlatform, ClipSource, ViewerClip};
use tokio::time::timeout;

struct Delegate {
    screen: Mutex<ScreenDecision>,
    screen_requests: Mutex<Vec<ScreenRequest>>,
    events: Mutex<Vec<HostEvent>>,
}

impl HostDelegate for Delegate {
    fn approve(&self, _: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Allow { trust: false } })
    }
    fn event(&self, ev: HostEvent) {
        self.events.lock().unwrap().push(ev);
    }
    fn approve_screen(&self, req: ScreenRequest) -> BoxFuture<ScreenDecision> {
        self.screen_requests.lock().unwrap().push(req);
        let d = *self.screen.lock().unwrap();
        Box::pin(async move { d })
    }
}

#[derive(Default)]
struct Fake {
    /// 能单独读指针
    cursor: bool,
    /// 抓屏时要不要把指针画进画面
    show_cursor: Mutex<Option<bool>>,
    /// 被要求用哪种编码格式
    codec: Mutex<Option<p2pcli_core::screen::VideoCodec>>,
    /// 被要求的颜色：全范围、广色域、4:4:4
    color: Mutex<Option<(bool, bool, bool)>>,
    cursor_reads: AtomicUsize,
    produced: AtomicUsize,
    keyframes: AtomicUsize,
    bitrate: AtomicU32,
    inputs: Mutex<Vec<(String, InputEvent)>>,
    /// 本机剪贴板
    clip: Option<Arc<FakeClip>>,
    /// 注入键鼠、设剪贴板的先后
    order: Arc<Mutex<Vec<String>>>,
    /// 认得后加的键鼠事件（送文字、锁定鼠标）
    input_v2: bool,
    /// 能抓声音；抓的时候是真（停了变回假）
    audio: bool,
    audio_running: Arc<std::sync::atomic::AtomicBool>,
    /// 能开隐私屏；盖着的时候记着样式和拦不拦本机键鼠（撤掉变回空）
    privacy: bool,
    privacy_on: Arc<Mutex<Option<(p2pcli_core::screen::PrivacyStyle, bool)>>>,
    /// 能换分辨率、建虚拟屏
    displays_ctl: bool,
    /// 主屏换过的分辨率
    main_mode: Mutex<Option<DisplayMode>>,
    /// 建了的虚拟屏
    virtuals: Mutex<Vec<String>>,
    /// 开过抓屏的屏幕，按先后
    captured: Mutex<Vec<String>>,
    /// 前台场景（一般 / 终端 / IDE）
    scene: Mutex<p2pcli_core::screen_keys::FrontmostScene>,
    /// 本机锁定键状态
    locks: Mutex<Option<p2pcli_core::screen::LockKeys>>,
    /// 超过该帧数后进入静止画面并挂起等待 wake
    stop_frames_after: AtomicUsize,
    crisp_requests: AtomicUsize,
    crisp_last_boost: AtomicU32,
    wake: Arc<tokio::sync::Notify>,
    /// 模拟锁屏支持与触发记录
    lock_supported: bool,
    locked: Arc<std::sync::atomic::AtomicBool>,
    /// 双向麦克风穿透测试状态
    mic_supported: bool,
    mic_device: Option<String>,
    mic_running: Arc<std::sync::atomic::AtomicBool>,
    mic_received: Arc<Mutex<Vec<f32>>>,
    /// 动态虚拟屏（VDD）匹配测试状态
    vdd_dynamic: bool,
    matched_vdd_reqs: Arc<Mutex<Vec<p2pcli_core::vdd::VddMatchRequest>>>,
    physical_paused: Arc<std::sync::atomic::AtomicBool>,
    matched_guard_alive: Arc<std::sync::atomic::AtomicBool>,
    /// UIPI / 系统服务状态测试
    priv_status: Mutex<Option<p2pcli_core::vdd::HostPrivilegeStatus>>,
    service_prompt_calls: AtomicUsize,
}

const FHD: DisplayMode = DisplayMode { width: 1920, height: 1080, hidpi: false };
const HD: DisplayMode = DisplayMode { width: 1280, height: 720, hidpi: false };
const FHD_HIDPI: DisplayMode = DisplayMode { width: 1920, height: 1080, hidpi: true };

/// 假的隐私屏：丢掉就撤掉
struct FakePrivacy(Arc<Mutex<Option<(p2pcli_core::screen::PrivacyStyle, bool)>>>);

impl Drop for FakePrivacy {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = None;
    }
}

/// 假的抓声音：一个线程每 10 毫秒送 10 毫秒的 440 Hz 正弦波，丢掉就停
struct FakeAudio(Arc<std::sync::atomic::AtomicBool>);

impl Drop for FakeAudio {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// 假的动态匹配虚拟屏守卫：丢掉时模拟先恢复实体屏，再移除动态虚拟屏
struct FakeMatchedVddGuard {
    physical_paused: Arc<std::sync::atomic::AtomicBool>,
    guard_alive: Arc<std::sync::atomic::AtomicBool>,
    virtuals: Arc<Fake>,
    id: String,
}

impl Drop for FakeMatchedVddGuard {
    fn drop(&mut self) {
        self.physical_paused.store(false, Ordering::SeqCst);
        self.virtuals.virtuals.lock().unwrap().retain(|d| d != &self.id);
        self.guard_alive.store(false, Ordering::SeqCst);
    }
}

/// 假的虚拟麦克风输出端：丢掉就停
struct FakeMicOut(Arc<std::sync::atomic::AtomicBool>);

impl Drop for FakeMicOut {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// 内存里的剪贴板
#[derive(Default)]
struct FakeClip {
    count: AtomicU64,
    ours: AtomicU64,
    content: Mutex<ClipContent>,
    written: Mutex<Option<Arc<dyn ClipSource>>>,
    order: Arc<Mutex<Vec<String>>>,
}

impl FakeClip {
    fn copy(&self, content: ClipContent) {
        *self.content.lock().unwrap() = content;
        self.count.fetch_add(1, Ordering::SeqCst);
    }
    fn written(&self) -> Option<Arc<dyn ClipSource>> {
        self.written.lock().unwrap().clone()
    }
}

impl ClipPlatform for FakeClip {
    fn change_count(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }
    fn is_ours(&self) -> bool {
        self.ours.load(Ordering::SeqCst) == self.change_count()
    }
    fn read(&self) -> Result<ClipContent> {
        Ok(self.content.lock().unwrap().clone())
    }
    fn read_format(&self, key: &str) -> Result<Vec<u8>> {
        self.content.lock().unwrap().formats.iter().find(|(k, _)| k == key).and_then(|(_, d)| d.clone()).or_else(|| (key == "mac:com.example.lazy").then(|| b"lazy".to_vec())).ok_or_else(|| anyhow::anyhow!("没有 {key}"))
    }
    fn write(&self, source: Arc<dyn ClipSource>) -> Result<()> {
        // 慢一点：后面的按键也得等它放好
        std::thread::sleep(Duration::from_millis(30));
        *self.written.lock().unwrap() = Some(source);
        *self.content.lock().unwrap() = ClipContent::default();
        let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        self.ours.store(n, Ordering::SeqCst);
        self.order.lock().unwrap().push("clip".into());
        Ok(())
    }
}

struct FakeBackend(Arc<Fake>);
struct FakeCapture {
    fake: Arc<Fake>,
    key: Arc<std::sync::atomic::AtomicBool>,
}

impl ScreenBackend for FakeBackend {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        let mut list = vec![
            DisplayInfo { id: "1".into(), name: "主屏".into(), width: 1920, height: 1080, primary: true, ..Default::default() },
            DisplayInfo { id: "2".into(), name: "副屏".into(), width: 1280, height: 1024, primary: false, ..Default::default() },
        ];
        for v in self.0.virtuals.lock().unwrap().iter() {
            list.push(DisplayInfo { id: v.clone(), name: "虚拟屏".into(), width: 3840, height: 2160, is_virtual: true, ..Default::default() });
        }
        Ok(list)
    }
    fn display_modes(&self, display: &str) -> (Vec<DisplayMode>, Option<DisplayMode>) {
        if !self.0.displays_ctl {
            return (Vec::new(), None);
        }
        match display {
            "1" => (vec![FHD, HD], Some(self.0.main_mode.lock().unwrap().unwrap_or(FHD))),
            v if self.0.virtuals.lock().unwrap().iter().any(|x| x == v) => (vec![FHD, FHD_HIDPI], Some(FHD_HIDPI)),
            _ => (Vec::new(), None),
        }
    }
    fn set_display_mode(&self, display: &str, mode: &DisplayMode) -> Result<()> {
        if display != "1" || ![FHD, HD].contains(mode) {
            anyhow::bail!("没有这个分辨率");
        }
        *self.0.main_mode.lock().unwrap() = Some(*mode);
        Ok(())
    }
    fn virtual_displays_supported(&self) -> bool {
        self.0.displays_ctl
    }
    fn add_virtual_display(&self, _mode: &DisplayMode) -> Result<String> {
        let mut v = self.0.virtuals.lock().unwrap();
        let id = format!("v{}", v.len() + 1);
        v.push(id.clone());
        Ok(id)
    }
    fn remove_virtual_display(&self, display: &str) -> Result<()> {
        let mut v = self.0.virtuals.lock().unwrap();
        let before = v.len();
        v.retain(|x| x != display);
        if v.len() == before {
            anyhow::bail!("这不是虚拟屏");
        }
        Ok(())
    }
    fn check_capture(&self) -> Result<()> {
        Ok(())
    }
    fn check_control(&self) -> Result<()> {
        Ok(())
    }
    fn start(&self, opts: CaptureOptions) -> Result<Arc<dyn ScreenCapture>> {
        self.0.bitrate.store(opts.bitrate, Ordering::Relaxed);
        *self.0.show_cursor.lock().unwrap() = Some(opts.show_cursor);
        *self.0.codec.lock().unwrap() = Some(opts.codec);
        *self.0.color.lock().unwrap() = Some((opts.full_range, opts.wide_gamut, opts.yuv444));
        self.0.captured.lock().unwrap().push(opts.display.clone());
        Ok(Arc::new(FakeCapture { fake: self.0.clone(), key: Arc::new(true.into()) }))
    }
    fn inject(&self, display: &str, ev: &InputEvent) -> Result<()> {
        self.0.inputs.lock().unwrap().push((display.to_string(), ev.clone()));
        if let InputEvent::Key { code, .. } = ev {
            self.0.order.lock().unwrap().push(format!("key:{code}"));
        }
        Ok(())
    }
    fn frontmost_scene(&self) -> p2pcli_core::screen_keys::FrontmostScene {
        *self.0.scene.lock().unwrap()
    }
    fn lock_keys(&self) -> Option<p2pcli_core::screen::LockKeys> {
        *self.0.locks.lock().unwrap()
    }
    fn sync_lock_keys(&self, want: p2pcli_core::screen::LockKeys) -> Result<p2pcli_core::screen::LockKeys> {
        let mut cur = self.0.locks.lock().unwrap();
        if let Some(c) = cur.as_mut() {
            if let Some(v) = want.caps {
                c.caps = Some(v);
            }
            if let Some(v) = want.num {
                c.num = Some(v);
            }
            if let Some(v) = want.scroll {
                c.scroll = Some(v);
            }
            Ok(*c)
        } else {
            Ok(p2pcli_core::screen::LockKeys::default())
        }
    }
    fn clipboard(&self) -> Option<Arc<dyn ClipPlatform>> {
        self.0.clip.clone().map(|c| c as Arc<dyn ClipPlatform>)
    }
    fn input_v2(&self) -> bool {
        self.0.input_v2
    }
    fn privacy_supported(&self) -> bool {
        self.0.privacy
    }
    fn start_privacy(&self, style: &p2pcli_core::screen::PrivacyStyle, block_input: bool) -> Result<Box<dyn std::any::Any + Send>> {
        *self.0.privacy_on.lock().unwrap() = Some((style.clone(), block_input));
        Ok(Box::new(FakePrivacy(self.0.privacy_on.clone())))
    }
    fn audio_supported(&self) -> bool {
        self.0.audio
    }
    fn start_audio(&self, sink: p2pcli_core::screen_audio::AudioSink) -> Result<Box<dyn std::any::Any + Send>> {
        let running = self.0.audio_running.clone();
        running.store(true, Ordering::SeqCst);
        let flag = running.clone();
        std::thread::spawn(move || {
            let mut n = 0usize;
            while flag.load(Ordering::SeqCst) {
                let chunk: Vec<f32> = (0..480)
                    .flat_map(|i| {
                        let v = 0.4 * (2.0 * std::f32::consts::PI * 440.0 * (n + i) as f32 / 48_000.0).sin();
                        [v, v]
                    })
                    .collect();
                n += 480;
                let _ = sink.try_send(chunk);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Ok(Box::new(FakeAudio(running)))
    }
    fn screenshot(&self, display: &str, max_width: u32) -> Result<p2pcli_core::screen::Screenshot> {
        // 假的“PNG”：带上屏幕编号和宽度，测试里核对传对了
        let png: Vec<u8> = format!("PNG:{display}:{max_width}:").bytes().chain((0..2_500_000u32).map(|i| (i % 251) as u8)).collect();
        Ok(p2pcli_core::screen::Screenshot { png, width: max_width, height: max_width * 10 / 16 })
    }
    fn cursor(&self, _display: &str) -> Option<p2pcli_core::screen::CursorInfo> {
        if !self.0.cursor {
            return None;
        }
        // 指针一直往右挪，样子不变
        let n = self.0.cursor_reads.fetch_add(1, Ordering::Relaxed);
        Some(p2pcli_core::screen::CursorInfo {
            x: (n % 100) as f64 / 100.0,
            y: 0.5,
            visible: true,
            shape: Some(Arc::new(p2pcli_core::screen::CursorShape {
                id: 7, width: 2, height: 2, hot_x: 0.0, hot_y: 0.0, scale: 1.0, rgba: "AAAAAAAAAAAAAAAAAAAAAA==".into(),
            })),
        })
    }
    fn set_clipboard_files(&self, _paths: &[std::path::PathBuf]) -> Result<()> {
        Ok(())
    }
    fn lock_screen_supported(&self) -> bool {
        self.0.lock_supported
    }
    fn lock_screen(&self) -> Result<()> {
        self.0.locked.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn dynamic_virtual_display_supported(&self) -> bool {
        self.0.vdd_dynamic
    }
    fn open_matched_virtual_display(&self, req: &p2pcli_core::vdd::VddMatchRequest) -> Result<(String, Box<dyn std::any::Any + Send + Sync>)> {
        self.0.matched_vdd_reqs.lock().unwrap().push(*req);
        let id = "v_dyn".to_string();
        let mut v = self.0.virtuals.lock().unwrap();
        if !v.contains(&id) {
            v.push(id.clone());
        }
        drop(v);
        self.0.physical_paused.store(req.pause_physical, Ordering::SeqCst);
        self.0.matched_guard_alive.store(true, Ordering::SeqCst);
        Ok((
            id.clone(),
            Box::new(FakeMatchedVddGuard {
                physical_paused: self.0.physical_paused.clone(),
                guard_alive: self.0.matched_guard_alive.clone(),
                virtuals: self.0.clone(),
                id,
            }),
        ))
    }
    fn resize_matched_virtual_display(&self, display: &str, req: &p2pcli_core::vdd::VddMatchRequest) -> Result<()> {
        if display != "v_dyn" {
            anyhow::bail!("不是动态虚拟屏");
        }
        self.0.matched_vdd_reqs.lock().unwrap().push(*req);
        self.0.physical_paused.store(req.pause_physical, Ordering::SeqCst);
        Ok(())
    }
    fn mic_playback_supported(&self) -> bool {
        self.0.mic_supported
    }
    fn mic_device_name(&self) -> Option<String> {
        self.0.mic_device.clone()
    }
    fn start_mic_playback(&self) -> Result<p2pcli_core::screen_audio::MicPlaybackHandle> {
        let (sink, mut rx) = tokio::sync::mpsc::channel::<Vec<f32>>(64);
        self.0.mic_running.store(true, Ordering::SeqCst);
        let running = self.0.mic_running.clone();
        let received = self.0.mic_received.clone();
        std::thread::spawn(move || {
            while let Some(chunk) = rx.blocking_recv() {
                received.lock().unwrap().extend_from_slice(&chunk);
            }
            running.store(false, Ordering::SeqCst);
        });
        Ok(p2pcli_core::screen_audio::MicPlaybackHandle {
            sink,
            _guard: Box::new(FakeMicOut(self.0.mic_running.clone())),
        })
    }
    fn privilege_status(&self) -> Option<p2pcli_core::vdd::HostPrivilegeStatus> {
        self.0.priv_status.lock().unwrap().clone()
    }
    fn prompt_service_install(&self) -> Result<()> {
        self.0.service_prompt_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl ScreenCapture for FakeCapture {
    fn next_frame(&self) -> BoxFuture<Result<EncodedFrame>> {
        let fake = self.fake.clone();
        let key_flag = self.key.clone();
        Box::pin(async move {
            let limit = fake.stop_frames_after.load(Ordering::Relaxed);
            if limit > 0 && fake.produced.load(Ordering::Relaxed) >= limit {
                fake.wake.notified().await;
            } else {
                // 60 帧每秒的屏幕一直在变
                tokio::time::sleep(Duration::from_millis(16)).await;
            }
            let key = key_flag.swap(false, Ordering::Relaxed);
            fake.produced.fetch_add(1, Ordering::Relaxed);
            if key {
                fake.keyframes.fetch_add(1, Ordering::Relaxed);
            }
            Ok(EncodedFrame {
                key,
                ts_us: 0,
                data: avcc_nal(if key { 0x65 } else { 0x41 }, if key { 60_000 } else { 8_000 }),
                config: key.then(|| VideoConfig { codec: "avc1.640028".into(), width: 1920, height: 1080, description: "AQ==".into(), full_range: false, primaries: Default::default(), chroma444: false }),
            })
        })
    }
    fn request_keyframe(&self) {
        // 仅在真正从 false 切为 true 时唤醒休眠抓屏，避免启动阶段的 need_key 预先留下多余 permit
        if !self.key.swap(true, Ordering::Relaxed) {
            self.fake.wake.notify_one();
        }
    }
    fn request_crisp_frame(&self, boost_bitrate: u32) {
        self.fake.crisp_requests.fetch_add(1, Ordering::SeqCst);
        self.fake.crisp_last_boost.store(boost_bitrate, Ordering::SeqCst);
        self.request_keyframe();
    }
    fn set_bitrate(&self, bps: u32) {
        self.fake.bitrate.store(bps, Ordering::Relaxed);
    }
    fn encoder(&self) -> Option<p2pcli_core::screen::EncoderInfo> {
        Some(p2pcli_core::screen::EncoderInfo { name: "假编码器".into(), hardware: true })
    }
    fn color(&self) -> p2pcli_core::screen::ColorFormat {
        // 像 Mac：要什么给什么
        let (full_range, wide, yuv444) = self.fake.color.lock().unwrap().unwrap_or_default();
        let primaries = if wide { p2pcli_core::screen::Primaries::P3 } else { Default::default() };
        p2pcli_core::screen::ColorFormat { full_range, primaries, chroma444: yuv444 }
    }
}

fn local_addr(node: &Node) -> EndpointAddr {
    let addrs = node
        .endpoint
        .bound_sockets()
        .into_iter()
        .filter(|s| s.is_ipv4())
        .map(|s| TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), s.port())));
    EndpointAddr::from_parts(node.id(), addrs)
}

fn config(tag: &str) -> NodeConfig {
    let dir = std::env::temp_dir().join(format!("p2pcli-screen-{tag}-{:x}", rand::random::<u64>()));
    NodeConfig { data_dir: dir, offline: true, ..Default::default() }
}

async fn pair(screen: ScreenDecision, backend: Option<Arc<Fake>>) -> (Node2, Arc<Delegate>) {
    let delegate = Arc::new(Delegate { screen: Mutex::new(screen), screen_requests: Mutex::new(vec![]), events: Mutex::new(vec![]) });
    let (hc, gc) = (config("host"), config("guest"));
    let dirs = [hc.data_dir.clone(), gc.data_dir.clone()];
    let host = Node::start(hc, delegate.clone()).await.unwrap();
    if let Some(fake) = backend {
        host.host.set_screen_backend(Arc::new(FakeBackend(fake)));
    }
    let guest = Node::start(gc, delegate.clone()).await.unwrap();
    let remote = guest.connect_addr(local_addr(&host), Some(host.host.password())).await.unwrap();
    (Node2 { host, guest, remote: Arc::new(remote), dirs }, delegate)
}

struct Node2 {
    host: Arc<Node>,
    guest: Arc<Node>,
    remote: Arc<p2pcli_core::client::RemoteHost>,
    dirs: [std::path::PathBuf; 2],
}

impl Node2 {
    async fn shutdown(self) {
        self.guest.shutdown().await;
        self.host.shutdown().await;
        for d in self.dirs {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn view_and_control_over_direct_link() {
    let fake = Arc::new(Fake::default());
    let (n, delegate) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    assert!(n.remote.supports_screen());

    let (started, mut input, mut output) =
        n.remote.open_screen(ScreenOpen { display: None, quality: Quality::Balanced, control: true, codecs: vec![], ..Default::default() }).await.unwrap();
    assert_eq!(started.display, "1");
    assert_eq!(started.displays.len(), 2);
    assert!(started.control);
    assert_eq!(delegate.screen_requests.lock().unwrap().len(), 1);

    // 先来解码配置，再来关键帧，然后是普通帧；每帧都回确认
    let mut frames = 0;
    let mut saw_config = false;
    let mut first_key = None;
    while frames < 40 {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Config(c) => {
                assert_eq!(c.width, 1920);
                saw_config = true;
            }
            ScreenEvent::Frame { seq, key, data, .. } => {
                assert!(saw_config, "解码配置要在第一帧之前");
                if first_key.is_none() {
                    first_key = Some(key);
                }
                // 4 字节长度后面是 NAL 头
                assert_eq!(data[4], if key { 0x65 } else { 0x41 });
                frames += 1;
                input.send(&ViewerMsg::Ack { seq }).await.unwrap();
            }
            ScreenEvent::Host(_) => {}
        }
    }
    assert_eq!(first_key, Some(true));
    assert!(delegate.events.lock().unwrap().iter().any(|e| matches!(e, HostEvent::ScreenStarted { .. })));
    assert_eq!(n.host.host.screen_viewers().len(), 1);

    // 键鼠：发到当前屏幕
    input.send(&ViewerMsg::Input { ev: InputEvent::Key { code: "KeyA".into(), down: true } }).await.unwrap();
    input.send(&ViewerMsg::Input { ev: InputEvent::Move { x: 0.5, y: 0.25 } }).await.unwrap();
    // 换屏：重新从关键帧开始
    let keys_before = fake.keyframes.load(Ordering::Relaxed);
    input.send(&ViewerMsg::Switch { display: "2".into() }).await.unwrap();
    let mut switched = false;
    let mut key_after_switch = false;
    for _ in 0..200 {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Host(p2pcli_core::screen::HostMsg::Switched { display }) => {
                assert_eq!(display, "2");
                switched = true;
            }
            ScreenEvent::Frame { seq, key, .. } => {
                input.send(&ViewerMsg::Ack { seq }).await.unwrap();
                if switched && key {
                    key_after_switch = true;
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(switched && key_after_switch);
    assert!(fake.keyframes.load(Ordering::Relaxed) > keys_before);
    input.send(&ViewerMsg::Input { ev: InputEvent::Button { button: p2pcli_core::screen::MouseButton::Left, down: true, x: 0.1, y: 0.1 } }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    {
        let inputs = fake.inputs.lock().unwrap();
        assert!(inputs.iter().any(|(d, e)| d == "1" && matches!(e, InputEvent::Key { code, down: true } if code == "KeyA")));
        assert!(inputs.iter().any(|(d, e)| d == "1" && matches!(e, InputEvent::Move { .. })));
        assert!(inputs.iter().any(|(d, e)| d == "2" && matches!(e, InputEvent::Button { .. })));
    }

    // 观看方关掉：被连方结束，松开按着的键
    input.close().await;
    drop(output);
    for _ in 0..50 {
        if n.host.host.screen_viewers().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(n.host.host.screen_viewers().is_empty());
    assert!(delegate.events.lock().unwrap().iter().any(|e| matches!(e, HostEvent::ScreenStopped { .. })));
    assert!(matches!(fake.inputs.lock().unwrap().last(), Some((_, InputEvent::ReleaseAll))));
    n.shutdown().await;
}

/// 本机有没有能用的网卡地址（不是回环）：没有的话 WebRTC 没有候选，只能走 QUIC
fn has_lan_address() -> bool {
    let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") else { return false };
    if s.connect("192.0.2.1:9").is_err() {
        return false;
    }
    s.local_addr().is_ok_and(|a| !a.ip().is_loopback() && !a.ip().is_unspecified())
}

/// 视频改走 WebRTC：两边打通以后统计里报 webrtc，帧照样按序到、能确认；换屏、要关键帧照常
#[tokio::test(flavor = "multi_thread")]
async fn video_switches_to_webrtc() {
    if !has_lan_address() {
        eprintln!("本机没有网卡地址，跳过 WebRTC 测试");
        return;
    }
    let fake = Arc::new(Fake::default());
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, mut output) =
        n.remote.open_screen(ScreenOpen { quality: Quality::Balanced, control: true, ..Default::default() }).await.unwrap();
    assert!(started.webrtc, "新版本两边都支持，被连方要开 WebRTC");

    let mut saw_config = false;
    let mut last_seq = 0u64;
    let mut over_rtc = false;
    let mut frames_after = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while frames_after < 90 {
        let ev = tokio::time::timeout_at(deadline, output.next()).await.expect("20 秒内要切到 WebRTC 并收满帧").unwrap().unwrap();
        match ev {
            ScreenEvent::Config(_) => saw_config = true,
            ScreenEvent::Frame { seq, key, data, .. } => {
                assert!(saw_config, "解码配置要在帧之前");
                assert!(seq > last_seq, "帧序号要往上走：{seq} <= {last_seq}");
                last_seq = seq;
                assert_eq!(&data[..4], &((data.len() - 4) as u32).to_be_bytes(), "交给解码器的还是带长度的格式");
                assert_eq!(data[4], if key { 0x65 } else { 0x41 });
                input.send(&ViewerMsg::Ack { seq }).await.unwrap();
                if over_rtc {
                    frames_after += 1;
                }
            }
            ScreenEvent::Host(HostMsg::Stats { webrtc, .. }) => over_rtc |= webrtc,
            ScreenEvent::Host(_) => {}
        }
    }
    assert!(over_rtc);

    // 走 WebRTC 时要关键帧、换屏都照常
    for (what, msg) in [("要关键帧", ViewerMsg::KeyFrame), ("换屏", ViewerMsg::Switch { display: "2".into() })] {
        let keys_before = fake.keyframes.load(Ordering::Relaxed);
        input.send(&msg).await.unwrap();
        let mut got_key = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while let Ok(ev) = tokio::time::timeout_at(deadline, output.next()).await {
            if let ScreenEvent::Frame { seq, key, .. } = ev.unwrap().unwrap() {
                input.send(&ViewerMsg::Ack { seq }).await.unwrap();
                if key && fake.keyframes.load(Ordering::Relaxed) > keys_before {
                    got_key = true;
                    break;
                }
            }
        }
        assert!(got_key, "{what}以后要收到关键帧");
    }
    // 观看方关掉：被连方很快收尾（WebRTC 那头不能拖着画面会话不退）
    input.close().await;
    drop(output);
    let closed_at = tokio::time::Instant::now();
    while !n.host.host.screen_viewers().is_empty() {
        assert!(closed_at.elapsed() < Duration::from_secs(1), "观看方走了 1 秒，被连方的画面会话还没结束");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    n.shutdown().await;
}

/// 观看方不回确认：被连方很快就停下，不会一直往外塞
#[tokio::test(flavor = "multi_thread")]
async fn stops_sending_without_acks() {
    let fake = Arc::new(Fake::default());
    let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
    let (started, _input, mut output) =
        n.remote.open_screen(ScreenOpen { display: None, quality: Quality::Balanced, control: true, codecs: vec![], ..Default::default() }).await.unwrap();
    // 对方不给操作
    assert!(!started.control);
    assert!(started.control_note.is_some());
    let mut frames = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    while let Ok(ev) = tokio::time::timeout_at(deadline, output.next()).await {
        if let ScreenEvent::Frame { .. } = ev.unwrap().unwrap() {
            frames += 1;
        }
    }
    // 1.5 秒按 60 帧算有 90 帧；不确认的话，排队上限之后就不再编码新帧
    assert!(frames < 30, "不确认也一直在发：{frames} 帧");
    assert!(fake.produced.load(Ordering::Relaxed) < 35);
    n.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn denied_or_unsupported() {
    // 被连方拒绝
    let fake = Arc::new(Fake::default());
    let (n, _) = pair(ScreenDecision { allow: false, control: false, privacy: false }, Some(fake.clone())).await;
    let err = n.remote.open_screen(ScreenOpen { display: None, quality: Quality::Smooth, control: false, codecs: vec![], ..Default::default() }).await.err().unwrap();
    assert!(format!("{err:#}").contains("denied"), "{err:#}");
    assert_eq!(fake.produced.load(Ordering::Relaxed), 0);
    n.shutdown().await;

    // 被连方没有抓屏实现：不报能力，观看方不开
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, None).await;
    assert!(!n.remote.supports_screen());
    assert!(n.remote.open_screen(ScreenOpen { display: None, quality: Quality::Smooth, control: false, codecs: vec![], ..Default::default() }).await.is_err());
    n.shutdown().await;
}

/// 被连方能单独读指针：画面里不画指针，指针的样子只发一次，位置有变化就发，观看方用本机指针画、跟手
#[tokio::test(flavor = "multi_thread")]
async fn cursor_is_sent_separately() {
    let fake = Arc::new(Fake { cursor: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (_, mut input, mut output) =
        n.remote.open_screen(ScreenOpen { display: None, quality: Quality::Balanced, control: true, codecs: vec![], ..Default::default() }).await.unwrap();
    let (mut shapes, mut moves) = (0, 0);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    while let Ok(ev) = tokio::time::timeout_at(deadline, output.next()).await {
        match ev.unwrap().unwrap() {
            ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
            ScreenEvent::Host(p2pcli_core::screen::HostMsg::CursorShape { shape }) => {
                assert_eq!(shape.id, 7);
                shapes += 1;
            }
            ScreenEvent::Host(p2pcli_core::screen::HostMsg::Cursor { visible, .. }) => {
                assert!(visible);
                moves += 1;
            }
            _ => {}
        }
    }
    assert_eq!(*fake.show_cursor.lock().unwrap(), Some(false), "能单独读指针时不该把指针画进画面");
    assert_eq!(shapes, 1, "样子没变只发一次");
    assert!(moves >= 10, "指针在挪，位置要一直报：只收到 {moves} 次");
    n.shutdown().await;

    // 读不了指针的被连方：指针照旧画进画面
    let fake = Arc::new(Fake::default());
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let _s = n.remote.open_screen(ScreenOpen { display: None, quality: Quality::Balanced, control: true, codecs: vec![], ..Default::default() }).await.unwrap();
    assert_eq!(*fake.show_cursor.lock().unwrap(), Some(true));
    n.shutdown().await;
}

/// 送文字、锁定鼠标这几种键鼠事件：被连方认得、而且给操作时才告诉观看方；送的文字太长截掉。
/// 每秒的统计里带着对方在用的编码器
#[tokio::test(flavor = "multi_thread")]
async fn extra_input_only_when_supported() {
    use p2pcli_core::screen::{HostMsg, MouseButton};
    let fake = Arc::new(Fake { input_v2: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, mut output) =
        n.remote.open_screen(ScreenOpen { quality: Quality::Balanced, control: true, ..Default::default() }).await.unwrap();
    assert!(started.input_v2);
    let long: String = "字".repeat(p2pcli_core::screen::MAX_TEXT_INPUT + 50);
    for ev in [
        InputEvent::Text { text: long },
        InputEvent::RelativeMove { dx: 3.0, dy: -2.0 },
        InputEvent::ButtonHere { button: MouseButton::Left, down: true },
        InputEvent::ButtonHere { button: MouseButton::Left, down: false },
        InputEvent::WheelHere { dx: 0.0, dy: 120.0 },
    ] {
        input.send(&ViewerMsg::Input { ev }).await.unwrap();
    }
    // 收画面、回确认，等统计（每秒一次）
    let mut encoder = None;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(2500);
    while let Ok(ev) = tokio::time::timeout_at(deadline, output.next()).await {
        match ev.unwrap().unwrap() {
            ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
            ScreenEvent::Host(HostMsg::Stats { encoder: Some(e), .. }) => {
                encoder = Some(e);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(encoder.map(|e| (e.name, e.hardware)), Some(("假编码器".to_string(), true)));
    let got: Vec<InputEvent> = fake.inputs.lock().unwrap().iter().map(|(_, ev)| ev.clone()).collect();
    let InputEvent::Text { text } = &got[0] else { panic!("第一个应该是文字：{got:?}") };
    assert_eq!(text.chars().count(), p2pcli_core::screen::MAX_TEXT_INPUT, "太长的文字要截掉");
    assert_eq!(got[1], InputEvent::RelativeMove { dx: 3.0, dy: -2.0 });
    assert_eq!(got[4], InputEvent::WheelHere { dx: 0.0, dy: 120.0 });
    n.shutdown().await;

    // 只给看：不开
    let fake = Arc::new(Fake { input_v2: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
    let (started, _input, _output) = n.remote.open_screen(ScreenOpen { quality: Quality::Balanced, control: true, ..Default::default() }).await.unwrap();
    assert!(!started.input_v2);
    n.shutdown().await;

    // 被连方不认得（老版本）：不开
    let fake = Arc::new(Fake::default());
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, _input, _output) = n.remote.open_screen(ScreenOpen { quality: Quality::Balanced, control: true, ..Default::default() }).await.unwrap();
    assert!(!started.input_v2);
    n.shutdown().await;
}

/// 快捷键转换在被连方做：观看方报了自己的键盘习惯（这里故意和被连方相反），⌘C / Ctrl+C 换成对方的复制；
/// 关掉以后原样发；老版本的观看方不报，就不转换
#[tokio::test(flavor = "multi_thread")]
async fn shortcuts_are_translated_on_host() {
    use p2pcli_core::screen_keys::KeyboardKind;
    let host = KeyboardKind::local();
    let viewer = if host == KeyboardKind::Mac { KeyboardKind::Pc } else { KeyboardKind::Mac };
    // 观看方的“命令键”和对方的
    let (theirs, ours) = if viewer == KeyboardKind::Mac { ("MetaLeft", "ControlLeft") } else { ("ControlLeft", "MetaLeft") };
    let key = |code: &str, down: bool| InputEvent::Key { code: code.into(), down };
    let copy = [key(theirs, true), key("KeyC", true), key("KeyC", false), key(theirs, false)];
    let injected = |fake: &Fake| fake.inputs.lock().unwrap().iter().map(|(_, ev)| ev.clone()).collect::<Vec<_>>();

    let fake = Arc::new(Fake::default());
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, _output) = n
        .remote
        .open_screen(ScreenOpen { control: true, keyboard: Some(viewer), translate_keys: true, ..Default::default() })
        .await
        .unwrap();
    assert!(started.translate_keys);
    for ev in copy.clone() {
        input.send(&ViewerMsg::Input { ev }).await.unwrap();
    }
    let want = vec![key(ours, true), key("KeyC", true), key("KeyC", false), key(ours, false)];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while injected(&fake) != want && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(injected(&fake), want, "命令键要换成对方的");
    // 关掉：先全松开，之后原样发
    fake.inputs.lock().unwrap().clear();
    input.send(&ViewerMsg::TranslateKeys { on: false }).await.unwrap();
    for ev in copy.clone() {
        input.send(&ViewerMsg::Input { ev }).await.unwrap();
    }
    let mut raw = vec![InputEvent::ReleaseAll];
    raw.extend(copy.clone());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while injected(&fake) != raw && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(injected(&fake), raw, "关掉以后原样发");
    n.shutdown().await;

    // 老版本的观看方不报键盘习惯：不转换
    let fake = Arc::new(Fake::default());
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, _output) = n.remote.open_screen(ScreenOpen { control: true, ..Default::default() }).await.unwrap();
    assert!(!started.translate_keys);
    for ev in copy.clone() {
        input.send(&ViewerMsg::Input { ev }).await.unwrap();
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while injected(&fake).len() < copy.len() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(injected(&fake), copy.to_vec());
    n.shutdown().await;
}

/// 声音：被连方能抓、观看方能放才给号；观看方凭号开流收到 Opus 包，解出来是那段正弦波；
/// 观看方关了流，被连方就不抓了
#[tokio::test(flavor = "multi_thread")]
async fn audio_streams_and_stops() {
    use p2pcli_core::screen_audio::{CHANNELS, Decoder, FRAME};
    let fake = Arc::new(Fake { audio: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
    let (started, _input, _output) = n.remote.open_screen(ScreenOpen { audio: true, ..Default::default() }).await.unwrap();
    assert_ne!(started.audio_token, 0, "能抓能放该给号");
    let mut rx = n.remote.open_screen_audio(started.audio_token).await.unwrap();
    let mut decoder = Decoder::new().unwrap();
    let mut pcm = Vec::new();
    let mut packets = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while packets < 40 && tokio::time::Instant::now() < deadline {
        let Ok(Some((_ts, packet))) = tokio::time::timeout_at(deadline, rx.next()).await.unwrap() else { break };
        let out = decoder.decode(&packet).unwrap();
        assert_eq!(out.len(), FRAME * CHANNELS, "一包 20 毫秒");
        pcm.extend_from_slice(out);
        packets += 1;
    }
    assert!(packets >= 40, "5 秒里只收到 {packets} 包");
    // 后半段：音量对、频率对（0.4 的正弦，均方根约 0.283；半秒 220 个周期）
    let tail = &pcm[pcm.len() / 2..];
    let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
    assert!((rms - 0.283).abs() < 0.05, "音量不对：{rms}");
    assert!(fake.audio_running.load(Ordering::SeqCst));
    // 关流：被连方停抓
    rx.close().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while fake.audio_running.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!fake.audio_running.load(Ordering::SeqCst), "观看方关了流，被连方还在抓声音");
    n.shutdown().await;

    // 观看方不能放（老版本）、被连方不能抓：都没有号
    for (viewer, host) in [(false, true), (true, false)] {
        let fake = Arc::new(Fake { audio: host, ..Default::default() });
        let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake)).await;
        let (started, _input, _output) = n.remote.open_screen(ScreenOpen { audio: viewer, ..Default::default() }).await.unwrap();
        assert_eq!(started.audio_token, 0, "viewer={viewer} host={host}");
        n.shutdown().await;
    }
}

/// 编码格式协商：观看方说能解 H.265 就请编码器用 H.265，没说（老版本）就是 H.264
#[tokio::test(flavor = "multi_thread")]
async fn codec_is_negotiated() {
    use p2pcli_core::screen::VideoCodec;
    for (codecs, want) in [(vec![], VideoCodec::H264), (vec![VideoCodec::H264], VideoCodec::H264), (vec![VideoCodec::H265, VideoCodec::H264], VideoCodec::H265)] {
        let fake = Arc::new(Fake::default());
        let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
        let _s = n.remote.open_screen(ScreenOpen { display: None, quality: Quality::Balanced, control: false, codecs, ..Default::default() }).await.unwrap();
        assert_eq!(*fake.codec.lock().unwrap(), Some(want));
        n.shutdown().await;
    }
}

/// 颜色协商：观看方认得颜色标记才用全范围、广色域，解码配置里带上实际的格式；老观看方照旧是视频范围、sRGB
#[tokio::test(flavor = "multi_thread")]
async fn color_is_negotiated() {
    use p2pcli_core::screen::{Primaries, ScreenEvent};
    for (color_tags, wide_gamut, want) in [
        (false, false, (false, Primaries::Bt709)),
        // 老观看方不会说自己认得标记，就算屏幕是广色域也不用
        (false, true, (false, Primaries::Bt709)),
        (true, false, (true, Primaries::Bt709)),
        (true, true, (true, Primaries::P3)),
    ] {
        let fake = Arc::new(Fake::default());
        let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
        let (_, _input, mut output) = n
            .remote
            .open_screen(ScreenOpen { quality: Quality::Balanced, color_tags, wide_gamut, ..Default::default() })
            .await
            .unwrap();
        let config = loop {
            match tokio::time::timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap() {
                Some(ScreenEvent::Config(c)) => break c,
                Some(_) => continue,
                None => panic!("画面没给解码配置就结束了"),
            }
        };
        assert_eq!((config.full_range, config.primaries), want, "color_tags={color_tags} wide_gamut={wide_gamut}");
        n.shutdown().await;
    }
}

/// 4:4:4 协商：观看方能硬件解 H.265 4:4:4、用的是 H.265、又不是流畅档，才请被连方用真正的 4:4:4；
/// 别的情况（包括老观看方）一律 4:2:0
#[tokio::test(flavor = "multi_thread")]
async fn yuv444_is_negotiated() {
    use p2pcli_core::screen::{ScreenEvent, VideoCodec};
    let h265 = vec![VideoCodec::H265, VideoCodec::H264];
    for (color_tags, chroma444, codecs, quality, want) in [
        (true, true, h265.clone(), Quality::Balanced, true),
        (true, true, h265.clone(), Quality::Sharp, true),
        (true, true, h265.clone(), Quality::Smooth, false),
        (true, true, vec![VideoCodec::H264], Quality::Sharp, false),
        (true, false, h265.clone(), Quality::Sharp, false),
        (false, true, h265.clone(), Quality::Sharp, false),
    ] {
        let fake = Arc::new(Fake::default());
        let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
        let (_, _input, mut output) = n
            .remote
            .open_screen(ScreenOpen { quality, color_tags, chroma444, codecs: codecs.clone(), ..Default::default() })
            .await
            .unwrap();
        let config = loop {
            match tokio::time::timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap() {
                Some(ScreenEvent::Config(c)) => break c,
                Some(_) => continue,
                None => panic!("画面没给解码配置就结束了"),
            }
        };
        assert_eq!(config.chroma444, want, "color_tags={color_tags} chroma444={chroma444} codecs={codecs:?} quality={quality:?}");
        n.shutdown().await;
    }
}

/// 剪贴板互通：清单先到、粘贴键排在后面；大内容和文件粘贴时才传（两个方向）；对方放进来的不发回去
#[tokio::test(flavor = "multi_thread")]
async fn clipboard_is_shared_while_controlling() {
    let order = Arc::new(Mutex::new(vec![]));
    let host_clip = Arc::new(FakeClip { order: order.clone(), ..Default::default() });
    host_clip.copy(ClipContent { formats: vec![("text".into(), Some(b"host old".to_vec()))], files: vec![] });
    let fake = Arc::new(Fake { clip: Some(host_clip.clone()), order: order.clone(), ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, mut output) = n.remote.open_screen(ScreenOpen { control: true, clipboard: true, ..Default::default() }).await.unwrap();
    assert!(started.clipboard);
    assert_ne!(started.clip_token, 0);

    // 观看方剪贴板：一段文字、一张大图、一个文件夹
    let dir = std::env::temp_dir().join(format!("p2pcli-clip-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("folder/sub")).unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(dir.join("folder/a.txt"), b"hello").unwrap();
    std::fs::write(dir.join("folder/sub/b.bin"), &big).unwrap();
    std::fs::create_dir_all(dir.join("folder/empty")).unwrap();
    let viewer_clip = Arc::new(FakeClip::default());
    viewer_clip.copy(ClipContent {
        formats: vec![("text".into(), Some("本机复制的".as_bytes().to_vec())), ("png".into(), Some(big.clone())), ("mac:com.example.lazy".into(), None)],
        files: vec![dir.join("folder")],
    });
    let vclip = ViewerClip::new(viewer_clip.clone(), n.remote.clone(), started.clip_token);

    // 画面一直收着、确认着；被连方要内容就送过去，发来的清单交给测试
    let (offers_tx, mut offers) = tokio::sync::mpsc::unbounded_channel();
    let (ack_tx, mut ack_rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
    let pump = {
        let vclip = vclip.clone();
        tokio::spawn(async move {
            while let Ok(Some(ev)) = output.next().await {
                match ev {
                    ScreenEvent::Frame { seq, .. } => { let _ = ack_tx.send(seq); }
                    ScreenEvent::Host(HostMsg::ClipOffer { offer }) => { let _ = offers_tx.send(offer); }
                    ScreenEvent::Host(HostMsg::ClipWant { req, offer, what }) => {
                        let vclip = vclip.clone();
                        tokio::spawn(async move { vclip.put(req, offer, what).await.unwrap() });
                    }
                    _ => {}
                }
            }
        })
    };
    let sender = tokio::spawn({
        let vclip = vclip.clone();
        async move {
        let mut first = true;
        loop {
            tokio::select! {
                Some(seq) = ack_rx.recv() => { input.send(&ViewerMsg::Ack { seq }).await.unwrap(); }
                _ = tokio::time::sleep(Duration::from_millis(10)), if first => {
                    first = false;
                    let s = vclip_poll(&vclip).await.expect("一开始就发本机剪贴板");
                    assert_eq!(s.format("text").unwrap().data.as_deref(), Some("本机复制的".as_bytes()));
                    assert!(s.format("png").unwrap().data.is_none(), "大图不该带在清单里");
                    assert_eq!(s.files.len(), 1);
                    input.send(&ViewerMsg::ClipOffer { offer: s }).await.unwrap();
                    input.send(&ViewerMsg::Input { ev: InputEvent::Key { code: "KeyV".into(), down: true } }).await.unwrap();
                }
                else => break,
            }
        }
    }});
    async fn vclip_poll(v: &Arc<ViewerClip>) -> Option<p2pcli_core::screen_clip::ClipOffer> {
        let sync = v.sync.clone();
        tokio::task::spawn_blocking(move || sync.poll()).await.unwrap().unwrap()
    }

    // 清单放好了才按粘贴键
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while order.lock().unwrap().len() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(*order.lock().unwrap(), vec!["clip".to_string(), "key:KeyV".to_string()]);

    // 被连方这边粘贴：小的直接有，大图和文件现传
    let source = host_clip.written().unwrap();
    let (text, png, files) = tokio::task::spawn_blocking(move || {
        (source.format("text").unwrap(), source.format("png").unwrap(), source.download().unwrap())
    })
    .await
    .unwrap();
    assert_eq!(text, "本机复制的".as_bytes());
    assert_eq!(png, big);
    // 只有名字的格式：粘贴时才读
    let source = host_clip.written().unwrap();
    let lazy = tokio::task::spawn_blocking(move || source.format("mac:com.example.lazy").unwrap()).await.unwrap();
    assert_eq!(lazy, b"lazy");
    assert_eq!(files.len(), 1);
    assert!(files[0].ends_with("folder"));
    assert_eq!(std::fs::read(files[0].join("a.txt")).unwrap(), b"hello");
    assert_eq!(std::fs::read(files[0].join("sub/b.bin")).unwrap(), big);
    assert!(files[0].join("empty").is_dir());

    // 被连方原有的、刚放进来的观看方的，都不发回去
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(offers.try_recv().is_err(), "不该发回去");

    // 被连方在画面里复制了：清单发给观看方，大的粘贴时现要
    let rtf: Vec<u8> = (0..700_000u32).map(|i| (i % 7) as u8).collect();
    host_clip.copy(ClipContent { formats: vec![("text".into(), Some(b"from host".to_vec())), ("rtf".into(), Some(rtf.clone()))], files: vec![] });
    let offer = timeout(Duration::from_secs(3), offers.recv()).await.unwrap().unwrap();
    assert_eq!(offer.format("text").unwrap().data.as_deref(), Some(&b"from host"[..]));
    let (sync, fetch) = (vclip.sync.clone(), vclip.fetcher());
    tokio::task::spawn_blocking(move || sync.apply(offer, fetch)).await.unwrap().unwrap();
    let source = viewer_clip.written().unwrap();
    let got = tokio::task::spawn_blocking(move || source.format("rtf").unwrap()).await.unwrap();
    assert_eq!(got, rtf);
    // 观看方刚放进来的不再发回去
    assert!(vclip_poll(&vclip).await.is_none());

    sender.abort();
    pump.abort();
    n.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);

    // 只给看：不互通
    let fake = Arc::new(Fake { clip: Some(Arc::new(FakeClip::default())), ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
    let (started, _input, _output) = n.remote.open_screen(ScreenOpen { control: true, clipboard: true, ..Default::default() }).await.unwrap();
    assert!(!started.clipboard);
    n.shutdown().await;

    // 观看方没要（老版本）：不互通
    let fake = Arc::new(Fake { clip: Some(Arc::new(FakeClip::default())), ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, _input, _output) = n.remote.open_screen(ScreenOpen { control: true, ..Default::default() }).await.unwrap();
    assert!(!started.clipboard);
    n.shutdown().await;
}

/// 单帧截屏：要对方同意；同意了传回整张图（比一帧上限大，分块传）；不同意、没有画面实现都说清楚
#[tokio::test(flavor = "multi_thread")]
async fn screenshot_needs_approval_and_arrives_whole() {
    let fake = Arc::new(Fake::default());
    let (n, delegate) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    assert!(n.remote.supports_screenshot());
    let (shot, display, relay) = n.remote.screenshot(Some("2".into()), 800).await.unwrap();
    assert_eq!(display, "2");
    assert!(!relay, "本机回环是直连");
    assert_eq!((shot.width, shot.height), (800, 500));
    assert!(shot.png.starts_with(b"PNG:2:800:"));
    assert_eq!(shot.png.len(), "PNG:2:800:".len() + 2_500_000);
    // 不写屏幕就是主屏；宽度按上限收住
    let (shot, display, _) = n.remote.screenshot(None, 10_000).await.unwrap();
    assert_eq!(display, "1");
    assert_eq!(shot.width, 3840);
    let req = delegate.screen_requests.lock().unwrap().last().cloned().unwrap();
    assert!(!req.control, "截屏只是看");
    assert!(delegate.events.lock().unwrap().iter().any(|e| matches!(e, HostEvent::ScreenshotTaken { .. })));
    n.shutdown().await;

    // 对方不同意
    let fake = Arc::new(Fake::default());
    let (n, _) = pair(ScreenDecision { allow: false, control: false, privacy: false }, Some(fake)).await;
    let err = n.remote.screenshot(None, 800).await.err().unwrap();
    assert!(format!("{err:#}").contains("denied"), "{err:#}");
    n.shutdown().await;

    // 对方没有远程画面实现：不报能力，直接说
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, None).await;
    assert!(!n.remote.supports_screenshot());
    assert!(n.remote.screenshot(None, 800).await.is_err());
    n.shutdown().await;
}

/// 隐私屏：主人允许、能操作时观看方能开；开了以后本机按主人选的样式盖上、拦住本机键鼠，
/// 关掉或者观看方走了就撤掉。主人没允许、只给看、本机做不到时都不给开
#[tokio::test(flavor = "multi_thread")]
async fn privacy_screen_on_and_off() {
    use p2pcli_core::screen::{PrivacyStyle, ScreenInput, ScreenOutput};
    async fn privacy_reply(output: &mut ScreenOutput<iroh::endpoint::RecvStream>, input: &mut ScreenInput<iroh::endpoint::SendStream>) -> (bool, Option<String>) {
        loop {
            match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
                ScreenEvent::Host(HostMsg::Privacy { on, note }) => return (on, note),
                ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
                _ => {}
            }
        }
    }
    let fake = Arc::new(Fake { privacy: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: true }, Some(fake.clone())).await;
    let (started, mut input, mut output) = n.remote.open_screen(ScreenOpen { control: true, ..Default::default() }).await.unwrap();
    assert!(started.privacy);
    input.send(&ViewerMsg::Privacy { on: true }).await.unwrap();
    assert_eq!(privacy_reply(&mut output, &mut input).await, (true, None));
    let (style, block) = fake.privacy_on.lock().unwrap().clone().expect("要盖上");
    assert!(block, "要拦住本机键鼠");
    // 默认样式：写着谁在操作（测试里两边都叫本机的名字）
    assert_eq!(style.background, PrivacyStyle::default().background);
    assert!(style.message.contains("远程操作"), "{}", style.message);
    input.send(&ViewerMsg::Privacy { on: false }).await.unwrap();
    assert_eq!(privacy_reply(&mut output, &mut input).await, (false, None));
    assert!(fake.privacy_on.lock().unwrap().is_none(), "关掉要撤掉");
    // 再开，然后观看方直接走掉：被连方要撤掉
    input.send(&ViewerMsg::Privacy { on: true }).await.unwrap();
    assert_eq!(privacy_reply(&mut output, &mut input).await, (true, None));
    drop(input);
    drop(output);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while fake.privacy_on.lock().unwrap().is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(fake.privacy_on.lock().unwrap().is_none(), "观看方走了要撤掉");
    n.shutdown().await;

    // 主人没允许、只给看、本机做不到：都不给开
    for (decision, supported, control) in [
        (ScreenDecision { allow: true, control: true, privacy: false }, true, true),
        (ScreenDecision { allow: true, control: false, privacy: true }, true, true),
        (ScreenDecision { allow: true, control: true, privacy: true }, false, true),
        (ScreenDecision { allow: true, control: true, privacy: true }, true, false),
    ] {
        let fake = Arc::new(Fake { privacy: supported, ..Default::default() });
        let (n, _) = pair(decision, Some(fake.clone())).await;
        let (started, mut input, _output) = n.remote.open_screen(ScreenOpen { control, ..Default::default() }).await.unwrap();
        assert!(!started.privacy, "{decision:?} 能开={supported} 要操作={control}");
        // 不守规矩的观看方硬发：也不盖
        input.send(&ViewerMsg::Privacy { on: true }).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(fake.privacy_on.lock().unwrap().is_none());
        n.shutdown().await;
    }
}

/// 换分辨率、建删虚拟屏：能操作的观看方才能用，办完回新的屏幕列表；换当前屏幕的分辨率、切到新建的虚拟屏都重开抓屏，
/// 删正在看的虚拟屏先切回主屏；办不成的回原因
#[tokio::test]
async fn display_modes_and_virtual_displays() {
    use p2pcli_core::screen::{ScreenInput, ScreenOutput};
    async fn reply(output: &mut ScreenOutput<iroh::endpoint::RecvStream>, input: &mut ScreenInput<iroh::endpoint::SendStream>) -> (Vec<DisplayInfo>, Option<String>) {
        loop {
            match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
                ScreenEvent::Host(HostMsg::Displays { displays, note }) => return (displays, note),
                ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
                _ => {}
            }
        }
    }
    async fn switched(output: &mut ScreenOutput<iroh::endpoint::RecvStream>, input: &mut ScreenInput<iroh::endpoint::SendStream>) -> String {
        loop {
            match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
                ScreenEvent::Host(HostMsg::Switched { display }) => return display,
                ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
                _ => {}
            }
        }
    }
    let fake = Arc::new(Fake { displays_ctl: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, mut output) = n.remote.open_screen(ScreenOpen { control: true, ..Default::default() }).await.unwrap();
    assert!(started.display_modes && started.virtual_displays);
    let main = started.displays.iter().find(|d| d.id == "1").unwrap();
    assert_eq!((main.modes.clone(), main.mode), (vec![FHD, HD], Some(FHD)));
    assert_eq!(started.display, "1");

    // 换正在看的屏幕的分辨率：抓屏重开
    let opened = fake.captured.lock().unwrap().len();
    input.send(&ViewerMsg::SetMode { display: "1".into(), mode: HD }).await.unwrap();
    let (list, note) = reply(&mut output, &mut input).await;
    assert_eq!(note, None);
    assert_eq!(list.iter().find(|d| d.id == "1").unwrap().mode, Some(HD));
    assert_eq!(fake.captured.lock().unwrap().len(), opened + 1, "换了分辨率要重开抓屏");
    // 没有的分辨率：回原因
    input.send(&ViewerMsg::SetMode { display: "1".into(), mode: DisplayMode { width: 800, height: 600, hidpi: false } }).await.unwrap();
    assert!(reply(&mut output, &mut input).await.1.is_some());

    // 建虚拟屏：列表里有它，切过去看
    input.send(&ViewerMsg::AddVirtual { mode: FHD_HIDPI }).await.unwrap();
    let (list, note) = reply(&mut output, &mut input).await;
    assert_eq!(note, None);
    let v = list.iter().find(|d| d.is_virtual).expect("列表里要有虚拟屏");
    assert_eq!(v.mode, Some(FHD_HIDPI));
    assert_eq!(switched(&mut output, &mut input).await, v.id);
    assert_eq!(fake.captured.lock().unwrap().last(), Some(&v.id));

    // 删正在看的虚拟屏：先切回主屏
    input.send(&ViewerMsg::RemoveVirtual { display: v.id.clone() }).await.unwrap();
    let (list, note) = reply(&mut output, &mut input).await;
    assert_eq!(note, None);
    assert!(!list.iter().any(|d| d.is_virtual));
    assert_eq!(switched(&mut output, &mut input).await, "1");
    assert!(fake.virtuals.lock().unwrap().is_empty());
    // 真屏幕删不了
    input.send(&ViewerMsg::RemoveVirtual { display: "2".into() }).await.unwrap();
    assert!(reply(&mut output, &mut input).await.1.is_some());
    n.shutdown().await;

    // 只看：不给换、不给建，列表里也不带分辨率；硬发也不理
    let fake = Arc::new(Fake { displays_ctl: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, _output) = n.remote.open_screen(ScreenOpen { control: true, ..Default::default() }).await.unwrap();
    assert!(!started.display_modes && !started.virtual_displays);
    assert!(started.displays.iter().all(|d| d.modes.is_empty()));
    input.send(&ViewerMsg::AddVirtual { mode: FHD }).await.unwrap();
    input.send(&ViewerMsg::SetMode { display: "1".into(), mode: HD }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fake.virtuals.lock().unwrap().is_empty());
    assert!(fake.main_mode.lock().unwrap().is_none());
    n.shutdown().await;
}

/// 动态切换快捷键场景（KeyConfig）、防抢键替代映射与菜单直发系统组合键（SendChord）
#[tokio::test(flavor = "multi_thread")]
async fn key_config_and_send_chord_work_end_to_end() {
    use p2pcli_core::screen_keys::{FrontmostScene, KeyProfile, KeyboardKind};
    let host = KeyboardKind::local();
    let fake = Arc::new(Fake::default());
    *fake.scene.lock().unwrap() = FrontmostScene::Ide;
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    // 同系统开 alt_shortcuts：Win/⌘ + CapsLock 也走替代映射
    let (started, mut input, _output) = n
        .remote
        .open_screen(ScreenOpen {
            control: true,
            keyboard: Some(host),
            translate_keys: true,
            key_profile: Some(KeyProfile::Auto),
            alt_shortcuts: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(started.key_config);

    let key = |code: &str, down: bool| InputEvent::Key { code: code.into(), down };
    let injected = |fake: &Fake| fake.inputs.lock().unwrap().iter().map(|(_, ev)| ev.clone()).collect::<Vec<_>>();
    // 1. SendChord 绕过 KeyTranslator 直接按下再逆序松开
    input.send(&ViewerMsg::SendChord { codes: vec!["ControlLeft".into(), "AltLeft".into(), "Delete".into()] }).await.unwrap();
    let want_chord = vec![
        key("ControlLeft", true),
        key("AltLeft", true),
        key("Delete", true),
        key("Delete", false),
        key("AltLeft", false),
        key("ControlLeft", false),
    ];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while injected(&fake) != want_chord && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(injected(&fake), want_chord);

    // 2. 切到 Raw 后不再转换
    fake.inputs.lock().unwrap().clear();
    input.send(&ViewerMsg::KeyConfig { profile: KeyProfile::Raw, alt_shortcuts: false }).await.unwrap();
    input.send(&ViewerMsg::Input { ev: key("MetaLeft", true) }).await.unwrap();
    input.send(&ViewerMsg::Input { ev: key("CapsLock", true) }).await.unwrap();
    input.send(&ViewerMsg::Input { ev: key("CapsLock", false) }).await.unwrap();
    input.send(&ViewerMsg::Input { ev: key("MetaLeft", false) }).await.unwrap();
    let want_raw = vec![
        InputEvent::ReleaseAll,
        key("MetaLeft", true),
        key("CapsLock", true),
        key("CapsLock", false),
        key("MetaLeft", false),
    ];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while injected(&fake) != want_raw && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(injected(&fake), want_raw);
    n.shutdown().await;
}

/// 双向锁定键（CapsLock / NumLock / ScrollLock）初始回传、主动对齐与远端变更推播
#[tokio::test(flavor = "multi_thread")]
async fn lock_keys_sync_and_poll() {
    use p2pcli_core::screen::LockKeys;
    let initial = LockKeys { caps: Some(false), num: Some(true), scroll: Some(false) };
    let fake = Arc::new(Fake { locks: Mutex::new(Some(initial)), ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, mut output) = n
        .remote
        .open_screen(ScreenOpen { control: true, lock_sync: true, ..Default::default() })
        .await
        .unwrap();
    assert_eq!(started.lock_keys, Some(initial));

    // 请求把 CapsLock 对齐到 true
    let want = LockKeys { caps: Some(true), num: None, scroll: None };
    input.send(&ViewerMsg::SyncLockKeys { state: want }).await.unwrap();
    let got = loop {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Host(HostMsg::LockKeys { state }) => break state,
            ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
            _ => {}
        }
    };
    assert_eq!(got, LockKeys { caps: Some(true), num: Some(true), scroll: Some(false) });

    // 被连方本机自己按了 CapsLock：500ms 轮询后自动推回观看方
    *fake.locks.lock().unwrap() = Some(LockKeys { caps: Some(false), num: Some(true), scroll: Some(false) });
    let pushed = loop {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Host(HostMsg::LockKeys { state }) => break state,
            ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
            _ => {}
        }
    };
    assert_eq!(pushed.caps, Some(false));
    n.shutdown().await;

    // 没请求 lock_sync（老版本）：不带 lock_keys
    let fake = Arc::new(Fake { locks: Mutex::new(Some(initial)), ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake)).await;
    let (started, _input, _output) = n.remote.open_screen(ScreenOpen { control: true, ..Default::default() }).await.unwrap();
    assert_eq!(started.lock_keys, None);
    n.shutdown().await;
}

/// 画面静止约 400ms 后自动请求一帧高画质关键帧补清晰，发完收手，不反复刷关键帧
#[tokio::test(flavor = "multi_thread")]
async fn still_crisp_refreshes_after_screen_becomes_idle() {
    let fake = Arc::new(Fake { stop_frames_after: AtomicUsize::new(3), ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, mut output) = n
        .remote
        .open_screen(ScreenOpen {
            control: true,
            quality: Quality::Balanced,
            still_crisp: Some(true),
            adaptive_resolution: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(started.adaptive_quality);

    // 收前 3 帧（首帧关键帧 + 2 个增量 P 帧），然后假画面进入静止挂起
    let mut seen = 0usize;
    while seen < 3 {
        if let ScreenEvent::Frame { seq, .. } = timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            seen += 1;
            input.send(&ViewerMsg::Ack { seq }).await.unwrap();
        }
    }
    // 静止满 400ms 后自动补一帧关键帧
    let crisp_frame_key = loop {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Frame { seq, key, .. } => {
                input.send(&ViewerMsg::Ack { seq }).await.unwrap();
                break key;
            }
            _ => {}
        }
    };
    assert!(crisp_frame_key);
    assert_eq!(fake.crisp_requests.load(Ordering::SeqCst), 1);
    assert!(fake.crisp_last_boost.load(Ordering::SeqCst) >= Quality::Balanced.max_bitrate());

    // 已经补清晰后继续保持静止，不再无限补刷关键帧
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(fake.crisp_requests.load(Ordering::SeqCst), 1);
    n.shutdown().await;
}

/// ViewerMsg::AdaptiveConfig 可在会话期动态开关静止补清晰
#[tokio::test(flavor = "multi_thread")]
async fn adaptive_config_message_updates_host_flags() {
    let fake = Arc::new(Fake { stop_frames_after: AtomicUsize::new(3), ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, mut output) = n
        .remote
        .open_screen(ScreenOpen {
            control: true,
            quality: Quality::Balanced,
            still_crisp: Some(false),
            adaptive_resolution: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(started.adaptive_quality);

    let mut seen = 0usize;
    while seen < 3 {
        if let ScreenEvent::Frame { seq, .. } = timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            seen += 1;
            input.send(&ViewerMsg::Ack { seq }).await.unwrap();
        }
    }
    // 关闭状态下静止超过 400ms 也不触发
    tokio::time::sleep(Duration::from_millis(650)).await;
    assert_eq!(fake.crisp_requests.load(Ordering::SeqCst), 0);

    // 打开开关并让屏幕再变化一次后静止，应在 ~400ms 后触发 1 次补清晰
    input.send(&ViewerMsg::AdaptiveConfig { still_crisp: true, adaptive_resolution: true }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    fake.stop_frames_after.store(4, Ordering::Relaxed);
    fake.wake.notify_one();

    let mut delta_seen = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        match timeout(Duration::from_secs(3), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Frame { seq, key, .. } => {
                input.send(&ViewerMsg::Ack { seq }).await.unwrap();
                if !delta_seen && !key {
                    delta_seen = true;
                } else if delta_seen && key {
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(delta_seen);
    assert_eq!(fake.crisp_requests.load(Ordering::SeqCst), 1);
    n.shutdown().await;
}

/// 远控断开自动锁屏：重连取消待触发倒计时，彻底断开超时后触发本机锁屏
#[tokio::test(flavor = "multi_thread")]
async fn disconnect_auto_lock_fires_and_cancels_on_reconnect() {
    use p2pcli_core::screen::DisconnectLockConfig;
    let fake = Arc::new(Fake { lock_supported: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    n.host.host.set_disconnect_lock(DisconnectLockConfig { enabled: true, delay_secs: 1 });

    // 1. 观看方断开后在 1 秒内迅速重连：必须取消锁屏
    let (_started, mut input, output) = n.remote.open_screen(ScreenOpen { control: true, ..Default::default() }).await.unwrap();
    input.close().await;
    drop(output);
    for _ in 0..40 {
        if n.host.host.screen_viewers().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(n.host.host.screen_viewers().is_empty());
    let (_started2, mut input2, output2) = n.remote.open_screen(ScreenOpen { control: true, ..Default::default() }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(!fake.locked.load(Ordering::SeqCst), "快速重连后不应误锁屏");

    // 2. 所有观看方离开且超过 1 秒延迟：触发锁屏
    input2.close().await;
    drop(output2);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while !fake.locked.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(fake.locked.load(Ordering::SeqCst), "超时无人重连应当锁定本机屏幕");
    n.shutdown().await;
}

/// 双向麦克风穿透：观看端手动开启麦克风流后写入 48kHz Opus，被控端虚拟麦克风收到正确 PCM；关流后立即停止
#[tokio::test(flavor = "multi_thread")]
async fn mic_audio_streams_and_stops() {
    use p2pcli_core::screen_audio::{Encoder, SAMPLE_RATE};
    let fake = Arc::new(Fake {
        mic_supported: true,
        mic_device: Some("CABLE Input (VB-Audio Virtual Cable)".into()),
        ..Default::default()
    });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, _input, _output) = n
        .remote
        .open_screen(ScreenOpen { control: true, mic_audio: true, ..Default::default() })
        .await
        .unwrap();
    assert_ne!(started.mic_token, 0);
    assert!(started.mic_driver_ready);
    assert_eq!(started.mic_device_name.as_deref(), Some("CABLE Input (VB-Audio Virtual Cable)"));

    let mut mic_tx = n.remote.open_screen_mic(started.mic_token).await.unwrap();
    let mut enc = Encoder::new_mic().unwrap();
    let pcm: Vec<f32> = (0..(SAMPLE_RATE as usize / 2))
        .flat_map(|i| {
            let v = 0.4 * (2.0 * std::f32::consts::PI * 660.0 * i as f32 / SAMPLE_RATE as f32).sin();
            [v, v]
        })
        .collect();
    mic_tx.send_pcm(&mut enc, 20_000, &pcm).await.unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while fake.mic_received.lock().unwrap().len() < 4800 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let got = fake.mic_received.lock().unwrap().clone();
    assert!(got.len() >= 4800, "收到的麦克风采样太少：{}", got.len());
    let rms = (got.iter().map(|v| v * v).sum::<f32>() / got.len() as f32).sqrt();
    assert!(rms > 0.1, "麦克风输出音量过低：{rms}");

    mic_tx.close().await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while fake.mic_running.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!fake.mic_running.load(Ordering::SeqCst), "关流后应释放被控端虚拟麦克风");
    n.shutdown().await;

    // 只看（control=false）不发放 mic_token
    let (n, _) = pair(ScreenDecision { allow: true, control: false, privacy: false }, Some(fake.clone())).await;
    let (started, _input, _output) = n
        .remote
        .open_screen(ScreenOpen { control: true, mic_audio: true, ..Default::default() })
        .await
        .unwrap();
    assert_eq!(started.mic_token, 0);
    n.shutdown().await;
}

/// 动态匹配虚拟屏生命周期：按比例开启并暂停实体屏、窗口缩放重配、显式关闭或断开连接自动恢复实体屏
#[tokio::test(flavor = "multi_thread")]
async fn dynamic_vdd_match_and_disconnect_restore() {
    use p2pcli_core::vdd::VddMatchRequest;
    let fake = Arc::new(Fake { vdd_dynamic: true, ..Default::default() });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let req1 = VddMatchRequest { width: 1512, height: 982, scale_percent: 200, refresh_hz: 120, pause_physical: true };
    let (started, mut input, mut output) = n
        .remote
        .open_screen(ScreenOpen { control: true, vdd_match: Some(req1), privilege_hints: true, ..Default::default() })
        .await
        .unwrap();
    assert!(started.vdd_dynamic_match);
    assert_eq!(started.vdd_matched_display.as_deref(), Some("v_dyn"));
    assert_eq!(started.display, "v_dyn");
    assert!(fake.physical_paused.load(Ordering::SeqCst));
    assert!(fake.matched_guard_alive.load(Ordering::SeqCst));

    // 动态缩放调整
    let req2 = VddMatchRequest { width: 1728, height: 1117, scale_percent: 200, refresh_hz: 120, pause_physical: true };
    input.send(&ViewerMsg::MatchVirtualDisplay { req: req2 }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while fake.matched_vdd_reqs.lock().unwrap().len() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fake.matched_vdd_reqs.lock().unwrap().last().copied(), Some(req2));

    // 显式关闭动态虚拟屏：先恢复实体屏再移除虚拟屏，并切回主屏 "1"
    input.send(&ViewerMsg::DisableMatchedVirtualDisplay).await.unwrap();
    let switched = loop {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Host(HostMsg::Switched { display }) => break display,
            ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
            _ => {}
        }
    };
    assert_eq!(switched, "1");
    assert!(!fake.physical_paused.load(Ordering::SeqCst));
    assert!(!fake.matched_guard_alive.load(Ordering::SeqCst));

    // 重新开启动态虚拟屏，然后直接断开连接，必须自动还原
    input.send(&ViewerMsg::MatchVirtualDisplay { req: req1 }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !fake.matched_guard_alive.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(fake.physical_paused.load(Ordering::SeqCst));
    input.close().await;
    drop(output);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while (fake.matched_guard_alive.load(Ordering::SeqCst) || fake.physical_paused.load(Ordering::SeqCst))
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!fake.matched_guard_alive.load(Ordering::SeqCst));
    assert!(!fake.physical_paused.load(Ordering::SeqCst));
    n.shutdown().await;
}

/// UIPI 权限受阻通知、远端安装引导触发与旧版本观看方向下兼容测试
#[tokio::test(flavor = "multi_thread")]
async fn uipi_privilege_hint_and_legacy_viewer_compatibility() {
    use p2pcli_core::vdd::HostPrivilegeStatus;
    let fake = Arc::new(Fake {
        mic_supported: true,
        vdd_dynamic: true,
        priv_status: Mutex::new(Some(HostPrivilegeStatus {
            elevated: false,
            service_installed: false,
            service_running: false,
            secure_desktop: false,
            uipi_blocked: false,
            blocked_process: None,
            can_install_service: true,
        })),
        ..Default::default()
    });
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake.clone())).await;
    let (started, mut input, mut output) = n
        .remote
        .open_screen(ScreenOpen { control: true, privilege_hints: true, ..Default::default() })
        .await
        .unwrap();
    assert!(started.service_control);
    assert_eq!(started.mic_token, 0, "未请求 mic_audio 时不发放令牌");

    // 模拟前台出现以管理员运行的窗口（UIPI 拦截）
    *fake.priv_status.lock().unwrap() = Some(HostPrivilegeStatus {
        elevated: false,
        service_installed: false,
        service_running: false,
        secure_desktop: false,
        uipi_blocked: true,
        blocked_process: Some("taskmgr.exe".into()),
        can_install_service: true,
    });
    let blocked = loop {
        match timeout(Duration::from_secs(5), output.next()).await.unwrap().unwrap().unwrap() {
            ScreenEvent::Host(HostMsg::PrivilegeBlocked { status }) => break status,
            ScreenEvent::Frame { seq, .. } => input.send(&ViewerMsg::Ack { seq }).await.unwrap(),
            _ => {}
        }
    };
    assert!(blocked.uipi_blocked);
    assert_eq!(blocked.blocked_process.as_deref(), Some("taskmgr.exe"));

    input.send(&ViewerMsg::PromptServiceInstall).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while fake.service_prompt_calls.load(Ordering::SeqCst) == 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fake.service_prompt_calls.load(Ordering::SeqCst), 1);
    n.shutdown().await;

    // 老版本观看方：未携带 privilege_hints / mic_audio / vdd_match 时不发新消息
    let (n, _) = pair(ScreenDecision { allow: true, control: true, privacy: false }, Some(fake)).await;
    let (started, _input, _output) = n
        .remote
        .open_screen(ScreenOpen { control: true, ..Default::default() })
        .await
        .unwrap();
    assert_eq!(started.mic_token, 0);
    assert!(!started.service_control);
    assert_eq!(started.host_privilege, None);
    assert_eq!(started.vdd_matched_display, None);
    n.shutdown().await;
}

/// 一个 NAL 的帧（4 字节长度 + NAL），和真编码器出的格式一样
fn avcc_nal(head: u8, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 4);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.resize(len + 4, head);
    out
}
