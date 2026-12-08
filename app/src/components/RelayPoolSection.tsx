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
  Terminal,
  Trash2,
  Wifi,
} from "lucide-react";
import { Checkbox, ListBox, Select, Switch, Tabs } from "@heroui/react";
import { renderSVG } from "uqr";
import {
  api,
  type Overview,
  type RelayEntry,
  type RelayPoolConfig,
  type RelayProbeResult,
  type SshDeployResult,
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

const INSTALL_SH_URL = "https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/crates/server/install.sh";
type DeployMode = "auto" | "sslip" | "nip" | "domain" | "self-signed";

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
  const [deployTab, setDeployTab] = useState<string>("script");
  const [deployMode, setDeployMode] = useState<DeployMode>("auto");
  const [deployDomain, setDeployDomain] = useState("");
  const [deployEmail, setDeployEmail] = useState("");
  const [deployHttpsPort, setDeployHttpsPort] = useState("");
  const [deployQuicPort, setDeployQuicPort] = useState("7842");
  const [deployName, setDeployName] = useState("");
  const [deployMirror, setDeployMirror] = useState("");
  const [sshHost, setSshHost] = useState("");
  const [sshPort, setSshPort] = useState("22");
  const [sshUser, setSshUser] = useState("root");
  const [sshKeyPath, setSshKeyPath] = useState("");
  const [deploying, setDeploying] = useState(false);
  const [deployResult, setDeployResult] = useState<SshDeployResult | null>(null);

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

  const installScriptCommand = useMemo(() => {
    const mirror = deployMirror.trim();
    const scriptUrl = mirror ? `${mirror}${INSTALL_SH_URL}` : INSTALL_SH_URL;
    const parts = ["--with-relay", `--relay-mode ${deployMode}`];
    if (deployDomain.trim() && (deployMode === "domain" || deployMode === "auto")) {
      parts.push(`--relay-domain ${deployDomain.trim()}`);
    }
    if (deployEmail.trim()) parts.push(`--relay-acme-email ${deployEmail.trim()}`);
    if (deployHttpsPort.trim()) parts.push(`--relay-https-port ${deployHttpsPort.trim()}`);
    if (deployQuicPort.trim() && deployQuicPort.trim() !== "7842") {
      parts.push(`--relay-quic-port ${deployQuicPort.trim()}`);
    }
    if (deployName.trim()) parts.push(`--relay-name '${deployName.trim().replace(/'/g, "'\\''")}'`);
    if (mirror) parts.push(`--mirror '${mirror.replace(/'/g, "'\\''")}'`);
    return `curl -fsSL ${scriptUrl} | sudo bash -s -- ${parts.join(" ")}`;
  }, [deployDomain, deployEmail, deployHttpsPort, deployMirror, deployMode, deployName, deployQuicPort]);

  const composeSnippet = useMemo(() => {
    const useAcme = (deployMode === "domain" || deployMode === "sslip" || deployMode === "nip") && deployDomain.trim();
    const lines = [
      "services:",
      "  p2pcli-server:",
      "    image: ghcr.io/ilovebinglu/p2pcli-server:latest",
      "    # 或用仓库自带 crates/server/docker-compose.yml 本地 build",
      "    network_mode: host",
      "    restart: unless-stopped",
      "    volumes:",
      "      - ./p2pcli-data:/data",
      "    command:",
      "      - --data-dir",
      "      - /data",
      "      - --with-relay",
      `      - --relay-tls=${useAcme ? "acme" : "self-signed"}`,
    ];
    if (useAcme) {
      lines.push(`      - --relay-domain=${deployDomain.trim()}`);
      lines.push(`      - --relay-https-port=${deployHttpsPort.trim() || "443"}`);
    } else {
      lines.push(`      - --relay-https-port=${deployHttpsPort.trim() || "8443"}`);
      lines.push("      - --relay-http-port=0");
    }
    lines.push(`      - --relay-quic-port=${deployQuicPort.trim() || "7842"}`);
    return lines.join("\n");
  }, [deployDomain, deployHttpsPort, deployMode, deployQuicPort]);

  const runSshDeploy = async () => {
    if (!sshHost.trim()) {
      toast.error(t("请填写服务器 IP 或主机名"));
      return;
    }
    setDeploying(true);
    setDeployResult(null);
    try {
      const port = sshPort.trim() ? Number(sshPort.trim()) : null;
      const httpsPort = deployHttpsPort.trim() ? Number(deployHttpsPort.trim()) : null;
      const quicPort = deployQuicPort.trim() ? Number(deployQuicPort.trim()) : null;
      const res = await api.relaySshDeploy({
        host: sshHost.trim(),
        port: port && Number.isInteger(port) ? port : null,
        user: sshUser.trim() || null,
        identity_file: sshKeyPath.trim() || null,
        mode: deployMode,
        domain: deployDomain.trim() || null,
        acme_email: deployEmail.trim() || null,
        https_port: httpsPort && Number.isInteger(httpsPort) ? httpsPort : null,
        quic_port: quicPort !== null && Number.isInteger(quicPort) ? quicPort : null,
        relay_name: deployName.trim() || null,
        mirror: deployMirror.trim() || null,
      });
      setDeployResult(res);
      if (res.entry) {
        const next: RelayPoolConfig = {
          ...pool,
          entries: upsertRelayEntry(pool.entries, res.entry),
        };
        await commitPool(next, t("自建中继部署成功，已自动加入节点池并生效"));
        void probeAll(next);
      } else {
        toast.notice(t("SSH 命令已执行完毕，如输出中有分享口令请手动导入"));
      }
    } catch (e) {
      toast.error(String(e));
    } finally {
      setDeploying(false);
    }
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
      <Dialog open={deployOpen} onOpenChange={setDeployOpen}>
        <DialogContent className="max-w-2xl">
          <DialogHeader>
            <DialogTitle>{t("一键部署自建牵线 + 中继服务器")}</DialogTitle>
            <DialogDescription>
              {t("单个 p2pcli-server 进程即可同时跑牵线与加密中继，开机自动生成防蹭用 Token 与免域名证书（支持 sslip.io ACME 或纯 IP 指纹钉选）。")}
            </DialogDescription>
          </DialogHeader>

          <FieldGroup className="gap-3">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field>
                <FieldLabel>{t("证书与域名方案")}</FieldLabel>
                <Select
                  aria-label={t("证书与域名方案")}
                  selectedKey={deployMode}
                  onSelectionChange={(k) => k != null && setDeployMode(String(k) as DeployMode)}
                >
                  <Select.Trigger><Select.Value /><Select.Indicator /></Select.Trigger>
                  <Select.Popover>
                    <ListBox>
                      <ListBox.Item id="auto">{t("无域名自动择优（推荐：443 空闲用 sslip.io，否则纯 IP 8443 自签）")}</ListBox.Item>
                      <ListBox.Item id="sslip">{t("无域名 sslip.io + Let's Encrypt（需 TCP 443）")}</ListBox.Item>
                      <ListBox.Item id="self-signed">{t("纯 IP 自签证书 + SHA-256 指纹钉选（8443，不占 80/443）")}</ListBox.Item>
                      <ListBox.Item id="domain">{t("自有域名 + Let's Encrypt ACME（需 TCP 443）")}</ListBox.Item>
                    </ListBox>
                  </Select.Popover>
                </Select>
              </Field>
              <Field>
                <FieldLabel>{t("节点名称（可选）")}</FieldLabel>
                <Input variant="secondary" value={deployName} onChange={(e) => setDeployName(e.target.value)} placeholder={t("例如：日本东京 VPS")} />
              </Field>
            </div>

            {deployMode === "domain" && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <Field>
                  <FieldLabel>{t("中继域名")}</FieldLabel>
                  <Input variant="secondary" value={deployDomain} onChange={(e) => setDeployDomain(e.target.value)} placeholder="relay.example.com" spellCheck={false} />
                </Field>
                <Field>
                  <FieldLabel>{t("ACME 联系邮箱（可选）")}</FieldLabel>
                  <Input variant="secondary" value={deployEmail} onChange={(e) => setDeployEmail(e.target.value)} placeholder="you@example.com" spellCheck={false} />
                </Field>
              </div>
            )}

            <div className="grid grid-cols-3 gap-3">
              <Field>
                <FieldLabel>{t("HTTPS 端口")}</FieldLabel>
                <Input variant="secondary" value={deployHttpsPort} onChange={(e) => setDeployHttpsPort(e.target.value)} placeholder={deployMode === "self-signed" ? "8443" : t("自动")} />
              </Field>
              <Field>
                <FieldLabel>{t("QUIC 端口")}</FieldLabel>
                <Input variant="secondary" value={deployQuicPort} onChange={(e) => setDeployQuicPort(e.target.value)} placeholder="7842" />
              </Field>
              <Field>
                <FieldLabel>{t("GitHub 加速前缀")}</FieldLabel>
                <Input variant="secondary" value={deployMirror} onChange={(e) => setDeployMirror(e.target.value)} placeholder={t("国内可选 https://...")} spellCheck={false} />
              </Field>
            </div>
          </FieldGroup>

          <Tabs selectedKey={deployTab} onSelectionChange={(k) => setDeployTab(String(k))}>
            <Tabs.List aria-label={t("部署方式")}>
              <Tabs.Tab id="script"><Terminal className="mr-1.5 size-3.5" />{t("Linux 一键命令")}<Tabs.Indicator /></Tabs.Tab>
              <Tabs.Tab id="docker"><Server className="mr-1.5 size-3.5" />{t("Docker Compose")}<Tabs.Indicator /></Tabs.Tab>
              {!isMobile && <Tabs.Tab id="ssh"><Wifi className="mr-1.5 size-3.5" />{t("SSH 一键自动部署")}<Tabs.Indicator /></Tabs.Tab>}
            </Tabs.List>

            <Tabs.Panel id="script" className="pt-3">
              <pre className="overflow-x-auto rounded-md bg-muted-surface p-3 font-mono text-xs whitespace-pre-wrap break-all select-all">
                {installScriptCommand}
              </pre>
              <div className="mt-2 flex items-center justify-between gap-2 text-xs text-muted-foreground">
                <span>{t("运行完毕后将打印 RELAY_SHARE_LINK=p2pcli://relay?... 与二维码，复制或扫码即可导入。")}</span>
                <Button type="button" size="sm" variant="outline" onClick={() => copyText(installScriptCommand, t("已复制一键安装命令"))}>
                  <Copy data-icon="inline-start" />
                  {t("复制命令")}
                </Button>
              </div>
            </Tabs.Panel>

            <Tabs.Panel id="docker" className="pt-3">
              <pre className="overflow-x-auto rounded-md bg-muted-surface p-3 font-mono text-xs whitespace-pre select-all">
                {composeSnippet}
              </pre>
              <div className="mt-2 flex justify-end">
                <Button type="button" size="sm" variant="outline" onClick={() => copyText(composeSnippet, t("已复制 Docker Compose 配置"))}>
                  <Copy data-icon="inline-start" />
                  {t("复制配置")}
                </Button>
              </div>
            </Tabs.Panel>

            {!isMobile && (
              <Tabs.Panel id="ssh" className="pt-3">
                <FieldGroup className="gap-3">
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                    <Field className="sm:col-span-2">
                      <FieldLabel>{t("服务器 IP 或域名")}</FieldLabel>
                      <Input variant="secondary" value={sshHost} onChange={(e) => setSshHost(e.target.value)} placeholder="1.2.3.4" spellCheck={false} />
                    </Field>
                    <Field>
                      <FieldLabel>{t("SSH 端口")}</FieldLabel>
                      <Input variant="secondary" value={sshPort} onChange={(e) => setSshPort(e.target.value)} placeholder="22" />
                    </Field>
                  </div>
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <Field>
                      <FieldLabel>{t("SSH 用户名")}</FieldLabel>
                      <Input variant="secondary" value={sshUser} onChange={(e) => setSshUser(e.target.value)} placeholder="root" spellCheck={false} />
                    </Field>
                    <Field>
                      <FieldLabel>{t("私钥路径（可选，默认用系统 SSH 密钥）")}</FieldLabel>
                      <Input variant="secondary" value={sshKeyPath} onChange={(e) => setSshKeyPath(e.target.value)} placeholder="~/.ssh/id_ed25519" spellCheck={false} />
                    </Field>
                  </div>
                  <p className="text-xs text-muted-foreground">
                    {t("使用本机 OpenSSH 免密登录执行一键安装脚本（非 root 用户需配免密 sudo），成功后自动提取口令并导入节点池。")}
                  </p>
                  {deployResult && (
                    <pre className="max-h-40 overflow-auto rounded-md bg-muted-surface p-2.5 font-mono text-[11px] whitespace-pre-wrap">
                      {deployResult.log}
                    </pre>
                  )}
                  <div className="flex justify-end gap-2">
                    <Button type="button" disabled={deploying || !sshHost.trim()} onClick={() => void runSshDeploy()}>
                      {deploying ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Server data-icon="inline-start" />}
                      {deploying ? t("正在通过 SSH 部署…") : t("开始 SSH 部署并导入")}
                    </Button>
                  </div>
                </FieldGroup>
              </Tabs.Panel>
            )}
          </Tabs>

          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setDeployOpen(false)}>{t("关闭")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </Field>
  );
}
