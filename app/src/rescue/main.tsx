import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./rescue.css";
import { initTheme } from "@/lib/theme";
import { RescueApp } from "./RescueApp";

// 和软件同一套配色，固定暗色
initTheme({ forceDark: true });

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <RescueApp />
  </StrictMode>,
);
