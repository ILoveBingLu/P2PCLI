import assert from "node:assert/strict";
import { test } from "node:test";
import type { SessionShare } from "../api";
import { extractShareLink, formatCountdown, isForeignSession, isShareLinkHandled, linkSecondsLeft, markShareLinkHandled, splitShares } from "./sessionShare.ts";
import { parseConnectPasscode } from "./passcode.ts";

const link = `p2pcli://share?id=${"a".repeat(64)}&t=abc&code=123456789&name=%E5%B7%A5%E4%BD%9C%E5%AE%A4&v=1`;

test("一段话里的分享链接能找出来，到中文标点、空白、引号为止", () => {
  assert.equal(extractShareLink(link), link);
  assert.equal(extractShareLink(`来用这个会话：${link}。`), link);
  assert.equal(extractShareLink(`"${link}" 打开看看`), link);
  assert.equal(extractShareLink(`${link}\n十分钟内有效`), link);
});

test("别的链接不认", () => {
  assert.equal(extractShareLink("p2pcli://shared?x=1"), null);
  assert.equal(extractShareLink("p2pcli://connect?id=1"), null);
  assert.equal(extractShareLink("123-456-789"), null);
});

test("分享链接不会被当成设备码和密码", () => {
  assert.equal(parseConnectPasscode(link), null);
  assert.equal(parseConnectPasscode(`设备码: 123-456-789\n密码: ankab7\n${link}`), null);
});

test("记下处理过的链接", () => {
  assert.equal(isShareLinkHandled(link), false);
  markShareLinkHandled(link);
  assert.equal(isShareLinkHandled(link), true);
});

test("带设备公钥的编号是别的设备分享来的", () => {
  assert.equal(isForeignSession(`${"a".repeat(64)}-${"b".repeat(32)}`), true);
  assert.equal(isForeignSession("b".repeat(32)), false);
});

test("分享分成在用的、当前这条、没用的", () => {
  const guest = { endpoint_id: "c", name: "手机", platform: "ios" };
  const shares: SessionShare[] = [
    { id: "1", guest, created_at: 1 },
    { id: "2", created_at: 2, expires_at: 602 },
    { id: "3", created_at: 3, expires_at: 603 },
  ];
  const split = splitShares(shares, "3");
  assert.deepEqual(split.guests.map((s) => s.id), ["1"]);
  assert.equal(split.current?.id, "3");
  assert.deepEqual(split.unused.map((s) => s.id), ["2"]);
  // 当前这条有人用了：算在用的，不算没用的
  assert.equal(splitShares(shares, "1").current?.guest?.name, "手机");
  assert.equal(splitShares(shares, null).unused.length, 2);
});

test("倒计时只看有效期多长，不受对方时钟影响", () => {
  const issued = 5_000_000;
  assert.equal(linkSecondsLeft(issued, null, issued + 2000), 598);
  assert.equal(linkSecondsLeft(issued, { id: "1", created_at: 9_000_000, expires_at: 9_000_060 }, issued + 10_000), 50);
  assert.equal(linkSecondsLeft(issued, null, issued + 3_600_000), 0);
  assert.equal(formatCountdown(598), "9:58");
  assert.equal(formatCountdown(5), "0:05");
});
