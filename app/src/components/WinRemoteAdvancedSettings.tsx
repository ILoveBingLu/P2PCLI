import { useCallback, useEffect, useState } from "react";
import { ListBox, Select } from "@heroui/react";
import { RefreshCw } from "lucide-react";
import {
  api,
  type VddStatusView,
  type WinMicEndpointView,
  type WinServiceStatusView,
} from "../api";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";

export function WinRemoteAdvancedSettings() {
  const [svc, setSvc] = useState<WinServiceStatusView | null>(null);
  const [vdd, setVdd] = useState<VddStatusView | null>(null);
  const [mic, setMic] = useState<WinMicEndpointView | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    try {
      const [s, v, m] = await Promise.all([
        api.winServiceStatus().catch(() => null),
        api.winVddStatus().catch(() => null),
        api.winMicStatus().catch(() => null),
      ]);
      setSvc(s);
      setVdd(v);
      setMic(m);
    } catch { /* ignore */ }
  }, []);

  useEffect(() => {
    void loadAll();
    const onFocus = () => void loadAll();
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [loadAll]);

  const anySupported = !!(svc?.supported || vdd?.supported || mic?.supported);
  if (!anySupported) return null;

  const runSvc = async (op: string, fn: () => Promise<WinServiceStatusView>, okMsg: string) => {
    setBusy(op);
    try {
      setSvc(await fn());
      toast.success(okMsg);
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusy(null);
    }
  };

  const runVdd = async (op: string, fn: () => Promise<VddStatusView>, okMsg: string) => {
    setBusy(op);
    try {
      setVdd(await fn());
      toast.success(okMsg);
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusy(null);
    }
  };

  const selectMic = async (key: string | null) => {
    setBusy("mic");
    try {
      setMic(await api.winMicSelect(key === "__auto__" ? null : key));
      toast.success(t("已保存虚拟麦克风写入端点"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusy(null);
    }
  };

  const selectedMicKey = mic?.selected_device ?? "__auto__";
  const selectedDeviceObj = mic?.devices.find(
    (d) => d.id === mic.selected_device || d.name === mic.selected_device,
  );
  const physicalWarn = !!(selectedDeviceObj && !selectedDeviceObj.is_virtual);

  return (
    <div className="flex flex-col gap-3">
      {svc?.supported && (
        <div className="flex flex-col gap-2.5 rounded-lg border border-border/60 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-sm font-medium">
              {t("可选 Windows 系统服务（攻克 UAC / 管理员窗口 / 锁屏重连）")}
            </span>
            <div className="flex items-center gap-1.5">
              {svc.installed ? (
                <Badge variant={svc.running ? "success" : "warning"}>
                  {svc.running ? t("服务运行中") : t("已安装未运行")}
                </Badge>
              ) : (
                <Badge variant="outline">{t("未安装（零权限默认模式）")}</Badge>
              )}
              {svc.helper_connected && (
                <Badge variant="secondary">{t("高权限助手已就绪")}</Badge>
              )}
            </div>
          </div>
          <p className="text-xs text-muted-foreground">
            {svc.note ??
              t("保留普通用户免安装零门槛体验为默认；启用后可在锁屏与重启登录界面直接接入，并操作 UAC 弹窗及管理员窗口。")}
          </p>
          <div className="flex flex-wrap items-center gap-2">
            {!svc.installed ? (
              <Button
                size="xs"
                variant="outline"
                disabled={busy != null || (!svc.can_install && !svc.bundled_available)}
                onPress={() => void runSvc("svc-install", api.winServiceInstall, t("已安装并启动 Windows 系统服务"))}
              >
                {t("一键安装系统服务（需 UAC）")}
              </Button>
            ) : (
              <>
                {!svc.running ? (
                  <Button
                    size="xs"
                    variant="outline"
                    disabled={busy != null}
                    onPress={() => void runSvc("svc-start", api.winServiceStart, t("已启动系统服务"))}
                  >
                    {t("启动服务")}
                  </Button>
                ) : (
                  <Button
                    size="xs"
                    variant="outline"
                    disabled={busy != null}
                    onPress={() => void runSvc("svc-stop", api.winServiceStop, t("已停止系统服务"))}
                  >
                    {t("停止服务")}
                  </Button>
                )}
                <Button
                  size="xs"
                  variant="destructive"
                  disabled={busy != null}
                  onPress={() => void runSvc("svc-uninstall", api.winServiceUninstall, t("已卸载系统服务"))}
                >
                  {t("卸载系统服务")}
                </Button>
              </>
            )}
            <Button
              size="icon-xs"
              variant="ghost"
              disabled={busy != null}
              aria-label={t("刷新状态")}
              title={t("刷新状态")}
              onPress={() => void loadAll()}
            >
              <RefreshCw className="size-3.5" />
            </Button>
          </div>
        </div>
      )}

      {vdd?.supported && (
        <div className="flex flex-col gap-2.5 rounded-lg border border-border/60 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-sm font-medium">
              {t("Windows 虚拟显示器（VDD 动态分辨率 / 无头主机）")}
            </span>
            <Badge
              variant={
                vdd.state === "ready"
                  ? "success"
                  : vdd.state === "disabled"
                    ? "warning"
                    : "outline"
              }
            >
              {vdd.state === "ready"
                ? t("驱动就绪")
                : vdd.state === "disabled"
                  ? t("已安装未启用")
                  : t("未安装")}
            </Badge>
          </div>
          <p className="text-xs text-muted-foreground">
            {vdd.note ??
              t("已接入开源 Virtual-Display-Driver（{{arch}}）：支持无物理显示器抓屏，并在远控菜单中按窗口比例与 HiDPI 动态匹配。", {
                arch: vdd.arch || "x86_64",
              })}
          </p>
          <div className="flex flex-wrap items-center gap-2">
            {vdd.state === "not_installed" ? (
              <Button
                size="xs"
                variant="outline"
                disabled={busy != null}
                onPress={() => void runVdd("vdd-install", api.winVddInstall, t("已拉起虚拟显示器驱动安装程序"))}
              >
                {t("一键引导安装 VDD（需 UAC）")}
              </Button>
            ) : vdd.state === "disabled" ? (
              <Button
                size="xs"
                variant="outline"
                disabled={busy != null}
                onPress={() =>
                  void runVdd("vdd-on", () => api.winVddSetEnabled(true), t("已启用虚拟显示器"))
                }
              >
                {t("启用虚拟显示器")}
              </Button>
            ) : (
              <Button
                size="xs"
                variant="outline"
                disabled={busy != null}
                onPress={() =>
                  void runVdd("vdd-off", () => api.winVddSetEnabled(false), t("已禁用虚拟显示器"))
                }
              >
                {t("禁用虚拟显示器")}
              </Button>
            )}
            <Button
              size="icon-xs"
              variant="ghost"
              disabled={busy != null}
              aria-label={t("刷新状态")}
              title={t("刷新状态")}
              onPress={() => void loadAll()}
            >
              <RefreshCw className="size-3.5" />
            </Button>
          </div>
        </div>
      )}

      {mic?.supported && (
        <div className="flex flex-col gap-2.5 rounded-lg border border-border/60 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-sm font-medium">
              {t("被控端虚拟麦克风写入端点（双向语音穿透）")}
            </span>
            <Badge variant={mic.driver_ready ? "success" : "outline"}>
              {mic.driver_ready
                ? mic.active_device ?? t("已就绪")
                : t("未检测到虚拟声卡")}
            </Badge>
          </div>
          <p className="text-xs text-muted-foreground">
            {mic.install_hint ??
              t("主控端手动点击工具列麦克风按钮后，语音将写入此处选定的虚拟声卡播放端点（默认为自动匹配 VB-Audio / VirtualDrivers 虚拟线缆）。")}
          </p>
          <div className="flex flex-wrap items-center gap-3">
            <span className="text-xs text-muted-foreground">{t("写入音频端点")}</span>
            <Select
              aria-label={t("写入音频端点")}
              selectedKey={selectedMicKey}
              isDisabled={busy != null}
              onSelectionChange={(key) => {
                if (key != null) void selectMic(String(key));
              }}
            >
              <Select.Trigger className="w-64">
                <Select.Value />
                <Select.Indicator />
              </Select.Trigger>
              <Select.Popover>
                <ListBox>
                  <ListBox.Item key="__auto__" id="__auto__" textValue={t("自动识别虚拟麦克风驱动")}>
                    {t("自动识别虚拟麦克风驱动")}
                  </ListBox.Item>
                  {mic.devices.map((d) => (
                    <ListBox.Item key={d.id} id={d.id} textValue={d.name}>
                      {d.name}
                      {d.is_virtual ? ` (${t("虚拟声卡")})` : ` (${t("物理设备")})`}
                    </ListBox.Item>
                  ))}
                </ListBox>
              </Select.Popover>
            </Select>
          </div>
          {physicalWarn && (
            <p className="text-xs text-amber-500">
              {t("注意：当前选中的是物理播放设备，远程麦语音将直接从扬声器放出，而非送入远程会议软件麦克风。")}
            </p>
          )}
        </div>
      )}
    </div>
  );
}
