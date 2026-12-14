import { useEffect, useRef, useState } from "react";
import { commands } from "./commands";
import { invoke } from "@tauri-apps/api/core";

/**
 * Press-to-record hotkey control, following the standard keybind-editor
 * pattern (Discord/VS Code/GitHub): a pill showing the current combo with
 * an edit glyph; click to record; the pill pulses "Press keys…" and a
 * caption reminds you Esc cancels / Backspace clears. Global hotkeys are
 * suspended while recording so the combo doesn't fire the real action,
 * and re-armed when recording ends.
 */
export default function HotkeyInput({
  label,
  value,
  onCommit,
  pending,
}: {
  label: string;
  value: string;
  onCommit: (hotkey: string) => void;
  pending?: string;
}) {
  const [recording, setRecording] = useState(false);
  const [display, setDisplay] = useState<string | null>(null);
  const onBlurFinish = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (!recording) return;

    invoke(commands.suspendGlobalHotkeys).catch(() => {});

    const stagedModifiers = (event: KeyboardEvent): string[] => {
      const parts: string[] = [];
      if (event.ctrlKey) parts.push("Ctrl");
      if (event.metaKey) parts.push("Cmd");
      if (event.shiftKey) parts.push("Shift");
      if (event.altKey) parts.push("Alt");
      return parts;
    };

    const keyName = (key: string): string | null => {
      if (/^[a-zA-Z]$/.test(key)) return key.toUpperCase();
      if (/^[0-9]$/.test(key)) return key;
      const named: Record<string, string> = {
        ArrowLeft: "Left",
        ArrowRight: "Right",
        ArrowUp: "Up",
        ArrowDown: "Down",
        " ": "Space",
      };
      if (key in named) return named[key];
      if (["Home", "End", "PageUp", "PageDown"].includes(key)) return key;
      return null;
    };

    const describe = (event: KeyboardEvent): string | null => {
      if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) return null;
      const parts = stagedModifiers(event);
      const key = keyName(event.key);
      if (key === null) return "__cancel__";
      return parts.length ? `${parts.join("+")}+${key}` : key;
    };

    const finish = (result: string) => {
      setRecording(false);
      onBlurFinish.current = null;
      invoke(commands.resumeGlobalHotkeys).catch(() => {});
      if (result === "__clear__") {
        onCommit("");
      } else if (result !== "__cancel__" && result && result.includes("+")) {
        onCommit(result);
      }
      setDisplay(null);
    };
    onBlurFinish.current = () => finish("__cancel__");

    const onKey = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Escape") {
        finish("__cancel__");
        return;
      }
      if (event.key === "Backspace") {
        finish("__clear__");
        return;
      }
      const described = describe(event);
      if (described === null) {
        // modifiers only so far: stage the partial combo in the pill
        setDisplay(stagedModifiers(event).join("+") + "+…");
        return;
      }
      finish(described);
    };

    window.addEventListener("keydown", onKey, true);
    window.addEventListener("keyup", blockEvent, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("keyup", blockEvent, true);
      invoke(commands.resumeGlobalHotkeys).catch(() => {});
    };
  }, [recording, onCommit]);

  return (
    <div className="hotkey-row">
      <span className="hotkey-label">{label}</span>
      <button
        type="button"
        className={
          recording ? "hotkey-pill hotkey-recording" : "hotkey-pill"
        }
        onClick={() => {
          if (recording) {
            onBlurFinish.current?.();
          } else {
            setRecording(true);
          }
        }}
      >
        <span className="hotkey-value">
          {recording ? display ?? pending ?? "Press keys…" : value}
        </span>
        <span className="hotkey-glyph">{recording ? "⏺" : "✎"}</span>
      </button>
      {recording && (
        <div className="hotkey-caption">Press keys · Esc cancel · ⌫ clear</div>
      )}
    </div>
  );
}

const blockEvent = (event: KeyboardEvent) => event.preventDefault();
