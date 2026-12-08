import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

interface Settings {
  hotkey: string;
  history_limit: number;
  skip_empty: boolean;
  start_minimized: boolean;
}

export default function SettingsPage() {
  const [hotkey, setHotkey] = useState("Ctrl+Shift+V");
  const [historyLimit, setHistoryLimit] = useState(100);
  const [startMinimized, setStartMinimized] = useState(false);
  const [status, setStatus] = useState("");

  useEffect(() => {
    document.body.classList.add("settings-open");
    return () => document.body.classList.remove("settings-open");
  }, []);

  useEffect(() => {
    invoke<Settings>("get_settings")
      .then((s) => {
        setHotkey(s.hotkey);
        setHistoryLimit(s.history_limit);
        setStartMinimized(s.start_minimized);
      })
      .catch(() => setStatus("failed to load settings"));
  }, []);

  const save = async () => {
    try {
      const updated = await invoke<Settings>("update_settings", {
        newHotkey: hotkey,
        newHistoryLimit: historyLimit,
        newStartMinimized: startMinimized,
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
      <h2>RipCut Settings</h2>

      <label>
        Paste hotkey <span className="hint">(applies immediately)</span>
        <input
          value={hotkey}
          onChange={(e) => setHotkey(e.target.value)}
          placeholder="Ctrl+Alt+B"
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

      <button onClick={save}>Save</button>
      {status && <div className="status">{status}</div>}
    </div>
  );
}
