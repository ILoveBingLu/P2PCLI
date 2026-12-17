import assert from "node:assert/strict";
import test from "node:test";
import {
  decodeDeviceId,
  deviceFileName,
  deviceIdFromFileName,
  deviceIdFromFolderName,
  encodeDeviceId,
  folderDeviceName,
  folderFile,
  folderMetaName,
  githubDevicePath,
  githubMetaPath,
} from "./layout.ts";

const ID = "0123456789abcdef".repeat(4);

test("GitHub 里的路径：p2pcli-sync/v1/<设备 id>.json.enc 和 meta.json", () => {
  assert.equal(githubMetaPath(), "p2pcli-sync/v1/meta.json");
  assert.equal(githubDevicePath(ID), `p2pcli-sync/v1/${ID}.json.enc`);
});

test("同步盘文件夹里平铺，用前缀区分", () => {
  assert.equal(folderMetaName(), "p2pcli-sync-v1.meta.json");
  assert.equal(folderDeviceName(ID), `p2pcli-sync-v1.${ID}.json.enc`);
  assert.equal(deviceIdFromFolderName(folderDeviceName(ID)), ID);
  assert.equal(deviceIdFromFolderName(folderMetaName()), null);
  assert.equal(deviceIdFromFolderName("别的文件.txt"), null);
});

test("设备文件名和 id 互转", () => {
  assert.equal(deviceFileName(ID), `${ID}.json.enc`);
  assert.equal(deviceIdFromFileName(`${ID}.json.enc`), ID);
  assert.equal(deviceIdFromFileName("meta.json"), null);
});

test("id 里有不能进文件名的字符时编码，能还原", () => {
  for (const id of ["a/b", "有中文", "x:y\\z", "~tilde"]) {
    const enc = encodeDeviceId(id);
    assert.match(enc, /^~[A-Za-z0-9_-]+$/);
    assert.equal(decodeDeviceId(enc), id);
  }
});

test("文件夹路径拼接：分隔符跟着路径走，末尾斜杠去掉", () => {
  assert.equal(folderFile("~/Dropbox/同步/", "a.json"), "~/Dropbox/同步/a.json");
  assert.equal(folderFile("C:\\Users\\me\\OneDrive\\同步\\", "a.json"), "C:\\Users\\me\\OneDrive\\同步\\a.json");
  assert.equal(folderFile("/", "a.json"), "/a.json");
});
