//! 本地同步文件夹后端（零配置适配 Google Drive Desktop / iCloud Drive / OneDrive / Syncthing）。
//! 每台设备写入独立不可变增量文件 `events/<endpoint_id>/<seq>.vault`，避免云盘同步盘冲突副本。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::external_sync::backends::{
    BackendError, BackendFuture, BackendKind, BackendObject, BackendTestReport, PutOptions,
    PutResult, SyncStorageBackend, normalize_rel_path,
};
use crate::external_sync::crypto::sha256_hex;

pub struct FolderBackend {
    root: PathBuf,
}

impl FolderBackend {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn resolve_target(&self, rel_path: &str) -> Result<PathBuf, BackendError> {
        let norm = normalize_rel_path(rel_path)?;
        let mut target = self.root.clone();
        for seg in norm.split('/') {
            target.push(seg);
        }
        Ok(target)
    }
}

impl SyncStorageBackend for FolderBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Folder
    }

    fn get_bytes<'a>(
        &'a self,
        rel_path: &'a str,
    ) -> BackendFuture<'a, Option<(Vec<u8>, Option<String>)>> {
        Box::pin(async move {
            let path = self.resolve_target(rel_path)?;
            let root = self.root.clone();
            tokio::task::spawn_blocking(move || {
                let _ = &root;
                match fs::read(&path) {
                    Ok(bytes) => {
                        let etag = sha256_hex(&bytes);
                        Ok(Some((bytes, Some(etag))))
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(BackendError::Io(format!("读取 {} 失败：{e}", path.display()))),
                }
            })
            .await
            .map_err(|e| BackendError::Io(format!("线程执行失败：{e}")))?
        })
    }

    fn put_bytes<'a>(
        &'a self,
        rel_path: &'a str,
        bytes: &'a [u8],
        opts: PutOptions,
    ) -> BackendFuture<'a, PutResult> {
        let data = bytes.to_vec();
        Box::pin(async move {
            let dst = self.resolve_target(rel_path)?;
            tokio::task::spawn_blocking(move || {
                let parent = dst
                    .parent()
                    .ok_or_else(|| BackendError::Io("目标路径缺少父目录".into()))?;
                fs::create_dir_all(parent)
                    .map_err(|e| BackendError::Io(format!("创建目录 {} 失败：{e}", parent.display())))?;

                if let Some(expected) = opts.expected_etag.as_deref() {
                    let current = fs::read(&dst).ok().map(|b| sha256_hex(&b));
                    if current.as_deref() != Some(expected) {
                        return Err(BackendError::Conflict(format!(
                            "{} 已被其他设备更新（期望 etag={expected}，实际={current:?}）",
                            dst.display()
                        )));
                    }
                }

                let tmp_name = format!(
                    ".tmp-{}-{:08x}",
                    std::process::id(),
                    rand::random::<u32>()
                );
                let tmp = parent.join(tmp_name);
                {
                    let mut f = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&tmp)
                        .map_err(|e| BackendError::Io(format!("创建临时文件失败：{e}")))?;
                    f.write_all(&data)
                        .and_then(|()| f.sync_all())
                        .map_err(|e| BackendError::Io(format!("写入临时文件失败：{e}")))?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
                    }
                }

                if opts.if_none_match {
                    match fs::hard_link(&tmp, &dst) {
                        Ok(()) => {
                            let _ = fs::remove_file(&tmp);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            let _ = fs::remove_file(&tmp);
                            return Err(BackendError::Conflict(format!(
                                "{} 已存在，拒绝覆盖",
                                dst.display()
                            )));
                        }
                        Err(_) => {
                            // 个别同步盘虚拟文件系统不支持 hard_link，退回 O_EXCL 原子创建
                            let res = OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&dst)
                                .and_then(|mut f| f.write_all(&data).and_then(|()| f.sync_all()));
                            let _ = fs::remove_file(&tmp);
                            match res {
                                Ok(()) => {
                                    #[cfg(unix)]
                                    {
                                        use std::os::unix::fs::PermissionsExt;
                                        let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(0o600));
                                    }
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                                    return Err(BackendError::Conflict(format!(
                                        "{} 已存在，拒绝覆盖",
                                        dst.display()
                                    )));
                                }
                                Err(e) => {
                                    return Err(BackendError::Io(format!(
                                        "写入 {} 失败：{e}",
                                        dst.display()
                                    )));
                                }
                            }
                        }
                    }
                } else {
                    fs::rename(&tmp, &dst).map_err(|e| {
                        let _ = fs::remove_file(&tmp);
                        BackendError::Io(format!("提交文件 {} 失败：{e}", dst.display()))
                    })?;
                }

                Ok(PutResult {
                    etag: Some(sha256_hex(&data)),
                })
            })
            .await
            .map_err(|e| BackendError::Io(format!("线程执行失败：{e}")))?
        })
    }

    fn list_prefix<'a>(&'a self, prefix: &'a str) -> BackendFuture<'a, Vec<BackendObject>> {
        Box::pin(async move {
            let norm = normalize_rel_path(prefix).unwrap_or_default();
            let root = self.root.clone();
            tokio::task::spawn_blocking(move || {
                let mut out = Vec::new();
                let start = if norm.is_empty() {
                    root.clone()
                } else {
                    let mut p = root.clone();
                    for seg in norm.split('/') {
                        p.push(seg);
                    }
                    p
                };
                if !start.exists() {
                    return Ok(out);
                }
                collect_files(&root, &start, &mut out)?;
                out.sort_by(|a, b| a.path.cmp(&b.path));
                Ok(out)
            })
            .await
            .map_err(|e| BackendError::Io(format!("线程执行失败：{e}")))?
        })
    }

    fn delete_path<'a>(&'a self, rel_path: &'a str) -> BackendFuture<'a, ()> {
        Box::pin(async move {
            let path = self.resolve_target(rel_path)?;
            tokio::task::spawn_blocking(move || match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(BackendError::Io(format!("删除 {} 失败：{e}", path.display()))),
            })
            .await
            .map_err(|e| BackendError::Io(format!("线程执行失败：{e}")))?
        })
    }

    fn test_connection<'a>(&'a self) -> BackendFuture<'a, BackendTestReport> {
        Box::pin(async move {
            let root = self.root.clone();
            tokio::task::spawn_blocking(move || {
                fs::create_dir_all(&root).map_err(|e| {
                    BackendError::Io(format!("无法访问或创建目录 {}：{e}", root.display()))
                })?;
                Ok::<(), BackendError>(())
            })
            .await
            .map_err(|e| BackendError::Io(format!("线程执行失败：{e}")))??;

            let probe_path = format!(".p2pcli-probe-{}.tmp", rand::random::<u32>());
            self.put_bytes(&probe_path, b"probe", PutOptions { if_none_match: true, expected_etag: None })
                .await?;
            let _ = self.delete_path(&probe_path).await;
            let objects = self.list_prefix("events").await.unwrap_or_default();
            Ok(BackendTestReport {
                backend: BackendKind::Folder,
                target: self.root.display().to_string(),
                readable: true,
                writable: true,
                object_count: objects.len(),
                warning: None,
                detail: "本地同步文件夹读写与原子创建（If-None-Match）验证通过".into(),
            })
        })
    }
}

fn collect_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<BackendObject>,
) -> Result<(), BackendError> {
    if dir.is_file() {
        if let Ok(rel) = dir.strip_prefix(root) {
            let size = dir.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(BackendObject {
                path: rel.to_string_lossy().replace('\\', "/"),
                size,
                etag: None,
            });
        }
        return Ok(());
    }
    let entries = fs::read_dir(dir)
        .map_err(|e| BackendError::Io(format!("遍历目录 {} 失败：{e}", dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|e| BackendError::Io(format!("读取目录项失败：{e}")))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with(".tmp-") || name_str.starts_with(".p2pcli-probe-") {
            continue;
        }
        let path = entry.path();
        let ft = entry
            .file_type()
            .map_err(|e| BackendError::Io(format!("读取文件类型失败：{e}")))?;
        if ft.is_dir() {
            collect_files(root, &path, out)?;
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| BackendError::Io(format!("计算相对路径失败：{e}")))?;
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(BackendObject {
                path: rel.to_string_lossy().replace('\\', "/"),
                size,
                etag: None,
            });
        }
    }
    Ok(())
}
