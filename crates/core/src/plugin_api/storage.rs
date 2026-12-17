//! 插件自己的键值存储：`<插件数据目录>/storage.json`（插件数据目录即 `ModuleHost::module_data_dir`）。
//! 清除插件数据时随目录一起删掉。
//!
//! 每次调用都直接读写文件，不留缓存；同一个文件的读改写在进程内用一把锁串起来，不会丢更新。
//! 写入走 [`crate::store::write_private`]：先写临时文件再改名，半路崩了也不会留下写一半的文件。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use super::{CallError, ErrorCode};

/// 键最长多少字节
pub const MAX_KEY_BYTES: usize = 256;
/// 一个插件存的全部数据（序列化后的 storage.json）最大多少字节
pub const MAX_TOTAL_BYTES: usize = 5 << 20;

type Data = BTreeMap<String, serde_json::Value>;

/// 一个插件的存储。便宜，可以每次调用现开。
pub struct PluginStorage {
    path: PathBuf,
}

impl PluginStorage {
    /// `dir` 是插件数据目录；不存在时不建，第一次写才建
    pub fn open(dir: &Path) -> Self {
        Self { path: dir.join("storage.json") }
    }

    pub fn get(&self, key: &str) -> Result<Option<serde_json::Value>, CallError> {
        check_key(key)?;
        let lock = file_lock(&self.path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.load()?.remove(key))
    }

    pub fn set(&self, key: &str, value: serde_json::Value) -> Result<(), CallError> {
        check_key(key)?;
        let lock = file_lock(&self.path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load()?;
        data.insert(key.to_owned(), value);
        let bytes = serde_json::to_vec(&data).map_err(|e| failed(format!("插件数据转成 JSON 失败：{e}")))?;
        if bytes.len() > MAX_TOTAL_BYTES {
            return Err(CallError::new(
                ErrorCode::QuotaExceeded,
                format!("插件数据超过上限 {} MB，没有保存", MAX_TOTAL_BYTES >> 20),
            ));
        }
        self.save(&bytes)
    }

    /// 删掉了返回 true，本来就没有返回 false
    pub fn delete(&self, key: &str) -> Result<bool, CallError> {
        check_key(key)?;
        let lock = file_lock(&self.path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load()?;
        if data.remove(key).is_none() {
            // 没有这个键就不动文件，文件不存在时也不会新建
            return Ok(false);
        }
        let bytes = serde_json::to_vec(&data).map_err(|e| failed(format!("插件数据转成 JSON 失败：{e}")))?;
        self.save(&bytes)?;
        Ok(true)
    }

    /// 按字典序
    pub fn keys(&self) -> Result<Vec<String>, CallError> {
        let lock = file_lock(&self.path);
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        // BTreeMap 本身就是按字典序排的
        Ok(self.load()?.into_keys().collect())
    }

    /// 读整个文件；没有文件当作空的。调用方要先拿着锁。
    fn load(&self) -> Result<Data, CallError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Data::new()),
            Err(e) => return Err(failed(format!("读插件数据失败：{}：{e}", self.path.display()))),
        };
        // 坏了就报错，不要悄悄清掉用户的数据
        serde_json::from_slice(&bytes).map_err(|e| {
            failed(format!("插件数据文件坏了，没法读：{}（{e}）。可以清除这个插件的数据后重试", self.path.display()))
        })
    }

    /// 整个写回。调用方要先拿着锁。
    fn save(&self, bytes: &[u8]) -> Result<(), CallError> {
        crate::store::write_private(&self.path, bytes)
            .map_err(|e| failed(format!("保存插件数据失败：{}：{e:#}", self.path.display())))
    }
}

fn check_key(key: &str) -> Result<(), CallError> {
    let msg = if key.is_empty() {
        "键不能是空的".to_owned()
    } else if key.len() > MAX_KEY_BYTES {
        format!("键太长了，最多 {MAX_KEY_BYTES} 字节")
    } else if key.chars().any(char::is_control) {
        "键里不能有控制字符".to_owned()
    } else {
        return Ok(());
    };
    Err(CallError::new(ErrorCode::InvalidArgument, msg))
}

fn failed(message: String) -> CallError {
    CallError::new(ErrorCode::Failed, message)
}

/// 同一个文件一把锁，整个进程共用。不同的 `PluginStorage` 开同一个目录也会拿到同一把。
fn file_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    locks.entry(path.to_path_buf()).or_default().clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-plugin-storage-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn round_trip() {
        let dir = temp_dir("round-trip");
        let s = PluginStorage::open(&dir);
        s.set("a", json!({ "x": [1, 2, 3] })).unwrap();
        s.set("b", json!("文本")).unwrap();
        assert_eq!(s.get("a").unwrap(), Some(json!({ "x": [1, 2, 3] })));
        // 另开一个也读得到
        assert_eq!(PluginStorage::open(&dir).get("b").unwrap(), Some(json!("文本")));
        s.set("a", json!(false)).unwrap();
        assert_eq!(s.get("a").unwrap(), Some(json!(false)));
        assert_eq!(s.get("nope").unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_empty_and_creates_nothing() {
        let dir = temp_dir("missing");
        let s = PluginStorage::open(&dir);
        assert_eq!(s.get("a").unwrap(), None);
        assert_eq!(s.keys().unwrap(), Vec::<String>::new());
        assert!(!s.delete("a").unwrap());
        assert!(!dir.exists());
        s.set("a", json!(1)).unwrap();
        assert!(dir.join("storage.json").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_keys_are_rejected() {
        let dir = temp_dir("keys-bad");
        let s = PluginStorage::open(&dir);
        let long = "k".repeat(MAX_KEY_BYTES + 1);
        for bad in ["", "a\nb", "\u{7f}", long.as_str()] {
            assert_eq!(s.set(bad, json!(1)).unwrap_err().code, ErrorCode::InvalidArgument, "{bad:?}");
            assert_eq!(s.get(bad).unwrap_err().code, ErrorCode::InvalidArgument, "{bad:?}");
            assert_eq!(s.delete(bad).unwrap_err().code, ErrorCode::InvalidArgument, "{bad:?}");
        }
        assert!(!dir.exists());
        s.set(&"k".repeat(MAX_KEY_BYTES), json!(1)).unwrap();
        s.set("中文 键/带.点", json!(1)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quota_rejection_keeps_old_content() {
        let dir = temp_dir("quota");
        let s = PluginStorage::open(&dir);
        s.set("keep", json!("old")).unwrap();
        let before = std::fs::read(dir.join("storage.json")).unwrap();
        let err = s.set("big", json!("x".repeat(MAX_TOTAL_BYTES))).unwrap_err();
        assert_eq!(err.code, ErrorCode::QuotaExceeded);
        assert_eq!(std::fs::read(dir.join("storage.json")).unwrap(), before);
        assert_eq!(s.get("big").unwrap(), None);
        assert_eq!(s.get("keep").unwrap(), Some(json!("old")));
        // 不到上限的照样能存
        s.set("big", json!("x".repeat(MAX_TOTAL_BYTES - 100))).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_reports_whether_it_existed() {
        let dir = temp_dir("delete");
        let s = PluginStorage::open(&dir);
        s.set("a", json!(1)).unwrap();
        s.set("b", json!(2)).unwrap();
        assert!(s.delete("a").unwrap());
        assert!(!s.delete("a").unwrap());
        assert_eq!(s.get("a").unwrap(), None);
        assert_eq!(s.keys().unwrap(), vec!["b".to_owned()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_are_sorted() {
        let dir = temp_dir("sorted");
        let s = PluginStorage::open(&dir);
        for k in ["zeta", "Alpha", "beta", "alpha", "中"] {
            s.set(k, json!(null)).unwrap();
        }
        assert_eq!(s.keys().unwrap(), vec!["Alpha", "alpha", "beta", "zeta", "中"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_sets_all_land() {
        let dir = temp_dir("concurrent");
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    for i in 0..25 {
                        PluginStorage::open(&dir).set(&format!("t{t}-{i:02}"), json!(i)).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let s = PluginStorage::open(&dir);
        assert_eq!(s.keys().unwrap().len(), 200);
        assert_eq!(s.get("t7-24").unwrap(), Some(json!(24)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_is_reported_not_overwritten() {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("storage.json");
        for junk in ["{not json", "[1, 2]"] {
            std::fs::write(&file, junk).unwrap();
            let s = PluginStorage::open(&dir);
            assert_eq!(s.get("a").unwrap_err().code, ErrorCode::Failed);
            assert_eq!(s.keys().unwrap_err().code, ErrorCode::Failed);
            assert_eq!(s.delete("a").unwrap_err().code, ErrorCode::Failed);
            let err = s.set("a", json!(1)).unwrap_err();
            assert_eq!(err.code, ErrorCode::Failed);
            assert!(err.message.contains("坏了"), "{}", err.message);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), junk);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
