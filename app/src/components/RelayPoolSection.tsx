import { useCallback, useEffect, useMemo, useState, type ClipboardEvent } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  ClipboardPaste,
  Copy,
  LoaderCircle,
  Monitor,
  Pencil,
  Plus,
  QrCode,
  RefreshCw,
  Server,
  Share2,
  ShieldCheck,
  Trash2,
  Wifi,
} from "lucide-react";
import { Checkbox, ListBox, Select, Switch } from "@heroui/react";
import { renderSVG } from "uqr";
import {
  api,
  type Overview,
  type RelayEntry,
  type RelayPoolConfig,
  type RelayProbeResult,
  type SharedRelay,
} from "../api";
import {
  buildRelayLink,
  canonicalRelayKey,
  normalizeFingerprint,
  parseRelayLink,
  relayEntryFromShare,
  upsertRelayEntry,
} from "@/lib/pairLink";
import { isMobile } from "@/lib/platform";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";
import { checkImportedRelay } from "@/lib/relayImportCheck";
import { RelayDeployDialog } from "./RelayDeployDialog";


function copyText(text: string, okMsg: string) {
  void navigator.clipboard.writeText(text).then(
    () => toast.success(okMsg),
    () => toast.error(t("复制失败，请手动选中复制")),
  );
}

function emptyDraft(): {
  editingId: string | null;
  name: string;
  url: string;
  token: string;
  tlsFingerprint: string;
  quicPort: string;
  allowScreen: boolean;
  maxScreenMbps: string;
} {
  return {
    editingId: null,
    name: "",
    url: "",
    token: "",
    tlsFingerprint: "",
    quicPort: "7842",
    allowScreen: true,
    maxScreenMbps: "",
  };
}

export function RelayPoolSection({
  ov,
  officialRelays,
  pool,
  onChange,
  onPersistPool,
  disabled,
}: {
  ov: Overview;
  officialRelays: string[];
  pool: RelayPoolConfig;
  onChange: (next: RelayPoolConfig) => void;
  onPersistPool?: (next: RelayPoolConfig) => Promise<void>;
  disabled?: boolean;
}) {
  const [probes, setProbes] = useState<RelayProbeResult[]>([]);
  const [probing, setProbing] = useState(false);
  // 受信任的设备借出的中继自动采用（桌面版，默认开）
  const [autoAdopt, setAutoAdopt] = useState<boolean | null>(null);
  useEffect(() => {
    if (isMobile) return;
    api.relayAutoAdopt().then(setAutoAdopt).catch(() => setAutoAdopt(null));
  }, []);
  const toggleAutoAdopt = async (enabled: boolean) => {
    setAutoAdopt(enabled);
    try {
      setAutoAdopt(await api.setRelayAutoAdopt(enabled));
    } catch (e) {
      setAutoAdopt(!enabled);
      toast.error(String(e));
    }
  };
  const [officialOpen, setOfficialOpen] = useState(false);

  // 导入弹窗
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState("");
  const [importingQr, setImportingQr] = useState(false);

  // 添加/编辑节点弹窗
  const [editOpen, setEditOpen] = useState(false);
  const [draft, setDraft] = useState(emptyDraft);

  // 分享弹窗
  const [shareTarget, setShareTarget] = useState<RelayEntry | null>(null);
  const [shareLink, setShareLink] = useState("");

  // 一键部署向导弹窗
  const [deployOpen, setDeployOpen] = useState(false);

  // 连接过的设备共享来的中继
  const [sharedRelays, setSharedRelays] = useState<SharedRelay[]>([]);
  const loadShared = useCallback(() => {
    if (isMobile) return;
    api.relaySharedList().then(setSharedRelays).catch(() => {});
  }, []);
  useEffect(() => {
    loadShared();
    const timer = window.setInterval(loadShared, 15000);
    return () => window.clearInterval(timer);
  }, [loadShared]);

  const probeAll = useCallback(async (targetPool: RelayPoolConfig) => {
    setProbing(true);
    try {
      const res = await api.relayProbePool(targetPool);
      setProbes(res);
    } catch {
      // 探测失败不阻断编辑与保存
    } finally {
      setProbing(false);
    }
  }, []);

  useEffect(() => {
    void probeAll(pool);
  }, [probeAll, pool.entries.length, pool.include_official]);

  const probeById = useMemo(() => {
    const map = new Map<string, RelayProbeResult>();
    for (const p of probes) {
      map.set(p.id, p);
      const key = canonicalRelayKey(p.url);
      if (key) map.set(key, p);
    }
    return map;
  }, [probes]);

  const probeFor = (url: string, id?: string): RelayProbeResult | undefined => {
    if (id && probeById.has(id)) return probeById.get(id);
    const key = canonicalRelayKey(url);
    return key ? probeById.get(key) : undefined;
  };

  const knownDevices = useMemo(() => {
    const seen = new Map<string, { endpoint_id: string; name: string }>();
    for (const list of [ov.trusted, ov.paired, ov.recent]) {
      for (const d of list) {
        if (!seen.has(d.endpoint_id)) {
          seen.set(d.endpoint_id, { endpoint_id: d.endpoint_id, name: d.name || d.endpoint_id.slice(0, 8) });
        }
      }
    }
    return [...seen.values()];
  }, [ov.trusted, ov.paired, ov.recent]);

  /** 设置页的改动都是改了就保存：有 onPersistPool 时等它存好再提示，没有就只改本地 */
  const commitPool = async (next: RelayPoolConfig, immediateToast?: string) => {
    if (onPersistPool) {
      await onPersistPool(next);
      if (immediateToast) toast.success(immediateToast);
    } else {
      onChange(next);
    }
  };

  const applyImportedText = async (raw: string, persistNow = true) => {
    const trimmed = raw.trim();
    if (!trimmed) {
      toast.error(t("请粘贴 p2pcli://relay?... 分享口令"));
      return;
    }
    try {
      let entry: RelayEntry;
      try {
        entry = await api.relayParseLink(trimmed);
      } catch {
        const parsed = parseRelayLink(trimmed);
        if (!parsed) throw new Error(t("未识别到有效的 p2pcli://relay?... 中继分享口令"));
        entry = relayEntryFromShare(parsed);
      }
      const next: RelayPoolConfig = {
        ...pool,
        entries: upsertRelayEntry(pool.entries, entry),
      };
      await commitPool(next);
      setImportOpen(false);
      setImportText("");
      if (persistNow) void checkImportedRelay(entry);
      void probeAll(next);
    } catch (e) {
      toast.error(String(e));
    }
  };

  const pickQrImage = async () => {
    if (importingQr) return;
    setImportingQr(true);
    try {
      const decoded = await api.relayPickQrImage();
      if (!decoded) return;
      setImportText(decoded);
      await applyImportedText(decoded, true);
    } catch (e) {
      toast.error(String(e));
    } finally {
      setImportingQr(false);
    }
  };

  const onPasteImportModal = async (e: ClipboardEvent<HTMLTextAreaElement>) => {
    if (isMobile) return;
    const files = [...(e.clipboardData?.files ?? [])];
    const img = files.find((f) => f.type.startsWith("image/"));
    if (!img) return;
    e.preventDefault();
    setImportingQr(true);
    try {
      const buf = await img.arrayBuffer();
      const decoded = await api.relayDecodeQrBytes(Array.from(new Uint8Array(buf)));
      setImportText(decoded);
      await applyImportedText(decoded, true);
    } catch (err) {
      toast.error(String(err));
    } finally {
      setImportingQr(false);
    }
  };

  const openAdd = () => {
    setDraft(emptyDraft());
    setEditOpen(true);
  };

  const openEdit = (entry: RelayEntry) => {
    setDraft({
      editingId: entry.id,
      name: entry.name,
      url: entry.url,
      token: entry.token ?? "",
      tlsFingerprint: entry.tls_fingerprint ?? "",
      quicPort: entry.quic_port != null ? String(entry.quic_port) : "",
      allowScreen: entry.allow_screen,
      maxScreenMbps: entry.max_screen_mbps != null ? String(entry.max_screen_mbps) : "",
    });
    setEditOpen(true);
  };

  const saveDraft = () => {
    const rawUrl = draft.url.trim();
    if (rawUrl.startsWith("p2pcli://")) {
      void applyImportedText(rawUrl, false);
      setEditOpen(false);
      return;
    }
    let parsedUrl: URL;
    try {
      parsedUrl = new URL(rawUrl);
    } catch {
      toast.error(t("中继地址格式不对，应以 https:// 或 http:// 开头"));
      return;
    }
    if (parsedUrl.protocol !== "http:" && parsedUrl.protocol !== "https:") {
      toast.error(t("中继地址格式不对，应以 https:// 或 http:// 开头"));
      return;
    }

    let fp: string | null = null;
    if (draft.tlsFingerprint.trim()) {
      fp = normalizeFingerprint(draft.tlsFingerprint);
      if (!fp) {
        toast.error(t("TLS 证书指纹应为 64 位 SHA-256 十六进制字符"));
        return;
      }
    }

    let quicPort: number | null = null;
    if (draft.quicPort.trim()) {
      const n = Number(draft.quicPort.trim());
      if (!Number.isInteger(n) || n < 0 || n > 65535) {
        toast.error(t("QUIC UDP 端口必须是 0–65535 的整数"));
        return;
      }
      quicPort = n;
    }

    let maxMbps: number | null = null;
    if (draft.maxScreenMbps.trim()) {
      const n = Number(draft.maxScreenMbps.trim());
      if (!Number.isInteger(n) || n <= 0) {
        toast.error(t("最高画面码率必须是正整数 Mbps"));
        return;
      }
      maxMbps = n;
    }

    const existing = draft.editingId ? pool.entries.find((x) => x.id === draft.editingId) : undefined;
    const key = canonicalRelayKey(rawUrl) ?? rawUrl;
    const defaultHost = parsedUrl.hostname.replace(/^\[|\]$/g, "").replace(/\.$/, "").toLowerCase();
    const entry: RelayEntry = {
      id: existing?.id ?? key,
      name: draft.name.trim() || defaultHost || rawUrl,
      url: rawUrl,
      token: draft.token.trim() || null,
      tls_fingerprint: fp,
      enabled: existing?.enabled ?? true,
      allow_screen: draft.allowScreen,
      max_screen_mbps: maxMbps,
      quic_port: quicPort,
    };

    const nextEntries = draft.editingId
      ? pool.entries.map((item) => (item.id === draft.editingId ? entry : item))
      : upsertRelayEntry(pool.entries, entry);
    const next = { ...pool, entries: nextEntries };
    onChange(next);
    setEditOpen(false);
    void probeAll(next);
  };

  const openShare = async (entry: RelayEntry) => {
    setShareTarget(entry);
    try {
      const link = await api.relayBuildLink(entry);
      setShareLink(link);
    } catch {
      try {
        setShareLink(buildRelayLink(entry));
      } catch (e) {
        setShareLink("");
        toast.error(String(e));
      }
    }
  };

  const shareQrSvg = useMemo(
    () => (shareLink ? renderSVG(shareLink, { border: 2, whiteColor: "#ffffff", blackColor: "#000000" }) : ""),
    [shareLink],
  );

  const addDeployedRelay = async (entry: RelayEntry) => {
    const next: RelayPoolConfig = { ...pool, entries: upsertRelayEntry(pool.entries, entry) };
    await commitPool(next);
    void probeAll(next);
  };

  const renderProbeStatus = (p?: RelayProbeResult, hasToken?: boolean) => {
    if (probing && !p) {
      return <span className="text-xs text-muted-foreground">{t("测速中…")}</span>;
    }
    if (!p) {
      return <span className="text-xs text-muted-foreground">{t("未探测")}</span>;
    }
    return (
      <div className="flex flex-wrap items-center gap-1.5">
        <Badge variant={p.online ? "success" : "destructive"}>
          {p.online
            ? p.rtt_ms != null
              ? `${p.rtt_ms} ms`
              : t("在线")
            : t("离线")}
        </Badge>
        {p.home && <Badge variant="secondary">{t("当前主中继")}</Badge>}
        {p.auth_ok === true && <Badge variant="outline">{t("鉴权通过")}</Badge>}
        {p.auth_ok === false && <Badge variant="destructive">{t("Token 失败")}</Badge>}
        {p.auth_ok == null && hasToken && <Badge variant="outline">{t("带 Token")}</Badge>}
      </div>
    );
  };

  return (
    <Field data-disabled={disabled}>
      <div className="flex flex-wrap items-center gap-2">
        <FieldLabel className="mr-auto">{t("中继服务器与节点池")}</FieldLabel>
        <Badge variant="secondary">{t("支持自建／一键分享")}</Badge>
      </div>
      <FieldDescription>
        {t("直连失败时按“设备指定 → 自建/分享节点 → 官方保底”顺序自动选路。自建或授权中继自动解封远程画面。")}
      </FieldDescription>

      {autoAdopt !== null && (
        <div className="mt-2 flex items-start gap-3 rounded-lg border border-border bg-muted/20 px-3 py-2">
          <div className="min-w-0 flex-1">
            <div className="text-sm font-medium">{t("自动采用受信任的电脑借出的中继")}</div>
            <div className="mt-0.5 text-xs text-muted-foreground">
              {t("好友打开“让好友借用我的网络”后，它的中继会自动加进来，连不上直连时先走它。只收你设为受信任的电脑借出的。")}
            </div>
          </div>
          <Switch
            aria-label={t("自动采用受信任的电脑借出的中继")}
            isSelected={autoAdopt}
            isDisabled={disabled}
            onChange={(val) => void toggleAutoAdopt(val)}
          >
            <Switch.Content>
              <Switch.Control><Switch.Thumb /></Switch.Control>
            </Switch.Content>
          </Switch>
        </div>
      )}

      {/* 工具栏 */}
      <div className="mt-2 flex flex-wrap gap-2">
        <Button type="button" size="sm" variant="outline" disabled={disabled} onClick={() => setImportOpen(true)}>
          <ClipboardPaste data-icon="inline-start" />
          {t("导入口令 / 二维码")}
        </Button>
        <Button type="button" size="sm" variant="outline" disabled={disabled} onClick={openAdd}>
          <Plus data-icon="inline-start" />
          {t("添加节点")}
        </Button>
        <Button type="button" size="sm" variant="outline" disabled={disabled || probing} onClick={() => void probeAll(pool)}>
          <RefreshCw data-icon="inline-start" className={probing ? "animate-spin" : undefined} />
          {t("测速刷新")}
        </Button>
        <Button type="button" size="sm" variant="default" disabled={disabled} onClick={() => setDeployOpen(true)}>
          <Server data-icon="inline-start" />
          {t("一键部署自建中继")}
        </Button>
      </div>

      {/* 自建 / 好友分享节点列表 */}
      <div className="mt-3 flex flex-col gap-2">
        {pool.entries.length === 0 ? (
          <div className="rounded-lg border border-dashed border-border px-3 py-3 text-xs text-muted-foreground">
            {t("暂未添加自建或好友分享中继。目前仅靠官方公共中继保底（终端可用，远控画面会在无直连时暂停）；点上方“一键部署自建中继”或“导入口令 / 二维码”即可解封画面。")}
          </div>
        ) : (
          pool.entries.map((entry) => {
            const p = probeFor(entry.url, entry.id);
            return (
              <div
                key={entry.id}
                className="flex flex-col gap-2 rounded-lg border border-border bg-card/60 px-3 py-2.5"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <Switch
                    aria-label={t("启用中继 {{name}}", { name: entry.name })}
                    isSelected={entry.enabled}
                    isDisabled={disabled}
                    onChange={(enabled) =>
                      onChange({
                        ...pool,
                        entries: pool.entries.map((x) => (x.id === entry.id ? { ...x, enabled } : x)),
                      })
                    }
                  >
                    <Switch.Content>
                      <Switch.Control><Switch.Thumb /></Switch.Control>
                    </Switch.Content>
                  </Switch>

                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate text-sm font-medium">{entry.name}</span>
                      <Badge variant={entry.allow_screen ? "success" : "outline"}>
                        <Monitor className="mr-1 size-3" />
                        {entry.allow_screen
                          ? entry.max_screen_mbps
                            ? t("允许画面 ≤{{mbps}}M", { mbps: entry.max_screen_mbps })
                            : t("允许画面")
                          : t("仅终端")}
                      </Badge>
                      {entry.tls_fingerprint && (
                        <Badge variant="outline">
                          <ShieldCheck className="mr-1 size-3" />
                          {t("TLS 指纹钉选")}
                        </Badge>
                      )}
                    </div>
                    <div className="truncate font-mono text-xs text-muted-foreground">{entry.url}</div>
                  </div>

                  {renderProbeStatus(p, !!entry.token)}

                  <div className="flex items-center gap-1">
                    <Button
                      type="button"
                      size="icon-sm"
                      variant="ghost"
                      title={t("分享口令与二维码")}
                      aria-label={t("分享节点 {{name}}", { name: entry.name })}
                      onClick={() => void openShare(entry)}
                    >
                      <Share2 className="size-3.5" />
                    </Button>
                    <Button
                      type="button"
                      size="icon-sm"
                      variant="ghost"
                      title={t("编辑节点")}
                      aria-label={t("编辑节点 {{name}}", { name: entry.name })}
                      disabled={disabled}
                      onClick={() => openEdit(entry)}
                    >
                      <Pencil className="size-3.5" />
                    </Button>
                    <Button
                      type="button"
                      size="icon-sm"
                      variant="ghost"
                      title={t("删除节点")}
                      aria-label={t("删除节点 {{name}}", { name: entry.name })}
                      disabled={disabled}
                      onClick={() => {
                        const nextPreferred = { ...pool.device_preferred };
                        for (const [k, v] of Object.entries(nextPreferred)) {
                          if (v === entry.id || v === entry.url) delete nextPreferred[k];
                        }
                        onChange({
                          ...pool,
                          entries: pool.entries.filter((x) => x.id !== entry.id),
                          device_preferred: nextPreferred,
                        });
                      }}
                    >
                      <Trash2 className="size-3.5 text-destructive" />
                    </Button>
                  </div>
                </div>
                {p?.error && (
                  <p className="truncate text-xs text-destructive" title={p.error}>
                    {p.error}
                  </p>
                )}
              </div>
            );
          })
        )}
      </div>

      {/* 按设备指定优先中继 */}
      {knownDevices.length > 0 && (pool.entries.some((e) => e.enabled) || (pool.include_official && officialRelays.length > 0)) && (
        <div className="mt-3 rounded-lg border border-border bg-muted/20 px-3 py-2.5">
          <div className="mb-2 flex items-center gap-2 text-xs font-medium text-foreground">
            <Wifi className="size-3.5 text-muted-foreground" />
            <span>{t("按设备指定优先中继（直连依然最优先，无直连时先用对应节点）")}</span>
          </div>
          <div className="flex flex-col gap-2">
            {knownDevices.map((dev) => {
              const selected = pool.device_preferred[dev.endpoint_id] ?? "__auto__";
              return (
                <div key={dev.endpoint_id} className="flex flex-wrap items-center gap-2">
                  <span className="min-w-28 flex-1 truncate text-xs">{dev.name}</span>
                  <Select
                    aria-label={t("为 {{name}} 选择优先中继", { name: dev.name })}
                    selectedKey={selected}
                    isDisabled={disabled}
                    onSelectionChange={(key) => {
                      const val = String(key ?? "__auto__");
                      const nextPref = { ...pool.device_preferred };
                      if (val === "__auto__") delete nextPref[dev.endpoint_id];
                      else nextPref[dev.endpoint_id] = val;
                      onChange({ ...pool, device_preferred: nextPref });
                    }}
                  >
                    <Select.Trigger className="w-60 text-xs">
                      <Select.Value />
                      <Select.Indicator />
                    </Select.Trigger>
                    <Select.Popover>
                      <ListBox>
                        <ListBox.Item id="__auto__">{t("自动择优（自建优先）")}</ListBox.Item>
                        {pool.entries
                          .filter((e) => e.enabled)
                          .map((e) => (
                            <ListBox.Item key={e.id} id={e.id}>
                              {`${e.name} (${e.url})`}
                            </ListBox.Item>
                          ))}
                      </ListBox>
                    </Select.Popover>
                  </Select>
                </div>
              );
            })}
          </div>
        </div>
      )}

      {/* 连接过的设备共享来的中继：自动收下，不进上面的列表；可以拿掉 */}
      {!isMobile && sharedRelays.length > 0 && (
        <div className="mt-3 flex flex-col gap-2">
          <div className="flex items-center gap-2">
            <Share2 className="size-3.5 text-muted-foreground" aria-hidden="true" />
            <span className="text-sm font-medium">{t("连过的设备共享来的中继")}</span>
          </div>
          <p className="text-xs text-muted-foreground">
            {t("连过的设备会自动把它们的自建中继共享给本机，本机的也会共享给它们；换了中继不用重新配对，连不上直连时照样能经对方的中继找到它。")}
          </p>
          {sharedRelays.map((s) => (
            <div key={s.entry.url} className="flex items-center gap-2 rounded-lg border border-border bg-card/60 px-3 py-2">
              <div className="min-w-0 flex-1">
                <div className="truncate text-sm">{s.entry.name}</div>
                <div className="truncate text-xs text-muted-foreground">
                  {t("来自 {{name}}", { name: s.from_name || s.from.slice(0, 8) })} · {s.entry.url}
                </div>
              </div>
              {s.entry.allow_screen && <Badge variant="outline"><Monitor className="mr-1 size-3" />{t("允许画面")}</Badge>}
              <Button type="button" size="icon-sm" variant="ghost" disabled={disabled}
                title={t("不用这个中继")} aria-label={t("不用这个中继")}
                onClick={() => void api.relaySharedRemove(s.entry.url).then(loadShared).catch((e) => toast.error(String(e)))}>
                <Trash2 className="size-3.5 text-destructive" />
              </Button>
            </div>
          ))}
        </div>
      )}

      {/* 官方公共中继保底抽屉 */}
      <div className="mt-3 rounded-lg border border-border">
        <div className="flex items-center gap-2 px-3 py-2">
          <button
            type="button"
            className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-xs font-medium"
            onClick={() => setOfficialOpen((o) => !o)}
          >
            {officialOpen ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
            <span>{t("官方公共中继保底（{{count}} 个内置节点）", { count: officialRelays.length })}</span>
          </button>
          <Checkbox
            isSelected={pool.include_official}
            isDisabled={disabled}
            onChange={(checked) => onChange({ ...pool, include_official: checked })}
          >
            <Checkbox.Content className="gap-2 text-xs">
              <Checkbox.Control>
                <Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator>
              </Checkbox.Control>
              {t("启用保底")}
            </Checkbox.Content>
          </Checkbox>
        </div>
        {officialOpen && (
          <div className="flex flex-col gap-2 border-t border-border px-3 py-2.5 text-xs">
            <Alert>
              <AlertDescription className="text-xs">
                {t("官方公共中继仅作终端与打洞保底，为保护公共带宽不支持远程画面串流。自建节点正常时不会把流量落到这里。")}
              </AlertDescription>
            </Alert>
            {officialRelays.map((url) => {
              const p = probeFor(url);
              return (
                <div key={url} className="flex flex-wrap items-center justify-between gap-2 py-0.5">
                  <span className="truncate font-mono text-muted-foreground">{url}</span>
                  {renderProbeStatus(p, false)}
                </div>
              );
            })}
          </div>
        )}
      </div>

      {/* 导入口令 / 二维码弹窗 */}
      <Dialog open={importOpen} onOpenChange={setImportOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("导入中继分享口令或二维码")}</DialogTitle>
            <DialogDescription>
              {t("支持直接粘贴聊天记录里的 p2pcli://relay?... 口令；桌面端也可以直接 Ctrl/⌘+V 粘贴二维码截图或从文件选取图片。")}
            </DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-3">
            <textarea
              className="min-h-24 w-full rounded-md border border-border bg-secondary/40 p-2.5 font-mono text-xs outline-none focus:ring-2 focus:ring-ring"
              value={importText}
              onChange={(e) => setImportText(e.target.value)}
              onPaste={(e) => void onPasteImportModal(e)}
              placeholder="p2pcli://relay?url=https://1.2.3.4:8443&token=...&fp=...&screen=1"
              spellCheck={false}
            />
            {!isMobile && (
              <div className="flex items-center gap-2">
                <Button type="button" size="sm" variant="outline" disabled={importingQr} onClick={() => void pickQrImage()}>
                  {importingQr ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <QrCode data-icon="inline-start" />}
                  {t("从图片识别二维码")}
                </Button>
              </div>
            )}
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setImportOpen(false)}>{t("取消")}</Button>
            <Button type="button" disabled={!importText.trim() || importingQr} onClick={() => void applyImportedText(importText, true)}>
              {t("导入并立即生效")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 手动添加 / 编辑节点弹窗 */}
      <Dialog open={editOpen} onOpenChange={setEditOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{draft.editingId ? t("编辑中继节点") : t("添加中继节点")}</DialogTitle>
            <DialogDescription>
              {t("填写自建中继的 HTTPS 地址、认证 Token；使用自签 IP 证书时填入 64 位 SHA-256 指纹即可，无需关闭 TLS 验签。")}
            </DialogDescription>
          </DialogHeader>
          <FieldGroup className="gap-3">
            <Field>
              <FieldLabel>{t("中继地址或分享口令")}</FieldLabel>
              <Input
                variant="secondary"
                value={draft.url}
                onChange={(e) => setDraft((d) => ({ ...d, url: e.target.value }))}
                placeholder="https://1.2.3.4:8443"
                spellCheck={false}
              />
            </Field>
            <Field>
              <FieldLabel>{t("节点名称（可选）")}</FieldLabel>
              <Input
                variant="secondary"
                value={draft.name}
                onChange={(e) => setDraft((d) => ({ ...d, name: e.target.value }))}
                placeholder={t("香港自建中继")}
              />
            </Field>
            <Field>
              <FieldLabel>{t("访问 Token（可选）")}</FieldLabel>
              <Input
                variant="secondary"
                value={draft.token}
                onChange={(e) => setDraft((d) => ({ ...d, token: e.target.value }))}
                placeholder="rly_..."
                spellCheck={false}
              />
            </Field>
            <Field>
              <FieldLabel>{t("自签证书 SHA-256 指纹（可选）")}</FieldLabel>
              <Input
                variant="secondary"
                value={draft.tlsFingerprint}
                onChange={(e) => setDraft((d) => ({ ...d, tlsFingerprint: e.target.value }))}
                placeholder={t("64 位十六进制指纹（带 ?fp= 时自动填）")}
                spellCheck={false}
              />
            </Field>
            <div className="grid grid-cols-2 gap-3">
              <Field>
                <FieldLabel>{t("QUIC 端口（可选）")}</FieldLabel>
                <Input
                  variant="secondary"
                  value={draft.quicPort}
                  onChange={(e) => setDraft((d) => ({ ...d, quicPort: e.target.value }))}
                  placeholder="7842"
                />
              </Field>
              <Field>
                <FieldLabel>{t("画面码率上限 Mbps")}</FieldLabel>
                <Input
                  variant="secondary"
                  value={draft.maxScreenMbps}
                  onChange={(e) => setDraft((d) => ({ ...d, maxScreenMbps: e.target.value }))}
                  placeholder={t("留空默认 12")}
                  disabled={!draft.allowScreen}
                />
              </Field>
            </div>
            <Checkbox
              isSelected={draft.allowScreen}
              onChange={(checked) => setDraft((d) => ({ ...d, allowScreen: checked }))}
            >
              <Checkbox.Content className="gap-2 text-sm">
                <Checkbox.Control>
                  <Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator>
                </Checkbox.Control>
                {t("允许通过此中继传输远程控制画面（解封非官服远控）")}
              </Checkbox.Content>
            </Checkbox>
          </FieldGroup>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setEditOpen(false)}>{t("取消")}</Button>
            <Button type="button" onClick={saveDraft}>{t("确定")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 分享口令与二维码弹窗 */}
      <Dialog open={!!shareTarget} onOpenChange={(open) => !open && setShareTarget(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("分享中继节点：{{name}}", { name: shareTarget?.name ?? "" })}</DialogTitle>
            <DialogDescription>
              {t("朋友拿到这条口令（或扫码／在桌面端任意界面直接粘贴），即可导入并共同走你的自建中继；注意口令内包含访问 Token。")}
            </DialogDescription>
          </DialogHeader>
          {shareQrSvg && (
            <div className="flex justify-center">
              <div
                className="phone-pair-qr rounded-lg bg-white p-2"
                role="img"
                aria-label={t("中继分享二维码")}
                dangerouslySetInnerHTML={{ __html: shareQrSvg }}
              />
            </div>
          )}
          <div className="rounded-md bg-muted-surface p-2.5 font-mono text-xs break-all select-all">
            {shareLink}
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setShareTarget(null)}>{t("关闭")}</Button>
            <Button type="button" disabled={!shareLink} onClick={() => copyText(shareLink, t("已复制中继分享口令"))}>
              <Copy data-icon="inline-start" />
              {t("复制分享口令")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 一键部署自建中继向导 */}
      <RelayDeployDialog open={deployOpen} onOpenChange={setDeployOpen}
        onDeployed={addDeployedRelay} onShare={(entry) => void openShare(entry)} />
    </Field>
  );
}
