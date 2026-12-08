import { api, type RelayEntry } from "../api";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";

/** 连不上中继时的原始报错翻成一句好友能看懂、知道该怎么办的话 */
export function relayErrorHint(raw: string): string {
  const e = raw.toLowerCase();
  if (/鉴权|401|403|token|口令/.test(e)) return t("口令过期或被收回了，请好友重新复制一条发过来");
  if (/证书|certificate|fingerprint|指纹/.test(e)) return t("证书对不上，好友那边可能重装过，请好友重新复制一条口令");
  if (/10054|reset|强迫关闭|forcibly/.test(e)) {
    return t("连接被对方断开：好友可能没开着共享，或者本机开着代理软件（TUN / 增强模式）把连接转走了。关掉代理再试，或请好友确认共享开着");
  }
  if (/refused|拒绝|10061|os error 61\b|os error 111\b/.test(e)) return t("好友那边没开着共享，或者电脑关机、睡眠了");
  if (/超时|timed out|timeout/.test(e)) return t("连接超时：好友的电脑可能不在线，或者外面连不进好友的网络");
  return raw;
}

/** 刚导入的中继马上测一次，连不上当场说原因，不让它悄悄失败。导入成功的提示也由它出 */
export async function checkImportedRelay(entry: RelayEntry): Promise<void> {
  try {
    const [res] = await api.relayProbePool({ include_official: false, entries: [{ ...entry, enabled: true }], device_preferred: {} });
    if (!res) return;
    if (res.online) {
      toast.success(res.rtt_ms != null
        ? t("「{{name}}」连通了（{{ms}} 毫秒），直连不上时会经它转发", { name: entry.name, ms: res.rtt_ms })
        : t("「{{name}}」连通了，直连不上时会经它转发", { name: entry.name }));
    } else {
      toast.notice(t("「{{name}}」已导入，但现在连不上", { name: entry.name }), { description: relayErrorHint(res.error ?? ""), warning: true });
    }
  } catch {
    // 测不了（比如网络刚切换）就只说导入好了，设置页的中继列表里还能看到状态
    toast.success(t("已导入中继节点「{{name}}」并生效", { name: entry.name }));
  }
}
