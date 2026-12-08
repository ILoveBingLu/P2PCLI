//! 给本机的命令行 AI 装“怎么用 p2pcli”的使用说明（Agent Skills 格式的 SKILL.md）。
//! 供桌面端（`app/src-tauri/src/ai_hint.rs`）与纯命令行 `p2pcli skill` 共用，
//! 保持单一真源 `app/src-tauri/src/p2pcli-skill.md`。

use std::path::{Path, PathBuf};

use serde::Serialize;
use tracing::{info, warn};

pub const SKILL: &str = include_str!("../../../app/src-tauri/src/p2pcli-skill.md");
/// 技能目录名，也是 SKILL.md 里的 name
pub const NAME: &str = "p2pcli";
/// 写在文件里的标记：带它的是软件装的，可以覆盖和删除；没有的是别人的，不动
pub const MARK: &str = "managed-by: p2pcli";

/// 一个要写的技能目录，以及读它的有哪些 AI
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub ais: Vec<&'static str>,
    pub skills_dir: PathBuf,
}

impl Target {
    pub fn file(&self) -> PathBuf {
        self.skills_dir.join(NAME).join("SKILL.md")
    }
}

/// 这个目标里使用说明文件的完整路径
pub fn file_of(target: &Target) -> PathBuf {
    target.file()
}

/// 一个目标现在的情况
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// 还没装
    Missing,
    /// 已装，是最新的
    Current,
    /// 软件以前装的，内容不是最新的
    Outdated,
    /// 那里已有同名的、不是软件装的技能
    Foreign,
}

/// 界面与命令行列出的一行：给哪些 AI 用、装在哪、现在什么情况
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Row {
    pub ais: Vec<String>,
    /// SKILL.md 的完整路径，用来指定要操作哪一行
    pub path: String,
    pub state: State,
}

/// 返回内嵌的规范 `p2pcli` SKILL.md 正文
pub fn skill_markdown() -> &'static str {
    SKILL
}

/// 本机有哪些 AI，各自该往哪个目录放。按官方文档里的用户级技能目录：
/// Claude Code 读 ~/.claude/skills（CLAUDE_CONFIG_DIR 可以换）；Codex、Gemini CLI、Cursor、OpenCode、
/// Copilot CLI、Kimi CLI 都读通用的 ~/.agents/skills；Antigravity CLI 读 ~/.gemini/antigravity-cli/skills；
/// Qwen Code 读 ~/.qwen/skills；CodeBuddy 读 ~/.codebuddy/skills。
/// 以 AI 自己的配置目录在不在来判断装没装它。
pub fn targets(home: &Path, claude_dir: Option<&Path>) -> Vec<Target> {
    let mut out = Vec::new();
    let claude = claude_dir.map_or_else(|| home.join(".claude"), Path::to_path_buf);
    if claude.is_dir() {
        out.push(Target { ais: vec!["Claude Code"], skills_dir: claude.join("skills") });
    }
    const GENERIC: [(&str, &str); 6] = [
        ("Codex", ".codex"),
        ("Gemini CLI", ".gemini"),
        ("Cursor", ".cursor"),
        ("OpenCode", ".config/opencode"),
        ("Copilot CLI", ".copilot"),
        ("Kimi CLI", ".kimi"),
    ];
    let ais: Vec<&'static str> = GENERIC.iter().filter(|(_, dir)| home.join(dir).is_dir()).map(|(ai, _)| *ai).collect();
    if !ais.is_empty() {
        out.push(Target { ais, skills_dir: home.join(".agents").join("skills") });
    }
    // Antigravity CLI 的配置在 ~/.gemini/antigravity-cli，用户级技能读它下面的 skills
    let antigravity = home.join(".gemini").join("antigravity-cli");
    if antigravity.is_dir() {
        out.push(Target { ais: vec!["Antigravity CLI"], skills_dir: antigravity.join("skills") });
    }
    for (ai, dir) in [("Qwen Code", ".qwen"), ("CodeBuddy", ".codebuddy")] {
        if home.join(dir).is_dir() {
            out.push(Target { ais: vec![ai], skills_dir: home.join(dir).join("skills") });
        }
    }
    out
}

/// 本机真实的目标：用户目录和 CLAUDE_CONFIG_DIR
pub fn local_targets() -> Vec<Target> {
    let Some(home) = std::env::home_dir() else { return Vec::new() };
    let claude = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    targets(&home, claude.as_deref())
}

pub fn state(target: &Target) -> State {
    match std::fs::read_to_string(target.file()) {
        Ok(existing) if existing == SKILL => State::Current,
        Ok(existing) if existing.contains(MARK) => State::Outdated,
        Ok(_) => State::Foreign,
        Err(_) => State::Missing,
    }
}

pub fn rows(targets: &[Target]) -> Vec<Row> {
    targets
        .iter()
        .map(|t| Row { ais: t.ais.iter().map(|s| s.to_string()).collect(), path: t.file().display().to_string(), state: state(t) })
        .collect()
}

/// 装或更新一个目标。那里有别人放的同名技能时不覆盖，报错
pub fn install_target(target: &Target) -> Result<(), String> {
    let file = target.file();
    if state(target) == State::Foreign {
        return Err(format!("{} 已经有一个同名技能，不是 P2PCLI 装的，没有覆盖", file.display()));
    }
    if state(target) == State::Current {
        return Ok(());
    }
    let write = || -> std::io::Result<()> {
        let dir = file.parent().expect("技能文件一定有目录");
        std::fs::create_dir_all(dir)?;
        // 先写临时文件再改名，AI 正好在读的时候不会读到半截
        let tmp = dir.join(".SKILL.md.tmp");
        std::fs::write(&tmp, SKILL)?;
        std::fs::rename(&tmp, &file)
    };
    write().map_err(|e| format!("写 {} 失败：{e}", file.display()))
}

/// 删一个目标里软件装的使用说明；不是软件装的不动，报错
pub fn remove_target(target: &Target) -> Result<(), String> {
    let file = target.file();
    match state(target) {
        State::Missing => Ok(()),
        State::Foreign => Err(format!("{} 不是 P2PCLI 装的，没有删", file.display())),
        State::Current | State::Outdated => {
            std::fs::remove_file(&file).map_err(|e| format!("删 {} 失败：{e}", file.display()))?;
            // 目录是空的才删，里面有别的文件就留着
            let _ = std::fs::remove_dir(file.parent().expect("技能文件一定有目录"));
            Ok(())
        }
    }
}

/// 全部装或更新；有别人放的同名技能的跳过，不算错。返回失败的原因
pub fn install(targets: &[Target]) -> Vec<String> {
    let mut errors = Vec::new();
    for t in targets {
        match state(t) {
            State::Foreign => info!(path = %t.file().display(), "那里已有同名技能，不是 P2PCLI 装的，不动它"),
            _ => {
                if let Err(e) = install_target(t) {
                    warn!("给 AI 装使用说明失败：{e}");
                    errors.push(e);
                }
            }
        }
    }
    errors
}

/// 全部删掉软件装的；别人的同名技能不动，不算错。返回失败的原因
pub fn remove(targets: &[Target]) -> Vec<String> {
    let mut errors = Vec::new();
    for t in targets {
        if state(t) != State::Foreign
            && let Err(e) = remove_target(t)
        {
            warn!("删除 AI 使用说明失败：{e}");
            errors.push(e);
        }
    }
    errors
}
