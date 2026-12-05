import { useState } from "react";
import { Alert, Chip, Description, Label, ListBox, Select, Spinner } from "@heroui/react";
import { Monitor, Plus, Trash2 } from "lucide-react";
import { api } from "../api";
import {
  collaborationAgo, collaborationErrorText, expectCollaboration, roleLabels,
  type CollaborationMember, type CollaborationRole,
} from "../lib/collaboration";
import {
  endpointKey, sessionAgentKind, shortWorkdir, unlinkedTerminals,
  type CollaborationEndpoint,
} from "../lib/collaborationLinks";
import { AgentIcon } from "./Agent";
import { CollaborationAgentLauncher } from "./CollaborationAgentLauncher";
import { useCollaboration } from "./CollaborationContext";
import { useCollaborationRole } from "./CollaborationDrawer";
import { Button } from "./ui/button";
import { toast } from "./ui/toast";
import { t } from "@/i18n";

/** 会话超过这么久没报到就算离线 */
const STALE_SECONDS = 120;

function roleHints(): Record<CollaborationRole, string> {
  return {
    admin: t("能派任务、管设备"),
    dispatcher: t("能派任务"),
    worker: t("能接任务"),
    viewer: t("只能看"),
  };
}

/** 设备页：哪些设备在协作里、各能做什么、上面有哪些 AI CLI（已接入、运行中待接入、已安装可一键启动） */
export function CollaborationDevices() {
  const collab = useCollaboration();
  const { canAdmin } = useCollaborationRole();
  const [adding, setAdding] = useState<string | null>(null);
  const [launchingFor, setLaunchingFor] = useState<string | null>(null);
  const [onboardingKey, setOnboardingKey] = useState<string | null>(null);
  const [removingSession, setRemovingSession] = useState<string | null>(null);
  const [error, setError] = useState("");
  const self = collab.overview?.endpoint_id;
  const coordinator = collab.project?.coordinator_id;
  const disabled = collab.busy || collab.loading || !!collab.error;

  // 本机、成员、已登记会话与正在运行 AI 的设备合在一起列：本机在最前
  const ids = [...new Set([
    ...(self ? [self] : []),
    ...collab.members.map((m) => m.device_id),
    ...collab.sessions.map((s) => s.device_id),
    ...collab.terminals.map((item) => item.deviceId),
  ])].sort((a, b) => Number(b === self) - Number(a === self) || collab.deviceName(a).localeCompare(collab.deviceName(b)));

  const known = new Map([
    ...(collab.overview?.recent ?? []).map((d) => [d.endpoint_id, d.name] as const),
    ...(collab.overview?.nearby ?? []).map((d) => [d.endpoint_id, d.name] as const),
  ]);
  const addable = [...known].filter(([id]) => id !== self && !collab.members.some((m) => m.device_id === id));

  const setMember = async (deviceId: string, role: CollaborationRole, revoked: boolean) => {
    setError("");
    try {
      await collab.run(async () => {
        const project = await collab.ensureProject();
        const response = await api.collabRequest(collab.target, project.id, { type: "member_set", device_id: deviceId, role, revoked });
        if (response.type === "queued" || response.type === "committed_unverified") {
          toast.notice(t("已提交，等协调设备确认"));
        } else {
          expectCollaboration(response, "ack");
        }
      });
      return true;
    } catch (e) {
      setError(collaborationErrorText(e));
      return false;
    }
  };

  const onboard = async (endpoint: CollaborationEndpoint) => {
    if (disabled || onboardingKey) return;
    const key = endpointKey(endpoint);
    setOnboardingKey(key);
    setError("");
    try {
      await collab.onboardEndpoint(endpoint);
    } catch (e) {
      setError(collaborationErrorText(e));
    } finally {
      setOnboardingKey(null);
    }
  };

  const removeSession = async (sessionId: string) => {
    if (disabled || removingSession || !collab.project) return;
    setRemovingSession(sessionId);
    setError("");
    try {
      await collab.run(async () => {
        const response = await api.collabRequest(collab.target, collab.project!.id, {
          type: "session_remove",
          session_id: sessionId,
        });
        if (response.type === "queued" || response.type === "committed_unverified") {
          toast.notice(t("已提交，等协调设备确认"));
        } else {
          expectCollaboration(response, "ack");
        }
      });
    } catch (e) {
      setError(collaborationErrorText(e));
    } finally {
      setRemovingSession(null);
    }
  };

  return <div className="collab-devices">
    {error && <Alert status="danger" role="alert"><Alert.Indicator /><Alert.Content><Alert.Description>{error}</Alert.Description></Alert.Content></Alert>}
    {!ids.length && !collab.loading && <Description>{t("还没有设备加入协作。")}</Description>}
    {ids.map((id) => {
      const member = collab.members.find((m) => m.device_id === id);
      const sessions = collab.sessions.filter((s) => s.device_id === id);
      const unlinked = unlinkedTerminals(
        collab.terminals.filter((item) => item.deviceId === id),
        collab.sessions,
        self ?? "",
      );
      const editable = canAdmin && !!member && id !== self && id !== coordinator;
      const blockedByRole = !!member && (member.revoked || member.role === "viewer");
      const canUseDevice = !blockedByRole && (!!member || id === self || canAdmin);
      const canLaunch = canUseDevice && collab.canReachDevice(id);
      const launcherOpen = launchingFor === id;

      return <section key={id} className="collab-device" data-revoked={member?.revoked || undefined}>
        <div className="collab-device-head">
          <Monitor className="size-4" aria-hidden="true" />
          <Label className="collab-device-name">{id === self ? t("{{name}}（本机）", { name: collab.deviceName(id) }) : collab.deviceName(id)}</Label>
          {member?.revoked ? <Chip size="sm" variant="soft" color="danger">{t("已移出")}</Chip>
            : !editable ? <Chip size="sm" variant="soft">{member ? roleLabels()[member.role] : id === self ? roleLabels().admin : t("未加入")}</Chip>
            : <RoleSelect member={member} disabled={disabled} onChange={(role) => void setMember(id, role, false)} />}
        </div>

        {sessions.map((session) => {
          const live = session.available && Date.now() / 1000 - session.last_seen < STALE_SECONDS;
          const kind = sessionAgentKind(session, collab.terminals);
          const cwd = shortWorkdir(session.cwd);
          const waiting = live && !!session.terminal?.terminal_id && collab.terminals.some((term) =>
            term.deviceId === session.device_id && term.terminalId === session.terminal?.terminal_id && term.agentState === "waiting",
          );
          const hasActiveTask = collab.tasks.some((task) =>
            task.spec.assignee.device_id === session.device_id
            && task.spec.assignee.session_id === session.id
            && ["queued", "running", "blocked", "cancel_requested"].includes(task.state),
          );
          const canRemove = (canAdmin || session.device_id === self) && !hasActiveTask;
          return <div key={session.id} className="collab-device-session">
            <AgentIcon kind={kind ?? ""} className="size-4 shrink-0" />
            <div className="collab-session-info">
              <span className="collab-device-session-name">{session.name}</span>
              {cwd && <Description className="collab-session-cwd" title={session.cwd ?? undefined}>{cwd}</Description>}
            </div>
            <Chip size="sm" variant="soft" color={waiting ? "warning" : live ? "success" : "default"}>
              {waiting ? t("等待确认") : live ? t("在线") : t("离线")}
            </Chip>
            <Description>{collaborationAgo(session.last_seen)}</Description>
            {canRemove && <Button
              size="icon-xs"
              variant="ghost"
              disabled={disabled || removingSession === session.id}
              aria-label={live ? t("断开协作接入") : t("移除离线会话")}
              title={live ? t("断开协作接入") : t("移除离线会话")}
              onPress={() => void removeSession(session.id)}
            >
              {removingSession === session.id ? <Spinner size="sm" /> : <Trash2 className="size-3.5" />}
            </Button>}
          </div>;
        })}

        {unlinked.map((endpoint) => {
          const key = endpointKey(endpoint);
          const cwd = shortWorkdir(endpoint.cwd);
          return <div key={key} className="collab-device-session collab-device-session-unlinked">
            <AgentIcon kind={endpoint.agentKind ?? ""} className="size-4 shrink-0" />
            <div className="collab-session-info">
              <span className="collab-device-session-name">{endpoint.sessionName}</span>
              {cwd && <Description className="collab-session-cwd" title={endpoint.cwd ?? undefined}>{cwd}</Description>}
            </div>
            <Chip size="sm" variant="soft" color="warning">{t("未接入")}</Chip>
            <Button size="xs" variant="secondary" disabled={disabled || !canUseDevice || onboardingKey !== null}
              onPress={() => void onboard(endpoint)}>
              {onboardingKey === key ? <Spinner size="sm" /> : t("接入")}
            </Button>
          </div>;
        })}

        {!sessions.length && !unlinked.length && (
          <Description className="collab-device-empty">{t("暂无运行中的 AI 会话")}</Description>
        )}

        {(canLaunch || editable) && <div className="collab-device-actions">
          {canLaunch && <Button size="sm" variant={launcherOpen ? "secondary" : "ghost"} disabled={disabled}
            onPress={() => setLaunchingFor(launcherOpen ? null : id)}>
            <Plus />{t("启动 AI")}
          </Button>}
          {editable && <Button size="sm" variant={member.revoked ? "secondary" : "ghost"} disabled={disabled}
            onPress={() => void setMember(id, member.role, !member.revoked)}>{member.revoked ? t("恢复") : t("移出协作")}</Button>}
        </div>}

        {launcherOpen && <CollaborationAgentLauncher deviceId={id} disabled={disabled} onClose={() => setLaunchingFor(null)} />}
      </section>;
    })}

    {canAdmin && addable.length > 0 && <div className="collab-device-add">
      <Select placeholder={t("选一台设备")} selectedKey={adding} isDisabled={disabled} onSelectionChange={(key) => setAdding(key == null ? null : String(key))}>
        <Label>{t("加一台设备进来")}</Label>
        <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
        <Select.Popover><ListBox>
          {addable.map(([id, name]) => <ListBox.Item key={id} id={id} textValue={name}>{name}<ListBox.ItemIndicator /></ListBox.Item>)}
        </ListBox></Select.Popover>
        <Description>{t("加进来的设备上的 AI 能接任务。")}</Description>
      </Select>
      <Button size="sm" variant="secondary" disabled={disabled || !adding}
        onPress={() => { if (adding) void setMember(adding, "worker", false).then((ok) => ok && setAdding(null)); }}>{t("加入")}</Button>
    </div>}

    <Alert className="collab-tip">
      <Alert.Indicator />
      <Alert.Content>
        <Alert.Title>{t("怎么让 AI 接入协作")}</Alert.Title>
        <Alert.Description>{t("直接在这里点运行中 AI 旁的「接入」或「启动 AI」，也可以在左边设备栏把一个 AI 会话的小圆点拖到另一个上。")}</Alert.Description>
      </Alert.Content>
    </Alert>
  </div>;
}

function RoleSelect({ member, disabled, onChange }: { member: CollaborationMember; disabled: boolean; onChange: (role: CollaborationRole) => void }) {
  const hints = roleHints();
  return <Select aria-label={t("权限")} selectedKey={member.role} isDisabled={disabled} className="collab-role"
    onSelectionChange={(key) => { if (key != null && key !== member.role) onChange(String(key) as CollaborationRole); }}>
    <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
    <Select.Popover><ListBox>
      {Object.entries(roleLabels()).map(([role, label]) => <ListBox.Item key={role} id={role} textValue={label}>
        <Label>{label}</Label><Description>{hints[role as CollaborationRole]}</Description><ListBox.ItemIndicator />
      </ListBox.Item>)}
    </ListBox></Select.Popover>
  </Select>;
}
