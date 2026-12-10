import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { convertFileSrc } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import SettingsPage from "./Settings";
import type { HistoryItem } from "./types";

/**
 * The Bezel: a pure view of the Rust-owned store state.
 * Lifecycle events (all driven in Rust):
 *   "bezel-show"       → bezel is visible, selection reset
 *   "bezel-step"       → selection moved back one position
 *   "paste-selected"   → chord released, item pasted, bezel hides
 *   "view-updated"     → { store, items, selection } snapshot
 */
export interface StoreView {
  store: "history" | "favorites";
  items: HistoryItem[];
  selection: number;
  searching: boolean;
  query: string;
}

export default function App() {
  const [view, setView] = useState<StoreView | null>(null);
  const viewRef = useRef<StoreView | null>(null);
  viewRef.current = view;

  if (getCurrentWebviewWindow().label === "settings") {
    return <SettingsPage />;
  }

  useEffect(() => {
    // Focused bezel (mac, Flycut model): the webview owns bezel keys while
    // focused. Mapping mirrors the windows worker-tap behavior.
    const onKey = (e: KeyboardEvent) => {
      if (e.repeat) return;
      const send = (cmd: string, args?: Record<string, unknown>) => {
        e.preventDefault();
        invoke(cmd, args ?? {}).catch(() => {});
      };
      switch (e.key) {
        case "Escape":
          send("cancel_bezel");
          return;
        case "ArrowUp":
        case "ArrowRight":
          send("bezel_step", { direction: "forward" });
          return;
        case "ArrowDown":
        case "ArrowLeft":
          send("bezel_step", { direction: "back" });
          return;
        case "Enter":
          send("paste_selected");
          return;
        case "Tab":
          send("bezel_search_toggle");
          return;
        case "Backspace":
          send("bezel_search_back");
          return;
        default:
          if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
            const searching = viewRef.current?.searching === true;
            if (/[0-9]/.test(e.key) && !searching) {
              send("bezel_jump", { digit: Number(e.key) });
            } else if (searching) {
              send("bezel_search_char", { ch: e.key });
            }
          }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);


  useEffect(() => {
    const unlisteners: Array<() => void> = [];

    // Poll the Rust-owned state: deterministic under all event-bus failure modes
    const poll = setInterval(() => {
      invoke<StoreView>("get_view")
        .then((snapshot) => setView(snapshot))
        .catch(() => {});
    }, 400);

    const wire = async () => {
      unlisteners.push(
        await listen<StoreView>("view-updated", (event) => {
          setView(event.payload);
        }),
      );
      unlisteners.push(await listen("bezel-show", () => {}));
      unlisteners.push(await listen("bezel-step", () => {}));

      const initial = await invoke<StoreView>("get_view");
      setView(initial);
    };
    wire();

    return () => {
      clearInterval(poll);
      unlisteners.forEach((off) => off());
    };
  }, []);

  const tinted = view?.store === "favorites";
  const items = view?.items ?? [];
  const selected = items[view?.selection ?? 0];
  const counter = `${Math.min((view?.selection ?? 0) + 1, items.length)}/${items.length}`;

  return (
    <div className={tinted ? "bezel bezel-favorites" : "bezel"}>
      <div className="bezel-title">
        <span className="bezel-title-name">RipCut</span>
        <span className="bezel-title-store">
          {tinted ? "★ favorites" : "history"}
        </span>
        <span className="bezel-counter">{counter}</span>
      </div>
      {view?.searching ? (
        <div className="bezel-search">
          <span className="bezel-search-label">search</span>
          <span className="bezel-search-text">
            {view.query}
            <span className="bezel-cursor">▌</span>
          </span>
        </div>
      ) : null}
      {items.length === 0 ? (
        <div className="bezel-empty">
          {view?.searching
            ? "no matches"
            : "Copy something — it will show up here."}
        </div>
      ) : selected?.kind?.kind === "image" && selected.path ? (
        <div className="bezel-page bezel-image">
          <img src={convertFileSrc(selected.path)} alt="clipboard image"
               style={{ maxWidth: "100%", maxHeight: "160px" }} />
          <span className="bezel-image-size">
            {selected.kind.width}×{selected.kind.height}
          </span>
        </div>
      ) : (
        <div className="bezel-page">{selected?.content}</div>
      )}
    </div>
  );
}
