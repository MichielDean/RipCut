import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { commands, events } from "./commands";
import { linuxDictationNote, type PlatformStatus } from "./App";
import HotkeyInput from "./HotkeyInput";
import {
  Draft,
  FieldPatchTag,
  commitNumber,
  mergeApplied,
} from "./settingsFields";
import { useSingleFlight } from "./useSingleFlight";
import type { ExclusionRuleInput, FieldValue, SettingsSnapshot } from "./settingsFields";

// Mirrors cleanup.rs DEFAULT_PROMPT — shown in the empty cleanup-prompt field.
const DEFAULT_CLEANUP_PROMPT =
  "You are a speech-to-text cleanup tool. Make ONLY these changes:\n" +
  "1. Fix capitalization: capitalize only the first word of each sentence and true proper nouns (names, places, brands, days of the week). NEVER use Title Case or capitalize every word in a sentence.\n" +
  '2. If the sentence is phrased as a question (e.g. starts with what/why/how/who/when/where/which, or has subject-verb inversion like "is this...", "do we...", "did that..."), end it with a question mark instead of a period. Examples: "how do we fix this." -> "How do we fix this?" | "anything we can give to the team yet." -> "Anything we can give to the team yet?". Do NOT add "?" to statements/exclamations (e.g. "What a mess." stays a period).\n' +
  "3. Insert a comma between two clauses that are run together without a conjunction, when the second clause has its own subject and verb (e.g. \"last month I think it was due\" -> \"last month, I think it was due\"). Also insert a comma before a coordinating conjunction (\"but\"/\"or\"/\"and\") when it joins two full independent clauses, and after a sentence-initial discourse adverb (\"honestly\", \"actually\", \"basically\") when followed by a full clause. Examples: \"I like it but it's slow\" -> \"I like it, but it's slow\" (two clauses) | \"it works but slow\" stays unchanged (not two clauses) | \"honestly I think we should stop\" -> \"Honestly, I think we should stop\".\n" +
  "4. Remove \"um\", \"uh\", \"er\" filler sounds EVERYWHERE they occur, not just at the start. Only remove a false start if the EXACT same incomplete phrase is immediately restarted (e.g. \"I went to I went to the store\" -> \"I went to the store\"). Never remove a full clause or sentence.\n" +
  "5. Strip a trailing \"Thank you.\" or \"Thanks.\" that appears after unrelated content. If the same complete sentence is repeated 3+ times consecutively, collapse to a single occurrence.\n" +
  "6. When the speaker says \"quote\" ... \"unquote\" (or \"end quote\") around a phrase, replace those spoken words with actual quotation marks around that phrase. Do NOT convert if used as commentary about a word (e.g. \"he's a quote unquote expert\" stays unchanged).\n\n" +
  "Output hygiene:\n" +
  "- Never wrap the entire output in quotation marks or any other surrounding delimiters.\n\n" +
  "Return only the cleaned text. Do NOT change any words, remove any words, or reorder anything else.";

export type {
  Draft,
  ExclusionRuleInput,
  FieldPatchTag,
  FieldValue,
  SettingsSnapshot as Settings,
} from "./settingsFields";
export { FIELD_PATCH_TAGS } from "./settingsFields";


const HOTKEY_ROWS: Array<
  [string, "hotkey" | "hotkey_prev" | "hotkey_next"]
> = [
  ["Paste hotkey", "hotkey"],
  ["Walk-back hotkey", "hotkey_prev"],
  ["Walk-forward hotkey", "hotkey_next"],
];

const DICTATION_HOTKEY_FIELD = "hotkey_dictate" as const;

// The settings page's three tabs; every field renders in exactly one.
// App-wide settings (startup, launch-at-login, updates) own the General
// tab; the Clipboard and Dictation tabs carry each surface's settings.
type Tab = "general" | "clipboard" | "dictation";

const CHECK_ROWS: Array<
  ["start_minimized" | "move_pasted_to_top", "general" | "clipboard"]
> = [
  ["start_minimized", "general"],
  ["move_pasted_to_top", "clipboard"],
];

const CHECK_LABELS: Record<"start_minimized" | "move_pasted_to_top", string> = {
  start_minimized: "Start minimized (bezel hidden; tray icon only)",
  move_pasted_to_top: "Move pasted item to top of history",
};

// How the dictation hotkey nests: hold-to-talk (press to talk, release to
// send) or tap-toggle (each press flips). See DICTATION_TRIGGER_MODES in
// settings.rs.
const DICTATION_MODE_OPTIONS: Array<[string, string]> = [
  ["hold", "Hold: press to talk, release to send"],
  ["toggle", "Toggle: each press flips"],
];

// The shape dictation_list_devices answers (Rust DeviceOption).
export interface DeviceOption {
  name: string;
  is_default: boolean;
}

// The shape dictation_test_connection answers (Rust TestConnection).
export interface TestConnectionResult {
  ok: boolean;
  ready: boolean | null;
  model: string | null;
  models: string[];
  error: string | null;
}

// The shape dictation_cleanup_test_connection answers (Rust
// CleanupTestConnection): the cleanup probe's model list plus an honest
// error when the server is unreachable.
export interface CleanupTestResult {
  ok: boolean;
  models: string[];
  error: string | null;
}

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
      // scopes every capture). A pipe without surrounding whitespace is
      // regex alternation; a spaced alternation (`foo | bar`) is ambiguous
      // and parses as scoped — escape it as `foo|bar` (pinned by test).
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

// One correction per editor row: the left field holds the error exactly as
// the dictation hears it, the right field holds the correction. The persisted
// field keeps its line format (`error -> correction`) so the cleanup pass and
// older installs read it unchanged.
export interface DictionaryInputRow {
  error: string;
  correction: string;
}

export function textToDictionary(text: string): DictionaryInputRow[] {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .map((line) => {
      // Both arrows parse (pinned by the cleanup tests); a line without one
      // stays as an error-only row so in-progress work is never lost.
      const at = [line.indexOf("->"), line.indexOf("→")]
        .filter((at) => at >= 0)
        .sort((a, b) => a - b)[0];
      if (at === undefined) return { error: line, correction: "" };
      return {
        error: line.slice(0, at).trim(),
        correction: line.slice(at + 1).replace(/^>?/, "").trim(),
      };
    });
}

export function dictionaryToText(rows: DictionaryInputRow[]): string {
  return rows
    .filter((row) => row.error.trim() || row.correction.trim())
    .map((row) =>
      row.correction.trim()
        ? `${row.error.trim()} -> ${row.correction.trim()}`
        : row.error.trim(),
    )
    .join("\n");
}

export function DictionaryField({
  value,
  onCommit,
}: {
  value: string;
  onCommit: (text: string) => void;
}) {
  const [rows, setRows] = useState<DictionaryInputRow[]>(() =>
    textToDictionary(value),
  );
  const seen = useRef(value);
  useEffect(() => {
    if (value !== seen.current) {
      setRows(textToDictionary(value));
      seen.current = value;
    }
  }, [value]);

  const commit = (next: DictionaryInputRow[]) => {
    setRows(next);
    const text = dictionaryToText(next);
    seen.current = text;
    onCommit(text);
  };
  const update = (index: number, next: DictionaryInputRow) => {
    setRows((rows) => rows.map((row, i) => (i === index ? next : row)));
  };

  return (
    <div className="dictionary-field">
      {rows.map((row, i) => (
        <div className="dictionary-row" key={i}>
          <input
            spellCheck={false}
            aria-label={`Custom dictionary entry ${i + 1} error`}
            placeholder="error, as it sounds"
            value={row.error}
            onChange={(e) => update(i, { ...row, error: e.target.value })}
            onBlur={() => commit(rows)}
          />
          <span className="dictionary-arrow">→</span>
          <input
            spellCheck={false}
            aria-label={`Custom dictionary entry ${i + 1} correction`}
            placeholder="correction"
            value={row.correction}
            onChange={(e) => update(i, { ...row, correction: e.target.value })}
            onBlur={() => commit(rows)}
          />
          <button
            type="button"
            className="dictionary-remove"
            aria-label={`Custom dictionary entry ${i + 1} remove`}
            title="Remove this correction"
            onClick={() => {
              commit(rows.filter((_, j) => j !== i));
            }}
          >
            ×
          </button>
        </div>
      ))}
      <div className="dictionary-row">
        <button
          type="button"
          className="dictionary-add"
          onClick={() => commit([...rows, { error: "", correction: "" }])}
        >
          Add correction
        </button>
      </div>
    </div>
  );
}

// One name per editor row. The persisted field keeps its free-text format
// (newlines, commas and semicolons all separate) so the cleanup pass and
// older installs read it unchanged.
export function textToNames(text: string): string[] {
  return text
    .split(/[\n,;]/)
    .map((name) => name.trim())
    .filter((name) => name.length > 0);
}

export function namesToText(names: string[]): string {
  return names
    .map((name) => name.trim())
    .filter((name) => name.length > 0)
    .join("\n");
}

export function NamesField({
  value,
  onCommit,
}: {
  value: string;
  onCommit: (text: string) => void;
}) {
  const [rows, setRows] = useState<string[]>(() => textToNames(value));
  const seen = useRef(value);
  useEffect(() => {
    if (value !== seen.current) {
      setRows(textToNames(value));
      seen.current = value;
    }
  }, [value]);

  const commit = (next: string[]) => {
    setRows(next);
    const text = namesToText(next);
    seen.current = text;
    onCommit(text);
  };
  const update = (index: number, next: string) => {
    setRows((rows) => rows.map((row, i) => (i === index ? next : row)));
  };

  return (
    <div className="dictionary-field">
      {rows.map((name, i) => (
        <div className="dictionary-row" key={i}>
          <input
            spellCheck={false}
            aria-label={`Custom name ${i + 1}`}
            placeholder="exact spelling"
            value={name}
            onChange={(e) => update(i, e.target.value)}
            onBlur={() => commit(rows)}
          />
          <button
            type="button"
            className="dictionary-remove"
            aria-label={`Custom name ${i + 1} remove`}
            title="Remove this name"
            onClick={() => {
              commit(rows.filter((_, j) => j !== i));
            }}
          >
            ×
          </button>
        </div>
      ))}
      <div className="dictionary-row">
        <button
          type="button"
          className="dictionary-add"
          onClick={() => commit([...rows, ""])}
        >
          Add name
        </button>
      </div>
    </div>
  );
}

export default function SettingsPage() {
  const [draft, setDraft] = useState<Draft>({
    hotkey: "Ctrl+Shift+V",
    hotkey_prev: "Ctrl+Shift+Left",
    hotkey_next: "Ctrl+Shift+Right",
    hotkey_dictate: "Ctrl+Shift+D",
    hotkey_resend: "",
    history_limit: 100,
    start_minimized: false,
    move_pasted_to_top: true,
    cancel_key: "escape",
    dictation_trigger_mode: "hold",
    pill_placement: "bottom-center",
    dictation_device: "",
    dictation_model: "",
    dictation_cleanup_endpoint: "",
    dictation_cleanup_model: "",
    dictation_cleanup_prompt: "",
    dictation_custom_names: "",
    dictation_custom_dictionary: "",
    dictation_endpoint: "",
    dictation_keep_in_history: false,
    exclusionsText: "",
  });
  const [status, setStatus] = useState("");
  // Dictation device picker state: the cpal list loads once per page visit
  // and the select commits straight through the settings pipeline.
  const [devices, setDevices] = useState<DeviceOption[]>([]);
  const [devicesError, setDevicesError] = useState("");
  const [devicesLoaded, setDevicesLoaded] = useState(false);
  // The model picker's list: filled by the test-connection probe (the
  // endpoint's /models), the only discovery surface for a server's models.
  const [models, setModels] = useState<string[]>([]);
  // Test-connection state: a one-shot probe per click, never on change.
  const [testResult, setTestResult] = useState<TestConnectionResult | null>(null);
  const [testInFlight, runTest] = useSingleFlight();
  const [prewarmInFlight, runPrewarm] = useSingleFlight();
  // Cleanup server state: its own model list and probe, discovered the
  // same way the dictation server's models are (the button's /models).
  const [cleanupModels, setCleanupModels] = useState<string[]>([]);
  const [cleanupTestResult, setCleanupTestResult] = useState<CleanupTestResult | null>(null);
  const [cleanupTestInFlight, runCleanupTest] = useSingleFlight();
  const [updateStatus, setUpdateStatus] = useState("");
  // Launch-at-login is an OS-level registration, not a settings.json field:
  // it loads from and writes to the OS directly (applies immediately, no
  // Save needed), and the state tracks what the OS reports back.
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const [autostartInFlight, runAutostart] = useSingleFlight();
  const [updateInFlight, runUpdate] = useSingleFlight();
  // Update work the tray menu started: the backend emits its progress on
  // update-status, and `active` holds this page's button off while a
  // tray-started check or install is running so the two can't double-run.
  const [trayUpdateRunning, setTrayUpdateRunning] = useState(false);
  const [appVersion, setAppVersion] = useState("");
  // The dictation trigger note (#202): one honest line when this session's
  // platform status says the dictation key is tray/button-only.
  const [dictationNote, setDictationNote] = useState("");
  const [tab, setTab] = useState<Tab>("general");
  useEffect(() => {
    // The listen() promise can resolve after unmount, so its off-handle
    // would land in a disposed array; a cancelled flag invokes it the
    // moment it arrives instead of leaving the listener attached.
    let cancelled = false;
    let off: (() => void) | undefined;
    listen<{ text: string; active: boolean }>(events.updateStatus, (event) => {
      setUpdateStatus(event.payload.text);
      setTrayUpdateRunning(event.payload.active);
    })
      .then((unlisten) => {
        if (cancelled) unlisten();
        else off = unlisten;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);
  // last committed history depth: the blur commit protocol (commitNumber)
  // restores this in an unusable field, rather than committing a value that
  // would silently wipe history
  const historyCommitted = useRef(100);
  // The saved model is honest in the picker: when the endpoint's list
  // doesn't carry it (unprobed, swapped on the server), it renders as an
  // (unavailable) option instead of silently reading as the server
  // default — the value stays selectable, so recommitting still works.
  const knownSavedModel =
    draft.dictation_model === "" || models.includes(draft.dictation_model);
  const knownSavedCleanupModel =
    draft.dictation_cleanup_model === "" ||
    cleanupModels.includes(draft.dictation_cleanup_model);

  useEffect(() => {
    document.body.classList.add("settings-open");
    return () => document.body.classList.remove("settings-open");
  }, []);

  const loadDefaults = async () => {
    try {
      const { exclusions, ...loaded } = await invoke<SettingsSnapshot>(
        commands.getSettings,
      );
      historyCommitted.current = loaded.history_limit;
      setDraft({
        ...loaded,
        // older persisted settings (or an older Rust build in a test
        // stub) may predate the dictation fields; the controls need
        // shapes, not undefineds
        hotkey_resend: loaded.hotkey_resend ?? "",
        dictation_endpoint: loaded.dictation_endpoint ?? "",
        dictation_device: loaded.dictation_device ?? "",
        dictation_model: loaded.dictation_model ?? "",
        dictation_cleanup_endpoint: loaded.dictation_cleanup_endpoint ?? "",
        dictation_cleanup_model: loaded.dictation_cleanup_model ?? "",
        dictation_cleanup_prompt: loaded.dictation_cleanup_prompt ?? "",
        dictation_custom_names: loaded.dictation_custom_names ?? "",
        dictation_custom_dictionary: loaded.dictation_custom_dictionary ?? "",
        pill_placement: loaded.pill_placement ?? "bottom-center",
        dictation_keep_in_history: loaded.dictation_keep_in_history ?? false,
        exclusionsText: exclusionsToText(exclusions ?? []),
      });
    } catch {
      setStatus("failed to load settings");
    }
  };

  useEffect(() => {
    void loadDefaults();
    // eslint-disable-next-line react-hooks/exhaustive-deps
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

  useEffect(() => {
    // The device list: a read-only enumeration, so one honest error state
    // (instead of an empty select that reads as "no mics exist").
    invoke<DeviceOption[]>(commands.dictationListDevices)
      .then((list) => {
        setDevices(Array.isArray(list) ? list : []);
        setDevicesLoaded(true);
      })
      .catch(() => {
        setDevicesError("microphone list unavailable");
        setDevicesLoaded(true);
      });
  }, []);

  const changeDevice = (name: string) => {
    setDraft((d) => ({ ...d, dictation_device: name }));
    void applyField("dictation_device", name);
    // selection pre-warms the capture route (#189/#191): the device
    // opens and delivers its first buffer before the next take
    void runPrewarm(async () => {
      try {
        await invoke(commands.dictationPrewarm, { device: name || null });
      } catch (error) {
        setStatus(`microphone pre-warm failed: ${String(error)}`);
      }
    });
  };

  const testConnection = () =>
    runTest(async () => {
      setTestResult(null);
      try {
        const result = await invoke<TestConnectionResult>(commands.dictationTest, {
          endpoint: draft.dictation_endpoint.trim(),
        });
        setTestResult(result);
        // a successful probe is also the model picker's discovery: the
        // endpoint's /models feeds the select (empty list = a server
        // without the models contract — the picker stays default-only)
        if (Array.isArray(result.models)) setModels(result.models);
      } catch (error) {
        setTestResult({
          ok: false,
          ready: null,
          model: null,
          models: [],
          error: String(error),
        });
      }
    });

  const testCleanupConnection = () =>
    runCleanupTest(async () => {
      setCleanupTestResult(null);
      try {
        const result = await invoke<CleanupTestResult>(
          commands.dictationCleanupTest,
          { endpoint: draft.dictation_cleanup_endpoint.trim() },
        );
        setCleanupTestResult(result);
        // the probe is also the cleanup model picker's discovery
        if (Array.isArray(result.models)) setCleanupModels(result.models);
      } catch (error) {
        setCleanupTestResult({
          ok: false,
          models: [],
          error: String(error),
        });
      }
    });

  const toggleAutostart = (enabled: boolean) =>
    runAutostart(async () => {
      try {
        const actual = await invoke<boolean>(commands.setAutostart, { enabled });
        setAutostart(actual);
        if (actual !== enabled) {
          setStatus("launch-at-login state did not stick");
        }
      } catch (error) {
        setAutostart(!enabled);
        setStatus(`launch-at-login change failed: ${String(error)}`);
      }
    });

  useEffect(() => {
    // The listen-like cancelled flag mirrors the sibling mount effects: a
    // promise resolving after unmount must not touch a disposed component.
    let cancelled = false;
    invoke<string>(commands.appVersion)
      .then((v) => {
        if (!cancelled) setAppVersion(v);
      })
      .catch(() => {});
    invoke<PlatformStatus>(commands.platformStatus)
      .then((p) => {
        if (!cancelled) setDictationNote(linuxDictationNote(p));
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  const checkUpdate = () =>
    runUpdate(async () => {
      setUpdateStatus("Checking for updates…");
      let version: string;
      try {
        version = await invoke<string>(commands.checkUpdate);
      } catch (error) {
        setUpdateStatus(`Update check failed: ${String(error)}`);
        return;
      }
      if (!version) {
        setUpdateStatus("RipCut is up to date.");
        return;
      }
      setUpdateStatus(
        `Version ${version} available — installing now. The app will restart.`,
      );
      try {
        await invoke(commands.installUpdate);
      } catch (error) {
        setUpdateStatus(`Update install failed: ${String(error)}`);
      }
    });

  // The backend patch is all-or-nothing, so a failed apply must leave the UI
  // holding nothing that never went live: mergeApplied re-fetches the value
  // back, while the exclusions text survives so the user can fix the flagged
  // pattern against the last-applied rules. How the applied value folds into
  // the draft is the registry's rule (settingsFields.ts), not this page's.
  const applyField = async (field: FieldPatchTag, value: FieldValue) => {
    try {
      const updated = await invoke<SettingsSnapshot>(commands.updateSettings, {
        patch: { field, value },
      });
      // Merge only the applied field — with two applies in flight, a stale
      // full-snapshot response would clobber the field the other just set.
      setDraft((d) => ({ ...d, ...mergeApplied(field, value, updated) }));
      // the committed-depth ref tracks what the backend actually publishes:
      // its clamp is the truth a later unusable edit restores from
      if (field === "history_limit") {
        historyCommitted.current = updated.history_limit;
      }
      setStatus("");
    } catch (error) {
      setStatus(String(error));
      // the backend never went live — hold the last-applied truth (the
      // same normalization the load path uses) and keep the exclusions
      // text the user was editing
      invoke<SettingsSnapshot>(commands.getSettings)
        .then(({ exclusions, ...loaded }) =>
          setDraft((d) => ({
            ...loaded,
            hotkey_resend: loaded.hotkey_resend ?? "",
            dictation_endpoint: loaded.dictation_endpoint ?? "",
            dictation_device: loaded.dictation_device ?? "",
            dictation_model: loaded.dictation_model ?? "",
            dictation_cleanup_endpoint: loaded.dictation_cleanup_endpoint ?? "",
            dictation_cleanup_model: loaded.dictation_cleanup_model ?? "",
            dictation_cleanup_prompt: loaded.dictation_cleanup_prompt ?? "",
            dictation_custom_names: loaded.dictation_custom_names ?? "",
            dictation_custom_dictionary: loaded.dictation_custom_dictionary ?? "",
            pill_placement: loaded.pill_placement ?? "bottom-center",
            dictation_keep_in_history: loaded.dictation_keep_in_history ?? false,
            exclusionsText: d.exclusionsText,
            exclusions,
          })),
        )
        .catch(() => setStatus("failed to reload settings"));
    }
  };

  // The saved device is honest in the picker: when this host's
  // enumeration doesn't carry it (unplugged, moved machines), it renders
  // as an (unavailable) option instead of silently reading as the system
  // default — the value stays selectable, so recommitting still works.
  const knownSavedDevice =
    draft.dictation_device === "" ||
    devices.some((device) => device.name === draft.dictation_device);

  const TABS: Array<[Tab, string]> = [
    ["general", "General"],
    ["clipboard", "Clipboard"],
    ["dictation", "Dictation"],
  ];

  return (
    <div className="settings">
      <div className="settings-header"><h2>RipCut Settings</h2></div>
      <div className="settings-tabs" role="tablist">
        {TABS.map(([id, label]) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            className={`settings-tab${tab === id ? " active" : ""}`}
            onClick={() => setTab(id)}
          >
            {label}
          </button>
        ))}
      </div>
      <div className="fields">

      {tab === "general" && (
      <>
      {CHECK_ROWS.filter(([, owner]) => owner === "general").map(
        ([field]) => (
          <label className="check" key={field}>
            <input
              type="checkbox"
              checked={Boolean(draft[field])}
              onChange={(e) => {
                const v = e.target.checked;
                setDraft((d) => ({ ...d, [field]: v }));
                void applyField(field, v);
              }}
            />
            {CHECK_LABELS[field]}
          </label>
        ),
      )}

      <label className="check">
        <input
          type="checkbox"
          disabled={autostart === null || autostartInFlight}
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

      <div className="actions-row">
        {appVersion && <span className="version">RipCut v{appVersion}</span>}
        <button disabled={updateInFlight || trayUpdateRunning} onClick={checkUpdate}>Check for updates</button>
      </div>
      </>
      )}

      {tab === "clipboard" && (
      <>
      {HOTKEY_ROWS.map(([label, field]) => (
        <label key={field}>
          {label}{" "}
          <span className="hint">(applies immediately)</span>
          <HotkeyInput
            label={label}
            value={draft[field] as string}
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
          // The input falls back to empty while the field is cleared
          // mid-edit (a NaN draft): a controlled guard that rejects
          // out-of-range keystrokes deadlocks typing (the React restore
          // collapses the selection). commitNumber decides what commits;
          // the backend is the sole range authority.
          value={draft.history_limit || ""}
          onChange={(e) => {
            const n = Number(e.target.value);
            setDraft((d) => ({ ...d, history_limit: e.target.value === "" ? NaN : n }));
          }}
          onBlur={(e) => {
            const { draft: nextDraft, value } = commitNumber(
              e.target.value,
              historyCommitted.current,
            );
            historyCommitted.current = nextDraft;
            setDraft((d) => ({ ...d, history_limit: nextDraft }));
            if (value !== null) void applyField("history_limit", value);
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
      </>
      )}

      {tab === "dictation" && (
      <>
      {dictationNote ? (
        <div className="hint" role="note">
          {dictationNote}
        </div>
      ) : null}
      <label>
        Dictation hotkey{" "}
        <span className="hint">(applies immediately)</span>
        <HotkeyInput
          label="Dictation hotkey"
          value={draft[DICTATION_HOTKEY_FIELD]}
          onCommit={(v) => {
            setDraft((d) => ({ ...d, [DICTATION_HOTKEY_FIELD]: v }));
            void applyField(DICTATION_HOTKEY_FIELD, v);
          }}
        />
      </label>
      <label>
        Resend-last hotkey{" "}
        <span className="hint">(applies immediately; empty = disabled)</span>
        <HotkeyInput
          label="Resend-last hotkey"
          value={draft.hotkey_resend}
          onCommit={(v) => {
            setDraft((d) => ({ ...d, hotkey_resend: v }));
            void applyField("hotkey_resend", v);
          }}
        />
      </label>
      <label>
        Dictation trigger{" "}
        <span className="hint">(how the dictation key nests)</span>
        <select
          value={draft.dictation_trigger_mode}
          onChange={(e) => {
            const v = e.target.value;
            setDraft((d) => ({ ...d, dictation_trigger_mode: v }));
            void applyField("dictation_trigger_mode", v);
          }}
        >
          {DICTATION_MODE_OPTIONS.map(([value, label]) => (
            <option key={value} value={value}>
              {label}
            </option>
          ))}
        </select>
      </label>

      <label>
        Pill placement{" "}
        <span className="hint">
          (where the dictation pill lands, on the monitor your cursor is
          on; dragging it moves it for that take only)
        </span>
        <select
          value={draft.pill_placement}
          onChange={(e) => {
            const v = e.target.value;
            setDraft((d) => ({ ...d, pill_placement: v }));
            void applyField("pill_placement", v);
          }}
        >
          <option value="bottom-center">Bottom center</option>
          <option value="bottom-left">Bottom left</option>
          <option value="bottom-right">Bottom right</option>
          <option value="top-center">Top center</option>
          <option value="center">Center</option>
        </select>
      </label>

      <label>
        Dictation server URL{" "}
        <span className="hint">(empty until configured; e.g. http://192.168.1.20:11435)</span>
        <input
          type="text"
          placeholder="http://<server>:11435"
          spellCheck={false}
          value={draft.dictation_endpoint}
          onChange={(e) =>
            setDraft((d) => ({ ...d, dictation_endpoint: e.target.value }))
          }
          onBlur={(e) =>
            void applyField("dictation_endpoint", e.target.value.trim())
          }
        />
      </label>

      <div className="actions-row">
        <button
          disabled={draft.dictation_endpoint.trim() === "" || testInFlight}
          onClick={testConnection}
        >
          Test dictation connection
        </button>
        {testResult && (
          <span className="hint" data-testid="dictation-test-result">
            {testResult.ok
              ? `Connected — ${
                  testResult.ready === true ? "ready" : "not ready"
                }${testResult.model ? `, model ${testResult.model}` : ""}${
                  (testResult.models ?? []).length > 0
                    ? `; models: ${testResult.models.join(", ")}`
                    : ""
                }`
              : `Connection failed: ${testResult.error}`}
          </span>
        )}
        {testResult === null && draft.dictation_endpoint.trim() === "" && (
          <span className="hint">
            Set the URL, then run the test — nothing calls the network while
            it is empty.
          </span>
        )}
      </div>

      <label>
        Dictation model{" "}
        <span className="hint">
          (from the server's model list; empty = server default — run the
          test to discover the models)
        </span>
        <select
          value={draft.dictation_model}
          onChange={(e) => {
            const v = e.target.value;
            setDraft((d) => ({ ...d, dictation_model: v }));
            void applyField("dictation_model", v);
          }}
        >
          {/* the saved model can be absent from the endpoint's list (not
              probed yet, swapped servers): render it honestly instead of
              silently reading as the server default */}
          {!knownSavedModel && (
            <option value={draft.dictation_model}>
              {draft.dictation_model} (unavailable)
            </option>
          )}
          <option value="">Server default</option>
          {models.map((model) => (
            <option key={model} value={model}>
              {model}
            </option>
          ))}
        </select>
      </label>

      <label>
        Cleanup server URL{" "}
        <span className="hint">
          (optional; an OpenAI-compatible LLM base, e.g.
          http://192.168.1.20:11434/v1 — empty = the dictation server's
          transcript stands as final)
        </span>
        <input
          type="text"
          placeholder="http://<server>:11434/v1"
          spellCheck={false}
          value={draft.dictation_cleanup_endpoint}
          onChange={(e) =>
            setDraft((d) => ({ ...d, dictation_cleanup_endpoint: e.target.value }))
          }
          onBlur={(e) =>
            void applyField("dictation_cleanup_endpoint", e.target.value.trim())
          }
        />
      </label>

      <div className="actions-row">
        <button
          disabled={draft.dictation_cleanup_endpoint.trim() === "" || cleanupTestInFlight}
          onClick={testCleanupConnection}
        >
          Test cleanup connection
        </button>
        {cleanupTestResult && (
          <span className="hint" data-testid="dictation-cleanup-test-result">
            {cleanupTestResult.ok
              ? `Connected — models: ${cleanupTestResult.models.join(", ") || "(server default only)"}`
              : `Connection failed: ${cleanupTestResult.error}`}
          </span>
        )}
        {cleanupTestResult === null &&
          draft.dictation_cleanup_endpoint.trim() === "" && (
            <span className="hint">
              Set the cleanup URL, then run the test — the network stays
              quiet while it is empty.
            </span>
          )}
      </div>

      <label>
        Cleanup model{" "}
        <span className="hint">
          (from the cleanup server's model list; empty = server default)
        </span>
        <select
          value={draft.dictation_cleanup_model}
          onChange={(e) => {
            const v = e.target.value;
            setDraft((d) => ({ ...d, dictation_cleanup_model: v }));
            void applyField("dictation_cleanup_model", v);
          }}
        >
          {!knownSavedCleanupModel && (
            <option value={draft.dictation_cleanup_model}>
              {draft.dictation_cleanup_model} (unavailable)
            </option>
          )}
          <option value="">Cleanup server default</option>
          {cleanupModels.map((model) => (
            <option key={model} value={model}>
              {model}
            </option>
          ))}
        </select>
      </label>

      <label>
        Cleanup prompt{" "}        <span className="hint">
          (what the cleanup does with the transcript; empty = the built-in
          polish default — punctuation, filler removal, meaning preserved)
        </span>
        <textarea
          rows={3}
          spellCheck={false}
          value={draft.dictation_cleanup_prompt}
          placeholder={DEFAULT_CLEANUP_PROMPT}
          onChange={(e) =>
            setDraft((d) => ({ ...d, dictation_cleanup_prompt: e.target.value }))
          }
          onBlur={(e) =>
            void applyField("dictation_cleanup_prompt", e.target.value)
          }
        />
      </label>

      <div>
        <span>Custom names</span>{" "}
        <span className="hint">
          (the cleanup corrects a word to one of these names only when it
          is clearly a phonetic near-miss of the name; empty = none sent)
        </span>
        <NamesField
          value={draft.dictation_custom_names}
          onCommit={(text) =>
            void applyField("dictation_custom_names", text)
          }
        />
      </div>

      <div>
        <span>Custom dictionary</span>{" "}
        <span className="hint">
          (the cleanup replaces the left value with the right value wherever
          it hears or reads it; empty = none sent)
        </span>
        <DictionaryField
          value={draft.dictation_custom_dictionary}
          onCommit={(text) =>
            void applyField("dictation_custom_dictionary", text)
          }
        />
      </div>

      <label>
        Microphone{" "}
        <span className="hint">(selecting pre-warms the route; empty = system default)</span>
        <select
          value={draft.dictation_device}
          disabled={!devicesLoaded || prewarmInFlight}
          onChange={(e) => changeDevice(e.target.value)}
        >
          {/* the saved device can be absent from this host's enumeration
              (unplugged, moved machines): render it honestly instead of
              silently reading as the default; the user can recommit it or
              pick another */}
          {!knownSavedDevice && (
            <option value={draft.dictation_device}>
              {draft.dictation_device} (unavailable)
            </option>
          )}
          <option value="">System default</option>
          {devices.map((device) => (
            <option key={device.name} value={device.name}>
              {device.name}
              {device.is_default ? " (default)" : ""}
            </option>
          ))}
        </select>
        {devicesError && <span className="hint">{devicesError}</span>}
      </label>

      <label className="check">
        <input
          type="checkbox"
          checked={Boolean(draft.dictation_keep_in_history)}
          onChange={(e) => {
            const v = e.target.checked;
            setDraft((d) => ({ ...d, dictation_keep_in_history: v }));
            void applyField("dictation_keep_in_history", v);
          }}
        />
        Keep dictation takes in clipboard history
      </label>
      </>
      )}

      {tab === "clipboard" && (
      <>
      {CHECK_ROWS.filter(([, owner]) => owner === "clipboard").map(
        ([field]) => (
          <label className="check" key={field}>
            <input
              type="checkbox"
              checked={Boolean(draft[field])}
              onChange={(e) => {
                const v = e.target.checked;
                setDraft((d) => ({ ...d, [field]: v }));
                void applyField(field, v);
              }}
            />
            {CHECK_LABELS[field]}
          </label>
        ),
      )}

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
      </>
      )}

      </div>
      <div className="actions">
        {updateStatus && <div className="status">{updateStatus}</div>}
        {status && <div className="status">{status}</div>}
      </div>
    </div>
  );
}
