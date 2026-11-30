import { useCallback, useEffect, useState } from "react";
import { Alert, Chip, Description, Disclosure, Label, Spinner, TextArea } from "@heroui/react";
import { Check, ChevronRight, FileBox, Folder, FolderSearch, GitBranch, MessageSquare, Play, RefreshCw, Square, Terminal } from "lucide-react";
import { api, formatSize } from "../api";
import {
  collaborationAgo, collaborationErrorText, collaborationTime, expectCollaboration, sessionKey, sessionRef, taskStateColor, taskStateLabels,
  type CollaborationAction, type CollaborationArtifact, type CollaborationMessage, type CollaborationTask, type SessionRef,
} from "../lib/collaboration";
import { sessionAgentKind, shortWorkdir, taskParentId, taskTeam, taskWorkspace } from "../lib/collaborationLinks";
import { AgentIcon } from "./Agent";
import { useCollaboration } from "./CollaborationContext";
import { assignableSessions, SessionAssigneeSelect, useCollaborationRole } from "./CollaborationDrawer";
import { Button } from "./ui/button";
import { toast } from "./ui/toast";
import { t } from "@/i18n";

/** 一个任务：交给谁、要做什么、做到哪了、结果；能验收、重做、让它停下、换个 AI */
export function CollaborationTaskDetail({ task, mutate }: {
  task: CollaborationTask;
  mutate: (action: CollaborationAction) => Promise<boolean>;
}) {
  const collab = useCollaboration();
  const { canDispatch } = useCollaborationRole();
  const [artifacts, setArtifacts] = useState<CollaborationArtifact[]>([]);
  const [artifactError, setArtifactError] = useState("");
  const [artifactLoading, setArtifactLoading] = useState(true);
  const [messages, setMessages] = useState<CollaborationMessage[]>([]);
  const [verifyingArtifact, setVerifyingArtifact] = useState<string | null>(null);
  const [reconciling, setReconciling] = useState(false);
  const [reassign, setReassign] = useState<string | null>(null);
  const [requeueOpen, setRequeueOpen] = useState(false);
  const [requeueFeedback, setRequeueFeedback] = useState("");

  const isLocalCoordinator = !collab.target;
  const completedTransfers = collab.transfers.filter((tr) => tr.state === "done").length;

  const loadArtifacts = useCallback(async (autoReconcile: boolean) => {
    setArtifactLoading(true); setArtifactError("");
    try {
      let list = expectCollaboration(
        await api.collabRequest(collab.target, task.project_id, { type: "artifacts_list", task_id: task.id }),
        "artifacts",
      ).artifacts;
      if (autoReconcile && isLocalCoordinator && list.some((a) => !a.received)) {
        try {
          const verified = await api.collabReconcileArtifacts(task.project_id, task.id);
          if (verified > 0) {
            list = expectCollaboration(
              await api.collabRequest(collab.target, task.project_id, { type: "artifacts_list", task_id: task.id }),
              "artifacts",
            ).artifacts;
          }
        } catch { /* 静默回退到当前产物列表 */ }
      }
      setArtifacts(list);
    } catch (error) {
      setArtifactError(collaborationErrorText(error));
    } finally {
      setArtifactLoading(false);
    }
  }, [collab.target, isLocalCoordinator, task.project_id, task.id]);

  useEffect(() => {
    setRequeueOpen(false);
    setRequeueFeedback("");
  }, [task.id, task.version]);

  useEffect(() => {
    void loadArtifacts(true);
  }, [loadArtifacts, task.version, completedTransfers]);

  useEffect(() => {
    if (!canDispatch) {
      setMessages([]);
      return;
    }
    let active = true;
    api.collabRequest(collab.target, task.project_id, { type: "messages_list", task_id: task.id })
      .then((response) => {
        if (active && response.type === "messages") setMessages(response.messages);
      })
      .catch(() => {
        // 旧版协调设备不支持 messages_list 时静默隐藏
        if (active) setMessages([]);
      });
    return () => { active = false; };
  }, [canDispatch, collab.target, task.project_id, task.id, task.version, task.updated_at]);

  const reconcileNow = async () => {
    if (!isLocalCoordinator || reconciling) return;
    setReconciling(true);
    try {
      const verified = await api.collabReconcileArtifacts(task.project_id, task.id);
      await loadArtifacts(false);
      if (verified > 0) {
        toast.success(t("已自动校验并签收 {{n}} 个交付文件", { n: verified }));
        collab.refresh();
      } else {
        toast.notice(t("未在已收文件中找到匹配的文件，请确认对方已传完或手动选择本地文件"), { warning: true });
      }
    } catch (error) {
      toast.error(t("校验交付文件失败：{{error}}", { error: collaborationErrorText(error) }));
    } finally {
      setReconciling(false);
    }
  };

  const verifyLocalArtifact = async (artifact: CollaborationArtifact) => {
    if (!isLocalCoordinator || verifyingArtifact) return;
    setVerifyingArtifact(artifact.id);
    try {
      const picked = await api.pickPaths(false);
      if (!picked.length) return;
      expectCollaboration(
        await api.collabRequest(null, task.project_id, {
          type: "artifact_receipt",
          artifact_id: artifact.id,
          local_path: picked[0],
        }),
        "artifact",
      );
      await loadArtifacts(false);
      toast.success(t("交付文件已校验签收"));
      collab.refresh();
    } catch (error) {
      toast.error(t("校验交付文件失败：{{error}}", { error: collaborationErrorText(error) }));
    } finally {
      setVerifyingArtifact(null);
    }
  };

  const findSession = (ref: SessionRef) =>
    collab.sessions.find((s) => s.id === ref.session_id && s.device_id === ref.device_id);
  const who = (ref: SessionRef) => {
    const session = findSession(ref);
    const cwd = shortWorkdir(session?.cwd);
    return `${collab.deviceName(ref.device_id)} · ${session?.name ?? t("AI 会话")}${cwd ? ` (${cwd})` : ""}`;
  };
  const whoNode = (ref: SessionRef) => {
    const session = findSession(ref);
    const kind = session ? sessionAgentKind(session, collab.terminals) : undefined;
    return <span className="collab-assignee-inline" title={session?.cwd ?? undefined}>
      {kind && <AgentIcon kind={kind} className="size-3.5 shrink-0" />}
      <span>{who(ref)}</span>
    </span>;
  };
  const team = taskTeam(task);
  const workspace = taskWorkspace(task);
  const parentId = taskParentId(task);
  const parentTask = parentId ? collab.tasks.find((item) => item.id === parentId) : null;
  const subtasks = collab.tasks
    .filter((item) => taskParentId(item) === task.id)
    .sort((a, b) => a.created_at - b.created_at);
  const doneSubtasks = subtasks.filter((item) => item.state === "completed").length;
  const last = task.attempts.at(-1);
  const result = last?.result;
  // 验收前，结果里说的文件都得已经传到协调设备
  const required = result?.artifact_ids ?? [];
  const allReceived = required.every((id) => artifacts.some((a) => a.id === id && a.received && a.local_path && a.attempt_id === last?.id));
  const disabled = collab.busy || collab.loading || !!collab.error;
  const sessions = assignableSessions(collab.sessions, collab.members);
  const assignedSession = findSession(task.spec.assignee);
  const myDeviceId = collab.overview?.endpoint_id ?? "";
  const canOpenTerminal = !!assignedSession?.terminal &&
    (!assignedSession.terminal.owner_device_id || assignedSession.terminal.owner_device_id === myDeviceId);
  const canRequeue = canDispatch && ["result_ready", "failed", "cancelled"].includes(task.state);
  const target = sessions.find((session) => sessionKey(sessionRef(session)) === reassign);
  const act = (action: CollaborationAction, wakeTarget?: typeof assignedSession) => {
    void mutate(action).then((ok) => {
      if (ok && wakeTarget) void collab.wakeSession(wakeTarget);
    });
  };
  const submitRequeue = () => {
    const trimmed = requeueFeedback.trim();
    void mutate({
      type: "task_requeue",
      ...version,
      ...(trimmed ? { feedback: trimmed } : {}),
    }).then((ok) => {
      if (ok) {
        setRequeueOpen(false);
        setRequeueFeedback("");
        if (assignedSession) void collab.wakeSession(assignedSession);
      }
    });
  };
  const version = { task_id: task.id, expected_version: task.version };

  return <div className="collab-detail">
    <div className="collab-detail-title">
      <h3>{task.spec.title}</h3>
      <Chip size="sm" variant="soft" color={taskStateColor(task.state)}>{taskStateLabels()[task.state]}</Chip>
    </div>
    <dl className="collab-facts">
      {parentTask && <>
        <dt>{t("所属主任务")}</dt>
        <dd><button type="button" className="collab-inline-link" onClick={() => collab.selectTask(parentTask.id)}>{parentTask.spec.title}</button></dd>
      </>}
      <dt>{team ? t("主会话") : t("交给")}</dt><dd>{whoNode(task.spec.assignee)}</dd>
      {workspace && <>
        <dt>{t("工作项目")}</dt>
        <dd className="collab-workspace-fact">
          {workspace.workdir && <span className="collab-assignee-inline" title={workspace.workdir}>
            <Folder className="size-3.5 shrink-0" aria-hidden="true" />
            <span>{shortWorkdir(workspace.workdir) ?? workspace.workdir}</span>
          </span>}
          {(workspace.repo || workspace.branch || workspace.commit) && (
            <Chip size="sm" variant="soft" color="accent" className="collab-git-chip">
              <GitBranch className="size-3" aria-hidden="true" />
              {[workspace.repo, workspace.branch, workspace.commit].filter(Boolean).join(" · ")}
            </Chip>
          )}
        </dd>
      </>}
      {team && <><dt>{t("一起做的")}</dt><dd>{team.participants.map(who).join("、")}</dd></>}
      <dt>{t("更新")}</dt><dd>{collaborationAgo(task.updated_at)}</dd>
    </dl>

    {(canDispatch || canOpenTerminal) && <div className="collab-detail-actions">
      {canDispatch && task.state === "result_ready" && <Button size="sm" disabled={disabled || artifactLoading || !!artifactError || !allReceived}
        onPress={() => act({ type: "task_accept", ...version })}><Check />{t("验收通过")}</Button>}
      {canRequeue && <Button size="sm" variant="secondary"
        disabled={disabled || (!!last && !last.stopped)}
        onPress={() => setRequeueOpen((open) => !open)}><RefreshCw />{t("重新做")}</Button>}
      {canDispatch && task.state === "queued" && assignedSession && <Button size="sm" variant="secondary" disabled={disabled}
        onPress={() => void collab.wakeSession(assignedSession)}><Play />{t("立即唤醒")}</Button>}
      {canDispatch && task.state === "cancel_requested" && assignedSession && <Button size="sm" variant="secondary" disabled={disabled}
        onPress={() => void collab.wakeSession(assignedSession)}><Square />{t("再次发送停止")}</Button>}
      {canOpenTerminal && <Button size="sm" variant="ghost" disabled={disabled}
        onPress={() => void collab.openSessionTerminal(assignedSession)}><Terminal />{t("查看终端")}</Button>}
      {canDispatch && ["queued", "running", "blocked"].includes(task.state) && <Button size="sm" variant="destructive" disabled={disabled}
        onPress={() => act({ type: "task_cancel", ...version }, task.state === "queued" ? undefined : assignedSession)}><Square />{task.state === "queued" ? t("取消任务") : t("让它停下")}</Button>}
    </div>}

    {canRequeue && requeueOpen && <div className="collab-requeue-box">
      <TextArea
        rows={2}
        value={requeueFeedback}
        onChange={(e) => setRequeueFeedback(e.target.value)}
        placeholder={t("写给 AI 的修改意见（可选，留空直接按原要求重做）")}
        disabled={disabled}
      />
      <div className="collab-form-actions">
        <Button size="sm" variant="ghost" disabled={disabled} onPress={() => { setRequeueOpen(false); setRequeueFeedback(""); }}>{t("取消")}</Button>
        <Button size="sm" disabled={disabled} onPress={submitRequeue}>{t("确认打回重做")}</Button>
      </div>
    </div>}

    {task.state === "queued" && <Alert status="accent">
      <Alert.Indicator />
      <Alert.Content><Alert.Description>{t("已加入待办队列：已绑定的 AI 空闲后会自动唤醒领取；如果它正停在权限确认或未清空输入，可点「查看终端」处理后点「立即唤醒」。")}</Alert.Description></Alert.Content>
    </Alert>}
    {task.state === "cancel_requested" && <Alert status="warning">
      <Alert.Indicator />
      <Alert.Content><Alert.Description>{t("已向 AI 终端发送停止中断，停下后会自动确认取消。")}</Alert.Description></Alert.Content>
    </Alert>}
    {task.state === "result_ready" && !artifactLoading && !artifactError && !allReceived && <Alert status="warning">
      <Alert.Indicator />
      <Alert.Content><Alert.Description>{t("结果里的文件还没传完，传完才能验收。")}</Alert.Description></Alert.Content>
    </Alert>}

    {canDispatch && task.state === "queued" && !team && sessions.length > 1 && <div className="collab-reassign">
      <SessionAssigneeSelect
        label={t("改交给")}
        placeholder={t("换一个 AI")}
        sessions={sessions.filter((s) => sessionKey(sessionRef(s)) !== sessionKey(task.spec.assignee))}
        selectedKey={reassign}
        isDisabled={disabled}
        onSelectionChange={setReassign}
      />
      <Button size="sm" variant="secondary" disabled={disabled || !target}
        onPress={() => target && act({ type: "task_assign", ...version, assignee: sessionRef(target) }, target)}>{t("改交给它")}</Button>
    </div>}

    {task.requeue_note && <section className="collab-section"><h4>{t("修改意见")}</h4><p>{task.requeue_note}</p></section>}
    <section className="collab-section"><h4>{t("要做什么")}</h4><p>{task.spec.goal}</p></section>
    {task.spec.acceptance && <section className="collab-section"><h4>{t("怎样算完成")}</h4><p>{task.spec.acceptance}</p></section>}
    {task.progress && <section className="collab-section"><h4>{t("最新进度")}</h4><p>{task.progress}</p></section>}
    {result && <section className="collab-section">
      <h4>{result.failed ? t("结果（它说没做成）") : t("结果")}</h4>
      <p>{result.summary}</p>
      {([[t("做完的"), result.completed], [t("还没做的"), result.remaining], [t("怎么验证的"), result.verification]] as const)
        .filter(([, items]) => items.length > 0)
        .map(([label, items]) => <div key={label}><h5>{label}</h5><ul>{items.map((item, i) => <li key={i}>{item}</li>)}</ul></div>)}
    </section>}

    {(artifactLoading || artifactError || artifacts.length > 0) && <section className="collab-section">
      <div className="collab-section-head">
        <h4>{t("文件")}</h4>
        {isLocalCoordinator && artifacts.some((a) => !a.received) && (
          <Button size="sm" variant="ghost" disabled={disabled || reconciling} onPress={() => void reconcileNow()}>
            <FolderSearch />{t("扫描已收文件")}
          </Button>
        )}
      </div>
      {artifactLoading ? <Spinner size="sm" /> : artifactError ? <p className="collab-error-text" role="alert">{artifactError}</p>
        : artifacts.map((artifact) => <div className="collab-artifact" key={artifact.id}>
          <FileBox className="size-4" aria-hidden="true" />
          <div className="collab-artifact-info"><Label>{artifact.name}</Label>
            <Description>{formatSize(artifact.size)} · {artifact.received ? t("已传到") : t("还在传")}{artifact.local_path ? ` · ${artifact.local_path}` : ""}</Description></div>
          {isLocalCoordinator && !artifact.received && (
            <Button size="sm" variant="secondary" disabled={disabled || verifyingArtifact === artifact.id}
              onPress={() => void verifyLocalArtifact(artifact)}>
              {t("选本地文件")}
            </Button>
          )}
        </div>)}
    </section>}

    {subtasks.length > 0 && <section className="collab-section">
      <h4>{t("子任务")} ({doneSubtasks}/{subtasks.length})</h4>
      <div className="collab-subtasks">
        {subtasks.map((sub) => {
          const subSummary = sub.attempts.at(-1)?.result?.summary ?? sub.progress ?? "";
          return <button type="button" key={sub.id} className="collab-subtask-row" onClick={() => collab.selectTask(sub.id)}>
            <div className="collab-subtask-main">
              <div className="collab-subtask-head">
                <span className="collab-subtask-title">{sub.spec.title}</span>
                <Chip size="sm" variant="soft" color={taskStateColor(sub.state)}>{taskStateLabels()[sub.state]}</Chip>
              </div>
              <div className="collab-subtask-meta">
                {whoNode(sub.spec.assignee)}
                {subSummary && <span className="collab-subtask-summary">{subSummary}</span>}
              </div>
            </div>
            <ChevronRight className="size-4 shrink-0" aria-hidden="true" />
          </button>;
        })}
      </div>
    </section>}

    {messages.length > 0 && <section className="collab-section">
      <h4><span className="collab-section-title-icon"><MessageSquare className="size-3.5" aria-hidden="true" />{t("AI 间留言")} ({messages.length})</span></h4>
      <div className="collab-messages">
        {messages.map((msg) => <div key={msg.id} className="collab-message-card">
          <div className="collab-message-head">
            <span className="collab-message-route">{who(msg.from)} → {who(msg.to)}</span>
            <Chip size="sm" variant="soft" color={msg.consumed ? "default" : msg.delivered ? "accent" : "warning"}>
              {msg.consumed ? t("已读") : msg.delivered ? t("已送达") : t("待投递")}
            </Chip>
          </div>
          <p className="collab-message-body">{msg.body}</p>
          <Description>{collaborationAgo(msg.created_at)}</Description>
        </div>)}
      </div>
    </section>}

    <Disclosure className="collab-more">
      <Disclosure.Heading>
        <Disclosure.Trigger className="collab-more-trigger">{t("执行记录")} ({task.attempts.length})<Disclosure.Indicator /></Disclosure.Trigger>
      </Disclosure.Heading>
      <Disclosure.Content>
        <Disclosure.Body className="collab-more-body">
          {!task.attempts.length && <Description>{t("还没有 AI 领取这个任务")}</Description>}
          {[...task.attempts].reverse().map((attempt, i) => <div key={attempt.id} className="collab-attempt">
            <Label>{t("第 {{n}} 次 · {{who}}", { n: task.attempts.length - i, who: who(attempt.assignee) })}</Label>
            <Description>{t("开始于 {{start}}，最后活动 {{last}}", { start: collaborationTime(attempt.started_at), last: collaborationTime(attempt.last_seen) })}
              {" · "}{attempt.result ? (attempt.result.failed ? t("回报没做成") : t("已回报")) : attempt.stopped ? t("已停下") : t("还在做")}</Description>
          </div>)}
          <Description>{t("任务编号")} <code>{task.id}</code></Description>
        </Disclosure.Body>
      </Disclosure.Content>
    </Disclosure>
  </div>;
}
