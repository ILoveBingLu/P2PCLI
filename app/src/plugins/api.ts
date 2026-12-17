// 插件宿主的 Tauri 指令和类型，和 docs/plugins/host.md 一一对应
import { Channel, invoke } from "@tauri-apps/api/core";
import type { MountPoint } from "@p2pcli/plugin-sdk/protocol";
import type { ModuleView } from "../api";
import { t } from "@/i18n";

export type { MountPoint };

export interface PluginInfo {
  /** 插件宿主的视图（开关、状态、权限、版本……） */
  module: ModuleView;
  mounts: MountPoint[];
  /** 界面入口的完整 URL，后端拼好了；没有界面是 null */
  entryUrl: string | null;
  iconUrl: string | null;
  /** 开发挂载的文件夹 */
  dev: boolean;
}

/** 后端发的 "plugin-gate" 事件：插件要做要确认的事 */
export interface GateRequest {
  requestId: string;
  plugin: { id: string; name: string };
  method: string;
  permission: string;
  policy: "first_use_per_device" | "every_time";
  device: { id: string; name: string } | null;
  /** 给人看的一句话：要跑什么命令、要写哪个文件 */
  detail: string;
}

export interface AuditEntry {
  /** 毫秒 */
  at: number;
  plugin: string;
  method: string;
  device: string | null;
  outcome: "allowed" | "denied" | "not_declared" | "failed" | "ok";
  error?: string;
}

export const pluginApi = {
  list: () => invoke<PluginInfo[]>("plugins_list"),
  /** 装好是停用的 */
  install: (path: string, dev: boolean) => invoke<ModuleView>("plugin_install", { path, dev }),
  uninstall: (id: string, purge: boolean) => invoke<void>("plugin_uninstall", { id, purge }),
  /** 失败时 reject 一个 CallError 对象 */
  call: (id: string, callId: string, call: unknown, onEvent: Channel<unknown>) =>
    invoke<unknown>("plugin_call", { id, callId, call, onEvent }),
  cancel: (callId: string) => invoke<void>("plugin_cancel", { callId }),
  gateAnswer: (requestId: string, allow: boolean) => invoke<void>("plugin_gate_answer", { requestId, allow }),
  /** 新的在前 */
  audit: (id: string | null, limit: number) => invoke<AuditEntry[]>("plugin_audit", { id, limit }),
};

/** 权限的中文说明，给设置页和确认框用 */
export function permissionLabel(permission: string): string {
  if (permission.startsWith("network:")) return t("访问 {{host}}", { host: permission.slice("network:".length) });
  switch (permission) {
    case "devices.read": return t("查看设备列表");
    case "storage": return t("保存自己的数据");
    case "notify": return t("发通知");
    case "fs.read": return t("读文件");
    case "transfer": return t("收发文件");
    case "remote.call": return t("调用对方设备上的插件");
    case "fs.write": return t("写文件");
    case "exec": return t("跑命令");
    case "screenshot": return t("截屏");
    case "backup.export": return t("读出设备名单和中继设置");
    case "backup.import": return t("导入设备名单和中继设置");
    default: return permission;
  }
}

/** 会弹窗确认的权限，设置页里标成黄色 */
export function permissionIsSensitive(permission: string): boolean {
  return permission === "fs.write" || permission === "exec" || permission === "screenshot" || permission === "backup.import";
}
