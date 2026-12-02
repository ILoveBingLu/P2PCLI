//! 找前台资源管理器窗口当前打开的文件夹（含 Win11 标签页）。
//! 进程内直接走 Shell 的 COM 接口，不起 PowerShell：冷启动 PowerShell 动辄一秒多，等不起。
//! 找不准就返回 None，让调用方退回桌面，绝不拿别的窗口凑数。

use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{IFolderView, IPersistFolder2, IShellBrowser, IShellWindows, IWebBrowser2, SHGetPathFromIDListW, SID_STopLevelBrowser, ShellWindows};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, IsWindowVisible};
use windows::core::{Interface, PCWSTR, w};

/// `top` 是资源管理器的顶层窗口（CabinetWClass / ExploreWClass）
pub fn folder_of(top: HWND) -> Option<PathBuf> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let out = find(top);
        if init.is_ok() {
            CoUninitialize();
        }
        out
    }
}

/// 当前标签页的窗口。Win11 每个标签一个 ShellTabWindowClass 子窗口，只有当前那个是可见的；
/// Win10 只有一个
unsafe fn active_tab(top: HWND) -> Option<HWND> {
    let mut prev = None;
    loop {
        let tab = unsafe { FindWindowExW(Some(top), prev, w!("ShellTabWindowClass"), PCWSTR::null()) }.ok()?;
        if unsafe { IsWindowVisible(tab) }.as_bool() {
            return Some(tab);
        }
        prev = Some(tab);
    }
}

unsafe fn find(top: HWND) -> Option<PathBuf> {
    let tab = unsafe { active_tab(top) };
    let windows: IShellWindows = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) }.ok()?;
    let count = unsafe { windows.Count() }.ok()?;
    let mut same_top = Vec::new();
    for i in 0..count {
        let Ok(disp) = (unsafe { windows.Item(&VARIANT::from(i)) }) else { continue };
        let Ok(browser) = disp.cast::<IWebBrowser2>() else { continue };
        let Ok(h) = (unsafe { browser.HWND() }) else { continue };
        if h.0 != top.0 as isize {
            continue;
        }
        let Ok(sp) = browser.cast::<IServiceProvider>() else { continue };
        let Ok(sb) = (unsafe { sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) }) else { continue };
        match tab {
            // 同一个顶层窗口下可能有好几个标签，只认当前标签
            Some(tab) => {
                if unsafe { sb.GetWindow() }.is_ok_and(|w| w == tab) {
                    return unsafe { path_of(&sb) };
                }
            }
            None => same_top.push(sb),
        }
    }
    // 找不到标签窗口时（老系统）只有唯一匹配才认，有歧义就放弃
    match same_top.as_slice() {
        [only] => unsafe { path_of(only) },
        _ => None,
    }
}

/// 只认真实磁盘目录；“此电脑”“回收站”这类虚拟位置取不到路径，返回 None
unsafe fn path_of(sb: &IShellBrowser) -> Option<PathBuf> {
    let view = unsafe { sb.QueryActiveShellView() }.ok()?;
    let fv: IFolderView = view.cast().ok()?;
    let pf: IPersistFolder2 = unsafe { fv.GetFolder() }.ok()?;
    let pidl = unsafe { pf.GetCurFolder() }.ok()?;
    let mut buf = [0u16; 260];
    let ok = unsafe { SHGetPathFromIDListW(pidl, &mut buf) }.as_bool();
    unsafe { CoTaskMemFree(Some(pidl as *const _)) };
    if !ok {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    path.is_dir().then_some(path)
}
