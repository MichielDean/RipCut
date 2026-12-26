import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { commands, events } from "./commands";

/**
 * The dictation history panel (ticket #200): the tray-opened window
 * listing every stored take, grouped by local calendar day, newest first.
 * The design follows the OpenWispr Control-Panel model (decision #192):
 * per-item copy / raw / re-transcribe / delete, a Clear-all in the header,
 * and a Show-Discarded toggle (off by default) behind which the
 * saved-discarded entries render with `note` as the reason.
 *
 * The store contract (dictation/store.rs): the read returns every entry
 * and this page filters and groups; mutations ride the store's own
 * surfaces — delete drops the entry and its audio, clear drains
 * everything, re-transcribe re-runs the saved WAV and rewords the entry in
 * place. Every mutation and render lands a receipt line in the app log
 * (the e2e view-receipt chain).
 *
 * Clear-all confirm: the header button arms on the first click ("Really
 * clear?") and executes on the second — a second header-only gesture, no
 * modal (there is no confirm-dialog pattern in this codebase, and a
 * two-click arm is keyboard/screen-reader visible and testable).
 *
 * Raw view when the server kept no raw transcript (`raw` is None, the
 * server contract today): the raw view shows the cleaned text labeled
 * "cleaned copy" — the control stays visible with an honest marker rather
 * than hiding, so the action's semantics never change shape.
 */

export interface DictationEntryView {
  id: number;
  created_ms: number;
  text: string;
  raw?: string | null;
  chain?: string | null;
  audio?: string | null;
  discarded?: boolean;
  note?: string | null;
}

/** Per-item re-transcribe state: busy while the upload runs, resolved
 * either with the replacement text or the visible failure. */
export type RedoState = { kind: "busy" } | { kind: "error"; message: string };

/** One day bucket: the local-calendar-day label plus its entries,
 * newest first. `zone` exists for tests (a fixed tz pins the grouping). */
export function groupByDay(
  entries: DictationEntryView[],
  zone?: string,
): Array<[string, DictationEntryView[]]> {
  const dayOf = (ms: number): string => {
    const parts = new Intl.DateTimeFormat(
      zone ? "en-US" : undefined,
      zone
        ? { timeZone: zone, year: "numeric", month: "2-digit", day: "2-digit" }
        : { year: "numeric", month: "2-digit", day: "2-digit" },
    ).formatToParts(new Date(ms));
    const get = (t: string) => parts.find((p) => p.type === t)?.value ?? "";
    return `${get("year")}-${get("month")}-${get("day")}`;
  };
  const dayLabel = (ms: number): string =>
    new Date(ms).toLocaleDateString(zone, {
      weekday: "short",
      month: "short",
      day: "numeric",
      year: "numeric",
    });
  const buckets = new Map<string, DictationEntryView[]>();
  for (const entry of [...entries].sort((a, b) => b.created_ms - a.created_ms)) {
    const key = dayOf(entry.created_ms);
    if (!buckets.has(key)) buckets.set(key, []);
    buckets.get(key)!.push(entry);
  }
  return [...buckets.entries()].map(
    ([, rows]) => [dayLabel(rows[0].created_ms), rows] as [string, DictationEntryView[]],
  );
}

const timeOf = (ms: number): string =>
  new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

export default function Panel() {
  const [entries, setEntries] = useState<DictationEntryView[]>([]);
  const [showDiscarded, setShowDiscarded] = useState(false);
  const [redo, setRedo] = useState<Map<number, RedoState>>(new Map());
  const [rawOpenId, setRawOpenId] = useState<number | null>(null);
  const [clearArmed, setClearArmed] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  /** The selected row, keyed by ENTRY ID (never a list position: a
   * delete collapses the row it sat on and a positional selection would
   * silently move to the next take — an irreversible wrong-take risk).
   * Keys never act without an explicit selection, so a stray keypress
   * cannot destroy a take (a destructive action with no undo). */
  const [selId, setSelId] = useState<number | null>(null);
  /** What a mutation reports as partially failed: audio files that
   * refused deletion stay until the next sweep — visible, not silent. */
  const [audioWarn, setAudioWarn] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);

  const reload = async () => {
    try {
      const rows = await invoke<DictationEntryView[]>(commands.dictationHistory);
      setEntries(rows);
      // the world changed under the selection: a stale id may be gone
      setSelId((cur) => (rows.some((row) => row.id === cur) ? cur : null));
    } catch (error) {
      setLoadError(String(error));
    }
    // even on error the read settled (the receipt gate keys off loaded)
    setLoaded(true);
  };

  useEffect(() => {
    void reload();
    // re-read on every show/focus: the panel loads while hidden at
    // startup, and close means hide — without a fresh read on the tray's
    // show path a reopened panel would render a drained past world
    const unlisten = listen(events.panelShown, () => void reload());
    return () => {
      void unlisten.then((off) => off());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const visible = useMemo(
    () => entries.filter((e) => showDiscarded || !e.discarded),
    [entries, showDiscarded],
  );
  const groups = useMemo(() => groupByDay(visible), [visible]);

  useEffect(() => {
    // the render receipt: the settled list shape, one line per settle;
    // gated on the load (an unborn list shape is no shape at all)
    if (!loaded || loadError) {
      return;
    }
    void invoke(commands.panelReport, {
      entries: visible.length,
      groups: groups.length,
      discardedShown: showDiscarded,
    }).catch((error) => console.error("panel invoke panelReport failed:", error));
  }, [visible, showDiscarded, loaded, loadError /* groups derives from visible */]);

  const fire = (line: string) => {
    void invoke(commands.panelLog, { message: line }).catch((error) =>
      console.error("panel invoke panelLog failed:", error),
    );
  };

  const copyItem = async (entry: DictationEntryView, text: string) => {
    fire(`panel gesture: copy id=${entry.id}`);
    try {
      await navigator.clipboard.writeText(text);
    } catch (error) {
      console.error("panel copy failed:", error);
    }
  };

  const redoItem = async (entry: DictationEntryView) => {
    if (redo.get(entry.id)?.kind === "busy") {
      return; // in flight: one click, one attempt (a resolved failure is re-runnable by hand)
    }
    setRedo((cur) => new Map(cur).set(entry.id, { kind: "busy" }));
    fire(`panel gesture: re-transcribe id=${entry.id}`);
    try {
      const result = await invoke<{ text: string }>(commands.dictationPanelRedo, { id: entry.id });
      // the entry rewords in place: the id (and created_ms, audio) carry;
      // raw comes out — the server answered a fresh transcript
      setEntries((rows) =>
        rows.map((row) => (row.id === entry.id ? { ...row, text: result.text, raw: null } : row)),
      );
      setRedo((cur) => {
        const next = new Map(cur);
        next.delete(entry.id);
        return next;
      });
    } catch (error) {
      // the visible failure (expired/gone audio, unconfigured endpoint,
      // transport error): stamped on the item, never a silent retry loop
      setRedo((cur) =>
        new Map(cur).set(entry.id, { kind: "error", message: String(error) }));
      // the refusal may have changed the store behind the page (a
      // FileGone drops the dead ref at the read): render matches store
      await reload();
    }
  };

  const deleteItem = async (entry: DictationEntryView) => {
    fire(`panel gesture: delete id=${entry.id}`);
    try {
      const result = await invoke<{ removed: boolean; audio_failed: number }>(
        commands.dictationPanelDelete,
        { id: entry.id },
      );
      if (result.audio_failed > 0) {
        setAudioWarn(
          `${result.audio_failed} audio file(s) stayed on disk — a sweep pass gets them on the next load`,
        );
      }
      if (!result.removed) {
        // a stale page list: the store answers the honest no-op — reload
        // so the page matches the file instead of diverging
        const rows = await invoke<DictationEntryView[]>(commands.dictationHistory);
        setEntries(rows);
        return;
      }
      setEntries((rows) => rows.filter((row) => row.id !== entry.id));
      // the selected row is gone: the selection dies with it (a surviving
      // selection would aim the next Delete at the wrong take)
      setSelId((cur) => (cur === entry.id ? null : cur));
      setRedo((cur) => {
        const next = new Map(cur);
        next.delete(entry.id);
        return next;
      });
    } catch (error) {
      console.error("panel delete failed:", error);
    }
  };

  const clearAll = async () => {
    if (!clearArmed) {
      setClearArmed(true);
      fire("panel gesture: clear-armed");
      return;
    }
    setClearArmed(false);
    fire("panel gesture: clear");
    try {
      const result = await invoke<{ removed: number; audio_failed: number }>(
        commands.dictationPanelClear,
      );
      if (result.audio_failed > 0) {
        setAudioWarn(
          `${result.audio_failed} audio file(s) stayed on disk — a sweep pass gets them on the next load`,
        );
      }
      setEntries([]);
      setRedo(new Map());
      setSelId(null);
    } catch (error) {
      console.error("panel clear failed:", error);
    }
  };

  const busy = (id: number) => redo.get(id)?.kind === "busy";

  // Keyboard routes onto the same handlers the buttons fire — actions the
  // e2e harness can drive deterministically (xdotool keys) without click
  // geometry, and a keyboard affordance the window is focusable for.
  // Destructive and mutation keys act ONLY on the explicitly selected row
  // (ArrowDown/ArrowUp move the selection, clicking a row selects it): a
  // stray keypress without a selection never deletes or re-runs a take.
  // 'a' is the same two-gesture clear-all arm the header button uses;
  // modifier chords (Ctrl/Cmd+C, Ctrl+R…) stay browser-native.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.ctrlKey || event.metaKey || event.altKey) {
        return;
      }
      // the keymap owns the panel window only; a text field inside (none
      // today, future-proof) keeps its own keys
      const target = event.target;
      if (target instanceof HTMLInputElement || (target instanceof HTMLElement && target.isContentEditable)) {
        return;
      }
      if (event.key === "s") {
        fire(`panel gesture: show-discarded ${showDiscarded ? "off" : "on"}`);
        setShowDiscarded(!showDiscarded);
        return;
      }
      if (event.key === "a") {
        void clearAll();
        return;
      }
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        if (visible.length === 0) {
          return;
        }
        const curPos = selId !== null ? visible.findIndex((row) => row.id === selId) : -1;
        const nextPos =
          curPos < 0
            ? event.key === "ArrowDown"
              ? 0
              : visible.length - 1
            : Math.max(
                0,
                Math.min(visible.length - 1, curPos + (event.key === "ArrowDown" ? 1 : -1)),
              );
        setSelId(visible[nextPos].id);
        return;
      }
      const selected = selId !== null ? visible.find((row) => row.id === selId) : undefined;
      if (!selected) {
        return;
      }
      if (event.key === "r") {
        void redoItem(selected);
      } else if (event.key === "Delete" || event.key === "Backspace") {
        void deleteItem(selected);
      } else if (event.key === "c") {
        void copyItem(selected, selected.text);
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  });

  return (
    <div className="panel-root" data-testid="panel-root">
      <header className="panel-head">
        <span className="panel-title">Dictation history</span>
        <span className="panel-head-spacer" />
        <button
          className={showDiscarded ? "panel-toggle on" : "panel-toggle"}
          data-testid="show-discarded"
          title="Show entries saved from discarded takes"
          onClick={() => {
            fire(`panel gesture: show-discarded ${showDiscarded ? "off" : "on"}`);
            setShowDiscarded(!showDiscarded);
          }}
        >
          Show discarded
        </button>
        <button
          className={clearArmed ? "panel-clear armed" : "panel-clear"}
          data-testid="clear-all"
          title="Remove every entry and its saved audio"
          onClick={clearAll}
        >
          {clearArmed ? "Really clear?" : "Clear all"}
        </button>
      </header>
      {audioWarn && (
        <div className="panel-audio-warn" data-testid="panel-audio-warn" role="alert">
          {audioWarn}
        </div>
      )}
      <div className="panel-list" data-testid="panel-list">
        {loadError && <div className="panel-load-error">{loadError}</div>}
        {groups.length === 0 && !loadError && (
          <div className="panel-empty" data-testid="panel-empty">
            No dictation takes yet.
          </div>
        )}
        {groups.map(([label, rows]) => (
          <section key={label} className="panel-day">
            <div className="panel-day-head">{label}</div>
            {rows.map((entry) => {
              const state = redo.get(entry.id);
              return (
                <div
                  key={entry.id}
                  className={
                    (entry.discarded ? "panel-item discarded" : "panel-item") +
                    (selId === entry.id ? " selected" : "")
                  }
                  data-testid={`panel-item-${entry.id}`}
                  onClick={() => {
                    setSelId(entry.id);
                  }}
                >
                  <div className="panel-item-main">
                    <span className="panel-item-text" title={entry.text}>
                      {entry.discarded
                        ? (entry.note ?? "discarded take")
                        : entry.text}
                    </span>
                    <span className="panel-item-time">
                      {timeOf(entry.created_ms)}
                    </span>
                  </div>
                  {entry.discarded && (
                    <div className="panel-item-note">
                      {entry.note ?? "discarded take"}
                    </div>
                  )}
                  <div className="panel-item-actions">
                    <button
                      disabled={busy(entry.id)}
                      onClick={async () => await copyItem(
                        entry,
                        entry.text,
                      )}
                    >
                      Copy
                    </button>
                    <button
                      disabled={busy(entry.id)}
                      onClick={() => {
                        fire(`panel gesture: raw id=${entry.id}`);
                        setRawOpenId(rawOpenId === entry.id ? null : entry.id);
                      }}
                    >
                      Raw
                    </button>
                    <button
                      disabled={busy(entry.id) || !entry.audio}
                      title={
                        entry.audio
                          ? "Re-run this take's saved audio through transcription"
                          : "No saved audio for this take"
                      }
                      onClick={async () => await redoItem(entry)}
                    >
                      {busy(entry.id) ? "Re-transcribing…" : "Re-transcribe"}
                    </button>
                    <button
                      className="panel-delete"
                      disabled={busy(entry.id)}
                      onClick={async () => await deleteItem(entry)}
                    >
                      ✕
                    </button>
                  </div>
                  {state && state.kind === "error" && (
                    <div className="panel-item-error" data-testid={`panel-item-error-${entry.id}`}>
                      Re-transcribe failed: {state.message}
                    </div>
                  )}
                  {rawOpenId === entry.id && (
                    <div className="panel-raw" data-testid={`panel-raw-${entry.id}`}>
                      {entry.raw ? (
                        <span>{entry.raw}</span>
                      ) : (
                        <span className="panel-raw-substitute">
                          (cleaned copy — the server kept no raw transcript)
                          <br />
                          {entry.text}
                        </span>
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </section>
        ))}
      </div>
    </div>
  );
}
