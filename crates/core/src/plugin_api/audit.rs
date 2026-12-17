//! 插件操作记录：每次插件调用记一行 JSON，放在 `<数据目录>/plugins/audit.jsonl`。
//! 文件超过 1 MB 时只留后一半（新的那半）。给用户查“这个插件干过什么”用，不是安全边界。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::packages::PLUGINS_DIR;
use super::{CallError, ErrorCode};
use crate::modules::ModuleId;
use crate::store::write_private;

/// 记录文件名（在插件目录下）
pub const AUDIT_FILE: &str = "audit.jsonl";
/// 超过这么多字节就砍掉旧的一半
pub const MAX_AUDIT_BYTES: u64 = 1 << 20;

/// 同一进程里写记录排队，免得两次追加、裁剪交错
static LOCK: Mutex<()> = Mutex::new(());

/// 一条记录
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    /// 毫秒
    pub at: u64,
    pub plugin: String,
    pub method: String,
    /// 设备公钥；不碰设备的调用是 None
    pub device: Option<String>,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// 放行了（用户在确认窗点了允许）
    Allowed,
    /// 用户或策略拒绝了
    Denied,
    /// 清单里没声明这个权限
    NotDeclared,
    /// 办了但出错
    Failed,
    /// 办成了
    Ok,
}

impl Outcome {
    /// 按调用结果归类
    pub fn of<T>(result: &Result<T, CallError>) -> Self {
        match result {
            Ok(_) => Self::Ok,
            Err(e) => match e.code {
                ErrorCode::Denied => Self::Denied,
                ErrorCode::NotDeclared => Self::NotDeclared,
                _ => Self::Failed,
            },
        }
    }
}

impl AuditEntry {
    /// 按调用结果拼一条记录，时间取现在
    pub fn new<T>(plugin: &str, method: &str, device: Option<&str>, result: &Result<T, CallError>) -> Self {
        Self {
            at: now_ms(),
            plugin: plugin.to_string(),
            method: method.to_string(),
            device: device.map(str::to_string),
            outcome: Outcome::of(result),
            error: result.as_ref().err().map(|e| e.message.clone()),
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn audit_path(data_dir: &Path) -> PathBuf {
    data_dir.join(PLUGINS_DIR).join(AUDIT_FILE)
}

/// 追加一条；文件超过上限就只留后一半
pub fn append(data_dir: &Path, entry: &AuditEntry) -> Result<()> {
    append_with_limit(data_dir, entry, MAX_AUDIT_BYTES)
}

fn append_with_limit(data_dir: &Path, entry: &AuditEntry, max: u64) -> Result<()> {
    let path = audit_path(data_dir);
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path)?;
    file.write_all(&line)?;
    let len = file.metadata()?.len();
    drop(file);
    if len > max {
        trim(&path)?;
    }
    Ok(())
}

/// 砍掉前一半：从中间往后找到下一个换行，留它后面的
fn trim(path: &Path) -> Result<()> {
    let bytes = std::fs::read(path)?;
    let mid = bytes.len() / 2;
    let start = bytes[mid..].iter().position(|&b| b == b'\n').map(|i| mid + i + 1).unwrap_or(bytes.len());
    write_private(path, &bytes[start..])
}

/// 读记录，新的在前；给了插件就只要这个插件的。坏行跳过
pub fn read(data_dir: &Path, plugin: Option<&ModuleId>, limit: usize) -> Vec<AuditEntry> {
    let Ok(text) = std::fs::read_to_string(audit_path(data_dir)) else { return Vec::new() };
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<AuditEntry>(line).ok())
        .filter(|e| plugin.is_none_or(|p| e.plugin == p.as_str()))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("p2pcli-audit-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(plugin: &str, n: u64) -> AuditEntry {
        AuditEntry {
            at: n,
            plugin: plugin.into(),
            method: "exec".into(),
            device: Some("dev1".into()),
            outcome: Outcome::Ok,
            error: None,
        }
    }

    #[test]
    fn append_then_read_newest_first_and_filter_by_plugin() {
        let data = temp_dir("read");
        for n in 0..5 {
            append(&data, &entry("com.example.a", n)).unwrap();
            append(&data, &entry("com.example.b", n)).unwrap();
        }
        let all = read(&data, None, 100);
        assert_eq!(all.len(), 10);
        assert_eq!((all[0].plugin.as_str(), all[0].at), ("com.example.b", 4));
        let a = ModuleId::new("com.example.a").unwrap();
        let only_a = read(&data, Some(&a), 3);
        assert_eq!(only_a.iter().map(|e| e.at).collect::<Vec<_>>(), vec![4, 3, 2]);
        assert!(only_a.iter().all(|e| e.plugin == "com.example.a"));
        // 坏行跳过
        let mut f = std::fs::OpenOptions::new().append(true).open(audit_path(&data)).unwrap();
        f.write_all(b"not json\n").unwrap();
        assert_eq!(read(&data, None, 100).len(), 10);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn trims_to_the_newer_half_when_over_the_limit() {
        let data = temp_dir("trim");
        let line_len = serde_json::to_vec(&entry("com.example.a", 1000)).unwrap().len() as u64 + 1;
        let max = line_len * 10;
        for n in 1000..1011 {
            append_with_limit(&data, &entry("com.example.a", n), max).unwrap();
        }
        let size = std::fs::metadata(audit_path(&data)).unwrap().len();
        assert!(size <= max, "{size} > {max}");
        let kept = read(&data, None, 100);
        assert!(!kept.is_empty() && kept.len() < 11);
        assert_eq!(kept[0].at, 1010, "the newest entry is kept");
        // 留下的是连续的最新几条，每行都完整
        for pair in kept.windows(2) {
            assert_eq!(pair[0].at, pair[1].at + 1);
        }
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn outcome_follows_the_error_code() {
        let ok: Result<(), CallError> = Ok(());
        assert_eq!(Outcome::of(&ok), Outcome::Ok);
        let denied: Result<(), CallError> = Err(CallError::new(ErrorCode::Denied, "不行"));
        let e = AuditEntry::new("com.example.a", "exec", Some("d"), &denied);
        assert_eq!(e.outcome, Outcome::Denied);
        assert_eq!(e.error.as_deref(), Some("不行"));
        let nd: Result<(), CallError> = Err(CallError::new(ErrorCode::NotDeclared, "x"));
        assert_eq!(Outcome::of(&nd), Outcome::NotDeclared);
        let failed: Result<(), CallError> = Err(CallError::new(ErrorCode::Unreachable, "x"));
        assert_eq!(Outcome::of(&failed), Outcome::Failed);
        assert_eq!(serde_json::to_value(Outcome::NotDeclared).unwrap(), "not_declared");
    }
}
