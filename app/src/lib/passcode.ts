/**
 * 一键连接口令的生成与智能解析（设备码 + 配对密码），供“一贴即连”、自动拆填与全局剪贴板识别复用。
 */
import { parseInviteText } from "./inviteText";

export interface ParsedConnectPasscode {
  target: string;
  password: string;
  kind: "pair_link" | "labeled_text" | "inline_pair";
  label: string;
}

const MAX_PASSCODE_INPUT_LEN = 512;

/** 「复制双码」那段话（设备ID / 设备验证码，带下载地址，可能比口令长）也认 */
function fromInviteText(text: string): ParsedConnectPasscode | null {
  const invite = parseInviteText(text);
  if (!invite) return null;
  return { target: invite.code, password: invite.password, kind: "labeled_text", label: formatCodeDigits(invite.code) };
}

export function formatCodeDigits(code: string): string {
  const digits = code.replace(/\D/g, "");
  if (digits.length === 9) {
    return `${digits.slice(0, 3)}-${digits.slice(3, 6)}-${digits.slice(6)}`;
  }
  return digits || code.trim();
}

export function buildConnectPasscode(code: string, password: string): string {
  const formatted = formatCodeDigits(code);
  const cleanPassword = password.trim();
  return `P2PCLI 连接口令\n设备码: ${formatted}\n密码: ${cleanPassword}`;
}

function parsePairLinkCandidate(text: string): ParsedConnectPasscode | null {
  const match = text.match(/p2pcli:\/\/pair\?[^\s"'`<>()[\]{}]+/i);
  if (!match) return null;
  let url: URL;
  try {
    url = new URL(match[0]);
  } catch {
    return null;
  }
  if (url.protocol !== "p2pcli:" || (url.hostname || url.pathname.replace(/^\/+/, "")) !== "pair") {
    return null;
  }
  const code = (url.searchParams.get("code") ?? "").replace(/\D/g, "");
  const id = (url.searchParams.get("id") ?? "").trim();
  const pw = (url.searchParams.get("pw") ?? "").trim();
  if (!pw || (code.length !== 9 && !/^[0-9a-f]{64}$/i.test(id))) return null;
  const target = code.length === 9 ? code : id;
  const name = (url.searchParams.get("name") ?? "").trim();
  const fallbackLabel = code.length === 9 ? formatCodeDigits(code) : `${id.slice(0, 12)}…`;
  return {
    target,
    password: pw,
    kind: "pair_link",
    label: name || fallbackLabel,
  };
}

export function parseConnectPasscode(raw: string): ParsedConnectPasscode | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.length > MAX_PASSCODE_INPUT_LEN) return fromInviteText(trimmed);
  const lower = trimmed.toLowerCase();
  if (lower.includes("p2pcli://relay") || lower.includes("p2pcli://connect")) {
    return null;
  }

  const pairLink = parsePairLinkCandidate(trimmed);
  if (pairLink) return pairLink;

  // 带标签的多行或单行口令：“设备码: 123-456-789\n密码: ankab7”
  const codeMatch = trimmed.match(/(?:设备码|连接码|Device\s*Code|Code)\s*[:：]\s*(\d{3}[-\s]?\d{3}[-\s]?\d{3}|\d{9})(?!\d)/i);
  const pwMatch = trimmed.match(/(?:配对密码|连接密码|密码|Password|Passcode|PW)\s*[:：]\s*([A-Za-z0-9._-]{4,32})(?![A-Za-z0-9._-])/i);
  if (codeMatch && pwMatch) {
    const codeDigits = codeMatch[1].replace(/\D/g, "");
    const pw = pwMatch[1];
    if (codeDigits.length === 9 && !/^[._-]+$/.test(pw)) {
      return {
        target: codeDigits,
        password: pw,
        kind: "labeled_text",
        label: formatCodeDigits(codeDigits),
      };
    }
  }

  // 紧凑单行配对格式：123-456-789/ankab7、123456789 ankab7、123 456 789:ankab7
  if (!/[\r\n]/.test(trimmed) && !/https?:\/\//i.test(trimmed)) {
    const inlineMatch = trimmed.match(/^(\d{3}[-\s]?\d{3}[-\s]?\d{3})\s*(?:[/,:：|]\s*|\s+)([A-Za-z0-9._-]{4,32})$/);
    if (inlineMatch) {
      const codeDigits = inlineMatch[1].replace(/\D/g, "");
      const pw = inlineMatch[2];
      if (codeDigits.length === 9 && !/^[._-]+$/.test(pw)) {
        return {
          target: codeDigits,
          password: pw,
          kind: "inline_pair",
          label: formatCodeDigits(codeDigits),
        };
      }
    }
  }

  return fromInviteText(trimmed);
}
