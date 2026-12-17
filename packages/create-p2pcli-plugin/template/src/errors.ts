import { isP2PError } from "@p2pcli/plugin-sdk";

/** 把调用失败换成给用户看的一句话。按 code 分情况，别靠 message 判断 */
export function errorText(e: unknown): string {
  if (isP2PError(e)) {
    switch (e.code) {
      case "denied":
        return "你在弹窗里拒绝了这一步。需要的话再点一次，选“同意”。";
      case "unreachable":
        return "连不上这台设备，它可能离线了，稍后再试。";
      case "not_declared":
        return `插件没在 plugin.json 里声明需要的权限：${e.message}`;
      default:
        return e.message;
    }
  }
  return e instanceof Error ? e.message : String(e);
}
