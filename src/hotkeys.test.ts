import { describe, expect, it } from "vitest";
import { describeHotkey, keyName, stagedModifiers } from "./hotkeys";

const ev = (key: string, mods: Partial<KeyboardEvent> = {}, code = key): KeyboardEvent =>
  ({
    key,
    code,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    altKey: false,
    ...mods,
  }) as KeyboardEvent;

describe("keyName", () => {
  it("shortens KeyX codes to the letter", () => {
    expect(keyName("KeyV")).toBe("V");
    expect(keyName("KeyA")).toBe("A");
  });

  it("shortens DigitN codes to the digit", () => {
    expect(keyName("Digit0")).toBe("0");
    expect(keyName("Digit9")).toBe("9");
  });

  it("maps arrows and space to legacy labels", () => {
    for (const [code, label] of [
      ["ArrowLeft", "Left"],
      ["ArrowRight", "Right"],
      ["ArrowUp", "Up"],
      ["ArrowDown", "Down"],
      ["Space", "Space"],
    ] as const) {
      expect(keyName(code)).toBe(label);
    }
  });

  it("binds every other real key by its code name verbatim", () => {
    for (const code of ["Backquote", "Minus", "BracketLeft", "F5", "Numpad2", "PageUp", "Quote"]) {
      expect(keyName(code)).toBe(code);
    }
  });
});

describe("stagedModifiers", () => {
  it("emits the canonical order Ctrl, Cmd, Shift, Alt", () => {
    expect(stagedModifiers(ev("v", { ctrlKey: true, shiftKey: true, altKey: true, metaKey: true }))).toEqual([
      "Ctrl",
      "Cmd",
      "Shift",
      "Alt",
    ]);
  });

  it("returns empty with no modifiers", () => {
    expect(stagedModifiers(ev("v"))).toEqual([]);
  });
});

describe("describeHotkey", () => {
  it("returns null while only modifiers are held (staging)", () => {
    for (const key of ["Control", "Shift", "Alt", "Meta"]) {
      expect(describeHotkey(ev(key, { ctrlKey: true }, "ControlLeft"))).toBeNull();
    }
  });

  it("renders ctrl+letter with canonical casing", () => {
    expect(describeHotkey(ev("v", { ctrlKey: true, shiftKey: true }, "KeyV"))).toBe("Ctrl+Shift+V");
  });

  it("renders ctrl+backquote", () => {
    expect(describeHotkey(ev("`", { ctrlKey: true }, "Backquote"))).toBe("Ctrl+Backquote");
  });

  it("cancels on Escape", () => {
    expect(describeHotkey(ev("Escape", {}, "Escape"))).toBe("__cancel__");
  });

  it("renders a bare key with no modifiers", () => {
    expect(describeHotkey(ev("q", {}, "KeyQ"))).toBe("Q");
  });

  it("renders punctuation combos by code name", () => {
    expect(describeHotkey(ev("-", { ctrlKey: true, altKey: true }, "Minus"))).toBe("Ctrl+Alt+Minus");
  });
});
