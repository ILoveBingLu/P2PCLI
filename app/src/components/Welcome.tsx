import type { ReactNode } from "react";
import { ArrowRight, LoaderCircle, Monitor, Radar } from "lucide-react";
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

export function Welcome({
  ov,
  onSettings,
  onConnect,
  onLocalDevice,
  onScanNearby,
  scanning,
  cards,
}: {
  ov: Overview | null;
  onSettings: () => void;
  onConnect: () => void;
  onLocalDevice: () => void;
  onScanNearby: () => void;
  scanning: boolean;
  /** 有设备时首页放设备卡片，「本机信息、开始连接、附近设备」挪到右上角 */
  cards?: ReactNode;
}) {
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
    return (
      <div className="welcome-scroll">
        <section className="home-devices" aria-labelledby="home-devices-title">
          <header className="home-devices-head">
            <h2 id="home-devices-title">{t("我的设备")}</h2>
            <div className="flex flex-wrap items-center justify-end gap-2">{actions}</div>
          </header>
          {serverAlert}
          {cards}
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
