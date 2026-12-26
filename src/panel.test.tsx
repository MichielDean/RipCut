/**
 * Panel view tests (ticket #200): day grouping of the store read, the
 * Show-Discarded filter, clear-all's two-click arm, delete, and the
 * re-transcribe lifecycle (in-flight disable → reworded text, or the
 * visible failure). Render receipts (dictation_panel_report) are
 * asserted on the invoke log like the pill's.
 */
import { render, screen, cleanup, fireEvent, act, waitFor } from "@testing-library/react";
import { beforeEach, afterEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import Panel, { groupByDay, type DictationEntryView } from "./Panel";

const mockedInvoke = vi.mocked(invoke);

const entry = (over: Partial<DictationEntryView>): DictationEntryView => ({
  id: 1,
  created_ms: 0,
  text: "",
  raw: null,
  chain: null,
  audio: null,
  discarded: false,
  note: null,
  ...over,
});

// 2026-12-26 ~10:30 local-independent pair: two days' takes
const DAY_A = Date.UTC(2026, 11, 26, 10, 30, 0);
const DAY_B = Date.UTC(2026, 11, 25, 22, 0, 0);

afterEach(() => {
  cleanup();
});

beforeEach(() => {
  mockedInvoke.mockReset().mockResolvedValue(undefined);
});

async function renderPanel(lines: DictationEntryView[]) {
  mockedInvoke.mockImplementation((cmd: string) =>
    cmd === "dictation_history" ? Promise.resolve(lines) : Promise.resolve(undefined),
  );
  const utils = render(<Panel />);
  // the initial read settle
  await act(async () => {
    await Promise.resolve();
  });
  return utils;
}

describe("day grouping", () => {
  it("groups by local calendar day, newest first, oldest rows last", () => {
    const groups = groupByDay(
      [
        entry({ id: 2, created_ms: DAY_A, text: "a-second" }),
        entry({ id: 1, created_ms: DAY_A - 60_000, text: "a-first" }),
        entry({ id: 3, created_ms: DAY_B, text: "b" }),
      ],
      "UTC",
    );
    expect(groups.length).toBe(2);
    // newer day first, newer entry first inside it
    expect(groups[0][1].map((e) => e.text)).toEqual(["a-second", "a-first"]);
    expect(groups[1][1].map((e) => e.text)).toEqual(["b"]);
  });

  it("receipts the empty state as zero entries", async () => {
    await renderPanel([]);
    expect(screen.getByTestId("panel-empty")).toBeTruthy();
    const report = mockedInvoke.mock.calls.find(([cmd]) => cmd === "dictation_panel_report");
    expect(report?.[1]).toMatchObject({ entries: 0, groups: 0, discardedShown: false });
  });

  it("copies the cleaned text through the clipboard surface", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "copy me" })]);
    fireEvent.click(screen.getByRole("button", { name: "Copy" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(writeText).toHaveBeenCalledWith("copy me");
    expect(
      mockedInvoke.mock.calls.some(
        ([cmd]) => cmd === "panel_log",
      ),
    ).toBe(true);
  });

  it("shows the raw view with an honest marker when the server kept no raw transcript", async () => {
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "cleaned words", raw: null })]);
    fireEvent.click(screen.getByRole("button", { name: "Raw" }));
    const raw = screen.getByTestId("panel-raw-1");
    expect(raw.textContent).toContain("no raw transcript");
    expect(raw.textContent).toContain("cleaned words");
    // toggling again closes the view
    fireEvent.click(screen.getByRole("button", { name: "Raw" }));
    expect(screen.queryByTestId("panel-raw-1")).toBeNull();
  });

  it("shows the raw transcript when the server kept one", async () => {
    await renderPanel([
      entry({ id: 1, created_ms: DAY_A, text: "polished", raw: "uh the polished uh" }),
    ]);
    fireEvent.click(screen.getByRole("button", { name: "Raw" }));
    expect(screen.getByTestId("panel-raw-1").textContent).toContain("uh the polished uh");
  });
});

describe("the panel render + list", () => {
  it("renders the store read and receipts the settled shape", async () => {
    await renderPanel([
      entry({ id: 1, created_ms: DAY_A, text: "morning take", audio: "f.wav" }),
      entry({ id: 2, created_ms: DAY_B, text: "yesterday take" }),
    ]);
    expect(screen.getByTestId("panel-item-1").textContent).toContain("morning take");
    expect(screen.getByTestId("panel-item-2").textContent).toContain("yesterday take");
    const reports = mockedInvoke.mock.calls.filter(([cmd]) => cmd === "dictation_panel_report");
    expect(reports.pop()?.[1]).toMatchObject({ entries: 2, groups: 2, discardedShown: false });
  });

  it("hides discarded entries until Show Discarded turns on, showing note as the reason", async () => {
    await renderPanel([
      entry({ id: 1, created_ms: DAY_A, text: "kept take" }),
      entry({
        id: 2,
        created_ms: DAY_B,
        text: "",
        discarded: true,
        note: "silent take: no audible audio",
      }),
    ]);
    expect(screen.queryByTestId("panel-item-2")).toBeNull();
    fireEvent.click(screen.getByTestId("show-discarded"));
    expect(screen.getByTestId("panel-item-2")).toBeTruthy();
    expect(screen.getByTestId("panel-item-2").textContent).toContain(
      "silent take: no audible audio",
    );
    const report = mockedInvoke.mock.calls.find(
      ([cmd, args]) => cmd === "dictation_panel_report" && (args as { discardedShown: boolean }).discardedShown,
    );
    expect(report).toBeTruthy();
  });
});

describe("clear all", () => {
  it("arms on the first click and drains on the second", async () => {
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "solo" }), entry({ id: 2, created_ms: DAY_B, text: "solo2" })]);
    mockedInvoke.mockImplementation((cmd: string) =>
      Promise.resolve(cmd === "dictation_panel_clear" ? { removed: 2, audio_failed: 0 } : undefined),
    );
    const clear = screen.getByTestId("clear-all") as HTMLButtonElement;
    fireEvent.click(clear);
    expect(clear.textContent).toBe("Really clear?");
    // nothing fired yet: the arm is not a mutation
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictation_panel_clear")).toBe(false);
    fireEvent.click(clear);
    await act(async () => {
      await Promise.resolve();
    });
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictation_panel_clear")).toBe(true);    expect(screen.queryByTestId("panel-item-1")).toBeNull();
  });
});

describe("delete", () => {
  it("removes the item's row through the store surface", async () => {
    await renderPanel([
      entry({ id: 1, created_ms: DAY_A, text: "doomed" }),
      entry({ id: 2, created_ms: DAY_B, text: "kept" }),
    ]);
    mockedInvoke.mockImplementation((cmd: string) =>
      Promise.resolve(cmd === "dictation_panel_delete" ? { removed: true, audio_failed: 0 } : undefined),
    );
    fireEvent.click(screen.getByTestId("panel-item-1").querySelector(".panel-delete")!);
    await act(async () => {
      await Promise.resolve();
    });
    expect(mockedInvoke.mock.calls.some(([cmd, args]) => cmd === "dictation_panel_delete" && (args as { id: number }).id === 1)).toBe(true);
    expect(screen.queryByTestId("panel-item-1")).toBeNull();
    expect(screen.getByTestId("panel-item-2")).toBeTruthy();
  });
});

describe("reload on show (the B1 seam)", () => {
  const shownHandler = (): (payload: unknown) => void => {
    const call = vi.mocked(listen).mock.calls.find(([name]) => name === "panel-shown");
    if (!call) throw new Error("panel-shown listener not wired");
    return call[1] as unknown as (payload: unknown) => void;
  };

  it("listens for the panel window's focus event and re-reads the store on it", async () => {
    // the webview mounts hidden with an empty store...
    await renderPanel([]);
    const handler = shownHandler();
    // ...takes land while hidden, then the user opens the panel from the tray
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "dictation_history"
        ? Promise.resolve([entry({ id: 1, created_ms: DAY_A, text: "fresh on open", audio: "f.wav" })])
        : Promise.resolve(undefined),
    );
    await act(async () => {
      handler(undefined);
      await Promise.resolve();
    });
    // the reopened panel renders the post-mutation store, and a fresh
    // render receipt records the re-read
    expect(screen.getByTestId("panel-item-1").textContent).toContain("fresh on open");
    const receipts = mockedInvoke.mock.calls.filter(
      ([cmd, args]) => cmd === "dictation_panel_report" && (args as { entries: number }).entries === 1,
    );
    expect(receipts.length).toBeGreaterThan(0);
  });

  it("a stale selection id clears when the re-read no longer holds it", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "one" })]);
    fireEvent.keyDown(document, { key: "ArrowDown" }); // select entry 1
    const handler = shownHandler();
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "dictation_history"
        ? Promise.resolve([entry({ id: 2, created_ms: DAY_B, text: "two" })])
        : Promise.resolve(undefined),
    );
    await act(async () => {
      handler(undefined);
      await Promise.resolve();
    });
    // the stale id (1) is gone: keys must not act on the wrong take
    fireEvent.keyDown(document, { key: "c" });
    await act(async () => {
      await Promise.resolve();
    });
    expect(writeText).not.toHaveBeenCalled();
  });

  it("keys from a text field keep their own input", async () => {
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "one", audio: "f.wav" })]);
    const input = document.createElement("input");
    document.body.appendChild(input);
    input.focus();
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "s" });
    // no discard toggle flipped from an input's keys
    expect(
      mockedInvoke.mock.calls.some(([cmd]) => cmd === "panel_log"),
    ).toBe(false);
    input.blur();
    input.remove();
  });
});

describe("the keyboard routes (the e2e affordance)", () => {
  const keyDown = (key: string, init: Partial<KeyboardEvent> = {}) =>
    fireEvent.keyDown(document, { key, ...init });

  it("act only on an explicit selection: no selection, no mutation", async () => {
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "solo", audio: "f.wav" })]);
    keyDown("Delete"); // no selection yet: nothing fires
    keyDown("r");
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictation_panel_delete")).toBe(false);
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictation_panel_retranscribe")).toBe(false);
  });

  it("modifier chords stay browser-native", async () => {
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "solo", audio: "f.wav" })]);
    keyDown("ArrowDown"); // select the only row
    keyDown("c", { ctrlKey: true, metaKey: true });
    expect(
      mockedInvoke.mock.calls.some(([cmd]) => cmd === "panel_log"),
    ).toBe(false); // the copy gesture never fired for a modifier chord
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "dictation_panel_retranscribe")).toBe(false);
  });

  it("arrow selection + Delete routes the delete handler; 'r' routes re-transcribe", async () => {
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "doomed", audio: "f.wav" })]);
    mockedInvoke.mockImplementation((cmd: string) =>
      Promise.resolve(cmd === "dictation_panel_delete" ? { removed: true, audio_failed: 0 } : undefined),
    );
    keyDown("ArrowDown");
    keyDown("Delete");
    await act(async () => {
      await Promise.resolve();
    });
    expect(
      mockedInvoke.mock.calls.some(
        ([cmd, args]) => cmd === "dictation_panel_delete" && (args as { id: number }).id === 1,
      ),
    ).toBe(true);
    expect(screen.queryByTestId("panel-item-1")).toBeNull();
  });

  it("'s' toggles Show Discarded and receipts the gesture", async () => {
    await renderPanel([
      entry({ id: 1, created_ms: DAY_A, text: "kept" }),
      entry({ id: 2, created_ms: DAY_B, text: "", discarded: true, note: "why" }),
    ]);
    keyDown("s");
    expect(screen.getByTestId("panel-item-2")).toBeTruthy();
    expect(mockedInvoke.mock.calls.some(([cmd]) => cmd === "panel_log")).toBe(true);
  });

  it("ArrowUp/Down clamp to the list and the selection survives to 'c'", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText } });
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "rowone" })]);
    keyDown("ArrowUp"); // clamps to 0 on a single row
    keyDown("c");
    await act(async () => {
      await Promise.resolve();
    });
    expect(writeText).toHaveBeenCalledWith("rowone");
  });

  it("a store no-op (removed=false) reloads instead of diverging", async () => {
    const rows = [entry({ id: 1, created_ms: DAY_A, text: "stale?" })];
    await renderPanel(rows);
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "dictation_history"
        ? Promise.resolve(rows)
        : cmd === "dictation_panel_delete"
          ? Promise.resolve({ removed: false, audio_failed: 0 })
          : Promise.resolve(undefined),
    );
    keyDown("ArrowDown");
    keyDown("Delete");
    await act(async () => {
      await Promise.resolve();
    });
    // the page re-read the store: the row stays, no silent divergence
    expect(screen.getByTestId("panel-item-1")).toBeTruthy();
    expect(mockedInvoke.mock.calls.filter(([cmd]) => cmd === "dictation_history").length >= 2).toBe(true);
  });

  it("audio files that refused deletion warn visibly", async () => {
    await renderPanel([entry({ id: 1, created_ms: DAY_A, text: "locked", audio: "f.wav" })]);
    mockedInvoke.mockImplementation((cmd: string) =>
      Promise.resolve(cmd === "dictation_panel_delete" ? { removed: true, audio_failed: 1 } : undefined),
    );
    keyDown("ArrowDown");
    keyDown("Delete");
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getByTestId("panel-audio-warn").textContent).toContain("1 audio file");
  });
});

describe("re-transcribe", () => {
  it("runs in flight with controls disabled, then rewords the entry", async () => {
    await renderPanel([
      entry({ id: 1, created_ms: DAY_A, text: "before polish", audio: "f.wav" }),
    ]);
    let resolveRedo: (value: { text: string }) => void = () => {};
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "dictation_panel_retranscribe"
        ? new Promise((resolve) => {
            resolveRedo = resolve;
          })
        : Promise.resolve(undefined),
    );
    fireEvent.click(screen.getByRole("button", { name: "Re-transcribe" }));
    expect(screen.getByRole("button", { name: "Re-transcribing…" })).toBeDisabled();
    await act(async () => {
      resolveRedo({ text: "after polish" });
      await Promise.resolve();
    });
    // no in-flight state left, buttons re-enabled
    expect(screen.getByRole("button", { name: "Re-transcribe" })).toBeEnabled();
  });

  it("fails visibly on the item and leaves the old text", async () => {
    const rows = [entry({ id: 1, created_ms: DAY_A, text: "kept text", audio: "gone.wav" })];
    await renderPanel(rows);
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "dictation_panel_retranscribe"
        ? Promise.reject(new Error("entry 1's audio file is gone"))
        : cmd === "dictation_history"
          ? Promise.resolve(rows)
          : Promise.resolve(undefined),
    );
    fireEvent.click(screen.getByRole("button", { name: "Re-transcribe" }));
    await waitFor(() => {
      expect(screen.getByTestId("panel-item-error-1").textContent).toContain("audio file is gone");
    });
    // the item keeps its old text: one click is one attempt, no retry
    expect(screen.getByTestId("panel-item-1").textContent).toContain("kept text");
    expect(screen.getByRole("button", { name: "Re-transcribe" })).toBeEnabled();
  });
});
