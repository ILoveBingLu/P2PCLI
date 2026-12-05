// 从 app/src-tauri/icons/canary/*.svg 渲染 Canary 独立图标资产：
// 32x32.png、128x128.png、128x128@2x.png、icon.icns、icon.ico、tray-template.png。
// 仅在 macOS 上维护图标源文件时运行，平时直接把渲染好的二进制资产提交进仓库。
// 用法：CHROME="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" node scripts/render-canary-icons.mjs
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const canaryDir = fileURLToPath(new URL("../app/src-tauri/icons/canary/", import.meta.url));
const tmp = mkdtempSync(path.join(os.tmpdir(), "p2pcli-canary-art-"));

function render(chrome, svg, width, height) {
  const out = path.join(tmp, `${path.basename(svg, ".svg")}-${width}x${height}.png`);
  execFileSync(chrome, [
    "--headless=new", "--disable-gpu", "--hide-scrollbars", "--allow-file-access-from-files",
    `--user-data-dir=${path.join(tmp, "profile")}`, "--force-device-scale-factor=1",
    `--window-size=${width},${height}`, "--default-background-color=00000000",
    `--screenshot=${out}`, pathToFileURL(path.join(canaryDir, svg)).href,
  ], { stdio: "ignore" });
  // Ensure exact pixel dimensions even if headless Chrome clamps tiny window widths.
  const exact = path.join(tmp, `${path.basename(svg, ".svg")}-${width}x${height}-exact.png`);
  execFileSync("sips", ["-z", String(height), String(width), out, "--out", exact], { stdio: "ignore" });
  return exact;
}

function padForMacIconset(srcPng, canvasSize, outPng) {
  const artSize = canvasSize === 16 ? 14 : Math.round((canvasSize * 824) / 1024);
  const resized = path.join(tmp, `art-${canvasSize}.png`);
  execFileSync("sips", ["-z", String(artSize), String(artSize), srcPng, "--out", resized], { stdio: "ignore" });
  execFileSync("osascript", [
    "-l", "JavaScript", "-e",
    `ObjC.import("AppKit");
    function run(argv) {
      const [src, size, dst] = [argv[0], Number(argv[1]), argv[2]];
      const art = $.NSImage.alloc.initWithContentsOfFile(src);
      const a = art.representations.objectAtIndex(0).pixelsWide;
      const rep = $.NSBitmapImageRep.alloc.initWithBitmapDataPlanesPixelsWidePixelsHighBitsPerSampleSamplesPerPixelHasAlphaIsPlanarColorSpaceNameBytesPerRowBitsPerPixel(
        null, size, size, 8, 4, true, false, $.NSDeviceRGBColorSpace, 0, 0);
      $.NSGraphicsContext.saveGraphicsState;
      $.NSGraphicsContext.setCurrentContext($.NSGraphicsContext.graphicsContextWithBitmapImageRep(rep));
      const off = (size - a) / 2;
      art.drawInRectFromRectOperationFraction($.NSMakeRect(off, off, a, a), $.NSZeroRect, $.NSCompositingOperationSourceOver, 1);
      $.NSGraphicsContext.restoreGraphicsState;
      rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({})).writeToFileAtomically(dst, true);
    }`,
    resized, String(canvasSize), outPng,
  ], { stdio: "ignore" });
}

function ico(sizes, pngs, out) {
  const head = Buffer.alloc(6 + 16 * pngs.length);
  head.writeUInt16LE(1, 2);
  head.writeUInt16LE(pngs.length, 4);
  let offset = head.length;
  pngs.forEach((png, i) => {
    const e = 6 + i * 16;
    head[e] = head[e + 1] = sizes[i] % 256;
    head.writeUInt16LE(1, e + 4);
    head.writeUInt16LE(32, e + 6);
    head.writeUInt32LE(png.length, e + 8);
    head.writeUInt32LE(offset, e + 12);
    offset += png.length;
  });
  writeFileSync(out, Buffer.concat([head, ...pngs]));
}

try {
  const chrome = process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
  // 1. Standard PNGs for Tauri & Linux
  copyFileSync(render(chrome, "canary-icon.svg", 32, 32), path.join(canaryDir, "32x32.png"));
  copyFileSync(render(chrome, "canary-icon.svg", 128, 128), path.join(canaryDir, "128x128.png"));
  copyFileSync(render(chrome, "canary-icon.svg", 256, 256), path.join(canaryDir, "128x128@2x.png"));
  // 2. macOS tray template
  copyFileSync(render(chrome, "tray-canary.svg", 48, 36), path.join(canaryDir, "tray-template.png"));
  // 3. Windows ICO
  const icoSizes = [16, 24, 32, 48, 64, 256];
  const icoSvg = (n) => (n <= 24 ? "canary-icon-small.svg" : "canary-icon.svg");
  ico(
    icoSizes,
    icoSizes.map((n) => readFileSync(render(chrome, icoSvg(n), n, n))),
    path.join(canaryDir, "icon.ico"),
  );
  // 4. macOS ICNS (centered 824/1024 on transparent canvas)
  const master1024 = render(chrome, "canary-icon.svg", 1024, 1024);
  const masterSmall = render(chrome, "canary-icon-small.svg", 64, 64);
  const iconset = path.join(tmp, "canary.iconset");
  mkdirSync(iconset, { recursive: true });
  for (const s of [16, 32, 128, 256, 512]) {
    padForMacIconset(s === 16 ? masterSmall : master1024, s, path.join(iconset, `icon_${s}x${s}.png`));
    padForMacIconset(master1024, s * 2, path.join(iconset, `icon_${s}x${s}@2x.png`));
  }
  execFileSync("iconutil", ["--convert", "icns", iconset, "-o", path.join(canaryDir, "icon.icns")], { stdio: "ignore" });
  console.log("已生成 Canary 图标：32x32.png、128x128.png、128x128@2x.png、tray-template.png、icon.ico、icon.icns");
} catch (error) {
  console.error(error.message);
  process.exitCode = 1;
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
