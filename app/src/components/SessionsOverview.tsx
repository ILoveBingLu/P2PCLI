import { useMemo, useState } from "react";
import { ChevronRight, Monitor, Pencil, Plus, RefreshCw, SquareArrowOutUpRight, SquareTerminal, Trash2 } from "lucide-react";
import { Tabs } from "@heroui/react";
import { api, type NearbyDevice, type Overview, type PathInfo, type TerminalSession, type TerminalSessionSnapshot } from "../api";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty";
import { toast } from "@/components/ui/toast";
import { PlatformIcon } from "./PlatformIcon";
import { AgentIcon, AgentStateLabel } from "./Agent";
import { RemarkDialog } from "./RemarkDialog";
import { useRemarks } from "./Remarks";
import { useContextMenu } from "./ContextMenu";
import { ClearSessionDialog } from "./ClearSessionDialog";
import { canBeControlled, openRemoteControl, type SessionTarget } from "./RemoteSessions";
import { ownerLabel, relativeTime, sessionTitles, shortSessionId } from "./sessionText";
import { t } from "@/i18n";

type FilterKind = "all" | "ai" | "waiting";

interface DeviceGroup {
  endpointId: string;
  name: string;
  platform: string;
  local: boolean;
  online: boolean;
  connected: boolean;
  code: string | null;
  target: SessionTarget | null;
  sessions: TerminalSession[];
  error: string | null;
  live: boolean;
}

/**
 * 顶部「会话」Tab 的默认视图：汇总本机和各台电脑上的会话，按设备分组，
 * 支持按 全部 / AI / 等你确认 筛选；点任意会话直接打开或自动连上后打开。
 */
export function SessionsOverview({
  ov,
  liveSessions,
  targets,
  paths,
  openSessionsByDevice,
  busy,
  onOpenSession,
  onShowSessions,
  onConnect,
  onConnectLan,
  onPendingOpen,
  onRefresh,
  onChangeSessions,
  onEnded,
  onGoDevices,
}: {
  ov: Overview | null;
  liveSessions: Record<number, TerminalSessionSnapshot>;
  targets: Map<string, SessionTarget>;
  paths: Record<number, PathInfo>;
  openSessionsByDevice: Map<string, Set<string>>;
  busy: boolean;
  onOpenSession: (target: SessionTarget, sessionId?: string) => void;
  onShowSessions: (target: SessionTarget) => void;
  onConnect: (code: string) => void;
  onConnectLan: (device: NearbyDevice) => void;
  onPendingOpen: (endpointId: string, sessionId: string | null) => void;
  onRefresh: () => void;
  onChangeSessions: (connId: number, sessions: TerminalSession[]) => void;
  onEnded: (endpointId: string, sessionId: string) => void;
  onGoDevices: () => void;
}) {
  const remarks = useRemarks();
  const menu = useContextMenu();
  const [filter, setFilter] = useState<FilterKind>("all");
  const [refreshing, setRefreshing] = useState(false);
  const [remarkTarget, setRemarkTarget] = useState<{ endpointId: string; id: string; label: string; remark: string } | null>(null);
  const [ending, setEnding] = useState<{ connId: number; endpointId: string; session: TerminalSession; label: string } | null>(null);

  const groups = useMemo<DeviceGroup[]>(() => {
    const out: DeviceGroup[] = [];
    const seen = new Set<string>();
    const lanOnline = new Set((ov?.nearby ?? []).filter((d) => d.online).map((d) => d.endpoint_id));
    const statusMap = new Map((ov?.devices ?? []).map((d) => [d.endpoint_id, d]));

    // 1. 本机
    if (ov?.local) {
      const { conn_id, info } = ov.local;
      const snap = liveSessions[conn_id];
      const list = snap?.sessions ?? [];
      seen.add(info.endpoint_id);
      out.push({
        endpointId: info.endpoint_id,
        name: remarks.device(info.endpoint_id) || info.name,
        platform: info.platform,
        local: true,
        online: true,
        connected: true,
        code: null,
        target: { connId: conn_id, info, code: null },
        sessions: list,
        error: snap?.error ?? null,
        live: true,
      });
    }

    // 2. 已连接的远程设备
    for (const [eid, target] of targets.entries()) {
      if (seen.has(eid)) continue;
      seen.add(eid);
      const snap = liveSessions[target.connId];
      const cached = statusMap.get(eid);
      out.push({
        endpointId: eid,
        name: remarks.device(eid) || target.info.name,
        platform: target.info.platform,
        local: false,
        online: true,
        connected: true,
        code: target.code,
        target,
        sessions: snap?.sessions ?? cached?.sessions ?? [],
        error: snap?.error ?? null,
        live: snap !== undefined,
      });
    }

    // 3. 未连接但在后台探测/记住会话的设备
    for (const d of ov?.recent ?? []) {
      if (seen.has(d.endpoint_id)) continue;
      const status = statusMap.get(d.endpoint_id);
      const list = status?.sessions ?? [];
      if (list.length === 0) continue;
      seen.add(d.endpoint_id);
      const online = lanOnline.has(d.endpoint_id) || status?.state === "online";
      out.push({
        endpointId: d.endpoint_id,
        name: remarks.device(d.endpoint_id) || d.name,
        platform: d.platform,
        local: false,
        online,
        connected: false,
        code: d.code || null,
        target: null,
        sessions: list,
        error: null,
        live: status?.sessions_live ?? false,
      });
    }

    return out;
  }, [ov, liveSessions, targets, remarks]);

  const counts = useMemo(() => {
    let total = 0;
    let ai = 0;
    let waiting = 0;
    for (const g of groups) {
      for (const s of g.sessions) {
        total++;
        if (s.agent) {
          ai++;
          if (s.agent.state === "waiting" || s.agent.unchanged_for != null) waiting++;
        }
      }
    }
    return { total, ai, waiting };
  }, [groups]);

  const filtered = useMemo(() => {
    const match = (s: TerminalSession) => {
      if (filter === "ai") return !!s.agent;
      if (filter === "waiting") return !!s.agent && (s.agent.state === "waiting" || s.agent.unchanged_for != null);
      return true;
    };
    return groups
      .map((g) => ({
        ...g,
        sessions: [...g.sessions]
          .filter(match)
          .sort((a, b) => {
            const rank = (x: TerminalSession) => {
              if (x.agent?.state === "waiting") return 0;
              if (x.agent?.unchanged_for != null) return 1;
              if (x.agent?.state === "working") return 2;
              if (x.agent) return 3;
              return 4;
            };
            const diff = rank(a) - rank(b);
            return diff !== 0 ? diff : (b.created_at ?? 0) - (a.created_at ?? 0);
          }),
      }))
      .filter((g) => g.sessions.length > 0);
  }, [groups, filter]);

  const openOrConnect = (g: DeviceGroup, sessionId?: string) => {
    if (g.target) {
      onOpenSession(g.target, sessionId);
      return;
    }
    if (busy) return;
    onPendingOpen(g.endpointId, sessionId ?? null);
    const lanOnline = (ov?.nearby ?? []).some((d) => d.endpoint_id === g.endpointId && d.online);
    if (lanOnline || !g.code) {
      onConnectLan({ endpoint_id: g.endpointId, name: g.name, platform: g.platform, online: true });
    } else {
      onConnect(g.code);
    }
  };

  const confirmEnd = async () => {
    const item = ending;
    if (!item) return;
    const current = liveSessions[item.connId]?.sessions ?? [];
    await api.endTerminal(item.connId, item.session.id);
    onChangeSessions(item.connId, current.filter((s) => s.id !== item.session.id));
    onEnded(item.endpointId, item.session.id);
    onRefresh();
  };

  const localTarget = ov?.local ? { connId: ov.local.conn_id, info: ov.local.info, code: null } : null;

  return (
    <div className="welcome-scroll">
      <section className="sessions-overview" aria-labelledby="sessions-overview-title">
        {menu.element}
        <RemarkDialog
          open={!!remarkTarget}
          title={t("会话备注")}
          description={remarkTarget?.label ?? ""}
          initialValue={remarkTarget?.remark ?? ""}
          onOpenChange={(next) => !next && setRemarkTarget(null)}
          onSave={async (remark) => {
            if (!remarkTarget) return;
            await remarks.saveSession(remarkTarget.endpointId, remarkTarget.id, remark);
            toast.success(t("会话备注已保存"));
          }}
        />
        {ending && (
          <ClearSessionDialog
            key={ending.session.id}
            label={ending.label}
            onConfirm={confirmEnd}
            onCancel={() => setEnding(null)}
          />
        )}

        <header className="home-devices-head">
          <div className="flex flex-wrap items-center gap-2">
            <h2 id="sessions-overview-title">{t("会话")}</h2>
            {counts.total > 0 && <Badge variant="secondary">{counts.total}</Badge>}
            <Button
              variant="ghost"
              size="icon-sm"
              className="text-muted-foreground"
              isDisabled={refreshing}
              aria-label={t("刷新会话")}
              title={t("刷新会话")}
              onPress={() => {
                onRefresh();
                setRefreshing(true);
                window.setTimeout(() => setRefreshing(false), 1500);
              }}
            >
              <RefreshCw className={refreshing ? "animate-spin" : undefined} />
            </Button>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Tabs
              className="sessions-filter-tabs"
              selectedKey={filter}
              onSelectionChange={(key) => setFilter(key === "ai" || key === "waiting" ? key : "all")}
            >
              <Tabs.ListContainer>
                <Tabs.List aria-label={t("筛选会话")}>
                  <Tabs.Tab id="all">
                    {t("全部")}
                    <Tabs.Indicator />
                  </Tabs.Tab>
                  <Tabs.Tab id="ai">
                    <span>AI{counts.ai > 0 ? ` ${counts.ai}` : ""}</span>
                    <Tabs.Indicator />
                  </Tabs.Tab>
                  <Tabs.Tab id="waiting">
                    <span className="inline-flex items-center gap-1.5">
                      {counts.waiting > 0 && <span className="sessions-waiting-dot" aria-hidden="true" />}
                      {t("等你确认")}{counts.waiting > 0 ? ` ${counts.waiting}` : ""}
                    </span>
                    <Tabs.Indicator />
                  </Tabs.Tab>
                </Tabs.List>
              </Tabs.ListContainer>
            </Tabs>
            {localTarget && (
              <Button size="sm" onClick={() => onOpenSession(localTarget)}>
                <Plus data-icon="inline-start" />
                {t("新建会话")}
              </Button>
            )}
          </div>
        </header>

        {filtered.length === 0 ? (
          <Empty className="session-empty">
            <EmptyHeader>
              <EmptyMedia variant="icon" className="session-empty-icon">
                <SquareTerminal />
              </EmptyMedia>
              <EmptyTitle role="heading" aria-level={3}>
                {filter === "waiting"
                  ? t("没有等待确认的会话")
                  : filter === "ai"
                    ? t("当前没有运行中的 AI 会话")
                    : t("还没有活跃会话")}
              </EmptyTitle>
              <EmptyDescription>
                {filter !== "all"
                  ? t("切换到“全部”查看所有设备的终端会话。")
                  : t("在本机新建一个终端，或者前往“设备”连接远程电脑。")}
              </EmptyDescription>
            </EmptyHeader>
            <EmptyContent>
              <div className="flex flex-wrap items-center justify-center gap-2">
                {filter !== "all" ? (
                  <Button variant="secondary" onClick={() => setFilter("all")}>{t("查看全部")}</Button>
                ) : (
                  <>
                    {localTarget && (
                      <Button onClick={() => onOpenSession(localTarget)}>
                        <Plus data-icon="inline-start" />
                        {t("新建会话")}
                      </Button>
                    )}
                    <Button variant="outline" onClick={onGoDevices}>{t("前往设备")}</Button>
                  </>
                )}
              </div>
            </EmptyContent>
          </Empty>
        ) : (
          <div className="sessions-groups">
            {filtered.map((g) => {
              const titles = sessionTitles(g.sessions);
              const openSet = openSessionsByDevice.get(g.endpointId) ?? new Set<string>();
              const pathKind = g.target ? (paths[g.target.connId]?.kind ?? "unknown") : (g.online ? "direct" : "off");
              return (
                <div key={g.endpointId} className="sessions-group-card">
                  <div className="sessions-group-head">
                    <div className="flex min-w-0 items-center gap-2">
                      <PlatformIcon platform={g.platform} decorative />
                      <span className="truncate text-sm font-semibold">{g.name}</span>
                      {g.local && <Badge variant="secondary">{t("本机")}</Badge>}
                      <span className="status-dot" data-kind={g.local ? "local" : pathKind} />
                      <span className="text-xs text-muted-foreground">{g.sessions.length}</span>
                    </div>
                    <div className="flex items-center gap-1">
                      {!g.local && g.target && canBeControlled(g.platform) && (
                        <Button
                          variant="ghost"
                          size="icon-sm"
                          aria-label={t("远程控制")}
                          title={t("远程控制")}
                          onClick={() => openRemoteControl({ endpoint_id: g.endpointId, name: g.name, platform: g.platform })}
                        >
                          <Monitor />
                        </Button>
                      )}
                      {g.target && (
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => onShowSessions(g.target!)}
                        >
                          {t("管理")}
                        </Button>
                      )}
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={!g.target && busy}
                        onClick={() => openOrConnect(g)}
                      >
                        <Plus data-icon="inline-start" />
                        {t("新建会话")}
                      </Button>
                    </div>
                  </div>
                  <ul className="session-list">
                    {g.sessions.map((s) => {
                      const isOpen = openSet.has(s.id);
                      const remark = remarks.session(g.endpointId, s.id).trim();
                      const label = remark || titles.get(s.id) || t("会话");
                      const agent = g.error ? null : s.agent ?? null;
                      const from = ownerLabel(s, remarks.device);
                      return (
                        <li key={s.id}>
                          <button
                            type="button"
                            className="session-row"
                            title={isOpen ? t("切换到这个会话的标签") : t("打开这个会话")}
                            onClick={() => openOrConnect(g, s.id)}
                            onContextMenu={(e) => menu.open(e, [
                              { id: "open", label: isOpen ? t("切换过去") : t("打开"), icon: <SquareArrowOutUpRight className="size-4" />, onAction: () => openOrConnect(g, s.id) },
                              { id: "remark", label: remark ? t("修改备注") : t("添加备注"), icon: <Pencil className="size-4" />, onAction: () => setRemarkTarget({ endpointId: g.endpointId, id: s.id, label, remark }) },
                              ...(g.target ? [{
                                id: "end",
                                label: t("清除会话"),
                                icon: <Trash2 className="size-4" />,
                                danger: true,
                                separated: true,
                                onAction: () => setEnding({ connId: g.target!.connId, endpointId: g.endpointId, session: s, label }),
                              }] : []),
                            ])}
                          >
                            <span className="session-row-icon">
                              {s.agent ? <AgentIcon kind={s.agent.kind} className="size-4" /> : <SquareTerminal />}
                            </span>
                            <span className="block min-w-0 flex-1">
                              <span className="flex min-w-0 items-center gap-2">
                                <span className="truncate text-sm font-medium">{label}</span>
                                {agent && <AgentStateLabel agent={agent} className="shrink-0 text-xs" />}
                                {isOpen
                                  ? <Badge variant="success">{t("已在标签中打开")}</Badge>
                                  : s.attached
                                    ? <Badge variant="warning">{t("其他地方正在用")}</Badge>
                                    : <Badge variant="secondary">{t("后台运行")}</Badge>}
                              </span>
                              <span className="mt-0.5 block truncate text-xs text-muted-foreground">
                                {from && <>{from} · </>}
                                <span className="font-mono">{shortSessionId(s.id)}</span>
                                {s.created_at ? t(" · {{value}}创建", { value: relativeTime(s.created_at) }) : ""}
                              </span>
                            </span>
                            <ChevronRight className="session-row-chevron" aria-hidden="true" />
                          </button>
                        </li>
                      );
                    })}
                  </ul>
                </div>
              );
            })}
          </div>
        )}
      </section>
    </div>
  );
}
