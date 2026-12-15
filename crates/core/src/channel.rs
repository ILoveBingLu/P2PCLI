//! 发布通道（正式版 `Stable` 与开发者预览版 `Canary`）的编译期隔离定义。
//! 仅在编译期指定 `P2PCLI_CHANNEL=canary` 时切换为 Canary 身份，不改动正式版的任何默认值。

/// 当前构建所属的发布通道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseChannel {
    /// 面向一般用户的稳定正式版。
    Stable,
    /// 与正式版同机并存、独立更新与数据目录的开发者预览版。
    Canary,
}

const fn ascii_eq_ignore_case(a: &str, b: &str) -> bool {
    let a = a.as_bytes();
    let b = b.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i].to_ascii_lowercase() != b[i].to_ascii_lowercase() {
            return false;
        }
        i += 1;
    }
    true
}

/// 依编译期环境变量 `P2PCLI_CHANNEL` 解析当前通道（默认 `Stable`）。
pub const fn current() -> ReleaseChannel {
    match option_env!("P2PCLI_CHANNEL") {
        Some(raw) if ascii_eq_ignore_case(raw, "canary") => ReleaseChannel::Canary,
        _ => ReleaseChannel::Stable,
    }
}

/// 当前是否为 Canary 构建。
pub const fn is_canary() -> bool {
    matches!(current(), ReleaseChannel::Canary)
}

/// 稳定的小写通道名称（`"stable"` / `"canary"`）。
pub const fn channel_name(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "stable",
        ReleaseChannel::Canary => "canary",
    }
}

/// 当前构建通道名称（`"stable"` / `"canary"`）。
pub const CHANNEL_NAME: &str = channel_name(current());

/// 当前构建注入的应用真实版本号（来自 `P2PCLI_APP_VERSION` / `CANARY_VERSION_OVERRIDE` / `tauri.conf.json`）。
pub const BUILD_VERSION: &str = env!("P2PCLI_BUILD_VERSION");

/// 应用显示名称（窗口标题、托盘提示与桌面启动项名称）。
pub const fn app_name(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "P2PCLI",
        ReleaseChannel::Canary => "P2PCLI Canary",
    }
}

/// Tauri 与本机数据目录使用的反向域名标识符。
pub const fn app_identifier(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "io.github.ilovebinglu.p2pcli",
        ReleaseChannel::Canary => "io.github.ilovebinglu.p2pcli.canary",
    }
}

/// Windows 登录自启注册表值名称。
pub const fn win_run_value(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "P2PCLI",
        ReleaseChannel::Canary => "P2PCLI Canary",
    }
}

/// macOS LaunchAgent plist 的 `Label`。
pub const fn macos_launch_agent_label(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "io.github.ilovebinglu.p2pcli",
        ReleaseChannel::Canary => "io.github.ilovebinglu.p2pcli.canary",
    }
}

/// macOS `~/Library/LaunchAgents/` 下的 plist 文件名。
pub const fn macos_launch_agent_filename(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "io.github.ilovebinglu.p2pcli.plist",
        ReleaseChannel::Canary => "io.github.ilovebinglu.p2pcli.canary.plist",
    }
}

/// Linux `~/.config/autostart/` 下的 `.desktop` 文件名。
pub const fn linux_desktop_filename(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "p2pcli.desktop",
        ReleaseChannel::Canary => "p2pcli-canary.desktop",
    }
}

/// Windows 可选系统服务 SCM 名称。
pub const fn win_service_name(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "P2PCLIService",
        ReleaseChannel::Canary => "P2PCLICanaryService",
    }
}

/// Windows 可选系统服务显示名称。
pub const fn win_service_display_name(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "P2PCLI Remote Service",
        ReleaseChannel::Canary => "P2PCLI Canary Remote Service",
    }
}

/// Windows 系统服务控制命名管道路径。
pub const fn win_service_ctl_pipe(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => r"\\.\pipe\p2pcli-service-ctl",
        ReleaseChannel::Canary => r"\\.\pipe\p2pcli-canary-service-ctl",
    }
}

/// Windows 系统服务高权限桌面助手命名管道路径。
pub const fn win_elevated_helper_pipe(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => r"\\.\pipe\p2pcli-elevated-helper",
        ReleaseChannel::Canary => r"\\.\pipe\p2pcli-canary-elevated-helper",
    }
}

/// 便携版检测到新版时打开的 GitHub Release 页面。
pub const fn release_page_url(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => "https://github.com/ILoveBingLu/P2PCLI/releases/latest",
        ReleaseChannel::Canary => "https://github.com/ILoveBingLu/P2PCLI/releases/tag/canary",
    }
}

/// Tauri 在线更新默认清单地址（正式版 `latest` 或滚动 Pre-release `canary`）。
pub const fn updater_endpoint_url(channel: ReleaseChannel) -> &'static str {
    match channel {
        ReleaseChannel::Stable => {
            "https://github.com/ILoveBingLu/P2PCLI/releases/latest/download/latest.json"
        }
        ReleaseChannel::Canary => {
            "https://github.com/ILoveBingLu/P2PCLI/releases/download/canary/latest.json"
        }
    }
}

/// 该通道新配置文件的「开机自动启动」默认开关。
pub const fn default_autostart_enabled(channel: ReleaseChannel) -> bool {
    matches!(channel, ReleaseChannel::Stable)
}

/// 该通道新配置文件的「启动时自动安装 AI 使用说明」默认开关。
pub const fn default_ai_hint_auto(channel: ReleaseChannel) -> bool {
    matches!(channel, ReleaseChannel::Stable)
}

/// 启动时是否自动安装/刷新全局共享入口（CLI、SSH Include 别名文件、AI 技能说明）。
/// Canary 与便携版一律返回 `false`，以免覆写正式版管理的共用环境。
pub const fn should_auto_install_global_entries(channel: ReleaseChannel, portable: bool) -> bool {
    !portable && matches!(channel, ReleaseChannel::Stable)
}

pub const APP_NAME: &str = app_name(current());
pub const APP_IDENTIFIER: &str = app_identifier(current());
pub const WIN_RUN_VALUE: &str = win_run_value(current());
pub const MACOS_LAUNCH_AGENT_LABEL: &str = macos_launch_agent_label(current());
pub const MACOS_LAUNCH_AGENT_FILENAME: &str = macos_launch_agent_filename(current());
pub const LINUX_DESKTOP_FILENAME: &str = linux_desktop_filename(current());
pub const WIN_SERVICE_NAME: &str = win_service_name(current());
pub const WIN_SERVICE_DISPLAY_NAME: &str = win_service_display_name(current());
pub const WIN_SERVICE_CTL_PIPE: &str = win_service_ctl_pipe(current());
/// Windows 系统服务的自愈版本：服务在 ping 的回复里带上它，桌面版看到比自己的小（或者服务不回话）
/// 就提示一键修复。2 = 主循环卡住会自己重启、安装目录里的服务程序换了新版会自己重启换上
pub const WIN_SERVICE_REV: u32 = 2;
pub const WIN_ELEVATED_HELPER_PIPE: &str = win_elevated_helper_pipe(current());
pub const RELEASE_PAGE: &str = release_page_url(current());
pub const UPDATER_ENDPOINT: &str = updater_endpoint_url(current());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_constants_preserve_legacy_identifiers() {
        assert_eq!(app_name(ReleaseChannel::Stable), "P2PCLI");
        assert_eq!(
            app_identifier(ReleaseChannel::Stable),
            "io.github.ilovebinglu.p2pcli"
        );
        assert_eq!(win_run_value(ReleaseChannel::Stable), "P2PCLI");
        assert_eq!(
            macos_launch_agent_label(ReleaseChannel::Stable),
            "io.github.ilovebinglu.p2pcli"
        );
        assert_eq!(
            macos_launch_agent_filename(ReleaseChannel::Stable),
            "io.github.ilovebinglu.p2pcli.plist"
        );
        assert_eq!(
            linux_desktop_filename(ReleaseChannel::Stable),
            "p2pcli.desktop"
        );
        assert_eq!(win_service_name(ReleaseChannel::Stable), "P2PCLIService");
        assert_eq!(
            win_service_ctl_pipe(ReleaseChannel::Stable),
            r"\\.\pipe\p2pcli-service-ctl"
        );
        assert_eq!(
            win_elevated_helper_pipe(ReleaseChannel::Stable),
            r"\\.\pipe\p2pcli-elevated-helper"
        );
        assert_eq!(
            release_page_url(ReleaseChannel::Stable),
            "https://github.com/ILoveBingLu/P2PCLI/releases/latest"
        );
        assert_eq!(
            updater_endpoint_url(ReleaseChannel::Stable),
            "https://github.com/ILoveBingLu/P2PCLI/releases/latest/download/latest.json"
        );
        assert!(default_autostart_enabled(ReleaseChannel::Stable));
        assert!(default_ai_hint_auto(ReleaseChannel::Stable));
        assert!(should_auto_install_global_entries(ReleaseChannel::Stable, false));
        assert!(!should_auto_install_global_entries(ReleaseChannel::Stable, true));
    }

    #[test]
    fn canary_constants_are_completely_isolated_from_stable() {
        assert_ne!(
            app_name(ReleaseChannel::Canary),
            app_name(ReleaseChannel::Stable)
        );
        assert_ne!(
            app_identifier(ReleaseChannel::Canary),
            app_identifier(ReleaseChannel::Stable)
        );
        assert_ne!(
            win_run_value(ReleaseChannel::Canary),
            win_run_value(ReleaseChannel::Stable)
        );
        assert_ne!(
            macos_launch_agent_label(ReleaseChannel::Canary),
            macos_launch_agent_label(ReleaseChannel::Stable)
        );
        assert_ne!(
            macos_launch_agent_filename(ReleaseChannel::Canary),
            macos_launch_agent_filename(ReleaseChannel::Stable)
        );
        assert_ne!(
            linux_desktop_filename(ReleaseChannel::Canary),
            linux_desktop_filename(ReleaseChannel::Stable)
        );
        assert_ne!(
            win_service_name(ReleaseChannel::Canary),
            win_service_name(ReleaseChannel::Stable)
        );
        assert_ne!(
            win_service_display_name(ReleaseChannel::Canary),
            win_service_display_name(ReleaseChannel::Stable)
        );
        assert_ne!(
            win_service_ctl_pipe(ReleaseChannel::Canary),
            win_service_ctl_pipe(ReleaseChannel::Stable)
        );
        assert_ne!(
            win_elevated_helper_pipe(ReleaseChannel::Canary),
            win_elevated_helper_pipe(ReleaseChannel::Stable)
        );
        assert_ne!(
            release_page_url(ReleaseChannel::Canary),
            release_page_url(ReleaseChannel::Stable)
        );
        assert_ne!(
            updater_endpoint_url(ReleaseChannel::Canary),
            updater_endpoint_url(ReleaseChannel::Stable)
        );
        assert!(!default_autostart_enabled(ReleaseChannel::Canary));
        assert!(!default_ai_hint_auto(ReleaseChannel::Canary));
        assert!(!should_auto_install_global_entries(ReleaseChannel::Canary, false));
        assert!(!should_auto_install_global_entries(ReleaseChannel::Canary, true));
    }

    #[test]
    fn build_version_and_channel_name_are_valid() {
        assert!(!BUILD_VERSION.trim().is_empty());
        assert_ne!(BUILD_VERSION, "0.1.0");
        assert!(crate::version_sync::SemVer::parse(BUILD_VERSION).is_ok());
        assert_eq!(channel_name(ReleaseChannel::Stable), "stable");
        assert_eq!(channel_name(ReleaseChannel::Canary), "canary");
    }
}
