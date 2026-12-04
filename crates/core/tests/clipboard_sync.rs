//! 不开远程画面也能独立双向同步剪贴板（零视频捕获、零画面流量）端到端测试。
#![cfg(feature = "host")]

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow};
use iroh::{EndpointAddr, TransportAddr};
use p2pcli_core::host::{BoxFuture, Decision, HostDelegate, HostEvent, IncomingRequest};
use p2pcli_core::node::{Node, NodeConfig};
use p2pcli_core::screen::{CaptureOptions, DisplayInfo, InputEvent, ScreenBackend, ScreenCapture};
use p2pcli_core::screen_clip::{ClipContent, ClipPlatform, ClipSource, INLINE_EACH};
use tokio::time::timeout;

struct AutoDelegate;

impl HostDelegate for AutoDelegate {
    fn approve(&self, _: IncomingRequest) -> BoxFuture<Decision> {
        Box::pin(async { Decision::Allow { trust: false } })
    }
    fn event(&self, _ev: HostEvent) {}
}

#[derive(Default)]
struct FakeClip {
    count: AtomicU64,
    ours: AtomicU64,
    content: Mutex<ClipContent>,
    lazy_formats: Mutex<Vec<(String, Vec<u8>)>>,
    written: Mutex<Option<Arc<dyn ClipSource>>>,
}

impl FakeClip {
    fn copy_text(&self, text: &str) {
        *self.content.lock().unwrap() = ClipContent {
            formats: vec![("text".into(), Some(text.as_bytes().to_vec()))],
            files: vec![],
        };
        self.lazy_formats.lock().unwrap().clear();
        self.count.fetch_add(1, Ordering::SeqCst);
    }

    fn copy_lazy_format(&self, key: &str, bytes: Vec<u8>) {
        *self.content.lock().unwrap() = ClipContent {
            formats: vec![(key.into(), None)],
            files: vec![],
        };
        *self.lazy_formats.lock().unwrap() = vec![(key.to_string(), bytes)];
        self.count.fetch_add(1, Ordering::SeqCst);
    }

    fn copy_files(&self, files: Vec<PathBuf>) {
        *self.content.lock().unwrap() = ClipContent { formats: vec![], files };
        self.lazy_formats.lock().unwrap().clear();
        self.count.fetch_add(1, Ordering::SeqCst);
    }

    fn written(&self) -> Option<Arc<dyn ClipSource>> {
        self.written.lock().unwrap().clone()
    }
}

impl ClipPlatform for FakeClip {
    fn change_count(&self) -> u64 {
        self.count.load(Ordering::SeqCst)
    }

    fn is_ours(&self) -> bool {
        self.ours.load(Ordering::SeqCst) == self.change_count()
    }

    fn read(&self) -> Result<ClipContent> {
        Ok(self.content.lock().unwrap().clone())
    }

    fn read_format(&self, key: &str) -> Result<Vec<u8>> {
        if let Some(d) = self
            .content
            .lock()
            .unwrap()
            .formats
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, d)| d.clone())
        {
            return Ok(d);
        }
        self.lazy_formats
            .lock()
            .unwrap()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, d)| d.clone())
            .ok_or_else(|| anyhow!("missing format {key}"))
    }

    fn write(&self, source: Arc<dyn ClipSource>) -> Result<()> {
        *self.written.lock().unwrap() = Some(source);
        *self.content.lock().unwrap() = ClipContent::default();
        let n = self.count.fetch_add(1, Ordering::SeqCst) + 1;
        self.ours.store(n, Ordering::SeqCst);
        Ok(())
    }
}

struct ClipboardOnlyBackend {
    clip: Option<Arc<FakeClip>>,
    video_captures: Arc<AtomicUsize>,
    display_queries: Arc<AtomicUsize>,
}

impl ScreenBackend for ClipboardOnlyBackend {
    fn displays(&self) -> Result<Vec<DisplayInfo>> {
        self.display_queries.fetch_add(1, Ordering::SeqCst);
        Ok(vec![])
    }

    fn check_capture(&self) -> Result<()> {
        Ok(())
    }

    fn check_control(&self) -> Result<()> {
        Ok(())
    }

    fn start(&self, _opts: CaptureOptions) -> Result<Arc<dyn ScreenCapture>> {
        self.video_captures.fetch_add(1, Ordering::SeqCst);
        anyhow::bail!("standalone clipboard sync must not start video capture")
    }

    fn inject(&self, _display: &str, _ev: &InputEvent) -> Result<()> {
        Ok(())
    }

    fn clipboard(&self) -> Option<Arc<dyn ClipPlatform>> {
        self.clip.clone().map(|c| c as Arc<dyn ClipPlatform>)
    }
}

fn direct_addr(node: &Node) -> EndpointAddr {
    let port = node
        .endpoint
        .bound_sockets()
        .into_iter()
        .find(|s| s.is_ipv4())
        .expect("v4 bound socket")
        .port();
    EndpointAddr::from_parts(node.id(), [TransportAddr::Ip(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port))])
}

async fn start_node(name: &str, dir: &std::path::Path) -> Arc<Node> {
    let cfg = NodeConfig {
        data_dir: dir.join(name),
        device_name: Some(name.into()),
        bind_ip: Some(Ipv4Addr::LOCALHOST.into()),
        offline: true,
        ..Default::default()
    };
    Node::start(cfg, Arc::new(AutoDelegate)).await.unwrap()
}

async fn wait_until<T>(mut check: impl FnMut() -> Option<T>) -> T {
    timeout(Duration::from_secs(6), async {
        loop {
            if let Some(val) = check() {
                return val;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("timed out waiting for clipboard condition")
}

#[tokio::test]
async fn standalone_clipboard_sync_works_without_video_and_handles_text_image_files_and_pause() {
    let root = std::env::temp_dir().join(format!("p2pcli-standalone-clip-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let host_clip = Arc::new(FakeClip::default());
    let client_clip = Arc::new(FakeClip::default());
    let video_captures = Arc::new(AtomicUsize::new(0));
    let display_queries = Arc::new(AtomicUsize::new(0));

    let host_a = start_node("host-a", &root).await;
    host_a.host.set_screen_backend(Arc::new(ClipboardOnlyBackend {
        clip: Some(host_clip.clone()),
        video_captures: video_captures.clone(),
        display_queries: display_queries.clone(),
    }));
    let host_no_clip = start_node("host-no-clip", &root).await;
    let client = start_node("client", &root).await;

    // 1. 不支持剪贴板的节点不宣告 capability，打开会优雅报错
    let pw_no = host_no_clip.host.password();
    let remote_no = Arc::new(
        client
            .connect_addr(direct_addr(&host_no_clip), Some(pw_no))
            .await
            .unwrap(),
    );
    assert!(!remote_no.supports_clipboard_sync());
    assert!(remote_no.open_clipboard_sync(client_clip.clone()).await.is_err());

    // 2. 支持独立剪贴板的节点成功建立同步（零画面抓取）
    let pw = host_a.host.password();
    let remote = Arc::new(client.connect_addr(direct_addr(&host_a), Some(pw)).await.unwrap());
    assert!(remote.supports_clipboard_sync());

    let clip_client = remote.open_clipboard_sync(client_clip.clone()).await.unwrap();
    assert!(!clip_client.is_finished());

    // 3. 双向文字：Host -> Client
    host_clip.copy_text("host-clipboard-你好");
    let src = wait_until(|| {
        client_clip
            .written()
            .filter(|s| s.offer().format("text").is_some())
    })
    .await;
    assert_eq!(src.format("text").unwrap(), b"host-clipboard-\xe4\xbd\xa0\xe5\xa5\xbd");
    // 不能回声发回 Host
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(host_clip.written().is_none());

    // Client -> Host
    client_clip.copy_text("client-clipboard-reply");
    let src2 = wait_until(|| host_clip.written()).await;
    assert_eq!(src2.format("text").unwrap(), b"client-clipboard-reply");

    // 4. 双向超大懒加载格式（> INLINE_EACH，通过 ScreenClip Get/Put 传）
    let big_png: Vec<u8> = (0..(INLINE_EACH + 64 * 1024)).map(|i| (i % 251) as u8).collect();
    host_clip.copy_lazy_format("png", big_png.clone());
    let src_lazy_c = wait_until(|| {
        client_clip
            .written()
            .filter(|s| s.offer().has_lazy() && s.offer().format("png").is_some())
    })
    .await;
    let src_lazy_c_clone = src_lazy_c.clone();
    let got_png = tokio::task::spawn_blocking(move || src_lazy_c_clone.format("png").unwrap())
        .await
        .unwrap();
    assert_eq!(got_png, big_png);

    let big_png_2: Vec<u8> = (0..(INLINE_EACH + 32 * 1024)).map(|i| ((i * 7) % 251) as u8).collect();
    client_clip.copy_lazy_format("png", big_png_2.clone());
    let src_lazy_h = wait_until(|| {
        host_clip
            .written()
            .filter(|s| s.offer().has_lazy() && s.offer().format("png").is_some())
    })
    .await;
    let src_lazy_h_clone = src_lazy_h.clone();
    let got_png_2 = tokio::task::spawn_blocking(move || src_lazy_h_clone.format("png").unwrap())
        .await
        .unwrap();
    assert_eq!(got_png_2, big_png_2);

    // 5. 双向文件与目录同步
    let src_dir = root.join("host_files").join("bundle");
    std::fs::create_dir_all(src_dir.join("nested")).unwrap();
    std::fs::write(src_dir.join("hello.txt"), b"file-from-host").unwrap();
    std::fs::write(src_dir.join("nested").join("data.bin"), vec![0x5a; 4096]).unwrap();
    host_clip.copy_files(vec![src_dir.clone()]);
    let file_src_c = wait_until(|| {
        client_clip
            .written()
            .filter(|s| !s.offer().files.is_empty())
    })
    .await;
    let downloaded_c = tokio::task::spawn_blocking(move || file_src_c.download().unwrap())
        .await
        .unwrap();
    assert_eq!(downloaded_c.len(), 1);
    assert_eq!(
        std::fs::read(downloaded_c[0].join("hello.txt")).unwrap(),
        b"file-from-host"
    );
    assert_eq!(
        std::fs::read(downloaded_c[0].join("nested").join("data.bin")).unwrap(),
        vec![0x5a; 4096]
    );

    let client_file = root.join("client_file.txt");
    std::fs::write(&client_file, b"file-from-client").unwrap();
    client_clip.copy_files(vec![client_file]);
    let file_src_h = wait_until(|| {
        host_clip
            .written()
            .filter(|s| !s.offer().files.is_empty() && s.offer().files[0].name == "client_file.txt")
    })
    .await;
    let downloaded_h = tokio::task::spawn_blocking(move || file_src_h.download().unwrap())
        .await
        .unwrap();
    assert_eq!(std::fs::read(&downloaded_h[0]).unwrap(), b"file-from-client");

    // 6. 暂停时屏蔽广播与写入，恢复后照常生效
    clip_client.set_paused(true);
    assert!(clip_client.is_paused());
    host_clip.copy_text("paused-host-msg");
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert_eq!(
        client_clip.written().and_then(|s| s.offer().format("text").and_then(|f| f.data.clone())),
        None
    );

    clip_client.set_paused(false);
    assert!(!clip_client.is_paused());
    host_clip.copy_text("resumed-host-msg");
    let resumed_src = wait_until(|| {
        client_clip
            .written()
            .filter(|s| s.offer().format("text").is_some())
    })
    .await;
    assert_eq!(resumed_src.format("text").unwrap(), b"resumed-host-msg");

    // 7. 关闭清理后停止，全程零画面抓取
    clip_client.stop();
    wait_until(|| clip_client.is_finished().then_some(())).await;
    assert_eq!(video_captures.load(Ordering::SeqCst), 0);
    assert_eq!(display_queries.load(Ordering::SeqCst), 0);

    host_a.shutdown().await;
    host_no_clip.shutdown().await;
    client.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
}
