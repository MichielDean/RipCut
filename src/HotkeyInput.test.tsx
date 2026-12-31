import { render, screen, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import HotkeyInput from "./HotkeyInput";

const mockedInvoke = vi.mocked(invoke);

beforeEach(() => {
  mockedInvoke.mockReset().mockResolvedValue(undefined);
});

const pill = () => screen.getByRole("button");

// DOM code for a KeyboardEvent.key, when the test only names the key
const codeForKey = (key: string): string => {
  if (/^[a-zA-Z]$/.test(key)) return `Key${key.toUpperCase()}`;
  if (/^[0-9]$/.test(key)) return `Digit${key}`;
  return key;
};

const key = (init: KeyboardEventInit & { key: string; code?: string }) =>
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { code: codeForKey(init.key), ...init }));
  });

const hotkeyInvokes = (): string[] =>
  mockedInvoke.mock.calls
    .filter(([cmd]) => cmd === "suspend_global_hotkeys" || cmd === "resume_global_hotkeys")
    .map(([cmd]) => cmd);

describe("HotkeyInput recording", () => {
  it("shows the current value as the pill label", () => {
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={vi.fn()} />);
    expect(screen.getByText("Ctrl+Shift+V")).toBeInTheDocument();
  });

  it("clicking to record suspends the global hotkeys", async () => {
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={vi.fn()} />);
    await userEvent.click(pill());

    expect(hotkeyInvokes()).toEqual(["suspend_global_hotkeys"]);
    expect(screen.getByText("Press keys…")).toBeInTheDocument();
  });

  it("stages modifiers-only presses before a final key", async () => {
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={vi.fn()} />);
    await userEvent.click(pill());

    key({ key: "Control", ctrlKey: true });
    expect(screen.getByText("Ctrl+…")).toBeInTheDocument();

    key({ key: "Shift", ctrlKey: true, shiftKey: true });
    expect(screen.getByText("Ctrl+Shift+…")).toBeInTheDocument();
  });

  it("commits a full combo and resumes hotkeys", async () => {
    const onCommit = vi.fn();
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={onCommit} />);
    await userEvent.click(pill());

    key({ key: "v", ctrlKey: true, shiftKey: true });

    expect(onCommit).toHaveBeenCalledWith("Ctrl+Shift+V");
    expect(hotkeyInvokes()[1]).toBe("resume_global_hotkeys");
    expect(screen.getByText("Ctrl+Shift+V")).toBeInTheDocument();
  });

  it("Escape cancels without committing", async () => {
    const onCommit = vi.fn();
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={onCommit} />);
    await userEvent.click(pill());

    key({ key: "Escape" });

    expect(onCommit).not.toHaveBeenCalled();
    expect(hotkeyInvokes()[1]).toBe("resume_global_hotkeys");
  });

  it("Backspace clears the binding with an empty-string commit", async () => {
    const onCommit = vi.fn();
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={onCommit} />);
    await userEvent.click(pill());

    key({ key: "Backspace" });

    expect(onCommit).toHaveBeenCalledWith("");
  });

  it("commits a bare F-key with no modifier", async () => {
    const onCommit = vi.fn();
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={onCommit} />);
    await userEvent.click(pill());

    key({ key: "F5", code: "F5" });

    expect(onCommit).toHaveBeenCalledWith("F5");
    expect(hotkeyInvokes()[1]).toBe("resume_global_hotkeys");
  });

  it("shows the pending label while recording when provided", async () => {
    render(
      <HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={vi.fn()} pending="Ctrl+…" />,
    );
    await userEvent.click(pill());
    expect(screen.getByText("Ctrl+…")).toBeInTheDocument();
  });

  it("clicking again while recording cancels via the blur path", async () => {
    const onCommit = vi.fn();
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={onCommit} />);
    await userEvent.click(pill());
    await userEvent.click(pill());

    expect(onCommit).not.toHaveBeenCalled();
    expect(hotkeyInvokes().at(-1)).toBe("resume_global_hotkeys");
  });

  it("OS key auto-repeat while recording commits once", async () => {
    const onCommit = vi.fn();
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={onCommit} />);
    await userEvent.click(pill());

    // first physical press, then OS auto-repeat events
    for (const repeat of [false, true, true]) {
      act(() => {
        window.dispatchEvent(
          new KeyboardEvent("keydown", { key: "v", code: "KeyV", ctrlKey: true, shiftKey: true, repeat }),
        );
      });
    }

    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(hotkeyInvokes()).toContain("resume_global_hotkeys");
  });

  it("commits a bare letter press with no modifier", async () => {
    const onCommit = vi.fn();
    render(<HotkeyInput label="Paste hotkey" value="Ctrl+Shift+V" onCommit={onCommit} />);
    await userEvent.click(pill());

    key({ key: "q" });

    // single keys bind without modifiers: the backend parses the same
    // bare-token form (settings.rs Hotkey::to_shortcut, empty modifiers)
    expect(onCommit).toHaveBeenCalledWith("Q");
  });
});
