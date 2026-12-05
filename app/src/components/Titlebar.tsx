import { isTauri } from "@tauri-apps/api/core";
import type { ReactNode } from "react";
import { ArrowLeft, PanelLeftClose, PanelLeftOpen, Settings, Wifi } from "lucide-react";
import logo from "@/assets/logo.svg";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Separator } from "@/components/ui/separator";
import { api, type Overview, type SessionSummary } from "../api";
import { InUseIndicator } from "./InUseIndicator";
import { FriendRelayIndicator } from "./FriendRelayIndicator";
import { LocalDevicePopover } from "./LocalDevicePopover";
import { PhonePairPopover } from "./PhonePairPopover";
import { RescueHostPopover } from "./RescueHostPopover";
import { sidebarShortcut } from "./useSidebar";
import { isCanaryVersion, useAppVersion } from "./useAppVersion";
import { t } from "@/i18n";

export function Titlebar({
  ov,
  onRefresh,
  localDeviceOpen,
  onLocalDeviceOpenChange,
  terminalCount,
  connectionAction,
  onDiag,
  onSettings,
  settingsEnabled,
  sidebarOpen,
  onBack,
  onToggleSidebar,
  onKick,
}: {
  ov: Overview | null;
  onRefresh: () => void;
  localDeviceOpen: boolean;
  onLocalDeviceOpenChange: (open: boolean) => void;
  terminalCount: number;
  connectionAction: ReactNode;
  onDiag: () => void;
  onSettings: () => void;
  settingsEnabled: boolean;
  sidebarOpen: boolean;
  onBack?: () => void;
  onToggleSidebar: () => void;
  /** 断开一个正连着本机的设备 */
  onKick: (session: SessionSummary) => void;
}) {
  const version = useAppVersion();
  const canary = isCanaryVersion(version);
  const nativeMac = isTauri() && /Macintosh/.test(navigator.userAgent);
  const nativeWindows = isTauri() && /Windows/.test(navigator.userAgent);

  return (
    <header
      className={`app-titlebar${nativeMac ? " titlebar-macos" : ""}${nativeWindows ? " titlebar-windows" : ""}`}
      aria-label={t("应用标题栏")}
    >
      <div className="titlebar-brand titlebar-drag" data-tauri-drag-region>
        <img className="brand-symbol" src={logo} alt="" draggable={false} />
        <div className="flex items-center gap-1.5">
          <strong>P2PCLI</strong>
          {canary && <Badge className="border border-amber-400/60 bg-amber-500/15 text-amber-300">Canary</Badge>}
          {version && <Badge className="border border-[#b78c3f]/50 bg-[#17130c] tabular-nums text-[#e7c477]">v{version}</Badge>}
        </div>
      </div>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label={t("设置")}
        title={t("设置")}
        disabled={!settingsEnabled}
        onClick={onSettings}
      >
        <Settings />
      </Button>
      <Separator orientation="vertical" className="mx-2 h-4 shrink-0 self-center" />
      <Button
        variant={onBack ? "secondary" : "ghost"}
        size={onBack ? "sm" : "icon-sm"}
        className={onBack ? "titlebar-sidebar-toggle gap-1.5 rounded-full px-2.5" : "titlebar-sidebar-toggle"}
        aria-label={onBack ? t("返回工作区") : sidebarOpen ? t("收起侧边栏") : t("展开侧边栏")}
        aria-expanded={onBack ? undefined : sidebarOpen}
        aria-controls={onBack ? undefined : "connection-sidebar"}
        title={onBack ? t("返回工作区") : t("{{value}}侧边栏（{{sidebarShortcut}}）", { value: sidebarOpen ? t("收起") : t("展开"), sidebarShortcut })}
        onPress={onBack ?? onToggleSidebar}
      >
        {onBack ? <><ArrowLeft data-icon="inline-start" /><span>{t("返回")}</span></> : sidebarOpen ? <PanelLeftClose /> : <PanelLeftOpen />}
      </Button>
      <div className="titlebar-spacer titlebar-drag" data-tauri-drag-region />
      <div className="titlebar-actions">
        <FriendRelayIndicator onOpenSettings={onSettings} />
        <InUseIndicator sessions={ov?.sessions ?? []} screens={ov?.screen_viewers ?? []} onKick={onKick}
          onStopScreen={(v) => void api.stopScreenShare(v.id).then(onRefresh)} />
        <Badge variant="outline">{terminalCount} {t("个终端")}</Badge>
        {connectionAction}
        <RescueHostPopover />
        <PhonePairPopover ov={ov} />
        <LocalDevicePopover ov={ov} onRefresh={onRefresh} open={localDeviceOpen} onOpenChange={onLocalDeviceOpenChange} />
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={t("查看网络诊断")}
          title={t("查看网络诊断")}
          onClick={onDiag}
        >
          <Wifi />
        </Button>
      </div>
    </header>
  );
}
