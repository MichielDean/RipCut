/**
 * Keyboard-event → hotkey-string mapping used by the press-to-record
 * control. Extracted as pure functions so recording behavior is unit
 * testable without a DOM.
 */

/** Modifier flags in the canonical combo order RipCut displays. */
export function stagedModifiers(event: KeyboardEvent): string[] {
  const parts: string[] = [];
  if (event.ctrlKey) parts.push("Ctrl");
  if (event.metaKey) parts.push("Cmd");
  if (event.shiftKey) parts.push("Shift");
  if (event.altKey) parts.push("Alt");
  return parts;
}

/** Canonical key label for a KeyboardEvent key value, or null when unsupported. */
export function keyName(key: string): string | null {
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
}

/**
 * Full combo description for a recorded event, or null while only
 * modifiers are held. Returns "__cancel__" for keys RipCut cannot bind.
 */
export function describeHotkey(event: KeyboardEvent): string | null {
  if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) return null;
  const parts = stagedModifiers(event);
  const key = keyName(event.key);
  if (key === null) return "__cancel__";
  return parts.length ? `${parts.join("+")}+${key}` : key;
}
