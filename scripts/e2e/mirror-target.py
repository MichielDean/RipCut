#!/usr/bin/env python3
"""Mirror target for the e2e suite: a real, focusable GUI window the app
pastes into, instrumented to mirror its own text buffer to disk on every
keystroke. The paste assertions read that file — externally observable
state, no app-side APIs involved. Shared by the linux/windows/macos
drivers; the buffer path comes from E2E_TARGET_OUT."""
import os
import tkinter as tk

out_path = os.environ["E2E_TARGET_OUT"]
ev_path = os.environ.get("E2E_TARGET_EV")
root = tk.Tk()
root.title("RipCutTarget")
root.geometry("420x220+100+120")
text = tk.Text(root)
text.pack(fill="both", expand=True)
text.insert("1.0", "start")

def mirror(_event=None):
    with open(out_path, "w") as fh:
        fh.write(text.get("1.0", "end-1c"))
    return None

def clear_buf(_event=None):
    text.delete("1.0", "end")
    mirror()
    return "break"

root.bind("<KeyRelease>", mirror)
root.bind("<Paste>", mirror)
root.bind("<F2>", clear_buf)

def ev_log(e):
    # ground truth for paste assertions: which events actually reached
    # this window (diagnoses a paste reported Ok by the injecting app
    # yet never seen by the target)
    if ev_path:
        try:
            with open(ev_path, "a") as fh:
                fh.write(f"{time.time():.3f} {e.type} state={e.state:#x} {e.keysym}\n")
        except OSError:
            pass
    return None

root.bind("<Key>", ev_log, add="+")

def periodic():
    # a landed paste is always visible in the buffer file even when no
    # KeyRelease follows it
    mirror()
    root.after(300, periodic)

periodic()
root.focus_force()
text.focus_set()
mirror()

def keep_frontmost():
    # macOS runners: Terminal re-activates itself every few hundred ms
    # (seen across every mac e2e artifact), which re-routes the app's
    # paste address snapshot. The mac driver opts in with this flag; the
    # re-assertion is a best-effort osascript per beat, and stays hands-off
    # whenever the target or the app's bezel already holds focus.
    period = 300
    def tick():
        try:
            fn = os.popen(
                "osascript -e 'tell application \"System Events\" to get "
                "name of first application process whose frontmost is true'"
            ).read()
        except Exception:
            fn = "Python"
        if "ython" not in fn and "ipcut" not in fn and "RipCut" not in fn:
            pid = os.getpid()
            os.system(
                "osascript -e 'tell application \"System Events\" to "
                "set frontmost of (first application process whose unix id is "
                f"{pid}) to true'" " >/dev/null 2>&1"
            )
        root.after(period, tick)
    tick()

if os.environ.get("E2E_TARGET_FRONTMOST") == "keep":
    keep_frontmost()

root.mainloop()
