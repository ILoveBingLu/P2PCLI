/**
 * 剪贴板里的连接口令：「一键复制口令」那种（设备码 / 密码、pair 链接、单行码加密码）和「复制双码」那段话（设备ID / 设备验证码）都认。
 * 两个解析各自没有依赖，node 测试能直接加载；合在这里给界面用。
 */
import { formatCodeDigits, parseConnectPasscode, type ParsedConnectPasscode } from "./passcode";
import { parseInviteText } from "./inviteText";

export function parseConnectText(raw: string): ParsedConnectPasscode | null {
  const passcode = parseConnectPasscode(raw);
  if (passcode) return passcode;
  const invite = parseInviteText(raw.trim());
  if (!invite) return null;
  return { target: invite.code, password: invite.password, kind: "labeled_text", label: formatCodeDigits(invite.code) };
}
