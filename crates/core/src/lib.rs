//! P2PCLI 核心：设备身份、点对点直连、配对码校验、远程终端。
//!
//! 连接层是 iroh：QUIC 加密直连，IPv6 优先、IPv4 打洞，打不通走中继。
//! 桌面端（Tauri）和开发用命令行都只调这里的接口。

pub mod agent_quota;
pub mod agents;
pub mod approval;
pub mod channel;
pub mod launchers;
pub mod client;
pub mod collaboration;
pub mod control;
pub mod diag;
pub mod dirs;
pub mod drop_target;
pub mod exec;
pub mod external_sync;
pub mod files;
#[cfg(feature = "host")]
pub mod friend_relay;
pub mod git_ops;
pub mod headless;
pub mod hop;
pub mod host;
pub mod http_proxy;
pub mod identity;
pub mod lan;
pub mod lsp;
pub mod modules;
pub mod natpredict;
pub mod net_env;
pub mod node;
pub mod passcode;
pub mod path;
pub mod portmap;
pub mod ports;
pub mod presence;
pub mod proto;
pub mod proxy;
pub mod quic;
pub mod remote_fs;
pub mod remote_ops;
#[cfg(feature = "host")]
pub mod remote_update;
/// 伪终端：只有被连的一方（和桌面端的“本机”终端）用，手机端不编
#[cfg(feature = "host")]
pub mod pty;
/// 用 tmux 控制模式接后台会话：历史在连接方本机，滚动不走网络
#[cfg(feature = "host")]
pub mod tmux_control;
pub mod rdv_ws;
pub mod relay;
pub mod relay_share;
pub mod rendezvous;
pub mod rescue;
#[cfg(feature = "host")]
pub mod rescue_host;
pub mod reverse;
pub mod router_oui;
/// 被连方给连过来的设备一个 SSH 服务（用户态 sshd）
#[cfg(feature = "host")]
pub mod ssh_host;
pub mod screen;
pub mod screen_audio;
pub mod screen_clip;
pub mod screen_keys;
pub mod screen_rtc;
pub mod store;
pub mod sessions;
mod session_diagnostics;
pub mod skill;
pub mod ticket;
pub mod v6;
pub mod vdd;
pub mod version_sync;
pub mod web_ide;
pub mod web_window;

/// 终端连接用的协议号
pub const ALPN_TERM: &[u8] = b"p2pcli/term/1";
/// 牵线服务器用的协议号
pub const ALPN_RDV: &[u8] = b"p2pcli/rdv/1";
/// 在线探测用的协议号：只看在线、延迟和配对过的会话列表，不弹窗、不开终端
pub const ALPN_PRESENCE: &[u8] = b"p2pcli/presence/1";
/// 传文件用的协议号：配对过的设备直接收，没配对过的弹窗问
pub const ALPN_FILE: &[u8] = b"p2pcli/file/1";
/// IPv6 直连时被连方往外发包用的协议号，对面不接，只为打开本机防火墙
pub const ALPN_PUNCH: &[u8] = b"p2pcli/punch/1";
/// 好友双直连免开埠应用层加密跳板协议号
pub const ALPN_HOP: &[u8] = b"p2pcli/hop/1";
/// 终端协议版本，两边不一致直接拒
pub const PROTO_VERSION: u32 = 2;

pub use iroh::{EndpointAddr, EndpointId};
