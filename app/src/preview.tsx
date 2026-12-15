// 开发用：浏览器里假数据渲染界面，看排版。不进正式包。
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import type {
  AgentQuotaConfig,
  ModuleId,
  ModuleView,
  Overview,
  QuotaOverview,
  RemoteQuotaControlAction,
  RemoteQuotaControlResult,
  SettingsView,
  SystemPermission,
  TerminalSession,
  Transfer,
} from "./api";
import type {
  CollaborationArtifact, CollaborationMember, CollaborationProject, CollaborationReply,
  CollaborationSession, CollaborationTask, CollaborationAction, CollaborationDelivery, CollaborationRequest, CollaborationEvent, SessionRef,
} from "./lib/collaboration";

const s = new URLSearchParams(location.search).get("s") ?? "empty";

/** s=relay-reachable / relay-unreachable / relay-nowitness / relay-checking：一键借出的几种状态 */
function previewRelayShare() {
  const now = Math.floor(Date.now() / 1000);
  const reach =
    s === "relay-reachable"
      ? { state: "reachable", url: "https://58.182.78.44:18443", witness: "Forrest 的 Windows", rtt_ms: 86, at: now }
      : s === "relay-unreachable"
        ? {
            state: "unreachable",
            hint: "路由器开了端口，但路由器外面还有一层运营商级 NAT（拿到的不是公网 IP），外面连不进来",
            tried: [
              { url: "https://100.87.12.9:18443", witness: "Sam 的 Mac mini", error: "连不上 100.87.12.9:18443" },
              { url: "https://[2409:8a1e:9742:3910::20a7]:18443", witness: "Sam 的 Mac mini", error: "连接超时" },
            ],
            at: now,
          }
        : s === "relay-nowitness"
          ? { state: "no_witness", at: now }
          : { state: "checking" };
  return {
    running: true,
    reachable_urls: ["https://58.182.78.44:18443"],
    primary_url: "https://58.182.78.44:18443",
    tls_fingerprint: "a".repeat(64),
    effective_per_client_mbps: 20,
    pinhole: { ipv4_mapped_tcp: "58.182.78.44:18443", upnp_available: true, nat_pmp_available: false, pcp_v4_available: false, pcp_v6_supported: false, detail: "UPnP 已映射 TCP 18443" },
    config: {
      enabled: true, https_port: 18443, quic_port: 17842, per_client_mbps: 20, total_mbps: 40, daily_quota_mb: 5120,
      monthly_quota_mb: 102400, max_concurrent_friends: 4, allow_screen: true, max_screen_mbps: 12, require_ac_power: false,
      idle_only: false, idle_start_hour: 23, idle_end_hour: 8, auto_portmap: true,
    },
    usage: { day_key: "2026-12-07", month_key: "2026-12", day_bytes: 0, daily_limit_bytes: 5 * 1024 ** 3, month_bytes: 0, monthly_limit_bytes: 100 * 1024 ** 3, total_bytes: 0 },
    active_peers: [],
    tokens: [],
    blocked_peers: [],
    hop_sessions: [],
    auto_share: {
      reach,
      lent:
        s === "relay-reachable"
          ? [
              { endpoint_id: "x".repeat(64), name: "Forrest 的 Windows", url: "https://58.182.78.44:18443", accepted: true, at: now, expires_at: now + 7 * 86400 },
              { endpoint_id: "y".repeat(64), name: "办公室 PC", url: "https://58.182.78.44:18443", accepted: false, message: "对方的 P2PCLI 版本太旧，不支持自动借出", at: now, expires_at: 0 },
            ]
          : [],
    },
  };
}

const ov: Overview = {
  name: "我的 MacBook Pro",
  platform: "macos",
  endpoint_id: "459a2c0a8c093ad76c1b00d7ecfd6dce576f219cdc3c2907cdfc49b3b9ac9ca9",
  code: "246813579",
  password: "ankab7",
  password_fixed: false,
  server: { state: "online" },
  servers: [
    { address: "wss://p2pcli.aiqji.cn", primary: true, status: { state: "online" }, code: "246813579" },
    { address: "wss://p2pcli.yscopy.cn", primary: false, status: { state: "online" }, code: "246813579" },
  ],
  // s=busy：有人正连着本机用终端；s=busy-many：两台同时连着
  sessions:
    s === "busy" || s === "busy-many"
      ? [
          { session: 3, remote: "f9bb5fbc3f", name: "小王的 ThinkPad", platform: "windows", terminals: 1, since: Math.floor(Date.now() / 1000) - 25 * 60 },
          ...(s === "busy-many" ? [{ session: 4, remote: "a1b2c3d4e5", name: "工作室 Mac mini", platform: "macos", terminals: 2, since: Math.floor(Date.now() / 1000) - 3 * 3600 - 10 * 60 }] : []),
        ]
      : [],
  recent: [
    { code: "123456789", endpoint_id: "x", name: "工作室 Mac mini", platform: "macos", last_used: 3 },
    { code: "987654321", endpoint_id: "y", name: "办公室 PC", platform: "windows", last_used: 2 },
  ],
  // 工作室 Mac mini 也在连接历史里，会标「局域网在线」；连客厅那台要密码
  nearby: [
    { endpoint_id: "x", name: "工作室 Mac mini", platform: "macos", online: true },
    { endpoint_id: "c".repeat(64), name: "客厅的 Windows", platform: "windows", online: true },
  ],
  trusted: [{ endpoint_id: "f9bb5fbc3f", name: "工作室 Mac mini", platform: "macos", added_at: 0 }],
  // 后台探测：工作室 Mac mini 在线、配对过，会话是实时的；办公室 PC 离线，只有记住的会话
  devices: [
    {
      endpoint_id: "x", state: "online", paired: true,
      probing: false,
      path: { kind: "ipv6", rtt_ms: 12, remote: "[240e::1]:7788" },
      sessions: [], sessions_live: true, sessions_at: Math.floor(Date.now() / 1000),
      // 首页卡片上显示对方的壁纸（假的，画出来的）
      wallpaper: "preview",
    },
    {
      endpoint_id: "y", state: "offline", paired: null, path: null,
      probing: false,
      sessions: [{ id: "d".repeat(32), created_at: Math.floor(Date.now() / 1000) - 26 * 3600, attached: false }],
      sessions_live: false, sessions_at: Math.floor(Date.now() / 1000) - 2 * 3600,
    },
  ],
  paired: [{ endpoint_id: "zz", name: "小王的 ThinkPad", platform: "windows", added_at: 0 }],
  remarks: {},
  inbox_dir: "/Users/me/Downloads/P2PCLI",
};

if (s === "unconfigured") {
  ov.server = { state: "none" };
  ov.code = null;
  ov.recent = [];
}
// s=lan-empty：局域网里没发现设备
if (s === "unconfigured" || s === "lan-empty") ov.nearby = [];
if (s === "offline") ov.server = { state: "offline", error: "无法连接牵线服务器" };
const previewOfficialRelays = [
  "https://aps1-1.relay.n0.iroh.link.",
  "https://euc1-1.relay.n0.iroh.link.",
  "https://use1-1.relay.n0.iroh.link.",
];
const previewSettings: SettingsView = {
  server: null, device_name: null, relay: null, proxy: null,
  proxy_mode: "off",
  detected_system_proxy: "http://127.0.0.1:7890",
  detected_system_proxy_source: "macos_scutil",
  effective_proxy: null,
  autostart_supported: true,
  autostart_enabled: true,
  autostart_silent: true,
  autostart_registered: false,
  autostart_managed_by_service: false,
  relay_pool: { include_official: true, entries: [], device_preferred: {} },
  official_relays: previewOfficialRelays,
  effective_relay: null, effective_server: "wss://p2pcli.aiqji.cn",
  default_server: "wss://p2pcli.aiqji.cn",
  lan_visible: true,
  dual_rendezvous: true,
  dual_rendezvous_available: true,
  agent_commands: {},
  inbox_dir: "/Users/me/Downloads/P2PCLI",
  server_presets: [
    { address: "wss://p2pcli.aiqji.cn", label: "国内服务器", note: "国内节点，在国内用连得最快" },
    { address: "wss://p2pcli.yscopy.cn", label: "Cloudflare", note: "海外节点，适合在国外用，国内访问有时不稳" },
  ],
};
/** 预览里的远程画面设置 */
// s=perm-guide：Mac 第一次打开时的权限引导
const previewScreen = { supported: true, enabled: true, view_only: false, privacy_supported: true, privacy_blackout_supported: true, privacy: { allow: "trusted", background: "black", clock_off: false, message: "" }, privacy_has_image: false, capture_permission: s !== "perm-guide", control_permission: false, capture_needs_restart: false, guide_done: s !== "perm-guide", clip_hdrop_supported: true, clip_hdrop_enabled: true, clip_hdrop_max_mb: 100, disconnect_lock_supported: true, disconnect_lock_enabled: false, disconnect_lock_delay_secs: 30, single_window_tabs: true };
const previewPermissions: SystemPermission[] = [{
  id: "local_network",
  name: "局域网访问",
  description: "用于发现同一局域网里的 P2PCLI 设备，并尝试局域网直连。",
  status: s === "permissions-off" ? "denied" : "granted",
  can_request: true,
  settings_url: "x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork",
}];
// s=custom-server：设置里填过自定义牵线服务器
if (s === "custom-server") previewSettings.server = "b840307fdbdff2aa164308932575e8f7396b7fd539bd7cfd1927b2456b3fc8a8@rdv.example.com:7788";
let termSeq = 0;
let scanSeq = 0;
let pathSamples = 0;
// s=latency: probe and terminal deliberately disagree; connected views must share updates.
if (s === "latency") ov.devices[0].path!.rtt_ms = 99;
let statusStartedAt = 0;
const fakeTraffic = { sent: 120_000, recv: 2_400_000, packets: 4000, lost: 3 };
const now = Math.floor(Date.now() / 1000);
const collabDevice = "459a2c0a8c093ad76c1b00d7ecfd6dce576f219cdc3c2907cdfc49b3b9ac9ca9";
const collabProject: CollaborationProject = { id: "project-p2pcli", name: "P2PCLI 跨设备验证", coordinator_id: collabDevice, created_at: now - 86_400 };
const collabMembers: CollaborationMember[] = [
  { device_id: collabDevice, role: "admin", revoked: false },
  { device_id: "windows-device-01", role: "worker", revoked: false },
  { device_id: "studio-device-02", role: "dispatcher", revoked: false },
];
const collabSessions: CollaborationSession[] = [
  { id: "session-windows-cli", project_id: collabProject.id, device_id: "windows-device-01", name: "Windows 验证 · Codex", mode: "manual_pull", terminal: null, cwd: "C:\\work\\P2PCLI", available: true, last_seen: now - 8 },
  { id: "session-studio-claude", project_id: collabProject.id, device_id: "studio-device-02", name: "工作室 Mac · Claude", mode: "manual_pull", terminal: null, cwd: "/Users/demo/Projects/P2PCLI", available: true, last_seen: now - 12 },
  { id: "session-studio-old", project_id: collabProject.id, device_id: "studio-device-02", name: "旧验证会话", mode: "manual_pull", terminal: null, cwd: "/Users/demo/Projects/P2PCLI", available: false, last_seen: now - 3600 },
];
const collabTasks: CollaborationTask[] = [
  {
    id: "task-transfer-smoke", project_id: collabProject.id, creator_device: collabDevice, creator_session: null,
    spec: { title: "验证 Windows 文件传输", goal: "在 Windows 上验证最新传输改动，覆盖断线重试和大文件校验。", acceptance: "回传测试命令、结果和日志文件；失败项需要明确说明。", inputs: { commit: "731d8ab", scope: ["send", "receive", "retry"] }, assignee: { device_id: "windows-device-01", session_id: "session-windows-cli" } },
    state: "running", version: 4, attempts: [{ id: "attempt-win-1", assignee: { device_id: "windows-device-01", session_id: "session-windows-cli" }, started_at: now - 820, last_seen: now - 24, stopped: false, result: null }],
    progress: "已完成基础发送测试，正在验证断线重试。", created_at: now - 1200, updated_at: now - 24,
  },
  {
    id: "task-ui-review", project_id: collabProject.id, creator_device: collabDevice, creator_session: null,
    spec: { title: "检查协作界面交接", goal: "检查任务详情、成员权限和离线状态在桌面界面中的表现。", acceptance: "给出截图或逐项检查结果。", inputs: { viewport: "desktop", cases: ["offline", "version_conflict"] }, assignee: { device_id: "studio-device-02", session_id: "session-studio-claude" } },
    state: "result_ready", version: 7, attempts: [{ id: "attempt-ui-1", assignee: { device_id: "studio-device-02", session_id: "session-studio-claude" }, started_at: now - 4200, last_seen: now - 900, stopped: true, result: { summary: "桌面布局和离线提示已检查。", completed: ["任务详情可滚动", "离线状态会暂停写操作"], remaining: [], verification: ["浏览器预览：view=collab"], artifact_ids: ["artifact-ui-report"], failed: false } }],
    progress: "结果已提交，等待协调方验收。", created_at: now - 4600, updated_at: now - 900,
  },
];
const collabArtifacts: CollaborationArtifact[] = [{ id: "artifact-ui-report", task_id: "task-ui-review", attempt_id: "attempt-ui-1", provider_device: "studio-device-02", name: "collaboration-review.md", size: 18_420, hash: "sha256:preview-collaboration-review", received: true, local_path: "/Users/me/Downloads/P2PCLI/collaboration-review.md" }];
const collabClone = <T,>(value: T): T => structuredClone(value);
collabTasks.push({
  ...collabClone(collabTasks[0]), id: "task-protocol-review", state: "queued", version: 1, attempts: [], progress: null, updated_at: now - 45,
  spec: { ...collabClone(collabTasks[0].spec), title: "复核会话隔离和权限", goal: "核对成员撤销后，新请求和旧会话都无法继续访问。", inputs: { branch: "main" } },
});
interface PreviewCollabProject {
  project: CollaborationProject; members: CollaborationMember[]; sessions: CollaborationSession[];
  tasks: CollaborationTask[]; artifacts: CollaborationArtifact[];
}
const collabCoordinators = new Map<string, PreviewCollabProject[]>();
const previewEventLogs = new Map<string, CollaborationEvent[]>();
function eventLog(key: string, data: PreviewCollabProject) {
  const id = JSON.stringify([key, data.project.id]);
  if (!previewEventLogs.has(id)) previewEventLogs.set(id, data.tasks.map((task, index) => ({
    seq: index + 1, kind: "task_created", entity_id: task.id, data: collabClone(task), created_at: task.created_at,
  })));
  return previewEventLogs.get(id)!;
}
function appendEvent(key: string, data: PreviewCollabProject, kind: string, entityId: string, payload: unknown) {
  const events = eventLog(key, data);
  events.push({ seq: (events.at(-1)?.seq ?? 0) + 1, kind, entity_id: entityId, data: collabClone(payload), created_at: Math.floor(Date.now() / 1000) });
}
const previewDeliveries: CollaborationDelivery[] = [];
const collabReceipts = new Map<string, { request: string; reply: CollaborationReply }>();
let previewConflict = s === "collab-conflict";
let previewLostReply = s === "collab-lost-reply";
function collabReply(response: CollaborationReply["response"]): CollaborationReply { return collabClone({ response }); }
function collabReject(code: string, message: string): CollaborationReply { return { error: { code, message } }; }
function collabAction(action: CollaborationAction, projectId: string | null, target: string | null): CollaborationReply {
  const key = target ?? "local";
  if (!collabCoordinators.has(key)) {
    const data = collabClone({ project: collabProject, members: collabMembers, sessions: collabSessions, tasks: collabTasks, artifacts: collabArtifacts });
    data.project.coordinator_id = target ?? collabDevice;
    if (s === "collab-viewer") data.members[0].role = "viewer";
    if (s === "collab-artifact-pending") data.artifacts[0].received = false;
    collabCoordinators.set(key, s === "collab-empty" ? [] : [data]);
  }
  const projects = collabCoordinators.get(key)!;
  if (action.type === "projects_list") return collabReply({ type: "projects", projects: projects.map((data) => data.project) });
  if (action.type === "project_create") {
    if (target) return collabReject("forbidden", "项目只能在协调设备本机创建");
    if (!action.name.trim()) return collabReject("invalid_request", "项目名称不能为空");
    const created = { ...collabProject, id: crypto.randomUUID().replaceAll("-", ""), name: action.name, created_at: Math.floor(Date.now() / 1000) };
    projects.push({ project: created, members: [{ device_id: collabDevice, role: "admin", revoked: false }], sessions: [], tasks: [], artifacts: [] });
    return collabReply({ type: "project", project: created });
  }
  const data = projects.find((entry) => entry.project.id === projectId);
  if (!data) return collabReject("not_found", "项目不存在");
  const { members, sessions, tasks, artifacts } = data;
  if (action.type === "sessions_list" && s !== "collab-stale") {
    for (const session of sessions) if (session.available) session.last_seen = Math.floor(Date.now() / 1000) - 8;
  }
  const own = members.find((member) => member.device_id === collabDevice && !member.revoked);
  if (!own) return collabReject("forbidden", "当前设备无权访问项目");
  const canDispatch = own.role === "admin" || own.role === "dispatcher";
  const validAssignee = (ref: SessionRef) => sessions.some((session) => session.id === ref.session_id && session.device_id === ref.device_id && session.available) && members.some((member) => member.device_id === ref.device_id && !member.revoked && member.role !== "viewer");
  if (action.type === "project_get") return collabReply({ type: "project", project: data.project });
  if (action.type === "tasks_list") return collabReply({ type: "tasks", tasks });
  if (action.type === "sessions_list") return collabReply({ type: "sessions", sessions: sessions.filter((session) => members.some((member) => member.device_id === session.device_id && !member.revoked)) });
  if (action.type === "members_list") return collabReply({ type: "members", members });
  if (action.type === "events_read") {
    const events = eventLog(key, data).filter((event) => event.seq > action.after).slice(0, action.limit);
    return collabReply({ type: "events", events, cursor: events.at(-1)?.seq ?? action.after });
  }
  if (action.type === "artifacts_list") return collabReply({ type: "artifacts", artifacts: artifacts.filter((artifact) => artifact.task_id === action.task_id) });
  if (action.type === "messages_list") return collabReply({ type: "messages", messages: [] });
  if (action.type === "session_remove") {
    const idx = sessions.findIndex((item) => item.id === action.session_id);
    if (idx < 0) return { error: { code: "not_found", message: "会话不存在" } };
    const session = sessions[idx];
    if (tasks.some((t) => t.spec.assignee.device_id === session.device_id && t.spec.assignee.session_id === session.id && ["queued", "running", "blocked", "cancel_requested"].includes(t.state))) {
      return collabReject("invalid_state", "该会话还有未结束的任务，暂不能移除");
    }
    sessions.splice(idx, 1);
    return collabReply({ type: "ack" });
  }
  if (action.type === "artifact_receipt") {
    const artifact = artifacts.find((item) => item.id === action.artifact_id);
    if (!artifact) return { error: { code: "not_found", message: "产物不存在" } };
    artifact.received = true;
    artifact.local_path = action.local_path;
    return collabReply({ type: "artifact", artifact: collabClone(artifact) });
  }
  if (action.type === "member_set") {
    if (own.role !== "admin") return collabReject("forbidden", "需要管理员角色");
    const member = members.find((item) => item.device_id === action.device_id);
    if (member?.role === "admin" && !member.revoked && (action.revoked || action.role !== "admin") && members.filter((item) => item.role === "admin" && !item.revoked).length <= 1) return collabReject("invalid_state", "不能撤销最后一位管理员");
    if (member) Object.assign(member, { role: action.role, revoked: action.revoked });
    else members.push({ device_id: action.device_id, role: action.role, revoked: action.revoked });
    if (action.revoked) sessions.filter((session) => session.device_id === action.device_id).forEach((session) => { session.available = false; });
    return collabReply({ type: "ack" });
  }
  if (action.type === "task_create") {
    if (!canDispatch) return collabReject("forbidden", "需要调度者角色");
    if (!validAssignee(action.spec.assignee)) return collabReject("session_unavailable", "执行会话不可用");
    if (!action.spec.title.trim() || !action.spec.goal.trim()) return collabReject("invalid_request", "标题和目标不能为空");
    const task: CollaborationTask = { id: crypto.randomUUID().replaceAll("-", ""), project_id: data.project.id, creator_device: collabDevice, creator_session: null, spec: collabClone(action.spec), state: "queued", version: 1, attempts: [], progress: null, created_at: Math.floor(Date.now() / 1000), updated_at: Math.floor(Date.now() / 1000) };
    tasks.push(task);
    appendEvent(key, data, "task_created", task.id, task);
    return collabReply({ type: "task", task });
  }
  if (action.type === "task_get") {
    const task = tasks.find((item) => item.id === action.task_id);
    return task ? collabReply({ type: "task", task: collabClone(task) }) : { error: { code: "not_found", message: "任务不存在" } };
  }
  if (action.type === "task_assign" || action.type === "task_accept" || action.type === "task_cancel" || action.type === "task_requeue") {
    const taskId = action.task_id;
    if (!canDispatch) return collabReject("forbidden", "需要调度者角色");
    const task = tasks.find((item) => item.id === taskId);
    if (!task) return { error: { code: "not_found", message: "任务不存在" } };
    if (previewConflict) { previewConflict = false; task.version++; task.progress = "另一会话刚刚更新了任务。"; }
    if (task.version !== action.expected_version) return { error: { code: "version_conflict", message: "任务版本已变化" } };
    if (action.type === "task_assign") {
      if (task.state !== "queued") return collabReject("invalid_state", "只有待领取任务可以调整分配");
      if (!validAssignee(action.assignee)) return collabReject("session_unavailable", "执行会话不可用");
      task.spec.assignee = collabClone(action.assignee);
    }
    if (action.type === "task_accept") {
      if (task.state !== "result_ready") return collabReject("invalid_state", "任务还未提交结果");
      if (task.attempts.at(-1)?.result?.artifact_ids.some((id) => !artifacts.some((artifact) => artifact.id === id && artifact.received && artifact.local_path))) return collabReject("artifact_pending", "产物尚未全部接收");
      task.state = "completed";
    }
    if (action.type === "task_cancel") {
      if (!["queued", "running", "blocked"].includes(task.state)) return collabReject("invalid_state", "当前状态不能取消");
      task.state = task.state === "queued" ? "cancelled" : "cancel_requested";
    }
    if (action.type === "task_requeue") {
      if (!["result_ready", "failed", "cancelled"].includes(task.state) || (task.attempts.length > 0 && !task.attempts.at(-1)?.stopped)) return collabReject("invalid_state", "上一执行尚未停止或当前状态不能重新排队");
      task.state = "queued"; task.progress = null;
      task.requeue_note = action.feedback?.trim() || null;
    }
    task.version += 1; task.updated_at = Math.floor(Date.now() / 1000);
    return collabReply({ type: "task", task: collabClone(task) });
  }
  return collabReject("unsupported", "预览不支持此操作");
}
async function previewCollabRequest(request: CollaborationRequest, target: string | null): Promise<CollaborationReply> {
  await new Promise((resolve) => setTimeout(resolve, s === "collab-loading" ? 5000 : 180));
  if (s === "collab-offline" || target === "offline") throw new Error("协调设备离线");
  if (s === "collab-error") return collabReject("forbidden", "此设备尚未获授权");
  const key = JSON.stringify([target, request.request_id]);
  const previous = collabReceipts.get(key);
  const serialized = JSON.stringify(request);
  if (previous) return previous.request === serialized ? collabClone(previous.reply) : collabReject("idempotency_conflict", "相同请求编号包含不同内容");
  if ((s === "collab-queued" || target === "queued") && request.action.type === "task_create") {
    const reply = collabReply({ type: "queued", request_id: request.request_id, message: "请求已保存在本机，等待协调设备恢复连接。" });
    previewDeliveries.unshift({ id: key, request_id: request.request_id, project_id: request.project_id, target, operation: request.action.type, state: "pending", attempts: 1, updated_at: Math.floor(Date.now() / 1000), last_error: "协调设备暂不可达" });
    collabReceipts.set(key, { request: serialized, reply });
    return reply;
  }
  if (s === "collab-unverified" && request.action.type === "task_create") {
    const reply = collabReply({ type: "committed_unverified", request_id: request.request_id, message: "协调设备暂时不可达，本机保留了这次请求的提交记录。" });
    collabReceipts.set(key, { request: serialized, reply });
    return reply;
  }
  const reply = collabAction(request.action, request.project_id, target);
  collabReceipts.set(key, { request: serialized, reply });
  if (previewLostReply && request.action.type === "task_create" && reply.response?.type === "task") {
    previewLostReply = false;
    throw new Error("模拟提交成功后响应丢失");
  }
  return reply;
}
// Approval fixtures exercise display/submission without sending keys to a real AI.
const approvalKind = ["codex", "gemini", "opencode"].find((kind) => s === `approval-${kind}`) ?? "claude";
const approvalNames: Record<string, string> = { claude: "Claude Code", codex: "Codex", gemini: "Gemini CLI", opencode: "OpenCode" };
const approvalLabels: Record<string, string[]> = {
  claude: ["Yes", "Yes, and switch to accept edits (auto-approve file edits and common file commands) for this session", "No"],
  codex: ["Yes, proceed (y)", "Yes, and don't ask again for commands that start with `echo` (p)", "No, and tell Codex what to do differently (esc)"],
  gemini: ["Allow once", "Allow for this session", "No, suggest changes (esc)"],
  opencode: ["Allow once", "Allow always", "Reject"],
};
const previewApproval = {
  id: "preview-approval-1",
  context: approvalKind === "claude" ? "Create file · hello.txt\n+ hi\nDo you want to create hello.txt?" : "Run command · ~/Projects/demo\n$ echo hi\nAllow execution?",
  options: approvalLabels[approvalKind].map((label, id) => ({ id, label })),
};
const terminalSessions: TerminalSession[] = s === "sessions" ? [
  { id: "a".repeat(32), created_at: now - 3 * 3600, attached: false },
  { id: "b".repeat(32), created_at: now - 40 * 60, attached: true },
  { id: "c".repeat(32), created_at: now - 90, attached: false },
] : s === "agents" || s === "stalled" ? [
  // s=agents：会话里跑着几种命令行 AI，最后一个是普通终端；s=stalled：忙碌画面八小时没变化
  { id: "a".repeat(32), created_at: now - 3 * 3600, attached: false, agent: { kind: "claude", name: "Claude Code", state: "working",
    unchanged_for: s === "stalled" ? 8 * 3600 : undefined,
    quota: { at: now - 120, windows: [{ minutes: 300, used_percent: 35, resets_at: now + 2 * 3600 }, { minutes: 10080, used_percent: 78, resets_at: now + 2 * 86400 }] },
    settings: { model: "Opus 5.5", effort: "xhigh", mode: "auto" } } },
  // Codex 的 5 小时额度快用完，打开就会提醒一次
  { id: "b".repeat(32), created_at: now - 40 * 60, attached: true, agent: { kind: "codex", name: "Codex", state: "waiting",
    quota: { at: now - 30, windows: [{ minutes: 300, used_percent: 92, resets_at: now + 3600 }, { minutes: 10080, used_percent: 41, resets_at: now + 5 * 86400 }] } } },
  { id: "c".repeat(32), created_at: now - 20 * 60, attached: false, agent: { kind: "gemini", name: "Gemini CLI", state: "idle" } },
  { id: "e".repeat(32), created_at: now - 10 * 60, attached: false, agent: { kind: "zcode", name: "ZCode", state: "idle",
    settings: { model: "bigmodel/GLM-5.3-Flash", effort: "max", mode: "build", efforts: ["low", "high", "max"],
      models: [{ id: "bigmodel/GLM-5.3", name: "GLM-5.3" }, { id: "bigmodel/GLM-5.3-Flash", name: "GLM-5.3-Flash" }, { id: "zai/glm-5.2", name: "GLM-5.2" }] } } },
  { id: "d".repeat(32), created_at: now - 90, attached: false },
] : s.startsWith("collab") ? [
  { id: "a".repeat(32), created_at: now - 3600, attached: false, agent: { kind: "claude", name: "Claude Code", state: "idle" } },
  { id: "b".repeat(32), created_at: now - 1800, attached: false, agent: { kind: "codex", name: "Codex", state: "idle" } },
] : s.startsWith("opencode") ? [
  { id: "e".repeat(32), created_at: now - 1200, attached: false, agent: {
    kind: "opencode", name: "OpenCode",
    state: s === "opencode-working" ? "working" : s === "opencode-waiting" ? "waiting" : "idle",
  } },
] : s.startsWith("approval-") ? [
  { id: "f".repeat(32), created_at: now - 60, attached: false, agent: {
    kind: approvalKind, name: approvalNames[approvalKind], state: "waiting",
    approval: s === "approval-unsupported" ? undefined : previewApproval,
  } },
] : s.startsWith("launcher") ? [
  { id: "f".repeat(32), created_at: now - 60, attached: false, details: {
    window_index: 0, window_name: "zsh", window_count: 1, command: "zsh", current_path: "/Users/demo/Projects/demo", shell_ready: true,
  } },
] : [];
// 工作室 Mac mini 的后台探测结果用同一份会话，连上前后编号对得上
ov.devices[0].sessions = terminalSessions.map((session) => ({ ...session }));
if (s.startsWith("collab")) {
  ov.local = { conn_id: 0, info: { endpoint_id: collabDevice, name: ov.name, platform: "macos", user: "me" } };
  ov.recent = [
    { code: "123456789", endpoint_id: "studio-device-02", name: "工作室 Mac mini", platform: "macos", last_used: now },
    { code: "987654321", endpoint_id: "windows-device-01", name: "办公室 Windows", platform: "windows", last_used: now },
  ];
  ov.nearby = [];
  ov.devices = ov.recent.map((device, index) => ({
    endpoint_id: device.endpoint_id, state: s === "collab-device-offline" && index === 1 ? "offline" : "online",
    paired: true, probing: false, path: { kind: "ipv6", rtt_ms: index ? 28 : 12, remote: null },
    sessions: [terminalSessions[index]], sessions_live: s !== "collab-device-offline" || index !== 1, sessions_at: now,
  }));
  collabSessions[0].terminal = { host_device_id: "windows-device-01", owner_device_id: collabDevice, terminal_id: "b".repeat(32) };
  collabSessions[1].terminal = { host_device_id: "studio-device-02", owner_device_id: collabDevice, terminal_id: "a".repeat(32) };
  collabSessions.push({ id: "session-local", project_id: collabProject.id, device_id: collabDevice, name: "本机 Claude Code", mode: "manual_pull",
    terminal: { host_device_id: collabDevice, owner_device_id: collabDevice, terminal_id: "a".repeat(32) },
    cwd: "/Users/me/Projects/P2PCLI", available: true, last_seen: now - 5 });
  if (s === "collab-unregistered" || s === "collab-empty") collabSessions.length = 0;
  if (s === "collab-stale") for (const session of collabSessions) session.last_seen = now - 3600;
  if (s === "collab-multiple") collabSessions.push({ ...collabSessions[0], id: "second-windows-session", name: "Windows 复核", terminal: null });
  if (s === "collab-team" || s === "collab-team-no-lead") {
    for (let index = 1; index <= 6; index++) {
      const terminalId = `team-terminal-${index}`;
      ov.devices[1].sessions.push({
        ...terminalSessions[1], id: terminalId,
        agent: { ...terminalSessions[1].agent!, kind: index % 2 ? "claude" : "codex", name: `执行会话 ${index + 1}` },
      });
      collabSessions.push({
        ...collabSessions[0], id: `team-session-${index}`, name: `执行会话 ${index + 1}`,
        terminal: { host_device_id: "windows-device-01", owner_device_id: collabDevice, terminal_id: terminalId },
      });
    }
    if (s === "collab-team-no-lead") collabSessions.splice(collabSessions.findIndex((session) => session.id === "session-local"), 1);
  }
  if (s.startsWith("collab-onboarding")) {
    collabSessions.length = 0;
    collabMembers.splice(collabMembers.findIndex((member) => member.device_id === "studio-device-02"), 1);
    ov.devices[0].sessions = Array.from({ length: s === "collab-onboarding-many" ? 7 : 2 }, (_, index) => ({
      ...terminalSessions[0], id: `onboarding-studio-${index + 1}`,
      agent: { ...terminalSessions[0].agent!, kind: "codebuddy", name: "CodeBuddy",
        state: s === "collab-onboarding-busy" && index === 1 ? "working" : "idle" },
    }));
    terminalSessions.push(...ov.devices[0].sessions);
  }
}
// s=agents：Claude Code 过一会儿停下来等确认，再过一会儿干完，看提醒
if (s === "agents") {
  const claude = terminalSessions[0];
  const step = (state: "waiting" | "idle", at: number) => window.setTimeout(() => {
    claude.agent = { ...claude.agent!, state };
    ov.devices[0].sessions = terminalSessions.map((session) => ({ ...session }));
    void emit("server-status", {});
  }, at);
  step("waiting", 4000);
  step("idle", 9000);
}
// 代码编辑器的假文件：s=launcher-editor-conflict 时打开 README 3 秒后“被 AI 改掉”。
// head 是 Git 最新提交里的内容（没有 head 的是未跟踪文件），仓库根目录是 /Users/demo/Projects/demo
type PreviewFile = { text: string; binary?: boolean; readonly?: boolean; bom?: boolean; head?: string; mtime?: number };
const previewRepo = "/Users/demo/Projects/demo";
const previewDirs = new Set(["/Users/demo/Projects/demo/src/empty"]);
const previewFs = new Map<string, PreviewFile>([
  ["/Users/demo/Projects/demo/README.md", { text: "# Demo\n\n远程编辑预览。\n\n- 在左边点文件打开\n- ⌘S 保存\n" }],
  ["/Users/demo/Projects/demo/package.json", { text: '{\n  "name": "demo",\n  "version": "1.0.0",\n  "scripts": { "dev": "vite" }\n}\n' }],
  ["/Users/demo/Projects/demo/src/main.ts", { text: 'import { greet } from "./util";\n\n// 中文注释，标点不会被框起来\nconst name: string = "P2PCLI";\nconsole.log(greet(name));\n' }],
  ["/Users/demo/Projects/demo/src/util.ts", { text: "export function greet(name: string) {\r\n  return `hello ${name}`;\r\n}\r\n" }],
  ["/Users/demo/Projects/demo/src/server.rs", { text: "fn main() {\n    println!(\"hello\");\n    // TODO 处理参数\n}\n" }],
  ["/Users/demo/Projects/demo/src/tool.py", { text: "print('hi')\n" }],
  ["/Users/demo/Projects/demo/logo.png", { text: "", binary: true }],
  ["/Users/demo/Projects/demo/.env", { text: "TOKEN=xxx\n", readonly: true }],
  ["/Users/demo/Projects/demo/.gitignore", { text: "node_modules\ndist\n" }],
]);
function previewHash(text: string) { let h = 0; for (const c of text) h = (h * 31 + c.charCodeAt(0)) | 0; return String(h); }
function previewMeta(path: string, file: PreviewFile) {
  return { path, hash: previewHash(file.text), size: file.text.length, bom: !!file.bom, readonly: !!file.readonly, mtime: file.mtime ?? 1 };
}
// 除了 main.ts（改过）和 server.rs（新加的，未跟踪），Git 里的版本和现在一样
for (const [path, file] of previewFs) {
  if (path.endsWith("server.rs")) continue;
  file.head = path.endsWith("main.ts") ? file.text.replace("// 中文注释，标点不会被框起来\n", "") : file.text;
}
const previewStaged = new Map<string, string>();
let previewAhead = 0;
const previewCommits = [
  { hash: "a".repeat(40), short: "a1b2c3d", author: "demo", time: Math.floor(Date.now() / 1000) - 3600 * 5, subject: "加上服务端的入口" },
  { hash: "b".repeat(40), short: "9f8e7d6", author: "demo", time: Math.floor(Date.now() / 1000) - 86400 * 2, subject: "初始化项目" },
];
function previewUnder(path: string, dir: string) { return path === dir || path.startsWith(dir + "/"); }
const previewForwards: { id: number; endpoint_id: string; name: string; remote_port: number; local_port: number; connections: number; saved: boolean; problem: string | null }[] = [];
let previewForwardSeq = 0;
// 假的语言服务：Rust 和 TypeScript 文件有补全、悬停、报错、跳转，其他语言当成对方没装
const previewLsps = new Map<number, (message: any) => void>();
let previewLspSeq = 0;
function previewLspStart(family: string, output: any) {
  if (family !== "rust" && family !== "typescript") throw new Error("lsp_missing:" + family);
  const id = ++previewLspSeq;
  const docs = new Map<string, string>();
  const send = (message: object) => setTimeout(() => output.onmessage({ kind: "message", message: JSON.stringify({ jsonrpc: "2.0", ...message }) }), 30);
  const offset = (text: string, pos: any) => text.split("\n").slice(0, pos.line).reduce((n, l) => n + l.length + 1, 0) + pos.character;
  const wordAt = (uri: string, pos: any) => {
    const line = (docs.get(uri) ?? "").split("\n")[pos.line] ?? "";
    let a = pos.character, b = pos.character;
    while (a > 0 && /\w/.test(line[a - 1])) a--;
    while (b < line.length && /\w/.test(line[b])) b++;
    return { word: line.slice(a, b), start: a, end: b, before: line[a - 1] };
  };
  const diagnose = (uri: string) => {
    const diagnostics: any[] = [];
    (docs.get(uri) ?? "").split("\n").forEach((line, i) => {
      const nope = line.indexOf("nope");
      if (nope >= 0) diagnostics.push({ range: { start: { line: i, character: nope }, end: { line: i, character: nope + 4 } }, severity: 1, source: family === "rust" ? "rustc" : "ts", code: family === "rust" ? "E0425" : 2304, message: family === "rust" ? "cannot find value `nope` in this scope" : "Cannot find name 'nope'." });
      const todo = line.indexOf("TODO");
      if (todo >= 0) diagnostics.push({ range: { start: { line: i, character: todo }, end: { line: i, character: line.length } }, severity: 2, source: "lint", message: "还有没做完的事" });
    });
    send({ method: "textDocument/publishDiagnostics", params: { uri, diagnostics } });
  };
  previewLsps.set(id, (m) => {
    const p = m.params;
    switch (m.method) {
      case "initialize":
        send({ id: m.id, result: { capabilities: {
          textDocumentSync: { openClose: true, change: 2, save: {} },
          completionProvider: { triggerCharacters: ["."], resolveProvider: false },
          hoverProvider: true, definitionProvider: true, referencesProvider: true, documentFormattingProvider: true,
          renameProvider: { prepareProvider: true }, documentSymbolProvider: true, workspaceSymbolProvider: true,
          codeActionProvider: { resolveProvider: true }, executeCommandProvider: { commands: ["demo.fillTodo"] },
          signatureHelpProvider: { triggerCharacters: ["(", ","] },
        } } });
        // 项目检查：没打开的文件也报问题，问题面板里能看到
        if (family === "typescript") setTimeout(() => send({ method: "textDocument/publishDiagnostics", params: { uri: "file://" + previewRepo + "/src/util.ts", diagnostics: [
          { range: { start: { line: 0, character: 16 }, end: { line: 0, character: 21 } }, severity: 2, source: "ts", code: 6133, message: "'greet' is declared but never used in this module." },
        ] } }), 800);
        // 启动后先“索引”两秒，状态栏显示进度
        [[300, { kind: "begin", title: "Indexing", percentage: 0 }], [1200, { kind: "report", message: "42/97 (std)", percentage: 43 }], [2500, { kind: "end" }]].forEach(([at, value]) =>
          setTimeout(() => send({ method: "$/progress", params: { token: "index", value } }), at as number));
        break;
      case "textDocument/didOpen": docs.set(p.textDocument.uri, p.textDocument.text); diagnose(p.textDocument.uri); break;
      case "textDocument/didChange": {
        let text = docs.get(p.textDocument.uri) ?? "";
        for (const c of p.contentChanges) text = c.range ? text.slice(0, offset(text, c.range.start)) + c.text + text.slice(offset(text, c.range.end)) : c.text;
        docs.set(p.textDocument.uri, text);
        diagnose(p.textDocument.uri);
        break;
      }
      case "textDocument/didClose": docs.delete(p.textDocument.uri); break;
      case "textDocument/completion": {
        const { before } = wordAt(p.textDocument.uri, p.position);
        const items = family === "rust"
          ? before === "." ? [{ label: "len", kind: 2, detail: "fn(&self) -> usize" }, { label: "push_str", kind: 2, detail: "fn(&mut self, string: &str)" }]
            : [{ label: "println!", kind: 3, detail: "macro_rules! println", insertText: 'println!("$1")', insertTextFormat: 2, documentation: { kind: "markdown", value: "Prints to the standard output, with a newline." } },
              { label: "String", kind: 22, detail: "pub struct String" }, { label: "Vec", kind: 22, detail: "pub struct Vec<T>" }]
          : before === "." ? [{ label: "log", kind: 2, detail: "(...data: any[]) => void" }, { label: "error", kind: 2, detail: "(...data: any[]) => void" }]
            : [{ label: "greet", kind: 3, labelDetails: { detail: "(name)", description: "./util" }, detail: "function greet(name: string): string", documentation: { kind: "markdown", value: "跟 **name** 打招呼。" } },
              { label: "name", kind: 6, detail: "const name: string" }, { label: "console", kind: 6, detail: "var console: Console" }];
        send({ id: m.id, result: { isIncomplete: false, items } });
        break;
      }
      case "textDocument/hover": {
        const { word, start, end } = wordAt(p.textDocument.uri, p.position);
        const docsText: Record<string, string> = family === "rust"
          ? { main: "```rust\nfn main()\n```", println: "```rust\nmacro_rules! println\n```\n---\nPrints to the standard output, with a newline." }
          : { greet: "```typescript\nfunction greet(name: string): string\n```\n跟 **name** 打招呼。", name: "```typescript\nconst name: string\n```" };
        send({ id: m.id, result: docsText[word] ? { contents: { kind: "markdown", value: docsText[word] }, range: { start: { line: p.position.line, character: start }, end: { line: p.position.line, character: end } } } : null });
        break;
      }
      case "textDocument/definition":
      case "textDocument/references": {
        const { word } = wordAt(p.textDocument.uri, p.position);
        const util = "file://" + previewRepo + "/src/util.ts";
        const main = "file://" + previewRepo + "/src/main.ts";
        const result = family === "typescript" && word === "greet"
          ? [{ uri: util, range: { start: { line: 0, character: 16 }, end: { line: 0, character: 21 } } }].concat(m.method.endsWith("references")
            ? [{ uri: main, range: { start: { line: 0, character: 9 }, end: { line: 0, character: 14 } } }, { uri: main, range: { start: { line: 4, character: 12 }, end: { line: 4, character: 17 } } }] : [])
          : null;
        send({ id: m.id, result });
        break;
      }
      case "textDocument/signatureHelp":
        send({ id: m.id, result: family === "typescript" ? { signatures: [{ label: "greet(name: string): string", parameters: [{ label: "name: string" }], documentation: "跟 name 打招呼" }], activeSignature: 0, activeParameter: 0 } : null });
        break;
      case "textDocument/formatting": send({ id: m.id, result: [] }); break;
      case "textDocument/prepareRename": {
        const { word, start, end } = wordAt(p.textDocument.uri, p.position);
        send({ id: m.id, result: word ? { range: { start: { line: p.position.line, character: start }, end: { line: p.position.line, character: end } }, placeholder: word } : null });
        break;
      }
      case "textDocument/rename": {
        // 只会改 greet：util.ts 的定义和 main.ts 的两处
        const { word } = wordAt(p.textDocument.uri, p.position);
        if (word !== "greet") { send({ id: m.id, error: { code: -32600, message: "只能重命名 greet（预览）" } }); break; }
        const at = (line: number, character: number) => ({ range: { start: { line, character }, end: { line, character: character + 5 } }, newText: p.newName });
        send({ id: m.id, result: { changes: {
          ["file://" + previewRepo + "/src/util.ts"]: [at(0, 16)],
          ["file://" + previewRepo + "/src/main.ts"]: [at(0, 9), at(4, 12)],
        } } });
        break;
      }
      case "textDocument/codeAction": {
        const nope = (p.context?.diagnostics ?? []).find((d: any) => /nope/.test(d.message));
        const actions: any[] = [];
        if (nope) actions.push({ title: "把 nope 换成 0", kind: "quickfix", isPreferred: true, diagnostics: [nope], data: { uri: p.textDocument.uri, range: nope.range } });
        actions.push({ title: "在这里写个 TODO", command: "demo.fillTodo", arguments: [p.textDocument.uri, p.range.start.line] });
        send({ id: m.id, result: actions });
        break;
      }
      case "codeAction/resolve":
        send({ id: m.id, result: { ...p, edit: { changes: { [p.data.uri]: [{ range: p.data.range, newText: "0" }] } } } });
        break;
      case "workspace/executeCommand": {
        const [uri, line] = p.arguments;
        send({ id: m.id, result: null });
        // 执行命令时反过来让编辑器改文件
        send({ id: 9000 + line, method: "workspace/applyEdit", params: { edit: { changes: { [uri]: [{ range: { start: { line, character: 0 }, end: { line, character: 0 } }, newText: "// TODO 预览插入\n" }] } } } });
        break;
      }
      case "textDocument/documentSymbol":
        send({ id: m.id, result: family === "rust"
          ? [{ name: "main", kind: 12, detail: "fn()", range: { start: { line: 0, character: 0 }, end: { line: 4, character: 1 } }, selectionRange: { start: { line: 0, character: 3 }, end: { line: 0, character: 7 } } }]
          : [{ name: "name", kind: 14, range: { start: { line: 3, character: 0 }, end: { line: 3, character: 30 } }, selectionRange: { start: { line: 3, character: 6 }, end: { line: 3, character: 10 } } }] });
        break;
      case "workspace/symbol": {
        const all = [
          { name: "greet", kind: 12, containerName: "util", location: { uri: "file://" + previewRepo + "/src/util.ts", range: { start: { line: 0, character: 16 }, end: { line: 0, character: 21 } } } },
          { name: "main", kind: 12, location: { uri: "file://" + previewRepo + "/src/server.rs", range: { start: { line: 0, character: 3 }, end: { line: 0, character: 7 } } } },
          { name: "name", kind: 14, containerName: "main", location: { uri: "file://" + previewRepo + "/src/main.ts", range: { start: { line: 3, character: 6 }, end: { line: 3, character: 10 } } } },
        ];
        send({ id: m.id, result: all.filter((x) => x.name.includes(String(p.query).toLowerCase()) && x.location.uri.endsWith(family === "rust" ? ".rs" : ".ts")) });
        break;
      }
      case "shutdown": send({ id: m.id, result: null }); break;
      case "exit": previewLsps.delete(id); setTimeout(() => output.onmessage({ kind: "closed", reason: null }), 50); break;
      default: if (m.id !== undefined && m.method) send({ id: m.id, result: null });
    }
  });
  return { lsp_id: id, server: family === "rust" ? "rust-analyzer" : "typescript-language-server", root: previewRepo };
}

async function previewEdit(request: any) {
  switch (request.op) {
    case "search": {
      let pattern = request.regex ? request.query : request.query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      if (request.whole_word) pattern = `\\b(?:${pattern})\\b`;
      const re = new RegExp(pattern, request.case_sensitive ? "g" : "gi");
      const files = [...previewFs].filter(([p, f]) => previewUnder(p, request.root) && !f.binary).map(([path, f]) => ({
        path,
        matches: f.text.split(/\r?\n/).flatMap((line, i) => [...line.matchAll(re)].filter((m) => m[0]).map((m) => ({
          line: i + 1, col: m.index! + 1, len: m[0].length, preview: line.trimStart(), preview_col: m.index! - (line.length - line.trimStart().length),
        }))),
      })).filter((f) => f.matches.length).sort((a, b) => a.path.localeCompare(b.path));
      return { kind: "search", result: { files, truncated: false } };
    }
    case "list_files":
      return { kind: "files", list: { root: request.root, files: [...previewFs.keys()].filter((p) => previewUnder(p, request.root)).map((p) => p.slice(request.root.length + 1)).sort(), truncated: false } };
    case "stat":
      return { kind: "stats", stats: request.paths.map((p: string) => {
        const file = previewFs.get(p);
        return file ? { size: file.text.length, mtime: file.mtime ?? 1, dir: false } : previewDirs.has(p) ? { size: 0, mtime: 1, dir: true } : null;
      }) };
    case "create_file":
      if (previewFs.has(request.path)) throw new Error(`新建文件失败 ${request.path}: File exists (os error 17)`);
      previewFs.set(request.path, { text: "" });
      return { kind: "done" };
    case "create_dir":
      previewDirs.add(request.path);
      return { kind: "done" };
    case "rename": {
      if (previewFs.has(request.to) || previewDirs.has(request.to)) throw new Error(`已经有同名的文件或文件夹：${request.to}`);
      for (const [p, f] of [...previewFs]) if (previewUnder(p, request.from)) { previewFs.delete(p); previewFs.set(request.to + p.slice(request.from.length), f); }
      for (const d of [...previewDirs]) if (previewUnder(d, request.from)) { previewDirs.delete(d); previewDirs.add(request.to + d.slice(request.from.length)); }
      return { kind: "done" };
    }
    case "delete":
      for (const p of [...previewFs.keys()]) if (previewUnder(p, request.path)) previewFs.delete(p);
      for (const d of [...previewDirs]) if (previewUnder(d, request.path)) previewDirs.delete(d);
      return { kind: "done" };
    case "git_status": {
      if (!previewUnder(request.root, previewRepo)) return { kind: "git", status: null };
      // 暂存区：previewStaged 里的文件按暂存时的内容算；工作区再改过就两边都有
      const entries = [...previewFs].flatMap(([p, f]) => {
        const rel = p.slice(previewRepo.length + 1);
        const staged = previewStaged.get(rel);
        const index = staged ?? f.head;
        const x = staged === undefined ? " " : f.head === undefined ? "A" : "M";
        const y = index === undefined ? "?" : index !== f.text ? "M" : " ";
        if (x === " " && y === "?") return [{ path: rel, status: "??" }];
        return x === " " && y === " " ? [] : [{ path: rel, status: x + y }];
      });
      const prefix = request.root === previewRepo ? "" : request.root.slice(previewRepo.length + 1) + "/";
      return { kind: "git", status: { top: previewRepo, prefix, branch: "main", entries, upstream: "origin/main", ahead: previewAhead, behind: 1 } };
    }
    case "git_stage":
      for (const [p, f] of previewFs) {
        const rel = p.slice(previewRepo.length + 1);
        if ((request.paths.length === 0 && f.head !== f.text) || request.paths.includes(rel)) previewStaged.set(rel, f.text);
      }
      return { kind: "done" };
    case "git_unstage":
      if (request.paths.length === 0) previewStaged.clear();
      for (const rel of request.paths) previewStaged.delete(rel);
      return { kind: "done" };
    case "git_discard":
      for (const rel of request.paths) { const f = previewFs.get(previewRepo + "/" + rel); if (f) { f.text = previewStaged.get(rel) ?? f.head ?? f.text; f.mtime = Date.now(); } }
      for (const rel of request.untracked) previewFs.delete(previewRepo + "/" + rel);
      return { kind: "done" };
    case "git_commit": {
      if (!previewStaged.size) throw new Error("nothing to commit, working tree clean");
      for (const [rel, text] of previewStaged) { const f = previewFs.get(previewRepo + "/" + rel); if (f) f.head = text; }
      const files = previewStaged.size;
      previewStaged.clear();
      previewAhead++;
      previewCommits.unshift({ hash: "f".repeat(40), short: "f00ba" + previewAhead, author: "demo", time: Math.floor(Date.now() / 1000), subject: request.message.split("\n")[0] });
      return { kind: "output", text: `[main f00ba${previewAhead}] ${request.message}\n ${files} file changed` };
    }
    case "git_push":
      await new Promise((r) => setTimeout(r, 600));
      previewAhead = 0;
      return { kind: "output", text: "To github.com:demo/demo.git\n   1234567..f00ba1  main -> main" };
    case "git_pull":
      throw new Error("fatal: Not possible to fast-forward, aborting.");
    case "git_log":
      return { kind: "log", commits: previewCommits.slice(0, request.limit) };
  }
  throw new Error("unknown op");
}
let previewAiEdited = false;
const attachments = new Map<number, { sessionId: string; status: any; output: any }>();
const shellPrompt = "me@preview ~/Projects/demo % ";
const shellDrafts = new Map<number, string>();
function previewWrite(output: any, text: string) { output.onmessage(new TextEncoder().encode(text).buffer); }
function fakeLauncherInput(termId: number, data: string) {
  if (!s.startsWith("launcher")) return;
  const attachment = attachments.get(termId);
  const session = terminalSessions.find((x) => x.id === attachment?.sessionId);
  if (!attachment || !session?.details) return;
  if (data.includes("\x04") && session.agent) {
    session.agent = undefined;
    session.details.command = "zsh";
    session.details.shell_ready = true;
    previewWrite(attachment.output, "\r\n" + shellPrompt);
  } else if (!session.agent) {
    let draft = shellDrafts.get(termId) ?? "";
    for (const ch of data) {
      if (ch === "\x03" || ch === "\r") { draft = ""; previewWrite(attachment.output, "\r\n" + shellPrompt); }
      else if (ch === "\x7f") { if (draft) { draft = draft.slice(0, -1); previewWrite(attachment.output, "\b \b"); } }
      else if (ch >= " ") { draft += ch; previewWrite(attachment.output, ch); }
    }
    shellDrafts.set(termId, draft);
    session.details.shell_ready = !draft;
  }
}

// s=agents：Claude Code、ZCode 收到 /model、/effort 和 Shift+Tab 时像真的一样改设置；Shift+Tab 的顺序照本机真实的
const fakeModels: Record<string, string> = { opus: "Opus 5.5", sonnet: "Sonnet 5.5", haiku: "Haiku 5.5", fable: "Fable 5.1" };
const fakeModeCycle: Record<string, string[]> = { claude: ["default", "acceptEdits", "plan", "auto"], zcode: ["build", "edit", "yolo", "plan"] };
function fakeAgentInput(termId: number, data: string) {
  const session = terminalSessions.find((x) => x.id === attachments.get(termId)?.sessionId);
  const agent = session?.agent;
  if (!agent?.settings || !fakeModeCycle[agent.kind]) return;
  const settings = { ...agent.settings };
  const model = /\/model (\S+?)(?:\x1b|$)/.exec(data)?.[1];
  const effort = /\/effort (\w+)/.exec(data)?.[1];
  if (model && agent.kind === "claude" && fakeModels[model]) settings.model = fakeModels[model];
  if (model && agent.kind === "zcode" && settings.models?.some((m) => m.id === model)) settings.model = model;
  if (effort) settings.effort = effort;
  const cycle = fakeModeCycle[agent.kind];
  for (const _ of data.match(/\x1b\[Z/g) ?? []) settings.mode = cycle[(cycle.indexOf(settings.mode ?? "") + 1) % cycle.length];
  session!.agent = { ...agent, settings };
  ov.devices[0].sessions = terminalSessions.map((x) => ({ ...x }));
}

// 传文件：s=transfers 一开始就有几条在传、传完、失败的；发文件时模拟进度
const transfers: Transfer[] = [];
const transferBase = { files: 1, error: null, dir: null, paths: [] as string[], started_at: now, finished_at: null as number | null };
if (s === "transfers" || s === "transfers-update") {
  transfers.push(
    { ...transferBase, id: "t1", direction: "send", peer: "x", peer_name: "工作室 Mac mini", label: "设计稿 等 3 项", files: 12, total: 420_000_000, done: 168_000_000, state: "running" },
    { ...transferBase, id: "t2", direction: "receive", peer: "y", peer_name: "办公室 PC", label: "报告.pdf", total: 2_400_000, done: 2_400_000, state: "done", finished_at: now + 3600, paths: ["/Users/me/Downloads/P2PCLI/办公室 PC/报告.pdf"] },
    { ...transferBase, id: "t3", direction: "send", peer: "y", peer_name: "办公室 PC", label: "素材.zip", total: 80_000_000, done: 0, state: "failed", finished_at: now + 3600, error: "30 秒内没连上对方，对方可能不在线" },
  );
}
const emitTransfers = () => void emit("transfers", transfers.map((t) => ({ ...t })));
// s=transfer-live：一次发送从 0 走到 100%，看灵动岛从进度变成对勾
if (s === "transfer-live") {
  const live: Transfer = { ...transferBase, id: "live", direction: "send", peer: "x", peer_name: "工作室 Mac mini", label: "演示视频.mov", total: 96_000_000, done: 0, state: "connecting" };
  transfers.push(live);
  let tick = 0;
  const timer = setInterval(() => {
    tick++;
    if (tick === 3) live.state = "running";
    if (live.state === "running") live.done = Math.min(live.total, live.done + 9_600_000);
    if (live.done >= live.total) { live.state = "done"; live.finished_at = Math.floor(Date.now() / 1000); clearInterval(timer); }
    emitTransfers();
  }, 400);
}
if (s === "collab-traffic") Object.assign(window, {
  __wirePreview: {
    event: (kind: string) => {
      const data = collabCoordinators.get("local")?.[0];
      if (!data) throw new Error("Preview project has not loaded");
      const task = data.tasks[0];
      if (kind.startsWith("message_")) {
        appendEvent("local", data, kind, "preview-message", {
          from: { device_id: "windows-device-01", session_id: "session-windows-cli" },
          to: { device_id: collabDevice, session_id: "session-local" }, body: "Not exposed by the activity view",
        });
      } else {
        if (kind === "task_result") {
          task.state = "result_ready";
          task.attempts.at(-1)!.result = { summary: "Preview result", completed: [], remaining: [], verification: [], artifact_ids: [], failed: false };
        }
        appendEvent("local", data, kind, task.id, task);
      }
    },
    file: (direction: "send" | "receive", state: Transfer["state"], done: number) => {
      const id = `wire-file-${direction}`;
      const transfer = transfers.find((item) => item.id === id);
      const next: Transfer = { ...transferBase, id, peer: "windows-device-01", peer_name: "办公室 Windows",
        direction, state, done, total: 100, label: "report.pdf" };
      if (transfer) Object.assign(transfer, next); else transfers.push(next);
      emitTransfers();
    },
    offline: () => {
      ov.devices[1].state = "offline";
      for (const data of collabCoordinators.get("local") ?? []) {
        for (const session of data.sessions) if (session.device_id === "windows-device-01") session.available = false;
      }
    },
  },
});
function fakeSend(target: string, paths: string[]) {
  const id = `t${Date.now()}`;
  const name = paths[0]?.split("/").pop() ?? "文件";
  const peer = ov.recent.find((d) => d.endpoint_id === target)?.name ?? "设备";
  const t: Transfer = { ...transferBase, id, direction: "send", peer: target, peer_name: peer, label: paths.length > 1 ? `${name} 等 ${paths.length} 项` : name, total: 30_000_000, done: 0, state: "connecting", started_at: Math.floor(Date.now() / 1000) };
  transfers.unshift(t);
  let step = 0;
  const timer = setInterval(() => {
    step += 1;
    if (step === 1) t.state = "running";
    else t.done = Math.min(t.total, t.done + 6_000_000);
    if (t.done >= t.total) {
      t.state = "done";
      t.finished_at = Math.floor(Date.now() / 1000);
      t.paths = paths.map((p) => `/Users/me/Downloads/P2PCLI/我的 MacBook Pro/${p.split("/").pop()}`);
      clearInterval(timer);
    }
    emitTransfers();
  }, 500);
  emitTransfers();
  return id;
}

const sample = [
  "\x1b[1;32mme@studio\x1b[0m \x1b[1;34m~\x1b[0m % claude\r\n",
  "\x1b[38;5;208m╭──────────────────────────────────────────────╮\x1b[0m\r\n",
  "\x1b[38;5;208m│\x1b[0m \x1b[1m✻ Welcome to Claude Code!\x1b[0m                     \x1b[38;5;208m│\x1b[0m\r\n",
  "\x1b[38;5;208m│\x1b[0m   /help for help, /status for your setup     \x1b[38;5;208m│\x1b[0m\r\n",
  "\x1b[38;5;208m│\x1b[0m   cwd: ~/Projects/demo                       \x1b[38;5;208m│\x1b[0m\r\n",
  "\x1b[38;5;208m╰──────────────────────────────────────────────╯\x1b[0m\r\n\r\n",
  "\x1b[2m> \x1b[0m帮我看看这个仓库最近改了什么\r\n\r\n",
  "\x1b[1m⏺\x1b[0m 我先看一下最近的提交记录。\r\n",
  "\x1b[2m  ⎿  a1b2c3d feat: 初始版本\x1b[0m\r\n",
].join("");

let previewScanCancel: (() => void) | null = null;
let previewScanCount = 0;

const previewSyncModuleEnabled = s === "external-sync";
const previewSyncConfigured = s === "external-sync";
let previewSyncAutoAllow = previewSyncConfigured;
let previewSyncRole: "anchor" | "peer" | "off" = "anchor";
let previewSyncAnchor: string | null = null;
let previewSyncAllowCache = false;
let previewSyncBackend: any = previewSyncConfigured
  ? {
      kind: "s3",
      endpoint: "https://example-account.r2.cloudflarestorage.com",
      bucket: "p2pcli-sync-vault",
      region: "auto",
      prefix: "vault/",
      path_style: true,
    }
  : null;
let previewVersionPolicy: "auto_apply" | "notify" | "ignore" = "auto_apply";
let previewVersionAutoNotify = false;

const previewQuotaModuleEnabled =
  s === "agent-quota" ||
  s === "agent-quota-403" ||
  s === "agent-quota-empty-local";
const previewModulesState: ModuleView[] = [
  {
    id: "external_sync",
    name: "外置加密同步与二次验证",
    summary:
      "通过您自备的纯凭证存储（R2/S3、GitHub 私有仓库、WebDAV 或同步目录）与单锚点 P2P 通道加密同步设备名单、备注与自建中继；官方零托管，新设备入网需经自托管二次验证。",
    risk_notice:
      "启用后将允许本机在您主动配置外置存储或单锚点同步后读写本地模块目录并发起加密网络同步。所有数据在本地完成端到端加密，P2PCLI 官方不保存任何账号，且绝不同步本机私钥或第三方登录凭证。",
    default_enabled: false,
    platforms: { desktop: true, mobile: true },
    capabilities: { background_tasks: true, network_access: true, local_file_read: true },
    enabled: previewSyncModuleEnabled,
    risk_acknowledged: previewSyncModuleEnabled,
    state: previewSyncModuleEnabled ? "running" : "stopped",
    active_tasks: previewSyncModuleEnabled ? 1 : 0,
    started_at: previewSyncModuleEnabled ? Math.floor(Date.now() / 1000) : null,
    updated_at: previewSyncModuleEnabled ? Math.floor(Date.now() / 1000) : null,
    last_error: null,
    data_exists: previewSyncModuleEnabled,
    data_bytes: previewSyncModuleEnabled ? 128_400 : 0,
    host_running: true,
  },
  {
    id: "agent_quota",
    name: "跨机 Agent 配额总览",
    summary:
      "在一个看板里查看本机与可连通受信设备上各家命令行 AI（Claude Code、Codex、Antigravity 等）的 5 小时限额与周限快照。",
    risk_notice:
      "启用后可在本机与已启用此模块的受信设备之间按需同步脱敏配额摘要。默认仅被动读取本机静态文件、不发外网请求；主动 CLI 探针需后续逐项授权并受 15 分钟冷却与 403/429 熔断保护，严禁读取或传输 OAuth 令牌。",
    default_enabled: false,
    platforms: { desktop: true, mobile: true },
    capabilities: { background_tasks: false, network_access: true, local_file_read: true },
    enabled: previewQuotaModuleEnabled,
    risk_acknowledged: previewQuotaModuleEnabled,
    state: previewQuotaModuleEnabled ? "running" : "stopped",
    active_tasks: 0,
    started_at: previewQuotaModuleEnabled ? Math.floor(Date.now() / 1000) : null,
    updated_at: previewQuotaModuleEnabled ? Math.floor(Date.now() / 1000) : null,
    last_error: null,
    data_exists: false,
    data_bytes: 0,
    host_running: true,
  },
];

let previewQuotaConfig: AgentQuotaConfig = {
  tier1_providers: { antigravity: { enabled: s !== "agent-quota-empty-local" } },
  auto_refresh_enabled: false,
  auto_refresh_interval_secs: 900,
  min_cooldown_secs: 900,
};

let previewBreakerTripped = s === "agent-quota-403";
let previewRemoteEnabledYanchongwen = false;
let previewRemoteTier1Yanchongwen = false;

function buildPreviewQuotaOverview(): QuotaOverview {
  const customOverride = (
    window as unknown as { __P2PCLI_PREVIEW_QUOTA_OVERRIDE__?: QuotaOverview }
  ).__P2PCLI_PREVIEW_QUOTA_OVERRIDE__;
  if (customOverride) {
    return customOverride;
  }
  const now = Math.floor(Date.now() / 1000);
  const quotaMod = previewModulesState.find((m) => m.id === "agent_quota");
  const enabled = quotaMod?.enabled ?? false;
  if (!enabled) {
    return {
      module_enabled: false,
      generated_at: now,
      config: previewQuotaConfig,
      snapshots: [],
      peers: [],
      refresh_outcome: { attempted: false, skipped_reasons: [] },
    };
  }
  const agyAuthorized = previewQuotaConfig.tier1_providers.antigravity?.enabled ?? false;

  if (s === "agent-quota-empty-local") {
    const localId = ov.endpoint_id;
    const localName = "DESKTOP-Zhan99";
    const localPlatform = "windows";
    const m2CanaryId = "m2canary-11112222333344445555666677778888";
    const yanchongwenId = "yanchong-22223333444455556666777788889999";
    const m2StableId = "m2stable-33334444555566667777888899990000";
    const laptopId = "laptop00-44445555666677778888999900001111";

    const snapshots: QuotaOverview["snapshots"] = [
      // 本机 Win10 无活跃 AI（仅 342 天前 Codex 过期日志）
      {
        endpoint_id: localId,
        device_name: localName,
        platform: localPlatform,
        agent_kind: "claude",
        agent_name: "Claude Code",
        windows: [],
        source_tier: "passive_file",
        availability: "no_snapshot",
        collected_at: null,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: true,
      },
      {
        endpoint_id: localId,
        device_name: localName,
        platform: localPlatform,
        agent_kind: "codex",
        agent_name: "Codex",
        windows: [
          { group: null, label: "5 小时", minutes: 300, used_percent: 0.0, resets_at: now - 342 * 86400 },
          { group: null, label: "7 天", minutes: 10080, used_percent: 2.0, resets_at: now - 340 * 86400 },
        ],
        source_tier: "passive_file",
        availability: "expired",
        collected_at: now - 342 * 86400,
        stale: true,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: true,
      },
      {
        endpoint_id: localId,
        device_name: localName,
        platform: localPlatform,
        agent_kind: "antigravity",
        agent_name: "Antigravity CLI",
        windows: [],
        source_tier: "official_cli",
        availability: agyAuthorized ? "cli_not_found" : "not_authorized",
        collected_at: null,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: agyAuthorized,
        last_error_code: null,
        is_local: true,
      },
      {
        endpoint_id: localId,
        device_name: localName,
        platform: localPlatform,
        agent_kind: "gemini",
        agent_name: "Gemini CLI",
        windows: [],
        source_tier: "passive_file",
        availability: "unsupported_passive",
        collected_at: null,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: "gemini_no_passive_file",
        is_local: true,
      },
      // M2Canary 活跃配额（含 Antigravity 实时分模型窗口 + Claude Code）
      {
        endpoint_id: m2CanaryId,
        device_name: "M2Canary",
        platform: "macos",
        agent_kind: "claude",
        agent_name: "Claude Code",
        windows: [
          { group: null, label: "5 小时", minutes: 300, used_percent: 24.0, resets_at: now + 3 * 3600 },
          { group: null, label: "7 天", minutes: 10080, used_percent: 41.5, resets_at: now + 4 * 86400 },
        ],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 95,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      },
      {
        endpoint_id: m2CanaryId,
        device_name: "M2Canary",
        platform: "macos",
        agent_kind: "antigravity",
        agent_name: "Antigravity CLI",
        windows: [
          { group: "Gemini Models", label: "5 小时", minutes: 300, used_percent: 11.5, resets_at: now + 4 * 3600 },
          { group: "Gemini Models", label: "7 天", minutes: 10080, used_percent: 18.0, resets_at: now + 5 * 86400 },
          { group: "Claude and GPT models", label: "5 小时", minutes: 300, used_percent: 6.0, resets_at: now + 4 * 3600 },
          { group: "Claude and GPT models", label: "7 天", minutes: 10080, used_percent: 9.2, resets_at: now + 5 * 86400 },
        ],
        source_tier: "official_cli",
        availability: "ok",
        collected_at: now - 110,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: now + 790,
        tier1_authorized: true,
        last_error_code: null,
        is_local: false,
      },
    ];

    if (previewRemoteEnabledYanchongwen) {
      snapshots.push({
        endpoint_id: yanchongwenId,
        device_name: "yanchongwen的Mac mini",
        platform: "macos",
        agent_kind: "codex",
        agent_name: "Codex",
        windows: [
          { group: null, label: "5 小时", minutes: 300, used_percent: 19.0, resets_at: now + 2 * 3600 + 40 * 60 },
          { group: null, label: "7 天", minutes: 10080, used_percent: 33.4, resets_at: now + 6 * 86400 },
        ],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 15,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      });
    }

    return {
      module_enabled: true,
      generated_at: now,
      config: previewQuotaConfig,
      refresh_outcome: { attempted: false, skipped_reasons: [] },
      peers: [
        {
          endpoint_id: m2CanaryId,
          device_name: "M2Canary",
          platform: "macos",
          state: "ok",
          snapshot_count: 2,
          collected_at: now - 95,
          trusted: true,
          can_remote_manage: true,
          remote_version: "0.1.41-canary.23.hanshou101",
          remote_channel: "canary",
          tier1_antigravity_authorized: true,
        },
        {
          endpoint_id: yanchongwenId,
          device_name: "yanchongwen的Mac mini",
          platform: "macos",
          state: previewRemoteEnabledYanchongwen ? "ok" : "module_disabled",
          snapshot_count: previewRemoteEnabledYanchongwen ? 1 : 0,
          collected_at: now - 15,
          trusted: true,
          can_remote_manage: true,
          remote_version: "0.1.41-canary.23.hanshou101",
          remote_channel: "canary",
          tier1_antigravity_authorized: previewRemoteTier1Yanchongwen,
        },
        {
          endpoint_id: m2StableId,
          device_name: "M2正式版",
          platform: "macos",
          state: "old_version_or_unsupported",
          snapshot_count: 0,
          collected_at: now - 30,
          trusted: true,
          can_remote_manage: false,
          remote_version: null,
          remote_channel: null,
          tier1_antigravity_authorized: false,
        },
        {
          endpoint_id: laptopId,
          device_name: "LAPTOP-CSGODF0K",
          platform: "windows",
          state: "offline",
          snapshot_count: 0,
          collected_at: now - 30,
          trusted: true,
          can_remote_manage: false,
          remote_version: "0.1.41-canary.22.hanshou101",
          remote_channel: "canary",
          tier1_antigravity_authorized: false,
        },
      ],
      snapshots,
    };
  }

  return {
    module_enabled: true,
    generated_at: now,
    config: previewQuotaConfig,
    refresh_outcome: {
      attempted: false,
      skipped_reasons: previewBreakerTripped ? ["antigravity:breaker_403"] : [],
    },
    peers: [
      {
        endpoint_id: "x",
        device_name: "Mac 1号机 (yanchongwen)",
        platform: "macos",
        state: "ok",
        snapshot_count: 6,
        collected_at: now - 45,
        trusted: true,
        can_remote_manage: true,
        remote_version: "0.1.41-canary.35.hanshou101",
        remote_channel: "canary",
        tier1_antigravity_authorized: true,
      },
      {
        endpoint_id: "w-laptop",
        device_name: "LAPTOP-CSGODF0K",
        platform: "windows",
        state: "ok",
        snapshot_count: 2,
        collected_at: now - 110,
        trusted: true,
        can_remote_manage: true,
        remote_version: "0.1.41-canary.35.hanshou101",
        remote_channel: "canary",
        tier1_antigravity_authorized: false,
      },
      {
        endpoint_id: "y",
        device_name: "DESKTOP-Zhan99 (无活跃任务)",
        platform: "windows",
        state: "ok",
        snapshot_count: 2,
        collected_at: now - 90,
        trusted: true,
        can_remote_manage: true,
        remote_version: "0.1.41-canary.35.hanshou101",
        remote_channel: "canary",
        tier1_antigravity_authorized: false,
      },
    ],
    snapshots: [
      {
        endpoint_id: ov.endpoint_id,
        device_name: ov.name,
        platform: ov.platform,
        agent_kind: "antigravity",
        agent_name: "Antigravity CLI",
        windows: agyAuthorized
          ? [
              { group: "Gemini Models", label: "5 小时", minutes: 300, used_percent: 21.0, resets_at: now + 4 * 3600 + 17 * 60 },
              { group: "Gemini Models", label: "7 天", minutes: 10080, used_percent: 12.4, resets_at: now + 5 * 86400 + 8 * 3600 },
              { group: "Claude and GPT models", label: "5 小时", minutes: 300, used_percent: 6.5, resets_at: now + 3 * 3600 + 40 * 60 },
              { group: "Claude and GPT models", label: "7 天", minutes: 10080, used_percent: 9.0, resets_at: now + 6 * 86400 },
            ]
          : [],
        metrics: [],
        plan_summary: "Antigravity Pro · 多模型池",
        active_models: ["gemini-4-neon-xhigh", "gemini-4-carbon", "opus-5.5"],
        source_tier: "official_cli",
        availability: previewBreakerTripped
          ? "breaker_tripped"
          : agyAuthorized
            ? "ok"
            : "not_authorized",
        collected_at: agyAuthorized ? now - 180 : null,
        stale: false,
        breaker_state: previewBreakerTripped
          ? { kind: "tripped403", tripped_at: now - 300, reason_code: "tos_or_forbidden_403" }
          : { kind: "normal" },
        cooldown_until: agyAuthorized && !previewBreakerTripped ? now + 720 : null,
        tier1_authorized: agyAuthorized,
        last_error_code: previewBreakerTripped ? "tos_or_forbidden_403" : null,
        is_local: true,
      },
      {
        endpoint_id: ov.endpoint_id,
        device_name: ov.name,
        platform: ov.platform,
        agent_kind: "claude",
        agent_name: "Claude Code",
        windows: [
          { group: null, label: "5 小时", minutes: 300, used_percent: 34.0, resets_at: now + 3 * 3600 + 25 * 60 },
          { group: null, label: "7 天", minutes: 10080, used_percent: 62.5, resets_at: now + 4 * 86400 },
        ],
        metrics: [
          { group: "本地会话统计", label: "近 7 天 Token", kind: "usage", unit: "tokens", used: 18420000, limit: null, remaining: null, display_value: "18.42M tokens", period: "42 次会话", resets_at: null },
          { group: "本地会话统计", label: "近 7 天估算费用", kind: "usage", unit: "usd", used: 19.6, limit: null, remaining: null, display_value: "$19.60", period: "近 7 天", resets_at: null },
        ],
        plan_summary: "订阅窗口 + 无头会话统计",
        active_models: ["claude-opus-5-5", "claude-sonnet-4-6"],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 120,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: true,
      },
      {
        endpoint_id: ov.endpoint_id,
        device_name: ov.name,
        platform: ov.platform,
        agent_kind: "omp",
        agent_name: "OMP (Oh My Pi)",
        windows: [],
        metrics: [
          { group: "本地聚合用量", label: "近 7 天 Token", kind: "usage", unit: "tokens", used: 3250000, limit: null, remaining: null, display_value: "3.25M tokens", period: "18 个会话", resets_at: null },
          { group: "本地聚合用量", label: "近 7 天估算花费", kind: "usage", unit: "usd", used: 4.82, limit: null, remaining: null, display_value: "$4.82", period: "近 7 天", resets_at: null },
          { group: "模型调用统计", label: "zhipu-oai / glm-5.3-flash", kind: "info", unit: "text", used: null, limit: null, remaining: null, display_value: "154 次 · 91.2K out", period: null, resets_at: null },
        ],
        plan_summary: "API / 多 Provider 本地统计",
        active_models: ["glm-5.3-flash", "qwen4-35b-a3b-cyber"],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 60,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: true,
      },
      {
        endpoint_id: ov.endpoint_id,
        device_name: ov.name,
        platform: ov.platform,
        agent_kind: "gemini",
        agent_name: "Gemini CLI",
        windows: [],
        source_tier: "passive_file",
        availability: "unsupported_passive",
        collected_at: null,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: "gemini_no_passive_file",
        is_local: true,
      },
      {
        endpoint_id: "x",
        device_name: "Mac 1号机 (yanchongwen)",
        platform: "macos",
        agent_kind: "cc_switch",
        agent_name: "CC Switch 路由 / 预算",
        windows: [],
        metrics: [
          { group: "预算限额", label: "日预算 · Claude 中转", kind: "budget", unit: "usd", used: 18.4, limit: 50.0, remaining: 31.6, display_value: "剩 $31.60 / $50.00（已用 $18.40）", period: "每日", resets_at: null },
          { group: "预算限额", label: "月预算 · Codex 中转", kind: "budget", unit: "usd", used: 142.0, limit: 200.0, remaining: 58.0, display_value: "剩 $58.00 / $200.00（已用 $142.00）", period: "每月", resets_at: null },
          { group: "近 7 天聚合", label: "路由总费用", kind: "usage", unit: "usd", used: 46.25, limit: null, remaining: null, display_value: "$46.25", period: "1,284 次请求", resets_at: null },
          { group: "近 7 天聚合", label: "路由总 Token", kind: "usage", unit: "tokens", used: 64100000, limit: null, remaining: null, display_value: "64.10M tokens", period: "近 7 天", resets_at: null },
          { group: "当前激活路由", label: "claude", kind: "info", unit: "text", used: null, limit: null, remaining: null, display_value: "OpenRouter Prime", period: null, resets_at: null },
        ],
        plan_summary: "CC Switch 多路由 USD 预算与用量",
        active_models: ["claude-opus-5-5", "gpt-5.6-codex"],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 45,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      },
      {
        endpoint_id: "x",
        device_name: "Mac 1号机 (yanchongwen)",
        platform: "macos",
        agent_kind: "codex",
        agent_name: "Codex",
        windows: [],
        metrics: [
          { group: "API Key 会话统计", label: "近 7 天 Token", kind: "usage", unit: "tokens", used: 12900000, limit: null, remaining: null, display_value: "12.90M tokens", period: "API Key / 中转模式", resets_at: null },
          { group: "API Key 会话统计", label: "近 30 天 Token", kind: "usage", unit: "tokens", used: 48200000, limit: null, remaining: null, display_value: "48.20M tokens", period: "近 30 天", resets_at: null },
        ],
        plan_summary: "API Key / 中转模式（按量统计）",
        active_models: ["gpt-5.6-codex"],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 45,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      },
      {
        endpoint_id: "x",
        device_name: "Mac 1号机 (yanchongwen)",
        platform: "macos",
        agent_kind: "opencode",
        agent_name: "OpenCode",
        windows: [],
        metrics: [
          { group: "本地数据库统计", label: "近 7 天 Token", kind: "usage", unit: "tokens", used: 21500000, limit: null, remaining: null, display_value: "21.50M tokens", period: "最近 2000 条消息", resets_at: null },
          { group: "本地数据库统计", label: "近 7 天估算费用", kind: "usage", unit: "usd", used: 14.3, limit: null, remaining: null, display_value: "$14.30", period: "近 7 天", resets_at: null },
        ],
        plan_summary: "OpenCode 多 Provider 本地统计",
        active_models: ["kimi-k2.5", "glm-5.3-flash"],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 45,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      },
      {
        endpoint_id: "x",
        device_name: "Mac 1号机 (yanchongwen)",
        platform: "macos",
        agent_kind: "claude",
        agent_name: "Claude Code",
        windows: [
          { group: null, label: "5 小时", minutes: 300, used_percent: 82.0, resets_at: now + 90 * 60 },
          { group: null, label: "7 天", minutes: 10080, used_percent: 45.0, resets_at: now + 3 * 86400 },
        ],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 7500,
        stale: true,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      },
      {
        endpoint_id: "w-laptop",
        device_name: "LAPTOP-CSGODF0K",
        platform: "windows",
        agent_kind: "kiro",
        agent_name: "Kiro CLI",
        windows: [],
        metrics: [
          { group: "积分消耗", label: "近 7 天 Credits", kind: "usage", unit: "credits", used: 24.35, limit: null, remaining: null, display_value: "24.35 credits", period: "Builder ID 计费", resets_at: null },
          { group: "积分消耗", label: "近 30 天 Credits", kind: "usage", unit: "credits", used: 89.1, limit: null, remaining: null, display_value: "89.10 credits", period: "近 30 天", resets_at: null },
        ],
        plan_summary: "Kiro Credits 积分计费",
        active_models: ["claude-sonnet-4.5"],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 110,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      },
      {
        endpoint_id: "w-laptop",
        device_name: "LAPTOP-CSGODF0K",
        platform: "windows",
        agent_kind: "codebuddy",
        agent_name: "CodeBuddy",
        windows: [],
        metrics: [
          { group: "本地会话统计", label: "近 7 天 Token", kind: "usage", unit: "tokens", used: 8420000, limit: null, remaining: null, display_value: "8.42M tokens", period: "27 轮调用", resets_at: null },
        ],
        plan_summary: "CodeBuddy 本地用量统计",
        active_models: ["BC-GLM-5.3-Flash"],
        source_tier: "passive_file",
        availability: "ok",
        collected_at: now - 110,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      },
      {
        endpoint_id: "y",
        device_name: "DESKTOP-Zhan99 (无活跃任务)",
        platform: "windows",
        agent_kind: "claude",
        agent_name: "Claude Code",
        windows: [],
        source_tier: "passive_file",
        availability: "no_snapshot",
        collected_at: null,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: null,
        is_local: false,
      },
      {
        endpoint_id: "y",
        device_name: "DESKTOP-Zhan99 (无活跃任务)",
        platform: "windows",
        agent_kind: "cursor",
        agent_name: "Cursor",
        windows: [],
        source_tier: "passive_file",
        availability: "unsupported_passive",
        collected_at: null,
        stale: false,
        breaker_state: { kind: "normal" },
        cooldown_until: null,
        tier1_authorized: false,
        last_error_code: "cursor_no_passive_file",
        is_local: false,
      },
    ],
  };
}
// 扫码时网页是透明的，后面垫一张假的“相机画面”，看得出哪里透明
if (s.startsWith("scan")) {
  const camera = document.createElement("div");
  camera.style.cssText = "position:fixed;inset:0;z-index:-1;background:radial-gradient(circle at 50% 42%,#f5f5f4 0 18%,#a8a29e 19% 21%,#57534e 40%,#1c1917 75%)";
  document.body.append(camera);
}
mockWindows("main");
mockIPC(
  async (cmd, args: any) => {
    switch (cmd) {
      case "overview":
        // 跟真实接口一样每次给新对象：s=agents 会改设备状态、断开会改 sessions，同一个对象界面不会重画
        return { ...ov, devices: ov.devices.map((d) => ({ ...d })) };
      case "collab_request":
        return previewCollabRequest(args.request, args.target ?? null);
      case "collab_deliveries":
        return collabClone(previewDeliveries);
      case "notify":
        console.info("系统通知", args.title, args.body);
        return null;
      case "scan_nearby":
        return new Promise((resolve, reject) => setTimeout(() => {
          if (s === "lan-scan-error") return reject("局域网扫描启动失败");
          if (s === "lan-refresh") {
            scanSeq += 1;
            ov.nearby = ov.nearby.map((device, index) => ({ ...device, online: index !== 1 || scanSeq % 2 === 0 }));
            if (scanSeq === 1) ov.nearby.push({ endpoint_id: "d".repeat(64), name: "新发现的 Mac", platform: "macos", online: true });
          }
          resolve(ov.nearby);
        }, 3000));
      case "connect": {
        if (s === "error") return Promise.reject({ reject: "bad_password", message: "配对密码不正确，请向对方获取最新密码。" });
        const lan = ov.nearby.find((d) => d.endpoint_id === args.target);
        const collabRemote = s.startsWith("collab") ? ov.recent.find((device) => device.code === args.target || device.endpoint_id === args.target) : null;
        if (lan && lan.endpoint_id !== "x" && !args.password)
          return Promise.reject({ reject: "need_password", message: "需要输入配对密码" });
        return new Promise((r) =>
          setTimeout(
            () =>
              r({
                conn_id: collabRemote?.endpoint_id === "windows-device-01" ? 2 : 1,
                code: lan ? null : "123456789",
                info: { endpoint_id: collabRemote?.endpoint_id ?? lan?.endpoint_id ?? "x", name: collabRemote?.name ?? lan?.name ?? "工作室 Mac mini", platform: collabRemote?.platform ?? lan?.platform ?? "macos", user: "me",
                  // s=old-peer：对方是不交换版本的旧版本
                  ...(s === "old-peer" ? {} : { version: "0.1.4", os: "macOS 26.1 Tahoe · arm64", multiplexer: "tmux 3.7c" }) },
                path: { kind: s === "relay" ? "relay" : "ipv6", rtt_ms: s === "relay" ? 180 : 12, remote: "[240e::1]:7788" },
              }),
            600,
          ),
        );
      }
      case "list_terminals": {
        if (s.startsWith("collab")) {
          const remote = Number(args.connId) === 2 ? ov.devices[1] : Number(args.connId) === 1 ? ov.devices[0] : null;
          if (remote) return collabClone(remote.sessions);
          const id = (Number(args.connId) === 2 ? "b" : "a").repeat(32);
          return collabClone(terminalSessions.filter((session) => session.id === id));
        }
        if (s === "sessions-error") return Promise.reject("无法连接到会话服务，请检查被控端运行状态。");
        // s=status-live: change metadata, fail briefly, then recover without a reload.
        const elapsed = statusStartedAt ? Date.now() - statusStartedAt : 0;
        if (s === "status-live" && elapsed >= 12000 && elapsed < 18000)
          return Promise.reject("模拟状态查询暂时失败");
        const changed = s === "status-live" && elapsed >= 6000;
        // 模拟网络往返，看得出刷新时列表有没有闪
        return new Promise((r) => setTimeout(() => r(terminalSessions.map((session) => ({
          ...session,
          details: session.details ?? (changed
            ? { window_index: 1, window_name: "编辑器", window_count: 2, command: "vim", current_path: "/Users/demo/Projects/updated" }
            : { window_index: 0, window_name: "工作终端", window_count: 1, command: "zsh", current_path: "/Users/demo/Projects/P2PCLI" }),
        }))), 300));
      }
      case "installed_agents":
        if (s === "launcher-loading") await new Promise((resolve) => setTimeout(resolve, 8000));
        if (s === "launcher-error") throw new Error("模拟检测失败");
        return s === "launcher-empty" ? [] : [
          { kind: "claude", name: "Claude Code", command: "claude" },
          { kind: "codex", name: "Codex", command: "codex" },
          { kind: "opencode", name: "OpenCode", command: "opencode" },
        ];
      case "local_installed_agents":
        return [
          { kind: "claude", name: "Claude Code", command: "claude" },
          { kind: "codex", name: "Codex", command: "codex" },
          { kind: "opencode", name: "OpenCode", command: "opencode" },
        ];
      case "launch_agent": {
        const session = terminalSessions.find((x) => x.id === args.sessionId);
        if (!session?.details?.shell_ready) throw new Error("终端不在空闲提示符");
        session.agent = { kind: args.kind, name: { claude: "Claude Code", codex: "Codex", opencode: "OpenCode" }[args.kind as string] ?? args.kind, state: "idle" };
        session.details.command = args.kind;
        session.details.shell_ready = false;
        console.info("Launcher preview", args.kind, { allowBypass: args.allowBypass });
        for (const attachment of attachments.values()) {
          if (attachment.sessionId === session.id) previewWrite(attachment.output, args.kind + "\r\n\r\n" + session.agent.name + "\r\n> ");
        }
        return null;
      }
      case "choose_agent_option": {
        const session = terminalSessions.find((x) => x.id === args.sessionId);
        const approval = session?.agent?.approval;
        if (!approval || approval.id !== args.approvalId || !approval.options.some((option) => option.id === args.optionId)) throw new Error("确认内容已变化或已处理");
        if (s === "approval-stale") {
          session!.agent = { ...session!.agent!, approval: undefined, state: "working" };
          throw new Error("确认内容已变化或已处理，请查看最新选项");
        }
        console.info("Approval preview choice", approvalKind, args.optionId, approval.options[args.optionId].label);
        await new Promise((resolve) => setTimeout(resolve, 1500));
        session!.agent = { ...session!.agent!, approval: undefined, state: "working" };
        for (const attachment of attachments.values()) {
          if (attachment.sessionId === session!.id) previewWrite(attachment.output, "\r\n已选择：" + approval.options[args.optionId].label + "\r\n");
        }
        return null;
      }
      case "send_agent_message": {
        if (s === "collab-onboarding-old") throw new Error("对方尚不支持自动接入，请更新对方 P2PCLI");
        const terminal = terminalSessions.find((item) => item.id === args.sessionId);
        if (!terminal?.agent || terminal.agent.kind !== args.kind) throw new Error("AI 已退出");
        if (terminal.agent.state !== "idle") throw new Error("AI 正在工作或等待授权，请处理后重新连接协作");
        const [version, coordinatorId, projectId, ownerId, terminalId] = JSON.parse(args.requestId);
        if (version !== "onboard-v1" || terminalId !== args.sessionId) throw new Error("接入请求格式不合法");
        const data = collabCoordinators.get(coordinatorId === collabDevice ? "local" : coordinatorId)?.find((item) => item.project.id === projectId);
        if (!data) throw new Error("项目不存在");
        const receipt = `onboarding:${args.connId}:${args.requestId}`;
        if (collabReceipts.has(receipt)) return null;
        collabReceipts.set(receipt, { request: args.text, reply: { response: { type: "ack" } } });
        console.info("Onboarding preview submitted", args.sessionId, args.requestId);
        if (s !== "collab-onboarding-timeout") window.setTimeout(() => {
          data.sessions.push({
            id: `registered-${args.sessionId}`, project_id: projectId, device_id: "studio-device-02",
            name: terminal.agent!.name + " · " + args.sessionId, mode: "manual_pull",
            terminal: { host_device_id: "studio-device-02", owner_device_id: ownerId, terminal_id: terminalId },
            cwd: null, available: true, last_seen: Math.floor(Date.now() / 1000),
          });
        }, 1500);
        return null;
      }
      case "collab_bind_terminal": {
        if (s === "collab-onboarding-old") throw new Error("unsupported_capability: 对方版本暂不支持免打扰自动绑定");
        const coordinatorId = (args.coordinator as string | null) ?? collabDevice;
        const projectId = String(args.projectId);
        const terminalId = String(args.sessionId);
        const data = collabCoordinators.get(coordinatorId === collabDevice ? "local" : coordinatorId)?.find((item) => item.project.id === projectId);
        if (!data) throw new Error("项目不存在");
        const existing = data.sessions.find((item) => item.terminal?.terminal_id === terminalId);
        if (existing) {
          existing.available = true;
          existing.last_seen = Math.floor(Date.now() / 1000);
          return collabClone(existing);
        }
        const terminal = terminalSessions.find((item) => item.id === terminalId);
        const session: CollaborationSession = {
          id: `bound-${terminalId}`,
          project_id: projectId,
          device_id: collabDevice,
          name: String(args.name || terminal?.agent?.name || "AI"),
          mode: "manual_pull",
          terminal: { host_device_id: collabDevice, owner_device_id: collabDevice, terminal_id: terminalId },
          cwd: terminal?.details?.current_path ?? null,
          available: true,
          last_seen: Math.floor(Date.now() / 1000),
        };
        data.sessions.push(session);
        return collabClone(session);
      }
      case "collab_wake_terminal":
        return null;
      case "collab_reconcile_artifacts":
        return 0;
      case "list_dir": {
        // 假的目录树：从路径算出几个子目录，够看列表、筛选和上一级
        await new Promise((r) => setTimeout(r, 200));
        const path = String(args.path || "/Users/demo").replace(/\/+$/, "") || "/";
        if (path.endsWith("/locked")) throw new Error(`打不开目录 ${path}: Permission denied (os error 13)`);
        const depth = path.split("/").filter(Boolean).length;
        const dirs = depth >= 5 ? [] : path === "/Users/demo/Projects"
          ? ["P2PCLI", "demo", "website", "notes app", "it's quoted", ".archive"]
          : ["Projects", "Documents", "Downloads", "locked", ".config", ".ssh"];
        return { path, parent: path === "/" ? null : path.slice(0, path.lastIndexOf("/")) || "/", dirs, truncated: false };
      }
      case "list_entries": {
        await new Promise((r) => setTimeout(r, 150));
        const path = String(args.path || "/Users/demo/Projects/demo").replace(/\/+$/, "") || "/";
        const children = [...previewFs.keys()].filter((p) => p.startsWith(path + "/") && !p.slice(path.length + 1).includes("/"));
        const dirs = new Set([...previewFs.keys()].filter((p) => p.startsWith(path + "/")).map((p) => p.slice(path.length + 1).split("/")[0]));
        if (!dirs.size && !children.length && !previewDirs.has(path)) throw new Error(`打不开目录 ${path}: No such file or directory (os error 2)`);
        const files = new Set(children.map((p) => p.slice(path.length + 1)));
        const entries = [...dirs].filter((name) => !files.has(name)).map((name) => ({ name, dir: true, size: 0 }))
          .concat([...files].map((name) => ({ name, dir: false, size: previewFs.get(path + "/" + name)!.text.length })));
        entries.sort((a, b) => Number(a.dir) === Number(b.dir) ? Number(a.name.startsWith(".")) - Number(b.name.startsWith(".")) || a.name.localeCompare(b.name) : Number(b.dir) - Number(a.dir));
        return { path, parent: path === "/" ? null : path.slice(0, path.lastIndexOf("/")) || "/", entries, truncated: false };
      }
      case "read_file": {
        await new Promise((r) => setTimeout(r, 250));
        const file = previewFs.get(String(args.path));
        if (!file) throw new Error(`打不开文件 ${args.path}: No such file or directory (os error 2)`);
        if (file.binary) throw new Error("这是二进制文件，不能在编辑器里打开");
        if (args.head) {
          if (file.head === undefined) throw new Error("这个文件不在 Git 的最新提交里");
          return { meta: { ...previewMeta(String(args.path), { text: file.head }), readonly: true }, text: file.head };
        }
        if (s === "launcher-editor-conflict" && args.path.endsWith("README.md") && !previewAiEdited) {
          previewAiEdited = true;
          setTimeout(() => { file.text += "\n（AI 刚刚在对方电脑上改了这一行）\n"; file.mtime = Date.now(); }, 3000);
        }
        return { meta: previewMeta(String(args.path), file), text: file.text };
      }
      case "write_file": {
        await new Promise((r) => setTimeout(r, 250));
        const path = String(args.path);
        const file = previewFs.get(path);
        if (!args.force && file && args.expected !== previewHash(file.text)) throw new Error("conflict: 文件在对方电脑上已被修改");
        const next = { ...(file ?? {}), text: String(args.text), mtime: Date.now() };
        previewFs.set(path, next);
        return previewMeta(path, next);
      }
      case "edit_op":
        await new Promise((r) => setTimeout(r, 150));
        return previewEdit(args.request);
      case "open_editor_window":
        // 浏览器预览里没有第二个窗口：记下来，测试脚本看；真要看编辑器窗口用 preview.html?window=editor
        (window as any).__previewEditorOpened = [...((window as any).__previewEditorOpened ?? []), args];
        return;
      case "editor_take_requests": {
        const first = !(window as any).__previewEditorBooted;
        (window as any).__previewEditorBooted = true;
        return {
          endpoint_id: "f3a91c2d8e7b4a6f9d0c1b2a3e4f5061",
          device_name: "工作室 Mac mini",
          requests: first ? [{ root: previewRepo }, { path: previewRepo + "/src/main.ts", line: 5, col: 13 }] : [],
        };
      }
      case "editor_connection":
        return 1;
      case "list_ports":
        await new Promise((r) => setTimeout(r, 300));
        return [{ port: 5173, process: "node", pid: 4242 }, { port: 8000, process: "python3", pid: 4300 }, { port: 5432, process: "postgres", pid: 88 }];
      case "forward_port": {
        await new Promise((r) => setTimeout(r, 300));
        // 预览里连接 2 是 Windows 那台，别的都当成 Mac mini
        const endpoint = Number(args.connId) === 2 ? "windows-device-01" : "x";
        const existing = previewForwards.find((f) => f.endpoint_id === endpoint && f.remote_port === args.remotePort);
        if (existing) return existing;
        if (args.remotePort === 9) throw new Error("对方电脑上这个端口没有服务在监听");
        // 本机 5173 假装被占用了，换成 5174
        const local = args.localPort ? Number(args.localPort) : args.remotePort === 5173 ? 5174 : Number(args.remotePort);
        const forward = { id: ++previewForwardSeq, endpoint_id: endpoint, name: endpoint === "x" ? "工作室 Mac mini" : "Windows", remote_port: Number(args.remotePort), local_port: local,
          connections: 0, saved: !!args.keep, problem: null };
        previewForwards.push(forward);
        return forward;
      }
      case "keep_forward": {
        const f = previewForwards.find((f) => f.id === args.id);
        if (!f) throw new Error("这个转发已经停了");
        f.saved = !!args.keep;
        return f;
      }
      case "stop_forward":
        previewForwards.splice(previewForwards.findIndex((f) => f.id === args.id), 1);
        return;
      // 没有反向转发；不处理会落到最后的 null，界面拿它取 length 就崩了
      case "reverse_forwards":
        return [];
      case "port_forwards":
        // s=forward-problem：演示本机端口被占时的提示
        return previewForwards.map((f) => ({ ...f, connections: f.remote_port === 5173 ? 3 : 0,
          problem: s === "forward-problem" && f.remote_port === 8000 ? "本机的 8000 端口被别的程序占着（Address already in use），过几秒再试" : null }));
      case "open_forward":
      case "open_localhost":
        console.log("[preview] 打开浏览器", cmd, JSON.stringify(args));
        (window as any).__previewOpened = [...((window as any).__previewOpened ?? []), { cmd, ...args }];
        return;
      case "lsp_start":
        await new Promise((r) => setTimeout(r, 400));
        return previewLspStart(String(args.language), args.messages);
      case "lsp_send":
        for (const message of args.messages as string[]) previewLsps.get(Number(args.lspId))?.(JSON.parse(message));
        return;
      case "lsp_stop":
        previewLsps.delete(Number(args.lspId));
        return;
      case "change_dir": {
        await new Promise((r) => setTimeout(r, 200));
        const session = terminalSessions.find((x) => x.id === args.sessionId);
        if (!session?.details?.shell_ready) throw new Error("终端不在空闲提示符，请先完成当前输入或退出正在运行的程序");
        session.details.current_path = args.path;
        for (const attachment of attachments.values()) {
          if (attachment.sessionId === session.id) previewWrite(attachment.output, `cd '${args.path}'\r\n` + shellPrompt);
        }
        return null;
      }
      case "end_terminal": {
        await new Promise((r) => setTimeout(r, 500));
        if (s === "collab-clear-error") throw new Error("模拟清除失败：设备连接已断开");
        const index = terminalSessions.findIndex((session) => session.id === args.sessionId);
        if (index >= 0) terminalSessions.splice(index, 1);
        const endpointId = s.startsWith("collab")
          ? Number(args.connId) === 2 ? "windows-device-01" : Number(args.connId) === 0 ? collabDevice : "studio-device-02"
          : "x";
        for (const device of ov.devices) {
          if (device.endpoint_id === endpointId) device.sessions = device.sessions?.filter((session) => session.id !== args.sessionId);
        }
        for (const [id, attachment] of attachments) {
          if (attachment.sessionId === args.sessionId) { attachment.status.onmessage({ type: "exited", code: 0 }); attachments.delete(id); }
        }
        return null;
      }
      case "open_terminal": {
        let session = terminalSessions.find((session) => session.id === args.sessionId) ??
          ov.devices.flatMap((device) => device.sessions).find((session) => session.id === args.sessionId);
        if (!session && args.sessionId) return Promise.reject("会话已结束");
        if (!session) { session = { id: crypto.randomUUID().replaceAll("-", ""), created_at: Math.floor(Date.now() / 1000), attached: true }; terminalSessions.push(session); }
        session.attached = true;
        const termId = ++termSeq;
        if (!statusStartedAt) statusStartedAt = Date.now();
        attachments.set(termId, { sessionId: session.id, status: args.status, output: args.output });
        ((window as any).__outs ??= []).push(args.output);
        // tmux attach 使用外层备用屏幕，即使内层 pane 停在普通 Shell。
        const screen = s.startsWith("approval-") ? `\x1b[?1049h${previewApproval.context.replaceAll("\n", "\r\n")}\r\n\r\n${previewApproval.options.map((option) => `${option.id === 0 ? "❯" : " "} ${option.id + 1}. ${option.label}`).join("\r\n")}\r\nEnter to confirm · Esc to cancel\r\n`
          : s === "launcher-links" ? "\x1b[?1049h" + "\x1b[1;31merror[E0425]\x1b[0m: cannot find value `nope` in this scope\r\n  --> src/server.rs:3:5\r\n   |\r\n改了 src/util.ts，顺手看了 README.md\r\n\r\n  VITE v8.3.5  ready in 260 ms\r\n  ➜  Local:   http://localhost:5173/\r\n\r\n" + shellPrompt
          : s.startsWith("launcher") ? "\x1b[?1049h" + shellPrompt : session.agent?.kind === "opencode"
          ? "\x1b[1;36mOpenCode\x1b[0m\r\n\r\nBuild · 模型由当前供应商配置提供\r\n\r\n这是界面预览；控制按键记录在浏览器控制台。\r\n"
          : sample;
        setTimeout(() => args.output.onmessage(new TextEncoder().encode(screen).buffer), 100);
        // Reproduce disconnected overlays alongside another mounted terminal tab.
        if (s === "disconnected" && termId === 1) {
          setTimeout(() => args.status.onmessage({ type: "closed", reason: "网络中断，连接超时" }), 1500);
        }
        return { term_id: termId, session_id: session.id };
      }
      case "term_close": {
        const attachment = attachments.get(args.termId);
        attachments.delete(args.termId);
        const session = terminalSessions.find((s) => s.id === attachment?.sessionId);
        if (session) session.attached = [...attachments.values()].some((a) => a.sessionId === session.id);
        return null;
      }
      case "plugin:app|version":
        return "0.1.0";
      // s=update：发布页上有新版本；s=update-fail：下载到一半失败
      case "check_update":
        return s === "update" || s === "update-fail" || s === "transfers-update"
          ? { version: "0.1.1", current_version: "0.1.0", notes: "局域网发现更稳定\n修复连接面板偶尔不弹出" }
          : null;
      case "install_update": {
        // 模拟下载 30 MB，大约 12 秒下完，然后进入安装（真软件这时会重启，这里停在安装）
        const total = 30 * 1024 * 1024;
        let index = 0;
        let downloaded = 0;
        const send = (message: unknown) =>
          (window as any).__TAURI_INTERNALS__.runCallback(args.progress.id, { index: index++, message });
        return new Promise((_, reject) => {
          const timer = window.setInterval(() => {
            downloaded = Math.min(total, downloaded + 160 * 1024 * (3 + Math.random() * 4));
            send({ event: "downloading", downloaded, total });
            if (s === "update-fail" && downloaded > total * 0.4) {
              window.clearInterval(timer);
              reject("下载更新失败：网络连接中断，稍后再试");
            } else if (downloaded >= total) {
              window.clearInterval(timer);
              send({ event: "installing" });
            }
          }, 250);
        });
      }
      case "set_password_fixed":
        ov.password_fixed = !!args.fixed;
        return null;
      case "refresh_password":
        ov.password = ov.password === "ankab7" ? "h9km2p" : "ankab7";
        return ov.password;
      case "forget_recent":
        ov.recent = ov.recent.filter((device) => device.code !== args.code);
        return null;
      case "set_device_remark":
        ov.remarks[args.endpointId] ??= { device: "", sessions: {} };
        ov.remarks[args.endpointId].device = String(args.remark ?? "").trim();
        if (!ov.remarks[args.endpointId].device && !Object.keys(ov.remarks[args.endpointId].sessions).length)
          delete ov.remarks[args.endpointId];
        return ov.remarks[args.endpointId]?.device ?? "";
      case "set_session_remark": {
        ov.remarks[args.endpointId] ??= { device: "", sessions: {} };
        const remark = String(args.remark ?? "").trim();
        if (remark) ov.remarks[args.endpointId].sessions[args.sessionId] = remark;
        else delete ov.remarks[args.endpointId].sessions[args.sessionId];
        if (!ov.remarks[args.endpointId].device && !Object.keys(ov.remarks[args.endpointId].sessions).length)
          delete ov.remarks[args.endpointId];
        return remark;
      }
      case "refresh_devices":
        return null;
      case "remove_paired":
        ov.paired = ov.paired.filter((device) => device.endpoint_id !== args.endpointId);
        return null;
      case "remove_trusted":
        ov.trusted = ov.trusted.filter((device) => device.endpoint_id !== args.endpointId);
        return null;
      case "kick":
        ov.sessions = ov.sessions.filter((session) => session.session !== args.session);
        return true;
      case "connection_stats": {
        // 计数从“连上”开始累计，每次多一点；s=relay 走中继、偶尔丢包
        fakeTraffic.sent += 900 + Math.random() * 3000;
        fakeTraffic.recv += 4000 + Math.random() * 40000;
        fakeTraffic.packets += 30;
        if (s === "relay" && Math.random() < 0.3) fakeTraffic.lost += 1;
        const relay = s === "relay";
        return {
          path: { kind: relay ? "relay" : "ipv6", rtt_ms: relay ? 180 : 12, remote: relay ? "https://relay.example.com./" : "[240e::1]:7788" },
          local: relay ? null : "240e:abc::5",
          public_v4: "203.0.113.25",
          sent_bytes: Math.round(fakeTraffic.sent),
          recv_bytes: Math.round(fakeTraffic.recv),
          sent_packets: fakeTraffic.packets,
          lost_packets: fakeTraffic.lost,
        };
      }
      case "path_info":
        if (s === "latency") return { kind: "ipv6", rtt_ms: ++pathSamples === 1 ? 20 : 35, remote: "[240e::1]:7788" };
        return { kind: s === "relay" ? "relay" : "ipv6", rtt_ms: s === "relay" ? 180 : 12, remote: "[240e::1]:7788" };
      case "get_settings":
        return { ...previewSettings };
      // 远程画面：预览里只看设置页和按钮，不真的抓屏
      case "screen_settings":
      case "screen_request_permission":
        return { ...previewScreen };
      case "screen_open_permission_settings":
      case "screen_guide_done":
        return null;
      case "set_screen_settings":
        previewScreen.enabled = (args as { enabled: boolean }).enabled;
        previewScreen.view_only = (args as { viewOnly: boolean }).viewOnly;
        return { ...previewScreen };
      case "set_screen_clip_settings":
        previewScreen.clip_hdrop_enabled = (args as { enabled: boolean }).enabled;
        previewScreen.clip_hdrop_max_mb = (args as { maxMb: number }).maxMb;
        return { ...previewScreen };
      case "set_screen_disconnect_lock":
        previewScreen.disconnect_lock_enabled = (args as { enabled: boolean }).enabled;
        previewScreen.disconnect_lock_delay_secs = (args as { delaySecs: number }).delaySecs;
        return { ...previewScreen };
      case "screen_set_tabbed_mode":
        previewScreen.single_window_tabs = (args as { enabled: boolean }).enabled;
        return { ...previewScreen };
      case "win_service_status":
      case "win_service_install":
      case "win_service_uninstall":
      case "win_service_start":
      case "win_service_stop":
        return {
          supported: false,
          installed: false,
          running: false,
          auto_start: false,
          helper_connected: false,
          standby_active: false,
          elevated: false,
          bundled_available: false,
          can_install: false,
          data_dir: null,
          note: null,
        };
      case "win_vdd_status":
      case "win_vdd_install":
      case "win_vdd_set_enabled":
        return {
          supported: false,
          state: "not_installed",
          driver_name: null,
          pipe_connected: false,
          config_path: null,
          virtual_display_ids: [],
          release_url: "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/latest",
          arch: "x86_64",
          note: null,
        };
      case "win_mic_status":
      case "win_mic_select":
        return {
          supported: false,
          driver_ready: false,
          selected_device: null,
          active_device: null,
          devices: [],
          install_hint: null,
        };
      case "screen_set_mic":
      case "screen_push_mic_pcm":
        return null;
      case "screen_reconnect":
        return {
          conn_id: 1,
          code: null,
          info: { endpoint_id: String((args as { endpointId: string }).endpointId ?? ""), name: "客厅的 Windows", platform: "windows", ip: "192.168.1.20" },
          path: { kind: "ipv6", rtt_ms: 12, remote: "[240e::1]:7788" },
          mutual: false,
        };
      case "connect_ticket":
        return "p2pcli://connect?id=459a2c0a8c093ad76c1b00d7ecfd6dce576f219cdc3c2907cdfc49b3b9ac9ca9&hints=[240e::1]:7788&v=1";
      case "pick_local_dir":
        return "/Users/me/Downloads/Picked";
      case "pull_files":
        return "preview-pull-1";
      case "put_files":
        return "preview-put-1";
      case "screen_drop_files":
        return {
          transfer_id: "preview-drop-1",
          conn_id: args.connId ?? 1,
          mode: args.mode === "focus" ? "focus" : "inbox",
          target: args.mode === "focus" ? "C:\\Users\\Demo\\Desktop" : "",
          source: args.mode === "focus" ? "desktop" : null,
          clipboard_will_set: args.mode === "focus",
        };
      // 首页设备卡片的壁纸小图：画一张假的
      case "device_wallpaper": {
        if (args.endpointId !== "x") return new ArrayBuffer(0);
        const c = document.createElement("canvas");
        c.width = 640; c.height = 400;
        const g = c.getContext("2d")!;
        const bg = g.createLinearGradient(0, 0, 640, 400);
        bg.addColorStop(0, "#1e1b4b"); bg.addColorStop(0.55, "#9333ea"); bg.addColorStop(1, "#f97316");
        g.fillStyle = bg; g.fillRect(0, 0, 640, 400);
        g.fillStyle = "rgba(15, 23, 42, 0.55)";
        g.beginPath(); g.moveTo(0, 400); g.lineTo(0, 280); g.lineTo(140, 200); g.lineTo(260, 270); g.lineTo(380, 170); g.lineTo(520, 260); g.lineTo(640, 210); g.lineTo(640, 400); g.fill();
        g.fillStyle = "rgba(255, 237, 213, 0.9)"; g.beginPath(); g.arc(470, 120, 38, 0, Math.PI * 2); g.fill();
        return new Promise<ArrayBuffer>((resolve) => c.toBlob((b) => void b!.arrayBuffer().then(resolve), "image/jpeg", 0.85));
      }
      case "remote_supports_screen":
        return true;
      // 画面窗口（preview.html?window=screen）：只看工具栏和全屏的样子，不真的出画面
      case "screen_window_info":
        return { endpoint_id: "f9bb5fbc3f0a1b2c3d4e5f60718293a4", device_name: "客厅的 Windows", platform: "windows", display: null, display_name: null, window_label: "screen-hub", is_hub: true, single_window_tabs: previewScreen.single_window_tabs };
      case "screen_get_window_tabs":
        return (window as any).__previewScreenState ?? ((window as any).__previewScreenState = {
          window_label: "screen-hub",
          is_hub: true,
          tabs: [{ endpoint_id: "f9bb5fbc3f0a1b2c3d4e5f60718293a4", name: "客厅的 Windows", platform: "windows" }],
          active_endpoint_id: "f9bb5fbc3f0a1b2c3d4e5f60718293a4",
          pip: false,
          pip_opacity: 0.92,
          native_opacity_supported: true,
        });
      case "screen_set_active_tab": {
        const st = (window as any).__previewScreenState;
        if (st) st.active_endpoint_id = args.endpointId;
        return st;
      }
      case "screen_reorder_tabs": {
        const st = (window as any).__previewScreenState;
        if (st) {
          const order: string[] = args.orderedEndpointIds ?? [];
          st.tabs = order.map((id: string) => st.tabs.find((t: any) => t.endpoint_id === id)).filter(Boolean);
        }
        return st;
      }
      case "screen_close_tab": {
        const st = (window as any).__previewScreenState;
        if (!st) return null;
        st.tabs = st.tabs.filter((t: any) => t.endpoint_id !== args.endpointId);
        if (st.tabs.length === 0) return null;
        if (st.active_endpoint_id === args.endpointId) st.active_endpoint_id = st.tabs[0].endpoint_id;
        return st;
      }
      case "screen_detach_tab":
      case "screen_merge_to_hub":
        return null;
      case "screen_set_pip": {
        const st = (window as any).__previewScreenState;
        if (st) {
          st.pip = Boolean(args.enabled);
          if (typeof args.opacity === "number") st.pip_opacity = args.opacity;
        }
        return st;
      }
      case "screen_set_pip_opacity": {
        const st = (window as any).__previewScreenState;
        if (st) st.pip_opacity = args.opacity;
        return st;
      }
      case "clip_sync_list":
        return [...((window as any).__previewClipSyncs ??= [])];
      case "clip_sync_start": {
        const list: string[] = ((window as any).__previewClipSyncs ??= []);
        if (!list.includes(args.endpointId)) list.push(args.endpointId);
        return [...list];
      }
      case "clip_sync_stop": {
        const list: string[] = ((window as any).__previewClipSyncs ??= []);
        const next = list.filter((id) => id !== args.endpointId);
        (window as any).__previewClipSyncs = next;
        return [...next];
      }
      case "detect_system_proxy":
        return { url: previewSettings.detected_system_proxy ?? null, source: previewSettings.detected_system_proxy_source ?? "none" };
      case "set_autostart":
        previewSettings.autostart_enabled = Boolean(args.enabled);
        previewSettings.autostart_silent = Boolean(args.silent);
        previewSettings.autostart_registered = Boolean(args.enabled);
        return { ...previewSettings };
      case "screen_set_fullscreen":
        return (args as { on: boolean }).on;
      case "screen_set_key_grab":
        return { active: false, supported: false, degraded_reason: "preview_mode" };
      case "screen_local_lock_keys":
        return { caps: false, num: true, scroll: false };
      case "system_permissions":
      case "request_system_permission":
        return previewPermissions;
      case "open_system_settings":
        return null;
      case "save_settings":
        previewSettings.server = args.server?.trim() || null;
        previewSettings.device_name = args.deviceName?.trim() || null;
        previewSettings.relay = args.relay?.trim() || null;
        if (args.relayPool) previewSettings.relay_pool = args.relayPool;
        previewSettings.proxy = args.proxy?.trim() || null;
        if (args.proxyMode) previewSettings.proxy_mode = args.proxyMode;
        previewSettings.effective_proxy = previewSettings.proxy_mode === "off"
          ? null
          : previewSettings.proxy_mode === "system"
            ? previewSettings.detected_system_proxy ?? null
            : previewSettings.proxy;
        previewSettings.lan_visible = args.lanVisible ?? true;
        previewSettings.dual_rendezvous = args.dualRendezvous ?? previewSettings.dual_rendezvous;
        previewSettings.agent_commands = args.agentCommands ?? {};
        ov.name = previewSettings.device_name ?? "我的 MacBook Pro";
        return null;
      case "relay_auto_adopt":
      case "set_relay_auto_adopt":
        return (args as { enabled?: boolean })?.enabled ?? true;
      case "friend_relay_recheck":
        return null;
      case "friend_relay_share_link":
        return { link: "p2pcli://relay?url=https%3A%2F%2F203.0.113.7%3A18443&token=frt1.preview&name=%E5%A5%BD%E5%8F%8B%E5%85%B1%E4%BA%AB%E4%B8%AD%E7%BB%A7&screen=1", expires_at: Math.floor(Date.now() / 1000) + 7 * 86400, verified: true };
      case "relay_probe_pool": {
        const pool = args.pool ?? previewSettings.relay_pool;
        const custom = (pool.entries ?? []).map((e: any, i: number) => ({
          id: e.id, name: e.name, url: e.url, official: false, enabled: e.enabled, allow_screen: e.allow_screen,
          online: true, rtt_ms: 18 + i * 7, home: i === 0, auth_ok: true, error: null,
        }));
        const official = pool.include_official ? previewOfficialRelays.map((u, i) => ({
          id: u, name: u.replace(/^https:\/\//, "").replace(/\.$/, ""), url: u, official: true, enabled: true, allow_screen: false,
          online: true, rtt_ms: 95 + i * 35, home: custom.length === 0 && i === 0, auth_ok: null, error: null,
        })) : [];
        return [...custom, ...official];
      }
      case "relay_parse_link": {
        const parsed = (await import("./lib/pairLink")).parseRelayLink(String(args.text ?? ""));
        if (!parsed) throw "中继分享口令格式不对";
        return { id: parsed.url, name: parsed.name || parsed.url, url: parsed.url, token: parsed.token ?? null, tls_fingerprint: parsed.tls_fingerprint ?? null, enabled: true, allow_screen: parsed.allow_screen ?? true, max_screen_mbps: parsed.max_screen_mbps ?? null, quic_port: parsed.quic_port ?? null };
      }
      case "relay_build_link":
        return (await import("./lib/pairLink")).buildRelayLink(args.entry);
      case "relay_pick_qr_image":
      case "relay_decode_qr_bytes":
        return "p2pcli://relay?url=https%3A%2F%2F1.2.3.4%3A8443&token=rly_demo&screen=1&name=%E9%A2%84%E8%A7%88%E8%8A%82%E7%82%B9";
      case "relay_ssh_deploy":
        return { share_link: "p2pcli://relay?url=https%3A%2F%2F1.2.3.4%3A8443&token=rly_demo&screen=1", entry: null, log: "预览模式：未连接真实 SSH 服务器" };
      case "restart":
        return null;
      case "transfers":
        return transfers.map((t) => ({ ...t }));
      case "pick_paths":
        return args.folders
          ? s === "external-sync"
            ? ["~/Library/CloudStorage/GoogleDrive-demo@gmail.com/My Drive/p2pcli-vault"]
            : ["/Users/me/Projects/demo"]
          : ["/Users/me/Desktop/截图 1.png", "/Users/me/Desktop/notes.md"];
      case "send_files":
        return fakeSend(args.target, args.paths);
      case "respond_files":
        return null;
      case "cli_status":
        return s === "cli-missing"
          ? { path: "/Users/me/.local/bin/p2pcli", installed: false, on_path: false, bundled: true }
          : { path: "/Users/me/.local/bin/p2pcli", installed: true, on_path: true, bundled: true };
      case "install_cli":
        return { path: "/Users/me/.local/bin/p2pcli", installed: true, on_path: true, bundled: true };
      case "term_input":
        ((window as any).__inputs ??= []).push(args.data);
        if (s.startsWith("opencode")) console.info("OpenCode preview input", JSON.stringify(args.data));
        fakeAgentInput(args.termId, args.data);
        fakeLauncherInput(args.termId, args.data);
        return null;
      case "selftest_config":
        return null;
      // 手机扫码：s=scan 一直扫不到（看扫描动画），s=scan-ok 两秒后扫到电脑的二维码，
      // s=scan-wrong 先扫到一个别的二维码，s=scan-denied 没给相机权限
      case "plugin:barcode-scanner|check_permissions":
      case "plugin:barcode-scanner|request_permissions":
        return { camera: s === "scan-denied" ? "denied" : "granted" };
      case "plugin:barcode-scanner|scan":
        return new Promise((resolve, reject) => {
          previewScanCancel = () => reject("cancelled");
          previewScanCount += 1;
          if (s === "scan-ok" || (s === "scan-wrong" && previewScanCount > 1))
            setTimeout(() => resolve({ content: "p2pcli://pair?code=123456789&pw=ankab7&id=x&name=工作室 Mac mini", format: "QR_CODE" }), 2000);
          else if (s === "scan-wrong") setTimeout(() => resolve({ content: "https://example.com/", format: "QR_CODE" }), 1200);
        });
      case "plugin:barcode-scanner|cancel":
        previewScanCancel?.();
        previewScanCancel = null;
        return null;
      case "plugin:barcode-scanner|vibrate":
        return null;
      case "get_network_boost":
        return {
          bind_physical_nic: Boolean((window as any).__previewBindPhysicalNic),
          trust_overlay_nics: Boolean((window as any).__previewTrustOverlayNics),
        };
      case "set_network_boost":
        (window as any).__previewBindPhysicalNic = Boolean(args?.bindPhysicalNic);
        (window as any).__previewTrustOverlayNics = Boolean(args?.trustOverlayNics);
        return {
          bind_physical_nic: Boolean(args?.bindPhysicalNic),
          trust_overlay_nics: Boolean(args?.trustOverlayNics),
        };
      case "repair_os_ipv6":
        return {
          ok: true,
          needs_reboot: false,
          applied_steps: ["预览模式：已模拟开启系统 IPv6 自动获取（Automatic）"],
          message: "已完成系统 IPv6 修复，正在重新检测",
          manual_command: null,
        };
      case "open_router_admin":
        return null;
      case "diagnose":
        if (s === "error") return Promise.reject("网络检测暂时不可用，请稍后重试。");
        return new Promise((r) =>
          setTimeout(
            () =>
              r({
                rating: "差",
                summary: "当前处于代理 TUN 模式或路由器未开 IPv6：已为你标出优先排查项",
                ipv6_addrs: [],
                ipv6_outbound: null,
                ipv6_lan: [],
                ipv4_public: "203.0.113.25",
                nat: "symmetric",
                nat_source: "relay",
                stun_error: "国内 IPv6 STUN 暂未探测到公网出口",
                port_allocation: { kind: "random" },
                port_samples: [51204, 58911, 53472],
                filtering: "address_port",
                relay: "https://relay.example.com/",
                relay_connected: true,
                relay_latency_ms: 38,
                server: { state: "online" },
                notes: [
                  "检测到活跃代理虚拟网卡 utun4（Clash / Mihomo），Fake-IP 198.18.0.0/16 正在接管解析",
                  "IPv4 是随机端口对称 NAT（经中继测得），已开启受控生日悖论多埠打洞补偿",
                  "中继已连上：https://relay.example.com/，延迟 38 毫秒",
                ],
                os_ipv6: {
                  os: "macos",
                  state: "ok",
                  can_auto_fix: false,
                  issues: [],
                  detail: "macOS 网络服务「Wi-Fi」IPv6 已设置为自动（Automatic）",
                },
                router: {
                  gateway_ipv4: "192.168.31.1",
                  gateway_ipv6: null,
                  gateway_mac: "28:6C:07:11:22:33",
                  admin_url: "http://192.168.31.1",
                  brand_id: "xiaomi",
                  brand_name: "小米 / 红米路由器",
                  detection_source: "mac_oui",
                  is_virtual_gateway: false,
                },
                tun_conflict: {
                  kind: "fake_ip_swallowing_ipv6",
                  suspected_software: "Clash / Mihomo / Surge",
                  tun_interfaces: ["utun4 (Meta)"],
                  has_fake_ip: true,
                  default_route_is_tun: true,
                  recommended_bind_iface: "en0",
                  recommended_bind_ipv4: "192.168.31.88",
                  recommended_bind_ipv6: null,
                  clash_bypass_rules:
                    "dns:\n  fake-ip-filter:\n    - '+.p2pcli.aiqji.cn'\nrules:\n  - PROCESS-NAME,p2pcli,DIRECT",
                  reason: "代理 TUN（utun4）与 Fake-IP 正在接管系统流量与 DNS，可能吞掉本机 IPv6 探测。",
                },
                interfaces: [
                  {
                    name: "Wi-Fi",
                    system_name: "en0",
                    kind: "Wi-Fi 无线网卡",
                    is_default: true,
                    is_up: true,
                    is_tun: false,
                    overlay_kind: null,
                    mac: "AA:BB:CC:11:22:33",
                    ipv4: ["192.168.31.88/24"],
                    ipv6_global: [],
                    ipv6_ula: [],
                    ipv6_link_local: ["fe80::1234/64"],
                    ipv6_temp_count: 0,
                    ipv6_deprecated_count: 0,
                    dns_servers: ["192.168.31.1"],
                    gateway_v4: "192.168.31.1",
                    gateway_v6: null,
                  },
                ],
                portmap: {
                  upnp_available: false,
                  nat_pmp_available: false,
                  pcp_v4_available: false,
                  pcp_v6_supported: false,
                  mapped_v4: null,
                  mapped_v6: null,
                  pcp_v6_lifetime_secs: null,
                  status: "unavailable",
                  detail: "未探测到可用的 UPnP / NAT-PMP / PCP 网关映射",
                },
                stun_probes: [
                  {
                    server: "stun.miwifi.com:3478",
                    family: "ipv4",
                    mapped: "203.0.113.25:51204",
                    latency_ms: 19,
                    error: null,
                  },
                  {
                    server: "stun.miwifi.com:3478 (IPv6)",
                    family: "ipv6",
                    mapped: null,
                    latency_ms: null,
                    error: "无公网 IPv6 地址可用",
                  },
                ],
                ipv6_nat_varies: null,
                birthday_punch_active: true,
                bind_physical_nic: Boolean((window as any).__previewBindPhysicalNic),
                bound_physical_ip: (window as any).__previewBindPhysicalNic ? "192.168.31.88" : null,
                trust_overlay_nics: Boolean((window as any).__previewTrustOverlayNics),
                route_summary: ["默认物理网关: Wi-Fi (192.168.31.1)", "活跃代理 TUN: utun4"],
                checkup: {
                  health: "yellow",
                  verdict_code: "tun_proxy_conflict",
                  headline: "检测到代理 TUN（Fake-IP）可能正在挡住直连和 IPv6",
                  explanation:
                    "你的 Clash / Mihomo / Surge（utun4）开启了 Fake-IP 或 TUN 接管。开启「直连流量绑定物理网卡绕过代理」或添加分流直连规则后，通常就能恢复原生直连与 IPv6。",
                  primary_action: "bypass_tun",
                  layers: [
                    {
                      id: "os",
                      status: "ok",
                      summary: "本机系统 IPv6 已开启",
                      detail: "macOS Wi-Fi IPv6 模式为 Automatic",
                    },
                    {
                      id: "proxy_tun",
                      status: "warn",
                      summary: "代理 TUN（Clash/Mihomo）接管中",
                      detail: "Fake-IP 198.18.0.1 活跃，建议绑定物理网卡绕过代理",
                    },
                    {
                      id: "router",
                      status: "warn",
                      summary: "小米 / 红米路由器未下发公网 IPv6",
                      detail: "网关 192.168.31.1 暂无 IPv6 前缀",
                    },
                    {
                      id: "ipv6_stun",
                      status: "warn",
                      summary: "暂无可用公网 IPv6",
                      detail: "本机与路由器均未获得公网 IPv6",
                    },
                    {
                      id: "nat_relay",
                      status: "ok",
                      summary: "中继已连接（38 ms），随机端口已开生日悖论打洞",
                      detail: "IPv4 随机对称 NAT + 38ms 中继兜底",
                    },
                  ],
                },
              }),
            800,
          ),
        );
      case "friend_relay_status":
      case "friend_relay_reset_quota":
        if (s.startsWith("relay-")) return previewRelayShare();
        return {
          running: false,
          paused_reason: null,
          quota_tripped_reason: null,
          listen_https_addr: null,
          listen_quic_addr: null,
          primary_url: null,
          reachable_urls: [],
          tls_fingerprint: null,
          effective_per_client_mbps: 20,
          pinhole: {
            ipv6_pcp_tcp: null,
            ipv6_pcp_udp: null,
            ipv4_mapped_tcp: null,
            ipv4_mapped_udp: null,
            upnp_available: false,
            nat_pmp_available: false,
            pcp_v4_available: false,
            pcp_v6_supported: false,
            detail: "预览模式：未开启好友中继",
          },
          config: {
            enabled: false,
            display_name: null,
            https_port: 9443,
            quic_port: 9444,
            public_host: null,
            per_client_mbps: 20,
            total_mbps: 40,
            daily_quota_mb: 5 * 1024,
            monthly_quota_mb: 100 * 1024,
            max_concurrent_friends: 4,
            allow_screen: true,
            max_screen_mbps: 18,
            require_ac_power: false,
            idle_only: false,
            idle_start_hour: 23,
            idle_end_hour: 8,
            auto_portmap: true,
          },
          usage: {
            day_key: "2026-12-02",
            month_key: "2026-12",
            day_bytes: 0,
            daily_limit_bytes: 5 * 1024 ** 3,
            month_bytes: 0,
            monthly_limit_bytes: 100 * 1024 ** 3,
            total_bytes: 0,
          },
          active_peers: [],
          tokens: [],
          blocked_peers: [],
          hop_sessions: [],
        };
      case "friend_relay_set_enabled":
      case "friend_relay_update_config":
        return {
          running: !!(args as { enabled?: boolean })?.enabled,
          reachable_urls: [],
          effective_per_client_mbps: 20,
          pinhole: { upnp_available: false, nat_pmp_available: false, pcp_v4_available: false, pcp_v6_supported: false, detail: "" },
          config: {
            enabled: !!(args as { enabled?: boolean })?.enabled,
            https_port: 9443,
            per_client_mbps: 20,
            total_mbps: 40,
            daily_quota_mb: 5120,
            monthly_quota_mb: 102400,
            max_concurrent_friends: 4,
            allow_screen: true,
            max_screen_mbps: 18,
            require_ac_power: false,
            idle_only: false,
            idle_start_hour: 23,
            idle_end_hour: 8,
            auto_portmap: true,
          },
          usage: { day_key: "2026-12-02", month_key: "2026-12", day_bytes: 0, daily_limit_bytes: 5 * 1024 ** 3, month_bytes: 0, monthly_limit_bytes: 100 * 1024 ** 3, total_bytes: 0 },
          active_peers: [],
          tokens: [],
          blocked_peers: [],
          hop_sessions: [],
        };
      case "friend_relay_create_token":
        return {
          record: { id: "tok_preview", label: "预览", created_at: 0, expires_at: 86400, token: "frt1.preview" },
          share_link: null,
          offer: null,
        };
      case "friend_relay_revoke_token":
      case "friend_relay_kick_peer":
      case "friend_relay_unblock_peer":
      case "friend_hop_stop_session":
        return true;
      case "friend_relay_lend_to_peer":
        return {
          accepted: true,
          message: null,
          offer: { url: "https://127.0.0.1:9443", name: "预览好友中继", token: "frt1.preview", allow_screen: true },
        };
      case "modules_list":
        return previewModulesState.map((m) => ({ ...m }));
      case "modules_get":
        return previewModulesState.find((m) => m.id === (args as { id: ModuleId }).id) ?? previewModulesState[0];
      case "modules_set_enabled": {
        const { id, enabled, riskAcknowledged } = args as { id: ModuleId; enabled: boolean; riskAcknowledged?: boolean | null };
        const mod = previewModulesState.find((m) => m.id === id);
        if (mod) {
          mod.enabled = enabled;
          if (riskAcknowledged != null) mod.risk_acknowledged = riskAcknowledged;
          mod.state = enabled ? "running" : "stopped";
          mod.updated_at = Math.floor(Date.now() / 1000);
        }
        emit("modules-changed", {});
        return mod ? { ...mod } : previewModulesState[0];
      }
      case "modules_purge_data": {
        const { id } = args as { id: ModuleId };
        const mod = previewModulesState.find((m) => m.id === id);
        if (mod) {
          mod.enabled = false;
          mod.risk_acknowledged = false;
          mod.state = "stopped";
          mod.data_exists = false;
          mod.data_bytes = 0;
        }
        emit("modules-changed", {});
        return mod ? { ...mod } : previewModulesState[0];
      }
      case "agent_quota_overview":
        return buildPreviewQuotaOverview();
      case "agent_quota_set_provider_enabled": {
        const { provider, enabled } = args as { provider: string; enabled: boolean };
        previewQuotaConfig = {
          ...previewQuotaConfig,
          tier1_providers: { ...previewQuotaConfig.tier1_providers, [provider]: { enabled } },
        };
        return previewQuotaConfig;
      }
      case "agent_quota_set_auto_refresh": {
        const { enabled, intervalSecs } = args as { enabled: boolean; intervalSecs?: number | null };
        previewQuotaConfig = {
          ...previewQuotaConfig,
          auto_refresh_enabled: enabled,
          auto_refresh_interval_secs: Math.max(900, intervalSecs ?? previewQuotaConfig.auto_refresh_interval_secs),
        };
        return previewQuotaConfig;
      }
      case "agent_quota_reset_breaker":
        previewBreakerTripped = false;
        return previewQuotaConfig;
      case "agent_quota_claude_guide":
        return {
          settings_path: "~/.claude/settings.json",
          output_path: "~/.claude/.statusline-ratelimits.json",
          summary:
            "在 Claude Code 的 statusLine 脚本中将传给状态栏的 rate_limits 与当前时间戳写入本地只读快照文件；使用一键配置时会自动备份并串联保留您原有的 statusLine 命令（零覆盖、零网络请求、不接触登录凭据）。",
          settings_snippet:
            '{\n  "statusLine": {\n    "type": "command",\n    "command": "python3 -c \'import json,os,sys,time; d=json.load(sys.stdin); rl=d.get(\\"rate_limits\\"); rl and open(os.path.expanduser(\\"~/.claude/.statusline-ratelimits.json\\"),\\"w\\").write(json.dumps({\\"rate_limits\\":rl,\\"at\\":int(time.time())}))\'"\n  }\n}',
          unix_command: "p2pcli quota setup claude",
          windows_command: "p2pcli quota setup claude",
          collected_example_ts: Math.floor(Date.now() / 1000),
        };
      case "agent_quota_install_claude_statusline":
        return {
          settings_path: "~/.claude/settings.json",
          script_path: "~/.claude/p2pcli-statusline.sh",
          output_path: "~/.claude/.statusline-ratelimits.json",
          chained_existing: true,
          already_configured: false,
        };
      case "agent_quota_remote_control": {
        const { target, action } = args as {
          target: string;
          action: RemoteQuotaControlAction;
        };
        if (target.startsWith("yanchong") && action.op === "enable_module") {
          previewRemoteEnabledYanchongwen = true;
        } else if (target.startsWith("yanchong") && action.op === "set_tier1_provider") {
          previewRemoteTier1Yanchongwen = action.enabled;
        }
        const ovNow = buildPreviewQuotaOverview();
        const result: RemoteQuotaControlResult = {
          ok: true,
          module_enabled: true,
          config: previewQuotaConfig,
          snapshots: ovNow.snapshots.filter((sn) => sn.endpoint_id === target),
          refresh_outcome: { attempted: action.op === "refresh_manual", skipped_reasons: [] },
          error: null,
          claude_install:
            action.op === "install_claude_statusline"
              ? {
                  settings_path: "~/.claude/settings.json",
                  script_path: "~/.claude/p2pcli-statusline.sh",
                  output_path: "~/.claude/.statusline-ratelimits.json",
                  chained_existing: false,
                  already_configured: false,
                }
              : null,
        };
        return result;
      }
      case "version_sync_remote_update":
      case "version_sync_notify": {
        const target = (args as { target?: string })?.target ?? "peer";
        return {
          results: [
            {
              endpoint_id: target,
              name: target,
              outcome: "update_started",
              peer_version: "0.1.39",
              peer_channel: "canary",
              detail: "已启动从官方签名通道自动更新",
            },
          ],
          status: {
            local_version: "0.1.41",
            local_channel: "canary",
            local_mode: "gui",
            portable: false,
            release_page_url: "https://github.com/ILoveBingLu/P2PCLI/releases/tag/canary",
            receive_policy: "auto_apply",
            auto_notify_peers: false,
            last_announced_version: null,
            pending_notice: null,
            queued_fleet_notice: null,
            dismissed_versions: [],
          },
        };
      }
      case "respond_relay_offer":
      case "respond_hop_request":
      case "friend_hop_register_standby":
        return null;
      case "external_sync_rpc": {
        const now = Math.floor(Date.now() / 1000);
        const configured = previewSyncConfigured;
        const req = (args as {
          request?: {
            op?: string;
            enabled?: boolean;
            role?: "anchor" | "peer" | "off";
            anchor_endpoint_id?: string | null;
            config?: any;
            allow_encrypted_cache?: boolean;
          };
        })?.request;
        if (req?.op === "set_auto_allow_enrolled" && typeof req.enabled === "boolean") {
          previewSyncAutoAllow = req.enabled;
        } else if (req?.op === "set_role" && req.role) {
          previewSyncRole = req.role;
          previewSyncAnchor = req.anchor_endpoint_id ?? null;
        } else if (req?.op === "configure_backend" && req.config) {
          previewSyncBackend = req.config;
          previewSyncAllowCache = Boolean(req.allow_encrypted_cache);
        } else if (req?.op === "clear_backend") {
          previewSyncBackend = null;
        }
        const previewStatus = {
          module_enabled: true,
          role: previewSyncRole,
          vault_initialized: configured,
          vault_unlocked: configured,
          two_fa_enrolled: configured,
          two_fa_pending: false,
          totp_enabled: configured,
          vault_id: configured ? "vlt-2a91f4c8" : null,
          local_endpoint_id: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
          local_fingerprint: "ABCD:1234:EF56",
          revocation_epoch: configured ? 1 : 0,
          local_seq: configured ? 18 : 0,
          known_event_count: configured ? 24 : 0,
          enrolled_count: configured ? 2 : 0,
          revoked_count: 0,
          auto_allow_enrolled_peers: previewSyncAutoAllow,
          allow_encrypted_cache: previewSyncAllowCache,
          secret_store_kind: "macos_keychain",
          backend: previewSyncBackend,
          backend_has_secrets: Boolean(previewSyncBackend),
          anchor_endpoint_id: previewSyncAnchor,
          allowed_peers_count: configured ? 2 : 0,
          pending_sas_count: 0,
          last_sync_at: configured ? now - 120 : null,
          last_error: null,
        };
        const previewPeers = configured
          ? [
              {
                endpoint_id: "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90",
                name: "M2Canary",
                platform: "macos",
                trusted: true,
                paired: true,
                online: true,
                allowed_for_p2p: true,
                enrolled: true,
                revoked: false,
                fingerprint: "8F10:C3A2:449B",
                app_version: "0.1.41-canary.23.hanshou101",
                app_channel: "canary",
                version_status: "up_to_date",
              },
              {
                endpoint_id: "f9bb5fbc3f0a1b2c3d4e5f60718293a4f9bb5fbc3f0a1b2c3d4e5f60718293a4",
                name: "LAPTOP-CSGODF0K",
                platform: "windows",
                trusted: true,
                paired: true,
                online: true,
                allowed_for_p2p: true,
                enrolled: true,
                revoked: false,
                fingerprint: "2B7E:91D0:AA41",
                app_version: "0.1.41-canary.22.hanshou101",
                app_channel: "canary",
                version_status: "behind",
              },
            ]
          : [];
        const previewCerts = configured
          ? [
              {
                cert_id: "cert-01",
                vault_id: "vlt-2a91f4c8",
                subject_endpoint_id: "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90",
                subject_name: "M2Canary",
                subject_fingerprint: "8F10:C3A2:449B",
                issuer_endpoint_id: previewStatus.local_endpoint_id,
                issued_at: now - 7200,
                expires_at: null,
                method: "totp",
              },
              {
                cert_id: "cert-02",
                vault_id: "vlt-2a91f4c8",
                subject_endpoint_id: "f9bb5fbc3f0a1b2c3d4e5f60718293a4f9bb5fbc3f0a1b2c3d4e5f60718293a4",
                subject_name: "LAPTOP-CSGODF0K",
                subject_fingerprint: "2B7E:91D0:AA41",
                issuer_endpoint_id: previewStatus.local_endpoint_id,
                issued_at: now - 3600,
                expires_at: null,
                method: "p2p_sas",
              },
            ]
          : [];
        const opRes =
          req?.op === "peers_list"
            ? { res: "peers", peers: previewPeers }
            : req?.op === "list_details"
              ? {
                  res: "details",
                  status: previewStatus,
                  enrolled_certs: previewCerts,
                  revocations: [],
                  pending_sas: [],
                }
              : req?.op === "configure_backend"
                ? {
                    res: "backend_configured",
                    status: previewStatus,
                    secret_store_kind: previewStatus.secret_store_kind,
                    warning: null,
                  }
                : { res: "status", status: previewStatus };
        return opRes;
      }
      case "version_sync_status":
        return {
          local_version: "0.1.41",
          local_channel: "stable",
          local_mode: "gui",
          portable: false,
          release_page_url: "https://github.com/ILoveBingLu/P2PCLI/releases/latest",
          receive_policy: previewVersionPolicy,
          auto_notify_peers: previewVersionAutoNotify,
          last_announced_version: null,
          pending_notice: null,
          queued_fleet_notice: null,
          dismissed_versions: [],
        };
      case "version_sync_fleet":
        return {
          local: {
            version: "0.1.41",
            channel: "stable",
            platform: "macos",
            arch: "aarch64",
            mode: "gui",
            portable: false,
            proto_version: 2,
            update_policy: previewVersionPolicy,
            sync_role: previewSyncRole,
          },
          peers: [],
        };
      case "version_sync_notify":
        return {
          results: [],
          status: {
            local_version: "0.1.41",
            local_channel: "stable",
            local_mode: "gui",
            portable: false,
            release_page_url: "https://github.com/ILoveBingLu/P2PCLI/releases/latest",
            receive_policy: previewVersionPolicy,
            auto_notify_peers: previewVersionAutoNotify,
            last_announced_version: null,
            pending_notice: null,
            queued_fleet_notice: null,
            dismissed_versions: [],
          },
        };
      case "version_sync_dismiss":
        return {
          local_version: "0.1.41",
          local_channel: "stable",
          local_mode: "gui",
          portable: false,
          release_page_url: "https://github.com/ILoveBingLu/P2PCLI/releases/latest",
          receive_policy: previewVersionPolicy,
          auto_notify_peers: previewVersionAutoNotify,
          last_announced_version: null,
          pending_notice: null,
          queued_fleet_notice: null,
          dismissed_versions: [],
        };
      case "version_sync_set_policy":
        if (
          args?.policy === "auto_apply" ||
          args?.policy === "notify" ||
          args?.policy === "ignore"
        ) {
          previewVersionPolicy = args.policy;
        }
        return {
          local_version: "0.1.41",
          local_channel: "stable",
          local_mode: "gui",
          portable: false,
          release_page_url: "https://github.com/ILoveBingLu/P2PCLI/releases/latest",
          receive_policy: previewVersionPolicy,
          auto_notify_peers: previewVersionAutoNotify,
          last_announced_version: null,
          pending_notice: null,
          queued_fleet_notice: null,
          dismissed_versions: [],
        };
      case "version_sync_set_auto_notify":
        if (typeof args?.enabled === "boolean") {
          previewVersionAutoNotify = args.enabled;
        }
        return {
          local_version: "0.1.41",
          local_channel: "stable",
          local_mode: "gui",
          portable: false,
          release_page_url: "https://github.com/ILoveBingLu/P2PCLI/releases/latest",
          receive_policy: previewVersionPolicy,
          auto_notify_peers: previewVersionAutoNotify,
          last_announced_version: null,
          pending_notice: null,
          queued_fleet_notice: null,
          dismissed_versions: [],
        };
      default:
        return null;
    }
  },
  { shouldMockEvents: true },
);

await import("./main");
// s=screen-fullscreen：画面窗口打开后自动进全屏，等工具栏收起来看顶部的拉手
if (s === "screen-fullscreen") {
  setTimeout(() => window.dispatchEvent(new KeyboardEvent("keydown", { code: navigator.userAgent.includes("Mac") ? "KeyF" : "F11", metaKey: true, ctrlKey: true })), 600);
}
// 测拖文件这类系统事件：页面里调 window.__emit("tauri://drag-drop", { paths, position })
(window as any).__emit = emit;
if (s === "file-request") {
  setTimeout(() => emit("file-request", { id: 11, remote: "f9bb5fbc3f0a1b2c3d4e5f60718293a4", name: "客厅的 Windows", platform: "windows", files: 3, total: 12_582_912, items: ["照片", "说明.txt"] }), 300);
}
if (s === "request") {
  setTimeout(() => emit("host-request", { id: 9, remote: "f9bb5fbc3f0a1b2c3d4e5f60718293a4", name: "小王的 ThinkPad", platform: "windows" }), 300);
}
if (
  s === "external-sync" ||
  s === "agent-quota" ||
  s === "agent-quota-403" ||
  s === "agent-quota-empty-local"
) {
  const targetLabel =
    s === "external-sync" ? "外置加密同步与二次验证" : "跨机 Agent 配额总览";
  let tries = 0;
  const openTimer = window.setInterval(() => {
    tries += 1;
    const buttons = Array.from(document.querySelectorAll("button"));
    const match = buttons.find((b) => b.textContent?.includes(targetLabel));
    if (match) {
      match.click();
      window.clearInterval(openTimer);
    } else if (tries >= 30) {
      window.clearInterval(openTimer);
    }
  }, 100);
}
