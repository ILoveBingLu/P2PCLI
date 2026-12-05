import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { api, type DirListing, type InstalledAgent, type Overview, type Transfer } from "../api";
import {
  collaborationErrorText, expectCollaboration,
  type CollaborationMember, type CollaborationProject, type CollaborationSession, type CollaborationTask, type TaskState,
} from "../lib/collaboration";
import { registrationDrafts, type CollaborationDraft, type CollaborationEndpoint, type CollaborationLink } from "../lib/collaborationLinks";
import { useCollaborationWires } from "./useCollaborationWires";
import type { CollaborationRelation, WireActivity } from "../lib/collaborationWires";
import { toast } from "./ui/toast";
import { t } from "@/i18n";

export interface CollaborationLaunchRequest {
  deviceId: string;
  agent: InstalledAgent;
  cwd?: string | null;
  onboard?: { projectId: string; coordinatorId: string; ownerId: string } | null;
}

export interface DeviceGitInfo {
  repo: string;
  branch: string | null;
  top: string;
}

interface Snapshot {
  projects: CollaborationProject[];
  project: CollaborationProject | null;
  members: CollaborationMember[];
  sessions: CollaborationSession[];
  tasks: CollaborationTask[];
}
const empty: Snapshot = { projects: [], project: null, members: [], sessions: [], tasks: [] };
interface CollaborationContextValue extends Snapshot {
  overview: Overview | null;
  terminals: CollaborationEndpoint[];
  transfers: Transfer[];
  target: string | null;
  setTarget: (target: string | null) => void;
  selectProject: (id: string) => void;
  loading: boolean;
  error: string;
  busy: boolean;
  run: <T>(operation: () => Promise<T>) => Promise<T>;
  refresh: () => void;
  ensureProject: () => Promise<CollaborationProject>;
  open: boolean;
  setOpen: (open: boolean) => void;
  /** 协作面板现在看哪一页 */
  view: CollaborationView;
  setView: (view: CollaborationView) => void;
  selected: string | null;
  selectTask: (id: string | null) => void;
  link: CollaborationLink | null;
  setLink: (link: CollaborationLink | null) => void;
  linking: boolean;
  setLinking: (linking: boolean) => void;
  onPrepare: (drafts: CollaborationDraft[]) => void;
  /** 从协作面板一键接入一个运行中的 AI 终端（优先免打扰直接绑定，旧版本自动回退终端登记） */
  onboardEndpoint: (endpoint: CollaborationEndpoint) => Promise<CollaborationSession | null>;
  /** 立即唤醒一个已绑定协作会话检查并执行待领取任务 */
  wakeSession: (session: CollaborationSession) => Promise<void>;
  /** 打开一个协作会话对应的终端标签（方便处理权限或旁观进度） */
  openSessionTerminal: (session: CollaborationSession) => Promise<void>;
  /** 判断一台设备当前是否可达（本机、已连接、或在线/局域网可见） */
  canReachDevice: (deviceId: string) => boolean;
  /** 查询某台设备上已安装的 AI CLI */
  listInstalledAgents: (deviceId: string, refresh?: boolean) => Promise<InstalledAgent[]>;
  /** 浏览某台设备上的目录（启动 AI 时可选工作目录） */
  listDeviceDir: (deviceId: string, path: string) => Promise<DirListing>;
  /** 探测某台设备上指定目录所属的 Git 仓库与分支（非 Git 目录或旧设备返回 null） */
  inspectDeviceGit: (deviceId: string, path: string) => Promise<DeviceGitInfo | null>;
  /** 在某台设备上新建终端、启动指定 AI CLI，并在需要时自动接入协作 */
  launchAgent: (request: CollaborationLaunchRequest) => Promise<void>;
  deviceName: (id: string) => string;
  /** 待处理提醒数（待验收/失败/卡住的任务 + 等待授权的已绑定 AI） */
  attentionCount: number;
  relations: CollaborationRelation[];
  activities: WireActivity[];
  wireError: string;
  now: number;
  forgetRelation: (id: string) => boolean;
}
export type CollaborationView = "tasks" | "devices";
const CollaborationContext = createContext<CollaborationContextValue | null>(null);
export function useCollaboration() {
  const value = useContext(CollaborationContext);
  if (!value) throw new Error("CollaborationProvider is missing");
  return value;
}

export function CollaborationProvider({
  overview, terminals, transfers, open, paused = false, onOpenChange, onPrepare, onBindEndpoint,
  wakeSession, openSessionTerminal,
  canReachDevice, listInstalledAgents, listDeviceDir, inspectDeviceGit, launchAgent, children,
}: {
  overview: Overview | null; terminals: CollaborationEndpoint[];
  transfers: Transfer[];
  open: boolean; paused?: boolean; onOpenChange: (open: boolean) => void;
  onPrepare: (drafts: CollaborationDraft[]) => void;
  onBindEndpoint: (draft: CollaborationDraft) => Promise<CollaborationSession | null>;
  wakeSession: (session: CollaborationSession) => Promise<void>;
  openSessionTerminal: (session: CollaborationSession) => Promise<void>;
  canReachDevice: (deviceId: string) => boolean;
  listInstalledAgents: (deviceId: string, refresh?: boolean) => Promise<InstalledAgent[]>;
  listDeviceDir: (deviceId: string, path: string) => Promise<DirListing>;
  inspectDeviceGit: (deviceId: string, path: string) => Promise<DeviceGitInfo | null>;
  launchAgent: (request: CollaborationLaunchRequest) => Promise<void>;
  children: ReactNode;
}) {
  const [target, changeTarget] = useState<string | null>(null);
  const [projectId, setProjectId] = useState<string | null>(null);
  const [snapshot, setSnapshot] = useState<Snapshot>(empty);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const writing = useRef(false);
  const [revision, setRevision] = useState(0);
  const [selected, selectTask] = useState<string | null>(null);
  const [link, setLink] = useState<CollaborationLink | null>(null);
  const [linking, setLinking] = useState(false);
  const [view, setView] = useState<CollaborationView>("tasks");
  const identity = overview?.endpoint_id;
  const refresh = useCallback(() => setRevision((value) => value + 1), []);
  const wires = useCollaborationWires(overview, snapshot.project, snapshot.sessions, snapshot.tasks, transfers);

  useEffect(() => {
    if (!identity || paused) return;
    let active = true;
    let reading = false;
    const load = async () => {
      if (reading || writing.current) return;
      reading = true;
      try {
        const projects = expectCollaboration(await api.collabRequest(target, null, { type: "projects_list" }), "projects").projects;
        const project = projects.find((item) => item.id === projectId) ?? projects[0] ?? null;
        let next: Snapshot = { ...empty, projects, project };
        if (project) {
          const [members, sessions, tasks] = await Promise.all([
            api.collabRequest(target, project.id, { type: "members_list" }),
            api.collabRequest(target, project.id, { type: "sessions_list" }),
            api.collabRequest(target, project.id, { type: "tasks_list" }),
          ]);
          next = {
            projects, project,
            members: expectCollaboration(members, "members").members,
            sessions: expectCollaboration(sessions, "sessions").sessions,
            tasks: expectCollaboration(tasks, "tasks").tasks,
          };
        }
        if (active && !writing.current) { setSnapshot(next); setError(""); }
      } catch (e) {
        if (active) setError(collaborationErrorText(e));
      } finally {
        reading = false;
        if (active) setLoading(false);
      }
    };
    void load();
    const timer = window.setInterval(() => void load(), 5000);
    return () => { active = false; window.clearInterval(timer); };
  }, [identity, paused, target, projectId, revision]);

  const run = async <T,>(operation: () => Promise<T>): Promise<T> => {
    if (writing.current) throw new Error(t("上一操作尚未完成"));
    writing.current = true;
    setBusy(true);
    try { return await operation(); }
    finally { writing.current = false; setBusy(false); refresh(); }
  };
  const ensureProject = async () => {
    if (error || loading || !overview) throw new Error(t("协作状态尚未确认，请刷新后重试"));
    if (snapshot.project) return snapshot.project;
    if (target) throw new Error(t("请先在协调设备本机创建项目"));
    const response = expectCollaboration(await api.collabRequest(null, null, { type: "project_create", name: t("设备协作") }), "project");
    setSnapshot({ ...empty, projects: [response.project], project: response.project,
      members: [{ device_id: overview.endpoint_id, role: "admin", revoked: false }] });
    setProjectId(response.project.id);
    return response.project;
  };
  const ensureDeviceMember = async (project: CollaborationProject, deviceId: string) => {
    const members = expectCollaboration(await api.collabRequest(target, project.id, { type: "members_list" }), "members").members;
    const existing = members.find((item) => item.device_id === deviceId);
    if (existing?.revoked || existing?.role === "viewer") {
      throw new Error(t("该设备已被移出或仅为观察者，请先在设备页调整权限"));
    }
    if (!existing) {
      expectCollaboration(await api.collabRequest(target, project.id, {
        type: "member_set", device_id: deviceId, role: "worker", revoked: false,
      }), "ack");
    }
  };
  const onboardEndpoint = async (endpoint: CollaborationEndpoint): Promise<CollaborationSession | null> => {
    if (!overview) throw new Error(t("协作状态尚未确认，请刷新后重试"));
    const drafts = await run(async () => {
      const project = await ensureProject();
      await ensureDeviceMember(project, endpoint.deviceId);
      return registrationDrafts(project.id, project.coordinator_id, overview.endpoint_id, [endpoint]);
    });
    const bound = await onBindEndpoint(drafts[0]);
    if (bound) {
      refresh();
      return bound;
    }
    // 对方版本尚不支持免打扰直绑：平滑回退到终端自动发送接入请求
    onPrepare(drafts);
    return null;
  };
  const launchAndOnboard = async (request: CollaborationLaunchRequest) => {
    if (!overview) throw new Error(t("协作状态尚未确认，请刷新后重试"));
    if (request.onboard === null) {
      await launchAgent(request);
      return;
    }
    const onboard = await run(async () => {
      const project = await ensureProject();
      await ensureDeviceMember(project, request.deviceId);
      return { projectId: project.id, coordinatorId: project.coordinator_id, ownerId: overview.endpoint_id };
    });
    await launchAgent({ ...request, onboard });
  };
  const deviceName = (id: string) => overview?.remarks[id]?.device || (id === overview?.endpoint_id ? overview.name :
    overview?.recent.find((device) => device.endpoint_id === id)?.name ??
    overview?.nearby.find((device) => device.endpoint_id === id)?.name ?? id.slice(0, 10));

  const waitingSessions = snapshot.sessions.filter((session) => {
    const tid = session.terminal?.terminal_id;
    if (!tid) return false;
    return terminals.some((term) => term.deviceId === session.device_id && term.terminalId === tid && term.agentState === "waiting");
  }).length;
  const attentionCount = snapshot.tasks.filter((task) =>
    task.state === "result_ready" || task.state === "failed" || task.state === "blocked",
  ).length + waitingSessions;

  // 任务进入待验收 / 失败 / 卡住时，在后台发系统通知，在前台弹可跳转提示（首次加载不打扰）
  const seenTasks = useRef<{ projectId: string; states: Map<string, TaskState> } | null>(null);
  const alertCtx = useRef({ open, selected, view, deviceName, onOpenChange });
  alertCtx.current = { open, selected, view, deviceName, onOpenChange };
  useEffect(() => {
    const pid = snapshot.project?.id;
    if (!pid) {
      seenTasks.current = null;
      return;
    }
    const prev = seenTasks.current;
    const nextMap = new Map(snapshot.tasks.map((task) => [task.id, task.state]));
    if (!prev || prev.projectId !== pid) {
      seenTasks.current = { projectId: pid, states: nextMap };
      return;
    }
    const focused = document.visibilityState === "visible" && document.hasFocus();
    for (const task of snapshot.tasks) {
      const before = prev.states.get(task.id);
      if (before === task.state) continue;
      if (task.state !== "result_ready" && task.state !== "failed" && task.state !== "blocked") continue;
      const ctx = alertCtx.current;
      if (focused && ctx.open && ctx.view === "tasks" && ctx.selected === task.id) continue;
      const title = task.state === "result_ready"
        ? t("协作任务待验收：{{title}}", { title: task.spec.title })
        : task.state === "failed"
          ? t("协作任务未完成：{{title}}", { title: task.spec.title })
          : t("协作任务待处理：{{title}}", { title: task.spec.title });
      const assigneeSession = snapshot.sessions.find((s) => s.id === task.spec.assignee.session_id && s.device_id === task.spec.assignee.device_id);
      const who = [ctx.deviceName(task.spec.assignee.device_id), assigneeSession?.name].filter(Boolean).join(" · ");
      const detail = task.attempts.at(-1)?.result?.summary ?? task.progress ?? "";
      const body = [who, detail].filter(Boolean).join(" — ").slice(0, 140);
      if (!focused) {
        void api.notify(title, body).catch(() => {});
      } else {
        toast.notice(title, {
          description: body || undefined,
          warning: task.state !== "result_ready",
          action: {
            label: t("查看"),
            onPress: () => {
              setView("tasks");
              selectTask(task.id);
              ctx.onOpenChange(true);
            },
          },
        });
      }
    }
    seenTasks.current = { projectId: pid, states: nextMap };
  }, [snapshot.project?.id, snapshot.tasks, snapshot.sessions]);

  return <CollaborationContext value={{
    ...snapshot, ...wires, overview, terminals, transfers, target, loading, error, busy, run, refresh, ensureProject,
    open, setOpen: onOpenChange, view, setView, selected, selectTask,
    link, setLink, linking, setLinking, onPrepare, onboardEndpoint, wakeSession, openSessionTerminal,
    canReachDevice, listInstalledAgents, listDeviceDir, inspectDeviceGit, launchAgent: launchAndOnboard, deviceName, attentionCount,
    setTarget: (value) => {
      changeTarget(value); setProjectId(null); setSnapshot(empty); setLoading(true); setError(""); selectTask(null);
    },
    selectProject: (id) => {
      setProjectId(id); setSnapshot((value) => ({ ...empty, projects: value.projects })); setLoading(true); setError(""); selectTask(null);
    },
  }}>{children}</CollaborationContext>;
}
