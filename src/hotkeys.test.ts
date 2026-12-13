import { describe, expect, it } from "vitest";
import { describeHotkey, keyName, stagedModifiers } from "./hotkeys";

const ev = (key: string, mods: Partial<KeyboardEvent> = {}): KeyboardEvent =>
  ({
    key,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    altKey: false,
    ...mods,
  }) as KeyboardEvent;

describe("keyName", () => {
  it("uppercases letters regardless of case", () => {
    expect(keyName("v")).toBe("V");
    expect(keyName("V")).toBe("V");
  });

  it("passes digits through verbatim", () => {
    expect(keyName("0")).toBe("0");
    expect(keyName("9")).toBe("9");
  });

  it("maps arrows to Left/Right/Up/Down", () => {
    expect(keyName("ArrowLeft")).toBe("Left");
    expect(keyName("ArrowRight")).toBe("Right");
    expect(keyName("ArrowUp")).toBe("Up");
    expect(keyName("ArrowDown")).toBe("Down");
  });

  it("maps space", () => {
    expect(keyName(" ")).toBe("Space");
  });

  it("accepts navigation keys", () => {
    for (const key of ["Home", "End", "PageUp", "PageDown"]) {
      expect(keyName(key)).toBe(key);
    }
  });

  it("rejects unsupported keys (F-keys, punctuation, Enter, Tab)", () => {
    for (const key of ["F5", ";", "Enter", "Tab", "Delete", "PrintScreen"]) {
      expect(keyName(key)).toBeNull();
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
      expect(describeHotkey(ev(key, { ctrlKey: true }))).toBeNull();
    }
  });

  it("renders ctrl+letter with canonical casing", () => {
    expect(describeHotkey(ev("v", { ctrlKey: true, shiftKey: true }))).toBe("Ctrl+Shift+V");
  });

  it("renders bare letters without modifiers", () => {
    expect(describeHotkey(ev("q"))).toBe("Q");
  });

  it("renders digit combos", () => {
    expect(describeHotkey(ev("1", { ctrlKey: true, altKey: true }))).toBe("Ctrl+Alt+1");
  });

  it("renders arrow combos", () => {
    expect(describeHotkey(ev("ArrowLeft", { ctrlKey: true, shiftKey: true }))).toBe("Ctrl+Shift+Left");
  });

  it("cancels unsupported keys", () => {
    expect(describeHotkey(ev("F5"))).toBe("__cancel__");
    expect(describeHotkey(ev("Enter", { ctrlKey: true }))).toBe("__cancel__");
  });
});
