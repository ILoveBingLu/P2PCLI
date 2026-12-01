import assert from "node:assert/strict";
import { test } from "node:test";
import {
  isConnectTicket,
  normalizeConnectTicket,
  parseConnectTicketPreview,
} from "../app/src/lib/connectTicket.ts";
import { pickScreenDropZone } from "../app/src/lib/screenDropZone.ts";
import {
  dedupePullPaths,
  joinRemotePath,
  resolveUploadTargetDir,
  toggleTreeSelection,
} from "../app/src/lib/editorTransfers.ts";

test("connect ticket recognition, normalization, and preview parsing", () => {
  const sample =
    "  p2pcli://connect?id=abcdef123456&hints=192.168.1.10:7788,[240e::1]:7788&code=123456789&v=1  ";
  assert.equal(isConnectTicket(sample), true);
  assert.equal(isConnectTicket("123456789"), false);
  assert.equal(normalizeConnectTicket(sample), sample.trim());

  const parsed = parseConnectTicketPreview(sample);
  assert.deepEqual(parsed, {
    endpointId: "abcdef123456",
    hintsCount: 2,
    code: "123456789",
  });
  assert.equal(parseConnectTicketPreview("p2pcli://connect?v=1"), null);
  assert.equal(parseConnectTicketPreview("https://example.com"), null);
});

test("screen drop zone maps physical cursor coordinates across DPR to inbox vs focus", () => {
  // 1000px logical window at 2x Retina DPR => midpoint at 1000 physical pixels
  assert.equal(pickScreenDropZone(999, 1000, 2), "inbox");
  assert.equal(pickScreenDropZone(1000, 1000, 2), "focus");
  assert.equal(pickScreenDropZone(1500, 1000, 2), "focus");
  assert.equal(pickScreenDropZone(undefined, 1000, 2), "inbox");
  assert.equal(pickScreenDropZone(100, 0, 1), "inbox");
});

test("remote editor upload target resolution supports Posix and Windows paths", () => {
  assert.equal(resolveUploadTargetDir(null, "/home/me/proj"), "/home/me/proj");
  assert.equal(
    resolveUploadTargetDir({ path: "/home/me/proj/src", isDir: true }, "/home/me/proj"),
    "/home/me/proj/src",
  );
  assert.equal(
    resolveUploadTargetDir({ path: "/home/me/proj/src/main.rs", isDir: false }, "/home/me/proj"),
    "/home/me/proj/src",
  );
  assert.equal(
    resolveUploadTargetDir({ path: "C:\\Work\\src\\app.ts", isDir: false }, "C:\\Work"),
    "C:\\Work\\src",
  );
  assert.equal(joinRemotePath("C:\\Work\\src", "util.ts"), "C:\\Work\\src\\util.ts");
  assert.equal(joinRemotePath("/home/me/proj", "README.md"), "/home/me/proj/README.md");
});

test("remote editor multi-selection and ancestor Pull deduplication", () => {
  const order = [
    "/repo/a.txt",
    "/repo/src",
    "/repo/src/lib.rs",
    "/repo/src/sub",
    "/repo/src/sub/mod.rs",
    "/repo/b.txt",
  ];
  let sel = toggleTreeSelection([], "/repo/src", order, {});
  assert.deepEqual(sel, { selected: ["/repo/src"], anchor: "/repo/src" });

  sel = toggleTreeSelection(sel.selected, "/repo/b.txt", order, { multi: true });
  assert.deepEqual(sel.selected, ["/repo/src", "/repo/b.txt"]);

  const ranged = toggleTreeSelection(sel.selected, "/repo/src/sub/mod.rs", order, {
    range: true,
    anchor: "/repo/src",
  });
  assert.deepEqual(ranged.selected, [
    "/repo/src",
    "/repo/src/lib.rs",
    "/repo/src/sub",
    "/repo/src/sub/mod.rs",
  ]);

  assert.deepEqual(
    dedupePullPaths([
      "/repo/src/sub/mod.rs",
      "/repo/src",
      "/repo/b.txt",
      "/repo/src/lib.rs",
    ]),
    ["/repo/src", "/repo/b.txt"],
  );
  assert.deepEqual(
    dedupePullPaths(["C:\\Work\\Src\\a.ts", "c:\\work\\src", "C:\\Work\\Other\\b.ts"]),
    ["c:\\work\\src", "C:\\Work\\Other\\b.ts"],
  );
});
