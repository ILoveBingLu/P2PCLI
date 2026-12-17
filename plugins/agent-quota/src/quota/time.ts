// 时间解析：照 canary passive.rs 的 parse_json_timestamp / parse_rfc3339_secs 搬过来。
// 统一返回 Unix 秒，解析不了是 null。

/** JSON 里的时间值：Unix 秒、Unix 毫秒（≥ 10^12 当毫秒）或 RFC 3339 字符串 */
export function parseJsonTimestamp(val: unknown): number | null {
  if (typeof val === "number") {
    if (!Number.isFinite(val) || val < 0) return null;
    const secs = val >= 1e12 ? val / 1000 : val;
    return Math.floor(secs);
  }
  if (typeof val === "string") return parseRfc3339Secs(val);
  return null;
}

/** 解析 RFC 3339 / ISO-8601：支持 Z 和 ±HH:MM（或 ±HHMM）时区、可选小数秒 */
export function parseRfc3339Secs(input: string): number | null {
  const s = input.trim();
  if (s.length < 20) return null;
  if (s[4] !== "-" || s[7] !== "-" || !"Tt ".includes(s[10]!) || s[13] !== ":" || s[16] !== ":") return null;

  const num = (a: number, b: number): number | null => {
    const part = s.slice(a, b);
    return /^[0-9]+$/.test(part) ? Number(part) : null;
  };
  const year = num(0, 4);
  const month = num(5, 7);
  const day = num(8, 10);
  const hour = num(11, 13);
  const minute = num(14, 16);
  const secondRaw = num(17, 19);
  if (year === null || month === null || day === null || hour === null || minute === null || secondRaw === null) return null;
  if (month < 1 || month > 12 || hour > 23 || minute > 59 || secondRaw > 60) return null;
  const second = Math.min(secondRaw, 59);
  if (day < 1 || day > daysInMonth(year, month)) return null;

  let rest = s.slice(19);
  if (rest.startsWith(".")) {
    const digits = /^[0-9]*/.exec(rest.slice(1))![0].length;
    if (digits === 0) return null;
    rest = rest.slice(1 + digits);
  }

  let offset: number;
  if (rest.toLowerCase() === "z") {
    offset = 0;
  } else if (rest.startsWith("+") || rest.startsWith("-")) {
    const tz = rest.slice(1);
    let m: RegExpExecArray | null;
    let h: number;
    let mm: number;
    if ((m = /^([0-9]{2}):([0-9]{2})$/.exec(tz))) {
      h = Number(m[1]);
      mm = Number(m[2]);
    } else if ((m = /^([0-9]{2})([0-9]{2})$/.exec(tz))) {
      h = Number(m[1]);
      mm = Number(m[2]);
    } else {
      return null;
    }
    if (h > 23 || mm > 59) return null;
    const mag = h * 3600 + mm * 60;
    offset = rest.startsWith("+") ? mag : -mag;
  } else {
    return null;
  }

  const days = daysFromCivil(year, month, day);
  const utc = days * 86400 + hour * 3600 + minute * 60 + second - offset;
  return utc >= 0 ? utc : null;
}

function isLeapYear(y: number): boolean {
  return (y % 4 === 0 && y % 100 !== 0) || y % 400 === 0;
}

function daysInMonth(y: number, m: number): number {
  if (m === 2) return isLeapYear(y) ? 29 : 28;
  return [4, 6, 9, 11].includes(m) ? 30 : 31;
}

/** Howard Hinnant 的 days_from_civil：1970-01-01 是 0 */
function daysFromCivil(year: number, month: number, day: number): number {
  const y = month <= 2 ? year - 1 : year;
  const era = Math.floor((y >= 0 ? y : y - 399) / 400);
  const yoe = y - era * 400;
  const doy = Math.floor((153 * (month + (month > 2 ? -3 : 9)) + 2) / 5) + day - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146097 + doe - 719468;
}

/** 在对象上按顺序找第一个能解析的时间字段（timestamp、at、updated_at、collected_at、ts） */
export function extractTimestamp(val: unknown): number | null {
  if (typeof val !== "object" || val === null || Array.isArray(val)) return null;
  const obj = val as Record<string, unknown>;
  for (const key of ["timestamp", "at", "updated_at", "collected_at", "ts"]) {
    const ts = parseJsonTimestamp(obj[key]);
    if (ts !== null) return ts;
  }
  return null;
}
