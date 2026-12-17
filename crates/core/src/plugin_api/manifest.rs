//! 插件清单 `plugin.json`：解析、校验，以及换成插件宿主用的 [`ModuleDescriptor`]。
//! 格式和 `packages/plugin-sdk/src/protocol.ts` 的 `PluginManifest` 一致，两边一起改。

use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{API_VERSION, Permission};
use crate::modules::{ModuleCapabilities, ModuleDescriptor, ModuleId, ModulePlatforms};

/// 清单文件名，在插件包的根目录
pub const MANIFEST_FILE: &str = "plugin.json";
/// 清单文件最大多少字节
pub const MAX_MANIFEST_BYTES: usize = 64 << 10;

/// 主程序给插件留的位置
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MountPoint {
    #[serde(rename = "sidebar")]
    Sidebar,
    #[serde(rename = "deviceTab")]
    DeviceTab,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiSpec {
    /// 界面入口，插件包里的相对路径，如 `ui/index.html`
    pub entry: String,
    pub mounts: Vec<MountPoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: ModuleId,
    pub name: String,
    pub version: String,
    pub api_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default)]
    pub permissions: Vec<Permission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<UiSpec>,
}

impl Manifest {
    /// 解析并校验清单
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            bail!("plugin.json 太大了（最多 {} KB）", MAX_MANIFEST_BYTES >> 10);
        }
        let manifest: Self = serde_json::from_slice(bytes).context("plugin.json 格式不对")?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<()> {
        if self.api_version != API_VERSION {
            bail!("插件要的接口版本是 {}，这个 P2PCLI 只支持 {API_VERSION}", self.api_version);
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            bail!("插件名字要有，最长 64 个字，不能有控制字符");
        }
        if !is_version(&self.version) {
            bail!("插件版本号不对：{}（要写成 1.2.3 这样）", self.version);
        }
        if self.description.as_deref().is_some_and(|d| d.chars().count() > 500) {
            bail!("插件说明最长 500 个字");
        }
        let mut seen = BTreeSet::new();
        for perm in &self.permissions {
            if !seen.insert(perm) {
                bail!("权限写重了：{}", permission_name(perm));
            }
        }
        if let Some(ui) = &self.ui {
            check_package_path(&ui.entry).context("ui.entry 不对")?;
            if !ui.entry.ends_with(".html") {
                bail!("ui.entry 要指向一个 .html 文件");
            }
            if ui.mounts.is_empty() {
                bail!("ui.mounts 至少写一个位置（sidebar 或 deviceTab）");
            }
            let mounts: BTreeSet<_> = ui.mounts.iter().collect();
            if mounts.len() != ui.mounts.len() {
                bail!("ui.mounts 写重了");
            }
            if let Some(icon) = &ui.icon {
                check_package_path(icon).context("ui.icon 不对")?;
            }
        }
        Ok(())
    }

    /// 换成插件宿主的登记信息
    pub fn descriptor(&self) -> ModuleDescriptor {
        let has = |p: &Permission| self.permissions.contains(p);
        ModuleDescriptor {
            id: self.id.clone(),
            name: self.name.trim().to_string(),
            summary: self.description.clone().unwrap_or_default(),
            risk_notice: risk_notice(&self.permissions),
            default_enabled: false,
            platforms: ModulePlatforms { desktop: true, mobile: false },
            capabilities: ModuleCapabilities {
                background_tasks: false,
                network_access: self.permissions.iter().any(|p| matches!(p, Permission::Network(_))),
                local_file_read: has(&Permission::FsRead),
            },
            version: Some(self.version.clone()),
            permissions: self.permissions.iter().map(permission_name).collect(),
        }
    }
}

/// 权限写在清单里的名字
pub fn permission_name(perm: &Permission) -> String {
    serde_json::to_value(perm).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// 启用前要用户看一眼的说明：只列会改东西、跑东西、看屏幕、联网的权限
fn risk_notice(perms: &[Permission]) -> Option<String> {
    let mut lines = Vec::new();
    for perm in perms {
        let line = match perm {
            Permission::Exec => "在你的设备上跑命令（每台设备第一次会再问你）".to_string(),
            Permission::FsWrite => "改写你设备上的文件（每台设备第一次会再问你）".to_string(),
            Permission::Screenshot => "截你设备的屏幕（每次都会问你）".to_string(),
            Permission::Transfer => "在设备之间发文件、拉文件".to_string(),
            Permission::FsRead => "读你设备上的文件".to_string(),
            Permission::RemoteCall => "调用别的设备上装的同一个插件".to_string(),
            Permission::Network(host) => format!("访问外网 {}", host.host()),
            Permission::BackupExport => "读出你的设备名单、备注、中继设置".to_string(),
            Permission::BackupImport => {
                "往本机导入设备名单、备注、中继，可能让别的设备连本机不用密码（每次都会问你）".to_string()
            }
            Permission::DevicesRead | Permission::Storage | Permission::Notify => continue,
        };
        lines.push(line);
    }
    (!lines.is_empty()).then(|| format!("启用后这个插件可以：{}。", lines.join("；")))
}

/// 版本号：主.次.补丁，补丁后面可以带 -预发布 或 +构建信息（只看格式，不做比较）
fn is_version(v: &str) -> bool {
    let core = v.split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    v.len() <= 64
        && parts.len() == 3
        && parts.iter().all(|p| !p.is_empty() && p.len() <= 9 && p.chars().all(|c| c.is_ascii_digit()))
        && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// 插件包里的相对路径：正斜杠分隔，不能是绝对路径，不能有 `..`、`.`、空段、反斜杠、冒号
pub fn check_package_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > 512 {
        bail!("路径为空或太长");
    }
    if path.starts_with('/') || path.contains('\\') || path.contains(':') || path.chars().any(char::is_control) {
        bail!("路径要是插件包里的相对路径，用 / 分隔：{path}");
    }
    if path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
        bail!("路径里不能有空段、. 或 ..：{path}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> serde_json::Value {
        serde_json::json!({
            "id": "com.example.disk-watch",
            "name": "磁盘监控",
            "version": "1.0.0",
            "apiVersion": 1,
            "description": "看几台机器的磁盘",
            "permissions": ["devices.read", "exec", "network:api.example.com"],
            "ui": { "entry": "ui/index.html", "mounts": ["sidebar", "deviceTab"] }
        })
    }

    fn parse(v: serde_json::Value) -> Result<Manifest> {
        Manifest::parse(&serde_json::to_vec(&v).unwrap())
    }

    #[test]
    fn parses_the_template_manifest_and_builds_a_descriptor() {
        let m = parse(sample()).unwrap();
        assert_eq!(m.id.as_str(), "com.example.disk-watch");
        assert_eq!(m.ui.as_ref().unwrap().mounts, vec![MountPoint::Sidebar, MountPoint::DeviceTab]);
        let d = m.descriptor();
        assert_eq!(d.version.as_deref(), Some("1.0.0"));
        assert_eq!(d.permissions, vec!["devices.read", "exec", "network:api.example.com"]);
        assert!(d.capabilities.network_access);
        assert!(!d.default_enabled);
        let risk = d.risk_notice.unwrap();
        assert!(risk.contains("跑命令") && risk.contains("api.example.com"), "{risk}");
        assert!(!d.platforms.mobile);
    }

    #[test]
    fn only_harmless_permissions_have_no_risk_notice() {
        let mut v = sample();
        v["permissions"] = serde_json::json!(["devices.read", "storage", "notify"]);
        assert_eq!(parse(v).unwrap().descriptor().risk_notice, None);
    }

    #[test]
    fn rejects_bad_manifests() {
        let cases: Vec<(&str, serde_json::Value)> = vec![
            ("apiVersion", serde_json::json!(2)),
            ("id", serde_json::json!("../evil")),
            ("name", serde_json::json!("  ")),
            ("version", serde_json::json!("1.0")),
            ("version", serde_json::json!("v1.0.0")),
            ("permissions", serde_json::json!(["exec", "exec"])),
            ("permissions", serde_json::json!(["files.write"])),
            ("ui", serde_json::json!({ "entry": "../index.html", "mounts": ["sidebar"] })),
            ("ui", serde_json::json!({ "entry": "/abs/index.html", "mounts": ["sidebar"] })),
            ("ui", serde_json::json!({ "entry": "ui\\index.html", "mounts": ["sidebar"] })),
            ("ui", serde_json::json!({ "entry": "ui/index.js", "mounts": ["sidebar"] })),
            ("ui", serde_json::json!({ "entry": "ui/index.html", "mounts": [] })),
            ("ui", serde_json::json!({ "entry": "ui/index.html", "mounts": ["sidebar", "sidebar"] })),
            ("ui", serde_json::json!({ "entry": "ui/index.html", "mounts": ["toolbar"] })),
            ("ui", serde_json::json!({ "entry": "ui/index.html", "mounts": ["sidebar"], "icon": "C:/x.png" })),
        ];
        for (field, value) in cases {
            let mut v = sample();
            v[field] = value.clone();
            assert!(parse(v).is_err(), "{field} = {value} should be rejected");
        }
        assert!(Manifest::parse(&vec![b' '; MAX_MANIFEST_BYTES + 1]).is_err());
    }

    #[test]
    fn version_format() {
        for ok in ["0.1.0", "1.2.3-beta.1", "10.0.0+build5"] {
            assert!(is_version(ok), "{ok}");
        }
        for bad in ["1", "1.2", "1.2.3.4", "a.b.c", "1..3", "1.2.3 "] {
            assert!(!is_version(bad), "{bad}");
        }
    }
}
