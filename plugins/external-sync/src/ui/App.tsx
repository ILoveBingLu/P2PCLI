import { useCallback, useEffect, useState } from "react";
import { Card, CardContent, CardHeader, CardTitle } from "@p2pcli/plugin-ui";
import { ShieldCheck } from "lucide-react";
import type { Saved, Session, Settings, Status } from "../controller.ts";
import { connect, describeSettings, loadSaved } from "../controller.ts";
import { errorText } from "../errors.ts";
import { PassphraseForm } from "./PassphraseForm";
import { SetupForm, type SetupValues } from "./SetupForm";
import { SyncPanel } from "./SyncPanel";

/** 远端还没有数据、等用户再输一遍口令确认新建 */
interface PendingCreate {
  settings: Settings;
  token: string;
  passphrase: string;
}

type View = "loading" | "setup" | "locked" | "create" | "unlocked";

const DERIVING = "正在用口令生成密钥…";

/** 侧栏：设置存储位置 → 输口令解锁 → 同步 */
export function SidebarView() {
  const [view, setView] = useState<View>("loading");
  const [saved, setSaved] = useState<Saved | null>(null);
  const [session, setSession] = useState<Session | null>(null);
  const [pending, setPending] = useState<PendingCreate | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** 从“已解锁”或“已锁定”进的设置页，可以取消回去 */
  const [editingFrom, setEditingFrom] = useState<View | null>(null);

  const load = useCallback(async () => {
    setError(null);
    try {
      const s = await loadSaved();
      setSaved(s);
      setView(s.settings ? "locked" : "setup");
    } catch (e) {
      setError(errorText(e, "connect"));
      setView("setup");
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  async function tryConnect(settings: Settings, passphrase: string, token: string, create: boolean) {
    setBusy(DERIVING);
    setError(null);
    try {
      const r = await connect(settings, passphrase, { newToken: token || undefined, create });
      if (r.state === "empty") {
        setPending({ settings, token, passphrase });
        setView("create");
        return;
      }
      setPending(null);
      setEditingFrom(null);
      setSession(r.session);
      setSaved(await loadSaved());
      setView("unlocked");
    } catch (e) {
      setError(errorText(e, "connect"));
    } finally {
      setBusy(null);
    }
  }

  const onSetup = (v: SetupValues) => void tryConnect(v.settings, v.passphrase, v.token, false);

  const onUnlock = (passphrase: string) => {
    if (saved?.settings) void tryConnect(saved.settings, passphrase, "", false);
  };

  const onCreate = (passphrase: string) => {
    if (pending) void tryConnect(pending.settings, passphrase, pending.token, true);
  };

  function lock() {
    setSession(null);
    setPending(null);
    setError(null);
    setView(saved?.settings ? "locked" : "setup");
  }

  function openSettings() {
    // 改存储位置要重新解锁：密钥是按那个位置的参数生成的
    setEditingFrom(view);
    setSession(null);
    setError(null);
    setView("setup");
  }

  function cancelSettings() {
    setError(null);
    setView(saved?.settings ? "locked" : "setup");
    setEditingFrom(null);
  }

  const setStatus = (status: Status) => setSaved((s) => (s ? { ...s, status } : s));

  return (
    <Card className="m-3">
      <CardHeader className="flex flex-row items-center gap-2">
        <ShieldCheck className="size-4 shrink-0 text-muted-foreground" />
        <CardTitle>外置加密同步</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {view === "loading" && <p className="text-sm text-muted-foreground">加载中…</p>}

        {view === "setup" && (
          <>
            <p className="text-sm text-muted-foreground">
              把设备列表、备注和中继设置加密后放进你自己的存储，在你的几台电脑之间同步。不含设备密码和本机私钥。
            </p>
            <SetupForm
              initial={saved?.settings ?? null}
              hasToken={saved?.hasToken ?? false}
              busy={busy}
              error={error}
              onSubmit={onSetup}
              onCancel={editingFrom && saved?.settings ? cancelSettings : undefined}
            />
          </>
        )}

        {view === "locked" && saved?.settings && (
          <PassphraseForm mode="unlock" where={describeSettings(saved.settings)} busy={busy} error={error} onSubmit={onUnlock} onSettings={openSettings} />
        )}

        {view === "create" && pending && (
          <PassphraseForm
            mode="create"
            where={describeSettings(pending.settings)}
            busy={busy}
            error={error}
            expected={pending.passphrase}
            onSubmit={onCreate}
            onSettings={openSettings}
            onCancel={() => {
              setPending(null);
              setError(null);
              setView(saved?.settings ? "locked" : "setup");
            }}
          />
        )}

        {view === "unlocked" && session && saved && (
          <SyncPanel session={session} status={saved.status} onStatus={setStatus} onLock={lock} onSettings={openSettings} />
        )}

      </CardContent>
    </Card>
  );
}
