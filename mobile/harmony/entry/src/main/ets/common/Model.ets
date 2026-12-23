// Rust 那边交过来的数据（JSON），字段名和桌面前端一样是下划线命名。和 crates/mobile-ffi/src/types.rs 对应

export interface MobileConfig {
  data_dir: string;
  inbox_dir: string | null;
  device_name: string | null;
  server: string | null;
  relay: string | null;
  proxy: string | null;
  app_version: string | null;
  platform: string | null;
}

export interface PathView {
  kind: string; // ipv6 | ipv4 | relay | local | unknown
  rtt_ms: number | null;
}

/** 网络诊断的结果：检测手机自己的网络 */
export interface NetCheck {
  rating: string; // good | fair | poor | unknown
  ipv6: string[];
  /** 网卡上只有内网 IPv6、路由器转换成公网出去时的出口地址 */
  ipv6_outbound: string | null;
  ipv4: string | null;
  nat: string; // open | cone | symmetric | unknown
  ports: string | null; // same | sequential | random
  port_step: number | null;
  filtering: string | null; // open | address | address_port
  server: ServerState | null;
  relay: string | null;
  relay_connected: boolean;
  relay_rtt_ms: number | null;
  /** 开着的 VPN、代理软件；proxy_blocking 是它接管了上网的路 */
  proxy: string | null;
  proxy_blocking: boolean;
}

/** 连接详情。字节数、包数都是从连上开始累计的，界面隔一秒取一次，自己算速率和丢包率 */
export interface ConnStatsView {
  path: PathView;
  /** 经信任好友的电脑转的（path.kind 这时也是 relay） */
  hop: boolean;
  /** 对方的地址（带端口）；走中继时是中继的网址 */
  remote: string | null;
  local: string | null;
  public_v4: string | null;
  sent_bytes: number;
  recv_bytes: number;
  sent_packets: number;
  lost_packets: number;
  version: string | null;
  os: string | null;
}

export interface ApprovalChoice {
  id: number;
  label: string;
}

export interface ApprovalView {
  id: string;
  context: string;
  options: ApprovalChoice[];
}

/** 模型、思考强度、权限里的一档 */
export interface AgentChoiceView {
  /** 切换时用的值，比如 opus、high、acceptEdits */
  id: string;
  label: string;
  hint: string | null;
}

/**
 * 终端下面能切的一项（模型、思考强度、权限）：Rust 照桌面的规矩算好（crates/mobile-ffi/src/agent_controls.rs）。
 * 文字都是中文原文，显示时用 t() 翻译
 */
export interface AgentControlView {
  what: string; // model | effort | mode
  title: string;
  icon: string; // lucide 图标名：box | brain | shield-check
  /** 按钮上显示的当前值；没有就显示标题 */
  value: string | null;
  /** 当前选中的档（choices 里的 id） */
  current: string | null;
  /** 能直接切的档；空的是打开 AI 自己的选择框（picker） */
  choices: AgentChoiceView[];
  /** “/model”这种粘贴进去再回车；“palette:permissions”是按 Ctrl+P 打开命令面板再粘贴 permissions（不回车） */
  picker: string | null;
  /** 菜单底下的一行说明：切了影响到哪儿 */
  note: string | null;
  /** 现在切不了，reason 是原因 */
  disabled: boolean;
  reason: string | null;
}

export interface AgentView {
  kind: string;
  name: string;
  state: string; // working | waiting | idle
  stalled: boolean;
  approval: ApprovalView | null;
  /** 能切的模型、思考强度、权限；这种 AI 不支持时是空的 */
  controls: AgentControlView[];
}

export interface SessionView {
  id: string;
  created_at: number;
  attached: boolean;
  command: string | null;
  current_path: string | null;
  shell_ready: boolean;
  agent: AgentView | null;
  remark: string | null;
  /** 别的设备分享给本机的会话：是谁分享的（设备名，可能是空字符串）；自己开的是空 */
  shared_by: string | null;
  /** 自己开的会话分享给了几台设备 */
  shared_to: number;
}

/** 新生成的会话分享链接：只能用一次 */
export interface ShareLinkView {
  id: string;
  link: string;
  /** 什么时候失效（Unix 秒，对方电脑的时钟） */
  expires_at: number;
}

/** 一个会话的一条分享：给了哪台设备，或者还没人用的链接（guest_name 为空） */
export interface SessionShareView {
  id: string;
  /** 设备名，可能是空字符串 */
  guest_name: string | null;
  guest_platform: string | null;
  created_at: number;
  /** 没人用的链接什么时候失效 */
  expires_at: number | null;
}

/** 对方电脑上装了的一个命令行 AI */
export interface InstalledAgentView {
  kind: string;
  name: string;
}

/** 对方电脑上一个目录里的子目录 */
export interface DirListingView {
  path: string;
  parent: string | null;
  dirs: string[];
  truncated: boolean;
}

export interface DeviceView {
  endpoint_id: string;
  code: string | null;
  name: string;
  remark: string | null;
  platform: string;
  known: boolean;
  presence: string; // checking | online | offline | old_version
  path: PathView | null;
  lan_online: boolean;
  sessions: SessionView[];
  sessions_live: boolean;
  /** 只靠别人分享的会话连过它：只有分享来的会话能用 */
  limited: boolean;
}

export interface ServerState {
  state: string; // none | connecting | online | offline
  error?: string;
}

export interface Overview {
  name: string;
  endpoint_id: string;
  server: ServerState;
  devices: DeviceView[];
  nearby: DeviceView[];
  inbox_dir: string;
}

export interface Connected {
  conn_id: number;
  endpoint_id: string;
  name: string;
  platform: string;
  code: string | null;
  path: PathView;
  /** 只能用分享给本机的会话，别的功能都不行 */
  limited: boolean;
  /** 刚用分享链接换到的会话：连上以后直接打开它 */
  shared_session: string | null;
}

export interface TransferView {
  id: string;
  outgoing: boolean;
  peer_name: string;
  label: string;
  files: number;
  total: number;
  done: number;
  state: string; // connecting | waiting | running | done | failed
  error: string | null;
  dir: string | null;
  /** 传完以后每一项在目标电脑上的路径（发出去的是对方电脑上的）：输入框上传文件后填进去 */
  paths: string[];
}

export interface FileRequestView {
  id: number;
  name: string;
  platform: string;
  files: number;
  total: number;
  items: string[];
}

export interface PairInfo {
  code: string | null;
  password: string;
  id: string;
  name: string;
}

export interface MobileSettings {
  device_name: string | null;
  server: string | null;
  relay: string | null;
  proxy: string | null;
}

export interface ServerPreset {
  address: string;
  label: string;
  note: string;
}

export interface SettingsView {
  settings: MobileSettings;
  default_device_name: string;
  default_server: string;
  server_presets: ServerPreset[];
  inbox_dir: string;
  endpoint_id: string;
  app_version: string | null;
}

/** 一个中继：直连不上时经它转发加密数据 */
export interface MobileRelay {
  id: string;
  name: string;
  url: string;
  token: string | null;
  tls_fingerprint: string | null;
  enabled: boolean;
  /** 走这个中继时允许远程画面 */
  allow_screen: boolean;
  max_screen_mbps: number | null;
  quic_port: number | null;
}

/** 连过的设备共享来的中继 */
export interface MobileSharedRelay {
  relay: MobileRelay;
  /** 共享它的设备名字 */
  from_name: string;
}

/** 中继页要显示的全部 */
export interface MobileRelayPool {
  /** 自己的中继都连不上时用官方公共中继保底（只走终端，不走远程画面） */
  include_official: boolean;
  entries: MobileRelay[];
  shared: MobileSharedRelay[];
  /** 官方公共中继有几个 */
  official_count: number;
}

/** 测一个中继的结果 */
export interface MobileRelayProbe {
  url: string;
  online: boolean;
  rtt_ms: number | null;
  /** 口令对不对；没带口令时是空 */
  auth_ok: boolean | null;
  error: string | null;
}

/** 后台变化：type 是 overview_changed、disconnected、transfers、file_request、file_request_cancelled */
export interface AppEvent {
  type: string;
  conn_id?: number;
  reason?: string;
  transfers?: TransferView[];
  request?: FileRequestView;
  id?: number;
}

/** Rust 抛的错误（Error.message 里的 JSON） */
export interface P2pError {
  kind: string; // rejected | disconnected | failed
  reason?: string; // need_password | bad_password | denied | timeout | locked | version | controller_only | share_invalid
  detail: string;
}

/** 对方电脑的一块屏幕 */
export interface ScreenDisplay {
  id: string;
  name: string;
  width: number;
  height: number;
  primary: boolean;
}

/** 对方同意看画面以后的情况 */
export interface ScreenStartedView {
  displays: ScreenDisplay[];
  display: string;
  /** 能不能操作：对方只给看、或者对方电脑没给辅助功能权限时为假 */
  control: boolean;
  control_note: string | null;
  /** 能直接输入文字（中文、表情）；对方是老版本时为假 */
  text_input: boolean;
  /** 对方能传声音；对方是老版本、或者那台电脑抓不了系统声音时为假 */
  audio: boolean;
}

/** 远程画面的状态变化，type 是 config、first_frame、cursor、cursor_shape、paused、resumed、switched、stats、closed、unsupported */
export interface ScreenEvent {
  type: string;
  width?: number;
  height?: number;
  x?: number;
  y?: number;
  visible?: boolean;
  id?: number;
  hot_x?: number;
  hot_y?: number;
  scale?: number;
  /** 指针图案：RGBA（不预乘透明度），base64 */
  rgba?: string;
  /** config：画面是 H.265（假是 H.264） */
  h265?: boolean;
  relay?: boolean;
  display?: string;
  bitrate?: number;
  fps?: number;
  /** stats：视频这一秒走的是 WebRTC（假是走 QUIC） */
  webrtc?: boolean;
  reason?: string | null;
}

/** 发给对方的键鼠事件，坐标是相对屏幕的 0~1 */
export interface ScreenInput {
  k: string;
  x?: number;
  y?: number;
  button?: string;
  down?: boolean;
  dx?: number;
  dy?: number;
  code?: string;
}

export function parseError(e: Error): P2pError {
  try {
    return JSON.parse(e.message) as P2pError;
  } catch (_) {
    return { kind: 'failed', detail: e.message } as P2pError;
  }
}
