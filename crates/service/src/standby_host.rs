//! Unattended standby Node managed by the Windows Session 0 service when the GUI
//! process is not running (e.g., right after reboot on the lock/logon screen or after GUI exit).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use p2pcli_core::host::{
    BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest, ScreenDecision, ScreenRequest,
};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::proxy::{detect_system_proxy, parse_proxy};
use p2pcli_core::relay::RelayPoolConfig;
use p2pcli_core::rendezvous::{DEFAULT_SERVER, companion_presets};
use p2pcli_core::screen::DisconnectLockConfig;
use serde::Deserialize;
use tracing::{info, warn};

#[derive(Debug, Default, Deserialize)]
struct StandbyPrivacy {
    #[serde(default)]
    allow: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct StandbySettings {
    #[serde(default)]
    proxy: Option<String>,
    #[serde(default)]
    proxy_mode: Option<String>,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    device_name: Option<String>,
    #[serde(default)]
    relay: Option<String>,
    #[serde(default)]
    relay_pool: Option<RelayPoolConfig>,
    #[serde(default)]
    lan_hidden: bool,
    #[serde(default)]
    agent_commands: BTreeMap<String, String>,
    #[serde(default)]
    screen_off: bool,
    #[serde(default)]
    screen_view_only: bool,
    #[serde(default)]
    inbox_dir: Option<String>,
    #[serde(default)]
    screen_privacy: StandbyPrivacy,
    #[serde(default)]
    screen_disconnect_lock: DisconnectLockConfig,
    #[serde(default)]
    dual_rendezvous_off: bool,
    #[serde(default)]
    bind_physical_nic: bool,
    #[serde(default)]
    trust_overlay_nics: bool,
}

struct StandbyDelegate {
    screen_off: bool,
    view_only: bool,
    privacy_allowed: bool,
}

impl HostDelegate for StandbyDelegate {
    fn approve(&self, req: IncomingRequest) -> BoxFuture<Decision> {
        info!(remote = %req.remote, name = %req.name, "待命服务拒绝未配对设备的锁屏直连请求");
        Box::pin(async { Decision::Deny })
    }

    fn event(&self, ev: HostEvent) {
        tracing::debug!("待命服务宿主事件：{ev:?}");
    }

    fn approve_screen(&self, req: ScreenRequest) -> BoxFuture<ScreenDecision> {
        if self.screen_off || !req.trusted {
            return Box::pin(async { ScreenDecision::default() });
        }
        let d = ScreenDecision {
            allow: true,
            control: !self.view_only,
            privacy: self.privacy_allowed,
        };
        Box::pin(async move { d })
    }
}

pub struct StandbyHost {
    node: Arc<Node>,
}

impl StandbyHost {
    pub async fn start(data_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("创建服务数据目录失败：{}", data_dir.display()))?;
        let settings: StandbySettings = std::fs::read(data_dir.join("config.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();

        let server = settings
            .server
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| Some(DEFAULT_SERVER.to_string()));
        let extra_servers = if settings.dual_rendezvous_off {
            Vec::new()
        } else {
            server
                .as_deref()
                .map(companion_presets)
                .unwrap_or_default()
        };

        let relay_pool = if let Some(mut pool) = settings.relay_pool.clone() {
            pool.normalize();
            pool
        } else if let Some(raw) = settings.relay.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let mut p = RelayPoolConfig::from_legacy_lossy(raw);
            p.normalize();
            p
        } else {
            let mut p = RelayPoolConfig::default();
            p.normalize();
            p
        };

        let resolved_proxy = match settings.proxy_mode.as_deref() {
            Some("system") => detect_system_proxy()
                .url
                .and_then(|u| parse_proxy(&u).ok())
                .map(|u| u.to_string()),
            Some("manual") | None => settings
                .proxy
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .and_then(|v| parse_proxy(v).ok())
                .map(|u| u.to_string()),
            _ => None,
        };

        let privacy_allowed = settings.screen_privacy.allow.as_deref() != Some("off");
        let delegate = Arc::new(StandbyDelegate {
            screen_off: settings.screen_off,
            view_only: settings.screen_view_only,
            privacy_allowed,
        });

        let session_program = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|dir| dir.join("psmux.exe")))
            .filter(|p| p.is_file());

        let cfg = NodeConfig {
            data_dir: data_dir.to_path_buf(),
            session_program,
            device_name: settings.device_name,
            server,
            extra_servers,
            proxy: resolved_proxy,
            bind_physical_nic: settings.bind_physical_nic,
            trust_overlay_nics: settings.trust_overlay_nics,
            relay_pool: Some(relay_pool),
            lan: true,
            lan_visible: !settings.lan_hidden,
            agent_commands: settings.agent_commands,
            app_version: Some(p2pcli_core::channel::BUILD_VERSION.to_string()),
            runtime_mode: Some("service".into()),
            inbox_dir: settings.inbox_dir.map(PathBuf::from),
            ..Default::default()
        };

        let node = Node::start(cfg, delegate)
            .await
            .context("启动 P2PCLI 无人值守待命节点失败")?;
        if let Some(backend) = p2pcli_screen::backend() {
            node.host.set_screen_backend(backend);
        } else {
            warn!("待命节点未能加载 Windows 远程画面后端");
        }
        node.host.set_disconnect_lock(settings.screen_disconnect_lock);
        info!(id = %node.id(), dir = %data_dir.display(), "P2PCLI 无人值守待命服务已就绪");
        Ok(Self { node })
    }

    pub async fn shutdown(self) {
        self.node.shutdown().await;
        info!("P2PCLI 待命节点已退出（已让位给桌面主程序）");
    }
}
