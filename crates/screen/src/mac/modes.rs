//! 屏幕分辨率：列出系统给这块屏幕的分辨率（含 HiDPI 档），远程换成其中一种。
//! 改的是这次登录的设置（注销、重启后回到原来的），不写进系统偏好。
//!
//! 这些调用会让系统往当前线程的自动释放池里放对象（有的拿着虚拟屏），调用的多是没有池子的线程：
//! 都包在自己的池子里，用完就放掉，不然丢掉的虚拟屏一直不消失。

use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use objc2_core_foundation::{CFArray, CFBoolean, CFDictionary, CFRetained, CFString};
use objc2::rc::autoreleasepool;
use objc2_core_graphics::{
    CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration, CGConfigureDisplayMirrorOfDisplay,
    CGConfigureDisplayOrigin, CGConfigureDisplayWithDisplayMode, CGConfigureOption, CGDirectDisplayID, CGDisplayBounds,
    CGDisplayConfigRef, CGDisplayCopyAllDisplayModes, CGDisplayCopyDisplayMode, CGDisplayIsInMirrorSet,
    CGDisplayMirrorsDisplay, CGDisplayMode, CGDisplayPrimaryDisplay, kCGDisplayShowDuplicateLowResolutionModes,
    kCGNullDirectDisplay,
};
use p2pcli_core::screen::DisplayMode;
use tracing::{info, warn};

/// 列表里不要太小的（菜单里一长串没用的）
const MIN_WIDTH: u32 = 1024;

fn describe(mode: &CGDisplayMode) -> DisplayMode {
    let (w, pw) = (CGDisplayMode::width(Some(mode)), CGDisplayMode::pixel_width(Some(mode)));
    DisplayMode { width: w as u32, height: CGDisplayMode::height(Some(mode)) as u32, hidpi: pw > w }
}

/// 系统给这块屏幕的所有分辨率（连 HiDPI 的重复档一起）
fn all(id: CGDirectDisplayID) -> Vec<CFRetained<CGDisplayMode>> {
    let key: &CFString = unsafe { kCGDisplayShowDuplicateLowResolutionModes };
    let options = CFDictionary::<CFString, CFBoolean>::from_slices(&[key], &[CFBoolean::new(true)]);
    let Some(array) = (unsafe { CGDisplayCopyAllDisplayModes(id, Some(options.as_opaque())) }) else { return Vec::new() };
    let array: CFRetained<CFArray<CGDisplayMode>> = unsafe { CFRetained::cast_unchecked(array) };
    array.iter().filter(|m| CGDisplayMode::is_usable_for_desktop_gui(Some(m))).collect()
}

/// 现在用的分辨率
pub fn current(id: CGDirectDisplayID) -> Option<DisplayMode> {
    autoreleasepool(|_| CGDisplayCopyDisplayMode(id).map(|m| describe(&m)))
}

/// 能选的分辨率：先普通的、再 HiDPI 的，各自从大到小
pub fn list(id: CGDirectDisplayID) -> (Vec<DisplayMode>, Option<DisplayMode>) {
    autoreleasepool(|_| list_inner(id))
}

fn list_inner(id: CGDirectDisplayID) -> (Vec<DisplayMode>, Option<DisplayMode>) {
    let now = current(id);
    let mut modes: Vec<DisplayMode> = all(id).iter().map(|m| describe(m)).filter(|m| m.width >= MIN_WIDTH).collect();
    if let Some(now) = now {
        modes.push(now);
    }
    modes.sort_by_key(|m| (m.hidpi, std::cmp::Reverse(m.width), std::cmp::Reverse(m.height)));
    modes.dedup();
    (modes, now)
}

/// 换成这个分辨率：同样大小有几种刷新率时，优先和现在一样的，没有就挑最高的。等系统认了新尺寸才返回
pub fn set(id: CGDirectDisplayID, want: &DisplayMode) -> Result<()> {
    autoreleasepool(|_| set_inner(id, want))
}

fn set_inner(id: CGDirectDisplayID, want: &DisplayMode) -> Result<()> {
    if current(id).as_ref() == Some(want) {
        return Ok(());
    }
    let now_hz = CGDisplayCopyDisplayMode(id).map_or(0.0, |m| CGDisplayMode::refresh_rate(Some(&m)));
    let candidates: Vec<_> = all(id).into_iter().filter(|m| describe(m) == *want).collect();
    let mode = candidates
        .iter()
        .find(|m| (CGDisplayMode::refresh_rate(Some(m)) - now_hz).abs() < 0.5)
        .or_else(|| candidates.iter().max_by(|a, b| CGDisplayMode::refresh_rate(Some(a)).total_cmp(&CGDisplayMode::refresh_rate(Some(b)))))
        .ok_or_else(|| anyhow!("这块屏幕没有 {}×{}{} 这个分辨率", want.width, want.height, if want.hidpi { "（HiDPI）" } else { "" }))?;
    let pixels = (CGDisplayMode::pixel_width(Some(mode)) as u32, CGDisplayMode::pixel_height(Some(mode)) as u32);
    let mut config: CGDisplayConfigRef = std::ptr::null_mut();
    let err = unsafe { CGBeginDisplayConfiguration(&mut config) };
    if err.0 != 0 {
        bail!("改不了分辨率（{}）", err.0);
    }
    let err = unsafe { CGConfigureDisplayWithDisplayMode(config, id, Some(mode), None) };
    if err.0 != 0 {
        unsafe { CGCancelDisplayConfiguration(config) };
        bail!("改不了分辨率（{}）", err.0);
    }
    let err = unsafe { CGCompleteDisplayConfiguration(config, CGConfigureOption::ForSession) };
    if err.0 != 0 {
        bail!("改不了分辨率（{}）", err.0);
    }
    // 等系统换好：抓屏按新尺寸开
    let deadline = Instant::now() + Duration::from_secs(3);
    while super::capture::pixel_size(id) != pixels {
        if Instant::now() > deadline {
            bail!("系统没换成 {}×{}", want.width, want.height);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    info!(id, width = want.width, height = want.height, hidpi = want.hidpi, "换了分辨率");
    Ok(())
}

/// 让 main 当主屏（菜单栏、程序坞在它上面），side 放在它右边。新建的虚拟屏有时会被系统当成主屏
/// （系统记着以前只有虚拟屏时的排列），菜单栏跑到看不见的屏幕上，这里摆回来
pub fn keep_main(main: CGDirectDisplayID, side: CGDirectDisplayID) -> Result<()> {
    autoreleasepool(|_| {
        let width = CGDisplayBounds(main).size.width as i32;
        let mut config: CGDisplayConfigRef = std::ptr::null_mut();
        let err = unsafe { CGBeginDisplayConfiguration(&mut config) };
        if err.0 != 0 {
            bail!("摆不了屏幕位置（{}）", err.0);
        }
        // 主屏就是左上角在 (0, 0) 的那块
        let errs = unsafe { [CGConfigureDisplayOrigin(config, main, 0, 0), CGConfigureDisplayOrigin(config, side, width, 0)] };
        if let Some(e) = errs.iter().find(|e| e.0 != 0) {
            unsafe { CGCancelDisplayConfiguration(config) };
            bail!("摆不了屏幕位置（{}）", e.0);
        }
        let err = unsafe { CGCompleteDisplayConfiguration(config, CGConfigureOption::ForSession) };
        if err.0 != 0 {
            bail!("摆不了屏幕位置（{}）", err.0);
        }
        Ok(())
    })
}

/// 一块在线显示器在 CoreGraphics 里的镜像拓扑快照
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DisplayMirrorState {
    pub id: u32,
    pub in_mirror_set: bool,
    pub mirrors: u32,
    pub primary: u32,
}

/// 找出所有与 `target` 处于同一镜像集合中、需要解除镜像关系的从属显示器 ID。
pub(crate) fn mirror_slaves_related_to(target: u32, states: &[DisplayMirrorState]) -> Vec<u32> {
    let target_state = states.iter().find(|s| s.id == target).copied();
    let target_group_primary = target_state
        .filter(|s| s.in_mirror_set && s.primary != kCGNullDirectDisplay)
        .map(|s| s.primary);
    let mut slaves = Vec::new();
    for s in states {
        if s.mirrors == kCGNullDirectDisplay {
            continue;
        }
        let related = s.id == target
            || s.mirrors == target
            || s.primary == target
            || target_group_primary.is_some_and(|p| s.primary == p || s.mirrors == p);
        if related && !slaves.contains(&s.id) {
            slaves.push(s.id);
        }
    }
    slaves
}

/// 显式解除与 `target` 相关的任何镜像拓扑，并等待 CoreGraphics 确认解除生效（返回解除的从屏数）。
pub(crate) fn unmirror_related(target: CGDirectDisplayID) -> Result<usize> {
    autoreleasepool(|_| unmirror_related_inner(target))
}

fn unmirror_related_inner(target: CGDirectDisplayID) -> Result<usize> {
    let online = super::capture::online_display_ids();
    let states: Vec<DisplayMirrorState> = online
        .iter()
        .map(|&id| DisplayMirrorState {
            id,
            in_mirror_set: CGDisplayIsInMirrorSet(id),
            mirrors: CGDisplayMirrorsDisplay(id),
            primary: CGDisplayPrimaryDisplay(id),
        })
        .collect();
    let slaves = mirror_slaves_related_to(target, &states);
    if slaves.is_empty() {
        return Ok(0);
    }

    let started = Instant::now();
    let mut config: CGDisplayConfigRef = std::ptr::null_mut();
    let err = unsafe { CGBeginDisplayConfiguration(&mut config) };
    if err.0 != 0 {
        bail!("解除镜像前开启显示配置失败（{}）", err.0);
    }
    for &slave in &slaves {
        let err = unsafe { CGConfigureDisplayMirrorOfDisplay(config, slave, kCGNullDirectDisplay) };
        if err.0 != 0 {
            unsafe { CGCancelDisplayConfiguration(config) };
            bail!("解除显示器 {slave} 的镜像失败（{}）", err.0);
        }
    }
    let err = unsafe { CGCompleteDisplayConfiguration(config, CGConfigureOption::ForSession) };
    if err.0 != 0 {
        bail!("提交解除镜像配置失败（{}）", err.0);
    }

    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut settled = false;
    while Instant::now() < deadline {
        let target_clear = !CGDisplayIsInMirrorSet(target);
        let slaves_clear = slaves.iter().all(|&s| CGDisplayMirrorsDisplay(s) == kCGNullDirectDisplay);
        if target_clear && slaves_clear {
            settled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if settled {
        info!(target, slaves = ?slaves, elapsed_ms, "已解除虚拟屏相关镜像拓扑");
    } else {
        warn!(target, slaves = ?slaves, elapsed_ms, "解除虚拟屏镜像拓扑等待超时");
    }
    Ok(slaves.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_slaves_finds_direct_and_group_slaves_only() {
        let states = [
            DisplayMirrorState { id: 5, in_mirror_set: true, mirrors: 6, primary: 6 },
            DisplayMirrorState { id: 6, in_mirror_set: true, mirrors: 0, primary: 6 },
            DisplayMirrorState { id: 7, in_mirror_set: true, mirrors: 6, primary: 6 },
            DisplayMirrorState { id: 10, in_mirror_set: true, mirrors: 11, primary: 11 },
            DisplayMirrorState { id: 11, in_mirror_set: true, mirrors: 0, primary: 11 },
            DisplayMirrorState { id: 20, in_mirror_set: false, mirrors: 0, primary: 20 },
        ];
        // 目标是主屏 6：找出镜像到 6 的 5 与 7，不碰 10/11/20
        assert_eq!(mirror_slaves_related_to(6, &states), vec![5, 7]);
        // 目标是从屏 5：同样找出同组的 5 与 7
        assert_eq!(mirror_slaves_related_to(5, &states), vec![5, 7]);
        // 目标无镜像关系
        assert!(mirror_slaves_related_to(20, &states).is_empty());
    }
}

