import { describe, expect, it } from "vitest";
import { linuxModeLabel, type PlatformStatus } from "./App";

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
    ).toBe("x11 · XGrabKey · way");
  });

  it("reports both degraded paths as tray-only", () => {
    expect(
      linuxModeLabel(status({ shortcuts: "unavailable", paste: "unavailable" })),
    ).toBe("no hotkeys · no paste (use the tray)");
  });

  it("keeps paste visible when only hotkeys are gone", () => {
    expect(linuxModeLabel(status({ shortcuts: "unavailable", paste: "xdotool" }))).toBe(
      "no global hotkeys · paste xdotool",
    );
  });

  it("omits missing fields without stray separators", () => {
    expect(linuxModeLabel(status({ shortcuts: "XGrabKey" }))).toBe("XGrabKey");
  });

  it("returns empty for an all-empty status", () => {
    expect(linuxModeLabel(status({}))).toBe("");
  });
});
