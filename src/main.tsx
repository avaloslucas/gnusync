import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { applyInitialUiScale } from "./hooks/useUiScale";
import "./styles/index.css";

applyInitialUiScale();

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
);
