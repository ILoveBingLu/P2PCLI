// 终端分屏布局（app/src/lib/paneLayout.ts）的规则：拆开、挪动、合并、比例、落点
import assert from "node:assert/strict";
import { test } from "node:test";

import {
  MAX_GROUPS, activate, dividers, groupOf, groups, moveTo, normalize, rects, setRatio, singleGroup, splitWith, zoneAt,
} from "../app/src/lib/paneLayout.ts";

const ids = (node) => groups(node).map((g) => g.tabs);

test("新开的标签放进最近操作的那一块，关掉的拿掉，空了的块合并", () => {
  let l = normalize(singleGroup(1), [1, 2, 3], null);
  assert.deepEqual(ids(l), [[1, 2, 3]]);
  assert.equal(groups(l)[0].active, 3);
  l = splitWith(l, 1, "right", 3, 2);
  assert.deepEqual(ids(l), [[1, 2], [3]]);
  // 新标签进第 2 块
  l = normalize(l, [1, 2, 3, 4], 2);
  assert.deepEqual(ids(l), [[1, 2], [3, 4]]);
  // 第 2 块的标签都关了：合并回一块
  l = normalize(l, [1, 2], 2);
  assert.equal(groups(l).length, 1);
  assert.deepEqual(ids(l), [[1, 2]]);
});

test("拖到一边拆开：方向和先后对；一块只剩这一个标签时拆不了；最多 4 块", () => {
  let l = normalize(singleGroup(1), [1, 2, 3, 4, 5], null);
  const left = splitWith(l, 1, "left", 5, 2);
  assert.equal(left.kind, "split");
  assert.equal(left.dir, "row");
  assert.deepEqual(ids(left), [[5], [1, 2, 3, 4]]);
  const bottom = splitWith(l, 1, "bottom", 5, 2);
  assert.equal(bottom.dir, "col");
  assert.deepEqual(ids(bottom), [[1, 2, 3, 4], [5]]);
  // 自己这块只剩自己：原样
  const one = normalize(singleGroup(1), [1], null);
  assert.equal(splitWith(one, 1, "right", 1, 2), one);
  l = splitWith(l, 1, "right", 5, 2);
  l = splitWith(l, 1, "bottom", 4, 3);
  l = splitWith(l, 2, "bottom", 3, 4);
  assert.equal(groups(l).length, MAX_GROUPS);
  assert.equal(splitWith(l, 1, "right", 2, 5), l);
});

test("挪到别的块：从原来那块拿走、显示它；原来那块空了就合并", () => {
  let l = normalize(singleGroup(1), [1, 2, 3], null);
  l = splitWith(l, 1, "right", 3, 2);
  l = moveTo(l, 1, 2, 0);
  assert.deepEqual(ids(l), [[2], [1, 3]]);
  assert.equal(groupOf(l, 1).active, 1);
  l = moveTo(l, 2, 2);
  assert.equal(groups(l).length, 1);
  assert.deepEqual(ids(l), [[1, 3, 2]]);
  // 同一块里换位置
  l = moveTo(l, 2, groups(l)[0].id, 0);
  assert.deepEqual(ids(l), [[2, 1, 3]]);
});

test("位置和分隔线：比例换算、拖分隔线有上下限", () => {
  let l = normalize(singleGroup(1), [1, 2], null);
  l = splitWith(l, 1, "right", 2, 2);
  let r = rects(l);
  assert.deepEqual(r.get(1), { x: 0, y: 0, w: 0.5, h: 1 });
  assert.deepEqual(r.get(2), { x: 0.5, y: 0, w: 0.5, h: 1 });
  const [d] = dividers(l);
  assert.equal(d.path, "");
  l = setRatio(l, d.path, 0.95);
  assert.equal(l.ratio, 0.85);
  l = setRatio(l, d.path, 0.3);
  r = rects(l);
  assert.equal(r.get(1).w, 0.3);
  // 切到某个标签：它那一块显示它
  const one = normalize(singleGroup(1), [1, 2, 3], null);
  assert.equal(groups(activate(one, 1))[0].active, 1);
});

test("落点：边上四分之一是拆开，中间是挪进去；不能拆时都算中间", () => {
  const box = { left: 0, top: 0, width: 400, height: 200 };
  assert.equal(zoneAt(box, 10, 100, true), "left");
  assert.equal(zoneAt(box, 390, 100, true), "right");
  assert.equal(zoneAt(box, 200, 10, true), "top");
  assert.equal(zoneAt(box, 200, 190, true), "bottom");
  assert.equal(zoneAt(box, 200, 100, true), "center");
  assert.equal(zoneAt(box, 10, 100, false), "center");
});
