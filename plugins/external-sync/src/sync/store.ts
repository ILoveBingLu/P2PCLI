// 两种存储后端的统一接口：同步盘文件夹、GitHub 私有仓库。
// 这里只管“按布局读写哪个文件”，加密在 vault.ts，流程在 service.ts。

import { GithubError, type GithubClient } from "./github.ts";
import {
  FOLDER_PREFIX,
  deviceIdFromFileName,
  deviceIdFromFolderName,
  folderDeviceName,
  folderFile,
  folderMetaName,
  githubDevicePath,
  githubMetaPath,
  GITHUB_ROOT,
} from "./layout.ts";

export interface SyncStore {
  /** 给人看的位置，如 “~/iCloud/P2PCLI” 或 “me/p2pcli-sync” */
  readonly label: string;
  readonly kind: "folder" | "github";
  /** 检查位置能不能用（文件夹在不在、仓库能不能访问），不能用就抛错；能用但要提醒用户的返回一句话 */
  check(): Promise<string | null>;
  /** 没有 meta.json 返回 null */
  readMeta(): Promise<string | null>;
  /** 只在远端还没有 meta.json 时新建；已经有了（别的设备刚建好）返回 "exists"，不覆盖 */
  createMeta(text: string): Promise<"created" | "exists">;
  /** 远端有备份文件的设备 id */
  listDevices(): Promise<{ ids: string[]; truncated: boolean }>;
  /** 没有这个文件返回 null */
  readDevice(id: string): Promise<string | null>;
  writeDevice(id: string, text: string): Promise<void>;
  /**
   * 删掉这台设备的备份。deleted：文件删掉了；
   * blanked：删不掉文件（插件不能删同步盘里的文件），已改写成不含任何数据的占位，path 是那个文件
   */
  removeDevice(id: string, tombstone: string): Promise<{ result: "deleted" | "blanked"; path: string }>;
}

// ── 同步盘文件夹 ───────────────────────────────────────

/** 文件夹后端用到的几个文件操作，界面里接到 SDK 的 fs.*（本机），测试里接假的 */
export interface FolderFs {
  list(path: string): Promise<{ entries: { name: string; dir: boolean }[]; truncated: boolean }>;
  read(path: string): Promise<string>;
  write(path: string, text: string): Promise<void>;
}

/** 文件夹不存在或不是文件夹 */
export class FolderMissingError extends Error {
  constructor(folder: string, cause?: unknown) {
    const why = cause instanceof Error && cause.message ? `（${cause.message}）` : "";
    super(`找不到文件夹 ${folder}${why}。请确认路径写对了，而且同步盘已经把这个文件夹下载到本机`);
    this.name = "FolderMissingError";
  }
}

export function createFolderStore(folder: string, fs: FolderFs): SyncStore {
  const list = async () => {
    try {
      return await fs.list(folder);
    } catch (e) {
      throw wrapFolderError(folder, e);
    }
  };
  const has = async (name: string) => (await list()).entries.some((e) => !e.dir && e.name === name);
  const readIf = async (name: string) => ((await has(name)) ? fs.read(folderFile(folder, name)) : null);

  return {
    label: folder,
    kind: "folder",
    async check() {
      await list();
      return null;
    },
    readMeta: () => readIf(folderMetaName()),
    async createMeta(text) {
      if (await has(folderMetaName())) return "exists";
      await fs.write(folderFile(folder, folderMetaName()), text);
      return "created";
    },
    async listDevices() {
      const listing = await list();
      const ids = listing.entries
        .filter((e) => !e.dir && e.name.startsWith(FOLDER_PREFIX))
        .map((e) => deviceIdFromFolderName(e.name))
        .filter((id): id is string => id !== null);
      return { ids, truncated: listing.truncated };
    },
    readDevice: (id) => readIf(folderDeviceName(id)),
    writeDevice: (id, text) => fs.write(folderFile(folder, folderDeviceName(id)), text),
    async removeDevice(id, tombstone) {
      const path = folderFile(folder, folderDeviceName(id));
      await fs.write(path, tombstone);
      return { result: "blanked", path };
    },
  };
}

/** fs.list 列不出文件夹时，换成“找不到文件夹”；拒绝、离线这类错误原样抛，界面统一处理 */
function wrapFolderError(folder: string, e: unknown): unknown {
  const code = (e as { code?: unknown } | null)?.code;
  if (code === "failed" || code === "invalid_argument") return new FolderMissingError(folder, e);
  return e;
}

// ── GitHub ─────────────────────────────────────────────

export function createGithubStore(client: GithubClient): SyncStore {
  /** 改同一个文件要带上旧文件的 sha；遇到冲突（别处刚改过）重新拿一次 sha 再写 */
  async function put(path: string, text: string, message: string) {
    for (let attempt = 0; ; attempt++) {
      const current = await client.readFile(path);
      try {
        await client.writeFile(path, text, message, current?.sha);
        return;
      } catch (e) {
        if (attempt === 0 && (e as { kind?: unknown }).kind === "conflict") continue;
        throw e;
      }
    }
  }

  return {
    label: client.label,
    kind: "github",
    async check() {
      const info = await client.repoInfo();
      if (info.canPush === false) {
        throw new GithubError("forbidden", 403, `令牌没有仓库 ${client.label} 的写入权限：请给令牌勾上这个仓库的 Contents: Read and write`);
      }
      return info.private ? null : `仓库 ${client.label} 是公开的。数据虽然加密了，仍建议改成私有仓库。`;
    },
    readMeta: async () => (await client.readFile(githubMetaPath()))?.text ?? null,
    async createMeta(text) {
      try {
        // 不带 sha：文件已经存在时 GitHub 会拒绝（422），不会覆盖别人刚建的
        await client.writeFile(githubMetaPath(), text, "p2pcli-sync：新建同步参数");
        return "created";
      } catch (e) {
        if ((e as { kind?: unknown }).kind === "conflict") return "exists";
        throw e;
      }
    },
    async listDevices() {
      const items = await client.listDir(GITHUB_ROOT);
      const ids = items.map((i) => deviceIdFromFileName(i.name)).filter((id): id is string => id !== null);
      return { ids, truncated: false };
    },
    readDevice: async (id) => (await client.readFile(githubDevicePath(id)))?.text ?? null,
    writeDevice: (id, text) => put(githubDevicePath(id), text, `p2pcli-sync：更新设备 ${id.slice(0, 8)} 的备份`),
    async removeDevice(id) {
      const path = githubDevicePath(id);
      const current = await client.readFile(path);
      if (current) await client.deleteFile(path, current.sha, `p2pcli-sync：删除设备 ${id.slice(0, 8)} 的备份`);
      return { result: "deleted", path };
    },
  };
}
