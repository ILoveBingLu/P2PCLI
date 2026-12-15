/** 远控短断线定格最后一帧 + 无感后台重连决策与退避曲线（纯逻辑，零 UI 依赖）。 */

export const RECONNECT_BACKOFF_MS = [1000, 2000, 3000, 5000, 8000, 10_000] as const;
export const MAX_AUTO_RECONNECT_ATTEMPTS = 12;

export interface ReconnectUiState {
  active: boolean;
  attempt: number;
  retrying: boolean;
  lastError: string | null;
}

export const INITIAL_RECONNECT_STATE: ReconnectUiState = {
  active: false,
  attempt: 0,
  retrying: false,
  lastError: null,
};

/** 区分可恢复的网络波动/睡眠唤醒掉线，与用户主动结束、权限拒绝、中继受限等终止型原因 */
export function isTransientDisconnect(reason: string | null | undefined): boolean {
  if (!reason) return false;
  const trimmed = reason.trim();
  if (!trimmed) return false;
  const lower = trimmed.toLowerCase();
  if (
    lower.startsWith("denied:") ||
    lower.startsWith("permission:") ||
    lower.startsWith("relay:") ||
    lower.startsWith("capture_zero_frame:")
  ) {
    return false;
  }
  if (
    lower.includes("没有允许查看") ||
    lower.includes("denied") ||
    lower.includes("bad password") ||
    lower.includes("need password") ||
    lower.includes("配对密码") ||
    lower.includes("不支持远程画面") ||
    lower.includes("非已知或受信") ||
    lower.includes("本机的人点了断开") ||
    lower.includes("已停止查看") ||
    lower.includes("已断开对方看画面") ||
    lower.includes("持续 0 帧")
  ) {
    return false;
  }
  return true;
}

export function computeReconnectDelayMs(attempt: number): number {
  const safe = Number.isFinite(attempt) ? Math.trunc(attempt) : 0;
  const idx = Math.max(0, Math.min(RECONNECT_BACKOFF_MS.length - 1, safe));
  return RECONNECT_BACKOFF_MS[idx];
}

export function shouldFreezeLastFrame(
  seamlessEnabled: boolean,
  hasDecodedFrame: boolean,
  transient: boolean,
): boolean {
  return Boolean(seamlessEnabled && hasDecodedFrame && transient);
}
