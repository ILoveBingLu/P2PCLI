// 临时浏览器救援端 WebCrypto 端到端加密与协议编解码（与 Rust `crates/core/src/rescue.rs` 逐字节对齐）。
// 设计约束：零 Tauri 依赖、零本地持久化存储、所有会话密钥均为不可导出的 ephemeral CryptoKey，关页/销毁时立即清零缓冲。

export const RESCUE_ALPHABET = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
export const RESCUE_CODE_LEN = 12;
export const RESCUE_PROTOCOL_VERSION = 1;

export const FRAME_CONTROL = 1;
export const FRAME_VIDEO = 2;
export const FRAME_TERM_DATA = 3;

export const DIR_HOST_TO_VIEWER = 0x01;
export const DIR_VIEWER_TO_HOST = 0x02;

export type RescueViewerText =
  | {
      t: "client_hello";
      v: number;
      room_id: string;
      client_pub: string;
      client_nonce: string;
      proof: string;
      viewer_label?: string;
    }
  | {
      t: "server_hello";
      v: number;
      host_pub: string;
      host_nonce: string;
      proof: string;
      host_name?: string;
      host_platform?: string;
    }
  | {
      t: "error";
      code: string;
      message: string;
    };

const encoder = new TextEncoder();

function subtle(): SubtleCrypto {
  const s = globalThis.crypto?.subtle;
  if (!s) {
    throw new Error("当前浏览器环境不支持 WebCrypto SubtleCrypto（需要 HTTPS 或 localhost 安全上下文）");
  }
  return s;
}

function toExactBuffer(bytes: Uint8Array): Uint8Array<ArrayBuffer> {
  if (
    bytes.buffer instanceof ArrayBuffer &&
    bytes.byteOffset === 0 &&
    bytes.byteLength === bytes.buffer.byteLength
  ) {
    return bytes as Uint8Array<ArrayBuffer>;
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return copy;
}

function concatBytes(...parts: Uint8Array[]): Uint8Array<ArrayBuffer> {
  let total = 0;
  for (const p of parts) total += p.byteLength;
  const out = new Uint8Array(total);
  let offset = 0;
  for (const p of parts) {
    out.set(p, offset);
    offset += p.byteLength;
  }
  return out;
}

export function hexEncode(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i += 1) {
    out += bytes[i].toString(16).padStart(2, "0");
  }
  return out;
}

export function b64Encode(bytes: Uint8Array): string {
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

export function b64Decode(raw: string): Uint8Array<ArrayBuffer> {
  const bin = atob(raw.trim());
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

export function constantTimeEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i += 1) {
    diff |= a[i] ^ b[i];
  }
  return diff === 0;
}

export function normalizeRescueCode(input: string): string | null {
  let out = "";
  for (const ch of input.trim()) {
    if (ch === "-" || /\s/.test(ch)) continue;
    const up = ch.toUpperCase();
    if (!RESCUE_ALPHABET.includes(up)) return null;
    out += up;
  }
  return out.length === RESCUE_CODE_LEN ? out : null;
}

export function formatRescueCode(code: string): string {
  const norm = normalizeRescueCode(code);
  const s = norm ?? code.trim().toUpperCase();
  if (s.length !== RESCUE_CODE_LEN) return s;
  return `${s.slice(0, 4)}-${s.slice(4, 8)}-${s.slice(8, 12)}`;
}

/** 从 URL `#code=...` 片段提取并归一化临时救援口令（URLSearchParams 格式或直接携带口令） */
export function extractCodeFromFragment(hash: string): string | null {
  const clean = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!clean) return null;
  if (clean.includes("=")) {
    const params = new URLSearchParams(clean);
    const val = params.get("code");
    return val ? normalizeRescueCode(val) : null;
  }
  return normalizeRescueCode(clean);
}

export async function deriveRoomId(normalizedCode: string): Promise<string> {
  const data = encoder.encode(`p2pcli-rescue-room-v1|${normalizedCode}`);
  const digest = new Uint8Array(await subtle().digest("SHA-256", toExactBuffer(data)));
  return hexEncode(digest.subarray(0, 16));
}

export async function derivePsk(normalizedCode: string): Promise<Uint8Array<ArrayBuffer>> {
  const data = encoder.encode(`p2pcli-rescue-psk-v1|${normalizedCode}`);
  const digest = new Uint8Array(await subtle().digest("SHA-256", toExactBuffer(data)));
  return digest;
}

export async function computeClientProof(
  psk: Uint8Array,
  roomId: string,
  clientPub: Uint8Array,
  clientNonce: Uint8Array,
): Promise<Uint8Array<ArrayBuffer>> {
  const key = await subtle().importKey(
    "raw",
    toExactBuffer(psk),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const msg = concatBytes(
    encoder.encode("p2pcli-rescue-client-v1|"),
    encoder.encode(roomId),
    clientPub,
    clientNonce,
  );
  return new Uint8Array(await subtle().sign("HMAC", key, msg));
}

export async function computeServerProof(
  psk: Uint8Array,
  roomId: string,
  clientPub: Uint8Array,
  clientNonce: Uint8Array,
  hostPub: Uint8Array,
  hostNonce: Uint8Array,
): Promise<Uint8Array<ArrayBuffer>> {
  const key = await subtle().importKey(
    "raw",
    toExactBuffer(psk),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const msg = concatBytes(
    encoder.encode("p2pcli-rescue-host-v1|"),
    encoder.encode(roomId),
    clientPub,
    clientNonce,
    hostPub,
    hostNonce,
  );
  return new Uint8Array(await subtle().sign("HMAC", key, msg));
}

export interface DerivedSessionKeyMaterial {
  h2bKeyRaw: Uint8Array<ArrayBuffer>;
  b2hKeyRaw: Uint8Array<ArrayBuffer>;
  h2bIv: Uint8Array<ArrayBuffer>;
  b2hIv: Uint8Array<ArrayBuffer>;
  sasCode: string;
}

export async function deriveSessionKeyMaterial(
  ecdhShared: Uint8Array,
  psk: Uint8Array,
  roomId: string,
  clientNonce: Uint8Array,
  hostNonce: Uint8Array,
): Promise<DerivedSessionKeyMaterial> {
  const s = subtle();
  const saltInput = concatBytes(
    encoder.encode("p2pcli-rescue-salt-v1|"),
    encoder.encode(roomId),
    clientNonce,
    hostNonce,
  );
  const saltDigest = new Uint8Array(await s.digest("SHA-256", saltInput));
  const ikm = concatBytes(ecdhShared, psk);
  const hkdfKey = await s.importKey("raw", ikm, "HKDF", false, ["deriveBits"]);

  const expand = async (label: string, bits: number): Promise<Uint8Array<ArrayBuffer>> => {
    const out = await s.deriveBits(
      {
        name: "HKDF",
        hash: "SHA-256",
        salt: saltDigest,
        info: toExactBuffer(encoder.encode(label)),
      },
      hkdfKey,
      bits,
    );
    return new Uint8Array(out);
  };

  const [h2bKeyRaw, b2hKeyRaw, h2bIv, b2hIv, sasRaw] = await Promise.all([
    expand("p2pcli-rescue-h2b-key-v1", 256),
    expand("p2pcli-rescue-b2h-key-v1", 256),
    expand("p2pcli-rescue-h2b-iv-v1", 96),
    expand("p2pcli-rescue-b2h-iv-v1", 96),
    expand("p2pcli-rescue-sas-v1", 32),
  ]);

  saltDigest.fill(0);
  ikm.fill(0);

  const view = new DataView(sasRaw.buffer, sasRaw.byteOffset, sasRaw.byteLength);
  const num = view.getUint32(0, false) % 1_000_000;
  const sasCode = `${String(Math.floor(num / 1000)).padStart(3, "0")} ${String(num % 1000).padStart(3, "0")}`;

  return { h2bKeyRaw, b2hKeyRaw, h2bIv, b2hIv, sasCode };
}

function makeNonce(baseIv: Uint8Array, seq: bigint): Uint8Array<ArrayBuffer> {
  const nonce = new Uint8Array(12);
  nonce.set(baseIv.subarray(0, 12), 0);
  const view = new DataView(nonce.buffer, nonce.byteOffset, 12);
  const seqBytes = new Uint8Array(8);
  new DataView(seqBytes.buffer).setBigUint64(0, seq, false);
  for (let i = 0; i < 8; i += 1) {
    nonce[4 + i] ^= seqBytes[i];
  }
  void view;
  return nonce;
}

function makeAad(dir: number, seq: bigint): Uint8Array<ArrayBuffer> {
  const aad = new Uint8Array(9);
  aad[0] = dir & 0xff;
  new DataView(aad.buffer).setBigUint64(1, seq, false);
  return aad;
}

/**
 * 浏览器端 AES-256-GCM 会话加解密器。
 * 底层 CryptoKey 为不可导出（extractable = false），支持严格单调序列号防重放与关页销毁。
 */
export class WebRescueCipher {
  private encKey: CryptoKey | null;
  private encIv: Uint8Array<ArrayBuffer>;
  private decKey: CryptoKey | null;
  private decIv: Uint8Array<ArrayBuffer>;
  private txSeq = 0n;
  private rxLastSeq = 0n;
  private destroyed = false;

  constructor(
    encKey: CryptoKey,
    encIv: Uint8Array<ArrayBuffer>,
    decKey: CryptoKey,
    decIv: Uint8Array<ArrayBuffer>,
  ) {
    this.encKey = encKey;
    this.encIv = encIv;
    this.decKey = decKey;
    this.decIv = decIv;
  }

  get isDestroyed(): boolean {
    return this.destroyed;
  }

  async encrypt(frameType: number, payload: Uint8Array): Promise<Uint8Array<ArrayBuffer>> {
    if (this.destroyed || !this.encKey) {
      throw new Error("端到端会话密钥已销毁");
    }
    this.txSeq += 1n;
    const seq = this.txSeq;
    const nonce = makeNonce(this.encIv, seq);
    const aad = makeAad(DIR_VIEWER_TO_HOST, seq);

    const plain = new Uint8Array(1 + payload.byteLength);
    plain[0] = frameType & 0xff;
    plain.set(payload, 1);

    const sealed = new Uint8Array(
      await subtle().encrypt(
        {
          name: "AES-GCM",
          iv: nonce,
          additionalData: aad,
          tagLength: 128,
        },
        this.encKey,
        plain,
      ),
    );
    plain.fill(0);

    const out = new Uint8Array(8 + sealed.byteLength);
    new DataView(out.buffer).setBigUint64(0, seq, false);
    out.set(sealed, 8);
    return out;
  }

  async decrypt(wire: Uint8Array): Promise<{ frameType: number; payload: Uint8Array }> {
    if (this.destroyed || !this.decKey) {
      throw new Error("端到端会话密钥已销毁");
    }
    if (wire.byteLength < 8 + 1 + 16) {
      throw new Error("密文帧过短");
    }
    const view = new DataView(wire.buffer, wire.byteOffset, 8);
    const seq = view.getBigUint64(0, false);
    if (seq === 0n || seq <= this.rxLastSeq) {
      throw new Error(`检测到重放或乱序密文帧（seq=${seq}, last=${this.rxLastSeq}）`);
    }
    const nonce = makeNonce(this.decIv, seq);
    const aad = makeAad(DIR_HOST_TO_VIEWER, seq);
    const cipherSlice = toExactBuffer(wire.subarray(8));

    let decrypted: ArrayBuffer;
    try {
      decrypted = await subtle().decrypt(
        {
          name: "AES-GCM",
          iv: nonce,
          additionalData: aad,
          tagLength: 128,
        },
        this.decKey,
        cipherSlice,
      );
    } catch {
      throw new Error("端到端密文校验失败（口令不匹配或数据被篡改）");
    }

    const plain = new Uint8Array(decrypted);
    if (plain.byteLength < 1) {
      throw new Error("密文帧缺少类型字节");
    }
    this.rxLastSeq = seq;
    return {
      frameType: plain[0],
      payload: plain.subarray(1),
    };
  }

  destroy(): void {
    this.destroyed = true;
    this.encKey = null;
    this.decKey = null;
    this.encIv.fill(0);
    this.decIv.fill(0);
  }
}

export interface CompletedHandshake {
  cipher: WebRescueCipher;
  sasCode: string;
  hostName?: string;
  hostPlatform?: string;
}

/** 浏览器端临时 ECDH P-256 + PSK 双向握手状态机（私钥不可导出） */
export class WebRescueHandshake {
  readonly roomId: string;
  private psk: Uint8Array<ArrayBuffer>;
  private privateKey: CryptoKey | null;
  private clientPub: Uint8Array<ArrayBuffer>;
  private clientNonce: Uint8Array<ArrayBuffer>;
  private destroyed = false;

  private constructor(
    roomId: string,
    psk: Uint8Array<ArrayBuffer>,
    privateKey: CryptoKey,
    clientPub: Uint8Array<ArrayBuffer>,
    clientNonce: Uint8Array<ArrayBuffer>,
  ) {
    this.roomId = roomId;
    this.psk = psk;
    this.privateKey = privateKey;
    this.clientPub = clientPub;
    this.clientNonce = clientNonce;
  }

  get isPrivateKeyNonExtractable(): boolean {
    return this.privateKey ? !this.privateKey.extractable : true;
  }

  static async begin(
    rawCode: string,
    viewerLabel?: string,
  ): Promise<{ handshake: WebRescueHandshake; clientHello: RescueViewerText }> {
    const norm = normalizeRescueCode(rawCode);
    if (!norm) {
      throw new Error("救援口令格式不正确，请输入 12 位口令");
    }
    const [roomId, psk, keyPair] = await Promise.all([
      deriveRoomId(norm),
      derivePsk(norm),
      subtle().generateKey({ name: "ECDH", namedCurve: "P-256" }, false, ["deriveBits"]),
    ]);
    const clientPub = new Uint8Array(await subtle().exportKey("raw", keyPair.publicKey));
    if (clientPub.length !== 65 || clientPub[0] !== 0x04) {
      throw new Error("ECDH P-256 公钥导出格式无效");
    }
    const clientNonce = new Uint8Array(16);
    globalThis.crypto.getRandomValues(clientNonce);

    const proof = await computeClientProof(psk, roomId, clientPub, clientNonce);
    const clientHello: RescueViewerText = {
      t: "client_hello",
      v: RESCUE_PROTOCOL_VERSION,
      room_id: roomId,
      client_pub: b64Encode(clientPub),
      client_nonce: b64Encode(clientNonce),
      proof: b64Encode(proof),
      ...(viewerLabel ? { viewer_label: viewerLabel } : {}),
    };

    return {
      handshake: new WebRescueHandshake(roomId, psk, keyPair.privateKey, clientPub, clientNonce),
      clientHello,
    };
  }

  async complete(reply: RescueViewerText): Promise<CompletedHandshake> {
    if (this.destroyed || !this.privateKey) {
      throw new Error("握手会话已被销毁");
    }
    if (reply.t === "error") {
      throw new Error(reply.message || "连接被拒绝");
    }
    if (reply.t !== "server_hello") {
      throw new Error("未收到被控端 ServerHello 响应");
    }
    if (reply.v !== RESCUE_PROTOCOL_VERSION) {
      throw new Error(`不支持的协议版本：${reply.v}`);
    }
    const hostPub = b64Decode(reply.host_pub);
    if (hostPub.length !== 65 || hostPub[0] !== 0x04) {
      throw new Error("被控端 ECDH P-256 公钥格式无效");
    }
    const hostNonce = b64Decode(reply.host_nonce);
    if (hostNonce.length !== 16) {
      throw new Error("被控端随机数长度无效");
    }
    const proof = b64Decode(reply.proof);
    if (proof.length !== 32) {
      throw new Error("被控端签名证明长度无效");
    }

    const expectedProof = await computeServerProof(
      this.psk,
      this.roomId,
      this.clientPub,
      this.clientNonce,
      hostPub,
      hostNonce,
    );
    if (!constantTimeEqual(expectedProof, proof)) {
      throw new Error("被控端身份校验失败（口令不匹配或遭遇中间人攻击）");
    }

    const s = subtle();
    const peerPubKey = await s.importKey(
      "raw",
      hostPub,
      { name: "ECDH", namedCurve: "P-256" },
      false,
      [],
    );
    const ecdhShared = new Uint8Array(
      await s.deriveBits({ name: "ECDH", public: peerPubKey }, this.privateKey, 256),
    );

    const material = await deriveSessionKeyMaterial(
      ecdhShared,
      this.psk,
      this.roomId,
      this.clientNonce,
      hostNonce,
    );
    ecdhShared.fill(0);

    const [encKey, decKey] = await Promise.all([
      s.importKey("raw", material.b2hKeyRaw, { name: "AES-GCM", length: 256 }, false, ["encrypt"]),
      s.importKey("raw", material.h2bKeyRaw, { name: "AES-GCM", length: 256 }, false, ["decrypt"]),
    ]);
    material.b2hKeyRaw.fill(0);
    material.h2bKeyRaw.fill(0);

    this.destroy();

    return {
      cipher: new WebRescueCipher(encKey, material.b2hIv, decKey, material.h2bIv),
      sasCode: material.sasCode,
      hostName: reply.host_name,
      hostPlatform: reply.host_platform,
    };
  }

  destroy(): void {
    this.destroyed = true;
    this.privateKey = null;
    this.psk.fill(0);
    this.clientNonce.fill(0);
    this.clientPub.fill(0);
  }
}

export function encodeVideoPayload(
  seq: number | bigint,
  tsUs: number | bigint,
  key: boolean,
  data: Uint8Array,
): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(17 + data.byteLength);
  const view = new DataView(out.buffer);
  view.setBigUint64(0, BigInt(seq), false);
  view.setBigUint64(8, BigInt(tsUs), false);
  out[16] = key ? 1 : 0;
  out.set(data, 17);
  return out;
}

export function decodeVideoPayload(payload: Uint8Array): {
  seq: number;
  tsUs: number;
  key: boolean;
  data: Uint8Array;
} {
  if (payload.byteLength < 17) {
    throw new Error("视频密文负载过短");
  }
  const view = new DataView(payload.buffer, payload.byteOffset, 17);
  const seq = Number(view.getBigUint64(0, false));
  const tsUs = Number(view.getBigUint64(8, false));
  const key = (payload[16] & 1) === 1;
  return {
    seq,
    tsUs,
    key,
    data: payload.subarray(17),
  };
}

export function encodeTermPayload(termId: number, data: Uint8Array): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(4 + data.byteLength);
  new DataView(out.buffer).setUint32(0, termId >>> 0, false);
  out.set(data, 4);
  return out;
}

export function decodeTermPayload(payload: Uint8Array): {
  termId: number;
  data: Uint8Array;
} {
  if (payload.byteLength < 4) {
    throw new Error("终端密文负载过短");
  }
  const termId = new DataView(payload.buffer, payload.byteOffset, 4).getUint32(0, false);
  return {
    termId,
    data: payload.subarray(4),
  };
}
