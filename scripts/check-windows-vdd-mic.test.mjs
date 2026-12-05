import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function findDuplicateJsonKeys(sourceText) {
  const counts = new Map();
  let i = 0;
  let depth = 0;
  let inString = false;
  let escape = false;
  let strStart = -1;
  while (i < sourceText.length) {
    const ch = sourceText[i];
    if (inString) {
      if (escape) {
        escape = false;
      } else if (ch === "\\") {
        escape = true;
      } else if (ch === "\"") {
        inString = false;
        const raw = sourceText.slice(strStart, i + 1);
        let j = i + 1;
        while (j < sourceText.length && /\s/.test(sourceText[j])) j++;
        if (depth === 1 && sourceText[j] === ":") {
          const key = JSON.parse(raw);
          counts.set(key, (counts.get(key) ?? 0) + 1);
        }
      }
    } else {
      if (ch === "\"") {
        inString = true;
        strStart = i;
      } else if (ch === "{") {
        depth++;
      } else if (ch === "}") {
        depth--;
      }
    }
    i++;
  }
  return [...counts.entries()].filter(([, n]) => n > 1).map(([k]) => k);
}

test("screenPrefs defaults keep VDD auto-match off and never persist mic state", async () => {
  const { DEFAULT_SCREEN_PREFS, migrateScreenPrefs } = await import(
    pathToFileURL(path.join(root, "app/src/lib/screenPrefs.ts")).href
  );
  assert.equal(DEFAULT_SCREEN_PREFS.vddAutoMatch, false);
  assert.equal(DEFAULT_SCREEN_PREFS.vddPausePhysical, false);
  assert.equal("micOn" in DEFAULT_SCREEN_PREFS, false);

  const migrated = migrateScreenPrefs({ vddAutoMatch: true, vddPausePhysical: true });
  assert.equal(migrated.vddAutoMatch, true);
  assert.equal(migrated.vddPausePhysical, true);
  assert.equal("micOn" in migrated, false);
});

test("micCapturer resamples to 48kHz stereo interleaved PCM", async () => {
  const { MIC_CHANNELS, MIC_FRAME_SAMPLES, MIC_SAMPLE_RATE, resampleMonoToStereo48k } =
    await import(pathToFileURL(path.join(root, "app/src/components/micCapturer.ts")).href);
  assert.equal(MIC_SAMPLE_RATE, 48_000);
  assert.equal(MIC_CHANNELS, 2);
  assert.equal(MIC_FRAME_SAMPLES, 960);

  const sameRate = resampleMonoToStereo48k(new Float32Array([0.25, -0.5]), null, 48_000);
  assert.deepEqual([...sameRate], [0.25, 0.25, -0.5, -0.5]);

  const upsampled = resampleMonoToStereo48k(new Float32Array(441).fill(0.5), null, 44_100);
  assert.equal(upsampled.length, 480 * 2);
});

test("ScreenWindow mic state always initializes OFF without localStorage", () => {
  const src = fs.readFileSync(path.join(root, "app/src/components/ScreenWindow.tsx"), "utf8");
  assert.match(src, /const \[micOn, setMicOn\] = useState\(false\);/);
  assert.doesNotMatch(src, /localStorage\.(getItem|setItem)\([^)]*mic/i);
  assert.match(src, /screen_push_mic_pcm|screenPushMicPcm/);
  assert.match(src, /prompt_service_install/);
});

test("Windows service binary packaging, upgrade rename hook, and macOS mic plist are wired", () => {
  const winConf = JSON.parse(
    fs.readFileSync(path.join(root, "app/src-tauri/tauri.windows.conf.json"), "utf8"),
  );
  assert.ok(winConf.bundle.externalBin.includes("binaries/p2pcli-service"));

  const nsh = fs.readFileSync(path.join(root, "app/src-tauri/installer/nsis-hooks.nsh"), "utf8");
  assert.match(nsh, /P2PCLI_RELEASE_SERVICE/);
  assert.match(nsh, /p2pcli-service\.exe/);

  const prep = fs.readFileSync(path.join(root, "scripts/prepare-cli.mjs"), "utf8");
  assert.match(prep, /p2pcli-service/);

  const workflow = fs.readFileSync(path.join(root, ".github/actions/build-app/action.yml"), "utf8");
  assert.match(workflow, /p2pcli-service\.exe/);

  const plist = fs.readFileSync(path.join(root, "app/src-tauri/Info.plist"), "utf8");
  assert.match(plist, /NSMicrophoneUsageDescription/);
});

test("zh-CN and en locale dictionaries have parity and zero duplicate top-level keys", () => {
  const zhPath = path.join(root, "app/src/i18n/locales/zh-CN.json");
  const enPath = path.join(root, "app/src/i18n/locales/en.json");
  const zhRaw = fs.readFileSync(zhPath, "utf8");
  const enRaw = fs.readFileSync(enPath, "utf8");

  assert.deepEqual(findDuplicateJsonKeys(zhRaw), []);
  assert.deepEqual(findDuplicateJsonKeys(enRaw), []);

  const zh = JSON.parse(zhRaw);
  const en = JSON.parse(enRaw);
  const stripPlural = (k) => k.replace(/_(zero|one|two|few|many|other)$/, "");
  const missingInEn = Object.keys(zh).filter((k) => !(k in en) && !(`${stripPlural(k)}_other` in en));
  const missingInZh = Object.keys(en).filter((k) => !(k in zh) && !(stripPlural(k) in zh));
  assert.deepEqual(missingInEn, []);
  assert.deepEqual(missingInZh, []);
});

test("Windows startup never initializes MTA COM before window creation and mic enumerator balances CoUninitialize", () => {
  const libRs = fs.readFileSync(path.join(root, "app/src-tauri/src/lib.rs"), "utf8");
  const setupBlock = libRs.match(/\.setup\(\|app\|[\s\S]*?\.invoke_handler\(/);
  assert.ok(setupBlock, ".setup block not found in app/src-tauri/src/lib.rs");
  assert.match(setupBlock[0], /p2pcli_screen::set_win_mic_device\(/);
  assert.doesNotMatch(setupBlock[0], /p2pcli_screen::win_mic_select\(/);
  assert.doesNotMatch(setupBlock[0], /p2pcli_screen::win_mic_status\(/);

  const micRs = fs.readFileSync(path.join(root, "crates/screen/src/win/mic.rs"), "utf8");
  assert.match(micRs, /struct ComGuard/);
  assert.match(micRs, /CoUninitialize\(\)/);
  assert.match(micRs, /fn enumerate_render_devices\(\)[\s\S]*?ComGuard::init_mta\(\)/);
});
