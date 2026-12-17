// 插件后端接口 v1 的类型，和 crates/core/src/plugin_api/mod.rs 一一对应（scripts/check-plugin-sdk.test.mjs 会查有没有对上）。
// 这里是线上 JSON 的形状；好用的函数在 index.ts。

/** devices.list 返回的设备 id（设备公钥），其他调用的 device 参数填它 */
export type DeviceId = string;

export type Permission =
  | "devices.read"
  | "storage"
  | "notify"
  | "fs.read"
  | "transfer"
  | "remote.call"
  | "fs.write"
  | "exec"
  | "screenshot"
  | "backup.export"
  | "backup.import"
  | `network:${string}`;

export type Call =
  | { method: "devices.list" }
  | { method: "exec"; device: DeviceId; command: string; cwd?: string; timeout_secs?: number }
  | { method: "fs.read"; device: DeviceId; path: string }
  | { method: "fs.list"; device: DeviceId; path: string }
  | { method: "fs.write"; device: DeviceId; path: string; text: string }
  | { method: "fs.edit"; device: DeviceId; path: string; old: string; new: string; all?: boolean }
  | { method: "files.send"; device: DeviceId; paths: string[]; to?: string }
  | { method: "files.pull"; device: DeviceId; paths: string[] }
  | { method: "screen.capture"; device: DeviceId; display?: string; max_width?: number }
  | { method: "storage.get"; key: string }
  | { method: "storage.set"; key: string; value: unknown }
  | { method: "storage.delete"; key: string }
  | { method: "storage.keys" }
  | { method: "backup.export" }
  | { method: "backup.import"; snapshot: BackupSnapshot };

export type Method = Call["method"];

export interface Device {
  id: DeviceId;
  name: string;
  /** macos / windows / linux / ios / android / harmony，不知道是 "" */
  platform: string;
  status: "online" | "offline" | "unknown";
  code?: string;
  local: boolean;
}

export interface ExecResult {
  code: number | null;
  signal: number | null;
  timed_out: boolean;
}

export interface FileText {
  path: string;
  text: string;
  size: number;
  /** 毫秒 */
  modified: number | null;
  readonly: boolean;
}

export interface DirEntry {
  name: string;
  dir: boolean;
  size: number;
}

export interface DirListing {
  path: string;
  parent: string | null;
  entries: DirEntry[];
  truncated: boolean;
}

export interface Saved {
  path: string;
  size: number;
  replaced: number;
}

export type TransferStatus = "waiting" | "running" | "done" | "failed" | "cancelled";

export interface TransferInfo {
  id: string;
  state: TransferStatus;
  total: number;
  done: number;
  files: number;
  paths: string[];
  error?: string;
}

export interface ScreenshotInfo {
  width: number;
  height: number;
  display: string;
  /** PNG 的 base64 */
  png: string;
}

/**
 * backup.export 的结果、backup.import 的参数：本机的连接历史、备注、受信和配对名单、中继设置。
 * 不含记住的设备密码、私钥、缓存的会话、壁纸、位置；中继口令（relays.entries[].token）会带上，要加密保存。
 * 列表每项都有 id（设备公钥；中继条目是中继编号），表都按设备 id 索引：几份快照可以按 id 去重拼起来。
 */
export interface BackupSnapshot {
  format: "p2pcli-backup";
  version: 1;
  /** 导出它的设备 */
  source: BackupSource;
  /** 导出时间，毫秒 */
  exported_at: number;
  /** 连接历史，一台设备一项 */
  recent: BackupRecentDevice[];
  /** 设备 id → 设备备注和会话备注 */
  remarks: Record<DeviceId, BackupRemarks>;
  /** 受信设备：来连本机不用密码 */
  trusted: BackupTrustedDevice[];
  /** 配对过的设备：能在后台看在线和会话列表，开终端照常要同意 */
  paired: BackupTrustedDevice[];
  relays: BackupRelays;
}

export interface BackupSource {
  id: DeviceId;
  name: string;
  platform: string;
}

export interface BackupRecentDevice {
  id: DeviceId;
  /** 最近用的 9 位设备码 */
  code: string;
  name: string;
  platform: string;
  /** 上次连的时间，毫秒 */
  last_used: number;
}

export interface BackupRemarks {
  /** 设备备注，没有是 "" */
  device: string;
  /** 会话编号 → 会话备注 */
  sessions: Record<string, string>;
}

export interface BackupTrustedDevice {
  id: DeviceId;
  name: string;
  platform: string;
  /** 加进名单的时间，毫秒 */
  added_at: number;
}

export interface BackupRelays {
  /** 用不用官方中继保底；导入时不动本机的这一项 */
  include_official: boolean;
  entries: BackupRelayEntry[];
  /** 设备 id → 连它时优先走的中继（中继的 id 或地址） */
  device_preferred: Record<DeviceId, string>;
}

export interface BackupRelayEntry {
  /** 中继编号（不是设备 id） */
  id: string;
  name: string;
  url: string;
  /** 中继口令，是密码 */
  token?: string;
  /** 自签证书的 SHA-256 指纹 */
  tls_fingerprint?: string;
  enabled: boolean;
  /** 远程画面能不能走这个中继 */
  allow_screen: boolean;
  max_screen_mbps?: number;
  quic_port?: number;
}

/** backup.import 的结果：各加了多少 */
export interface ImportSummary {
  recent_added: number;
  /** 设备备注、会话备注各算一条 */
  remarks_added: number;
  trusted_added: number;
  paired_added: number;
  /** 新加的中继，加上新加的“设备优先中继” */
  relays_added: number;
  /** 指向本机自己、跳过的条目 */
  skipped_self: number;
}

/** 每个调用的结果类型 */
export interface Results {
  "devices.list": Device[];
  exec: ExecResult;
  "fs.read": FileText;
  "fs.list": DirListing;
  "fs.write": Saved;
  "fs.edit": Saved;
  "files.send": TransferInfo;
  "files.pull": TransferInfo;
  "screen.capture": ScreenshotInfo;
  "storage.get": unknown;
  "storage.set": null;
  "storage.delete": boolean;
  "storage.keys": string[];
  "backup.export": BackupSnapshot;
  "backup.import": ImportSummary;
}

export type Event =
  | { event: "connecting"; device: DeviceId }
  /** 原始字节的 base64 */
  | { event: "stdout"; data: string }
  | { event: "stderr"; data: string }
  | { event: "progress"; transfer: TransferInfo };

export type ErrorCode =
  | "not_declared"
  | "denied"
  | "invalid_argument"
  | "no_such_device"
  | "unreachable"
  | "conflict"
  | "quota_exceeded"
  | "failed";

export interface CallError {
  code: ErrorCode;
  message: string;
}
