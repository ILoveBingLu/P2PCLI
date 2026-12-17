//! 把插件的 [`Call`] 落到节点上办，按这个顺序，前一步不过就不往下走：
//! 1. 清单里没声明这个调用要的权限：拒掉（`not_declared`），不问 Gate；
//! 2. 碰设备的调用按设备公钥原样找设备（不模糊匹配），找不到报 `no_such_device`；`backup.import` 在这一步查快照格式；
//! 3. 问 Gate，拒了报 `denied`。在这之前不连设备、不碰文件、不起传输；
//! 4. 办事，结果是调用对应结果类型的 JSON。
//!
//! 实际干活和本机控制口（命令行、MCP）共用 [`crate::remote_actions`]。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Serialize;

use super::storage::PluginStorage;
use super::{
    Call, CallError, Caller, Device, DeviceStatus, DirEntry, DirListing, ErrorCode, Event, ExecResult, FileText, Gate, Saved,
    ScreenshotInfo, TransferInfo, TransferStatus, Verdict,
};
use crate::client::{ExecEvent, RemoteHost};
use crate::files::{Transfer, TransferState};
use crate::node::{KnownDevice, Node};
use crate::presence::PresenceState;
use crate::remote_actions::{self, EditError, TransferStep};

/// 办一次插件调用。结果是对应结果类型的 JSON；过程中的事件经 `events` 推出去。
/// 丢掉这个 future 就取消调用：跑着的命令会被结束；已经开始的传输不停，在后台照传（和命令行一样）。
pub async fn dispatch(
    node: &Arc<Node>,
    gate: &dyn Gate,
    caller: &Caller,
    call: Call,
    events: &mut (dyn FnMut(Event) + Send),
) -> Result<serde_json::Value, CallError> {
    let target = authorize(gate, caller, &call, || {
        // 导入的快照格式不对、太大，问用户之前就拒掉
        if let Call::BackupImport { snapshot } = &call {
            super::backup::validate(snapshot)?;
        }
        find_target(node, &call)
    })
    .await?;
    run(node, caller, call, target, events).await
}

/// 前三步：查声明 → 找设备（resolve）→ 问 Gate。前一步不过，后面的一概不做
async fn authorize<T>(
    gate: &dyn Gate,
    caller: &Caller,
    call: &Call,
    resolve: impl FnOnce() -> Result<T, CallError>,
) -> Result<T, CallError> {
    let permission = call.permission();
    if !caller.declared.contains(&permission) {
        let name = serde_json::to_value(&permission).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
        return Err(CallError::new(ErrorCode::NotDeclared, format!("插件清单里没有声明 {name} 权限，不能调用 {}", call.method())));
    }
    let target = resolve()?;
    match gate.check(caller, call).await {
        Verdict::Allow => Ok(target),
        Verdict::Deny(message) => Err(CallError::new(ErrorCode::Denied, message)),
    }
}

/// 调用要对哪台设备办
enum Target {
    /// 不碰设备
    None,
    /// 本机
    Local,
    Remote(KnownDevice),
}

/// 按设备公钥原样找设备。本机能读写、列文件、跑命令（桌面端才有，和别的设备一样每台第一次用要用户点头）；
/// 传文件、截屏只对别的设备
fn find_target(node: &Node, call: &Call) -> Result<Target, CallError> {
    let Some(id) = call.device() else { return Ok(Target::None) };
    if id == node.id().to_string() {
        let local_ok = cfg!(feature = "host")
            && matches!(call, Call::Exec { .. } | Call::FsRead { .. } | Call::FsList { .. } | Call::FsWrite { .. } | Call::FsEdit { .. });
        if !local_ok {
            return Err(CallError::new(ErrorCode::InvalidArgument, format!("{} 不能对本机用，只能对别的设备用", call.method())));
        }
        if let Call::FsRead { path, .. } | Call::FsList { path, .. } | Call::FsWrite { path, .. } | Call::FsEdit { path, .. } = call
            && inside_data_dir(node.host.modules.data_dir(), path)
        {
            return Err(CallError::new(ErrorCode::Denied, "插件不能读写 P2PCLI 自己的数据目录（密钥、设备名单、插件数据都在里面）"));
        }
        return Ok(Target::Local);
    }
    node.known_devices()
        .into_iter()
        .find(|d| d.endpoint_id == id)
        .map(Target::Remote)
        .ok_or_else(|| CallError::new(ErrorCode::NoSuchDevice, format!("没有这台设备：{id}")))
}

/// 本机上的这个路径是不是在 P2PCLI 的数据目录里（按真实路径比，绕过符号链接、`..` 也拦得住）。
/// 文件还不存在时看它最近一层存在的上级目录；路径解析不了的当在里面，宁可拦错
fn inside_data_dir(data_dir: &Path, path: &str) -> bool {
    let Ok(data_dir) = std::fs::canonicalize(data_dir) else { return false };
    let Ok(resolved) = crate::dirs::resolve(path) else { return true };
    let mut probe = resolved.as_path();
    loop {
        if let Ok(real) = std::fs::canonicalize(probe) {
            return real.starts_with(&data_dir);
        }
        match probe.parent() {
            Some(parent) => probe = parent,
            None => return true,
        }
    }
}

/// 第 4 步：办事
async fn run(
    node: &Arc<Node>,
    caller: &Caller,
    call: Call,
    target: Target,
    events: &mut (dyn FnMut(Event) + Send),
) -> Result<serde_json::Value, CallError> {
    match call {
        Call::DevicesList => json(devices(node)),
        Call::Exec { command, cwd, timeout_secs, .. } => {
            let remote = open(node, target, events).await?;
            // 流丢掉跑命令的一方（对方或本机）就结束命令：这个 future 被丢掉时命令跟着停
            let mut stream = remote.exec(&command, cwd, timeout_secs).await.map_err(failed)?;
            loop {
                match stream.next().await.map_err(failed)? {
                    ExecEvent::Stdout(d) => events(Event::Stdout { data: crate::control::encode_output(&d) }),
                    ExecEvent::Stderr(d) => events(Event::Stderr { data: crate::control::encode_output(&d) }),
                    ExecEvent::Exit { code, signal, timed_out } => return json(ExecResult { code, signal, timed_out }),
                }
            }
        }
        Call::FsRead { path, .. } => {
            let remote = open(node, target, events).await?;
            let (meta, text) = remote.read_file(path, false).await.map_err(op_error)?;
            json(FileText { path: meta.path, text, size: meta.size, modified: meta.mtime, readonly: meta.readonly })
        }
        Call::FsList { path, .. } => {
            let remote = open(node, target, events).await?;
            let listing = remote.list_entries(path).await.map_err(op_error)?;
            json(DirListing {
                path: listing.path,
                parent: listing.parent,
                entries: listing.entries.into_iter().map(|e| DirEntry { name: e.name, dir: e.dir, size: e.size }).collect(),
                truncated: listing.truncated,
            })
        }
        Call::FsWrite { path, text, .. } => {
            let remote = open(node, target, events).await?;
            let meta = remote_actions::write_file(&remote, path, text).await.map_err(op_error)?;
            json(Saved { path: meta.path, size: meta.size, replaced: 0 })
        }
        Call::FsEdit { path, old, new, all, .. } => {
            let remote = open(node, target, events).await?;
            let (meta, replaced) = remote_actions::edit_file(&remote, path, old, new, all).await.map_err(|e| match e {
                EditError::EmptyOld => invalid("要替换的原文 old 不能为空；新建文件或整个重写请用 fs.write"),
                EditError::Unchanged => invalid("原文和新文一样，不用改"),
                EditError::NotFound => invalid("文件里没找到要替换的原文（空格、缩进、换行要和文件里一模一样）"),
                EditError::Ambiguous(count) => {
                    invalid(format!("原文在文件里出现了 {count} 次，请多带一些上下文让它只出现一次，或者传 all: true 全部替换"))
                }
                EditError::Other(e) => op_error(e),
            })?;
            json(Saved { path: meta.path, size: meta.size, replaced })
        }
        Call::FilesSend { paths, to, .. } => {
            let device = remote_device(target)?;
            let paths = local_paths(paths)?;
            let id = remote_actions::start_send(node, &device, paths, to).map_err(failed)?;
            follow(node, &id, events).await
        }
        Call::FilesPull { paths, .. } => {
            let device = remote_device(target)?;
            if paths.is_empty() {
                return Err(invalid("没写要拉哪些文件"));
            }
            // 只放进本机收件目录下这个插件自己的文件夹：插件不能指定本机目录，同名覆盖也只覆盖它自己拉过的
            let dest = node.files.inbox_root().join(caller.plugin.as_str());
            let id = node.start_pull(&device, paths, dest).map_err(failed)?;
            follow(node, &id, events).await
        }
        Call::ScreenCapture { display, max_width, .. } => {
            let remote = open(node, target, events).await?;
            let width = max_width.unwrap_or(remote_actions::SCREENSHOT_WIDTH);
            let (shot, display, _relay) = remote.screenshot(display, width).await.map_err(failed)?;
            json(ScreenshotInfo { width: shot.width, height: shot.height, display, png: crate::control::encode_output(&shot.png) })
        }
        Call::StorageGet { key } => json(storage(node, caller, move |s| s.get(&key)).await?),
        Call::StorageSet { key, value } => json(storage(node, caller, move |s| s.set(&key, value)).await?),
        Call::StorageDelete { key } => json(storage(node, caller, move |s| s.delete(&key)).await?),
        Call::StorageKeys => json(storage(node, caller, |s| s.keys()).await?),
        Call::BackupExport => json(super::backup::export(node)),
        Call::BackupImport { snapshot } => json(super::backup::import(node, &snapshot).await?),
    }
}

/// 本机在前，然后是知道的其他设备
fn devices(node: &Node) -> Vec<Device> {
    let me = node.id().to_string();
    let local = Device {
        id: me.clone(),
        name: node.me.name.clone(),
        platform: node.me.platform.clone(),
        status: DeviceStatus::Online,
        code: node.rdv.as_ref().and_then(|r| r.code()),
        local: true,
    };
    let others = node.known_devices().into_iter().filter(|d| d.endpoint_id != me).map(|d| Device {
        status: match d.state {
            // 版本太旧不支持探测，但人是在线的
            Some(PresenceState::Online | PresenceState::OldVersion) => DeviceStatus::Online,
            Some(PresenceState::Offline) => DeviceStatus::Offline,
            Some(PresenceState::Checking) | None => DeviceStatus::Unknown,
        },
        id: d.endpoint_id,
        name: d.name,
        platform: d.platform,
        code: d.code,
        local: false,
    });
    std::iter::once(local).chain(others).collect()
}

/// 拿到能办事的连接：本机直接用本机的，别的设备去连（可能要等对方点同意，期间大约每秒报一次 Connecting）
async fn open(node: &Arc<Node>, target: Target, events: &mut (dyn FnMut(Event) + Send)) -> Result<Arc<RemoteHost>, CallError> {
    match target {
        #[cfg(feature = "host")]
        Target::Local => Ok(Arc::new(node.local_remote().await)),
        #[cfg(not(feature = "host"))]
        Target::Local => Err(invalid("这台设备上不能对本机办这件事")),
        Target::Remote(device) => {
            let mut connect = remote_actions::connect(node, &device);
            let remote = loop {
                match connect.next().await {
                    Some(r) => break r,
                    None => events(Event::Connecting { device: device.endpoint_id.clone() }),
                }
            };
            remote.map_err(|e| CallError::new(ErrorCode::Unreachable, format!("{e:#}")))
        }
        Target::None => Err(failed("这个调用没有指定设备")),
    }
}

/// 传文件只对别的设备
fn remote_device(target: Target) -> Result<KnownDevice, CallError> {
    match target {
        Target::Remote(device) => Ok(device),
        Target::Local | Target::None => Err(invalid("只能和别的设备传文件")),
    }
}

/// 要发的本机文件：得有，而且是绝对路径（插件和软件的当前目录不是一回事）
fn local_paths(paths: Vec<String>) -> Result<Vec<PathBuf>, CallError> {
    if paths.is_empty() {
        return Err(invalid("没写要发哪些文件"));
    }
    if let Some(p) = paths.iter().find(|p| !Path::new(p.as_str()).is_absolute()) {
        return Err(invalid(format!("要发的文件得写绝对路径：{p}")));
    }
    Ok(paths.into_iter().map(PathBuf::from).collect())
}

/// 盯传输到结束，进度经 Progress 推出去。不等了传输也照传（和命令行一样，没有取消传输的口子）
async fn follow(node: &Node, id: &str, events: &mut (dyn FnMut(Event) + Send)) -> Result<serde_json::Value, CallError> {
    let mut watch = remote_actions::TransferWatch::new(node, id);
    loop {
        match watch.next().await {
            TransferStep::Progress(t) => events(Event::Progress { transfer: transfer_info(&t) }),
            TransferStep::Finished(t) if matches!(t.state, TransferState::Failed) => {
                return Err(failed(t.error.unwrap_or_else(|| "传输失败".into())));
            }
            TransferStep::Finished(t) => return json(transfer_info(&t)),
            TransferStep::Gone => return Err(failed("传输记录不见了")),
        }
    }
}

fn transfer_info(t: &Transfer) -> TransferInfo {
    TransferInfo {
        id: t.id.clone(),
        state: match t.state {
            // 还在连对方也算等对方
            TransferState::Connecting | TransferState::Waiting => TransferStatus::Waiting,
            TransferState::Running => TransferStatus::Running,
            TransferState::Done => TransferStatus::Done,
            TransferState::Failed => TransferStatus::Failed,
        },
        total: t.total,
        done: t.done,
        files: t.files,
        paths: t.paths.clone(),
        error: t.error.clone(),
    }
}

/// 插件自己的存储；读写文件放到阻塞线程上做
async fn storage<T: Send + 'static>(
    node: &Node,
    caller: &Caller,
    f: impl FnOnce(&PluginStorage) -> Result<T, CallError> + Send + 'static,
) -> Result<T, CallError> {
    let dir = node.host.modules.module_data_dir(&caller.plugin);
    tokio::task::spawn_blocking(move || f(&PluginStorage::open(&dir))).await.map_err(|e| failed(format!("读写插件数据出错：{e}")))?
}

fn json(value: impl Serialize) -> Result<serde_json::Value, CallError> {
    serde_json::to_value(value).map_err(|e| failed(format!("结果转不成 JSON：{e}")))
}

fn invalid(message: impl Into<String>) -> CallError {
    CallError::new(ErrorCode::InvalidArgument, message)
}

fn failed(message: impl std::fmt::Display) -> CallError {
    CallError::new(ErrorCode::Failed, format!("{message:#}"))
}

/// 读写文件的错：保存时发现被别人改过是冲突，其余算失败
fn op_error(e: anyhow::Error) -> CallError {
    let message = format!("{e:#}");
    if message.contains(crate::remote_fs::CONFLICT) {
        CallError::new(ErrorCode::Conflict, remote_actions::CONFLICT_HINT)
    } else {
        CallError::new(ErrorCode::Failed, message)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_paths_inside_the_data_dir_are_refused() {
        let root = std::env::temp_dir().join(format!("p2pcli-datadir-guard-{}-{}", std::process::id(), rand::random::<u32>()));
        let data = root.join("data");
        let outside = root.join("home");
        std::fs::create_dir_all(data.join("modules")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(data.join("secret.key"), "k").unwrap();
        let s = |p: &std::path::Path| p.display().to_string();
        assert!(inside_data_dir(&data, &s(&data.join("secret.key"))));
        assert!(inside_data_dir(&data, &s(&data.join("modules/new-file.json"))), "files that don't exist yet");
        assert!(inside_data_dir(&data, &s(&outside.join("../data/secret.key"))), "`..` can't sneak in");
        assert!(!inside_data_dir(&data, &s(&outside.join("notes.md"))));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&data, outside.join("link")).unwrap();
            assert!(inside_data_dir(&data, &s(&outside.join("link/secret.key"))), "symlinks are followed");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::{GateFuture, Permission};
    use super::*;
    use crate::modules::ModuleId;

    /// 记被问了几次，按设定放行或拒绝
    struct CountingGate {
        asked: AtomicUsize,
        verdict: Verdict,
    }

    impl Gate for CountingGate {
        fn check<'a>(&'a self, _caller: &'a Caller, _call: &'a Call) -> GateFuture<'a> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let verdict = self.verdict.clone();
            Box::pin(async move { verdict })
        }
    }

    fn gate(verdict: Verdict) -> CountingGate {
        CountingGate { asked: AtomicUsize::new(0), verdict }
    }

    fn caller(declared: Vec<Permission>) -> Caller {
        Caller { plugin: ModuleId::new("com.example.test").unwrap(), declared }
    }

    fn exec_call() -> Call {
        Call::Exec { device: "abc".into(), command: "true".into(), cwd: None, timeout_secs: None }
    }

    #[tokio::test]
    async fn not_declared_is_rejected_before_anything_else() {
        let g = gate(Verdict::Allow);
        let resolved = AtomicUsize::new(0);
        let err = authorize(&g, &caller(vec![Permission::FsRead]), &exec_call(), || {
            resolved.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotDeclared);
        assert_eq!(g.asked.load(Ordering::SeqCst), 0);
        assert_eq!(resolved.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn unknown_device_is_reported_without_asking_the_gate() {
        let g = gate(Verdict::Allow);
        let err = authorize(&g, &caller(vec![Permission::Exec]), &exec_call(), || -> Result<(), CallError> {
            Err(CallError::new(ErrorCode::NoSuchDevice, "没有"))
        })
        .await
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::NoSuchDevice);
        assert_eq!(g.asked.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn gate_deny_maps_to_denied() {
        let g = gate(Verdict::Deny("用户拒绝了".into()));
        let err = authorize(&g, &caller(vec![Permission::Exec]), &exec_call(), || Ok(())).await.unwrap_err();
        assert_eq!(err, CallError::new(ErrorCode::Denied, "用户拒绝了"));
        assert_eq!(g.asked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn allow_passes_the_resolved_target_through() {
        let g = gate(Verdict::Allow);
        let got = authorize(&g, &caller(vec![Permission::Exec]), &exec_call(), || Ok(7)).await.unwrap();
        assert_eq!(got, 7);
        assert_eq!(g.asked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn send_to_a_directory_needs_fs_write() {
        let g = gate(Verdict::Allow);
        let call = Call::FilesSend { device: "abc".into(), paths: vec!["/tmp/x".into()], to: Some("~/work".into()) };
        let err = authorize(&g, &caller(vec![Permission::Transfer]), &call, || Ok(())).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::NotDeclared);
        assert_eq!(g.asked.load(Ordering::SeqCst), 0);
    }

    /// 桌面端会把 dispatch 丢到别的任务里跑，它的 future 得能跨线程
    #[allow(dead_code)]
    fn dispatch_future_is_send(node: &Arc<Node>, gate: &dyn Gate, caller: &Caller, call: Call, events: &mut (dyn FnMut(Event) + Send)) {
        fn is_send<T: Send>(_: T) {}
        is_send(dispatch(node, gate, caller, call, events));
    }
}
