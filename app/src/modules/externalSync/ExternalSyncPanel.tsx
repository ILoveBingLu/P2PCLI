import { ShieldCheck } from "lucide-react";
import type { ModulePanelProps } from "../registry";
import { ModuleSlotOverview } from "../ModuleSlotOverview";
import { t } from "@/i18n";

export default function ExternalSyncPanel(props: ModulePanelProps) {
  return (
    <ModuleSlotOverview
      {...props}
      icon={<ShieldCheck className="size-5" />}
      stageLabel={t("宿主隔离插槽已就绪")}
      stageDetail={t(
        "当前已完成外挂式子模块宿主隔离与按需懒加载边界。外置纯凭证同步后端（S3 / GitHub PAT / WebDAV / 本地同步盘）、单锚点 P2P 分发与自托管二次验证能力将在后续子模块中接入。",
      )}
    />
  );
}
