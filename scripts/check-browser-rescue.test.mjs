import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  RESCUE_PROTOCOL_VERSION,
  FRAME_CONTROL,
  FRAME_TERM_DATA,
  FRAME_VIDEO,
  WebRescueHandshake,
  b64Decode,
  b64Encode,
  computeClientProof,
  computeServerProof,
  decodeTermPayload,
  decodeVideoPayload,
  derivePsk,
  deriveRoomId,
  deriveSessionKeyMaterial,
  encodeTermPayload,
  encodeVideoPayload,
  extractCodeFromFragment,
  formatRescueCode,
  hexEncode,
  normalizeRescueCode,
} from "../app/src/lib/rescueCrypto.ts";
import {
  ScreenInputCoalescer,
  decodeBase64Bytes,
  formatBitrateMbps,
  mapCrossPlatformKeyCode,
  videoCodecDisplayName,
} from "../app/src/lib/screenCodecCore.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

test("canonical Rust <-> WebCrypto KDF vector matches bit-for-bit", async () => {
  const code = "23456789ABCD";
  const roomId = await deriveRoomId(code);
  const psk = await derivePsk(code);
  const clientPub = new Uint8Array(65).fill(0x04);
  const hostPub = new Uint8Array(65).fill(0x04);
  const clientNonce = new Uint8Array(16).fill(0x11);
  const hostNonce = new Uint8Array(16).fill(0x22);
  const ecdhShared = new Uint8Array(32).fill(0x33);

  const cp = await computeClientProof(psk, roomId, clientPub, clientNonce);
  const sp = await computeServerProof(psk, roomId, clientPub, clientNonce, hostPub, hostNonce);
  const keys = await deriveSessionKeyMaterial(ecdhShared, psk, roomId, clientNonce, hostNonce);

  assert.equal(roomId, "cd224f633cfae65632daa147843ccb6d");
  assert.equal(hexEncode(psk), "360d17ad82672f632b1194094a9e4e624b4f6112cda91b5dc2dba4d0d24cb6d1");
  assert.equal(hexEncode(cp), "2884dc03f052eda72f058db913f939db980608de8ba3110722e7644de9ce830e");
  assert.equal(hexEncode(sp), "d999156a9560bdb20afb5da4ba9d2b64c3c12047b2087500f6f74bf69e3112a8");
  assert.equal(hexEncode(keys.h2bKeyRaw), "bb6b81da5a299e15a203c9117d30bfe99567adb542c7b2d1191358b33968b7a4");
  assert.equal(hexEncode(keys.b2hKeyRaw), "971821954df42fb5b61820bbe0f7d9bef83478fcaeea78acad354c6ba03f490d");
  assert.equal(hexEncode(keys.h2bIv), "def8e077a4337115e4cec402");
  assert.equal(hexEncode(keys.b2hIv), "794719dcfa99a2693c937378");
  assert.equal(keys.sasCode, "276 256");
});

test("rescue code normalization, formatting, and #code= fragment extraction", () => {
  assert.equal(normalizeRescueCode("2345-6789-abcd"), "23456789ABCD");
  assert.equal(normalizeRescueCode(" 2345 6789 abcd "), "23456789ABCD");
  assert.equal(normalizeRescueCode("01OI-2345-6789"), null);
  assert.equal(normalizeRescueCode("2345"), null);
  assert.equal(formatRescueCode("23456789abcd"), "2345-6789-ABCD");

  assert.equal(extractCodeFromFragment("#code=2345-6789-abcd"), "23456789ABCD");
  assert.equal(extractCodeFromFragment("#foo=1&code=23456789ABCD"), "23456789ABCD");
  assert.equal(extractCodeFromFragment("#invalid=1"), null);
  assert.equal(extractCodeFromFragment(""), null);
});

test("WebRescueHandshake & WebRescueCipher enforce non-extractable E2E crypto, anti-tamper, anti-replay, and wipe", async () => {
  const code = "23456789ABCD";
  const roomId = await deriveRoomId(code);
  const psk = await derivePsk(code);

  const { handshake, clientHello } = await WebRescueHandshake.begin(code, "UnitTestBrowser");
  assert.equal(handshake.isPrivateKeyNonExtractable, true);
  assert.equal(clientHello.t, "client_hello");
  assert.equal(clientHello.room_id, roomId);

  // 模拟被控端执行 P-256 握手与双向加解密
  const hostKp = await globalThis.crypto.subtle.generateKey(
    { name: "ECDH", namedCurve: "P-256" },
    false,
    ["deriveBits"],
  );
  const hostPub = new Uint8Array(await globalThis.crypto.subtle.exportKey("raw", hostKp.publicKey));
  const hostNonce = globalThis.crypto.getRandomValues(new Uint8Array(16));

  const clientPub = b64Decode(clientHello.client_pub);
  const clientNonce = b64Decode(clientHello.client_nonce);
  const expectedCp = await computeClientProof(psk, roomId, clientPub, clientNonce);
  assert.deepEqual(b64Decode(clientHello.proof), expectedCp);

  const peerKey = await globalThis.crypto.subtle.importKey(
    "raw",
    clientPub,
    { name: "ECDH", namedCurve: "P-256" },
    false,
    [],
  );
  const ecdhShared = new Uint8Array(
    await globalThis.crypto.subtle.deriveBits({ name: "ECDH", public: peerKey }, hostKp.privateKey, 256),
  );
  const hostMat = await deriveSessionKeyMaterial(ecdhShared, psk, roomId, clientNonce, hostNonce);
  const sp = await computeServerProof(psk, roomId, clientPub, clientNonce, hostPub, hostNonce);

  const done = await handshake.complete({
    t: "server_hello",
    v: RESCUE_PROTOCOL_VERSION,
    host_pub: b64Encode(hostPub),
    host_nonce: b64Encode(hostNonce),
    proof: b64Encode(sp),
    host_name: "HostMac",
    host_platform: "macos",
  });
  assert.equal(done.sasCode, hostMat.sasCode);
  assert.equal(done.hostName, "HostMac");

  const hostEncKey = await globalThis.crypto.subtle.importKey(
    "raw",
    hostMat.h2bKeyRaw,
    { name: "AES-GCM", length: 256 },
    false,
    ["encrypt"],
  );
  const hostDecKey = await globalThis.crypto.subtle.importKey(
    "raw",
    hostMat.b2hKeyRaw,
    { name: "AES-GCM", length: 256 },
    false,
    ["decrypt"],
  );

  // 被控端 -> 浏览器（含视频载荷）
  const videoPayload = encodeVideoPayload(9, 123456, true, new TextEncoder().encode("H264-FRAME-DATA"));
  const h2bPlain = new Uint8Array(1 + videoPayload.length);
  h2bPlain[0] = FRAME_VIDEO;
  h2bPlain.set(videoPayload, 1);

  const seq1 = new Uint8Array(8);
  new DataView(seq1.buffer).setBigUint64(0, 1n, false);
  const nonce1 = new Uint8Array(12);
  nonce1.set(hostMat.h2bIv);
  for (let i = 0; i < 8; i += 1) nonce1[4 + i] ^= seq1[i];
  const aad1 = new Uint8Array(9);
  aad1[0] = 0x01;
  aad1.set(seq1, 1);

  const sealed1 = new Uint8Array(
    await globalThis.crypto.subtle.encrypt(
      { name: "AES-GCM", iv: nonce1, additionalData: aad1, tagLength: 128 },
      hostEncKey,
      h2bPlain,
    ),
  );
  const wire1 = new Uint8Array(8 + sealed1.length);
  wire1.set(seq1, 0);
  wire1.set(sealed1, 8);

  const dec1 = await done.cipher.decrypt(wire1);
  assert.equal(dec1.frameType, FRAME_VIDEO);
  const video = decodeVideoPayload(dec1.payload);
  assert.equal(video.seq, 9);
  assert.equal(video.tsUs, 123456);
  assert.equal(video.key, true);
  assert.equal(new TextDecoder().decode(video.data), "H264-FRAME-DATA");

  // 重放同帧必须报错
  await assert.rejects(() => done.cipher.decrypt(wire1));

  // 单比特篡改必须报错
  const tampered = new Uint8Array(wire1);
  tampered[tampered.length - 1] ^= 0x01;
  await assert.rejects(() => done.cipher.decrypt(tampered));

  // 浏览器 -> 被控端（含终端与控制帧）
  const termWire = await done.cipher.encrypt(
    FRAME_TERM_DATA,
    encodeTermPayload(3, new TextEncoder().encode("uname -a\n")),
  );
  const b2hSeq = termWire.subarray(0, 8);
  const b2hNonce = new Uint8Array(12);
  b2hNonce.set(hostMat.b2hIv);
  for (let i = 0; i < 8; i += 1) b2hNonce[4 + i] ^= b2hSeq[i];
  const b2hAad = new Uint8Array(9);
  b2hAad[0] = 0x02;
  b2hAad.set(b2hSeq, 1);
  const b2hPlain = new Uint8Array(
    await globalThis.crypto.subtle.decrypt(
      { name: "AES-GCM", iv: b2hNonce, additionalData: b2hAad, tagLength: 128 },
      hostDecKey,
      termWire.subarray(8),
    ),
  );
  assert.equal(b2hPlain[0], FRAME_TERM_DATA);
  const parsedTerm = decodeTermPayload(b2hPlain.subarray(1));
  assert.equal(parsedTerm.termId, 3);
  assert.equal(new TextDecoder().decode(parsedTerm.data), "uname -a\n");

  // 关页毁钥后立即失效
  done.cipher.destroy();
  assert.equal(done.cipher.isDestroyed, true);
  await assert.rejects(() => done.cipher.encrypt(FRAME_CONTROL, new Uint8Array([1, 2])));
  await assert.rejects(() => done.cipher.decrypt(wire1));
});

test("screenCodecCore helpers and ScreenInputCoalescer preserve ordering", async () => {
  assert.deepEqual([...decodeBase64Bytes("AQIDBA==")], [1, 2, 3, 4]);
  assert.equal(videoCodecDisplayName("avc1.640033"), "H.264");
  assert.equal(videoCodecDisplayName("hvc1.1.6.L123.B0"), "H.265");
  assert.equal(formatBitrateMbps(500_000), "500 kbps");
  assert.equal(formatBitrateMbps(12_500_000), "12.5 Mbps");

  assert.equal(mapCrossPlatformKeyCode("MetaLeft", "auto", true, "windows"), "ControlLeft");
  assert.equal(mapCrossPlatformKeyCode("ControlLeft", "auto", true, "windows"), "MetaLeft");
  assert.equal(mapCrossPlatformKeyCode("MetaLeft", "raw", true, "windows"), "MetaLeft");
  assert.equal(mapCrossPlatformKeyCode("MetaLeft", "auto", true, "macos"), "MetaLeft");

  const flushed = [];
  const coalescer = new ScreenInputCoalescer((evs) => flushed.push(...evs), 10);
  coalescer.enqueueMove(0.1, 0.1);
  coalescer.enqueueMove(0.5, 0.6);
  coalescer.enqueueWheel(0, 10, 0.5, 0.6);
  coalescer.enqueueWheel(0, 20, 0.5, 0.6);
  // 点击前先刷新最新 move，保证坐标一致
  coalescer.pushImmediate({ k: "button", button: "left", down: true, x: 0.5, y: 0.6 });
  assert.deepEqual(flushed, [
    { k: "move", x: 0.5, y: 0.6 },
    { k: "button", button: "left", down: true, x: 0.5, y: 0.6 },
    { k: "wheel", dx: 0, dy: 30, x: 0.5, y: 0.6 },
  ]);

  flushed.length = 0;
  coalescer.enqueueMove(0.9, 0.9);
  coalescer.destroy();
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(flushed.length, 0);
});

test("rescue source and built bundle contain zero storage, Tauri, or Monaco references", () => {
  const forbidden = /localStorage|sessionStorage|indexedDB|document\.cookie|@tauri-apps|__TAURI__|monaco-editor/;

  const filesToCheck = [
    path.join(root, "app/src/lib/rescueCrypto.ts"),
    path.join(root, "app/src/lib/rescueTransport.ts"),
    path.join(root, "app/src/lib/screenCodecCore.ts"),
  ];

  const collectDir = (dir) => {
    if (!fs.existsSync(dir)) return;
    for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, ent.name);
      if (ent.isDirectory()) collectDir(p);
      else if (/\.(ts|tsx|js|css|html)$/.test(ent.name)) filesToCheck.push(p);
    }
  };
  collectDir(path.join(root, "app/src/rescue"));
  collectDir(path.join(root, "app/dist-rescue"));

  for (const file of filesToCheck) {
    const content = fs.readFileSync(file, "utf8");
    const m = content.match(forbidden);
    assert.equal(m, null, `文件 ${path.relative(root, file)} 含禁用引用: ${m?.[0]}`);
  }
});
