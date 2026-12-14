//! 本机小文件：受信设备、配对过的设备、最近连过的设备和它们的会话。都是数据目录下的 JSON。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use iroh::EndpointId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::proto::TerminalSession;

/// 写只有本人能读的文件（私钥、受信名单）
/// 设备公钥只能是十六进制，拿来拼文件名不会跑出目录
fn valid_key(endpoint_id: &str) -> bool {
    !endpoint_id.is_empty() && endpoint_id.len() <= 128 && endpoint_id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).with_context(|| format!("写 {} 失败", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrustedDevice {
    pub name: String,
    pub platform: String,
    pub added_at: u64,
}

/// 被连方记的设备名单。trusted.json 是受信设备：来连不用密码、不弹窗；
/// paired.json 是配对过的设备：同意过一次，之后能在后台看延迟和会话列表，开终端照常要同意
pub struct TrustStore {
    path: PathBuf,
    map: Mutex<BTreeMap<String, TrustedDevice>>,
}

impl TrustStore {
    pub fn open(data_dir: &Path) -> Self {
        Self::open_file(data_dir, "trusted.json")
    }

    pub fn open_file(data_dir: &Path, file: &str) -> Self {
        let path = data_dir.join(file);
        let map = load_json(&path);
        Self {
            path,
            map: Mutex::new(map),
        }
    }

    pub fn contains(&self, id: &EndpointId) -> bool {
        self.map.lock().unwrap().contains_key(&id.to_string())
    }

    pub fn add(&self, id: &EndpointId, name: &str, platform: &str) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        map.insert(
            id.to_string(),
            TrustedDevice {
                name: name.into(),
                platform: platform.into(),
                added_at: now_secs(),
            },
        );
        write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)
    }

    pub fn remove(&self, id: &str) -> Result<bool> {
        let mut map = self.map.lock().unwrap();
        let removed = map.remove(id).is_some();
        write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)?;
        Ok(removed)
    }

    pub fn get(&self, id: &str) -> Option<TrustedDevice> {
        self.map.lock().unwrap().get(id).cloned()
    }

    pub fn list(&self) -> Vec<(String, TrustedDevice)> {
        self.map
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RecentDevice {
    pub code: String,
    /// 第一次连上时记下的设备公钥；之后牵线服务器给的不一样就报警
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    /// 固定排序时间，旧记录迁移时沿用原来的最近使用时间
    #[serde(default)]
    pub sort_at: u64,
    pub last_used: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Remarks {
    pub device: String,
    pub sessions: BTreeMap<String, String>,
}

/// 记住的某台设备的会话列表：离线时也能显示，标着是什么时候看到的
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CachedSessions {
    pub sessions: Vec<TerminalSession>,
    pub at: u64,
}

/// 连接方记的最近设备，按设备码索引（没有设备码的按 `ep:<公钥>` 索引）；
/// 连上过的配对密码、看到过的会话列表另存文件，按设备公钥索引
pub struct RecentStore {
    path: PathBuf,
    map: Mutex<BTreeMap<String, RecentDevice>>,
    forgotten_path: PathBuf,
    forgotten: Mutex<BTreeSet<String>>,
    passwords_path: PathBuf,
    passwords: Mutex<BTreeMap<String, String>>,
    sessions_path: PathBuf,
    sessions: Mutex<BTreeMap<String, CachedSessions>>,
    remarks_path: PathBuf,
    remarks: Mutex<BTreeMap<String, Remarks>>,
    /// 会话列表上次写盘的时间：没变化时最多 5 分钟写一次，只为让“上次看到”的时间别太旧
    sessions_written: Mutex<u64>,
    /// 设备壁纸小图：wallpapers/<公钥>.jpg，标记记在 wallpapers/index.json
    wallpapers_dir: PathBuf,
    wallpapers: Mutex<BTreeMap<String, String>>,
}

fn endpoint_key(endpoint_id: &str) -> String {
    format!("ep:{endpoint_id}")
}

impl RecentStore {
    pub fn open(data_dir: &Path) -> Self {
        let path = data_dir.join("recent.json");
        let mut map: BTreeMap<String, RecentDevice> = load_json(&path);
        let mut order = BTreeMap::<String, u64>::new();
        for device in map.values() {
            let at = if device.sort_at == 0 { device.last_used } else { device.sort_at };
            order.entry(device.endpoint_id.clone()).and_modify(|value| *value = (*value).max(at)).or_insert(at);
        }
        for device in map.values_mut() {
            device.sort_at = order[&device.endpoint_id];
        }
        let forgotten_path = data_dir.join("forgotten_recent.json");
        let forgotten = load_json(&forgotten_path);
        let passwords_path = data_dir.join("saved_passwords.json");
        let passwords = load_json(&passwords_path);
        let sessions_path = data_dir.join("sessions_cache.json");
        let sessions = load_json(&sessions_path);
        let remarks_path = data_dir.join("remarks.json");
        let remarks = load_json(&remarks_path);
        let wallpapers_dir = data_dir.join("wallpapers");
        let wallpapers = load_json(&wallpapers_dir.join("index.json"));
        Self {
            path,
            map: Mutex::new(map),
            forgotten_path,
            forgotten: Mutex::new(forgotten),
            passwords_path,
            passwords: Mutex::new(passwords),
            sessions_path,
            sessions: Mutex::new(sessions),
            remarks_path,
            remarks: Mutex::new(remarks),
            sessions_written: Mutex::new(0),
            wallpapers_dir,
            wallpapers: Mutex::new(wallpapers),
        }
    }

    pub fn get(&self, code: &str) -> Option<RecentDevice> {
        self.map.lock().unwrap().get(code).cloned()
    }

    pub fn is_forgotten(&self, endpoint_id: &str) -> bool {
        self.forgotten.lock().unwrap().contains(endpoint_id)
    }

    fn clear_forgotten(&self, endpoint_id: &str) -> Result<()> {
        let mut forgotten = self.forgotten.lock().unwrap();
        if forgotten.remove(endpoint_id) {
            write_private(&self.forgotten_path, &serde_json::to_vec_pretty(&*forgotten)?)?;
        }
        Ok(())
    }

    fn mark_forgotten(&self, endpoint_id: &str) -> Result<()> {
        let mut forgotten = self.forgotten.lock().unwrap();
        if forgotten.insert(endpoint_id.to_string()) {
            write_private(&self.forgotten_path, &serde_json::to_vec_pretty(&*forgotten)?)?;
        }
        Ok(())
    }

    pub fn endpoint_for(&self, code_or_endpoint: &str) -> Option<String> {
        let map = self.map.lock().unwrap();
        map.get(code_or_endpoint)
            .or_else(|| map.get(&endpoint_key(code_or_endpoint)))
            .or_else(|| map.values().find(|d| d.endpoint_id == code_or_endpoint))
            .map(|d| d.endpoint_id.clone())
    }

    pub fn upsert(&self, mut dev: RecentDevice) -> Result<()> {
        self.clear_forgotten(&dev.endpoint_id)?;
        let mut map = self.map.lock().unwrap();
        dev.sort_at = map.values().find(|d| d.endpoint_id == dev.endpoint_id)
            .map(|d| d.sort_at).unwrap_or(dev.last_used);
        if !dev.code.is_empty() {
            map.remove(&endpoint_key(&dev.endpoint_id));
        }
        let key = if dev.code.is_empty() {
            endpoint_key(&dev.endpoint_id)
        } else {
            dev.code.clone()
        };
        map.insert(key, dev);
        write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)
    }

    /// 按设备公钥记录或刷新连接历史（用于无设备码的局域网直连、票据、跳板，以及来访并互相信任的桌面设备）
    pub fn upsert_endpoint(&self, endpoint_id: &str, name: &str, platform: &str) -> Result<()> {
        self.clear_forgotten(endpoint_id)?;
        let now = now_secs();
        let mut map = self.map.lock().unwrap();
        let mut updated = false;
        for dev in map.values_mut().filter(|d| d.endpoint_id == endpoint_id) {
            dev.name = name.to_string();
            dev.platform = platform.to_string();
            dev.last_used = now;
            updated = true;
        }
        if !updated {
            map.insert(
                endpoint_key(endpoint_id),
                RecentDevice {
                    code: String::new(),
                    endpoint_id: endpoint_id.to_string(),
                    name: name.to_string(),
                    platform: platform.to_string(),
                    sort_at: now,
                    last_used: now,
                },
            );
        }
        write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)
    }

    /// 启动补齐：把既有受信/配对过的桌面设备补入连接历史；用户明确移出过连接历史的不再自动复活
    pub fn backfill_known_endpoint(&self, endpoint_id: &str, name: &str, platform: &str) -> Result<()> {
        if self.is_forgotten(endpoint_id) {
            return Ok(());
        }
        let now = now_secs();
        let mut map = self.map.lock().unwrap();
        if map.values().any(|d| d.endpoint_id == endpoint_id) {
            return Ok(());
        }
        map.insert(
            endpoint_key(endpoint_id),
            RecentDevice {
                code: String::new(),
                endpoint_id: endpoint_id.to_string(),
                name: name.to_string(),
                platform: platform.to_string(),
                sort_at: now,
                last_used: now,
            },
        );
        write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)
    }

    /// 从历史里删掉（支持传设备码或设备公钥）；这台设备没有别的记录了，记住的密码与缓存也一起删
    pub fn remove(&self, code_or_endpoint: &str) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        let mut removed_endpoints: Vec<String> = Vec::new();
        if let Some(dev) = map
            .remove(code_or_endpoint)
            .or_else(|| map.remove(&endpoint_key(code_or_endpoint)))
        {
            removed_endpoints.push(dev.endpoint_id);
        } else {
            let matching_keys: Vec<String> = map
                .iter()
                .filter(|(_, d)| d.endpoint_id == code_or_endpoint)
                .map(|(k, _)| k.clone())
                .collect();
            for key in matching_keys {
                if let Some(dev) = map.remove(&key) {
                    removed_endpoints.push(dev.endpoint_id);
                }
            }
        }
        write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)?;
        let orphan_endpoints: Vec<String> = removed_endpoints
            .into_iter()
            .filter(|id| !map.values().any(|d| d.endpoint_id == *id))
            .collect();
        drop(map);
        for endpoint_id in orphan_endpoints {
            self.mark_forgotten(&endpoint_id)?;
            self.forget_password(&endpoint_id)?;
            self.forget_sessions(&endpoint_id)?;
            self.clear_wallpaper(&endpoint_id)?;
            let mut remarks = self.remarks.lock().unwrap();
            if remarks.remove(&endpoint_id).is_some() {
                write_private(&self.remarks_path, &serde_json::to_vec_pretty(&*remarks)?)?;
            }
        }
        Ok(())
    }

    /// 记下这台设备现在的会话列表；只存编号、创建时间、在不在用，不存目录和程序
    pub fn save_sessions(&self, endpoint_id: &str, sessions: &[TerminalSession]) -> Result<()> {
        let sessions: Vec<_> = sessions
            .iter()
            .map(|s| TerminalSession { details: None, ..s.clone() })
            .collect();
        let now = now_secs();
        let mut map = self.sessions.lock().unwrap();
        let changed = map.get(endpoint_id).is_none_or(|c| c.sessions != sessions);
        map.insert(endpoint_id.to_string(), CachedSessions { sessions, at: now });
        let mut written = self.sessions_written.lock().unwrap();
        if !changed && now.saturating_sub(*written) < 300 {
            return Ok(());
        }
        *written = now;
        write_private(&self.sessions_path, &serde_json::to_vec_pretty(&*map)?)
    }

    pub fn sessions(&self, endpoint_id: &str) -> Option<CachedSessions> {
        self.sessions.lock().unwrap().get(endpoint_id).cloned()
    }

    /// 记住的这台设备壁纸的标记；没有就是 None
    pub fn wallpaper_tag(&self, endpoint_id: &str) -> Option<String> {
        self.wallpapers.lock().unwrap().get(endpoint_id).cloned()
    }

    /// 记住的这台设备壁纸小图（JPEG）
    pub fn wallpaper(&self, endpoint_id: &str) -> Option<Vec<u8>> {
        if !self.wallpapers.lock().unwrap().contains_key(endpoint_id) || !valid_key(endpoint_id) {
            return None;
        }
        std::fs::read(self.wallpapers_dir.join(format!("{endpoint_id}.jpg"))).ok()
    }

    pub fn save_wallpaper(&self, endpoint_id: &str, tag: &str, jpeg: &[u8]) -> Result<()> {
        anyhow::ensure!(valid_key(endpoint_id), "设备公钥不对");
        write_private(&self.wallpapers_dir.join(format!("{endpoint_id}.jpg")), jpeg)?;
        let mut map = self.wallpapers.lock().unwrap();
        map.insert(endpoint_id.to_string(), tag.to_string());
        write_private(&self.wallpapers_dir.join("index.json"), &serde_json::to_vec_pretty(&*map)?)
    }

    /// 对方不再给壁纸（关了分享、换成纯色），或者从历史里删了：本机的也删掉
    pub fn clear_wallpaper(&self, endpoint_id: &str) -> Result<()> {
        let mut map = self.wallpapers.lock().unwrap();
        if map.remove(endpoint_id).is_none() {
            return Ok(());
        }
        if valid_key(endpoint_id) {
            let _ = std::fs::remove_file(self.wallpapers_dir.join(format!("{endpoint_id}.jpg")));
        }
        write_private(&self.wallpapers_dir.join("index.json"), &serde_json::to_vec_pretty(&*map)?)
    }

    fn forget_sessions(&self, endpoint_id: &str) -> Result<()> {
        let mut map = self.sessions.lock().unwrap();
        if map.remove(endpoint_id).is_some() {
            write_private(&self.sessions_path, &serde_json::to_vec_pretty(&*map)?)?;
        }
        Ok(())
    }

    pub fn set_device_remark(&self, endpoint_id: &str, remark: &str) -> Result<String> {
        self.set_remark(endpoint_id, None, remark)
    }

    pub fn set_session_remark(&self, endpoint_id: &str, session_id: &str, remark: &str) -> Result<String> {
        self.set_remark(endpoint_id, Some(session_id), remark)
    }

    fn set_remark(&self, endpoint_id: &str, session_id: Option<&str>, remark: &str) -> Result<String> {
        let remark = clean_remark(remark);
        let mut map = self.remarks.lock().unwrap();
        // Only publish the new value after writing succeeds.
        let mut next = map.clone();
        let entry = next.entry(endpoint_id.to_string()).or_default();
        if let Some(id) = session_id {
            if remark.is_empty() {
                entry.sessions.remove(id);
            } else {
                entry.sessions.insert(id.to_string(), remark.clone());
            }
        } else {
            entry.device = remark.clone();
        }
        if entry.device.is_empty() && entry.sessions.is_empty() {
            next.remove(endpoint_id);
        }
        write_private(&self.remarks_path, &serde_json::to_vec_pretty(&next)?)?;
        *map = next;
        Ok(remark)
    }

    pub fn remarks(&self) -> BTreeMap<String, Remarks> {
        self.remarks.lock().unwrap().clone()
    }

    /// 连上过的配对密码，下次没填密码时自动带上
    pub fn password(&self, endpoint_id: &str) -> Option<String> {
        self.passwords.lock().unwrap().get(endpoint_id).cloned()
    }

    pub fn save_password(&self, endpoint_id: &str, password: &str) -> Result<()> {
        let mut map = self.passwords.lock().unwrap();
        if map.get(endpoint_id).map(String::as_str) == Some(password) {
            return Ok(());
        }
        map.insert(endpoint_id.to_string(), password.to_string());
        write_private(&self.passwords_path, &serde_json::to_vec_pretty(&*map)?)
    }

    pub fn forget_password(&self, endpoint_id: &str) -> Result<()> {
        let mut map = self.passwords.lock().unwrap();
        if map.remove(endpoint_id).is_some() {
            write_private(&self.passwords_path, &serde_json::to_vec_pretty(&*map)?)?;
        }
        Ok(())
    }

    /// 按公钥连上以后，更新同一台设备已有的历史记录；没有记录就不动
    pub fn touch(&self, endpoint_id: &str, name: &str, platform: &str) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        let mut changed = false;
        for dev in map.values_mut().filter(|d| d.endpoint_id == endpoint_id) {
            dev.name = name.to_string();
            dev.platform = platform.to_string();
            dev.last_used = now_secs();
            changed = true;
        }
        if changed {
            write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)?;
        }
        Ok(())
    }

    /// 设备位置固定；同一设备的多个设备码仍优先使用最近的。
    pub fn list(&self) -> Vec<RecentDevice> {
        let mut v: Vec<_> = self.map.lock().unwrap().values().cloned().collect();
        v.sort_by_key(|d| (std::cmp::Reverse(d.sort_at), d.endpoint_id.clone(), std::cmp::Reverse(d.last_used)));
        v
    }
}

fn clean_remark(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(80)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn wallpaper_cache_roundtrip_and_forget() {
        let dir = std::env::temp_dir().join(format!("p2pcli-wallpaper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = SecretKey::generate().public().to_string();
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
        {
            let s = RecentStore::open(&dir);
            assert_eq!(s.wallpaper_tag(&id), None);
            s.save_wallpaper(&id, "tag1", &jpeg).unwrap();
            // 公钥不是十六进制的不往磁盘上写，免得拼出 ../ 之类的路径
            assert!(s.save_wallpaper("../evil", "t", &jpeg).is_err());
        }
        // 重开还在
        let s = RecentStore::open(&dir);
        assert_eq!(s.wallpaper_tag(&id).as_deref(), Some("tag1"));
        assert_eq!(s.wallpaper(&id).as_deref(), Some(&jpeg[..]));
        // 从历史里删掉这台设备，壁纸跟着删
        s.upsert(RecentDevice { code: "123456789".into(), endpoint_id: id.clone(), name: "a".into(), platform: "macos".into(), last_used: 1, sort_at: 1 }).unwrap();
        s.remove("123456789").unwrap();
        assert_eq!(s.wallpaper_tag(&id), None);
        assert_eq!(s.wallpaper(&id), None);
        assert!(!dir.join("wallpapers").join(format!("{id}.jpg")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trust_roundtrip() {
        let dir = std::env::temp_dir().join(format!("p2pcli-trust-{}", std::process::id()));
        let id = SecretKey::generate().public();
        {
            let s = TrustStore::open(&dir);
            assert!(!s.contains(&id));
            s.add(&id, "笔记本", "macos").unwrap();
        }
        let s = TrustStore::open(&dir);
        assert!(s.contains(&id));
        assert!(s.remove(&id.to_string()).unwrap());
        assert!(!TrustStore::open(&dir).contains(&id));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn endpoint_only_history_upgrades_dedupes_and_respects_forgotten() {
        let dir = std::env::temp_dir().join(format!("p2pcli-ep-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = SecretKey::generate().public().to_string();

        let s = RecentStore::open(&dir);
        s.upsert_endpoint(&id, "MacBook", "macos").unwrap();
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.list()[0].code, "");
        assert_eq!(s.list()[0].endpoint_id, id);

        // 再次按公钥更新时不能产生重复记录
        s.upsert_endpoint(&id, "MacBook Pro", "macos").unwrap();
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.list()[0].name, "MacBook Pro");

        // 随后若用 9 位设备码连接：应替换掉无码占位，绝不留两条
        s.upsert(RecentDevice {
            code: "123456789".into(),
            endpoint_id: id.clone(),
            name: "MacBook Pro".into(),
            platform: "macos".into(),
            sort_at: 0,
            last_used: 999,
        })
        .unwrap();
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.list()[0].code, "123456789");

        // 明确从历史移除后记录到 forgotten，重启 backfill 不得复活
        assert_eq!(s.endpoint_for(&id).as_deref(), Some(id.as_str()));
        s.remove(&id).unwrap();
        assert!(s.list().is_empty());
        assert!(s.is_forgotten(&id));
        s.backfill_known_endpoint(&id, "MacBook Pro", "macos").unwrap();
        assert!(s.list().is_empty());

        // 再次显式连接 / 互相信任时清除 forgotten 并恢复历史
        s.upsert_endpoint(&id, "MacBook Pro", "macos").unwrap();
        assert!(!s.is_forgotten(&id));
        assert_eq!(s.list().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
