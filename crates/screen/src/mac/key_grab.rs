//! macOS 观看端低阶系统键拦截：通过 CGEventTap 拦截 ⌘+Tab / ⌘+Space / ⌃+方向 / ⌘+H / ⌘+Option+Esc。
//! 依赖既有辅助功能权限；未授权时不挂 tap、优雅降级不卡死。

use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes, kCFRunLoopDefaultMode};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventMask, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy,
    CGEventType,
};
use tracing::{debug, warn};

use crate::key_grab::{GrabCallback, GrabPlatform, KeyGrabDecision, KeyGrabEngine, KeyGrabEvent};

struct MainOnly<T>(T);
unsafe impl<T> Send for MainOnly<T> {}

struct Shared {
    engine: Mutex<KeyGrabEngine>,
    tx: mpsc::Sender<KeyGrabEvent>,
    port: AtomicPtr<CFMachPort>,
}

pub struct MacKeyGrab {
    shared: Arc<Shared>,
    run_loop: MainOnly<CFRetained<CFRunLoop>>,
    stop: Arc<AtomicBool>,
}

fn event_mask() -> CGEventMask {
    [CGEventType::KeyDown, CGEventType::KeyUp, CGEventType::FlagsChanged]
        .iter()
        .fold(0, |m, t| m | (1u64 << t.0))
}

/// 从 FlagsChanged 事件判断特定左右修饰键是按下还是抬起
fn modifier_down(vk: u16, flags: CGEventFlags) -> Option<bool> {
    let (mask, dev_bit) = match vk {
        0x38 => (CGEventFlags::MaskShift.0, 0x0002u64),
        0x3C => (CGEventFlags::MaskShift.0, 0x0004u64),
        0x3B => (CGEventFlags::MaskControl.0, 0x0001u64),
        0x3E => (CGEventFlags::MaskControl.0, 0x2000u64),
        0x3A => (CGEventFlags::MaskAlternate.0, 0x0020u64),
        0x3D => (CGEventFlags::MaskAlternate.0, 0x0040u64),
        0x37 => (CGEventFlags::MaskCommand.0, 0x0008u64),
        0x36 => (CGEventFlags::MaskCommand.0, 0x0010u64),
        0x39 => (CGEventFlags::MaskAlphaShift.0, 0x0000u64),
        _ => return None,
    };
    if (flags.0 & mask) == 0 {
        Some(false)
    } else if dev_bit != 0 && (flags.0 & 0xFFFF) != 0 {
        Some((flags.0 & dev_bit) != 0)
    } else {
        Some(true)
    }
}

unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    user: *mut c_void,
) -> *mut CGEvent {
    let shared = unsafe { &*(user as *const Shared) };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        let port = shared.port.load(Ordering::SeqCst);
        if let Some(port) = unsafe { port.as_ref() } {
            CGEvent::tap_enable(port, true);
        }
        return event.as_ptr();
    }
    let ev = unsafe { event.as_ref() };
    // 跳过本机远程注入发出的事件，防止回环
    if CGEvent::integer_value_field(Some(ev), CGEventField::EventSourceUserData) == crate::privacy::INPUT_TAG as i64 {
        return event.as_ptr();
    }
    let vk = CGEvent::integer_value_field(Some(ev), CGEventField::KeyboardEventKeycode) as u16;
    let Some(code) = crate::keymap::from_mac(vk) else {
        return event.as_ptr();
    };
    let down = match kind {
        CGEventType::KeyDown => true,
        CGEventType::KeyUp => false,
        CGEventType::FlagsChanged => match modifier_down(vk, CGEvent::flags(Some(ev))) {
            Some(d) => d,
            None => return event.as_ptr(),
        },
        _ => return event.as_ptr(),
    };

    let (decision, mods) = {
        let mut engine = shared.engine.lock().unwrap();
        let d = engine.on_key(code, down, Instant::now());
        (d, engine.mods())
    };
    match decision {
        KeyGrabDecision::Pass => event.as_ptr(),
        KeyGrabDecision::SwallowForward => {
            let _ = shared.tx.send(KeyGrabEvent::Key { code: code.to_string(), down, mods });
            null_mut()
        }
        KeyGrabDecision::SwallowOnly => null_mut(),
        KeyGrabDecision::Escape => {
            let _ = shared.tx.send(KeyGrabEvent::Escaped);
            event.as_ptr()
        }
    }
}

impl MacKeyGrab {
    pub fn start(callback: GrabCallback) -> Result<Self, String> {
        if !super::permissions().control {
            return Err("accessibility_required".into());
        }
        let (ev_tx, ev_rx) = mpsc::channel::<KeyGrabEvent>();
        let shared = Arc::new(Shared {
            engine: Mutex::new(KeyGrabEngine::new(GrabPlatform::Macos)),
            tx: ev_tx,
            port: AtomicPtr::new(null_mut()),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<MainOnly<CFRetained<CFRunLoop>>, String>>();

        // 独立分发线程：回调只做微秒级状态机判断并入队，避免在 CGEventTap 里阻塞
        std::thread::Builder::new()
            .name("p2pcli-keygrab-dispatch".into())
            .spawn(move || {
                while let Ok(ev) = ev_rx.recv() {
                    callback(ev);
                }
            })
            .map_err(|e| format!("spawn_dispatch_failed:{e}"))?;

        let shared_thread = shared.clone();
        let stopped = stop.clone();
        std::thread::Builder::new()
            .name("p2pcli-keygrab-tap".into())
            .spawn(move || {
                let raw = Arc::into_raw(shared_thread);
                let mut tap = None;
                for location in [CGEventTapLocation::HIDEventTap, CGEventTapLocation::SessionEventTap] {
                    tap = unsafe {
                        CGEvent::tap_create(
                            location,
                            CGEventTapPlacement::HeadInsertEventTap,
                            CGEventTapOptions::Default,
                            event_mask(),
                            Some(tap_callback),
                            raw as *mut c_void,
                        )
                    };
                    if tap.is_some() {
                        debug!(location = location.0, "macOS 系统键拦截已挂载");
                        break;
                    }
                }
                let Some(tap) = tap else {
                    drop(unsafe { Arc::from_raw(raw) });
                    let _ = ready_tx.send(Err("accessibility_required".into()));
                    return;
                };
                let shared_ref = unsafe { &*raw };
                shared_ref.port.store(CFRetained::as_ptr(&tap).as_ptr(), Ordering::SeqCst);
                let Some(source) = CFMachPort::new_run_loop_source(None, Some(&tap), 0) else {
                    tap.invalidate();
                    drop(unsafe { Arc::from_raw(raw) });
                    let _ = ready_tx.send(Err("run_loop_source_failed".into()));
                    return;
                };
                let Some(run_loop) = CFRunLoop::current() else {
                    tap.invalidate();
                    drop(unsafe { Arc::from_raw(raw) });
                    let _ = ready_tx.send(Err("run_loop_missing".into()));
                    return;
                };
                run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
                CGEvent::tap_enable(&tap, true);
                let _ = ready_tx.send(Ok(MainOnly(run_loop)));

                while !stopped.load(Ordering::SeqCst) {
                    CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.1, false);
                    let escaped = shared_ref.engine.lock().unwrap().poll_escape(Instant::now());
                    if escaped {
                        let _ = shared_ref.tx.send(KeyGrabEvent::Escaped);
                    }
                }
                CGEvent::tap_enable(&tap, false);
                tap.invalidate();
                shared_ref.port.store(null_mut(), Ordering::SeqCst);
                drop(unsafe { Arc::from_raw(raw) });
                debug!("macOS 系统键拦截已卸载");
            })
            .map_err(|e| format!("spawn_tap_failed:{e}"))?;

        let run_loop = match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(rl)) => rl,
            Ok(Err(reason)) => return Err(reason),
            Err(_) => {
                warn!("macOS 系统键拦截线程启动超时");
                stop.store(true, Ordering::SeqCst);
                return Err("tap_start_timeout".into());
            }
        };
        Ok(Self { shared, run_loop, stop })
    }

    pub fn set_active(&self, active: bool) {
        self.shared.engine.lock().unwrap().set_active(active);
    }

    pub fn reset_state(&self) {
        self.shared.engine.lock().unwrap().reset_state();
    }
}

impl Drop for MacKeyGrab {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.run_loop.0.stop();
    }
}
