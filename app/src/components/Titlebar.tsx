import { isTauri } from "@tauri-apps/api/core";
import type { ReactNode } from "react";
import { PanelLeftClose, PanelLeftOpen } from "lucide-react";
import logo from "@/assets/logo.svg";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { api, type Overview, type SessionSummary } from "../api";
import { InUseIndicator } from "./InUseIndicator";
import { FriendRelayIndicator } from "./FriendRelayIndicator";
import { LocalDevicePopover } from "./LocalDevicePopover";
import { RescueHostPopover } from "./RescueHostPopover";
import { sidebarShortcut } from "./useSidebar";
import { isCanaryVersion, useAppVersion } from "./useAppVersion";
import { t } from "@/i18n";

export function Titlebar({
  ov,
  onRefresh,
  localDeviceOpen,
  onLocalDeviceOpenChange,
  connectionAction,
  onDiag,
  onSettings,
  sidebarOpen,
  onToggleSidebar,
  onKick,
}: {
  ov: Overview | null;
  onRefresh: () => void;
  localDeviceOpen: boolean;
  onLocalDeviceOpenChange: (open: boolean) => void;
  connectionAction: ReactNode;
  onDiag: () => void;
  onSettings: () => void;
  sidebarOpen: boolean;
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
      {/* 版本号不常驻，鼠标停在名字上能看到；完整的在 设置 → 关于 */}
      <div className="titlebar-brand titlebar-drag" data-tauri-drag-region title={version ? `P2PCLI v${version}` : undefined}>
        <img className="brand-symbol" src={logo} alt="" draggable={false} />
        <div className="flex items-center gap-1.5">
          <strong>P2PCLI</strong>
          {canary && <Badge className="border border-amber-400/60 bg-amber-500/15 text-amber-300">Canary</Badge>}
        </div>
      </div>
      <Button
        variant="ghost"
        size="icon-sm"
        className="titlebar-sidebar-toggle"
        aria-label={sidebarOpen ? t("收起侧边栏") : t("展开侧边栏")}
        aria-expanded={sidebarOpen}
        aria-controls="connection-sidebar"
        title={t("{{value}}侧边栏（{{sidebarShortcut}}）", { value: sidebarOpen ? t("收起") : t("展开"), sidebarShortcut })}
        onPress={onToggleSidebar}
      >
        {sidebarOpen ? <PanelLeftClose /> : <PanelLeftOpen />}
      </Button>
      <div className="titlebar-spacer titlebar-drag" data-tauri-drag-region />
      {/* 右边：有事才出现的状态（好友中继开着、有人在用本机）→ 常用操作 → 本机 */}
      <div className="titlebar-actions">
        <FriendRelayIndicator onOpenSettings={onSettings} />
        <InUseIndicator sessions={ov?.sessions ?? []} screens={ov?.screen_viewers ?? []} onKick={onKick}
          onStopScreen={(v) => void api.stopScreenShare(v.id).then(onRefresh)} />
        {connectionAction}
        <RescueHostPopover />
        <LocalDevicePopover ov={ov} onRefresh={onRefresh} open={localDeviceOpen} onOpenChange={onLocalDeviceOpenChange} onDiag={onDiag} />
      </div>
    </header>
  );
}
