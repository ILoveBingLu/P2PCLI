import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Alert, Chip, Description, Input, Label, Spinner, TextField } from "@heroui/react";
import { ArrowUp, Check, Folder, GitBranch, RefreshCw, X } from "lucide-react";
import type { DirListing, InstalledAgent } from "../api";
import { collaborationErrorText } from "../lib/collaboration";
import { looksLikeHomeDir, shortWorkdir, type TaskWorkspace } from "../lib/collaborationLinks";
import { AgentIcon } from "./Agent";
import { useCollaboration, type DeviceGitInfo } from "./CollaborationContext";
import { Button } from "./ui/button";
import { t } from "@/i18n";

/** 在协作面板里直接检测并启动某台设备上已安装的 AI CLI（可选工作目录），就绪后自动接入协作 */
export function CollaborationAgentLauncher({ deviceId, disabled, onClose }: {
  deviceId: string;
  disabled?: boolean;
  onClose?: () => void;
}) {
  const collab = useCollaboration();
  const collabRef = useRef(collab);
  collabRef.current = collab;
  const [agents, setAgents] = useState<InstalledAgent[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [launching, setLaunching] = useState<string | null>(null);
  const [cwd, setCwd] = useState<string | null>(null);
  const [pickingDir, setPickingDir] = useState(false);
  const seq = useRef(0);

  const load = useCallback(async (refresh = false) => {
    const id = ++seq.current;
    setLoading(true);
    setError("");
    try {
      const list = await collabRef.current.listInstalledAgents(deviceId, refresh);
      if (id === seq.current) setAgents(list);
    } catch (e) {
      if (id === seq.current) setError(collaborationErrorText(e));
    } finally {
      if (id === seq.current) setLoading(false);
    }
  }, [deviceId]);

  useEffect(() => {
    setCwd(null);
    setPickingDir(false);
    void load(false);
    return () => { seq.current++; };
  }, [deviceId, load]);

  const start = async (agent: InstalledAgent) => {
    if (disabled || launching) return;
    setLaunching(agent.kind);
    setError("");
    try {
      await collab.launchAgent({ deviceId, agent, cwd });
    } catch (e) {
      setError(collaborationErrorText(e));
    } finally {
      setLaunching(null);
    }
  };

  return <div className="collab-launcher">
    <div className="collab-launcher-head">
      <span className="collab-launcher-title">{t("选择要启动的 AI")}</span>
      <Button variant="ghost" size="icon-xs" aria-label={t("刷新已安装的 AI")} title={t("刷新已安装的 AI")}
        disabled={loading || launching !== null} onPress={() => void load(true)}>
        <RefreshCw className={loading ? "animate-spin" : undefined} />
      </Button>
      {onClose && <Button variant="ghost" size="icon-xs" aria-label={t("收起")} title={t("收起")}
        disabled={launching !== null} onPress={onClose}>
        <X />
      </Button>}
    </div>

    <div className="collab-launcher-dir-bar">
      <Folder className="size-3.5 shrink-0" aria-hidden="true" />
      <span className="collab-launcher-dir-path" title={cwd ?? undefined}>
        {cwd ? (shortWorkdir(cwd) ?? cwd) : t("默认目录")}
      </span>
      {cwd && <Button variant="ghost" size="icon-xs" aria-label={t("恢复默认目录")} title={t("恢复默认目录")}
        disabled={launching !== null} onPress={() => setCwd(null)}><X /></Button>}
      <Button variant="ghost" size="xs" disabled={launching !== null || loading}
        onPress={() => setPickingDir((open) => !open)}>
        {pickingDir ? t("收起目录") : t("选目录")}
      </Button>
    </div>

    {pickingDir && <CompactDirBrowser deviceId={deviceId} initialPath={cwd ?? ""}
      onSelect={(path) => { setCwd(path); setPickingDir(false); }} />}

    {loading ? <div className="collab-launcher-status" role="status">
      <Spinner size="sm" /><span>{t("正在检测已安装的 AI…")}</span>
    </div> : error ? <Alert status="danger" role="alert">
      <Alert.Indicator />
      <Alert.Content><Alert.Description>{error}</Alert.Description></Alert.Content>
    </Alert> : !agents.length ? <Description>{t("未检测到已安装的 AI CLI。")}</Description> : (
      <div className="collab-launcher-pills">
        {agents.map((agent) => (
          <Button key={agent.kind} variant="secondary" size="sm" className="collab-launcher-pill"
            disabled={disabled || launching !== null} onPress={() => void start(agent)}>
            {launching === agent.kind ? <Spinner size="sm" /> : <AgentIcon kind={agent.kind} className="size-4" />}
            <span>{agent.name}</span>
          </Button>
        ))}
      </div>
    )}

    <Description>{t("点击后会在该设备新建终端、启动所选 AI，就绪后自动接入协作。")}</Description>
  </div>;
}

/** 抽屉里内嵌的简洁远程目录浏览器 */
export function CompactDirBrowser({ deviceId, initialPath, onSelect }: {
  deviceId: string;
  initialPath: string;
  onSelect: (path: string) => void;
}) {
  const collab = useCollaboration();
  const collabRef = useRef(collab);
  collabRef.current = collab;
  const [listing, setListing] = useState<DirListing | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [filter, setFilter] = useState("");
  const req = useRef(0);

  const browse = useCallback(async (path: string) => {
    const id = ++req.current;
    setLoading(true);
    setError("");
    try {
      const next = await collabRef.current.listDeviceDir(deviceId, path);
      if (id !== req.current) return;
      setListing(next);
      setFilter("");
    } catch (e) {
      if (id === req.current) setError(collaborationErrorText(e));
    } finally {
      if (id === req.current) setLoading(false);
    }
  }, [deviceId]);

  useEffect(() => {
    void browse(initialPath);
    return () => { req.current++; };
  }, [browse, initialPath]);

  const shown = useMemo(() => {
    const dirs = listing?.dirs ?? [];
    const query = filter.trim().toLowerCase();
    return query ? dirs.filter((name) => name.toLowerCase().includes(query)) : dirs;
  }, [listing, filter]);

  const join = (name: string) => {
    const base = listing!.path;
    const sep = base.includes("\\") && !base.includes("/") ? "\\" : "/";
    return base.endsWith(sep) ? base + name : base + sep + name;
  };

  return <div className="collab-dir-browser">
    <div className="collab-dir-browser-head">
      <Button variant="ghost" size="icon-xs" aria-label={t("上一级目录")} title={t("上一级目录")}
        disabled={loading || !listing?.parent} onPress={() => { if (listing?.parent) void browse(listing.parent); }}>
        <ArrowUp />
      </Button>
      <span className="collab-dir-browser-path" title={listing?.path ?? initialPath}>
        {listing?.path || initialPath || "~"}
      </span>
      <Button variant="secondary" size="xs" disabled={loading || !listing || listing.path === "\\"}
        onPress={() => { if (listing) onSelect(listing.path); }}>
        <Check className="size-3" />{t("选这里")}
      </Button>
    </div>
    {listing && listing.dirs.length > 6 && (
      <Input className="collab-dir-filter" value={filter} onChange={(e) => setFilter(e.target.value)}
        placeholder={t("筛选文件夹")} aria-label={t("筛选文件夹")} />
    )}
    {loading ? <div className="collab-launcher-status"><Spinner size="sm" /><span>{t("读取目录…")}</span></div>
      : error ? <p className="collab-error-text" role="alert">{error}</p>
      : !shown.length ? <Description>{t("没有子文件夹")}</Description>
      : <div className="collab-dir-list">
        {shown.map((name) => (
          <button key={name} type="button" className="collab-dir-item" onClick={() => void browse(join(name))}>
            <Folder className="size-3.5 shrink-0" aria-hidden="true" />
            <span>{name}</span>
          </button>
        ))}
      </div>}
  </div>;
}

/** 任务工作项目上下文：展示并可切换目标设备上的项目目录，自动探测 Git 仓库与分支 */
export function WorkspaceContextField({
  deviceId, sessionCwd, value, onChange, disabled,
}: {
  deviceId: string;
  sessionCwd?: string | null;
  value: TaskWorkspace;
  onChange: (next: TaskWorkspace) => void;
  disabled?: boolean;
}) {
  const collab = useCollaboration();
  const collabRef = useRef(collab);
  collabRef.current = collab;
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  const valueRef = useRef(value);
  valueRef.current = value;

  const [pickingDir, setPickingDir] = useState(false);
  const [editingMeta, setEditingMeta] = useState(false);
  const [probing, setProbing] = useState(false);
  const [detected, setDetected] = useState<DeviceGitInfo | null>(null);
  const manualMeta = useRef(false);
  const seq = useRef(0);

  const effectiveDir = value.workdir?.trim() || sessionCwd?.trim() || "";
  const isOverridden = !!value.workdir?.trim() && value.workdir.trim() !== (sessionCwd?.trim() ?? "");
  const isHome = looksLikeHomeDir(effectiveDir);
  const canBrowse = collab.canReachDevice(deviceId);

  useEffect(() => {
    setPickingDir(false);
    manualMeta.current = false;
  }, [deviceId, sessionCwd]);

  useEffect(() => {
    const id = ++seq.current;
    if (!effectiveDir || looksLikeHomeDir(effectiveDir) || !collabRef.current.canReachDevice(deviceId)) {
      setDetected(null);
      setProbing(false);
      return;
    }
    setProbing(true);
    void collabRef.current.inspectDeviceGit(deviceId, effectiveDir).then((info) => {
      if (id !== seq.current) return;
      setDetected(info);
      if (info && !manualMeta.current) {
        const cur = valueRef.current;
        const nextRepo = info.repo || cur.repo;
        const nextBranch = info.branch || cur.branch;
        if (nextRepo !== cur.repo || nextBranch !== cur.branch || !cur.workdir) {
          onChangeRef.current({
            ...cur,
            workdir: effectiveDir,
            repo: nextRepo,
            branch: nextBranch,
          });
        }
      }
    }).finally(() => {
      if (id === seq.current) setProbing(false);
    });
  }, [deviceId, effectiveDir]);

  const setDir = (dir: string | undefined) => {
    manualMeta.current = false;
    setPickingDir(false);
    onChange({
      ...value,
      workdir: dir,
      repo: undefined,
      branch: undefined,
    });
  };

  return <div className="collab-workspace-box">
    <div className="collab-workspace-head">
      <Label className="collab-workspace-label">{t("工作项目 / 目录")}</Label>
      <div className="collab-workspace-actions">
        <Button type="button" variant="ghost" size="xs" disabled={disabled}
          onPress={() => setEditingMeta((open) => !open)}>
          {editingMeta ? t("收起备注") : t("仓库 / 分支")}
        </Button>
        {canBrowse && <Button type="button" variant="ghost" size="xs" disabled={disabled}
          onPress={() => setPickingDir((open) => !open)}>
          {pickingDir ? t("收起目录") : t("选目录")}
        </Button>}
      </div>
    </div>

    <div className="collab-workspace-bar">
      <Folder className="size-3.5 shrink-0" aria-hidden="true" />
      <span className="collab-launcher-dir-path" title={effectiveDir || undefined}>
        {effectiveDir ? (shortWorkdir(effectiveDir) ?? effectiveDir) : t("未指定目录")}
      </span>
      {isOverridden && <Button type="button" variant="ghost" size="icon-xs"
        aria-label={t("恢复会话当前目录")} title={t("恢复会话当前目录")} disabled={disabled}
        onPress={() => setDir(sessionCwd?.trim() || undefined)}><X /></Button>}
      {probing ? <Spinner size="sm" /> : (value.repo || value.branch || detected) && (
        <Chip size="sm" variant="soft" color="accent" className="collab-git-chip">
          <GitBranch className="size-3" aria-hidden="true" />
          {[value.repo || detected?.repo, value.branch || detected?.branch].filter(Boolean).join(" · ")}
        </Chip>
      )}
    </div>

    {isHome && (
      <Description className="collab-workspace-warn">
        {t("该 AI 当前停在默认主目录，建议点「选目录」指定具体项目文件夹，避免 AI 找错项目。")}
      </Description>
    )}

    {pickingDir && canBrowse && (
      <CompactDirBrowser
        deviceId={deviceId}
        initialPath={effectiveDir}
        onSelect={(path) => setDir(path)}
      />
    )}

    {editingMeta && <div className="collab-workspace-meta">
      <TextField value={value.repo ?? ""} isDisabled={disabled} onChange={(repo) => {
        manualMeta.current = true;
        onChange({ ...value, repo });
      }}>
        <Label>{t("代码仓库 / 项目名（可选）")}</Label>
        <Input maxLength={200} placeholder={t("比如：P2PCLI 或 git 仓库地址")} />
      </TextField>
      <div className="collab-workspace-meta-row">
        <TextField value={value.branch ?? ""} isDisabled={disabled} onChange={(branch) => {
          manualMeta.current = true;
          onChange({ ...value, branch });
        }}>
          <Label>{t("分支（可选）")}</Label>
          <Input maxLength={120} placeholder="main" />
        </TextField>
        <TextField value={value.commit ?? ""} isDisabled={disabled} onChange={(commit) => {
          manualMeta.current = true;
          onChange({ ...value, commit });
        }}>
          <Label>{t("基线提交（可选）")}</Label>
          <Input maxLength={64} placeholder="HEAD" />
        </TextField>
      </div>
    </div>}
  </div>;
}
