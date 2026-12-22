import { useEffect, useState, type ReactNode } from "react";
import { ArrowLeft, ChevronRight, LoaderCircle, Monitor, Pencil, Plus, RefreshCw, Share2, SquareArrowOutUpRight, SquareTerminal, Trash2, Unplug } from "lucide-react";
import { api, pathLabel, platformLabel, type PathInfo, type RemoteInfo, type TerminalSession, type TerminalSessionSnapshot } from "../api";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty";
import { toast } from "@/components/ui/toast";
import { PlatformIcon } from "./PlatformIcon";
import { useContextMenu } from "./ContextMenu";
import { AgentIcon, AgentStateLabel } from "./Agent";
import { RemarkDialog } from "./RemarkDialog";
import { useRemarks } from "./Remarks";
import { ownerLabel, relativeTime, sessionTitles, sharedLabel, shortSessionId } from "./sessionText";
import { ClearSessionDialog } from "./ClearSessionDialog";
import type { ShareTarget } from "./SessionShareDialog";
import { t } from "@/i18n";
import type { PluginInfo } from "../plugins/api";
import type { PluginDevice } from "../plugins/PluginFrame";
import { PluginIcon } from "../plugins/PluginIcon";

export interface SessionTarget { connId: number; info: RemoteInfo; code: string | null }

/** 远程控制：在单独的窗口里看、操作这台设备的屏幕。只有 macOS、Windows 能被控制 */
export function canBeControlled(platform: string) {
  return platform === "macos" || platform === "windows";
}

export function openRemoteControl(info: { endpoint_id: string; name: string; platform: string }) {
  void api.openScreenWindow(info.endpoint_id, info.name, info.platform).catch((e) => toast.error(String(e)));
}

export function RemoteSessions({ target, local = false, snapshot, openSessions, onRefresh, onChangeSessions, onOpen, onShare, onBack, onEnded, plugins = [], renderPlugin }: {
  target: SessionTarget;
  /** 是本机自己：不显示远程控制 */
  local?: boolean;
  /** 和侧边栏、底部栏同一份会话快照，名字和 AI 状态才对得上 */
  snapshot: TerminalSessionSnapshot | undefined;
  /** 本机标签里正开着的会话 */
  openSessions: Set<string>;
  /** 马上重读一次会话 */
  onRefresh: () => void;
  /** 清除成功后同步本地列表，不等下一轮刷新 */
  onChangeSessions: (sessions: TerminalSession[]) => void;
  onOpen: (id?: string) => void;
  /** 打开会话的分享面板 */
  onShare: (share: ShareTarget) => void;
  onBack: () => void;
  onEnded: (id: string) => void;
  /** 挂在设备页的插件：有的话页面上方多一排标签 */
  plugins?: PluginInfo[];
  renderPlugin?: (plugin: PluginInfo, device: PluginDevice) => ReactNode;
}) {
  const error = snapshot?.error ?? null;
  // null 表示第一次还没读到；第一次就读失败时显示空列表和原因
  const sessions = snapshot?.sessions ?? (error ? [] : null);
  const [refreshing, setRefreshing] = useState(false);
  const [ending, setEnding] = useState<TerminalSession | null>(null);
  const [path, setPath] = useState<PathInfo | null>(null);
  const remarks = useRemarks();
  const [remarkTarget, setRemarkTarget] = useState<{ id: string; label: string; remark: string } | null>(null);
  const menu = useContextMenu();
  // 只靠分享连上的设备：只能用分享来的会话，新建、远程控制、插件都不给
  const limited = !!target.info.limited;

  // 对方能不能被远程控制（新版本、macOS 或 Windows）
  const [screenOk, setScreenOk] = useState<boolean | null>(null);
  useEffect(() => {
    if (local || limited) return;
    let stop = false;
    void api.remoteSupportsScreen(target.connId).then((ok) => { if (!stop) setScreenOk(ok); }).catch(() => {});
    return () => { stop = true; };
  }, [target.connId, local, limited]);

  // 新的一份快照到了，手动刷新就算完成
  useEffect(() => setRefreshing(false), [snapshot]);
  const refresh = () => {
    setRefreshing(true);
    onRefresh();
  };

  useEffect(() => {
    const tick = () => api.pathInfo(target.connId).then(setPath).catch(() => {});
    tick();
    const timer = window.setInterval(tick, 3000);
    return () => window.clearInterval(timer);
  }, [target.connId]);

  const end = async () => {
    const session = ending;
    if (!session || !sessions) return;
    await api.endTerminal(target.connId, session.id);
    onChangeSessions(sessions.filter((s) => s.id !== session.id));
    onEnded(session.id);
    onRefresh();
  };

  // 名字、排序和侧边栏同一套：跑着 AI 的叫 AI 的名字，别的按创建先后叫会话 1、会话 2…
  const titles = sessionTitles(sessions ?? []);
  const remarkFor = (id: string) => remarks.session(target.info.endpoint_id, id);
  const ordered = [...(sessions ?? [])].sort((a, b) => (a.created_at ?? 0) - (b.created_at ?? 0) || a.id.localeCompare(b.id));
  const { info } = target;
  const hasSessions = ordered.length > 0;
  // 设备页的标签：会话，加上每个挂在这里的插件；选中的插件没了就回到会话
  const [pluginTab, setPluginTab] = useState<string | null>(null);
  const tabPlugins = renderPlugin && !limited ? plugins : [];
  const activePlugin = tabPlugins.find((p) => p.module.id === pluginTab) ?? null;
  const pluginDevice: PluginDevice = {
    id: info.endpoint_id,
    name: info.name,
    platform: info.platform,
    status: "online",
    code: target.code ?? undefined,
    local,
  };

  return (
    <section
      className="remote-sessions-page"
      aria-labelledby="remote-sessions-title"
      // 空白处右键：新建、刷新；会话行自己的菜单先接到，不会冒泡到这里
      onContextMenu={(e) => menu.open(e, [
        ...(limited ? [] : [{ id: "new", label: t("新建会话"), icon: <Plus className="size-4" />, disabled: sessions === null, onAction: () => onOpen() }]),
        { id: "refresh", label: t("刷新会话"), icon: <RefreshCw className="size-4" />, onAction: refresh },
      ])}
    >
      {menu.element}
      <RemarkDialog
        open={!!remarkTarget}
        title={t("会话备注")}
        description={remarkTarget?.label ?? ""}
        initialValue={remarkTarget?.remark ?? ""}
        onOpenChange={(next) => !next && setRemarkTarget(null)}
        onSave={async (remark) => {
          if (!remarkTarget) return;
          await remarks.saveSession(target.info.endpoint_id, remarkTarget.id, remark);
          toast.success(t("会话备注已保存"));
        }}
      />
        <header className="remote-device">
          <Button variant="ghost" size="icon-sm" title={t("返回工作区")} aria-label={t("返回工作区")} onClick={onBack}><ArrowLeft /></Button>
          <div className="remote-device-icon">
            <PlatformIcon platform={info.platform} decorative />
          </div>
          <div className="remote-device-summary">
            <h1 id="remote-sessions-title" className="truncate text-base font-semibold">{remarks.device(info.endpoint_id) || info.name}</h1>
            <p className="remote-device-meta">
              <span className="remote-connection-state"><span className="status-dot" data-kind={path?.kind ?? "unknown"} />{t("已连接")}</span>
              <span>{pathLabel(path)}</span>
              <span className="remote-device-user">{platformLabel(info.platform)} · {info.user}</span>
            </p>
          </div>
          {!local && !limited && canBeControlled(info.platform) && (
            <Button variant="outline" size="sm" disabled={screenOk === false}
              title={screenOk === false ? t("对方的 P2PCLI 版本较旧，要更新后才能远程控制") : t("在单独的窗口里查看和操作这台设备的屏幕（只走直连）")}
              onClick={() => openRemoteControl(info)}>
              <Monitor data-icon="inline-start" />{t("远程控制")}
            </Button>
          )}
          <Button variant="ghost" size="icon-sm" title={t("刷新会话")} aria-label={t("刷新会话")} disabled={refreshing || sessions === null} onClick={refresh}>
            <RefreshCw className={refreshing ? "animate-spin" : undefined} />
          </Button>
        </header>

        {tabPlugins.length > 0 && (
          <div className="device-page-tabs" role="tablist" aria-label={t("设备页标签")}>
            <button type="button" role="tab" aria-selected={!activePlugin} className="device-page-tab" onClick={() => setPluginTab(null)}>
              <SquareTerminal aria-hidden="true" />{t("会话")}
            </button>
            {tabPlugins.map((p) => (
              <button key={p.module.id} type="button" role="tab" aria-selected={activePlugin?.module.id === p.module.id}
                className="device-page-tab" onClick={() => setPluginTab(p.module.id)}>
                <PluginIcon url={p.iconUrl} />
                <span className="truncate">{p.module.name}</span>
              </button>
            ))}
          </div>
        )}

        {activePlugin && renderPlugin ? (
          <div className="device-page-plugin">{renderPlugin(activePlugin, pluginDevice)}</div>
        ) : (
        <div className={`remote-sessions-body${hasSessions ? " has-sessions" : ""}`}>
          {hasSessions && <div className="remote-sessions-heading">
            <h2>{t("会话")} <Badge variant="secondary">{sessions?.length}</Badge></h2>
            {!limited && <Button size="sm" onClick={() => onOpen()}><Plus data-icon="inline-start" />{t("新建会话")}</Button>}
          </div>}

          {error && hasSessions && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}

          {sessions === null ? (
            <div className="remote-sessions-loading loading-state" role="status"><LoaderCircle className="animate-spin" />{t("正在读取会话…")}</div>
          ) : !hasSessions ? (
              <Empty className="session-empty">
                <EmptyHeader>
                  <EmptyMedia variant="icon" className="session-empty-icon">{error ? <Unplug /> : <SquareTerminal />}</EmptyMedia>
                  <EmptyTitle role="heading" aria-level={2}>{error ? t("暂时无法读取会话") : limited ? t("暂无会话") : t("开始一个新会话")}</EmptyTitle>
                  <EmptyDescription>{error ? t("未能获取这台设备的会话，请重试。") : limited ? t("分享给你的会话已经结束，或者对方取消了分享。") : t("这台设备暂无会话，新建一个终端开始使用。")}</EmptyDescription>
                </EmptyHeader>
                {error ? <>
                  <p className="session-empty-error" role="alert">{error}</p>
                  <Button onClick={refresh} disabled={refreshing}><RefreshCw className={refreshing ? "animate-spin" : undefined} data-icon="inline-start" />{t("重新加载")}</Button>
                </> : !limited && <>
                  <Button onClick={() => onOpen()}><Plus data-icon="inline-start" />{t("新建会话")}</Button>
                  <p className="session-empty-note">{t("关闭标签或断线后，会话仍在后台运行")}</p>
                </>}
              </Empty>
          ) : (
            <ul className="session-list">
              {ordered.map((s) => {
                const open = openSessions.has(s.id);
                const label = remarkFor(s.id).trim() || titles.get(s.id) || t("会话");
                // 刷新失败时列表留着，但旧的 AI 状态不能当成现在的
                const agent = error ? null : s.agent ?? null;
                const from = ownerLabel(s, remarks.device, local);
                const shared = sharedLabel(s);
                return (
                  <li key={s.id}>
                    <button
                      type="button"
                      className="session-row"
                      title={open ? t("切换到这个会话的标签") : t("打开这个会话")}
                      onClick={() => onOpen(s.id)}
                      onContextMenu={(e) => menu.open(e, [
                        { id: "open", label: open ? t("切换过去") : t("打开"), icon: <SquareArrowOutUpRight className="size-4" />, onAction: () => onOpen(s.id) },
                        { id: "remark", label: remarkFor(s.id).trim() ? t("修改备注") : t("添加备注"), icon: <Pencil className="size-4" />, onAction: () => setRemarkTarget({ id: s.id, label, remark: remarkFor(s.id) }) },
                        // 别人分享来的会话不能清除，也不能再分享
                        ...(local || !s.owner ? [
                          { id: "share", label: t("分享"), icon: <Share2 className="size-4" />, onAction: () => onShare({ connId: target.connId, sessionId: s.id, label }) },
                          { id: "end", label: t("清除会话"), icon: <Trash2 className="size-4" />, danger: true, separated: true, onAction: () => setEnding(s) },
                        ] : []),
                      ])}
                    >
                      <span className="session-row-icon">{s.agent ? <AgentIcon kind={s.agent.kind} className="size-4" /> : <SquareTerminal />}</span>
                      <span className="block min-w-0 flex-1">
                        <span className="flex min-w-0 items-center gap-2">
                          <span className="truncate text-sm font-medium">{label}</span>
                          {agent && <AgentStateLabel agent={agent} className="shrink-0 text-xs" />}
                          {open
                            ? <Badge variant="success">{t("已在标签中打开")}</Badge>
                            : s.attached
                              ? <Badge variant="warning">{t("其他地方正在用")}</Badge>
                              : <Badge variant="secondary">{t("后台运行")}</Badge>}
                        </span>
                        <span className="mt-0.5 block truncate text-xs text-muted-foreground">
                          {from && <>{from} · </>}
                          {shared && <>{shared} · </>}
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
          )}
        </div>
        )}
      {ending && <ClearSessionDialog key={ending.id}
        label={remarkFor(ending.id) || titles.get(ending.id) || t("这个会话")}
        onConfirm={end} onCancel={() => setEnding(null)} />}
    </section>
  );
}
