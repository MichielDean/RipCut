import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

/**
 * Press-to-record hotkey input: focus to start recording, press the key
 * combination (modifiers + key), Escape cancels, Backspace clears.
 * Global hotkeys are suspended while recording so the combo doesn't fire
 * the real action, and re-armed when recording ends.
 */
export default function HotkeyInput({
  value,
  onCommit,
  placeholder,
}: {
  value: string;
  onCommit: (hotkey: string) => void;
  placeholder: string;
}) {
  const [recording, setRecording] = useState(false);
  const [staged, setStaged] = useState<string | null>(null);
  const onBlurFinish = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (!recording) return;

    invoke("suspend_global_hotkeys").catch(() => {});

    const describe = (event: KeyboardEvent): string | null => {
      if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) {
        return null;
      }
      const parts = stagedModifiers(event);
      const key = keyName(event.key);
      if (key === null) return "__cancel__";
      return parts.length ? `${parts.join("+")}+${key}` : key;
    };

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

    const finish = (result: string) => {
      if (result === "__enter_confirmed__") {
        // a bare Enter confirms whatever was staged before
        setRecording(false);
        invoke("resume_global_hotkeys").catch(() => {});
        if (staged && staged.includes("+")) {
          onCommit(staged);
        }
        setStaged(null);
        return;
      }
      setRecording(false);
      invoke("resume_global_hotkeys").catch(() => {});
      setStaged(null);
      onBlurFinish.current = null;
      if (result === "__clear__") {
        onCommit("");
      } else if (result === "__cancel__" || result === null) {
        // keep the previous value
      } else if (result.includes("+")) {
        onCommit(result);
      } else if (result) {
        // a lone key with no modifier: reject the combo
        onCommit(value === result ? value : value);
      }
    };
    // expose finish for blur handling
    onBlurFinish.current = () => finish("__cancel__");

    const onKey = (event: KeyboardEvent) => {
      event.preventDefault();
      event.stopPropagation();
      if (event.key === "Enter") {
        finish("__enter_confirmed__");
        return;
      }
      if (event.key === "Escape") {
        finish("__cancel__");
        return;
      }
      if (event.key === "Backspace") {
        // clear to empty (caller decides what empty means)
        finish("__clear__");
        return;
      }
      const described = describe(event);
      if (described === null) {
        // only modifiers so far: keep waiting, stage the display
        setStaged(stagedModifiers(event).join("\u2026"));
        return;
      }
      finish(described);
    };

    window.addEventListener("keydown", onKey, true);
    window.addEventListener("keyup", blockEvent, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("keyup", blockEvent, true);
      invoke("resume_global_hotkeys").catch(() => {});
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [recording]);

  const display = recording
    ? staged ?? value
    : value;

  return (
    <input
      readOnly
      className={recording ? "hotkey recording" : "hotkey"}
      value={display}
      placeholder={placeholder}
      onFocus={() => setRecording(true)}
      onBlur={() => onBlurFinish.current?.()}
    />
  );
}

const blockEvent = (event: KeyboardEvent) => {
  event.preventDefault();
};
