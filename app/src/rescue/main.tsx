import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./rescue.css";
import { RescueApp } from "./RescueApp";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <RescueApp />
  </StrictMode>,
);
