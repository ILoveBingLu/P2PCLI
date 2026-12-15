//! 纯命令行运行时调度：统一处理全局选项（`--channel` / `--data-dir` / `--standalone`），
//! 在运行中桌面端 / 守护进程控制口与独立进程内无头节点之间透明切换。

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use p2pcli_core::channel::ReleaseChannel;
use p2pcli_core::control::{
    self, PipeTo, Reply, Request, ShellOpenedInfo, handle_stream, is_running, open_pipe_stream,
    open_reverse_stream, open_shell_stream, request_while_stream,
};
use p2pcli_core::headless::{ApprovePolicy, HeadlessDelegate, HeadlessOverrides, load_node_config};
use p2pcli_core::node::Node;
use p2pcli_core::rendezvous::RdvStatus;
use p2pcli_core::reverse::ProxyKind;
use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, BufReader, DuplexStream, Lines, ReadBuf, ReadHalf, WriteHalf};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Default)]
pub struct RuntimeOpts {
    pub data_dir: Option<PathBuf>,
    pub channel: Option<ReleaseChannel>,
    pub standalone: bool,
}

static OPTS: OnceLock<RuntimeOpts> = OnceLock::new();
static STANDALONE_NODE: OnceLock<Mutex<Option<(PathBuf, Arc<Node>)>>> = OnceLock::new();

fn standalone_slot() -> &'static Mutex<Option<(PathBuf, Arc<Node>)>> {
    STANDALONE_NODE.get_or_init(|| Mutex::new(None))
}

pub fn init(opts: RuntimeOpts) {
    let _ = OPTS.set(opts);
}

fn opts() -> RuntimeOpts {
    OPTS.get().cloned().unwrap_or_default()
}

pub fn standalone_forced() -> bool {
    opts().standalone
}

pub fn resolve_data_dir() -> Result<PathBuf> {
    let opts = opts();
    if let Some(dir) = opts.data_dir {
        return Ok(dir);
    }
    if let Some(env_dir) = std::env::var_os("P2PCLI_DATA_DIR")
        && !env_dir.is_empty()
    {
        return Ok(PathBuf::from(env_dir));
    }
    if let Some(channel) = opts.channel {
        return control::data_dir_for_channel(channel)
            .ok_or_else(|| anyhow!("找不到 P2PCLI 的数据目录"));
    }
    control::data_dir().ok_or_else(|| anyhow!("找不到 P2PCLI 的数据目录"))
}

pub fn rewrite_ipc_error(message: String) -> String {
    if message.contains("请求看不懂") || message.contains("版本可能不一致") {
        format!(
            "{message}\n提示：当前正在运行的 P2PCLI 版本较旧，不支持该新命令。请更新 P2PCLI，或先退出旧实例后使用 `p2pcli ...` / `--standalone --data-dir <独立目录>`。"
        )
    } else {
        message
    }
}

/// 统一控制流：既可以是连向运行中 GUI/Daemon 的 Unix socket / NamedPipe，也可以是连向进程内独立节点的内存双工流。
pub enum ControlStream {
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    #[cfg(windows)]
    Pipe(tokio::net::windows::named_pipe::NamedPipeClient),
    Duplex(DuplexStream),
}

impl AsyncRead for ControlStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(windows)]
            Self::Pipe(s) => Pin::new(s).poll_read(cx, buf),
            Self::Duplex(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ControlStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(windows)]
            Self::Pipe(s) => Pin::new(s).poll_write(cx, buf),
            Self::Duplex(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_flush(cx),
            #[cfg(windows)]
            Self::Pipe(s) => Pin::new(s).poll_flush(cx),
            Self::Duplex(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(unix)]
            Self::Unix(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(windows)]
            Self::Pipe(s) => Pin::new(s).poll_shutdown(cx),
            Self::Duplex(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

pub async fn get_or_start_standalone_node(data_dir: &Path) -> Result<Arc<Node>> {
    let mut guard = standalone_slot().lock().await;
    if let Some((cached_dir, node)) = guard.as_ref() {
        if cached_dir == data_dir {
            return Ok(node.clone());
        }
        let old = node.clone();
        *guard = None;
        old.shutdown().await;
    }
    let overrides = HeadlessOverrides {
        app_version: Some(p2pcli_core::channel::BUILD_VERSION.to_string()),
        ..Default::default()
    };
    let mut cfg = load_node_config(data_dir, overrides)?;
    cfg.runtime_mode = Some("cli".into());
    let delegate = Arc::new(HeadlessDelegate::new(ApprovePolicy::Deny));
    let node = Node::start(cfg, delegate).await?;
    *guard = Some((data_dir.to_path_buf(), node.clone()));
    Ok(node)
}

pub async fn shutdown_standalone() {
    let prev = standalone_slot().lock().await.take();
    if let Some((_, node)) = prev {
        node.shutdown().await;
    }
}

async fn wait_info_ready_if_standalone(node: &Node, req: &Request) {
    if !matches!(req, Request::Info { .. }) {
        return;
    }
    let Some(rdv) = &node.rdv else {
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    while rdv.code().is_none() && Instant::now() < deadline {
        let servers = rdv.servers();
        if servers.is_empty()
            || servers
                .iter()
                .all(|s| matches!(s.status, RdvStatus::Offline { .. }))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(75)).await;
    }
}

/// 打开控制流：优先复用正在运行的 GUI 或守护进程；否则（在确认无实例占目录后）按需拉起独立进程内节点。
pub async fn open_control_stream(data_dir: &Path, req: &Request) -> Result<ControlStream> {
    if is_running(data_dir).await {
        if standalone_forced() {
            bail!(
                "数据目录 {} 已有运行中的 P2PCLI（桌面端或守护进程），不能再带 --standalone 启动第二个节点；请去掉 --standalone，或用 --data-dir 指定独立目录",
                data_dir.display()
            );
        }
        let s = control::connect(data_dir).await?;
        #[cfg(unix)]
        return Ok(ControlStream::Unix(s));
        #[cfg(windows)]
        return Ok(ControlStream::Pipe(s));
    }

    let node = get_or_start_standalone_node(data_dir).await?;
    wait_info_ready_if_standalone(&node, req).await;
    let (client, server) = tokio::io::duplex(256 * 1024);
    let node_clone = node.clone();
    tokio::spawn(async move {
        let _ = handle_stream(server, Arc::new(move || node_clone.clone())).await;
    });
    Ok(ControlStream::Duplex(client))
}

pub async fn request(
    data_dir: &Path,
    req: &Request,
    mut on_reply: impl FnMut(Reply),
) -> Result<()> {
    request_while(data_dir, req, |reply| {
        on_reply(reply);
        true
    })
    .await
}

pub async fn request_while(
    data_dir: &Path,
    req: &Request,
    mut on_reply: impl FnMut(Reply) -> bool,
) -> Result<()> {
    let stream = open_control_stream(data_dir, req).await?;
    request_while_stream(stream, req, |reply| match reply {
        Reply::Error { message } => on_reply(Reply::Error {
            message: rewrite_ipc_error(message),
        }),
        other => on_reply(other),
    })
    .await
    .map_err(|e| anyhow!(rewrite_ipc_error(format!("{e:#}"))))
}

pub async fn ask<T>(
    data_dir: &Path,
    req: Request,
    mut pick: impl FnMut(Reply) -> Option<T>,
) -> Result<T> {
    let (mut out, mut err) = (None, None);
    request(data_dir, &req, |reply| match reply {
        Reply::Error { message } => err = Some(message),
        other if out.is_none() => out = pick(other),
        _ => {}
    })
    .await?;
    if let Some(message) = err {
        bail!(message);
    }
    out.ok_or_else(|| anyhow!("P2PCLI 没有回结果"))
}

/// 用统一控制流包装任意字节管道（Unix / Windows / 进程内 Duplex 均返回同一种类型）
pub struct PipeStream {
    inner: Box<dyn AsyncIo + Send>,
}

pub trait AsyncIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncIo for T {}

impl AsyncRead for PipeStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PipeStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut *self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

pub async fn open_pipe(
    data_dir: &Path,
    target: &str,
    to: PipeTo,
    on_status: impl FnMut(&str),
) -> Result<(PipeStream, bool)> {
    let dummy_req = Request::Devices;
    let stream = open_control_stream(data_dir, &dummy_req).await?;
    let (io, relay) = open_pipe_stream(stream, target, to, on_status)
        .await
        .map_err(|e| anyhow!(rewrite_ipc_error(format!("{e:#}"))))?;
    Ok((PipeStream { inner: Box::new(io) }, relay))
}

pub async fn open_shell(
    data_dir: &Path,
    target: &str,
    cols: u16,
    rows: u16,
    session_id: Option<String>,
    ephemeral: bool,
    on_status: impl FnMut(&str),
) -> Result<(
    ShellOpenedInfo,
    WriteHalf<ControlStream>,
    Lines<BufReader<ReadHalf<ControlStream>>>,
)> {
    let dummy_req = Request::Devices;
    let stream = open_control_stream(data_dir, &dummy_req).await?;
    open_shell_stream(stream, target, cols, rows, session_id, ephemeral, on_status)
        .await
        .map_err(|e| anyhow!(rewrite_ipc_error(format!("{e:#}"))))
}

pub async fn open_reverse(
    data_dir: &Path,
    target: &str,
    remote_port: Option<u16>,
    local_target: &str,
    proxy: Option<ProxyKind>,
    on_status: impl FnMut(&str),
) -> Result<(
    (u16, String, Option<ProxyKind>),
    WriteHalf<ControlStream>,
    Lines<impl AsyncBufRead + Unpin>,
)> {
    let dummy_req = Request::Devices;
    let stream = open_control_stream(data_dir, &dummy_req).await?;
    open_reverse_stream(stream, target, remote_port, local_target, proxy, on_status)
        .await
        .map_err(|e| anyhow!(rewrite_ipc_error(format!("{e:#}"))))
}
