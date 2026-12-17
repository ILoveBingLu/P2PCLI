// 界面和同步逻辑之间的一层：读写插件设置、按设置建存储后端、解锁、各个同步动作。
// 这里接 SDK（devices、fs、storage、backup），纯逻辑都在 src/sync/。

import { backup as sdkBackup, devices, fs, storage, type BackupSnapshot as SdkSnapshot, type Device } from "@p2pcli/plugin-sdk";
import { DecryptError } from "./sync/crypto.ts";
import { createGithubClient, parseRepo } from "./sync/github.ts";
import type { ImportPlan, RemoteDevice } from "./sync/service.ts";
import { planImport, readRemote, unlock, uploadSnapshot } from "./sync/service.ts";
import type { BackupSnapshot, ImportSummary } from "./sync/snapshot.ts";
import type { SyncStore } from "./sync/store.ts";
import { createFolderStore, createGithubStore } from "./sync/store.ts";
import type { SealedSecret } from "./sync/vault.ts";
import { openSecret, sealSecret, tombstoneText } from "./sync/vault.ts";

/**
 * src/sync/ 把快照当“不透明”的数据处理（只认 format、version、source、exported_at，列表按 id、表按设备 id），
 * 不依赖开发包里每个字段的类型；在这里和开发包的 backup 接口对接。
 */
const backup = {
  export: async () => (await sdkBackup.export()) as unknown as BackupSnapshot,
  import: (snapshot: BackupSnapshot): Promise<ImportSummary> => sdkBackup.import(snapshot as unknown as SdkSnapshot),
};

// ── 插件 storage 里存的东西 ───────────────────────────────

/** 存储位置的设置，不含机密，明文存 */
export type Settings =
  | { backend: "folder"; folder: string }
  | { backend: "github"; repo: string; branch?: string };

/** 上次做了什么，给界面显示 */
export interface Status {
  lastUpload?: number;
  lastImport?: number;
  lastSummary?: ImportSummary;
}

const KEY_SETTINGS = "settings";
/** GitHub 令牌：用口令加密后才存（不在 storage 里放明文令牌） */
const KEY_TOKEN = "githubToken";
const KEY_STATUS = "status";

export interface Saved {
  settings: Settings | null;
  hasToken: boolean;
  status: Status;
}

export async function loadSaved(): Promise<Saved> {
  const [settings, token, status] = await Promise.all([
    storage.get<Settings>(KEY_SETTINGS),
    storage.get<SealedSecret>(KEY_TOKEN),
    storage.get<Status>(KEY_STATUS),
  ]);
  return { settings: validSettings(settings), hasToken: token !== null, status: status ?? {} };
}

function validSettings(s: Settings | null): Settings | null {
  if (!s || typeof s !== "object") return null;
  if (s.backend === "folder" && typeof s.folder === "string" && s.folder.trim()) return s;
  if (s.backend === "github" && typeof s.repo === "string" && parseRepo(s.repo)) return s;
  return null;
}

export async function saveStatus(patch: Partial<Status>): Promise<Status> {
  const current = (await storage.get<Status>(KEY_STATUS)) ?? {};
  const next = { ...current, ...patch };
  await storage.set(KEY_STATUS, next);
  return next;
}

/** 清掉本机的全部设置（不动远端） */
export async function forgetSettings(): Promise<void> {
  await Promise.all([storage.delete(KEY_SETTINGS), storage.delete(KEY_TOKEN), storage.delete(KEY_STATUS)]);
}

export function describeSettings(s: Settings): string {
  return s.backend === "folder" ? `同步盘文件夹：${s.folder}` : `GitHub：${s.repo}${s.branch ? `（${s.branch} 分支）` : ""}`;
}

// ── 连接和解锁 ──────────────────────────────────────────

/** 口令不对（解不开本机存的令牌，或解不开远端的校验块） */
export class WrongPassphraseError extends Error {
  constructor() {
    super("口令不对。所有电脑要用同一个同步口令；忘了的话没法找回，只能换一个新的存储位置重新开始");
    this.name = "WrongPassphraseError";
  }
}

export interface Session {
  store: SyncStore;
  key: CryptoKey;
  /** 本机 */
  self: Device;
  settings: Settings;
  /** 连接时发现的、要提醒用户的事（比如仓库是公开的） */
  warning: string | null;
}

export async function localDevice(): Promise<Device> {
  const list = await devices.list();
  const me = list.find((d) => d.local);
  if (!me) throw new Error("设备列表里没有本机，请重启 P2PCLI 再试");
  return me;
}

function buildStore(settings: Settings, self: Device, token: string | null): SyncStore {
  if (settings.backend === "folder") {
    return createFolderStore(settings.folder.trim(), {
      list: (path) => fs.list(self.id, path),
      read: async (path) => (await fs.read(self.id, path)).text,
      write: async (path, text) => {
        await fs.write(self.id, path, text);
      },
    });
  }
  const target = parseRepo(settings.repo);
  if (!target) throw new Error(`仓库写法不对：${settings.repo}（写成 用户名/仓库名）`);
  if (!token) throw new Error("还没有填 GitHub 令牌");
  return createGithubStore(createGithubClient({ ...target, branch: settings.branch || undefined }, token));
}

export type ConnectResult = { state: "unlocked"; session: Session } | { state: "empty" };

/**
 * 按设置连上存储位置并用口令解锁。
 * newToken：设置页刚填的 GitHub 令牌；不给就用本机存的（用口令解开）。
 * create：远端还没有数据时是否用这个口令新建。
 * 成功以后才把设置和加密过的令牌存下来，口令输错不会把错的东西存进去。
 */
export async function connect(settings: Settings, passphrase: string, opts: { newToken?: string; create: boolean }): Promise<ConnectResult> {
  const self = await localDevice();
  let token: string | null = null;
  if (settings.backend === "github") {
    token = opts.newToken?.trim() || null;
    if (!token) {
      const sealed = await storage.get<SealedSecret>(KEY_TOKEN);
      if (!sealed) throw new Error("本机没有存 GitHub 令牌，请在设置里填写");
      try {
        token = await openSecret(passphrase, sealed);
      } catch (e) {
        if (e instanceof DecryptError) throw new WrongPassphraseError();
        throw e;
      }
    }
  }
  const store = buildStore(settings, self, token);
  const warning = await store.check();
  let result;
  try {
    result = await unlock(store, passphrase, opts.create);
  } catch (e) {
    if (e instanceof DecryptError) throw new WrongPassphraseError();
    throw e;
  }
  if (result.state === "empty") return result;

  await storage.set(KEY_SETTINGS, settings);
  if (settings.backend === "github" && opts.newToken?.trim()) {
    await storage.set(KEY_TOKEN, await sealSecret(passphrase, opts.newToken.trim()));
  } else if (settings.backend === "folder") {
    await storage.delete(KEY_TOKEN);
  }
  return { state: "unlocked", session: { store, key: result.key, self, settings, warning } };
}

// ── 同步动作 ────────────────────────────────────────────

/** 导出本机快照，加密后写到远端自己的那份文件 */
export async function uploadSelf(session: Session): Promise<BackupSnapshot> {
  const snapshot = await backup.export();
  await uploadSnapshot(session.store, session.key, snapshot);
  return snapshot;
}

export async function loadRemote(session: Session): Promise<{ devices: RemoteDevice[]; truncated: boolean }> {
  return readRemote(session.store, session.key);
}

export interface Prepared {
  plan: ImportPlan;
  remote: RemoteDevice[];
  truncated: boolean;
}

/** 读其他设备的快照并合成一份；local 不给就现导出一份本机的，用来算“哪些是新的” */
export async function prepareImport(session: Session, local?: BackupSnapshot): Promise<Prepared> {
  const [mine, remote] = await Promise.all([local ?? backup.export(), readRemote(session.store, session.key)]);
  return { plan: planImport(remote.devices, mine.source.id || session.self.id, mine), remote: remote.devices, truncated: remote.truncated };
}

/** 导入合并好的快照（主程序会弹窗让用户确认） */
export async function applyImport(plan: ImportPlan): Promise<ImportSummary | null> {
  if (!plan.merged) return null;
  return backup.import(plan.merged);
}

export async function removeSelf(session: Session): Promise<{ result: "deleted" | "blanked"; path: string }> {
  return session.store.removeDevice(session.self.id, tombstoneText());
}
