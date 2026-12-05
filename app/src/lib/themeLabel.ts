// 主题的显示名要翻译，单独放：lib/theme.ts 不依赖翻译，救火页面用它时不会把整套翻译打包进去
import { t } from "@/i18n";
import type { Mode, ThemeId } from "./theme";

export function themeLabel(id: ThemeId, mode: Mode): string {
  switch (id) {
    case "default": return t("默认");
    case "midnight": return t("午夜蓝");
    case "forest": return t("森林");
    case "dusk": return t("暮紫");
    case "amber": return t("琥珀");
    case "black": return mode === "dark" ? t("纯黑") : t("纯白");
  }
}
