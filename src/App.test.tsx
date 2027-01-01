import { render, screen, act, fireEvent, cleanup } from "@testing-library/react";
import { beforeEach, afterEach, describe, expect, it, vi } from "vitest";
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
    .filter(
      ([cmd]) =>
        cmd !== "get_view" &&
        cmd !== "platform_status" &&
        cmd !== "encryption_notice" &&
        // render receipts are wiring byproducts, not dispatch behavior
        cmd !== "report_view" &&
        // first-run card wiring, covered by its own tests
        cmd !== "ax_panel_status",
    )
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
    hotkey_dictate: "Ctrl+Shift+D",
    hotkey_resend: "",
    dictation_trigger_mode: "hold",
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

// Overridable per-test accessibility status; default trusted so only the
// dedicated card tests render it.
const axStub = { trusted: true, in_applications: true };

beforeEach(() => {
  latestView = view();
  mockedInvoke.mockReset().mockImplementation((cmd: string) => {
    if (cmd === "get_view") return Promise.resolve(latestView);
    if (cmd === "get_settings") return Promise.resolve(fullSettings);
    if (cmd === "ax_panel_status")
      // trusted by default: the first-run card stays off unless a test
      // flips this stub
      return Promise.resolve({
        trusted: axStub.trusted,
        translocated: false,
        in_applications: axStub.in_applications,
      });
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

describe("App dumb-transport keys", () => {
  it("every keypress crosses to rust as one bezel_key with raw input", async () => {
    await renderApp();
    key("Escape");
    key("ArrowUp");
    key("7");
    key("x");
    expect(invokeLog()).toEqual([
      { cmd: "bezel_key", args: { input: { key: "Escape", ctrl: false, meta: false, alt: false } } },
      { cmd: "bezel_key", args: { input: { key: "ArrowUp", ctrl: false, meta: false, alt: false } } },
      { cmd: "bezel_key", args: { input: { key: "7", ctrl: false, meta: false, alt: false } } },
      { cmd: "bezel_key", args: { input: { key: "x", ctrl: false, meta: false, alt: false } } },
    ]);
  });

  it("modifier chords ride along in the payload, still one command", async () => {
    await renderApp();
    key("v", { ctrlKey: true });
    key("ArrowDown", { metaKey: true, altKey: true });
    expect(invokeLog()).toEqual([
      { cmd: "bezel_key", args: { input: { key: "v", ctrl: true, meta: false, alt: false } } },
      { cmd: "bezel_key", args: { input: { key: "ArrowDown", ctrl: false, meta: true, alt: true } } },
    ]);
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

describe("App mount fetches", () => {
  it("fetches the initial view and platform on mount", async () => {
    await renderApp();
    const cmds = mockedInvoke.mock.calls.map(([c]) => c);
    expect(cmds).toContain("get_view");
    expect(cmds).toContain("platform_status");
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
});

describe("accessibility first-run card", () => {
  afterEach(cleanup);
  function axPanel(over: { trusted: boolean; translocated?: boolean; in_applications?: boolean }) {
    return {
      translocated: false,
      in_applications: true,
      ...over,
    };
  }

  it("renders instead of the bezel while untrusted, and offers no Grant prompt path", async () => {
    let status = axPanel({ trusted: false });
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_view") return Promise.resolve(latestView);
      if (cmd === "ax_panel_status") return Promise.resolve(status);
      if (cmd === "ax_open_pane" || cmd === "ax_open_input_pane") {
        // the panes are where the user makes the grants; polling then
        // sees trust and the card leaves without any prompt call
        return Promise.resolve();
      }
      return Promise.resolve(undefined);
    });

    await renderApp();
    expect(screen.getByText("One permission needed")).toBeInTheDocument();
    // the normal bezel body is hidden while the card is up
    expect(screen.queryByText("hello world")).not.toBeInTheDocument();

    act(() => {
      fireEvent.click(screen.getByText("Accessibility pane"));
    });
    expect(mockedInvoke).toHaveBeenCalledWith("ax_open_pane");
    act(() => {
      fireEvent.click(screen.getByText("Input Monitoring pane"));
    });
    expect(mockedInvoke).toHaveBeenCalledWith("ax_open_input_pane");
    // no programmatic prompt machinery survives on this surface
    expect(mockedInvoke).not.toHaveBeenCalledWith("ax_request_trust");
    expect(screen.queryByText("Grant")).not.toBeInTheDocument();
  });

  it("the card's pane buttons deep-link to the two System Settings panes", async () => {
    axStub.trusted = false;
    await renderApp();
    act(() => {
      fireEvent.click(screen.getByText("Accessibility pane"));
    });
    expect(mockedInvoke).toHaveBeenCalledWith("ax_open_pane");
    act(() => {
      fireEvent.click(screen.getByText("Input Monitoring pane"));
    });
    expect(mockedInvoke).toHaveBeenCalledWith("ax_open_input_pane");
  });

  it("warns that a grant will not stick when running outside /Applications", async () => {
    axStub.trusted = false;
    axStub.in_applications = false;
    await renderApp();
    expect(
      screen.getByText(/Move the app to \/Applications/),
    ).toBeInTheDocument();
    axStub.in_applications = true;
  });

  it("stays in the trusted bezel once ax_panel_status reports trusted", async () => {
    axStub.trusted = true;
    await renderApp();
    expect(screen.queryByText("One permission needed")).not.toBeInTheDocument();
    expect(screen.getByText("hello world")).toBeInTheDocument();
  });
});
