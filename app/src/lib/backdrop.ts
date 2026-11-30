// 背景图案：铺在主窗口的标题栏、侧边栏、欢迎页、设置页底下，终端区域照旧是实色。
// 和界面主题分开选，可以随意搭配；图案的颜色取主题的前景色和强调色，换主题会跟着变。
// 自定义图片缩小后存在 IndexedDB 里（可能有几百 KB，localStorage 放不下几张）。
import { useSyncExternalStore } from "react";

export type BackdropKind = "none" | "dots" | "grid" | "stripes" | "glow" | "image";

export interface BackdropSettings {
  kind: BackdropKind;
  /** 浓淡 0–100，就是整层的不透明度 */
  opacity: number;
  /** 只对图片有用，像素 */
  blur: number;
}

export const BACKDROP_KINDS: BackdropKind[] = ["none", "dots", "grid", "stripes", "glow", "image"];
/** 刚选上时的浓淡：图片默认淡一些，免得盖过文字 */
export const DEFAULT_OPACITY: Record<BackdropKind, number> = { none: 0, dots: 60, grid: 50, stripes: 50, glow: 70, image: 30 };
export const MAX_BLUR = 24;

const STORAGE_KEY = "p2pcli.backdrop";
const DB_NAME = "p2pcli";
const DB_STORE = "kv";
const IMAGE_KEY = "backdrop-image";
/** 图片长边超过这么多就缩小，屏幕再大也够用 */
const MAX_IMAGE_EDGE = 2560;

const NONE: BackdropSettings = { kind: "none", opacity: 0, blur: 0 };

function readSettings(): BackdropSettings {
  try {
    const raw = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "null") as Partial<BackdropSettings> | null;
    if (!raw || !BACKDROP_KINDS.includes(raw.kind as BackdropKind)) return NONE;
    const kind = raw.kind as BackdropKind;
    const clamp = (v: unknown, max: number, fallback: number) =>
      typeof v === "number" && Number.isFinite(v) ? Math.min(max, Math.max(0, v)) : fallback;
    return { kind, opacity: clamp(raw.opacity, 100, DEFAULT_OPACITY[kind]), blur: clamp(raw.blur, MAX_BLUR, 0) };
  } catch {
    return NONE;
  }
}

let settings = readSettings();
/** 自定义图片的 data URL；还没读出来或者没有是 null */
let image: string | null = null;
let imageLoaded = false;
const listeners = new Set<() => void>();

function notify() {
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function backdropSettings(): BackdropSettings {
  return settings;
}

export function updateBackdrop(patch: Partial<BackdropSettings>) {
  settings = { ...settings, ...patch };
  try {
    if (settings.kind === "none") localStorage.removeItem(STORAGE_KEY);
    else localStorage.setItem(STORAGE_KEY, JSON.stringify(settings));
  } catch {
    // 存不下就只管这一次
  }
  notify();
}

/** 换图案时浓淡回到这种图案的默认值，模糊只在图片上留着 */
export function selectBackdrop(kind: BackdropKind) {
  updateBackdrop({ kind, opacity: DEFAULT_OPACITY[kind], blur: kind === "image" ? settings.blur : 0 });
}

export function useBackdrop(): BackdropSettings {
  return useSyncExternalStore(subscribe, backdropSettings);
}

export function useBackdropImage(): string | null {
  if (!imageLoaded) {
    imageLoaded = true;
    void idb("readonly", (store) => store.get(IMAGE_KEY)).then((value) => {
      if (typeof value === "string" && image === null) {
        image = value;
        notify();
      }
    }).catch(() => {});
  }
  return useSyncExternalStore(subscribe, () => image);
}

function idb<T>(mode: IDBTransactionMode, run: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    const open = indexedDB.open(DB_NAME, 1);
    open.onupgradeneeded = () => open.result.createObjectStore(DB_STORE);
    open.onerror = () => reject(open.error);
    open.onsuccess = () => {
      const db = open.result;
      const request = run(db.transaction(DB_STORE, mode).objectStore(DB_STORE));
      request.onsuccess = () => { resolve(request.result); db.close(); };
      request.onerror = () => { reject(request.error); db.close(); };
    };
  });
}

/** 读进用户选的图片，太大的先缩小再转成 JPEG，存好后切到图片背景 */
export async function setBackdropImage(file: File) {
  // createImageBitmap 直接解码文件，不经过 blob: 地址（内容安全策略不让图片用 blob:）
  const bitmap = await createImageBitmap(file);
  const scale = Math.min(1, MAX_IMAGE_EDGE / Math.max(bitmap.width, bitmap.height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(bitmap.width * scale));
  canvas.height = Math.max(1, Math.round(bitmap.height * scale));
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = "#000";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  bitmap.close();
  const url = canvas.toDataURL("image/jpeg", 0.86);
  await idb("readwrite", (store) => store.put(url, IMAGE_KEY));
  image = url;
  imageLoaded = true;
  if (settings.kind !== "image") selectBackdrop("image");
  else notify();
}
