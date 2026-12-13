import { render, screen, act } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke, convertFileSrc } from "@tauri-apps/api/core";
import type { StoreView } from "./App";

// App listens on window and polls; stub the timer out so tests drive ticks
// explicitly instead of waiting 400ms.
vi.useFakeTimers();

const mockedInvoke = vi.mocked(invoke);
const mockedConvert = vi.mocked(convertFileSrc);

type InvokeCmd = { cmd: string; args: Record<string, unknown> };

function invokeLog(): InvokeCmd[] {
  return mockedInvoke.mock.calls
    .filter(([cmd]) => cmd !== "get_view" && cmd !== "platform_status")
    .map((call) => ({ cmd: call[0], args: (call[1] ?? {}) as Record<string, unknown> }));
}

function view(over: Partial<StoreView> = {}): StoreView {
  return {
    store: "history",
    items: [{ content: "hello world" }],
    selection: 0,
    searching: false,
    query: "",
    ...over,
  };
}

// Full settings shape so the settings-window render never produces a
// uncontrolled→controlled input warning.
const fullSettings = {
  hotkey: "Ctrl+Alt+V",
  hotkey_prev: "Ctrl+Shift+Left",
  hotkey_next: "Ctrl+Shift+Right",
  history_limit: 100,
  start_minimized: false,
  move_pasted_to_top: true,
};

function key(key: string, opts: Partial<KeyboardEventInit> = {}) {
  window.dispatchEvent(
    new KeyboardEvent("keydown", { key, bubbles: true, ...opts }),
  );
}

let latestView: StoreView | null = null;

beforeEach(() => {
  latestView = view();
  mockedInvoke.mockReset().mockImplementation((cmd: string) => {
    if (cmd === "get_view") return Promise.resolve(latestView);
    if (cmd === "get_settings") return Promise.resolve(fullSettings);
    return Promise.resolve(undefined);
  });
});

async function renderApp() {
  const { default: App } = await import("./App");
  const utils = render(<App />);
  await act(async () => {
    await vi.runOnlyPendingTimersAsync();
  });
  return utils;
}

describe("App bezel keys", () => {
  it("Escape cancels the bezel", async () => {
    await renderApp();
    key("Escape");
    expect(invokeLog()).toEqual([{ cmd: "cancel_bezel", args: {} }]);
  });

  it("arrow keys step with explicit direction", async () => {
    await renderApp();
    key("ArrowUp");
    key("ArrowLeft");
    expect(invokeLog()).toEqual([
      { cmd: "bezel_step", args: { direction: "forward" } },
      { cmd: "bezel_step", args: { direction: "back" } },
    ]);
  });

  it("Enter pastes the selected item", async () => {
    await renderApp();
    key("Enter");
    expect(invokeLog()).toEqual([{ cmd: "paste_selected", args: {} }]);
  });

  it("Tab toggles search", async () => {
    await renderApp();
    key("Tab");
    expect(invokeLog()).toEqual([{ cmd: "bezel_search_toggle", args: {} }]);
  });

  it("Backspace backs out of search", async () => {
    await renderApp();
    key("Backspace");
    expect(invokeLog()).toEqual([{ cmd: "bezel_search_back", args: {} }]);
  });

  it("digits jump when not searching", async () => {
    await renderApp();
    key("7");
    expect(invokeLog()).toEqual([{ cmd: "bezel_jump", args: { digit: 7 } }]);
  });

  it("digits are search characters while searching — the digit/search branch", async () => {
    latestView = view({ searching: true, query: "1" });
    await renderApp();
    key("2");
    expect(invokeLog()).toEqual([{ cmd: "bezel_search_char", args: { ch: "2" } }]);
  });

  it("letters while searching feed bezel_search_char", async () => {
    latestView = view({ searching: true, query: "" });
    await renderApp();
    key("x");
    expect(invokeLog()).toEqual([{ cmd: "bezel_search_char", args: { ch: "x" } }]);
  });

  it("plain letters do nothing outside search mode", async () => {
    await renderApp();
    key("x");
    expect(invokeLog()).toEqual([]);
  });

  it("modifier-chorded letters are ignored (they belong to global hotkeys)", async () => {
    latestView = view({ searching: true });
    await renderApp();
    key("v", { ctrlKey: true });
    expect(invokeLog()).toEqual([]);
  });

  it("repeated keys are ignored", async () => {
    await renderApp();
    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "8", repeat: true, bubbles: true }),
    );
    expect(invokeLog()).toEqual([]);
  });

  it("invoke failures never reach the UI as errors", async () => {
    await renderApp();
    mockedInvoke.mockImplementation(() => Promise.reject(new Error("boom")));
    expect(() => key("Escape")).not.toThrow(); // fire-and-forget path
  });
});

describe("App rendering", () => {
  it("shows the selected item content and counter", async () => {
    latestView = view({ items: [{ content: "a" }, { content: "b" }], selection: 1 });
    await renderApp();
    expect(screen.getByText("b")).toBeInTheDocument();
    expect(screen.getByText("2/2")).toBeInTheDocument();
  });

  it("shows the empty-state hint when the store is empty", async () => {
    latestView = view({ items: [] });
    await renderApp();
    expect(screen.getByText(/Copy something/)).toBeInTheDocument();
    expect(screen.getByText("0/0")).toBeInTheDocument();
  });

  it("shows 'no matches' while searching an empty result", async () => {
    latestView = view({ items: [], searching: true, query: "zz" });
    await renderApp();
    expect(screen.getByText("no matches")).toBeInTheDocument();
    expect(screen.getByText(/zz/)).toBeInTheDocument();
  });

  it("renders image items via convertFileSrc with dimensions", async () => {
    latestView = view({
      items: [{ content: "", kind: { kind: "image", file: "c.png", width: 640, height: 480 }, path: "/storage/c.png" }],
    });
    await renderApp();
    const img = screen.getByAltText("clipboard image") as HTMLImageElement;
    expect(mockedConvert).toHaveBeenCalledWith("/storage/c.png");
    expect(img.getAttribute("src")).toBe("/storage/c.png");
    expect(screen.getByText("640×480")).toBeInTheDocument();
  });

  it("falls back to the text branch when an image item has no path", async () => {
    latestView = view({
      items: [{ content: "fallback text", kind: { kind: "image", file: "c.png", width: 640, height: 480 } }],
    });
    await renderApp();
    expect(screen.queryByAltText("clipboard image")).not.toBeInTheDocument();
    expect(screen.getByText("fallback text")).toBeInTheDocument();
  });

  it("tints the bezel in the favorites store", async () => {
    latestView = view({ store: "favorites" });
    await renderApp();
    expect(document.querySelector(".bezel-favorites")).toBeInTheDocument();
    expect(screen.getByText("★ favorites")).toBeInTheDocument();
  });

  it("shows the search row with the live query and cursor", async () => {
    latestView = view({ searching: true, query: "ab" });
    await renderApp();
    expect(screen.getByText("search")).toBeInTheDocument();
    expect(screen.getByText(/ab/)).toBeInTheDocument();
  });

  it("renders the settings page when the webview is the settings window", async () => {
    const { setWebviewLabel } = await import("./test/setup");
    setWebviewLabel("settings");
    await renderApp();
    expect(screen.getByText("RipCut Settings")).toBeInTheDocument();
  });
});

describe("App state sync", () => {
  it("applies a view-updated event immediately", async () => {
    await renderApp();
    const handlers = await vi.mocked(
      (await import("@tauri-apps/api/event")).listen,
    );
    const cb = handlers.mock.calls.find(([ev]) => ev === "view-updated")![1] as (e: { payload: StoreView }) => void;
    act(() => {
      cb({ payload: view({ items: [{ content: "fresh" }] }) });
    });
    expect(screen.getByText("fresh")).toBeInTheDocument();
  });

  it("polling falls back to a fresh snapshot after the interval", async () => {
    await renderApp();
    latestView = view({ items: [{ content: "polled" }] });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(400);
      await vi.advanceTimersByTimeAsync(400);
    });
    expect(screen.getByText("polled")).toBeInTheDocument();
  });
});
