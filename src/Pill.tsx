import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { commands, events } from "./commands";

/**
 * The Dictation Pill (ticket #197): a dedicated pill window view, driven
 * entirely by the backend's "dictation-state" events (the same stages the
 * executor emits) and the throttled "dictation-level" RMS samples for the
 * waveform. State language (spec #193): one dark glass pill whose accent
 * carries the state — recording is deliberately glow-free (the waveform is
 * the feedback), transcribing shows a spinner orb (amber), delivered a
 * green orb, error/unavailable their own accents — with self-dismiss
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
  | "unavailable"
  | "error";

interface DictationStatePayload {
  stage: PillStage;
  error?: string;
  /** The take's generation token (newer schema). A token-bearing stage
   * that is not the take the pill currently shows is a late result from
   * an older take — dropped, never rendered (the Rust emit guard and the
   * dismissal epoch are the backend-side belts). */
  token?: number | null;
}

/** Waveform bars live in the pill: one level sample per bar. The lane is
 * the donor shape: 19 thin 2px bars with 2px gaps in a narrow lane, tape
 * gliding left at 30px/s. */
const WAVE_BARS = 19;
const WAVE_TRACK_BARS = WAVE_BARS + 1; // one right-edge buffer bar
const WAVE_PITCH_PX = 4; // 2px bar + 2px gap
const WAVE_SPEED_PX_PER_SEC = 30;
const WAVE_BAR_MIN_PX = 2;
const WAVE_BAR_MAX_PX = 22;
/** The running-peak floor: donor auto-gain lifts quiet mics so speech is
 * visible, with the peak decaying back down between phrases (~3%/s at the
 * ~30 sample/s pace). */
const PEAK_FLOOR = 0.25;
const PEAK_DECAY = 0.999;
/** Perceptual carve: quiet mics read as motion, hot bursts do not pin. */
const LEVEL_EXPONENT = 0.68;

export default function Pill() {
  const [stage, setStage] = useState<PillStage>("idle");
  const [error, setError] = useState<string | null>(null);
  // The token of the take the pill currently shows: the latest
  // token-bearing stage accepted. A token-bearing event with a different
  // token is a stale take's late result and drops.
  const shownToken = useRef<number | null>(null);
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
          const token = event.payload.token ?? null;
          if (token !== null) {
            if (event.payload.stage === "recording") {
              // a fresh take claims the pill identity: its results own
              // the pill until the next recording event
              shownToken.current = token;
            } else if (
              shownToken.current !== null &&
              token !== shownToken.current
            ) {
              // someone else's take: its late stage is dropped entirely
              return;
            }
          }
          setError(event.payload.error ?? null);
          setStage(event.payload.stage);
          if (event.payload.stage === "recording") {
            // a fresh take starts its waveform empty, auto-gain reset: a
            // stale loud peak from the last take must not flatten it
            levels.current = [];
            peak.current = PEAK_FLOOR;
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
          levels.current = [...levels.current.slice(-WAVE_BARS), level];
          // one render per sample (~30/s of a tiny tree — cheap to paint,
          // and the bars stay in lockstep with the audio)
          setWaveTick((t) => t + 1);
        }),
      );
    };
    wire();
    return () => unlisteners.forEach((off) => off());
  }, []);

  useEffect(() => {
    // render receipt: one logged line per rendered stage, the e2e seam
    fire(commands.reportPill, { stage });
    if (stage === "recording") {
      setWaveTick(0);
    }
  }, [stage]);

  const webview = getCurrentWebviewWindow();

  /** Fires whenever an invoke is too important to fail silently: the
   * receipt chain is the e2e seam, so a broken call is visible noise,
   * never a swallowed no-op. */
  const fire = (cmd: string, args?: Record<string, unknown>) => {
    void invoke(cmd, args).catch((error) =>
      console.error(`pill invoke ${cmd} failed:`, error),
    );
  };

  /** The pill body's click: the dependable gesture (decision #185). While
   * recording it stops and sends like the hotkey release; the terminal
   * stages (the take already ended) dismiss the pill — an upload in
   * flight is not abortable, so cancel would be a silent no-op. A
   * just-finished drag suppresses the trailing click. */
  const bodyClick = () => {
    if (dragged.current) {
      dragged.current = false;
      return;
    }
    if (stage === "recording") {
      fire(commands.pillLog, { message: "pill gesture: stop click" });
      fire(commands.dictateStop);
    } else {
      fire(commands.pillLog, { message: "pill gesture: dismiss click" });
      fire(commands.dismissPill);
    }
  };

  /** Hover X: the same cancel path the hotkey's cancel uses while a take
   * is live; the terminal stages dismiss the pill itself. mousedown and
   * pointerdown both stop propagating so the drag arm never swallows the
   * click with a native drag session. */
  const cancelTake = (e: React.MouseEvent) => {
    e.stopPropagation();
    e.preventDefault();
    if (stage === "recording") {
      fire(commands.pillLog, { message: "pill gesture: cancel x" });
      fire(commands.dictateCancel);
    } else {
      fire(commands.pillLog, { message: "pill gesture: dismiss x" });
      fire(commands.dismissPill);
    }
  };
  const stopDragArm = (e: React.MouseEvent) => {
    e.stopPropagation();
  };

  /** Drag after a real move (the donor pattern): a bare click must stay
   * a click (stop-the-take), so pointerdown only arms a threshold; the
   * native drag starts once the pointer moves past a few pixels, and the
   * settled position is remembered for the next take. */
  const drag = useRef<{ x: number; y: number } | null>(null);
  const dragged = useRef(false);
  const armDrag = (e: React.PointerEvent) => {
    drag.current = { x: e.clientX, y: e.clientY };
    dragged.current = false;
  };
  const moveDrag = (e: React.PointerEvent) => {
    const d = drag.current;
    if (!d || dragged.current) return;
    if (Math.abs(e.clientX - d.x) + Math.abs(e.clientY - d.y) <= 6) return;
    dragged.current = true;
    void webview
      .startDragging()
      .then(() => webview.outerPosition())
      .then((pos) => invoke(commands.rememberPillPosition, { x: pos.x, y: pos.y }))
      .catch((error) => {
        // a refused drag (Wayland best-effort, platform refusal) never
        // moved the pill: the gesture goes back to being a click
        dragged.current = false;
        console.error("pill drag remember failed:", error);
      });
  };
  const endDrag = () => {
    drag.current = null;
  };

  // Fixed footprint (the window never resizes): the waveform bar is the
  // pill's body from the first frame; before the first audible sample the
  // bars render at their floor so the pill reads as armed, not frozen.

  const wave = (): number[] => {
    void waveTick;
    // bars normalize against the decaying running peak (auto-gain), each
    // carved by the perceptual exponent; oldest sits at the lane's left
    // edge and the newest enters at the right — zero reads as a resting
    // placeholder dot
    const live = levels.current
      .slice(-WAVE_BARS)
      .map((l) => Math.pow(Math.max(0, Math.min(1, l / peak.current)), LEVEL_EXPONENT));
    while (live.length < WAVE_BARS) live.unshift(0);
    return live;
  };

  if (stage === "recording") {
    return (
      <div
        className="pill-body pill-live"
        onClick={bodyClick}
        onPointerDown={armDrag}
        onPointerMove={moveDrag}
        onPointerUp={endDrag}
        title="Click to stop and transcribe"
        data-testid="pill-live"
      >
        <button
          className="pill-cancel"
          title="Cancel: discard this take"
          onMouseDown={stopDragArm}
          onPointerDown={stopDragArm}
          onClick={cancelTake}
        >
          ✕
        </button>
        <span className="pill-mic" data-testid="pill-mic">🎙</span>
        <span className="pill-divider" />
        <Waveform values={wave()} active />
      </div>
    );
  }

  if (stage === "stopping" || stage === "transcribing") {
    // the busy beat: a small orb with a spinner — the upload is in flight
    // and the take cannot be cancelled by the pill; a click dismisses the
    // window early. macOS floats the orb alone; elsewhere the dark window
    // frame is the honest hit region, so the orb sits inside it.
    return (
      <div
        className="pill-body pill-busy"
        onClick={bodyClick}
        onPointerDown={armDrag}
        onPointerMove={moveDrag}
        onPointerUp={endDrag}
        title="Click to dismiss — the transcribe continues"
        data-testid="pill-busy"
      >
        <span className="pill-orb">
          <span className="pill-spinner" aria-hidden="true" />
          <span className="pill-mic pill-mic-busy">🎙</span>
        </span>
      </div>
    );
  }

  if (stage === "error" || stage === "unavailable") {
    return (
      <div
        className={`pill-body pill-error ${stage === "unavailable" ? "pill-unavailable" : ""}`}
        data-testid={stage === "unavailable" ? "pill-unavailable" : "pill-error"}
        title={
          error ??
          (stage === "unavailable" ? "dictation server not responding" : "dictation error")
        }
        onClick={bodyClick}
      >
        <button
          className="pill-cancel"
          title="Dismiss: discard this take"
          onMouseDown={stopDragArm}
          onPointerDown={stopDragArm}
          onClick={cancelTake}
        >
          ✕
        </button>
        <span className="pill-error-text">
          {(error ??
            (stage === "unavailable"
              ? "dictation server not responding"
              : "dictation error")
          ).slice(0, 60)}
        </span>
      </div>
    );
  }

  if (stage === "delivered") {
    return (
      <div className="pill-body pill-done" data-testid="pill-done" title="Dictated text delivered">
        <span className="pill-orb">
          <span className="pill-done-check">✓</span>
        </span>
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

/** The tape-glide waveform: each level commit lights the incoming bar at
 * the lane's right edge while the whole strip glides left, so the wave
 * reads as one continuous conveyor rather than a row of blinking bars.
 * Commits ride the ~30/s level events (deterministic, testable); the
 * rAF loop only adds the sub-pixel glide between commits. */
export function Waveform({ values, active }: { values: number[]; active: boolean }) {
  const trackRef = useRef<HTMLDivElement | null>(null);
  const barRefs = useRef<Array<HTMLSpanElement | null>>([]);
  const shiftAt = useRef(0);

  useLayoutEffect(() => {
    for (let i = 0; i < WAVE_TRACK_BARS; i += 1) {
      const bar = barRefs.current[i];
      if (!bar) continue;
      const v = i < values.length ? values[i] : 0;
      const h = WAVE_BAR_MIN_PX + v * (WAVE_BAR_MAX_PX - WAVE_BAR_MIN_PX);
      bar.style.height = `${Math.round(h)}px`;
      // level-driven opacity: a quiet mic reads as motion, not a dead
      // lane; unrecorded placeholders sit dimmer still
      bar.style.opacity = String(
        v <= 0.01 ? 0.24 : 0.42 + Math.min(1, v * 1.5) * 0.48,
      );
    }
    shiftAt.current = performance.now();
    if (trackRef.current) trackRef.current.style.transform = "translate3d(0, 0, 0)";
  });

  useEffect(() => {
    if (!active) return;
    // reduced motion: the per-commit step carries the feedback alone
    if (window.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches) return;
    let raf = 0;
    const loop = (now: number) => {
      const f = Math.min(
        WAVE_PITCH_PX,
        ((now - shiftAt.current) / 1000) * WAVE_SPEED_PX_PER_SEC,
      );
      const track = trackRef.current;
      if (track) track.style.transform = `translate3d(${-f}px, 0, 0)`;
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, [active]);

  return (
    <div className="pill-wave">
      <div className="pill-wave-track" ref={trackRef}>
        {Array.from({ length: WAVE_TRACK_BARS }, (_, i) => (
          <span
            key={i}
            className={active ? "pill-bar pill-bar-live" : "pill-bar"}
            ref={(el) => {
              barRefs.current[i] = el;
            }}
            style={{ height: `${WAVE_BAR_MIN_PX}px`, opacity: String(0.24) }}
          />
        ))}
      </div>
    </div>
  );
}
