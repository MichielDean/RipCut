import { describe, expect, it } from "vitest";
import { linuxDictationNote, linuxModeLabel, type PlatformStatus } from "./App";

const status = (s: Partial<PlatformStatus>): PlatformStatus => ({
  platform: "linux",
  ...s,
});

describe("linuxModeLabel", () => {
  it("summarizes full capability", () => {
    expect(
      linuxModeLabel(
        status({ session: "x11", shortcuts: "XGrabKey", paste: "way" }),
      ),
    ).toBe("x11 · XGrabKey · paste way");
  });

  it("names the wayland portal fallback honestly (#202)", () => {
    expect(
      linuxModeLabel(
        status({
          session: "wayland",
          shortcuts: "unavailable",
          paste: "ydotool",
        }),
      ),
    ).toBe("wayland · no global hotkeys · dictation: tray/pill button · paste ydotool");
  });

  it("reports a bound portal as the shortcut mechanism", () => {
    expect(
      linuxModeLabel(
        status({ session: "wayland", shortcuts: "portal", paste: "wtype" }),
      ),
    ).toBe("wayland · portal · paste wtype");
  });

  it("reports both degraded paths as tray-only on x11", () => {
    expect(
      linuxModeLabel(status({ session: "x11", shortcuts: "unavailable", paste: "unavailable" })),
    ).toBe("x11 · no global hotkeys · paste unavailable");
  });

  it("keeps paste visible when only hotkeys are gone", () => {
    expect(linuxModeLabel(status({ shortcuts: "unavailable", paste: "xdotool" }))).toBe(
      "no global hotkeys · paste xdotool",
    );
  });

  it("omits missing fields without stray separators", () => {
    expect(linuxModeLabel(status({ shortcuts: "XGrabKey" }))).toBe("XGrabKey");
  });

  it("returns the fallback line for an all-empty status", () => {
    expect(linuxModeLabel(status({}))).toBe("no hotkeys · no paste (use the tray)");
  });
});

describe("linuxDictationNote", () => {
  it("explains the fallback on an unavailable wayland session", () => {
    expect(
      linuxDictationNote(
        status({ session: "wayland", shortcuts: "unavailable" }),
      ),
    ).toContain("tray menu");
  });

  it("stays silent on capable sessions", () => {
    expect(linuxDictationNote(status({ session: "wayland", shortcuts: "portal" }))).toBe("");
    expect(linuxDictationNote(status({ session: "x11", shortcuts: "unavailable" }))).toBe("");
    expect(linuxDictationNote(status({ platform: "macos" }))).toBe("");
  });
});
