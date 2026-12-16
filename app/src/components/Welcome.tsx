import { useState, type ReactNode } from "react";
import { ArrowRight, LayoutGrid, LoaderCircle, Map as MapIcon, Monitor, Radar, RefreshCw } from "lucide-react";
import logo from "@/assets/logo.svg";
import type { Overview } from "../api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty";
import { t } from "@/i18n";

/** 首页看卡片还是地图，记在本机 */
const HOME_VIEW_KEY = "p2pcli.home.view";

export function Welcome({
  ov,
  onSettings,
  onConnect,
  onLocalDevice,
  onScanNearby,
  scanning,
  cards,
  map,
  onRefresh,
}: {
  ov: Overview | null;
  onSettings: () => void;
  onConnect: () => void;
  onLocalDevice: () => void;
  onScanNearby: () => void;
  scanning: boolean;
  /** 有设备时首页放设备卡片，「本机信息、开始连接、附近设备」挪到右上角 */
  cards?: ReactNode;
  /** 设备地图：和卡片二选一，右上角切换，记住上次看的是哪个 */
  map?: ReactNode;
  /** 首页上的刷新：马上重新探一遍设备，壁纸也重新拿 */
  onRefresh?: () => void;
}) {
  const [refreshing, setRefreshing] = useState(false);
  const [showMap, setShowMap] = useState(() => localStorage.getItem(HOME_VIEW_KEY) === "map");
  const pickView = (mapView: boolean) => {
    setShowMap(mapView);
    localStorage.setItem(HOME_VIEW_KEY, mapView ? "map" : "cards");
  };
  const actions = (
    <>
      <Button variant="ghost" className="text-muted-foreground" onClick={onLocalDevice}>
        <Monitor data-icon="inline-start" />{t("本机信息")}
      </Button>
      <Button onClick={onConnect}>
        {t("开始连接")}
        <ArrowRight data-icon="inline-end" />
      </Button>
      <Button variant="ghost" className="text-muted-foreground" onClick={onScanNearby} disabled={scanning}>
        {scanning ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Radar data-icon="inline-start" />}
        {t("附近设备")}
      </Button>
    </>
  );
  const serverAlert = ov?.server.state === "none" && (
    <Alert>
      <AlertTitle>{t("先配置牵线服务器")}</AlertTitle>
      <AlertDescription>
        {t("配置后即可获取设备码。")}
        <Button variant="link" size="sm" onClick={onSettings}>
          {t("打开设置")}
          <ArrowRight data-icon="inline-end" />
        </Button>
      </AlertDescription>
    </Alert>
  );
  if (cards) {
    const mapActive = Boolean(showMap && map);
    return (
      <div className={mapActive ? "welcome-scroll is-map" : "welcome-scroll"}>
        <section className={mapActive ? "home-devices is-map" : "home-devices"} aria-labelledby="home-devices-title">
          <header className="home-devices-head">
            <div className="flex items-center gap-1">
              <h2 id="home-devices-title">{t("我的设备")}</h2>
              {onRefresh && (
                <Button variant="ghost" size="icon-sm" className="text-muted-foreground" isDisabled={refreshing}
                  aria-label={t("刷新状态")} title={t("重新探测这些设备，壁纸也重新获取")}
                  onPress={() => {
                    onRefresh();
                    // 探一轮要几秒，转一会儿让人知道点上了
                    setRefreshing(true);
                    window.setTimeout(() => setRefreshing(false), 2500);
                  }}>
                  <RefreshCw className={refreshing ? "animate-spin" : undefined} />
                </Button>
              )}
              {map && (
                <div className="home-view-switch" role="group" aria-label={t("显示方式")}>
                  <Button variant={showMap ? "ghost" : "secondary"} size="icon-sm" aria-pressed={!showMap}
                    aria-label={t("卡片")} title={t("卡片")} onPress={() => pickView(false)}>
                    <LayoutGrid />
                  </Button>
                  <Button variant={showMap ? "secondary" : "ghost"} size="icon-sm" aria-pressed={showMap}
                    aria-label={t("地图")} title={t("设备地图：按外网 IP 估算的城市")} onPress={() => pickView(true)}>
                    <MapIcon />
                  </Button>
                </div>
              )}
            </div>
            <div className="flex flex-wrap items-center justify-end gap-2">{actions}</div>
          </header>
          {serverAlert}
          {mapActive ? map : cards}
        </section>
      </div>
    );
  }
  return (
    <div className="welcome-scroll">
      <Empty className="welcome">
        <img
          src={logo}
          className="size-14 shrink-0 object-contain"
          alt="P2PCLI"
          draggable={false}
        />
        <EmptyHeader>
          <EmptyTitle>
            <h2>{t("连接远程设备")}</h2>
          </EmptyTitle>
          <EmptyDescription>
            {t("输入设备码和配对密码，开始远程终端会话。")}
          </EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <div className="flex flex-wrap items-center justify-center gap-2">{actions}</div>
          {serverAlert}
        </EmptyContent>
      </Empty>
    </div>
  );
}
