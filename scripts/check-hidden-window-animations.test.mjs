import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { markHiddenWindow } from "../app/src/lib/hiddenWindow.ts";

const css = readFileSync(new URL("../app/src/styles.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const squash = (s) => s.replace(/\s+/g, " ").trim();

test("styles.css 里每个循环动画在窗口藏起来时都会停", () => {
  const stopped = squash([...css.matchAll(/([^{}]+)\{\s*animation: none !important;\s*\}/g)]
    .map((m) => m[1]).filter((s) => s.includes("[data-hidden]")).join(","));
  assert.ok(stopped, "没找到 data-hidden 那一条");
  const loops = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter((m) => /animation:[^;]*\binfinite\b/.test(m[2]));
  assert.ok(loops.length >= 8, `只认出 ${loops.length} 个循环动画，是不是写法变了`);
  for (const [, selectors] of loops)
    for (const selector of selectors.split(",").map(squash))
      assert.ok(stopped.includes(selector), `${selector} 是循环动画，没加到 html[data-hidden] 那一条里`);
});

test("data-hidden 跟着窗口藏起来、露出来走", () => {
  const attrs = new Set();
  let notify = () => {};
  const doc = {
    hidden: false,
    documentElement: { toggleAttribute: (name, on) => { if (on) attrs.add(name); else attrs.delete(name); } },
    addEventListener: (type, fn) => { if (type === "visibilitychange") notify = fn; },
  };
  markHiddenWindow(doc);
  assert.equal(attrs.has("data-hidden"), false);
  doc.hidden = true; notify();
  assert.equal(attrs.has("data-hidden"), true);
  doc.hidden = false; notify();
  assert.equal(attrs.has("data-hidden"), false);
});
