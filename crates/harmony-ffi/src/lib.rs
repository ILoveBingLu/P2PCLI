//! 鸿蒙（HarmonyOS NEXT）的 ArkTS 调的 Rust 接口。
//!
//! 连接、协议、会话、传文件都用 mobile-ffi（和安卓、iOS 同一份），这里只把它用 N-API 导出给 ArkTS：
//! - 数据一律转成 JSON 字符串交过去，ArkTS 那边 JSON.parse，字段名和桌面前端一样是下划线命名；
//!   类型声明在 mobile/harmony/entry/src/main/cpp/types/libp2pcli/index.d.ts
//! - 会等网络的方法返回 Promise，在 Rust 自己的线程上跑，不卡界面
//! - 回调（设备列表变了、终端输出）从 Rust 的线程经线程安全函数交回 ArkTS 的主线程
//! - 出错时抛的 Error.message 也是 JSON：{"kind":"rejected","reason":"need_password","detail":"…"}
//!
//! 64 位整数（连接编号、传输编号）在 ArkTS 里都是 number：数值都很小，不会丢精度。

mod screen;

use std::sync::{Arc, OnceLock};

use napi_derive_ohos::napi;
use napi_ohos::bindgen_prelude::{Int16Array, Result, Uint8Array};
use napi_ohos::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi_ohos::{Error, Status};
use p2pcli_mobile as ffi;
use serde::Serialize;
use serde_json::json;

/// ArkTS 传进来的回调：收一个字符串（事件的 JSON）
type StrCallback = ThreadsafeFunction<String, (), String, Status, false>;
/// 终端输出：收原始字节
type BytesCallback = ThreadsafeFunction<Uint8Array, (), Uint8Array, Status, false>;
/// 远程画面的声音：收一段 PCM（48 kHz、立体声、左右交错的 16 位整数）
type PcmCallback = ThreadsafeFunction<Int16Array, (), Int16Array, Status, false>;

fn to_json<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}

/// Rust 的错误转成 ArkTS 的 Error，message 是 JSON，界面按 kind、reason 决定怎么提示
fn err(e: ffi::P2pError) -> Error {
    let v = match &e {
        ffi::P2pError::Rejected { reason, detail } => json!({ "kind": "rejected", "reason": reason, "detail": detail }),
        ffi::P2pError::Disconnected => json!({ "kind": "disconnected", "detail": e.to_string() }),
        ffi::P2pError::Failed { detail } => json!({ "kind": "failed", "detail": detail }),
    };
    Error::new(Status::GenericFailure, v.to_string())
}

fn bad_input(e: impl std::fmt::Display) -> Error {
    Error::new(Status::InvalidArg, json!({ "kind": "failed", "detail": e.to_string() }).to_string())
}

/// 后台变化交给 ArkTS：都走同一个回调，按 type 区分
struct Events(StrCallback);

impl Events {
    fn send(&self, v: serde_json::Value) {
        self.0.call(v.to_string(), ThreadsafeFunctionCallMode::NonBlocking);
    }
}

impl ffi::AppListener for Events {
    fn on_overview_changed(&self) {
        self.send(json!({ "type": "overview_changed" }));
    }
    fn on_disconnected(&self, conn_id: u64, reason: String) {
        self.send(json!({ "type": "disconnected", "conn_id": conn_id, "reason": reason }));
    }
    fn on_transfers_changed(&self, transfers: Vec<ffi::TransferView>) {
        self.send(json!({ "type": "transfers", "transfers": transfers }));
    }
    fn on_file_request(&self, request: ffi::FileRequestView) {
        self.send(json!({ "type": "file_request", "request": request }));
    }
    fn on_file_request_cancelled(&self, id: u64) {
        self.send(json!({ "type": "file_request_cancelled", "id": id }));
    }
}

/// 一个终端的输出和结束
struct TermEvents {
    output: BytesCallback,
    closed: StrCallback,
}

impl ffi::TerminalListener for TermEvents {
    fn on_output(&self, data: Vec<u8>) {
        self.output.call(Uint8Array::new(data), ThreadsafeFunctionCallMode::NonBlocking);
    }
    fn on_closed(&self, exit_code: Option<u32>, reason: Option<String>) {
        let v = json!({ "exit_code": exit_code, "reason": reason });
        self.closed.call(v.to_string(), ThreadsafeFunctionCallMode::NonBlocking);
    }
}

/// 对方电脑的声音：Rust 解好的 f32 转成 16 位整数交给 ArkTS 的 AudioRenderer 播。
/// 转成整数是为了让过线程、进 ArkTS 的数据少一半，播放器用 S16LE 正好直接写
struct AudioEvents {
    pcm: PcmCallback,
    closed: StrCallback,
}

impl ffi::ScreenAudioListener for AudioEvents {
    fn on_pcm(&self, pcm: Vec<f32>) {
        // -1~1 对应 16 位满幅；超出的先夹住（as 转换本身也是饱和的，不会翻成反向的爆音）
        let out: Vec<i16> = pcm.into_iter().map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).collect();
        self.pcm.call(Int16Array::new(out), ThreadsafeFunctionCallMode::NonBlocking);
    }
    fn on_audio_closed(&self, reason: Option<String>) {
        self.closed.call(json!({ "reason": reason }).to_string(), ThreadsafeFunctionCallMode::NonBlocking);
    }
}

/// 启动：读身份、连牵线服务器、开始局域网发现。config 是 MobileConfig 的 JSON；
/// on_event 收后台变化（JSON，type 是 overview_changed、disconnected、transfers、file_request、file_request_cancelled）
#[napi]
pub async fn start(config: String, on_event: StrCallback) -> Result<P2p> {
    let config: ffi::MobileConfig = serde_json::from_str(&config).map_err(bad_input)?;
    let listener: Arc<dyn ffi::AppListener> = Arc::new(Events(on_event));
    // 启动会阻塞到网络起来：放到阻塞线程上
    let inner = napi_ohos::tokio::task::spawn_blocking(move || ffi::P2p::start(config, listener))
        .await
        .map_err(bad_input)?
        .map_err(err)?;
    Ok(P2p { inner })
}

/// 扫出来的不是 P2PCLI 的二维码时返回 null；是的话返回 PairInfo 的 JSON
/// 把对方电脑上的路径变成能直接贴进命令行的样子；platform 是对方的系统
#[napi]
pub fn shell_quote(path: String, platform: String) -> String {
    ffi::shell_quote(path, platform)
}

#[napi]
pub fn parse_pair_link(text: String) -> Option<String> {
    ffi::parse_pair_link(text).map(|p| to_json(&p))
}

/// 是不是别人分享的会话（p2pcli://share?...，一段话里能找到就算）：是的话整段交给 connect
#[napi]
pub fn is_share_link(text: String) -> bool {
    ffi::is_share_link(text)
}

/// 是不是中继口令（p2pcli://relay?...，一段话里能找到就算）
#[napi]
pub fn is_relay_link(text: String) -> bool {
    ffi::is_relay_link(text)
}

/// 解析中继口令，返回 MobileRelay 的 JSON；不是中继口令时抛错
#[napi]
pub fn parse_relay_link_text(text: String) -> Result<String> {
    ffi::parse_relay_link_text(text).map(|r| to_json(&r)).map_err(err)
}

/// 把一个中继（MobileRelay 的 JSON）做成分享口令
#[napi]
pub fn relay_share_link(relay: String) -> Result<String> {
    let r: ffi::MobileRelay = serde_json::from_str(&relay).map_err(bad_input)?;
    ffi::relay_share_link(r).map_err(err)
}

#[napi]
pub struct P2p {
    inner: Arc<ffi::P2p>,
}

#[napi]
impl P2p {
    /// Overview 的 JSON：本机、牵线服务器状态、设备列表、附近设备
    #[napi]
    pub fn overview(&self) -> String {
        to_json(&self.inner.overview())
    }

    #[napi]
    pub async fn scan_nearby(&self) -> Result<String> {
        self.inner.scan_nearby().await.map(|v| to_json(&v)).map_err(err)
    }

    /// 连一台设备：target 是设备码或公钥。返回 Connected 的 JSON
    #[napi]
    pub async fn connect(&self, target: String, password: Option<String>) -> Result<String> {
        self.inner.connect(target, password).await.map(|v| to_json(&v)).map_err(err)
    }

    #[napi]
    pub fn disconnect(&self, conn_id: i64) {
        self.inner.disconnect(conn_id as u64);
    }

    #[napi]
    pub async fn list_sessions(&self, conn_id: i64) -> Result<String> {
        self.inner.list_sessions(conn_id as u64).await.map(|v| to_json(&v)).map_err(err)
    }

    #[napi]
    pub async fn end_session(&self, conn_id: i64, session_id: String) -> Result<()> {
        self.inner.end_session(conn_id as u64, session_id).await.map_err(err)
    }

    /// 对方电脑能不能分享会话
    #[napi]
    pub fn supports_session_share(&self, conn_id: i64) -> bool {
        self.inner.supports_session_share(conn_id as u64)
    }

    /// 分享自己开的一个会话：返回 ShareLinkView 的 JSON，链接只能用一次、10 分钟内有效
    #[napi]
    pub async fn share_session(&self, conn_id: i64, session_id: String) -> Result<String> {
        self.inner.share_session(conn_id as u64, session_id).await.map(|v| to_json(&v)).map_err(err)
    }

    /// 这个会话的分享：SessionShareView 数组的 JSON
    #[napi]
    pub async fn session_shares(&self, conn_id: i64, session_id: String) -> Result<String> {
        self.inner.session_shares(conn_id as u64, session_id).await.map(|v| to_json(&v)).map_err(err)
    }

    #[napi]
    pub async fn revoke_session_share(&self, conn_id: i64, session_id: String, share_id: String) -> Result<()> {
        self.inner.revoke_session_share(conn_id as u64, session_id, share_id).await.map_err(err)
    }

    #[napi]
    pub async fn choose_agent_option(&self, conn_id: i64, session_id: String, approval_id: String, option_id: i64) -> Result<()> {
        self.inner
            .choose_agent_option(conn_id as u64, session_id, approval_id, option_id as u64)
            .await
            .map_err(err)
    }

    /// 对方电脑上装了哪些命令行 AI：InstalledAgentView 数组的 JSON
    #[napi]
    pub async fn installed_agents(&self, conn_id: i64, refresh: bool) -> Result<String> {
        self.inner.installed_agents(conn_id as u64, refresh).await.map(|v| to_json(&v)).map_err(err)
    }

    /// 在会话里启动一个命令行 AI（会话要停在空闲的命令提示符）
    #[napi]
    pub async fn launch_agent(&self, conn_id: i64, session_id: String, kind: String, allow_bypass: bool) -> Result<()> {
        self.inner.launch_agent(conn_id as u64, session_id, kind, allow_bypass).await.map_err(err)
    }

    /// 对方电脑上某个目录的子目录：DirListingView 的 JSON；路径空着是用户目录
    #[napi]
    pub async fn list_dir(&self, conn_id: i64, path: String) -> Result<String> {
        self.inner.list_dir(conn_id as u64, path).await.map(|v| to_json(&v)).map_err(err)
    }

    /// 让会话切到这个目录（会话要停在空闲的命令提示符）
    #[napi]
    pub async fn change_dir(&self, conn_id: i64, session_id: String, path: String) -> Result<()> {
        self.inner.change_dir(conn_id as u64, session_id, path).await.map_err(err)
    }

    /// 打开终端：session_id 为空是新建。on_output 收终端输出的原始字节；
    /// on_closed 收 {"exit_code":…,"reason":…}（程序退出时有 exit_code，连接断了时有 reason）
    #[napi]
    pub async fn open_terminal(
        &self,
        conn_id: i64,
        session_id: Option<String>,
        cols: u32,
        rows: u32,
        on_output: BytesCallback,
        on_closed: StrCallback,
    ) -> Result<Terminal> {
        let listener: Arc<dyn ffi::TerminalListener> = Arc::new(TermEvents { output: on_output, closed: on_closed });
        let inner = self
            .inner
            .open_terminal(conn_id as u64, session_id, cols.min(u16::MAX as u32) as u16, rows.min(u16::MAX as u32) as u16, listener)
            .await
            .map_err(err)?;
        Ok(Terminal { inner })
    }

    /// 在后台发文件，返回传输编号；进度从 on_event 的 transfers 来
    #[napi]
    pub fn send_files(&self, target: String, paths: Vec<String>) -> Result<String> {
        self.inner.send_files(target, paths).map_err(err)
    }

    #[napi]
    pub fn transfers(&self) -> String {
        to_json(&self.inner.transfers())
    }

    #[napi]
    pub fn respond_files(&self, id: i64, accept: bool) {
        self.inner.respond_files(id as u64, accept);
    }

    #[napi]
    pub fn set_device_remark(&self, endpoint_id: String, remark: String) -> Result<()> {
        self.inner.set_device_remark(endpoint_id, remark).map_err(err)
    }

    /// 给会话起备注，空字符串是去掉备注
    #[napi]
    pub fn set_session_remark(&self, endpoint_id: String, session_id: String, remark: String) -> Result<()> {
        self.inner.set_session_remark(endpoint_id, session_id, remark).map_err(err)
    }

    /// 请连着的电脑把本机记成受信设备（互相信任）
    #[napi]
    pub async fn request_trust(&self, conn_id: i64) -> Result<()> {
        self.inner.request_trust(conn_id as u64).await.map_err(err)
    }

    /// 订阅推送：sub 是 MobilePushSubscription 的 JSON（{service, token, live, lang}），空着是退订
    #[napi]
    pub async fn push_subscribe(&self, conn_id: i64, sub: Option<String>) -> Result<()> {
        let sub = match sub {
            Some(s) => Some(serde_json::from_str::<ffi::MobilePushSubscription>(&s).map_err(bad_input)?),
            None => None,
        };
        self.inner.push_subscribe(conn_id as u64, sub).await.map_err(err)
    }

    #[napi]
    pub fn forget_device(&self, endpoint_id: String) -> Result<()> {
        self.inner.forget_device(endpoint_id).map_err(err)
    }

    #[napi]
    pub fn refresh_devices(&self) {
        self.inner.refresh_devices();
    }

    /// SettingsView 的 JSON
    #[napi]
    pub fn settings(&self) -> String {
        to_json(&self.inner.settings())
    }

    /// 保存设置并马上生效；settings 是 MobileSettings 的 JSON
    #[napi]
    pub async fn save_settings(&self, settings: String) -> Result<()> {
        let s: ffi::MobileSettings = serde_json::from_str(&settings).map_err(bad_input)?;
        self.inner.save_settings(s).await.map_err(err)
    }

    /// 中继页：MobileRelayPool 的 JSON（自己的列表、连过的设备共享来的、官方中继开没开）
    #[napi]
    pub fn relay_pool(&self) -> String {
        to_json(&self.inner.relay_pool())
    }

    /// 保存自己的中继列表并马上生效；entries 是 MobileRelay 数组的 JSON
    #[napi]
    pub async fn save_relay_pool(&self, include_official: bool, entries: String) -> Result<()> {
        let list: Vec<ffi::MobileRelay> = serde_json::from_str(&entries).map_err(bad_input)?;
        self.inner.save_relay_pool(include_official, list).await.map_err(err)
    }

    /// 导入一个中继口令（扫码、粘贴），返回导入的 MobileRelay 的 JSON
    #[napi]
    pub async fn import_relay_link(&self, text: String) -> Result<String> {
        self.inner.import_relay_link(text).await.map(|r| to_json(&r)).map_err(err)
    }

    /// 测一遍中继：MobileRelayProbe 数组的 JSON
    #[napi]
    pub async fn probe_relays(&self) -> String {
        to_json(&self.inner.probe_relays().await)
    }

    /// 检测手机自己的网络，要几秒：NetCheck 的 JSON
    #[napi]
    pub async fn check_network(&self) -> Result<String> {
        self.inner.check_network().await.map(|r| to_json(&r)).map_err(err)
    }

    /// 不用某个共享来的中继了
    #[napi]
    pub async fn remove_shared_relay(&self, url: String) -> bool {
        self.inner.remove_shared_relay(url).await
    }

    #[napi]
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    /// 对方能不能远程控制（新版本的 macOS、Windows）
    #[napi]
    pub fn supports_screen(&self, conn_id: i64) -> bool {
        self.inner.supports_screen(conn_id as u64)
    }

    /// 连接详情：ConnStatsView 的 JSON（线路、两头地址、收发字节和丢包计数、对方的版本和系统）
    #[napi]
    pub fn conn_stats(&self, conn_id: i64) -> Result<String> {
        self.inner.conn_stats(conn_id as u64).map(|s| to_json(&s)).map_err(err)
    }

    /// 开始看对方的画面：对方点了同意才返回。quality 是 sharp、balanced、smooth。
    /// on_event 收状态（JSON，type 是 config、first_frame、cursor、cursor_shape、paused、resumed、switched、stats、closed）；
    /// 画面不经过 ArkTS：Rust 直接喂给系统解码器，画到 set_surface 给的 XComponent 上
    #[napi]
    pub async fn open_screen(&self, conn_id: i64, quality: String, on_event: StrCallback) -> Result<ScreenSession> {
        let quality: ffi::ScreenQuality = serde_json::from_value(json!(quality)).map_err(bad_input)?;
        let on_event = Arc::new(on_event);
        // 解码器先建好（第一帧可能比 open_screen 返回还早到），要关键帧时找后面才有的 ScreenView
        let view: Arc<OnceLock<Arc<ffi::ScreenView>>> = Arc::new(OnceLock::new());
        let v = view.clone();
        let ev = on_event.clone();
        let decoder = screen::Decoder::new(
            Box::new(move || {
                if let Some(v) = v.get() {
                    v.request_keyframe();
                }
            }),
            Box::new(move |w, h| {
                ev.call(json!({ "type": "unsupported", "width": w, "height": h }).to_string(), ThreadsafeFunctionCallMode::NonBlocking);
            }),
        );
        let ev = on_event.clone();
        let listener: Arc<dyn ffi::ScreenListener> = Arc::new(screen::Events {
            decoder: decoder.clone(),
            emit: Box::new(move |v| {
                ev.call(v.to_string(), ThreadsafeFunctionCallMode::NonBlocking);
            }),
            saw_frame: Default::default(),
        });
        let inner = self
            .inner
            .open_screen(conn_id as u64, quality, true, screen::Decoder::supported_codecs(), listener)
            .await
            .map_err(err)?;
        let _ = view.set(inner.clone());
        Ok(ScreenSession { inner, decoder })
    }
}

/// 一路正在看的远程画面
#[napi]
pub struct ScreenSession {
    inner: Arc<ffi::ScreenView>,
    decoder: Arc<screen::Decoder>,
}

#[napi]
impl ScreenSession {
    /// ScreenStartedView 的 JSON：屏幕列表、正在看哪块、能不能操作、能不能直接输入文字、能不能传声音
    #[napi]
    pub fn started(&self) -> String {
        to_json(&self.inner.started())
    }

    /// XComponent 的 Surface 建好了（surfaceId，十进制字符串）或者没了（null）
    #[napi]
    pub fn set_surface(&self, surface_id: Option<String>) -> Result<()> {
        let id = match surface_id {
            Some(s) => Some(s.parse::<u64>().map_err(bad_input)?),
            None => None,
        };
        self.decoder.set_surface(id);
        Ok(())
    }

    /// 发一个键鼠事件：ScreenInput 的 JSON，比如 {"k":"move","x":0.5,"y":0.5}、
    /// {"k":"button","button":"left","down":true,"x":…,"y":…}、{"k":"wheel","dx":…,"dy":…,"x":…,"y":…}
    #[napi]
    pub fn send(&self, input: String) -> Result<()> {
        let input: ffi::ScreenInput = serde_json::from_str(&input).map_err(bad_input)?;
        self.inner.send(input);
        Ok(())
    }

    /// 打一段字；modifiers 是按住的修饰键（ControlLeft、AltLeft、MetaLeft、ShiftLeft）
    #[napi]
    pub fn type_text(&self, text: String, modifiers: Vec<String>) {
        self.inner.type_text(text, modifiers);
    }

    /// 按一下某个键（Escape、Tab、Backspace、ArrowLeft……）
    #[napi]
    pub fn tap_key(&self, code: String, modifiers: Vec<String>) {
        self.inner.tap_key(code, modifiers);
    }

    #[napi]
    pub fn switch_display(&self, display: String) {
        self.inner.switch_display(display);
    }

    #[napi]
    pub fn set_quality(&self, quality: String) -> Result<()> {
        let quality: ffi::ScreenQuality = serde_json::from_value(json!(quality)).map_err(bad_input)?;
        self.inner.set_quality(quality);
        Ok(())
    }

    /// 开声音：对方电脑这才开始抓系统声音。on_pcm 收约 20 毫秒一段的 PCM（48 kHz、立体声、左右交错的 16 位整数）；
    /// on_closed 收 {"reason":…}：声音断了（reason 有值是出错或连接断了）。自己调 stop_audio 关掉时不回调。
    /// 对方传不了声音（started 里 audio 为假）时抛错
    #[napi]
    pub fn start_audio(&self, on_pcm: PcmCallback, on_closed: StrCallback) -> Result<()> {
        let listener: Arc<dyn ffi::ScreenAudioListener> = Arc::new(AudioEvents { pcm: on_pcm, closed: on_closed });
        self.inner.start_audio(listener).map_err(err)
    }

    /// 关声音：对方电脑停止抓声音
    #[napi]
    pub fn stop_audio(&self) {
        self.inner.stop_audio();
    }

    /// 切回前台：解码器重来，要一个关键帧
    #[napi]
    pub fn resume(&self) {
        self.decoder.reset();
    }

    /// 不看了：对方停发，解码器、显示的地方都放开
    #[napi]
    pub fn stop(&self) {
        self.inner.stop();
        self.decoder.set_surface(None);
    }
}

#[napi]
pub struct Terminal {
    inner: Arc<ffi::Terminal>,
}

#[napi]
impl Terminal {
    /// 对方电脑上的会话编号：关掉终端以后还能用它接回来
    #[napi]
    pub fn session_id(&self) -> String {
        self.inner.session_id()
    }

    /// 键盘、按键条打的字节，原样发过去
    #[napi]
    pub fn write(&self, data: Uint8Array) {
        self.inner.write(data.to_vec());
    }

    #[napi]
    pub fn write_text(&self, text: String) {
        self.inner.write(text.into_bytes());
    }

    #[napi]
    pub fn resize(&self, cols: u32, rows: u32) {
        self.inner.resize(cols.min(u16::MAX as u32) as u16, rows.min(u16::MAX as u32) as u16);
    }

    /// 关掉手机上的这个终端；对方电脑上的会话接着跑
    #[napi]
    pub fn detach(&self) {
        self.inner.detach();
    }
}
