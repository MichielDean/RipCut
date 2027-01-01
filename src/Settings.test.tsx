import { render, screen, waitFor, cleanup, fireEvent, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import SettingsPage, { exclusionsToText, textToExclusions } from "./Settings";

const mockedInvoke = vi.mocked(invoke);

const savedSettings = {
  hotkey: "Ctrl+Shift+V",
  hotkey_prev: "Ctrl+Shift+Left",
  hotkey_next: "Ctrl+Shift+Right",
    hotkey_dictate: "Ctrl+Shift+D",
    hotkey_resend: "",
    dictation_trigger_mode: "hold",
  history_limit: 250,
  start_minimized: true,
  move_pasted_to_top: false,
  dictation_endpoint: "http://127.0.0.1:11435",
  dictation_device: "",
  dictation_model: "",
  dictation_keep_in_history: false,
};

const loadDefaults = () => {
  mockedInvoke.mockReset().mockImplementation((cmd: string) => {
    if (cmd === "get_settings") return Promise.resolve(savedSettings);
    if (cmd === "app_version") return Promise.resolve("1.10.2");
    if (cmd === "update_settings") return Promise.resolve(savedSettings);
    if (cmd === "check_update") return Promise.resolve(null);
    if (cmd === "get_autostart") return Promise.resolve(false);
    if (cmd === "set_autostart") return Promise.resolve(true);
    if (cmd === "dictation_list_devices")
      return Promise.resolve([
        { name: "Blue Yeti", is_default: true },
        { name: "Laptop Mic", is_default: false },
      ]);
    if (cmd === "dictation_test_connection")
      return Promise.resolve({
        ok: true,
        ready: true,
        model: "parakeet",
        models: ["parakeet", "whisper-small"],
        error: null,
      });
    return Promise.resolve(undefined);
  });
};

async function renderLoaded() {
  render(<SettingsPage />);
  // general is the page's landing tab; clipboard fields (history depth,
  // hotkeys, cancel key, exclusions) need the Clipboard tab
  await openClipboard();
  await waitFor(() => expect(screen.getByDisplayValue("250")).toBeInTheDocument());
}

const openDictation = async () => {
  await userEvent.click(screen.getByRole("tab", { name: /dictation/i }));
};

const openClipboard = async () => {
  await userEvent.click(screen.getByRole("tab", { name: /clipboard/i }));
};

const openGeneral = async () => {
  await userEvent.click(screen.getByRole("tab", { name: /general/i }));
};

beforeEach(loadDefaults);

describe("dictation settings (slice #201)", () => {
  it("loads the saved device into the picker and lists the cpal inputs", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_settings")
        return Promise.resolve({ ...savedSettings, dictation_device: "Blue Yeti" });
      if (cmd === "update_settings") return Promise.resolve(savedSettings);
      if (cmd === "dictation_list_devices")
        return Promise.resolve([
          { name: "Blue Yeti", is_default: true },
          { name: "Laptop Mic", is_default: false },
        ]);
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    await openDictation();
    const select = screen.getByLabelText(/Microphone/i) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("Blue Yeti"));
    expect(screen.getByRole("option", { name: /System default/ })).toBeInTheDocument();
    expect(screen.getByRole("option", { name: /Laptop Mic/ })).toBeInTheDocument();
  });

  it("selecting a device commits the field and pre-warms the route", async () => {
    await renderLoaded();
    await openDictation();
    await userEvent.selectOptions(
      screen.getByLabelText(/Microphone/i),
      screen.getByRole("option", { name: /Laptop Mic/ }),
    );
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: { field: "dictation_device", value: "Laptop Mic" },
      }),
    );
    expect(mockedInvoke).toHaveBeenCalledWith("dictation_prewarm", {
      device: "Laptop Mic",
    });
  });

  it("selecting System default pre-warms with a null device", async () => {
    await renderLoaded();
    await openDictation();
    await userEvent.selectOptions(
      screen.getByLabelText(/Microphone/i),
      screen.getByRole("option", { name: /System default/ }),
    );
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("dictation_prewarm", {
        device: null,
      }),
    );
  });

  it("shows an honest state when the device list read fails", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_settings")
        return Promise.resolve({ ...savedSettings, dictation_device: "Unplugged BT" });
      if (cmd === "update_settings") return Promise.resolve(savedSettings);
      return cmd === "dictation_list_devices"
        ? Promise.reject(new Error("nope"))
        : Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    await openDictation();
    await waitFor(() =>
      expect(screen.getByText(/microphone list unavailable/)).toBeInTheDocument(),
    );
    // the read failed, not the setting: the honest-path select stays
    // live (the saved device can still be recommitted as its own value)
    const select = screen.getByLabelText(/Microphone/i) as HTMLSelectElement;
    await waitFor(() => expect(select.disabled).toBe(false));
    expect(screen.getByRole("option", { name: /unavailable/i })).toBeTruthy();
  });

  it("the test-connection control stays dead while the endpoint is empty", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_settings")
        return Promise.resolve({ ...savedSettings, dictation_endpoint: "" });
      if (cmd === "update_settings") return Promise.resolve(savedSettings);
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    await openDictation();
    const button = (await screen.findByRole("button", {
      name: /Test dictation connection/i,
    })) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    expect(screen.getByLabelText(/Dictation server URL/i)).toHaveDisplayValue("");
    expect(
      screen.getByText(/nothing calls the network while it is empty/i),
    ).toBeInTheDocument();
  });

  it("the cleanup fields render default-only and the cleanup probe stays dead while its URL is empty", async () => {
    await renderLoaded();
    await openDictation();
    expect(screen.getByLabelText(/Cleanup server URL/i)).toHaveDisplayValue("");
    const button = (await screen.findByRole("button", {
      name: /Test cleanup connection/i,
    })) as HTMLButtonElement;
    expect(button.disabled).toBe(true);
    // a saved cleanup URL probes its own command and fills its own picker
    await userEvent.selectOptions(
      screen.getByLabelText(/Cleanup model/i),
      screen.getByRole("option", { name: "Cleanup server default" }),
    );
    await userEvent.type(
      screen.getByLabelText(/Cleanup server URL/i),
      "http://192.168.1.20:11434/v1",
    );
    fireEvent.blur(screen.getByLabelText(/Cleanup server URL/i));
    await waitFor(() => {
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: {
          field: "dictation_cleanup_endpoint",
          value: "http://192.168.1.20:11434/v1",
        },
      });
    });
  });

  it("the custom names rows commit their field on blur", async () => {
    await renderLoaded();
    await openDictation();
    await userEvent.click(screen.getByText(/Add name/i));
    const names = screen.getByLabelText(/Custom name 1$/i);
    await userEvent.type(names, "Kristin");
    fireEvent.blur(names);
    await waitFor(() => {
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: {
          field: "dictation_custom_names",
          value: "Kristin",
        },
      });
    });
    await userEvent.click(screen.getByText(/Add correction/i));
    await userEvent.type(
      screen.getByLabelText(/Custom dictionary entry 1 error/i),
      "olama",
    );
    const dictionaryCorrection = screen.getByLabelText(
      /Custom dictionary entry 1 correction/i,
    );
    await userEvent.type(dictionaryCorrection, "Ollama");
    fireEvent.blur(dictionaryCorrection);
    await waitFor(() => {
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: {
          field: "dictation_custom_dictionary",
          value: "olama -> Ollama",
        },
      });
    });
  });

  it("the dictionary add button appends an empty row and remove commits the shorter list", async () => {
    await renderLoaded();
    await openDictation();
    await userEvent.click(screen.getByText(/Add correction/i));
    const dictionaryError = screen.getByLabelText(
      /Custom dictionary entry 1 error/i,
    );
    await userEvent.type(dictionaryError, "olama");
    fireEvent.blur(dictionaryError);
    await waitFor(() => {
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: {
          field: "dictation_custom_dictionary",
          value: "olama",
        },
      });
    });
    await userEvent.type(
      screen.getByLabelText(/Custom dictionary entry 1 correction/i),
      "Ollama",
    );
    fireEvent.blur(
      screen.getByLabelText(/Custom dictionary entry 1 correction/i),
    );
    await waitFor(() => {
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: {
          field: "dictation_custom_dictionary",
          value: "olama -> Ollama",
        },
      });
    });
    await userEvent.click(screen.getByLabelText(/entry 1 remove/i));
    await waitFor(() => {
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: {
          field: "dictation_custom_dictionary",
          value: "",
        },
      });
    });
    // the row is gone and no stale entry inputs remain
    expect(screen.queryByLabelText(/Custom dictionary entry/i)).toBeNull();
    expect(screen.getByText(/Add correction/i)).toBeTruthy();
  });

  it("the test-connection probe reports health, model and proxy models", async () => {    await renderLoaded();
    await openDictation();
    await userEvent.click(
      screen.getByRole("button", { name: /Test dictation connection/i }),
    );
    expect(mockedInvoke).toHaveBeenCalledWith("dictation_test_connection", {
      endpoint: "http://127.0.0.1:11435",
    });
    await waitFor(() => {
      const result = screen.getByTestId("dictation-test-result").textContent ?? "";
      expect(result).toMatch(/ready/);
      expect(result).toMatch(/model parakeet/);
      expect(result).toMatch(/whisper-small/);
    });
  });

  it("a failed test-connection probe shows the failure, not a silent reset", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_settings") return Promise.resolve(savedSettings);
      if (cmd === "update_settings") return Promise.resolve(savedSettings);
      if (cmd === "dictation_test_connection")
        return Promise.resolve({
          ok: false,
          ready: null,
          model: null,
          models: [],
          error: "network error: connection refused",
        });
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    await openDictation();
    const button = await screen.findByRole("button", {
      name: /Test dictation connection/i,
    });
    await userEvent.click(button);
    await waitFor(() => {
      const result = screen.getByTestId("dictation-test-result").textContent ?? "";
      expect(result).toMatch(/connection refused/i);
    });
  });

  it("committing a new endpoint URL applies the trimmed value on blur", async () => {
    await renderLoaded();
    await openDictation();
    const input = screen.getByLabelText(/Dictation server URL/i);
    fireEvent.change(input, { target: { value: " http://new:11435 " } });
    fireEvent.blur(input);
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: { field: "dictation_endpoint", value: "http://new:11435" },
      }),
    );
  });

  it("a device missing from the host's list renders honestly instead of reading as the default", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_settings")
        return Promise.resolve({ ...savedSettings, dictation_device: "Unplugged BT" });
      if (cmd === "update_settings") return Promise.resolve(savedSettings);
      if (cmd === "dictation_list_devices")
        return Promise.resolve([{ name: "Laptop Mic", is_default: true }]);
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    await openDictation();
    const select = (await screen.findByLabelText(/Microphone/i)) as HTMLSelectElement;
    await waitFor(() =>
      expect(screen.getByRole("option", { name: /Unplugged BT \(unavailable\)/ })).toBeInTheDocument(),
    );
    // the value stays the saved name, so a recommit keeps working
    expect(select.value).toBe("Unplugged BT");
    await userEvent.selectOptions(
      select,
      screen.getByRole("option", { name: /Unplugged BT/ }),
    );
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("dictation_prewarm", {
        device: "Unplugged BT",
      }),
    );
  });

  it("the saved device present in the list renders no extra option", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_settings")
        return Promise.resolve({ ...savedSettings, dictation_device: "Blue Yeti" });
      if (cmd === "update_settings") return Promise.resolve(savedSettings);
      if (cmd === "dictation_list_devices")
        return Promise.resolve([{ name: "Blue Yeti", is_default: true }]);
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    await openDictation();
    await waitFor(() =>
      expect(
        (screen.getByLabelText(/Microphone/i) as HTMLSelectElement).disabled,
      ).toBe(false),
    );
    expect(screen.queryByRole("option", { name: /unavailable/ })).toBeNull();
  });

  it("keep-in-history commits as one field like the other toggles", async () => {
    await renderLoaded();
    await openDictation();
    await userEvent.click(
      screen.getByLabelText(/Keep dictation takes in clipboard history/i),
    );
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: { field: "dictation_keep_in_history", value: true },
      }),
    );
  });

  it("a successful probe fills the model picker with the endpoint's models", async () => {
    await renderLoaded();
    await openDictation();
    await userEvent.click(
      screen.getByRole("button", { name: /Test dictation connection/i }),
    );
    await waitFor(() =>
      expect(
        screen.getByRole("option", { name: "parakeet" }),
      ).toBeInTheDocument(),
    );
    expect(screen.getByRole("option", { name: "whisper-small" })).toBeInTheDocument();
    // empty = the server's own default; the picker starts there
    const select = screen.getByLabelText(/Dictation model/i) as HTMLSelectElement;
    expect(select.value).toBe("");
  });

  it("selecting a committed model sends the dictation_model field patch", async () => {
    await renderLoaded();
    await openDictation();
    await userEvent.click(
      screen.getByRole("button", { name: /Test dictation connection/i }),
    );
    await waitFor(() =>
      expect(screen.getByRole("option", { name: "whisper-small" })).toBeInTheDocument(),
    );
    await userEvent.selectOptions(
      screen.getByLabelText(/Dictation model/i),
      screen.getByRole("option", { name: "whisper-small" }),
    );
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: { field: "dictation_model", value: "whisper-small" },
      }),
    );
  });

  it("a saved model missing from the endpoint's list renders as unavailable and stays selectable", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_settings")
        return Promise.resolve({ ...savedSettings, dictation_model: "parakeet" });
      if (cmd === "update_settings")
        return Promise.resolve({ ...savedSettings, dictation_model: "parakeet" });
      if (cmd === "dictation_test_connection")
        return Promise.resolve({
          ok: true,
          ready: true,
          model: "whisper-small",
          models: ["whisper-small"],
          error: null,
        });
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    await openDictation();
    const select = (await screen.findByLabelText(/Dictation model/i)) as HTMLSelectElement;
    expect(screen.getByRole("option", { name: /parakeet \(unavailable\)/ })).toBeInTheDocument();
    expect(select.value).toBe("parakeet");
    // recommitting the saved value still works: it sends the exact name
    await userEvent.selectOptions(
      select,
      screen.getByRole("option", { name: /parakeet \(unavailable\)/ }),
    );
    await waitFor(() =>
      expect(mockedInvoke).toHaveBeenCalledWith("update_settings", {
        patch: { field: "dictation_model", value: "parakeet" },
      }),
    );
  });

  it("an empty saved model before any probe shows the server default only", async () => {
    await renderLoaded();
    await openDictation();
    const select = screen.getByLabelText(/Dictation model/i) as HTMLSelectElement;
    expect(select.value).toBe("");
    expect(screen.queryByRole("option", { name: /unavailable/ })).toBeNull();
    expect(screen.getByRole("option", { name: "Server default" })).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: "parakeet" })).toBeNull();
  });
});

describe("Settings page", () => {
  it("splits the page into general, clipboard and dictation tabs, landing on general", async () => {
    render(<SettingsPage />);
    const tabs = screen.getAllByRole("tab");
    expect(tabs.map((tab) => tab.textContent)).toEqual([
      "General",
      "Clipboard",
      "Dictation",
    ]);
    // general lands first and owns the app-wide controls: launch-at-login
    // and the update control render right away
    expect(tabs[0].getAttribute("aria-selected")).toBe("true");
    expect(screen.getByLabelText(/Launch at system login/i)).toBeInTheDocument();
    expect(screen.getByText("Check for updates")).toBeInTheDocument();
    await openClipboard();
    expect(screen.getAllByRole("tab")[1].getAttribute("aria-selected")).toBe("true");
    expect(screen.getByLabelText(/Cancel key/i)).toBeInTheDocument();
    await openDictation();
    expect(screen.getAllByRole("tab")[2].getAttribute("aria-selected")).toBe("true");
    // dictation fields mount only on the dictation tab
    expect(screen.getByLabelText(/Dictation server URL/i)).toBeInTheDocument();
  });

  it("keeps dictation edits in the draft when switching tabs", async () => {
    await renderLoaded();
    await openDictation();
    const endpoint = screen.getByLabelText(/Dictation server URL/i);
    fireEvent.change(endpoint, { target: { value: " http://draft:11435 " } });
    fireEvent.blur(endpoint);
    await userEvent.click(screen.getByRole("tab", { name: /clipboard/i }));
    expect(screen.queryByLabelText(/Dictation server URL/i)).toBeNull();
  });

  it("loads saved settings into the controls", async () => {
    await renderLoaded();
    expect(screen.getByText("Ctrl+Shift+V")).toBeInTheDocument();
  });

  it("shows the running app version beside the update control", async () => {
    await renderLoaded();
    await openGeneral();
    expect(screen.getByText("RipCut v1.10.2")).toBeInTheDocument();
  });

  it("omits the version label when the version call fails", async () => {
    mockedInvoke.mockReset().mockImplementation((cmd: string) => {
      if (cmd === "get_settings") return Promise.resolve(savedSettings);
      if (cmd === "update_settings") return Promise.resolve(savedSettings);
      if (cmd === "app_version") return Promise.reject(new Error("nope"));
      return Promise.resolve(undefined);
    });
    render(<SettingsPage />);
    await openClipboard();
    await waitFor(() => expect(screen.getByText("Ctrl+Shift+V")).toBeInTheDocument());
    expect(screen.queryByText(/RipCut v/)).not.toBeInTheDocument();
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
    await openGeneral();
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
    await openGeneral();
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
      screen.getByLabelText(/Cancel key/i),
      screen.getByRole("option", { name: "Space" }),
    );

    expect(mockedInvoke).toHaveBeenCalledWith(
      "update_settings",
      expect.objectContaining({ patch: { field: "cancel_key", value: "space" } }),
    );
  });

  it("commits the dictation trigger mode as one field", async () => {
    await renderLoaded();
    await openDictation();
    await userEvent.selectOptions(
      screen.getByLabelText(/Dictation trigger/i),
      screen.getByRole("option", { name: /^Toggle/ }),
    );

    expect(mockedInvoke).toHaveBeenCalledWith(
      "update_settings",
      expect.objectContaining({
        patch: { field: "dictation_trigger_mode", value: "toggle" },
      }),
    );
  });

  it("renders the resend-last hotkey with the empty = disabled hint", async () => {
    await renderLoaded();
    await openDictation();
    // the label renders twice (the wrapper + the pill's inner label)
    const pills = screen.getAllByText("Resend-last hotkey");
    expect(pills.length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText(/empty = disabled/i)).toBeInTheDocument();
    // the empty binding renders as an empty pill (unbound default, #198)
    const pill = pills[0].closest("label")?.querySelector(".hotkey-value");
    expect(pill).toHaveTextContent("");
    // the resend row lives on the dictation tab, next to the dictate hotkey
    expect(screen.getAllByText("Dictation hotkey").length).toBeGreaterThanOrEqual(1);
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
      await openGeneral();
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
      await openGeneral();
      await userEvent.click(screen.getByText("Check for updates"));
      await openGeneral();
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
      await openGeneral();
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
      await openGeneral();
      await userEvent.click(screen.getByText("Check for updates"));

      await waitFor(() =>
        expect(screen.getByText(/Update check failed: .*offline/i)).toBeInTheDocument(),
      );
    });
  });

  describe("tray-initiated update status", () => {
    const listenMock = async () =>
      vi.mocked((await import("@tauri-apps/api/event")).listen);
    const updateStatusHandler = async () => {
      const listen = await listenMock();
      await renderLoaded();
      await openGeneral();
      const call = listen.mock.calls.find(([ev]) => ev === "update-status");
      expect(call).toBeDefined();
      return call![1] as (e: { payload: { text: string; active: boolean } }) => void;
    };

    it("renders a tray event's status and disables the button while the flow is active", async () => {
      const cb = await updateStatusHandler();
      act(() => {
        cb({ payload: { text: "Checking for updates…", active: true } });
      });
      expect(screen.getByText("Checking for updates…")).toBeInTheDocument();
      expect(
        screen.getByText("Check for updates").closest("button")!.disabled,
      ).toBe(true);

      act(() => {
        cb({ payload: { text: "RipCut is up to date.", active: false } });
      });
      await waitFor(() =>
        expect(
          screen.getByText("Check for updates").closest("button")!.disabled,
        ).toBe(false),
      );
    });

    it("unsubscribes from update-status on unmount", async () => {
      const listen = await listenMock();
      let off: ReturnType<typeof vi.fn> | undefined;
      listen.mockImplementation((name: string) => {
        if (name !== "update-status") return Promise.resolve(() => {});
        const unlisten = vi.fn();
        off = unlisten;
        return Promise.resolve(unlisten);
      });
      await renderLoaded();
      expect(off).toBeTypeOf("function");
      cleanup();
      expect(off!).toHaveBeenCalled();
    });
  });

  it("marks the body as settings-open for the whole session and cleans up", async () => {
    render(<SettingsPage />);
    await waitFor(() => expect(screen.getByText("Check for updates")).toBeInTheDocument());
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

