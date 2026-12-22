//! 本机小文件：受信设备、配对过的设备、最近连过的设备和它们的会话。都是数据目录下的 JSON。

use std::collections::BTreeMap;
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

    /// 导入备份用：名单里没有的才加，已有的不动；返回加了几台
    pub fn insert_missing(&self, devices: &[(String, TrustedDevice)]) -> Result<usize> {
        let mut map = self.map.lock().unwrap();
        let mut added = 0;
        for (id, dev) in devices {
            if !map.contains_key(id) {
                map.insert(id.clone(), dev.clone());
                added += 1;
            }
        }
        if added > 0 {
            write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)?;
        }
        Ok(added)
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

/// 连接方记的最近设备，按设备码索引；连上过的配对密码、看到过的会话列表另存文件，按设备公钥索引
pub struct RecentStore {
    path: PathBuf,
    map: Mutex<BTreeMap<String, RecentDevice>>,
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
    /// 设备大概在哪个城市（对方告诉本机的），设备地图用；对方离线了也还画在上次的位置
    locations_path: PathBuf,
    locations: Mutex<BTreeMap<String, crate::rendezvous::GeoLoc>>,
    /// 只靠别人分享的会话连过的电脑（公钥）：再连时不用密码，接着用分享
    shared_hosts_path: PathBuf,
    shared_hosts: Mutex<std::collections::BTreeSet<String>>,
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
        let passwords_path = data_dir.join("saved_passwords.json");
        let passwords = load_json(&passwords_path);
        let sessions_path = data_dir.join("sessions_cache.json");
        let sessions = load_json(&sessions_path);
        let remarks_path = data_dir.join("remarks.json");
        let remarks = load_json(&remarks_path);
        let wallpapers_dir = data_dir.join("wallpapers");
        let wallpapers = load_json(&wallpapers_dir.join("index.json"));
        let locations_path = data_dir.join("locations.json");
        let locations = load_json(&locations_path);
        let shared_hosts_path = data_dir.join("shared_hosts.json");
        let shared_hosts = load_json(&shared_hosts_path);
        Self {
            path,
            map: Mutex::new(map),
            passwords_path,
            passwords: Mutex::new(passwords),
            sessions_path,
            sessions: Mutex::new(sessions),
            remarks_path,
            remarks: Mutex::new(remarks),
            sessions_written: Mutex::new(0),
            wallpapers_dir,
            wallpapers: Mutex::new(wallpapers),
            locations_path,
            locations: Mutex::new(locations),
            shared_hosts_path,
            shared_hosts: Mutex::new(shared_hosts),
        }
    }

    pub fn get(&self, code: &str) -> Option<RecentDevice> {
        self.map.lock().unwrap().get(code).cloned()
    }

    pub fn upsert(&self, mut dev: RecentDevice) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        dev.sort_at = map.values().find(|d| d.endpoint_id == dev.endpoint_id)
            .map(|d| d.sort_at).unwrap_or(dev.last_used);
        map.insert(dev.code.clone(), dev);
        write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)
    }

    /// 从历史里删掉；这台设备没有别的记录了，记住的密码也一起删
    pub fn remove(&self, code: &str) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        let removed = map.remove(code);
        write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)?;
        if let Some(dev) = removed
            && !map.values().any(|d| d.endpoint_id == dev.endpoint_id)
        {
            drop(map);
            self.forget_password(&dev.endpoint_id)?;
            self.forget_sessions(&dev.endpoint_id)?;
            self.clear_wallpaper(&dev.endpoint_id)?;
            self.set_shared_host(&dev.endpoint_id, false)?;
            self.save_location(&dev.endpoint_id, None)?;
            let mut remarks = self.remarks.lock().unwrap();
            if remarks.remove(&dev.endpoint_id).is_some() {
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

    /// 本机连这台电脑是不是只靠别人分享的会话
    pub fn is_shared_host(&self, endpoint_id: &str) -> bool {
        self.shared_hosts.lock().unwrap().contains(endpoint_id)
    }

    pub fn set_shared_host(&self, endpoint_id: &str, shared: bool) -> Result<()> {
        let mut set = self.shared_hosts.lock().unwrap();
        let changed = if shared { set.insert(endpoint_id.to_string()) } else { set.remove(endpoint_id) };
        if changed {
            write_private(&self.shared_hosts_path, &serde_json::to_vec_pretty(&*set)?)?;
        }
        Ok(())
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

    /// 记住的这台设备的位置
    pub fn location(&self, endpoint_id: &str) -> Option<crate::rendezvous::GeoLoc> {
        self.locations.lock().unwrap().get(endpoint_id).cloned()
    }

    /// 记下对方告诉本机的位置；None 是对方关了分享或者查不到，本机记的也删掉。没变就不写盘
    pub fn save_location(&self, endpoint_id: &str, loc: Option<crate::rendezvous::GeoLoc>) -> Result<()> {
        let mut map = self.locations.lock().unwrap();
        let changed = match loc {
            Some(loc) => map.insert(endpoint_id.to_string(), loc.clone()).as_ref() != Some(&loc),
            None => map.remove(endpoint_id).is_some(),
        };
        if !changed {
            return Ok(());
        }
        write_private(&self.locations_path, &serde_json::to_vec_pretty(&*map)?)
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

    /// 导入备份用：只补没有的设备备注、会话备注，已有的不盖
    pub fn import_remarks(&self, add: &BTreeMap<String, Remarks>) -> Result<()> {
        let mut map = self.remarks.lock().unwrap();
        let mut next = map.clone();
        for (id, r) in add {
            let entry = next.entry(id.clone()).or_default();
            if entry.device.is_empty() {
                entry.device = clean_remark(&r.device);
            }
            for (sid, text) in &r.sessions {
                let text = clean_remark(text);
                if !text.is_empty() {
                    entry.sessions.entry(sid.clone()).or_insert(text);
                }
            }
            if entry.device.is_empty() && entry.sessions.is_empty() {
                next.remove(id);
            }
        }
        if next == *map {
            return Ok(());
        }
        write_private(&self.remarks_path, &serde_json::to_vec_pretty(&next)?)?;
        *map = next;
        Ok(())
    }

    /// 导入备份用：设备码没有的才加；已有的记录只补空着的名字、系统（`fill` 是 设备码, 名字, 系统，空的不补）
    pub fn import_devices(&self, add: &[RecentDevice], fill: &[(String, String, String)]) -> Result<()> {
        let mut map = self.map.lock().unwrap();
        let mut changed = false;
        for dev in add {
            if !map.contains_key(&dev.code) {
                map.insert(dev.code.clone(), dev.clone());
                changed = true;
            }
        }
        for (code, name, platform) in fill {
            let Some(dev) = map.get_mut(code) else { continue };
            if dev.name.is_empty() && !name.is_empty() {
                dev.name = name.clone();
                changed = true;
            }
            if dev.platform.is_empty() && !platform.is_empty() {
                dev.platform = platform.clone();
                changed = true;
            }
        }
        if changed {
            write_private(&self.path, &serde_json::to_vec_pretty(&*map)?)?;
        }
        Ok(())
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

pub(crate) fn clean_remark(value: &str) -> String {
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
}
