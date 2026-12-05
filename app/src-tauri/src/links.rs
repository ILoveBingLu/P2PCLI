//! 在默认浏览器里打开项目的 GitHub 页面。界面传来的链接不当真：只认本项目的地址，
//! 免得界面里哪天混进别的链接就被拿去打开任意网址。

/// 项目主页；界面里的“GitHub 项目”“反馈问题”“版本发布”都从这里出发
pub const REPO_URL: &str = "https://github.com/ILoveBingLu/P2PCLI";

/// 是本项目 GitHub 地址本身，或者它下面的页面（/issues、/releases……）
pub fn is_project_url(url: &str) -> bool {
    url.strip_prefix(REPO_URL)
        .is_some_and(|rest| (rest.is_empty() || rest.starts_with('/')) && !rest.chars().any(|c| c.is_whitespace() || c.is_control()))
}

/// 用系统默认浏览器打开
pub fn open(url: &str) -> Result<(), String> {
    if !is_project_url(url) {
        return Err("不是这个项目的链接，不打开".into());
    }
    launch(url)
}

/// 用本机编辑器打开远程文件夹：只认 vscode://vscode-remote/ 和 cursor://vscode-remote/ 开头的链接
pub fn open_external(url: &str) -> Result<(), String> {
    let ok = ["vscode://vscode-remote/", "cursor://vscode-remote/"].iter().any(|p| url.starts_with(p))
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '`'));
    if !ok {
        return Err("不是编辑器的远程链接，不打开".into());
    }
    launch(url).map_err(|_| "打不开编辑器：确认本机装了 VS Code（或 Cursor）".into())
}

/// 微软官方许可协议白名单（网页版 VS Code 首次使用知情同意时点击跳转）
fn microsoft_license_url(which: &str) -> Result<&'static str, String> {
    match which {
        "vscode" => Ok("https://code.visualstudio.com/license"),
        "server" => Ok("https://aka.ms/vscode-server-license"),
        _ => Err("未知的许可协议链接".into()),
    }
}

/// 在系统浏览器中打开微软官方 VS Code / Server 许可协议页面（严格白名单）
pub fn open_microsoft_license(which: &str) -> Result<(), String> {
    launch(microsoft_license_url(which)?)
}

/// 打开本机端口上的网页（端口转发过来的开发服务器）
pub fn open_localhost(port: u16, path: &str, https: bool) -> Result<(), String> {
    launch(&localhost_url(port, path, https)?)
}

fn is_private_router_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private() || (o[0] == 100 && (o[1] & 0xC0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80
        }
    }
}

/// 校验路由器后台 URL：只认 http/https 协议且主机必须是私有/CGNAT IPv4 或 ULA/链路本地 IPv6
pub fn is_router_admin_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > 256
        || url.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '\\' | '`' | '@' | '?' | '#')
        })
    {
        return false;
    }
    let rest = if let Some(r) = url.strip_prefix("http://") {
        r
    } else if let Some(r) = url.strip_prefix("https://") {
        r
    } else {
        return false;
    };
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if !path.is_empty() && path != "/" {
        return false;
    }
    let valid_port = |s: &str| matches!(s.parse::<u16>(), Ok(p) if p > 0);
    let host = if host_port.starts_with('[') {
        let Some(end) = host_port.find(']') else {
            return false;
        };
        let tail = &host_port[end + 1..];
        if !tail.is_empty() {
            let Some(port) = tail.strip_prefix(':') else {
                return false;
            };
            if !valid_port(port) {
                return false;
            }
        }
        &host_port[1..end]
    } else {
        match host_port.rsplit_once(':') {
            Some((h, port)) => {
                if !valid_port(port) {
                    return false;
                }
                h
            }
            None => host_port,
        }
    };
    host.parse::<std::net::IpAddr>()
        .is_ok_and(is_private_router_ip)
}

/// 在系统浏览器中安全打开本地路由器后台管理页面
pub fn open_router_admin(url: &str) -> Result<(), String> {
    if !is_router_admin_url(url) {
        return Err("仅允许打开内网路由器 IP 管理后台".into());
    }
    launch(url)
}

/// 只认 http://localhost:端口 加一个干净的路径，界面传来的其他东西都不要
pub(crate) fn localhost_url(port: u16, path: &str, https: bool) -> Result<String, String> {
    let path = if path.is_empty() { "/" } else { path };
    let bad = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>' | '\\' | '`');
    if port == 0 || !path.starts_with('/') || path.starts_with("//") || path.len() > 2048 || path.chars().any(bad) {
        return Err("地址不对，不打开".into());
    }
    Ok(format!("{}://localhost:{port}{path}", if https { "https" } else { "http" }))
}

/// 手机上打开链接要用软件自己的句柄（交给系统去开），启动时记下来
#[cfg(mobile)]
static APP: std::sync::OnceLock<tauri::AppHandle> = std::sync::OnceLock::new();

#[cfg(mobile)]
pub fn init(app: &tauri::AppHandle) {
    let _ = APP.set(app.clone());
}

#[cfg(mobile)]
fn launch(url: &str) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let app = APP.get().ok_or("软件还没准备好，稍后再试")?;
    app.opener().open_url(url, None::<&str>).map_err(|e| format!("打不开浏览器：{e}"))
}

/// 将字符串编码为带结尾 `\0` 的 UTF-16 宽字符缓冲区，供 Win32 W 系列 API 使用。
#[cfg_attr(not(all(desktop, windows)), allow(dead_code))]
pub(crate) fn to_wide_null(s: &str) -> Result<Vec<u16>, String> {
    if s.contains('\0') {
        return Err("链接里包含非法空字符，不打开".into());
    }
    Ok(s.encode_utf16().chain(std::iter::once(0)).collect())
}

#[cfg_attr(not(all(desktop, windows)), allow(dead_code))]
fn shell_execute_result(code: isize) -> Result<(), String> {
    if code > 32 {
        return Ok(());
    }
    if code == 31 {
        return Err("系统没有关联默认浏览器或协议处理程序，打不开链接（错误码 31）".into());
    }
    Err(format!("打不开浏览器（ShellExecuteW 错误码 {code}）"))
}

#[cfg(all(desktop, windows))]
struct ComStaGuard(bool);

#[cfg(all(desktop, windows))]
impl ComStaGuard {
    fn init() -> Self {
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx,
        };
        let hr = unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
        };
        Self(hr.is_ok())
    }
}

#[cfg(all(desktop, windows))]
impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

/// 在 Windows 上必须通过 `ShellExecuteW("open", url)` 直接交由系统协议处理程序，
/// 不能把带 `?`/`&`/`=` 查询参数的 URL 传给 `explorer.exe` 命令行（Win10 下会误判并跳转「文档」文件夹）。
/// 在独立短线程上初始化 STA COM 再调用，避免污染 Tauri 主线程或 Tokio worker 线程池的 COM 单元模型。
#[cfg(all(desktop, windows))]
fn launch(url: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows_core::PCWSTR;

    let wide_op = to_wide_null("open")?;
    let wide_url = to_wide_null(url)?;
    let handle = std::thread::Builder::new()
        .name("p2pcli-open-url".into())
        .spawn(move || {
            let _com = ComStaGuard::init();
            let res = unsafe {
                ShellExecuteW(
                    None,
                    PCWSTR(wide_op.as_ptr()),
                    PCWSTR(wide_url.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            shell_execute_result(res.0 as isize)
        })
        .map_err(|e| format!("启动打开链接线程失败：{e}"))?;
    handle
        .join()
        .map_err(|_| "打开浏览器线程异常退出".to_string())?
}

#[cfg(all(desktop, not(windows)))]
fn launch(url: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    r.map(|_| ()).map_err(|e| format!("打不开浏览器：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_wide_encoding_and_nul_rejection() {
        assert_eq!(
            to_wide_null("open").unwrap(),
            vec![b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0]
        );
        let url = "http://localhost:39200/?tkn=abc%201&folder=/C%3A/Users/测试";
        let wide = to_wide_null(url).unwrap();
        assert_eq!(wide.last(), Some(&0));
        let decoded = String::from_utf16(&wide[..wide.len() - 1]).unwrap();
        assert_eq!(decoded, url);
        assert!(to_wide_null("http://localhost:39200/\0bad").is_err());
    }

    #[test]
    fn shell_execute_return_codes() {
        assert!(shell_execute_result(33).is_ok());
        assert!(shell_execute_result(42).is_ok());
        for err_code in [0, 2, 5, 31, 32] {
            let msg = shell_execute_result(err_code).unwrap_err();
            assert!(msg.contains(&err_code.to_string()), "{err_code}: {msg}");
        }
    }

    #[test]
    fn localhost_urls_only_take_clean_paths() {
        assert_eq!(localhost_url(5173, "", false).unwrap(), "http://localhost:5173/");
        assert_eq!(localhost_url(5173, "/src/main.ts?t=1#x", false).unwrap(), "http://localhost:5173/src/main.ts?t=1#x");
        assert_eq!(
            localhost_url(39200, "/?tkn=abc123&folder=/C%3A/Users/a/my%20proj", false).unwrap(),
            "http://localhost:39200/?tkn=abc123&folder=/C%3A/Users/a/my%20proj"
        );
        assert_eq!(
            localhost_url(39200, "/?tkn=abc123&folder=/Users/dev/a,b/my%20proj", false).unwrap(),
            "http://localhost:39200/?tkn=abc123&folder=/Users/dev/a,b/my%20proj"
        );
        assert_eq!(localhost_url(8443, "/", true).unwrap(), "https://localhost:8443/");
        for bad in ["src", "//evil.com/x", "/a b", "/a\"b", "/a\nb", "/<script>"] {
            assert!(localhost_url(5173, bad, false).is_err(), "{bad}");
        }
        assert!(localhost_url(0, "/", false).is_err());
    }

    #[test]
    fn microsoft_license_urls_are_strictly_whitelisted() {
        assert_eq!(microsoft_license_url("vscode").unwrap(), "https://code.visualstudio.com/license");
        assert_eq!(microsoft_license_url("server").unwrap(), "https://aka.ms/vscode-server-license");
        for bad in ["", "evil", "https://example.com", "vscode/.."] {
            assert!(microsoft_license_url(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_this_projects_github_pages_are_allowed() {
        for ok in [REPO_URL, "https://github.com/ILoveBingLu/P2PCLI/issues", "https://github.com/ILoveBingLu/P2PCLI/releases"] {
            assert!(is_project_url(ok), "{ok}");
        }
        for bad in [
            "https://github.com/ILoveBingLu/P2PCLI-evil",
            "https://github.com/ILoveBingLu/P2PCLIx/issues",
            "https://github.com/someone-else/P2PCLI",
            "http://github.com/ILoveBingLu/P2PCLI",
            "https://github.com.evil.com/ILoveBingLu/P2PCLI",
            "https://evil.com/?https://github.com/ILoveBingLu/P2PCLI",
            "https://github.com/ILoveBingLu/P2PCLI/issues x",
            "https://github.com/ILoveBingLu/P2PCLI/\n--flag",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!is_project_url(bad), "{bad:?}");
        }
        assert!(open("https://example.com").is_err());
    }

    #[test]
    fn router_admin_urls_allow_only_private_gateway_ips() {
        for ok in [
            "http://192.168.31.1",
            "http://192.168.1.1/",
            "https://10.0.0.1:8443",
            "http://172.16.0.1:8080/",
            "http://[fd00::1]",
        ] {
            assert!(is_router_admin_url(ok), "{ok}");
        }
        for bad in [
            "http://1.2.3.4",
            "http://192.168.1.1@evil.com",
            "http://192.168.1.1/admin",
            "http://192.168.1.1?a=1",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "http://router.local",
            "http://192.168.1.1:0",
        ] {
            assert!(!is_router_admin_url(bad), "{bad}");
        }
        assert!(open_router_admin("http://8.8.8.8").is_err());
    }
}
