/**
 * 设备配对口令与自建中继分享口令的构建、提取和解析：
 * - `p2pcli://pair?code=设备码&pw=配对密码&id=公钥&name=设备名`
 * - `p2pcli://relay?url=...&token=...&fp=...&name=...&screen=1`
 */
export interface PairInfo {
  /** 9 位设备码；牵线服务器没连上时没有 */
  code: string | null;
  password: string;
  /** 设备公钥，设备码不在时用它连 */
  id: string;
  name: string;
}

export interface RelayShareInfo {
  url: string;
  token?: string | null;
  tls_fingerprint?: string | null;
  name?: string | null;
  allow_screen?: boolean;
  max_screen_mbps?: number | null;
  quic_port?: number | null;
}

const SCHEME = "p2pcli:";
const HOST = "pair";
const RELAY_HOST = "relay";

const RELAY_BOUNDARY_RE = /[\s"'`<>()[\]{}，。；、：！？（）【】《》“”‘’]/;

export function buildPairLink(info: PairInfo): string {
  const params = new URLSearchParams();
  if (info.code) params.set("code", info.code);
  params.set("pw", info.password);
  params.set("id", info.id);
  params.set("name", info.name);
  return `${SCHEME}//${HOST}?${params.toString()}`;
}

/** 扫出来的不是 P2PCLI 的二维码时返回 null */
export function parsePairLink(text: string): PairInfo | null {
  let url: URL;
  try {
    url = new URL(text.trim());
  } catch {
    return null;
  }
  if (url.protocol !== SCHEME || (url.hostname || url.pathname.replace(/^\/+/, "")) !== HOST) return null;
  const p = url.searchParams;
  const code = (p.get("code") ?? "").replace(/\D/g, "");
  const id = (p.get("id") ?? "").trim();
  const password = p.get("pw") ?? "";
  if (code.length !== 9 && !/^[0-9a-f]{64}$/i.test(id)) return null;
  return { code: code.length === 9 ? code : null, password, id, name: p.get("name") ?? "" };
}

/** 规范化 SHA-256 证书指纹为 64 位小写十六进制；不合法返回 null */
export function normalizeFingerprint(raw: string): string | null {
  const trimmed = raw.trim().replace(/^sha256:/i, "");
  const cleaned = trimmed.replace(/[:\-\s]/g, "").toLowerCase();
  return /^[0-9a-f]{64}$/.test(cleaned) ? cleaned : null;
}

/** 从任意文本中提取第一条 `p2pcli://relay?...` 分享口令 */
export function extractRelayLink(text: string): string | null {
  const idx = text.indexOf("p2pcli://relay");
  if (idx < 0) return null;
  const rest = text.slice(idx);
  const afterPrefix = rest.slice("p2pcli://relay".length);
  if (!afterPrefix.startsWith("?") && !afterPrefix.startsWith("/")) return null;
  let end = rest.length;
  for (let i = 0; i < rest.length; i++) {
    if (RELAY_BOUNDARY_RE.test(rest[i])) {
      end = i;
      break;
    }
  }
  return rest.slice(0, end);
}

/** 解析 `p2pcli://relay?...` 分享口令；不是有效口令时返回 null */
export function parseRelayLink(text: string): RelayShareInfo | null {
  const candidate = extractRelayLink(text) ?? text.trim();
  let url: URL;
  try {
    url = new URL(candidate);
  } catch {
    return null;
  }
  if (url.protocol !== SCHEME || (url.hostname || url.pathname.replace(/^\/+/, "")) !== RELAY_HOST) {
    return null;
  }
  const p = url.searchParams;
  const rawUrl = (p.get("url") ?? "").trim();
  if (!rawUrl) return null;
  let parsedRelayUrl: URL;
  try {
    parsedRelayUrl = new URL(rawUrl);
  } catch {
    return null;
  }
  if ((parsedRelayUrl.protocol !== "http:" && parsedRelayUrl.protocol !== "https:") || !parsedRelayUrl.hostname) {
    return null;
  }

  const rawFp = (p.get("fp") ?? "").trim();
  let tls_fingerprint: string | null = null;
  if (rawFp) {
    const norm = normalizeFingerprint(rawFp);
    if (!norm) return null;
    tls_fingerprint = norm;
  }

  const tokenRaw = (p.get("token") ?? "").trim();
  const token = tokenRaw || null;
  if (token && /[\x00-\x1f\x7f]/.test(token)) return null;

  let allow_screen = true;
  if (p.has("screen")) {
    const v = (p.get("screen") ?? "").trim().toLowerCase();
    if (v === "0" || v === "false" || v === "no" || v === "off") allow_screen = false;
    else if (v === "1" || v === "true" || v === "yes" || v === "on" || v === "") allow_screen = true;
    else return null;
  }

  let max_screen_mbps: number | null = null;
  const rawMaxMbps = (p.get("max_mbps") ?? "").trim();
  if (rawMaxMbps) {
    if (!/^\d+$/.test(rawMaxMbps)) return null;
    const n = Number(rawMaxMbps);
    if (!Number.isSafeInteger(n) || n <= 0) return null;
    max_screen_mbps = n;
  }

  let quic_port: number | null = null;
  const rawQuic = (p.get("quic_port") ?? "").trim();
  if (rawQuic) {
    if (!/^\d+$/.test(rawQuic)) return null;
    const n = Number(rawQuic);
    if (!Number.isInteger(n) || n < 0 || n > 65535) return null;
    quic_port = n;
  }

  const hostDisplay = parsedRelayUrl.hostname.replace(/^\[|\]$/g, "").replace(/\.$/, "").toLowerCase();
  const name = (p.get("name") ?? "").trim() || hostDisplay;

  return {
    url: rawUrl,
    token,
    tls_fingerprint,
    name,
    allow_screen,
    max_screen_mbps,
    quic_port,
  };
}

/** 构造 `p2pcli://relay?...` 分享口令 */
export function buildRelayLink(info: RelayShareInfo): string {
  const url = info.url.trim();
  const parsed = new URL(url);
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error("Relay URL must start with http:// or https://");
  }
  const params = new URLSearchParams();
  params.set("url", url);
  const token = info.token?.trim();
  if (token) params.set("token", token);
  const rawFp = info.tls_fingerprint?.trim();
  if (rawFp) {
    const norm = normalizeFingerprint(rawFp);
    if (!norm) throw new Error("Invalid SHA-256 fingerprint");
    params.set("fp", norm);
  }
  const name = info.name?.trim();
  if (name) params.set("name", name);
  params.set("screen", info.allow_screen === false ? "0" : "1");
  if (info.max_screen_mbps && info.max_screen_mbps > 0) {
    params.set("max_mbps", String(info.max_screen_mbps));
  }
  if (info.quic_port !== null && info.quic_port !== undefined) {
    params.set("quic_port", String(info.quic_port));
  }
  return `${SCHEME}//${RELAY_HOST}?${params.toString()}`;
}

export interface MergedRelayPoolEntry {
  id: string;
  name: string;
  url: string;
  token?: string | null;
  tls_fingerprint?: string | null;
  enabled: boolean;
  allow_screen: boolean;
  max_screen_mbps?: number | null;
  quic_port?: number | null;
}

/** 把中继 URL 规范化为 `scheme://host:port`，用于前端去重与匹配 */
export function canonicalRelayKey(raw: string): string | null {
  let u: URL;
  try {
    u = new URL(raw.trim());
  } catch {
    return null;
  }
  if (u.protocol !== "http:" && u.protocol !== "https:") return null;
  const host = u.hostname.replace(/^\[|\]$/g, "").replace(/\.$/, "").toLowerCase();
  if (!host) return null;
  const port = u.port || (u.protocol === "https:" ? "443" : "80");
  const hostPart = host.includes(":") ? `[${host}]` : host;
  return `${u.protocol}//${hostPart}:${port}`;
}

/** 将解析后的 `RelayShareInfo` 转为标准节点池条目 */
export function relayEntryFromShare(share: RelayShareInfo): MergedRelayPoolEntry {
  const url = share.url.trim();
  const key = canonicalRelayKey(url) ?? url;
  const fallbackName = (() => {
    try {
      return new URL(url).hostname.replace(/^\[|\]$/g, "").replace(/\.$/, "").toLowerCase() || url;
    } catch {
      return url;
    }
  })();
  return {
    id: key,
    name: share.name?.trim() || fallbackName,
    url,
    token: share.token?.trim() || null,
    tls_fingerprint: share.tls_fingerprint ? normalizeFingerprint(share.tls_fingerprint) : null,
    enabled: true,
    allow_screen: share.allow_screen !== false,
    max_screen_mbps: share.max_screen_mbps ?? null,
    quic_port: share.quic_port ?? null,
  };
}

/** 将节点写入（或按规范 URL 覆盖更新）节点池，返回新的不可变列表 */
export function upsertRelayEntry<T extends MergedRelayPoolEntry>(entries: readonly T[], incoming: T): T[] {
  const incomingKey = canonicalRelayKey(incoming.url) ?? incoming.url;
  const idx = entries.findIndex((e) => (canonicalRelayKey(e.url) ?? e.url) === incomingKey || e.id === incoming.id);
  if (idx >= 0) {
    return entries.map((e, i) => (i === idx ? { ...incoming, id: e.id || incoming.id } : e));
  }
  return [...entries, incoming];
}
