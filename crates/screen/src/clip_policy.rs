//! Windows 剪贴板粘贴文件策略（CF_HDROP 混合策略与跨平台 DROPFILES 构造）。
//!
//! - 大文件/超多文件：只挂虚拟文件（`FileGroupDescriptorW` + `FileContents`），防止拖死与撑爆临时磁盘。
//! - 中小文件（默认 ≤ 100 MB、≤ 500 个文件）：同时暴露实体路径（`CF_HDROP`）与虚拟文件，
//!   使得只认实体路径的微信、QQ、飞书、浏览器等软件也能直接 `Ctrl+V` 贴出文件。
//! - 其中极小文件（≤ 20 MB）：提前在后台线程预取落地，保证按下 `Ctrl+V` 时毫秒级响应。

use std::sync::RwLock;

use p2pcli_core::screen_clip::ClipOffer;

/// 默认最大允许落地 `CF_HDROP` 临时缓存的总大小（MB）
pub const DEFAULT_WIN_HDROP_MAX_MB: u32 = 100;
/// 可设置的最大上限（MB）
pub const MAX_WIN_HDROP_MAX_MB: u32 = 512;
/// 后台自动预取的阈值（字节）：不超过此值且启用混合模式时提前后台下载
pub const DEFAULT_WIN_HDROP_PREFETCH_BYTES: u64 = 20 * 1024 * 1024;
/// 最多允许多少个文件走混合落地，防止海量小文件目录拖慢剪贴板
pub const DEFAULT_WIN_HDROP_MAX_FILES: u32 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinClipHdropConfig {
    pub enabled: bool,
    pub max_bytes: u64,
    pub prefetch_bytes: u64,
    pub max_files: u32,
}

impl Default for WinClipHdropConfig {
    fn default() -> Self {
        Self::from_settings(true, DEFAULT_WIN_HDROP_MAX_MB)
    }
}

impl WinClipHdropConfig {
    pub fn from_settings(enabled: bool, max_mb: u32) -> Self {
        let clamped_mb = max_mb.clamp(1, MAX_WIN_HDROP_MAX_MB);
        let max_bytes = u64::from(clamped_mb) * 1024 * 1024;
        Self {
            enabled,
            max_bytes,
            prefetch_bytes: DEFAULT_WIN_HDROP_PREFETCH_BYTES.min(max_bytes),
            max_files: DEFAULT_WIN_HDROP_MAX_FILES,
        }
    }
}

static CONFIG: RwLock<WinClipHdropConfig> = RwLock::new(WinClipHdropConfig {
    enabled: true,
    max_bytes: (DEFAULT_WIN_HDROP_MAX_MB as u64) * 1024 * 1024,
    prefetch_bytes: DEFAULT_WIN_HDROP_PREFETCH_BYTES,
    max_files: DEFAULT_WIN_HDROP_MAX_FILES,
});

pub fn win_clip_hdrop_config() -> WinClipHdropConfig {
    *CONFIG.read().unwrap()
}

pub fn set_win_clip_hdrop_config(cfg: WinClipHdropConfig) {
    *CONFIG.write().unwrap() = cfg;
}

/// Windows 剪贴板写入远程文件时采取的模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinFilePasteMode {
    /// 只暴露虚拟文件（`FileGroupDescriptorW` + `FileContents`）
    VirtualOnly,
    /// 暴露虚拟文件 + `CF_HDROP`，并在首次粘贴要 `CF_HDROP` 时按需落地临时文件
    HybridLazyHdrop,
    /// 暴露虚拟文件 + `CF_HDROP`，并在写入剪贴板后立刻于后台线程预取落地
    HybridPrefetchHdrop,
}

/// 根据对方发来的剪贴板清单和本机混合配置，决定 Windows 下采用虚拟文件还是混合 `CF_HDROP`
pub fn decide_win_file_paste_mode(offer: &ClipOffer, cfg: &WinClipHdropConfig) -> WinFilePasteMode {
    if !cfg.enabled || offer.files.is_empty() || cfg.max_bytes == 0 {
        return WinFilePasteMode::VirtualOnly;
    }
    if offer.files_count.is_some_and(|c| c > cfg.max_files) {
        return WinFilePasteMode::VirtualOnly;
    }
    match offer.files_total_bytes {
        // 旧版发送方没有报总字节数时保守退回纯虚拟文件，防止误拉超大文件夹
        None => WinFilePasteMode::VirtualOnly,
        Some(bytes) if bytes > cfg.max_bytes => WinFilePasteMode::VirtualOnly,
        Some(bytes) if bytes <= cfg.prefetch_bytes => WinFilePasteMode::HybridPrefetchHdrop,
        Some(_) => WinFilePasteMode::HybridLazyHdrop,
    }
}

/// 构造 Win32 `CF_HDROP` 需要的 `DROPFILES`（`fWide = 1` Unicode UTF-16LE + 双空终止符）
pub fn encode_dropfiles_wide(paths: &[String]) -> Vec<u8> {
    // struct DROPFILES { DWORD pFiles; POINT pt; BOOL fNC; BOOL fWide; } = 20 字节
    let mut out = Vec::with_capacity(20 + paths.iter().map(|p| (p.len() + 1) * 2).sum::<usize>() + 2);
    out.extend_from_slice(&20u32.to_le_bytes()); // pFiles
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    out.extend_from_slice(&0i32.to_le_bytes()); // fNC
    out.extend_from_slice(&1i32.to_le_bytes()); // fWide = TRUE
    for p in paths {
        for unit in p.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// 解析 `DROPFILES`（测试与校验用）
pub fn decode_dropfiles_wide(bytes: &[u8]) -> Option<Vec<String>> {
    if bytes.len() < 20 {
        return None;
    }
    let offset = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    let wide = u32::from_le_bytes(bytes[16..20].try_into().ok()?) != 0;
    if !wide || offset < 20 || offset > bytes.len() {
        return None;
    }
    let payload = &bytes[offset..];
    let units: Vec<u16> = (0..payload.len() / 2)
        .map(|i| u16::from_le_bytes([payload[i * 2], payload[i * 2 + 1]]))
        .collect();
    let mut out = Vec::new();
    let mut start = 0;
    for (i, &u) in units.iter().enumerate() {
        if u == 0 {
            if i == start {
                break;
            }
            out.push(String::from_utf16(&units[start..i]).ok()?);
            start = i + 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use p2pcli_core::screen_clip::ClipFile;

    fn file_offer(total_bytes: Option<u64>, count: Option<u32>, files_empty: bool) -> ClipOffer {
        ClipOffer {
            id: 1,
            formats: vec![],
            files: if files_empty {
                vec![]
            } else {
                vec![ClipFile {
                    name: "截图.png".into(),
                    dir: false,
                }]
            },
            files_total_bytes: total_bytes,
            files_count: count,
        }
    }

    #[test]
    fn policy_decides_hybrid_vs_virtual_only() {
        let cfg = WinClipHdropConfig::default();
        assert_eq!(cfg.max_bytes, 100 * 1024 * 1024);
        assert_eq!(cfg.prefetch_bytes, 20 * 1024 * 1024);

        // 无文件或关闭开关 → VirtualOnly
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(1024), Some(1), true), &cfg),
            WinFilePasteMode::VirtualOnly
        );
        let disabled = WinClipHdropConfig::from_settings(false, 100);
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(1024), Some(1), false), &disabled),
            WinFilePasteMode::VirtualOnly
        );

        // 旧版对端无大小提示 → VirtualOnly（保守防卡死）
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(None, None, false), &cfg),
            WinFilePasteMode::VirtualOnly
        );

        // ≤ 20 MiB → 后台预取 + CF_HDROP
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(20 * 1024 * 1024), Some(1), false), &cfg),
            WinFilePasteMode::HybridPrefetchHdrop
        );

        // (20 MiB, 100 MiB] → 按需落地 + CF_HDROP
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(20 * 1024 * 1024 + 1), Some(1), false), &cfg),
            WinFilePasteMode::HybridLazyHdrop
        );
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(100 * 1024 * 1024), Some(10), false), &cfg),
            WinFilePasteMode::HybridLazyHdrop
        );

        // > 100 MiB 或超过 500 个文件 → VirtualOnly
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(100 * 1024 * 1024 + 1), Some(1), false), &cfg),
            WinFilePasteMode::VirtualOnly
        );
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(1024 * 1024), Some(501), false), &cfg),
            WinFilePasteMode::VirtualOnly
        );

        // 自定义小门槛会同步收缩 prefetch_bytes
        let small = WinClipHdropConfig::from_settings(true, 10);
        assert_eq!(small.max_bytes, 10 * 1024 * 1024);
        assert_eq!(small.prefetch_bytes, 10 * 1024 * 1024);
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(10 * 1024 * 1024), Some(1), false), &small),
            WinFilePasteMode::HybridPrefetchHdrop
        );
        assert_eq!(
            decide_win_file_paste_mode(&file_offer(Some(11 * 1024 * 1024), Some(1), false), &small),
            WinFilePasteMode::VirtualOnly
        );
    }

    #[test]
    fn dropfiles_wide_roundtrip() {
        let paths = vec![
            r"C:\Users\alice\AppData\Local\Temp\P2PCLI-clipboard\截图 1.png".to_string(),
            r"C:\Users\alice\Desktop\测试文件夹".to_string(),
        ];
        let encoded = encode_dropfiles_wide(&paths);
        assert_eq!(u32::from_le_bytes(encoded[0..4].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(encoded[16..20].try_into().unwrap()), 1);
        assert_eq!(decode_dropfiles_wide(&encoded).unwrap(), paths);
        assert_eq!(decode_dropfiles_wide(&encode_dropfiles_wide(&[])).unwrap(), Vec::<String>::new());
    }
}
