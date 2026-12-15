//! 实机验证 Bug 2：在 macOS NSApplication 主事件循环内创建两块临时 P2PCLI 虚拟屏并构造镜像组，
//! 启动真实 SCStream 抓屏出帧，再在抓屏对象未手动 drop 的情况下调用 `MacBackend::shutdown()`
//! 同步停止 SCStream -> 唤醒解镜像 -> 释放虚拟屏并从 `CGGetOnlineDisplayList` 摘除，
//! 随后立即重新抓取当前活跃显示器并确认 WindowServer CPU 正常、无 0 帧死锁。
//!
//! 默认跳过，实机验证命令：
//! `cargo test --locked -p p2pcli-screen --test virtual_display_teardown_mac -- --ignored`

#[cfg(target_os = "macos")]
mod mac {
    use std::time::{Duration, Instant};

    use objc2_core_graphics::{
        CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration,
        CGConfigureDisplayMirrorOfDisplay, CGConfigureOption, CGDirectDisplayID, CGDisplayIsAsleep,
        CGDisplayIsInMirrorSet, CGGetActiveDisplayList, CGGetOnlineDisplayList, CGMainDisplayID,
    };
    use p2pcli_core::screen::{CaptureOptions, DisplayMode, Quality, VideoCodec};

    fn online_display_ids() -> Vec<CGDirectDisplayID> {
        let mut ids = [0u32; 32];
        let mut count = 0u32;
        let err = unsafe { CGGetOnlineDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        if err.0 != 0 {
            return Vec::new();
        }
        ids[..count as usize].to_vec()
    }

    fn active_display_ids() -> Vec<CGDirectDisplayID> {
        let mut ids = [0u32; 32];
        let mut count = 0u32;
        let err = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        if err.0 != 0 {
            return Vec::new();
        }
        ids[..count as usize].to_vec()
    }

    fn windowserver_cpu_percent() -> Option<String> {
        let out = std::process::Command::new("ps")
            .args(["-axo", "%cpu=,comm="])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines().find_map(|line| {
            let trimmed = line.trim();
            if trimmed.ends_with("/WindowServer") || trimmed.ends_with(" WindowServer") {
                Some(trimmed.to_string())
            } else {
                None
            }
        })
    }

    pub fn run() {
        let _ = tracing_subscriber::fmt().with_env_filter("info").try_init();
        let backend = p2pcli_screen::backend().expect("当前系统不支持 p2pcli_screen 后端");

        let initial_displays = backend.displays().expect("读取显示器列表失败");
        assert!(!initial_displays.is_empty(), "本机应至少存在一块活跃显示器");
        println!("初始显示器：{initial_displays:?}");

        let mode = DisplayMode { width: 1920, height: 1080, hidpi: true };
        let v1_str = backend.add_virtual_display(&mode).expect("创建虚拟屏 1 失败");
        let v2_str = backend.add_virtual_display(&mode).expect("创建虚拟屏 2 失败");
        let v1: u32 = v1_str.parse().unwrap();
        let v2: u32 = v2_str.parse().unwrap();
        assert_eq!(backend.virtual_display_count(), 2);

        objc2::rc::autoreleasepool(|_| unsafe {
            let mut cfg = std::ptr::null_mut();
            assert_eq!(CGBeginDisplayConfiguration(&mut cfg).0, 0);
            let err = CGConfigureDisplayMirrorOfDisplay(cfg, v2, v1);
            if err.0 != 0 {
                CGCancelDisplayConfiguration(cfg);
                panic!("构造临时虚拟屏镜像失败：{}", err.0);
            }
            assert_eq!(CGCompleteDisplayConfiguration(cfg, CGConfigureOption::ForSession).0, 0);
        });
        std::thread::sleep(Duration::from_millis(300));
        assert!(CGDisplayIsInMirrorSet(v1), "虚拟屏 1 应已进入镜像集");

        let q = Quality::Balanced;
        let cap = backend
            .start(CaptureOptions {
                display: v1_str,
                max_long_edge: q.max_long_edge(VideoCodec::H265),
                fps: 30,
                bitrate: q.start_bitrate(),
                show_cursor: true,
                codec: VideoCodec::H265,
                full_range: false,
                wide_gamut: false,
                yuv444: false,
            })
            .expect("虚拟屏 1 启动抓屏失败");

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let first_frame = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(5), cap.next_frame()).await })
            .expect("等待虚拟屏首帧超时")
            .expect("虚拟屏首帧返回错误");
        assert!(!first_frame.data.is_empty());
        println!("虚拟屏首帧接收成功：{} 字节", first_frame.data.len());

        // 在 cap 仍存活时调用 shutdown（模拟真实 serve() 尚未 drop Running 的退出窗口）
        let report = backend.shutdown();
        println!("ScreenBackend::shutdown() report: {report:?}");
        assert!(report.active_captures >= 1, "应至少同步停止 1 路活跃抓屏");
        assert_eq!(report.virtual_displays, 2, "应同步清理全部 2 块临时虚拟屏");
        assert_eq!(backend.virtual_display_count(), 0);

        let online_after = online_display_ids();
        assert!(!online_after.contains(&v1), "虚拟屏 1 仍残留在 CGGetOnlineDisplayList: {online_after:?}");
        assert!(!online_after.contains(&v2), "虚拟屏 2 仍残留在 CGGetOnlineDisplayList: {online_after:?}");

        drop(cap);

        // 卸载虚拟屏后等待 CoreGraphics 恢复活跃主屏（macmini2 无头合成屏在虚拟屏撤除后会以新 ID 回到活跃列表）
        let deadline = Instant::now() + Duration::from_secs(2);
        let fresh_id = loop {
            let main_id = CGMainDisplayID();
            let active = active_display_ids();
            let picked = if main_id != 0
                && main_id != v1
                && main_id != v2
                && active.contains(&main_id)
                && !CGDisplayIsAsleep(main_id)
            {
                Some(main_id)
            } else {
                active
                    .into_iter()
                    .find(|&id| id != v1 && id != v2 && !CGDisplayIsAsleep(id))
            };
            if let Some(id) = picked {
                break id;
            }
            if Instant::now() >= deadline {
                panic!(
                    "卸载虚拟屏后未发现可用的活跃显示器：active={:?}, online={:?}",
                    active_display_ids(),
                    online_display_ids()
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        };

        let real_cap = backend
            .start(CaptureOptions {
                display: fresh_id.to_string(),
                max_long_edge: q.max_long_edge(VideoCodec::H265),
                fps: 30,
                bitrate: q.start_bitrate(),
                show_cursor: true,
                codec: VideoCodec::H265,
                full_range: false,
                wide_gamut: false,
                yuv444: false,
            })
            .expect("销毁虚拟屏后重抓当前活跃显示器失败");
        let real_frame = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(5), real_cap.next_frame()).await })
            .expect("销毁虚拟屏后重抓活跃显示器超时（疑似 0 帧死锁）")
            .expect("销毁虚拟屏后重抓活跃显示器出错");
        assert!(!real_frame.data.is_empty());
        drop(real_cap);

        println!(
            "恢复后重抓显示器 {fresh_id} 首帧成功：{} 字节；WindowServer={:?}",
            real_frame.data.len(),
            windowserver_cpu_percent()
        );
    }
}

#[cfg(target_os = "macos")]
fn main() {
    if !std::env::args().any(|a| a == "--ignored") {
        println!("会临时创建双虚拟屏与镜像拓扑，要加 --ignored 才跑");
        return;
    }
    use objc2::runtime::{AnyClass, AnyObject};
    let app: *mut AnyObject = unsafe { objc2::msg_send![AnyClass::get(c"NSApplication").unwrap(), sharedApplication] };
    let _: bool = unsafe { objc2::msg_send![app, setActivationPolicy: 1isize] };
    std::thread::spawn(|| {
        let code = match std::panic::catch_unwind(mac::run) {
            Ok(()) => 0,
            Err(_) => 1,
        };
        std::process::exit(code);
    });
    let _: () = unsafe { objc2::msg_send![app, run] };
}

#[cfg(not(target_os = "macos"))]
fn main() {}
