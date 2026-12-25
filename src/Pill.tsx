import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { commands, events } from "./commands";

/**
 * The Dictation Pill (ticket #197): a dedicated pill window view, driven
 * entirely by the backend's "dictation-state" events (the same stages the
 * executor emits) and the throttled "dictation-level" RMS samples for the
 * waveform. State color language (spec #193): gray idle mic, blue pulsing
 * recording, orange processing, done/failed finals with self-dismiss
 * managed Rust-side. The pill window exists only while a take is live.
 *
 * Every rendered stage reports a `report_pill` receipt — the e2e
 * view-receipt chain for pill states (ripcut-debug.log). The stop button
 * and the idle body click route through `dictate_stop`, the X through
 * `dictate_cancel`: the same paths the hotkey uses (decision #185), with
 * no pill-specific cancel machinery.
 */

export type PillStage =
  | "idle"
  | "recording"
  | "stopping"
  | "transcribing"
  | "delivered"
  | "discarded"
  | "cancelled"
  | "error";

interface DictationStatePayload {
  stage: PillStage;
  error?: string;
}

/** Waveform bars live in the pill: one level sample per bar. */
const WAVE_BARS = 20;
/** The running-peak floor: donor auto-gain lifts quiet mics so speech is
 * visible, with the peak decaying back down between phrases. */
const PEAK_FLOOR = 0.25;
const PEAK_DECAY = 0.999;

export default function Pill() {
  const [stage, setStage] = useState<PillStage>("idle");
  const [error, setError] = useState<string | null>(null);
  // Ref-based waveform buffers render through one force-updating level
  // state; the sample rate (~30/s) is too fast for a state update each.
  const levels = useRef<number[]>([]);
  const peak = useRef<number>(PEAK_FLOOR);
  const [waveTick, setWaveTick] = useState(0);

  useEffect(() => {
    const unlisteners: Array<() => void> = [];
    const wire = async () => {
      unlisteners.push(
        await listen<DictationStatePayload>(events.dictationState, (event) => {
          setError(event.payload.error ?? null);
          setStage(event.payload.stage);
          if (event.payload.stage === "recording") {
            // a fresh take starts its waveform empty
            levels.current = [];
          }
        }),
      );
      unlisteners.push(
        await listen<{ level: number }>(events.dictationLevel, (event) => {
          const level = Math.max(0, Math.min(1, event.payload.level ?? 0));
          peak.current = Math.max(
            PEAK_FLOOR,
            peak.current * PEAK_DECAY,
            level,
          );
          levels.current = [...levels.current.slice(-(WAVE_BARS - 1)), level];
          setWaveTick((t) => t + 1);
        }),
      );
    };
    wire();
    return () => unlisteners.forEach((off) => off());
  }, []);

  useEffect(() => {
    // render receipt: one logged line per rendered stage, the e2e seam
    void invoke(commands.reportPill, { stage }).catch(() => {});
    if (stage === "recording") {
      setWaveTick(0);
    }
  }, [stage]);

  const webview = getCurrentWebviewWindow();

  /** Pill body click while recording: the dependable stop (decision #185).
   * Errors are swallowed: the backend already surfaced the real failure on
   * the state event. */
  const stopTake = () => {
    if (stage === "recording" || stage === "stopping") {
      void invoke(commands.dictateStop).catch(() => {});
    }
  };

  /** Hover X: the cancel gesture, same path the hotkey's cancel uses. */
  const cancelTake = (e: React.MouseEvent) => {
    e.stopPropagation();
    void invoke(commands.dictateCancel).catch(() => {});
  };

  /** Drag start: Tauri's native drag, then the settled position persists
   * (remembered start position). Buttons opt out via stopPropagation. */
  const startDrag = () => {
    void webview
      .startDragging()
      .then(() => webview.outerPosition())
      .then((pos) => invoke(commands.rememberPillPosition, { x: pos.x, y: pos.y }))
      .catch(() => {});
  };

  const wave = (): number[] => {
    void waveTick;
    if (stage === "recording") {
      // bars normalize against the decaying running peak (auto-gain)
      return levels.current.map(
        (l) => Math.max(0.08, Math.min(1, l / peak.current)),
      );
    }
    // processing wave: a fixed idle shimmer while the orange state runs
    return Array.from({ length: WAVE_BARS }, (_, i) => 0.2 + 0.18 * (1 + Math.sin(i / 2)));
  };

  if (stage === "recording" || stage === "stopping" || stage === "transcribing") {
    const processing = stage !== "recording";
    return (
      <div
        className={`pill-body pill-live pill-${stage}`}
        onClick={stopTake}
        onMouseDown={startDrag}
        title={processing ? "Cancel the take and paste nothing" : "Click to stop and transcribe"}
        data-testid="pill-live"
      >
        <button
          className="pill-cancel"
          title="Cancel: discard this take"
          onClick={cancelTake}
        >
          ✕
        </button>
        <Waveform processing={processing} bars={wave()} active={stage === "recording"} />
      </div>
    );
  }

  if (stage === "error") {
    return (
      <div
        className="pill-body pill-error"
        data-testid="pill-error"
        title={error ?? "dictation error"}
      >
        <button className="pill-cancel" title="Dismiss: discard this take" onClick={cancelTake}>
          ✕
        </button>
        <span className="pill-error-text">mic error</span>
      </div>
    );
  }

  if (stage === "delivered") {
    return (
      <div className="pill-body pill-done" data-testid="pill-done" title="Dictated text delivered">
        <span className="pill-done-check">✓</span>
      </div>
    );
  }

  // idle + discarded + cancelled: the window is about to hide; the idle
  // mic is the first beat before the recording render lands.
  return (
    <div className="pill-body pill-idle" data-testid="pill-idle" title="Dictation">
      <span className="pill-idle-mic">🎙</span>
    </div>
  );
}

export function Waveform({
  processing,
  bars,
  active,
}: {
  processing: boolean;
  bars: number[];
  active: boolean;
}) {
  return (
    <div className={`pill-wave ${processing ? "pill-wave-processing" : "pill-wave-recording"}`}>
      {bars.map((level, i) => (
        <span
          key={i}
          className={active ? "pill-bar pill-bar-live" : "pill-bar"}
          style={{ height: `${Math.round(level * 100)}%` }}
        />
      ))}
    </div>
  );
}
