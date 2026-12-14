import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { commands } from "./commands";
import HotkeyInput from "./HotkeyInput";

interface Settings {
  hotkey: string;
  hotkey_prev: string;
  hotkey_next: string;
  history_limit: number;
  start_minimized: boolean;
  move_pasted_to_top: boolean;
}

interface Draft {
  hotkeys: { hotkey: string; hotkey_prev: string; hotkey_next: string };
  historyLimit: number;
  startMinimized: boolean;
  movePastedToTop: boolean;
}

// The three hotkey rows differ only in label and settings field.
const HOTKEY_ROWS: Array<[string, keyof Draft["hotkeys"]]> = [
  ["Paste hotkey", "hotkey"],
  ["Walk-back hotkey", "hotkey_prev"],
  ["Walk-forward hotkey", "hotkey_next"],
];

export default function SettingsPage() {
  const [draft, setDraft] = useState<Draft>({
    hotkeys: { hotkey: "Ctrl+Shift+V", hotkey_prev: "Ctrl+Shift+Left", hotkey_next: "Ctrl+Shift+Right" },
    historyLimit: 100,
    startMinimized: false,
    movePastedToTop: true,
  });
  const [status, setStatus] = useState("");
  const [updateStatus, setUpdateStatus] = useState("");

  useEffect(() => {
    document.body.classList.add("settings-open");
    return () => document.body.classList.remove("settings-open");
  }, []);

  useEffect(() => {
    invoke<Settings>(commands.getSettings)
      .then((s) =>
        setDraft({
          hotkeys: { hotkey: s.hotkey, hotkey_prev: s.hotkey_prev, hotkey_next: s.hotkey_next },
          historyLimit: s.history_limit,
          startMinimized: s.start_minimized,
          movePastedToTop: s.move_pasted_to_top,
        }),
      )
      .catch(() => setStatus("failed to load settings"));
  }, []);

  const checkUpdate = async () => {
    setUpdateStatus("Checking for updates…");
    try {
      const version = await invoke<string>(commands.checkUpdate);
      if (version) {
        setUpdateStatus(
          `Version ${version} available — installing now. The app will restart.`,
        );
        await invoke(commands.installUpdate);
      } else {
        setUpdateStatus("RipCut is up to date.");
      }
    } catch (error) {
      setUpdateStatus(`Update check failed: ${String(error)}`);
    }
  };

  const save = async () => {
    try {
      const { hotkeys, historyLimit, startMinimized, movePastedToTop } = draft;
      const updated = await invoke<Settings>(commands.updateSettings, {
        patch: {
          hotkey: hotkeys.hotkey,
          hotkey_prev: hotkeys.hotkey_prev,
          hotkey_next: hotkeys.hotkey_next,
          history_limit: historyLimit,
          start_minimized: startMinimized,
          move_pasted_to_top: movePastedToTop,
        },
      });
      setDraft({ ...draft, hotkeys: { ...hotkeys, hotkey: updated.hotkey }, historyLimit: updated.history_limit });
      setStatus("saved");
    } catch (error) {
      setStatus(String(error));
    }
  };

  return (
    <div className="settings">
      <div className="settings-header"><h2>RipCut Settings</h2></div>
      <div className="fields">

      {HOTKEY_ROWS.map(([label, field]) => (
        <label key={field}>
          {label} <span className="hint">(applies immediately)</span>
          <HotkeyInput
            label={label}
            value={draft.hotkeys[field]}
            onCommit={(v) => setDraft((d) => ({ ...d, hotkeys: { ...d.hotkeys, [field]: v } }))}
          />
        </label>
      ))}

      <label>
        History depth
        <input
          type="number"
          min={10}
          max={1000}
          value={draft.historyLimit}
          onChange={(e) => setDraft((d) => ({ ...d, historyLimit: Number(e.target.value) }))}
        />
      </label>

      <label className="check">
        <input
          type="checkbox"
          checked={draft.startMinimized}
          onChange={(e) => setDraft((d) => ({ ...d, startMinimized: e.target.checked }))}
        />
        Start minimized (bezel hidden; tray icon only)
      </label>

      <label className="check">
        <input
          type="checkbox"
          checked={draft.movePastedToTop}
          onChange={(e) => setDraft((d) => ({ ...d, movePastedToTop: e.target.checked }))}
        />
        Move pasted item to top of history
      </label>

      <label className="check">
        <button onClick={checkUpdate}>Check for updates</button>
        {updateStatus && <div className="status">{updateStatus}</div>}
      </label>
      </div>
      <div className="actions">
        <button onClick={save}>Save</button>
        {status && <div className="status">{status}</div>}
      </div>
    </div>
  );
}
