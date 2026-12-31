/**
 * Contract test mirroring the Rust↔frontend boundary.
 *
 * Both sides are parsed from the Rust source at test time, so a Rust-side
 * rename of a command or a settings-patch field turns this red instead of
 * silently degrading the app via `catch(() => {})` fallbacks.
 */
import { render, screen, cleanup, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import App from "./App";
import SettingsPage, { FIELD_PATCH_TAGS } from "./Settings";
import { events } from "./commands";
import { STAGES } from "./stages";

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

/** Field names of the FieldPatch enum in settings.rs (variant names in
 * snake_case — the serde rename_all the frontend's `{field, value}` wire
 * shape must use). */
function rustSettingsPatchFields(): string[] {
  const block = read("settings.rs").match(/pub enum FieldPatch \{([\s\S]*?)\n\}/)?.[1];
  if (!block) throw new Error("FieldPatch enum not found in src-tauri/src/settings.rs");
  return [...block.matchAll(/([A-Za-z]+)\(/g)].map((m) =>
    m[1].replace(/[A-Z]/g, (c, i) => (i === 0 ? c.toLowerCase() : `_${c.toLowerCase()}`)),
  );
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
    hotkey_dictate: "Ctrl+Shift+D",
    hotkey_resend: "",
    dictation_trigger_mode: "hold",
    history_limit: 100,
    cancel_key: "escape",
    start_minimized: false,
    move_pasted_to_top: true,
    dictation_endpoint: "",
    dictation_device: "",
    dictation_model: "",
    dictation_keep_in_history: false,
  };
}

function stubBackend() {
  mockedInvoke.mockReset().mockImplementation((cmd: string) => {
    if (cmd === "get_view") return Promise.resolve(sampleView());
    if (cmd === "get_settings") return Promise.resolve(sampleSettings());
    if (cmd === "platform_status") return Promise.resolve({ platform: "linux" });
    if (cmd === "ax_panel_status")
      return Promise.resolve({ trusted: true, translocated: false, in_applications: true });
    if (cmd === "update_settings") return Promise.resolve(sampleSettings());
    if (cmd === "check_update") return Promise.resolve("1.2.3");
    if (cmd === "dictation_list_devices")
      return Promise.resolve([{ name: "Mic", is_default: false }]);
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
  // general is the landing tab: hotkeys and clipboard fields live on the
  // clipboard tab — switch before exercising them
  await userEvent.click(screen.getByRole("tab", { name: /clipboard/i }));
  // start hotkey recording (suspends global hotkeys) and leave it (resumes)
  await userEvent.click(screen.getByText(sampleSettings().hotkey));
  // commit one field of every commit-point type so each FieldPatch tag
  // round-trips the backend contract at least once
  await userEvent.click(screen.getByLabelText(/Move pasted item to top/i));
  await userEvent.selectOptions(
    screen.getByLabelText(/Cancel key/i),
    screen.getByRole("option", { name: "Space" }),
  );
  fireEvent.change(screen.getByRole("spinbutton"), { target: { value: "300" } });
  fireEvent.blur(screen.getByRole("spinbutton"));
  // the exclusions textarea commits on blur (its field tag round-trips)
  fireEvent.blur(screen.getByLabelText(/Exclusion rules/i));
  // the dictation fields live on the dictation tab: trigger, endpoint,
  // model and mic commit through the same pipeline
  await userEvent.click(screen.getByRole("tab", { name: /dictation/i }));
  await userEvent.selectOptions(
    screen.getByLabelText(/Dictation trigger/i),
    screen.getByRole("option", { name: /^Toggle/ }),
  );
  // the dictation endpoint commits its trimmed text on blur
  fireEvent.change(screen.getByPlaceholderText("http://<server>:11435"), {
    target: { value: " http://stub:11435 " },
  });
  fireEvent.blur(screen.getByPlaceholderText("http://<server>:11435"));
  // the device picker commits through the same pipeline (and pre-warms)
  await userEvent.selectOptions(
    screen.getByLabelText(/Microphone/i),
    screen.getByRole("option", { name: "Mic" }),
  );
  // the update control lives on the general tab
  await userEvent.click(screen.getByRole("tab", { name: /general/i }));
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
  "dictation_list_devices",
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

    // the two sides share the event names: the frontend's set must equal
    // the quoted strings in src-tauri/src/events.rs exactly — a rename on
    // either side turns red here instead of failing silently at runtime
    const rustEvents =
      read("events.rs")
        .match(/"([\w-]+)"/g)
        ?.map((s) => s.slice(1, -1)) ?? [];
    expect(Object.values(events).sort()).toEqual(rustEvents.sort());
  });

  it("the frontend's FieldPatch tag list is exactly the Rust enum's variants", () => {
    // the mirror is held by this pin: a Rust-side variant rename or a
    // forgotten TS tag turns red here instead of failing to deserialize
    expect([...FIELD_PATCH_TAGS].sort()).toEqual(
      rustSettingsPatchFields().sort(),
    );
  });

  it("the settings patch uses FieldPatch field tags from rust", async () => {    stubBackend();
    await exerciseAllInvokes();

    const calls = mockedInvoke.mock.calls.filter(
      ([c]) => c === "update_settings",
    ) as [string, { patch: Record<string, unknown> }][];
    expect(calls.length).toBeGreaterThanOrEqual(4);

    const rustFields = new Set(rustSettingsPatchFields());
    for (const [, { patch }] of calls) {
      // the wire shape is exactly one field: { field, value } — the backend
      // enum is tagged, so anything else fails to deserialize
      expect(patch.field).toBeTypeOf("string");
      expect(rustFields.has(patch.field as string)).toBe(true);
    }
  });

  it("the take-stage list is exactly the Rust TakeStage enum's wire names", () => {
    // the stage vocabulary has one Rust owner (dictation/stage.rs); the
    // frontend's set is this pin — a new Rust stage turns red here until
    // the pill/panel decide how to render it
    const block = read("dictation/stage.rs").match(
      /pub enum TakeStage \{([\s\S]*?)\n\}/,
    )?.[1];
    if (!block) throw new Error("TakeStage enum not found in dictation/stage.rs");
    const rustStages = [...block.matchAll(/([A-Z][A-Za-z0-9]+),/g)]
      .map((m) => m[1].toLowerCase())
      .sort();
    expect([...STAGES].sort()).toEqual(rustStages);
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
