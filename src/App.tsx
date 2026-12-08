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
  const selection = view?.selection ?? -1;

  return (
    <div className={tinted ? "bezel bezel-favorites" : "bezel"}>
      <div className="bezel-title" data-tauri-drag-region>
        <span className="bezel-title-name">RipCut</span>
        <span className="bezel-title-store">
          {tinted ? " ★ favorites" : " history"}
        </span>
      </div>
      {items.length === 0 ? (
        <div className="bezel-empty">Copy something — it will show up here.</div>
      ) : (
        <ul className="bezel-list">
          {items.map((item, index) => (
            <li
              key={`${index}-${item.content.slice(0, 32)}`}
              className={index === selection ? "bezel-item selected" : "bezel-item"}
            >
              <span className="bezel-pos">{index < 9 ? index + 1 : 0}</span>
              <span className="bezel-text">{item.content}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
