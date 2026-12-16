// P2PCLI 牵线服务的 Cloudflare Workers 版（WebSocket）。
// 协议和 Rust 版完全一样，见 crates/core/src/rdv_ws.rs：
// - 连接时请求头 x-p2pcli-auth 带 `设备公钥.时间戳.签名`，签的是 `p2pcli-rdv-ws-v1|主机名|设备公钥|时间戳`
// - 设备发 {"id":1,"req":{...}}，回 {"id":1,"resp":{...}}，主动推送 {"push":{...}}
// 所有设备连到同一个 Durable Object，设备码存在它自带的 SQLite 里。终端数据不经过这里。

import { DurableObject } from "cloudflare:workers";

interface Env {
  RDV: DurableObjectNamespace<Rendezvous>;
  /** Cloudflare Realtime TURN 的密钥（后台“TURN Server”里建），用 wrangler secret 或后台的“加密变量”配；没配就不发 TURN 凭据 */
  TURN_KEY_ID?: string;
  TURN_API_TOKEN?: string;
}

/** TURN 凭据有效期（秒）、剩不到多久就换一组、全局每分钟最多问 Cloudflare 几次：和 Rust 版（crates/server/src/turn.rs）一致 */
const TURN_TTL = 6 * 3600;
const TURN_MIN_LEFT = 2 * 3600;
const TURN_PER_MINUTE = 60;

interface IceServer {
  urls: string[];
  username?: string;
  credential?: string;
}

const WS_PATH = "/v1/ws";
/** 转发生成 TURN 凭据：/v1/turn-proxy/keys/<Key ID>/credentials/generate-ice-servers */
const TURN_PROXY = /^\/v1\/turn-proxy\/keys\/([0-9a-f]{32})\/credentials\/generate-ice-servers$/;
const AUTH_HEADER = "x-p2pcli-auth";
/** 鉴权时间戳允许的偏差（秒） */
const AUTH_MAX_SKEW = 300;
/** 每台设备每分钟最多查几次设备码（含请求发包），防被人挨个试 */
const LOOKUPS_PER_MINUTE = 20;
/** 转给被连方的地址最多几个 */
const MAX_PUNCH_ADDRS = 6;
/** Worker 把 Cloudflare 查到的归属地转给 Durable Object 用的请求头（客户端自己带的会被盖掉） */
const GEO_HEADER = "x-p2pcli-geo";

export default {
  async fetch(req: Request, env: Env): Promise<Response> {
    const url = new URL(req.url);
    if (url.pathname === WS_PATH) {
      if (req.headers.get("upgrade")?.toLowerCase() !== "websocket") {
        return new Response("这里只接 WebSocket\n", { status: 426 });
      }
      // 归属地只有入口 Worker 的 request.cf 里有，转给 Durable Object
      const fwd = new Request(req);
      fwd.headers.set(GEO_HEADER, JSON.stringify(cfGeo(req.cf as IncomingRequestCfProperties | undefined)));
      return env.RDV.get(env.RDV.idFromName("global")).fetch(fwd);
    }
    if (url.pathname === "/") {
      return new Response("P2PCLI 牵线服务\n", { headers: { "content-type": "text/plain; charset=utf-8" } });
    }
    // 国内的自建牵线服务器连不上 rtc.live.cloudflare.com：经这里转发“生成 TURN 临时凭据”这一个接口。
    // 这里不存密钥，调用方自己带 TURN 令牌（Authorization 头），没有令牌的转过去也只会被 Cloudflare 拒绝
    const turn = url.pathname.match(TURN_PROXY);
    if (turn && req.method === "POST") {
      return fetch(`https://rtc.live.cloudflare.com/v1/turn/keys/${turn[1]}/credentials/generate-ice-servers`, {
        method: "POST",
        headers: { Authorization: req.headers.get("authorization") ?? "", "Content-Type": "application/json" },
        body: await req.text(),
      });
    }
    return new Response("not found\n", { status: 404 });
  },
} satisfies ExportedHandler<Env>;

function hexToBytes(s: string): Uint8Array {
  const out = new Uint8Array(s.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(s.slice(i * 2, i * 2 + 2), 16);
  return out;
}

/** 验鉴权头，成功返回设备公钥（64 位小写十六进制） */
async function verifyAuth(header: string, host: string, now: number): Promise<string> {
  const parts = header.trim().split(".");
  if (parts.length !== 3) throw new Error("鉴权头格式不对");
  const [id, tsText, sig] = parts;
  if (!/^[0-9a-f]{64}$/.test(id)) throw new Error("设备公钥格式不对");
  if (!/^[0-9]+$/.test(tsText)) throw new Error("时间戳格式不对");
  const ts = Number(tsText);
  if (Math.abs(now - ts) > AUTH_MAX_SKEW) throw new Error("时间戳过期，检查两边的系统时间");
  if (!/^[0-9a-f]{128}$/.test(sig)) throw new Error("签名格式不对");
  const key = await crypto.subtle.importKey("raw", hexToBytes(id), { name: "Ed25519" }, false, ["verify"]);
  const msg = new TextEncoder().encode(`p2pcli-rdv-ws-v1|${host.toLowerCase()}|${id}|${ts}`);
  if (!(await crypto.subtle.verify({ name: "Ed25519" }, key, hexToBytes(sig), msg))) throw new Error("签名不对");
  return id;
}

/** 只认像样的 IPv4 / IPv6 文本，别的一律当没有 */
function clientIp(raw: string | null): string | null {
  const ip = raw?.trim() ?? "";
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(ip)) return ip;
  if (/^[0-9a-fA-F:.]+$/.test(ip) && ip.includes(":") && ip.length <= 45) return ip;
  return null;
}

/** IP 归属地，城市一级，和 Rust 版的 GeoLoc 一样 */
interface GeoLoc {
  country: string;
  region?: string;
  city?: string;
  lat: number;
  lng: number;
}

/** Cloudflare 按客户端 IP 查到的归属地；没有坐标就是 null */
function cfGeo(cf: IncomingRequestCfProperties | undefined): GeoLoc | null {
  const lat = Number(cf?.latitude);
  const lng = Number(cf?.longitude);
  const country = typeof cf?.country === "string" ? cf.country : "";
  if (!country || !Number.isFinite(lat) || !Number.isFinite(lng) || Math.abs(lat) > 90 || Math.abs(lng) > 180) return null;
  const loc: GeoLoc = { country: clean(country, 48), lat, lng };
  if (typeof cf?.region === "string" && cf.region) loc.region = clean(cf.region, 48);
  if (typeof cf?.city === "string" && cf.city) loc.city = clean(cf.city, 48);
  return loc;
}

/** 设备码统一成 9 位数字，用户输入时的空格、横杠都去掉 */
function normalizeCode(input: unknown): string | null {
  if (typeof input !== "string" || !/^[0-9\s-]+$/.test(input)) return null;
  const digits = input.replace(/\D/g, "");
  return digits.length === 9 ? digits : null;
}

/** 对方报的名字要显示在别人的弹窗里，去掉控制字符并限长 */
function clean(s: unknown, max: number): string {
  return (typeof s === "string" ? s : "").replace(/\p{Cc}/gu, "").slice(0, max);
}

/** 每条 WebSocket 上记的东西，Durable Object 休眠后也还在 */
interface Attachment {
  id: string;
  registered: boolean;
  addr: unknown;
  lookups: number[];
  /** Cloudflare 看到的客户端公网 IP（cf-connecting-ip），给 reflect 用；老连接上没有 */
  ip?: string | null;
  /** Cloudflare 查到的归属地，给 locate 用；老连接上没有 */
  geo?: GeoLoc | null;
}

type Resp =
  | { t: "registered"; code: string }
  | { t: "ok" }
  | { t: "found"; endpoint_id: string; name: string; platform: string; online: boolean; addr: unknown }
  | { t: "not_found" }
  | { t: "reflected"; addr: string }
  | { t: "located"; loc: GeoLoc | null }
  | { t: "ice_servers"; servers: IceServer[]; ttl: number }
  | { t: "error"; message: string };

export class Rendezvous extends DurableObject<Env> {
  private sql: SqlStorage;
  /** 发过的 TURN 凭据：设备 → (凭据, 过期时间毫秒)；Durable Object 被回收时丢了也没关系，再要一组 */
  private turnCache = new Map<string, { servers: IceServer[]; expires: number }>();
  private turnRecent: number[] = [];

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec(`CREATE TABLE IF NOT EXISTS devices (
      endpoint_id TEXT PRIMARY KEY,
      code TEXT NOT NULL UNIQUE,
      name TEXT NOT NULL,
      platform TEXT NOT NULL,
      created_at INTEGER NOT NULL,
      last_seen INTEGER NOT NULL
    )`);
  }

  async fetch(req: Request): Promise<Response> {
    let id: string;
    try {
      id = await verifyAuth(req.headers.get(AUTH_HEADER) ?? "", new URL(req.url).host, Math.floor(Date.now() / 1000));
    } catch (e) {
      return new Response(`${(e as Error).message}\n`, { status: 401 });
    }
    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);
    // 用设备公钥打标签，之后按公钥找它的连接
    this.ctx.acceptWebSocket(server, [id]);
    const ip = clientIp(req.headers.get("cf-connecting-ip"));
    let geo: GeoLoc | null = null;
    try {
      geo = JSON.parse(req.headers.get(GEO_HEADER) ?? "null");
    } catch {
      geo = null;
    }
    server.serializeAttachment({ id, registered: false, addr: null, lookups: [], ip, geo } satisfies Attachment);
    return new Response(null, { status: 101, webSocket: client });
  }

  async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    if (typeof message !== "string") return;
    let frame: { id?: unknown; req?: Record<string, unknown> };
    try {
      frame = JSON.parse(message);
    } catch {
      return;
    }
    if (typeof frame.id !== "number" || !frame.req || typeof frame.req !== "object") return;
    let resp: Resp;
    try {
      resp = frame.req.t === "ice_servers" ? await this.iceServers(ws) : this.handle(ws, frame.req);
    } catch (e) {
      console.error("处理请求出错", e);
      resp = { t: "error", message: "服务器出错" };
    }
    ws.send(JSON.stringify({ id: frame.id, resp }));
  }

  async webSocketClose(ws: WebSocket, code: number, reason: string): Promise<void> {
    ws.close(code, reason);
  }

  /** 远程画面打洞失败时兜底用的 TURN 临时凭据。长期密钥只在这里，客户端拿到的几小时后过期 */
  private async iceServers(ws: WebSocket): Promise<Resp> {
    const { TURN_KEY_ID: keyId, TURN_API_TOKEN: token } = this.env;
    if (!keyId || !token) return { t: "ice_servers", servers: [], ttl: 0 };
    const att = ws.deserializeAttachment() as Attachment;
    const now = Date.now();
    const cached = this.turnCache.get(att.id);
    if (cached && cached.expires - now > TURN_MIN_LEFT * 1000) {
      return { t: "ice_servers", servers: cached.servers, ttl: Math.floor((cached.expires - now) / 1000) };
    }
    this.turnRecent = this.turnRecent.filter((t) => now - t < 60_000);
    if (this.turnRecent.length >= TURN_PER_MINUTE) return { t: "error", message: "TURN 凭据要得太频繁，稍后再试" };
    this.turnRecent.push(now);
    const res = await fetch(`https://rtc.live.cloudflare.com/v1/turn/keys/${keyId}/credentials/generate-ice-servers`, {
      method: "POST",
      headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
      body: JSON.stringify({ ttl: TURN_TTL }),
    });
    if (!res.ok) {
      console.warn("Cloudflare 拒绝发 TURN 凭据", res.status, (await res.text()).slice(0, 200));
      return { t: "error", message: `Cloudflare 拒绝发 TURN 凭据（${res.status}）` };
    }
    const body = (await res.json()) as { iceServers?: { urls: string | string[]; username?: string; credential?: string }[] };
    const servers: IceServer[] = (body.iceServers ?? []).map((s) => ({
      urls: Array.isArray(s.urls) ? s.urls : [s.urls],
      ...(s.username ? { username: s.username } : {}),
      ...(s.credential ? { credential: s.credential } : {}),
    }));
    for (const [id, v] of this.turnCache) if (v.expires <= now) this.turnCache.delete(id);
    this.turnCache.set(att.id, { servers, expires: now + TURN_TTL * 1000 });
    return { t: "ice_servers", servers, ttl: TURN_TTL };
  }

  /** 这台设备当前登记着的连接；没有就是不在线 */
  private online(id: string): WebSocket | undefined {
    return this.ctx.getWebSockets(id).find((w) => (w.deserializeAttachment() as Attachment).registered);
  }

  private allowLookup(ws: WebSocket, att: Attachment): boolean {
    const now = Date.now();
    att.lookups = att.lookups.filter((t) => now - t < 60_000);
    if (att.lookups.length >= LOOKUPS_PER_MINUTE) return false;
    att.lookups.push(now);
    ws.serializeAttachment(att);
    return true;
  }

  private handle(ws: WebSocket, req: Record<string, unknown>): Resp {
    const att = ws.deserializeAttachment() as Attachment;
    const now = Math.floor(Date.now() / 1000);
    switch (req.t) {
      case "register": {
        const name = clean(req.name, 48);
        const platform = clean(req.platform, 16);
        const row = this.sql.exec<{ code: string }>("SELECT code FROM devices WHERE endpoint_id = ?", att.id).toArray()[0];
        let code = row?.code;
        if (code) {
          this.sql.exec("UPDATE devices SET name = ?, platform = ?, last_seen = ? WHERE endpoint_id = ?", name, platform, now, att.id);
        } else {
          for (let i = 0; i < 20 && !code; i++) {
            const candidate = String(100_000_000 + Math.floor(Math.random() * 900_000_000));
            const r = this.sql.exec(
              "INSERT OR IGNORE INTO devices (endpoint_id, code, name, platform, created_at, last_seen) VALUES (?, ?, ?, ?, ?, ?)",
              att.id, candidate, name, platform, now, now,
            );
            if (r.rowsWritten === 1) code = candidate;
          }
          if (!code) return { t: "error", message: "发设备码失败" };
        }
        // 同一台设备重连了，旧的登记连接关掉；没登记的是临时查询用的，别动
        for (const other of this.ctx.getWebSockets(att.id)) {
          if (other !== ws && (other.deserializeAttachment() as Attachment).registered) {
            other.close(4000, "这台设备在别处重新登记了");
          }
        }
        att.registered = true;
        ws.serializeAttachment(att);
        return { t: "registered", code };
      }
      case "addr": {
        const addr = req.addr as { id?: unknown } | undefined;
        if (!addr || addr.id !== att.id) return { t: "error", message: "只能报告自己的地址" };
        if (!att.registered) return { t: "error", message: "请先登记" };
        att.addr = addr;
        ws.serializeAttachment(att);
        this.sql.exec("UPDATE devices SET last_seen = ? WHERE endpoint_id = ?", now, att.id);
        return { t: "ok" };
      }
      case "lookup": {
        if (!this.allowLookup(ws, att)) return { t: "error", message: "查询太频繁，请稍后再试" };
        const code = normalizeCode(req.code);
        if (!code) return { t: "not_found" };
        const row = this.sql
          .exec<{ endpoint_id: string; name: string; platform: string }>(
            "SELECT endpoint_id, name, platform FROM devices WHERE code = ?",
            code,
          )
          .toArray()[0];
        if (!row) return { t: "not_found" };
        const target = this.online(row.endpoint_id);
        const addr = target ? (target.deserializeAttachment() as Attachment).addr : null;
        return { t: "found", endpoint_id: row.endpoint_id, name: row.name, platform: row.platform, online: !!target, addr };
      }
      case "punch": {
        if (!this.allowLookup(ws, att)) return { t: "error", message: "查询太频繁，请稍后再试" };
        const code = normalizeCode(req.code);
        if (!code) return { t: "not_found" };
        const row = this.sql.exec<{ endpoint_id: string }>("SELECT endpoint_id FROM devices WHERE code = ?", code).toArray()[0];
        if (!row) return { t: "not_found" };
        const target = this.online(row.endpoint_id);
        if (!target) return { t: "error", message: "对方不在线" };
        // 只转 IPv6 地址，Rust 那边写成 "[地址]:端口"
        const addrs = (Array.isArray(req.addrs) ? req.addrs : [])
          .filter((a): a is string => typeof a === "string" && a.startsWith("["))
          .slice(0, MAX_PUNCH_ADDRS);
        try {
          target.send(JSON.stringify({ push: { t: "punch", from: att.id, addrs } }));
        } catch (e) {
          console.warn("转达发包请求失败", e);
        }
        return { t: "ok" };
      }
      case "reflect": {
        if (!att.ip) return { t: "error", message: "无法获取客户端外网地址" };
        // Workers 拿不到客户端的源端口，端口记 0（未知），和 Rust 版经反代时一样。
        // Rust 的 SocketAddr 写成 "1.2.3.4:0" 或 "[2001:db8::1]:0"
        return { t: "reflected", addr: att.ip.includes(":") ? `[${att.ip}]:0` : `${att.ip}:0` };
      }
      case "locate":
        return { t: "located", loc: att.geo ?? null };
      default:
        return { t: "error", message: "看不懂的请求" };
    }
  }
}
