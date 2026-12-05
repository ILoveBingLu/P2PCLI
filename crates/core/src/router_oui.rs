//! 路由器品牌与管理后台识别：结合默认网关 IP 与 `vendor/netdev` 的 MAC OUI 识别网关设备品牌。

use std::net::{Ipv4Addr, Ipv6Addr};

use netdev::MacAddr;
use netdev::net::db::oui;
use serde::Serialize;

/// 识别到的默认网关（路由器 / 光猫）信息
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouterInfo {
    pub gateway_ipv4: Option<String>,
    pub gateway_ipv6: Option<String>,
    pub gateway_mac: Option<String>,
    /// 可在浏览器打开的路由器管理后台地址（仅私有网段）
    pub admin_url: Option<String>,
    /// 稳定品牌标识：xiaomi / asus / tplink / huawei / zte / openwrt / ikuai / netgear / tenda / ruijie / h3c / mikrotik / ubiquiti / isp_modem / virtual / generic
    pub brand_id: String,
    pub brand_name: String,
    /// 识别依据：mac_oui / gateway_ip_heuristic / virtual_mac / unknown
    pub detection_source: &'static str,
    pub is_virtual_gateway: bool,
}

impl Default for RouterInfo {
    fn default() -> Self {
        Self {
            gateway_ipv4: None,
            gateway_ipv6: None,
            gateway_mac: None,
            admin_url: None,
            brand_id: "generic".to_string(),
            brand_name: "未知路由器".to_string(),
            detection_source: "unknown",
            is_virtual_gateway: false,
        }
    }
}

struct OuiEntry {
    prefix: &'static str,
    brand_id: &'static str,
    brand_name: &'static str,
}

const ROUTER_OUIS: &[OuiEntry] = &[
    // 小米 / 红米（Xiaomi / Redmi）
    OuiEntry { prefix: "0C:1D:AF", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "14:F6:5A", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "18:59:36", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "20:82:C0", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "28:6C:07", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "34:CE:00", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "3C:BD:3E", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "4C:49:E3", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "50:64:2B", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "58:44:98", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "64:09:80", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "68:DF:DD", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "74:51:BA", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "78:11:DC", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "7C:1D:D9", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "88:C3:97", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "8C:BE:BE", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "98:FA:E3", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "9C:99:A0", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "A4:50:46", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "AC:C1:EE", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "B0:E2:35", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "C4:0B:CB", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "C8:28:32", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "CC:4B:73", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "D4:97:0B", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "E4:46:DA", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "EC:41:18", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "F0:B4:29", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "F4:8B:32", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    OuiEntry { prefix: "FC:64:BA", brand_id: "xiaomi", brand_name: "小米 / 红米路由器" },
    // 华硕（ASUS）
    OuiEntry { prefix: "04:92:26", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "04:D4:C4", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "08:60:6E", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "10:7B:44", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "10:BF:48", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "14:DA:E9", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "1C:87:2C", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "2C:4D:54", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "2C:FD:A1", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "30:5A:3A", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "38:D5:47", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "40:B0:76", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "50:46:5D", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "54:A0:50", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "60:45:CB", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "70:8B:CD", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "74:D0:2B", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "88:D7:F6", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "9C:5C:8E", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "A8:5E:45", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "AC:22:0B", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "AC:9E:17", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "B0:6E:BF", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "BC:EE:7B", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "C8:60:00", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "D4:5D:64", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "E0:3F:49", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "F0:2F:74", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "F4:6D:04", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    OuiEntry { prefix: "FC:34:97", brand_id: "asus", brand_name: "华硕（ASUS）路由器" },
    // TP-Link / 普联 / 水星 / 迅捷
    OuiEntry { prefix: "00:1D:0F", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "00:23:CD", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "10:FE:ED", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "14:CC:20", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "14:CF:92", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "1C:3B:F3", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "20:DC:E6", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "30:B5:C2", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "3C:46:D8", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "40:3F:8C", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "50:C7:BF", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "54:AF:97", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "5C:A6:E6", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "60:E3:27", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "64:70:02", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "74:DA:88", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "78:44:76", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "84:16:F9", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "90:F6:52", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "98:DA:C4", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "A0:F3:C1", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "A8:15:4D", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "AC:84:C6", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "B0:4E:26", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "B0:95:75", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "B4:B0:24", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "C0:06:C3", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "C4:E9:84", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "D4:6E:0E", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "D8:07:B6", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "DC:FE:18", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "E4:D3:32", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "E8:94:F6", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "EC:08:6B", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "F4:F2:6D", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    OuiEntry { prefix: "F8:1A:67", brand_id: "tplink", brand_name: "TP-Link 路由器" },
    // 华为 / 荣耀（Huawei / Honor）
    OuiEntry { prefix: "00:E0:FC", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "04:F9:38", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "08:19:A6", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "10:47:80", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "14:B9:68", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "20:F3:A3", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "24:09:95", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "28:6E:D4", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "34:6B:D3", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "38:F8:89", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "48:46:FB", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "4C:54:99", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "54:89:98", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "60:DE:44", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "70:72:3C", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "78:D7:52", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "80:B6:86", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "88:CE:FA", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "9C:28:EF", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "A4:99:47", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "AC:E2:15", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "B4:30:52", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "C0:70:09", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "CC:A2:23", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "D4:6A:A8", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "E0:24:7F", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "EC:23:3D", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "F4:55:9C", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "F8:E8:11", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    OuiEntry { prefix: "FC:48:EF", brand_id: "huawei", brand_name: "华为 / 荣耀路由器" },
    // 中兴（ZTE / 运营商光猫常见）
    OuiEntry { prefix: "00:19:C6", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "00:22:93", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "00:26:ED", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "14:60:80", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "2C:95:7F", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "34:4B:50", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "4C:09:B4", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "54:22:F8", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "68:1A:B2", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "74:97:81", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "84:74:2A", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "98:F5:37", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "B4:B3:62", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "C8:64:C7", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "D0:15:4A", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "E0:C3:F3", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    OuiEntry { prefix: "F4:6D:E2", brand_id: "zte", brand_name: "中兴（ZTE）路由器 / 光猫" },
    // 网件（Netgear）
    OuiEntry { prefix: "00:09:5B", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "00:14:6C", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "00:1E:2A", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "10:0D:7F", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "20:4E:7F", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "28:C6:8E", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "30:46:9A", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "44:94:FC", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "6C:B0:CE", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "84:1B:5E", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "9C:3D:CF", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "A0:40:A0", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "B0:7F:B9", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "C0:3F:0E", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "E0:46:9A", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    OuiEntry { prefix: "E4:F4:C6", brand_id: "netgear", brand_name: "网件（Netgear）路由器" },
    // 腾达（Tenda）
    OuiEntry { prefix: "04:95:E6", brand_id: "tenda", brand_name: "腾达（Tenda）路由器" },
    OuiEntry { prefix: "50:0F:F5", brand_id: "tenda", brand_name: "腾达（Tenda）路由器" },
    OuiEntry { prefix: "B4:0F:3B", brand_id: "tenda", brand_name: "腾达（Tenda）路由器" },
    OuiEntry { prefix: "C8:3A:35", brand_id: "tenda", brand_name: "腾达（Tenda）路由器" },
    OuiEntry { prefix: "CC:2D:21", brand_id: "tenda", brand_name: "腾达（Tenda）路由器" },
    OuiEntry { prefix: "D8:32:14", brand_id: "tenda", brand_name: "腾达（Tenda）路由器" },
    OuiEntry { prefix: "E8:65:D4", brand_id: "tenda", brand_name: "腾达（Tenda）路由器" },
    // 锐捷（Ruijie）
    OuiEntry { prefix: "00:D0:F8", brand_id: "ruijie", brand_name: "锐捷（Ruijie）路由器" },
    OuiEntry { prefix: "14:14:4B", brand_id: "ruijie", brand_name: "锐捷（Ruijie）路由器" },
    OuiEntry { prefix: "58:69:6C", brand_id: "ruijie", brand_name: "锐捷（Ruijie）路由器" },
    OuiEntry { prefix: "80:05:88", brand_id: "ruijie", brand_name: "锐捷（Ruijie）路由器" },
    OuiEntry { prefix: "B0:55:08", brand_id: "ruijie", brand_name: "锐捷（Ruijie）路由器" },
    OuiEntry { prefix: "CC:D8:1F", brand_id: "ruijie", brand_name: "锐捷（Ruijie）路由器" },
    OuiEntry { prefix: "EC:B9:70", brand_id: "ruijie", brand_name: "锐捷（Ruijie）路由器" },
    // 新华三（H3C）
    OuiEntry { prefix: "00:0F:E2", brand_id: "h3c", brand_name: "H3C 新华三路由器" },
    OuiEntry { prefix: "38:22:D6", brand_id: "h3c", brand_name: "H3C 新华三路由器" },
    OuiEntry { prefix: "4C:1F:CC", brand_id: "h3c", brand_name: "H3C 新华三路由器" },
    OuiEntry { prefix: "70:F9:6D", brand_id: "h3c", brand_name: "H3C 新华三路由器" },
    OuiEntry { prefix: "80:F6:2E", brand_id: "h3c", brand_name: "H3C 新华三路由器" },
    OuiEntry { prefix: "9C:06:1B", brand_id: "h3c", brand_name: "H3C 新华三路由器" },
    OuiEntry { prefix: "C4:CA:D9", brand_id: "h3c", brand_name: "H3C 新华三路由器" },
    OuiEntry { prefix: "E8:F7:24", brand_id: "h3c", brand_name: "H3C 新华三路由器" },
    // MikroTik / RouterOS
    OuiEntry { prefix: "00:0C:42", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "08:55:31", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "18:FD:74", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "2C:C8:1B", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "48:8F:5A", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "4C:5E:0C", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "64:D1:54", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "74:4D:28", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "B8:69:F4", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "C4:AD:34", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "CC:2D:E0", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "D4:01:C3", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "DC:2C:6E", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    OuiEntry { prefix: "E4:8D:8C", brand_id: "mikrotik", brand_name: "MikroTik RouterOS" },
    // Ubiquiti / UniFi
    OuiEntry { prefix: "00:15:6D", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "04:18:D6", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "18:E8:29", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "24:A4:3C", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "44:D9:E7", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "68:72:51", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "74:83:C2", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "78:8A:20", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "80:2A:A8", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "B4:FB:E4", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "DC:9F:DB", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "E0:63:DA", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "F0:9F:C2", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    OuiEntry { prefix: "FC:EC:DA", brand_id: "ubiquiti", brand_name: "Ubiquiti UniFi" },
    // 爱快（iKuai）常见 OUI
    OuiEntry { prefix: "7C:A2:3E", brand_id: "ikuai", brand_name: "爱快（iKuai）软路由" },
    OuiEntry { prefix: "F0:92:B4", brand_id: "ikuai", brand_name: "爱快（iKuai）软路由" },
];

fn lookup_oui(mac_upper: &str) -> Option<&'static OuiEntry> {
    let prefix = mac_upper.get(0..8)?;
    ROUTER_OUIS.iter().find(|e| e.prefix == prefix)
}

fn heuristic_from_gateway_ip(ip: Ipv4Addr) -> Option<(&'static str, &'static str)> {
    match ip.octets() {
        [192, 168, 31, 1] => Some(("xiaomi", "疑似小米 / 红米路由器")),
        [192, 168, 50, 1] => Some(("asus", "疑似华硕（ASUS）路由器")),
        [192, 168, 3, 1] => Some(("huawei", "疑似华为 / 荣耀路由器")),
        [192, 168, 100, 1] => Some(("isp_modem", "疑似运营商光猫（路由模式）")),
        [192, 168, 123, 1] => Some(("openwrt", "疑似 OpenWrt / 老毛子软路由")),
        _ => None,
    }
}

/// 识别某个品牌是否属于已知家用路由器（而非酒店/企业网关）
pub fn is_home_router_brand(brand_id: &str) -> bool {
    matches!(
        brand_id,
        "xiaomi" | "asus" | "tplink" | "huawei" | "zte" | "openwrt" | "ikuai" | "netgear" | "tenda" | "isp_modem"
    )
}

fn format_admin_url(v4: Option<Ipv4Addr>) -> Option<String> {
    let ip = v4?;
    let octets = ip.octets();
    let is_private_or_cgnat = ip.is_private() || (octets[0] == 100 && (octets[1] & 0xC0) == 64);
    is_private_or_cgnat.then(|| format!("http://{ip}"))
}

/// 根据网关 IP 和 MAC 地址识别路由器品牌与后台地址（纯函数，便于单测）
pub fn identify_router(
    gateway_v4: Option<Ipv4Addr>,
    gateway_v6: Option<Ipv6Addr>,
    mac: Option<MacAddr>,
) -> RouterInfo {
    let admin_url = format_admin_url(gateway_v4);
    let mac_clean = mac.filter(|m| !oui::is_known_loopback_mac(m) && *m != MacAddr::zero());
    let mac_str = mac_clean.map(|m| m.address().to_uppercase());

    if let Some(m) = mac_clean {
        if oui::is_virtual_mac(&m) {
            return RouterInfo {
                gateway_ipv4: gateway_v4.map(|ip| ip.to_string()),
                gateway_ipv6: gateway_v6.map(|ip| ip.to_string()),
                gateway_mac: mac_str,
                admin_url,
                brand_id: "virtual".to_string(),
                brand_name: "虚拟网卡 / 虚拟机网关".to_string(),
                detection_source: "virtual_mac",
                is_virtual_gateway: true,
            };
        }
        if let Some(upper) = &mac_str
            && let Some(entry) = lookup_oui(upper)
        {
            return RouterInfo {
                gateway_ipv4: gateway_v4.map(|ip| ip.to_string()),
                gateway_ipv6: gateway_v6.map(|ip| ip.to_string()),
                gateway_mac: mac_str,
                admin_url,
                brand_id: entry.brand_id.to_string(),
                brand_name: entry.brand_name.to_string(),
                detection_source: "mac_oui",
                is_virtual_gateway: false,
            };
        }
    }

    if let Some(ip) = gateway_v4
        && let Some((brand_id, brand_name)) = heuristic_from_gateway_ip(ip)
    {
        return RouterInfo {
            gateway_ipv4: Some(ip.to_string()),
            gateway_ipv6: gateway_v6.map(|v6| v6.to_string()),
            gateway_mac: mac_str,
            admin_url,
            brand_id: brand_id.to_string(),
            brand_name: brand_name.to_string(),
            detection_source: "gateway_ip_heuristic",
            is_virtual_gateway: false,
        };
    }

    RouterInfo {
        gateway_ipv4: gateway_v4.map(|ip| ip.to_string()),
        gateway_ipv6: gateway_v6.map(|ip| ip.to_string()),
        gateway_mac: mac_str,
        admin_url,
        brand_id: "generic".to_string(),
        brand_name: if gateway_v4.is_some() {
            "通用路由器".to_string()
        } else {
            "未检测到默认网关".to_string()
        },
        detection_source: "unknown",
        is_virtual_gateway: false,
    }
}

/// 通过 `netdev::get_default_gateway`（回退默认网卡网关）自动识别当前默认路由器
pub fn detect_default_router() -> RouterInfo {
    let gw = netdev::get_default_gateway()
        .ok()
        .or_else(|| netdev::get_default_interface().ok().and_then(|iface| iface.gateway));
    match gw {
        Some(dev) => identify_router(
            dev.ipv4.first().copied(),
            dev.ipv6.first().copied(),
            Some(dev.mac_addr),
        ),
        None => RouterInfo::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_major_router_brands_by_mac_oui() {
        let xiaomi = identify_router(
            Some(Ipv4Addr::new(192, 168, 31, 1)),
            None,
            Some("8C:BE:BE:11:22:33".parse().unwrap()),
        );
        assert_eq!(xiaomi.brand_id, "xiaomi");
        assert_eq!(xiaomi.detection_source, "mac_oui");
        assert_eq!(xiaomi.admin_url.as_deref(), Some("http://192.168.31.1"));

        let asus = identify_router(
            Some(Ipv4Addr::new(192, 168, 50, 1)),
            None,
            Some("38:D5:47:aa:bb:cc".parse().unwrap()),
        );
        assert_eq!(asus.brand_id, "asus");
        assert_eq!(asus.detection_source, "mac_oui");

        let tplink = identify_router(
            Some(Ipv4Addr::new(192, 168, 1, 1)),
            None,
            Some("50:C7:BF:01:02:03".parse().unwrap()),
        );
        assert_eq!(tplink.brand_id, "tplink");

        let huawei = identify_router(
            Some(Ipv4Addr::new(192, 168, 3, 1)),
            None,
            Some("20:F3:A3:44:55:66".parse().unwrap()),
        );
        assert_eq!(huawei.brand_id, "huawei");
    }

    #[test]
    fn detects_virtual_mac_via_netdev_oui() {
        let vm = identify_router(
            Some(Ipv4Addr::new(192, 168, 109, 2)),
            None,
            Some("00:50:56:AA:BB:CC".parse().unwrap()),
        );
        assert_eq!(vm.brand_id, "virtual");
        assert!(vm.is_virtual_gateway);
        assert_eq!(vm.detection_source, "virtual_mac");
    }

    #[test]
    fn falls_back_to_gateway_ip_heuristics_when_mac_is_zero_or_unknown() {
        let zero: MacAddr = "00:00:00:00:00:00".parse().unwrap();
        let xm = identify_router(Some(Ipv4Addr::new(192, 168, 31, 1)), None, Some(zero));
        assert_eq!(xm.brand_id, "xiaomi");
        assert_eq!(xm.detection_source, "gateway_ip_heuristic");
        assert!(xm.gateway_mac.is_none());

        let hw = identify_router(Some(Ipv4Addr::new(192, 168, 3, 1)), None, None);
        assert_eq!(hw.brand_id, "huawei");

        let modem = identify_router(Some(Ipv4Addr::new(192, 168, 100, 1)), None, None);
        assert_eq!(modem.brand_id, "isp_modem");

        let generic = identify_router(Some(Ipv4Addr::new(192, 168, 1, 1)), None, None);
        assert_eq!(generic.brand_id, "generic");
        assert_eq!(generic.detection_source, "unknown");
        assert_eq!(generic.admin_url.as_deref(), Some("http://192.168.1.1"));
    }

    #[test]
    fn skips_non_private_admin_url() {
        let pub_gw = identify_router(Some(Ipv4Addr::new(8, 8, 8, 8)), None, None);
        assert!(pub_gw.admin_url.is_none());
    }
}
