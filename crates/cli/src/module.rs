//! 可选子模块命令族：`p2pcli module list/enable/disable/purge/status`。
//! 运行中的 GUI / 无头守护进程存在且未强制 `--standalone` 时经控制口热切换；
//! 否则直接读写 `<data_dir>/modules.json`（不启动网络节点），保证毫秒级纯命令行可用。

use std::path::Path;

use anyhow::Result;
use clap::Subcommand;
use p2pcli_core::control::{self, Reply, Request};
use p2pcli_core::modules::{ModuleHost, ModuleId, ModuleRuntimeState, ModuleView};

use crate::runtime;

#[derive(Subcommand)]
pub enum ModuleCmd {
    /// 列出所有已注册可选子模块、启用状态与用途说明
    List,
    /// 启用指定可选子模块（支持热启动）
    Enable {
        /// 子模块 ID（如 external_sync、agent_quota）
        id: String,
    },
    /// 停用指定可选子模块（立即停止后台任务，可选清除本机模块数据）
    Disable {
        /// 子模块 ID
        id: String,
        /// 同时清除该模块在本机的缓存目录与已确认状态
        #[arg(long)]
        purge: bool,
    },
    /// 停用并彻底清除指定可选子模块的本机配置与缓存数据
    Purge {
        /// 子模块 ID
        id: String,
    },
    /// 查看所有或指定可选子模块的运行状态、活跃任务数与最后错误
    Status {
        /// 可选：只看这一个子模块 ID
        id: Option<String>,
    },
}

pub async fn run(dir: &Path, cmd: ModuleCmd, json: bool) -> Result<()> {
    let use_ipc = control::is_running(dir).await && !runtime::standalone_forced();

    match cmd {
        ModuleCmd::List => {
            let list = fetch_list(dir, use_ipc).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&list)?);
            } else {
                print_module_list(&list, false);
            }
        }
        ModuleCmd::Enable { id } => {
            let module_id: ModuleId = id.parse()?;
            let view = if use_ipc {
                runtime::ask(
                    dir,
                    Request::ModuleSetEnabled {
                        id: module_id,
                        enabled: true,
                        risk_acknowledged: Some(true),
                        purge: false,
                    },
                    pick_module,
                )
                .await?
            } else {
                ModuleHost::open(dir).set_module_enabled_with_ack(module_id, true, Some(true))?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                println!(
                    "已启用可选子模块：{}（{}，运行态：{}）",
                    view.descriptor.id,
                    view.descriptor.name,
                    runtime_state_label(view.state, view.host_running)
                );
                if let Some(risk) = &view.descriptor.risk_notice {
                    println!("风险提醒：{risk}");
                }
                println!(
                    "提示：可随时在界面「设置 → 可选子模块」或运行 `p2pcli module disable {}` 停用。",
                    view.descriptor.id
                );
            }
        }
        ModuleCmd::Disable { id, purge } => {
            let module_id: ModuleId = id.parse()?;
            let view = if use_ipc {
                runtime::ask(
                    dir,
                    Request::ModuleSetEnabled {
                        id: module_id,
                        enabled: false,
                        risk_acknowledged: None,
                        purge,
                    },
                    pick_module,
                )
                .await?
            } else {
                let host = ModuleHost::open(dir);
                if purge {
                    host.purge_module_data(module_id)?
                } else {
                    host.set_module_enabled(module_id, false)?
                }
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else if purge {
                println!(
                    "已停用并清除本机模块数据：{}（{}）",
                    view.descriptor.id, view.descriptor.name
                );
            } else {
                println!(
                    "已停用可选子模块：{}（{}，当前状态：{}）",
                    view.descriptor.id,
                    view.descriptor.name,
                    runtime_state_label(view.state, view.host_running)
                );
            }
        }
        ModuleCmd::Purge { id } => {
            let module_id: ModuleId = id.parse()?;
            let view = if use_ipc {
                runtime::ask(dir, Request::ModulePurge { id: module_id }, pick_module).await?
            } else {
                ModuleHost::open(dir).purge_module_data(module_id)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                println!(
                    "已停用并清除本机模块数据：{}（{}）",
                    view.descriptor.id, view.descriptor.name
                );
            }
        }
        ModuleCmd::Status { id } => match id {
            Some(raw_id) => {
                let module_id: ModuleId = raw_id.parse()?;
                let view = if use_ipc {
                    runtime::ask(
                        dir,
                        Request::ModuleStatus {
                            id: Some(module_id),
                        },
                        pick_module,
                    )
                    .await?
                } else {
                    ModuleHost::open(dir).get_module(module_id)
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&view)?);
                } else {
                    print_module_detail(&view, true);
                }
            }
            None => {
                let list = if use_ipc {
                    runtime::ask(dir, Request::ModuleStatus { id: None }, pick_modules).await?
                } else {
                    ModuleHost::open(dir).list_modules()
                };
                if json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    print_module_list(&list, true);
                }
            }
        },
    }
    Ok(())
}

async fn fetch_list(dir: &Path, use_ipc: bool) -> Result<Vec<ModuleView>> {
    if use_ipc {
        runtime::ask(dir, Request::ModuleList, pick_modules).await
    } else {
        Ok(ModuleHost::open(dir).list_modules())
    }
}

fn pick_modules(reply: Reply) -> Option<Vec<ModuleView>> {
    match reply {
        Reply::Modules { modules } => Some(modules),
        _ => None,
    }
}

fn pick_module(reply: Reply) -> Option<ModuleView> {
    match reply {
        Reply::Module { module } => Some(module),
        _ => None,
    }
}

fn runtime_state_label(state: ModuleRuntimeState, host_running: bool) -> &'static str {
    if !host_running {
        return "宿主未运行（仅配置态）";
    }
    match state {
        ModuleRuntimeState::Stopped => "已停止",
        ModuleRuntimeState::Running => "运行中",
        ModuleRuntimeState::Failed => "启动失败",
    }
}

fn platforms_label(view: &ModuleView) -> String {
    let mut parts = Vec::new();
    if view.descriptor.platforms.desktop {
        parts.push("桌面");
    }
    if view.descriptor.platforms.mobile {
        parts.push("手机");
    }
    if parts.is_empty() {
        "-".into()
    } else {
        parts.join("/")
    }
}

fn print_module_list(list: &[ModuleView], verbose: bool) {
    if list.is_empty() {
        println!("暂无已注册的可选子模块");
        return;
    }
    for view in list {
        print_module_detail(view, verbose);
    }
}

fn print_module_detail(view: &ModuleView, verbose: bool) {
    let enabled_tag = if view.enabled { "[已启用]" } else { "[已关闭]" };
    let state_tag = runtime_state_label(view.state, view.host_running);
    println!(
        "{enabled_tag} {} — {}（运行态：{}，活跃任务：{}，平台：{}，本机数据：{} B）",
        view.descriptor.id,
        view.descriptor.name,
        state_tag,
        view.active_tasks,
        platforms_label(view),
        view.data_bytes
    );
    println!("  说明：{}", view.descriptor.summary);
    if verbose && let Some(risk) = &view.descriptor.risk_notice {
        println!("  风险提醒：{risk}");
    }
    if let Some(err) = &view.last_error {
        println!("  最后错误：{err}");
    }
}
