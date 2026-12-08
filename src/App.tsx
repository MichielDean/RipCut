import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@tauri-apps/api/core";
import type { HistoryItem } from "./types";

/**
 * The Bezel: a semi-transparent overlay showing clipboard history.
 * Rust drives the lifecycle:
 *   "bezel-show"    → reset selection to the newest item, we're visible
 *   "bezel-cycle"   → step backward one position
 *   "bezel-hide"    → cancel without pasting
 *   "paste-selected"→ the modifier chord was released; paste the selection
 *   "history-updated" → new items arrived while the bezel is open
 */
export default function App() {
  const [items, setItems] = useState<HistoryItem[]>([]);
  const [selection, setSelection] = useState(0);
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    const unlisteners: Array<() => void> = [];

    const wire = async () => {
      unlisteners.push(
        await listen<HistoryItem[]>("history-updated", (event) => {
          setItems(event.payload ?? []);
        }),
      );
      unlisteners.push(
        await listen("bezel-show", (event) => {
          const initial = (event as unknown as { payload?: HistoryItem[] }).payload;
          if (Array.isArray(initial)) setItems(initial);
          setSelection(0);
          setVisible(true);
        }),
      );
      unlisteners.push(
        await listen("bezel-cycle", () => {
          setSelection((current) => {
            const next = current + 1;
            if (next >= items.length) return current;
            return next;
          });
        }),
      );
      unlisteners.push(
        await listen("bezel-hide", () => {
          setVisible(false);
        }),
      );
      unlisteners.push(
        await listen("paste-selected", () => {
          setVisible(false);
        }),
      );

      // Pull initial history on load
      const history = await invoke<HistoryItem[]>("get_history");
      setItems(history);
    };
    wire();

    return () => unlisteners.forEach((off) => off());
    // items is read inside bezel-cycle; keep it fresh without re-adding listeners
  }, [items.length]);

  // Number keys 1-9/0 jump to that position, like Flycut
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!visible) return;
      if (event.key === "Escape") {
        setVisible(false);
        return;
      }
      const digit = Number(event.key);
      if (!Number.isNaN(digit) && digit > 0) {
        const position = digit === 0 ? 9 : digit - 1;
        setSelection(position);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [visible]);

  if (!visible) return null;

  return (
    <div className="bezel">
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
    </div>
  );
}
