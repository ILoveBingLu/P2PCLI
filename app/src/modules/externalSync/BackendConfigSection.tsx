import { useEffect, useRef, useState } from "react";
import { Check, CheckCircle2, Cloud, FolderOpen, FolderSync, GitBranch, Globe, KeyRound, ShieldAlert, Trash2, Wifi } from "lucide-react";
import { Checkbox } from "@heroui/react";
import {
  api,
  type BackendTestReport,
  type SecretStoreKind,
  type SyncBackendConfig,
  type SyncBackendKind,
  type SyncBackendSecrets,
  type SyncStatusView,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";

function secretStoreLabel(kind: SecretStoreKind): string {
  switch (kind) {
    case "macos_keychain":
      return t("macOS Keychain");
    case "windows_credential_manager":
      return t("Windows 凭据管理器");
    case "linux_secret_service":
      return t("Linux Secret Service");
    case "encrypted_cache":
      return t("本机加密缓存（secrets.enc）");
    default:
      return t("仅驻留当前运行内存");
  }
}

export function BackendConfigSection({
  status,
  busy,
  onConfigure,
  onTest,
  onClear,
}: {
  status: SyncStatusView;
  busy: boolean;
  onConfigure: (
    config: SyncBackendConfig,
    secrets: SyncBackendSecrets,
    allowEncryptedCache: boolean,
  ) => Promise<void>;
  onTest: () => Promise<BackendTestReport | null>;
  onClear: () => Promise<void>;
}) {
  const [tab, setTab] = useState<SyncBackendKind>(status.backend?.kind ?? "s3");
  const [allowCache, setAllowCache] = useState(status.allow_encrypted_cache);
  const [showClearConfirm, setShowClearConfirm] = useState(false);
  const [testReport, setTestReport] = useState<BackendTestReport | null>(null);
  const [errorText, setErrorText] = useState<string | null>(null);

  // S3 字段
  const [s3Endpoint, setS3Endpoint] = useState(
    status.backend?.kind === "s3" ? status.backend.endpoint : "",
  );
  const [s3Bucket, setS3Bucket] = useState(
    status.backend?.kind === "s3" ? status.backend.bucket : "",
  );
  const [s3Region, setS3Region] = useState(
    status.backend?.kind === "s3" ? status.backend.region : "auto",
  );
  const [s3Prefix, setS3Prefix] = useState(
    status.backend?.kind === "s3" ? status.backend.prefix : "p2pcli-vault",
  );
  const [s3PathStyle, setS3PathStyle] = useState(
    status.backend?.kind === "s3" ? status.backend.path_style : true,
  );
  const [s3AccessKey, setS3AccessKey] = useState("");
  const [s3SecretKey, setS3SecretKey] = useState("");
  const [s3SessionToken, setS3SessionToken] = useState("");

  // GitHub 字段
  const [ghRepo, setGhRepo] = useState(
    status.backend?.kind === "github" ? status.backend.repo_url : "",
  );
  const [ghBranch, setGhBranch] = useState(
    status.backend?.kind === "github" ? status.backend.branch : "main",
  );
  const [ghPrefix, setGhPrefix] = useState(
    status.backend?.kind === "github" ? status.backend.prefix : "p2pcli-vault",
  );
  const [ghPat, setGhPat] = useState("");
  const [ghDeployKey, setGhDeployKey] = useState("");

  // WebDAV 字段
  const [davUrl, setDavUrl] = useState(
    status.backend?.kind === "web_dav" ? status.backend.base_url : "",
  );
  const [davPrefix, setDavPrefix] = useState(
    status.backend?.kind === "web_dav" ? status.backend.prefix : "p2pcli-vault",
  );
  const [davAllowLanHttp, setDavAllowLanHttp] = useState(
    status.backend?.kind === "web_dav" ? status.backend.allow_insecure_lan_http : false,
  );
  const [davUser, setDavUser] = useState("");
  const [davPass, setDavPass] = useState("");
  const [davBearer, setDavBearer] = useState("");

  // 本地同步文件夹字段
  const [folderPath, setFolderPath] = useState(
    status.backend?.kind === "folder" ? status.backend.path : "",
  );

  const lastBackendSig = useRef<string | null>(null);

  useEffect(() => {
    const sig = JSON.stringify({
      backend: status.backend ?? null,
      allow_encrypted_cache: status.allow_encrypted_cache,
    });
    if (lastBackendSig.current === sig) return;
    lastBackendSig.current = sig;

    if (status.backend) {
      setTab(status.backend.kind);
      if (status.backend.kind === "s3") {
        setS3Endpoint(status.backend.endpoint);
        setS3Bucket(status.backend.bucket);
        setS3Region(status.backend.region);
        setS3Prefix(status.backend.prefix);
        setS3PathStyle(status.backend.path_style);
      } else if (status.backend.kind === "github") {
        setGhRepo(status.backend.repo_url);
        setGhBranch(status.backend.branch);
        setGhPrefix(status.backend.prefix);
      } else if (status.backend.kind === "web_dav") {
        setDavUrl(status.backend.base_url);
        setDavPrefix(status.backend.prefix);
        setDavAllowLanHttp(status.backend.allow_insecure_lan_http);
      } else if (status.backend.kind === "folder") {
        setFolderPath(status.backend.path);
      }
    }
    setAllowCache(status.allow_encrypted_cache);
  }, [status.backend, status.allow_encrypted_cache]);

  const hasExistingSecrets =
    status.backend?.kind === tab && status.backend_has_secrets;

  const handleSave = async () => {
    setErrorText(null);
    let config: SyncBackendConfig;
    let secrets: SyncBackendSecrets = { kind: "none" };
    if (tab === "s3") {
      const anyNewS3Secret =
        Boolean(s3AccessKey.trim() || s3SecretKey.trim() || s3SessionToken.trim());
      if (!s3Endpoint.trim() || !s3Bucket.trim()) {
        setErrorText(t("请填写 S3 Endpoint 与 Bucket 名称。"));
        return;
      }
      if (!anyNewS3Secret && !hasExistingSecrets) {
        setErrorText(t("S3 存储请完整填写 Endpoint、Bucket、AccessKey 与 SecretKey。"));
        return;
      }
      if (anyNewS3Secret && (!s3AccessKey.trim() || !s3SecretKey.trim())) {
        setErrorText(t("更新 S3 密钥时请同时填写 AccessKey 与 SecretKey。"));
        return;
      }
      config = {
        kind: "s3",
        endpoint: s3Endpoint.trim(),
        bucket: s3Bucket.trim(),
        region: s3Region.trim() || "auto",
        prefix: s3Prefix.trim() || "p2pcli-vault",
        path_style: s3PathStyle,
      };
      if (anyNewS3Secret) {
        secrets = {
          kind: "s3",
          access_key_id: s3AccessKey.trim(),
          secret_access_key: s3SecretKey.trim(),
          session_token: s3SessionToken.trim() || null,
        };
      }
    } else if (tab === "github") {
      const anyNewGhSecret = Boolean(ghPat.trim() || ghDeployKey.trim());
      if (!ghRepo.trim() || (!anyNewGhSecret && !hasExistingSecrets)) {
        setErrorText(t("GitHub 私有仓库请填写仓库 URL，并提供 Fine-grained PAT 或 Deploy Key 路径。"));
        return;
      }
      config = {
        kind: "github",
        repo_url: ghRepo.trim(),
        branch: ghBranch.trim() || "main",
        prefix: ghPrefix.trim() || "p2pcli-vault",
        api_base_url: "https://api.github.com",
      };
      if (anyNewGhSecret) {
        secrets = {
          kind: "github",
          pat: ghPat.trim() || null,
          deploy_key_path: ghDeployKey.trim() || null,
        };
      }
    } else if (tab === "web_dav") {
      if (!davUrl.trim()) {
        setErrorText(t("请填写 WebDAV 服务器地址。"));
        return;
      }
      config = {
        kind: "web_dav",
        base_url: davUrl.trim(),
        prefix: davPrefix.trim() || "p2pcli-vault",
        allow_insecure_lan_http: davAllowLanHttp,
      };
      const anyNewDavSecret = Boolean(davUser.trim() || davPass || davBearer.trim());
      if (anyNewDavSecret) {
        secrets = {
          kind: "web_dav",
          username: davUser.trim() || null,
          password: davPass || null,
          bearer_token: davBearer.trim() || null,
        };
      }
    } else {
      if (!folderPath.trim()) {
        setErrorText(t("请填写本机已同步的云盘文件夹路径。"));
        return;
      }
      config = {
        kind: "folder",
        path: folderPath.trim(),
      };
      secrets = { kind: "none" };
    }
    await onConfigure(config, secrets, allowCache);
    setS3AccessKey("");
    setS3SecretKey("");
    setS3SessionToken("");
    setGhPat("");
    setGhDeployKey("");
    setDavUser("");
    setDavPass("");
    setDavBearer("");
  };

  const handlePickFolder = async () => {
    try {
      const picked = await api.pickPaths(true);
      if (picked.length > 0 && picked[0]) {
        setFolderPath(picked[0]);
        setErrorText(null);
      }
    } catch (e) {
      toast.error(String(e));
    }
  };

  const handleTest = async () => {
    setErrorText(null);
    const report = await onTest();
    if (report) setTestReport(report);
  };

  const tabButton = (kind: SyncBackendKind, label: string, icon: React.ReactNode) => (
    <Button
      type="button"
      size="sm"
      variant={tab === kind ? "default" : "outline"}
      onPress={() => {
        setTab(kind);
        setErrorText(null);
      }}
    >
      {icon}
      {label}
    </Button>
  );

  return (
    <Card>
      <CardHeader>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="flex items-center gap-2 text-sm">
            <Cloud className="size-4" />
            {t("纯凭证外置存储后端（仅 Anchor 锚点需要配置）")}
          </CardTitle>
          <div className="flex flex-wrap items-center gap-2">
            <Badge variant="secondary">
              <KeyRound className="mr-1 size-3" />
              {secretStoreLabel(status.secret_store_kind)}
            </Badge>
            {status.backend && (
              <Badge variant={status.backend_has_secrets ? "success" : "warning"}>
                {status.backend_has_secrets ? t("凭证就绪") : t("待补全凭证")}
              </Badge>
            )}
          </div>
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {status.role === "peer" && (
          <Alert>
            <Wifi className="size-4" />
            <AlertTitle>{t("当前为 Peer 纯 P2P 成员模式：无需登录或填写云端账号")}</AlertTitle>
            <AlertDescription>
              {t(
                "本机将直接通过 P2PCLI 加密通道从您的 Anchor 锚点机接收 Vault 密文增量。Anchor 上的 Google 登录态、S3 金钥与 PAT 永远留在本机不出境。只有当您打算把本机设为 Anchor 或进行离线灾难恢复时才需配置下方存储。",
              )}
            </AlertDescription>
          </Alert>
        )}

        <div className="flex flex-wrap gap-2">
          {tabButton("s3", t("S3 兼容（推荐 R2 / B2 / S3 / OSS）"), <Cloud data-icon="inline-start" />)}
          {tabButton("github", t("GitHub 私有仓库（PAT / Deploy Key）"), <GitBranch data-icon="inline-start" />)}
          {tabButton("web_dav", t("WebDAV（NAS / Alist / 坚果云）"), <Globe data-icon="inline-start" />)}
          {tabButton("folder", t("本地同步盘（Google Drive / iCloud）"), <FolderSync data-icon="inline-start" />)}
        </div>

        {errorText && (
          <Alert variant="destructive">
            <AlertDescription>{errorText}</AlertDescription>
          </Alert>
        )}

        {testReport && (
          <Alert>
            <CheckCircle2 className="size-4" />
            <AlertTitle>{testReport.detail}</AlertTitle>
            <AlertDescription>
              {testReport.target} · {t("已有同步对象：{{count}}", { count: testReport.object_count })}
              {testReport.warning ? ` · ${testReport.warning}` : ""}
            </AlertDescription>
          </Alert>
        )}

        {tab === "s3" && (
          <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3.5">
            <p className="text-xs text-muted-foreground">
              {t(
                "获取方式：以 Cloudflare R2 为例，在 R2 → Manage R2 API Tokens 申请单 Bucket「Object Read & Write」子金钥（10GB 免费、无登录风控）。兼容 Backblaze B2 / AWS S3 / MinIO / 阿里云 OSS / 腾讯云 COS。",
              )}
            </p>
            <div className="grid gap-3 sm:grid-cols-2">
              <Field>
                <FieldLabel>{t("【必选】S3 Endpoint URL")}</FieldLabel>
                <Input
                  value={s3Endpoint}
                  onChange={(e) => setS3Endpoint(e.target.value)}
                  placeholder="https://<account_id>.r2.cloudflarestorage.com"
                />
              </Field>
              <Field>
                <FieldLabel>{t("【必选】Bucket 名称")}</FieldLabel>
                <Input
                  value={s3Bucket}
                  onChange={(e) => setS3Bucket(e.target.value)}
                  placeholder="p2pcli-sync"
                />
              </Field>
              <Field>
                <FieldLabel>{t("【可选】Region（R2 填 auto）")}</FieldLabel>
                <Input
                  value={s3Region}
                  onChange={(e) => setS3Region(e.target.value)}
                  placeholder="auto"
                />
              </Field>
              <Field>
                <FieldLabel>{t("【可选】对象路径前缀")}</FieldLabel>
                <Input
                  value={s3Prefix}
                  onChange={(e) => setS3Prefix(e.target.value)}
                  placeholder="p2pcli-vault"
                />
              </Field>
              <Field>
                <FieldLabel>{t("【必选】AccessKey ID（仅存本地安全凭据区）")}</FieldLabel>
                <Input
                  value={s3AccessKey}
                  onChange={(e) => setS3AccessKey(e.target.value)}
                  placeholder={
                    hasExistingSecrets
                      ? t("已保存凭据，留空则保持不变")
                      : t("输入新 AccessKey ID 以保存或更新")
                  }
                />
              </Field>
              <Field>
                <FieldLabel>{t("【必选】Secret Access Key（仅存本地安全凭据区）")}</FieldLabel>
                <Input
                  type="password"
                  value={s3SecretKey}
                  onChange={(e) => setS3SecretKey(e.target.value)}
                  placeholder={
                    hasExistingSecrets
                      ? t("已保存凭据，留空则保持不变")
                      : t("不会明文落盘，也不会上传至 Vault")
                  }
                />
              </Field>
            </div>
            <Field>
              <FieldLabel>{t("【可选】Session Token（临时 STS 凭据时填写）")}</FieldLabel>
              <Input
                type="password"
                value={s3SessionToken}
                onChange={(e) => setS3SessionToken(e.target.value)}
                placeholder={t("长期子金钥留空即可")}
              />
            </Field>
            <Checkbox isSelected={s3PathStyle} onChange={setS3PathStyle}>
              <Checkbox.Content className="gap-2 text-xs">
                <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                <span>{t("使用 Path-Style 路径寻址（R2 / MinIO / B2 推荐开启）")}</span>
              </Checkbox.Content>
            </Checkbox>
          </div>
        )}

        {tab === "github" && (
          <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3.5">
            <p className="text-xs text-muted-foreground">
              {t(
                "获取方式：GitHub Settings → Developer settings → Personal access tokens → Fine-grained tokens → Only select repositories（仅选单个私有库）→ Contents: Read and write。写入 GitHub 前已完成本地端到端加密。",
              )}
            </p>
            <div className="grid gap-3 sm:grid-cols-2">
              <Field>
                <FieldLabel>{t("【必选】私有仓库 URL 或 owner/repo")}</FieldLabel>
                <Input
                  value={ghRepo}
                  onChange={(e) => setGhRepo(e.target.value)}
                  placeholder="https://github.com/yourname/p2pcli-vault"
                />
              </Field>
              <Field>
                <FieldLabel>{t("【可选】分支名")}</FieldLabel>
                <Input
                  value={ghBranch}
                  onChange={(e) => setGhBranch(e.target.value)}
                  placeholder="main"
                />
              </Field>
            </div>
            <Field>
              <FieldLabel>{t("【可选】仓库内目录前缀")}</FieldLabel>
              <Input
                value={ghPrefix}
                onChange={(e) => setGhPrefix(e.target.value)}
                placeholder="p2pcli-vault"
              />
            </Field>
            <Field>
              <FieldLabel>{t("【必选其一】Fine-grained PAT（仅存本地凭据区）")}</FieldLabel>
              <Input
                type="password"
                value={ghPat}
                onChange={(e) => setGhPat(e.target.value)}
                placeholder={hasExistingSecrets ? t("已保存凭据，留空则保持不变") : "github_pat_..."}
              />
            </Field>
            <Field>
              <FieldLabel>{t("【必选其一】Deploy Key SSH 私钥本机路径")}</FieldLabel>
              <Input
                value={ghDeployKey}
                onChange={(e) => setGhDeployKey(e.target.value)}
                placeholder="~/.ssh/p2pcli_deploy_ed25519"
              />
            </Field>
          </div>
        )}

        {tab === "web_dav" && (
          <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3.5">
            <p className="text-xs leading-relaxed text-muted-foreground">
              {t(
                "默认强制使用 HTTPS 并配合临时文件 + MOVE/If-Match 原子锁防覆盖，兼容 Nextcloud、Alist / OpenList、群晖 / QNAP NAS、坚果云应用密码及 rclone serve webdav。注：Google Drive 原生不提供 WebDAV；若想借用 Google 账号，请切换到右侧「本地同步盘（Google Drive / iCloud）」，或通过 Alist / rclone 桥接。",
              )}
            </p>
            <div className="grid gap-3 sm:grid-cols-2">
              <Field>
                <FieldLabel>{t("【必选】WebDAV 地址")}</FieldLabel>
                <Input
                  value={davUrl}
                  onChange={(e) => setDavUrl(e.target.value)}
                  placeholder="https://nas.example.com:5006/dav"
                />
              </Field>
              <Field>
                <FieldLabel>{t("【可选】目录前缀")}</FieldLabel>
                <Input
                  value={davPrefix}
                  onChange={(e) => setDavPrefix(e.target.value)}
                  placeholder="p2pcli-vault"
                />
              </Field>
              <Field>
                <FieldLabel>{t("【可选】账号 / 用户名")}</FieldLabel>
                <Input
                  value={davUser}
                  onChange={(e) => setDavUser(e.target.value)}
                  placeholder="app-user"
                />
              </Field>
              <Field>
                <FieldLabel>{t("【可选】应用专用密码")}</FieldLabel>
                <Input
                  type="password"
                  value={davPass}
                  onChange={(e) => setDavPass(e.target.value)}
                  placeholder={
                    hasExistingSecrets
                      ? t("已保存凭据，留空则保持不变")
                      : t("建议使用应用专用密码而非主密码")
                  }
                />
              </Field>
            </div>
            <Field>
              <FieldLabel>{t("【可选】Bearer Token（若服务端采用令牌认证）")}</FieldLabel>
              <Input
                type="password"
                value={davBearer}
                onChange={(e) => setDavBearer(e.target.value)}
                placeholder={t("若已填账号密码可留空")}
              />
            </Field>
            <Checkbox isSelected={davAllowLanHttp} onChange={setDavAllowLanHttp}>
              <Checkbox.Content className="gap-2 text-xs">
                <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                <span>
                  {t("【可选・仅限内网】允许局域网私有 IP / 本机回环使用明文 HTTP")}
                </span>
              </Checkbox.Content>
            </Checkbox>
            {davAllowLanHttp && (
              <Alert variant="warning">
                <ShieldAlert className="size-4" />
                <AlertDescription>
                  {t(
                    "安全提示：明文 HTTP 仅在目标明确为 192.168.x.x / 10.x.x.x / 127.0.0.1 等内网地址时放行，公网地址仍将被严格拦截；请勿在不可信局域网传递应用密码。",
                  )}
                </AlertDescription>
              </Alert>
            )}
          </div>
        )}

        {tab === "folder" && (
          <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3.5">
            <p className="text-xs leading-relaxed text-muted-foreground">
              {t(
                "只需在主锚点机（Anchor）登录一次 Google Drive 桌面版 / iCloud Drive / OneDrive / Syncthing，点击「选择文件夹…」选中同步目录（如 Windows 的 G:\\我的云端硬盘\\p2pcli-vault 或 macOS 的 ~/Library/CloudStorage/GoogleDrive-xxx/My Drive/p2pcli-vault）；其他设备设成 Peer 即可免登云盘通过 P2P 直收加密增量。",
              )}
            </p>
            <Field>
              <FieldLabel>{t("【必选】本地已同步云盘文件夹路径")}</FieldLabel>
              <div className="flex flex-wrap gap-2">
                <Input
                  className="min-w-[220px] flex-1"
                  value={folderPath}
                  onChange={(e) => setFolderPath(e.target.value)}
                  placeholder="~/Library/CloudStorage/GoogleDrive-xxx/My Drive/p2pcli-vault"
                />
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  isDisabled={busy}
                  onPress={() => void handlePickFolder()}
                >
                  <FolderOpen data-icon="inline-start" />
                  {t("选择文件夹…")}
                </Button>
              </div>
              <FieldDescription>
                {t("每台设备独立写入 events/<endpoint_id>/<seq>.vault，彻底免除网盘冲突副本。")}
              </FieldDescription>
            </Field>
          </div>
        )}

        {tab !== "folder" && (
          <Checkbox isSelected={allowCache} onChange={setAllowCache}>
            <Checkbox.Content className="gap-2 text-xs">
              <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
              <span>
                {t("【可选】无系统 Keyring 的无头环境下允许写入本地加密缓存 secrets.enc（0600 权限）")}
              </span>
            </Checkbox.Content>
          </Checkbox>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2">
          {status.backend ? (
            <Button
              type="button"
              size="sm"
              variant="outline"
              isDisabled={busy}
              onPress={() => setShowClearConfirm(true)}
            >
              <Trash2 data-icon="inline-start" />
              {t("清除外置存储配置")}
            </Button>
          ) : (
            <span />
          )}
          <div className="flex flex-wrap gap-2">
            {status.backend && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                isDisabled={busy}
                onPress={() => void handleTest()}
              >
                {t("测试连通性")}
              </Button>
            )}
            <Button
              type="button"
              size="sm"
              isDisabled={busy}
              onPress={() => void handleSave()}
            >
              {t("保存存储配置")}
            </Button>
          </div>
        </div>

        {showClearConfirm && (
          <AlertDialog open={showClearConfirm}>
            <AlertDialogContent>
              <AlertDialogHeader>
                <AlertDialogTitle>{t("清除本机外置存储配置与凭据？")}</AlertDialogTitle>
                <AlertDialogDescription>
                  {t("将从本机配置与系统凭据区删除当前外置存储地址及 API 密钥（不会删除远端已保存的 Vault 备份）。")}
                </AlertDialogDescription>
              </AlertDialogHeader>
              <AlertDialogFooter>
                <Button type="button" variant="outline" onPress={() => setShowClearConfirm(false)}>
                  {t("取消")}
                </Button>
                <Button
                  type="button"
                  variant="destructive"
                  onPress={() => {
                    setShowClearConfirm(false);
                    void onClear();
                  }}
                >
                  {t("确认清除")}
                </Button>
              </AlertDialogFooter>
            </AlertDialogContent>
          </AlertDialog>
        )}
      </CardContent>
    </Card>
  );
}
