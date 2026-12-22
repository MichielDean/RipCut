import { render, screen, waitFor, cleanup, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import SettingsPage, { exclusionsToText, textToExclusions } from "./Settings";
import { windowMock } from "./test/setup";

const mockedInvoke = vi.mocked(invoke);

const savedSettings = {
  hotkey: "Ctrl+Shift+V",
  hotkey_prev: "Ctrl+Shift+Left",
  hotkey_next: "Ctrl+Shift+Right",
  history_limit: 250,
  start_minimized: true,
  move_pasted_to_top: false,
};

const loadDefaults = () => {
  mockedInvoke.mockReset().mockImplementation((cmd: string) => {
    if (cmd === "get_settings") return Promise.resolve(savedSettings);
    if (cmd === "update_settings") return Promise.resolve(savedSettings);
    if (cmd === "check_update") return Promise.resolve(null);
    if (cmd === "get_autostart") return Promise.resolve(false);
    if (cmd === "set_autostart") return Promise.resolve(true);
    return Promise.resolve(undefined);
  });
};

async function renderLoaded() {
  render(<SettingsPage />);
  await waitFor(() => expect(screen.getByDisplayValue("250")).toBeInTheDocument());
}

beforeEach(loadDefaults);

describe("Settings page", () => {
  it("loads saved settings into the controls", async () => {
    await renderLoaded();
    expect(screen.getByText("Ctrl+Shift+V")).toBeInTheDocument();
  });

  it("shows a failure message when settings cannot load", async () => {
    mockedInvoke.mockReset().mockRejectedValue(new Error("nope"));
    render(<SettingsPage />);
    await waitFor(() => {
      expect(screen.getByText("failed to load settings")).toBeInTheDocument();
    });
  });

  it("loads the OS autostart state into its checkbox", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_autostart") return Promise.resolve(true);
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    const box = screen.getByLabelText(/Launch at system login/i) as HTMLInputElement;
    await waitFor(() => expect(box.checked).toBe(true));
    expect(box.disabled).toBe(false);
  });

  it("retries a failed autostart load once and keeps the checkbox usable", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_autostart") {
        return mockedInvoke.mock.calls.filter((c) => c[0] === "get_autostart").length === 1
          ? Promise.reject(new Error("transient"))
          : Promise.resolve(false);
      }
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    const box = screen.getByLabelText(/Launch at system login/i) as HTMLInputElement;
    await waitFor(() => expect(box.checked).toBe(false));
    expect(box.disabled).toBe(false);
  });

  it("disables the checkbox with a state-unavailable hint when the OS read fails twice", async () => {
    mockedInvoke.mockReset().mockRejectedValue(new Error("no"));
    render(<SettingsPage />);
    const box = screen.getByLabelText(/Launch at system login/i) as HTMLInputElement;
    await waitFor(() => expect(box.disabled).toBe(true));
    expect(screen.getByText("(state unavailable)")).toBeInTheDocument();
  });

  it("applies launch-at-login immediately on toggle, without Save", async () => {
    await renderLoaded();
    const box = screen.getByLabelText(/Launch at system login/i) as HTMLInputElement;
    expect(box.checked).toBe(false);
    await userEvent.click(box);
    expect(mockedInvoke).toHaveBeenCalledWith("set_autostart", { enabled: true });
    await waitFor(() => expect(box.checked).toBe(true));
  });

  it("toggles launch-at-login off from a loaded-on state", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_autostart") return Promise.resolve(true);
      if (cmd === "set_autostart") return Promise.resolve(false);
      if (cmd === "get_settings") return Promise.resolve(savedSettings);
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    const box = screen.getByLabelText(/Launch at system login/i) as HTMLInputElement;
    await waitFor(() => expect(box.checked).toBe(true));
    await userEvent.click(box);
    expect(mockedInvoke).toHaveBeenCalledWith("set_autostart", { enabled: false });
    await waitFor(() => expect(box.checked).toBe(false));
  });

  it("shows the did-not-stick note when the OS reports a different state than asked", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_autostart") return Promise.resolve(true);
      if (cmd === "set_autostart") return Promise.resolve(true);
      if (cmd === "get_settings") return Promise.resolve(savedSettings);
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    const box = screen.getByLabelText(/Launch at system login/i) as HTMLInputElement;
    await waitFor(() => expect(box.checked).toBe(true));
    await userEvent.click(box);
    await waitFor(() => expect(box.checked).toBe(true));
    expect(screen.getByText("launch-at-login state did not stick")).toBeInTheDocument();
  });

  it("reverts the autostart checkbox and reports a failure when the OS registration fails", async () => {
    await renderLoaded();
    mockedInvoke.mockRejectedValueOnce(new Error("denied"));
    const box = screen.getByLabelText(/Launch at system login/i) as HTMLInputElement;
    await userEvent.click(box);
    await waitFor(() => expect(box.checked).toBe(false));
    expect(screen.getByText(/launch-at-login change failed/)).toBeInTheDocument();
  });

    it("applies a committed toggle immediately as one field", async () => {
    await renderLoaded();
    await userEvent.click(screen.getByLabelText(/Move pasted item to top/i));

    expect(mockedInvoke).toHaveBeenCalledWith(
      "update_settings",
      expect.objectContaining({ patch: { field: "move_pasted_to_top", value: true } }),
    );
    await waitFor(() => expect(screen.queryByText("saved")).not.toBeInTheDocument());
  });

  it("commits the cancel-key select as one field", async () => {
    await renderLoaded();
    await userEvent.selectOptions(
      screen.getByRole("combobox"),
      screen.getByRole("option", { name: "Space" }),
    );

    expect(mockedInvoke).toHaveBeenCalledWith(
      "update_settings",
      expect.objectContaining({ patch: { field: "cancel_key", value: "space" } }),
    );
  });

  it("commits history depth on blur", async () => {
    await renderLoaded();
    const depth = screen.getByDisplayValue("250");
    fireEvent.change(depth, { target: { value: "300" } });
    expect(mockedInvoke).not.toHaveBeenCalledWith(
      "update_settings",
      expect.objectContaining({ patch: { field: "history_limit", value: 300 } }),
    );
    fireEvent.blur(depth);

    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith(
        "update_settings",
        expect.objectContaining({ patch: { field: "history_limit", value: 300 } }),
      ),
    );
  });

  it("applies the normalized settings response back to the draft", async () => {
    await renderLoaded();
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "update_settings"
        ? Promise.resolve({
            ...savedSettings,
            cancel_key: "space",
            history_limit: 300, // rust clamped/normalized the limit
          })
        : Promise.resolve(savedSettings),
    );

    const depth = screen.getByDisplayValue("250");
    fireEvent.change(depth, { target: { value: "300" } });
    fireEvent.blur(depth);

    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith(
        "update_settings",
        expect.objectContaining({ patch: { field: "history_limit", value: 300 } }),
      ),
    );
    await waitFor(() => expect(screen.getByDisplayValue("300")).toBeInTheDocument());
  });

  it("on a failed apply, reports the error and snaps the value back", async () => {
    await renderLoaded();
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "update_settings"
        ? Promise.reject(new Error("disk full"))
        : Promise.resolve(savedSettings),
    );

    await userEvent.click(screen.getByLabelText(/Move pasted item to top/i));

    await waitFor(() => expect(screen.getByText(/disk full/i)).toBeInTheDocument());
    // the backend never went live, so the visible value snaps back
    await waitFor(() =>
      expect(
        (screen.getByLabelText(/Move pasted item to top/i) as HTMLInputElement).checked,
      ).toBe(false),
    );
  });

  describe("check for updates", () => {
    it("reports up to date when no version is available", async () => {
      mockedInvoke.mockImplementation((cmd: string) =>
        cmd === "get_settings" ? Promise.resolve(savedSettings) : Promise.resolve(null),
      );
      await renderLoaded();
      await userEvent.click(screen.getByText("Check for updates"));

      expect(mockedInvoke).toHaveBeenCalledWith("check_update");
      await waitFor(() =>
        expect(screen.getByText("RipCut is up to date.")).toBeInTheDocument(),
      );
    });

    it("ignores a second click while a check is in flight", async () => {
      let resolveCheck: (v: string | null) => void = () => {};
      mockedInvoke.mockImplementation((cmd: string) => {
        if (cmd === "get_settings") return Promise.resolve(savedSettings);
        if (cmd === "check_update") {
          return new Promise((r) => {
            resolveCheck = r;
          });
        }
        return Promise.resolve(undefined);
      });
      await renderLoaded();
      await userEvent.click(screen.getByText("Check for updates"));
      await userEvent.click(screen.getByText("Check for updates"));
      expect(
        mockedInvoke.mock.calls.filter(([cmd]) => cmd === "check_update"),
      ).toHaveLength(1);
      resolveCheck(null);
      await waitFor(() =>
        expect(screen.getByText("RipCut is up to date.")).toBeInTheDocument(),
      );
    });

    it("installs and reports when an update is available", async () => {
      loadDefaults();
      mockedInvoke.mockImplementation((cmd: string) => {
        if (cmd === "get_settings") return Promise.resolve(savedSettings);
        if (cmd === "check_update") return Promise.resolve("1.2.3");
        return Promise.resolve(undefined);
      });
      await renderLoaded();
      await userEvent.click(screen.getByText("Check for updates"));

      expect(mockedInvoke).toHaveBeenCalledWith("install_update");
      await waitFor(() =>
        expect(screen.getByText(/Version 1\.2\.3 available/)).toBeInTheDocument(),
      );
    });

    it("shows the failure reason when the check fails", async () => {
      loadDefaults();
      mockedInvoke.mockImplementation((cmd: string) =>
        cmd === "get_settings"
          ? Promise.resolve(savedSettings)
          : Promise.reject(new Error("offline")),
      );
      await renderLoaded();
      await userEvent.click(screen.getByText("Check for updates"));

      await waitFor(() =>
        expect(screen.getByText(/Update check failed: .*offline/i)).toBeInTheDocument(),
      );
    });
  });

  it("marks the body as settings-open for the whole session and cleans up", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByDisplayValue("250")).toBeInTheDocument());
    expect(document.body.classList.contains("settings-open")).toBe(true);

    cleanup();
    expect(document.body.classList.contains("settings-open")).toBe(false);
  });
});

const sortRules = (rules: { pattern: string; process?: string | null }[]) =>
  [...rules].sort((a, b) => (a.pattern + (a.process ?? "")).localeCompare(b.pattern + (b.process ?? "")));

describe("exclusion text round-trips", () => {
  it("keeps regex alternation patterns with pipes whole", () => {
    // the delimiter is ` | `, never the first pipe on the line
    expect(textToExclusions("ssh|scp")).toEqual([
      { pattern: "ssh|scp", process: undefined },
    ]);
    expect(textToExclusions("^ERROR|WARN$ | Terminal")).toEqual([
      { pattern: "^ERROR|WARN$", process: "Terminal" },
    ]);
    expect(textToExclusions("chrome|firefox")).toEqual([
      { pattern: "chrome|firefox", process: undefined },
    ]);
  });

  it("preserves the scoped placeholder form", () => {
    expect(textToExclusions("| 1Password")).toEqual([
      { pattern: "", process: "1Password" },
    ]);
  });

  it("round-trips process-scoped rules through the editor", () => {
    const rules = [
      { pattern: "ssh|scp", process: null },
      { pattern: "^ERROR|WARN$", process: "Terminal" },
      { pattern: "otp:", process: "1Password" },
    ];
    // the real round-trip: serialization output parses back to the same
    // rules (the editor sorts lines alphabetically on serialization)
    expect(textToExclusions(exclusionsToText(rules))).toEqual(
      sortRules(
        rules.map((r) =>
          r.process ? r : { pattern: r.pattern, process: undefined },
        ),
      ),
    );
  });

  it("documents the parsed limits of the scope syntax", () => {
    // a scoped alternation with spaces is ambiguous: `foo | bar` is
    // serialized identically to pattern `foo` scoped to process `bar`,
    // so the parse cannot distinguish them — use unspaced alternation
    // (`foo|bar`) or quote-free anchoring instead. Multi-word process
    // tails are not scopes and stay part of the pattern.
    expect(textToExclusions("foo | bar")).toEqual([
      { pattern: "foo", process: "bar" },
    ]);
    expect(textToExclusions("otp: | 1Password 7")).toEqual([
      { pattern: "otp: | 1Password 7", process: undefined },
    ]);
    // a pipe with no space before it is regex alternation, not a scope
    expect(textToExclusions("foo| Terminal")).toEqual([
      { pattern: "foo| Terminal", process: undefined },
    ]);
  });
});

describe("settings window size", () => {
  it("restores a remembered size and persists resizes", async () => {
    localStorage.clear();
    localStorage.setItem(
      "ripcut.settings.size",
      JSON.stringify({ width: 700, height: 600 }),
    );
    type ResizeEvent = { payload: { width: number; height: number } };
    let resizeHandler: ((event: ResizeEvent) => void) | undefined;
    windowMock.onResized.mockImplementation(async (handler: (event: ResizeEvent) => void) => {
      resizeHandler = handler;
      return () => {};
    });
    render(<SettingsPage />);
    // remembered size applied as a logical size before load completes
    await waitFor(() => expect(windowMock.setSize).toHaveBeenCalled());
    const applied = windowMock.setSize.mock.calls[0][0] as {
      width: number;
      height: number;
    };
    expect(applied.width).toBe(700);
    expect(applied.height).toBe(600);

    // a settled resize window persists the size in logical pixels, and
    // the store round-trips with a ±1 px tolerance from rounding
    resizeHandler?.({ payload: { width: 1400, height: 1200 } });
    await waitFor(() => {
      const stored = JSON.parse(
        localStorage.getItem("ripcut.settings.size") ?? "",
      );
      expect(stored.width).toBeGreaterThanOrEqual(1399);
      expect(stored.width).toBeLessThanOrEqual(1400);
      expect(stored.height).toBeGreaterThanOrEqual(1199);
      expect(stored.height).toBeLessThanOrEqual(1200);
    });
    expect(windowMock.scaleFactor).toHaveBeenCalled();
  });

  it("converts physical pixels through the live scale factor (2× display)", async () => {
    localStorage.clear();
    windowMock.scaleFactor.mockResolvedValue(2);
    type ResizeEvent = { payload: { width: number; height: number } };
    let resizeHandler: ((event: ResizeEvent) => void) | undefined;
    windowMock.onResized.mockImplementation(async (handler: (event: ResizeEvent) => void) => {
      resizeHandler = handler;
      return () => {};
    });
    render(<SettingsPage />);
    // 1400×1200 physical on a 2× display stores as 700×600 logical
    resizeHandler?.({ payload: { width: 1400, height: 1200 } });
    await waitFor(() =>
      expect(localStorage.getItem("ripcut.settings.size")).toBe(
        JSON.stringify({ width: 700, height: 600 }),
      ),
    );
  });

  it("keeps the config default when no size is remembered", () => {
    localStorage.clear();
    render(<SettingsPage />);
    expect(windowMock.setSize).not.toHaveBeenCalled();
  });

  it("warns and clears the stored size when the restore fails", async () => {
    localStorage.clear();
    localStorage.setItem(
      "ripcut.settings.size",
      JSON.stringify({ width: 700, height: 600 }),
    );
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    windowMock.setSize.mockRejectedValueOnce(new Error("setSize failed"));
    render(<SettingsPage />);
    await waitFor(() =>
      expect(warn).toHaveBeenCalledWith(
        "failed to restore settings window size",
        expect.any(Error),
      ),
    );
    // the failed entry is removed so the next launch retries the config
    // default instead of replaying the same bad value forever
    expect(localStorage.getItem("ripcut.settings.size")).toBeNull();
    warn.mockRestore();
  });

  it("min size constant stays in sync with the tauri.conf.json minimums", async () => {
    // SETTINGS_MIN_SIZE must mirror minWidth/minHeight; drift would keep
    // re-setting sizes the OS clamps away on every launch
    const config = (await import("../src-tauri/tauri.conf.json")).default;
    const settingsWindow = config.app.windows.find(
      (w: { label: string }) => w.label === "settings",
    );
    expect(settingsWindow?.minWidth).toBe(420);
    expect(settingsWindow?.minHeight).toBe(360);
  });

  it.each([
    ["not json at all", "{{{not json"],
    ["json null", "null"],
    ["non-finite width", '{"width":1e309,"height":600}'],
    ["non-finite height", '{"width":700,"height":1e309}'],
    ["wrong types", JSON.stringify({ width: "700", height: null })],
    ["below minimum", JSON.stringify({ width: 100, height: 50 })],
  ])("ignores unusable stored sizes (%s)", (label, raw) => {
    localStorage.clear();
    localStorage.setItem("ripcut.settings.size", raw);
    render(<SettingsPage />);
    if (label === "below minimum") {
      // clamped into the config minimum, not discarded
      const applied = windowMock.setSize.mock.calls[0][0] as {
        width: number;
        height: number;
      };
      expect(applied.width).toBe(420);
      expect(applied.height).toBe(360);
    } else {
      expect(windowMock.setSize).not.toHaveBeenCalled();
    }
  });
});
