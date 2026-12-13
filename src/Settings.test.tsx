import { render, screen, waitFor, cleanup } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import SettingsPage from "./Settings";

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

  it("saves a snake_case patch and reports saved", async () => {
    await renderLoaded();
    await userEvent.click(screen.getByText("Save"));

    expect(mockedInvoke).toHaveBeenCalledWith(
      "update_settings",
      expect.objectContaining({
        patch: expect.objectContaining({
          hotkey: "Ctrl+Shift+V",
          hotkey_prev: "Ctrl+Shift+Left",
          hotkey_next: "Ctrl+Shift+Right",
          history_limit: 250,
          start_minimized: true,
          move_pasted_to_top: false,
        }),
      }),
    );
    await waitFor(() => expect(screen.getByText("saved")).toBeInTheDocument());
  });

  it("applies the normalized settings response back to the draft", async () => {
    await renderLoaded();
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "update_settings"
        ? Promise.resolve({
            hotkey: "Ctrl+Alt+X", // rust normalized the combo
            hotkey_prev: "Ctrl+Shift+Left",
            hotkey_next: "Ctrl+Shift+Right",
            history_limit: 300,
            start_minimized: true,
            move_pasted_to_top: false,
          })
        : Promise.resolve(savedSettings),
    );

    await userEvent.click(screen.getByText("Save"));

    await waitFor(() => {
      expect(screen.getByText("Ctrl+Alt+X")).toBeInTheDocument();
      expect(screen.getByDisplayValue("300")).toBeInTheDocument();
    });
  });

  it("propagates a save failure into the status line", async () => {
    await renderLoaded();
    mockedInvoke.mockImplementation((cmd: string) =>
      cmd === "update_settings"
        ? Promise.reject(new Error("disk full"))
        : Promise.resolve(savedSettings),
    );

    await userEvent.click(screen.getByText("Save"));

    await waitFor(() => expect(screen.getByText(/disk full/i)).toBeInTheDocument());
  });

  it("toggles move-pasted-to-top before saving", async () => {
    await renderLoaded();
    await userEvent.click(screen.getByLabelText(/Move pasted item to top/i));
    await userEvent.click(screen.getByText("Save"));

    expect(mockedInvoke).toHaveBeenCalledWith(
      "update_settings",
      expect.objectContaining({
        patch: expect.objectContaining({ move_pasted_to_top: true }),
      }),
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
