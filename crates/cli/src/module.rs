//! `p2pcli plugin list/status/enable/disable/purge`：管理本机的插件。
//! 插件由正在运行的 P2PCLI 登记，所以这些命令都经控制口交给它办。

use std::path::Path;

use anyhow::Result;
use clap::Subcommand;
use p2pcli_core::control::{Reply, Request};
use p2pcli_core::modules::{ModuleId, ModuleRuntimeState, ModuleView};

use crate::ask;

#[derive(Subcommand)]
pub enum PluginCmd {
    /// 列出本机装着的插件、是否启用、在不在运行
    List,
    /// 看一个插件的详细状态：运行态、活跃任务数、数据大小、最后的错误
    Status {
        /// 插件标识，如 com.example.disk-watch
        id: String,
    },
    /// 启用一个插件（马上启动，不用重开 P2PCLI）
    Enable {
        /// 插件标识
        id: String,
    },
    /// 停用一个插件（马上停掉它的后台任务）
    Disable {
        /// 插件标识
        id: String,
        /// 同时清掉它在本机的数据
        #[arg(long)]
        purge: bool,
    },
    /// 停用一个插件并清掉它在本机的配置和数据
    Purge {
        /// 插件标识
        id: String,
    },
}

fn pick_module(reply: Reply) -> Option<ModuleView> {
    match reply {
        Reply::Module { module } => Some(module),
        _ => None,
    }
}

pub async fn run(dir: &Path, cmd: PluginCmd, json: bool) -> Result<()> {
    let print = |view: &ModuleView, done: &str| -> Result<()> {
        if json {
            println!("{}", serde_json::to_string_pretty(view)?);
        } else {
            println!("{done}：{}（{}，{}）", view.descriptor.id, view.descriptor.name, state_label(view));
        }
        Ok(())
    };
    match cmd {
        PluginCmd::List => {
            let list = ask(dir, Request::ModuleList, |reply| match reply {
                Reply::Modules { modules } => Some(modules),
                _ => None,
            })
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else if list.is_empty() {
                println!("还没有装插件");
            } else {
                for view in &list {
                    println!("{}  {}  {}", view.descriptor.id, view.descriptor.name, state_label(view));
                }
            }
        }
        PluginCmd::Status { id } => {
            let id: ModuleId = id.parse()?;
            let view = ask(dir, Request::ModuleGet { id }, pick_module).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                print_status(&view);
            }
        }
        PluginCmd::Enable { id } => {
            let id: ModuleId = id.parse()?;
            let req = Request::ModuleSetEnabled { id, enabled: true, risk_acknowledged: Some(true), purge: false };
            let view = ask(dir, req, pick_module).await?;
            print(&view, "已启用")?;
            if !json && let Some(risk) = &view.descriptor.risk_notice {
                println!("注意：{risk}");
            }
        }
        PluginCmd::Disable { id, purge } => {
            let id: ModuleId = id.parse()?;
            let req = Request::ModuleSetEnabled { id, enabled: false, risk_acknowledged: None, purge };
            let view = ask(dir, req, pick_module).await?;
            print(&view, if purge { "已停用并清掉本机数据" } else { "已停用" })?;
        }
        PluginCmd::Purge { id } => {
            let id: ModuleId = id.parse()?;
            let view = ask(dir, Request::ModulePurge { id }, pick_module).await?;
            print(&view, "已停用并清掉本机数据")?;
        }
    }
    Ok(())
}

fn state_label(view: &ModuleView) -> &'static str {
    match (view.enabled, view.state) {
        (false, _) => "未启用",
        (true, ModuleRuntimeState::Running) => "运行中",
        (true, ModuleRuntimeState::Failed) => "启动失败",
        (true, ModuleRuntimeState::Stopped) => "已启用，未运行",
    }
}

fn print_status(view: &ModuleView) {
    println!("{}（{}）", view.descriptor.name, view.descriptor.id);
    println!("  状态：{}", state_label(view));
    println!("  说明：{}", view.descriptor.summary);
    println!("  后台任务：{} 个", view.active_tasks);
    if view.data_exists {
        println!("  本机数据：{} 字节", view.data_bytes);
    }
    if let Some(error) = &view.last_error {
        println!("  最后的错误：{error}");
    }
}
