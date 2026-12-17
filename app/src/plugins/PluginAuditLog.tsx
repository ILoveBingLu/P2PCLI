import { useEffect, useState } from "react";
import { LoaderCircle } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { intlLocale, t } from "@/i18n";
import { pluginApi, type AuditEntry } from "./api";

const LIMIT = 50;

function outcomeBadge(outcome: AuditEntry["outcome"]): { text: string; variant: "success" | "secondary" | "warning" | "destructive" | "outline" } {
  switch (outcome) {
    case "ok": return { text: t("完成"), variant: "success" };
    case "allowed": return { text: t("已允许"), variant: "secondary" };
    case "denied": return { text: t("已拒绝"), variant: "warning" };
    case "not_declared": return { text: t("未声明权限"), variant: "destructive" };
    default: return { text: t("失败"), variant: "destructive" };
  }
}

/** 一个插件最近 50 条操作记录，新的在前。展开时才读 */
export function PluginAuditLog({ pluginId }: { pluginId: string }) {
  const [entries, setEntries] = useState<AuditEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    pluginApi.audit(pluginId, LIMIT)
      .then((list) => alive && setEntries(list))
      .catch((e) => alive && setError(String(e)));
    return () => {
      alive = false;
    };
  }, [pluginId]);

  if (error) return <p className="text-xs text-destructive">{error}</p>;
  if (!entries) {
    return (
      <div className="flex items-center gap-2 text-xs text-muted-foreground" role="status">
        <LoaderCircle className="size-3.5 animate-spin" />
        {t("正在读取操作记录…")}
      </div>
    );
  }
  if (entries.length === 0) return <p className="text-xs text-muted-foreground">{t("还没有操作记录")}</p>;

  return (
    <ul className="flex max-h-64 flex-col gap-1 overflow-y-auto text-xs">
      {entries.map((entry, i) => {
        const badge = outcomeBadge(entry.outcome);
        return (
          <li key={`${entry.at}:${i}`} className="flex flex-wrap items-center gap-2 rounded-md px-2 py-1 odd:bg-background/50">
            <span className="shrink-0 tabular-nums text-muted-foreground">
              {new Date(entry.at).toLocaleString(intlLocale(), { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit" })}
            </span>
            <span className="font-mono">{entry.method}</span>
            {entry.device && <span className="min-w-0 max-w-48 truncate font-mono text-muted-foreground" title={entry.device}>{entry.device}</span>}
            <Badge variant={badge.variant}>{badge.text}</Badge>
            {entry.error && <span className="w-full break-all text-muted-foreground">{entry.error}</span>}
          </li>
        );
      })}
    </ul>
  );
}
