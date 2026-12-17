//! 对一台设备办的几件事：本机控制口（命令行、MCP）和插件接口都用这一份。
//! 这里只管办事；进度、结果怎么回给调用方由调用方自己定：要等的事（连设备、盯传输）给的是能一步步等的值，
//! 调用方每等到一步自己去报。

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::client::RemoteHost;
use crate::files::Transfer;
use crate::node::{KnownDevice, Node};
use crate::remote_fs::FileMeta;

/// 截屏不说多宽时缩到这么宽
pub const SCREENSHOT_WIDTH: u32 = 1440;

/// 保存时发现文件被别人改过（错误里带 [`crate::remote_fs::CONFLICT`]）时给人看的说法
pub const CONFLICT_HINT: &str = "文件在读出来以后又被别人改过了（可能是对方终端里的程序或编辑器），请重新读一遍再改";

/// 连上一台设备：可能要等对方点同意。反复调 [`Connecting::next`]，没连好时大约每秒回一次 None，调用方好报“正在连接”
pub fn connect<'a>(node: &'a Node, device: &'a KnownDevice) -> Connecting<impl Future<Output = Result<Arc<RemoteHost>>> + 'a> {
    Connecting(Box::pin(node.remote_for(device)))
}

pub struct Connecting<F>(Pin<Box<F>>);

impl<F: Future<Output = Result<Arc<RemoteHost>>>> Connecting<F> {
    /// 连好（或连不上）了回结果；又等了一秒还没好回 None。回过结果就别再调
    pub async fn next(&mut self) -> Option<Result<Arc<RemoteHost>>> {
        tokio::select! {
            r = &mut self.0 => Some(r),
            _ = tokio::time::sleep(Duration::from_secs(1)) => None,
        }
    }
}

/// 在后台把本机文件发给一台设备，马上返回传输编号。
/// to 写了就放到对方电脑上的那个目录（同名盖掉），不写放进对方的收件目录
pub fn start_send(node: &Arc<Node>, device: &KnownDevice, paths: Vec<PathBuf>, to: Option<String>) -> Result<String> {
    match to {
        Some(dest) => node.start_put(device, paths, dest),
        None => node.start_send(device, paths),
    }
}

/// 盯一次传输的进度。传输在后台跑，不盯了它也照传
pub struct TransferWatch<'a> {
    node: &'a Node,
    id: String,
    last: Option<Transfer>,
    sent_at: Instant,
    nap: bool,
}

pub enum TransferStep {
    /// 有变化，或者一秒没变化了（好知道还在等对方同意）
    Progress(Transfer),
    /// 传完或失败了
    Finished(Transfer),
    /// 传输记录不见了
    Gone,
}

impl<'a> TransferWatch<'a> {
    pub fn new(node: &'a Node, id: &str) -> Self {
        Self { node, id: id.to_string(), last: None, sent_at: Instant::now(), nap: false }
    }

    /// 等下一个该报的进度；回了 Finished 或 Gone 就别再调
    pub async fn next(&mut self) -> TransferStep {
        loop {
            // 每看一次歇 250 毫秒
            if std::mem::take(&mut self.nap) {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            self.nap = true;
            let Some(t) = self.node.files.transfer(&self.id) else { return TransferStep::Gone };
            if t.finished() {
                return TransferStep::Finished(t);
            }
            if self.last.as_ref() != Some(&t) || self.sent_at.elapsed() >= Duration::from_secs(1) {
                self.last = Some(t.clone());
                self.sent_at = Instant::now();
                return TransferStep::Progress(t);
            }
        }
    }
}

/// 把 text 整个写进文件，没有就新建。原来的文件有 BOM 就留着；读不出来（不存在、太大）当没有
pub async fn write_file(remote: &RemoteHost, path: String, text: String) -> Result<FileMeta> {
    let bom = remote.read_file(path.clone(), false).await.map(|(meta, _)| meta.bom).unwrap_or(false);
    remote.write_file(path, text, bom, None, true).await
}

/// 按原文替换为什么没办成；说法由调用方定（命令行和插件的提示不一样）
#[derive(Debug)]
pub enum EditError {
    /// 原文是空的
    EmptyOld,
    /// 原文和新文一样
    Unchanged,
    /// 文件里没有原文
    NotFound,
    /// 原文出现了好几次，又没说全部替换
    Ambiguous(usize),
    /// 读写文件出错
    Other(anyhow::Error),
}

impl From<anyhow::Error> for EditError {
    fn from(e: anyhow::Error) -> Self {
        Self::Other(e)
    }
}

/// 按原文替换。和 AI 自带的编辑工具一样：原文要唯一，不唯一就报出现了几次（all 时全部替换）。
/// 返回保存后的文件信息和替换了几处
pub async fn edit_file(remote: &RemoteHost, path: String, old: String, new: String, all: bool) -> Result<(FileMeta, usize), EditError> {
    if old.is_empty() {
        return Err(EditError::EmptyOld);
    }
    if old == new {
        return Err(EditError::Unchanged);
    }
    let (meta, text) = remote.read_file(path.clone(), false).await?;
    let (old, new) = match_line_endings(&text, old, new);
    let count = text.matches(&old).count();
    if count == 0 {
        return Err(EditError::NotFound);
    }
    if count > 1 && !all {
        return Err(EditError::Ambiguous(count));
    }
    let updated = if all { text.replace(&old, &new) } else { text.replacen(&old, &new, 1) };
    // 带着读出来时的哈希写回：这期间文件被别人改过就报冲突，不盖掉
    let meta = remote.write_file(path, updated, meta.bom, Some(meta.hash), false).await?;
    Ok((meta, if all { count } else { 1 }))
}

/// 文件用 CRLF 换行，而原文、新文是 LF（命令行里写的一般是）：换成 CRLF 再找，免得对不上，也不把文件改成混用
fn match_line_endings(text: &str, old: String, new: String) -> (String, String) {
    if text.contains("\r\n") && !old.contains('\r') && old.contains('\n') {
        (old.replace('\n', "\r\n"), new.replace("\r\n", "\n").replace('\n', "\r\n"))
    } else {
        (old, new)
    }
}

#[cfg(test)]
mod edit_tests {
    use super::match_line_endings;

    #[test]
    fn crlf_files_match_lf_snippets() {
        let text = "a\r\nb\r\nc\r\n";
        let (old, new) = match_line_endings(text, "a\nb".into(), "x\ny".into());
        assert_eq!((old.as_str(), new.as_str()), ("a\r\nb", "x\r\ny"));
        assert!(text.contains(&old));
        // LF 文件、单行原文都原样
        assert_eq!(match_line_endings("a\nb\n", "a\nb".into(), "x".into()), ("a\nb".into(), "x".into()));
        assert_eq!(match_line_endings("a\r\nb", "a".into(), "x\ny".into()), ("a".into(), "x\ny".into()));
    }
}
