//! 临时浏览器救援端（免安装 Web 观看端）的协议与端到端加密原语。
//!
//! 设计要点：
//! 1. **零明文中继**：`p2pcli-server` 只看到单向哈希后的 `room_id`（32 位十六进制）与 AES-256-GCM 密文帧，
//!    看不到原始救援口令、屏幕画面、键盘鼠标输入或虚拟终端输出。
//! 2. **100% WebCrypto 兼容**：采用浏览器原生 `crypto.subtle` 支持的 ECDH P-256 + HKDF-SHA256 +
//!    HMAC-SHA256 + AES-256-GCM；口令（PSK）与双方临时公钥、随机数共同参与密钥派生与双向校验。
//! 3. **防重放与关页毁钥**：每条密文帧绑定单调递增序号与方向字节（AAD），严格拒绝乱序/重放帧；
//!    口令最长有效期 10 分钟（600 秒），支援随时一键吊销。

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::digest::{SHA256, digest};
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

/// 临时救援口令字符集（去掉易混淆的 0/1/O/I，32 个字符 = 每位 5 bit）
pub const RESCUE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
/// 口令长度：12 位 = 60 bit 熵
pub const RESCUE_CODE_LEN: usize = 12;
/// 临时救援口令默认与最大有效期（10 分钟 = 600 秒）
pub const RESCUE_DEFAULT_TTL_SECS: u64 = 600;
pub const RESCUE_MAX_TTL_SECS: u64 = 600;

pub const RESCUE_PROTOCOL_VERSION: u32 = 1;
pub const RESCUE_HOST_WS_PATH: &str = "/v1/rescue/host";
pub const RESCUE_VIEWER_WS_PATH: &str = "/v1/rescue/viewer";
pub const RESCUE_HEALTH_PATH: &str = "/v1/rescue/health";
pub const RESCUE_WEB_PREFIX: &str = "/rescue";
/// 官网上的救火页面。用官方牵线服务器时，救援链接打开这里；数据照样经 `server=` 指的服务器转发
pub const RESCUE_OFFICIAL_PAGE: &str = "https://www.p2pcli.cn/rescue/";
/// 救援链接用官网页面的服务器（只认主机名）
const RESCUE_OFFICIAL_SERVER_HOSTS: &[&str] = &["p2pcli.aiqji.cn"];

/// 加密后内层帧类型（位于 AES-GCM 明文首字节）
pub const FRAME_CONTROL: u8 = 1;
pub const FRAME_VIDEO: u8 = 2;
pub const FRAME_TERM_DATA: u8 = 3;

const DIR_HOST_TO_VIEWER: u8 = 0x01;
const DIR_VIEWER_TO_HOST: u8 = 0x02;

struct HkdfLen(usize);

impl KeyType for HkdfLen {
    fn len(&self) -> usize {
        self.0
    }
}

fn b64_encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn b64_decode(raw: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(raw.trim())
        .context("base64 解码失败")
}

/// 生成 12 位临时救援口令（大写无横杠）
pub fn generate_rescue_code() -> String {
    let rng = SystemRandom::new();
    let mut raw = [0u8; RESCUE_CODE_LEN];
    if rng.fill(&mut raw).is_err() {
        for slot in &mut raw {
            *slot = rand::random();
        }
    }
    raw.into_iter()
        .map(|b| RESCUE_ALPHABET[(b as usize) % RESCUE_ALPHABET.len()] as char)
        .collect()
}

/// 归一化用户输入或 URL 携带的救援口令（忽略空格、横杠、大小写）
pub fn normalize_rescue_code(input: &str) -> Option<String> {
    let mut out = String::with_capacity(RESCUE_CODE_LEN);
    for ch in input.trim().chars() {
        if ch.is_ascii_whitespace() || ch == '-' {
            continue;
        }
        let up = ch.to_ascii_uppercase();
        if !up.is_ascii() || !RESCUE_ALPHABET.contains(&(up as u8)) {
            return None;
        }
        out.push(up);
    }
    (out.len() == RESCUE_CODE_LEN).then_some(out)
}

/// 格式化展示：`XXXX-XXXX-XXXX`
pub fn format_rescue_code(code: &str) -> String {
    let norm = normalize_rescue_code(code);
    let s = norm.as_deref().unwrap_or(code);
    if s.len() != RESCUE_CODE_LEN {
        return s.to_string();
    }
    format!("{}-{}-{}", &s[0..4], &s[4..8], &s[8..12])
}

/// 从归一化口令单向派生中继房间编号（32 位小写十六进制，中继只可见此房间号）
pub fn derive_room_id(normalized_code: &str) -> String {
    let mut data = Vec::with_capacity(24 + normalized_code.len());
    data.extend_from_slice(b"p2pcli-rescue-room-v1|");
    data.extend_from_slice(normalized_code.as_bytes());
    let d = digest(&SHA256, &data);
    hex::encode(&d.as_ref()[..16])
}

/// 从归一化口令派生握手认证 PSK（32 字节，永不发送给中继服务器）
pub fn derive_psk(normalized_code: &str) -> [u8; 32] {
    let mut data = Vec::with_capacity(24 + normalized_code.len());
    data.extend_from_slice(b"p2pcli-rescue-psk-v1|");
    data.extend_from_slice(normalized_code.as_bytes());
    let d = digest(&SHA256, &data);
    d.as_ref().try_into().expect("SHA-256 is 32 bytes")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RescueUrls {
    pub server_origin: String,
    pub viewer_url: String,
    pub host_ws_url: String,
    pub viewer_ws_url: String,
    pub room_id: String,
}

/// 解析牵线/救援服务器基准地址并生成浏览器救援 URL（口令仅放 `#code=` 片段，不进 HTTP 请求）与双方 WS 地址
pub fn build_rescue_urls(server_base: &str, code: &str, ttl_secs: u64) -> Result<RescueUrls> {
    let norm = normalize_rescue_code(code).ok_or_else(|| anyhow!("救援口令格式不正确"))?;
    let parsed = url::Url::parse(server_base.trim()).context("服务器地址格式不对，请填写 https:// 或 wss:// 开头的地址")?;
    let (http_scheme, ws_scheme) = match parsed.scheme() {
        "https" | "wss" => ("https", "wss"),
        "http" | "ws" => ("http", "ws"),
        other => bail!("不支持的服务器协议：{other}（仅支持 https://、http://、wss://、ws://）"),
    };
    let host = parsed.host_str().ok_or_else(|| anyhow!("服务器地址缺少主机名"))?;
    let host_part = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let port_suffix = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    let authority = format!("{host_part}{port_suffix}");
    let room_id = derive_room_id(&norm);
    let ttl = ttl_secs.clamp(1, RESCUE_MAX_TTL_SECS);
    let formatted = format_rescue_code(&norm);
    let server_origin = format!("{http_scheme}://{authority}");
    // 官方服务器：页面用官网的（域名好认），转发还是走这台服务器，地址放在 # 后面，不会发给官网。
    // 自建服务器：页面就用服务器自己带的，内网里打不开官网也能用
    let official = http_scheme == "https"
        && parsed.port().is_none()
        && RESCUE_OFFICIAL_SERVER_HOSTS.contains(&host);
    let viewer_url = if official {
        format!("{RESCUE_OFFICIAL_PAGE}#code={formatted}&server={server_origin}")
    } else {
        format!("{server_origin}{RESCUE_WEB_PREFIX}/#code={formatted}")
    };
    Ok(RescueUrls {
        server_origin,
        viewer_url,
        host_ws_url: format!("{ws_scheme}://{authority}{RESCUE_HOST_WS_PATH}?room={room_id}&ttl={ttl}"),
        viewer_ws_url: format!("{ws_scheme}://{authority}{RESCUE_VIEWER_WS_PATH}?room={room_id}"),
        room_id,
    })
}

pub fn compute_client_proof(
    psk: &[u8; 32],
    room_id: &str,
    client_pub: &[u8],
    client_nonce: &[u8],
) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, psk);
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(b"p2pcli-rescue-client-v1|");
    ctx.update(room_id.as_bytes());
    ctx.update(client_pub);
    ctx.update(client_nonce);
    ctx.sign().as_ref().try_into().expect("HMAC-SHA256 is 32 bytes")
}

pub fn compute_server_proof(
    psk: &[u8; 32],
    room_id: &str,
    client_pub: &[u8],
    client_nonce: &[u8],
    host_pub: &[u8],
    host_nonce: &[u8],
) -> [u8; 32] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, psk);
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(b"p2pcli-rescue-host-v1|");
    ctx.update(room_id.as_bytes());
    ctx.update(client_pub);
    ctx.update(client_nonce);
    ctx.update(host_pub);
    ctx.update(host_nonce);
    ctx.sign().as_ref().try_into().expect("HMAC-SHA256 is 32 bytes")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedRescueKeys {
    pub h2b_key: [u8; 32],
    pub b2h_key: [u8; 32],
    pub h2b_iv: [u8; 12],
    pub b2h_iv: [u8; 12],
    pub sas_code: String,
}

pub fn derive_session_keys(
    ecdh_shared: &[u8],
    psk: &[u8; 32],
    room_id: &str,
    client_nonce: &[u8],
    host_nonce: &[u8],
) -> Result<DerivedRescueKeys> {
    let mut salt_input = Vec::with_capacity(24 + room_id.len() + client_nonce.len() + host_nonce.len());
    salt_input.extend_from_slice(b"p2pcli-rescue-salt-v1|");
    salt_input.extend_from_slice(room_id.as_bytes());
    salt_input.extend_from_slice(client_nonce);
    salt_input.extend_from_slice(host_nonce);
    let salt_digest = digest(&SHA256, &salt_input);

    let mut ikm = Vec::with_capacity(ecdh_shared.len() + psk.len());
    ikm.extend_from_slice(ecdh_shared);
    ikm.extend_from_slice(psk);

    let prk = Salt::new(HKDF_SHA256, salt_digest.as_ref()).extract(&ikm);

    let mut h2b_key = [0u8; 32];
    let mut b2h_key = [0u8; 32];
    let mut h2b_iv = [0u8; 12];
    let mut b2h_iv = [0u8; 12];
    let mut sas_raw = [0u8; 4];

    prk.expand(&[b"p2pcli-rescue-h2b-key-v1"], HkdfLen(32))
        .map_err(|_| anyhow!("HKDF h2b_key 派生失败"))?
        .fill(&mut h2b_key)
        .map_err(|_| anyhow!("HKDF h2b_key 填充失败"))?;
    prk.expand(&[b"p2pcli-rescue-b2h-key-v1"], HkdfLen(32))
        .map_err(|_| anyhow!("HKDF b2h_key 派生失败"))?
        .fill(&mut b2h_key)
        .map_err(|_| anyhow!("HKDF b2h_key 填充失败"))?;
    prk.expand(&[b"p2pcli-rescue-h2b-iv-v1"], HkdfLen(12))
        .map_err(|_| anyhow!("HKDF h2b_iv 派生失败"))?
        .fill(&mut h2b_iv)
        .map_err(|_| anyhow!("HKDF h2b_iv 填充失败"))?;
    prk.expand(&[b"p2pcli-rescue-b2h-iv-v1"], HkdfLen(12))
        .map_err(|_| anyhow!("HKDF b2h_iv 派生失败"))?
        .fill(&mut b2h_iv)
        .map_err(|_| anyhow!("HKDF b2h_iv 填充失败"))?;
    prk.expand(&[b"p2pcli-rescue-sas-v1"], HkdfLen(4))
        .map_err(|_| anyhow!("HKDF sas 派生失败"))?
        .fill(&mut sas_raw)
        .map_err(|_| anyhow!("HKDF sas 填充失败"))?;

    let num = u32::from_be_bytes(sas_raw) % 1_000_000;
    let sas_code = format!("{:03} {:03}", num / 1000, num % 1000);

    Ok(DerivedRescueKeys {
        h2b_key,
        b2h_key,
        h2b_iv,
        b2h_iv,
        sas_code,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RescueRole {
    Host,
    Viewer,
}

/// 端到端加密半工（发送端）
pub struct RescueEncryptor {
    key: LessSafeKey,
    iv: [u8; 12],
    dir: u8,
    seq: u64,
}

impl RescueEncryptor {
    pub fn encrypt(&mut self, frame_type: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.seq = self
            .seq
            .checked_add(1)
            .ok_or_else(|| anyhow!("救援会话序号溢出"))?;
        let seq = self.seq;
        let nonce = RescueCipher::make_nonce(self.iv, seq);
        let aad = RescueCipher::make_aad(self.dir, seq);
        let mut out = Vec::with_capacity(8 + 1 + payload.len() + 16);
        out.extend_from_slice(&seq.to_be_bytes());
        out.push(frame_type);
        out.extend_from_slice(payload);
        let mut plain_and_tag = out.split_off(8);
        self.key
            .seal_in_place_append_tag(nonce, Aad::from(&aad), &mut plain_and_tag)
            .map_err(|_| anyhow!("AES-256-GCM 加密失败"))?;
        out.extend_from_slice(&plain_and_tag);
        Ok(out)
    }
}

/// 端到端解密半工（接收端，带严格单调防重放序列号校验）
pub struct RescueDecryptor {
    key: LessSafeKey,
    iv: [u8; 12],
    dir: u8,
    last_seq: u64,
}

impl RescueDecryptor {
    pub fn decrypt(&mut self, wire: &[u8]) -> Result<(u8, Vec<u8>)> {
        if wire.len() < 8 + 1 + 16 {
            bail!("密文帧太短");
        }
        let seq = u64::from_be_bytes(wire[..8].try_into().unwrap());
        if seq == 0 || seq <= self.last_seq {
            bail!("检测到重放或乱序密文帧（seq={seq}, last={}）", self.last_seq);
        }
        let nonce = RescueCipher::make_nonce(self.iv, seq);
        let aad = RescueCipher::make_aad(self.dir, seq);
        let mut buf = wire[8..].to_vec();
        let plain = self
            .key
            .open_in_place(nonce, Aad::from(&aad), &mut buf)
            .map_err(|_| anyhow!("端到端密文校验失败（口令不匹配或数据被篡改）"))?;
        if plain.is_empty() {
            bail!("密文帧缺少类型字节");
        }
        let frame_type = plain[0];
        let payload = plain[1..].to_vec();
        self.last_seq = seq;
        Ok((frame_type, payload))
    }
}

/// 端到端 AES-256-GCM 密文通道（带严格单调防重放序列号校验）
pub struct RescueCipher {
    enc: RescueEncryptor,
    dec: RescueDecryptor,
}

impl RescueCipher {
    pub fn new(role: RescueRole, keys: &DerivedRescueKeys) -> Result<Self> {
        let h2b = LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &keys.h2b_key).map_err(|_| anyhow!("初始化 h2b AES 密钥失败"))?,
        );
        let b2h = LessSafeKey::new(
            UnboundKey::new(&AES_256_GCM, &keys.b2h_key).map_err(|_| anyhow!("初始化 b2h AES 密钥失败"))?,
        );
        Ok(match role {
            RescueRole::Host => Self {
                enc: RescueEncryptor { key: h2b, iv: keys.h2b_iv, dir: DIR_HOST_TO_VIEWER, seq: 0 },
                dec: RescueDecryptor { key: b2h, iv: keys.b2h_iv, dir: DIR_VIEWER_TO_HOST, last_seq: 0 },
            },
            RescueRole::Viewer => Self {
                enc: RescueEncryptor { key: b2h, iv: keys.b2h_iv, dir: DIR_VIEWER_TO_HOST, seq: 0 },
                dec: RescueDecryptor { key: h2b, iv: keys.h2b_iv, dir: DIR_HOST_TO_VIEWER, last_seq: 0 },
            },
        })
    }

    pub fn split(self) -> (RescueEncryptor, RescueDecryptor) {
        (self.enc, self.dec)
    }

    fn make_nonce(base: [u8; 12], seq: u64) -> Nonce {
        let mut nonce = base;
        let seq_be = seq.to_be_bytes();
        for i in 0..8 {
            nonce[4 + i] ^= seq_be[i];
        }
        Nonce::assume_unique_for_key(nonce)
    }

    fn make_aad(dir: u8, seq: u64) -> [u8; 9] {
        let mut aad = [0u8; 9];
        aad[0] = dir;
        aad[1..].copy_from_slice(&seq.to_be_bytes());
        aad
    }

    /// 加密一帧：`[seq: 8B BE][AES-256-GCM(frame_type || payload)]`
    pub fn encrypt(&mut self, frame_type: u8, payload: &[u8]) -> Result<Vec<u8>> {
        self.enc.encrypt(frame_type, payload)
    }

    /// 解密并校验严格递增序列号（防止重放/回滚）
    pub fn decrypt(&mut self, wire: &[u8]) -> Result<(u8, Vec<u8>)> {
        self.dec.decrypt(wire)
    }
}

/// 浏览器与被控端在握手阶段的明文 JSON（经中继原样透传；私钥与 PSK 均不经中继）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RescueViewerText {
    ClientHello {
        v: u32,
        room_id: String,
        client_pub: String,
        client_nonce: String,
        proof: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewer_label: Option<String>,
    },
    ServerHello {
        v: u32,
        host_pub: String,
        host_nonce: String,
        proof: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_platform: Option<String>,
    },
    Error {
        code: String,
        message: String,
    },
}

/// 中继服务器 <-> 被控端 控制信道文本消息
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RelayToHost {
    RoomReady {
        room_id: String,
        expires_at_unix: u64,
    },
    ViewerJoined {
        viewer_id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_ip: Option<String>,
    },
    ViewerLeft {
        viewer_id: u32,
        reason: String,
    },
    ViewerText {
        viewer_id: u32,
        payload: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum HostToRelay {
    HostText {
        viewer_id: u32,
        payload: String,
    },
    KickViewer {
        viewer_id: u32,
        reason: String,
    },
    Revoke,
}

/// 端到端加密隧道内层控制消息：被控端 -> 浏览器
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RescueHostMsg {
    Approved {
        control: bool,
        transport: String,
        host_name: String,
        host_platform: String,
        screen_supported: bool,
        term_supported: bool,
    },
    Rejected {
        reason: String,
    },
    Revoked {
        reason: String,
    },
    ScreenStarted {
        started: crate::screen::ScreenStarted,
    },
    VideoConfig {
        config: crate::screen::VideoConfig,
    },
    ScreenHost {
        msg: crate::screen::HostMsg,
    },
    ScreenEnded {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    TermOpened {
        term_id: u32,
        shell: String,
    },
    TermExit {
        term_id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Pong {
        ts: u64,
    },
}

/// 端到端加密隧道内层控制消息：浏览器 -> 被控端
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum RescueViewerMsg {
    ScreenStart {
        open: crate::screen::ScreenOpen,
    },
    ScreenStop,
    ScreenViewer {
        msg: crate::screen::ViewerMsg,
    },
    TermOpen {
        term_id: u32,
        cols: u16,
        rows: u16,
    },
    TermResize {
        term_id: u32,
        cols: u16,
        rows: u16,
    },
    TermClose {
        term_id: u32,
    },
    Ping {
        ts: u64,
    },
    Disconnect,
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn validate_p256_pub(raw: &[u8]) -> Result<()> {
    if raw.len() != 65 || raw[0] != 0x04 {
        bail!("ECDH P-256 公钥格式无效（需要 65 字节未压缩点）");
    }
    Ok(())
}

/// 被控端完成一次 E2E 握手（生成临时 ECDH P-256 密钥对并校验浏览器口令证明）
pub fn host_accept_handshake(
    psk: &[u8; 32],
    expected_room_id: &str,
    hello: &RescueViewerText,
    host_name: Option<String>,
    host_platform: Option<String>,
) -> Result<(RescueViewerText, RescueCipher, String, Option<String>)> {
    let RescueViewerText::ClientHello {
        v,
        room_id,
        client_pub,
        client_nonce,
        proof,
        viewer_label,
    } = hello
    else {
        bail!("握手首条消息必须是 ClientHello");
    };
    if *v != RESCUE_PROTOCOL_VERSION {
        bail!("不支持的浏览器救援协议版本：{v}");
    }
    if room_id != expected_room_id {
        bail!("房间号与当前救援口令不匹配");
    }
    let client_pub_bytes = b64_decode(client_pub)?;
    validate_p256_pub(&client_pub_bytes)?;
    let client_nonce_bytes = b64_decode(client_nonce)?;
    if client_nonce_bytes.len() != 16 {
        bail!("客户端随机数长度无效");
    }
    let proof_bytes = b64_decode(proof)?;
    if proof_bytes.len() != 32 {
        bail!("客户端口令证明长度无效");
    }
    let expected_proof = compute_client_proof(psk, expected_room_id, &client_pub_bytes, &client_nonce_bytes);
    if !constant_time_eq(&expected_proof, &proof_bytes) {
        bail!("救援口令校验失败（密码不对或握手被篡改）");
    }

    let rng = SystemRandom::new();
    let host_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
        .map_err(|_| anyhow!("生成 ECDH P-256 临时密钥对失败"))?;
    let host_pub_bytes = host_priv
        .compute_public_key()
        .map_err(|_| anyhow!("导出被控端 ECDH 公钥失败"))?
        .as_ref()
        .to_vec();
    let mut host_nonce = [0u8; 16];
    rng.fill(&mut host_nonce)
        .map_err(|_| anyhow!("生成随机数失败"))?;

    let peer_pub = UnparsedPublicKey::new(&ECDH_P256, &client_pub_bytes);
    let shared = agree_ephemeral(host_priv, &peer_pub, |secret| secret.to_vec())
        .map_err(|_| anyhow!("ECDH P-256 密钥协商失败"))?;

    let keys = derive_session_keys(&shared, psk, expected_room_id, &client_nonce_bytes, &host_nonce)?;
    let server_proof = compute_server_proof(
        psk,
        expected_room_id,
        &client_pub_bytes,
        &client_nonce_bytes,
        &host_pub_bytes,
        &host_nonce,
    );
    let cipher = RescueCipher::new(RescueRole::Host, &keys)?;
    let reply = RescueViewerText::ServerHello {
        v: RESCUE_PROTOCOL_VERSION,
        host_pub: b64_encode(&host_pub_bytes),
        host_nonce: b64_encode(&host_nonce),
        proof: b64_encode(&server_proof),
        host_name,
        host_platform,
    };
    Ok((reply, cipher, keys.sas_code, viewer_label.clone()))
}

/// 浏览器端（及集成测试）E2E 握手状态机
pub struct ViewerHandshake {
    room_id: String,
    psk: [u8; 32],
    priv_key: EphemeralPrivateKey,
    client_pub: Vec<u8>,
    client_nonce: [u8; 16],
}

impl ViewerHandshake {
    pub fn begin(code: &str, viewer_label: Option<String>) -> Result<(Self, RescueViewerText)> {
        let norm = normalize_rescue_code(code).ok_or_else(|| anyhow!("救援口令格式不正确"))?;
        let room_id = derive_room_id(&norm);
        let psk = derive_psk(&norm);
        let rng = SystemRandom::new();
        let priv_key = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
            .map_err(|_| anyhow!("生成客户端 ECDH P-256 临时密钥对失败"))?;
        let client_pub = priv_key
            .compute_public_key()
            .map_err(|_| anyhow!("导出客户端 ECDH 公钥失败"))?
            .as_ref()
            .to_vec();
        let mut client_nonce = [0u8; 16];
        rng.fill(&mut client_nonce)
            .map_err(|_| anyhow!("生成客户端随机数失败"))?;
        let proof = compute_client_proof(&psk, &room_id, &client_pub, &client_nonce);
        let hello = RescueViewerText::ClientHello {
            v: RESCUE_PROTOCOL_VERSION,
            room_id: room_id.clone(),
            client_pub: b64_encode(&client_pub),
            client_nonce: b64_encode(&client_nonce),
            proof: b64_encode(&proof),
            viewer_label,
        };
        Ok((
            Self {
                room_id,
                psk,
                priv_key,
                client_pub,
                client_nonce,
            },
            hello,
        ))
    }

    pub fn room_id(&self) -> &str {
        &self.room_id
    }

    pub fn complete(self, reply: &RescueViewerText) -> Result<(RescueCipher, String, Option<String>, Option<String>)> {
        let RescueViewerText::ServerHello {
            v,
            host_pub,
            host_nonce,
            proof,
            host_name,
            host_platform,
        } = reply
        else {
            if let RescueViewerText::Error { message, .. } = reply {
                bail!("{message}");
            }
            bail!("未收到被控端的 ServerHello 响应");
        };
        if *v != RESCUE_PROTOCOL_VERSION {
            bail!("不支持的服务器握手版本：{v}");
        }
        let host_pub_bytes = b64_decode(host_pub)?;
        validate_p256_pub(&host_pub_bytes)?;
        let host_nonce_bytes = b64_decode(host_nonce)?;
        if host_nonce_bytes.len() != 16 {
            bail!("被控端随机数长度无效");
        }
        let proof_bytes = b64_decode(proof)?;
        if proof_bytes.len() != 32 {
            bail!("被控端口令证明长度无效");
        }
        let expected_proof = compute_server_proof(
            &self.psk,
            &self.room_id,
            &self.client_pub,
            &self.client_nonce,
            &host_pub_bytes,
            &host_nonce_bytes,
        );
        if !constant_time_eq(&expected_proof, &proof_bytes) {
            bail!("被控端身份验证失败（可能遇到中间人或口令不对）");
        }

        let peer_pub = UnparsedPublicKey::new(&ECDH_P256, &host_pub_bytes);
        let shared = agree_ephemeral(self.priv_key, &peer_pub, |secret| secret.to_vec())
            .map_err(|_| anyhow!("ECDH P-256 密钥协商失败"))?;

        let keys = derive_session_keys(&shared, &self.psk, &self.room_id, &self.client_nonce, &host_nonce_bytes)?;
        let cipher = RescueCipher::new(RescueRole::Viewer, &keys)?;
        Ok((cipher, keys.sas_code, host_name.clone(), host_platform.clone()))
    }
}

/// 打包视频帧为 `FRAME_VIDEO` 负载：`[seq: 8B][ts_us: 8B][flags: 1B][data]`
pub fn encode_video_payload(seq: u64, ts_us: u64, key: bool, data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(17 + data.len());
    buf.extend_from_slice(&seq.to_be_bytes());
    buf.extend_from_slice(&ts_us.to_be_bytes());
    buf.push(u8::from(key));
    buf.extend_from_slice(data);
    buf
}

/// 解析 `FRAME_VIDEO` 负载
pub fn decode_video_payload(payload: &[u8]) -> Result<(u64, u64, bool, &[u8])> {
    if payload.len() < 17 {
        bail!("视频密文负载太短");
    }
    let seq = u64::from_be_bytes(payload[0..8].try_into().unwrap());
    let ts_us = u64::from_be_bytes(payload[8..16].try_into().unwrap());
    let key = (payload[16] & 1) == 1;
    Ok((seq, ts_us, key, &payload[17..]))
}

/// 打包终端数据为 `FRAME_TERM_DATA` 负载：`[term_id: 4B][bytes]`
pub fn encode_term_payload(term_id: u32, data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(4 + data.len());
    buf.extend_from_slice(&term_id.to_be_bytes());
    buf.extend_from_slice(data);
    buf
}

/// 解析 `FRAME_TERM_DATA` 负载
pub fn decode_term_payload(payload: &[u8]) -> Result<(u32, &[u8])> {
    if payload.len() < 4 {
        bail!("终端密文负载太短");
    }
    let term_id = u32::from_be_bytes(payload[0..4].try_into().unwrap());
    Ok((term_id, &payload[4..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_generation_normalization_and_urls() {
        for _ in 0..32 {
            let code = generate_rescue_code();
            assert_eq!(code.len(), RESCUE_CODE_LEN);
            assert!(code.bytes().all(|b| RESCUE_ALPHABET.contains(&b)));
            let formatted = format_rescue_code(&code);
            assert_eq!(formatted.len(), 14);
            assert_eq!(normalize_rescue_code(&formatted.to_ascii_lowercase()), Some(code.clone()));
        }
        assert_eq!(normalize_rescue_code("2345-6789-abcd"), Some("23456789ABCD".into()));
        assert_eq!(normalize_rescue_code("2345 6789 abcd"), Some("23456789ABCD".into()));
        assert_eq!(normalize_rescue_code("01OI-2345-6789"), None);
        assert_eq!(normalize_rescue_code("2345"), None);

        let urls = build_rescue_urls("wss://relay.example.com:8444/v1/ws", "23456789ABCD", 9999).unwrap();
        assert_eq!(urls.viewer_url, "https://relay.example.com:8444/rescue/#code=2345-6789-ABCD");
        assert!(!urls.viewer_url.contains("?code="));
        assert_eq!(urls.host_ws_url, format!("wss://relay.example.com:8444/v1/rescue/host?room={}&ttl=600", urls.room_id));
        assert_eq!(urls.viewer_ws_url, format!("wss://relay.example.com:8444/v1/rescue/viewer?room={}", urls.room_id));

        // 官方服务器：页面在官网，转发服务器放在 # 后面
        let urls = build_rescue_urls("wss://p2pcli.aiqji.cn", "23456789ABCD", 600).unwrap();
        assert_eq!(
            urls.viewer_url,
            "https://www.p2pcli.cn/rescue/#code=2345-6789-ABCD&server=https://p2pcli.aiqji.cn"
        );
        assert_eq!(urls.server_origin, "https://p2pcli.aiqji.cn");
        assert_eq!(urls.viewer_ws_url, format!("wss://p2pcli.aiqji.cn/v1/rescue/viewer?room={}", urls.room_id));
        // 同一台服务器换了端口、走明文：当自建的处理
        let urls = build_rescue_urls("https://p2pcli.aiqji.cn:8444", "23456789ABCD", 600).unwrap();
        assert!(urls.viewer_url.starts_with("https://p2pcli.aiqji.cn:8444/rescue/#code="));
    }

    #[test]
    fn deterministic_kdf_vector_matches_webcrypto_spec() {
        let code = "23456789ABCD";
        let room_id = derive_room_id(code);
        let psk = derive_psk(code);
        assert_eq!(room_id.len(), 32);
        let client_pub = [0x04u8; 65];
        let host_pub = [0x04u8; 65];
        let client_nonce = [0x11u8; 16];
        let host_nonce = [0x22u8; 16];
        let ecdh_shared = [0x33u8; 32];

        let cp = compute_client_proof(&psk, &room_id, &client_pub, &client_nonce);
        let sp = compute_server_proof(&psk, &room_id, &client_pub, &client_nonce, &host_pub, &host_nonce);
        let keys = derive_session_keys(&ecdh_shared, &psk, &room_id, &client_nonce, &host_nonce).unwrap();

        assert_eq!(room_id, "cd224f633cfae65632daa147843ccb6d");
        assert_eq!(hex::encode(psk), "360d17ad82672f632b1194094a9e4e624b4f6112cda91b5dc2dba4d0d24cb6d1");
        assert_eq!(hex::encode(cp), "2884dc03f052eda72f058db913f939db980608de8ba3110722e7644de9ce830e");
        assert_eq!(hex::encode(sp), "d999156a9560bdb20afb5da4ba9d2b64c3c12047b2087500f6f74bf69e3112a8");
        assert_eq!(hex::encode(keys.h2b_key), "bb6b81da5a299e15a203c9117d30bfe99567adb542c7b2d1191358b33968b7a4");
        assert_eq!(hex::encode(keys.b2h_key), "971821954df42fb5b61820bbe0f7d9bef83478fcaeea78acad354c6ba03f490d");
        assert_eq!(hex::encode(keys.h2b_iv), "def8e077a4337115e4cec402");
        assert_eq!(hex::encode(keys.b2h_iv), "794719dcfa99a2693c937378");
        assert_eq!(keys.sas_code, "276 256");
    }

    #[test]
    fn e2e_handshake_encryption_tamper_and_replay_rejection() {
        let code = generate_rescue_code();
        let room_id = derive_room_id(&code);
        let psk = derive_psk(&code);

        let (viewer_hs, client_hello) = ViewerHandshake::begin(&code, Some("Chrome".into())).unwrap();
        let (server_hello, mut host_cipher, host_sas, viewer_label) =
            host_accept_handshake(&psk, &room_id, &client_hello, Some("MacBook".into()), Some("macos".into())).unwrap();
        assert_eq!(viewer_label.as_deref(), Some("Chrome"));

        let (mut viewer_cipher, viewer_sas, host_name, host_platform) = viewer_hs.complete(&server_hello).unwrap();
        assert_eq!(host_sas, viewer_sas);
        assert_eq!(host_name.as_deref(), Some("MacBook"));
        assert_eq!(host_platform.as_deref(), Some("macos"));

        // Host -> Viewer encrypted control & video frame
        let msg = RescueHostMsg::Approved {
            control: true,
            transport: "wss_e2e".into(),
            host_name: "MacBook".into(),
            host_platform: "macos".into(),
            screen_supported: true,
            term_supported: true,
        };
        let wire1 = host_cipher.encrypt(FRAME_CONTROL, &serde_json::to_vec(&msg).unwrap()).unwrap();
        let (ft1, pt1) = viewer_cipher.decrypt(&wire1).unwrap();
        assert_eq!(ft1, FRAME_CONTROL);
        let decoded: RescueHostMsg = serde_json::from_slice(&pt1).unwrap();
        assert_eq!(decoded, msg);

        // Replay of wire1 MUST fail
        assert!(viewer_cipher.decrypt(&wire1).is_err());

        // Single-bit tamper MUST fail
        let video_payload = encode_video_payload(7, 123_456, true, b"secret-h264-nal");
        let mut wire2 = host_cipher.encrypt(FRAME_VIDEO, &video_payload).unwrap();
        // Ciphertext cannot expose plaintext bytes
        assert!(!wire2.windows(15).any(|w| w == b"secret-h264-nal"));
        let last = wire2.len() - 1;
        wire2[last] ^= 0x01;
        assert!(viewer_cipher.decrypt(&wire2).is_err());

        // Viewer -> Host encrypted terminal bytes
        let term_wire = viewer_cipher.encrypt(FRAME_TERM_DATA, &encode_term_payload(3, b"ls -la\n")).unwrap();
        let (ft3, pt3) = host_cipher.decrypt(&term_wire).unwrap();
        assert_eq!(ft3, FRAME_TERM_DATA);
        assert_eq!(decode_term_payload(&pt3).unwrap(), (3, b"ls -la\n".as_slice()));

        // Wrong passcode proof rejected
        let wrong_psk = derive_psk("ZZZZZZZZZZZZ");
        assert!(host_accept_handshake(&wrong_psk, &room_id, &client_hello, None, None).is_err());
    }
}
