import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

interface Settings {
  hotkey: string;
  hotkey_prev: string;
  hotkey_next: string;
  history_limit: number;
  skip_empty: boolean;
  start_minimized: boolean;
  move_pasted_to_top: boolean;
}

export default function SettingsPage() {
  const [hotkey, setHotkey] = useState("Ctrl+Shift+V");
  const [hotkeyPrev, setHotkeyPrev] = useState("Ctrl+Shift+Left");
  const [hotkeyNext, setHotkeyNext] = useState("Ctrl+Shift+Right");
  const [historyLimit, setHistoryLimit] = useState(100);
  const [startMinimized, setStartMinimized] = useState(false);
  const [movePastedToTop, setMovePastedToTop] = useState(true);
  const [status, setStatus] = useState("");

  useEffect(() => {
    document.body.classList.add("settings-open");
    return () => document.body.classList.remove("settings-open");
  }, []);

  useEffect(() => {
    invoke<Settings>("get_settings")
      .then((s) => {
        setHotkey(s.hotkey);
        setHotkeyPrev(s.hotkey_prev);
        setHotkeyNext(s.hotkey_next);
        setHistoryLimit(s.history_limit);
        setStartMinimized(s.start_minimized);
        setMovePastedToTop(s.move_pasted_to_top);
      })
      .catch(() => setStatus("failed to load settings"));
  }, []);

  const save = async () => {
    try {
      const updated = await invoke<Settings>("update_settings", {
        newHotkey: hotkey,
        newHotkeyPrev: hotkeyPrev,
        newHotkeyNext: hotkeyNext,
        newHistoryLimit: historyLimit,
        newStartMinimized: startMinimized,
        newMovePastedToTop: movePastedToTop,
      });
      setHotkey(updated.hotkey);
      setHistoryLimit(updated.history_limit);
      setStatus("saved");
    } catch (error) {
      setStatus(String(error));
    }
  };

  return (
    <div className="settings">
      <div className="settings-header"><h2>RipCut Settings</h2></div>
      <div className="fields">

      <label>
        Paste hotkey <span className="hint">(applies immediately)</span>
        <input
          value={hotkey}
          onChange={(e) => setHotkey(e.target.value)}
          placeholder="Ctrl+Alt+B"
        />
      </label>

      <label>
        Walk-back hotkey <span className="hint">(applies immediately)</span>
        <input
          value={hotkeyPrev}
          onChange={(e) => setHotkeyPrev(e.target.value)}
          placeholder="Ctrl+Shift+Left"
        />
      </label>

      <label>
        Walk-forward hotkey <span className="hint">(applies immediately)</span>
        <input
          value={hotkeyNext}
          onChange={(e) => setHotkeyNext(e.target.value)}
          placeholder="Ctrl+Shift+Right"
        />
      </label>

      <label>
        History depth
        <input
          type="number"
          min={10}
          max={1000}
          value={historyLimit}
          onChange={(e) => setHistoryLimit(Number(e.target.value))}
        />
      </label>

      <label className="check">
        <input
          type="checkbox"
          checked={startMinimized}
          onChange={(e) => setStartMinimized(e.target.checked)}
        />
        Start minimized (bezel hidden; tray icon only)
      </label>

      <label className="check">
        <input
          type="checkbox"
          checked={movePastedToTop}
          onChange={(e) => setMovePastedToTop(e.target.checked)}
        />
        Move pasted item to top of history
      </label>
      </div>
      <div className="actions">
        <button onClick={save}>Save</button>
        {status && <div className="status">{status}</div>}
      </div>
    </div>
  );
}
