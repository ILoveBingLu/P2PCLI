//! 浏览器的 KeyboardEvent.code（按物理位置）→ 各系统的键码。
//! 按物理位置走，所以观看方用什么输入法、什么键盘布局都不影响，对面按它自己的布局出字。

/// (code, macOS 虚拟键码, Windows 扫描码；0xE0xx 表示扩展键)
const TABLE: &[(&str, u16, u16)] = &[
    ("KeyA", 0x00, 0x1E), ("KeyS", 0x01, 0x1F), ("KeyD", 0x02, 0x20), ("KeyF", 0x03, 0x21),
    ("KeyH", 0x04, 0x23), ("KeyG", 0x05, 0x22), ("KeyZ", 0x06, 0x2C), ("KeyX", 0x07, 0x2D),
    ("KeyC", 0x08, 0x2E), ("KeyV", 0x09, 0x2F), ("IntlBackslash", 0x0A, 0x56), ("KeyB", 0x0B, 0x30),
    ("KeyQ", 0x0C, 0x10), ("KeyW", 0x0D, 0x11), ("KeyE", 0x0E, 0x12), ("KeyR", 0x0F, 0x13),
    ("KeyY", 0x10, 0x15), ("KeyT", 0x11, 0x14), ("Digit1", 0x12, 0x02), ("Digit2", 0x13, 0x03),
    ("Digit3", 0x14, 0x04), ("Digit4", 0x15, 0x05), ("Digit6", 0x16, 0x07), ("Digit5", 0x17, 0x06),
    ("Equal", 0x18, 0x0D), ("Digit9", 0x19, 0x0A), ("Digit7", 0x1A, 0x08), ("Minus", 0x1B, 0x0C),
    ("Digit8", 0x1C, 0x09), ("Digit0", 0x1D, 0x0B), ("BracketRight", 0x1E, 0x1B), ("KeyO", 0x1F, 0x18),
    ("KeyU", 0x20, 0x16), ("BracketLeft", 0x21, 0x1A), ("KeyI", 0x22, 0x17), ("KeyP", 0x23, 0x19),
    ("Enter", 0x24, 0x1C), ("KeyL", 0x25, 0x26), ("KeyJ", 0x26, 0x24), ("Quote", 0x27, 0x28),
    ("KeyK", 0x28, 0x25), ("Semicolon", 0x29, 0x27), ("Backslash", 0x2A, 0x2B), ("Comma", 0x2B, 0x33),
    ("Slash", 0x2C, 0x35), ("KeyN", 0x2D, 0x31), ("KeyM", 0x2E, 0x32), ("Period", 0x2F, 0x34),
    ("Tab", 0x30, 0x0F), ("Space", 0x31, 0x39), ("Backquote", 0x32, 0x29), ("Backspace", 0x33, 0x0E),
    ("Escape", 0x35, 0x01), ("MetaRight", 0x36, 0xE05C), ("MetaLeft", 0x37, 0xE05B),
    ("ShiftLeft", 0x38, 0x2A), ("CapsLock", 0x39, 0x3A), ("AltLeft", 0x3A, 0x38), ("ControlLeft", 0x3B, 0x1D),
    ("ShiftRight", 0x3C, 0x36), ("AltRight", 0x3D, 0xE038), ("ControlRight", 0x3E, 0xE01D),
    ("F17", 0x40, 0x68), ("NumpadDecimal", 0x41, 0x53), ("NumpadMultiply", 0x43, 0x37),
    ("NumpadAdd", 0x45, 0x4E), ("NumLock", 0x47, 0xE045), ("AudioVolumeUp", 0x48, 0xE030),
    ("AudioVolumeDown", 0x49, 0xE02E), ("AudioVolumeMute", 0x4A, 0xE020), ("NumpadDivide", 0x4B, 0xE035),
    ("NumpadEnter", 0x4C, 0xE01C), ("NumpadSubtract", 0x4E, 0x4A), ("F18", 0x4F, 0x69), ("F19", 0x50, 0x6A),
    ("NumpadEqual", 0x51, 0x59), ("Numpad0", 0x52, 0x52), ("Numpad1", 0x53, 0x4F), ("Numpad2", 0x54, 0x50),
    ("Numpad3", 0x55, 0x51), ("Numpad4", 0x56, 0x4B), ("Numpad5", 0x57, 0x4C), ("Numpad6", 0x58, 0x4D),
    ("Numpad7", 0x59, 0x47), ("F20", 0x5A, 0x6B), ("Numpad8", 0x5B, 0x48), ("Numpad9", 0x5C, 0x49),
    ("IntlYen", 0x5D, 0x7D), ("IntlRo", 0x5E, 0x73), ("NumpadComma", 0x5F, 0x7E),
    ("F5", 0x60, 0x3F), ("F6", 0x61, 0x40), ("F7", 0x62, 0x41), ("F3", 0x63, 0x3D), ("F8", 0x64, 0x42),
    ("F9", 0x65, 0x43), ("Lang2", 0x66, 0x7B), ("F11", 0x67, 0x57), ("Lang1", 0x68, 0x79), ("F13", 0x69, 0x64),
    ("F16", 0x6A, 0x67), ("F14", 0x6B, 0x65), ("F10", 0x6D, 0x44), ("ContextMenu", 0x6E, 0xE05D),
    ("F12", 0x6F, 0x58), ("F15", 0x71, 0x66), ("Insert", 0x72, 0xE052), ("Home", 0x73, 0xE047),
    ("PageUp", 0x74, 0xE049), ("Delete", 0x75, 0xE053), ("F4", 0x76, 0x3E), ("End", 0x77, 0xE04F),
    ("F2", 0x78, 0x3C), ("PageDown", 0x79, 0xE051), ("F1", 0x7A, 0x3B), ("ArrowLeft", 0x7B, 0xE04B),
    ("ArrowRight", 0x7C, 0xE04D), ("ArrowDown", 0x7D, 0xE050), ("ArrowUp", 0x7E, 0xE048),
    // 只有 Windows 键盘上有的键，macOS 上没有对应
    ("PrintScreen", 0xFFFF, 0xE037), ("ScrollLock", 0xFFFF, 0x46),
    ("KanaMode", 0xFFFF, 0x70), ("Convert", 0xFFFF, 0x79), ("NonConvert", 0xFFFF, 0x7B),
];

/// macOS 虚拟键码
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn mac(code: &str) -> Option<u16> {
    TABLE.iter().find(|(c, ..)| *c == code).map(|&(_, m, _)| m).filter(|&m| m != 0xFFFF)
}

/// Windows 扫描码：(扫描码, 是不是扩展键)
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows(code: &str) -> Option<(u16, bool)> {
    TABLE.iter().find(|(c, ..)| *c == code).map(|&(_, _, w)| (w & 0xFF, w & 0xFF00 == 0xE000))
}

/// macOS 虚拟键码 → 标准 KeyboardEvent.code
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn from_mac(vk: u16) -> Option<&'static str> {
    TABLE.iter().find(|&&(_, m, _)| m != 0xFFFF && m == vk).map(|&(c, ..)| c)
}

/// Windows 扫描码 → 标准 KeyboardEvent.code
#[cfg_attr(not(windows), allow(dead_code))]
pub fn from_windows(scan: u16, extended: bool) -> Option<&'static str> {
    let want = (scan & 0xFF) | if extended { 0xE000 } else { 0 };
    TABLE.iter().find(|&&(_, _, w)| w == want).map(|&(c, ..)| c)
}

/// Windows WH_KEYBOARD_LL（KBDLLHOOKSTRUCT）的 vkCode / scanCode / extended → 标准 KeyboardEvent.code。
/// 优先识别明确的虚拟键码（左右修饰键、Tab、Esc、Space、锁定键、F4），其余回退到物理扫描码查表。
#[cfg_attr(not(windows), allow(dead_code))]
pub fn from_windows_ll(vk_code: u32, scan_code: u32, extended: bool) -> Option<&'static str> {
    match vk_code {
        0xA0 => Some("ShiftLeft"),
        0xA1 => Some("ShiftRight"),
        0xA2 => Some("ControlLeft"),
        0xA3 => Some("ControlRight"),
        0xA4 => Some("AltLeft"),
        0xA5 => Some("AltRight"),
        0x5B => Some("MetaLeft"),
        0x5C => Some("MetaRight"),
        0x09 => Some("Tab"),
        0x1B => Some("Escape"),
        0x20 => Some("Space"),
        0x14 => Some("CapsLock"),
        0x90 => Some("NumLock"),
        0x91 => Some("ScrollLock"),
        0x73 => Some("F4"),
        _ => from_windows(scan_code as u16, extended).or(match vk_code {
            0x10 => Some("ShiftLeft"),
            0x11 => Some("ControlLeft"),
            0x12 => Some("AltLeft"),
            _ => None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup() {
        assert_eq!(mac("KeyA"), Some(0));
        assert_eq!(mac("PrintScreen"), None);
        assert_eq!(windows("ArrowUp"), Some((0x48, true)));
        assert_eq!(windows("KeyA"), Some((0x1E, false)));
        assert_eq!(mac("Nope"), None);
        // 每个 code 只出现一次
        let mut codes: Vec<_> = TABLE.iter().map(|(c, ..)| *c).collect();
        codes.sort();
        let n = codes.len();
        codes.dedup();
        assert_eq!(codes.len(), n);
    }

    #[test]
    fn reverse_lookup() {
        // macOS 虚拟键码无重复（忽略 0xFFFF）
        let mut mac_vks: Vec<u16> = TABLE.iter().filter_map(|&(_, m, _)| (m != 0xFFFF).then_some(m)).collect();
        mac_vks.sort();
        let count = mac_vks.len();
        mac_vks.dedup();
        assert_eq!(mac_vks.len(), count);

        for &(code, m, _) in TABLE {
            if m != 0xFFFF {
                assert_eq!(from_mac(m), Some(code), "mac round-trip failed for {code}");
            }
        }
        assert_eq!(from_windows(0x48, true), Some("ArrowUp"));
        assert_eq!(from_windows(0x1E, false), Some("KeyA"));
        assert_eq!(from_windows_ll(0x5B, 0x5B, true), Some("MetaLeft"));
        assert_eq!(from_windows_ll(0x5C, 0x5C, true), Some("MetaRight"));
        assert_eq!(from_windows_ll(0xA4, 0x38, false), Some("AltLeft"));
        assert_eq!(from_windows_ll(0xA5, 0x38, true), Some("AltRight"));
        assert_eq!(from_windows_ll(0xA3, 0x1D, true), Some("ControlRight"));
        assert_eq!(from_windows_ll(0x09, 0x0F, false), Some("Tab"));
        assert_eq!(from_windows_ll(0x1B, 0x01, false), Some("Escape"));
        assert_eq!(from_windows_ll(0x20, 0x39, false), Some("Space"));
        assert_eq!(from_windows_ll(0x14, 0x3A, false), Some("CapsLock"));
        assert_eq!(from_windows_ll(0x90, 0x45, true), Some("NumLock"));
        assert_eq!(from_windows_ll(0x91, 0x46, false), Some("ScrollLock"));
        assert_eq!(from_windows_ll(0x73, 0x3E, false), Some("F4"));
        assert_eq!(from_windows_ll(0x44, 0x20, false), Some("KeyD"));
    }
}
