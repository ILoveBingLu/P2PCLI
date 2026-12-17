import { useCallback, useEffect, useState } from "react";
import { devices } from "@p2pcli/plugin-sdk";
import {
  Alert,
  AlertDescription,
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Badge,
  Button,
  Separator,
} from "@p2pcli/plugin-ui";
import { CloudDownload, CloudUpload, Lock, RefreshCw, Settings2, Trash2 } from "lucide-react";
import type { Session, Status } from "../controller.ts";
import { applyImport, describeSettings, loadRemote, prepareImport, removeSelf, saveStatus, uploadSelf } from "../controller.ts";
import { errorText, type Step } from "../errors.ts";
import type { ImportPlan, RemoteDevice } from "../sync/service.ts";
import { countsText, fmtExported, fmtTime, platformLabel, shortId, summaryText } from "./format";
import { PreviewDialog } from "./PreviewDialog";

interface Props {
  session: Session;
  status: Status;
  onStatus(status: Status): void;
  onLock(): void;
  onSettings(): void;
}

type Notice = { kind: "ok" | "error" | "info"; text: string };

/** 解锁以后的主界面：三个同步动作、上次同步、远端每台设备的备份 */
export function SyncPanel({ session, status, onStatus, onLock, onSettings }: Props) {
  const [remote, setRemote] = useState<RemoteDevice[] | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [names, setNames] = useState<Map<string, string>>(new Map());
  const [busy, setBusy] = useState<string | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [plan, setPlan] = useState<ImportPlan | null>(null);
  const [importing, setImporting] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);

  /** 跑一个动作：同一时间只跑一个，出错按步骤给出说法 */
  const run = useCallback(async (label: string, step: Step, fn: () => Promise<void>) => {
    setBusy(label);
    setNotice(null);
    try {
      await fn();
    } catch (e) {
      setNotice({ kind: "error", text: errorText(e, step) });
    } finally {
      setBusy(null);
    }
  }, []);

  const refresh = useCallback(
    () =>
      run("正在读取远端…", "read", async () => {
        const r = await loadRemote(session);
        setRemote(r.devices);
        setTruncated(r.truncated);
      }),
    [run, session],
  );

  useEffect(() => {
    void refresh();
    // 远端文件里没解开的设备，用本机知道的名字显示
    devices.list().then(
      (list) => setNames(new Map(list.map((d) => [d.id, d.name]))),
      () => {},
    );
  }, [refresh]);

  const upload = () =>
    run("正在上传本机…", "upload", async () => {
      await uploadSelf(session);
      onStatus(await saveStatus({ lastUpload: Date.now() }));
      const r = await loadRemote(session);
      setRemote(r.devices);
      setTruncated(r.truncated);
      setNotice({ kind: "ok", text: "已把本机的设备列表、备注和中继设置加密上传。" });
    });

  const preview = () =>
    run("正在读取其他设备…", "read", async () => {
      const p = await prepareImport(session);
      setRemote(p.remote);
      setTruncated(p.truncated);
      setPlan(p.plan);
    });

  async function doImport(p: ImportPlan) {
    setImporting(true);
    setNotice(null);
    try {
      const summary = await applyImport(p);
      setPlan(null);
      if (summary) {
        onStatus(await saveStatus({ lastImport: Date.now(), lastSummary: summary }));
        setNotice({ kind: "ok", text: `导入完成：${summaryText(summary)}。` });
      }
    } catch (e) {
      setPlan(null);
      setNotice({ kind: "error", text: errorText(e, "import") });
    } finally {
      setImporting(false);
    }
  }

  const syncAll = () =>
    run("正在同步…", "upload", async () => {
      const local = await uploadSelf(session);
      onStatus(await saveStatus({ lastUpload: Date.now() }));
      const p = await prepareImport(session, local);
      setRemote(p.remote);
      setTruncated(p.truncated);
      if (p.plan.freshTotal === 0) {
        setNotice({ kind: "ok", text: "已上传本机。其他设备上没有本机缺的内容。" });
        return;
      }
      setBusy("等你在弹窗里确认导入…");
      let summary;
      try {
        summary = await applyImport(p.plan);
      } catch (e) {
        // 上传已经成功了，只是导入没做
        setNotice({ kind: "error", text: `已上传本机。${errorText(e, "import")}` });
        return;
      }
      if (summary) {
        onStatus(await saveStatus({ lastImport: Date.now(), lastSummary: summary }));
        setNotice({ kind: "ok", text: `已上传本机；导入完成：${summaryText(summary)}。` });
      }
    });

  const remove = () => {
    setConfirmDelete(false);
    void run("正在删除…", "delete", async () => {
      const r = await removeSelf(session);
      const list = await loadRemote(session);
      setRemote(list.devices);
      setNotice(
        r.result === "deleted"
          ? { kind: "ok", text: "已删除本机在远端的备份。" }
          : { kind: "info", text: `已清空本机在远端的备份（插件不能删除文件，留下一个不含数据的占位）。要彻底删掉，请手动删除 ${r.path}` },
      );
    });
  };

  const selfId = session.self.id;
  const mine = remote?.find((d) => d.id === selfId && d.status === "ok");

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <Badge variant="success">已解锁</Badge>
          </div>
          <p className="mt-1 break-all text-xs text-muted-foreground">{describeSettings(session.settings)}</p>
        </div>
        <div className="flex shrink-0 gap-1">
          <Button variant="ghost" size="icon-sm" aria-label="修改存储位置" title="修改存储位置" onPress={onSettings} disabled={!!busy}>
            <Settings2 />
          </Button>
          <Button variant="ghost" size="icon-sm" aria-label="锁定" title="锁定（清掉内存里的密钥）" onPress={onLock} disabled={!!busy}>
            <Lock />
          </Button>
        </div>
      </div>

      {session.warning && (
        <Alert variant="warning">
          <AlertDescription>{session.warning}</AlertDescription>
        </Alert>
      )}

      <div className="flex flex-col gap-2">
        <Button onPress={() => void syncAll()} disabled={!!busy || importing}>
          <RefreshCw className={busy === "正在同步…" ? "animate-spin" : undefined} />
          一键同步
        </Button>
        <div className="grid grid-cols-2 gap-2">
          <Button variant="outline" onPress={() => void upload()} disabled={!!busy || importing}>
            <CloudUpload />
            上传本机
          </Button>
          <Button variant="outline" onPress={() => void preview()} disabled={!!busy || importing}>
            <CloudDownload />
            从其他设备同步
          </Button>
        </div>
        <p className="text-xs text-muted-foreground">
          一键同步 = 先上传本机，再把其他设备有、本机没有的内容导入。导入只加不改，每次都会弹窗问你。
        </p>
      </div>

      {busy && <p className="text-sm text-muted-foreground">{busy}</p>}
      {notice && (
        <Alert variant={notice.kind === "error" ? "destructive" : notice.kind === "ok" ? "success" : "default"}>
          <AlertDescription className="break-all">{notice.text}</AlertDescription>
        </Alert>
      )}

      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
        <dt className="text-muted-foreground">上次上传</dt>
        <dd>{fmtTime(status.lastUpload)}</dd>
        <dt className="text-muted-foreground">上次导入</dt>
        <dd>
          {fmtTime(status.lastImport)}
          {status.lastSummary && <span className="text-muted-foreground">（{summaryText(status.lastSummary)}）</span>}
        </dd>
      </dl>

      <Separator />

      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-medium">远端的备份</h3>
        <Button variant="ghost" size="icon-sm" aria-label="刷新" title="刷新" onPress={() => void refresh()} disabled={!!busy}>
          <RefreshCw className={busy === "正在读取远端…" ? "animate-spin" : undefined} />
        </Button>
      </div>
      {remote === null ? (
        <p className="text-xs text-muted-foreground">{busy ? "读取中…" : "还没读取"}</p>
      ) : remote.length === 0 ? (
        <p className="text-xs text-muted-foreground">还没有任何设备上传过。点“上传本机”开始。</p>
      ) : (
        <ul className="flex flex-col gap-2">
          {remote.map((d) => (
            <RemoteRow key={d.id} device={d} self={d.id === selfId} knownName={names.get(d.id)} />
          ))}
        </ul>
      )}
      {truncated && <p className="text-xs text-warning">文件夹里文件太多，只列出了一部分。</p>}

      {mine && (
        <Button variant="destructive" size="sm" onPress={() => setConfirmDelete(true)} disabled={!!busy}>
          <Trash2 />
          删除本机在远端的备份
        </Button>
      )}

      <PreviewDialog plan={plan} busy={importing} onImport={(p) => void doImport(p)} onClose={() => setPlan(null)} />

      <AlertDialog open={confirmDelete}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>删除本机在远端的备份？</AlertDialogTitle>
          </AlertDialogHeader>
          <AlertDialogDescription>
            只删远端那一份，本机的设备列表、备注、中继设置不受影响；其他设备已经导入过的也不会变。以后再点“上传本机”会重新传一份。
          </AlertDialogDescription>
          <AlertDialogFooter>
            <Button variant="ghost" onPress={() => setConfirmDelete(false)}>
              取消
            </Button>
            <Button variant="destructive" onPress={remove}>
              删除
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}

function RemoteRow({ device, self, knownName }: { device: RemoteDevice; self: boolean; knownName?: string }) {
  const snap = device.snapshot;
  const name = snap?.source.name || knownName || shortId(device.id);
  return (
    <li className="rounded-lg border border-border px-3 py-2 text-sm">
      <div className="flex items-center justify-between gap-2">
        <span className="truncate font-medium">{name}</span>
        <span className="flex shrink-0 gap-1">
          {self && <Badge variant="outline">本机</Badge>}
          {device.status === "deleted" && <Badge variant="secondary">已删除</Badge>}
          {device.status === "error" && <Badge variant="destructive">读不了</Badge>}
        </span>
      </div>
      {snap && (
        <>
          <div className="text-xs text-muted-foreground">
            {platformLabel(snap.source.platform)}
            {snap.source.platform ? " · " : ""}上传于 {fmtExported(snap.exported_at)}
          </div>
          {device.counts && <div className="text-xs">{countsText(device.counts)}</div>}
        </>
      )}
      {device.error && <div className="text-xs text-destructive">{device.error}</div>}
    </li>
  );
}
