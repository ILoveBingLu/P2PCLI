//! 装好的插件放在 `<data_dir>/plugins/<插件标识>/`：根目录是 `plugin.json`，界面文件按清单里的路径放。
//! 开发时可以不装，直接把源码项目“挂”上来（`plugins/dev-links.json` 记着标识 → 项目目录）：`plugin.json` 在项目根上，
//! 界面文件只从项目的构建目录 `dist/` 里给（不把整个源码目录暴露给插件），重新构建就生效。
//!
//! 装插件包（`.p2pplugin`，就是 zip）时先解到临时目录、校验清单和文件，全对了再换进去；
//! 不让压缩包里的路径跑出插件目录，也不收符号链接。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use tracing::warn;

use super::manifest::{MANIFEST_FILE, Manifest, check_package_path};
use crate::modules::{ModuleHost, ModuleId, ModuleView};
use crate::store::write_private;

/// 插件目录名（在数据目录下）
pub const PLUGINS_DIR: &str = "plugins";
/// 开发挂载记录
const DEV_LINKS_FILE: &str = "dev-links.json";
/// 插件包最大多少字节
pub const MAX_PACKAGE_BYTES: u64 = 100 << 20;
/// 解开以后最多多少字节、多少个文件
pub const MAX_UNPACKED_BYTES: u64 = 300 << 20;
pub const MAX_FILES: usize = 5000;

/// 一个装着的插件
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledPlugin {
    pub manifest: Manifest,
    /// 插件文件所在的目录（`plugin.json` 在它下面）
    pub dir: PathBuf,
    /// 界面文件从哪个目录给：装进来的就是 `dir`，开发挂载的是 `dir/dist`
    pub assets: PathBuf,
    /// 是开发挂载的（目录在源码项目里，不是装进来的）
    pub dev: bool,
}

/// 开发挂载时界面文件所在的子目录（模板构建到 `dist/ui/`，清单写 `ui/index.html`）
pub const DEV_ASSETS_DIR: &str = "dist";

/// 本机装着的插件
pub struct PluginStore {
    root: PathBuf,
}

impl PluginStore {
    pub fn open(data_dir: &Path) -> Self {
        Self { root: data_dir.join(PLUGINS_DIR) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 全部装着的插件，按标识排好；开发挂载的同名插件盖过装进来的。读不出来的跳过并记日志
    pub fn list(&self) -> Vec<InstalledPlugin> {
        let mut found = BTreeMap::new();
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') || !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                match read_plugin(&entry.path(), &entry.path()) {
                    Ok(manifest) if manifest.id.as_str() == name => {
                        found.insert(name, InstalledPlugin { manifest, dir: entry.path(), assets: entry.path(), dev: false });
                    }
                    Ok(manifest) => warn!("插件目录 {name} 里的清单标识是 {}，跳过", manifest.id),
                    Err(e) => warn!("插件目录 {name} 读不出来，跳过：{e:#}"),
                }
            }
        }
        for (id, dir) in self.dev_links() {
            let assets = dir.join(DEV_ASSETS_DIR);
            match read_plugin(&dir, &assets) {
                Ok(manifest) if manifest.id.as_str() == id => {
                    found.insert(id, InstalledPlugin { manifest, dir, assets, dev: true });
                }
                Ok(manifest) => warn!("开发挂载 {id} 的清单标识变成了 {}，跳过", manifest.id),
                Err(e) => warn!("开发挂载 {id}（{}）读不出来，跳过：{e:#}", dir.display()),
            }
        }
        found.into_values().collect()
    }

    pub fn get(&self, id: &ModuleId) -> Option<InstalledPlugin> {
        self.list().into_iter().find(|p| &p.manifest.id == id)
    }

    /// 装一个插件包（zip）。同名插件已经装着就换成新的
    pub fn install_package(&self, file: &Path) -> Result<Manifest> {
        let meta = std::fs::metadata(file).with_context(|| format!("读不到插件包 {}", file.display()))?;
        if meta.len() > MAX_PACKAGE_BYTES {
            bail!("插件包太大了（最多 {} MB）", MAX_PACKAGE_BYTES >> 20);
        }
        let staging = self.staging_dir()?;
        let result = unzip_into(file, &staging).and_then(|()| self.commit(&staging));
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    /// 从一个目录装（目录根上要有 plugin.json），把文件复制进来
    pub fn install_dir(&self, src: &Path) -> Result<Manifest> {
        let staging = self.staging_dir()?;
        let result = copy_tree(src, &staging).and_then(|()| self.commit(&staging));
        let _ = std::fs::remove_dir_all(&staging);
        result
    }

    /// 开发挂载：不复制，直接用这个目录（目录根上要有 plugin.json，界面入口要已经构建好）
    pub fn link_dev(&self, dir: &Path) -> Result<Manifest> {
        let dir = std::fs::canonicalize(dir).with_context(|| format!("找不到目录 {}", dir.display()))?;
        let manifest = read_plugin(&dir, &dir.join(DEV_ASSETS_DIR))?;
        let mut links = self.dev_links();
        links.insert(manifest.id.as_str().to_string(), dir);
        self.save_dev_links(&links)?;
        Ok(manifest)
    }

    /// 卸掉：开发挂载和装进来的都删（不动插件数据，数据由插件宿主清）。本来就没有返回 false
    pub fn uninstall(&self, id: &ModuleId) -> Result<bool> {
        let mut removed = false;
        let mut links = self.dev_links();
        if links.remove(id.as_str()).is_some() {
            self.save_dev_links(&links)?;
            removed = true;
        }
        let dir = self.root.join(id.as_str());
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("删不掉插件目录 {}", dir.display()))?;
            removed = true;
        }
        Ok(removed)
    }

    /// 插件包里一个文件在磁盘上的位置（给界面加载文件用）：路径要合规、不给点开头的文件，真实位置必须在界面文件目录里
    pub fn asset_path(&self, id: &ModuleId, rel: &str) -> Result<PathBuf> {
        check_package_path(rel)?;
        if rel.split('/').any(|seg| seg.starts_with('.')) {
            bail!("插件里没有这个文件：{rel}");
        }
        let plugin = self.get(id).ok_or_else(|| anyhow!("没有这个插件：{id}"))?;
        let base = std::fs::canonicalize(&plugin.assets)?;
        let path = std::fs::canonicalize(base.join(rel)).with_context(|| format!("插件里没有这个文件：{rel}"))?;
        if !path.starts_with(&base) || !path.is_file() {
            bail!("插件里没有这个文件：{rel}");
        }
        Ok(path)
    }

    fn staging_dir(&self) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.root).with_context(|| format!("建不了插件目录 {}", self.root.display()))?;
        let dir = self.root.join(format!(".staging-{}-{}", std::process::id(), rand::random::<u64>()));
        std::fs::create_dir(&dir)?;
        Ok(dir)
    }

    /// 校验解好的临时目录，换到 `plugins/<标识>/`
    fn commit(&self, staging: &Path) -> Result<Manifest> {
        let manifest = read_plugin(staging, staging)?;
        let target = self.root.join(manifest.id.as_str());
        let old = self.root.join(format!(".old-{}-{}", manifest.id, rand::random::<u64>()));
        let had_old = target.exists();
        if had_old {
            std::fs::rename(&target, &old).with_context(|| format!("换不掉旧版本 {}", target.display()))?;
        }
        if let Err(e) = std::fs::rename(staging, &target) {
            if had_old {
                let _ = std::fs::rename(&old, &target);
            }
            return Err(e).context("装不进插件目录");
        }
        if had_old {
            let _ = std::fs::remove_dir_all(&old);
        }
        Ok(manifest)
    }

    fn dev_links(&self) -> BTreeMap<String, PathBuf> {
        std::fs::read(self.root.join(DEV_LINKS_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_dev_links(&self, links: &BTreeMap<String, PathBuf>) -> Result<()> {
        std::fs::create_dir_all(&self.root)?;
        write_private(&self.root.join(DEV_LINKS_FILE), &serde_json::to_vec_pretty(links)?)
    }
}

/// 读一个插件：`dir` 下的清单合规，界面入口和图标文件都在 `assets` 下
fn read_plugin(dir: &Path, assets: &Path) -> Result<Manifest> {
    let bytes = std::fs::read(dir.join(MANIFEST_FILE)).with_context(|| format!("{} 下没有 {MANIFEST_FILE}", dir.display()))?;
    let manifest = Manifest::parse(&bytes)?;
    if let Some(ui) = &manifest.ui {
        for rel in std::iter::once(&ui.entry).chain(ui.icon.as_ref()) {
            if !assets.join(rel).is_file() {
                bail!("插件里没有清单写的文件 {rel}（界面构建了吗？）");
            }
        }
    }
    Ok(manifest)
}

/// 把插件包解到 dest：只收普通文件和目录，路径必须是合规的相对路径
#[cfg(feature = "host")]
fn unzip_into(file: &Path, dest: &Path) -> Result<()> {
    let reader = std::fs::File::open(file)?;
    let mut archive = zip::ZipArchive::new(reader).context("插件包不是有效的 zip 文件")?;
    if archive.len() > MAX_FILES {
        bail!("插件包里的文件太多了（最多 {MAX_FILES} 个）");
    }
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name().trim_end_matches('/').to_string();
        if name.is_empty() {
            continue;
        }
        check_package_path(&name).with_context(|| format!("插件包里有不合规的路径：{}", entry.name()))?;
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            bail!("插件包里不能有符号链接：{name}");
        }
        let out = dest.join(&name);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        total = total.saturating_add(entry.size());
        if total > MAX_UNPACKED_BYTES {
            bail!("插件包解开以后太大了（最多 {} MB）", MAX_UNPACKED_BYTES >> 20);
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::File::create(&out)?;
        // 按声明的大小限量读，防止压缩包谎报大小
        let copied = std::io::copy(&mut std::io::Read::take(&mut entry, MAX_UNPACKED_BYTES + 1), &mut f)?;
        if copied != entry.size() {
            bail!("插件包里的文件 {name} 大小对不上");
        }
    }
    Ok(())
}

#[cfg(not(feature = "host"))]
fn unzip_into(_file: &Path, _dest: &Path) -> Result<()> {
    bail!("这个版本不支持装插件")
}

/// 复制目录：跳过符号链接，限制文件数和总大小
fn copy_tree(src: &Path, dest: &Path) -> Result<()> {
    let mut stack = vec![PathBuf::new()];
    let (mut files, mut total) = (0usize, 0u64);
    while let Some(rel) = stack.pop() {
        let from = src.join(&rel);
        let entries = std::fs::read_dir(&from).with_context(|| format!("读不了目录 {}", from.display()))?;
        std::fs::create_dir_all(dest.join(&rel))?;
        for entry in entries.flatten() {
            let ty = entry.file_type()?;
            let child = rel.join(entry.file_name());
            if ty.is_symlink() {
                continue;
            } else if ty.is_dir() {
                stack.push(child);
            } else if ty.is_file() {
                files += 1;
                total = total.saturating_add(entry.metadata()?.len());
                if files > MAX_FILES || total > MAX_UNPACKED_BYTES {
                    bail!("插件目录太大了（最多 {MAX_FILES} 个文件、{} MB）", MAX_UNPACKED_BYTES >> 20);
                }
                std::fs::copy(entry.path(), dest.join(&child))?;
            }
        }
    }
    Ok(())
}

/// 怎么装
pub enum InstallSource<'a> {
    /// 插件包文件（zip）或插件目录：复制进来
    Path(&'a Path),
    /// 开发挂载这个目录
    Dev(&'a Path),
}

/// 装插件并登记到插件宿主（装好是停用的，要用户启用）。
/// 同一个标识以前装过时：权限没变多、来源（装进来还是开发挂载）也没变，就保留用户的开关和授权（正常升级）；
/// 否则当新插件看待——停用、清掉“看过权限说明”的确认和每台设备的授权，用户要重新确认
pub fn install(modules: &ModuleHost, store: &PluginStore, source: InstallSource<'_>) -> Result<ModuleView> {
    let before: BTreeMap<String, (Vec<super::Permission>, bool)> = store
        .list()
        .into_iter()
        .map(|p| (p.manifest.id.as_str().to_string(), (p.manifest.permissions, p.dev)))
        .collect();
    let dev = matches!(source, InstallSource::Dev(_));
    let manifest = match source {
        InstallSource::Path(p) if p.is_dir() => store.install_dir(p)?,
        InstallSource::Path(p) => store.install_package(p)?,
        InstallSource::Dev(p) => store.link_dev(p)?,
    };
    modules.register_module(manifest.descriptor());
    let keeps_consent = before.get(manifest.id.as_str()).is_some_and(|(old_perms, old_dev)| {
        *old_dev == dev && manifest.permissions.iter().all(|p| old_perms.contains(p))
    });
    if !keeps_consent {
        reset_consent(modules, &manifest.id)?;
    }
    modules.get_module(&manifest.id)
}

/// 停用，清掉“看过权限说明”的确认和每台设备的授权
fn reset_consent(modules: &ModuleHost, id: &ModuleId) -> Result<()> {
    modules.set_module_enabled_with_ack(id, false, Some(false))?;
    super::grants::revoke_all(modules, id)
}

/// 卸插件：先停用、撤销登记；purge 时连插件数据一起清。没装过报错
pub fn uninstall(modules: &ModuleHost, store: &PluginStore, id: &ModuleId, purge: bool) -> Result<()> {
    if purge && modules.is_registered(id) {
        modules.purge_module_data(id)?;
    } else if modules.is_registered(id) {
        // 留着数据，但确认和授权不留：重新装上要重新同意
        reset_consent(modules, id)?;
    }
    modules.unregister_module(id);
    if !store.uninstall(id)? {
        bail!("没有装这个插件：{id}");
    }
    Ok(())
}

/// 开机时把装着的插件都登记上
pub fn register_installed(modules: &ModuleHost, store: &PluginStore) {
    for plugin in store.list() {
        modules.register_module(plugin.manifest.descriptor());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("p2pcli-plugins-{tag}-{}-{}", std::process::id(), rand::random::<u32>()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const MANIFEST: &str = r#"{"id":"com.example.hello","name":"你好","version":"1.0.0","apiVersion":1,
        "permissions":["devices.read"],"ui":{"entry":"ui/index.html","mounts":["sidebar"]}}"#;

    fn write_plugin_dir(dir: &Path, manifest: &str) {
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::write(dir.join("plugin.json"), manifest).unwrap();
        std::fs::write(dir.join("ui/index.html"), "<!doctype html>").unwrap();
    }

    #[cfg(feature = "host")]
    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        use std::io::Write;
        let mut zw = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in files {
            zw.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(data).unwrap();
        }
        zw.finish().unwrap();
    }

    #[test]
    fn install_dir_list_asset_and_uninstall() {
        let data = temp_dir("dir");
        let src = data.join("src");
        write_plugin_dir(&src, MANIFEST);
        let store = PluginStore::open(&data);
        let m = store.install_dir(&src).unwrap();
        assert_eq!(m.id.as_str(), "com.example.hello");
        let list = store.list();
        assert_eq!(list.len(), 1);
        assert!(!list[0].dev);
        let id = m.id.clone();
        assert!(store.asset_path(&id, "ui/index.html").unwrap().ends_with("index.html"));
        assert!(store.asset_path(&id, "../plugins/com.example.hello/plugin.json").is_err());
        assert!(store.asset_path(&id, "ui/missing.html").is_err());
        std::fs::write(store.root().join("com.example.hello/ui/.hidden"), "x").unwrap();
        assert!(store.asset_path(&id, "ui/.hidden").is_err());
        assert!(store.uninstall(&id).unwrap());
        assert!(store.list().is_empty());
        assert!(!store.uninstall(&id).unwrap());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn missing_entry_file_is_rejected_and_nothing_is_left_behind() {
        let data = temp_dir("missing-entry");
        let src = data.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("plugin.json"), MANIFEST).unwrap();
        let store = PluginStore::open(&data);
        let err = store.install_dir(&src).unwrap_err();
        assert!(format!("{err:#}").contains("ui/index.html"), "{err:#}");
        let leftovers: Vec<_> = std::fs::read_dir(store.root()).unwrap().flatten().collect();
        assert!(leftovers.is_empty(), "staging dir should be cleaned up");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn dev_link_overrides_installed_copy_and_serves_only_dist() {
        let data = temp_dir("dev");
        let src = data.join("src");
        write_plugin_dir(&src, MANIFEST);
        let store = PluginStore::open(&data);
        store.install_dir(&src).unwrap();
        // 开发挂载：清单在项目根，界面要在 dist/ 下构建好
        assert!(store.link_dev(&src).is_err(), "no dist/ yet");
        std::fs::create_dir_all(src.join("dist/ui")).unwrap();
        std::fs::write(src.join("dist/ui/index.html"), "<!doctype html>").unwrap();
        std::fs::write(src.join(".env"), "SECRET=1").unwrap();
        store.link_dev(&src).unwrap();
        let list = store.list();
        assert_eq!(list.len(), 1);
        assert!(list[0].dev);
        let id = list[0].manifest.id.clone();
        assert!(store.asset_path(&id, "ui/index.html").unwrap().ends_with("dist/ui/index.html"));
        // 源码、清单和点开头的文件都不给
        assert!(store.asset_path(&id, "plugin.json").is_err());
        assert!(store.asset_path(&id, ".env").is_err());
        assert!(store.uninstall(&list[0].manifest.id).unwrap());
        assert!(store.list().is_empty(), "uninstall removes both the link and the copy");
        let _ = std::fs::remove_dir_all(&data);
    }

    #[cfg(feature = "host")]
    #[test]
    fn install_package_replaces_old_version_and_rejects_unsafe_zips() {
        let data = temp_dir("zip");
        let store = PluginStore::open(&data);
        let pkg = data.join("hello.p2pplugin");
        write_zip(&pkg, &[("plugin.json", MANIFEST.as_bytes()), ("ui/index.html", b"v1")]);
        store.install_package(&pkg).unwrap();
        let v2 = MANIFEST.replace("1.0.0", "1.1.0");
        write_zip(&pkg, &[("plugin.json", v2.as_bytes()), ("ui/index.html", b"v2")]);
        assert_eq!(store.install_package(&pkg).unwrap().version, "1.1.0");
        let id = ModuleId::new("com.example.hello").unwrap();
        assert_eq!(std::fs::read(store.asset_path(&id, "ui/index.html").unwrap()).unwrap(), b"v2");

        for bad in ["../escape.txt", "/abs.txt", "ui/../../x.txt"] {
            write_zip(&pkg, &[("plugin.json", MANIFEST.as_bytes()), ("ui/index.html", b"x"), (bad, b"x")]);
            assert!(store.install_package(&pkg).is_err(), "{bad} should be rejected");
        }
        // 坏包不影响已经装着的版本
        assert_eq!(std::fs::read(store.asset_path(&id, "ui/index.html").unwrap()).unwrap(), b"v2");
        std::fs::write(&pkg, b"not a zip").unwrap();
        assert!(store.install_package(&pkg).is_err());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[tokio::test]
    async fn install_registers_and_uninstall_unregisters() {
        let data = temp_dir("register");
        let src = data.join("src");
        write_plugin_dir(&src, MANIFEST);
        let store = PluginStore::open(&data);
        let modules = ModuleHost::open(&data);
        modules.start_enabled();
        let view = install(&modules, &store, InstallSource::Path(&src)).unwrap();
        assert!(!view.enabled);
        assert_eq!(view.descriptor.version.as_deref(), Some("1.0.0"));
        let id = view.descriptor.id.clone();

        // 重开：开机登记能找回来
        let modules2 = ModuleHost::open(&data);
        register_installed(&modules2, &store);
        assert!(modules2.is_registered(&id));

        // 同样的权限升级：保留开关和授权
        modules.set_module_enabled_with_ack(&id, true, Some(true)).unwrap();
        super::super::grants::grant(&modules, &id, &super::super::Permission::Exec, "dev1").unwrap();
        write_plugin_dir(&src, &MANIFEST.replace("1.0.0", "1.0.1"));
        let view = install(&modules, &store, InstallSource::Path(&src)).unwrap();
        assert!(view.enabled && view.risk_acknowledged);
        assert!(super::super::grants::is_granted(&modules, &id, &super::super::Permission::Exec, "dev1"));
        // 权限变多：当新插件看待，停用、清确认、清授权
        write_plugin_dir(&src, &MANIFEST.replace(r#"["devices.read"]"#, r#"["devices.read","fs.read"]"#));
        let view = install(&modules, &store, InstallSource::Path(&src)).unwrap();
        assert!(!view.enabled && !view.risk_acknowledged);
        assert!(!super::super::grants::is_granted(&modules, &id, &super::super::Permission::Exec, "dev1"));

        uninstall(&modules, &store, &id, true).unwrap();
        assert!(!modules.is_registered(&id));
        assert!(store.list().is_empty());
        assert!(uninstall(&modules, &store, &id, false).is_err());
        modules.shutdown().await;
        let _ = std::fs::remove_dir_all(&data);
    }
}
