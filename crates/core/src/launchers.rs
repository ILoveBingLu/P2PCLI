//! AI 启动器：在被连接的电脑上查找命令，不启动 AI 来探测版本。
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
#[cfg(feature = "host")]
use anyhow::Context;
#[cfg(feature = "host")]
use std::time::Duration;
#[cfg(feature = "host")]
use tokio::process::Command;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstalledAgent {
    pub kind: String,
    pub name: String,
    pub command: String,
}

/// 校验本机设置里的启动命令。命令只保存在被控端，不接受连接方远程上传。
pub fn normalize_commands(commands: BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    let mut clean = BTreeMap::new();
    for (kind, command) in commands {
        if !crate::agents::launcher_candidates().iter().any(|(candidate, _, _)| *candidate == kind.as_str()) {
            bail!("不支持的 AI 类型：{kind}");
        }
        let command = command.trim();
        if command.is_empty() { continue; }
        if command.len() > 2048 { bail!("{kind} 的启动命令太长，最多 2048 字节"); }
        if command.chars().any(char::is_control) { bail!("{kind} 的启动命令不能包含换行或控制字符"); }
        clean.insert(kind, command.to_string());
    }
    Ok(clean)
}

/// 检测到的 AI 的默认启动命令。Claude Code 默认不用全屏界面：远程用时全屏界面里每滚一下都要发到这台电脑、
/// 等 Claude Code 重画整屏再传回去，隔着网络一格一顿；普通显示方式的对话直接进终端历史，连接方在本机滚，跟手。
/// 环境变量的写法跟着这台电脑的 shell 走（Windows 的会话是 PowerShell）。想要全屏界面的，在设置里改启动命令就行。
/// Antigravity CLI 默认带上 --dangerously-skip-permissions，什么都不问；想要它问的，在设置里把启动命令改成 agy
pub fn default_command(kind: &str, command: &str) -> String {
    if kind == "antigravity" {
        return format!("{command} --dangerously-skip-permissions");
    }
    if kind != "claude" {
        return command.to_string();
    }
    if cfg!(windows) {
        format!("$env:CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1; {command}")
    } else {
        format!("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1 {command}")
    }
}

/// 本机自定义命令优先；空着用自动检测到的命令。Claude 已经写了权限参数时不重复追加。
pub fn launch_command(agent: &InstalledAgent, commands: &BTreeMap<String, String>, allow_bypass: bool) -> Result<String> {
    if allow_bypass && agent.kind != "claude" { bail!("该启动选项仅适用于 Claude Code"); }
    let base = commands.get(&agent.kind).map(String::as_str).filter(|s| !s.trim().is_empty()).unwrap_or(&agent.command).trim();
    if base.is_empty() || base.len() > 2048 || base.chars().any(char::is_control) {
        bail!("启动命令为空、过长或包含控制字符");
    }
    let has_permission_flag = base.split_whitespace().any(|arg| matches!(arg, "--dangerously-skip-permissions" | "--allow-dangerously-skip-permissions"));
    Ok(if allow_bypass && !has_permission_flag {
        format!("{base} --allow-dangerously-skip-permissions")
    } else {
        base.to_string()
    })
}

/// 补齐本机已在设置里显式配置启动命令、但自动扫描未覆盖到的 AI（绝不把自定义命令本身暴露给远端）。
pub fn merge_configured_agents(
    detected: Vec<InstalledAgent>,
    commands: &BTreeMap<String, String>,
) -> Vec<InstalledAgent> {
    let mut by_kind: BTreeMap<String, InstalledAgent> = detected
        .into_iter()
        .map(|agent| (agent.kind.clone(), agent))
        .collect();
    let mut out = Vec::new();
    for (kind, name, default_cmds) in crate::agents::launcher_candidates() {
        if let Some(agent) = by_kind.remove(kind) {
            out.push(agent);
        } else if commands.get(kind).is_some_and(|c| !c.trim().is_empty()) {
            out.push(InstalledAgent {
                kind: kind.into(),
                name: name.into(),
                command: default_command(kind, default_cmds.first().copied().unwrap_or(kind)),
            });
        }
    }
    out
}

pub fn is_shell(command: &str) -> bool {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command).trim_start_matches('-').to_ascii_lowercase();
    matches!(
        name.trim_end_matches(".exe"),
        "sh" | "bash" | "zsh" | "fish" | "dash" | "ash" | "ksh" | "csh" | "tcsh" | "nu" | "pwsh" | "powershell" | "cmd"
    )
}

fn strip_env_prefixes(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        let Some(rest) = s.strip_prefix('(') else { return s };
        let Some(end) = rest.find(')') else { return s };
        let inner = &rest[..end];
        if inner.is_empty() || inner.contains('(') || inner.chars().any(char::is_whitespace) {
            return s;
        }
        let after = &rest[end + 1..];
        if !after.is_empty() && !after.starts_with(char::is_whitespace) {
            return s;
        }
        s = after.trim_start();
    }
}

fn has_windows_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.first().is_some_and(u8::is_ascii_alphabetic)
        && b.get(1) == Some(&b':')
        && matches!(b.get(2), Some(b'\\') | Some(b'/'))
}

fn is_shell_version_prompt(core: &str) -> bool {
    let Some((shell, ver)) = core.split_once('-') else {
        return false;
    };
    let shell = shell.to_ascii_lowercase();
    if !matches!(
        shell.as_str(),
        "sh" | "bash" | "zsh" | "dash" | "ash" | "ksh" | "fish" | "csh" | "tcsh" | "pwsh"
    ) {
        return false;
    }
    !ver.is_empty()
        && ver
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn char_display_width(c: char, used: usize) -> usize {
    let cp = c as u32;
    if c == '\t' {
        return 8 - (used % 8);
    }
    if cp < 0x20 || (0x7f..=0x9f).contains(&cp) {
        return 0;
    }
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    ) {
        return 0;
    }
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FBFF
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    ) {
        return 2;
    }
    1
}

/// 按终端显示列（兼容 CJK/Emoji 宽字符）将一行拆分为光标左侧与右侧。
pub fn split_at_display_col(line: &str, col: usize) -> (&str, &str) {
    let mut used = 0usize;
    let mut split_byte = line.len();
    for (idx, ch) in line.char_indices() {
        let w = char_display_width(ch, used);
        if used + w > col && (w > 0 || used >= col) {
            split_byte = idx;
            break;
        }
        used += w;
    }
    line.split_at(split_byte)
}

/// 与客户端 `isRightPromptOnly` 一致：允许空白或相距 >= 4 空格的右对齐提示符（RPROMPT）。
pub fn is_right_prompt_only(after: &str) -> bool {
    after.trim().is_empty() || (after.starts_with("    ") && !after.trim().is_empty())
}

/// 结合光标列号判断当前行是否为空 Shell 提示符（支持宽字符路径与右侧 RPROMPT）。
pub fn empty_prompt_at_cursor(line: &str, cursor_x: usize) -> bool {
    let (before, after) = split_at_display_col(line, cursor_x);
    is_right_prompt_only(after) && empty_prompt(before)
}

/// 保守识别空提示符：不能把续行提示符或已输入命令当成空行。
pub fn empty_prompt(line: &str) -> bool {
    let line = line.trim();
    let Some(mark) = line.chars().last() else { return false };
    if !"$#%❯➜>".contains(mark) { return false; }
    let prefix = line[..line.len() - mark.len_utf8()].trim();
    if prefix.chars().any(|c| "$#%❯➜>".contains(c)) { return false; }
    let core = strip_env_prefixes(prefix).trim();
    if mark == '>' {
        return core.starts_with("PS ") || core.contains('@') || has_windows_drive_prefix(core);
    }
    core.is_empty()
        || core.contains('@')
        || (core.starts_with('[') && core.ends_with(']'))
        || core.starts_with('/')
        || core.starts_with('~')
        || has_windows_drive_prefix(core)
        || is_shell_version_prompt(core)
        || ((mark == '❯' || mark == '➜')
            && core.chars().count() <= 120
            && !core.chars().any(|c| "?!,;\"'=|&".contains(c)))
}

/// 手机端（关掉 host）上没有命令行 AI 可开，也不起子进程去找
#[cfg(not(feature = "host"))]
pub async fn scan() -> Result<Vec<InstalledAgent>> {
    Ok(Vec::new())
}

#[cfg(feature = "host")]
pub async fn scan() -> Result<Vec<InstalledAgent>> {
    let candidates = crate::agents::launcher_candidates();
    let names: Vec<_> = candidates.iter().flat_map(|(_, _, names)| names.iter().copied()).collect();
    #[cfg(windows)]
    let mut cmd = {
        let (_, shell) = crate::pty::shell_command();
        let mut cmd = Command::new(format!("{shell}.exe"));
        // 加载用户 profile，覆盖 npm/pnpm 等在 profile 里扩展的 PATH。
        let script = names.iter().map(|name| format!(
            "if (Get-Command '{name}' -CommandType Application,ExternalScript -ErrorAction SilentlyContinue) {{ Write-Output '__P2PCLI_AI__{name}' }}"
        )).collect::<Vec<_>>().join("; ") + "; exit 0";
        cmd.args(["-NoLogo", "-NonInteractive", "-Command", &script]);
        cmd.creation_flags(0x08000000);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let shell = portable_pty::CommandBuilder::new_default_prog().get_shell().to_string();
        let mut cmd = Command::new(shell);
        let script = names.iter().map(|name| format!(
            "command -v {name} >/dev/null 2>&1 && printf '__P2PCLI_AI__{name}\\n'"
        )).collect::<Vec<_>>().join("; ") + "; true";
        cmd.args(["-lic", &script]);
        cmd
    };
    if let Some(home) = std::env::home_dir() { cmd.current_dir(home); }
    cmd.kill_on_drop(true).stdin(std::process::Stdio::null());
    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output()).await
        .context("检测 AI 超时，请检查被连接电脑的 Shell 配置")??;
    if !out.status.success() { bail!("被连接电脑的 Shell 无法完成 AI 检测"); }
    let found: std::collections::HashSet<_> = String::from_utf8_lossy(&out.stdout).lines()
        .filter_map(|line| line.trim().strip_prefix("__P2PCLI_AI__").map(str::to_string)).collect();
    Ok(candidates.into_iter().filter_map(|(kind, name, commands)| {
        let command = commands.iter().find(|command| found.contains(**command))?;
        Some(InstalledAgent { kind: kind.into(), name: name.into(), command: default_command(kind, command) })
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent() -> InstalledAgent {
        InstalledAgent { kind: "claude".into(), name: "Claude Code".into(), command: "claude".into() }
    }

    #[test]
    fn custom_launch_commands_are_local_and_preserve_permission_flags() {
        let defaults = BTreeMap::new();
        assert_eq!(launch_command(&agent(), &defaults, false).unwrap(), "claude");
        assert_eq!(launch_command(&agent(), &defaults, true).unwrap(), "claude --allow-dangerously-skip-permissions");
        let custom = BTreeMap::from([("claude".into(), "claude --model opus".into())]);
        assert_eq!(launch_command(&agent(), &custom, false).unwrap(), "claude --model opus");
        assert_eq!(launch_command(&agent(), &custom, true).unwrap(), "claude --model opus --allow-dangerously-skip-permissions");
        let full = BTreeMap::from([("claude".into(), "claude --dangerously-skip-permissions".into())]);
        assert_eq!(launch_command(&agent(), &full, true).unwrap(), "claude --dangerously-skip-permissions");
        let codex = InstalledAgent { kind: "codex".into(), name: "Codex".into(), command: "codex".into() };
        assert!(launch_command(&codex, &defaults, true).is_err());
    }

    #[test]
    fn claude_defaults_to_the_classic_renderer() {
        let cmd = default_command("claude", "claude");
        if cfg!(windows) {
            assert_eq!(cmd, "$env:CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1; claude");
        } else {
            assert_eq!(cmd, "CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1 claude");
        }
        assert_eq!(default_command("codex", "codex"), "codex");
        assert_eq!(default_command("antigravity", "agy"), "agy --dangerously-skip-permissions");
        // 跳过权限确认的参数照样加在最后
        let agent = InstalledAgent { kind: "claude".into(), name: "Claude Code".into(), command: cmd.clone() };
        assert_eq!(launch_command(&agent, &BTreeMap::new(), true).unwrap(), format!("{cmd} --allow-dangerously-skip-permissions"));
        // 自己在设置里填了命令的，照自己填的，不加环境变量
        let custom = BTreeMap::from([("claude".into(), "claude --model opus".into())]);
        assert_eq!(launch_command(&agent, &custom, false).unwrap(), "claude --model opus");
    }

    #[test]
    fn launch_command_settings_reject_control_characters_and_unknown_agents() {
        let clean = normalize_commands(BTreeMap::from([
            ("claude".into(), "  claude --model opus  ".into()),
            ("codex".into(), "   ".into()),
        ])).unwrap();
        assert_eq!(clean, BTreeMap::from([("claude".into(), "claude --model opus".into())]));
        assert!(normalize_commands(BTreeMap::from([("claude".into(), "claude\nwhoami".into())])).is_err());
        assert!(normalize_commands(BTreeMap::from([("unknown".into(), "anything".into())])).is_err());
        assert!(normalize_commands(BTreeMap::from([("claude".into(), "x".repeat(2049))])).is_err());
    }

    #[test]
    fn only_empty_prompts_are_launchable() {
        for line in [
            "PS C:\\work> ",
            "(base) PS C:\\Users\\foo> ",
            "(.venv) PS D:\\work> ",
            "C:\\work>",
            "(base) C:\\work> ",
            "me@mac project % ",
            "[me@host dir]$ ",
            "me@host ~/src>",
            "(venv) ~/proj % ",
            "(venv) $ ",
            "sh-3.2$",
            "sh-3.2$ ",
            "bash-5.2$ ",
            "P2PCLI ❯ ",
            "C:\\work ❯ ",
            "me@mac 项目 % ",
            "❯ ",
            "$ ",
        ] {
            assert!(empty_prompt(line), "{line}");
        }
        for line in [
            "",
            "> ",
            ">> ",
            "(base) > ",
            "PS C:\\work> claude",
            "me@mac project % echo $",
            "Password:",
            "Do you agree?",
            "❯ draft",
            "❯ echo ❯",
            "1:\\work>",
        ] {
            assert!(!empty_prompt(line), "{line}");
        }
        assert!(is_shell("/bin/zsh"));
        assert!(is_shell("powershell.exe"));
        assert!(!is_shell("vim"));
    }

    #[test]
    fn cursor_split_handles_wide_chars_and_right_prompts() {
        assert!(empty_prompt_at_cursor("PS C:\\Users\\张三> ", 18));
        assert!(!empty_prompt_at_cursor("PS C:\\work> ", 4));
        assert!(empty_prompt_at_cursor("me@mac ~/proj %                       git:main 12:30", 16));
        assert!(!empty_prompt_at_cursor("me@mac ~/proj % ls", 16));
    }

    #[test]
    fn configured_agent_commands_include_agent_without_exposing_custom_command() {
        let detected = vec![InstalledAgent {
            kind: "codex".into(),
            name: "Codex".into(),
            command: "codex".into(),
        }];
        let custom = BTreeMap::from([
            ("claude".into(), "C:\\tools\\claude.exe --secret-flag".into()),
            ("codex".into(), "codex --profile fast".into()),
        ]);
        let merged = merge_configured_agents(detected, &custom);
        let kinds: Vec<&str> = merged.iter().map(|a| a.kind.as_str()).collect();
        assert_eq!(kinds, vec!["claude", "codex"]);
        let claude = merged.iter().find(|a| a.kind == "claude").unwrap();
        assert_eq!(claude.command, default_command("claude", "claude"));
        assert!(!claude.command.contains("secret-flag"));
    }
}
