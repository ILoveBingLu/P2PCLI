import { Bot } from "lucide-react";
import type { AgentInfo, AgentQuota, AgentState } from "../api";
import { cn } from "@/lib/utils";
import { intlLocale, t } from "@/i18n";

// 各家命令行 AI 的图标取自 Lobe Icons（MIT）的静态 SVG，放在 assets/agents，见那里的 LICENSE。
// 按图片显示，不内嵌、不引 @lobehub/icons：那个包会带进整套 Lobe UI，而且新版本常常刚发布、过不了 pnpm 的发布时间检查。
// 新增 CLI 时，按后端 agents.rs 的 kind 放一个同名 SVG；没收录的显示通用图标
const files = import.meta.glob<string>("../assets/agents/*.svg", { query: "?url", import: "default", eager: true });
const ICONS: Readonly<Record<string, string>> = Object.fromEntries(
  Object.entries(files).map(([path, url]) => [path.slice(path.lastIndexOf("/") + 1, -4), url]),
);

export function agentStalled(agent: AgentInfo) {
  return agent.state === "working" && agent.unchanged_for != null;
}

function agentStateLabel(state: AgentState) {
  return { working: t("干活中"), waiting: t("等你确认"), idle: t("空闲") }[state];
}

export function agentStateText(agent: AgentInfo) {
  return agentStalled(agent) ? t("可能卡住") : agentStateLabel(agent.state);
}

export function agentStateTip(agent: AgentInfo) {
  const text = `${agent.name} · ${agentStateText(agent)}`;
  if (!agentStalled(agent)) return text;
  const seconds = agent.unchanged_for ?? 0;
  const duration = seconds >= 3600 ? t("{{value}} 小时", { value: Math.floor(seconds / 3600) }) : t("{{value}} 分钟", { value: Math.max(1, Math.floor(seconds / 60)) });
  return t("{{text}}\n终端画面已 {{duration}} 未变化。任务可能仍在执行，也可能卡在工具或 Hook，请到终端检查。", { text, duration });
}

/** AI 的图标；没有收录图标的用通用的机器人图标 */
export function AgentIcon({ kind, className }: { kind: string; className?: string }) {
  const url = Object.hasOwn(ICONS, kind) ? ICONS[kind] : undefined;
  if (!url) return <Bot className={cn("agent-icon", className)} aria-hidden="true" />;
  return <img className={cn("agent-icon", className)} src={url} alt="" aria-hidden="true" draggable={false} />;
}

/** 状态点加文字：干活中蓝色带呼吸，疑似卡住或等待确认黄色，空闲灰色 */
export function AgentStateLabel({ agent, className }: { agent: AgentInfo; className?: string }) {
  const state = agentStalled(agent) ? "stalled" : agent.state;
  return (
    <span className={cn("agent-state", className)} data-state={state} title={agentStateTip(agent)}>
      <span className="agent-state-dot" aria-hidden="true" />
      {agentStateText(agent)}
    </span>
  );
}

/** 终端标签上的设备名：前面是会话里 AI 的图标，AI 在干活或等你时名字后面带个小点 */
export function AgentTabTitle({ name, agent, tip }: { name: string; agent: AgentInfo | null; tip?: string }) {
  const state = agent && agentStalled(agent) ? "stalled" : agent?.state;
  return (
    <>
      {agent && <AgentIcon kind={agent.kind} className="size-3.5 shrink-0" />}
      <span className="truncate" title={agent ? agentStateTip(agent) : tip}>{name}</span>
      {agent && agent.state !== "idle" && (
        <span className="agent-tab-state" data-state={state} aria-label={agentStateText(agent)} />
      )}
    </>
  );
}

/** 额度用到这么多变黄、变红 */
const QUOTA_WARN = 75;
export const QUOTA_ALERT = 90;

/** 300 分钟叫“5 小时”，10080 叫“7 天” */
export function quotaWindowLabel(minutes: number) {
  if (minutes <= 0) return t("额度");
  if (minutes % 1440 === 0) return t("{{value}} 天", { value: minutes / 1440 });
  if (minutes % 60 === 0) return t("{{value}} 小时", { value: minutes / 60 });
  return t("{{minutes}} 分钟", { minutes });
}

/** 今天 18:30、明天 07:00、10月27日 07:00 */
export function resetText(secs: number | null | undefined) {
  if (!secs) return t("重置时间不详");
  const at = new Date(secs * 1000);
  const hm = at.toLocaleTimeString(intlLocale(), { hour: "2-digit", minute: "2-digit" });
  const today = new Date();
  const tomorrow = new Date(Date.now() + 86400000);
  if (at.toDateString() === today.toDateString()) return t("今天 {{hm}} 重置", { hm });
  if (at.toDateString() === tomorrow.toDateString()) return t("明天 {{hm}} 重置", { hm });
  return t("{{value}}月{{value2}}日 {{hm}} 重置", { value: at.getMonth() + 1, value2: at.getDate(), hm });
}

/** 额度：“5 小时 剩 65% · 7 天 剩 25%”，用到 75% 变黄、90% 变红，悬停同时看剩余与已用 */
export function AgentQuotaLabel({ quota }: { quota: AgentQuota }) {
  const ago = Math.max(0, Math.round((Date.now() / 1000 - quota.at) / 60));
  const tip = [
    ...quota.windows.map((w) => {
      const used = Math.max(0, Math.min(100, Math.round(w.used_percent)));
      const rem = 100 - used;
      return t("{{value}}额度剩余 {{rem}}%（已用 {{value2}}%），{{value3}}", {
        value: quotaWindowLabel(w.minutes),
        rem,
        value2: used,
        value3: resetText(w.resets_at),
      });
    }),
    ago < 1 ? t("刚刚读到的") : t("{{ago}} 分钟前的数据", { ago }),
  ].join("\n");
  return (
    <span className="agent-quota" title={tip}>
      {quota.windows.map((w) => {
        const used = Math.max(0, Math.min(100, Math.round(w.used_percent)));
        const rem = 100 - used;
        return (
          <span key={w.minutes} data-level={w.used_percent >= QUOTA_ALERT ? "high" : w.used_percent >= QUOTA_WARN ? "warn" : undefined}>
            {quotaWindowLabel(w.minutes)} {t("剩 {{rem}}%", { rem })}
          </span>
        );
      })}
    </span>
  );
}
