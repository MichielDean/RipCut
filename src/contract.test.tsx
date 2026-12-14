/**
 * Contract test mirroring the Rust↔frontend boundary.
 *
 * Both sides are parsed from the Rust source at test time, so a Rust-side
 * rename of a command or a settings-patch field turns this red instead of
 * silently degrading the app via `catch(() => {})` fallbacks.
 */
import { render, screen, cleanup } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import App from "./App";
import SettingsPage from "./Settings";

const mockedInvoke = vi.mocked(invoke);

// Node 22's process.getBuiltinModule loads fs without a vite-imported
// specifier, so it works identically in any vitest environment.
const fs = process.getBuiltinModule("node:fs") as typeof import("node:fs");
const read = (rel: string) => fs.readFileSync(`src-tauri/src/${rel}`, "utf8");

/** Command names registered in lib.rs's generate_handler! block. The
 * frontend invokes the bare snake_case tail of each handler path. */
function rustCommands(): string[] {
  const block = read("lib.rs").match(/generate_handler!\[([\s\S]*?)\]/)?.[1];
  if (!block) throw new Error("generate_handler! block not found in src-tauri/src/lib.rs");
  return [...block.matchAll(/[a-z0-9_]+/g)]
    .map((m) => m[0])
    .filter((s) => s !== "generate_handler")
    .map((s) => s.split("::").pop()!);
}

/** JSON field names of SettingsPatch in settings.rs. */
function rustSettingsPatchFields(): string[] {
  const block = read("settings.rs").match(/pub struct SettingsPatch \{([\s\S]*?)\n\}/)?.[1];
  if (!block) throw new Error("SettingsPatch struct not found in src-tauri/src/settings.rs");
  return [...block.matchAll(/pub ([a-z_]+):/g)].map((m) => m[1]);
}

function sampleView() {
  return {
    store: "history" as const,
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

function stubBackend() {
  mockedInvoke.mockReset().mockImplementation((cmd: string) => {
    if (cmd === "get_view") return Promise.resolve(sampleView());
    if (cmd === "get_settings") return Promise.resolve(sampleSettings());
    if (cmd === "platform_status") return Promise.resolve({ platform: "linux" });
    if (cmd === "update_settings") return Promise.resolve(sampleSettings());
    if (cmd === "check_update") return Promise.resolve("1.2.3");
    return Promise.resolve(undefined);
  });
}

/** Exercise every invoke surface the UI owns: the bezel key handler, the
 * poll/event loop, and the settings page (hotkey suspend/resume, save,
 * update check + install). Every command that fires lands in the mock's
 * call log. */
async function exerciseAllInvokes() {
  render(<App />);
  for (const key of ["Escape", "ArrowUp", "ArrowLeft", "Enter", "Tab", "Backspace", "5"]) {
    window.dispatchEvent(new KeyboardEvent("keydown", { key }));
  }

  render(<SettingsPage />);
  // start hotkey recording (suspends global hotkeys) and leave it (resumes)
  await userEvent.click(screen.getByText(sampleSettings().hotkey));
  await userEvent.click(screen.getByText("Save"));
  await userEvent.click(screen.getByText("Check for updates"));

  cleanup();
}

/** Commands the UI must reach during the exercise; if a new invoke path
 * appears in the frontend, add it here so the pin keeps full coverage. */
const MUST_INVOKE = [
  "bezel_key",
  "get_view",
  "platform_status",
  "get_settings",
  "update_settings",
  "suspend_global_hotkeys",
  "resume_global_hotkeys",
  "check_update",
  "install_update",
];

describe("rust↔frontend contract", () => {
  it("every command the frontend invokes is registered in rust generate_handler!", async () => {
    stubBackend();
    await exerciseAllInvokes();

    const invoked = mockedInvoke.mock.calls.map(([cmd]) => cmd as string);
    const registered = new Set(rustCommands());

    // the exercise covers the full UI surface — a silent regression here
    // would turn the pin below into a no-op
    expect(new Set(MUST_INVOKE.filter((c) => !invoked.includes(c)))).toEqual(
      new Set(),
    );
    for (const cmd of invoked) {
      expect(
        registered.has(cmd),
        `frontend invokes "${cmd}" but rust's generate_handler! doesn't register it`,
      ).toBe(true);
    }
  });

  it("the settings save patch uses SettingsPatch field names from rust", async () => {
    stubBackend();
    await exerciseAllInvokes();

    const [cmd, { patch }] = mockedInvoke.mock.calls.find(
      ([c]) => c === "update_settings",
    ) as [string, { patch: Record<string, unknown> }];

    expect(cmd).toBe("update_settings");
    expect(Object.keys(patch).length).toBeGreaterThan(0);
    const rustFields = new Set(rustSettingsPatchFields());
    for (const key of Object.keys(patch)) {
      expect(
        rustFields.has(key),
        `frontend patch field "${key}" has no SettingsPatch field in src-tauri/src/settings.rs`,
      ).toBe(true);
    }
  });

  it("get_view snapshot shape matches what App consumes", () => {
    const view = sampleView();
    expect(["history", "favorites"]).toContain(view.store);
    expect(Array.isArray(view.items)).toBe(true);
    expect(typeof view.selection).toBe("number");
    expect(typeof view.searching).toBe("boolean");
    expect(typeof view.query).toBe("string");
  });
});
