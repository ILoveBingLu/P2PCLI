import { useState } from "react";
import { Check } from "lucide-react";
import { Checkbox, Description, ListBox, Select } from "@heroui/react";
import { api, type ScreenSettings as ScreenSettingsView } from "../api";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";

const CLIP_LIMIT_MB_OPTIONS = [20, 50, 100, 200, 512];

export function WinClipSettings({
  s,
  onChange,
}: {
  s: ScreenSettingsView;
  onChange: (next: ScreenSettingsView) => void;
}) {
  const [busy, setBusy] = useState(false);
  if (!s.clip_hdrop_supported) return null;

  const enabled = s.clip_hdrop_enabled ?? true;
  const maxMb = s.clip_hdrop_max_mb ?? 100;

  const save = async (nextEnabled: boolean, nextMaxMb: number) => {
    setBusy(true);
    try {
      onChange(await api.setScreenClipSettings(nextEnabled, nextMaxMb));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="flex flex-col gap-3 rounded-lg border border-border/60 p-3">
      <Checkbox
        isSelected={enabled}
        onChange={(checked) => void save(checked, maxMb)}
        isDisabled={busy}
      >
        <Checkbox.Content className="gap-3 text-sm">
          <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
          {t("远程复制文件时兼容微信 / QQ / 飞书直接粘贴（CF_HDROP 混合落地）")}
        </Checkbox.Content>
        <Description className="pl-7 text-xs text-muted-foreground">
          {t("关闭后仅使用虚拟文件格式（只对资源管理器生效）；开启后小文件自动预先缓存、大文件在低于阈值时按需落地，不占额外带宽。")}
        </Description>
      </Checkbox>

      {enabled && (
        <div className="flex items-center gap-3 pl-7">
          <span className="text-xs text-muted-foreground">{t("自动落地总大小上限")}</span>
          <Select
            aria-label={t("自动落地总大小上限")}
            selectedKey={String(maxMb)}
            isDisabled={busy}
            onSelectionChange={(key) => {
              if (key != null) void save(enabled, Number(key));
            }}
          >
            <Select.Trigger className="w-36"><Select.Value /><Select.Indicator /></Select.Trigger>
            <Select.Popover>
              <ListBox>
                {CLIP_LIMIT_MB_OPTIONS.map((mb) => (
                  <ListBox.Item key={String(mb)} id={String(mb)} textValue={`${mb} MB`}>
                    {mb} MB{mb === 100 ? ` (${t("默认")})` : ""}
                  </ListBox.Item>
                ))}
              </ListBox>
            </Select.Popover>
          </Select>
        </div>
      )}
    </div>
  );
}
