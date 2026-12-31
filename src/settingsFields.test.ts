// The field-commit registry's own tests: the per-field merge rules and the
// number field's blur commit protocol live here as table assertions —
// the bug class they pin is a cleared depth field committing 0 and
// clamping to 1 server-side.
import { describe, expect, it } from "vitest";
import { commitNumber, mergeApplied } from "./settingsFields";

const updated = {
  hotkey: "Ctrl+Shift+V",
  hotkey_prev: "Ctrl+Shift+Left",
  hotkey_next: "Ctrl+Shift+Right",
    hotkey_dictate: "Ctrl+Shift+D",
    hotkey_resend: "",
    dictation_trigger_mode: "hold",
  pill_placement: "bottom-center",
  history_limit: 42,
  cancel_key: "space",
  start_minimized: true,
  move_pasted_to_top: false,
  dictation_endpoint: "http://127.0.0.1:11435",
  dictation_device: "",
  dictation_model: "",
  dictation_cleanup_endpoint: "",
  dictation_cleanup_model: "",
  dictation_cleanup_prompt: "",
  dictation_custom_names: "",
  dictation_custom_dictionary: "",
  dictation_keep_in_history: false,
  exclusions: [],
  window_size: { width: 700, height: 600 },
};

describe("mergeApplied", () => {
  it("a plain field takes the applied value", () => {
    expect(mergeApplied("hotkey", "Ctrl+Shift+G", updated)).toEqual({
      hotkey: "Ctrl+Shift+G",
    });
    expect(mergeApplied("start_minimized", true, updated)).toEqual({
      start_minimized: true,
    });
  });

  it("a normalized field takes the backend response's value", () => {
    // the sent value was 0; the backend clamped and published 42 — the
    // draft must show what's live, not what was sent
    expect(mergeApplied("history_limit", 0, updated)).toEqual({
      history_limit: 42,
    });
    expect(mergeApplied("cancel_key", "SPACE", updated)).toEqual({
      cancel_key: "space",
    });
  });

  it("the exclusions editor keeps the text being edited", () => {
    expect(
      mergeApplied("exclusions", [{ pattern: "x" }], updated),
    ).toEqual({});
  });

  it("window geometry carries no UI draft", () => {
    expect(
      mergeApplied("window_size", { width: 700, height: 600 }, updated),
    ).toEqual({});
  });

  it("the dictation fields take the applied value", () => {
    expect(
      mergeApplied("dictation_endpoint", "http://192.168.1.20:11435", updated),
    ).toEqual({ dictation_endpoint: "http://192.168.1.20:11435" });
    expect(mergeApplied("dictation_device", "Blue Yeti", updated)).toEqual({
      dictation_device: "Blue Yeti",
    });
    expect(
      mergeApplied("dictation_keep_in_history", true, updated),
    ).toEqual({ dictation_keep_in_history: true });
  });
});

describe("commitNumber", () => {
  it("a complete number commits and becomes the draft", () => {
    expect(commitNumber("300", 100)).toEqual({ draft: 300, value: 300 });
  });

  it("a cleared field restores the committed value and sends nothing", () => {
    // the backend-side clamp 0→1 would silently wipe history; the restore
    // never reaches the backend, so there is nothing to clamp
    expect(commitNumber("", 100)).toEqual({ draft: 100, value: null });
    expect(commitNumber("   ", 100)).toEqual({ draft: 100, value: null });
  });

  it("an unusable edit restores the committed value and sends nothing", () => {
    expect(commitNumber("1e999", 100)).toEqual({ draft: 100, value: null });
    expect(commitNumber("abc", 100)).toEqual({ draft: 100, value: null });
  });

  it("out-of-range numbers commit: the backend is the range authority", () => {
    // 1 and 5000 are the backend's call to accept, clamp, or reject —
    // a second UI-side range is what makes the cleared-field bug lethal
    expect(commitNumber("5000", 100)).toEqual({ draft: 5000, value: 5000 });
    expect(commitNumber("1", 100)).toEqual({ draft: 1, value: 1 });
  });
});
