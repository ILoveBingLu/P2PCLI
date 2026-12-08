//! 给本机的命令行 AI 装“怎么用 p2pcli”的使用说明（Agent Skills 格式的 SKILL.md）。
//! 逻辑已下沉至 `p2pcli_core::skill`，此处保留桌面端启动自动安装与向后兼容导出。

#[cfg(desktop)]
use tracing::info;

#[cfg(any(desktop, test))]
pub use p2pcli_core::skill::State;

pub use p2pcli_core::skill::{
    Row, Target, file_of, install, install_target, local_targets, remove, remove_target, rows,
};

/// 软件启动时调用：自动安装开着就装或更新。开发版不去动开发者自己的 AI 配置，和命令行工具的自动安装一样
#[cfg(desktop)]
pub fn auto_install(enabled: bool) {
    if cfg!(debug_assertions) || !enabled {
        return;
    }
    let targets = local_targets();
    install(&targets);
    let ready = rows(&targets).iter().filter(|r| r.state == State::Current).count();
    if ready > 0 {
        info!(ready, "本机的 AI 已经有 p2pcli 使用说明");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use p2pcli_core::skill::{MARK, NAME, SKILL, state, targets};
    use std::path::PathBuf;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("p2pcli-hint-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn states(targets: &[Target]) -> Vec<State> {
        rows(targets).iter().map(|r| r.state).collect()
    }

    #[test]
    fn skill_file_is_valid_for_the_agent_skills_format() {
        let front = SKILL.strip_prefix("---\n").unwrap().split("\n---\n").next().unwrap();
        let field = |key: &str| front.lines().find_map(|l| l.strip_prefix(&format!("{key}: "))).unwrap();
        assert_eq!(field("name"), NAME);
        let description = field("description");
        // 规范：描述 1 到 1024 个字符
        assert!((1..=1024).contains(&description.chars().count()), "描述 {} 个字符", description.chars().count());
        assert!(front.contains(MARK));
        // 文档里写的每条命令和选项，命令行里都得真有
        for needle in ["p2pcli devices", "p2pcli exec", "--cwd", "--timeout", "p2pcli pull", "p2pcli send", "--to", "p2pcli inbox", "--json",
            "p2pcli cat", "p2pcli edit", "--old", "--new", "--all", "p2pcli write", "p2pcli ls", "p2pcli find", "p2pcli grep", "p2pcli mkdir", "p2pcli mv", "p2pcli rm", "--offset", "--limit"] {
            assert!(SKILL.contains(needle), "缺 {needle}");
        }
    }

    #[test]
    fn only_existing_ai_dirs_get_targets() {
        let home = temp("targets");
        assert!(targets(&home, None).is_empty(), "什么 AI 都没装就什么都不写");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::create_dir_all(home.join(".gemini")).unwrap();
        std::fs::create_dir_all(home.join(".qwen")).unwrap();
        let t = targets(&home, None);
        assert_eq!(t.len(), 3);
        assert_eq!(t[0], Target { ais: vec!["Claude Code"], skills_dir: home.join(".claude/skills") });
        assert_eq!(t[1], Target { ais: vec!["Codex", "Gemini CLI"], skills_dir: home.join(".agents/skills") });
        assert_eq!(t[2], Target { ais: vec!["Qwen Code"], skills_dir: home.join(".qwen/skills") });
        // 没装的 AI 的目录不会被建出来
        assert!(install(&t).is_empty());
        // 装了 Antigravity CLI：另外放进它自己的技能目录
        std::fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
        let t2 = targets(&home, None);
        assert_eq!(t2.len(), 4);
        assert_eq!(t2[2], Target { ais: vec!["Antigravity CLI"], skills_dir: home.join(".gemini/antigravity-cli/skills") });
        std::fs::remove_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
        assert!(!home.join(".cursor").exists() && !home.join(".codebuddy").exists() && !home.join(".config").exists());
        // CLAUDE_CONFIG_DIR 换了位置就跟着换
        let other = home.join("my-claude");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(targets(&home, Some(&other))[0].skills_dir, other.join("skills"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn rows_report_each_target_state() {
        let home = temp("rows");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        let t = targets(&home, None);
        assert_eq!(states(&t), [State::Missing, State::Missing]);

        install_target(&t[0]).unwrap();
        assert_eq!(states(&t), [State::Current, State::Missing]);
        let row = &rows(&t)[0];
        assert_eq!(row.ais, ["Claude Code"]);
        // 一级一级拼：Windows 上写成 ".claude/skills/..." 会显示成混着 / 和 \ 的路径
        assert_eq!(row.path, home.join(".claude").join("skills").join("p2pcli").join("SKILL.md").display().to_string());

        // 软件以前装的旧版本
        std::fs::write(t[0].file(), format!("---\nname: p2pcli\nmetadata:\n  {MARK}\n---\n旧版本")).unwrap();
        assert_eq!(state(&t[0]), State::Outdated);
        install_target(&t[0]).unwrap();
        assert_eq!(std::fs::read_to_string(t[0].file()).unwrap(), SKILL);
        assert!(!t[0].file().parent().unwrap().join(".SKILL.md.tmp").exists(), "临时文件要清掉");

        // 别人的同名技能
        std::fs::create_dir_all(t[1].file().parent().unwrap()).unwrap();
        std::fs::write(t[1].file(), "---\nname: p2pcli\ndescription: 用户自己写的\n---\n").unwrap();
        assert_eq!(state(&t[1]), State::Foreign);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn foreign_skills_are_never_overwritten_or_deleted() {
        let home = temp("foreign");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        let t = targets(&home, None);
        install_target(&t[0]).unwrap();
        let mine = "---\nname: p2pcli\ndescription: 用户自己写的\n---\n";
        std::fs::create_dir_all(t[1].file().parent().unwrap()).unwrap();
        std::fs::write(t[1].file(), mine).unwrap();

        // 单个操作：报错，文件原样
        assert!(install_target(&t[1]).unwrap_err().contains("没有覆盖"));
        assert!(remove_target(&t[1]).unwrap_err().contains("没有删"));
        assert_eq!(std::fs::read_to_string(t[1].file()).unwrap(), mine);

        // 全部操作：别人的跳过，不算错，软件装的照常处理
        assert!(install(&t).is_empty());
        assert!(remove(&t).is_empty());
        assert_eq!(std::fs::read_to_string(t[1].file()).unwrap(), mine);
        assert_eq!(state(&t[0]), State::Missing);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn remove_cleans_empty_dir_but_keeps_other_files() {
        let home = temp("remove");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        let t = targets(&home, None);
        install(&t);
        assert_eq!(states(&t), [State::Current, State::Current]);

        std::fs::write(t[1].file().parent().unwrap().join("notes.txt"), "别的文件").unwrap();
        remove_target(&t[0]).unwrap();
        assert!(!home.join(".claude/skills/p2pcli").exists());
        assert!(home.join(".claude").exists(), "AI 自己的配置目录不能动");
        remove_target(&t[1]).unwrap();
        assert!(!t[1].file().exists());
        assert!(t[1].file().parent().unwrap().join("notes.txt").exists(), "目录里有别的文件就不删目录");
        // 没装的再删也不报错
        remove_target(&t[0]).unwrap();
        let _ = std::fs::remove_dir_all(home);
    }
}
