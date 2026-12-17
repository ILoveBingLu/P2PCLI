import { isP2PError } from "@p2pcli/plugin-sdk";
import { DecryptError, FormatError } from "./sync/crypto.ts";
import { GithubError } from "./sync/github.ts";
import { FolderMissingError } from "./sync/store.ts";
import { WrongPassphraseError } from "./controller.ts";

/** 出错时正在做哪一步，拒绝（denied）的说法按它来 */
export type Step = "connect" | "upload" | "import" | "read" | "delete";

const DENIED: Record<Step, string> = {
  connect: "你在弹窗里拒绝了访问同步盘文件夹，没法连上。需要的话再点一次，选“同意”。",
  upload: "你在弹窗里拒绝了写入，这次没有上传。需要的话再点一次，选“同意”。",
  import: "你在确认弹窗里拒绝了导入，本机没有任何改动。需要的话再点一次“从其他设备同步”。",
  read: "你在弹窗里拒绝了读取，没法列出远端的备份。",
  delete: "你在弹窗里拒绝了写入，远端的备份没有删掉。",
};

/** 把出错换成给用户看的一句话。按错误类型和 code 分情况，不靠 message 判断 */
export function errorText(e: unknown, step: Step): string {
  if (isP2PError(e)) {
    switch (e.code) {
      case "denied":
        return DENIED[step];
      case "unreachable":
        return "连不上本机的 P2PCLI 服务，稍后再试。";
      case "not_declared":
        return `插件清单里少声明了权限，这是插件的问题，请反馈：${e.message}`;
      case "quota_exceeded":
        return "插件存的数据超过上限了。";
      default:
        return e.message;
    }
  }
  if (e instanceof WrongPassphraseError || e instanceof GithubError || e instanceof FolderMissingError || e instanceof FormatError) {
    return e.message;
  }
  if (e instanceof DecryptError) return "解不开：口令不对，或者文件被改动过。";
  return e instanceof Error ? e.message : String(e);
}
