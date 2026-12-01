import { useEffect, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Copy,
  ExternalLink,
  Network,
  PhoneCall,
  RefreshCw,
  Router,
  Settings2,
  ShieldAlert,
  ShieldCheck,
  Smartphone,
  Sparkles,
  Wrench,
} from "lucide-react";
import { Switch } from "@heroui/react";
import { api, type CheckupLayer, type Diagnosis, type Ipv6Checkup, type OsFixResult } from "../api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { toast } from "@/components/ui/toast";
import { intlLocale, t, tr } from "@/i18n";
import { writeClipboardText } from "@/lib/clipboard";
import { isMobile } from "@/lib/platform";
import {
  HOTSPOT_TEST_STEPS,
  ISP_SCRIPTS,
  ROUTER_GUIDE_BRANDS,
  formatDiagnosisJson,
  formatDiagnosisMarkdown,
  getRouterGuide,
  type LocalizedText,
} from "@/lib/ipv6Wizard";

function pickLang(text: LocalizedText, isZh: boolean): string {
  return isZh ? text.zh : text.en;
}

function layerLabel(id: string): string {
  switch (id) {
    case "os":
      return t("1. 本机系统");
    case "proxy_tun":
      return t("2. 代理避让");
    case "router":
      return t("3. 路由网关");
    case "ipv6_stun":
      return t("4. 公网 IPv6");
    case "nat_relay":
      return t("5. 打洞与中继");
    default:
      return id;
  }
}

function layerStatusText(status: CheckupLayer["status"]): string {
  switch (status) {
    case "ok":
      return t("正常");
    case "warn":
      return t("待优化");
    case "error":
      return t("受阻");
    default:
      return t("参考");
  }
}

function healthTitle(health: "green" | "yellow" | "red"): string {
  switch (health) {
    case "green":
      return t("直连条件优秀");
    case "yellow":
      return t("可直连或可进一步优化");
    case "red":
      return t("当前环境阻碍直连");
  }
}

export function Ipv6CheckupWizard({
  diagnosis: d,
  publicKey,
  busy,
  onRerun,
  onOpenSettings,
}: {
  diagnosis: Diagnosis;
  publicKey: string | null;
  busy: boolean;
  onRerun: () => void | Promise<void>;
  onOpenSettings?: () => void;
}) {
  const isZh = intlLocale().startsWith("zh");
  const checkup: Ipv6Checkup = d.checkup ?? {
    health: d.rating === "好" ? "green" : d.rating === "差" ? "red" : "yellow",
    verdict_code: "unknown",
    headline: d.summary,
    explanation: d.summary,
    primary_action: "none",
    layers: [],
  };

  const [fixingOs, setFixingOs] = useState(false);
  const [osFixResult, setOsFixResult] = useState<OsFixResult | null>(null);
  const [osFixError, setOsFixError] = useState<string | null>(null);

  const [bindPhysical, setBindPhysical] = useState(Boolean(d.bind_physical_nic));
  const [trustOverlay, setTrustOverlay] = useState(Boolean(d.trust_overlay_nics));
  const [savingBoost, setSavingBoost] = useState(false);

  const detectedBrand = getRouterGuide(d.router?.brand_id).id;
  const [selectedBrand, setSelectedBrand] = useState(detectedBrand);
  const [activeGuide, setActiveGuide] = useState<"none" | "router" | "hotspot" | "isp">(
    checkup.primary_action === "open_router" ? "router" : "none",
  );
  const [showClashYaml, setShowClashYaml] = useState(false);
  const [expertOpen, setExpertOpen] = useState(false);

  useEffect(() => {
    setBindPhysical(Boolean(d.bind_physical_nic));
    setTrustOverlay(Boolean(d.trust_overlay_nics));
  }, [d.bind_physical_nic, d.trust_overlay_nics]);

  useEffect(() => {
    setSelectedBrand(getRouterGuide(d.router?.brand_id).id);
  }, [d.router?.brand_id]);

  useEffect(() => {
    if (checkup.primary_action === "open_router") {
      setActiveGuide("router");
    }
  }, [checkup.primary_action]);

  const copyText = async (content: string, successLabel: string) => {
    try {
      await writeClipboardText(content);
      toast.success(successLabel);
    } catch (e) {
      toast.error(t("复制失败：{{err}}", { err: String(e) }));
    }
  };

  const applyBoost = async (nextBind: boolean, nextTrust: boolean) => {
    setSavingBoost(true);
    try {
      const updated = await api.setNetworkBoost(nextBind, nextTrust);
      setBindPhysical(updated.bind_physical_nic);
      setTrustOverlay(updated.trust_overlay_nics);
      toast.success(t("已应用直连策略，正在重新体检…"));
      await onRerun();
    } catch (e) {
      toast.error(String(e));
    } finally {
      setSavingBoost(false);
    }
  };

  const handleFixOsIpv6 = async () => {
    setFixingOs(true);
    setOsFixError(null);
    try {
      const res = await api.repairOsIpv6();
      setOsFixResult(res);
      if (res.ok) {
        toast.success(res.message);
        await onRerun();
      } else {
        toast.error(res.message);
      }
    } catch (e) {
      const msg = String(e);
      setOsFixError(msg);
      toast.error(msg);
    } finally {
      setFixingOs(false);
    }
  };

  const handleOpenRouter = async () => {
    setActiveGuide("router");
    if (!d.router?.admin_url) return;
    try {
      await api.openRouterAdmin(d.router.admin_url);
    } catch (e) {
      toast.error(String(e));
    }
  };

  const routerGuide = getRouterGuide(selectedBrand);
  const HealthIcon =
    checkup.health === "green"
      ? ShieldCheck
      : checkup.health === "yellow"
        ? AlertTriangle
        : ShieldAlert;

  return (
    <div className="ipv6-wizard">
      {/* Layer 1: Foolproof health light + plain verdict + single primary CTA */}
      <section className="ipv6-wizard-hero" data-health={checkup.health}>
        <div className="ipv6-wizard-hero-top">
          <div className="ipv6-wizard-health-pill" data-health={checkup.health}>
            <HealthIcon className="size-4" />
            <span>{healthTitle(checkup.health)}</span>
          </div>
          <Badge variant="outline">
            {t("直连条件：{{rating}}", { rating: tr(d.rating) })}
          </Badge>
        </div>

        <h3 className="ipv6-wizard-headline">{checkup.headline}</h3>
        <p className="ipv6-wizard-explanation">{checkup.explanation}</p>

        <div className="ipv6-wizard-cta-row">
          {checkup.primary_action === "fix_os_ipv6" && !isMobile && (
            <Button onClick={() => void handleFixOsIpv6()} disabled={fixingOs || busy}>
              <Wrench data-icon="inline-start" />
              {fixingOs ? t("正在修复系统 IPv6…") : t("一键开启系统 IPv6")}
            </Button>
          )}
          {checkup.primary_action === "bypass_tun" && !isMobile && !bindPhysical && (
            <Button
              onClick={() => void applyBoost(true, trustOverlay)}
              disabled={savingBoost || busy}
            >
              <Sparkles data-icon="inline-start" />
              {savingBoost ? t("应用中…") : t("一键绑定物理网卡绕过代理")}
            </Button>
          )}
          {checkup.primary_action === "bypass_tun" &&
            (isMobile || bindPhysical) &&
            d.tun_conflict?.clash_bypass_rules && (
              <Button
                onClick={() =>
                  void copyText(d.tun_conflict!.clash_bypass_rules, t("已复制代理避让规则"))
                }
              >
                <Copy data-icon="inline-start" />
                {t("复制 Clash / Mihomo 避让规则")}
              </Button>
            )}
          {checkup.primary_action === "open_router" && d.router?.admin_url && (
            <Button onClick={() => void handleOpenRouter()}>
              <ExternalLink data-icon="inline-start" />
              {t("打开路由器后台（{{brand}}）", { brand: d.router.brand_name })}
            </Button>
          )}
          {checkup.primary_action === "open_router" && !d.router?.admin_url && (
            <Button onClick={() => setActiveGuide("router")}>
              <Router data-icon="inline-start" />
              {t("查看路由器 3 步开启教程")}
            </Button>
          )}
          {checkup.primary_action === "use_relay" && onOpenSettings && (
            <Button variant="outline" onClick={onOpenSettings}>
              <Settings2 data-icon="inline-start" />
              {t("前往设置配置或切换中继")}
            </Button>
          )}
          {checkup.primary_action === "retry" && (
            <Button onClick={() => void onRerun()} disabled={busy}>
              <RefreshCw className={busy ? "animate-spin" : undefined} data-icon="inline-start" />
              {t("重新检测")}
            </Button>
          )}
        </div>

        {(osFixResult || osFixError) && (
          <Alert
            className="mt-3"
            variant={osFixError || (osFixResult && !osFixResult.ok) ? "warning" : "success"}
          >
            <AlertTitle>
              {osFixError
                ? t("系统修复未完成")
                : osFixResult?.ok
                  ? t("系统修复已执行")
                  : t("需要手动确认授权")}
            </AlertTitle>
            <AlertDescription className="flex flex-col gap-1.5">
              <span>{osFixError ?? osFixResult?.message}</span>
              {!!osFixResult?.applied_steps.length && (
                <ul className="list-disc pl-4 text-xs">
                  {osFixResult.applied_steps.map((step, i) => (
                    <li key={i}>{step}</li>
                  ))}
                </ul>
              )}
              {osFixResult?.needs_reboot && (
                <span className="text-xs font-medium">
                  {t("提示：检测到 Windows 注册表变更，若刷新后仍未生效，建议重启电脑一次。")}
                </span>
              )}
              {osFixResult?.manual_command && (
                <div className="mt-1 flex flex-wrap items-center gap-2">
                  <code className="rounded bg-black/15 px-2 py-1 text-xs break-all">
                    {osFixResult.manual_command}
                  </code>
                  <Button
                    size="sm"
                    variant="outline"
                    onClick={() =>
                      void copyText(osFixResult.manual_command!, t("已复制手动修复命令"))
                    }
                  >
                    <Copy data-icon="inline-start" />
                    {t("复制命令")}
                  </Button>
                </div>
              )}
            </AlertDescription>
          </Alert>
        )}
      </section>

      {/* 5-Layer Structured Checkup Strip */}
      {!!checkup.layers.length && (
        <section aria-label={t("五层体检结果")}>
          <div className="ipv6-wizard-section-title">{t("五层体检逐层结论")}</div>
          <div className="ipv6-wizard-layers">
            {checkup.layers.map((layer) => (
              <div
                key={layer.id}
                className="ipv6-wizard-layer"
                data-status={layer.status}
                title={layer.detail}
              >
                <div className="ipv6-wizard-layer-head">
                  <span className="ipv6-wizard-layer-dot" data-status={layer.status} />
                  <span className="ipv6-wizard-layer-name">{layerLabel(layer.id)}</span>
                  <span className="ipv6-wizard-layer-badge">{layerStatusText(layer.status)}</span>
                </div>
                <div className="ipv6-wizard-layer-summary">{layer.summary}</div>
                <div className="ipv6-wizard-layer-detail">{layer.detail}</div>
              </div>
            ))}
          </div>
        </section>
      )}

      {/* Proxy TUN conflict callout & Direct-Connect Boost toggles */}
      <section className="ipv6-wizard-card">
        <div className="ipv6-wizard-section-title">{t("直连增强与代理 / 组网兼容")}</div>

        {d.tun_conflict && (
          <Alert className="mb-3" variant={d.tun_conflict.has_fake_ip ? "warning" : "default"}>
            <AlertTriangle />
            <AlertTitle>
              {t("代理 TUN 检测：{{software}}", { software: d.tun_conflict.suspected_software })}
            </AlertTitle>
            <AlertDescription className="flex flex-col gap-2">
              <span>{d.tun_conflict.reason}</span>
              <div className="flex flex-wrap gap-2">
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() =>
                    void copyText(d.tun_conflict!.clash_bypass_rules, t("已复制 Clash / Mihomo 避让规则"))
                  }
                >
                  <Copy data-icon="inline-start" />
                  {t("复制 Clash / Mihomo 避让规则")}
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => setShowClashYaml((v) => !v)}
                >
                  {showClashYaml ? t("收起规则预览") : t("查看规则内容")}
                </Button>
              </div>
              {showClashYaml && (
                <pre className="ipv6-wizard-pre">{d.tun_conflict.clash_bypass_rules}</pre>
              )}
            </AlertDescription>
          </Alert>
        )}

        <div className="ipv6-wizard-switch-list">
          {!isMobile && (
            <div className="ipv6-wizard-switch-row">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2 text-sm font-medium">
                  <span>{t("直连流量绑定物理网卡绕过代理")}</span>
                  {d.bound_physical_ip && (
                    <Badge variant="secondary" className="font-mono text-[11px]">
                      {d.bound_physical_ip}
                    </Badge>
                  )}
                </div>
                <p className="mt-0.5 text-xs text-muted-foreground">
                  {t("将打洞与直连监听绑定到物理 Wi-Fi/有线网卡，减少 Clash / Mihomo TUN 与 Fake-IP 拦截。")}
                </p>
              </div>
              <Switch
                aria-label={t("直连流量绑定物理网卡绕过代理")}
                isSelected={bindPhysical}
                isDisabled={savingBoost || busy}
                onChange={(next) => void applyBoost(next, trustOverlay)}
              >
                <Switch.Content>
                  <Switch.Control>
                    <Switch.Thumb />
                  </Switch.Control>
                </Switch.Content>
              </Switch>
            </div>
          )}

          <div className="ipv6-wizard-switch-row">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2 text-sm font-medium">
                <span>{t("信任已有组网虚拟网卡")}</span>
                <Badge variant="outline" className="text-[11px]">
                  Tailscale / EasyTier / WireGuard
                </Badge>
              </div>
              <p className="mt-0.5 text-xs text-muted-foreground">
                {t("若双方都在同一个 Tailscale / EasyTier / WireGuard 虚拟网里，将其地址纳入直连候选（仍屏蔽 Clash TUN）。")}
              </p>
            </div>
            <Switch
              aria-label={t("信任已有组网虚拟网卡")}
              isSelected={trustOverlay}
              isDisabled={savingBoost || busy}
              onChange={(next) => void applyBoost(bindPhysical, next)}
            >
              <Switch.Content>
                <Switch.Control>
                  <Switch.Thumb />
                </Switch.Control>
              </Switch.Content>
            </Switch>
          </div>
        </div>
      </section>

      {/* Foolproof Interactive Troubleshooting Guides */}
      <section className="ipv6-wizard-card">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="ipv6-wizard-section-title mb-0">{t("自助排查向导（3 步定位或开启）")}</div>
          {d.router && (
            <span className="text-xs text-muted-foreground">
              {t("已识别网关：{{brand}}", { brand: d.router.brand_name })}
              {d.router.gateway_ipv4 ? ` (${d.router.gateway_ipv4})` : ""}
            </span>
          )}
        </div>

        <div className="mt-2.5 flex flex-wrap gap-2">
          <Button
            size="sm"
            variant={activeGuide === "router" ? "default" : "outline"}
            onClick={() => setActiveGuide((cur) => (cur === "router" ? "none" : "router"))}
          >
            <Router data-icon="inline-start" />
            {t("路由器 3 步开启 IPv6")}
          </Button>
          <Button
            size="sm"
            variant={activeGuide === "hotspot" ? "default" : "outline"}
            onClick={() => setActiveGuide((cur) => (cur === "hotspot" ? "none" : "hotspot"))}
          >
            <Smartphone data-icon="inline-start" />
            {t("手机 5G 热点 10 秒对照")}
          </Button>
          <Button
            size="sm"
            variant={activeGuide === "isp" ? "default" : "outline"}
            onClick={() => setActiveGuide((cur) => (cur === "isp" ? "none" : "isp"))}
          >
            <PhoneCall data-icon="inline-start" />
            {t("运营商客服话术（改桥接/双栈）")}
          </Button>
        </div>

        {activeGuide === "router" && (
          <div className="ipv6-wizard-guide-panel">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="text-xs text-muted-foreground">
                {t("常用后台入口：")}
                <span className="font-mono">{d.router?.admin_url ?? routerGuide.defaultUrlHint}</span>
              </div>
              {d.router?.admin_url && !isMobile && (
                <Button size="sm" variant="outline" onClick={() => void handleOpenRouter()}>
                  <ExternalLink data-icon="inline-start" />
                  {t("打开 {{url}}", { url: d.router.admin_url })}
                </Button>
              )}
            </div>

            <div className="mt-2 flex flex-wrap gap-1.5">
              {ROUTER_GUIDE_BRANDS.map((brand) => (
                <button
                  key={brand.id}
                  type="button"
                  className="ipv6-wizard-pill"
                  data-active={selectedBrand === brand.id}
                  onClick={() => setSelectedBrand(brand.id)}
                >
                  {pickLang(brand.label, isZh)}
                  {brand.id === detectedBrand && detectedBrand !== "generic" && (
                    <span className="ml-1 opacity-75">· {t("本机")}</span>
                  )}
                </button>
              ))}
            </div>

            <ol className="ipv6-wizard-steps">
              {routerGuide.steps.map((step, idx) => (
                <li key={idx}>
                  <div className="font-medium text-foreground">{pickLang(step.title, isZh)}</div>
                  <p className="mt-0.5 text-xs text-muted-foreground">{pickLang(step.detail, isZh)}</p>
                </li>
              ))}
            </ol>
          </div>
        )}

        {activeGuide === "hotspot" && (
          <div className="ipv6-wizard-guide-panel">
            <ol className="ipv6-wizard-steps">
              {HOTSPOT_TEST_STEPS.map((step, idx) => (
                <li key={idx}>
                  <div className="font-medium text-foreground">{pickLang(step.title, isZh)}</div>
                  <p className="mt-0.5 text-xs text-muted-foreground">{pickLang(step.detail, isZh)}</p>
                </li>
              ))}
            </ol>
            <div className="mt-3 flex justify-end">
              <Button size="sm" variant="outline" onClick={() => void onRerun()} disabled={busy}>
                <RefreshCw className={busy ? "animate-spin" : undefined} data-icon="inline-start" />
                {t("我已连上热点，立即检测")}
              </Button>
            </div>
          </div>
        )}

        {activeGuide === "isp" && (
          <div className="ipv6-wizard-guide-panel flex flex-col gap-2.5">
            {ISP_SCRIPTS.map((item) => {
              const text = pickLang(item.script, isZh);
              return (
                <div key={item.id} className="ipv6-wizard-isp-item">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-xs font-medium">{pickLang(item.carrier, isZh)}</span>
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => void copyText(text, t("已复制客服报障话术"))}
                    >
                      <Copy data-icon="inline-start" />
                      {t("复制话术")}
                    </Button>
                  </div>
                  <p className="mt-1.5 text-xs leading-relaxed text-muted-foreground">{text}</p>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* Layer 2: Collapsible Expert Details Drawer */}
      <section className="ipv6-wizard-card">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <button
            type="button"
            className="ipv6-wizard-drawer-toggle"
            aria-expanded={expertOpen}
            onClick={() => setExpertOpen((v) => !v)}
          >
            {expertOpen ? <ChevronDown className="size-4" /> : <ChevronRight className="size-4" />}
            <Network className="size-4" />
            <span>{t("专业详情抽屉（网卡 / NAT / Portmap / STUN）")}</span>
          </button>
          <div className="flex flex-wrap gap-1.5">
            <Button
              size="sm"
              variant="outline"
              onClick={() =>
                void copyText(formatDiagnosisMarkdown(d, publicKey), t("已复制完整 Markdown 报告"))
              }
            >
              <Copy data-icon="inline-start" />
              {t("复制 Markdown")}
            </Button>
            <Button
              size="sm"
              variant="outline"
              onClick={() =>
                void copyText(formatDiagnosisJson(d, publicKey), t("已复制原始 JSON 数据"))
              }
            >
              <Copy data-icon="inline-start" />
              {t("复制 JSON")}
            </Button>
          </div>
        </div>

        {expertOpen && (
          <div className="ipv6-wizard-expert">
            {/* Key Technical Metrics */}
            <dl className="network-details">
              <div>
                <dt>{t("公网 IPv4")}</dt>
                <dd>{d.ipv4_public ?? t("未检测到")}</dd>
              </div>
              <div>
                <dt>{t("公网 IPv6")}</dt>
                <dd>
                  {d.ipv6_addrs.join("、") ||
                    (d.ipv6_outbound
                      ? t("{{addr}}（路由器转换后的出口）", { addr: d.ipv6_outbound })
                      : t("未检测到"))}
                </dd>
              </div>
              {d.ipv6_nat_varies != null && (
                <div>
                  <dt>{t("IPv6 出口变化（NAT66）")}</dt>
                  <dd>
                    {d.ipv6_nat_varies
                      ? t("随目标变化（对称 NAT66）")
                      : t("外网端口一致（锥形 NAT66）")}
                  </dd>
                </div>
              )}
              {!!d.ipv6_lan?.length && (
                <div>
                  <dt>{t("内网 IPv6")}</dt>
                  <dd title={t("路由器发的内网地址（fd 开头），只在同一个局域网里有用，外网连不进来")}>
                    {d.ipv6_lan.join("、")}
                  </dd>
                </div>
              )}
              <div>
                <dt>{t("NAT 类型")}</dt>
                <dd>
                  {
                    {
                      none: t("无 NAT"),
                      cone: t("锥形 NAT"),
                      symmetric: t("对称 NAT"),
                      unknown: t("未知"),
                    }[d.nat]
                  }{" "}
                  <span className="text-xs text-muted-foreground">({d.nat_source})</span>
                </dd>
              </div>
              {d.port_allocation && (
                <div>
                  <dt>{t("端口分配")}</dt>
                  <dd>
                    {d.port_allocation.kind === "same"
                      ? t("不变（发给谁都是同一个端口）")
                      : d.port_allocation.kind === "sequential"
                        ? t("按顺序（每次 {{step}}），会猜端口帮打洞", {
                            step: `${d.port_allocation.step > 0 ? "+" : ""}${d.port_allocation.step}`,
                          })
                        : d.birthday_punch_active
                          ? t("随机端口（已开启受控生日悖论多埠并发打洞）")
                          : t("随机，猜不了")}
                  </dd>
                </div>
              )}
              {!!d.port_samples?.length && (
                <div>
                  <dt>{t("端口采样序列")}</dt>
                  <dd className="font-mono text-xs">{d.port_samples.join(" -> ")}</dd>
                </div>
              )}
              {d.filtering && (
                <div>
                  <dt>{t("来包限制")}</dt>
                  <dd>
                    {
                      {
                        open: t("不限（谁发来的都收）"),
                        address: t("只收发过包的 IP"),
                        address_port: t("只收发过包的 IP 和端口"),
                      }[d.filtering]
                    }
                  </dd>
                </div>
              )}
              <div>
                <dt>{t("中继连接")}</dt>
                <dd>
                  {d.relay_connected
                    ? t("已连接{{value}}", {
                        value: d.relay_latency_ms != null ? ` · ${d.relay_latency_ms} ms` : "",
                      })
                    : t("未连接")}
                </dd>
              </div>
              <div>
                <dt>{t("本机公钥")}</dt>
                <dd>
                  <code className="select-text break-all">{publicKey ?? t("未获取到")}</code>
                </dd>
              </div>
            </dl>

            {/* Portmap status */}
            {d.portmap && (
              <div>
                <div className="ipv6-wizard-subhead">{t("网关端口映射（UPnP / NAT-PMP / PCP）")}</div>
                <div className="mt-1.5 flex flex-wrap gap-1.5">
                  <Badge variant={d.portmap.upnp_available ? "secondary" : "outline"}>
                    UPnP: {d.portmap.upnp_available ? t("可用") : t("无")}
                  </Badge>
                  <Badge variant={d.portmap.nat_pmp_available ? "secondary" : "outline"}>
                    NAT-PMP: {d.portmap.nat_pmp_available ? t("可用") : t("无")}
                  </Badge>
                  <Badge variant={d.portmap.pcp_v4_available ? "secondary" : "outline"}>
                    PCP v4: {d.portmap.pcp_v4_available ? t("可用") : t("无")}
                  </Badge>
                  <Badge variant={d.portmap.pcp_v6_supported ? "secondary" : "outline"}>
                    PCP v6 MAP: {d.portmap.pcp_v6_supported ? t("成功开孔") : t("未响应")}
                  </Badge>
                </div>
                <p className="mt-1.5 text-xs text-muted-foreground">{d.portmap.detail}</p>
              </div>
            )}

            {/* STUN / Reflect probes */}
            {!!d.stun_probes?.length && (
              <div>
                <div className="ipv6-wizard-subhead">{t("STUN 与双栈反射节点耗时")}</div>
                <div className="ipv6-wizard-table-wrap">
                  <table className="ipv6-wizard-table">
                    <thead>
                      <tr>
                        <th>{t("节点")}</th>
                        <th>{t("协议")}</th>
                        <th>{t("观测外网映射")}</th>
                        <th>{t("延迟")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {d.stun_probes.map((p, idx) => (
                        <tr key={idx}>
                          <td className="font-mono">{p.server}</td>
                          <td>{p.family}</td>
                          <td className="font-mono">
                            {p.mapped ?? <span className="text-muted-foreground">{p.error ?? "-"}</span>}
                          </td>
                          <td>{p.latency_ms != null ? `${p.latency_ms} ms` : "-"}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}

            {/* Full Per-NIC breakdown */}
            {!!d.interfaces?.length && (
              <div>
                <div className="ipv6-wizard-subhead">
                  {t("活跃网卡清单（共 {{count}} 张）", { count: d.interfaces.length })}
                </div>
                <div className="flex flex-col gap-2 mt-1.5">
                  {d.interfaces.map((nic, idx) => (
                    <div key={`${nic.system_name}-${idx}`} className="ipv6-wizard-nic">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-xs font-semibold">{nic.name}</span>
                        <code className="text-[11px] text-muted-foreground">{nic.system_name}</code>
                        <Badge variant="outline" className="text-[10px]">
                          {nic.kind}
                        </Badge>
                        {nic.is_default && (
                          <Badge variant="secondary" className="text-[10px]">
                            {t("默认路由")}
                          </Badge>
                        )}
                        {nic.is_tun && (
                          <Badge variant="warning" className="text-[10px]">
                            TUN
                          </Badge>
                        )}
                        {nic.overlay_kind && (
                          <Badge variant="secondary" className="text-[10px]">
                            {nic.overlay_kind}
                          </Badge>
                        )}
                      </div>
                      <div className="mt-1 grid gap-1 text-[11px] text-muted-foreground font-mono">
                        {!!nic.ipv6_global.length && (
                          <div>
                            IPv6(G): {nic.ipv6_global.join(", ")}
                          </div>
                        )}
                        {!!nic.ipv6_ula.length && <div>IPv6(ULA): {nic.ipv6_ula.join(", ")}</div>}
                        {!!nic.ipv4.length && <div>IPv4: {nic.ipv4.join(", ")}</div>}
                        <div>
                          MAC: {nic.mac ?? "-"} | GW: {nic.gateway_v4 ?? "-"} / {nic.gateway_v6 ?? "-"}
                        </div>
                        {!!nic.dns_servers.length && <div>DNS: {nic.dns_servers.join(", ")}</div>}
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            )}

            {/* Route summary & raw notes */}
            {!!d.route_summary?.length && (
              <div>
                <div className="ipv6-wizard-subhead">{t("系统路由摘要")}</div>
                <ul className="mt-1 list-disc pl-4 text-xs text-muted-foreground font-mono">
                  {d.route_summary.map((line, i) => (
                    <li key={i}>{line}</li>
                  ))}
                </ul>
              </div>
            )}

            {!!d.notes.length && (
              <div>
                <div className="ipv6-wizard-subhead">{t("原始诊断记录")}</div>
                <ul className="diagnosis-notes mt-1.5">
                  {d.notes.map((note, i) => (
                    <li key={i}>
                      <span />
                      {note}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            <p className="detail-note flex items-center gap-1.5">
              <CheckCircle2 className="size-3.5 shrink-0" />
              {t("优先使用国内 IPv6 STUN 与牵线双栈反射探测，探测失败时自动回退海外节点与中继探测。")}
            </p>
          </div>
        )}
      </section>
    </div>
  );
}
