/**
 * 「复制双码」发给对方的那段话：设备码 + 配对密码，外加一句怎么用和下载地址。
 * 对方点「新建连接」时从剪贴板认出来，自动填好。中英文两种标签都认，别人转发时改了点格式也尽量认。
 */
export interface InviteCodes {
  /** 9 位设备码 */
  code: string;
  /** 配对密码，小写（被连方比较时不分大小写） */
  password: string;
}

export const INVITE_DOWNLOAD_URL = "https://www.p2pcli.cn/";

const CODE_RE = /(?:设备\s*ID|设备码|Device\s*ID|Device\s*code)\s*[：:]\s*([0-9][0-9 \t-]{7,14}[0-9])/i;
const PASSWORD_RE = /(?:设备验证码|验证码|配对密码|Verification\s*code|Pairing\s*password)\s*[：:]\s*([A-Za-z0-9]{4,16})/i;

/** 剪贴板里不是这段话（缺设备码或密码）就返回 null */
export function parseInviteText(text: string): InviteCodes | null {
  if (!text || text.length > 4000) return null;
  const code = CODE_RE.exec(text)?.[1]?.replace(/\D/g, "") ?? "";
  const password = PASSWORD_RE.exec(text)?.[1] ?? "";
  if (!/^\d{9}$/.test(code) || !password) return null;
  return { code, password: password.toLowerCase() };
}
