//! 记住用户对“每台设备第一次用时确认”的权限点过的允许（`exec`、`fs.write`，以及读本机文件的 `fs.read`）：存在插件设置的 `grants` 里，
//! 形如 `{ "exec": ["设备公钥", ...] }`。清除插件数据时设置跟着清掉，下次又会问。

use anyhow::Result;

use super::Permission;
use crate::modules::{ModuleHost, ModuleId};

const GRANTS_KEY: &str = "grants";

fn key(perm: &Permission) -> String {
    super::manifest::permission_name(perm)
}

/// 这个插件对这台设备用这个权限，用户允许过没有
pub fn is_granted(modules: &ModuleHost, plugin: &ModuleId, perm: &Permission, device: &str) -> bool {
    modules
        .module_settings(plugin)
        .get(GRANTS_KEY)
        .and_then(|g| g.get(key(perm)))
        .and_then(|list| list.as_array())
        .is_some_and(|list| list.iter().any(|d| d.as_str() == Some(device)))
}

/// 记下用户允许了。哪些权限要记由调用方（Gate）决定；每次都问的权限别来记
pub fn grant(modules: &ModuleHost, plugin: &ModuleId, perm: &Permission, device: &str) -> Result<()> {
    if is_granted(modules, plugin, perm, device) {
        return Ok(());
    }
    let mut settings = modules.module_settings(plugin);
    let grants = settings.entry(GRANTS_KEY).or_insert_with(|| serde_json::json!({}));
    if !grants.is_object() {
        *grants = serde_json::json!({});
    }
    let list = grants.as_object_mut().expect("刚设成对象").entry(key(perm)).or_insert_with(|| serde_json::json!([]));
    if !list.is_array() {
        *list = serde_json::json!([]);
    }
    list.as_array_mut().expect("刚设成数组").push(serde_json::json!(device));
    modules.update_module_settings(plugin, settings)
}

/// 收回这个插件全部的设备授权
pub fn revoke_all(modules: &ModuleHost, plugin: &ModuleId) -> Result<()> {
    let mut settings = modules.module_settings(plugin);
    if settings.remove(GRANTS_KEY).is_some() {
        modules.update_module_settings(plugin, settings)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_are_per_plugin_permission_and_device() {
        let dir = std::env::temp_dir().join(format!("p2pcli-grants-{}-{}", std::process::id(), rand::random::<u32>()));
        let modules = ModuleHost::open(&dir);
        let a = ModuleId::new("com.example.a").unwrap();
        let b = ModuleId::new("com.example.b").unwrap();
        assert!(!is_granted(&modules, &a, &Permission::Exec, "dev1"));
        grant(&modules, &a, &Permission::Exec, "dev1").unwrap();
        grant(&modules, &a, &Permission::Exec, "dev1").unwrap();
        assert!(is_granted(&modules, &a, &Permission::Exec, "dev1"));
        assert!(!is_granted(&modules, &a, &Permission::Exec, "dev2"));
        assert!(!is_granted(&modules, &a, &Permission::FsWrite, "dev1"));
        assert!(!is_granted(&modules, &b, &Permission::Exec, "dev1"));
        // 读本机文件也按设备记
        grant(&modules, &a, &Permission::FsRead, "local").unwrap();
        assert!(is_granted(&modules, &a, &Permission::FsRead, "local"));
        let stored = modules.module_settings(&a);
        assert_eq!(stored["grants"]["exec"], serde_json::json!(["dev1"]));
        revoke_all(&modules, &a).unwrap();
        assert!(!is_granted(&modules, &a, &Permission::Exec, "dev1"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
