import assert from "node:assert/strict";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

test("fleet version UI mounts cleanly and respects HeroUI v3 & privacy boundaries", () => {
  const about = readFileSync(path.join(root, "app/src/components/AboutPanel.tsx"), "utf8");
  assert.match(about, /FleetVersionSection/);

  const island = readFileSync(path.join(root, "app/src/components/DynamicIsland.tsx"), "utf8");
  assert.match(island, /peerNotice/);
  assert.match(island, /versionSync|openUrl|check/);

  const updater = readFileSync(path.join(root, "app/src/components/useUpdater.ts"), "utf8");
  assert.match(updater, /version_update_notified/);
  assert.match(updater, /version-sync-changed/);

  for (const rel of [
    "app/src/components/FleetVersionSection.tsx",
    "app/src/modules/externalSync/PeerWhitelistSection.tsx",
  ]) {
    const src = readFileSync(path.join(root, rel), "utf8");
    // HeroUI v3 Switch 不使用 isDisabled 属性
    assert.equal(
      /<Switch\b[^>]*isDisabled/.test(src),
      false,
      `${rel} must not pass isDisabled on HeroUI Switch`,
    );
    // 不直接渲染未门控的 AlertDialog 挂载整棵隐藏对话框
    assert.equal(
      src.includes("<AlertDialog"),
      false,
      `${rel} must not use unguarded AlertDialog`,
    );
  }
});

test("version_sync gates reqwest and HTTP archives strictly behind host feature", () => {
  const rs = readFileSync(path.join(root, "crates/core/src/version_sync.rs"), "utf8");
  const firstReqwest = rs.indexOf("reqwest");
  assert.notEqual(firstReqwest, -1);
  // 确认前面存在 #[cfg(feature = "host")]
  const sliceBefore = rs.slice(0, firstReqwest);
  assert.match(sliceBefore, /#\[cfg\(feature = "host"\)\]/);
  // 确认仅支持官方 SHA256SUMS 校验且不传递任意下载地址字段
  assert.match(rs, /SHA256SUMS/);
  assert.equal(rs.includes("download_url"), false);
});

test("optional external_sync panel stays code-split out of main index bundle", () => {
  const assetsDir = path.join(root, "app/dist/assets");
  assert.equal(
    existsSync(assetsDir),
    true,
    "app/dist/assets must exist (run pnpm run build:web first)",
  );
  const files = readdirSync(assetsDir);
  const indexBundles = files.filter((f) => /^index-.*\.js$/.test(f));
  const extSyncChunks = files.filter((f) => /^ExternalSyncPanel-.*\.js$/.test(f));
  assert.ok(indexBundles.length >= 1, "main index bundle missing");
  assert.ok(extSyncChunks.length >= 1, "ExternalSyncPanel lazy chunk missing");

  const indexJs = readFileSync(path.join(assetsDir, indexBundles[0]), "utf8");
  assert.equal(
    indexJs.includes("检测白名单版本"),
    false,
    "PeerWhitelistSection strings must not bloat main index bundle",
  );
});

test("remote_update restricts exec fallback to official GitHub Releases and SHA256SUMS", () => {
  const rs = readFileSync(path.join(root, "crates/core/src/remote_update.rs"), "utf8");
  assert.match(rs, /OFFICIAL_RELEASE_PREFIX/);
  assert.match(rs, /https:\/\/github\.com\/ILoveBingLu\/P2PCLI\/releases\/download\//);
  assert.match(rs, /SHA256SUMS/);
  assert.match(rs, /AbandonProcessGroup/);

  const vsRs = readFileSync(path.join(root, "crates/core/src/version_sync.rs"), "utf8");
  assert.match(vsRs, /AutoApply/);
  assert.match(vsRs, /UpdateNoticePolicy/);

  const fleetUi = readFileSync(
    path.join(root, "app/src/components/FleetVersionSection.tsx"),
    "utf8",
  );
  assert.match(fleetUi, /versionSyncRemoteUpdate/);
  assert.match(fleetUi, /auto_apply/);
});
