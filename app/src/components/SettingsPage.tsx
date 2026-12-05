import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { ArrowDownUp, BookOpen, ImagePlus, Bot, Check, Download, FolderOpen, Globe2, Info, Monitor, Network, LoaderCircle, LockKeyhole, RefreshCw, Save, ShieldCheck, SquareTerminal, Trash2 } from "lucide-react";
import { Tabs, Checkbox, Description, Radio, RadioGroup, Switch } from "@heroui/react";
import { api, platformLabel, type CliStatus, type InstalledAgent, type Overview, type ProxyMode, type RelayPoolConfig, type SettingsView, type SystemPermission } from "../api";
import { AboutPanel } from "./AboutPanel";
import { AiHintSettings } from "./AiHintSettings";
import { FriendRelaySection } from "./FriendRelaySection";
import { RelayPoolSection } from "./RelayPoolSection";
import { ScreenSettings } from "./ScreenSettings";
import { RendezvousDualSection } from "./RendezvousDualSection";
import { AgentIcon } from "./Agent";
import { Badge } from "@/components/ui/badge";
import { toast } from "@/components/ui/toast";
import { Alert, AlertDescription } from "@/components/ui/alert";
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
import { currentAppearance, resolveTheme, setAppearance, setThemeId, themeLabel, THEME_IDS, useAppTheme, type Appearance } from "@/lib/theme";
import { BACKDROP_KINDS, MAX_BLUR, selectBackdrop, setBackdropImage, updateBackdrop, useBackdrop, useBackdropImage, type BackdropKind } from "@/lib/backdrop";

/** 牵线服务器选“自定义”时的取值，预设项的取值就是它的地址 */
const CUSTOM_SERVER = "custom";

/** 界面语言立刻生效，不跟下面的“保存设置”走 */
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

/** 配色立刻生效，也不跟“保存设置”走；色块按当前的深浅色显示 */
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

/** 左边菜单的分类，右边标题也用这个名字 */
/** 手机上留下的设置分类 */
const MOBILE_SECTIONS = ["general", "proxy", "files", "about"];

function settingsSections() {
  return [
    { id: "general", label: t("连接设置"), icon: Globe2 },
    { id: "proxy", label: t("代理设置"), icon: Network },
    { id: "files", label: t("文件传输"), icon: ArrowDownUp },
    { id: "agents", label: t("AI 启动"), icon: Bot },
    { id: "aihint", label: t("多机互动"), icon: BookOpen },
    { id: "screen", label: t("远程控制"), icon: Monitor },
    { id: "trusted", label: t("受信设备"), icon: ShieldCheck },
    { id: "permissions", label: t("系统权限"), icon: LockKeyhole },
    { id: "about", label: t("关于"), icon: Info },
  ];
}

export function SettingsPage({
  ov,
  onChanged,
  updater,
  onOpenDiag,
}: {
  ov: Overview;
  onChanged: () => void;
  updater: ReturnType<typeof useUpdater>;
  onOpenDiag?: () => void;
}) {
  const [tab, setTab] = useState("general");
  const [settings, setSettings] = useState<SettingsView | null>(null);
  const [serverChoice, setServerChoice] = useState(CUSTOM_SERVER);
  const [customServer, setCustomServer] = useState("");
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
  const mac = ov.platform === "macos";
  const canary = isCanaryVersion(updater.version);
  // 手机只当连接的一方：没有本机的 AI、命令行工具和系统权限，也不能被别人连，受信设备用不上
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
  const saveWithPool = async (poolToSave: RelayPoolConfig, showToast: boolean) => {
    if (!settings || saving) return;
    setSaving(true);
    setError(null);
    try {
      // 选默认服务器时存空值，以后默认地址换了也跟着走
      const server = serverChoice === CUSTOM_SERVER
        ? customServer
        : serverChoice === settings.default_server ? null : serverChoice;
      const enabledUrls = poolToSave.entries.filter((e) => e.enabled).map((e) => e.url.trim()).filter(Boolean);
      const legacyRelay = enabledUrls.length ? enabledUrls.join(", ") : null;
      await api.saveSettings(
        server,
        name,
        legacyRelay,
        proxy.trim() || null,
        lanVisible,
        agentCommands,
        poolToSave,
        dualRendezvous,
        proxyMode,
      );
      setRelayPool(poolToSave);
      onChanged();
      if (showToast) toast.success(t("设置已保存并立即应用"));
    } catch (e) {
      setError(String(e));
      throw e;
    } finally {
      setSaving(false);
    }
  };
  const save = async () => {
    await saveWithPool(relayPool, true).catch(() => {});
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
  const current = sections.find((item) => item.id === tab) ?? sections[0];
  return (
    <section className="settings-page" aria-labelledby="settings-title">
      <Tabs orientation={isMobile ? "horizontal" : "vertical"} selectedKey={tab} onSelectionChange={(key) => setTab(String(key))} className="settings-tabs">
        <nav className="settings-nav">
          <h1 id="settings-title" className="settings-nav-title">{t("设置")}</h1>
          <Tabs.List aria-label={t("设置分类")}>
            {sections.map(({ id, label, icon: Icon }) => (
              <Tabs.Tab key={id} id={id}>
                <Icon />
                {label}
                {id === "trusted" && <span className="settings-nav-count">{ov.trusted.length}</span>}
                <Tabs.Indicator />
              </Tabs.Tab>
            ))}
          </Tabs.List>
        </nav>
        <div className="settings-main">
          <h2 className="settings-main-title">{current.label}</h2>
          <OverlayScroll className="settings-scroll">
            <div className="settings-content">
              <Tabs.Panel id="general">
                {loading ? (
                  <div className="loading-state" role="status">
                    <LoaderCircle className="animate-spin" />
                    {t("正在读取设置…")}
                  </div>
                ) : !settings ? (
                  <Button variant="outline" onClick={load}>
                    {t("重新加载设置")}
                  </Button>
                ) : (
                  <FieldGroup className="gap-5">
                    <LanguageField />
                    {!isMobile && <AppearanceField />}
                    <ThemeField />
                    {!isMobile && <BackdropField />}
                    <Field data-disabled={saving}>
                      <FieldLabel htmlFor="device-name">{t("设备名称")}</FieldLabel>
                      <Input
                        id="device-name"
                        variant="secondary"
                        value={name}
                        placeholder={ov.name}
                        onChange={(e) => { setName(e.target.value); }}
                        disabled={saving}
                      />
                      <FieldDescription>
                        {t("对方看到的名称，留空使用电脑名称。")}
                      </FieldDescription>
                    </Field>
                    <RadioGroup
                      value={serverChoice}
                      onChange={setServerChoice}
                      isDisabled={saving}
                    >
                      <FieldLabel>{t("牵线服务器")}</FieldLabel>
                      <Description className="text-xs text-muted-foreground">
                        {t("两台设备要选同一台牵线服务器才能用设备码互相找到：各服务器的登记不互通，换服务器后本机的设备码也会变。")}
                      </Description>
                      {settings.server_presets.map((p) => (
                        <Radio key={p.address} value={p.address}>
                          <Radio.Content className="gap-3 text-sm">
                            <Radio.Control><Radio.Indicator /></Radio.Control>
                            {tr(p.label)}
                            {p.address === settings.default_server && <Badge variant="secondary">{t("默认")}</Badge>}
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
                    <RendezvousDualSection
                      visible={
                        serverChoice !== CUSTOM_SERVER &&
                        /^wss:\/\/p2pcli\.(aiqji|yscopy)\.cn\/?$/i.test(serverChoice)
                      }
                      enabled={dualRendezvous}
                      disabled={saving}
                      onChange={setDualRendezvous}
                    />
                    {serverChoice === CUSTOM_SERVER && (
                      <Field data-disabled={saving} className="-mt-2 pl-7">
                        <Input
                          id="server-address"
                          aria-label={t("自定义牵线服务器地址")}
                          variant="secondary"
                          value={customServer}
                          placeholder={t("公钥@IP:端口 或 wss://域名")}
                          onChange={(e) => { setCustomServer(e.target.value); }}
                          spellCheck={false}
                          autoComplete="off"
                          disabled={saving}
                        />
                      </Field>
                    )}
                    <RelayPoolSection
                      ov={ov}
                      officialRelays={settings.official_relays ?? []}
                      pool={relayPool}
                      onChange={setRelayPool}
                      onPersistPool={async (nextPool) => {
                        await saveWithPool(nextPool, false);
                      }}
                      disabled={saving}
                    />
                    {!isMobile && <FriendRelaySection ov={ov} disabled={saving} />}
                    {/* 手机不能被连，不用让附近的设备看到 */}
                    {!isMobile && <Checkbox isSelected={lanVisible} onChange={setLanVisible} isDisabled={saving}>
                      <Checkbox.Content className="gap-3 text-sm">
                        <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                        {t("在局域网中显示本机")}
                      </Checkbox.Content>
                      <Description className="pl-7 text-xs text-muted-foreground">
                        {t("同一网络里的其他 P2PCLI 能看到本机名称，点一下就能发起连接，仍然要输对配对密码。在公共 Wi-Fi 上可以关掉。")}
                      </Description>
                    </Checkbox>}
                    {!isMobile && settings.autostart_supported && (
                      <div className="rounded-lg border border-border bg-muted-surface/40 p-3.5 flex flex-col gap-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="text-sm font-medium">{t("开机自动启动")}</span>
                          <Badge variant={settings.autostart_managed_by_service ? "success" : autostartEnabled ? (autostartRegistered ? "success" : "secondary") : "outline"}>
                            {settings.autostart_managed_by_service
                              ? t("已由系统服务接管")
                              : autostartEnabled
                                ? (autostartRegistered ? t("已写入系统启动项") : t("默认开启"))
                                : t("已关闭")}
                          </Badge>
                        </div>
                        {settings.autostart_managed_by_service && (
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
                )}
              </Tabs.Panel>
              <Tabs.Panel id="proxy">
                {loading ? (
                  <div className="loading-state" role="status"><LoaderCircle className="animate-spin" />{t("正在读取设置…")}</div>
                ) : !settings ? (
                  <Button variant="outline" onClick={load}>{t("重新加载设置")}</Button>
                ) : (
                  <FieldGroup className="gap-5">
                    <RadioGroup
                      value={proxyMode}
                      onChange={(value) => setProxyMode(value as ProxyMode)}
                      isDisabled={saving}
                    >
                      <FieldLabel>{t("代理模式")}</FieldLabel>
                      <Description className="text-xs text-muted-foreground">
                        {t("用于 WebSocket 牵线、HTTP(S) 中继连接与自动更新检测，点对点直连不经过代理。")}
                      </Description>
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
                            onClick={() => setProxy(detectedSystemProxy)}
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
                    <Field data-disabled={saving || proxyMode !== "manual"}>
                      <FieldLabel htmlFor="proxy-address">{t("代理地址（HTTP / SOCKS5）")}</FieldLabel>
                      <Input id="proxy-address" variant="secondary" value={proxy}
                        placeholder="socks5://user:pass@127.0.0.1:1080"
                        onChange={(e) => { setProxy(e.target.value); }}
                        disabled={saving || proxyMode !== "manual"} spellCheck={false} autoComplete="off" />
                      <FieldDescription>{t("支持 http://、socks5:// 与 socks5h://，可选用户名密码（如 socks5://user:pass@127.0.0.1:1080 或 http://127.0.0.1:7890）。")}</FieldDescription>
                    </Field>
                    {settings.effective_proxy && (
                      <div className="text-xs text-muted-foreground">
                        {t("当前生效代理：")}<span className="font-mono">{settings.effective_proxy}</span>
                      </div>
                    )}
                    {onOpenDiag && (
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
                    )}
                  </FieldGroup>
                )}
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
                  {/* 拖文件进终端、命令行工具 p2pcli：手机上都没有 */}
                  {!isMobile && <>
                  <Field>
                    <FieldLabel>{t("发文件")}</FieldLabel>
                    <FieldDescription>
                      {t("在左边设备上右键选发送文件；或者把文件拖进某台设备的终端窗口，发完会把文件在对方电脑上的路径填进终端，正在用的 AI 直接就能读。")}
                    </FieldDescription>
                  </Field>
                  <Field>
                    <FieldLabel>{t("命令行工具 p2pcli")}</FieldLabel>
                    <FieldDescription>
                      {t("终端里的 AI 也能用它在设备之间传文件、拉文件、跑命令，要 P2PCLI 开着。\n                      跑命令、拉文件和推到指定目录用的是和开终端一样的认证：先在界面里输配对密码连过一次，会记住密码，之后直接能用；对方换了密码要重新连一次。")}
                    </FieldDescription>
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
                  </Field>
                  </>}
                </FieldGroup>
              </Tabs.Panel>
              <Tabs.Panel id="agents">
                <FieldGroup className="gap-5">
                  <Alert>
                    <AlertDescription>
                      {t("为这台电脑上的每种 AI 设置默认启动命令。其他设备连接本机后点击启动胶囊时会使用它；命令只保存在本机，不会传给连接方。留空并保存即可恢复自动检测到的默认命令。")}
                    </AlertDescription>
                  </Alert>
                  <div className="flex items-center gap-2">
                    <p className="detail-note mr-auto">{t("可填写完整路径、环境变量和启动参数。命令会交给本机终端 Shell 执行，请勿把令牌或密码写在这里。")}</p>
                    <Button variant="ghost" size="sm" onClick={() => void loadAgents(true)} disabled={agentsLoading || saving}>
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
                    <Field key={agent.kind} data-disabled={saving}>
                      <div className="flex items-center gap-2">
                        <AgentIcon kind={agent.kind} className="size-4" />
                        <FieldLabel htmlFor={`agent-command-${agent.kind}`} className="mr-auto">{agent.name}</FieldLabel>
                        {(agentCommands[agent.kind] ?? "").trim() && (
                          <Button variant="ghost" size="sm" onClick={() => setAgentCommands((current) => {
                            const next = { ...current };
                            delete next[agent.kind];
                            return next;
                          })} disabled={saving}>{t("恢复默认")}</Button>
                        )}
                      </div>
                      <Input
                        id={`agent-command-${agent.kind}`}
                        variant="secondary"
                        value={agentCommands[agent.kind] ?? ""}
                        placeholder={agent.command}
                        onChange={(e) => setAgentCommands((current) => ({ ...current, [agent.kind]: e.target.value }))}
                        disabled={saving}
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
                </FieldGroup>
              </Tabs.Panel>
              <Tabs.Panel id="aihint">
                <AiHintSettings />
              </Tabs.Panel>
              <Tabs.Panel id="screen">
                <ScreenSettings />
              </Tabs.Panel>
              <Tabs.Panel id="trusted">
                <p className="detail-note mb-4">
                  {t("受信设备连接本机时无需密码和确认。移除后，再次连接需要重新授权。")}
                </p>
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
                ) : (
                  <div className="trusted-list">
                    {ov.trusted.map((device) => (
                      <div className="trusted-device" key={device.endpoint_id}>
                        <div className="device-symbol">
                          <PlatformIcon platform={device.platform} />
                        </div>
                        <div className="min-w-0 flex-1">
                          <strong className="block truncate">
                            {device.name}
                          </strong>
                          <span>{platformLabel(device.platform)}</span>
                        </div>
                        <Button
                          variant="destructive"
                          size="sm"
                          disabled={removing !== null}
                          onClick={() => removeTrusted(device.endpoint_id)}
                        >
                          {removing === device.endpoint_id ? (
                            <LoaderCircle
                              data-icon="inline-start"
                              className="animate-spin"
                            />
                          ) : (
                            <Trash2 data-icon="inline-start" />
                          )}
                          {t("移除")}
                        </Button>
                      </div>
                    ))}
                  </div>
                )}
                <h3 className="mt-8 mb-1 text-sm font-medium">{t("配对过的设备（{{count}}）", { count: ov.paired.length })}</h3>
                <p className="detail-note mb-4">
                  {t("连上过本机的设备。它们能在后台看到本机在不在线、延迟多少，以及它自己开在本机上的会话（只有编号、状态，和里面的 AI 在干活还是在等它，看不到目录、程序和屏幕内容）。打开终端照常要配对密码，受信设备除外。移除后就看不到了，下次它再连上本机时会重新加进来。")}
                </p>
                {ov.paired.length === 0 ? (
                  <p className="text-xs text-muted-foreground">{t("暂无配对过的设备。")}</p>
                ) : (
                  <div className="trusted-list">
                    {ov.paired.map((device) => (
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
                          onClick={() => removeTrusted(device.endpoint_id, true)}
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
                )}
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
              {error && (
                <Alert variant="destructive">
                  <AlertDescription>{error}</AlertDescription>
                </Alert>
              )}
            </div>
          </OverlayScroll>
          {/* 切到别的分类再回来，没保存的修改还在；AI 启动命令与连接配置共用同一份本机设置。 */}
          {(tab === "general" || tab === "proxy" || tab === "agents") && (
            <footer className="settings-footer">
              <span className="mr-auto text-xs text-muted-foreground">{tab === "agents" ? t("保存后立即用于之后的 AI 启动，不会中断现有会话。") : t("保存后即时生效。代理、中继或局域网显示变更会重连网络，后台终端会话保留。")}</span>
              <Button
                onClick={save}
                disabled={loading || !settings || saving || (proxyMode === "manual" && !proxy.trim()) || (serverChoice === CUSTOM_SERVER && !customServer.trim())}
              >
                {saving ? (
                  <LoaderCircle data-icon="inline-start" className="animate-spin" />
                ) : <Save data-icon="inline-start" />}
                {t("保存设置")}
              </Button>
            </footer>
          )}
        </div>
      </Tabs>
    </section>
  );
}
