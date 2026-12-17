// 把插件打成 <id>-<version>.p2pplugin：先查 plugin.json，再把它和构建好的 dist/ 打进一个 ZIP。
// 用法：npm run pack（会先 vite build）；或者 node scripts/pack.mjs [插件目录]
// 只用 Node 自带的模块。校验规则和 P2PCLI 里的一致：
//   插件标识 → crates/core/src/modules.rs 的 ModuleId::new
//   清单     → crates/core/src/plugin_api/manifest.rs
//   network: → crates/core/src/plugin_api/mod.rs 的 NetworkHost
import { lstatSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import zlib from "node:zlib";

const ID_MAX_LEN = 64;
const WINDOWS_RESERVED = new Set([
  "con", "prn", "aux", "nul",
  "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9",
  "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
]);
export const KNOWN_PERMISSIONS = [
  "devices.read", "storage", "notify", "fs.read", "transfer", "remote.call", "fs.write", "exec", "screenshot",
  "backup.export", "backup.import",
];
export const KNOWN_MOUNTS = ["sidebar", "deviceTab"];
const MANIFEST_KEYS = ["id", "name", "version", "apiVersion", "description", "author", "homepage", "permissions", "ui"];
const UI_KEYS = ["entry", "mounts", "icon"];
const MAX_MANIFEST_BYTES = 64 << 10;

/** 插件标识合规就返回 null，不合规返回原因 */
export function checkId(id) {
  if (typeof id !== "string") return "插件标识要是字符串";
  const stem = id.split(".")[0];
  const ok = id.length > 0
    && id.length <= ID_MAX_LEN
    && /^[a-z0-9._-]+$/.test(id)
    && /^[a-z]/.test(id)
    && /[a-z0-9]$/.test(id)
    && !id.includes("..")
    && !WINDOWS_RESERVED.has(stem);
  if (ok) return null;
  return `插件标识不合规：${id}（小写字母开头、字母或数字结尾，只能有小写字母、数字、点、下划线和连字符，`
    + `不能连着两个点，最长 ${ID_MAX_LEN} 个字符，点号前那段不能是 con、nul、com1 这类 Windows 设备名）`;
}

/** 权限名合规就返回 null，不合规返回原因 */
export function checkPermission(perm) {
  if (typeof perm !== "string") return `权限要是字符串：${JSON.stringify(perm)}`;
  if (KNOWN_PERMISSIONS.includes(perm)) return null;
  if (!perm.startsWith("network:")) {
    return `不认识的权限：${perm}（能写的有 ${KNOWN_PERMISSIONS.join("、")}，或者 network:<域名>）`;
  }
  // 要完整域名：至少两段，最后一段不能全是数字（不收 localhost、IP 地址）
  const host = perm.slice("network:".length);
  const labels = host.split(".");
  const ok = labels.length >= 2
    && host.length <= 253
    && !/^[0-9]+$/.test(labels[labels.length - 1])
    && labels.every((l) => l.length > 0 && l.length <= 63 && /^[A-Za-z0-9-]+$/.test(l) && !l.startsWith("-") && !l.endsWith("-"));
  return ok ? null : `network 权限的域名不合规：${host}（要写完整域名，如 network:api.github.com；不收 localhost、IP、通配符、端口和路径）`;
}

/** 版本号：主.次.补丁，后面可以带 -预发布 或 +构建信息 */
function isVersion(v) {
  if (typeof v !== "string" || v.length > 64 || !/^[A-Za-z0-9.+-]+$/.test(v)) return false;
  const parts = v.split(/[-+]/)[0].split(".");
  return parts.length === 3 && parts.every((p) => /^[0-9]{1,9}$/.test(p));
}

/** 插件包里的相对路径：正斜杠分隔，不能是绝对路径，不能有 ..、.、空段、反斜杠、冒号 */
function checkPackagePath(p, field) {
  if (typeof p !== "string" || p.length === 0 || p.length > 512) return `${field} 要是不为空的相对路径`;
  if (p.startsWith("/") || p.includes("\\") || p.includes(":") || /[\u0000-\u001f\u007f]/.test(p)) {
    return `${field} 要是插件包里的相对路径，用 / 分隔：${p}`;
  }
  if (p.split("/").some((seg) => seg === "" || seg === "." || seg === "..")) {
    return `${field} 里不能有空段、. 或 ..：${p}`;
  }
  return null;
}

/** 检查清单本身（不看文件），返回 { errors, warnings } */
export function checkManifest(m) {
  const errors = [];
  const warnings = [];
  if (typeof m !== "object" || m === null || Array.isArray(m)) return { errors: ["plugin.json 要是一个 JSON 对象"], warnings };

  for (const key of Object.keys(m)) {
    if (!MANIFEST_KEYS.includes(key)) warnings.push(`plugin.json 里有不认识的字段 ${key}，会被忽略（是不是写错了？）`);
  }
  const idError = checkId(m.id);
  if (idError) errors.push(idError);
  const name = typeof m.name === "string" ? m.name.trim() : "";
  if (!name || [...name].length > 64 || /[\u0000-\u001f\u007f]/.test(name)) errors.push("name 要有，最长 64 个字，不能有控制字符");
  if (!isVersion(m.version)) errors.push(`version 不对：${JSON.stringify(m.version)}（要写成 1.2.3 这样）`);
  if (m.apiVersion !== 1) errors.push(`apiVersion 要写 1（现在是 ${JSON.stringify(m.apiVersion)}）`);
  for (const key of ["description", "author", "homepage"]) {
    if (m[key] !== undefined && typeof m[key] !== "string") errors.push(`${key} 要是字符串`);
  }
  if (typeof m.description === "string" && [...m.description].length > 500) errors.push("description 最长 500 个字");

  if (m.permissions !== undefined && !Array.isArray(m.permissions)) {
    errors.push("permissions 要是数组，如 [\"devices.read\", \"storage\"]");
  } else {
    const seen = new Set();
    for (const perm of m.permissions ?? []) {
      const err = checkPermission(perm);
      if (err) errors.push(err);
      else if (seen.has(perm)) errors.push(`权限写重了：${perm}`);
      seen.add(perm);
    }
  }

  const ui = m.ui;
  if (typeof ui !== "object" || ui === null || Array.isArray(ui)) {
    errors.push("清单里要有 ui：{ \"entry\": \"ui/index.html\", \"mounts\": [\"sidebar\"] }（现在的插件只有界面，没有 ui 就什么都显示不出来）");
    return { errors, warnings };
  }
  for (const key of Object.keys(ui)) {
    if (!UI_KEYS.includes(key)) errors.push(`ui 里不能有 ${key}（只认 ${UI_KEYS.join("、")}）`);
  }
  const entryError = checkPackagePath(ui.entry, "ui.entry");
  if (entryError) errors.push(entryError);
  else if (!ui.entry.endsWith(".html")) errors.push(`ui.entry 要指向一个 .html 文件：${ui.entry}`);
  if (!Array.isArray(ui.mounts) || ui.mounts.length === 0) {
    errors.push(`ui.mounts 至少写一个位置（${KNOWN_MOUNTS.join(" 或 ")}）`);
  } else {
    for (const mount of ui.mounts) {
      if (!KNOWN_MOUNTS.includes(mount)) errors.push(`ui.mounts 里有不认识的位置：${JSON.stringify(mount)}（只能是 ${KNOWN_MOUNTS.join("、")}）`);
    }
    if (new Set(ui.mounts).size !== ui.mounts.length) errors.push("ui.mounts 写重了");
  }
  if (ui.icon !== undefined) {
    const iconError = checkPackagePath(ui.icon, "ui.icon");
    if (iconError) errors.push(iconError);
    else if (!/\.(png|svg)$/i.test(ui.icon)) errors.push(`ui.icon 要是 PNG 或 SVG：${ui.icon}`);
  }
  return { errors, warnings };
}

/** 列出目录下所有文件，返回 [包里的路径, 磁盘路径]；不跟符号链接 */
function walk(dir, prefix, out, errors) {
  for (const name of readdirSync(dir).sort()) {
    if (name === ".DS_Store" || name === "Thumbs.db") continue;
    const full = path.join(dir, name);
    const rel = prefix ? `${prefix}/${name}` : name;
    const st = lstatSync(full);
    if (st.isSymbolicLink()) errors.push(`dist 里不能有符号链接：${rel}`);
    else if (st.isDirectory()) walk(full, rel, out, errors);
    else if (st.isFile()) out.push([rel, full]);
  }
  return out;
}

// ── ZIP ─────────────────────────────────────────────────────

const crcTable = (() => {
  const t = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    t[n] = c >>> 0;
  }
  return t;
})();
/** Node 22.2 起 zlib 自带 crc32；更早的版本用查表算 */
function crc32(buf) {
  if (typeof zlib.crc32 === "function") return zlib.crc32(buf) >>> 0;
  let c = 0xffffffff;
  for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/** 日期换成 ZIP 里用的 DOS 时间和日期 */
function dosTime(d) {
  const year = Math.max(d.getFullYear(), 1980);
  return {
    time: (d.getHours() << 11) | (d.getMinutes() << 5) | Math.floor(d.getSeconds() / 2),
    date: ((year - 1980) << 9) | ((d.getMonth() + 1) << 5) | d.getDate(),
  };
}

/** 把 [{ name, data, mtime }] 写成一个 ZIP。name 用正斜杠，标了 UTF-8 */
export function zip(files) {
  if (files.length > 0xffff) throw new Error("文件太多了，一个插件包最多 65535 个文件");
  const UTF8 = 0x0800;
  const chunks = [];
  const central = [];
  let offset = 0;
  for (const { name, data, mtime } of files) {
    const nameBuf = Buffer.from(name, "utf8");
    const deflated = zlib.deflateRawSync(data, { level: 9 });
    // 压不小就直接存
    const method = deflated.length < data.length ? 8 : 0;
    const body = method === 8 ? deflated : data;
    const crc = crc32(data);
    const { time, date } = dosTime(mtime);

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4); // 解压要的版本 2.0
    local.writeUInt16LE(UTF8, 6);
    local.writeUInt16LE(method, 8);
    local.writeUInt16LE(time, 10);
    local.writeUInt16LE(date, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(body.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(nameBuf.length, 26);
    local.writeUInt16LE(0, 28);

    const entry = Buffer.alloc(46);
    entry.writeUInt32LE(0x02014b50, 0);
    entry.writeUInt16LE((3 << 8) | 20, 4); // 生成方：Unix，2.0
    entry.writeUInt16LE(20, 6);
    entry.writeUInt16LE(UTF8, 8);
    entry.writeUInt16LE(method, 10);
    entry.writeUInt16LE(time, 12);
    entry.writeUInt16LE(date, 14);
    entry.writeUInt32LE(crc, 16);
    entry.writeUInt32LE(body.length, 20);
    entry.writeUInt32LE(data.length, 24);
    entry.writeUInt16LE(nameBuf.length, 28);
    // 额外字段、注释、磁盘号、内部属性都是 0
    entry.writeUInt32LE((0o100644 << 16) >>> 0, 38); // 普通文件 rw-r--r--
    entry.writeUInt32LE(offset, 42);

    chunks.push(local, nameBuf, body);
    central.push(entry, nameBuf);
    offset += local.length + nameBuf.length + body.length;
    if (offset > 0xffffffff) throw new Error("插件包超过 4 GB 了");
  }
  const centralBuf = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(files.length, 8);
  end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(centralBuf.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...chunks, centralBuf, end]);
}

// ── 打包 ────────────────────────────────────────────────────

/** 查清单、收文件、写出插件包，返回包的路径；有问题抛出带全部原因的错误 */
export function pack(root) {
  const manifestPath = path.join(root, "plugin.json");
  let raw;
  try {
    raw = readFileSync(manifestPath);
  } catch {
    throw new Error(`找不到 ${manifestPath}`);
  }
  if (raw.length > MAX_MANIFEST_BYTES) throw new Error("plugin.json 太大了（最多 64 KB）");
  let manifest;
  try {
    manifest = JSON.parse(raw.toString("utf8"));
  } catch (e) {
    throw new Error(`plugin.json 不是合法的 JSON：${e.message}`);
  }
  const { errors, warnings } = checkManifest(manifest);
  for (const w of warnings) console.warn(`提醒：${w}`);
  if (errors.length) throw new Error(`plugin.json 有问题：\n  - ${errors.join("\n  - ")}`);

  const dist = path.join(root, "dist");
  if (!statSync(dist, { throwIfNoEntry: false })?.isDirectory()) {
    throw new Error("没有 dist/ 目录，先运行 npm run build");
  }
  const walkErrors = [];
  const found = walk(dist, "", [], walkErrors);
  const names = new Set(found.map(([rel]) => rel));
  if (!names.has(manifest.ui.entry)) walkErrors.push(`ui.entry 指向的 dist/${manifest.ui.entry} 不存在，先运行 npm run build，或者改 ui.entry`);
  if (names.has("plugin.json")) walkErrors.push("dist/ 里不能有 plugin.json（清单从插件目录根上取）");
  const icon = manifest.ui.icon;
  if (icon && !names.has(icon)) {
    // 图标没被构建进 dist/ 就从插件目录取
    const src = path.join(root, ...icon.split("/"));
    if (statSync(src, { throwIfNoEntry: false })?.isFile()) found.push([icon, src]);
    else walkErrors.push(`ui.icon 指向的 ${icon} 在 dist/ 和插件目录里都找不到`);
  }
  if (walkErrors.length) throw new Error(`没法打包：\n  - ${walkErrors.join("\n  - ")}`);

  const files = [{ name: "plugin.json", data: raw, mtime: statSync(manifestPath).mtime }];
  for (const [rel, full] of found) files.push({ name: rel, data: readFileSync(full), mtime: statSync(full).mtime });
  const out = path.join(root, `${manifest.id}-${manifest.version}.p2pplugin`);
  writeFileSync(out, zip(files));
  return { out, count: files.length };
}

const isMain = process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;
if (isMain) {
  const root = path.resolve(process.argv[2] ?? path.join(path.dirname(fileURLToPath(import.meta.url)), ".."));
  try {
    const { out, count } = pack(root);
    const kb = (statSync(out).size / 1024).toFixed(1);
    console.log(`打好了：${path.relative(process.cwd(), out) || out}（${count} 个文件，${kb} KB）`);
  } catch (e) {
    console.error(`打包失败：${e.message}`);
    process.exit(1);
  }
}
