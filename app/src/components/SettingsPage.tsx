import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { ArrowDownUp, ImagePlus, Bot, Check, Download, FolderOpen, Globe2, Info, Monitor, Network, LoaderCircle, LockKeyhole, Palette, Puzzle, RefreshCw, ShieldCheck, SlidersHorizontal, SquareTerminal, Trash2, Waypoints } from "lucide-react";
import { Tabs, Checkbox, Description, Radio, RadioGroup, Switch } from "@heroui/react";
import { api, platformLabel, type CliStatus, type InstalledAgent, type Overview, type ProxyMode, type RelayPoolConfig, type SettingsView, type SystemPermission } from "../api";
import { AboutPanel } from "./AboutPanel";
import { AiHintSettings } from "./AiHintSettings";
import { FriendRelaySection } from "./FriendRelaySection";
import { OptionalModulesSection } from "./OptionalModulesSection";
import { useOptionalModules } from "./useOptionalModules";
import { usePlugins } from "../plugins/usePlugins";
import { RelayPoolSection } from "./RelayPoolSection";
import { ScreenSettings } from "./ScreenSettings";
import { RendezvousDualSection } from "./RendezvousDualSection";
import { SettingsGroup } from "./SettingsGroup";
import { AgentIcon } from "./Agent";
import { Badge } from "@/components/ui/badge";
import { toast } from "@/components/ui/toast";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty";
import { OverlayScroll } from "./OverlayScroll";
import { PlatformIcon } from "./PlatformIcon";
import { isCanaryVersion } from "./useAppVersion";
import { type useUpdater } from "./useUpdater";
import { applyLocaleChoice, intlLocale, storedLocaleChoice, t, tr, type LocaleChoice } from "@/i18n";
import { isMobile } from "@/lib/platform";
import { currentAppearance, resolveTheme, setAppearance, setThemeId, THEME_IDS, useAppTheme, type Appearance } from "@/lib/theme";
import { themeLabel } from "@/lib/themeLabel";
import { BACKDROP_KINDS, MAX_BLUR, selectBackdrop, setBackdropImage, updateBackdrop, useBackdrop, useBackdropImage, type BackdropKind } from "@/lib/backdrop";

/** 牵线服务器选“自定义”时的取值，预设项的取值就是它的地址 */
const CUSTOM_SERVER = "custom";

/** 界面语言立刻生效 */
function LanguageField() {
  const [choice, setChoice] = useState<LocaleChoice>(() => storedLocaleChoice());
  return (
    <RadioGroup
      value={choice}
      onChange={(value) => {
        const next = value as LocaleChoice;
        setChoice(next);
        void applyLocaleChoice(next);
      }}
    >
      <FieldLabel>{t("界面语言")}</FieldLabel>
      <Radio value="system">
        <Radio.Content className="gap-3 text-sm">
          <Radio.Control><Radio.Indicator /></Radio.Control>
          {t("跟随系统")}
        </Radio.Content>
      </Radio>
      <Radio value="zh-CN">
        <Radio.Content className="gap-3 text-sm">
          <Radio.Control><Radio.Indicator /></Radio.Control>
          {t("简体中文")}
        </Radio.Content>
      </Radio>
      <Radio value="en">
        <Radio.Content className="gap-3 text-sm">
          <Radio.Control><Radio.Indicator /></Radio.Control>
          {t("English")}
        </Radio.Content>
      </Radio>
      <FieldDescription>
        {t("跟随系统时，中文环境用简体中文，其他环境用英文。")}
      </FieldDescription>
    </RadioGroup>
  );
}

/** 外观：跟随系统、浅色、深色。立刻生效，所有窗口一起换；终端一直是深色 */
function AppearanceField() {
  const [choice, setChoice] = useState<Appearance>(() => currentAppearance());
  return (
    <RadioGroup
      value={choice}
      onChange={(value) => {
        const next = value as Appearance;
        setChoice(next);
        setAppearance(next);
      }}
    >
      <FieldLabel>{t("外观")}</FieldLabel>
      <Radio value="system">
        <Radio.Content className="gap-3 text-sm">
          <Radio.Control><Radio.Indicator /></Radio.Control>
          {t("跟随系统")}
        </Radio.Content>
      </Radio>
      <Radio value="light">
        <Radio.Content className="gap-3 text-sm">
          <Radio.Control><Radio.Indicator /></Radio.Control>
          {t("浅色")}
        </Radio.Content>
      </Radio>
      <Radio value="dark">
        <Radio.Content className="gap-3 text-sm">
          <Radio.Control><Radio.Indicator /></Radio.Control>
          {t("深色")}
        </Radio.Content>
      </Radio>
      <FieldDescription>{t("浅色外观下终端仍保持深色。")}</FieldDescription>
    </RadioGroup>
  );
}

/** 配色立刻生效；色块按当前的深浅色显示 */
function ThemeField() {
  const theme = useAppTheme();
  return (
    <div className="flex flex-col gap-2">
      <FieldLabel id="theme-label">{t("界面主题")}</FieldLabel>
      <div className="theme-swatches" role="radiogroup" aria-labelledby="theme-label">
        {THEME_IDS.map((id) => {
          const [background, surface, accent] = resolveTheme(id, theme.mode).preview;
          return (
            <button
              key={id}
              type="button"
              role="radio"
              aria-checked={theme.id === id}
              className="theme-swatch"
              onClick={() => setThemeId(id)}
            >
              <span className="theme-swatch-preview" style={{ background }} aria-hidden="true">
                <span style={{ background: surface }} />
                <span style={{ background: accent }} />
              </span>
              <span className="theme-swatch-label">
                {theme.id === id && <Check aria-hidden="true" />}
                {themeLabel(id, theme.mode)}
              </span>
            </button>
          );
        })}
      </div>
      <FieldDescription>{t("换底色色调和强调色，浅色、深色各有一套。")}</FieldDescription>
    </div>
  );
}

function backdropLabel(kind: BackdropKind): string {
  switch (kind) {
    case "none": return t("无");
    case "dots": return t("点阵");
    case "grid": return t("网格");
    case "stripes": return t("斜纹");
    case "glow": return t("光晕");
    case "image": return t("图片");
  }
}

/** 背景图案：只铺在主窗口终端以外的地方，立刻生效 */
function BackdropField() {
  const { kind, opacity, blur } = useBackdrop();
  const image = useBackdropImage();
  const fileInput = useRef<HTMLInputElement>(null);
  const [loading, setLoading] = useState(false);
  const pickImage = () => fileInput.current?.click();
  return (
    <div className="flex flex-col gap-2">
      <FieldLabel id="backdrop-label">{t("背景图案")}</FieldLabel>
      <div className="theme-swatches" role="radiogroup" aria-labelledby="backdrop-label">
        {BACKDROP_KINDS.map((item) => (
          <button
            key={item}
            type="button"
            role="radio"
            aria-checked={kind === item}
            className="theme-swatch"
            disabled={item === "image" && loading}
            onClick={() => {
              if (item === "image" && !image) pickImage();
              else selectBackdrop(item);
            }}
          >
            <span
              className="theme-swatch-preview backdrop-art flex items-center justify-center"
              data-kind={item}
              style={item === "image" && image ? { backgroundImage: `url("${image}")` } : undefined}
              aria-hidden="true"
            >
              {item === "image" && !image && (loading ? <LoaderCircle className="size-4 animate-spin text-muted-foreground" /> : <ImagePlus className="size-4 text-muted-foreground" />)}
            </span>
            <span className="theme-swatch-label">
              {kind === item && <Check aria-hidden="true" />}
              {backdropLabel(item)}
            </span>
          </button>
        ))}
      </div>
      <input
        ref={fileInput}
        type="file"
        accept="image/*"
        hidden
        onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (!file) return;
          setLoading(true);
          setBackdropImage(file)
            .catch((err) => toast.error(t("读不了这张图片：{{error}}", { error: String(err) })))
            .finally(() => setLoading(false));
        }}
      />
      {kind !== "none" && (
        <div className="flex flex-col gap-2 pt-1">
          <label className="backdrop-slider">
            {t("浓淡")}
            <input type="range" min={5} max={100} value={opacity} onChange={(e) => updateBackdrop({ opacity: Number(e.target.value) })} />
            <output>{opacity}%</output>
          </label>
          {kind === "image" && (
            <label className="backdrop-slider">
              {t("模糊")}
              <input type="range" min={0} max={MAX_BLUR} value={blur} onChange={(e) => updateBackdrop({ blur: Number(e.target.value) })} />
              <output>{blur}px</output>
            </label>
          )}
          {kind === "image" && (
            <div>
              <Button variant="outline" size="sm" onClick={pickImage} disabled={loading}>
                {loading ? <LoaderCircle className="animate-spin" /> : <ImagePlus />}
                {t("换一张图片")}
              </Button>
            </div>
          )}
        </div>
      )}
      <FieldDescription>{t("铺在标题栏、侧边栏、首页和设置页底下，终端里不显示。图案颜色跟着主题走。")}</FieldDescription>
    </div>
  );
}

/** 左边菜单的分类，右边标题也用这个名字；group 相同的排在一起，组名写在每组第一项上面 */
function settingsSections() {
  return [
    { id: "general", label: t("通用"), icon: SlidersHorizontal, group: t("基础") },
    { id: "appearance", label: t("外观"), icon: Palette, group: t("基础") },
    { id: "network", label: t("网络"), icon: Globe2, group: t("连接") },
    { id: "relay", label: t("中继"), icon: Waypoints, group: t("连接") },
    { id: "devices", label: t("设备与信任"), icon: ShieldCheck, group: t("连接") },
    { id: "screen", label: t("远程控制"), icon: Monitor, group: t("功能") },
    { id: "files", label: t("文件传输"), icon: ArrowDownUp, group: t("功能") },
    { id: "ai", label: t("AI 与命令行"), icon: Bot, group: t("功能") },
    { id: "modules", label: t("插件"), icon: Puzzle, group: t("功能") },
    { id: "permissions", label: t("系统权限"), icon: LockKeyhole, group: t("系统") },
    { id: "about", label: t("关于"), icon: Info, group: t("系统") },
  ];
}

/** 手机上留下的设置分类：手机只当连接的一方，没有本机的 AI、命令行工具和系统权限，也不能被别人连 */
const MOBILE_SECTIONS = ["general", "appearance", "network", "relay", "files", "about"];

/** 插件设置：只在打开这一栏时才读插件列表 */
function PluginsSettings({ onOpenPlugin }: { onOpenPlugin?: (id: string) => void }) {
  const state = useOptionalModules();
  const { plugins, refresh } = usePlugins();
  return <OptionalModulesSection state={state} plugins={plugins} onPluginsChanged={() => void refresh()} onOpenModule={onOpenPlugin} />;
}

/** 一次保存要带上的全部可改项（后端一次收齐）；改哪项就拿哪项的新值覆盖当前值 */
type Draft = {
  serverChoice: string;
  customServer: string;
  name: string;
  proxy: string;
  proxyMode: ProxyMode;
  lanVisible: boolean;
  agentCommands: Record<string, string>;
  dualRendezvous: boolean;
  pool: RelayPoolConfig;
};

/** 输入框按回车就当填完了：让它失去焦点，统一走失去焦点时的保存 */
const blurOnEnter = (e: KeyboardEvent<HTMLInputElement>) => {
  if (e.key === "Enter") e.currentTarget.blur();
};

export function SettingsPage({
  ov,
  onChanged,
  updater,
  onOpenDiag,
  onOpenPlugin,
}: {
  ov: Overview;
  onChanged: () => void;
  updater: ReturnType<typeof useUpdater>;
  onOpenDiag?: () => void;
  /** 打开挂在侧栏的插件 */
  onOpenPlugin?: (id: string) => void;
}) {
  // 开发预览可以用 ?tab=network 直接打开某一页
  const [tab, setTab] = useState(() => (import.meta.env.DEV && new URLSearchParams(location.search).get("tab")) || "general");
  const [settings, setSettings] = useState<SettingsView | null>(null);
  const [serverChoice, setServerChoice] = useState(CUSTOM_SERVER);
  const [customServer, setCustomServer] = useState("");
  const [pendingServer, setPendingServer] = useState<{ choice: string; custom: string; label: string } | null>(null);
  const [relayPool, setRelayPool] = useState<RelayPoolConfig>({ include_official: true, entries: [], device_preferred: {} });
  const [proxyMode, setProxyMode] = useState<ProxyMode>("off");
  const [detectedSystemProxy, setDetectedSystemProxy] = useState<string | null>(null);
  const [detectedProxySource, setDetectedProxySource] = useState<string>("none");
  const [detectingProxy, setDetectingProxy] = useState(false);
  const [autostartEnabled, setAutostartEnabled] = useState(true);
  const [autostartSilent, setAutostartSilent] = useState(true);
  const [autostartRegistered, setAutostartRegistered] = useState(false);
  const [autostartBusy, setAutostartBusy] = useState(false);
  const [lanVisible, setLanVisible] = useState(true);
  const [dualRendezvous, setDualRendezvous] = useState(true);
  const [proxy, setProxy] = useState("");
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [removing, setRemoving] = useState<string | null>(null);
  const [inboxBusy, setInboxBusy] = useState(false);
  const [cli, setCli] = useState<CliStatus | null>(null);
  const [installingCli, setInstallingCli] = useState(false);
  const [agents, setAgents] = useState<InstalledAgent[]>([]);
  const [agentCommands, setAgentCommands] = useState<Record<string, string>>({});
  const [agentsLoading, setAgentsLoading] = useState(true);
  const [agentsError, setAgentsError] = useState<string | null>(null);
  const [permissions, setPermissions] = useState<SystemPermission[]>([]);
  const [permissionsLoading, setPermissionsLoading] = useState(true);
  const [permissionBusy, setPermissionBusy] = useState<string | null>(null);
  const [locationShare, setLocationShare] = useState<boolean | null>(null);
  /** 保存一个接一个排队，前一次没存完时的改动不会丢 */
  const saveChain = useRef<Promise<unknown>>(Promise.resolve());
  const mac = ov.platform === "macos";
  const canary = isCanaryVersion(updater.version);
  const sections = isMobile
    ? settingsSections().filter((section) => MOBILE_SECTIONS.includes(section.id))
    : mac ? settingsSections() : settingsSections().filter((section) => section.id !== "permissions");
  useEffect(() => {
    if (isMobile) return;
    api.cliStatus().then(setCli).catch(() => {});
  }, []);
  const installCli = async () => {
    setInstallingCli(true);
    try {
      setCli(await api.installCli());
      toast.success(t("命令行工具装好了，新开的终端窗口里就能用"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setInstallingCli(false);
    }
  };
  const loadAgents = useCallback(async (refresh = false) => {
    setAgentsLoading(true);
    setAgentsError(null);
    try {
      setAgents(await api.localInstalledAgents(refresh));
    } catch (e) {
      setAgentsError(String(e));
    } finally {
      setAgentsLoading(false);
    }
  }, []);
  const loadPermissions = useCallback(async () => {
    if (!mac) return;
    setPermissionsLoading(true);
    try {
      setPermissions(await api.systemPermissions());
    } catch (e) {
      toast.error(t("读取系统权限失败：{{e}}", { e: String(e) }));
    } finally {
      setPermissionsLoading(false);
    }
  }, [mac]);
  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const value = await api.getSettings();
      setSettings(value);
      setAgentCommands(value.agent_commands);
      // 没设置过就是默认服务器；设置的地址正好是某个预设就选中它，否则当作自定义
      const preset = value.server_presets.find((p) => p.address === (value.server ?? value.default_server));
      setServerChoice(preset ? preset.address : CUSTOM_SERVER);
      setCustomServer(preset ? "" : (value.server ?? ""));
      setRelayPool(value.relay_pool ?? { include_official: true, entries: [], device_preferred: {} });
      setName(value.device_name ?? "");
      setProxyMode(value.proxy_mode ?? (value.proxy ? "manual" : "off"));
      setDetectedSystemProxy(value.detected_system_proxy ?? null);
      setDetectedProxySource(value.detected_system_proxy_source ?? "none");
      setAutostartEnabled(value.autostart_enabled ?? true);
      setAutostartSilent(value.autostart_silent ?? true);
      setAutostartRegistered(value.autostart_registered ?? false);
      setLanVisible(value.lan_visible);
      setDualRendezvous(value.dual_rendezvous ?? true);
      setProxy(value.proxy ?? "");
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, []);
  useEffect(() => {
    void load();
    const unsub = listen("settings-changed", () => void load());
    if (isMobile) {
      return () => {
        void unsub.then((fn) => fn());
      };
    }
    void loadAgents();
    void loadPermissions();
    return () => {
      void unsub.then((fn) => fn());
    };
  }, [load, loadAgents, loadPermissions]);
  useEffect(() => {
    if (!mac || tab !== "permissions") return;
    const refresh = () => void loadPermissions();
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [loadPermissions, mac, tab]);
  const changeInbox = async (reset: boolean) => {
    if (inboxBusy) return;
    setInboxBusy(true);
    try {
      const dir = await api.setInboxDir(reset);
      if (dir === null) return;
      setSettings((s) => s && { ...s, inbox_dir: dir, inbox_custom: !reset });
      onChanged();
      toast.success(t("以后收到的文件放在 {{dir}}", { dir }));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setInboxBusy(false);
    }
  };
  const refreshSystemProxy = async () => {
    setDetectingProxy(true);
    try {
      const info = await api.detectSystemProxy();
      setDetectedSystemProxy(info.url);
      setDetectedProxySource(info.source);
    } catch (e) {
      toast.error(String(e));
    } finally {
      setDetectingProxy(false);
    }
  };
  const updateAutostart = async (nextEnabled: boolean, nextSilent: boolean) => {
    if (autostartBusy) return;
    setAutostartBusy(true);
    try {
      const updated = await api.setAutostart(nextEnabled, nextSilent);
      setSettings(updated);
      setAutostartEnabled(updated.autostart_enabled ?? nextEnabled);
      setAutostartSilent(updated.autostart_silent ?? nextSilent);
      setAutostartRegistered(updated.autostart_registered ?? false);
      toast.success(nextEnabled ? t("已更新开机自启设置") : t("已关闭开机自动启动"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setAutostartBusy(false);
    }
  };

  /** 已经存下的牵线服务器在单选里对应哪一项 */
  const savedServerChoice = (s: SettingsView) => {
    const preset = s.server_presets.find((p) => p.address === (s.server ?? s.default_server));
    return preset ? preset.address : CUSTOM_SERVER;
  };

  /**
   * 改了就保存：拿 patch 覆盖当前的值，整份交给后端（后端只在网络相关的项变了时才重连）。
   * 还没填完的半截改动不往上存：选了“手动代理”但没填地址、选了“自定义牵线”但没填地址时，这两项先按原来的存。
   */
  const persist = (patch: Partial<Draft>, successToast?: string): Promise<void> => {
    const base = settings;
    if (!base) return Promise.resolve();
    const d: Draft = { serverChoice, customServer, name, proxy, proxyMode, lanVisible, agentCommands, dualRendezvous, pool: relayPool, ...patch };
    const run = async () => {
      setSaving(true);
      try {
        // 选默认服务器时存空值，以后默认地址换了也跟着走
        const server = d.serverChoice === CUSTOM_SERVER
          ? (d.customServer.trim() || base.server)
          : d.serverChoice === base.default_server ? null : d.serverChoice;
        const mode = d.proxyMode === "manual" && !d.proxy.trim() ? (base.proxy_mode ?? "off") : d.proxyMode;
        const enabledUrls = d.pool.entries.filter((e) => e.enabled).map((e) => e.url.trim()).filter(Boolean);
        const legacyRelay = enabledUrls.length ? enabledUrls.join(", ") : null;
        await api.saveSettings(
          server,
          d.name,
          legacyRelay,
          d.proxy.trim() || null,
          d.lanVisible,
          d.agentCommands,
          d.pool,
          d.dualRendezvous,
          mode,
        );
        // 只刷新“已保存的样子”，正在填的输入框不动
        setSettings(await api.getSettings());
        onChanged();
        if (successToast) toast.success(successToast);
      } catch (e) {
        toast.error(t("没保存上：{{error}}", { error: String(e) }));
        throw e;
      } finally {
        setSaving(false);
      }
    };
    const next = saveChain.current.catch(() => {}).then(run);
    saveChain.current = next;
    return next;
  };
  const persistQuietly = (patch: Partial<Draft>, successToast?: string) => {
    void persist(patch, successToast).catch(() => {});
  };

  const commitName = () => {
    if (!settings || name.trim() === (settings.device_name ?? "")) return;
    persistQuietly({ name }, t("设备名称已保存"));
  };
  /** 换牵线服务器会换设备码，先问一句 */
  const chooseServer = (value: string) => {
    if (!settings) return;
    if (value === CUSTOM_SERVER || value === savedServerChoice(settings)) {
      setServerChoice(value);
      return;
    }
    const preset = settings.server_presets.find((p) => p.address === value);
    setPendingServer({ choice: value, custom: "", label: preset ? tr(preset.label) : value });
  };
  const commitCustomServer = () => {
    if (!settings) return;
    const address = customServer.trim();
    if (!address || (savedServerChoice(settings) === CUSTOM_SERVER && address === (settings.server ?? ""))) return;
    setPendingServer({ choice: CUSTOM_SERVER, custom: address, label: address });
  };
  const confirmServer = () => {
    if (!pendingServer) return;
    const { choice, custom } = pendingServer;
    setPendingServer(null);
    setServerChoice(choice);
    if (choice === CUSTOM_SERVER) setCustomServer(custom);
    persistQuietly({ serverChoice: choice, customServer: custom }, t("已换到新的牵线服务器"));
  };
  const chooseProxyMode = (mode: ProxyMode) => {
    setProxyMode(mode);
    // 手动代理要等地址填好再存
    if (mode === "manual" && !proxy.trim()) return;
    persistQuietly({ proxyMode: mode }, t("代理设置已保存"));
  };
  const commitProxy = (value = proxy) => {
    if (!settings || proxyMode !== "manual" || !value.trim()) return;
    if (value.trim() === (settings.proxy ?? "") && settings.proxy_mode === "manual") return;
    persistQuietly({ proxy: value }, t("代理设置已保存"));
  };
  const commitAgentCommand = (kind: string, commands = agentCommands) => {
    if (!settings || (commands[kind] ?? "").trim() === (settings.agent_commands[kind] ?? "").trim()) return;
    persistQuietly({ agentCommands: commands }, t("启动命令已保存"));
  };
  const savePool = async (next: RelayPoolConfig) => {
    setRelayPool(next);
    await persist({ pool: next });
  };

  const removeTrusted = async (id: string, paired = false) => {
    setRemoving(id);
    try {
      await (paired ? api.removePaired(id) : api.removeTrusted(id));
      onChanged();
      toast.success(paired ? t("已移除配对设备") : t("已移除受信设备"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setRemoving(null);
    }
  };
  const requestPermission = async (permission: SystemPermission) => {
    if (permission.status === "granted" || permissionBusy) return;
    setPermissionBusy(permission.id);
    try {
      const next = await api.requestSystemPermission(permission.id);
      setPermissions(next);
      const updated = next.find((item) => item.id === permission.id);
      if (updated?.status === "denied") {
        toast.error(t("系统仍未允许这项权限，请在系统设置中打开。"));
      }
    } catch (e) {
      toast.error(t("申请权限失败：{{e}}", { e: String(e) }));
    } finally {
      setPermissionBusy(null);
    }
  };
  const openSystemSettings = async (permission: SystemPermission) => {
    try {
      await api.openSystemSettings(permission.id);
    } catch (e) {
      toast.error(String(e));
    }
  };

  /** 要读本机设置的分类：读的时候转圈，读失败给个重试 */
  const needSettings = (render: (s: SettingsView) => ReactNode) =>
    loading ? (
      <div className="loading-state" role="status">
        <LoaderCircle className="animate-spin" />
        {t("正在读取设置…")}
      </div>
    ) : !settings ? (
      <div className="flex flex-col items-start gap-3">
        {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
        <Button variant="outline" onClick={load}>{t("重新加载设置")}</Button>
      </div>
    ) : (
      render(settings)
    );

  const deviceList = (devices: Overview["trusted"], paired: boolean) => (
    <div className="trusted-list">
      {devices.map((device) => (
        <div className="trusted-device" key={device.endpoint_id}>
          <div className="device-symbol">
            <PlatformIcon platform={device.platform} />
          </div>
          <div className="min-w-0 flex-1">
            <strong className="block truncate">{device.name}</strong>
            <span>{platformLabel(device.platform)}</span>
          </div>
          <Button
            variant="destructive"
            size="sm"
            disabled={removing !== null}
            onClick={() => removeTrusted(device.endpoint_id, paired)}
          >
            {removing === device.endpoint_id ? (
              <LoaderCircle data-icon="inline-start" className="animate-spin" />
            ) : (
              <Trash2 data-icon="inline-start" />
            )}
            {t("移除")}
          </Button>
        </div>
      ))}
    </div>
  );

  const current = sections.find((item) => item.id === tab) ?? sections[0];
  return (
    <section className="settings-page" aria-labelledby="settings-title">
      <Tabs orientation={isMobile ? "horizontal" : "vertical"} selectedKey={current.id} onSelectionChange={(key) => setTab(String(key))} className="settings-tabs">
        <nav className="settings-nav">
          <h1 id="settings-title" className="settings-nav-title">{t("设置")}</h1>
          <Tabs.List aria-label={t("设置分类")}>
            {sections.map(({ id, label, icon: Icon, group }, i) => {
              const groupStart = i === 0 || sections[i - 1].group !== group;
              return (
                <Tabs.Tab
                  key={id}
                  id={id}
                  data-group-label={groupStart ? group : undefined}
                  data-group-first={i === 0 ? "" : undefined}
                >
                  <Icon />
                  {label}
                  {id === "devices" && <span className="settings-nav-count">{ov.trusted.length}</span>}
                  <Tabs.Indicator />
                </Tabs.Tab>
              );
            })}
          </Tabs.List>
        </nav>
        <div className="settings-main">
          <h2 className="settings-main-title">{current.label}</h2>
          <OverlayScroll className="settings-scroll">
            <div className="settings-content">
              <Tabs.Panel id="general">
                {needSettings((s) => (
                  <FieldGroup className="gap-5">
                    <Field>
                      <FieldLabel htmlFor="device-name">{t("设备名称")}</FieldLabel>
                      <Input
                        id="device-name"
                        variant="secondary"
                        value={name}
                        placeholder={ov.name}
                        onChange={(e) => setName(e.target.value)}
                        onBlur={commitName}
                        onKeyDown={blurOnEnter}
                      />
                      <FieldDescription>
                        {t("对方看到的名称，留空使用电脑名称。填完按回车或点别处就保存。")}
                      </FieldDescription>
                    </Field>
                    <LanguageField />
                    {!isMobile && s.autostart_supported && (
                      <div className="rounded-lg border border-border bg-muted-surface/40 p-3.5 flex flex-col gap-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="text-sm font-medium">{t("开机自动启动")}</span>
                          <Badge variant={s.autostart_managed_by_service ? "success" : autostartEnabled ? (autostartRegistered ? "success" : "secondary") : "outline"}>
                            {s.autostart_managed_by_service
                              ? t("已由系统服务接管")
                              : autostartEnabled
                                ? (autostartRegistered ? t("已写入系统启动项") : t("默认开启"))
                                : t("已关闭")}
                          </Badge>
                        </div>
                        {s.autostart_managed_by_service && (
                          <p className="text-xs text-muted-foreground">
                            {t("已启用 P2PCLI Windows 系统服务：开机与锁屏待命由服务接管，不再重复写入当前用户启动项。")}
                          </p>
                        )}
                        {canary && (
                          <p className="text-xs text-muted-foreground">
                            {t("Canary 默认关闭开机自动启动，开启后也会写入独立的 Canary 启动项，不覆盖正式版。")}
                          </p>
                        )}
                        <Checkbox
                          isSelected={autostartEnabled}
                          onChange={(enabled) => void updateAutostart(enabled, autostartSilent)}
                          isDisabled={autostartBusy}
                        >
                          <Checkbox.Content className="gap-3 text-sm">
                            <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                            {t("开机自动启动 P2PCLI")}
                          </Checkbox.Content>
                        </Checkbox>
                        <Checkbox
                          className="pl-7"
                          isSelected={autostartSilent}
                          onChange={(silent) => void updateAutostart(autostartEnabled, silent)}
                          isDisabled={autostartBusy || !autostartEnabled}
                        >
                          <Checkbox.Content className="gap-3 text-sm">
                            <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                            {t("开机自启时静默收进系统托盘（不弹出主窗口）")}
                          </Checkbox.Content>
                          <Description className="pl-7 text-xs text-muted-foreground">
                            {t("开启后以 --autostart 参数在系统托盘后台待命；若系统托盘创建失败会自动显示主窗口，不留无界面进程。")}
                          </Description>
                        </Checkbox>
                      </div>
                    )}
                  </FieldGroup>
                ))}
              </Tabs.Panel>
              <Tabs.Panel id="appearance">
                <FieldGroup className="gap-5">
                  {!isMobile && <AppearanceField />}
                  <ThemeField />
                  {!isMobile && <BackdropField />}
                </FieldGroup>
              </Tabs.Panel>
              <Tabs.Panel id="network">
                {needSettings((s) => (
                  <div className="settings-panel">
                    <p className="detail-note -mb-4">
                      {t("改了马上生效。换牵线服务器、改代理或局域网显示会重连网络，后台终端会话保留。")}
                    </p>
                    <SettingsGroup
                      title={t("牵线服务器")}
                      description={t("两台设备要选同一台牵线服务器才能用设备码互相找到：各服务器的登记不互通，换服务器后本机的设备码也会变。")}
                    >
                      <RadioGroup aria-label={t("牵线服务器")} value={serverChoice} onChange={chooseServer}>
                        {s.server_presets.map((p) => (
                          <Radio key={p.address} value={p.address}>
                            <Radio.Content className="gap-3 text-sm">
                              <Radio.Control><Radio.Indicator /></Radio.Control>
                              {tr(p.label)}
                              {p.address === s.default_server && <Badge variant="secondary">{t("默认")}</Badge>}
                            </Radio.Content>
                            <Description className="pl-7 text-xs text-muted-foreground">
                              {tr(p.note)}{intlLocale().startsWith("zh") ? "。" : ". "}<span className="font-mono">{p.address}</span>
                            </Description>
                          </Radio>
                        ))}
                        <Radio value={CUSTOM_SERVER}>
                          <Radio.Content className="gap-3 text-sm">
                            <Radio.Control><Radio.Indicator /></Radio.Control>
                            {t("自定义")}
                          </Radio.Content>
                          <Description className="pl-7 text-xs text-muted-foreground">
                            {t("填自己部署的牵线服务器：公钥@IP或域名:端口 走 UDP，wss://域名 走 WebSocket。")}
                          </Description>
                        </Radio>
                      </RadioGroup>
                      {serverChoice === CUSTOM_SERVER && (
                        <Field className="-mt-2 pl-7">
                          <Input
                            id="server-address"
                            aria-label={t("自定义牵线服务器地址")}
                            variant="secondary"
                            value={customServer}
                            placeholder={t("公钥@IP:端口 或 wss://域名")}
                            onChange={(e) => setCustomServer(e.target.value)}
                            onBlur={commitCustomServer}
                            onKeyDown={blurOnEnter}
                            spellCheck={false}
                            autoComplete="off"
                          />
                          <FieldDescription>{t("填完按回车或点别处，确认后切换。")}</FieldDescription>
                        </Field>
                      )}
                      <RendezvousDualSection
                        visible={
                          serverChoice !== CUSTOM_SERVER &&
                          /^wss:\/\/p2pcli\.(aiqji|yscopy)\.cn\/?$/i.test(serverChoice)
                        }
                        enabled={dualRendezvous}
                        disabled={false}
                        onChange={(on) => {
                          setDualRendezvous(on);
                          persistQuietly({ dualRendezvous: on });
                        }}
                      />
                    </SettingsGroup>
                    {/* 手机不能被连，不用让附近的设备看到 */}
                    {!isMobile && (
                      <SettingsGroup title={t("局域网")}>
                        <Checkbox
                          isSelected={lanVisible}
                          onChange={(on) => {
                            setLanVisible(on);
                            persistQuietly({ lanVisible: on });
                          }}
                        >
                          <Checkbox.Content className="gap-3 text-sm">
                            <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                            {t("在局域网中显示本机")}
                          </Checkbox.Content>
                          <Description className="pl-7 text-xs text-muted-foreground">
                            {t("同一网络里的其他 P2PCLI 能看到本机名称，点一下就能发起连接，仍然要输对配对密码。在公共 Wi-Fi 上可以关掉。")}
                          </Description>
                        </Checkbox>
                      </SettingsGroup>
                    )}
                    <SettingsGroup
                      title={t("代理")}
                      description={t("用于 WebSocket 牵线、HTTP(S) 中继连接与自动更新检测，点对点直连不经过代理。")}
                    >
                      <RadioGroup aria-label={t("代理模式")} value={proxyMode} onChange={(value) => chooseProxyMode(value as ProxyMode)}>
                        <Radio value="off">
                          <Radio.Content className="gap-3 text-sm">
                            <Radio.Control><Radio.Indicator /></Radio.Control>
                            {t("不使用代理（直连）")}
                          </Radio.Content>
                        </Radio>
                        <Radio value="system">
                          <Radio.Content className="gap-3 text-sm">
                            <Radio.Control><Radio.Indicator /></Radio.Control>
                            {t("自动读取系统代理")}
                            {detectedSystemProxy && <Badge variant="secondary" className="font-mono text-[11px]">{detectedSystemProxy}</Badge>}
                          </Radio.Content>
                          <Description className="pl-7 text-xs text-muted-foreground">
                            {t("自动识别 macOS 系统网络、Windows Internet 设置、Linux GNOME 或环境变量中的 HTTP / SOCKS5 代理。")}
                          </Description>
                        </Radio>
                        <Radio value="manual">
                          <Radio.Content className="gap-3 text-sm">
                            <Radio.Control><Radio.Indicator /></Radio.Control>
                            {t("手动配置代理")}
                          </Radio.Content>
                        </Radio>
                      </RadioGroup>
                      <Field data-disabled={proxyMode !== "manual"}>
                        <FieldLabel htmlFor="proxy-address">{t("代理地址（HTTP / SOCKS5）")}</FieldLabel>
                        <Input id="proxy-address" variant="secondary" value={proxy}
                          placeholder="socks5://user:pass@127.0.0.1:1080"
                          onChange={(e) => setProxy(e.target.value)}
                          onBlur={() => commitProxy()}
                          onKeyDown={blurOnEnter}
                          disabled={proxyMode !== "manual"} spellCheck={false} autoComplete="off" />
                        <FieldDescription>
                          {t("支持 http://、socks5:// 与 socks5h://，可选用户名密码（如 socks5://user:pass@127.0.0.1:1080 或 http://127.0.0.1:7890）。")}
                          {proxyMode === "manual" && !proxy.trim() && " " + t("填好地址后才会切到手动代理。")}
                        </FieldDescription>
                      </Field>
                      <div className="rounded-lg border border-border bg-muted-surface/40 p-3 flex flex-wrap items-center justify-between gap-2 text-xs">
                        <div className="min-w-0 flex-1">
                          <div className="font-medium text-foreground">
                            {detectedSystemProxy
                              ? t("当前检测到的系统代理：{{url}}", { url: detectedSystemProxy })
                              : t("当前未检测到系统代理")}
                          </div>
                          <div className="text-muted-foreground">
                            {detectedProxySource === "macos_scutil"
                              ? t("来源：macOS 系统网络设置 (scutil)")
                              : detectedProxySource === "windows_registry"
                                ? t("来源：Windows Internet 设置注册表")
                                : detectedProxySource === "linux_gsettings"
                                  ? t("来源：Linux GNOME 系统设置")
                                  : detectedProxySource === "env"
                                    ? t("来源：环境变量 (HTTP_PROXY / ALL_PROXY)")
                                    : t("可点击右侧按钮随时重新检测")}
                          </div>
                        </div>
                        <div className="flex items-center gap-1.5">
                          {proxyMode === "manual" && detectedSystemProxy && (
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              disabled={saving}
                              onClick={() => {
                                setProxy(detectedSystemProxy);
                                commitProxy(detectedSystemProxy);
                              }}
                            >
                              {t("填入系统代理")}
                            </Button>
                          )}
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            disabled={detectingProxy}
                            onClick={() => void refreshSystemProxy()}
                          >
                            {detectingProxy ? <LoaderCircle className="size-3.5 animate-spin" /> : <RefreshCw className="size-3.5" />}
                            {t("重新检测")}
                          </Button>
                        </div>
                      </div>
                      {s.effective_proxy && (
                        <div className="text-xs text-muted-foreground">
                          {t("当前生效代理：")}<span className="font-mono">{s.effective_proxy}</span>
                        </div>
                      )}
                    </SettingsGroup>
                    {onOpenDiag && (
                      <SettingsGroup title={t("网络体检")}>
                        <div className="rounded-lg border p-3.5 flex flex-wrap items-center justify-between gap-3 bg-muted-surface/60">
                          <div className="min-w-0 flex-1">
                            <div className="text-sm font-medium">{t("IPv6 唤醒体检与直连加速")}</div>
                            <p className="mt-0.5 text-xs text-muted-foreground">
                              {t("一键排查代理 TUN 吞噬 IPv6、绑定物理网卡绕过代理、信任 Tailscale/EasyTier 虚拟网卡或打开路由器 3 步开启指南。")}
                            </p>
                          </div>
                          <Button variant="outline" size="sm" onClick={onOpenDiag}>
                            <Network data-icon="inline-start" />
                            {t("打开网络体检向导")}
                          </Button>
                        </div>
                      </SettingsGroup>
                    )}
                  </div>
                ))}
              </Tabs.Panel>
              <Tabs.Panel id="relay">
                {needSettings((s) => (
                  <div className="settings-panel">
                    <div className="settings-group">
                      <RelayPoolSection
                        ov={ov}
                        officialRelays={s.official_relays ?? []}
                        pool={relayPool}
                        onChange={(next) => void savePool(next).catch(() => {})}
                        onPersistPool={savePool}
                        disabled={saving}
                      />
                    </div>
                    {!isMobile && (
                      <div className="settings-group">
                        <FriendRelaySection ov={ov} disabled={false} />
                      </div>
                    )}
                  </div>
                ))}
              </Tabs.Panel>
              <Tabs.Panel id="devices">
                <div className="settings-panel">
                  <SettingsGroup
                    title={t("受信设备")}
                    description={t("受信设备连接本机时无需密码和确认。移除后，再次连接需要重新授权。")}
                  >
                    {ov.trusted.length === 0 ? (
                      <Empty>
                        <EmptyHeader>
                          <EmptyMedia variant="icon">
                            <ShieldCheck />
                          </EmptyMedia>
                          <EmptyTitle>{t("暂无受信设备")}</EmptyTitle>
                          <EmptyDescription>
                            {t("在收到连接请求时，可以选择信任自己的设备。")}
                          </EmptyDescription>
                        </EmptyHeader>
                      </Empty>
                    ) : deviceList(ov.trusted, false)}
                  </SettingsGroup>
                  <SettingsGroup
                    title={t("配对过的设备（{{count}}）", { count: ov.paired.length })}
                    description={t("连上过本机的设备。它们能在后台看到本机在不在线、延迟多少，以及它自己开在本机上的会话（只有编号、状态，和里面的 AI 在干活还是在等它，看不到目录、程序和屏幕内容）。打开终端照常要配对密码，受信设备除外。移除后就看不到了，下次它再连上本机时会重新加进来。")}
                  >
                    <Switch
                      isSelected={locationShare ?? ov.location_share ?? true}
                      onChange={(enabled) => {
                        setLocationShare(enabled);
                        api.setLocationShare(enabled).then(() => onChanged()).catch(() => setLocationShare(null));
                      }}
                    >
                      <Switch.Content>
                        <Switch.Control><Switch.Thumb /></Switch.Control>
                        <span className="text-sm">{t("让配对过的设备看到本机所在城市")}</span>
                      </Switch.Content>
                    </Switch>
                    {ov.paired.length === 0 ? (
                      <p className="text-xs text-muted-foreground">{t("暂无配对过的设备。")}</p>
                    ) : deviceList(ov.paired, true)}
                  </SettingsGroup>
                </div>
              </Tabs.Panel>
              <Tabs.Panel id="screen">
                <ScreenSettings />
              </Tabs.Panel>
              <Tabs.Panel id="files">
                <FieldGroup className="gap-6">
                  <Field>
                    <FieldLabel>{t("收到的文件放在")}</FieldLabel>
                    <div className="flex min-w-0 items-center gap-2">
                      <code className="min-w-0 flex-1 truncate rounded-md bg-muted-surface px-2 py-1.5 text-xs" title={ov.inbox_dir}>{ov.inbox_dir}</code>
                      {!isMobile && <>
                        <Button variant="outline" size="sm" onClick={() => void api.openFolder(ov.inbox_dir).catch((e) => toast.error(String(e)))}>
                          <FolderOpen data-icon="inline-start" />
                          {t("打开")}
                        </Button>
                        <Button variant="outline" size="sm" disabled={inboxBusy} onClick={() => void changeInbox(false)}>
                          {t("换文件夹")}
                        </Button>
                        {settings?.inbox_custom && <Button variant="ghost" size="sm" disabled={inboxBusy} onClick={() => void changeInbox(true)}>
                          {t("恢复默认")}
                        </Button>}
                      </>}
                    </div>
                    <FieldDescription>
                      {t("按发送的设备分文件夹，重名的自动加编号，不会覆盖。配对过的设备、你连过的设备发来的直接收；别的设备发来要你点同意。")}
                      {!isMobile && " " + t("换了目录以后，新收到的文件放到新地方，已经收到的不会挪。")}
                    </FieldDescription>
                  </Field>
                  {/* 拖文件进终端：手机上没有 */}
                  {!isMobile && (
                    <Field>
                      <FieldLabel>{t("发文件")}</FieldLabel>
                      <FieldDescription>
                        {t("在左边设备上右键选发送文件；或者把文件拖进某台设备的终端窗口，发完会把文件在对方电脑上的路径填进终端，正在用的 AI 直接就能读。")}
                        {" " + t("命令行里发文件、拉文件见「AI 与命令行」里的 p2pcli。")}
                      </FieldDescription>
                    </Field>
                  )}
                </FieldGroup>
              </Tabs.Panel>
              <Tabs.Panel id="ai">
                <div className="settings-panel">
                  <SettingsGroup
                    title={t("AI 启动命令")}
                    description={t("为这台电脑上的每种 AI 设置默认启动命令。其他设备连接本机后点击启动胶囊时会使用它；命令只保存在本机，不会传给连接方。清空就恢复自动检测到的默认命令。填完按回车或点别处就保存，用于之后的 AI 启动，不会中断现有会话。")}
                  >
                    <div className="flex items-center gap-2">
                      <p className="detail-note mr-auto">{t("可填写完整路径、环境变量和启动参数。命令会交给本机终端 Shell 执行，请勿把令牌或密码写在这里。")}</p>
                      <Button variant="ghost" size="sm" onClick={() => void loadAgents(true)} disabled={agentsLoading}>
                        <RefreshCw data-icon="inline-start" className={agentsLoading ? "animate-spin" : undefined} />{t("重新检测")}
                      </Button>
                    </div>
                    {agentsLoading ? (
                      <div className="loading-state" role="status"><LoaderCircle className="animate-spin" />{t("正在检测本机 AI…")}</div>
                    ) : agentsError ? (
                      <Alert variant="destructive"><AlertDescription>{agentsError}</AlertDescription></Alert>
                    ) : agents.length === 0 ? (
                      <Empty>
                        <EmptyHeader><EmptyMedia variant="icon"><Bot /></EmptyMedia><EmptyTitle>{t("未检测到 AI")}</EmptyTitle><EmptyDescription>{t("安装到终端 PATH 后点击“重新检测”。")}</EmptyDescription></EmptyHeader>
                      </Empty>
                    ) : agents.map((agent) => (
                      <Field key={agent.kind}>
                        <div className="flex items-center gap-2">
                          <AgentIcon kind={agent.kind} className="size-4" />
                          <FieldLabel htmlFor={`agent-command-${agent.kind}`} className="mr-auto">{agent.name}</FieldLabel>
                          {(agentCommands[agent.kind] ?? "").trim() && (
                            <Button variant="ghost" size="sm" onClick={() => {
                              const next = { ...agentCommands };
                              delete next[agent.kind];
                              setAgentCommands(next);
                              commitAgentCommand(agent.kind, next);
                            }}>{t("恢复默认")}</Button>
                          )}
                        </div>
                        <Input
                          id={`agent-command-${agent.kind}`}
                          variant="secondary"
                          value={agentCommands[agent.kind] ?? ""}
                          placeholder={agent.command}
                          onChange={(e) => setAgentCommands((current) => ({ ...current, [agent.kind]: e.target.value }))}
                          onBlur={() => commitAgentCommand(agent.kind)}
                          onKeyDown={blurOnEnter}
                          disabled={!settings}
                          spellCheck={false}
                          autoComplete="off"
                          maxLength={2048}
                        />
                        <FieldDescription>{t("默认命令：")}<code>{agent.command}</code></FieldDescription>
                        {agent.kind === "claude" && (
                          <FieldDescription>
                            {t("需要启动后跳过 AI 工具确认时，可填")} <code>claude --dangerously-skip-permissions</code>{t("。保存后普通点击胶囊也会全部放行，仅在可信项目中使用；这不等于 sudo，系统权限仍不变。")}
                          </FieldDescription>
                        )}
                      </Field>
                    ))}
                  </SettingsGroup>
                  <SettingsGroup title={t("让 AI 操作其他设备")}>
                    <AiHintSettings />
                  </SettingsGroup>
                  <SettingsGroup
                    title={t("命令行工具 p2pcli")}
                    description={t("终端里的 AI 也能用它在设备之间传文件、拉文件、跑命令，要 P2PCLI 开着。\n                      跑命令、拉文件和推到指定目录用的是和开终端一样的认证：先在界面里输配对密码连过一次，会记住密码，之后直接能用；对方换了密码要重新连一次。")}
                  >
                    <pre className="overflow-x-auto rounded-md bg-muted-surface px-3 py-2 text-xs leading-relaxed [font-variant-ligatures:none]">{[
                      t("p2pcli devices                      列出设备、在线和延迟"),
                      t("p2pcli send 设备名 文件...            发文件或文件夹，打印对方电脑上的路径"),
                      t("p2pcli send 设备名 文件... --to 目录   放到对方电脑的这个目录，同名盖掉"),
                      t("p2pcli pull 设备名 对方的路径...       把对方电脑上的文件拉到当前目录（--to 换目录）"),
                      t("p2pcli exec 设备名 -- 命令            在对方电脑上跑一条命令，退出码带回来"),
                      t("p2pcli inbox                        看最近收到的文件"),
                      t("p2pcli devices --json               加 --json 输出给程序和 AI 读"),
                    ].join("\n")}</pre>
                    <div className="flex flex-wrap items-center gap-2">
                      <SquareTerminal className="size-4 text-muted-foreground" />
                      <span className="min-w-0 flex-1 text-xs text-muted-foreground">
                        {!cli
                          ? t("正在检查…")
                          : !cli.bundled
                            ? t("开发版没有带命令行工具，正式安装包里才有。")
                            : cli.installed && cli.on_path
                              ? t("已装好：{{path}}，终端里直接用 p2pcli。", { path: cli.path })
                              : cli.installed
                                ? t("已装在 {{path}}，但这个目录还不在终端的 PATH 里，可以用完整路径，或者点右边加进去。", { path: cli.path })
                                : t("还没装到终端里。")}
                      </span>
                      {cli?.bundled && !(cli.installed && cli.on_path) && (
                        <Button size="sm" variant="outline" onClick={() => void installCli()} disabled={installingCli}>
                          {installingCli ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Download data-icon="inline-start" />}
                          {cli.installed ? t("加到 PATH") : t("安装")}
                        </Button>
                      )}
                    </div>
                    {canary && (
                      <FieldDescription>
                        {t("Canary 启动时不会自动覆写正式版的命令行工具、SSH 配置与 AI 使用说明；仅在手动点击安装时写入。")}
                      </FieldDescription>
                    )}
                  </SettingsGroup>
                </div>
              </Tabs.Panel>
              <Tabs.Panel id="modules">
                <PluginsSettings onOpenPlugin={onOpenPlugin} />
              </Tabs.Panel>
              <Tabs.Panel id="permissions">
                {permissionsLoading ? (
                  <div className="loading-state" role="status">
                    <LoaderCircle className="animate-spin" />
                    {t("正在读取系统权限…")}
                  </div>
                ) : permissions.length === 0 ? (
                  <Empty>
                    <EmptyHeader>
                      <EmptyMedia variant="icon"><LockKeyhole /></EmptyMedia>
                      <EmptyTitle>{t("没有需要申请的系统权限")}</EmptyTitle>
                      <EmptyDescription>{t("当前平台没有发现 P2PCLI 需要单独申请的系统权限。")}</EmptyDescription>
                    </EmptyHeader>
                  </Empty>
                ) : (
                  <FieldGroup className="gap-3">
                    <p className="detail-note">
                      {t("这些权限只用于 P2PCLI 已启用的功能。打开开关时会先尝试申请；如果之前已经拒绝，需要到系统设置里重新开启。")}
                    </p>
                    {permissions.map((permission) => {
                      const granted = permission.status === "granted";
                      const busy = permissionBusy === permission.id;
                      return (
                        <div key={permission.id} className="flex items-start gap-4 rounded-lg border border-border bg-muted-surface p-4">
                          <div className="min-w-0 flex-1">
                            <div className="flex items-center gap-2">
                              <strong className="text-sm">{tr(permission.name)}</strong>
                              <span className="text-xs text-muted-foreground">{granted ? t("已允许") : permission.status === "denied" ? t("未允许") : t("未确认")}</span>
                            </div>
                            <p className="mt-1 text-xs leading-relaxed text-muted-foreground">{tr(permission.description)}</p>
                            {permission.status === "denied" && (
                              <Button variant="link" size="sm" className="mt-2 h-auto px-0" onClick={() => void openSystemSettings(permission)}>
                                {t("打开系统设置")}
                              </Button>
                            )}
                          </div>
                          <Switch
                            aria-label={tr(permission.name)}
                            isSelected={granted}
                            isDisabled={busy}
                            onChange={() => void requestPermission(permission)}
                          >
                            <Switch.Content>
                              <Switch.Control><Switch.Thumb /></Switch.Control>
                            </Switch.Content>
                          </Switch>
                        </div>
                      );
                    })}
                  </FieldGroup>
                )}
              </Tabs.Panel>
              <Tabs.Panel id="about">
                <AboutPanel updater={updater} />
              </Tabs.Panel>
            </div>
          </OverlayScroll>
        </div>
      </Tabs>
      <AlertDialog open={pendingServer !== null}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("换到「{{name}}」？", { name: pendingServer?.label ?? "" })}</AlertDialogTitle>
            <AlertDialogDescription>
              {t("换了以后本机的设备码会变，网络会重连一下（后台终端会话保留）。别的设备要选同一台牵线服务器，才能用设备码找到本机。")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <Button variant="outline" onClick={() => setPendingServer(null)}>{t("取消")}</Button>
            <Button onClick={confirmServer}>{t("换过去")}</Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
