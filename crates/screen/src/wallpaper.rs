//! 本机桌面壁纸的小图：配对过的设备在首页卡片上显示这台电脑的样子。
//!
//! 三个系统各自找到壁纸文件，缩成最宽 640 像素的 JPEG。按文件的路径、大小、修改时间算一个标记，
//! 壁纸没换就直接用上次缩好的，对方带着同一个标记来问时不用再传一遍。
//! 只读系统记的壁纸文件，不截屏。找不到（纯色背景、没有图片的动态壁纸、没有桌面的系统）就是没有，
//! 对方显示按系统区分的渐变。

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

/// 小图最宽多少像素：首页卡片两倍分辨率也够用
const MAX_WIDTH: u32 = 640;
const MAX_HEIGHT: u32 = 400;
const JPEG_QUALITY: u8 = 72;
/// 壁纸原图太大的不读（防止误读到别的大文件）。Mac 系统自带的动态壁纸是一个 HEIC 里装几十张图，
/// 像 Catalina.heic 有 120 多 MB，交给系统的 sips 只取一张缩小，不在进程里解，所以放宽
const MAX_SOURCE: u64 = if cfg!(target_os = "macos") { 512 * 1024 * 1024 } else { 64 * 1024 * 1024 };
/// 在进程里直接解的图最大多少，再大的 Mac 上交给 sips
#[cfg(target_os = "macos")]
const MAX_DECODE: u64 = 64 * 1024 * 1024;

/// 一张缩好的壁纸：标记（壁纸换了才变）和 JPEG
#[derive(Clone, Debug)]
pub struct WallpaperThumb {
    pub tag: String,
    pub jpeg: Vec<u8>,
}

static CACHE: Mutex<Option<WallpaperThumb>> = Mutex::new(None);

/// 读本机壁纸的小图。会读文件、解码、缩放，别在异步任务里直接调
/// fresh：对方手动刷新了，不用上次缩好的，重新读一遍
pub fn thumbnail(fresh: bool) -> Option<WallpaperThumb> {
    let path = source_path()?;
    #[cfg(target_os = "macos")]
    if protected(&path) {
        tracing::debug!("壁纸在受系统权限保护的目录里，不读");
        return None;
    }
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_SOURCE {
        return None;
    }
    let tag = stamp(&path, &meta);
    if let Some(hit) = CACHE.lock().unwrap().as_ref().filter(|c| !fresh && c.tag == tag) {
        return Some(hit.clone());
    }
    let jpeg = match encode(&path) {
        Ok(jpeg) => jpeg,
        Err(e) => {
            tracing::debug!(path = %path.display(), "壁纸缩不了：{e:#}");
            return None;
        }
    };
    let thumb = WallpaperThumb { tag, jpeg };
    *CACHE.lock().unwrap() = Some(thumb.clone());
    Some(thumb)
}

/// 路径、大小、修改时间合成的标记；不直接带路径，免得把本机的目录名发出去
fn stamp(path: &Path, meta: &std::fs::Metadata) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    meta.len().hash(&mut h);
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis()).hash(&mut h);
    format!("{:016x}", h.finish())
}

fn encode(path: &Path) -> anyhow::Result<Vec<u8>> {
    let img = decode(path)?;
    let img = img.resize(MAX_WIDTH, MAX_HEIGHT, image::imageops::FilterType::Triangle).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&img)?;
    Ok(out)
}

/// 解码壁纸。Windows 的 TranscodedWallpaper 没有扩展名，按内容认格式
#[cfg(not(target_os = "macos"))]
fn decode(path: &Path) -> anyhow::Result<image::DynamicImage> {
    Ok(image::ImageReader::open(path)?.with_guessed_format()?.decode()?)
}

/// macOS 的壁纸常是 HEIC，image 解不了：交给系统自带的 sips 先转成 JPEG 小图再读
#[cfg(target_os = "macos")]
fn decode(path: &Path) -> anyhow::Result<image::DynamicImage> {
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_DECODE);
    if small
        && let Ok(reader) = image::ImageReader::open(path).and_then(|r| r.with_guessed_format())
        && reader.format().is_some()
        && let Ok(img) = reader.decode()
    {
        return Ok(img);
    }
    let tmp = std::env::temp_dir().join(format!("p2pcli-wallpaper-{}.jpg", std::process::id()));
    let status = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg", "-Z", &(MAX_WIDTH * 2).to_string()])
        .arg(path)
        .arg("--out")
        .arg(&tmp)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    let img = if status.success() { image::open(&tmp).map_err(anyhow::Error::from) } else { Err(anyhow::anyhow!("sips 转换失败")) };
    let _ = std::fs::remove_file(&tmp);
    img
}

// ---- 各系统的壁纸在哪 ----

/// macOS：先看系统设置里记的是哪种壁纸（macOS 14 起记在 com.apple.wallpaper 的 Index.plist 里）。
/// 图片壁纸用它记的文件；航拍视频壁纸用系统给这段视频存的缩略图；Sequoia 这类自带缩略图的系统壁纸用扩展里的缩略图；
/// 别的（“Macintosh”、纯色之类）没有对应的图片，算没有——这时问 NSWorkspace 只会拿到一张默认航拍图，和屏幕上的对不上。
/// 读不到这份记录（老系统）时问 NSWorkspace
#[cfg(target_os = "macos")]
fn source_path() -> Option<PathBuf> {
    match mac_store::current() {
        Some(mac_store::Choice::Image(path)) => Some(path),
        Some(mac_store::Choice::Nothing) => None,
        Some(mac_store::Choice::AskWorkspace) | None => workspace_path(),
    }
}

#[cfg(target_os = "macos")]
mod mac_store {
    use std::path::{Path, PathBuf};

    pub enum Choice {
        /// 系统记的壁纸对应的图片
        Image(PathBuf),
        /// 图片壁纸，但记录里没找到文件：问 NSWorkspace
        AskWorkspace,
        /// 这种壁纸没有图片可用
        Nothing,
    }

    pub fn current() -> Option<Choice> {
        let base = PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support/com.apple.wallpaper");
        let index = plist::Value::from_file(base.join("Store/Index.plist")).ok()?;
        let all = index.as_dictionary()?.get("AllSpacesAndDisplays")?.as_dictionary()?;
        // 桌面和屏幕保护程序用同一个时记在 Linked 下，分开设时桌面的在 Desktop 下
        let entry = all.get("Desktop").or_else(|| all.get("Linked"))?.as_dictionary()?;
        let choice = entry.get("Content")?.as_dictionary()?.get("Choices")?.as_array()?.first()?.as_dictionary()?;
        let provider = choice.get("Provider")?.as_string()?;
        let config = choice
            .get("Configuration")
            .and_then(|v| v.as_data())
            .and_then(|d| plist::Value::from_reader(std::io::Cursor::new(d)).ok());
        let mut texts = Vec::new();
        if let Some(c) = &config {
            strings(c, &mut texts);
        }
        let kind = provider.rsplit('.').next().unwrap_or_default();
        Some(match kind {
            "image" | "dynamic" => texts
                .iter()
                .filter(|t| t.starts_with("file://"))
                .filter_map(|t| super::uri_to_path(t))
                .find(|p| p.is_file())
                .map_or(Choice::AskWorkspace, Choice::Image),
            "aerials" => aerial_thumbnail(&base, &texts).map_or(Choice::Nothing, Choice::Image),
            _ => extension_thumbnail(kind).map_or(Choice::Nothing, Choice::Image),
        })
    }

    /// 配置里所有的字符串（文件地址、航拍视频的编号都在里面，层级各版本不一样，不按位置找）
    fn strings(v: &plist::Value, out: &mut Vec<String>) {
        match v {
            plist::Value::String(s) => out.push(s.clone()),
            plist::Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
            plist::Value::Dictionary(d) => d.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }

    /// 航拍视频壁纸：系统给每段视频存了一张缩略图，文件名就是视频的编号
    fn aerial_thumbnail(base: &Path, texts: &[String]) -> Option<PathBuf> {
        let dir = base.join("aerials/thumbnails");
        texts
            .iter()
            .filter(|t| t.len() == 36 && t.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
            .map(|id| dir.join(format!("{id}.png")))
            .find(|p| p.is_file())
    }

    /// 系统自带的动态壁纸（比如 Sequoia）由各自的扩展画，有的扩展里带一张缩略图
    pub(super) fn extension_thumbnail(kind: &str) -> Option<PathBuf> {
        let mut name = kind.to_string();
        if let Some(first) = name.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        let path = PathBuf::from(format!("/System/Library/ExtensionKit/Extensions/Wallpaper{name}Extension.appex/Contents/Resources/thumbnail.heic"));
        path.is_file().then_some(path)
    }
}

/// macOS：NSWorkspace 给出主屏幕的壁纸文件。NSScreen 只能在主线程上碰
#[cfg(target_os = "macos")]
fn workspace_path() -> Option<PathBuf> {
    use objc2::MainThreadMarker;
    fn read(mtm: MainThreadMarker) -> Option<PathBuf> {
        use objc2_app_kit::{NSScreen, NSWorkspace};
        let screen = NSScreen::mainScreen(mtm)?;
        let url = NSWorkspace::sharedWorkspace().desktopImageURLForScreen(&screen)?;
        let path = url.path()?;
        Some(PathBuf::from(path.to_string()))
    }
    if let Some(mtm) = MainThreadMarker::new() {
        return read(mtm);
    }
    let mut out = None;
    dispatch2::DispatchQueue::main().exec_sync(|| {
        out = read(MainThreadMarker::new().expect("主线程"));
    });
    out
}

/// macOS 的「文件与文件夹」权限管着的目录：壁纸在这些地方时不去读，免得冒出一个
/// 「P2PCLI 想访问图片文件夹」的系统弹窗。系统自带的壁纸在 /System/Library 下，不受影响
#[cfg(target_os = "macos")]
fn protected(path: &Path) -> bool {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return false };
    ["Desktop", "Documents", "Downloads", "Pictures", "Movies", "Library/Mobile Documents"]
        .iter()
        .any(|dir| path.starts_with(home.join(dir)))
        || path.starts_with("/Volumes")
}

/// Windows：系统参数里的壁纸路径；幻灯片、Windows 聚焦之类拿不到路径时，用系统转码好的那张
#[cfg(windows)]
fn source_path() -> Option<PathBuf> {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    let mut buf = [0u16; 1024];
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    if ok {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
        if len > 0 && path.is_file() {
            return Some(path);
        }
    }
    let transcoded = PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\Themes\TranscodedWallpaper");
    transcoded.is_file().then_some(transcoded)
}

/// Linux：GNOME（gsettings，深色模式有单独一张）、KDE Plasma（配置文件）、Xfce（xfconf-query）
#[cfg(all(unix, not(target_os = "macos")))]
fn source_path() -> Option<PathBuf> {
    gnome().or_else(kde).or_else(xfce).filter(|p| p.is_file())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).stderr(std::process::Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// file:// 地址或者普通路径，转成路径
#[cfg(unix)]
fn uri_to_path(raw: &str) -> Option<PathBuf> {
    let raw = raw.trim().trim_matches('\'').trim_matches('"');
    if raw.is_empty() {
        return None;
    }
    let path = raw.strip_prefix("file://").unwrap_or(raw);
    // %20 之类的转义
    let mut bytes = Vec::with_capacity(path.len());
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&path[i + 1..i + 3], 16)
        {
            bytes.push(v);
            i += 3;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8_lossy(&bytes).into_owned()))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn gnome() -> Option<PathBuf> {
    let dark = run("gsettings", &["get", "org.gnome.desktop.interface", "color-scheme"]).is_some_and(|s| s.contains("dark"));
    let key = if dark { "picture-uri-dark" } else { "picture-uri" };
    run("gsettings", &["get", "org.gnome.desktop.background", key])
        .and_then(|s| uri_to_path(&s))
        .filter(|p| p.is_file())
        .or_else(|| run("gsettings", &["get", "org.gnome.desktop.background", "picture-uri"]).and_then(|s| uri_to_path(&s)))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn kde() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let text = std::fs::read_to_string(PathBuf::from(home).join(".config/plasma-org.kde.plasma.desktop-appletsrc")).ok()?;
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("Image="))
        .filter_map(uri_to_path)
        .find(|p| p.is_file())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn xfce() -> Option<PathBuf> {
    let props = run("xfconf-query", &["-c", "xfce4-desktop", "-l"])?;
    props
        .lines()
        .filter(|p| p.ends_with("/last-image"))
        .filter_map(|p| run("xfconf-query", &["-c", "xfce4-desktop", "-p", p]))
        .filter_map(|s| uri_to_path(&s))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 在真机上看本机壁纸读不读得到：cargo test -p p2pcli-screen wallpaper -- --ignored --nocapture
    /// Mac 上读壁纸路径要在主线程上，测试线程等不到主线程会卡住，改用 cargo run -p p2pcli-screen --example wallpaper
    #[cfg(not(target_os = "macos"))]
    #[test]
    #[ignore]
    fn reads_this_machines_wallpaper() {
        let thumb = thumbnail(false).expect("读不到本机壁纸");
        let out = std::env::temp_dir().join("p2pcli-wallpaper-test.jpg");
        std::fs::write(&out, &thumb.jpeg).unwrap();
        println!("tag={} bytes={} -> {}", thumb.tag, thumb.jpeg.len(), out.display());
        assert!(thumb.jpeg.len() > 1000);
        // 第二次直接用缓存，标记不变
        assert_eq!(thumbnail(false).unwrap().tag, thumb.tag);
    }

    /// 壁纸记录里的种类名拼成扩展的路径前，奇怪的名字不拼
    #[cfg(target_os = "macos")]
    #[test]
    fn extension_names_are_checked() {
        assert!(mac_store::extension_thumbnail("../../tmp").is_none());
        assert!(mac_store::extension_thumbnail("").is_none());
        assert_eq!(uri_to_path("file:///Users/a/Library/Application%20Support/x.heic"), Some(PathBuf::from("/Users/a/Library/Application Support/x.heic")));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn parses_file_uris() {
        assert_eq!(uri_to_path("'file:///usr/share/backgrounds/a%20b.jpg'"), Some(PathBuf::from("/usr/share/backgrounds/a b.jpg")));
        assert_eq!(uri_to_path("/home/me/x.png"), Some(PathBuf::from("/home/me/x.png")));
        assert_eq!(uri_to_path("''"), None);
    }
}
