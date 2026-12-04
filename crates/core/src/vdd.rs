//! Windows 虛擬顯示器（VDD）與高權限遠控輔助狀態與規劃邏輯（跨平台純 Rust，可完整單測）。
//!
//! 實作對接開源 MIT 驅動 `VirtualDrivers/Virtual-Display-Driver`（`Root\MttVDD`、
//! 命名管道 `\\.\pipe\MTTVirtualDisplayPipe` 與 `vdd_settings.xml`），提供：
//! - 依觀看端視窗尺寸／DPI 縮放／刷新率規劃最佳顯示模式；
//! - 無損修補 `vdd_settings.xml`（保留 HDR / EDID / GPU 等既有用戶配置）；
//! - 動態虛擬屏多會話生命週期與安全還原狀態機（永遠先恢復實體顯示拓撲，再卸載虛擬屏）；
//! - 驅動狀態與受控端權限／UIPI 診斷視圖結構。

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

/// 官方 Virtual-Display-Driver 發佈頁面
pub const VDD_RELEASE_URL: &str = "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/latest";
/// 官方預設設定檔路徑
pub const VDD_DEFAULT_CONFIG_PATH: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";
/// 官方命名管道路徑
pub const VDD_PIPE_NAME: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

const STANDARD_DPI_SCALES: &[u32] = &[100, 125, 150, 175, 200, 225, 250, 300];
const STANDARD_REFRESH_RATES: &[u32] = &[60, 90, 120, 144, 165, 240];

/// 觀看端請求依本機視窗動態匹配一塊專屬虛擬屏
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VddMatchRequest {
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub scale_percent: u32,
    #[serde(default)]
    pub refresh_hz: u32,
    #[serde(default)]
    pub pause_physical: bool,
}

/// 經過邊界約束與檔位對齊後的虛擬屏目標模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VddPlannedMode {
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
    pub refresh_hz: u32,
    pub hidpi: bool,
}

/// VDD 驅動安裝／啟用狀態
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VddDriverState {
    #[default]
    NotInstalled,
    Disabled,
    Ready,
}

/// Windows 虛擬顯示器狀態視圖（供設定頁與診斷面板展示）
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VddStatusView {
    pub supported: bool,
    pub state: VddDriverState,
    pub driver_name: Option<String>,
    pub pipe_connected: bool,
    pub config_path: Option<String>,
    pub virtual_display_ids: Vec<String>,
    pub release_url: String,
    pub arch: String,
    pub note: Option<String>,
}

/// 被控端權限與 UIPI / 安全桌面狀態
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostPrivilegeStatus {
    pub elevated: bool,
    pub service_installed: bool,
    pub service_running: bool,
    pub secure_desktop: bool,
    pub uipi_blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_process: Option<String>,
    pub can_install_service: bool,
}

/// 將觀看端窗口幾何與縮放請求規劃為編碼器與 VDD 皆兼容的偶數解析度與標準檔位
pub fn plan_vdd_mode(req: &VddMatchRequest) -> VddPlannedMode {
    let raw_w = if req.width == 0 { 1920 } else { req.width };
    let raw_h = if req.height == 0 { 1080 } else { req.height };
    let width = (raw_w.clamp(640, 7680) & !1).max(640);
    let height = (raw_h.clamp(480, 4320) & !1).max(480);

    let scale_percent = if req.scale_percent == 0 {
        100
    } else {
        *STANDARD_DPI_SCALES
            .iter()
            .min_by_key(|&&s| s.abs_diff(req.scale_percent))
            .unwrap_or(&100)
    };
    let refresh_hz = if req.refresh_hz == 0 {
        60
    } else {
        STANDARD_REFRESH_RATES
            .iter()
            .copied()
            .find(|&r| r >= req.refresh_hz)
            .unwrap_or(240)
    };
    VddPlannedMode {
        width,
        height,
        scale_percent,
        refresh_hz,
        hidpi: scale_percent >= 150,
    }
}

/// 生成或無損修補 `VirtualDrivers/Virtual-Display-Driver` 的 `vdd_settings.xml`：
/// - 保留既有 `<gpu>`、`<colour>`、`<cursor>`、`<edid>`、`<hdr_advanced>`、`<color_advanced>` 等自訂配置；
/// - 更新 `<monitors><count>N</count></monitors>`；
/// - 去重追加額外解析度與刷新率。
pub fn patch_vdd_settings_xml(
    existing: Option<&str>,
    monitor_count: u32,
    extra_modes: &[(u32, u32, u32)],
) -> String {
    let count = monitor_count.clamp(1, 4);
    let mut normalized_modes: Vec<(u32, u32, u32)> = Vec::new();
    for &(w, h, r) in extra_modes {
        let pw = (w.clamp(640, 7680) & !1).max(640);
        let ph = (h.clamp(480, 4320) & !1).max(480);
        let pr = if r == 0 { 60 } else { r.clamp(24, 240) };
        if !normalized_modes.contains(&(pw, ph, pr)) {
            normalized_modes.push((pw, ph, pr));
        }
    }

    let base = match existing {
        Some(raw) if raw.contains("<vdd_settings>") && raw.contains("</vdd_settings>") => raw.to_string(),
        _ => default_vdd_settings_xml(count),
    };

    let mut xml = set_monitor_count(&base, count);
    let mut rates: Vec<u32> = normalized_modes.iter().map(|m| m.2).collect();
    rates.sort_unstable();
    rates.dedup();
    xml = ensure_global_refresh_rates(&xml, &rates);
    xml = ensure_resolutions(&xml, &normalized_modes);
    xml
}

fn default_vdd_settings_xml(count: u32) -> String {
    format!(
        "<?xml version='1.0' encoding='utf-8'?>\n\
<vdd_settings>\n\
    <monitors>\n\
        <count>{count}</count>\n\
    </monitors>\n\
    <gpu>\n\
        <friendlyname>default</friendlyname>\n\
    </gpu>\n\
    <global>\n\
        <g_refresh_rate>60</g_refresh_rate>\n\
        <g_refresh_rate>90</g_refresh_rate>\n\
        <g_refresh_rate>120</g_refresh_rate>\n\
        <g_refresh_rate>144</g_refresh_rate>\n\
        <g_refresh_rate>165</g_refresh_rate>\n\
        <g_refresh_rate>240</g_refresh_rate>\n\
    </global>\n\
    <resolutions>\n\
        <resolution>\n\
            <width>1920</width>\n\
            <height>1080</height>\n\
            <refresh_rate>60</refresh_rate>\n\
        </resolution>\n\
        <resolution>\n\
            <width>2560</width>\n\
            <height>1440</height>\n\
            <refresh_rate>60</refresh_rate>\n\
        </resolution>\n\
        <resolution>\n\
            <width>3840</width>\n\
            <height>2160</height>\n\
            <refresh_rate>60</refresh_rate>\n\
        </resolution>\n\
    </resolutions>\n\
    <logging>\n\
        <SendLogsThroughPipe>true</SendLogsThroughPipe>\n\
        <logging>false</logging>\n\
        <debuglogging>false</debuglogging>\n\
    </logging>\n\
</vdd_settings>\n"
    )
}

fn replace_tag_value(segment: &str, tag: &str, value: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = segment.find(&open)? + open.len();
    let rel_end = segment[start..].find(&close)?;
    let end = start + rel_end;
    let mut out = String::with_capacity(segment.len() + value.len());
    out.push_str(&segment[..start]);
    out.push_str(value);
    out.push_str(&segment[end..]);
    Some(out)
}

fn extract_tag_value<'a>(segment: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = segment.find(&open)? + open.len();
    let rel_end = segment[start..].find(&close)?;
    Some(segment[start..start + rel_end].trim())
}

fn set_monitor_count(xml: &str, count: u32) -> String {
    let count_str = count.to_string();
    if let (Some(ms), Some(me)) = (xml.find("<monitors>"), xml.find("</monitors>"))
        && ms < me
    {
        let inner = &xml[ms..me + "</monitors>".len()];
        if let Some(updated) = replace_tag_value(inner, "count", &count_str) {
            let mut out = String::with_capacity(xml.len() + 8);
            out.push_str(&xml[..ms]);
            out.push_str(&updated);
            out.push_str(&xml[me + "</monitors>".len()..]);
            return out;
        }
    }
    if let Some(pos) = xml.find("<vdd_settings>") {
        let insert_at = pos + "<vdd_settings>".len();
        let block = format!("\n    <monitors>\n        <count>{count_str}</count>\n    </monitors>");
        let mut out = String::with_capacity(xml.len() + block.len());
        out.push_str(&xml[..insert_at]);
        out.push_str(&block);
        out.push_str(&xml[insert_at..]);
        return out;
    }
    xml.to_string()
}

fn ensure_global_refresh_rates(xml: &str, rates: &[u32]) -> String {
    if rates.is_empty() {
        return xml.to_string();
    }
    if let (Some(gs), Some(ge)) = (xml.find("<global>"), xml.find("</global>"))
        && gs < ge
    {
        let block = &xml[gs..ge];
        let mut existing_rates = Vec::new();
        let mut cursor = block;
        while let Some(pos) = cursor.find("<g_refresh_rate>") {
            let rest = &cursor[pos + "<g_refresh_rate>".len()..];
            if let Some(end) = rest.find("</g_refresh_rate>") {
                if let Ok(v) = rest[..end].trim().parse::<u32>() {
                    existing_rates.push(v);
                }
                cursor = &rest[end + "</g_refresh_rate>".len()..];
            } else {
                break;
            }
        }
        let mut extra = String::new();
        for &r in rates {
            if !existing_rates.contains(&r) {
                extra.push_str(&format!("        <g_refresh_rate>{r}</g_refresh_rate>\n    "));
            }
        }
        if extra.is_empty() {
            return xml.to_string();
        }
        let mut out = String::with_capacity(xml.len() + extra.len());
        out.push_str(&xml[..ge]);
        if !xml[..ge].ends_with('\n') && !xml[..ge].ends_with("    ") {
            out.push('\n');
            out.push_str("    ");
        }
        out.push_str(&extra);
        out.push_str(&xml[ge..]);
        return out;
    }
    if let Some(pos) = xml.find("</vdd_settings>") {
        let mut block = String::from("    <global>\n");
        for &r in rates {
            block.push_str(&format!("        <g_refresh_rate>{r}</g_refresh_rate>\n"));
        }
        block.push_str("    </global>\n");
        let mut out = String::with_capacity(xml.len() + block.len());
        out.push_str(&xml[..pos]);
        out.push_str(&block);
        out.push_str(&xml[pos..]);
        return out;
    }
    xml.to_string()
}

fn ensure_resolutions(xml: &str, modes: &[(u32, u32, u32)]) -> String {
    if modes.is_empty() {
        return xml.to_string();
    }
    if let (Some(rs), Some(re)) = (xml.find("<resolutions>"), xml.find("</resolutions>"))
        && rs < re
    {
        let block = &xml[rs..re];
        let mut existing: Vec<(u32, u32, u32)> = Vec::new();
        let mut cursor = block;
        while let Some(pos) = cursor.find("<resolution>") {
            let after = &cursor[pos..];
            if let Some(end) = after.find("</resolution>") {
                let item = &after[..end + "</resolution>".len()];
                if let (Some(w), Some(h), Some(r)) = (
                    extract_tag_value(item, "width").and_then(|v| v.parse::<u32>().ok()),
                    extract_tag_value(item, "height").and_then(|v| v.parse::<u32>().ok()),
                    extract_tag_value(item, "refresh_rate").and_then(|v| v.parse::<u32>().ok()),
                ) {
                    existing.push((w, h, r));
                }
                cursor = &after[end + "</resolution>".len()..];
            } else {
                break;
            }
        }
        let mut extra = String::new();
        for &(w, h, r) in modes {
            if !existing.contains(&(w, h, r)) {
                extra.push_str(&format!(
                    "        <resolution>\n            <width>{w}</width>\n            <height>{h}</height>\n            <refresh_rate>{r}</refresh_rate>\n        </resolution>\n"
                ));
            }
        }
        if extra.is_empty() {
            return xml.to_string();
        }
        let mut out = String::with_capacity(xml.len() + extra.len());
        out.push_str(&xml[..re]);
        if !xml[..re].ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&extra);
        if !extra.ends_with("    ") {
            out.push_str("    ");
        }
        out.push_str(&xml[re..]);
        return out;
    }
    if let Some(pos) = xml.find("</vdd_settings>") {
        let mut block = String::from("    <resolutions>\n");
        for &(w, h, r) in modes {
            block.push_str(&format!(
                "        <resolution>\n            <width>{w}</width>\n            <height>{h}</height>\n            <refresh_rate>{r}</refresh_rate>\n        </resolution>\n"
            ));
        }
        block.push_str("    </resolutions>\n");
        let mut out = String::with_capacity(xml.len() + block.len());
        out.push_str(&xml[..pos]);
        out.push_str(&block);
        out.push_str(&xml[pos..]);
        return out;
    }
    xml.to_string()
}

/// 顯示拓撲備份（寫入 `data_dir/vdd-topology-backup.json`，用於異常崩潰後下次啟動自動復原實體屏）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VddTopologyBackup {
    pub created_at_secs: u64,
    pub active_display_ids: Vec<String>,
    pub opaque_snapshot: String,
}

impl VddTopologyBackup {
    pub fn save_to(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        crate::store::write_private(path, &bytes)
    }

    pub fn load_from(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn remove_file(path: &Path) {
        let _ = std::fs::remove_file(path);
    }
}

/// 多會話動態虛擬屏與實體屏暫停生命週期狀態機
#[derive(Debug, Default)]
pub struct VddLifecycleStateMachine {
    active_sessions: BTreeMap<u64, VddSessionEntry>,
    virtual_display_id: Option<String>,
    physical_paused: bool,
    driver_was_disabled: bool,
}

#[derive(Debug, Clone)]
pub struct VddSessionEntry {
    pub planned: VddPlannedMode,
    pub pause_physical: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VddReleasePlan {
    pub restore_physical_first: bool,
    pub detach_virtual_display: Option<String>,
    pub disable_driver_if_was_disabled: bool,
}

impl VddLifecycleStateMachine {
    pub fn acquire(
        &mut self,
        session_id: u64,
        display_id: String,
        req: &VddMatchRequest,
        driver_was_disabled: bool,
    ) -> VddPlannedMode {
        let planned = plan_vdd_mode(req);
        if self.active_sessions.is_empty() {
            self.virtual_display_id = Some(display_id);
            self.driver_was_disabled = driver_was_disabled;
        }
        self.active_sessions.insert(
            session_id,
            VddSessionEntry {
                planned,
                pause_physical: req.pause_physical,
            },
        );
        if req.pause_physical {
            self.physical_paused = true;
        }
        planned
    }

    pub fn resize(&mut self, session_id: u64, req: &VddMatchRequest) -> Option<VddPlannedMode> {
        let planned = plan_vdd_mode(req);
        let entry = self.active_sessions.get_mut(&session_id)?;
        entry.planned = planned;
        entry.pause_physical = req.pause_physical;
        if req.pause_physical {
            self.physical_paused = true;
        }
        Some(planned)
    }

    pub fn any_pause_physical(&self) -> bool {
        self.active_sessions.values().any(|e| e.pause_physical)
    }

    pub fn physical_paused(&self) -> bool {
        self.physical_paused
    }

    pub fn set_physical_paused(&mut self, paused: bool) {
        self.physical_paused = paused;
    }

    pub fn virtual_display_id(&self) -> Option<&str> {
        self.virtual_display_id.as_deref()
    }

    pub fn active_count(&self) -> usize {
        self.active_sessions.len()
    }

    /// 釋放單一會話；僅當最後一個活躍會話離開時才產生「先恢復實體屏，再移除虛擬屏」的清理計畫
    pub fn release(&mut self, session_id: u64) -> VddReleasePlan {
        self.active_sessions.remove(&session_id);
        if self.active_sessions.is_empty() {
            let restore_physical_first = self.physical_paused;
            self.physical_paused = false;
            let detach_virtual_display = self.virtual_display_id.take();
            let disable_driver_if_was_disabled = self.driver_was_disabled;
            self.driver_was_disabled = false;
            return VddReleasePlan {
                restore_physical_first,
                detach_virtual_display,
                disable_driver_if_was_disabled,
            };
        }
        // 還有其他會話存在，但若沒有任何剩餘會話要求暫停實體屏，也應先恢復實體屏
        let still_pause = self.any_pause_physical();
        let restore_physical_first = self.physical_paused && !still_pause;
        if restore_physical_first {
            self.physical_paused = false;
        }
        VddReleasePlan {
            restore_physical_first,
            detach_virtual_display: None,
            disable_driver_if_was_disabled: false,
        }
    }
}

/// 命名管道 IPC 共享認證權杖檔案名稱（寫於固定資料目錄內，僅本機使用者與 SYSTEM 可讀寫）
pub const SERVICE_IPC_TOKEN_FILE: &str = "service-ipc.token";

/// 檢查 Windows 服務命名管道認證權杖格式（32–256 位可見 ASCII 字元）
pub fn is_valid_service_ipc_token(token: &str) -> bool {
    let trimmed = token.trim();
    (32..=256).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_graphic())
}

/// 讀取資料目錄中的 Windows 服務命名管道認證權杖；檔案不存在或格式無效則回傳 `None`
pub fn read_service_ipc_token(data_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(data_dir.join(SERVICE_IPC_TOKEN_FILE)).ok()?;
    let trimmed = raw.trim();
    is_valid_service_ipc_token(trimmed).then(|| trimmed.to_string())
}

/// 確保資料目錄存在有效且私密的 Windows 服務命名管道認證權杖
pub fn ensure_service_ipc_token(data_dir: &Path) -> Result<String> {
    if let Some(existing) = read_service_ipc_token(data_dir) {
        return Ok(existing);
    }
    let secret: [u8; 32] = rand::random();
    let token = hex::encode(secret);
    let path = data_dir.join(SERVICE_IPC_TOKEN_FILE);
    crate::store::write_private(&path, format!("{token}\n").as_bytes())?;
    Ok(token)
}

/// 常數時間比較兩段敏感權杖字串，避免時序側信道洩漏
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let mut diff = ab.len() ^ bb.len();
    for i in 0..ab.len().min(bb.len()) {
        diff |= (ab[i] ^ bb[i]) as usize;
    }
    diff == 0
}

/// 檢查連線至系統服務命名管道的進程檔名是否屬於 P2PCLI 發行套件二進位
pub fn is_allowed_ipc_client_exe_name(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let name = raw.rsplit(['\\', '/']).next().unwrap_or("");
    matches!(
        name.to_ascii_lowercase().as_str(),
        "p2pcli.exe" | "p2pcli-app.exe" | "p2pcli-service.exe"
    )
}

/// 在提權助手寫入 `C:\VirtualDisplayDriver\vdd_settings.xml` 前做嚴格 XML 安全與大小校驗
pub fn validate_vdd_settings_xml(xml: &str) -> Result<()> {
    const MAX_VDD_XML_BYTES: usize = 256 * 1024;
    if xml.trim().is_empty() {
        bail!("VDD 設定 XML 不可為空");
    }
    if xml.len() > MAX_VDD_XML_BYTES {
        bail!("VDD 設定 XML 超過大小上限（{MAX_VDD_XML_BYTES} 位元組）");
    }
    if xml.contains('\0') {
        bail!("VDD 設定 XML 包含非法字元");
    }
    let lower = xml.to_ascii_lowercase();
    if lower.contains("<!doctype") || lower.contains("<!entity") || lower.contains("<?import") {
        bail!("VDD 設定 XML 不可包含 DTD 或外部實體宣告");
    }
    if !lower.contains("<vdd_settings")
        || (!lower.contains("</vdd_settings>") && !lower.contains("<vdd_settings/>"))
    {
        bail!("VDD 設定 XML 缺少必要的 <vdd_settings> 根節點");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_vdd_mode_clamps_even_and_normalizes_scale_and_hz() {
        // MacBook 16:10 視窗 (1513x945, 195% scale, 120Hz)
        let p = plan_vdd_mode(&VddMatchRequest {
            width: 1513,
            height: 945,
            scale_percent: 195,
            refresh_hz: 120,
            pause_physical: true,
        });
        assert_eq!(p.width, 1512);
        assert_eq!(p.height, 944);
        assert_eq!(p.scale_percent, 200);
        assert_eq!(p.refresh_hz, 120);
        assert!(p.hidpi);

        // 超小與超限值保護
        let small = plan_vdd_mode(&VddMatchRequest {
            width: 320,
            height: 200,
            scale_percent: 110,
            refresh_hz: 75,
            pause_physical: false,
        });
        assert_eq!(small.width, 640);
        assert_eq!(small.height, 480);
        assert_eq!(small.scale_percent, 100);
        assert_eq!(small.refresh_hz, 90);
        assert!(!small.hidpi);
    }

    #[test]
    fn patch_vdd_settings_xml_creates_and_preserves_existing_sections() {
        let fresh = patch_vdd_settings_xml(None, 2, &[(2880, 1800, 120)]);
        assert!(fresh.contains("<count>2</count>"));
        assert!(fresh.contains("<width>2880</width>"));
        assert!(fresh.contains("<height>1800</height>"));
        assert!(fresh.contains("<refresh_rate>120</refresh_rate>"));
        assert!(fresh.contains("<SendLogsThroughPipe>true</SendLogsThroughPipe>"));

        let custom = "<?xml version='1.0' encoding='utf-8'?>\n\
<vdd_settings>\n\
    <monitors>\n\
        <count>1</count>\n\
    </monitors>\n\
    <global>\n\
        <g_refresh_rate>60</g_refresh_rate>\n\
    </global>\n\
    <resolutions>\n\
        <resolution>\n\
            <width>1920</width>\n\
            <height>1080</height>\n\
            <refresh_rate>60</refresh_rate>\n\
        </resolution>\n\
    </resolutions>\n\
    <hdr_advanced>\n\
        <hdr10_static_metadata>\n\
            <enabled>true</enabled>\n\
        </hdr10_static_metadata>\n\
    </hdr_advanced>\n\
</vdd_settings>\n";
        let patched = patch_vdd_settings_xml(
            Some(custom),
            2,
            &[(1920, 1080, 60), (2560, 1600, 120)],
        );
        assert!(patched.contains("<count>2</count>"));
        assert!(!patched.contains("<count>1</count>"));
        // 保留既有 HDR 設定
        assert!(patched.contains("<hdr_advanced>"));
        assert!(patched.contains("<enabled>true</enabled>"));
        // 不重複插入 1920x1080@60
        assert_eq!(patched.matches("<width>1920</width>").count(), 1);
        assert!(patched.contains("<width>2560</width>"));
        assert!(patched.contains("<g_refresh_rate>120</g_refresh_rate>"));
    }

    #[test]
    fn vdd_lifecycle_state_machine_restores_physical_before_detaching() {
        let mut sm = VddLifecycleStateMachine::default();
        let req1 = VddMatchRequest {
            width: 2560,
            height: 1600,
            scale_percent: 200,
            refresh_hz: 120,
            pause_physical: true,
        };
        let req2 = VddMatchRequest {
            width: 1920,
            height: 1080,
            scale_percent: 100,
            refresh_hz: 60,
            pause_physical: false,
        };
        sm.acquire(1, r"\\.\DISPLAY4".into(), &req1, true);
        sm.acquire(2, r"\\.\DISPLAY4".into(), &req2, true);
        assert_eq!(sm.active_count(), 2);
        assert!(sm.physical_paused());

        // 會話 1 離開，會話 2 沒暫停實體屏：先恢復實體屏，但還不能卸載虛擬屏
        let p1 = sm.release(1);
        assert!(p1.restore_physical_first);
        assert_eq!(p1.detach_virtual_display, None);
        assert!(!p1.disable_driver_if_was_disabled);

        // 會話 2 離開：最後一個會話釋放時卸載虛擬屏並恢復驅動停用狀態
        let p2 = sm.release(2);
        assert!(!p2.restore_physical_first);
        assert_eq!(p2.detach_virtual_display.as_deref(), Some(r"\\.\DISPLAY4"));
        assert!(p2.disable_driver_if_was_disabled);
        assert_eq!(sm.active_count(), 0);
    }

    #[test]
    fn service_ipc_token_generation_validation_and_constant_time_eq() {
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-vdd-tok-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(read_service_ipc_token(&dir).is_none());

        let tok = ensure_service_ipc_token(&dir).unwrap();
        assert_eq!(tok.len(), 64);
        assert!(is_valid_service_ipc_token(&tok));
        assert_eq!(read_service_ipc_token(&dir).as_deref(), Some(tok.as_str()));
        // 再次呼叫應重用同一個 token，不任意輪換導致既有用戶端失效
        assert_eq!(ensure_service_ipc_token(&dir).unwrap(), tok);

        assert!(constant_time_eq(&tok, &tok));
        assert!(!constant_time_eq(&tok, "short"));
        let mut altered = tok.clone();
        let last = altered.pop().unwrap();
        altered.push(if last == '0' { '1' } else { '0' });
        assert!(!constant_time_eq(&tok, &altered));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_vdd_xml_and_client_exe_guards() {
        assert!(validate_vdd_settings_xml("<vdd_settings><monitors><count>1</count></monitors></vdd_settings>").is_ok());
        assert!(validate_vdd_settings_xml("<vdd_settings/>").is_ok());
        assert!(validate_vdd_settings_xml("").is_err());
        assert!(validate_vdd_settings_xml("<other/>").is_err());
        assert!(validate_vdd_settings_xml("<!DOCTYPE foo><vdd_settings/>").is_err());
        assert!(validate_vdd_settings_xml("<!ENTITY x SYSTEM 'file:///etc/passwd'><vdd_settings/>").is_err());
        assert!(validate_vdd_settings_xml("<vdd_settings>\0</vdd_settings>").is_err());

        assert!(is_allowed_ipc_client_exe_name(Path::new(r"C:\Program Files\P2PCLI\P2PCLI.exe")));
        assert!(is_allowed_ipc_client_exe_name(Path::new(r"C:\dev\p2pcli-app.exe")));
        assert!(is_allowed_ipc_client_exe_name(Path::new(r"C:\dev\p2pcli-service.exe")));
        assert!(!is_allowed_ipc_client_exe_name(Path::new(r"C:\Users\Public\evil.exe")));
    }
}
