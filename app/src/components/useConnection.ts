import { useRef, useState } from "react";
import { api, type ConnectFail, type NearbyDevice, type PathInfo, type RemoteInfo } from "../api";
import { toast } from "@/components/ui/toast";
import { t, tr } from "@/i18n";
import { isConnectTicket } from "@/lib/connectTicket";
import { extractShareLink, markShareLinkHandled } from "@/lib/sessionShare";
import type { PairInfo } from "@/lib/pairLink";

interface Options {
  onConnected: (connId: number, info: RemoteInfo, code: string | null, path: PathInfo) => void;
  /** 连接面板该开还是关；连不上时 fail 是原因（手机按它决定弹密码面板还是只提示）。
   *  关着又带 fail 是分享的会话打不开：没有密码可填，已经提示过了 */
  onOpenChange: (open: boolean, fail?: ConnectFail) => void;
}

export function useConnection({ onConnected, onOpenChange }: Options) {
  const [target, setTarget] = useState("");
  const [password, setPassword] = useState("");
  /** 互相信任：连上以后同时允许对方控制本机；每次连接都要重新勾，不会一直开着 */
  const [mutual, setMutual] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** 正在连的局域网设备：按公钥连，要密码时面板里只填密码 */
  const [lanTarget, setLanTarget] = useState<NearbyDevice | null>(null);
  const pwRef = useRef<HTMLInputElement>(null);
  const connecting = useRef(false);

  const doConnect = async (target: string, pw: string, lan: NearbyDevice | null = null) => {
    // 别人分享的会话：不用密码，也不谈互相信任
    const share = extractShareLink(target);
    if (share && connecting.current) toast.notice(t("设备正在连接，请稍后重试"));
    if (connecting.current || !target.trim()) return;
    connecting.current = true;
    setBusy(true);
    setError(null);
    setLanTarget(lan);
    try {
      if (share) toast.notice(t("正在打开分享的会话…"));
      const c = await api.connect(share ?? target.trim(), share ? null : pw || null, !share && mutual);
      if (share) markShareLinkHandled(share);
      onConnected(c.conn_id, c.info, c.code, c.path);
      if (!share && mutual && !c.mutual) toast.error(t("已连上，但没能记下互相信任，对方还不能直接控制本机"));
      if (c.mutual) toast.success(t("已和 {{name}} 互相信任，它以后可以直接连本机", { name: c.info.name }));
      setPassword("");
      setMutual(false);
      setLanTarget(null);
      onOpenChange(false);
    } catch (e) {
      const f = e as ConnectFail;
      // 链接失效、对方取消了分享，或者分享的会话连不上：弹密码框没用，提示一下就行
      if (share || f.reject === "share_invalid") {
        if (share && f.reject === "share_invalid") markShareLinkHandled(share);
        toast.error(f.reject === "share_invalid" ? t("分享已失效：链接过期、已经被用过，或者对方取消了分享") : tr(f.message ?? String(e)));
        setLanTarget(null);
        onOpenChange(false, f);
        return;
      }
      setError(f.message ?? String(e));
      onOpenChange(true, f);
      if (f.reject === "need_password" || f.reject === "bad_password") {
        if (!lan && !isConnectTicket(target)) setTarget(target.replace(/\D/g, ""));
        window.setTimeout(() => pwRef.current?.focus(), 0);
      }
    } finally {
      connecting.current = false;
      setBusy(false);
    }
  };

  if (window.__ptTest) window.__ptTest.connect = doConnect;

  /** 局域网设备按公钥连；受信设备直接连上，否则面板弹出来要密码 */
  const connectLan = (d: NearbyDevice) => doConnect(d.endpoint_id, "", d);

  /** 手机扫到桌面端的二维码：设备码和密码都在里面，填好直接连（扫码页在 mobile/ScanScreen） */
  const connectPair = (pair: PairInfo) => {
    setLanTarget(null);
    setTarget(pair.code ?? "");
    setPassword(pair.password);
    return doConnect(pair.code ?? pair.id, pair.password);
  };

  return { target, setTarget, password, setPassword, mutual, setMutual, busy, error, setError, pwRef, doConnect, lanTarget, setLanTarget, connectLan, connectPair };
}
