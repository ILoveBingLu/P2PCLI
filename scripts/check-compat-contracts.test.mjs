import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel) => fs.readFileSync(path.join(root, rel), "utf8");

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

test("privilege_blocked wire schema matches between Rust HostMsg and TS api/ScreenWindow", () => {
  const screenRs = read("crates/core/src/screen.rs");
  assert.match(screenRs, /PrivilegeBlocked\s*\{\s*status:\s*crate::vdd::HostPrivilegeStatus\s*\}/);

  const apiTs = read("app/src/api.ts");
  assert.match(apiTs, /\|\s*\{\s*t:\s*"privilege_blocked";\s*status:\s*HostPrivilegeStatus;\s*reason\?:\s*string\s*\}/);
  assert.match(apiTs, /service_control\?: boolean;/);
  assert.match(apiTs, /can_install_service:\s*boolean;/);
  assert.match(apiTs, /service_running:\s*boolean;/);

  const screenWinTsx = read("app/src/components/ScreenWindow.tsx");
  assert.match(screenWinTsx, /ev\.msg\.t === "privilege_blocked"/);
  assert.match(screenWinTsx, /started\?\.service_control/);
  assert.match(screenWinTsx, /privilegeAlert\.status\.can_install_service/);
  assert.match(screenWinTsx, /!privilegeAlert\.status\.service_running/);
  assert.match(screenWinTsx, /describePrivilegeAlert/);
});

test("RelayPoolConfig.device_preferred never skips empty serialization and Settings views normalize safely", () => {
  const relayRs = read("crates/core/src/relay.rs");
  const match = relayRs.match(/pub struct RelayPoolConfig\s*\{[\s\S]*?\n\}/);
  assert.ok(match, "RelayPoolConfig struct not found");
  const fieldBlock = match[0];
  assert.match(fieldBlock, /pub device_preferred: BTreeMap<String, String>/);
  assert.doesNotMatch(fieldBlock, /skip_serializing_if[^\n]*\n\s*pub device_preferred/);

  const apiTs = read("app/src/api.ts");
  assert.match(apiTs, /function normalizeSettingsView\(/);
  assert.match(apiTs, /function normalizeScreenSettingsView\(/);
  assert.match(apiTs, /setScreenPrivacy[\s\S]*?normalizeScreenSettingsView/);
  assert.match(apiTs, /screenPrivacyPickImage[\s\S]*?normalizeScreenSettingsView/);
  assert.match(apiTs, /screenRequestPermission[\s\S]*?normalizeScreenSettingsView/);
});

test("i18n locale dictionaries have parity, zero duplicate keys, and include privilege alert keys", () => {
  const zhRaw = read("app/src/i18n/locales/zh-CN.json");
  const enRaw = read("app/src/i18n/locales/en.json");
  assert.deepEqual(findDuplicateJsonKeys(zhRaw), []);
  assert.deepEqual(findDuplicateJsonKeys(enRaw), []);

  const zh = JSON.parse(zhRaw);
  const en = JSON.parse(enRaw);
  for (const k of [
    "被控端当前正处于 UAC / 安全桌面，未启用系统服务时鼠标与键盘可能无法穿透。",
    "被控端前台窗口「{{process}}」正以管理员或高权限身份运行（UIPI 隔离），未启用系统服务时鼠标与键盘可能无法穿透。",
  ]) {
    assert.ok(k in zh, `zh-CN missing ${k}`);
    assert.ok(k in en, `en missing ${k}`);
  }
});

test("Windows VDD guided installer and pnputil controls are properly pinned and hardened", () => {
  const vddWin = read("crates/screen/src/win/vdd.rs");
  assert.match(vddWin, /nefcon_v1\.14\.0\.zip/);
  assert.doesNotMatch(vddWin, /releases\/download\/v1\.14\.0\/nefcon\.zip/);
  assert.match(vddWin, /Get-FileHash\s+-Path\s+\$vddZip\s+-Algorithm\s+SHA256/);
  assert.match(vddWin, /Get-FileHash\s+-Path\s+\$nefZip\s+-Algorithm\s+SHA256/);
  assert.match(vddWin, /Cert:\\LocalMachine\\TrustedPublisher/);
  assert.doesNotMatch(vddWin, /Cert:\\LocalMachine\\Root/);
  assert.match(vddWin, /finally\s*\{\{\s*Remove-Item\s+-Recurse\s+-Force/);
  assert.match(vddWin, /"\/enable-device"/);
  assert.match(vddWin, /"\/disable-device"/);
  assert.doesNotMatch(vddWin, /std::mem::forget/);
});

test("Windows service IPC enforces token + client PID auth, concurrency, and fixed data_dir", () => {
  const sessionRs = read("crates/service/src/win_session.rs");
  assert.match(sessionRs, /GetNamedPipeClientProcessId/);
  assert.match(sessionRs, /QueryFullProcessImageNameW/);
  assert.match(sessionRs, /verify_ipc_auth/);
  assert.match(sessionRs, /validate_vdd_settings_xml/);
  assert.match(sessionRs, /MAX_CONCURRENT_PIPE_CLIENTS/);
  assert.match(sessionRs, /WaitNamedPipeW/);

  const svcMain = read("crates/service/src/main.rs");
  assert.match(svcMain, /let active_data_dir = initial_data_dir/);
  assert.doesNotMatch(svcMain, /active_data_dir\s*=\s*PathBuf::from/);
  assert.match(svcMain, /set_win_service_data_dir/);

  const bridgeRs = read("crates/screen/src/win/service_bridge.rs");
  assert.match(bridgeRs, /read_service_ipc_token/);
  assert.match(bridgeRs, /WaitNamedPipeW/);
  assert.match(bridgeRs, /ERROR_PIPE_BUSY/);
});

test("Rescue relay and NSIS installer hooks keep defensive defaults", () => {
  const rescueServer = read("crates/server/src/rescue.rs");
  assert.match(rescueServer, /pub trust_proxy_headers:\s*bool/);
  assert.match(rescueServer, /trust_proxy_headers:\s*false/);
  assert.match(rescueServer, /MAX_VIEWER_RATE_IPS/);

  const nsh = read("app/src-tauri/installer/nsis-hooks.nsh");
  assert.match(nsh, /Delete "\$INSTDIR\\p2pcli-service\.exe\.old"/);
  assert.match(nsh, /Delete \/REBOOTOK "\$INSTDIR\\p2pcli-service\.exe\.old"/);
  assert.match(nsh, /Delete "\$INSTDIR\\p2pcli\.exe\.old"/);
  assert.match(nsh, /Delete \/REBOOTOK "\$INSTDIR\\p2pcli\.exe\.old"/);
  assert.match(nsh, /Delete \/REBOOTOK "\$INSTDIR\\psmux\.exe\.old"/);
  assert.match(
    nsh,
    /!macro NSIS_HOOK_PREINSTALL[\s\S]*?!insertmacro P2PCLI_PREPARE_APP_CLOSE[\s\S]*?!insertmacro P2PCLI_RELEASE_PSMUX[\s\S]*?!insertmacro P2PCLI_RELEASE_CLI[\s\S]*?!insertmacro P2PCLI_RELEASE_SERVICE[\s\S]*?!macroend/,
  );
  assert.match(
    nsh,
    /!macro NSIS_HOOK_PREUNINSTALL[\s\S]*?!insertmacro P2PCLI_PREPARE_APP_CLOSE[\s\S]*?!insertmacro P2PCLI_RELEASE_PSMUX[\s\S]*?!insertmacro P2PCLI_RELEASE_CLI[\s\S]*?!insertmacro P2PCLI_RELEASE_SERVICE[\s\S]*?!macroend/,
  );
  assert.match(nsh, /Local\\P2PCLI-UpdateExit-\$\{BUNDLEID\}/);
  assert.match(nsh, /RSTRTMGR::RmGetList/);
  assert.match(nsh, /RSTRTMGR::RmShutdown/);
  assert.match(nsh, /kernel32::GetFullPathNameW/);
  assert.match(nsh, /kernel32::GetLongPathNameW/);
  assert.match(nsh, /kernel32::QueryFullProcessImageNameW/);
  assert.match(nsh, /shell32::IsUserAnAdmin/);
  assert.match(nsh, /ExecShellWait "runas"/);
  assert.match(nsh, /!macro P2PCLI_WRITE_CONSOLE_ERR/);
  assert.doesNotMatch(nsh, /!insertmacro\s+WriteErrorToConsole\b/);
  assert.match(nsh, /\$\{__COUNTER__\}/);
  assert.doesNotMatch(nsh, /\$\{__LINE__\}/);
  assert.doesNotMatch(nsh, /\/IM\s+psmux\.exe/i);
  assert.doesNotMatch(nsh, /\/IM\s+p2pcli-app\.exe/i);
});

test("Startup COM isolation, update restart visibility, and launcher protocol guards remain intact", () => {
  const updateRs = read("app/src-tauri/src/update.rs");
  assert.match(updateRs, /crate::restart_show_window\(app\)/);
  assert.doesNotMatch(updateRs, /\bapp\.restart\(\)/);
  assert.match(updateRs, /\.on_before_exit\(/);
  assert.match(updateRs, /crate::cleanup_before_exit\(/);
  assert.match(updateRs, /Local\\P2PCLI-UpdateExit-/);
  assert.match(updateRs, /S:\(ML;;NW;;;ME\)/);
  assert.match(updateRs, /ResetEvent\(/);

  const terminalView = read("app/src/TerminalView.tsx");
  assert.match(terminalView, /if\s*\(isTerminalProtocolReply\(d\)\)/);

  const launchersRs = read("crates/core/src/launchers.rs");
  assert.match(launchersRs, /#\[cfg\(windows\)\][\s\S]*?; exit 0"/);

  const libRs = read("app/src-tauri/src/lib.rs");
  const setupBlock = libRs.match(/\.setup\(\|app\|[\s\S]*?\.invoke_handler\(/);
  assert.ok(setupBlock, ".setup block not found");
  assert.match(setupBlock[0], /p2pcli_screen::set_win_mic_device\(/);
  assert.doesNotMatch(setupBlock[0], /p2pcli_screen::win_mic_select\(/);
  assert.match(setupBlock[0], /update::start_installer_exit_listener\(/);
});

test("Canary channel isolation, updater config, and prerelease workflow contracts", () => {
  const canaryConf = JSON.parse(read("app/src-tauri/tauri.canary.conf.json"));
  assert.equal(canaryConf.productName, "P2PCLI Canary");
  assert.equal(canaryConf.identifier, "io.github.ilovebinglu.p2pcli.canary");
  assert.equal(canaryConf.app?.windows, undefined);
  assert.deepEqual(canaryConf.plugins?.updater?.endpoints, [
    "https://github.com/ILoveBingLu/P2PCLI/releases/download/canary/latest.json",
  ]);
  for (const iconRel of canaryConf.bundle?.icon ?? []) {
    assert.ok(fs.existsSync(path.join(root, "app/src-tauri", iconRel)), `Missing canary icon: ${iconRel}`);
  }
  assert.ok(fs.existsSync(path.join(root, "app/src-tauri/icons/canary/tray-template.png")));

  const channelRs = read("crates/core/src/channel.rs");
  assert.match(channelRs, /option_env!\("P2PCLI_CHANNEL"\)/);
  assert.match(channelRs, /io\.github\.ilovebinglu\.p2pcli\.canary/);
  assert.match(channelRs, /P2PCLICanaryService/);
  assert.match(channelRs, /p2pcli-canary-service-ctl/);

  const libRs = read("app/src-tauri/src/lib.rs");
  assert.match(libRs, /should_auto_install_global_entries/);
  assert.match(libRs, /if !canary \{\s*ssh::refresh\(&dir\);/);

  const workflow = read(".github/workflows/canary-release.yml");
  assert.match(workflow, /--prerelease/);
  assert.match(workflow, /--latest=false/);
  assert.doesNotMatch(workflow, /--latest\b(?!\s*=false)/);
});

test("v0.1.37 web-window & wallpaper cross-version contracts and stable wording", () => {
  const openWebWin = read("app/src/components/OpenWebWindowDialog.tsx");
  assert.doesNotMatch(openWebWin, /canary/i);
  assert.match(openWebWin, /对方的 P2PCLI 版本较旧，不支持远程网页窗口，请更新对方的 P2PCLI/);

  const protoRs = read("crates/core/src/proto.rs");
  const capsBlock = protoRs.match(/pub const HOST_CAPABILITIES:[^;]+;/);
  assert.ok(capsBlock, "HOST_CAPABILITIES not found");
  assert.match(capsBlock[0], /WEB_WINDOW_V1/);

  const hostRs = read("crates/core/src/host.rs");
  assert.match(hostRs, /HOST_CAPABILITIES\.contains\(&capability\)/);

  const apiTs = read("app/src/api.ts");
  assert.match(apiTs, /function normalizeScreenSettingsView[\s\S]*?wallpaper_share:\s*s\.wallpaper_share \?\? true/);

  const libRs = read("app/src-tauri/src/lib.rs");
  assert.match(libRs, /#\[serde\(default\)\]\s*pub\(crate\)\s+wallpaper_share_off:\s*bool/);

  const webWinRs = read("app/src-tauri/src/web_window.rs");
  assert.match(webWinRs, /#\[cfg\(desktop\)\]/);
  assert.match(webWinRs, /#\[cfg\(mobile\)\][\s\S]*?web_window_status/);
  assert.match(webWinRs, /#\[cfg\(mobile\)\][\s\S]*?web_window_start/);
  assert.match(webWinRs, /#\[cfg\(mobile\)\][\s\S]*?web_window_stop/);
});
