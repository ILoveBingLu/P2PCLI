// 只在 npm run dev 时用：模拟主程序。
// 假同步盘文件夹是 “~/Dropbox/P2PCLI 同步”，里面已经有另一台设备用口令 12345678 上传的备份；
// 别的路径都当作文件夹不存在。GitHub 后端在开发模式下会真的去连 api.github.com。

import { P2PError, type BackupSnapshot as SdkSnapshot } from "@p2pcli/plugin-sdk";
import { createMockHost, type MockHandlers } from "@p2pcli/plugin-sdk/mock";
import manifest from "../plugin.json";
import { folderDeviceName, folderFile, folderMetaName, trimFolder } from "./sync/layout.ts";
import type { BackupSnapshot, ImportSummary } from "./sync/snapshot.ts";
import { createMeta, sealSnapshot, serializeMeta } from "./sync/vault.ts";

export const DEV_FOLDER = "~/Dropbox/P2PCLI 同步";
export const DEV_PASSPHRASE = "12345678";

const LOCAL = { id: "a".repeat(64), name: "这台 Mac", platform: "macos" };
const OFFICE = { id: "b".repeat(64), name: "办公室 Windows", platform: "windows" };
const NAS = { id: "c".repeat(64), name: "家里的 NAS", platform: "linux" };

function fakeSnapshot(source: typeof LOCAL, exportedAt: number, extra: Partial<BackupSnapshot> = {}): BackupSnapshot {
  return {
    format: "p2pcli-backup",
    version: 1,
    source,
    exported_at: exportedAt,
    recent: [{ id: NAS.id, code: "123456789", name: NAS.name, platform: NAS.platform, last_used: exportedAt }],
    remarks: { [NAS.id]: { device: "书房那台", sessions: {} } },
    trusted: [],
    paired: [],
    relays: { include_official: true, entries: [], device_preferred: {} },
    ...extra,
  };
}

export async function installDevHost(): Promise<void> {
  const files = new Map<string, string>();
  const folders = new Set([trimFolder(DEV_FOLDER)]);

  // 预先放一台“办公室 Windows”上传的备份
  const { meta, key } = await createMeta(DEV_PASSPHRASE);
  files.set(folderFile(DEV_FOLDER, folderMetaName()), serializeMeta(meta));
  const office = fakeSnapshot(OFFICE, Date.now() - 3600_000, {
    recent: [{ id: LOCAL.id, code: "111222333", name: LOCAL.name, platform: "macos", last_used: 1 }, { id: "d".repeat(64), code: "987654321", name: "出差笔记本", platform: "windows", last_used: 2 }],
    trusted: [{ id: "d".repeat(64), name: "出差笔记本", platform: "windows", added_at: 1 }],
    relays: { include_official: true, entries: [{ id: "relay-1", name: "自建中继", url: "https://relay.example.com", enabled: true, allow_screen: true }], device_preferred: {} },
  });
  files.set(folderFile(DEV_FOLDER, folderDeviceName(OFFICE.id)), await sealSnapshot(key, office));

  const missing = (path: string) => new P2PError("failed", `没有这个文件或文件夹：${path}`);
  const now = () => Date.now();

  const handlers: MockHandlers = {
    "fs.list": (c) => {
      const dir = trimFolder(c.path);
      if (!folders.has(dir)) throw missing(c.path);
      const prefix = folderFile(dir, "");
      const entries = [...files.keys()]
        .filter((p) => p.startsWith(prefix) && !p.slice(prefix.length).includes("/"))
        .map((p) => ({ name: p.slice(prefix.length), dir: false, size: files.get(p)!.length }))
        .sort((a, b) => a.name.localeCompare(b.name));
      return { path: dir, parent: null, entries, truncated: false };
    },
    "fs.read": (c) => {
      const text = files.get(c.path);
      if (text === undefined) throw missing(c.path);
      return { path: c.path, text, size: text.length, modified: now(), readonly: false };
    },
    "fs.write": (c) => {
      const dir = c.path.slice(0, c.path.lastIndexOf("/"));
      if (!folders.has(trimFolder(dir))) throw missing(dir);
      files.set(c.path, c.text);
      return { path: c.path, size: c.text.length, replaced: 0 };
    },
    // 快照在插件里按不透明数据处理，假数据用插件自己的类型写，这里转一下
    "backup.export": () => fakeSnapshot(LOCAL, now()) as unknown as SdkSnapshot,
    "backup.import": (c): ImportSummary => {
      // 模拟 P2PCLI 每次导入前的确认弹窗
      if (!window.confirm(`（模拟 P2PCLI 的确认弹窗）把来自「${c.snapshot.source.name}」等设备的数据合并进本机？`)) {
        throw new P2PError("denied", "用户拒绝了导入");
      }
      return { recent_added: c.snapshot.recent.length, remarks_added: 0, trusted_added: c.snapshot.trusted.length, paired_added: 0, relays_added: c.snapshot.relays.entries.length, skipped_self: 1 };
    },
  };

  createMockHost({
    permissions: manifest.permissions,
    context: { mount: "sidebar", plugin: { id: manifest.id, name: manifest.name, version: manifest.version } },
    devices: [
      { ...LOCAL, status: "online", local: true },
      { ...OFFICE, status: "online", code: "111222333", local: false },
      { ...NAS, status: "offline", code: "123456789", local: false },
    ],
    handlers,
  });
  console.info(`[外置加密同步 开发模式] 同步盘文件夹填 “${DEV_FOLDER}”，口令 ${DEV_PASSPHRASE}`);
}
