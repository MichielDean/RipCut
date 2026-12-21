import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { commands } from "./commands";
import HotkeyInput from "./HotkeyInput";

interface ExclusionRuleInput {
  pattern: string;
  process?: string | null;
}

interface Settings {
  hotkey: string;
  hotkey_prev: string;
  hotkey_next: string;
  history_limit: number;
  cancel_key: string;
  start_minimized: boolean;
  move_pasted_to_top: boolean;
  exclusions: ExclusionRuleInput[];
}

// The draft mirrors the settings fields (snake_case on both sides), so no
// field-by-field conversion runs between load and save.
interface Draft {
  hotkey: string;
  hotkey_prev: string;
  hotkey_next: string;
  history_limit: number;
  cancel_key: string;
  start_minimized: boolean;
  move_pasted_to_top: boolean;
  exclusionsText: string;
}

// The three hotkey rows differ only in label and settings field.
const HOTKEY_ROWS: Array<[string, "hotkey" | "hotkey_prev" | "hotkey_next"]> = [
  ["Paste hotkey", "hotkey"],
  ["Walk-back hotkey", "hotkey_prev"],
  ["Walk-forward hotkey", "hotkey_next"],
];

// The two toggle rows differ only in settings field and label.
const CHECK_ROWS: Array<["start_minimized" | "move_pasted_to_top", string]> = [
  ["start_minimized", "Start minimized (bezel hidden; tray icon only)"],
  ["move_pasted_to_top", "Move pasted item to top of history"],
];

// One exclusion rule per editor line: `regex | process` (the process part
// optional). Empty patterns with a process scope exclude every capture
// from that process.
function exclusionsToText(rules: ExclusionRuleInput[]): string {
  return rules
    .map((rule) =>
      rule.process ? `${rule.pattern} | ${rule.process}` : rule.pattern,
    )
    .sort()
    .join("\n");
}

function textToExclusions(text: string): ExclusionRuleInput[] {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .map((line) => {
      const separator = line.indexOf("|");
      if (separator === -1) {
        return { pattern: line };
      }
      return {
        pattern: line.slice(0, separator).trim(),
        process: line.slice(separator + 1).trim() || null,
      };
    });
}

export default function SettingsPage() {
  const [draft, setDraft] = useState<Draft>({
    hotkey: "Ctrl+Shift+V",
    hotkey_prev: "Ctrl+Shift+Left",
    hotkey_next: "Ctrl+Shift+Right",
    history_limit: 100,
    start_minimized: false,
    move_pasted_to_top: true,
    cancel_key: "escape",
    exclusionsText: "",
  });
  const [status, setStatus] = useState("");
  const [updateStatus, setUpdateStatus] = useState("");
  // Launch-at-login is an OS-level registration, not a settings.json field:
  // it loads from and writes to the OS directly (applies immediately, no
  // Save needed), and the state tracks what the OS reports back.
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const [autostartPending, setAutostartPending] = useState(false);

  useEffect(() => {
    document.body.classList.add("settings-open");
    return () => document.body.classList.remove("settings-open");
  }, []);

  useEffect(() => {
    invoke<Settings>(commands.getSettings)
      .then(({ exclusions, ...loaded }) =>
        setDraft({
          ...loaded,
          exclusionsText: exclusionsToText(exclusions ?? []),
        }),
      )
      .catch(() => setStatus("failed to load settings"));
  }, []);

  useEffect(() => {
    // One retry: a transient registry/LaunchAgent read failure must not
    // lock the checkbox for the whole settings session.
    const load = () => invoke<boolean>(commands.getAutostart);
    load()
      .then(setAutostart)
      .catch(() =>
        load()
          .then(setAutostart)
          .catch(() => setAutostart(null)),
      );
  }, []);

  const toggleAutostart = async (enabled: boolean) => {
    // Reject overlapping toggles: the last-resolved write would otherwise
    // beat the last user intent.
    if (autostartPending) {
      return;
    }
    setAutostartPending(true);
    try {
      const actual = await invoke<boolean>(commands.setAutostart, { enabled });
      setAutostart(actual);
      if (actual !== enabled) {
        setStatus("launch-at-login state did not stick");
      }
    } catch (error) {
      setAutostart(!enabled);
      setStatus(`launch-at-login change failed: ${String(error)}`);
    } finally {
      setAutostartPending(false);
    }
  };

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
      const { exclusionsText, ...settings } = draft;
      const updated = await invoke<Settings>(commands.updateSettings, {
        patch: { ...settings, exclusions: textToExclusions(exclusionsText) },
      });
      setDraft({
        ...draft,
        hotkey: updated.hotkey,
        history_limit: updated.history_limit,
      });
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
            value={draft[field]}
            onCommit={(v) => setDraft((d) => ({ ...d, [field]: v }))}
          />
        </label>
      ))}

      <label>
        History depth
        <input
          type="number"
          min={10}
          max={1000}
          value={draft.history_limit}
          onChange={(e) => setDraft((d) => ({ ...d, history_limit: Number(e.target.value) }))}
        />
      </label>

      <label>
        Cancel key{" "}
        <span className="hint">(with the paste chord: closes the bezel, no paste)</span>
        <select
          value={draft.cancel_key}
          onChange={(e) => setDraft((d) => ({ ...d, cancel_key: e.target.value }))}
        >
          <option value="escape">Escape</option>
          <option value="space">Space</option>
        </select>
      </label>

      {CHECK_ROWS.map(([field, label]) => (
        <label className="check" key={field}>
          <input
            type="checkbox"
            checked={draft[field]}
            onChange={(e) => setDraft((d) => ({ ...d, [field]: e.target.checked }))}
          />
          {label}
        </label>
      ))}

      <label className="check">
        <input
          type="checkbox"
          disabled={autostart === null || autostartPending}
          checked={autostart === true}
          onChange={(e) => toggleAutostart(e.target.checked)}
        />
        Launch at system login{" "}
        {autostart === null ? (
          <span className="hint">(state unavailable)</span>
        ) : (
          <span className="hint">(applies immediately)</span>
        )}
      </label>

      <label>
        Exclusion rules
        <span className="hint">
          One per line: content regex, or <code>regex | process</code> to scope
          to a process. An empty pattern with a process excludes everything
          from that process.
        </span>
        <textarea
          className="mono"
          rows={6}
          spellCheck={false}
          placeholder={"secret-[0-9]+\n| 1Password"}
          value={draft.exclusionsText}
          onChange={(e) => setDraft((d) => ({ ...d, exclusionsText: e.target.value }))}
        />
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
