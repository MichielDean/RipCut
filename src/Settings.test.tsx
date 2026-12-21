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
