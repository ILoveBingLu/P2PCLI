import { Gauge } from "lucide-react";
import type { ModulePanelProps } from "../registry";
import { ModuleSlotOverview } from "../ModuleSlotOverview";
import { t } from "@/i18n";

export default function AgentQuotaPanel(props: ModulePanelProps) {
  return (
    <ModuleSlotOverview
      {...props}
      icon={<Gauge className="size-5" />}
      stageLabel={t("宿主隔离插槽已就绪")}
      stageDetail={t(
        "当前已完成外挂式子模块宿主隔离与按需懒加载边界。本机静态文件被动读取、受控官方 CLI 探针冷却与熔断护栏及跨机配额总览看板将在后续子模块中接入。",
      )}
    />
  );
}
