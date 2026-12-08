import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import SettingsPage from "./Settings";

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
  items: { content: string }[];
  selection: number;
  searching: boolean;
  query: string;
}

export default function App() {
  const [view, setView] = useState<StoreView | null>(null);

  if (getCurrentWebviewWindow().label === "settings") {
    return <SettingsPage />;
  }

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
      ) : (
        <div className="bezel-page">{selected?.content}</div>
      )}
      <div className="bezel-hint">
        Tab search · ↑↓ walk · Enter paste · Esc close
      </div>
    </div>
  );
}
