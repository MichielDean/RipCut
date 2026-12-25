#!/usr/bin/env python3
"""Hardware-equivalent key injection for the mac e2e driver.

Every event is a raw CGEvent posted at kCGHIDEventTap from the combined
session state. Unlike System Events' keystroke/key code, these events activate
nothing: the "user app" (the mirror target) stays active and frontmost for
the whole run, so the paste address is trivial and the app's own CGEventTap
sees every beat the way it would see hardware.

Usage: cgevent.py <cmd>...
  down <kc>          key down   (ANSI keycode)
  up <kc>            key up
  tap <kc>           down + up
  esc                tap 53     (Escape)
  letter <c>         tap the ANSI keycode of one letter/digit
Flags are carried by the system between down/up pairs; use `chord` for
Cmd(+Shift)-chorded beats: `chord tap <kc> [shifted]` — holds command
(+shift when "shifted"), taps <kc>, keeps the modifiers held. The driver
keeps the chord held across beats exactly like a human chord.
"""
import ctypes
import sys
import time

CF = ctypes.cdll.LoadLibrary(
    "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation"
)
AS = ctypes.cdll.LoadLibrary(
    "/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices"
)

kCGEventSourceStateCombinedSessionState = 1
kCGHIDEventTap = 0
kCGEventFlagMaskCommand = 0x00100000
# NX_DEVICELCMDKEYMASK: some apps want the device-level left-command bit
# set for one of the command keys
kCGEventFlagMaskCommandDevice = 0x000008
kCGEventFlagMaskShift = 0x00020000

# 64-bit correctness: without restype/argtypes ctypes assumes int (32-bit)
# return values; on recent macOS 27.x runner images the truncated event
# pointer made CFRelease segfault on every call, so every `fast` beat
# failed. Pin the real signatures from CGEvent/CGEventSource headers.
CF.CFRelease.restype = ctypes.c_void_p
CF.CFRelease.argtypes = [ctypes.c_void_p]
AS.CGEventSourceCreate.restype = ctypes.c_void_p
AS.CGEventSourceCreate.argtypes = [ctypes.c_uint32]
AS.CGEventCreateKeyboardEvent.restype = ctypes.c_void_p
AS.CGEventCreateKeyboardEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint32, ctypes.c_bool]
AS.CGEventSetFlags.restype = ctypes.c_void_p
AS.CGEventSetFlags.argtypes = [ctypes.c_void_p, ctypes.c_uint64]
AS.CGEventPost.restype = ctypes.c_void_p
AS.CGEventPost.argtypes = [ctypes.c_uint32, ctypes.c_void_p]

KEYCODES = {
    "esc": 53,
    "tab": 48,
    "enter": 36,
    "left": 123,
    "right": 124,
    "cmd": 55,
    "shift": 56,
    " ": 49,
    "backspace": 51,
    "delete": 117,
}


def kc_of(token: str) -> int:
    if token in KEYCODES:
        return KEYCODES[token]
    # ANSI letter a=0, s=1, ... v=9, b=11, keyboard-layout order
    letters = {
        "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7,
        "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14, "r": 15,
        "y": 16, "t": 17, "o": 31, "u": 32, "i": 34, "p": 35, "l": 37,
        "j": 38, "k": 40, "n": 45, "m": 46,
    }
    digits = {"1": 18, "2": 19, "3": 20, "4": 21, "5": 23, "6": 22,
              "7": 26, "8": 28, "9": 25, "0": 29}
    if token.lower() in letters:
        return letters[token.lower()]
    if token in digits:
        return digits[token]
    raise SystemExit(f"cgevent: unknown key {token!r}")


# CGEVENT_TAP selects the injection point: 0 = kCGHIDEventTap, 1 =
# kCGSessionEventTap. The two taps queue through different window-server
# paths; on runner sessions HID-tap delivery is nondeterministic, so the
# harness rotates taps per beat invocation and the verify-retry loops miss
# into the other tap on each attempt.
TAP = int(__import__("os").environ.get("CGEVENT_TAP", "0"))


def _post(kc: int, down: bool, flags: int) -> None:
    source = AS.CGEventSourceCreate(kCGEventSourceStateCombinedSessionState)
    event = AS.CGEventCreateKeyboardEvent(source, kc, down)
    if flags:
        AS.CGEventSetFlags(event, flags)
    AS.CGEventPost(TAP, event)
    CF.CFRelease(event)
    CF.CFRelease(source)


if __name__ == "__main__":
    args = sys.argv[1:]
    i = 0
    held_command = held_shift = False
    while i < len(args):
        a = args[i]
        if a == "chord":
            held_command = held_shift = True
            _post(56, True, 0)
            _post(55, True, 0)
            time.sleep(0.05)
            i += 1
        elif a == "shifted":
            held_shift = True
            _post(56, True, 0)
            time.sleep(0.05)
            i += 1
        elif a == "unshift":
            held_shift = False
            _post(56, False, 0)
            time.sleep(0.05)
            i += 1
        elif a == "release":
            if held_command:
                _post(55, False, 0)
            if held_shift:
                _post(56, False, 0)
            held_command = held_shift = False
            time.sleep(0.05)
            i += 1
        elif a in ("down", "up"):
            flags = (kCGEventFlagMaskCommand | kCGEventFlagMaskCommandDevice
                     if held_command else 0) | (kCGEventFlagMaskShift if held_shift else 0)
            _post(kc_of(args[i + 1]), a == "down", flags)
            i += 2
        elif a == "tap":
            flags = (kCGEventFlagMaskCommand | kCGEventFlagMaskCommandDevice
                     if held_command else 0) | (kCGEventFlagMaskShift if held_shift else 0)
            kc = kc_of(args[i + 1])
            _post(kc, True, flags)
            time.sleep(0.03)
            _post(kc, False, flags if held_command else 0)
            time.sleep(0.12)
            i += 2
        elif a == "pause":
            time.sleep(float(args[i + 1]))
            i += 2
        else:
            raise SystemExit(f"cgevent: unknown command {a!r}")
