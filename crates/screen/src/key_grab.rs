//! 观看端三层系统保留快捷键拦截引擎：
//!
//! 1. 纯状态机 `KeyGrabEngine`：追踪物理修饰键、判定平台系统热键是否拦截、保证 keydown/keyup 对称不卡键、
//!    并提供双固定逃生热键（双击右 Ctrl 或长按 Ctrl+Alt+Shift+E ≥ 450 ms）。
//! 2. 跨平台句柄 `KeyGrabHandle`：在 Windows（`WH_KEYBOARD_LL`）与 macOS（`CGEventTap`）挂载低阶键盘钩子，
//!    其他桌面平台（如 Linux）或未授权辅助功能权限时优雅降级返回状态。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 双击右 Ctrl 的最大间隔与单次按下最长耗时
const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(450);
/// 长按 Ctrl+Alt+Shift+E 触发安全逃生的阈值
const LONG_PRESS_ESCAPE: Duration = Duration::from_millis(450);

/// 观看端所在操作系统类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrabPlatform {
    Windows,
    Macos,
    Other,
}

impl GrabPlatform {
    pub fn current() -> Self {
        if cfg!(windows) {
            GrabPlatform::Windows
        } else if cfg!(target_os = "macos") {
            GrabPlatform::Macos
        } else {
            GrabPlatform::Other
        }
    }
}

/// 物理键盘当前的修饰键状态（随低阶钩子实时上报给前端补齐事件顺序）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GrabMods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

/// 低阶钩子推送给观看端窗口的事件
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyGrabEvent {
    Key { code: String, down: bool, mods: GrabMods },
    Escaped,
}

/// 低阶键盘接管的运行状态
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyGrabStatus {
    pub active: bool,
    pub supported: bool,
    pub degraded_reason: Option<String>,
}

/// 钩子对单个键盘事件的裁决
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyGrabDecision {
    /// 放行给本地系统与 WebView
    Pass,
    /// 拦截不给本地系统，并转发给远程画面
    SwallowForward,
    /// 仅拦截不转发
    #[allow(dead_code)]
    SwallowOnly,
    /// 触发逃生热键，立即释放接管并放行后续输入
    Escape,
}

#[derive(Default)]
struct HeldMods {
    lshift: bool,
    rshift: bool,
    lctrl: bool,
    rctrl: bool,
    lalt: bool,
    ralt: bool,
    lmeta: bool,
    rmeta: bool,
}

impl HeldMods {
    fn to_grab_mods(&self) -> GrabMods {
        GrabMods {
            shift: self.lshift || self.rshift,
            ctrl: self.lctrl || self.rctrl,
            alt: self.lalt || self.ralt,
            meta: self.lmeta || self.rmeta,
        }
    }

    fn update(&mut self, code: &str, down: bool) -> bool {
        let slot = match code {
            "ShiftLeft" => &mut self.lshift,
            "ShiftRight" => &mut self.rshift,
            "ControlLeft" => &mut self.lctrl,
            "ControlRight" => &mut self.rctrl,
            "AltLeft" => &mut self.lalt,
            "AltRight" => &mut self.ralt,
            "MetaLeft" => &mut self.lmeta,
            "MetaRight" => &mut self.rmeta,
            _ => return false,
        };
        *slot = down;
        true
    }
}

/// 观看端低阶键位拦截与安全逃生状态机
pub struct KeyGrabEngine {
    platform: GrabPlatform,
    active: bool,
    held: HeldMods,
    e_down: bool,
    swallowed_keys: HashSet<String>,
    right_ctrl_down: bool,
    right_ctrl_down_at: Option<Instant>,
    right_ctrl_clean: bool,
    last_right_ctrl_tap: Option<Instant>,
    escape_hold_since: Option<Instant>,
    escaped_during_hold: bool,
}

impl KeyGrabEngine {
    pub fn new(platform: GrabPlatform) -> Self {
        Self {
            platform,
            active: false,
            held: HeldMods::default(),
            e_down: false,
            swallowed_keys: HashSet::new(),
            right_ctrl_down: false,
            right_ctrl_down_at: None,
            right_ctrl_clean: false,
            last_right_ctrl_tap: None,
            escape_hold_since: None,
            escaped_during_hold: false,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn mods(&self) -> GrabMods {
        self.held.to_grab_mods()
    }

    pub fn set_active(&mut self, active: bool) {
        if self.active != active {
            self.active = active;
            self.reset_state();
        }
    }

    pub fn reset_state(&mut self) {
        self.held = HeldMods::default();
        self.e_down = false;
        self.swallowed_keys.clear();
        self.right_ctrl_down = false;
        self.right_ctrl_down_at = None;
        self.right_ctrl_clean = false;
        self.last_right_ctrl_tap = None;
        self.escape_hold_since = None;
        self.escaped_during_hold = false;
    }

    /// 处理一次键盘按下或抬起事件
    pub fn on_key(&mut self, code: &str, down: bool, now: Instant) -> KeyGrabDecision {
        if !self.active {
            return KeyGrabDecision::Pass;
        }

        if code == "KeyE" {
            self.e_down = down;
        }
        self.held.update(code, down);
        let mods = self.mods();

        // 1. 逃生热键 A：双击右 Ctrl（两次短按放间隔 ≤ 450 ms，且中间无其他键干扰）
        if code == "ControlRight" {
            if down {
                if !self.right_ctrl_down {
                    self.right_ctrl_down = true;
                    self.right_ctrl_down_at = Some(now);
                    self.right_ctrl_clean = true;
                }
            } else {
                self.right_ctrl_down = false;
                let quick_tap = self
                    .right_ctrl_down_at
                    .take()
                    .is_some_and(|at| now.saturating_duration_since(at) <= DOUBLE_TAP_WINDOW);
                if self.right_ctrl_clean && quick_tap {
                    self.right_ctrl_clean = false;
                    if let Some(prev) = self.last_right_ctrl_tap
                        && now.saturating_duration_since(prev) <= DOUBLE_TAP_WINDOW
                    {
                        self.trigger_escape();
                        return KeyGrabDecision::Escape;
                    }
                    self.last_right_ctrl_tap = Some(now);
                } else {
                    self.right_ctrl_clean = false;
                    self.last_right_ctrl_tap = None;
                }
            }
        } else {
            self.right_ctrl_clean = false;
            self.last_right_ctrl_tap = None;
        }

        // 2. 逃生热键 B：长按 Ctrl+Alt+Shift+E ≥ 450 ms
        let escape_combo = mods.ctrl && mods.alt && mods.shift && !mods.meta && self.e_down;
        if escape_combo {
            let since = *self.escape_hold_since.get_or_insert(now);
            if !self.escaped_during_hold && now.saturating_duration_since(since) >= LONG_PRESS_ESCAPE {
                self.trigger_escape();
                return KeyGrabDecision::Escape;
            }
        } else {
            self.escape_hold_since = None;
            self.escaped_during_hold = false;
        }

        // 3. 对称放行/拦截：按下时被拦的键，抬起时必定对称拦截并转发，即使修饰键已被先松开
        if !down {
            return if self.swallowed_keys.remove(code) {
                KeyGrabDecision::SwallowForward
            } else {
                KeyGrabDecision::Pass
            };
        }

        if self.swallowed_keys.contains(code) {
            return KeyGrabDecision::SwallowForward;
        }

        if self.should_swallow_down(code, mods) {
            self.swallowed_keys.insert(code.to_string());
            KeyGrabDecision::SwallowForward
        } else {
            KeyGrabDecision::Pass
        }
    }

    /// 由钩子线程定时器（约 100 ms）轮询长按逃生组合键是否已达到 450 ms
    pub fn poll_escape(&mut self, now: Instant) -> bool {
        if !self.active || self.escaped_during_hold {
            return false;
        }
        if let Some(since) = self.escape_hold_since
            && now.saturating_duration_since(since) >= LONG_PRESS_ESCAPE
        {
            self.trigger_escape();
            return true;
        }
        false
    }

    fn trigger_escape(&mut self) {
        self.active = false;
        self.swallowed_keys.clear();
        self.right_ctrl_down = false;
        self.right_ctrl_down_at = None;
        self.right_ctrl_clean = false;
        self.last_right_ctrl_tap = None;
        self.escape_hold_since = None;
        self.escaped_during_hold = true;
    }

    fn should_swallow_down(&self, code: &str, mods: GrabMods) -> bool {
        match self.platform {
            GrabPlatform::Windows => {
                // 保留本机 F11 全屏切换不被吞掉
                if code == "F11" && !mods.ctrl && !mods.alt && !mods.meta && !mods.shift {
                    return false;
                }
                // Win 键自身与所有 Win+* 组合（Win+Tab/D/E/L/R/V/Space 等）
                if code == "MetaLeft" || code == "MetaRight" || mods.meta {
                    return true;
                }
                // Alt+Tab / Alt+Shift+Tab / Alt+Esc / Alt+F4 / Alt+Space
                if mods.alt && !mods.ctrl && matches!(code, "Tab" | "Escape" | "F4" | "Space") {
                    return true;
                }
                // Ctrl+Esc / Ctrl+Shift+Esc
                if mods.ctrl && !mods.alt && code == "Escape" {
                    return true;
                }
                false
            }
            GrabPlatform::Macos => {
                // 保留本机 ⌃⌘F 全屏切换不被吞掉
                if code == "KeyF" && mods.ctrl && mods.meta && !mods.alt {
                    return false;
                }
                // ⌘+Tab / ⌘+Shift+Tab
                if mods.meta && !mods.ctrl && !mods.alt && code == "Tab" {
                    return true;
                }
                // ⌘+Space (Spotlight)
                if mods.meta && !mods.ctrl && !mods.alt && !mods.shift && code == "Space" {
                    return true;
                }
                // ⌃+←/→/↑/↓ (Spaces / Mission Control)
                if mods.ctrl && !mods.meta && !mods.alt && matches!(code, "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown") {
                    return true;
                }
                // ⌘+H (Hide Window)
                if mods.meta && !mods.ctrl && !mods.alt && !mods.shift && code == "KeyH" {
                    return true;
                }
                // ⌘+Option+Esc (Force Quit)
                if mods.meta && mods.alt && !mods.ctrl && !mods.shift && code == "Escape" {
                    return true;
                }
                false
            }
            GrabPlatform::Other => false,
        }
    }
}

pub type GrabCallback = Arc<dyn Fn(KeyGrabEvent) + Send + Sync>;

/// 跨平台低阶键盘钩子句柄（Drop 时卸载钩子并停止后台线程）
pub struct KeyGrabHandle {
    #[cfg(target_os = "macos")]
    inner: Option<crate::mac::key_grab::MacKeyGrab>,
    #[cfg(windows)]
    inner: Option<crate::win::key_grab::WinKeyGrab>,
    #[cfg(not(any(target_os = "macos", windows)))]
    _phantom: (),
    supported: bool,
    degraded_reason: Option<String>,
}

impl KeyGrabHandle {
    pub fn start(callback: GrabCallback) -> Self {
        #[cfg(target_os = "macos")]
        {
            match crate::mac::key_grab::MacKeyGrab::start(callback) {
                Ok(inner) => Self { inner: Some(inner), supported: true, degraded_reason: None },
                Err(reason) => Self { inner: None, supported: false, degraded_reason: Some(reason) },
            }
        }
        #[cfg(windows)]
        {
            match crate::win::key_grab::WinKeyGrab::start(callback) {
                Ok(inner) => Self { inner: Some(inner), supported: true, degraded_reason: None },
                Err(reason) => Self { inner: None, supported: false, degraded_reason: Some(reason) },
            }
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = callback;
            Self { _phantom: (), supported: false, degraded_reason: Some("unsupported_platform".into()) }
        }
    }

    pub fn is_supported(&self) -> bool {
        self.supported
    }

    pub fn degraded_reason(&self) -> Option<&str> {
        self.degraded_reason.as_deref()
    }

    pub fn set_active(&self, active: bool) {
        #[cfg(target_os = "macos")]
        if let Some(inner) = &self.inner {
            inner.set_active(active);
        }
        #[cfg(windows)]
        if let Some(inner) = &self.inner {
            inner.set_active(active);
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        let _ = active;
    }

    pub fn reset_state(&self) {
        #[cfg(target_os = "macos")]
        if let Some(inner) = &self.inner {
            inner.reset_state();
        }
        #[cfg(windows)]
        if let Some(inner) = &self.inner {
            inner.reset_state();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_passes_everything() {
        let mut eng = KeyGrabEngine::new(GrabPlatform::Windows);
        let t0 = Instant::now();
        assert_eq!(eng.on_key("MetaLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("Tab", true, t0), KeyGrabDecision::Pass);
        assert!(!eng.poll_escape(t0 + Duration::from_secs(1)));
    }

    #[test]
    fn windows_intercepts_reserved_keys_and_preserves_f11() {
        let mut eng = KeyGrabEngine::new(GrabPlatform::Windows);
        eng.set_active(true);
        let t0 = Instant::now();

        // Alt+Tab 与修饰键先抬起时的 keyup 对称性
        assert_eq!(eng.on_key("AltLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("Tab", true, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("AltLeft", false, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("Tab", false, t0), KeyGrabDecision::SwallowForward);
        // 再次单按 Tab 正常放行
        assert_eq!(eng.on_key("Tab", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("Tab", false, t0), KeyGrabDecision::Pass);

        // Alt+Shift+Tab / Alt+Esc / Ctrl+Esc
        assert_eq!(eng.on_key("AltLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("ShiftLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("Tab", true, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("Tab", false, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("Escape", true, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("Escape", false, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("ShiftLeft", false, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("AltLeft", false, t0), KeyGrabDecision::Pass);

        assert_eq!(eng.on_key("ControlLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("Escape", true, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("Escape", false, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("ControlLeft", false, t0), KeyGrabDecision::Pass);

        // Win 键自身与 Win+D/E/L/R/V/Space/Tab 全部拦截
        assert_eq!(eng.on_key("MetaLeft", true, t0), KeyGrabDecision::SwallowForward);
        for k in ["Tab", "KeyD", "KeyE", "KeyL", "KeyR", "KeyV", "Space"] {
            assert_eq!(eng.on_key(k, true, t0), KeyGrabDecision::SwallowForward, "Win+{k} down");
            assert_eq!(eng.on_key(k, false, t0), KeyGrabDecision::SwallowForward, "Win+{k} up");
        }
        assert_eq!(eng.on_key("MetaLeft", false, t0), KeyGrabDecision::SwallowForward);

        // 本机 F11 不被拦截
        assert_eq!(eng.on_key("F11", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("F11", false, t0), KeyGrabDecision::Pass);
    }

    #[test]
    fn macos_intercepts_reserved_keys_and_preserves_ctrl_cmd_f() {
        let mut eng = KeyGrabEngine::new(GrabPlatform::Macos);
        eng.set_active(true);
        let t0 = Instant::now();

        // ⌘+Tab、⌘+Space、⌘+H
        assert_eq!(eng.on_key("MetaLeft", true, t0), KeyGrabDecision::Pass);
        for k in ["Tab", "Space", "KeyH"] {
            assert_eq!(eng.on_key(k, true, t0), KeyGrabDecision::SwallowForward);
            assert_eq!(eng.on_key(k, false, t0), KeyGrabDecision::SwallowForward);
        }
        // ⌘+Option+Esc
        assert_eq!(eng.on_key("AltLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("Escape", true, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("Escape", false, t0), KeyGrabDecision::SwallowForward);
        assert_eq!(eng.on_key("AltLeft", false, t0), KeyGrabDecision::Pass);
        // ⌃⌘F 本机全屏必须放行
        assert_eq!(eng.on_key("ControlLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("KeyF", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("KeyF", false, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("MetaLeft", false, t0), KeyGrabDecision::Pass);

        // ⌃+←/→/↑/↓
        for k in ["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"] {
            assert_eq!(eng.on_key(k, true, t0), KeyGrabDecision::SwallowForward);
            assert_eq!(eng.on_key(k, false, t0), KeyGrabDecision::SwallowForward);
        }
        assert_eq!(eng.on_key("ControlLeft", false, t0), KeyGrabDecision::Pass);
    }

    #[test]
    fn double_tap_right_ctrl_escape_and_false_trigger_guard() {
        let mut eng = KeyGrabEngine::new(GrabPlatform::Windows);
        eng.set_active(true);
        let t0 = Instant::now();

        // 右 Ctrl + C 不算敲击，不误触发
        assert_eq!(eng.on_key("ControlRight", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("KeyC", true, t0 + Duration::from_millis(20)), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("KeyC", false, t0 + Duration::from_millis(40)), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("ControlRight", false, t0 + Duration::from_millis(60)), KeyGrabDecision::Pass);
        assert!(eng.is_active());

        // 间隔超过 450 ms 两次单按不算双击
        let t1 = t0 + Duration::from_millis(100);
        assert_eq!(eng.on_key("ControlRight", true, t1), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("ControlRight", false, t1 + Duration::from_millis(50)), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("ControlRight", true, t1 + Duration::from_millis(600)), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("ControlRight", false, t1 + Duration::from_millis(650)), KeyGrabDecision::Pass);
        assert!(eng.is_active());

        // 紧接着 200 ms 内再来第二次敲击 → 逃生并释放接管
        assert_eq!(eng.on_key("ControlRight", true, t1 + Duration::from_millis(800)), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("ControlRight", false, t1 + Duration::from_millis(840)), KeyGrabDecision::Escape);
        assert!(!eng.is_active());
        assert_eq!(eng.on_key("MetaLeft", true, t1 + Duration::from_millis(900)), KeyGrabDecision::Pass);
    }

    #[test]
    fn long_press_escape_combo() {
        let mut eng = KeyGrabEngine::new(GrabPlatform::Macos);
        eng.set_active(true);
        let t0 = Instant::now();

        assert_eq!(eng.on_key("ControlLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("AltLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("ShiftLeft", true, t0), KeyGrabDecision::Pass);
        assert_eq!(eng.on_key("KeyE", true, t0), KeyGrabDecision::Pass);
        // 未满 450 ms 不触发
        assert!(!eng.poll_escape(t0 + Duration::from_millis(300)));
        assert!(eng.is_active());
        // 满 450 ms 触发并停用
        assert!(eng.poll_escape(t0 + Duration::from_millis(460)));
        assert!(!eng.is_active());
        assert!(!eng.poll_escape(t0 + Duration::from_millis(700)));
    }
}
