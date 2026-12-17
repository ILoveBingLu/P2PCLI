import { useState, type FormEvent } from "react";
import { Alert, AlertDescription, Button, Field, FieldDescription, FieldGroup, FieldLabel, Input, cn } from "@p2pcli/plugin-ui";
import type { Settings } from "../controller.ts";
import { parseRepo } from "../sync/github.ts";

export const MIN_PASSPHRASE = 8;

export interface SetupValues {
  settings: Settings;
  /** 新填的 GitHub 令牌；空表示沿用本机存的 */
  token: string;
  passphrase: string;
}

interface Props {
  initial: Settings | null;
  /** 本机已经存了（加密的）GitHub 令牌 */
  hasToken: boolean;
  busy: string | null;
  error: string | null;
  onSubmit(values: SetupValues): void;
  onCancel?: () => void;
}

/** 选存储位置、填同步口令 */
export function SetupForm({ initial, hasToken, busy, error, onSubmit, onCancel }: Props) {
  const [backend, setBackend] = useState<Settings["backend"]>(initial?.backend ?? "folder");
  const [folder, setFolder] = useState(initial?.backend === "folder" ? initial.folder : "");
  const [repo, setRepo] = useState(initial?.backend === "github" ? initial.repo : "");
  const [branch, setBranch] = useState(initial?.backend === "github" ? (initial.branch ?? "") : "");
  const [token, setToken] = useState("");
  const [passphrase, setPassphrase] = useState("");
  const [problem, setProblem] = useState<string | null>(null);

  // 仓库没换时可以不重填令牌
  const canReuseToken = hasToken && initial?.backend === "github" && initial.repo.trim() === repo.trim();

  function submit(e: FormEvent) {
    e.preventDefault();
    let settings: Settings;
    if (backend === "folder") {
      if (!folder.trim()) return setProblem("请填同步盘里的文件夹路径");
      settings = { backend: "folder", folder: folder.trim() };
    } else {
      const parsed = parseRepo(repo);
      if (!parsed) return setProblem("仓库写成 用户名/仓库名，比如 zhangsan/p2pcli-sync");
      if (!token.trim() && !canReuseToken) return setProblem("请填 GitHub 令牌");
      settings = { backend: "github", repo: `${parsed.owner}/${parsed.repo}`, ...(branch.trim() && { branch: branch.trim() }) };
    }
    if ([...passphrase].length < MIN_PASSPHRASE) return setProblem(`同步口令至少 ${MIN_PASSPHRASE} 个字符`);
    setProblem(null);
    onSubmit({ settings, token: token.trim(), passphrase });
  }

  return (
    <form onSubmit={submit} className="flex flex-col gap-4">
      <div className="grid grid-cols-2 gap-2" role="radiogroup" aria-label="存储位置">
        <BackendChoice active={backend === "folder"} title="同步盘文件夹" hint="iCloud、Dropbox、OneDrive、Syncthing" onPress={() => setBackend("folder")} />
        <BackendChoice active={backend === "github"} title="GitHub 私有仓库" hint="用令牌读写一个私有仓库" onPress={() => setBackend("github")} />
      </div>
      <p className="text-xs text-muted-foreground">
        S3、R2、WebDAV 暂不支持：插件只能访问清单里写死的域名，你自己的服务地址没法提前声明。
      </p>

      <FieldGroup className="gap-4">
        {backend === "folder" ? (
          <Field>
            <FieldLabel htmlFor="es-folder">本机上的同步盘文件夹</FieldLabel>
            <Input id="es-folder" value={folder} onChange={(e) => setFolder(e.target.value)} placeholder="~/Dropbox/P2PCLI 同步" autoComplete="off" spellCheck={false} />
            <FieldDescription>
              先在同步盘里建一个文件夹，每台电脑填它在自己电脑上的路径。比如 Mac 的 iCloud 云盘是
              “~/Library/Mobile Documents/com~apple~CloudDocs/文件夹名”，Windows 的 OneDrive 是“~\OneDrive\文件夹名”。
              插件只在里面写 p2pcli-sync-v1. 开头的文件。
            </FieldDescription>
          </Field>
        ) : (
          <>
            <Field>
              <FieldLabel htmlFor="es-repo">私有仓库</FieldLabel>
              <Input id="es-repo" value={repo} onChange={(e) => setRepo(e.target.value)} placeholder="用户名/仓库名" autoComplete="off" spellCheck={false} />
              <FieldDescription>先在 GitHub 上建一个私有仓库，空的就行。数据放在仓库的 p2pcli-sync/v1/ 下。</FieldDescription>
            </Field>
            <Field>
              <FieldLabel htmlFor="es-branch">分支（可不填）</FieldLabel>
              <Input id="es-branch" value={branch} onChange={(e) => setBranch(e.target.value)} placeholder="不填用默认分支" autoComplete="off" spellCheck={false} />
            </Field>
            <Field>
              <FieldLabel htmlFor="es-token">GitHub 令牌</FieldLabel>
              <Input
                id="es-token"
                type="password"
                value={token}
                onChange={(e) => setToken(e.target.value)}
                placeholder={canReuseToken ? "不填就沿用本机已存的令牌" : "github_pat_…"}
                autoComplete="off"
              />
              <FieldDescription>
                在 GitHub 的 Settings → Developer settings → Fine-grained tokens 新建，只选这一个仓库，权限给 Contents: Read and write。
                令牌用同步口令加密后才存在本机，不会上传。
              </FieldDescription>
            </Field>
          </>
        )}

        <Field>
          <FieldLabel htmlFor="es-pass">同步口令</FieldLabel>
          <Input id="es-pass" type="password" value={passphrase} onChange={(e) => setPassphrase(e.target.value)} autoComplete="new-password" />
          <FieldDescription>
            每台电脑填同一个。数据在本机加密后才上传，存储那边只看得到密文。口令只留在内存里，不会保存；忘了没法找回。
          </FieldDescription>
        </Field>
      </FieldGroup>

      {(problem || error) && (
        <Alert variant="destructive">
          <AlertDescription>{problem ?? error}</AlertDescription>
        </Alert>
      )}

      <div className="flex flex-wrap justify-end gap-2">
        {onCancel && (
          <Button variant="ghost" onPress={onCancel} disabled={!!busy}>
            取消
          </Button>
        )}
        <Button type="submit" disabled={!!busy}>
          {busy ?? "连接"}
        </Button>
      </div>
    </form>
  );
}

function BackendChoice({ active, title, hint, onPress }: { active: boolean; title: string; hint: string; onPress(): void }) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={active}
      onClick={onPress}
      className={cn(
        "flex flex-col items-start gap-0.5 rounded-lg border px-3 py-2 text-left text-sm transition-colors",
        active ? "border-accent bg-accent/10" : "border-border hover:bg-muted",
      )}
    >
      <span className="font-medium">{title}</span>
      <span className="text-xs text-muted-foreground">{hint}</span>
    </button>
  );
}
