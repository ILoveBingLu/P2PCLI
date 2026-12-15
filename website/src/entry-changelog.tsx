import { StrictMode } from "react";
import { createRoot, hydrateRoot } from "react-dom/client";
import "./site.css";
import { Changelog } from "./changelog/Changelog";
import type { RawRelease } from "./changelog/parse";

// 构建时预渲染过（website/build.mjs）：数据跟着页面一起来，接管现成的 HTML；开发时没有就去拿 changelog-data.json
const root = document.getElementById("root")!;
const embedded = document.getElementById("changelog-data")?.textContent;
const render = (data: RawRelease[]) => {
  const app = (
    <StrictMode>
      <Changelog initial={data} />
    </StrictMode>
  );
  if (root.firstElementChild) hydrateRoot(root, app);
  else createRoot(root).render(app);
};
if (embedded) render(JSON.parse(embedded));
else
  fetch("/changelog-data.json")
    .then((r) => (r.ok ? r.json() : []))
    .then(render, () => render([]));
