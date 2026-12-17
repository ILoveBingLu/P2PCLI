// 同步流程：解锁、上传本机、读其他设备、合并出一份待导入的快照。
// 不碰 React，也不直接调 SDK：存储后端和 backup 接口都由调用方传进来。

import { DecryptError, FormatError } from "./crypto.ts";
import type { Counts } from "./merge.ts";
import { countNew, countSnapshot, mergeSnapshots, totalOf } from "./merge.ts";
import type { BackupSnapshot } from "./snapshot.ts";
import type { SyncStore } from "./store.ts";
import { createMeta, isTombstone, openMeta, openSnapshot, parseMeta, sealSnapshot, serializeMeta } from "./vault.ts";

export type UnlockResult =
  | { state: "unlocked"; key: CryptoKey; created: boolean }
  /** 远端还没有同步数据，要用户确认口令后才新建 */
  | { state: "empty" };

/**
 * 用口令解锁远端。远端还没有 meta.json 时：create 为 true 就用这个口令新建，否则返回 empty 让界面让用户再输一遍口令。
 * 口令不对抛 DecryptError。
 */
export async function unlock(store: SyncStore, passphrase: string, create: boolean, iterations?: number): Promise<UnlockResult> {
  const text = await store.readMeta();
  if (text !== null) return { state: "unlocked", key: await openMeta(parseMeta(text), passphrase), created: false };
  if (!create) return { state: "empty" };
  const { meta, key } = await createMeta(passphrase, iterations);
  if ((await store.createMeta(serializeMeta(meta))) === "created") return { state: "unlocked", key, created: true };
  // 别的设备刚好抢先建好了：按它的参数解锁
  const again = await store.readMeta();
  if (again === null) throw new Error("远端的 meta.json 刚建好又不见了，再试一次");
  return { state: "unlocked", key: await openMeta(parseMeta(again), passphrase), created: false };
}

/** 把本机快照加密后写成自己的那份文件 */
export async function uploadSnapshot(store: SyncStore, key: CryptoKey, snapshot: BackupSnapshot): Promise<void> {
  await store.writeDevice(snapshot.source.id, await sealSnapshot(key, snapshot));
}

export interface RemoteDevice {
  id: string;
  status: "ok" | "deleted" | "error";
  snapshot?: BackupSnapshot;
  counts?: Counts;
  error?: string;
}

/** 读远端所有设备的文件并解密。一台出错不影响别的 */
export async function readRemote(store: SyncStore, key: CryptoKey): Promise<{ devices: RemoteDevice[]; truncated: boolean }> {
  const { ids, truncated } = await store.listDevices();
  const devices = await Promise.all(
    ids.map(async (id): Promise<RemoteDevice> => {
      try {
        const text = await store.readDevice(id);
        if (text === null || isTombstone(text)) return { id, status: "deleted" };
        const snapshot = await openSnapshot(key, id, text);
        return { id, status: "ok", snapshot, counts: countSnapshot(snapshot) };
      } catch (e) {
        return { id, status: "error", error: remoteFileError(e) };
      }
    }),
  );
  return { devices, truncated };
}

function remoteFileError(e: unknown): string {
  if (e instanceof DecryptError) return "解不开：这台设备上传时用的口令和现在的不一样，或者文件被改动过";
  if (e instanceof FormatError) return e.message;
  return e instanceof Error ? e.message : String(e);
}

export interface ImportPlan {
  /** 合并好的一份快照；没有可用的其他设备时是 null */
  merged: BackupSnapshot | null;
  /** 参与合并的设备 */
  sources: { id: string; name: string; platform: string; exportedAt: number; counts: Counts; fresh: Counts }[];
  /** 合并结果里本机还没有的（估计数，以导入结果为准） */
  fresh: Counts;
  freshTotal: number;
}

/** 从远端设备里去掉本机，合并其余的，并和本机快照比出“新的有多少” */
export function planImport(remote: RemoteDevice[], selfId: string, local: BackupSnapshot | null): ImportPlan {
  const others = remote.filter((d): d is RemoteDevice & { snapshot: BackupSnapshot } => d.status === "ok" && !!d.snapshot && d.id !== selfId);
  const merged = mergeSnapshots(others.map((d) => d.snapshot));
  const fresh = merged ? countNew(merged, local) : { recent: 0, remarks: 0, trusted: 0, paired: 0, relays: 0 };
  return {
    merged,
    sources: others.map((d) => ({
      id: d.id,
      name: d.snapshot.source.name,
      platform: d.snapshot.source.platform,
      exportedAt: d.snapshot.exported_at,
      counts: countSnapshot(d.snapshot),
      fresh: countNew(d.snapshot, local),
    })),
    fresh,
    freshTotal: totalOf(fresh),
  };
}
