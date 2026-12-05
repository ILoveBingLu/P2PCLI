import assert from "node:assert/strict";
import { test } from "node:test";
import { parseInviteText } from "../app/src/lib/inviteText.ts";

test("认出复制双码的整段话", () => {
  const text = "【P2PCLI】完整复制本消息，点击标题栏 P2PCLI「新建连接」即可对我发起远程协助\n设备ID：773803072\n设备验证码：2KUCFB2Y\n点击链接可前往下载：https://www.p2pcli.cn/";
  assert.deepEqual(parseInviteText(text), { code: "773803072", password: "2kucfb2y" });
});

test("英文版、半角冒号、设备码带空格也认", () => {
  const text = "[P2PCLI] ...\nDevice ID: 773 803 072\nVerification code: ab3k9z\n";
  assert.deepEqual(parseInviteText(text), { code: "773803072", password: "ab3k9z" });
});

test("缺一项或设备码位数不对就不认", () => {
  assert.equal(parseInviteText("设备ID：773803072"), null);
  assert.equal(parseInviteText("设备验证码：2KUCFB2Y"), null);
  assert.equal(parseInviteText("设备ID：77380307\n设备验证码：2KUCFB2Y"), null);
  assert.equal(parseInviteText("随便一段话 123456789"), null);
  assert.equal(parseInviteText(""), null);
});
