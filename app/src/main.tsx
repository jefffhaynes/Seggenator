import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";
import "./views/pages.css";
import "./theme";

// Interest invokers (hover tooltips) are native in Chromium; load the polyfill elsewhere.
if (!("interestForElement" in HTMLButtonElement.prototype)) {
  void import("interestfor");
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
