// 和 Rust 端对应的类型与调用
import { Channel, invoke } from "@tauri-apps/api/core";
import { unwrapCollaboration, type CollaborationAction, type CollaborationReply, type CollaborationDelivery, type CollaborationSession } from "./lib/collaboration";
import { t } from "@/i18n";
import { isMobile } from "./lib/platform";
import { pickPhoneFiles, stagePhoneFiles } from "./lib/phoneFiles";

export type PathKind = "ipv6" | "ipv4" | "relay" | "hop" | "local" | "unknown";
export interface PathInfo {
  kind: PathKind;
  rtt_ms: number | null;
  remote: string | null;
}

export interface RemoteInfo {
  endpoint_id: string;
  name: string;
  platform: string;
  user: string;
  /** 对方的软件版本、系统、会话管理器；旧版本不告诉 */
  version?: string | null;
  os?: string | null;
  multiplexer?: string | null;
}

/** 连接信息卡片用的统计；字节数、包数从连上开始累计，界面自己算速率 */
export interface ConnStats {
  path: PathInfo;
  /** 本机这头的地址：IPv6 直连一般是公网地址，IPv4 多半是内网地址 */
  local: string | null;
  /** 本机对外的 IPv4 公网地址 */
  public_v4: string | null;
  sent_bytes: number;
  recv_bytes: number;
  sent_packets: number;
  lost_packets: number;
}

export interface TerminalSession {
  id: string;
  created_at: number;
  attached: boolean;
  details?: {
    shell_ready?: boolean;
    window_index: number | null;
    window_name: string | null;
    window_count: number | null;
    command: string | null;
    current_path: string | null;
  } | null;
  /** 会话里跑着的命令行 AI；没认出来、或者对方是旧版本时没有 */
  agent?: AgentInfo | null;
  /** 别的设备（手机、别的电脑）开在本机上的会话：是谁开的。本机自己开的、远程设备上的会话没有 */
  owner?: SessionOwner | null;
}

export interface InstalledAgent { kind: string; name: string; command: string }

/** 同一条连接共享的会话快照；读取失败后不能再把旧 AI 状态当成实时状态。 */
/** 开这个会话的设备：只有本机列表里、别的设备开在本机上的会话才有 */
export interface SessionOwner {
  endpoint_id: string;
  /** 本机没记过这台设备时是空的 */
  name: string;
  platform: string;
}

export interface TerminalSessionSnapshot {
  sessions: TerminalSession[] | null;
  error: string | null;
}

/** AI 在干什么：干活中、等你确认、空闲 */
export type AgentState = "working" | "waiting" | "idle";
export interface AgentApproval {
  id: string;
  context: string;
  options: { id: number; label: string }[];
}
export interface AgentInfo {
  /** claude、codex 这种稳定标识，按它配图标 */
  kind: string;
  name: string;
  state: AgentState;
  /** 干活画面连续多少秒没有变化；达到疑似卡住阈值才提供，不代表进程已经退出 */
  unchanged_for?: number | null;
  /** 那台电脑上这种 AI 账号的额度；读不到就没有 */
  quota?: AgentQuota | null;
  /** 这个会话里的 AI 现在的模型、思考强度、权限模式；目前只有 Claude Code 有 */
  settings?: AgentSettings | null;
  approval?: AgentApproval | null;
}
/** 读不到的项没有 */
export interface AgentSettings {
  /** 显示用的名字，比如 Opus 5.5 */
  model?: string | null;
  /** low、medium、high、xhigh、max、auto */
  effort?: string | null;
  /** 权限模式，各家自己的叫法。Claude Code：default、acceptEdits、plan、auto、bypassPermissions、dontAsk；ZCode：build、edit、yolo、plan */
  mode?: string | null;
  /** 能切到的模型；Claude Code 的别名固定写在界面里，ZCode 按那台电脑上的配置来 */
  models?: { id: string; name: string }[];
  /** 当前模型能用的思考强度，同样只有按配置来的才有 */
  efforts?: string[];
}
export interface AgentQuota {
  windows: QuotaWindow[];
  /** 数据是什么时候记下的（秒） */
  at: number;
}
export interface QuotaWindow {
  /** 窗口多长：5 小时是 300，7 天是 10080 */
  minutes: number;
  used_percent: number;
  /** 什么时候重置（秒） */
  resets_at: number | null;
}

/** 对方电脑上一个目录的子目录 */
export interface DirListing {
  path: string;
  /** 已经是根目录时没有 */
  parent: string | null;
  dirs: string[];
  /** 子目录太多只回了一部分 */
  truncated: boolean;
}

/** 远程编辑：目录里的一项 */
export interface FsEntry {
  name: string;
  dir: boolean;
  size: number;
}
export interface EntryListing {
  path: string;
  parent: string | null;
  /** 目录在前、文件在后 */
  entries: FsEntry[];
  truncated: boolean;
}
/** 远程编辑：打开或保存后的文件信息 */
export interface FileMeta {
  path: string;
  /** 文件原始字节的 BLAKE3，保存时核对有没有被别人改过 */
  hash: string;
  size: number;
  /** 文件带 UTF-8 BOM；内容里不带，保存时后端加回去 */
  bom: boolean;
  readonly: boolean;
  mtime: number | null;
}
export interface OpenedFile { meta: FileMeta; text: string }
/** 远程编辑第二阶段：搜索、找文件、看文件变没变、文件操作、Git 状态 */
export type EditRequest =
  | { op: "search"; root: string; query: string; regex: boolean; case_sensitive: boolean; whole_word: boolean }
  | { op: "list_files"; root: string }
  | { op: "stat"; paths: string[] }
  | { op: "create_file"; path: string }
  | { op: "create_dir"; path: string }
  | { op: "rename"; from: string; to: string }
  | { op: "delete"; path: string }
  | { op: "git_status"; root: string }
  // Git 面板，需要对方有 git_v1；paths 相对仓库根目录
  | { op: "git_stage"; root: string; paths: string[] }
  | { op: "git_unstage"; root: string; paths: string[] }
  | { op: "git_discard"; root: string; paths: string[]; untracked: string[] }
  | { op: "git_commit"; root: string; message: string }
  | { op: "git_push"; root: string }
  | { op: "git_pull"; root: string }
  | { op: "git_log"; root: string; limit: number };
/** 列号、长度按 UTF-16 算，列号从 1 开始；preview_col 是匹配在预览里的位置，从 0 开始 */
export interface SearchMatch { line: number; col: number; len: number; preview: string; preview_col: number }
export interface SearchResult { files: { path: string; matches: SearchMatch[] }[]; truncated: boolean }
export interface FileList { root: string; files: string[]; truncated: boolean }
export interface FileStat { size: number; mtime: number | null; dir: boolean }
/** status 是 git status --porcelain 的两个字母，比如 " M"、"A "、"??"；path 相对 top，分隔符是 / */
/** prefix：请求的目录相对仓库根目录的位置（如 "app/src/"），按它把 entries 换算成文件树里的路径 */
/** upstream 是上游分支（如 origin/main），ahead/behind 是比它多几个、少几个提交 */
export interface GitStatus {
  top: string; prefix: string; branch: string | null; entries: { path: string; status: string }[];
  upstream?: string | null; ahead?: number; behind?: number;
}
export interface GitCommit { hash: string; short: string; author: string; time: number; subject: string }
export type EditReply =
  | { kind: "search"; result: SearchResult }
  | { kind: "files"; list: FileList }
  | { kind: "stats"; stats: (FileStat | null)[] }
  | { kind: "done" }
  | { kind: "git"; status: GitStatus | null }
  | { kind: "output"; text: string }
  | { kind: "log"; commits: GitCommit[] };

async function edit<K extends EditReply["kind"]>(connId: number, request: EditRequest, kind: K): Promise<Extract<EditReply, { kind: K }>> {
  const reply = await invoke<EditReply>("edit_op", { connId, request });
  if (reply.kind !== kind) throw new Error(`unexpected reply: ${reply.kind}`);
  return reply as Extract<EditReply, { kind: K }>;
}

/** 保存时文件被别人改过，后端报的错以它开头 */
export const CONFLICT_PREFIX = "conflict:";
/** 对方电脑上找不到某种语言的语言服务时，错误信息以它开头，后面跟语言 */
export const LSP_MISSING_PREFIX = "lsp_missing:";

/** 给代码编辑器窗口的请求：换根目录，和/或打开一个文件跳到某行 */
export interface EditorRequest { root?: string; path?: string; line?: number; col?: number }
export interface EditorBootstrap { endpoint_id: string; device_name: string; requests: EditorRequest[] }
export interface LspOpened { lsp_id: number; server: string; root: string }

/** 对方电脑上正在监听的端口 */
export interface ListeningPort { port: number; process?: string; pid?: number }
/** 一个正在进行的端口转发：对方的 remote_port 接到了本机的 local_port。按设备记，关标签、断网都不停；
 * saved 是记住了（本机端口固定，下次打开软件自动恢复）；problem 是本机端口被占、上次没连上对方这类问题 */
export interface ForwardView {
  id: number; endpoint_id: string; name: string; remote_port: number; local_port: number; connections: number;
  saved: boolean; problem: string | null;
}
export type ProxyKind = "http" | "socks5";
/** 反向端口转发：本机的 target 接到对方电脑的 127.0.0.1:remote_port；proxy 有值时是借网 */
export interface ReverseView { id: number; conn_id: number; endpoint_id: string; remote_port: number; target: string; proxy: ProxyKind | null; connections: number }
export type WebIdeBackendKind = "vscode_serve_web";
export type WebIdeDataMode = "reuse" | "isolated";
export type WebIdeProxyMode = "auto" | "direct" | "controller_proxy";
export type WebIdeOpenMode = "app_window" | "browser";
export type ControllerProxyExit = "direct_exit" | "external_proxy";
export type WebIdeStage =
  | "checking"
  | "downloading_cli"
  | "extracting_cli"
  | "starting_server"
  | "downloading_server"
  | "need_proxy_fallback"
  | "switching_proxy"
  | "ready";
export interface WebIdeStatus {
  backend: WebIdeBackendKind;
  supported: boolean;
  unsupported_reason?: string | null;
  os: string;
  arch: string;
  cli_installed: boolean;
  cli_source?: string | null;
  server_cached: boolean;
  cached_commit?: string | null;
  running: boolean;
  port?: number | null;
  token?: string | null;
  data_mode: WebIdeDataMode;
  proxy_mode: WebIdeProxyMode;
  using_controller_proxy: boolean;
  shim_port?: number | null;
}
export interface WebIdeStatusView {
  supported_by_remote: boolean;
  license_accepted: boolean;
  app_window_available: boolean;
  app_window_browser: string | null;
  configured_proxy: string | null;
  status: WebIdeStatus | null;
  local_port: number | null;
  url: string | null;
  proxy_exit: ControllerProxyExit;
}
export interface WebIdeStartParams {
  conn_id: number;
  folder: string | null;
  open_mode: WebIdeOpenMode;
  data_mode: WebIdeDataMode;
  proxy_mode: WebIdeProxyMode;
  proxy_exit: ControllerProxyExit;
  external_proxy: string | null;
  force_update: boolean;
  accept_license: boolean;
  allow_relay_download: boolean;
}
export interface WebIdeStartedView {
  url: string;
  local_port: number;
  remote_port: number;
  opened_with: WebIdeOpenMode;
  reused: boolean;
  using_controller_proxy: boolean;
  proxy_mode: WebIdeProxyMode;
  data_mode: WebIdeDataMode;
}
export interface WebIdeProgress {
  stage: WebIdeStage;
  downloaded_bytes?: number | null;
  total_bytes?: number | null;
  percent?: number | null;
  speed_bps?: number | null;
  using_controller_proxy: boolean;
  message: string;
}
export interface WebIdeProgressEvent {
  conn_id: number;
  endpoint_id: string;
  progress: WebIdeProgress;
}
export type WebWindowOpenMode = "app_window" | "browser";
export interface WebWindowStatus {
  cdp_backend: string;
  cdp_port?: number | null;
  cdp_running: boolean;
  cdp_connected: boolean;
  can_trigger_cdp_relay: boolean;
  server_running: boolean;
  server_port?: number | null;
  detail: string;
}
export interface WebWindowStatusView {
  supported_by_remote: boolean;
  status: WebWindowStatus | null;
  local_port: number | null;
  url: string | null;
}
export interface WebWindowStartParams {
  conn_id: number;
  initial_url?: string | null;
  cdp_port?: number | null;
  open_mode: WebWindowOpenMode;
  /** 窗口标题里显示的设备名 */
  device_name?: string | null;
}
/** 远程网页窗口启动时取：自己是哪台设备的、本机转发端口 */
export interface WebWindowBoot {
  endpoint_id: string;
  device_name: string;
  local_port: number;
}
/** 后端代连对方服务送回来的消息 */
export type WebWindowSocketEvent =
  | { kind: "text"; text: string }
  | { kind: "binary"; data: ArrayBuffer }
  | { kind: "closed" };
export interface WebWindowStartedView {
  url: string;
  local_port: number;
  remote_port: number;
  opened_with: WebWindowOpenMode;
  cdp_backend: string;
  cdp_connected: boolean;
}
export type LspEventView = { kind: "message"; message: string } | { kind: "closed"; reason: string | null };

export type ModuleId = "external_sync" | "agent_quota";
export interface ModulePlatforms {
  desktop: boolean;
  mobile: boolean;
}
export interface ModuleCapabilities {
  background_tasks: boolean;
  network_access: boolean;
  local_file_read: boolean;
}
export type ModuleRuntimeState = "stopped" | "running" | "failed";
export interface ModuleView {
  id: ModuleId;
  name: string;
  summary: string;
  risk_notice?: string | null;
  default_enabled: boolean;
  platforms: ModulePlatforms;
  capabilities: ModuleCapabilities;
  enabled: boolean;
  risk_acknowledged: boolean;
  state: ModuleRuntimeState;
  active_tasks: number;
  started_at: number | null;
  updated_at: number | null;
  last_error: string | null;
  data_exists: boolean;
  data_bytes: number;
  host_running: boolean;
}

export type QuotaSourceTier = "passive_file" | "official_cli";
export type QuotaAvailability =
  | "ok"
  | "no_snapshot"
  | "expired"
  | "unsupported_passive"
  | "not_authorized"
  | "cli_not_found"
  | "needs_login"
  | "breaker_tripped"
  | "unsupported_platform"
  | "error";

export type BreakerState =
  | { kind: "normal" }
  | {
      kind: "backoff429";
      tripped_at: number;
      retry_after: number;
      consecutive_hits: number;
      tier_secs: number;
      reason_code: string;
    }
  | {
      kind: "tripped403";
      tripped_at: number;
      reason_code: string;
    };

export interface QuotaWindowEntry {
  group?: string | null;
  label?: string | null;
  minutes: number;
  used_percent: number;
  resets_at?: number | null;
}

export type QuotaMetricKind = "budget" | "usage" | "info";

export interface QuotaMetricEntry {
  group?: string | null;
  label: string;
  kind: QuotaMetricKind;
  unit: string;
  used?: number | null;
  limit?: number | null;
  remaining?: number | null;
  display_value?: string | null;
  period?: string | null;
  resets_at?: number | null;
}

export interface AgentQuotaSnapshot {
  endpoint_id: string;
  device_name: string;
  platform: string;
  agent_kind: string;
  agent_name: string;
  windows: QuotaWindowEntry[];
  metrics?: QuotaMetricEntry[];
  plan_summary?: string | null;
  active_models?: string[];
  source_tier: QuotaSourceTier;
  availability: QuotaAvailability;
  collected_at?: number | null;
  stale: boolean;
  breaker_state: BreakerState;
  cooldown_until?: number | null;
  tier1_authorized: boolean;
  last_error_code?: string | null;
  is_local: boolean;
}

export interface Tier1ProviderConfig {
  enabled: boolean;
}

export interface AgentQuotaConfig {
  tier1_providers: Record<string, Tier1ProviderConfig>;
  auto_refresh_enabled: boolean;
  auto_refresh_interval_secs: number;
  min_cooldown_secs: number;
}

export type RefreshTrigger = "cached_only" | "manual" | "auto_foreground";

export interface RefreshOutcome {
  attempted: boolean;
  skipped_reasons: string[];
}

export type RemotePeerQuotaProbeState =
  | "ok"
  | "module_disabled"
  | "old_version_or_unsupported"
  | "not_paired"
  | "offline"
  | "error";

export interface RemotePeerQuotaStatus {
  endpoint_id: string;
  device_name: string;
  platform: string;
  state: RemotePeerQuotaProbeState;
  snapshot_count: number;
  collected_at: number;
  trusted?: boolean;
  can_remote_manage?: boolean;
  remote_version?: string | null;
  remote_channel?: string | null;
  tier1_antigravity_authorized?: boolean;
}

export interface QuotaOverview {
  module_enabled: boolean;
  generated_at: number;
  config: AgentQuotaConfig;
  snapshots: AgentQuotaSnapshot[];
  peers: RemotePeerQuotaStatus[];
  refresh_outcome: RefreshOutcome;
}

export type RemoteQuotaControlAction =
  | { op: "enable_module" }
  | { op: "set_tier1_provider"; provider: string; enabled: boolean }
  | { op: "refresh_manual"; provider?: string | null }
  | { op: "reset_breaker"; provider: string }
  | { op: "install_claude_statusline" };

export interface ClaudeStatusLineInstallReport {
  settings_path: string;
  script_path: string;
  output_path: string;
  chained_existing: boolean;
  already_configured: boolean;
}

export interface RemoteQuotaControlResult {
  ok: boolean;
  module_enabled: boolean;
  config?: AgentQuotaConfig | null;
  snapshots: AgentQuotaSnapshot[];
  refresh_outcome: RefreshOutcome;
  error?: string | null;
  claude_install?: ClaudeStatusLineInstallReport | null;
}

export interface ClaudeStatusLineGuide {
  settings_path: string;
  output_path: string;
  summary: string;
  settings_snippet: string;
  unix_command: string;
  windows_command: string;
  collected_example_ts: number;
}

export type SyncRole = "anchor" | "peer" | "off";
export type SyncBackendKind = "s3" | "github" | "web_dav" | "folder";
export type SecretStoreKind =
  | "macos_keychain"
  | "windows_credential_manager"
  | "linux_secret_service"
  | "encrypted_cache"
  | "memory_only";

export type SyncBackendConfig =
  | {
      kind: "s3";
      endpoint: string;
      bucket: string;
      region: string;
      prefix: string;
      path_style: boolean;
    }
  | {
      kind: "github";
      repo_url: string;
      branch: string;
      prefix: string;
      api_base_url: string;
    }
  | {
      kind: "web_dav";
      base_url: string;
      prefix: string;
      allow_insecure_lan_http: boolean;
    }
  | {
      kind: "folder";
      path: string;
    };

export type SyncBackendSecrets =
  | { kind: "none" }
  | {
      kind: "s3";
      access_key_id: string;
      secret_access_key: string;
      session_token?: string | null;
    }
  | {
      kind: "github";
      pat?: string | null;
      deploy_key_path?: string | null;
    }
  | {
      kind: "web_dav";
      username?: string | null;
      password?: string | null;
      bearer_token?: string | null;
    };

export interface SyncStatusView {
  module_enabled: boolean;
  role: SyncRole;
  vault_initialized: boolean;
  vault_unlocked: boolean;
  two_fa_enrolled: boolean;
  two_fa_pending: boolean;
  totp_enabled: boolean;
  vault_id?: string | null;
  local_endpoint_id?: string | null;
  local_fingerprint?: string | null;
  revocation_epoch: number;
  local_seq: number;
  known_event_count: number;
  enrolled_count: number;
  revoked_count: number;
  auto_allow_enrolled_peers: boolean;
  allow_encrypted_cache: boolean;
  secret_store_kind: SecretStoreKind;
  backend?: SyncBackendConfig | null;
  backend_has_secrets: boolean;
  anchor_endpoint_id?: string | null;
  allowed_peers_count: number;
  pending_sas_count: number;
  last_sync_at?: number | null;
  last_error?: string | null;
}

export interface SyncPeerView {
  endpoint_id: string;
  name: string;
  platform: string;
  trusted: boolean;
  paired: boolean;
  online: boolean;
  allowed_for_p2p: boolean;
  enrolled: boolean;
  revoked: boolean;
  fingerprint: string;
  app_version?: string | null;
  app_channel?: string | null;
  version_status?: VersionCompareStatus | null;
}

export type UpdateNoticePolicy = "auto_apply" | "notify" | "ignore";

export type VersionCompareStatus =
  | "up_to_date"
  | "behind"
  | "ahead"
  | "channel_mismatch"
  | "unsupported_legacy"
  | "offline"
  | "unknown";

export type FleetNotifyScope = "trusted" | "anchor_peers" | "all_known";

export type NotifyDeliveryOutcome =
  | "update_started"
  | "manual_required"
  | "notified"
  | "already_up_to_date"
  | "ahead"
  | "dismissed"
  | "policy_ignored"
  | "channel_mismatch"
  | "rejected_not_trusted"
  | "rate_limited"
  | "unsupported_legacy"
  | "offline_queued"
  | "offline_skipped"
  | "failed";

export interface PeerVersionInfo {
  version: string;
  channel: string;
  platform: string;
  arch: string;
  mode: string;
  portable: boolean;
  proto_version: number;
  update_policy: UpdateNoticePolicy;
  sync_role?: string | null;
}

export interface VersionUpdateNotice {
  notice_id: string;
  sender_endpoint_id: string;
  sender_name: string;
  sender_role: string;
  target_version: string;
  target_channel: string;
  message?: string | null;
  sent_at: number;
  force: boolean;
  allow_channel_mismatch: boolean;
  trigger_apply?: boolean;
}

export interface ReceivedVersionNotice {
  notice: VersionUpdateNotice;
  received_at: number;
  current_version_when_received: string;
  channel_mismatch: boolean;
  release_page_url: string;
  cli_install_hint: string;
}

export interface QueuedFleetNotice {
  notice_id: string;
  target_version: string;
  target_channel: string;
  sender_role: string;
  message?: string | null;
  force: boolean;
  allow_channel_mismatch: boolean;
  created_at: number;
  expires_at: number;
  pending_endpoints: string[];
  delivered_endpoints: string[];
}

export interface FleetPeerVersionView {
  endpoint_id: string;
  name: string;
  platform: string;
  trusted: boolean;
  paired: boolean;
  online: boolean;
  in_sync_whitelist: boolean;
  version?: string | null;
  channel?: string | null;
  arch?: string | null;
  mode?: string | null;
  portable?: boolean | null;
  sync_role?: string | null;
  update_policy?: UpdateNoticePolicy | null;
  status: VersionCompareStatus;
  queued_for_delivery: boolean;
  manual_update_hint?: string | null;
}

export interface PeerNotifyDeliveryResult {
  endpoint_id: string;
  name: string;
  outcome: NotifyDeliveryOutcome;
  peer_version?: string | null;
  peer_channel?: string | null;
  detail?: string | null;
}

export interface VersionSyncStatusView {
  local_version: string;
  local_channel: string;
  local_mode: string;
  portable: boolean;
  release_page_url: string;
  receive_policy: UpdateNoticePolicy;
  auto_notify_peers: boolean;
  last_announced_version?: string | null;
  pending_notice?: ReceivedVersionNotice | null;
  queued_fleet_notice?: QueuedFleetNotice | null;
  dismissed_versions: string[];
}

export interface FleetVersionsPayload {
  local: PeerVersionInfo;
  peers: FleetPeerVersionView[];
}

export interface VersionNotifyPayload {
  results: PeerNotifyDeliveryResult[];
  status: VersionSyncStatusView;
}

export interface PeerDistributeResult {
  endpoint_id: string;
  name: string;
  ok: boolean;
  pushed_events: number;
  pulled_events: number;
  error?: string | null;
}

export interface BackendTestReport {
  backend: SyncBackendKind;
  target: string;
  readable: boolean;
  writable: boolean;
  object_count: number;
  warning?: string | null;
  detail: string;
}

export interface SyncPushPullReport {
  action: string;
  uploaded_events: number;
  downloaded_events: number;
  applied_recent: number;
  applied_remarks: number;
  applied_trust: number;
  applied_relays: boolean;
  rejected_events: string[];
  revocation_epoch: number;
}

export interface TwoFaSetupOutput {
  vault_id: string;
  totp_secret_b32: string;
  otpauth_uri: string;
  recovery_codes: string[];
}

export interface DeviceEnrollmentCert {
  cert_id: string;
  vault_id: string;
  subject_endpoint_id: string;
  subject_name: string;
  subject_fingerprint: string;
  issuer_endpoint_id: string;
  issued_at: number;
  expires_at?: number | null;
  method: "vault_root" | "p2p_sas" | "totp" | "recovery_code";
}

export interface SignedRevocation {
  vault_id: string;
  revocation_epoch: number;
  revoked_endpoint_id: string;
  revoked_by_endpoint_id: string;
  revoked_at: number;
  reason?: string | null;
}

export interface PendingSasRecord {
  request: {
    request_id: string;
    vault_id: string;
    candidate_endpoint_id: string;
    candidate_name: string;
    candidate_platform: string;
    approver_endpoint_id: string;
    created_at: number;
  };
  sas_code: string;
  candidate_fingerprint: string;
  state: "pending" | "approved" | "rejected" | "expired";
  issued_cert?: DeviceEnrollmentCert | null;
}

export interface SasRequestCreated {
  request_id: string;
  approver_endpoint_id: string;
  sas_code: string;
  local_fingerprint: string;
  expires_at: number;
}

export type SyncRpcRequest =
  | { op: "status" }
  | { op: "init"; passphrase: string; enable_totp?: boolean; fast_kdf?: boolean; remember_unlock_key?: boolean }
  | { op: "unlock"; passphrase: string; remember_unlock_key?: boolean }
  | { op: "lock" }
  | { op: "configure_backend"; config: SyncBackendConfig; secrets: SyncBackendSecrets; allow_encrypted_cache?: boolean }
  | { op: "test_backend" }
  | { op: "clear_backend" }
  | { op: "set_role"; role: SyncRole; anchor_endpoint_id?: string | null }
  | { op: "peers_list" }
  | { op: "peer_allow"; target: string; allow: boolean }
  | { op: "set_auto_allow_enrolled"; enabled: boolean }
  | { op: "push" }
  | { op: "pull"; peer_target?: string | null }
  | { op: "distribute"; target?: string | null }
  | { op: "setup2fa"; regenerate_recovery?: boolean }
  | { op: "request_sas"; target: string }
  | { op: "poll_sas"; target: string; request_id: string }
  | { op: "list_pending_sas" }
  | { op: "approve_sas"; request_id_or_device: string; approve: boolean }
  | { op: "verify2fa"; code: string }
  | { op: "verify_recovery"; code: string }
  | { op: "revoke_device"; target: string; reason?: string | null }
  | { op: "list_details" };

export type SyncRpcResponse =
  | { res: "status"; status: SyncStatusView }
  | { res: "initialized"; status: SyncStatusView; two_fa?: TwoFaSetupOutput | null; warning?: string | null }
  | { res: "backend_configured"; status: SyncStatusView; secret_store_kind: SecretStoreKind; warning?: string | null }
  | { res: "backend_tested"; report: BackendTestReport }
  | { res: "peers"; peers: SyncPeerView[] }
  | { res: "sync_report"; report: SyncPushPullReport; status: SyncStatusView }
  | { res: "distributed"; results: PeerDistributeResult[]; status: SyncStatusView }
  | { res: "two_fa_setup"; setup: TwoFaSetupOutput; status: SyncStatusView }
  | { res: "sas_requested"; request: SasRequestCreated }
  | { res: "sas_pending"; pending: PendingSasRecord[] }
  | { res: "sas_approved"; cert: DeviceEnrollmentCert; status: SyncStatusView }
  | { res: "sas_rejected"; request_id: string; reason: string; status: SyncStatusView }
  | { res: "sas_poll_result"; state: string; enrolled: boolean; status: SyncStatusView }
  | { res: "verified"; cert: DeviceEnrollmentCert; status: SyncStatusView }
  | { res: "revoked"; revocation: SignedRevocation; status: SyncStatusView }
  | {
      res: "details";
      status: SyncStatusView;
      enrolled_certs: DeviceEnrollmentCert[];
      revocations: SignedRevocation[];
      pending_sas: PendingSasRecord[];
    };

export interface OpenedTerminal { term_id: number; session_id: string }

export interface Connected {
  conn_id: number;
  code: string | null;
  info: RemoteInfo;
  path: PathInfo;
  /** 连接时勾了互相信任并且已经记下 */
  mutual: boolean;
}

export type RejectCode = "need_password" | "bad_password" | "denied" | "timeout" | "locked" | "version" | "controller_only";
export interface ConnectFail {
  reject: RejectCode | null;
  message: string;
}

export interface SessionSummary {
  session: number;
  remote: string;
  name: string;
  platform: string;
  terminals: number;
  since: number;
}

export interface RecentDevice {
  code: string;
  endpoint_id: string;
  name: string;
  platform: string;
  last_used: number;
}

export interface TrustedView {
  endpoint_id: string;
  name: string;
  platform: string;
  added_at: number;
}

export type ServerState =
  | { state: "none" }
  | { state: "connecting" }
  | { state: "online" }
  | { state: "offline"; error: string };

export interface RdvServerState {
  address: string;
  primary: boolean;
  status: ServerState;
  code: string | null;
}

export interface Overview {
  /** 本机自己：常驻的一条连接，侧边栏的“本机”用它开本地终端、读会话 */
  local?: { conn_id: number; info: RemoteInfo } | null;
  name: string;
  platform: string;
  endpoint_id: string;
  code: string | null;
  password: string;
  /** 配对密码固定了，重启也不变 */
  password_fixed: boolean;
  server: ServerState;
  /** 各牵线服务器的逐台登记状态（内置双活启用时有多条） */
  servers?: RdvServerState[];
  sessions: SessionSummary[];
  recent: RecentDevice[];
  remarks: Record<string, { device: string; sessions: Record<string, string> }>;
  /** 局域网里发现的设备 */
  nearby: NearbyDevice[];
  /** 连接历史里各台设备的在线、线路、延迟、会话列表 */
  devices: DeviceStatus[];
  trusted: TrustedView[];
  /** 同意过一次的设备：能在后台看延迟和自己的会话列表 */
  paired: TrustedView[];
  /** 收到的文件放在哪 */
  inbox_dir: string;
  /** 正在看本机画面的设备 */
  screen_viewers?: ScreenViewer[];
}

/** 正在看本机画面的一台设备 */
export interface ScreenViewer {
  id: number;
  session: number;
  remote: string;
  name: string;
  control: boolean;
  since: number;
}

/** 有设备要看本机画面 */
export interface ScreenRequest {
  id: number;
  remote: string;
  name: string;
  platform: string;
  trusted: boolean;
  /** 输对配对密码连进来的，界面直接放行，不会弹这个窗 */
  by_password: boolean;
  control: boolean;
  /** 设置里只允许看 */
  view_only: boolean;
}

/** 谁能让本机盖上隐私屏：只有受信设备、能操作的都能、谁都不能 */
export type PrivacyAllow = "trusted" | "all" | "off";

export interface PrivacySettings {
  allow: PrivacyAllow;
  /** "black"、"preset0" ~ "preset2"、"image" */
  background: string;
  clock_off: boolean;
  /** 自己写的那行字，空是默认的（写着谁在操作） */
  message: string;
  /** 增强模式：本机屏幕整个变黑（只有 macOS 支持） */
  blackout?: boolean;
}

export interface ScreenTabEntry {
  endpoint_id: string;
  name: string;
  platform: string;
}

export interface ScreenWindowStateView {
  window_label: string;
  is_hub: boolean;
  tabs: ScreenTabEntry[];
  active_endpoint_id: string;
  pip: boolean;
  pip_opacity: number;
  native_opacity_supported: boolean;
}

export interface ScreenSettings {
  supported: boolean;
  enabled: boolean;
  view_only: boolean;
  /** 这台电脑能开隐私屏 */
  privacy_supported: boolean;
  /** 这台电脑能开增强隐私屏（本机屏幕整个变黑） */
  privacy_blackout_supported: boolean;
  privacy: PrivacySettings;
  /** 选过自己的背景图片 */
  privacy_has_image: boolean;
  capture_permission: boolean;
  control_permission: boolean;
  /** 录屏是这次打开以后才允许的，要重开 P2PCLI 才生效 */
  capture_needs_restart: boolean;
  /** 第一次打开时的权限引导点过“以后再说”或“完成” */
  guide_done: boolean;
  /** Windows 远程剪贴板 CF_HDROP 实体文件落地兼容（仅 Windows 显示） */
  clip_hdrop_supported?: boolean;
  clip_hdrop_enabled?: boolean;
  clip_hdrop_max_mb?: number;
  /** 远控结束/断线超时自动锁定本机屏幕（仅桌面被控端支持，默认关闭） */
  disconnect_lock_supported?: boolean;
  disconnect_lock_enabled?: boolean;
  disconnect_lock_delay_secs?: number;
  /** 多台设备远控画面合并到单窗口分页 */
  single_window_tabs?: boolean;
  /** 配对过的设备能在首页卡片上看到本机壁纸 */
  wallpaper_share?: boolean;
}

export type DropTargetSource = "explorer" | "desktop" | "inbox";

export interface ScreenDropResult {
  transfer_id: string;
  conn_id: number | null;
  mode: "inbox" | "focus";
  target: string;
  source: DropTargetSource | null;
  clipboard_will_set: boolean;
}

export interface ScreenDropClipboardEvent {
  transfer_id: string;
  conn_id: number;
  ok: boolean;
  count: number;
  target: string;
  source: DropTargetSource;
  error: string | null;
}

export type ScreenQuality = "sharp" | "balanced" | "smooth";
/** 视频编码格式：两边都支持 H.265 就用它（同样画质省三到五成码率），不然用 H.264 */
export type ScreenCodec = "h264" | "h265";

export interface ScreenDisplay {
  id: string;
  name: string;
  width: number;
  height: number;
  primary: boolean;
  /** 刷新率（Hz），老版本不带 */
  refresh_hz?: number;
  /** 能换成的分辨率（能操作、对方能换时才有） */
  modes?: ScreenDisplayMode[];
  /** 现在的分辨率 */
  mode?: ScreenDisplayMode;
  /** P2PCLI 建的虚拟屏 */
  virtual?: boolean;
}

/** 屏幕的一种分辨率，按系统界面的大小算；hidpi 是 macOS 的 HiDPI 档（像素两倍，更细） */
export interface ScreenDisplayMode {
  width: number;
  height: number;
  hidpi?: boolean;
}

export type ScreenKeyProfile = "auto" | "general" | "terminal" | "ide" | "raw";

export interface ScreenLockKeys {
  caps?: boolean;
  num?: boolean;
  scroll?: boolean;
}

export interface KeyGrabStatusView {
  active: boolean;
  supported: boolean;
  degraded_reason: string | null;
}

export type KeyGrabEventPayload =
  | {
      kind: "key";
      code: string;
      down: boolean;
      shift: boolean;
      ctrl: boolean;
      alt: boolean;
      meta: boolean;
    }
  | { kind: "escaped" };

export interface ScreenStarted {
  displays: ScreenDisplay[];
  display: string;
  control: boolean;
  control_note?: string | null;
  /** 对方同意互通剪贴板；老版本没有这项 */
  clipboard?: boolean;
  /** 对方认得送文字、锁定鼠标这几种键鼠事件；老版本没有这项 */
  input_v2?: boolean;
  /** 对方替我们转换快捷键（⌘ 和 Ctrl、行首行尾这些）：发原样的键；老版本没有这项，那时自己对调 ⌘ 和 Ctrl */
  translate_keys?: boolean;
  /** 对方支持动态切换快捷键场景与直发组合键 */
  key_config?: boolean;
  /** 会话开始时被连方的锁定键状态 */
  lock_keys?: ScreenLockKeys;
  /** 对方能传声音；0 或者没有是不能（老版本、系统不支持） */
  audio_token?: number;
  /** 能让对方盖上隐私屏；老版本没有这项 */
  privacy?: boolean;
  /** 能换分辨率 */
  display_modes?: boolean;
  /** 能建、删虚拟屏 */
  virtual_displays?: boolean;
  /** 对方支持动态调整静止补清晰与弱网降分辨率（老版本没有这项，不能发送 adaptive_config） */
  adaptive_quality?: boolean;
  /** 反向麦克风接收 token（0 表示不支持，且默认不启用发送） */
  mic_token?: number;
  mic_driver_ready?: boolean;
  mic_device_name?: string | null;
  /** Windows VDD 依窗口动态匹配分辨率与比例 */
  vdd_dynamic_match?: boolean;
  vdd_matched_display?: string | null;
  /** Windows 可选高权限系统服务 */
  service_control?: boolean;
  host_privilege?: HostPrivilegeStatus | null;
}

export interface VddMatchRequest {
  width: number;
  height: number;
  scale_percent: number;
  refresh_hz: number;
  pause_physical: boolean;
}

export type VddDriverState = "not_installed" | "disabled" | "ready";

export interface VddStatusView {
  supported: boolean;
  state: VddDriverState;
  driver_name: string | null;
  pipe_connected: boolean;
  config_path: string | null;
  virtual_display_ids: string[];
  release_url: string;
  arch: string;
  note: string | null;
}

export interface HostPrivilegeStatus {
  elevated: boolean;
  service_installed: boolean;
  service_running: boolean;
  secure_desktop: boolean;
  uipi_blocked: boolean;
  blocked_process?: string | null;
  can_install_service: boolean;
}

export interface WinServiceStatusView {
  supported: boolean;
  installed: boolean;
  running: boolean;
  auto_start: boolean;
  helper_connected: boolean;
  standby_active: boolean;
  elevated: boolean;
  bundled_available: boolean;
  can_install: boolean;
  data_dir: string | null;
  note: string | null;
}

export interface WinMicCandidateView {
  id: string;
  name: string;
  is_default: boolean;
  is_virtual: boolean;
  driver_kind: string;
}

export interface WinMicEndpointView {
  supported: boolean;
  driver_ready: boolean;
  selected_device: string | null;
  active_device: string | null;
  devices: WinMicCandidateView[];
  install_hint: string | null;
}

/** 对方在用的编码器 */
export interface ScreenEncoderInfo {
  name: string;
  hardware: boolean;
}

export interface ScreenVideoConfig {
  codec: string;
  width: number;
  height: number;
  /** avcC，base64 */
  description: string;
  /** 全范围（0~255）；没有就是视频范围（16~235） */
  full_range?: boolean;
  /** 色域；没有就是 sRGB */
  primaries?: "bt709" | "p3";
  /** 码流本身就是 4:4:4（H.265 的 4:4:4 档次）；没有就是 4:2:0 */
  chroma444?: boolean;
}

export type ScreenMouseButton = "left" | "right" | "middle" | "back" | "forward";
export type ScreenInput =
  | { k: "move"; x: number; y: number }
  | { k: "button"; button: ScreenMouseButton; down: boolean; x: number; y: number }
  | { k: "wheel"; dx: number; dy: number; x: number; y: number }
  | { k: "key"; code: string; down: boolean }
  | { k: "release_all" }
  // 下面几种只在对方 ScreenStarted.input_v2 为真时发
  | { k: "text"; text: string }
  | { k: "relative_move"; dx: number; dy: number }
  | { k: "button_here"; button: ScreenMouseButton; down: boolean }
  | { k: "wheel_here"; dx: number; dy: number };

export type ScreenViewerMsg =
  | { t: "key_frame" }
  | { t: "switch"; display: string }
  | { t: "set_quality"; quality: ScreenQuality }
  | { t: "input"; ev: ScreenInput }
  /** 只在对方 ScreenStarted.translate_keys 为真时发 */
  | { t: "translate_keys"; on: boolean }
  /** 只在对方 ScreenStarted.key_config 为真时发 */
  | { t: "key_config"; profile: ScreenKeyProfile; alt_shortcuts: boolean }
  /** 只在对方 ScreenStarted.key_config 为真时发 */
  | { t: "send_chord"; codes: string[] }
  /** 同步锁定键状态到被连方 */
  | { t: "sync_lock_keys"; state: ScreenLockKeys }
  /** 只在对方 ScreenStarted.privacy 为真时发 */
  | { t: "privacy"; on: boolean }
  /** 只在 ScreenStarted.display_modes 为真时发 */
  | { t: "set_mode"; display: string; mode: ScreenDisplayMode }
  /** 只在 ScreenStarted.virtual_displays 为真时发 */
  | { t: "add_virtual"; mode: ScreenDisplayMode }
  | { t: "remove_virtual"; display: string }
  /** 只在 ScreenStarted.adaptive_quality 为真时发 */
  | { t: "adaptive_config"; still_crisp: boolean; adaptive_resolution: boolean }
  /** 只在 ScreenStarted.vdd_dynamic_match 为真时发 */
  | { t: "match_virtual_display"; req: VddMatchRequest }
  | { t: "disable_matched_virtual_display" }
  /** 只在 ScreenStarted.service_control 为真且权限受阻时由用户手动点击触发 */
  | { t: "prompt_service_install" };

export type ScreenHostMsg =
  | { t: "paused"; reason: "relay" | "connecting" }
  | { t: "resumed" }
  | { t: "switched"; display: string }
  | { t: "stats"; bitrate: number; fps: number; target_fps?: number; encoder?: ScreenEncoderInfo; encode_us?: number; scale_percent?: number; webrtc?: boolean; webrtc_relay?: boolean }
  | { t: "cursor"; x: number; y: number; visible: boolean }
  | { t: "cursor_shape"; shape: ScreenCursorShape }
  /** 被连方的锁定键状态变化 */
  | { t: "lock_keys"; state: ScreenLockKeys }
  /** 隐私屏现在盖没盖着；note 是没盖成或被撤掉的原因 */
  | { t: "privacy"; on: boolean; note?: string }
  /** 屏幕列表变了（换了分辨率、建了或删了虚拟屏）；note 是没办成的原因 */
  | { t: "displays"; displays: ScreenDisplay[]; note?: string }
  /** 被控端遇 UIPI / UAC / 安全桌面拦截 */
  | { t: "privilege_blocked"; status: HostPrivilegeStatus; reason?: string };

/** 对方指针的样子：RGBA（base64），热点按图片像素，scale 是图片像素和屏幕点的比例 */
export interface ScreenCursorShape {
  id: number;
  width: number;
  height: number;
  hot_x: number;
  hot_y: number;
  scale: number;
  rgba: string;
}

/** 画面窗口收到的东西 */
export type ScreenStreamEvent =
  | { t: "config"; config: ScreenVideoConfig }
  | { t: "host"; msg: ScreenHostMsg }
  | { t: "closed"; reason: string | null }
  /** 提示：剪贴板内容走中继传（中继只是兜底，会比较慢） */
  | { t: "notice"; kind: "clip_relay" }
  | { t: "frame"; key: boolean; seq: number; data: Uint8Array }
  /** 一段解好的声音：48 kHz 立体声，左右交错 */
  | { t: "audio"; pcm: Float32Array };

export type PresenceState = "checking" | "online" | "offline" | "old_version";

export interface DeviceStatus {
  endpoint_id: string;
  state: PresenceState;
  /** 正在建立探测连接或读取探测结果 */
  probing: boolean;
  path: PathInfo | null;
  /** 对方认不认我；还没探测到是 null */
  paired: boolean | null;
  /** 刚从对方拿到的，或者上次记住的 */
  sessions: TerminalSession[];
  sessions_live: boolean;
  sessions_at: number | null;
  /** 本机记住的对方壁纸的标记：变了就重新读小图；没有就显示按系统区分的渐变 */
  wallpaper?: string | null;
}

export interface NearbyDevice {
  endpoint_id: string;
  name: string;
  platform: string;
  online: boolean;
}

export interface IncomingRequest {
  id: number;
  remote: string;
  name: string;
  platform: string;
  /** 本机连过的设备反过来要连本机：没要配对密码，只靠主人点同意 */
  known: boolean;
}

/** 没配对过的设备要发文件过来 */
export interface FileRequest {
  id: number;
  remote: string;
  name: string;
  platform: string;
  files: number;
  total: number;
  /** 前几项的名字 */
  items: string[];
}

export type TransferState = "connecting" | "waiting" | "running" | "done" | "failed";
export interface Transfer {
  id: string;
  direction: "send" | "receive";
  peer: string;
  peer_name: string;
  label: string;
  files: number;
  total: number;
  done: number;
  state: TransferState;
  error: string | null;
  /** 存在接收方哪个目录、第一层每一项的路径，都是接收方电脑上的路径 */
  dir: string | null;
  paths: string[];
  started_at: number;
  finished_at: number | null;
  /** 并发分段时用了几条流；0 是一条流（对方是旧版本，或者关了并发） */
  lanes?: number;
  /** 并发分段传输的诊断：往返延迟、丢包、时间花在读盘还是等网络上，查慢的时候看 */
  diag?: string;
  /** 现在走的是中继（直连优先，中继只是兜底，会比较慢） */
  relay?: boolean;
}

/** 终端里用的命令行工具 p2pcli */
export interface CliStatus {
  path: string | null;
  installed: boolean;
  on_path: boolean;
  /** 开发版没带 */
  bundled: boolean;
}

/** 一个 AI 的使用说明现在什么情况 */
export type AiHintState = "missing" | "current" | "outdated" | "foreign";

/** 给本机的 AI 装的 p2pcli 使用说明：检测到的每个位置 */
export interface AiHintRow {
  /** 读这个位置的 AI */
  ais: string[];
  /** SKILL.md 的完整路径，操作时用它指定是哪一行 */
  path: string;
  state: AiHintState;
}

export interface AiHintStatus {
  /** 启动时自动安装和更新 */
  auto: boolean;
  rows: AiHintRow[];
}

export type HostEvent =
  | { type: "request_cancelled"; id: number }
  | { type: "files_received"; from: string; from_name: string; files: number; total: number; dir: string; paths: string[] }
  | { type: "connected"; session: number; remote: string; name: string; platform: string; trusted: boolean }
  | { type: "disconnected"; session: number }
  | { type: "terminal_opened"; session: number }
  | { type: "terminal_closed"; session: number }
  | { type: "version_update_notified"; notice: ReceivedVersionNotice }
  | { type: "remote_update_requested"; notice: ReceivedVersionNotice }
  | { type: "external_sync_changed"; reason: string; peer_name?: string | null; sas_code?: string | null };

export type TermStatus = { type: "exited"; code: number | null } | { type: "closed"; reason: string | null };

export interface RelayEntry {
  id: string;
  name: string;
  url: string;
  token?: string | null;
  tls_fingerprint?: string | null;
  enabled: boolean;
  allow_screen: boolean;
  max_screen_mbps?: number | null;
  quic_port?: number | null;
}

export interface RelayPoolConfig {
  include_official: boolean;
  entries: RelayEntry[];
  device_preferred: Record<string, string>;
}

export interface RelayProbeResult {
  id: string;
  name: string;
  url: string;
  official: boolean;
  enabled: boolean;
  allow_screen: boolean;
  online: boolean;
  rtt_ms: number | null;
  home: boolean;
  auth_ok: boolean | null;
  error: string | null;
}

/** 连接过的设备共享给本机的中继 */
export interface SharedRelay {
  entry: RelayEntry;
  /** 共享它的设备公钥 */
  from: string;
  from_name: string;
  added_at: number;
}
/** 一键部署自建中继：服务器登录信息 + 可选域名，其余自动 */
export interface EasyDeployRequest {
  host: string;
  port?: number | null;
  user?: string | null;
  auth: { kind: "password"; password: string } | { kind: "key"; path?: string | null; passphrase?: string | null };
  domain?: string | null;
  name?: string | null;
  max_screen_mbps?: number | null;
  with_rendezvous?: boolean;
  mirror?: string | null;
}
export type EasyDeployStep = "connect" | "check" | "install" | "verify";
export type EasyDeployEvent =
  | { kind: "step"; step: EasyDeployStep; state: "running" | "done" | "failed" }
  | { kind: "log"; line: string };
export interface EasyDeployResult {
  share_link: string;
  entry: RelayEntry;
  /** 从这台电脑连上了 */
  verified: boolean;
  /** 装好了但没连通时的说明（多半是安全组没放行） */
  warning: string | null;
}

export interface RelayOfferCard {
  url: string;
  name: string;
  token: string;
  tls_fingerprint?: string | null;
  allow_screen: boolean;
  max_screen_mbps?: number | null;
  quic_port?: number | null;
  expires_at_unix?: number | null;
  lender_name?: string | null;
}

export interface RelayOfferRequest {
  id: number;
  remote: string;
  name: string;
  platform: string;
  offer: RelayOfferCard;
}

export interface HopRequest {
  id: number;
  requester: string;
  requester_name: string;
  requester_platform: string;
  target: string;
  target_name: string;
}

export interface RelayPinholeReport {
  ipv6_pcp_tcp?: string | null;
  ipv6_pcp_udp?: string | null;
  ipv4_mapped_tcp?: string | null;
  ipv4_mapped_udp?: string | null;
  upnp_available: boolean;
  nat_pmp_available: boolean;
  pcp_v4_available: boolean;
  pcp_v6_supported: boolean;
  detail: string;
}

export interface FriendRelayConfig {
  enabled: boolean;
  display_name?: string | null;
  https_port: number;
  quic_port?: number | null;
  public_host?: string | null;
  per_client_mbps: number;
  total_mbps: number;
  daily_quota_mb: number;
  monthly_quota_mb: number;
  max_concurrent_friends: number;
  allow_screen: boolean;
  max_screen_mbps: number;
  require_ac_power: boolean;
  idle_only: boolean;
  idle_start_hour: number;
  idle_end_hour: number;
  auto_portmap: boolean;
}

export interface FriendRelayPeerView {
  endpoint_id: string;
  name: string;
  platform?: string | null;
  auth_source: string;
  token_id?: string | null;
  rtt_ms?: number | null;
  bytes_forwarded: number;
  connected_at: number;
  connection_count: number;
}

export interface IssuedTokenRecord {
  id: string;
  label: string;
  bound_endpoint_id?: string | null;
  created_at: number;
  expires_at: number;
  revoked_at?: number | null;
  token: string;
}

export interface IssuedTokenView {
  id: string;
  label: string;
  bound_endpoint_id?: string | null;
  created_at: number;
  expires_at: number;
  revoked: boolean;
  expired: boolean;
  share_link?: string | null;
  token: string;
}

export interface BlockedPeerRecord {
  endpoint_id: string;
  reason: string;
  blocked_at: number;
}

export interface FriendRelayUsageView {
  day_key: string;
  month_key: string;
  day_bytes: number;
  daily_limit_bytes: number;
  month_bytes: number;
  monthly_limit_bytes: number;
  total_bytes: number;
}

export interface RescueApprovalRequest {
  id: number;
  viewer_id: number;
  viewer_label: string;
  remote_ip?: string | null;
  sas_code: string;
  view_only_forced: boolean;
  requested_at: number;
}

export interface RescueActiveViewer {
  viewer_id: number;
  viewer_label: string;
  remote_ip?: string | null;
  sas_code: string;
  control: boolean;
  connected_at: number;
}

export interface RescueStatusView {
  active: boolean;
  server_url?: string | null;
  viewer_url?: string | null;
  passcode?: string | null;
  room_id?: string | null;
  created_at_unix?: number | null;
  expires_at_unix?: number | null;
  remaining_secs: number;
  view_only: boolean;
  viewers: RescueActiveViewer[];
  pending: RescueApprovalRequest[];
  error?: string | null;
  default_server_url: string;
  supported: boolean;
}

export interface HopSessionView {
  id: number;
  peer_a: string;
  peer_a_name: string;
  peer_b: string;
  peer_b_name: string;
  bytes_a_to_b: number;
  bytes_b_to_a: number;
  started_at: number;
}

export interface FriendRelayStatus {
  running: boolean;
  paused_reason?: string | null;
  quota_tripped_reason?: string | null;
  listen_https_addr?: string | null;
  listen_quic_addr?: string | null;
  primary_url?: string | null;
  reachable_urls: string[];
  tls_fingerprint?: string | null;
  effective_per_client_mbps: number;
  pinhole: RelayPinholeReport;
  config: FriendRelayConfig;
  usage: FriendRelayUsageView;
  active_peers: FriendRelayPeerView[];
  tokens: IssuedTokenView[];
  blocked_peers: BlockedPeerRecord[];
  hop_sessions: HopSessionView[];
  /** 一键借出的进展：外面连不连得进来、自动借给了谁（旧版本没有这一项） */
  auto_share?: AutoShareView;
}

/** 外面连不连得进本机中继：请一台不在同一局域网的好友设备从它那边连一次才算数 */
export type ReachState =
  | { state: "idle" }
  | { state: "checking" }
  | { state: "reachable"; url: string; witness: string; rtt_ms?: number | null; at: number }
  | { state: "unreachable"; hint: string; tried: ReachAttempt[]; at: number }
  | { state: "no_witness"; at: number };

export interface ReachAttempt {
  url: string;
  witness: string;
  error: string;
}

/** 自动借给了谁、对方收没收 */
export interface LentPeerView {
  endpoint_id: string;
  name: string;
  url: string;
  accepted: boolean;
  message?: string | null;
  at: number;
  expires_at: number;
}

export interface AutoShareView {
  reach: ReachState;
  lent: LentPeerView[];
}

export interface CreateFriendRelayTokenResult {
  record: IssuedTokenRecord;
  share_link?: string | null;
  offer?: RelayOfferCard | null;
}

/** 「复制给好友」的分享口令 */
export interface FriendRelayShareLink {
  link: string;
  expires_at: number;
  /** 外面的好友实测连通过；假是还没人帮忙测过 */
  verified: boolean;
}

export interface LendRelayResult {
  accepted: boolean;
  message?: string | null;
  offer: RelayOfferCard;
}

export type ProxyMode = "off" | "system" | "manual";

export interface SystemProxyInfo {
  url: string | null;
  source: string;
}

export interface SettingsView {
  proxy: string | null;
  proxy_mode?: ProxyMode;
  detected_system_proxy?: string | null;
  detected_system_proxy_source?: string;
  effective_proxy?: string | null;
  autostart_supported?: boolean;
  autostart_enabled?: boolean;
  autostart_silent?: boolean;
  autostart_registered?: boolean;
  autostart_managed_by_service?: boolean;
  server: string | null;
  device_name: string | null;
  relay: string | null;
  relay_pool: RelayPoolConfig;
  official_relays: string[];
  effective_server: string | null;
  effective_relay: string | null;
  default_server: string;
  server_presets: ServerPreset[];
  lan_visible: boolean;
  /** 本机作为被控端时，各 AI 的自定义启动命令 */
  agent_commands: Record<string, string>;
  /** 收到的文件放在哪 */
  inbox_dir: string;
  /** 收件目录是自己选的，不是默认的；手机上没有 */
  inbox_custom?: boolean;
  /** 是否开启内置双活牵线（主选内置节点时同时并连另一台内置节点） */
  dual_rendezvous?: boolean;
  /** 当前主选服务器是否支持伴随双活 */
  dual_rendezvous_available?: boolean;
}

function normalizeSettingsView(s: SettingsView): SettingsView {
  const pool = s.relay_pool;
  return {
    ...s,
    proxy_mode: s.proxy_mode ?? (s.proxy ? "manual" : "off"),
    detected_system_proxy: s.detected_system_proxy ?? null,
    detected_system_proxy_source: s.detected_system_proxy_source ?? "none",
    effective_proxy: s.effective_proxy ?? null,
    autostart_supported: s.autostart_supported ?? !isMobile,
    autostart_enabled: s.autostart_enabled ?? true,
    autostart_silent: s.autostart_silent ?? true,
    autostart_registered: s.autostart_registered ?? false,
    autostart_managed_by_service: s.autostart_managed_by_service ?? false,
    relay_pool: {
      include_official: pool?.include_official ?? true,
      entries: pool?.entries ?? [],
      device_preferred: pool?.device_preferred ?? {},
    },
  };
}

function normalizeScreenSettingsView(s: ScreenSettings): ScreenSettings {
  return {
    ...s,
    clip_hdrop_supported: s.clip_hdrop_supported ?? false,
    clip_hdrop_enabled: s.clip_hdrop_enabled ?? true,
    clip_hdrop_max_mb: s.clip_hdrop_max_mb ?? 100,
    disconnect_lock_supported: s.disconnect_lock_supported ?? false,
    disconnect_lock_enabled: s.disconnect_lock_enabled ?? false,
    disconnect_lock_delay_secs: s.disconnect_lock_delay_secs ?? 30,
    single_window_tabs: s.single_window_tabs ?? true,
    wallpaper_share: s.wallpaper_share ?? true,
  };
}

export type SystemPermissionStatus = "granted" | "denied" | "unknown";
export interface SystemPermission {
  id: string;
  name: string;
  description: string;
  status: SystemPermissionStatus;
  can_request: boolean;
  settings_url: string | null;
}

/** 发布页上比本机新的版本 */
export interface UpdateView {
  version: string;
  current_version: string;
  notes: string | null;
  /** 便携版：不能在软件里装，打开发布页下载新的 zip */
  portable?: boolean;
  /** 发布页 */
  page?: string;
}

export type UpdateProgress =
  | { event: "downloading"; downloaded: number; total: number | null }
  | { event: "installing" };

export interface ServerPreset {
  address: string;
  label: string;
  note: string;
}

export type NatKind = "none" | "cone" | "symmetric" | "unknown";
export type OverlayKind = "tailscale" | "easy_tier" | "wire_guard" | "zero_tier";
export type TunConflictKind =
  | "fake_ip_swallowing_ipv6"
  | "default_route_hijacked"
  | "tun_active_coexisting";

export interface RouterInfo {
  gateway_ipv4: string | null;
  gateway_ipv6: string | null;
  gateway_mac: string | null;
  admin_url: string | null;
  brand_id: string;
  brand_name: string;
  detection_source: string;
  is_virtual_gateway: boolean;
}

export interface TunConflict {
  kind: TunConflictKind;
  suspected_software: string;
  tun_interfaces: string[];
  has_fake_ip: boolean;
  default_route_is_tun: boolean;
  recommended_bind_iface: string | null;
  recommended_bind_ipv4: string | null;
  recommended_bind_ipv6: string | null;
  clash_bypass_rules: string;
  reason: string;
}

export interface InterfaceDiag {
  name: string;
  system_name: string;
  kind: string;
  is_default: boolean;
  is_up: boolean;
  is_tun: boolean;
  overlay_kind: OverlayKind | null;
  mac: string | null;
  ipv4: string[];
  ipv6_global: string[];
  ipv6_ula: string[];
  ipv6_link_local: string[];
  ipv6_temp_count: number;
  ipv6_deprecated_count: number;
  dns_servers: string[];
  gateway_v4: string | null;
  gateway_v6: string | null;
}

export interface PortmapReport {
  upnp_available: boolean;
  nat_pmp_available: boolean;
  pcp_v4_available: boolean;
  pcp_v6_supported: boolean;
  mapped_v4: string | null;
  mapped_v6: string | null;
  pcp_v6_lifetime_secs: number | null;
  status: string;
  detail: string;
}

export interface StunProbeDetail {
  server: string;
  family: string;
  mapped: string | null;
  latency_ms: number | null;
  error: string | null;
}

export interface CheckupLayer {
  id: string;
  status: "ok" | "warn" | "error" | "info" | string;
  summary: string;
  detail: string;
}

export interface OsIpv6Status {
  os: string;
  state: "ok" | "disabled" | "link_local_only" | "unsupported" | string;
  can_auto_fix: boolean;
  issues: string[];
  detail: string;
}

export interface Ipv6Checkup {
  health: "green" | "yellow" | "red";
  verdict_code: string;
  headline: string;
  explanation: string;
  primary_action: "none" | "fix_os_ipv6" | "bypass_tun" | "open_router" | "use_relay" | "retry" | string;
  layers: CheckupLayer[];
}

export interface OsFixResult {
  ok: boolean;
  needs_reboot: boolean;
  applied_steps: string[];
  message: string;
  manual_command: string | null;
}

export interface NetworkBoostSettings {
  bind_physical_nic: boolean;
  trust_overlay_nics: boolean;
}

export interface Diagnosis {
  rating: "好" | "一般" | "差" | "未知";
  summary: string;
  ipv6_addrs: string[];
  /** 网卡上只有内网 IPv6、路由器转换成公网出去时的出口地址 */
  ipv6_outbound?: string | null;
  /** 网卡上的内网 IPv6（fd 开头，后面括号里是网卡名） */
  ipv6_lan?: string[];
  ipv4_public: string | null;
  nat: NatKind;
  nat_source: "stun" | "relay" | "none";
  stun_error: string | null;
  /** IPv4 NAT 给新目标开外网端口的规律（测不出是空） */
  port_allocation?: { kind: "same" } | { kind: "sequential"; step: number } | { kind: "random" } | null;
  /** 依次发给几个目标时外网看到的端口 */
  port_samples?: number[];
  /** NAT 让哪些外面的包进来 */
  filtering?: "open" | "address" | "address_port" | null;
  relay: string | null;
  relay_connected: boolean;
  relay_latency_ms: number | null;
  server?: ServerState | null;
  notes: string[];
  checkup?: Ipv6Checkup;
  os_ipv6?: OsIpv6Status;
  router?: RouterInfo;
  tun_conflict?: TunConflict | null;
  interfaces?: InterfaceDiag[];
  portmap?: PortmapReport;
  stun_probes?: StunProbeDetail[];
  ipv6_nat_varies?: boolean | null;
  birthday_punch_active?: boolean;
  bind_physical_nic?: boolean;
  bound_physical_ip?: string | null;
  trust_overlay_nics?: boolean;
  route_summary?: string[];
}

/**
 * 探测 32×32 单帧 Display P3（smpte432 / iec61966-2-1 / bt709 / fullRange）纯红 H.264 关键帧：
 * macOS WKWebView 的 VideoColorSpace 构造函数虽然认 "smpte432"，但 VideoDecoder 实际解出来的
 * VideoFrame 会把 primaries 丢成 "bt709"，画到 display-p3 画布上会被二次 sRGB→P3 压灰偏色。
 * 用这一帧（40 B avcC + 25 B IDR）真解并画一次，确认解码器与画布端到端保留 smpte432 才请对方按 P3 传。
 */
const P3_PROBE_CODEC = "avc1.42c00a";
const P3_PROBE_AVCC_B64 = "AULACv/hABhnQsAK3JbAW4YGgKAAAAMAIAAABkHiRPABAAVozgGcsg==";
const P3_PROBE_IDR_B64 = "AAAAFWWIhGhGKAAPVccAASuY4AA42SddeA==";

let p3VideoProbe: Promise<boolean> | null = null;
let p3VideoBroken = false;

/** 运行中发现 P3 码流解出来的帧丢了 smpte432 标记时记下来，本次运行不再要 P3 */
export function markP3VideoBroken(): void {
  p3VideoBroken = true;
}

function decodeBase64Bytes(s: string): Uint8Array {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

/** 端到端检测本机 WebView 的 VideoDecoder + display-p3 Canvas 是否真正保住 P3 原色（结果缓存一次） */
export function supportsP3Video(): Promise<boolean> {
  if (p3VideoBroken) return Promise.resolve(false);
  p3VideoProbe ??= (async () => {
    try {
      if (typeof VideoColorSpace === "undefined" || typeof VideoDecoder === "undefined" || typeof document === "undefined") {
        return false;
      }
      if ((new VideoColorSpace({ primaries: "smpte432" as VideoColorPrimaries }).primaries as string | null) !== "smpte432") {
        return false;
      }
      return await new Promise<boolean>((resolve) => {
        let settled = false;
        let dec: VideoDecoder | null = null;
        const finish = (ok: boolean) => {
          if (settled) return;
          settled = true;
          window.clearTimeout(timer);
          try { dec?.close(); } catch { /* 已关闭 */ }
          resolve(ok);
        };
        const timer = window.setTimeout(() => finish(false), 1500);
        try {
          dec = new VideoDecoder({
            output: (frame) => {
              try {
                const primaries = frame.colorSpace?.primaries as string | null | undefined;
                if (primaries !== "smpte432") {
                  finish(false);
                  return;
                }
                const canvas = document.createElement("canvas");
                canvas.width = 32;
                canvas.height = 32;
                const ctx = canvas.getContext("2d", { colorSpace: "display-p3" });
                if (!ctx) {
                  finish(false);
                  return;
                }
                ctx.drawImage(frame, 0, 0);
                // 源帧是 Display P3 纯红 (252,0,0)；若被二次 sRGB→P3 压缩会掉到 ~(223,48,33)
                const px = ctx.getImageData(16, 16, 1, 1, { colorSpace: "display-p3" }).data;
                finish(px[0] >= 240 && px[1] <= 20 && px[2] <= 20);
              } catch {
                finish(false);
              } finally {
                frame.close();
              }
            },
            error: () => finish(false),
          });
          dec.configure({
            codec: P3_PROBE_CODEC,
            codedWidth: 32,
            codedHeight: 32,
            description: decodeBase64Bytes(P3_PROBE_AVCC_B64),
            colorSpace: {
              primaries: "smpte432" as VideoColorPrimaries,
              transfer: "iec61966-2-1",
              matrix: "bt709",
              fullRange: true,
            },
          });
          dec.decode(new EncodedVideoChunk({ type: "key", timestamp: 0, data: decodeBase64Bytes(P3_PROBE_IDR_B64) }));
          void dec.flush().then(() => finish(false)).catch(() => finish(false));
        } catch {
          finish(false);
        }
      });
    } catch {
      return false;
    }
  })();
  return p3VideoProbe.then((ok) => ok && !p3VideoBroken);
}

/**
 * 本机屏幕的刷新率（Hz）：连着量一小段 requestAnimationFrame 的间隔，取中位数。
 * 量的是网页实际能画多快（系统、内核限到 60 时就是 60），对方的帧率不超过它，多了也显示不出来。
 * 窗口看不见时它不触发，量不出来就是 0，由对方按自己的屏幕定
 */
const STANDARD_REFRESH_HZ = [30, 60, 75, 90, 120, 144, 165, 240];

/** 将 rAF 实测帧率吸附到相邻 ±2 Hz 的标准刷新率（例如 WKWebView 60 Hz 屏常测出 59 Hz，避免被压成 59 fps） */
export function snapRefreshHz(measuredHz: number): number {
  if (!Number.isFinite(measuredHz) || measuredHz < 20 || measuredHz > 1000) return 0;
  const rounded = Math.round(measuredHz);
  for (const std of STANDARD_REFRESH_HZ) {
    if (Math.abs(rounded - std) <= 2) return std;
  }
  return rounded;
}

let refreshProbe: Promise<number> | null = null;
export function displayRefreshHz(): Promise<number> {
  refreshProbe ??= new Promise<number>((resolve) => {
    if (typeof requestAnimationFrame !== "function") return resolve(0);
    const stamps: number[] = [];
    const timer = window.setTimeout(() => finish(), 800);
    const finish = () => {
      window.clearTimeout(timer);
      const gaps = stamps.slice(1).map((t, i) => t - stamps[i]).filter((g) => g > 0).sort((a, b) => a - b);
      if (gaps.length < 8) return resolve(0);
      resolve(snapRefreshHz(1000 / gaps[Math.floor(gaps.length / 2)]));
    };
    const step = (t: number) => {
      stamps.push(t);
      if (stamps.length >= 40) finish();
      else requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }).then((hz) => {
    // 量不出来（窗口还没露出来）下次再量
    if (!hz) refreshProbe = null;
    return hz;
  });
  return refreshProbe;
}

export const api = {
  collabDeliveries: () => invoke<CollaborationDelivery[]>("collab_deliveries"),
  collabRequest: async (target: string | null, projectId: string | null, action: CollaborationAction, requestId = crypto.randomUUID().replaceAll("-", "")) =>
    unwrapCollaboration(await invoke<CollaborationReply>("collab_request", {
      target,
      request: { request_id: requestId, project_id: projectId, action },
    })),
  overview: () => invoke<Overview>("overview"),
  scanNearby: () => invoke<NearbyDevice[]>("scan_nearby"),
  diagnose: () => invoke<Diagnosis>("diagnose"),
  repairOsIpv6: () => invoke<OsFixResult>("repair_os_ipv6"),
  openRouterAdmin: (url: string) => invoke<void>("open_router_admin", { url }),
  getNetworkBoost: () => invoke<NetworkBoostSettings>("get_network_boost"),
  setNetworkBoost: (bindPhysicalNic: boolean, trustOverlayNics: boolean) =>
    invoke<NetworkBoostSettings>("set_network_boost", { bindPhysicalNic, trustOverlayNics }),
  showLogs: () => invoke<void>("show_logs"),
  refreshPassword: () => invoke<string>("refresh_password"),
  setPasswordFixed: (fixed: boolean) => invoke("set_password_fixed", { fixed }),
  removePaired: (endpointId: string) => invoke("remove_paired", { endpointId }),
  refreshDevices: () => invoke("refresh_devices"),
  /** 发一条系统通知 */
  notify: (title: string, body: string) => invoke("notify", { title, body }),
  checkUpdate: () => invoke<UpdateView | null>("check_update"),
  /** 下载、安装并重启；成功时软件会直接重启，不会返回 */
  installUpdate: (onProgress: (p: UpdateProgress) => void) => {
    const progress = new Channel<UpdateProgress>();
    progress.onmessage = onProgress;
    return invoke("install_update", { progress });
  },
  respond: (id: number, allow: boolean, trust: boolean) => invoke("respond_request", { id, allow, trust }),
  respondFiles: (id: number, accept: boolean) => invoke("respond_files", { id, accept }),
  /** 在后台发文件，返回传输编号；target 是设备公钥、设备码或名字 */
  sendFiles: (target: string, paths: string[]) => invoke<string>("send_files", { target, paths }),
  transfers: () => invoke<Transfer[]>("transfers"),
  /** 生成不依赖单个牵线服务器的自包含连接票据 */
  connectTicket: (includePassword = false) => invoke<string>("connect_ticket", { includePassword }),
  /** 选择一个本地保存目录 */
  pickLocalDir: (title?: string) => invoke<string | null>("pick_local_dir", { title: title ?? null }),
  /** 从当前连接拉取远程文件/文件夹到本地目录 */
  pullFiles: (connId: number, remotePaths: string[], localDir: string) =>
    invoke<string>("pull_files", { connId, remotePaths, localDir }),
  /** 通过当前连接把本地文件/文件夹推到远程指定目录 */
  putFiles: (connId: number, localPaths: string[], remoteDir: string, overwrite = true) =>
    invoke<string>("put_files", { connId, localPaths, remoteDir, overwrite }),
  /** 远程画面拖放：left = inbox，right = focus（自动解析焦点目录并写入对方剪贴板） */
  screenDropFiles: (endpointId: string, connId: number | null, paths: string[], mode: "inbox" | "focus") =>
    invoke<ScreenDropResult>("screen_drop_files", { endpointId, connId, paths, mode }),
  /** 系统选择框，没选返回空。手机上选的文件先存进缓存目录，返回的是存好的路径；手机不能选文件夹 */
  pickPaths: async (folders: boolean): Promise<string[]> => {
    if (!isMobile) return invoke<string[]>("pick_paths", { folders });
    if (folders) throw new Error(t("手机上暂不支持这个功能"));
    return stagePhoneFiles(await pickPhoneFiles());
  },
  /** 换收件目录：弹选择框选文件夹，reset 改回默认。返回现在的收件目录，没选返回 null */
  setInboxDir: (reset: boolean) => invoke<string | null>("set_inbox_dir", { reset }),
  revealPath: (path: string) => invoke("reveal_path", { path }),
  openFolder: (path: string) => invoke("open_folder", { path }),
  cliStatus: () => invoke<CliStatus>("cli_status"),
  installCli: () => invoke<CliStatus>("install_cli"),
  /** 在默认浏览器里打开本项目的 GitHub 页面，别的链接后端不开 */
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  aiHintStatus: () => invoke<AiHintStatus>("ai_hint_status"),
  setAiHintAuto: (enabled: boolean) => invoke<AiHintStatus>("set_ai_hint_auto", { enabled }),
  /** action 是 install 或 remove；path 不写就是全部 */
  aiHintApply: (action: "install" | "remove", path?: string) => invoke<AiHintStatus>("ai_hint_apply", { action, path }),
  termInput: (termId: number, data: string) => invoke("term_input", { termId, data, binary: false }),
  kick: (session: number) => invoke<boolean>("kick", { session }),
  removeTrusted: (endpointId: string) => invoke("remove_trusted", { endpointId }),
  forgetRecent: (code: string) => invoke("forget_recent", { code }),
  setDeviceRemark: (endpointId: string, remark: string) => invoke<string>("set_device_remark", { endpointId, remark }),
  setSessionRemark: (endpointId: string, sessionId: string, remark: string) =>
    invoke<string>("set_session_remark", { endpointId, sessionId, remark }),
  connect: (target: string, password: string | null, mutual = false) => invoke<Connected>("connect", { target, password, mutual }),
  disconnect: (connId: number) => invoke("disconnect", { connId }),
  pathInfo: (connId: number) => invoke<PathInfo>("path_info", { connId }),
  /** 这条连接的对方是谁：版本、系统 */
  remoteInfo: (connId: number) => invoke<RemoteInfo>("remote_info", { connId }),
  listTerminals: (connId: number) => invoke<TerminalSession[]>("list_terminals", { connId }),
  connectionStats: (connId: number) => invoke<ConnStats>("connection_stats", { connId }),
  installedAgents: (connId: number, refresh = false) => invoke<InstalledAgent[]>("installed_agents", { connId, refresh }),
  localInstalledAgents: (refresh = false) => invoke<InstalledAgent[]>("local_installed_agents", { refresh }),
  launchAgent: (connId: number, sessionId: string, kind: string, allowBypass = false) =>
    invoke<void>("launch_agent", { connId, sessionId, kind, allowBypass }),
  chooseAgentOption: (connId: number, sessionId: string, approvalId: string, optionId: number) =>
    invoke<void>("choose_agent_option", { connId, sessionId, approvalId, optionId }),
  sendAgentMessage: (connId: number, sessionId: string, kind: string, requestId: string, text: string) =>
    invoke<void>("send_agent_message", { connId, sessionId, kind, requestId, text }),
  collabBindTerminal: (connId: number, coordinator: string | null, projectId: string, sessionId: string, name: string, agentKind: string) =>
    invoke<CollaborationSession>("collab_bind_terminal", { connId, coordinator, projectId, sessionId, name, agentKind }),
  collabWakeTerminal: (connId: number, projectId: string, sessionId: string) =>
    invoke<void>("collab_wake_terminal", { connId, projectId, sessionId }),
  collabReconcileArtifacts: (projectId: string, taskId: string) =>
    invoke<number>("collab_reconcile_artifacts", { projectId, taskId }),
  endTerminal: (connId: number, sessionId: string) => invoke("end_terminal", { connId, sessionId }),
  /** 列出对方电脑上某个目录的子目录；path 空着是用户目录 */
  listDir: (connId: number, path: string) => invoke<DirListing>("list_dir", { connId, path }),
  /** 会话在空闲提示符时切到这个目录 */
  changeDir: (connId: number, sessionId: string, path: string) => invoke<void>("change_dir", { connId, sessionId, path }),
  /** 远程编辑：列出目录里的子目录和文件 */
  listEntries: (connId: number, path: string) => invoke<EntryListing>("list_entries", { connId, path }),
  /** head 为真时读 Git 最新提交里的版本（对比用） */
  readFile: (connId: number, path: string, head = false) => invoke<OpenedFile>("read_file", { connId, path, head }),
  searchFiles: async (connId: number, root: string, query: string, options: { regex: boolean; caseSensitive: boolean; wholeWord: boolean }) =>
    (await edit(connId, { op: "search", root, query, regex: options.regex, case_sensitive: options.caseSensitive, whole_word: options.wholeWord }, "search")).result,
  listFiles: async (connId: number, root: string) => (await edit(connId, { op: "list_files", root }, "files")).list,
  statFiles: async (connId: number, paths: string[]) => (await edit(connId, { op: "stat", paths }, "stats")).stats,
  createFile: (connId: number, path: string) => edit(connId, { op: "create_file", path }, "done"),
  createDir: (connId: number, path: string) => edit(connId, { op: "create_dir", path }, "done"),
  renamePath: (connId: number, from: string, to: string) => edit(connId, { op: "rename", from, to }, "done"),
  /** 移到废纸篓/回收站 */
  deletePath: (connId: number, path: string) => edit(connId, { op: "delete", path }, "done"),
  gitStatus: async (connId: number, root: string) => (await edit(connId, { op: "git_status", root }, "git")).status,
  gitStage: (connId: number, root: string, paths: string[]) => edit(connId, { op: "git_stage", root, paths }, "done"),
  gitUnstage: (connId: number, root: string, paths: string[]) => edit(connId, { op: "git_unstage", root, paths }, "done"),
  /** paths 换回暂存区的版本，untracked 移到废纸篓 */
  gitDiscard: (connId: number, root: string, paths: string[], untracked: string[]) => edit(connId, { op: "git_discard", root, paths, untracked }, "done"),
  gitCommit: async (connId: number, root: string, message: string) => (await edit(connId, { op: "git_commit", root, message }, "output")).text,
  gitPush: async (connId: number, root: string) => (await edit(connId, { op: "git_push", root }, "output")).text,
  gitPull: async (connId: number, root: string) => (await edit(connId, { op: "git_pull", root }, "output")).text,
  gitLog: async (connId: number, root: string, limit = 20) => (await edit(connId, { op: "git_log", root, limit }, "log")).commits,
  /** 在对方电脑上启动语言服务（补全、跳转、报错）；它发来的消息和结束都从 onEvent 送来 */
  lspStart: (connId: number, language: string, file: string, root: string, onEvent: (event: LspEventView) => void) => {
    const messages = new Channel<LspEventView>();
    messages.onmessage = onEvent;
    return invoke<LspOpened>("lsp_start", { connId, language, file, root, messages });
  },
  /** 按顺序发一批消息 */
  lspSend: (lspId: number, messages: string[]) => invoke<void>("lsp_send", { lspId, messages }),
  lspStop: (lspId: number) => invoke<void>("lsp_stop", { lspId }),
  /** 打开（或叫到前面）某台设备的代码编辑器窗口；initialRoot 只在新开窗口时用 */
  openEditorWindow: (endpointId: string, deviceName: string, initialRoot: string, request?: EditorRequest) =>
    invoke<void>("open_editor_window", { endpointId, deviceName, initialRoot, request: request ?? null }),
  /** 编辑器窗口用：自己是哪台设备的，取走排队的请求 */
  editorTakeRequests: () => invoke<EditorBootstrap>("editor_take_requests"),
  /** 这台设备现在用哪条连接，断开时为空 */
  editorConnection: (endpointId: string) => invoke<number | null>("editor_connection", { endpointId }),
  listPorts: (connId: number) => invoke<ListeningPort[]>("list_ports", { connId }),
  /** 同一台设备的同一个端口已经在转发时返回已有的那个 */
  forwardPort: (connId: number, remotePort: number, localPort?: number, keep?: boolean) =>
    invoke<ForwardView>("forward_port", { connId, remotePort, localPort: localPort ?? null, keep: keep ?? null }),
  /** 记住（或不再记住）：记住的本机端口固定，下次打开软件自动恢复 */
  keepForward: (id: number, keep: boolean) => invoke<ForwardView>("keep_forward", { id, keep }),
  stopForward: (id: number) => invoke<void>("stop_forward", { id }),
  portForwards: () => invoke<ForwardView[]>("port_forwards"),
  /** SSH：~/.ssh/config 里有没有 Include 了 P2PCLI 维护的 p2pcli_hosts */
  sshStatus: () => invoke<{ include: boolean; config_path: string; hosts_path: string }>("ssh_status"),
  sshAddInclude: () => invoke<{ include: boolean; config_path: string; hosts_path: string }>("ssh_add_include"),
  /** 用本机 VS Code / Cursor（Remote-SSH）打开对方电脑上的文件夹；还没 Include 时报 ssh_include_missing */
  openInEditor: (connId: number, path: string, editor: "vscode" | "cursor") =>
    invoke<{ alias: string; path: string }>("open_in_editor", { connId, path, editor }),
  /** 网页版 VS Code：查状态、启动并打开、运行中免重启热切代理、停止、打开微软官方许可协议 */
  webIdeStatus: (connId: number, dataMode?: WebIdeDataMode) =>
    invoke<WebIdeStatusView>("web_ide_status", { connId, dataMode: dataMode ?? null }),
  webIdeStart: (params: WebIdeStartParams) => invoke<WebIdeStartedView>("web_ide_start", { params }),
  webIdeSetProxy: (connId: number, proxyMode: WebIdeProxyMode, proxyExit?: ControllerProxyExit, externalProxy?: string | null) =>
    invoke<[WebIdeProxyMode, boolean]>("web_ide_set_proxy", {
      connId,
      proxyMode,
      proxyExit: proxyExit ?? null,
      externalProxy: externalProxy ?? null,
    }),
  webIdeStop: (connId: number) => invoke<void>("web_ide_stop", { connId }),
  webIdeOpenLicense: (which: "vscode" | "server") => invoke<void>("web_ide_open_license", { which }),
  /** 远程网页窗口（内置 CDP 单标签页串流）：查状态、启动并打开独立窗口、停止 */
  webWindowStatus: (connId: number) => invoke<WebWindowStatusView>("web_window_status", { connId }),
  webWindowStart: (params: WebWindowStartParams) => invoke<WebWindowStartedView>("web_window_start", { params }),
  webWindowStop: (connId: number) => invoke<void>("web_window_stop", { connId }),
  webWindowBoot: () => invoke<WebWindowBoot>("web_window_boot"),
  /** 经后端连对方服务的 WebSocket（/ws 或 /ws-ctrl?clientId=…）。每条消息第一个字节：0 文字，1 二进制，2 断开 */
  webWindowWsOpen: (path: string, onEvent: (ev: WebWindowSocketEvent) => void) => {
    const events = new Channel<ArrayBuffer>();
    const decoder = new TextDecoder();
    events.onmessage = (raw) => {
      const buf = new Uint8Array(raw);
      if (buf[0] === 0) onEvent({ kind: "text", text: decoder.decode(buf.subarray(1)) });
      else if (buf[0] === 1) onEvent({ kind: "binary", data: raw.slice(1) });
      else onEvent({ kind: "closed" });
    };
    return invoke<number>("web_window_ws_open", { path, events });
  },
  webWindowWsSend: (id: number, text: string) => invoke<void>("web_window_ws_send", { id, text }),
  webWindowWsClose: (id: number) => invoke<void>("web_window_ws_close", { id }),
  /** 代发对方服务的 HTTP 接口，返回对方的 JSON */
  webWindowHttp: <T = Record<string, unknown>>(method: "GET" | "POST", path: string) =>
    invoke<T>("web_window_http", { method, path }),
  reverseInfo: (connId: number) => invoke<{ supported: boolean; proxy: string | null }>("reverse_info", { connId }),
  reverseForward: (connId: number, target: string, proxy: ProxyKind | null, remotePort?: number) =>
    invoke<ReverseView>("reverse_forward", { connId, target, proxy, remotePort: remotePort ?? null }),
  stopReverse: (id: number) => invoke<void>("stop_reverse", { id }),
  reverseForwards: () => invoke<ReverseView[]>("reverse_forwards"),
  /** 在浏览器里打开转发过来的端口，path 是 / 开头的路径 */
  openForward: (id: number, path = "/", https = false) => invoke<void>("open_forward", { id, path, https }),
  /** 本机自己的服务，不用转发 */
  openLocalhost: (port: number, path = "/", https = false) => invoke<void>("open_localhost", { port, path, https }),
  /** expected 是打开时的哈希；对不上会报 conflict:，force 直接覆盖 */
  writeFile: (connId: number, path: string, text: string, bom: boolean, expected: string | null, force = false) =>
    invoke<FileMeta>("write_file", { connId, path, text, bom, expected, force }),
  /** 远程画面：本机被看时的设置 */
  screenSettings: async () => normalizeScreenSettingsView(await invoke<ScreenSettings>("screen_settings")),
  setScreenSettings: async (enabled: boolean, viewOnly: boolean) =>
    normalizeScreenSettingsView(await invoke<ScreenSettings>("set_screen_settings", { enabled, viewOnly })),
  setScreenClipSettings: async (enabled: boolean, maxMb: number) =>
    normalizeScreenSettingsView(await invoke<ScreenSettings>("set_screen_clip_settings", { enabled, maxMb })),
  setScreenDisconnectLock: async (enabled: boolean, delaySecs: number) =>
    normalizeScreenSettingsView(await invoke<ScreenSettings>("set_screen_disconnect_lock", { enabled, delaySecs })),
  screenSetWallpaperShare: async (enabled: boolean) =>
    normalizeScreenSettingsView(await invoke<ScreenSettings>("screen_set_wallpaper_share", { enabled })),
  /** 记住的某台设备的壁纸小图（JPEG）；没有就是空的 */
  deviceWallpaper: (endpointId: string) => invoke<ArrayBuffer>("device_wallpaper", { endpointId }),
  screenSetTabbedMode: async (enabled: boolean) =>
    normalizeScreenSettingsView(await invoke<ScreenSettings>("screen_set_tabbed_mode", { enabled })),
  setScreenPrivacy: async (privacy: PrivacySettings) =>
    normalizeScreenSettingsView(await invoke<ScreenSettings>("set_screen_privacy", { privacy })),
  /** 弹选择框选背景图片；没选是 null */
  screenPrivacyPickImage: async () => {
    const res = await invoke<ScreenSettings | null>("screen_privacy_pick_image");
    return res ? normalizeScreenSettingsView(res) : null;
  },
  /** 背景小样：内置主题按顺序，再加自己选的图片 */
  screenPrivacyThumbnails: () => invoke<{ presets: string[]; image: string | null }>("screen_privacy_thumbnails"),
  /** 按现在的设置在本机盖 5 秒看看 */
  screenPrivacyPreview: () => invoke<void>("screen_privacy_preview"),
  screenRequestPermission: async (capture: boolean) =>
    normalizeScreenSettingsView(await invoke<ScreenSettings>("screen_request_permission", { capture })),
  /** 直接打开系统设置里录屏或辅助功能那一页（macOS） */
  screenOpenPermissionSettings: (capture: boolean) => invoke<void>("screen_open_permission_settings", { capture }),
  screenGuideDone: () => invoke<void>("screen_guide_done"),
  respondScreen: (id: number, allow: boolean, control: boolean) => invoke<void>("respond_screen", { id, allow, control }),
  stopScreenShare: (id?: number) => invoke<void>("stop_screen_share", { id: id ?? null }),
  /** 远程画面：看别的设备 */
  remoteSupportsScreen: (connId: number) => invoke<boolean>("remote_supports_screen", { connId }),
  openScreenWindow: (
    endpointId: string,
    deviceName: string,
    platform: string,
    display?: string | null,
    displayName?: string | null,
    standalone?: boolean,
  ) =>
    invoke<void>("open_screen_window", {
      endpointId,
      deviceName,
      platform,
      display: display ?? null,
      displayName: displayName ?? null,
      standalone: standalone ?? null,
    }),
  /** 画面窗口用哪条连接：在用的那条还活着就一直用它，断了才换成这台设备最新的一条 */
  screenConnection: (endpointId: string, current: number | null) => invoke<number | null>("screen_connection", { endpointId, current }),
  /** 远控断线无感重连：复用或按历史设备重连后返回新连接 */
  screenReconnect: (endpointId: string) => invoke<Connected>("screen_reconnect", { endpointId }),
  /** 画面窗口进出全屏，返回现在是不是全屏（macOS 用简单全屏，藏掉菜单栏） */
  screenSetFullscreen: (on: boolean) => invoke<boolean>("screen_set_fullscreen", { on }),
  screenSetKeyGrab: (enabled: boolean, paused = false) => invoke<KeyGrabStatusView>("screen_set_key_grab", { enabled, paused }),
  screenLocalLockKeys: () => invoke<ScreenLockKeys | null>("screen_local_lock_keys"),
  screenWindowInfo: () =>
    invoke<{
      endpoint_id: string;
      device_name: string;
      platform: string;
      display?: string | null;
      display_name?: string | null;
      window_label?: string;
      is_hub?: boolean;
      single_window_tabs?: boolean;
    }>("screen_window_info"),
  screenGetWindowTabs: () => invoke<ScreenWindowStateView>("screen_get_window_tabs"),
  screenSetActiveTab: (endpointId: string) => invoke<ScreenWindowStateView>("screen_set_active_tab", { endpointId }),
  screenReorderTabs: (orderedEndpointIds: string[]) =>
    invoke<ScreenWindowStateView>("screen_reorder_tabs", { orderedEndpointIds }),
  screenCloseTab: (endpointId: string) => invoke<ScreenWindowStateView | null>("screen_close_tab", { endpointId }),
  screenDetachTab: (endpointId: string, screenX?: number | null, screenY?: number | null) =>
    invoke<void>("screen_detach_tab", { endpointId, screenX: screenX ?? null, screenY: screenY ?? null }),
  screenMergeToHub: (endpointId: string, deviceName: string, platform: string) =>
    invoke<void>("screen_merge_to_hub", { endpointId, deviceName, platform }),
  screenSetPip: (enabled: boolean, opacity?: number | null) =>
    invoke<ScreenWindowStateView>("screen_set_pip", { enabled, opacity: opacity ?? null }),
  screenSetPipOpacity: (opacity: number) => invoke<ScreenWindowStateView>("screen_set_pip_opacity", { opacity }),
  clipSyncList: () => invoke<string[]>("clip_sync_list"),
  clipSyncStart: (endpointId: string, connId?: number | null) =>
    invoke<string[]>("clip_sync_start", { endpointId, connId: connId ?? null }),
  clipSyncStop: (endpointId: string) => invoke<string[]>("clip_sync_stop", { endpointId }),
  /** 对方点了同意才返回；画面和状态从 onEvent 送来 */
  /** keyboard：本机键盘是 Mac 的还是 PC 的；translateKeys：一开始要不要让对方转换快捷键 */
  screenOpen: (
    connId: number,
    quality: ScreenQuality,
    control: boolean,
    display: string | null,
    codecs: ScreenCodec[],
    chroma444: boolean,
    keyboard: "mac" | "pc",
    translateKeys: boolean,
    keyProfile: ScreenKeyProfile,
    altShortcuts: boolean,
    lockSync: boolean,
    audioOn: boolean,
    onEvent: (ev: ScreenStreamEvent) => void,
    adaptiveOpts?: { stillCrisp?: boolean; adaptiveResolution?: boolean },
    vddMatch?: VddMatchRequest | null,
  ) => {
    const events = new Channel<ArrayBuffer>();
    const decoder = new TextDecoder();
    events.onmessage = (raw) => {
      const buf = new Uint8Array(raw);
      if (buf[0] === 2) {
        const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
        onEvent({ t: "frame", key: buf[1] === 1, seq: Number(view.getBigUint64(2)), data: buf.subarray(10) });
      } else if (buf[0] === 3) {
        // 前面补了 3 个 0，样本从第 4 个字节开始，正好 4 字节对齐（不对齐就拷一份）
        const bytes = buf.byteLength - 4;
        const pcm = (buf.byteOffset + 4) % 4 === 0
          ? new Float32Array(buf.buffer, buf.byteOffset + 4, bytes >> 2)
          : new Float32Array(buf.slice(4).buffer, 0, bytes >> 2);
        onEvent({ t: "audio", pcm });
      } else {
        onEvent(JSON.parse(decoder.decode(buf.subarray(1))) as ScreenStreamEvent);
      }
    };
    // 认得解码配置里的范围、色域标记；只有屏幕是广色域且端到端实测解码器不丢 P3 原色时才请对方按 P3 传
    const wantP3 = typeof matchMedia === "function" && matchMedia("(color-gamut: p3)").matches;
    return Promise.all([displayRefreshHz(), wantP3 ? supportsP3Video() : Promise.resolve(false)]).then(([refreshHz, wideGamut]) =>
      invoke<{ screen_id: number; started: ScreenStarted }>("screen_open", {
        connId,
        quality,
        control,
        display,
        codecs,
        colorTags: true,
        wideGamut,
        chroma444,
        clipboard: true,
        refreshHz,
        keyboard,
        translateKeys,
        keyProfile,
        altShortcuts,
        lockSync,
        audioOn,
        stillCrisp: adaptiveOpts?.stillCrisp ?? true,
        adaptiveResolution: adaptiveOpts?.adaptiveResolution ?? true,
        vddMatch: vddMatch ?? null,
        events,
      }));
  },
  /** clipboard：先看一眼本机剪贴板，变了就先把清单发过去，再发这批消息 */
  screenSend: (screenId: number, msgs: ScreenViewerMsg[], clipboard = false) => invoke<void>("screen_send", { screenId, msgs, clipboard }),
  screenSetClipboard: (screenId: number, on: boolean) => invoke<void>("screen_set_clipboard", { screenId, on }),
  /** 开关对方的声音：关的时候对方就不录了 */
  screenSetAudio: (screenId: number, on: boolean) => invoke<void>("screen_set_audio", { screenId, on }),
  /** 开关反向麦克风发送（严格默认关闭，手动切换开启） */
  screenSetMic: (screenId: number, on: boolean) => invoke<void>("screen_set_mic", { screenId, on }),
  /** 推送本机采集的 48 kHz 立体声 f32 PCM（前 8 字节为小端 u64 screenId） */
  screenPushMicPcm: (screenId: number, pcm: Float32Array) =>
    invoke<void>("screen_push_mic_pcm", encodeMicPcmFrame(screenId, pcm)),
  winServiceStatus: () => invoke<WinServiceStatusView>("win_service_status"),
  winServiceInstall: () => invoke<WinServiceStatusView>("win_service_install"),
  winServiceUninstall: () => invoke<WinServiceStatusView>("win_service_uninstall"),
  winServiceStart: () => invoke<WinServiceStatusView>("win_service_start"),
  winServiceStop: () => invoke<WinServiceStatusView>("win_service_stop"),
  winVddStatus: () => invoke<VddStatusView>("win_vdd_status"),
  winVddInstall: () => invoke<VddStatusView>("win_vdd_install"),
  winVddSetEnabled: (enabled: boolean) => invoke<VddStatusView>("win_vdd_set_enabled", { enabled }),
  winMicStatus: () => invoke<WinMicEndpointView>("win_mic_status"),
  winMicSelect: (device: string | null) => invoke<WinMicEndpointView>("win_mic_select", { device }),
  screenClose: (screenId: number) => invoke<void>("screen_close", { screenId }),
  /** 每 5 秒报一次本机解码的情况，记进日志排查卡顿 */
  screenReport: (screenId: number, decoded: number, errors: number, queue: number, hardware: boolean, seconds: number) =>
    invoke<void>("screen_report", { screenId, decoded, errors, queue, hardware, seconds }),
  getSettings: async () => normalizeSettingsView(await invoke<SettingsView>("get_settings")),
  detectSystemProxy: () => invoke<SystemProxyInfo>("detect_system_proxy"),
  setAutostart: async (enabled: boolean, silent: boolean) =>
    normalizeSettingsView(await invoke<SettingsView>("set_autostart", { enabled, silent })),
  systemPermissions: () => invoke<SystemPermission[]>("system_permissions"),
  requestSystemPermission: (permission: string) => invoke<SystemPermission[]>("request_system_permission", { permission }),
  openSystemSettings: (permission: string) => invoke<void>("open_system_settings", { permission }),
  saveSettings: (
    server: string | null,
    deviceName: string | null,
    relay: string | null,
    proxy: string | null,
    lanVisible: boolean,
    agentCommands: Record<string, string>,
    relayPool?: RelayPoolConfig | null,
    dualRendezvous?: boolean,
    proxyMode?: ProxyMode,
  ) =>
    invoke("save_settings", {
      server,
      deviceName,
      relay,
      relayPool: relayPool ?? null,
      proxy,
      proxyMode: proxyMode ?? null,
      lanVisible,
      agentCommands,
      dualRendezvous: dualRendezvous ?? null,
    }),
  relayProbePool: (pool?: RelayPoolConfig | null) => invoke<RelayProbeResult[]>("relay_probe_pool", { pool: pool ?? null }),
  relayParseLink: (text: string) => invoke<RelayEntry>("relay_parse_link", { text }),
  relayBuildLink: (entry: RelayEntry) => invoke<string>("relay_build_link", { entry }),
  relayPickQrImage: () => invoke<string | null>("relay_pick_qr_image"),
  relayDecodeQrBytes: (bytes: number[]) => invoke<string>("relay_decode_qr_bytes", { bytes }),
  /** 连接过的设备共享给本机的中继；可以拿掉 */
  relaySharedList: () => invoke<SharedRelay[]>("relay_shared_list"),
  relaySharedRemove: (url: string) => invoke<boolean>("relay_shared_remove", { url }),
  /** 一键部署自建中继：软件里 SSH 登录服务器，装好、测通，进度从 onEvent 实时送回 */
  relayEasyDeploy: (req: EasyDeployRequest, onEvent: (ev: EasyDeployEvent) => void) => {
    const events = new Channel<EasyDeployEvent>();
    events.onmessage = onEvent;
    return invoke<EasyDeployResult>("relay_easy_deploy", { req, events });
  },
  friendRelayStatus: () => invoke<FriendRelayStatus>("friend_relay_status"),
  friendRelaySetEnabled: (enabled: boolean) => invoke<FriendRelayStatus>("friend_relay_set_enabled", { enabled }),
  friendRelayUpdateConfig: (config: FriendRelayConfig) => invoke<FriendRelayStatus>("friend_relay_update_config", { config }),
  friendRelayCreateToken: (label: string, boundEndpointId: string | null, ttlSecs: number) =>
    invoke<CreateFriendRelayTokenResult>("friend_relay_create_token", { label, boundEndpointId, ttlSecs }),
  friendRelayRevokeToken: (tokenId: string) => invoke<boolean>("friend_relay_revoke_token", { tokenId }),
  friendRelayKickPeer: (endpointId: string, revokeTokens = true, blockPeer = false) =>
    invoke<boolean>("friend_relay_kick_peer", { endpointId, revokeTokens, blockPeer }),
  friendRelayUnblockPeer: (endpointId: string) => invoke<boolean>("friend_relay_unblock_peer", { endpointId }),
  friendRelayResetQuota: () => invoke<FriendRelayStatus>("friend_relay_reset_quota"),
  friendRelayLendToPeer: (connId: number, peerName?: string | null, ttlSecs?: number | null) =>
    invoke<LendRelayResult>("friend_relay_lend_to_peer", { connId, peerName: peerName ?? null, ttlSecs: ttlSecs ?? null }),
  respondRelayOffer: (id: number, accept: boolean) => invoke<void>("respond_relay_offer", { id, accept }),
  /** 马上请外面的好友重新测一次本机中继，测通了重新借出 */
  friendRelayRecheck: () => invoke<void>("friend_relay_recheck"),
  friendRelayShareLink: () => invoke<FriendRelayShareLink>("friend_relay_share_link"),
  /** 受信任的设备借出的中继是否自动采用（默认是） */
  relayAutoAdopt: () => invoke<boolean>("relay_auto_adopt"),
  setRelayAutoAdopt: (enabled: boolean) => invoke<boolean>("set_relay_auto_adopt", { enabled }),
  respondHopRequest: (id: number, allow: boolean) => invoke<void>("respond_hop_request", { id, allow }),
  friendHopStopSession: (sessionId: number) => invoke<boolean>("friend_hop_stop_session", { sessionId }),
  friendHopRegisterStandby: (helper: string) => invoke<void>("friend_hop_register_standby", { helper }),
  connectViaHop: (helper: string, target: string, password: string | null, mutual = false) =>
    invoke<Connected>("connect_via_hop", { helper, target, password, mutual }),
  rescueStatus: () => invoke<RescueStatusView>("rescue_status"),
  rescueStart: (serverUrl: string | null, viewOnly: boolean, ttlSecs?: number | null) =>
    invoke<RescueStatusView>("rescue_start", {
      serverUrl,
      viewOnly,
      ttlSecs: ttlSecs ?? null,
    }),
  rescueRespond: (id: number, allow: boolean, control: boolean) =>
    invoke<boolean>("rescue_respond", { id, allow, control }),
  rescueKickViewer: (viewerId: number) =>
    invoke<boolean>("rescue_kick_viewer", { viewerId }),
  rescueRevoke: () => invoke<RescueStatusView>("rescue_revoke"),
  modulesList: () => invoke<ModuleView[]>("modules_list"),
  modulesGet: (id: ModuleId) => invoke<ModuleView>("modules_get", { id }),
  modulesSetEnabled: (id: ModuleId, enabled: boolean, riskAcknowledged?: boolean | null) =>
    invoke<ModuleView>("modules_set_enabled", {
      id,
      enabled,
      riskAcknowledged: riskAcknowledged ?? null,
    }),
  modulesPurgeData: (id: ModuleId) => invoke<ModuleView>("modules_purge_data", { id }),
  agentQuotaOverview: (
    includeRemote: boolean,
    refresh: boolean,
    trigger?: RefreshTrigger | null,
  ) =>
    invoke<QuotaOverview>("agent_quota_overview", {
      includeRemote,
      refresh,
      trigger: trigger ?? null,
    }),
  agentQuotaSetProviderEnabled: (provider: string, enabled: boolean) =>
    invoke<AgentQuotaConfig>("agent_quota_set_provider_enabled", {
      provider,
      enabled,
    }),
  agentQuotaSetAutoRefresh: (enabled: boolean, intervalSecs?: number | null) =>
    invoke<AgentQuotaConfig>("agent_quota_set_auto_refresh", {
      enabled,
      intervalSecs: intervalSecs ?? null,
    }),
  agentQuotaResetBreaker: (provider: string) =>
    invoke<AgentQuotaConfig>("agent_quota_reset_breaker", { provider }),
  agentQuotaClaudeGuide: () =>
    invoke<ClaudeStatusLineGuide>("agent_quota_claude_guide"),
  agentQuotaInstallClaudeStatusline: () =>
    invoke<ClaudeStatusLineInstallReport>("agent_quota_install_claude_statusline"),
  agentQuotaRemoteControl: (target: string, action: RemoteQuotaControlAction) =>
    invoke<RemoteQuotaControlResult>("agent_quota_remote_control", {
      target,
      action,
    }),
  externalSyncRpc: (request: SyncRpcRequest) => invoke<SyncRpcResponse>("external_sync_rpc", { request }),
  versionSyncStatus: () => invoke<VersionSyncStatusView>("version_sync_status"),
  versionSyncFleet: (scope?: FleetNotifyScope | null) =>
    invoke<FleetVersionsPayload>("version_sync_fleet", { scope: scope ?? null }),
  versionSyncNotify: (opts: {
    target?: string | null;
    scope?: FleetNotifyScope | null;
    message?: string | null;
    force?: boolean;
    allowChannelMismatch?: boolean;
    queueOffline?: boolean;
  }) =>
    invoke<VersionNotifyPayload>("version_sync_notify", {
      target: opts.target ?? null,
      scope: opts.scope ?? null,
      message: opts.message ?? null,
      force: opts.force ?? false,
      allowChannelMismatch: opts.allowChannelMismatch ?? false,
      queueOffline: opts.queueOffline ?? true,
    }),
  versionSyncRemoteUpdate: (opts: {
    target?: string | null;
    scope?: FleetNotifyScope | null;
    message?: string | null;
    force?: boolean;
    allowChannelMismatch?: boolean;
    queueOffline?: boolean;
    allowExecFallback?: boolean;
    notifyOnly?: boolean;
  }) =>
    invoke<VersionNotifyPayload>("version_sync_remote_update", {
      target: opts.target ?? null,
      scope: opts.scope ?? null,
      message: opts.message ?? null,
      force: opts.force ?? false,
      allowChannelMismatch: opts.allowChannelMismatch ?? false,
      queueOffline: opts.queueOffline ?? true,
      allowExecFallback: opts.allowExecFallback ?? true,
      notifyOnly: opts.notifyOnly ?? false,
    }),
  versionSyncDismiss: (version?: string | null) =>
    invoke<VersionSyncStatusView>("version_sync_dismiss", { version: version ?? null }),
  versionSyncSetPolicy: (policy: UpdateNoticePolicy) =>
    invoke<VersionSyncStatusView>("version_sync_set_policy", { policy }),
  versionSyncSetAutoNotify: (enabled: boolean) =>
    invoke<VersionSyncStatusView>("version_sync_set_auto_notify", { enabled }),
  restart: () => invoke("restart"),
};

/** 将 screenId 与 48 kHz 立体声交错 f32 PCM 打包为 `screen_push_mic_pcm` 原始二进制负载 */
export function encodeMicPcmFrame(screenId: number, pcm: Float32Array): ArrayBuffer {
  const buf = new ArrayBuffer(8 + pcm.byteLength);
  new DataView(buf).setBigUint64(0, BigInt(screenId), true);
  new Uint8Array(buf, 8).set(new Uint8Array(pcm.buffer, pcm.byteOffset, pcm.byteLength));
  return buf;
}

export function formatCode(code: string | null | undefined): string {
  if (!code || code.length !== 9) return code ?? "";
  return `${code.slice(0, 3)} - ${code.slice(3, 6)} - ${code.slice(6)}`;
}

export function platformLabel(p: string): string {
  return ({ macos: "macOS", windows: "Windows", linux: "Linux", android: "Android", ios: "iOS", harmonyos: "HarmonyOS" } as Record<string, string>)[p] ?? p;
}

export function pathLabel(p: PathInfo | null | undefined): string {
  if (!p) return t("连接中");
  const name = { ipv6: t("IPv6 直连"), ipv4: t("IPv4 直连"), relay: t("中继"), hop: t("好友跳转"), local: t("本机"), unknown: t("连接中") }[p.kind];
  return p.rtt_ms != null && p.kind !== "unknown" ? `${name} · ${p.rtt_ms} ms` : name;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(1)} ${units[unit]}`;
}

/** 把路径写成对方终端能直接用的样子：普通字符原样，带空格、中文这些就加单引号（PowerShell 和 sh 都认） */
export function shellQuote(path: string, platform: string): string {
  if (/^[\w@%+=:,./~-]+$/.test(path) && !(platform === "windows" && path.includes("~"))) return path;
  return platform === "windows" ? `'${path.replace(/'/g, "''")}'` : `'${path.replace(/'/g, `'\\''`)}'`;
}
