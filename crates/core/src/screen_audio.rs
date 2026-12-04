//! 远程画面的双向声音通道（48 kHz 立体声 Opus，每 20 毫秒一包，优先级在终端和画面之间）：
//!
//! 1. **下行（被连方系统声音 → 观看方扬声器）**：被连方在 [`crate::screen::ScreenStarted::audio_token`] 给一个号，
//!    观看方开 [`crate::proto::Msg::ScreenAudio`] 流接收 Opus 包并播放；静音时关流停抓。
//! 2. **上行（观看方麦克风 → 被连方虚拟麦克风）**：被连方具备虚拟麦克风驱动且允许操作时，在
//!    [`crate::screen::ScreenStarted::mic_token`] 给一个号；观看方仅在用户手动点开麦后开
//!    [`crate::proto::Msg::ScreenMicAudio`] 流写入 48 kHz Opus 包，被连方解码后注入虚拟麦克风驱动。
//!
//! 流上每一包：4 字节长度（大端，不含这 4 个字节）+ 8 字节时间戳（微秒）+ Opus 数据。
//! Opus 全程使用纯 Rust `opus-pure`（零 C 依赖、跨全部桌面与手机平台编过）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use anyhow::{Result, anyhow, bail};
use opus_pure::{Application, MAX_PACKET_BYTES, MAX_PACKET_SAMPLES, OpusDecoder, OpusEncoder};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::Notify;
use tracing::{debug, info, warn};

use crate::screen::ScreenBackend;

/// 采样率：Opus 的标准
pub const SAMPLE_RATE: u32 = 48_000;
/// 立体声
pub const CHANNELS: usize = 2;
/// 一包 20 毫秒（每个声道 960 个采样）
pub const FRAME: usize = SAMPLE_RATE as usize / 50;
/// 下行系统声音码率：音乐、视频多，96 kbps 立体声透明
const BITRATE: i32 = 96_000;
/// 上行远程麦克风码率：人声 64 kbps 兼顾清晰度与低带宽占用
pub const MIC_BITRATE: i32 = 64_000;
/// 比画面（-10）高、比终端（0）低：声音断断续续比画面卡更难受
pub const AUDIO_PRIORITY: i32 = -5;
/// 一包最大多少字节，超过就当流坏了
const MAX_PACKET: usize = 8 * 1024;
/// 平台送来的声音最多攒这么多段没编，再多就丢（编码线程卡住时不越积越多）
pub const SINK_DEPTH: usize = 64;

/// 平台抓到的或要送给虚拟麦克风播放的声音：48 kHz、立体声、左右交错的 f32（-1.0 ~ 1.0）。
pub type AudioSink = tokio::sync::mpsc::Sender<Vec<f32>>;

/// 被连方虚拟麦克风播放端句柄：向 `sink` 投递解码后的 48kHz 立体声 PCM；丢掉 `_guard` 即停播并释放设备。
pub struct MicPlaybackHandle {
    pub sink: AudioSink,
    pub _guard: Box<dyn std::any::Any + Send>,
}

/// 把一段段的声音攒成 20 毫秒一包，编成 Opus
pub struct Encoder {
    enc: OpusEncoder,
    pending: Vec<f32>,
    out: Vec<u8>,
}

impl Encoder {
    pub fn new() -> Result<Self> {
        Self::with_bitrate(BITRATE)
    }

    pub fn new_mic() -> Result<Self> {
        Self::with_bitrate(MIC_BITRATE)
    }

    fn with_bitrate(bitrate_bps: i32) -> Result<Self> {
        // 受限低延迟：只用 CELT，编码器自身的延迟最小（2.5 毫秒的预读），语音与系统声音均适用
        let mut enc = OpusEncoder::new(SAMPLE_RATE as i32, CHANNELS, Application::RestrictedLowDelay)
            .map_err(|e| anyhow!("开不了 Opus 编码器：{e}"))?;
        enc.bitrate_bps = bitrate_bps;
        Ok(Encoder {
            enc,
            pending: Vec::with_capacity(FRAME * CHANNELS * 2),
            out: vec![0; MAX_PACKET_BYTES],
        })
    }

    /// 加一段声音，凑够一包就编，每编好一包调一次 emit
    pub fn push(&mut self, pcm: &[f32], mut emit: impl FnMut(&[u8])) -> Result<()> {
        self.pending.extend_from_slice(pcm);
        let per = FRAME * CHANNELS;
        let mut start = 0;
        while self.pending.len() - start >= per {
            let n = self
                .enc
                .encode(&self.pending[start..start + per], FRAME, &mut self.out)
                .map_err(|e| anyhow!("Opus 编码失败：{e}"))?;
            emit(&self.out[..n]);
            start += per;
        }
        self.pending.drain(..start);
        Ok(())
    }
}

/// Opus 包解成 48 kHz 立体声、左右交错的 f32
pub struct Decoder {
    dec: OpusDecoder,
    buf: Vec<f32>,
}

impl Decoder {
    pub fn new() -> Result<Self> {
        let dec = OpusDecoder::new(SAMPLE_RATE as i32, CHANNELS).map_err(|e| anyhow!("开不了 Opus 解码器：{e}"))?;
        Ok(Decoder {
            dec,
            buf: vec![0.0; MAX_PACKET_SAMPLES * CHANNELS],
        })
    }

    pub fn decode(&mut self, packet: &[u8]) -> Result<&[f32]> {
        let n = self
            .dec
            .decode(packet, MAX_PACKET_SAMPLES, &mut self.buf)
            .map_err(|e| anyhow!("Opus 解码失败：{e}"))?;
        Ok(&self.buf[..n * CHANNELS])
    }
}

fn append_framed_packet(buf: &mut Vec<u8>, ts_us: u64, packet: &[u8]) -> Result<()> {
    if packet.is_empty() || packet.len() > MAX_PACKET {
        bail!("Opus 声音包大小超出范围：{} 字节", packet.len());
    }
    buf.extend_from_slice(&((packet.len() + 8) as u32).to_be_bytes());
    buf.extend_from_slice(&ts_us.to_be_bytes());
    buf.extend_from_slice(packet);
    Ok(())
}

/// 写入单包长度前缀音频帧：`[4B BE len][8B BE ts_us][opus]`
pub async fn write_audio_packet<W: AsyncWrite + Unpin>(send: &mut W, ts_us: u64, packet: &[u8]) -> Result<()> {
    let mut buf = Vec::with_capacity(12 + packet.len());
    append_framed_packet(&mut buf, ts_us, packet)?;
    send.write_all(&buf).await.map_err(|e| anyhow!("写声音包失败：{e}"))
}

/// 读取单包长度前缀音频帧；流结束返回 `Ok(None)`
pub async fn read_audio_packet<R: AsyncRead + Unpin>(recv: &mut R) -> Result<Option<(u64, Vec<u8>)>> {
    let mut len = [0u8; 4];
    match recv.read_exact(&mut len).await {
        Ok(_) => {}
        Err(_) => return Ok(None),
    }
    let len = u32::from_be_bytes(len) as usize;
    if !(8..=MAX_PACKET + 8).contains(&len) {
        bail!("声音包长度不对：{len}");
    }
    let mut data = vec![0u8; len];
    recv.read_exact(&mut data).await.map_err(|e| anyhow!("读声音失败：{e}"))?;
    let ts = u64::from_be_bytes(data[..8].try_into().unwrap());
    data.drain(..8);
    Ok(Some((ts, data)))
}

fn next_nonzero_token() -> u64 {
    loop {
        let t: u64 = rand::random();
        if t != 0 {
            return t;
        }
    }
}

fn insert_token<T>(slot: &Mutex<Option<HashMap<u64, Weak<T>>>>, token: u64, item: &Arc<T>) {
    slot.lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(token, Arc::downgrade(item));
}

fn find_token<T>(slot: &Mutex<Option<HashMap<u64, Weak<T>>>>, token: u64) -> Option<Arc<T>> {
    slot.lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(&token))
        .and_then(Weak::upgrade)
}

fn remove_token<T>(slot: &Mutex<Option<HashMap<u64, Weak<T>>>>, token: u64) {
    if let Some(m) = slot.lock().unwrap().as_mut() {
        m.remove(&token);
    }
}

// ---------------------------------------------------------------- 被连方：下行系统声音

/// 被连方这一路画面的声音：观看方开来的声音流按号找到它
pub struct HostAudio {
    remote: iroh::EndpointId,
    backend: Arc<dyn ScreenBackend>,
    token: u64,
    /// 画面暂停（走了中继）时声音也不发
    paused: AtomicBool,
    /// 同一路画面同时只抓一份声音：观看方重开声音流时，前一条的抓取停掉
    current: Mutex<u64>,
}

static HOST_AUDIO: Mutex<Option<HashMap<u64, Weak<HostAudio>>>> = Mutex::new(None);

impl HostAudio {
    pub fn register(remote: iroh::EndpointId, backend: Arc<dyn ScreenBackend>) -> Arc<Self> {
        let token = next_nonzero_token();
        let audio = Arc::new(Self {
            remote,
            backend,
            token,
            paused: AtomicBool::new(false),
            current: Mutex::new(0),
        });
        insert_token(&HOST_AUDIO, token, &audio);
        audio
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    fn find(token: u64, remote: iroh::EndpointId) -> Result<Arc<HostAudio>> {
        match find_token(&HOST_AUDIO, token) {
            Some(a) if a.remote == remote => Ok(a),
            _ => bail!("这一路画面已经结束了"),
        }
    }
}

impl Drop for HostAudio {
    fn drop(&mut self) {
        remove_token(&HOST_AUDIO, self.token);
    }
}

/// 被连方：观看方开来的声音流。抓声音、编码、往流里写，直到观看方关流、画面结束或者又开了一条新的
pub async fn handle_stream(remote: iroh::EndpointId, token: u64, mut send: iroh::endpoint::SendStream) {
    let audio = match HostAudio::find(token, remote) {
        Ok(a) => a,
        Err(e) => {
            debug!("声音流找不到画面：{e:#}");
            let _ = send.finish();
            return;
        }
    };
    let _ = send.set_priority(AUDIO_PRIORITY);
    let me = {
        let mut cur = audio.current.lock().unwrap();
        *cur += 1;
        *cur
    };
    let weak = Arc::downgrade(&audio);
    let (sink, mut rx) = tokio::sync::mpsc::channel::<Vec<f32>>(SINK_DEPTH);
    let backend = audio.backend.clone();
    drop(audio);
    // 开抓可能要等系统回应，放到阻塞线程上
    let guard = match tokio::task::spawn_blocking(move || backend.start_audio(sink)).await {
        Ok(Ok(g)) => g,
        Ok(Err(e)) => {
            warn!("抓不了本机的声音：{e:#}");
            let _ = send.finish();
            return;
        }
        Err(e) => {
            warn!("抓声音的线程出错：{e}");
            return;
        }
    };
    info!("开始给观看方传声音");
    let mut encoder = match Encoder::new() {
        Ok(e) => e,
        Err(e) => {
            warn!("{e:#}");
            let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
            return;
        }
    };
    let started = Instant::now();
    let mut buf = Vec::with_capacity(MAX_PACKET + 12);
    let mut packets = 0u64;
    loop {
        let pcm = tokio::select! {
            pcm = rx.recv() => match pcm {
                Some(p) => p,
                None => break,
            },
            // 观看方关了流（静音、关窗口）
            _ = send.stopped() => break,
        };
        let Some(audio) = weak.upgrade() else { break };
        if *audio.current.lock().unwrap() != me {
            break;
        }
        if audio.paused.load(Ordering::Relaxed) {
            continue;
        }
        drop(audio);
        let ts = started.elapsed().as_micros() as u64;
        buf.clear();
        let encoded = encoder.push(&pcm, |packet| {
            let _ = append_framed_packet(&mut buf, ts, packet);
            packets += 1;
        });
        if let Err(e) = encoded {
            warn!("{e:#}");
            break;
        }
        if !buf.is_empty() && send.write_all(&buf).await.is_err() {
            break;
        }
    }
    let _ = send.finish();
    // 停抓（系统接口可能要等一下）
    let _ = tokio::task::spawn_blocking(move || drop(guard)).await;
    info!(packets, "不再给观看方传声音");
}

// ---------------------------------------------------------------- 被连方：上行远程麦克风

/// 被连方这一路画面的远程麦克风接收口：观看方手动开麦后按号找到它
pub struct HostMic {
    remote: iroh::EndpointId,
    backend: Arc<dyn ScreenBackend>,
    token: u64,
    paused: AtomicBool,
    current: Mutex<u64>,
    wake: Arc<Notify>,
}

static HOST_MIC: Mutex<Option<HashMap<u64, Weak<HostMic>>>> = Mutex::new(None);

impl HostMic {
    pub fn register(remote: iroh::EndpointId, backend: Arc<dyn ScreenBackend>) -> Arc<Self> {
        let token = next_nonzero_token();
        let mic = Arc::new(Self {
            remote,
            backend,
            token,
            paused: AtomicBool::new(false),
            current: Mutex::new(0),
            wake: Arc::new(Notify::new()),
        });
        insert_token(&HOST_MIC, token, &mic);
        mic
    }

    pub fn token(&self) -> u64 {
        self.token
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    fn find(token: u64, remote: iroh::EndpointId) -> Result<Arc<HostMic>> {
        match find_token(&HOST_MIC, token) {
            Some(m) if m.remote == remote => Ok(m),
            _ => bail!("这一路画面的麦克风通道已经结束"),
        }
    }
}

impl Drop for HostMic {
    fn drop(&mut self) {
        remove_token(&HOST_MIC, self.token);
        self.wake.notify_waiters();
    }
}

/// 被连方：接收观看方开来的远程麦克风流，解码后送入虚拟麦克风输出端
pub async fn handle_mic_stream(
    remote: iroh::EndpointId,
    token: u64,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) {
    let mic = match HostMic::find(token, remote) {
        Ok(m) => m,
        Err(e) => {
            debug!("麦克风流找不到画面：{e:#}");
            let _ = send.finish();
            return;
        }
    };
    let _ = send.set_priority(AUDIO_PRIORITY);
    let me = {
        let mut cur = mic.current.lock().unwrap();
        *cur += 1;
        *cur
    };
    mic.wake.notify_waiters();
    let weak = Arc::downgrade(&mic);
    let backend = mic.backend.clone();
    drop(mic);
    let handle = match tokio::task::spawn_blocking(move || backend.start_mic_playback()).await {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => {
            warn!("打不开被控端虚拟麦克风输出：{e:#}");
            let _ = send.finish();
            return;
        }
        Err(e) => {
            warn!("启动虚拟麦克风输出线程出错：{e}");
            let _ = send.finish();
            return;
        }
    };
    let mut decoder = match Decoder::new() {
        Ok(d) => d,
        Err(e) => {
            warn!("{e:#}");
            let _ = send.finish();
            let _ = tokio::task::spawn_blocking(move || drop(handle)).await;
            return;
        }
    };
    info!("开始接收观看方麦克风音频并注入虚拟麦克风");
    let mut packets = 0u64;
    loop {
        let Some(mic_ref) = weak.upgrade() else { break };
        if *mic_ref.current.lock().unwrap() != me {
            break;
        }
        let notified = Arc::clone(&mic_ref.wake).notified_owned();
        tokio::pin!(notified);
        drop(mic_ref);

        let item = tokio::select! {
            res = read_audio_packet(&mut recv) => match res {
                Ok(Some(v)) => v,
                Ok(None) => break,
                Err(e) => {
                    debug!("读取远程麦克风包结束：{e:#}");
                    break;
                }
            },
            _ = &mut notified => break,
            _ = send.stopped() => break,
        };
        let Some(mic_ref) = weak.upgrade() else { break };
        if *mic_ref.current.lock().unwrap() != me {
            break;
        }
        if mic_ref.paused.load(Ordering::Relaxed) {
            continue;
        }
        drop(mic_ref);
        match decoder.decode(&item.1) {
            Ok(pcm) => {
                packets += 1;
                let _ = handle.sink.try_send(pcm.to_vec());
            }
            Err(e) => {
                debug!("跳过损坏的远程麦克风包：{e:#}");
            }
        }
    }
    let _ = send.finish();
    let _ = recv.stop(0u32.into());
    let _ = tokio::task::spawn_blocking(move || drop(handle)).await;
    info!(packets, "已关闭远程麦克风接收流");
}

// ---------------------------------------------------------------- 观看方

/// 观看方收声音：一包包读出来
pub struct AudioReceiver {
    recv: iroh::endpoint::RecvStream,
    /// 留着发送端：丢掉它对方会以为我们不要了
    _send: iroh::endpoint::SendStream,
}

impl AudioReceiver {
    pub(crate) fn new(send: iroh::endpoint::SendStream, recv: iroh::endpoint::RecvStream) -> Self {
        AudioReceiver { recv, _send: send }
    }

    /// 下一包：(时间戳微秒, Opus 数据)。流结束是 None
    pub async fn next(&mut self) -> Result<Option<(u64, Vec<u8>)>> {
        read_audio_packet(&mut self.recv).await
    }

    /// 不收了：告诉对方停
    pub async fn close(mut self) {
        let _ = self.recv.stop(0u32.into());
        let _ = self._send.finish();
    }
}

/// 观看方发麦克风声音：手动开麦时建立，把 48kHz Opus 包写往被控端
pub struct MicSender {
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
}

impl MicSender {
    pub(crate) fn new(send: iroh::endpoint::SendStream, recv: iroh::endpoint::RecvStream) -> Self {
        MicSender { send, recv }
    }

    pub async fn send_opus(&mut self, ts_us: u64, packet: &[u8]) -> Result<()> {
        write_audio_packet(&mut self.send, ts_us, packet).await
    }

    pub async fn send_pcm(&mut self, enc: &mut Encoder, ts_us: u64, pcm: &[f32]) -> Result<usize> {
        let mut buf = Vec::with_capacity(MAX_PACKET + 12);
        let mut count = 0usize;
        enc.push(pcm, |packet| {
            let _ = append_framed_packet(&mut buf, ts_us, packet);
            count += 1;
        })?;
        if !buf.is_empty() {
            self.send
                .write_all(&buf)
                .await
                .map_err(|e| anyhow!("发送麦克风音频失败：{e}"))?;
        }
        Ok(count)
    }

    pub async fn close(mut self) {
        let _ = self.send.finish();
        let _ = self.recv.stop(0u32.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 正弦波编了再解，能量差不多，频率对（数过零点）
    #[test]
    fn opus_round_trip() {
        let mut enc = Encoder::new().unwrap();
        let mut dec = Decoder::new().unwrap();
        // 1 秒 440 Hz，左右一样；分成长短不一的段喂进去
        let tone: Vec<f32> = (0..SAMPLE_RATE as usize)
            .flat_map(|i| {
                let v = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / SAMPLE_RATE as f32).sin();
                [v, v]
            })
            .collect();
        let mut packets = Vec::new();
        for chunk in tone.chunks(733 * CHANNELS) {
            enc.push(chunk, |p| packets.push(p.to_vec())).unwrap();
        }
        assert_eq!(packets.len(), 50, "1 秒该是 50 包");
        let mut out = Vec::new();
        for p in &packets {
            out.extend_from_slice(dec.decode(p).unwrap());
        }
        assert_eq!(out.len(), tone.len());
        // 跳过开头编码器的延迟，看后半秒
        let tail = &out[out.len() / 2..];
        let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
        assert!((rms - 0.5 / 2f32.sqrt()).abs() < 0.05, "音量不对：{rms}");
        let left: Vec<f32> = tail.iter().step_by(2).copied().collect();
        let crossings = left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((215..=225).contains(&crossings), "半秒该有 220 个周期：{crossings}");
    }

    #[tokio::test]
    async fn mic_encoder_and_framed_packet_round_trip() {
        let mut enc = Encoder::new_mic().unwrap();
        let mut dec = Decoder::new().unwrap();
        let pcm: Vec<f32> = (0..FRAME * 3)
            .flat_map(|i| {
                let v = 0.35 * (2.0 * std::f32::consts::PI * 660.0 * i as f32 / SAMPLE_RATE as f32).sin();
                [v, v]
            })
            .collect();
        let (mut writer, mut reader) = tokio::io::duplex(64 * 1024);
        let mut encoded_packets = Vec::new();
        enc.push(&pcm, |p| encoded_packets.push(p.to_vec())).unwrap();
        assert_eq!(encoded_packets.len(), 3);
        for (idx, p) in encoded_packets.iter().enumerate() {
            write_audio_packet(&mut writer, (idx as u64) * 20_000, p).await.unwrap();
        }
        drop(writer);
        let mut decoded = Vec::new();
        let mut count = 0u64;
        while let Some((ts, pkt)) = read_audio_packet(&mut reader).await.unwrap() {
            assert_eq!(ts, count * 20_000);
            decoded.extend_from_slice(dec.decode(&pkt).unwrap());
            count += 1;
        }
        assert_eq!(count, 3);
        assert_eq!(decoded.len(), pcm.len());

        // 越界包大小应直接报错拒绝
        let mut bad_buf = Vec::new();
        bad_buf.extend_from_slice(&((MAX_PACKET + 9) as u32).to_be_bytes());
        let mut bad_cursor = std::io::Cursor::new(bad_buf);
        assert!(read_audio_packet(&mut bad_cursor).await.is_err());
    }
}
