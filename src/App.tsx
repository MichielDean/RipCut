import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";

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

  useEffect(() => {
    const unlisteners: Array<() => void> = [];

    const wire = async () => {
      unlisteners.push(
        await listen<StoreView>("view-updated", (event) => {
          setView(event.payload);
        }),
      );
      unlisteners.push(
        await listen("paste-selected", () => {
          setView(null);
        }),
      );
      unlisteners.push(await listen("bezel-show", () => {}));
      unlisteners.push(await listen("bezel-step", () => {}));

      const initial = await invoke<StoreView>("get_view");
      setView(initial);
    };
    wire();

    return () => unlisteners.forEach((off) => off());
  }, []);

  if (!view || view.items.length === 0) return null;

  const tinted = view.store === "favorites";

  return (
    <div className={tinted ? "bezel bezel-favorites" : "bezel"}>
      <ul className="bezel-list">
        {view.items.map((item, index) => (
          <li
            key={`${index}-${item.content.slice(0, 32)}`}
            className={
              index === view.selection
                ? "bezel-item selected"
                : "bezel-item"
            }
          >
            <span className="bezel-pos">{index < 9 ? index + 1 : 0}</span>
            <span className="bezel-text">{item.content}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}
