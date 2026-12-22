/**
 * 会话分享：认 `p2pcli://share?...` 链接，整理分享面板里要显示的几类分享。
 * 只有类型依赖，node 测试能直接加载。
 */
import type { SessionShare } from "../api";

const SHARE_LINK_PREFIX = "p2pcli://share?";
/** 链接有效期，和核心里的 INVITE_TTL_SECS 一样；读到分享列表以后用列表里的 */
const LINK_TTL_SECS = 10 * 60;

/** 从粘贴、扫到的一段话里找出会话分享链接，规则和核心的 extract_share_link 一样 */
export function extractShareLink(text: string): string | null {
  const at = text.indexOf(SHARE_LINK_PREFIX);
  if (at < 0) return null;
  const rest = text.slice(at);
  // 链接里的内容都转义过，碰到空白、引号、中文标点就是到头了
  const end = rest.search(/[^\x21-\x7e]|["'`<>]/);
  return end < 0 ? rest : rest.slice(0, end);
}

// 本机生成的、已经打开过的链接：留在剪贴板里时不再提示打开
const handled = new Set<string>();
export function markShareLinkHandled(link: string) {
  handled.add(link);
}
export function isShareLinkHandled(link: string): boolean {
  return handled.has(link);
}

/** 别的设备分享来的会话，编号写成“设备公钥-编号” */
export function isForeignSession(sessionId: string): boolean {
  return sessionId.includes("-");
}

/** 分享列表分成三类：在用的设备、现在显示的这条链接、别的还没人用的链接 */
export function splitShares(shares: SessionShare[], currentId: string | null) {
  return {
    guests: shares.filter((s) => s.guest),
    current: shares.find((s) => s.id === currentId) ?? null,
    unused: shares.filter((s) => !s.guest && s.id !== currentId),
  };
}

/** 链接还剩几秒。两台电脑的时钟可能对不上，所以只从对方那里拿有效期多长，从本机收到链接时算起 */
export function linkSecondsLeft(issuedAtMs: number, share: SessionShare | null, nowMs: number): number {
  const ttl = share?.expires_at ? share.expires_at - share.created_at : LINK_TTL_SECS;
  return Math.max(0, Math.ceil(ttl - (nowMs - issuedAtMs) / 1000));
}

/** 598 → 9:58 */
export function formatCountdown(secs: number): string {
  return `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
}
