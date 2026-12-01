//! Windows 观看端低阶系统键拦截：通过 WH_KEYBOARD_LL 拦截 Alt+Tab / Win+* / Ctrl+Esc / Alt+Esc。
//! 钩子回调仅做微秒级裁决并投递队列，避免超出系统 LowLevelHooksTimeout 被静默卸载。

use std::cell::RefCell;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use tracing::{debug, warn};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, KillTimer, LLKHF_EXTENDED, LLKHF_INJECTED, MSG,
    PostThreadMessageW, SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
    WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER,
};

use crate::key_grab::{GrabCallback, GrabPlatform, KeyGrabDecision, KeyGrabEngine, KeyGrabEvent};

struct Shared {
    engine: Mutex<KeyGrabEngine>,
    tx: mpsc::Sender<KeyGrabEvent>,
}

thread_local! {
    // WH_KEYBOARD_LL 回调固定在挂载钩子的同一线程执行，用 thread_local 避免全局裸指针竞争
    static HOOK_SHARED: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
}

pub struct WinKeyGrab {
    shared: Arc<Shared>,
    thread_id: u32,
}

unsafe extern "system" fn ll_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0 || kb.dwExtraInfo == crate::privacy::INPUT_TAG as usize;
        if !injected {
            let down = match wparam.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
                WM_KEYUP | WM_SYSKEYUP => Some(false),
                _ => None,
            };
            if let Some(down) = down {
                let extended = (kb.flags.0 & LLKHF_EXTENDED.0) != 0;
                if let Some(key_code) = crate::keymap::from_windows_ll(kb.vkCode, kb.scanCode, extended) {
                    let action = HOOK_SHARED.with(|cell| {
                        cell.borrow().as_ref().map(|shared| {
                            let (decision, mods) = {
                                let mut engine = shared.engine.lock().unwrap();
                                let d = engine.on_key(key_code, down, Instant::now());
                                (d, engine.mods())
                            };
                            (shared.tx.clone(), decision, mods)
                        })
                    });
                    if let Some((tx, decision, mods)) = action {
                        match decision {
                            KeyGrabDecision::Pass => {}
                            KeyGrabDecision::SwallowForward => {
                                let _ = tx.send(KeyGrabEvent::Key { code: key_code.to_string(), down, mods });
                                return LRESULT(1);
                            }
                            KeyGrabDecision::SwallowOnly => return LRESULT(1),
                            KeyGrabDecision::Escape => {
                                let _ = tx.send(KeyGrabEvent::Escaped);
                            }
                        }
                    }
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

impl WinKeyGrab {
    pub fn start(callback: GrabCallback) -> Result<Self, String> {
        let (ev_tx, ev_rx) = mpsc::channel::<KeyGrabEvent>();
        let shared = Arc::new(Shared {
            engine: Mutex::new(KeyGrabEngine::new(GrabPlatform::Windows)),
            tx: ev_tx,
        });
        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();

        std::thread::Builder::new()
            .name("p2pcli-keygrab-dispatch".into())
            .spawn(move || {
                while let Ok(ev) = ev_rx.recv() {
                    callback(ev);
                }
            })
            .map_err(|e| format!("spawn_dispatch_failed:{e}"))?;

        let shared_thread = shared.clone();
        std::thread::Builder::new()
            .name("p2pcli-keygrab-hook".into())
            .spawn(move || {
                let instance = match unsafe { GetModuleHandleW(None) } {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("module_handle_failed:{e}")));
                        return;
                    }
                };
                HOOK_SHARED.with(|cell| {
                    *cell.borrow_mut() = Some(shared_thread.clone());
                });
                let hook = match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_hook), Some(instance.into()), 0) } {
                    Ok(h) => h,
                    Err(e) => {
                        HOOK_SHARED.with(|cell| {
                            *cell.borrow_mut() = None;
                        });
                        let _ = ready_tx.send(Err(format!("hook_install_failed:{e}")));
                        return;
                    }
                };
                let timer_id = unsafe { SetTimer(None, 0, 100, None) };
                let thread_id = unsafe { GetCurrentThreadId() };
                let _ = ready_tx.send(Ok(thread_id));
                debug!("Windows WH_KEYBOARD_LL 系统键拦截已挂载");

                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                    if msg.message == WM_TIMER {
                        let escaped = shared_thread.engine.lock().unwrap().poll_escape(Instant::now());
                        if escaped {
                            let _ = shared_thread.tx.send(KeyGrabEvent::Escaped);
                        }
                    }
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                if timer_id != 0 {
                    let _ = unsafe { KillTimer(None, timer_id) };
                }
                let _ = unsafe { UnhookWindowsHookEx(hook) };
                HOOK_SHARED.with(|cell| {
                    *cell.borrow_mut() = None;
                });
                debug!("Windows WH_KEYBOARD_LL 系统键拦截已卸载");
            })
            .map_err(|e| format!("spawn_hook_failed:{e}"))?;

        let thread_id = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(tid)) => tid,
            Ok(Err(reason)) => return Err(reason),
            Err(_) => {
                warn!("Windows 系统键拦截线程启动超时");
                return Err("hook_start_timeout".into());
            }
        };
        Ok(Self { shared, thread_id })
    }

    pub fn set_active(&self, active: bool) {
        self.shared.engine.lock().unwrap().set_active(active);
    }

    pub fn reset_state(&self) {
        self.shared.engine.lock().unwrap().reset_state();
    }
}

impl Drop for WinKeyGrab {
    fn drop(&mut self) {
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}
