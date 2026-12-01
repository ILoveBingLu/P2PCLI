//! 远程画面拖放文件时的智能落点解析（焦点文件管理器目录 → 桌面 → 收件夹回退）
//! 以及对写入远程剪贴板文件路径列表的合法性校验。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropTargetSource {
    Explorer,
    Desktop,
    Inbox,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDropTarget {
    pub dir: PathBuf,
    pub source: DropTargetSource,
}

/// 按优先级选择落点目录：当前焦点文件管理器目录 → 系统桌面 → 收件夹
pub fn resolve_with(
    explorer_dir: Option<PathBuf>,
    desktop_dir: Option<PathBuf>,
    inbox_dir: PathBuf,
) -> ResolvedDropTarget {
    if let Some(dir) = explorer_dir.filter(|p| p.is_dir()) {
        return ResolvedDropTarget {
            dir,
            source: DropTargetSource::Explorer,
        };
    }
    if let Some(dir) = desktop_dir.filter(|p| p.is_dir()) {
        return ResolvedDropTarget {
            dir,
            source: DropTargetSource::Desktop,
        };
    }
    ResolvedDropTarget {
        dir: inbox_dir,
        source: DropTargetSource::Inbox,
    }
}

/// 校验并过滤要填入远程剪贴板的本机路径（仅保留实际存在的路径，防止越界或异常超长列表）
pub fn validate_clipboard_paths(paths: &[String]) -> Vec<PathBuf> {
    paths
        .iter()
        .take(200)
        .map(|s| crate::files::resolve_path(s))
        .filter(|p| p.exists())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_explorer_then_desktop_then_inbox() {
        let root = std::env::temp_dir().join(format!("p2pcli-drop-target-{:x}", rand::random::<u64>()));
        let explorer = root.join("explorer");
        let desktop = root.join("desktop");
        let inbox = root.join("inbox");
        std::fs::create_dir_all(&explorer).unwrap();
        std::fs::create_dir_all(&desktop).unwrap();
        std::fs::create_dir_all(&inbox).unwrap();

        let r1 = resolve_with(Some(explorer.clone()), Some(desktop.clone()), inbox.clone());
        assert_eq!(r1.source, DropTargetSource::Explorer);
        assert_eq!(r1.dir, explorer);

        // 焦点目录不存在时自动回退到桌面
        let r2 = resolve_with(Some(root.join("missing")), Some(desktop.clone()), inbox.clone());
        assert_eq!(r2.source, DropTargetSource::Desktop);
        assert_eq!(r2.dir, desktop);

        // 桌面也不存在时安全回退到收件夹
        let r3 = resolve_with(None, Some(root.join("missing-desktop")), inbox.clone());
        assert_eq!(r3.source, DropTargetSource::Inbox);
        assert_eq!(r3.dir, inbox);

        let f = root.join("saved.txt");
        std::fs::write(&f, b"hi").unwrap();
        let valid = validate_clipboard_paths(&[
            f.display().to_string(),
            root.join("nope.txt").display().to_string(),
        ]);
        assert_eq!(valid, vec![f]);

        let _ = std::fs::remove_dir_all(&root);
    }
}
