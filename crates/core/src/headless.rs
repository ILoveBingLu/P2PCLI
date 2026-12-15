//! 无头（Pure CLI / Daemon）模式配置读写与宿主授权委托。
//! 与桌面端 `config.json` 共享同一个文件与字段格式；读写时保留所有未知的 GUI 专属字段，不互相覆盖。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value};
use tracing::info;

use crate::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use crate::node::NodeConfig;
use crate::proxy::{detect_system_proxy, parse_proxy};
use crate::relay::RelayPoolConfig;
use crate::rendezvous::{DEFAULT_SERVER, companion_presets, parse_rdv_server};
use crate::store::write_private;

/// CLI `config` 子命令支持读取与修改的配置键白名单
pub const SUPPORTED_CONFIG_KEYS: &[&str] = &[
    "device_name",
    "server",
    "dual_rendezvous_off",
    "proxy_mode",
    "proxy",
    "inbox_dir",
    "lan_hidden",
    "bind_physical_nic",
    "trust_overlay_nics",
    "relay_pool",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApprovePolicy {
    #[default]
    Deny,
    Allow,
    Trust,
}

impl FromStr for ApprovePolicy {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "deny" | "no" => Ok(Self::Deny),
            "allow" | "yes" => Ok(Self::Allow),
            "trust" => Ok(Self::Trust),
            other => bail!("不支持的审批策略 {other}，可选 deny / allow / trust"),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HeadlessOverrides {
    pub device_name: Option<String>,
    pub server: Option<String>,
    pub no_lan: bool,
    pub lan_hidden: bool,
    pub app_version: Option<String>,
}

/// 纯 CLI / 守护进程使用的宿主委托：密码对了或已在受信名单的设备直接放行，
/// 陌生无密码或反向免密请求按配置的策略决定（默认拒绝，守护进程可按需开启 allow / trust）。
pub struct HeadlessDelegate {
    policy: ApprovePolicy,
    on_event: Option<std::sync::Arc<dyn Fn(HostEvent) + Send + Sync>>,
}

impl HeadlessDelegate {
    pub fn new(policy: ApprovePolicy) -> Self {
        Self {
            policy,
            on_event: None,
        }
    }

    pub fn with_event_handler(
        policy: ApprovePolicy,
        handler: std::sync::Arc<dyn Fn(HostEvent) + Send + Sync>,
    ) -> Self {
        Self {
            policy,
            on_event: Some(handler),
        }
    }
}

impl Default for HeadlessDelegate {
    fn default() -> Self {
        Self::new(ApprovePolicy::Deny)
    }
}

impl HostDelegate for HeadlessDelegate {
    fn approve(&self, req: IncomingRequest) -> BoxFuture<Decision> {
        let decision = match self.policy {
            ApprovePolicy::Deny => Decision::Deny,
            ApprovePolicy::Allow => Decision::Allow { trust: false },
            ApprovePolicy::Trust => Decision::Allow { trust: true },
        };
        info!(
            remote = %req.remote,
            name = %req.name,
            known = req.known,
            ?decision,
            "无头宿主处理连接审批请求"
        );
        Box::pin(async move { decision })
    }

    fn event(&self, ev: HostEvent) {
        tracing::debug!(?ev, "无头宿主事件");
        if let Some(handler) = &self.on_event {
            handler(ev);
        }
    }
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("config.json")
}

/// 读取 `config.json` 顶层 JSON 对象；文件不存在时返回空映射。
pub fn read_config_object(data_dir: &Path) -> Result<Map<String, Value>> {
    let path = config_path(data_dir);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e).with_context(|| format!("读取 {} 失败", path.display())),
    };
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(Map::new());
    }
    let value: Value = serde_json::from_slice(&bytes)
        .with_context(|| format!("解析 {} 失败", path.display()))?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| anyhow!("{} 顶层必须是 JSON 对象", path.display()))
}

/// 原样写回 `config.json` 顶层 JSON 对象（保留未知字段、0600 权限）。
pub fn write_config_object(data_dir: &Path, map: &Map<String, Value>) -> Result<()> {
    std::fs::create_dir_all(data_dir)
        .with_context(|| format!("创建数据目录失败：{}", data_dir.display()))?;
    let bytes = serde_json::to_vec_pretty(map)?;
    write_private(&config_path(data_dir), &bytes)
}

fn opt_nonempty_str(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn opt_bool(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn parse_bool_input(raw: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        other => bail!("布尔值无效：{other}（请填 true 或 false）"),
    }
}

/// 校验并写入单个受支持的配置键，不破坏同文件里的其它 GUI 专属字段。
pub fn set_config_key(data_dir: &Path, key: &str, raw_value: &str) -> Result<Map<String, Value>> {
    let mut map = read_config_object(data_dir)?;
    let trimmed = raw_value.trim();
    match key {
        "device_name" => {
            if trimmed.is_empty() {
                bail!("device_name 不能为空（要清空请用 p2pcli config unset device_name）");
            }
            map.insert(key.into(), Value::String(trimmed.to_string()));
        }
        "server" => {
            if trimmed.is_empty() {
                bail!("server 不能为空（要恢复默认请用 p2pcli config unset server）");
            }
            parse_rdv_server(trimmed)?;
            map.insert(key.into(), Value::String(trimmed.to_string()));
        }
        "proxy_mode" => {
            let mode = trimmed.to_ascii_lowercase();
            if !matches!(mode.as_str(), "off" | "system" | "manual") {
                bail!("proxy_mode 只能是 off、system 或 manual");
            }
            map.insert(key.into(), Value::String(mode));
        }
        "proxy" => {
            if trimmed.is_empty() {
                bail!("proxy 不能为空（要清空请用 p2pcli config unset proxy）");
            }
            parse_proxy(trimmed)?;
            map.insert(key.into(), Value::String(trimmed.to_string()));
            if !map.contains_key("proxy_mode") {
                map.insert("proxy_mode".into(), Value::String("manual".into()));
            }
        }
        "inbox_dir" => {
            if trimmed.is_empty() {
                bail!("inbox_dir 不能为空（要恢复默认请用 p2pcli config unset inbox_dir）");
            }
            map.insert(key.into(), Value::String(trimmed.to_string()));
        }
        "dual_rendezvous_off"
        | "lan_hidden"
        | "bind_physical_nic"
        | "trust_overlay_nics" => {
            map.insert(key.into(), Value::Bool(parse_bool_input(trimmed)?));
        }
        "relay_pool" => {
            let mut pool: RelayPoolConfig = serde_json::from_str(trimmed)
                .context("relay_pool 必须是合法的 JSON")?;
            pool.validate()?;
            pool.normalize();
            map.insert(key.into(), serde_json::to_value(pool)?);
        }
        _ => bail!(
            "不支持通过 CLI 修改的配置项：{key}（支持：{}）",
            SUPPORTED_CONFIG_KEYS.join(", ")
        ),
    }
    write_config_object(data_dir, &map)?;
    Ok(map)
}

/// 删除单个受支持的配置键，保留其余全部配置字段。
pub fn unset_config_key(data_dir: &Path, key: &str) -> Result<Map<String, Value>> {
    if !SUPPORTED_CONFIG_KEYS.contains(&key) {
        bail!(
            "不支持通过 CLI 删除的配置项：{key}（支持：{}）",
            SUPPORTED_CONFIG_KEYS.join(", ")
        );
    }
    let mut map = read_config_object(data_dir)?;
    map.remove(key);
    write_config_object(data_dir, &map)?;
    Ok(map)
}

/// 从 `config.json` 读取 `RelayPoolConfig`（兼顾环境变量 `P2PCLI_RELAY` 与旧版 `relay` 字段）
pub fn load_relay_pool(data_dir: &Path) -> Result<RelayPoolConfig> {
    let map = read_config_object(data_dir)?;
    Ok(resolve_relay_pool(&map))
}

/// 原子更新 `config.json` 中的 `relay_pool`，保留文件里所有其他字段。
pub fn save_relay_pool(data_dir: &Path, mut pool: RelayPoolConfig) -> Result<()> {
    pool.validate()?;
    pool.normalize();
    let mut map = read_config_object(data_dir)?;
    let urls: Vec<&str> = pool
        .entries
        .iter()
        .filter(|e| e.enabled)
        .map(|e| e.url.trim())
        .filter(|u| !u.is_empty())
        .collect();
    if urls.is_empty() {
        map.remove("relay");
    } else {
        map.insert("relay".into(), Value::String(urls.join(", ")));
    }
    map.insert("relay_pool".into(), serde_json::to_value(&pool)?);
    write_config_object(data_dir, &map)
}

fn resolve_relay_pool(map: &Map<String, Value>) -> RelayPoolConfig {
    if let Ok(env) = std::env::var("P2PCLI_RELAY")
        && !env.trim().is_empty()
    {
        let mut p = RelayPoolConfig::from_legacy_lossy(&env);
        p.include_official = p.entries.is_empty();
        p.normalize();
        return p;
    }
    if let Some(raw_pool) = map.get("relay_pool")
        && let Ok(mut p) = serde_json::from_value::<RelayPoolConfig>(raw_pool.clone())
    {
        p.normalize();
        return p;
    }
    if let Some(raw) = opt_nonempty_str(map, "relay")
        .as_deref()
        .or_else(|| option_env!("P2PCLI_DEFAULT_RELAY").map(str::trim).filter(|s| !s.is_empty()))
    {
        let mut p = RelayPoolConfig::from_legacy_lossy(raw);
        p.normalize();
        return p;
    }
    RelayPoolConfig::default()
}

/// 按桌面端与 Windows 服务的同一套优先级构造 `NodeConfig`。
pub fn load_node_config(data_dir: &Path, overrides: HeadlessOverrides) -> Result<NodeConfig> {
    let map = read_config_object(data_dir)?;
    let env_server = std::env::var("P2PCLI_SERVER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let server = overrides
        .server
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| env_server.clone())
        .or_else(|| opt_nonempty_str(&map, "server"))
        .or_else(|| {
            let def = option_env!("P2PCLI_DEFAULT_SERVER").unwrap_or(DEFAULT_SERVER).trim();
            (!def.is_empty()).then(|| def.to_string())
        });
    let dual_off = opt_bool(&map, "dual_rendezvous_off") || env_server.is_some() || overrides.server.is_some();
    let extra_servers = if dual_off {
        Vec::new()
    } else {
        server.as_deref().map(companion_presets).unwrap_or_default()
    };

    let proxy_mode = opt_nonempty_str(&map, "proxy_mode").map(|m| m.to_ascii_lowercase());
    let resolved_proxy = match proxy_mode.as_deref() {
        Some("off") => None,
        Some("system") => detect_system_proxy()
            .url
            .as_deref()
            .and_then(|u| parse_proxy(u).ok())
            .map(|u| u.to_string()),
        Some("manual") | None => opt_nonempty_str(&map, "proxy")
            .and_then(|raw| parse_proxy(&raw).ok())
            .map(|u| u.to_string()),
        Some(_) => None,
    };

    let agent_commands: BTreeMap<String, String> = map
        .get("agent_commands")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    let lan_hidden = opt_bool(&map, "lan_hidden") || overrides.lan_hidden;

    Ok(NodeConfig {
        data_dir: data_dir.to_path_buf(),
        device_name: overrides.device_name.or_else(|| opt_nonempty_str(&map, "device_name")),
        server,
        extra_servers,
        proxy: resolved_proxy,
        bind_physical_nic: opt_bool(&map, "bind_physical_nic"),
        trust_overlay_nics: opt_bool(&map, "trust_overlay_nics"),
        relay_pool: Some(resolve_relay_pool(&map)),
        lan: !overrides.no_lan,
        lan_visible: !overrides.no_lan && !lan_hidden,
        inbox_dir: opt_nonempty_str(&map, "inbox_dir").map(PathBuf::from),
        app_version: overrides.app_version,
        agent_commands,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("p2pcli-headless-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn config_set_and_unset_preserve_unknown_gui_keys() {
        let dir = temp_dir("preserve");
        std::fs::write(
            config_path(&dir),
            r#"{
  "autostart_off": true,
  "wallpaper_share_off": true,
  "screen_privacy": { "allow": "trusted" },
  "friend_relay": { "enabled": false }
}"#,
        )
        .unwrap();

        set_config_key(&dir, "device_name", "CLI-Node").unwrap();
        set_config_key(&dir, "bind_physical_nic", "true").unwrap();
        let after = read_config_object(&dir).unwrap();
        assert_eq!(after.get("device_name").and_then(Value::as_str), Some("CLI-Node"));
        assert_eq!(after.get("bind_physical_nic").and_then(Value::as_bool), Some(true));
        assert_eq!(after.get("autostart_off").and_then(Value::as_bool), Some(true));
        assert_eq!(after.get("wallpaper_share_off").and_then(Value::as_bool), Some(true));
        assert!(after.get("screen_privacy").is_some());
        assert!(after.get("friend_relay").is_some());

        unset_config_key(&dir, "device_name").unwrap();
        let after_unset = read_config_object(&dir).unwrap();
        assert!(!after_unset.contains_key("device_name"));
        assert!(after_unset.get("friend_relay").is_some());

        assert!(set_config_key(&dir, "unknown_gui_only", "1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_node_config_reads_defaults_proxy_and_legacy_relay() {
        let dir = temp_dir("nodecfg");
        std::fs::write(
            config_path(&dir),
            r#"{
  "device_name": "BoxA",
  "relay": "https://relay.example.com",
  "proxy": "http://127.0.0.1:7890",
  "bind_physical_nic": true,
  "lan_hidden": true
}"#,
        )
        .unwrap();
        let cfg = load_node_config(&dir, HeadlessOverrides::default()).unwrap();
        assert_eq!(cfg.device_name.as_deref(), Some("BoxA"));
        assert_eq!(cfg.proxy.as_deref(), Some("http://127.0.0.1:7890/"));
        assert!(cfg.bind_physical_nic);
        assert!(cfg.lan);
        assert!(!cfg.lan_visible);
        let pool = cfg.relay_pool.unwrap();
        assert_eq!(pool.entries.len(), 1);
        assert_eq!(pool.entries[0].url, "https://relay.example.com");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
