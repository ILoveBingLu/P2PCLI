import type { RemoteInfo } from "../api";

export interface TabLike {
  key: number;
  connId: number;
  info: RemoteInfo;
  code: string | null;
  state: "opening" | "open" | "exited" | "closed";
}

export interface SessionTargetLike {
  connId: number;
  info: RemoteInfo;
  code: string | null;
}

export interface TabClosePlan {
  shouldDisconnect: boolean;
  nextSessionTarget: SessionTargetLike | null;
  refreshSessions: boolean;
}

/**
 * 关闭终端标签后的去向与连接处理：
 * - 若关闭后工作区没有别的标签，且当前不是在查看别的设备的会话列表、被关闭标签所在连接仍可用（或为本机），
 *   保留这条连接并切回该设备的【会话列表】，避免直接退回设备首页；
 * - 否则维持原有 sessionTarget，并在没有其它标签/会话页占用时断开连接。
 */
export function planTabClose({
  closedTab,
  remainingTabs,
  currentSessionTarget,
  localConnId,
}: {
  closedTab: TabLike | undefined;
  remainingTabs: TabLike[];
  currentSessionTarget: SessionTargetLike | null;
  localConnId: number | null | undefined;
}): TabClosePlan {
  if (
    remainingTabs.length === 0 &&
    !currentSessionTarget &&
    closedTab &&
    (closedTab.state !== "closed" || closedTab.connId === localConnId)
  ) {
    return {
      shouldDisconnect: false,
      nextSessionTarget: {
        connId: closedTab.connId,
        info: closedTab.info,
        code: closedTab.code,
      },
      refreshSessions: true,
    };
  }
  return {
    shouldDisconnect: Boolean(
      closedTab &&
        !remainingTabs.some((other) => other.connId === closedTab.connId) &&
        currentSessionTarget?.connId !== closedTab.connId,
    ),
    nextSessionTarget: currentSessionTarget,
    refreshSessions: false,
  };
}
