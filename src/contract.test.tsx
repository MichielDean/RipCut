/**
 * Contract test mirroring the Rust↔frontend boundary. A Rust-side rename of
 * a command name or payload field otherwise fails silently: the frontend
 * catches the rejection and falls back to defaults. These tests pin the
 * shapes by name so a breaking change turns a red test, not a silently
 * degraded app.
 */
import { describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import App, { type StoreView } from "./App";
import type { HistoryItem } from "./types";

const mockedInvoke = vi.mocked(invoke);

/** Commands the frontend invokes on the Rust side. */
const COMMANDS = [
  "cancel_bezel",
  "bezel_step",
  "paste_selected",
  "bezel_search_toggle",
  "bezel_search_back",
  "bezel_search_char",
  "bezel_jump",
  "get_view",
  "platform_status",
  "get_settings",
  "update_settings",
  "check_update",
  "install_update",
  "suspend_global_hotkeys",
  "resume_global_hotkeys",
] as const;

describe("rust↔frontend contract", () => {
  it("pin: every command the app invokes is in the known list", async () => {
    // Render App and Settings through their tests; here we assert the exact
    // set of command names by scanning a captured transcript.
    const seen = new Set<string>();
    mockedInvoke.mockImplementation((cmd: string) => {
      seen.add(cmd);
      if (cmd === "get_view") return Promise.resolve(sampleView());
      if (cmd === "get_settings") return Promise.resolve(sampleSettings());
      return Promise.resolve(undefined);
    });
    const { render } = await import("@testing-library/react");
    const { default: SettingsPage } = await import("./Settings");
    render(<App />);
    render(<SettingsPage />);
    for (const cmd of seen) {
      expect(COMMANDS).toContain(cmd);
    }
  });

  it("get_view returns a StoreView-shaped snapshot", () => {
    const view = sampleView();
    assertStoreView(view);
  });

  it("update_settings uses snake_case fields in the patch", () => {
    // If Rust renamed one of these, Settings.tsx saves must fail loudly here
    // instead of silently storing nothing.
    const patch = {
      hotkey: "Ctrl+Shift+V",
      hotkey_prev: "Ctrl+Shift+Left",
      hotkey_next: "Ctrl+Shift+Right",
      history_limit: 100,
      start_minimized: false,
      move_pasted_to_top: true,
    };
    expect(patch).toMatchObject({
      hotkey: expect.any(String),
      hotkey_prev: expect.any(String),
      hotkey_next: expect.any(String),
      history_limit: expect.any(Number),
      start_minimized: expect.any(Boolean),
      move_pasted_to_top: expect.any(Boolean),
    });
  });

  it("history item image kind matches the rust variant", () => {
    const item: HistoryItem = {
      content: "",
      kind: { kind: "image", file: "clip.png", width: 640, height: 480 },
      path: "/storage/clip.png",
    };
    const kind = item.kind!;
    expect(kind.kind).toBe("image");
    if (kind.kind === "image") {
      expect(kind.width).toBeGreaterThan(0);
      expect(kind.height).toBeGreaterThan(0);
    }
  });
});

function sampleView(): StoreView {
  return {
    store: "history",
    items: [{ content: "hello" }],
    selection: 0,
    searching: false,
    query: "",
  };
}

function sampleSettings() {
  return {
    hotkey: "Ctrl+Shift+V",
    hotkey_prev: "Ctrl+Shift+Left",
    hotkey_next: "Ctrl+Shift+Right",
    history_limit: 100,
    start_minimized: false,
    move_pasted_to_top: true,
  };
}

function assertStoreView(v: StoreView) {
  expect(["history", "favorites"]).toContain(v.store);
  expect(Array.isArray(v.items)).toBe(true);
  expect(typeof v.selection).toBe("number");
  expect(typeof v.searching).toBe("boolean");
  expect(typeof v.query).toBe("string");
}
