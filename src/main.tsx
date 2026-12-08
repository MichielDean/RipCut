import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";

// Windows WebView2 renders transparent windows as black: mark the OS so
// the bezel paints solid there, translucent on macOS.
if (navigator.userAgent.includes("Windows")) {
  document.body.classList.add("win");
}

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
