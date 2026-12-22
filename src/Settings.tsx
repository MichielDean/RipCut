import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { commands } from "./commands";
import HotkeyInput from "./HotkeyInput";

// The user-resized settings window size is remembered in localStorage and
// re-applied on open, so the window opens the way the user left it. The
// tauri.conf.json entry stays the size for first launch, and
// SETTINGS_MIN_SIZE mirrors the config's minWidth/minHeight (drift between
// the two is caught by the pinned sync test in Settings.test.tsx).
const SETTINGS_SIZE_KEY = "ripcut.settings.size";
const SETTINGS_MIN_SIZE = { width: 420, height: 360 };

// Reads and validates a remembered logical size: finite numbers clamped
// into the window's minimum (rejecting, e.g. `Infinity`), or null when
// nothing usable is stored.
export function readStoredSize(raw: string | null): {
  width: number;
  height: number;
} | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw);
    if (
      typeof parsed?.width !== "number" ||
      typeof parsed?.height !== "number" ||
      !Number.isFinite(parsed.width) ||
      !Number.isFinite(parsed.height)
    ) {
      return null;
    }
    return {
      width: Math.max(SETTINGS_MIN_SIZE.width, parsed.width),
      height: Math.max(SETTINGS_MIN_SIZE.height, parsed.height),
    };
  } catch {
    return null;
  }
}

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

// Field names of the backend FieldPatch enum; the wire shape of the patch
// is `{ field, value }` — see FieldPatch in settings.rs.
type FieldPatchTag =
  | "hotkey"
  | "hotkey_prev"
  | "hotkey_next"
  | "history_limit"
  | "cancel_key"
  | "start_minimized"
  | "move_pasted_to_top"
  | "exclusions";

type FieldValue = string | number | boolean | ExclusionRuleInput[];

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
export function exclusionsToText(rules: ExclusionRuleInput[]): string {
  return rules
    .map((rule) =>
      rule.process ? `${rule.pattern} | ${rule.process}` : rule.pattern,
    )
    .sort()
    .join("\n");
}

export function textToExclusions(text: string): ExclusionRuleInput[] {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .map((line) => {
      // The scope delimiter requires whitespace on BOTH sides of the pipe:
      // `pattern | process`, with the pattern optional (`| 1Password`
      // scopes every capture). A bare pipe inside the regex is never a
      // delimiter (`ssh|scp` is alternation; `foo| 1Password` is the
      // alternation `foo| 1Password`, not a scope). Known limit, pinned by
      // test: a spaced alternation such as `foo | bar` is ambiguous with
      // the scope syntax and parses as scoped — escape it by using
      // `foo|bar` or anchoring the second branch.
      const scoped = line.match(/^(.*\S)\s+\|\s+(\S+)$/);
      if (scoped) {
        return { pattern: scoped[1].trim(), process: scoped[2] };
      }
      if (line.startsWith("|")) {
        const process = line.slice(1).trim();
        if (process.includes(" ")) return { pattern: line };
        return { pattern: "", process: line.slice(1).trim() || null };
      }
      return { pattern: line };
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
  // last committed history depth: the blur handler restores this when the
  // field is left cleared or out of range, rather than applying 0
  // (backend clamps to 1, wiping the user's history)
  const historyCommitted = useRef(100);
  const [status, setStatus] = useState("");
  const [updateStatus, setUpdateStatus] = useState("");
  // Reject overlapping update checks: two racing check/install chains
  // would clobber each other's status and restart the app mid-check.
  const [updatePending, setUpdatePending] = useState(false);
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
    // Remember the window size the user sets: each resize persists it to
    // localStorage, and the next app launch restores it while the window
    // is still hidden (the webview mounts once at launch; restore runs at
    // that moment, before the first open). Sizes come back as physical
    // pixels for the resize listener, so they are divided by the live
    // scale factor into logical pixels — the ±1 px drift from rounding
    // across scale changes is harmless (logical px is the right unit to
    // store; physical px breaks across mixed-DPI monitors).
    const win = getCurrentWindow();
    let disposed = false;
    let restoring = false;
    const saved = readStoredSize(localStorage.getItem(SETTINGS_SIZE_KEY));
    if (saved) {
      restoring = true;
      win
        .setSize(new LogicalSize(saved.width, saved.height))
        .catch((error: unknown) => {
          // keep the console trail: a restore failure must surface instead
          // of silently reopening at the config default forever
          console.warn("failed to restore settings window size", error);
          localStorage.removeItem(SETTINGS_SIZE_KEY);
        })
        .finally(() => {
          restoring = false;
        });
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const unlisten = win.onResized(({ payload }) => {
      // Debounce: a drag fires a resize burst, keep only the settled one.
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        // the restore's own setSize also emits a resize: skip the echo
        // write, only drags after the restore settled are persisted
        if (disposed || restoring) return;
        void win
          .scaleFactor()
          .then((scale) => {
            if (disposed) return;
            localStorage.setItem(
              SETTINGS_SIZE_KEY,
              JSON.stringify({
                width: Math.round(payload.width / scale),
                height: Math.round(payload.height / scale),
              }),
            );
          })
          .catch((error: unknown) => {
            console.warn("failed to persist settings window size", error);
          });
      }, 250);
    });
    return () => {
      disposed = true;
      if (timer) clearTimeout(timer);
      void unlisten.then((fn) => fn());
    };
  }, []);

  useEffect(() => {
    invoke<Settings>(commands.getSettings)
      .then(({ exclusions, ...loaded }) => {
        historyCommitted.current = loaded.history_limit;
        setDraft({
          ...loaded,
          exclusionsText: exclusionsToText(exclusions ?? []),
        });
      })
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
    if (updatePending) {
      return;
    }
    setUpdatePending(true);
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
    } finally {
      setUpdatePending(false);
    }
  };

  // One field applies when its value is complete: the change is all-or-
  // nothing on the backend (validate, effect, persist, publish), and the
  // error surfaces in the status line while the visible value snaps back
  // by re-fetching — nothing went live, so the UI must not keep it. The
  // exclusions text the user is editing survives snap-back so they can
  // fix the flagged pattern against the last-applied rules.
  const applyField = async (field: FieldPatchTag, value: FieldValue) => {
    try {
      const updated = await invoke<Settings>(commands.updateSettings, {
        patch: { field, value },
      });
      // Merge only the applied field: with two applies in flight, a stale
      // full-snapshot response would clobber the field the other just set.
      setDraft((d) => {
        if (field === "exclusions") return d;
        if (field === "cancel_key") return { ...d, cancel_key: updated.cancel_key };
        if (field === "history_limit") return { ...d, history_limit: updated.history_limit };
        return { ...d, [field]: value };
      });
      setStatus("");
    } catch (error) {
      setStatus(String(error));
      invoke<Settings>(commands.getSettings)
        .then(({ exclusions, ...loaded }) =>
          setDraft((d) => ({
            ...loaded,
            exclusionsText: d.exclusionsText,
            exclusions,
          })),
        )
        .catch(() => setStatus("failed to reload settings"));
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
            onCommit={(v) => {
              setDraft((d) => ({ ...d, [field]: v }));
              void applyField(field, v);
            }}
          />
        </label>
      ))}

      <label>
        History depth
        <input
          type="number"
          min={10}
          max={1000}
          // The input value comes from draft.history_limit, falling back
          // to empty while the field is cleared mid-edit (a NaN draft).
          // The draft keeps the last committed value while the user
          // edits: a controlled guard that rejects out-of-range
          // intermediates deadlocks typing (the React restore collapses
          // the selection, so select-all + retype rebuilds the old
          // number). The clamp to 10..1000 happens on blur where the
          // value applies; a cleared or out-of-range field restores the
          // previous value instead of applying 0, which the backend
          // clamps to 1 and would wipe the user's history.
          value={draft.history_limit || ""}
          onChange={(e) => {
            const n = Number(e.target.value);
            setDraft((d) => ({ ...d, history_limit: e.target.value === "" ? NaN : n }));
          }}
          onBlur={(e) => {
            const n = Number(e.target.value);
            const clamped = Number.isNaN(n) || n < 10 || n > 1000
              ? historyCommitted.current
              : n;
            historyCommitted.current = clamped;
            setDraft((d) => ({ ...d, history_limit: clamped }));
            void applyField("history_limit", clamped);
          }}
        />
      </label>

      <label>
        Cancel key{" "}
        <span className="hint">(with the paste chord: closes the bezel, no paste)</span>
        <select
          value={draft.cancel_key}
          onChange={(e) => {
            const v = e.target.value;
            setDraft((d) => ({ ...d, cancel_key: v }));
            void applyField("cancel_key", v);
          }}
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
            onChange={(e) => {
              const v = e.target.checked;
              setDraft((d) => ({ ...d, [field]: v }));
              void applyField(field, v);
            }}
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
          onBlur={() =>
            void applyField("exclusions", textToExclusions(draft.exclusionsText))
          }
        />
      </label>

      </div>
      <div className="actions">
        <button onClick={checkUpdate}>Check for updates</button>
        {updateStatus && <div className="status">{updateStatus}</div>}
        {status && <div className="status">{status}</div>}
      </div>
    </div>
  );
}
