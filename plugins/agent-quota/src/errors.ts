import { isP2PError } from "@p2pcli/plugin-sdk";
import { UnsafePathError } from "./quota/safety.ts";

/** 把调用失败换成给用户看的一句话。按 code 分情况，别靠 message 判断 */
export function errorText(e: unknown): string {
  if (isP2PError(e)) {
    switch (e.code) {
      case "denied":
        return "你在弹窗里拒绝了这一步。需要的话再点一次，选“同意”。";
      case "unreachable":
        return "连不上这台设备，它可能离线了，稍后再试。";
      case "no_such_device":
        return "这台设备已经不在设备列表里了，刷新一下。";
      case "not_declared":
        return `插件清单里少声明了权限（插件的问题）：${e.message}`;
      case "quota_exceeded":
        return "插件存的数据超过上限了，可以在设置里清除插件数据。";
      default:
        return e.message;
    }
  }
  if (e instanceof UnsafePathError) return e.message;
  if (isAbort(e)) return "已取消。";
  return e instanceof Error ? e.message : String(e);
}

export function isAbort(e: unknown): boolean {
  return typeof e === "object" && e !== null && (e as { name?: unknown }).name === "AbortError";
}

/**
 * 整台设备都不用再往下试的错误：离线、被拒、设备没了、清单漏了权限。
 * 其他错误（如文件不存在、不是文本）只影响那一个文件。
 */
export function isDeviceLevelError(e: unknown): boolean {
  return isP2PError(e) && ["unreachable", "denied", "no_such_device", "not_declared"].includes(e.code);
}
