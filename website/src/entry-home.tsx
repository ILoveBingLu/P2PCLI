import { StrictMode } from "react";
import { createRoot, hydrateRoot } from "react-dom/client";
import "./site.css";
import { Home } from "./home/Home";

// 构建时预渲染过（website/build.mjs）就接管现成的 HTML，开发时没有就直接渲染
const root = document.getElementById("root")!;
const app = (
  <StrictMode>
    <Home />
  </StrictMode>
);
if (root.firstElementChild) hydrateRoot(root, app);
else createRoot(root).render(app);
