//! 插件后端接口，第 1 版（`apiVersion: 1`）。
//!
//! 这里是插件和 P2PCLI 之间的约定：插件能发哪些调用（[`Call`]）、每个调用要什么权限（[`Permission`]）、
//! 拿回什么（各个结果类型和 [`Event`]）。插件界面经消息桥、被控端插件经 QuickJS，最后都落到 [`dispatch`]。
//!
//! 稳定性：同一个版本里只加不改。加新调用、给结果加可选字段可以；改名、删字段、改语义要出第 2 版，
//! 第 1 版继续留着。所以这里的结果类型是单独定义的，不直接用内部结构（`KnownDevice`、`FileMeta` 这些会随实现改）。
//!
//! 权限在 [`dispatch`] 里先过 [`Gate`]，再办事；Gate 由调用方提供（桌面端弹窗确认、记操作记录都在那里做）。
//!
//! 改这里的调用、权限、错误码、事件或版本，要同步改 `docs/plugins/AGENTS.md`（给 AI 写插件看的）和
//! `docs/plugins/api.md`；`scripts/check-plugin-docs.test.mjs` 会查两份文档有没有漏。

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

use crate::modules::ModuleId;

pub mod audit;
pub mod backup;
mod dispatch;
pub mod grants;
pub mod manifest;
pub mod packages;
pub mod storage;

pub use backup::{
    BackupRecentDevice, BackupRelayEntry, BackupRelays, BackupRemarks, BackupSnapshot, BackupSource, BackupTrustedDevice,
    ImportSummary,
};
pub use dispatch::dispatch;

/// 当前接口版本。清单里的 `apiVersion` 写的就是它。
pub const API_VERSION: u32 = 1;

/// 插件能申请的权限。名字（序列化后的字符串）写在清单的 `permissions` 里，定了就不改。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Permission {
    /// 列设备、看在线状态
    #[serde(rename = "devices.read")]
    DevicesRead,
    /// 读写插件自己的数据
    #[serde(rename = "storage")]
    Storage,
    /// 发系统通知（只在界面那头用）
    #[serde(rename = "notify")]
    Notify,
    /// 读文件、列目录
    #[serde(rename = "fs.read")]
    FsRead,
    /// 发文件、拉文件
    #[serde(rename = "transfer")]
    Transfer,
    /// 调用对方设备上同一个插件的被控端部分（阶段 2 才有对应的调用）
    #[serde(rename = "remote.call")]
    RemoteCall,
    /// 写、改文件
    #[serde(rename = "fs.write")]
    FsWrite,
    /// 跑命令
    #[serde(rename = "exec")]
    Exec,
    /// 截屏
    #[serde(rename = "screenshot")]
    Screenshot,
    /// 读出本机的设备名单、备注、中继设置（备份用）
    #[serde(rename = "backup.export")]
    BackupExport,
    /// 往本机导入设备名单、备注、中继设置；可能让别的设备连本机不用密码，所以每次都问
    #[serde(rename = "backup.import")]
    BackupImport,
    /// 访问清单里写明的外网域名，形如 `network:api.example.com`（只在界面那头用，后端不经手）
    #[serde(untagged)]
    Network(NetworkHost),
}

/// `network:` 后面的域名，序列化成 `network:<域名>`。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NetworkHost(String);

impl NetworkHost {
    pub fn host(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for NetworkHost {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let host = s.strip_prefix("network:").ok_or_else(|| format!("不认识的权限：{s}"))?;
        // 要完整域名：至少两段，最后一段不能全是数字（不收 localhost、IP 地址）
        let labels: Vec<&str> = host.split('.').collect();
        let ok = labels.len() >= 2
            && host.len() <= 253
            && !labels.last().is_some_and(|tld| tld.chars().all(|c| c.is_ascii_digit()))
            && labels.iter().all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                    && !label.starts_with('-')
                    && !label.ends_with('-')
            });
        if !ok {
            return Err(format!("network 权限的域名不合规：{host}"));
        }
        Ok(Self(host.to_ascii_lowercase()))
    }
}

impl From<NetworkHost> for String {
    fn from(h: NetworkHost) -> Self {
        format!("network:{}", h.0)
    }
}

/// 权限怎么放行（方案里的“权限分级”表）。Gate 的实现按这个决定弹不弹窗。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantPolicy {
    /// 声明了就给
    Automatic,
    /// 安装时用户同意过就给
    AtInstall,
    /// 每台设备第一次用时弹窗确认
    FirstUsePerDevice,
    /// 每次都弹窗确认
    EveryTime,
}

impl Permission {
    pub fn policy(&self) -> GrantPolicy {
        match self {
            Self::DevicesRead | Self::Storage | Self::Notify => GrantPolicy::Automatic,
            Self::FsRead | Self::Transfer | Self::RemoteCall | Self::Network(_) | Self::BackupExport => GrantPolicy::AtInstall,
            Self::FsWrite | Self::Exec => GrantPolicy::FirstUsePerDevice,
            Self::Screenshot | Self::BackupImport => GrantPolicy::EveryTime,
        }
    }
}

/// 插件发来的一次调用。`method` 是方法名，其余字段是参数。
/// `device` 一律是 [`Device::id`]（设备公钥），不做模糊匹配：插件拿到的设备是哪台就是哪台。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method")]
pub enum Call {
    /// 列出知道的设备，结果是 [`Device`] 数组
    #[serde(rename = "devices.list")]
    DevicesList,
    /// 在设备上跑一条命令；输出经 [`Event::Stdout`]/[`Event::Stderr`] 随到随发，结果是 [`ExecResult`]
    #[serde(rename = "exec")]
    Exec {
        device: String,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
    },
    /// 读 UTF-8 文本文件（不超过 5 MB），结果是 [`FileText`]
    #[serde(rename = "fs.read")]
    FsRead { device: String, path: String },
    /// 列目录，结果是 [`DirListing`]
    #[serde(rename = "fs.list")]
    FsList { device: String, path: String },
    /// 整个写入文本文件，没有就新建；原来有 BOM 的保留。结果是 [`Saved`]
    #[serde(rename = "fs.write")]
    FsWrite { device: String, path: String, text: String },
    /// 按原文替换：`old` 必须正好出现一次（`all` 时全部替换），写回时核对文件没被别人改过。结果是 [`Saved`]
    #[serde(rename = "fs.edit")]
    FsEdit {
        device: String,
        path: String,
        old: String,
        new: String,
        #[serde(default)]
        all: bool,
    },
    /// 把本机文件（绝对路径）发到设备上。`to` 不写放进对方收件目录，不覆盖已有文件，只要 `transfer` 权限；
    /// 写了 `to` 会放到那个目录并覆盖同名文件，等于写文件，要 `fs.write` 权限。
    /// 进度经 [`Event::Progress`]，结果是 [`TransferInfo`]
    #[serde(rename = "files.send")]
    FilesSend {
        device: String,
        paths: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    /// 把设备上的文件拉到本机收件目录下以插件标识命名的文件夹（插件不能指定本机目录，免得覆盖本机文件；
    /// 同名文件只会覆盖这个插件自己以前拉过的）。
    /// 进度经 [`Event::Progress`]，结果是 [`TransferInfo`]，`paths` 是文件在本机上的位置
    #[serde(rename = "files.pull")]
    FilesPull { device: String, paths: Vec<String> },
    /// 截设备一张屏幕，结果是 [`ScreenshotInfo`]
    #[serde(rename = "screen.capture")]
    ScreenCapture {
        device: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_width: Option<u32>,
    },
    /// 读插件自己存的一项，结果是存的值；没有这个键是 null（存的值本身是 null 时也是 null，分不出来）
    #[serde(rename = "storage.get")]
    StorageGet { key: String },
    /// 存一项，值是任意 JSON；结果是 null
    #[serde(rename = "storage.set")]
    StorageSet { key: String, value: serde_json::Value },
    /// 删一项；结果是布尔，删掉了是 true，本来就没有是 false
    #[serde(rename = "storage.delete")]
    StorageDelete { key: String },
    /// 列出存了哪些键，结果是按字典序排好的字符串数组
    #[serde(rename = "storage.keys")]
    StorageKeys,
    /// 读出本机的连接历史、备注、受信和配对名单、中继设置，结果是 [`BackupSnapshot`]。
    /// 不含记住的设备密码、私钥、缓存的会话、壁纸、位置；中继口令会带上，插件要加密保存
    #[serde(rename = "backup.export")]
    BackupExport,
    /// 把快照合进本机，只加不改、跳过本机自己；结果是 [`ImportSummary`]
    #[serde(rename = "backup.import")]
    BackupImport { snapshot: Box<BackupSnapshot> },
}

impl Call {
    /// 方法名，和序列化的 `method` 一致
    pub fn method(&self) -> &'static str {
        match self {
            Self::DevicesList => "devices.list",
            Self::Exec { .. } => "exec",
            Self::FsRead { .. } => "fs.read",
            Self::FsList { .. } => "fs.list",
            Self::FsWrite { .. } => "fs.write",
            Self::FsEdit { .. } => "fs.edit",
            Self::FilesSend { .. } => "files.send",
            Self::FilesPull { .. } => "files.pull",
            Self::ScreenCapture { .. } => "screen.capture",
            Self::StorageGet { .. } => "storage.get",
            Self::StorageSet { .. } => "storage.set",
            Self::StorageDelete { .. } => "storage.delete",
            Self::StorageKeys => "storage.keys",
            Self::BackupExport => "backup.export",
            Self::BackupImport { .. } => "backup.import",
        }
    }

    /// 这个调用要的权限
    pub fn permission(&self) -> Permission {
        match self {
            Self::DevicesList => Permission::DevicesRead,
            Self::Exec { .. } => Permission::Exec,
            Self::FsRead { .. } | Self::FsList { .. } => Permission::FsRead,
            Self::FsWrite { .. } | Self::FsEdit { .. } => Permission::FsWrite,
            // 指定了对方目录的发送会覆盖同名文件，和写文件一样要每台设备确认
            Self::FilesSend { to: Some(_), .. } => Permission::FsWrite,
            Self::FilesSend { to: None, .. } | Self::FilesPull { .. } => Permission::Transfer,
            Self::ScreenCapture { .. } => Permission::Screenshot,
            Self::StorageGet { .. } | Self::StorageSet { .. } | Self::StorageDelete { .. } | Self::StorageKeys => {
                Permission::Storage
            }
            Self::BackupExport => Permission::BackupExport,
            Self::BackupImport { .. } => Permission::BackupImport,
        }
    }

    /// 操作的是哪台设备；不碰设备的调用是 None
    pub fn device(&self) -> Option<&str> {
        match self {
            Self::Exec { device, .. }
            | Self::FsRead { device, .. }
            | Self::FsList { device, .. }
            | Self::FsWrite { device, .. }
            | Self::FsEdit { device, .. }
            | Self::FilesSend { device, .. }
            | Self::FilesPull { device, .. }
            | Self::ScreenCapture { device, .. } => Some(device),
            Self::DevicesList
            | Self::StorageGet { .. }
            | Self::StorageSet { .. }
            | Self::StorageDelete { .. }
            | Self::StorageKeys
            | Self::BackupExport
            | Self::BackupImport { .. } => None,
        }
    }
}

/// `devices.list` 的一项
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    /// 设备公钥，其他调用的 `device` 参数填它
    pub id: String,
    pub name: String,
    /// macos / windows / linux / ios / android / harmony，不知道是空
    pub platform: String,
    /// 在线、离线，还没探测或不知道是 unknown
    pub status: DeviceStatus,
    /// 9 位设备码，连接历史里没有就是 None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// 是不是本机
    pub local: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceStatus {
    Online,
    Offline,
    Unknown,
}

/// `exec` 的结果
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecResult {
    /// 退出码；被信号结束、超时时可能没有
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub timed_out: bool,
}

/// `fs.read` 的结果
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileText {
    /// 规范化以后的完整路径
    pub path: String,
    pub text: String,
    pub size: u64,
    /// 修改时间，毫秒
    pub modified: Option<u64>,
    pub readonly: bool,
}

/// `fs.list` 的结果
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirListing {
    pub path: String,
    pub parent: Option<String>,
    /// 目录在前、文件在后，各自按名字排好
    pub entries: Vec<DirEntry>,
    /// 太多了只列了一部分
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub dir: bool,
    /// 文件字节数；目录是 0
    pub size: u64,
}

/// `fs.write`、`fs.edit` 的结果
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub path: String,
    pub size: u64,
    /// `fs.edit` 替换了几处；`fs.write` 是 0
    pub replaced: usize,
}

/// `files.send`、`files.pull` 的进度和结果
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransferInfo {
    pub id: String,
    pub state: TransferStatus,
    /// 一共多少字节、已经传了多少
    pub total: u64,
    pub done: u64,
    pub files: usize,
    /// 文件在接收方电脑上的完整路径（第一层每一项）
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    /// 等对方同意
    Waiting,
    Running,
    Done,
    Failed,
    Cancelled,
}

/// `screen.capture` 的结果
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenshotInfo {
    pub width: u32,
    pub height: u32,
    pub display: String,
    /// PNG 的 base64
    pub png: String,
}

/// 调用过程中推给插件的事件（结果之前）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// 还在连设备（对方可能要点同意），大约每秒一次
    Connecting { device: String },
    /// 命令的一段标准输出，原始字节的 base64
    Stdout { data: String },
    /// 命令的一段标准错误，原始字节的 base64
    Stderr { data: String },
    /// 传输进度
    Progress { transfer: TransferInfo },
}

/// 谁在调用
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub plugin: ModuleId,
    /// 插件清单里声明的权限
    pub declared: Vec<Permission>,
}

/// Gate 的判断
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// 拒绝，带给插件看的原因
    Deny(String),
}

pub type GateFuture<'a> = Pin<Box<dyn Future<Output = Verdict> + Send + 'a>>;

/// 每个调用办事前都要问一次。桌面端的实现按 [`Permission::policy`] 决定直接放行还是弹窗，并记操作记录；
/// 插件没在清单里声明的权限，[`dispatch`] 自己先拒掉，不会问到这里。
pub trait Gate: Send + Sync {
    fn check<'a>(&'a self, caller: &'a Caller, call: &'a Call) -> GateFuture<'a>;
}

/// 插件调用失败时给插件看的错误。`code` 稳定，插件可以按它分情况处理；`message` 给人看。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// 清单里没声明这个权限
    NotDeclared,
    /// 用户或策略拒绝了
    Denied,
    /// 参数不对
    InvalidArgument,
    /// 没有这台设备
    NoSuchDevice,
    /// 连不上设备
    Unreachable,
    /// 文件在读出来以后被别人改过
    Conflict,
    /// 插件存的数据超过上限
    QuotaExceeded,
    /// 其他错误
    Failed,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CallError {}

impl CallError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_names_are_the_manifest_strings() {
        let names = [
            (Permission::DevicesRead, "devices.read"),
            (Permission::Storage, "storage"),
            (Permission::Notify, "notify"),
            (Permission::FsRead, "fs.read"),
            (Permission::Transfer, "transfer"),
            (Permission::RemoteCall, "remote.call"),
            (Permission::FsWrite, "fs.write"),
            (Permission::Exec, "exec"),
            (Permission::Screenshot, "screenshot"),
            (Permission::BackupExport, "backup.export"),
            (Permission::BackupImport, "backup.import"),
        ];
        for (perm, name) in names {
            assert_eq!(serde_json::to_value(&perm).unwrap(), serde_json::json!(name));
            assert_eq!(serde_json::from_value::<Permission>(serde_json::json!(name)).unwrap(), perm);
        }
        let net: Permission = serde_json::from_value(serde_json::json!("network:API.Example.com")).unwrap();
        assert_eq!(net, Permission::Network(NetworkHost("api.example.com".into())));
        assert_eq!(serde_json::to_value(&net).unwrap(), serde_json::json!("network:api.example.com"));
        for bad in [
            "network:",
            "network:-a.com",
            "network:a..com",
            "network:a/b",
            "files.write",
            "network:*.com",
            "network:localhost",
            "network:192.168.1.1",
            "network:example.com:8080",
        ] {
            assert!(serde_json::from_value::<Permission>(serde_json::json!(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn calls_parse_from_plugin_json_and_know_their_permission() {
        let call: Call = serde_json::from_value(serde_json::json!({
            "method": "exec", "device": "abc", "command": "uname -a"
        }))
        .unwrap();
        assert_eq!(call.method(), "exec");
        assert_eq!(call.permission(), Permission::Exec);
        assert_eq!(call.device(), Some("abc"));
        assert_eq!(serde_json::to_value(&call).unwrap()["method"], "exec");

        let list: Call = serde_json::from_value(serde_json::json!({ "method": "devices.list" })).unwrap();
        assert_eq!(list.permission(), Permission::DevicesRead);
        assert_eq!(list.device(), None);

        assert!(serde_json::from_value::<Call>(serde_json::json!({ "method": "fs.delete", "device": "a" })).is_err());

        // 发到对方指定目录会覆盖文件，要 fs.write；只放收件目录要 transfer
        let send_to: Call = serde_json::from_value(serde_json::json!({
            "method": "files.send", "device": "a", "paths": ["/tmp/x"], "to": "~/work"
        }))
        .unwrap();
        assert_eq!(send_to.permission(), Permission::FsWrite);
        let send_inbox: Call =
            serde_json::from_value(serde_json::json!({ "method": "files.send", "device": "a", "paths": ["/tmp/x"] })).unwrap();
        assert_eq!(send_inbox.permission(), Permission::Transfer);

        let export: Call = serde_json::from_value(serde_json::json!({ "method": "backup.export" })).unwrap();
        assert_eq!((export.method(), export.permission(), export.device()), ("backup.export", Permission::BackupExport, None));
        let import: Call = serde_json::from_value(serde_json::json!({
            "method": "backup.import",
            "snapshot": { "format": "p2pcli-backup", "version": 1, "source": { "id": "a", "name": "A", "platform": "macos" }, "exported_at": 1 }
        }))
        .unwrap();
        assert_eq!((import.method(), import.permission(), import.device()), ("backup.import", Permission::BackupImport, None));
        assert!(serde_json::from_value::<Call>(serde_json::json!({ "method": "backup.import" })).is_err());
    }

    #[test]
    fn grant_policy_matches_the_plan() {
        assert_eq!(Permission::DevicesRead.policy(), GrantPolicy::Automatic);
        assert_eq!(Permission::FsRead.policy(), GrantPolicy::AtInstall);
        assert_eq!(Permission::Exec.policy(), GrantPolicy::FirstUsePerDevice);
        assert_eq!(Permission::FsWrite.policy(), GrantPolicy::FirstUsePerDevice);
        assert_eq!(Permission::Screenshot.policy(), GrantPolicy::EveryTime);
        assert_eq!(Permission::BackupExport.policy(), GrantPolicy::AtInstall);
        // 导入可能让别的设备连本机不用密码，每次都要问
        assert_eq!(Permission::BackupImport.policy(), GrantPolicy::EveryTime);
    }
}
