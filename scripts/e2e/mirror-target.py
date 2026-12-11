#!/usr/bin/env python3
"""Mirror target for the e2e suite: a real, focusable GUI window the app
pastes into, instrumented to mirror its own text buffer to disk on every
keystroke. The paste assertions read that file — externally observable
state, no app-side APIs involved. Shared by the linux/windows/macos
drivers; the buffer path comes from E2E_TARGET_OUT."""
import os
import tkinter as tk

out_path = os.environ["E2E_TARGET_OUT"]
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
root.bind("<F2>", clear_buf)
root.focus_force()
text.focus_set()
mirror()
root.mainloop()
