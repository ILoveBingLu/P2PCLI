import { BAKED_VERSION, REPO, type Release } from "../lib/github";

export type Os = "mac" | "win" | "linux" | "mobile";

/** iPhone 的 TestFlight 公开测试链接：它不是发布页上的文件，每个版本都放这个 */
const TESTFLIGHT = "testflight";
const TESTFLIGHT_URL = "https://testflight.apple.com/join/USFdXGGn";
/** 鸿蒙 5.0 起的原生版没上架，按文档自己用电脑构建安装 */
const HARMONY = "harmony";
const HARMONY_URL = "/docs?doc=harmony";
/** 联想应用商店里的 Windows 版（只有正式版；商店里的版本可能落后，装好后软件自己会更新到最新） */
const LENOVO = "lenovo";
const LENOVO_URL = "https://lestore.lenovo.com/detail/L123467";
/** 不是下载文件、是去别处的链接（按钮换成箭头图标） */
export const LINK_SPECS = new Set([TESTFLIGHT, HARMONY, LENOVO]);

/** 一种安装包：文件名最后那段（版本号后面的部分）和怎么叫它 */
export interface AssetSpec {
  suffix: string;
  os: Os;
  zh: string;
  en: string;
  ext: string;
}

/** 下载区按这个顺序排；正式版、测试版共用，测试版只列它真有的 */
export const ASSET_SPECS: AssetSpec[] = [
  { suffix: "aarch64.dmg", os: "mac", zh: "Apple 芯片", en: "Apple silicon", ext: ".dmg" },
  { suffix: "x64.dmg", os: "mac", zh: "Intel 芯片", en: "Intel", ext: ".dmg" },
  { suffix: "x64-setup.exe", os: "win", zh: "x64", en: "x64", ext: ".exe" },
  { suffix: "arm64-setup.exe", os: "win", zh: "ARM64", en: "ARM64", ext: ".exe" },
  { suffix: "x64-portable.zip", os: "win", zh: "便携版", en: "Portable", ext: ".zip" },
  { suffix: LENOVO, os: "win", zh: "联想应用商店", en: "Lenovo App Store", ext: "" },
  { suffix: "x64.AppImage", os: "linux", zh: "x64", en: "x64", ext: "AppImage" },
  { suffix: "x64.deb", os: "linux", zh: "x64", en: "x64", ext: ".deb" },
  { suffix: "x64.rpm", os: "linux", zh: "x64", en: "x64", ext: ".rpm" },
  { suffix: "arm64.AppImage", os: "linux", zh: "ARM64", en: "ARM64", ext: "AppImage" },
  { suffix: "arm64.deb", os: "linux", zh: "ARM64", en: "ARM64", ext: ".deb" },
  { suffix: "arm64.rpm", os: "linux", zh: "ARM64", en: "ARM64", ext: ".rpm" },
  { suffix: "android-arm64.apk", os: "mobile", zh: "Android", en: "Android", ext: ".apk" },
  // iPhone 不在发布页发安装包，走 TestFlight 公开测试
  { suffix: TESTFLIGHT, os: "mobile", zh: "iPhone（TestFlight）", en: "iPhone (TestFlight)", ext: "" },
  { suffix: HARMONY, os: "mobile", zh: "鸿蒙（自行构建）", en: "HarmonyOS (build it yourself)", ext: "" },
];

/** 一个版本能下的东西：文件名最后那段 → 下载地址 */
export interface Build {
  version: string;
  tag: string;
  url: string;
  publishedAt?: string;
  files: Map<string, string>;
}

const NAME = /^P2PCLI(?:-Canary)?_[^_]+_(.+)$/;

export function buildFromRelease(rel: Release): Build {
  const files = new Map<string, string>();
  for (const a of rel.assets) {
    const m = NAME.exec(a.name);
    if (m) files.set(m[1], a.browser_download_url);
  }
  files.set(TESTFLIGHT, TESTFLIGHT_URL);
  files.set(HARMONY, HARMONY_URL);
  // 商店里只有正式版，测试版那一栏不放
  if (/^v\d+\.\d+\.\d+$/.test(rel.tag_name)) files.set(LENOVO, LENOVO_URL);
  return {
    version: rel.tag_name.replace(/^canary-v|^v/, ""),
    tag: rel.tag_name,
    url: rel.html_url,
    publishedAt: rel.published_at,
    files,
  };
}

/** GitHub 还没回话时：按构建时的版本号拼出正式版的下载地址 */
export function bakedStable(): Build {
  const files = new Map<string, string>();
  for (const s of ASSET_SPECS) {
    const link = s.suffix === TESTFLIGHT ? TESTFLIGHT_URL : s.suffix === HARMONY ? HARMONY_URL : s.suffix === LENOVO ? LENOVO_URL : null;
    files.set(s.suffix, link ?? `https://github.com/${REPO}/releases/download/v${BAKED_VERSION}/P2PCLI_${BAKED_VERSION}_${s.suffix}`);
  }
  return { version: BAKED_VERSION, tag: `v${BAKED_VERSION}`, url: `https://github.com/${REPO}/releases/latest`, files };
}

export interface Platform {
  os: Os;
  asset: string | null;
  label: [string, string];
  sub: [string, string];
}

/** 认访客的系统和芯片，首屏的大按钮直接给对应的安装包 */
export async function detectPlatform(): Promise<Platform | null> {
  const ua = navigator.userAgent;
  const uad = (navigator as Navigator & {
    userAgentData?: { getHighEntropyValues?: (hints: string[]) => Promise<{ architecture?: string; bitness?: string }> };
  }).userAgentData;
  const high = uad?.getHighEntropyValues ? await uad.getHighEntropyValues(["architecture", "bitness"]).catch(() => ({})) : {};
  const h = high as { architecture?: string; bitness?: string };
  const arch = (h.architecture || "").toLowerCase();
  // 鸿蒙 5.0 起（纯血鸿蒙）的浏览器带 OpenHarmony；鸿蒙 4 及更早的还能装安卓包，走下面的 Android
  if (/OpenHarmony/i.test(ua)) return { os: "mobile", asset: HARMONY, label: ["鸿蒙版", "HarmonyOS"], sub: ["自行构建", "Build it yourself"] };
  if (/Android/i.test(ua)) return { os: "mobile", asset: "android-arm64.apk", label: ["下载 Android 版", "Download for Android"], sub: ["预览版", "Preview"] };
  if (/iPhone|iPad|iPod/.test(ua) || (/Macintosh/.test(ua) && navigator.maxTouchPoints > 1)) {
    return { os: "mobile", asset: TESTFLIGHT, label: ["iPhone 测试版", "iPhone beta"], sub: ["TestFlight", "TestFlight"] };
  }
  if (/Mac/.test(ua)) {
    const intel = arch === "x86";
    return {
      os: "mac",
      asset: intel ? "x64.dmg" : "aarch64.dmg",
      label: ["下载 macOS 版", "Download for macOS"],
      sub: intel ? ["Intel 芯片", "Intel"] : ["Apple 芯片", "Apple silicon"],
    };
  }
  if (/Win/.test(ua)) {
    let asset = "x64-setup.exe";
    let sub: [string, string] = ["64 位", "64-bit"];
    if (arch === "arm") {
      asset = "arm64-setup.exe";
      sub = ["ARM64", "ARM64"];
    }
    return { os: "win", asset, label: ["下载 Windows 版", "Download for Windows"], sub };
  }
  if (/Linux|X11/.test(ua)) {
    const arm = arch === "arm" || /aarch64|arm64/i.test(ua);
    return { os: "linux", asset: arm ? "arm64.AppImage" : "x64.AppImage", label: ["下载 Linux 版", "Download for Linux"], sub: arm ? ["ARM64", "ARM64"] : ["x64", "x64"] };
  }
  return null;
}
