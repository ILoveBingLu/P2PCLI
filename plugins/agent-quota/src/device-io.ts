// 插件碰设备的唯一入口：每个路径先过凭据黑名单（quota/safety.ts），再交给开发包。
// 别的文件不要直接 import fs / exec，统一走这里。

import { exec, fs, type DirListing, type ExecOptions, type ExecOutput, type FileText, type Saved } from "@p2pcli/plugin-sdk";
import { isDeviceLevelError } from "./errors.ts";
import { assertSafePath } from "./quota/safety.ts";

export const io = {
  read(device: string, path: string): Promise<FileText> {
    assertSafePath(path);
    return fs.read(device, path);
  },
  list(device: string, path: string): Promise<DirListing> {
    assertSafePath(path);
    return fs.list(device, path);
  },
  write(device: string, path: string, text: string): Promise<Saved> {
    assertSafePath(path);
    return fs.write(device, path, text);
  },
  edit(device: string, path: string, oldText: string, newText: string): Promise<Saved> {
    assertSafePath(path);
    return fs.edit(device, path, oldText, newText);
  },
  /** 命令都是 quota/commands.ts 拼好的固定命令；里面带路径的，调用方先自己 assertSafePath */
  exec(device: string, command: string, opts?: ExecOptions): Promise<ExecOutput> {
    return exec(device, command, opts);
  },
};

/**
 * 读一个可能不存在的文件：不存在、不是文本这类只跟这个文件有关的失败返回 null；
 * 离线、被拒这种整台设备的问题照样抛出去。
 * （开发包没有单独的“文件不存在”错误码，只能这样分。）
 */
export async function readOptional(device: string, path: string): Promise<FileText | null> {
  try {
    return await io.read(device, path);
  } catch (e) {
    if (isDeviceLevelError(e)) throw e;
    return null;
  }
}

/** 列一个可能不存在的目录，规则同 readOptional */
export async function listOptional(device: string, path: string): Promise<DirListing | null> {
  try {
    return await io.list(device, path);
  } catch (e) {
    if (isDeviceLevelError(e)) throw e;
    return null;
  }
}
