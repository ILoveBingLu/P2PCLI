import { Checkbox, Description } from "@heroui/react";
import { Check } from "lucide-react";
import { t } from "@/i18n";

export function RendezvousDualSection({
  visible,
  enabled,
  disabled,
  onChange,
}: {
  visible: boolean;
  enabled: boolean;
  disabled: boolean;
  onChange: (next: boolean) => void;
}) {
  if (!visible) return null;
  return (
    <Checkbox isSelected={enabled} onChange={onChange} isDisabled={disabled} className="-mt-1 pl-1">
      <Checkbox.Content className="gap-3 text-sm">
        <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
        {t("同时开启内置双活牵线（推荐）")}
      </Checkbox.Content>
      <Description className="pl-7 text-xs text-muted-foreground">
        {t("同时连接国内与 Cloudflare 两组内置牵线节点：无论对方选哪一组，都能用同一个 9 位设备码或直接互通，其中一组故障时另一组自动兜底。")}
      </Description>
    </Checkbox>
  );
}
