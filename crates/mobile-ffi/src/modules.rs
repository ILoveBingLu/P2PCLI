//! 手机端（Android / iOS / 鸿蒙）可选子模块状态与启停接口。

use p2pcli_core::external_sync::{SyncRpcRequest, SyncRpcResponse};
use p2pcli_core::modules::{
    ModuleCapabilities, ModuleId, ModulePlatforms, ModuleRuntimeState, ModuleView as CoreModuleView,
};

use crate::{P2p, P2pError};

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ModuleRuntimeStateView {
    Stopped,
    Running,
    Failed,
}

impl From<ModuleRuntimeState> for ModuleRuntimeStateView {
    fn from(s: ModuleRuntimeState) -> Self {
        match s {
            ModuleRuntimeState::Stopped => Self::Stopped,
            ModuleRuntimeState::Running => Self::Running,
            ModuleRuntimeState::Failed => Self::Failed,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ModulePlatformsView {
    pub desktop: bool,
    pub mobile: bool,
}

impl From<ModulePlatforms> for ModulePlatformsView {
    fn from(p: ModulePlatforms) -> Self {
        Self {
            desktop: p.desktop,
            mobile: p.mobile,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ModuleCapabilitiesView {
    pub background_tasks: bool,
    pub network_access: bool,
    pub local_file_read: bool,
}

impl From<ModuleCapabilities> for ModuleCapabilitiesView {
    fn from(c: ModuleCapabilities) -> Self {
        Self {
            background_tasks: c.background_tasks,
            network_access: c.network_access,
            local_file_read: c.local_file_read,
        }
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ModuleView {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub risk_notice: Option<String>,
    pub default_enabled: bool,
    pub platforms: ModulePlatformsView,
    pub capabilities: ModuleCapabilitiesView,
    pub enabled: bool,
    pub risk_acknowledged: bool,
    pub state: ModuleRuntimeStateView,
    pub active_tasks: u32,
    pub started_at: Option<u64>,
    pub updated_at: Option<u64>,
    pub last_error: Option<String>,
    pub data_exists: bool,
    pub data_bytes: u64,
    pub host_running: bool,
}

impl From<CoreModuleView> for ModuleView {
    fn from(v: CoreModuleView) -> Self {
        Self {
            id: v.descriptor.id.as_str().to_string(),
            name: v.descriptor.name,
            summary: v.descriptor.summary,
            risk_notice: v.descriptor.risk_notice,
            default_enabled: v.descriptor.default_enabled,
            platforms: v.descriptor.platforms.into(),
            capabilities: v.descriptor.capabilities.into(),
            enabled: v.enabled,
            risk_acknowledged: v.risk_acknowledged,
            state: v.state.into(),
            active_tasks: u32::try_from(v.active_tasks).unwrap_or(u32::MAX),
            started_at: v.started_at,
            updated_at: v.updated_at,
            last_error: v.last_error,
            data_exists: v.data_exists,
            data_bytes: v.data_bytes,
            host_running: v.host_running,
        }
    }
}

fn parse_module_id(id: &str) -> Result<ModuleId, P2pError> {
    id.parse::<ModuleId>().map_err(P2pError::from_anyhow)
}

#[uniffi::export]
impl P2p {
    /// 列出全部已注册可选子模块及其状态
    pub fn list_modules(&self) -> Vec<ModuleView> {
        self.node()
            .host
            .modules
            .list_modules()
            .into_iter()
            .map(Into::into)
            .collect()
    }

    /// 读取单个可选子模块状态
    pub fn get_module(&self, id: String) -> Result<ModuleView, P2pError> {
        let id = parse_module_id(&id)?;
        Ok(self.node().host.modules.get_module(id).into())
    }

    /// 启用或停用指定可选子模块（热切换）
    pub fn set_module_enabled(
        &self,
        id: String,
        enabled: bool,
        risk_acknowledged: Option<bool>,
    ) -> Result<ModuleView, P2pError> {
        let _guard = self.rt.enter();
        let id = parse_module_id(&id)?;
        let view = self
            .node()
            .host
            .modules
            .set_module_enabled_with_ack(id, enabled, risk_acknowledged)
            .map_err(P2pError::from_anyhow)?;
        self.listener.on_overview_changed();
        Ok(view.into())
    }

    /// 停用并清除指定可选子模块的本机配置与缓存目录
    pub fn purge_module_data(&self, id: String) -> Result<ModuleView, P2pError> {
        let _guard = self.rt.enter();
        let id = parse_module_id(&id)?;
        let view = self
            .node()
            .host
            .modules
            .purge_module_data(id)
            .map_err(P2pError::from_anyhow)?;
        self.listener.on_overview_changed();
        Ok(view.into())
    }

    /// 外置加密同步与自托管二次验证 JSON RPC 入口（与桌面端与 CLI 完全同源）
    pub fn external_sync_rpc(&self, request_json: String) -> Result<String, P2pError> {
        let req: SyncRpcRequest = serde_json::from_str(&request_json)
            .map_err(|e| P2pError::failed(format!("解析同步请求 JSON 失败：{e}")))?;
        let resp: SyncRpcResponse = self
            .rt
            .block_on(self.node().external_sync.handle_rpc(req))
            .map_err(P2pError::from_anyhow)?;
        self.listener.on_overview_changed();
        serde_json::to_string(&resp)
            .map_err(|e| P2pError::failed(format!("序列化同步响应 JSON 失败：{e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use p2pcli_core::node::NodeConfig;
    use crate::{AppListener, FileRequestView, TransferView};

    struct NoopListener;
    impl AppListener for NoopListener {
        fn on_overview_changed(&self) {}
        fn on_disconnected(&self, _conn_id: u64, _reason: String) {}
        fn on_transfers_changed(&self, _transfers: Vec<TransferView>) {}
        fn on_file_request(&self, _request: FileRequestView) {}
        fn on_file_request_cancelled(&self, _id: u64) {}
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("p2pcli-mobile-modules-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn mobile_ffi_modules_default_disabled_toggle_and_purge() {
        let dir = temp_dir("lifecycle");
        let phone = P2p::start_with(
            NodeConfig {
                data_dir: dir.clone(),
                device_name: Some("测试手机".into()),
                offline: true,
                ..Default::default()
            },
            Arc::new(NoopListener),
        )
        .unwrap();

        let initial = phone.list_modules();
        assert_eq!(initial.len(), 2);
        assert!(initial.iter().all(|m| !m.enabled && !m.default_enabled));
        assert!(initial.iter().all(|m| m.state == ModuleRuntimeStateView::Stopped));

        assert!(phone.get_module("unknown_module".into()).is_err());

        let enabled = phone
            .set_module_enabled("external_sync".into(), true, Some(true))
            .unwrap();
        assert!(enabled.enabled);
        assert!(enabled.risk_acknowledged);
        assert_eq!(enabled.state, ModuleRuntimeStateView::Running);

        let got = phone.get_module("external_sync".into()).unwrap();
        assert!(got.enabled);

        let purged = phone.purge_module_data("external_sync".into()).unwrap();
        assert!(!purged.enabled);
        assert!(!purged.risk_acknowledged);
        assert_eq!(purged.state, ModuleRuntimeStateView::Stopped);

        phone.shutdown();
        drop(phone);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
