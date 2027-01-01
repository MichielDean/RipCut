import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import App from "./App";
import Pill from "./Pill";
import Panel from "./Panel";
import "./index.css";

// Windows WebView2 renders transparent windows as black: mark the OS so
// the bezel paints solid there, translucent on macOS. The pill's main
// window shares the fact; its own view reads `mac`/`win` for its
// transparent-window surfaces (Linux stays opaque).
if (navigator.userAgent.includes("Windows")) {
  document.body.classList.add("win");
}
if (navigator.userAgent.includes("Macintosh")) {
  document.body.classList.add("mac");
}

// The pill webview's body paints nothing (its window is Rust-created and
// only shown during takes); the stylesheet keys off this class.
if (getCurrentWebviewWindow().label === "pill") {
  document.body.classList.add("pill");
}

// The dictation history panel (ticket #200) is its own windowed view.
if (getCurrentWebviewWindow().label === "panel") {
  document.body.classList.add("panel");
}

// The dictation pill is its own window with its own view (decision #186);
// everything else stays the bezel/settings App.
const label = getCurrentWebviewWindow().label;
const root =
  label === "pill"
    ? React.createElement(Pill)
    : label === "panel"
      ? React.createElement(Panel)
      : React.createElement(
          React.StrictMode,
          null,
          React.createElement(App),
        );

ReactDOM.createRoot(document.getElementById("root")!).render(root);
