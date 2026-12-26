// Pure keyboard-event → hotkey-string mapping for the press-to-record control.
// Keys bind by their KeyboardEvent.code (DOM physical-code vocabulary):
// any real key parses, on both sides — frontend stores the code, backend
// Code::from_str accepts the same vocabulary. No maintainable allowlist.

/** Modifier flags in the canonical combo order RipCut displays. */
export function stagedModifiers(event: KeyboardEvent): string[] {
  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.metaKey) parts.push("Cmd");
  if (event.shiftKey) parts.push("Shift");
  if (event.altKey) parts.push("Alt");
  return parts;
}

/** Pretty label for a physical key code; never null for a real key name. */
export function keyName(code: string): string | null {
  // common classes keep their short legacy labels: letters ("KeyV" → "V"),
  // digits ("Digit5" → "5"), and the named keys below
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  const named: Record<string, string> = {
    ArrowLeft: "Left",
    ArrowRight: "Right",
    ArrowUp: "Up",
    ArrowDown: "Down",
    Space: "Space",
  };
  if (code in named) return named[code];
  // everything else binds under its code name verbatim ("Backquote",
  // "Minus", "Numpad2", "F5", …); the backend parses the same vocabulary
  return code;
}

/**
 * Full combo description for a recorded event, or null while only
 * modifiers are held. Returns "__cancel__" for Escape (RipCut's cancel
 * key path); every other real key binds.
 */
export function describeHotkey(event: KeyboardEvent): string | null {
  if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) return null;
  if (event.code === "Escape") return "__cancel__";
  const parts = stagedModifiers(event);
  const key = keyName(event.code);
  if (!key) return "__cancel__";
  return parts.length ? `${parts.join("+")}+${key}` : key;
}
