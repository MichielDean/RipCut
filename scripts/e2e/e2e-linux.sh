#!/usr/bin/env bash
# e2e-linux.sh — full-chain end-to-end suite on a real Linux X11 session.
#
# Every beat uses externally observable state only: the real system
# clipboard (xclip/xdotool), the app's own on-disk store (stores.json,
# written by the running app), foreground readback from a real Tk paste
# target (select-all + copy through its own key bindings), and root-window
# screenshots. No in-process control channel is used anywhere.
#
# Environment: Xvfb + openbox (so global key grabs and the bezel overlay
# behave as in real use), xdotool for OS-native key injection.
# Output: <out>/e2e-result.json + PNG screenshots; exits nonzero on any
# failing scenario; always kills the app and the Xvfb session.

set -u

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
OUT="${E2E_OUT:-$REPO_ROOT/e2e-out}"
WORK="$OUT/work"
os_name="linux"

mkdir -p "$WORK"

APP="${E2E_APP:-$REPO_ROOT/src-tauri/target/debug/ripcut}"
DISPLAY_N="${E2E_DISPLAY:-:99}"
export DISPLAY="$DISPLAY_N"
XDG_DATA_HOME="$WORK/xdg/data"
XDG_CONFIG_HOME="$WORK/xdg/config"
export XDG_DATA_HOME XDG_CONFIG_HOME
APP_DATA="$XDG_DATA_HOME/app.ripcut.desktop"
APP_CONFIG="$XDG_CONFIG_HOME/app.ripcut.desktop"
STORE="$APP_DATA/stores.json"
SETTINGS="$APP_CONFIG/settings.json"
mkdir -p "$APP_DATA" "$APP_CONFIG"

XVFB_PID=""
APP_PID=""
PY_TARGET_PID=""

APP_TIMEOUT="${E2E_TIMEOUT:-60}"

die() { echo "e2e-linux: $*" >&2; exit 2; }

# ── result manifest ──────────────────────────────────────────────────
RESULTS_TSV="$WORK/results.tsv"
: > "$RESULTS_TSV"

write_manifest() {
  python3 - "$RESULTS_TSV" "$OUT/e2e-result.json" "$os_name" <<'PY'
import csv, json, sys, base64
tsv, out, os_name = sys.argv[1], sys.argv[2], sys.argv[3]
rows = list(csv.reader(open(tsv, delimiter="\t")))
manifest = {"os": os_name, "scenarios": [
    {"scenario": r[0], "pass": r[1] == "pass", "detail": r[2],
     "screenshots": r[3].split(",") if len(r) > 3 and r[3] else []}
    for r in rows if r]}
json.dump(manifest, open(out, "w"), indent=1)
PY
}

record() { # record <scenario> <pass|fail> <detail> [shots]
  local scenario="$1" verdict="$2" detail="$3" shots="${4:-}"
  printf '%s\t%s\t%s\t%s\n' "$scenario" "$verdict" "$detail" "$shots" >> "$RESULTS_TSV"
  write_manifest
  if [[ "$verdict" != pass ]]; then
    echo "e2e-linux: FAIL $scenario: $detail"
  else
    echo "e2e-linux: pass $scenario"
  fi
}

fail_scenario() { record "$1" fail "$2" "${3:-}"; }

# ── clipboard helpers (real system clipboard) ───────────────────────
clip_write_text() { printf '%s' "$1" | xclip -selection clipboard -in -d "$DISPLAY"; sleep 0.3; }

clip_write_image() { xclip -selection clipboard -in -t image/png -i "$1" -d "$DISPLAY"; sleep 0.3; }

clip_read_text() { xclip -selection clipboard -out -d "$DISPLAY" 2>/dev/null; }

# ── store helpers (the app's own persistence, as persisted) ─────────
store_items() { # prints the persisted history as newline-separated JSON values
  python3 - "$STORE" <<'PY'
import json, sys
try:
    data = json.load(open(sys.argv[1]))
except Exception:
    sys.exit(0)
for item in data.get("history", []):
    print(json.dumps(item))
PY
}

front_item() { store_items | head -1; }

# front == plain text item value (or empty)
store_front_text() {
  python3 - "$STORE" <<'PY'
import json, sys
try:
    data = json.load(open(sys.argv[1])); h = data["history"][0]
except Exception:
    sys.exit(0)
print(h if isinstance(h, str) else "")
PY
}

store_len() { store_items | wc -l; }

store_count_of() { # occurrences of one text item
  python3 - "$STORE" "$1" <<'PY'
import json, sys
try:
    data = json.load(open(sys.argv[1]))
except Exception:
    print(0); sys.exit(0)
text = sys.argv[2]
cnt = 0
for it in data["history"]:
    if isinstance(it, str) and it == text:
        cnt += 1
print(cnt)
PY
}

wait_for() { # wait_for <seconds> <command...> — retry until it exits 0
  local timeout="$1"; shift
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do
    "$@" >/dev/null 2>&1 && return 0
    sleep 0.5
  done
  return 1
}

wait_front_text() { # bounded poll until the newest history item is the given text
  local text="$1" timeout="${2:-$APP_TIMEOUT}"
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do
    [[ "$(store_front_text)" == "$text" ]] && return 0
    sleep 0.5
  done
  return 1
}

# ── key injection (OS-native: xdotool) ───────────────────────────────
# The bezel holds focus after the chord (Flycut model on Linux), so plain
# bezel keys go to the webview's own handlers — single dispatch, counts
# are exact. Holding ctrl+shift while walking would double-step (the
# global-shortcut plugin and the webview both fire), so keys are sent
# plain, one at a time.
chord_open() {
  xdotool keydown ctrl+shift
  xdotool key v
  sleep 0.4
  xdotool keyup ctrl+shift
}

bezel_active_name() { xdotool getactivewindow getwindowname 2>/dev/null; }

# ── paste target (real foreground app: a Tk text window) ────────────
TARGET_PY="$WORK/paste-target.py"
cat > "$TARGET_PY" <<'PY'
import subprocess
import tkinter as tk

root = tk.Tk()
root.title("RipCutTarget")
root.geometry("420x220+100+120")
text = tk.Text(root, font=("DejaVu Sans", 12))
text.pack(fill="both", expand=True)
text.insert("1.0", "start")

def select_all(event):
    text.tag_add("sel", "1.0", "end-1c")

def copy_sel(event):
    content = text.get("1.0", "end-1c")
    subprocess.run(["xclip", "-selection", "clipboard", "-in"], input=content.encode(), check=False)
    return "break"

def clear_buf(event):
    text.delete("1.0", "end")
    return "break"

root.bind("<Control-slash>", select_all)
root.bind("<Control-c>", copy_sel)
root.bind("<Control-a>", select_all)
root.bind("<Control-C>", copy_sel)
root.bind("<Control-minus>", clear_buf)   # xdotool uses minus for '-'
root.bind("<F2>", clear_buf)
root.focus_force()
text.focus_set()
root.mainloop()
PY

start_target() {
  python3 "$TARGET_PY" >/dev/null 2>&1 &
  PY_TARGET_PID=$!
  sleep 1
  local id
  id="$(xdotool search --onlyvisible --name '^RipCutTarget$' | head -1)"
  [[ -n "$id" ]] || return 1
  xdotool windowactivate --sync "$id" >/dev/null 2>&1 || xdotool windowfocus --sync "$id"
  TARGET_WIN="$id"
}

focus_target() {
  xdotool windowactivate --sync "$TARGET_WIN" >/dev/null 2>&1 || xdotool windowfocus --sync "$TARGET_WIN"
  sleep 0.3
}

reset_target() {
  xdotool key --window "$TARGET_WIN" F2
  sleep 0.3
}

# read back exactly what arrived in the target: focus it, select all
# through its own binding, copy through its own binding, read clipboard.
readback_target() {
  focus_target
  xdotool key --clearmodifiers ctrl+slash
  sleep 0.3
  xdotool key --clearmodifiers ctrl+c
  sleep 0.4
  clip_read_text
}

shot() {
  import -window root "$OUT/$1" >/dev/null 2>&1
}

# ── app lifecycle ────────────────────────────────────────────────────
cleanup() {
  [[ -n "$APP_PID" ]] && kill "$APP_PID" >/dev/null 2>&1
  [[ -n "$PY_TARGET_PID" ]] && kill "$PY_TARGET_PID" >/dev/null 2>&1
  [[ -n "$XVFB_PID" ]] && kill "$XVFB_PID" >/dev/null 2>&1
  wait 2>/dev/null
}
trap cleanup EXIT

start_xvfb() {
  Xvfb "$DISPLAY_N" -screen 0 1280x800x24 >/dev/null 2>&1 &
  XVFB_PID=$!
  for i in {1..40}; do
    [[ -e /tmp/.X11-unix/X99 ]] && break
    sleep 0.25
  done
  [[ -e /tmp/.X11-unix/X99 ]] || die "Xvfb did not come up"
  # A real window manager so global key grabs, focus return and the
  # overlay behave as in real use.
  openbox >/dev/null 2>&1 &
  sleep 1
}

write_settings() { # write_settings <limit> <move_pasted_to_top>
  python3 - "$SETTINGS" "$1" "$2" <<'PY'
import json, sys
path, limit, move = sys.argv[1], int(sys.argv[2]), sys.argv[3] == "true"
settings = {
    "hotkey": "Ctrl+Shift+V",
    "hotkey_prev": "Ctrl+Shift+Left",
    "hotkey_next": "Ctrl+Shift+Right",
    "history_limit": limit,
    "skip_empty": True,
    "start_minimized": True,
    "move_pasted_to_top": move,
}
json.dump(settings, open(path, "w"), indent=1)
PY
}

start_app() {
  # A session bus: the tray/StatusNotifier path wants D-Bus even on X11.
  rm -f "$APP_DATA/ripcut-debug.log"
  dbus-run-session -- "$APP" > "$WORK/app-stdout.log" 2>&1 &
  APP_PID=$!
  # ready when the app itself has (re)written settings.json
  wait_for "$APP_TIMEOUT" [[ -s "$SETTINGS" ]] || { cat "$WORK/app-stdout.log"; die "app never became ready (settings.json)"; }
  sleep 1.5
}

kill_app() {
  [[ -n "$APP_PID" ]] && { kill "$APP_PID" >/dev/null 2>&1; wait "$APP_PID" 2>/dev/null; APP_PID=""; }
  sleep 1
}

# ── scenario implementations ─────────────────────────────────────────

scenario_capture_text() {
  local text="e2e-alpha-$RANDOM$RANDOM"
  clip_write_text "$text"
  if wait_front_text "$text" 30; then
    record "capture-text" pass "system copy reached stores.json: $text (front)"
  else
    record "capture-text" fail "text never appeared at the front of stores.json; front=$(store_front_text)"
  fi
}

scenario_bezel_open() {
  local before after
  focus_target
  chord_open
  sleep 1.2
  before="$(bezel_active_name)"
  shot "bezel-open.png"
  if [[ "$before" == "RipCut" ]]; then
    record "bezel-open" pass "active window after chord: RipCut" "bezel-open.png"
  else
    record "bezel-open" fail "active window after chord was '$before' (wanted RipCut)" "bezel-open.png"
  fi
  xdotool key Escape; sleep 0.5
}

scenario_walk() {
  focus_target
  reset_target
  # expected: one Left = the second-newest persisted item
  local expected
  expected="$(store_items | sed -n '2p')"
  local expected_text
  expected_text="$(python3 -c 'import json,sys;print(json.loads(sys.argv[1]))' "$expected" 2>/dev/null)"
  chord_open
  sleep 0.8
  shot "bezel-walk.png"
  xdotool key Left
  sleep 0.6
  xdotool key Return
  sleep 2.5
  local got
  got="$(readback_target)"
  if [[ "$got" == "$expected_text" ]]; then
    record "walk-prev-paste" pass "stepped Left once, pasted item 2: $expected_text" "bezel-walk.png"
  else
    record "walk-prev-paste" fail "readback ${#got} bytes, expected item 2 '$expected_text' (readback: $(printf '%s' "$got" | head -c 120))" "bezel-walk.png"
  fi
  xdotool key Escape 2>/dev/null; sleep 0.3
}

scenario_search_paste() {
  focus_target
  reset_target
  local query="alpha"
  # expected: newest item containing the query (the bezel filters on it)
  local expected_text
  expected_text="$(python3 - "$STORE" "$query" <<'PY'
import json, sys
q = sys.argv[2]
for item in reversed(json.load(open(sys.argv[1])).get("history", [])):
    if isinstance(item, str) and q in item.lower():
        print(item); break
PY
)"
  if [[ -z "$expected_text" ]]; then
    record "search-paste" fail "no history item contains query '$query' — can't exercise search"
    xdotool key Escape; return 0
  fi
  chord_open
  sleep 0.8
  xdotool key Tab
  sleep 0.5
  shot "bezel-search.png"
  xdotool type --delay 80 "$query"
  sleep 0.5
  xdotool key Return
  sleep 2.5
  local got
  got="$(readback_target)"
  if [[ "$got" == "$expected_text" ]]; then
    record "search-paste" pass "typed '$query', pasted the filtered match: $expected_text" "bezel-search.png"
  else
    record "search-paste" fail "readback '$(printf '%s' "$got" | head -c 120)', expected filtered match '$expected_text'" "bezel-search.png"
  fi
  xdotool key Escape 2>/dev/null; sleep 0.3
}

scenario_round_trip() {
  focus_target
  reset_target
  local expected_text
  expected_text="$(store_front_text)"
  clip_write_text "e2e-pre-trip-$RANDOM"   # non-front content in the buffer first
  chord_open
  sleep 0.8
  xdotool key Return
  sleep 2.5
  local got clip
  got="$(readback_target)"
  clip="$(clip_read_text)"
  if [[ "$got" == "$expected_text" && "$clip" == "$expected_text" ]]; then
    record "paste-back-roundtrip" pass "bezel item '$expected_text' written to the clipboard and read back from the foreground target"
  else
    record "paste-back-roundtrip" fail "clipboard '$(printf '%s' "$clip" | head -c 60)' / readback '$(printf '%s' "$got" | head -c 120)', wanted '$expected_text'"
  fi
  xdotool key Escape 2>/dev/null; sleep 0.3
}

scenario_dedupe_cap() {
  # history_limit is 5 (settings seeded at launch): the store may hold
  # items from the earlier scenarios — top it up, then verify the cap.
  local i text
  while (( $(store_len) < 5 )); do
    clip_write_text "e2e-fill-$RANDOM"
    sleep 1.2
  done
  for i in 1 2 3 4 5 6; do
    clip_write_text "e2e-cap-$i"
    sleep 1.2
  done
  wait_front_text "e2e-cap-6" 30
  local len_after
  len_after="$(store_len)"
  local dup
  dup="$(store_count_of "e2e-cap-5")"
  if (( len_after != 5 )); then
    record "dedupe-cap" fail "history held $len_after items after 7 unique copies with limit 5"
    return 0
  fi
  # re-copy an item still in the store: it moves to the front, no duplicate
  clip_write_text "e2e-cap-4"
  wait_front_text "e2e-cap-4" 30
  dup="$(store_count_of 'e2e-cap-4')"
  if [[ "$(store_front_text)" == "e2e-cap-4" && "$dup" == 1 && "$(store_len)" == 5 ]]; then
    record "dedupe-cap" pass "cap enforced at 5; re-copied item moved to front without duplicating"
  else
    record "dedupe-cap" fail "re-copy check: front=$(store_front_text) count=$dup len=$(store_len)"
  fi
}

scenario_image() {
  local png="$WORK/cap-red.png"
  convert -size 8x8 xc:red png:"$png"
  clip_write_image "$png"
  local deadline=$((SECONDS + 30))
  local front="" width="" height="" imgfile=""
  while (( SECONDS < deadline )); do
    front="$(front_item)"
    read -r width height imgfile <<<"$(python3 - "$STORE" <<'PY'
import json, sys
try:
    front = json.load(open(sys.argv[1]))["history"][0]
except Exception:
    print("", "", ""); raise SystemExit
if isinstance(front, dict) and "image" in front:
    print(front["width"], front["height"], front["image"] + ".png")
else:
    print("", "", "")
PY
)"
    [[ -n "$imgfile" ]] && break
    sleep 0.6
  done
  local imgpath="$APP_DATA/images/$imgfile"
  if [[ -n "$imgfile" && -s "$imgpath" ]]; then
    record "image-capture" pass "8x8 png captured: $imgfile persisted next to stores.json, dimensions ${width}x${height}"
  else
    record "image-capture" fail "no image entry captured (front: $(printf '%.60s' "$front")); file: $imgpath"
  fi
}

scenario_self_paste_guard() {
  # phase 2: move_pasted_to_top disabled; paste item 3 (digit 2). The app
  # writes its own paste to the clipboard; the watcher must skip it —
  # provable because with no guard the re-captured content would move to
  # the front, and here it must not.
  kill_app
  write_settings 8 false
  rm -f "$STORE"
  start_app
  clip_write_text "e2e-selfp-a"; sleep 1.2
  clip_write_text "e2e-selfp-b"; sleep 1.2
  clip_write_text "e2e-selfp-c"; sleep 1.2
  clip_write_text "e2e-selfp-d"; sleep 1.2
  wait_front_text "e2e-selfp-d" 30 || { record "self-paste-guard" fail "setup: d never captured (front=$(store_front_text))"; return 0; }

  focus_target
  reset_target
  chord_open
  sleep 0.8
  xdotool key 2      # jump to position 2 → "e2e-selfp-c"
  sleep 0.5
  xdotool key Return
  sleep 3            # the 1.5 s self-paste window fully elapses
  local got front
  got="$(readback_target)"
  front="$(store_front_text)"
  local cnt
  cnt="$(store_count_of 'e2e-selfp-c')"
  if [[ "$got" == "e2e-selfp-c" && "$front" == "e2e-selfp-d" && "$cnt" == 1 && "$(store_len)" == 4 ]]; then
    record "self-paste-guard" pass "pasted 'e2e-selfp-c' confirmed in the target; history stayed [d,c,b,a] — the app's own paste was not re-captured"
  else
    record "self-paste-guard" fail "readback '$got', front='$front', count_of_c=$cnt, len=$(store_len)"
  fi
  xdotool key Escape 2>/dev/null || true
}

# ── main ─────────────────────────────────────────────────────────────
[[ -x "$APP" ]] || die "app binary missing: $APP (build with: npm ci && npm run build && cargo build, in src-tauri)"
for need in Xvfb xdotool xclip openbox import convert python3 dbus-run-session; do
  command -v "$need" >/dev/null || die "missing dependency: $need"
done
python3 -c "import tkinter" 2>/dev/null || die "tkinter missing (apt install python3-tk)"

rm -rf "$OUT" && mkdir -p "$OUT"
rm -rf "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
mkdir -p "$APP_DATA" "$APP_CONFIG"

start_xvfb
write_settings 5 true
start_target || die "paste target failed to start"
start_app

failures=0
scenario_capture_text   || failures=$((failures+1))
scenario_bezel_open     || failures=$((failures+1))
scenario_walk           || failures=$((failures+1))
scenario_search_paste   || failures=$((failures+1))
scenario_round_trip     || failures=$((failures+1))
scenario_dedupe_cap     || failures=$((failures+1))
scenario_image          || failures=$((failures+1))
scenario_self_paste_guard || failures=$((failures+1))

write_manifest
grep -q '	fail	' "$RESULTS_TSV" && exit 1
exit 0
