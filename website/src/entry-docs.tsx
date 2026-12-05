import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "./site.css";
import { Docs } from "./docs/Docs";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Docs />
  </StrictMode>,
);
