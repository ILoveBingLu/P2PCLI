//! 看画面期间让屏幕亮着：开始时把熄了的屏幕叫醒，看的过程中不让系统因为没人动而熄屏。
//! 画面停了（抓屏对象丢掉）就撤销，系统照原来的节能设置走。
//!
//! 叫醒的是显示器，不是解锁：对方电脑锁着屏时，看到的是锁屏界面（Windows 的锁屏是安全桌面，抓不到也操作不了）。

use std::sync::Arc;

use anyhow::Result;
use p2pcli_core::host::BoxFuture;
use p2pcli_core::screen::{EncodedFrame, ScreenCapture};

/// 抓屏对象外面包一层：活着时屏幕不熄
pub(crate) struct KeepAwake {
    inner: Arc<dyn ScreenCapture>,
    /// 抓屏期间要一起留着的东西（比如无头模式的虚拟显示器）：须在 inner 停完后、_guard 放开前释放，
    /// 确保回收虚拟屏时电源唤醒断言仍有效，避免 WindowServer 处于非唤醒态而卡死
    _hold: Option<Box<dyn std::any::Any + Send + Sync>>,
    _guard: Guard,
}

impl KeepAwake {
    /// 先叫醒屏幕再开始抓（Windows 用；Mac 要留着无头模式的虚拟显示器，用 start_holding）
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn start(start: impl FnOnce() -> Result<Arc<dyn ScreenCapture>>) -> Result<Arc<dyn ScreenCapture>> {
        Self::start_holding(start, None)
    }

    /// 和 start 一样，另外抓屏期间留着 hold，抓屏停了才放
    pub(crate) fn start_holding(
        start: impl FnOnce() -> Result<Arc<dyn ScreenCapture>>,
        hold: Option<Box<dyn std::any::Any + Send + Sync>>,
    ) -> Result<Arc<dyn ScreenCapture>> {
        let guard = Guard::new();
        let inner = start()?;
        Ok(Arc::new(KeepAwake { inner, _hold: hold, _guard: guard }))
    }
}

impl ScreenCapture for KeepAwake {
    fn next_frame(&self) -> BoxFuture<Result<EncodedFrame>> {
        self.inner.next_frame()
    }
    fn request_keyframe(&self) {
        self.inner.request_keyframe()
    }
    fn request_crisp_frame(&self, boost_bitrate: u32) {
        self.inner.request_crisp_frame(boost_bitrate)
    }
    fn set_max_long_edge(&self, max_long_edge: u32) -> bool {
        self.inner.set_max_long_edge(max_long_edge)
    }
    fn set_expected_fps(&self, fps: u32) {
        self.inner.set_expected_fps(fps);
    }
    fn set_bitrate(&self, bps: u32) {
        self.inner.set_bitrate(bps)
    }
    fn color(&self) -> p2pcli_core::screen::ColorFormat {
        self.inner.color()
    }
    fn stats(&self) -> Option<p2pcli_core::screen::CaptureStats> {
        self.inner.stats()
    }
    fn encoder(&self) -> Option<p2pcli_core::screen::EncoderInfo> {
        self.inner.encoder()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2_core_foundation::CFString;
    use tracing::{debug, warn};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(kind: &CFString, level: u32, name: &CFString, id: *mut u32) -> i32;
        fn IOPMAssertionDeclareUserActivity(name: &CFString, user_type: u32, id: *mut u32) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }
    const LEVEL_ON: u32 = 255;
    /// kIOPMUserActiveLocal：本机有人在用
    const USER_ACTIVE_LOCAL: u32 = 0;

    /// 一次性叫醒屏幕（用于列举休眠屏幕、创建/回收虚拟屏、0 帧自愈前的局部唤醒）
    pub(crate) struct WakeAssertion {
        id: Option<u32>,
    }

    impl WakeAssertion {
        pub(crate) fn new(reason: &'static str) -> Self {
            let mut assertion = Self { id: None };
            assertion.pulse(reason);
            assertion
        }

        pub(crate) fn pulse(&mut self, reason: &'static str) {
            if let Some(prev) = self.id.take() {
                unsafe { IOPMAssertionRelease(prev) };
            }
            let name = CFString::from_static_str(reason);
            let mut id = 0;
            match unsafe { IOPMAssertionDeclareUserActivity(&name, USER_ACTIVE_LOCAL, &mut id) } {
                0 => self.id = Some(id),
                code => warn!(code, reason, "叫醒屏幕失败"),
            }
        }
    }

    impl Drop for WakeAssertion {
        fn drop(&mut self) {
            if let Some(id) = self.id.take() {
                unsafe { IOPMAssertionRelease(id) };
            }
        }
    }

    pub(crate) struct Guard {
        ids: Vec<u32>,
    }

    impl Guard {
        pub(crate) fn new() -> Self {
            let name = CFString::from_static_str("P2PCLI 远程画面");
            let mut ids = Vec::new();
            unsafe {
                // 当作本机有人动了一下：熄了的屏幕会亮起来
                let mut id = 0;
                match IOPMAssertionDeclareUserActivity(&name, USER_ACTIVE_LOCAL, &mut id) {
                    0 => ids.push(id),
                    code => warn!(code, "叫醒屏幕失败"),
                }
                // 看的过程中不因为没人动而熄屏
                let mut id = 0;
                match IOPMAssertionCreateWithName(&CFString::from_static_str("PreventUserIdleDisplaySleep"), LEVEL_ON, &name, &mut id) {
                    0 => ids.push(id),
                    code => warn!(code, "设置看画面期间不熄屏失败"),
                }
            }
            debug!("远程画面：屏幕保持亮着");
            Guard { ids }
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            for id in self.ids.drain(..) {
                unsafe { IOPMAssertionRelease(id) };
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::sync::mpsc::{Sender, channel};

    use tracing::warn;
    use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT, SendInput};

    /// “不熄屏”是按线程记的，线程结束就撤销：单独起一个线程拿着，丢掉 Guard 时线程退出
    pub(crate) struct Guard {
        _stop: Sender<()>,
    }

    impl Guard {
        pub(crate) fn new() -> Self {
            let (stop, rx) = channel::<()>();
            let spawned = std::thread::Builder::new().name("screen-awake".into()).spawn(move || {
                unsafe {
                    if SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED).0 == 0 {
                        warn!("设置看画面期间不熄屏失败");
                    }
                    // 熄了的屏幕要有输入才亮：发一个原地不动的鼠标移动，指针不会跑
                    let input = INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 } },
                    };
                    SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
                }
                // Guard 丢掉时发送端跟着丢，这里就返回
                let _ = rx.recv();
                unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            });
            if let Err(e) = spawned {
                warn!("起不了保持亮屏的线程：{e}");
            }
            Guard { _stop: stop }
        }
    }
}

use imp::Guard;
#[cfg(target_os = "macos")]
pub(crate) use imp::WakeAssertion;

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    struct DummyCapture {
        expected_fps: AtomicU32,
        bitrate: AtomicU32,
    }

    impl ScreenCapture for DummyCapture {
        fn next_frame(&self) -> BoxFuture<Result<EncodedFrame>> {
            Box::pin(async { anyhow::bail!("unused") })
        }
        fn request_keyframe(&self) {}
        fn set_bitrate(&self, bps: u32) {
            self.bitrate.store(bps, Ordering::SeqCst);
        }
        fn set_expected_fps(&self, fps: u32) {
            self.expected_fps.store(fps, Ordering::SeqCst);
        }
    }

    #[test]
    fn keep_awake_forwards_expected_fps_and_bitrate() {
        let inner = Arc::new(DummyCapture {
            expected_fps: AtomicU32::new(60),
            bitrate: AtomicU32::new(8_000_000),
        });
        let probe = inner.clone();
        let wrapped = KeepAwake::start_holding(move || Ok(inner as Arc<dyn ScreenCapture>), None).unwrap();
        wrapped.set_expected_fps(20);
        wrapped.set_bitrate(2_000_000);
        assert_eq!(probe.expected_fps.load(Ordering::SeqCst), 20);
        assert_eq!(probe.bitrate.load(Ordering::SeqCst), 2_000_000);
    }
}
