//! 桌面端开机自动启动与 `--autostart` 静默收敛至系统托盘（严格按 `#[cfg(desktop)]` 隔离）。
//! 支持 Windows 登录启动项注册表、macOS LaunchAgent 与 Linux XDG autostart `.desktop`。

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::path::PathBuf;

/// 开机自启时附加的命令行参数，用于识别“应静默缩入托盘、不主动弹出主窗口”。
pub(crate) const AUTOSTART_ARG: &str = "--autostart";
const RESTART_SHOW_MARKER: &str = ".restart-show-window";
const RESTART_SHOW_TTL: std::time::Duration = std::time::Duration::from_secs(300);

pub(crate) fn is_autostart_arg_present<S: AsRef<str>>(args: &[S]) -> bool {
    args.iter().any(|a| a.as_ref() == AUTOSTART_ARG)
}

pub(crate) fn should_launch_silent<S: AsRef<str>>(args: &[S], autostart_silent: bool) -> bool {
    autostart_silent && is_autostart_arg_present(args)
}

/// Record that the next startup comes from an explicit update/restart so `--autostart`
/// inherited from the original session does not keep the window hidden in the tray.
pub(crate) fn mark_restart_show_window(data_dir: &std::path::Path) {
    let _ = std::fs::write(data_dir.join(RESTART_SHOW_MARKER), b"1");
}

pub(crate) fn consume_restart_show_window(data_dir: &std::path::Path) -> bool {
    let path = data_dir.join(RESTART_SHOW_MARKER);
    let fresh = match std::fs::metadata(&path) {
        Ok(meta) => meta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_none_or(|elapsed| elapsed <= RESTART_SHOW_TTL),
        Err(_) => return false,
    };
    let _ = std::fs::remove_file(&path);
    fresh
}

/// 当 Windows 可选系统服务接管开机自启与锁屏待命时，不再写入登录用户注册表自启，避免双开冲突。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn should_register_user_autostart(enabled: bool, service_managed: bool) -> bool {
    enabled && !service_managed
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn strip_windows_verbatim(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return rest;
    }
    path
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn build_macos_plist_for(label: &str, exe_path: &str, silent: bool) -> String {
    let escaped_label = xml_escape(label);
    let escaped = xml_escape(exe_path);
    let extra = if silent {
        format!("\n        <string>{AUTOSTART_ARG}</string>")
    } else {
        String::new()
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{escaped_label}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped}</string>{extra}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#
    )
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn build_macos_plist(exe_path: &str, silent: bool) -> String {
    build_macos_plist_for(p2pcli_core::channel::MACOS_LAUNCH_AGENT_LABEL, exe_path, silent)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn build_windows_run_command(exe_path: &str, silent: bool) -> String {
    let clean = strip_windows_verbatim(exe_path.trim());
    if silent {
        format!("\"{clean}\" {AUTOSTART_ARG}")
    } else {
        format!("\"{clean}\"")
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn escape_desktop_exec_arg(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '"' | '`' | '$' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn build_linux_desktop_entry_for(name: &str, exe_path: &str, silent: bool) -> String {
    let quoted_exe = escape_desktop_exec_arg(exe_path.trim());
    let exec = if silent {
        format!("{quoted_exe} {AUTOSTART_ARG}")
    } else {
        quoted_exe
    };
    format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName={name}\nComment=P2P remote terminal and desktop\nExec={exec}\nTerminal=false\nStartupNotify=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn build_linux_desktop_entry(exe_path: &str, silent: bool) -> String {
    build_linux_desktop_entry_for(p2pcli_core::channel::APP_NAME, exe_path, silent)
}

/// macOS 若从 DMG 挂载卷（`/Volumes/...`）或 AppTranslocation 临时路径直接启动，不写入永久 LaunchAgent。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn is_ephemeral_macos_path(path: &std::path::Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with("/Volumes/") || s.contains("AppTranslocation")
}

#[cfg(target_os = "macos")]
fn launch_agent_path() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "找不到用户主目录（HOME）".to_string())?;
    Ok(home
        .join("Library")
        .join("LaunchAgents")
        .join(p2pcli_core::channel::MACOS_LAUNCH_AGENT_FILENAME))
}

#[cfg(target_os = "linux")]
fn desktop_entry_path() -> Result<PathBuf, String> {
    let cfg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })
        .ok_or_else(|| "找不到 ~/.config 目录".to_string())?;
    Ok(cfg.join("autostart").join(p2pcli_core::channel::LINUX_DESKTOP_FILENAME))
}

#[cfg(target_os = "linux")]
fn linux_exe_path() -> Result<PathBuf, String> {
    if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(appimage));
    }
    std::env::current_exe().map_err(|e| format!("读取可执行文件路径失败：{e}"))
}

#[cfg(target_os = "windows")]
const WIN_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "windows")]
const WIN_RUN_VALUE: &str = p2pcli_core::channel::WIN_RUN_VALUE;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 应用（写入或删除）当前操作系统的开机自启注册项。
pub(crate) fn apply(enabled: bool, silent: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let path = launch_agent_path()?;
        if !enabled {
            match std::fs::remove_file(&path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(format!("移除开机自启项失败：{e}")),
            }
        }
        let exe = std::env::current_exe().map_err(|e| format!("读取程序路径失败：{e}"))?;
        let plist = build_macos_plist(&exe.to_string_lossy(), silent);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建 LaunchAgents 目录失败：{e}"))?;
        }
        std::fs::write(&path, plist).map_err(|e| format!("写入开机自启配置失败：{e}"))?;
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        let effective_enabled =
            should_register_user_autostart(enabled, crate::win_service::is_service_autostart_active());
        if !effective_enabled {
            let out = std::process::Command::new("reg.exe")
                .args(["delete", WIN_RUN_KEY, "/v", WIN_RUN_VALUE, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| format!("调用 reg.exe 失败：{e}"))?;
            if !out.status.success() && is_registered() {
                return Err(format!(
                    "移除 Windows 开机自启项失败：{}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            return Ok(());
        }
        let exe = std::env::current_exe().map_err(|e| format!("读取程序路径失败：{e}"))?;
        let cmd = build_windows_run_command(&exe.to_string_lossy(), silent);
        let out = std::process::Command::new("reg.exe")
            .args([
                "add",
                WIN_RUN_KEY,
                "/v",
                WIN_RUN_VALUE,
                "/t",
                "REG_SZ",
                "/d",
                &cmd,
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("调用 reg.exe 失败：{e}"))?;
        if !out.status.success() {
            return Err(format!(
                "写入 Windows 开机自启项失败：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        let path = desktop_entry_path()?;
        if !enabled {
            match std::fs::remove_file(&path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(format!("移除开机自启项失败：{e}")),
            }
        }
        let exe = linux_exe_path()?;
        let content = build_linux_desktop_entry(&exe.to_string_lossy(), silent);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建 autostart 目录失败：{e}"))?;
        }
        std::fs::write(&path, content).map_err(|e| format!("写入开机自启配置失败：{e}"))?;
        return Ok(());
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = (enabled, silent);
        Ok(())
    }
}

pub(crate) fn is_registered() -> bool {
    #[cfg(target_os = "macos")]
    {
        return launch_agent_path().is_ok_and(|p| p.is_file());
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        return std::process::Command::new("reg.exe")
            .args(["query", WIN_RUN_KEY, "/v", WIN_RUN_VALUE])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .is_ok_and(|o| o.status.success());
    }
    #[cfg(target_os = "linux")]
    {
        return desktop_entry_path().is_ok_and(|p| p.is_file());
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

/// 正式安装版启动时在后台确保 OS 自启状态与设置同步；开发调试版、便携版或 macOS 临时挂载路径绝不写入系统。
pub(crate) fn auto_sync_on_startup(enabled: bool, silent: bool, portable: bool) {
    if cfg!(debug_assertions) || portable {
        return;
    }
    if !enabled && p2pcli_core::channel::is_canary() && !is_registered() {
        return;
    }
    #[cfg(target_os = "macos")]
    if enabled
        && std::env::current_exe()
            .ok()
            .is_some_and(|exe| is_ephemeral_macos_path(&exe))
    {
        tracing::info!("当前运行于 DMG 挂载卷或 AppTranslocation 临时路径，跳过开机自启写入");
        return;
    }
    std::thread::spawn(move || {
        let _ = apply(enabled, silent);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_launch_arg_detection() {
        let normal = vec!["p2pcli".to_string()];
        let auto = vec!["p2pcli".to_string(), "--autostart".to_string()];
        assert!(!is_autostart_arg_present(&normal));
        assert!(is_autostart_arg_present(&auto));
        assert!(should_launch_silent(&auto, true));
        assert!(!should_launch_silent(&auto, false));
        assert!(!should_launch_silent(&normal, true));
    }

    #[test]
    fn macos_plist_generation_and_xml_escaping() {
        let plist = build_macos_plist("/Applications/P2P&CLI.app/Contents/MacOS/p2pcli", true);
        assert!(plist.contains("<string>/Applications/P2P&amp;CLI.app/Contents/MacOS/p2pcli</string>"));
        assert!(plist.contains("<string>--autostart</string>"));
        assert!(plist.contains(&format!("<string>{}</string>", p2pcli_core::channel::MACOS_LAUNCH_AGENT_LABEL)));

        let no_silent = build_macos_plist("/Applications/P2PCLI.app/Contents/MacOS/p2pcli", false);
        assert!(!no_silent.contains("--autostart"));
    }

    #[test]
    fn canary_plist_and_desktop_entry_are_isolated() {
        use p2pcli_core::channel::{ReleaseChannel, app_name, macos_launch_agent_label};
        let canary_plist = build_macos_plist_for(
            macos_launch_agent_label(ReleaseChannel::Canary),
            "/Applications/P2PCLI Canary.app/Contents/MacOS/p2pcli-app",
            false,
        );
        assert!(canary_plist.contains("<string>io.github.ilovebinglu.p2pcli.canary</string>"));

        let canary_desktop = build_linux_desktop_entry_for(
            app_name(ReleaseChannel::Canary),
            "/usr/bin/p2pcli-canary",
            false,
        );
        assert!(canary_desktop.contains("Name=P2PCLI Canary\n"));
    }

    #[test]
    fn windows_run_command_generation() {
        assert_eq!(
            build_windows_run_command(r"\\?\C:\Program Files\P2PCLI\P2PCLI.exe", true),
            r#""C:\Program Files\P2PCLI\P2PCLI.exe" --autostart"#
        );
        assert_eq!(
            build_windows_run_command(r"C:\P2PCLI.exe", false),
            r#""C:\P2PCLI.exe""#
        );
    }

    #[test]
    fn linux_desktop_entry_generation() {
        let entry = build_linux_desktop_entry("/opt/My Apps/P2PCLI$1.AppImage", true);
        assert!(entry.contains(r#"Exec="/opt/My Apps/P2PCLI\$1.AppImage" --autostart"#));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));

        let visible = build_linux_desktop_entry("/usr/bin/p2pcli", false);
        assert!(visible.contains("Exec=\"/usr/bin/p2pcli\"\n"));
        assert!(!visible.contains("--autostart"));
    }

    #[test]
    fn service_managed_autostart_disables_duplicate_user_run() {
        assert!(should_register_user_autostart(true, false));
        assert!(!should_register_user_autostart(false, false));
        assert!(!should_register_user_autostart(true, true));
        assert!(!should_register_user_autostart(false, true));
    }

    #[test]
    fn macos_ephemeral_paths_detected_and_guarded() {
        assert!(is_ephemeral_macos_path(std::path::Path::new(
            "/Volumes/P2PCLI/P2PCLI.app/Contents/MacOS/P2PCLI"
        )));
        assert!(is_ephemeral_macos_path(std::path::Path::new(
            "/private/var/folders/xx/AppTranslocation/UUID/d/P2PCLI.app/Contents/MacOS/P2PCLI"
        )));
        assert!(!is_ephemeral_macos_path(std::path::Path::new(
            "/Applications/P2PCLI.app/Contents/MacOS/P2PCLI"
        )));
    }

    #[test]
    fn restart_show_window_marker_is_one_shot() {
        let dir = std::env::temp_dir().join(format!(
            "p2pcli-restart-marker-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!consume_restart_show_window(&dir));
        mark_restart_show_window(&dir);
        assert!(consume_restart_show_window(&dir));
        assert!(!consume_restart_show_window(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
