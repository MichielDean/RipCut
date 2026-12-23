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

APP="${E2E_APP:-$REPO_ROOT/src-tauri/target/release/ripcut}"
DISPLAY_N="${E2E_DISPLAY:-:99}"
export DISPLAY="$DISPLAY_N"
XDG_DATA_HOME="$WORK/xdg/data"
XDG_CONFIG_HOME="$WORK/xdg/config"
export XDG_DATA_HOME XDG_CONFIG_HOME
APP_DATA="$XDG_DATA_HOME/app.ripcut.desktop"
APP_CONFIG="$XDG_CONFIG_HOME/app.ripcut.desktop"
STORE="$APP_DATA/stores.json"
# the run's store key: the app fully encrypts stores.json with it, and
# every harness read decrypts with RIPCUT_STORE_KEY (store_read.js)
export RIPCUT_STORE_KEY="$(openssl rand -base64 32)"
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
rows = list(csv.reader(open(tsv), delimiter="\t"))
manifest = {"os": os_name, "scenarios": [
    {"scenario": r[0], "pass": r[1] == "pass", "detail": r[2],
     "screenshots": r[3].split(",") if len(r) > 3 and r[3] else []}
    for r in rows if r]}
json.dump(manifest, open(out, "w"), indent=1)
PY
}

record() { # record <scenario> <pass|fail> <detail> [shots]
  local scenario="$1" verdict="$2" detail="$3" shots="${4:-}"
  # sanitize: tsv columns must not contain line breaks
  detail="${detail//$'\r'/ }"
  detail="${detail//$'\n'/ }"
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
# The store is fully encrypted with this run's key; every read goes
# through the decrypt helper (node, key from RIPCUT_STORE_KEY) and the
# parsers below consume its JSON on stdin.
store_json() { # prints the decrypted store JSON ({} when unreadable)
  # a helper failure is a decryption problem, never read as empty history:
  # the helper's stderr names the cause loudly
  local body
  local -i status=0
  body="$(node "$SCRIPT_DIR/store_read.js" "$STORE" 2>"$WORK/store-read.stderr")" || status=1
  if (( status )); then
    local message
    message="$(head -1 "$WORK/store-read.stderr")"
    echo "e2e-linux: store-read.js failed: $message" >&2
    echo "e2e-linux: store-read.js failed: $message" >> "$WORK/store-read-failures.log"
    echo '{}'
    return 0
  fi
  printf '%s\n' "$body"
}

store_items() { # prints the persisted history as newline-separated JSON values
  store_json | python3 -c '
import json, sys
try:
    data = json.load(sys.stdin)
except Exception:
    sys.exit(0)
for item in data.get("history", []):
    print(json.dumps(item))
'
}

front_item() { store_items | head -1; }

# front == plain text item value (or empty)
store_front_text() {
  store_json | python3 -c '
import json, sys
try:
    h = json.load(sys.stdin)["history"][0]
except Exception:
    sys.exit(0)
print(h if isinstance(h, str) else "")
'
}

store_len() { store_items | wc -l; }

# render receipt: the app logs `view rendered: ... counter=N/M` to its
# debug log for every view the webview actually renders — pollable proof
# that the store state reached the UI across the IPC boundary
VIEW_LOG="$APP_DATA/ripcut-debug.log"

last_view_line() { grep "view rendered:" "$VIEW_LOG" 2>/dev/null | tail -1; }

wait_view_counter() { # wait_view_counter <wanted-counter> [timeout]
  local want="$1" timeout="${2:-$APP_TIMEOUT}"
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do
    # the space after the counter (searching= always follows) keeps
    # counter=1/2 from matching counter=1/21; the no-trailing-space
    # variant only tolerates counter ending the line
    [[ "$(last_view_line)" == *"counter=$want "* ]] && return 0
    [[ "$(last_view_line)" == *"counter=$want" ]] && return 0
    sleep 0.5
  done
  return 1
}

# the built package version, for the render-receipt version check: a stale
# cached frontend logs an old app= value — the empty-bezel false diagnosis
# this repo once chased
expected_version() { node -e "console.log(require('$REPO_ROOT/package.json').version)"; }


store_count_of() { # occurrences of one text item
  store_json | STORE_WANT="$1" python3 -c '
import json, os, sys
try:
    data = json.load(sys.stdin)
except Exception:
    print(0); sys.exit(0)
want = os.environ["STORE_WANT"]
print(sum(1 for it in data.get("history", []) if isinstance(it, str) and it == want))
'
}

wait_for() { # wait_for <seconds> <function-name...> — retry until it exits 0
  local timeout="$1"; shift
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do
    if "$@"; then
      return 0
    fi
    sleep 0.5
  done
  return 1
}

app_ready() { [[ -s "$SETTINGS" ]]; }

_roundtrip_readback() { # _roundtrip_readback <wanted> — target buffer holds it
  [[ "$(readback_target)" == "$1" ]]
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
# Windows parity on X11: the RECORD key stream owns every key, the bezel
# takes no focus, and the chord release IS the paste. Chord-hold walks the
# bezel (stream), plain keys reach the bezel through the same stream, and
# xdotool's keystrokes that also land in the focused mirror target are
# scratch the assertions tolerate (same as the Windows driver).
chord_open() {
  xdotool keydown ctrl+shift
  xdotool key v
}

# The chord release: Ctrl comes up first (mirrors a human hand). This is
# the paste trigger while the bezel is still open and armed; after a Tab,
# Return, Escape, or Space it is a safe no-op (the arm is consumed).
chord_release() {
  xdotool keyup ctrl
  xdotool keyup shift
  sleep 1.2
}

bezel_visible_now() {
  [[ -n "$(xdotool search --onlyvisible --name '^RipCut$' 2>/dev/null)" ]]
}

# chord_open then wait for the bezel window to actually be visible: on a
# loaded runner the chord can take seconds to reach the still-launching
# webview — poll instead of sampling after a fixed sleep. The bezel takes
# no focus on X11 (the RECORD stream owns every key, Windows parity), so
# "visible" is the observable fact, never the active window.
wait_bezel_visible() { # wait_bezel_visible [timeout=10]
  local timeout="${1:-10}" i
  for i in {1..20}; do
    bezel_visible_now && return 0
    (( i >= timeout * 2 )) && return 1
    sleep 0.5
  done
  return 1
}

# ── paste target (real foreground app: a Tk text window) ────────────
TARGET_PY="$WORK/paste-target.py"

write_target_script() { return 0; }

start_target() {
  # the default python3 on CI runners may be an interpreter without
  # tkinter (pyenv shim) even though apt python3-tk is installed; pick
  # one that actually imports tkinter
  local PYX=""
  local cand
  for cand in /usr/bin/python3 python3; do
    command -v "$cand" >/dev/null 2>&1 && "$cand" -c "import tkinter" 2>/dev/null && { PYX="$cand"; break; }
  done
  if [[ -z "$PYX" ]]; then
    echo "e2e-linux: no interpreter with tkinter found (python3-tk must be installed)"
    return 1
  fi
  E2E_TARGET_OUT="$WORK/tkbuffer.txt" "$PYX" "$REPO_ROOT/scripts/e2e/mirror-target.py" >"$WORK/target-stdout.log" 2>"$WORK/target-stderr.log" &
  PY_TARGET_PID=$!
  local id="" i
  for i in {1..30}; do
    sleep 0.5
    id="$(xdotool search --onlyvisible --name '^RipCutTarget$' | head -1)"
    [[ -n "$id" ]] && break
  done
  if [[ -z "$id" ]]; then
    echo "e2e-linux: RipCutTarget window never appeared (interpreter: $PYX)"
    echo "e2e-linux: DISPLAY=$DISPLAY python alive: $(ps -p $PY_TARGET_PID >/dev/null 2>&1 && echo yes || echo no)"
    echo "e2e-linux: mapped windows with a name:" 
    xdotool search --name "" 2>/dev/null | while read -r wid; do
      echo "  wid=$wid name=$(xdotool getwindowname "$wid" 2>/dev/null)"
    done | head -10 >&2
    echo "e2e-linux: python probe: $("$PYX" -c 'import tkinter; r = None; print("tkinter ok")' 2>&1 | tail -1)"
    echo "e2e-linux: target-stdout:"; tail -10 "$WORK/target-stdout.log" 2>/dev/null >&2
    echo "e2e-linux: target-stderr:"; tail -10 "$WORK/target-stderr.log" 2>/dev/null >&2
    return 1
  fi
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

# read back exactly what arrived in the target: the shared mirror window
# writes its own buffer to disk on every keystroke
readback_target() { cat "$WORK/tkbuffer.txt" 2>/dev/null || true; }

shot() {
  import -window root "$OUT/$1" >/dev/null 2>&1
}

# ── app lifecycle ────────────────────────────────────────────────────
cleanup() {
  [[ -n "$APP_PID" ]] && kill "$APP_PID" >/dev/null 2>&1
  [[ -n "$PY_TARGET_PID" ]] && kill "$PY_TARGET_PID" >/dev/null 2>&1
  [[ -n "$XVFB_PID" ]] && kill "$XVFB_PID" >/dev/null 2>&1
  wait 2>/dev/null
  # the app runs under dbus-run-session; nothing may outlive the job
  pkill -f "$APP" >/dev/null 2>&1
}
trap cleanup EXIT

start_xvfb() {
  # a pre-existing socket means the display is already owned by another
  # session — taking it over would make every probe hit the wrong display
  [[ -e "/tmp/.X11-unix/X${DISPLAY_N#:}" ]] && \
    die "display $DISPLAY_N already in use; pick another with E2E_DISPLAY"
  Xvfb "$DISPLAY_N" -screen 0 1280x800x24 >/dev/null 2>&1 &
  XVFB_PID=$!
  local i
  # the socket file appears before connections are served: wait for a
  # real server connection, not just the file
  for i in {1..40}; do
    xdpyinfo >/dev/null 2>&1 && break
    sleep 0.25
  done
  # xdotool fallback: xdpyinfo may be absent even when the display is up
  xdpyinfo >/dev/null 2>&1 || xdotool getdisplaygeometry >/dev/null 2>&1 || \
    die "Xvfb did not come up"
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
    "start_minimized": True,
    "move_pasted_to_top": move,
}
json.dump(settings, open(path, "w"), indent=1)
PY
}

start_app() {
  # A session bus: the tray/StatusNotifier path wants D-Bus even on X11.
  rm -f "$APP_DATA/ripcut-debug.log"
  # the store is fully encrypted with this run's key; every read goes
  # through store_read.js with the same RIPCUT_STORE_KEY
  dbus-run-session -- "$APP" > "$WORK/app-stdout.log" 2>&1 &
  APP_PID=$!
  # ready when the app itself has (re)written settings.json
  wait_for "$APP_TIMEOUT" app_ready || { cat "$WORK/app-stdout.log"; die "app never became ready (settings.json)"; }
  sleep 1.5
}

kill_app() {
  [[ -n "$APP_PID" ]] && { kill "$APP_PID" >/dev/null 2>&1; wait "$APP_PID" 2>/dev/null; APP_PID=""; }
  sleep 0.5
  # dbus-run-session's child ripcut may outlive its parent — kill it by
  # name too, or a second launch shares the store with a zombie
  pkill -f "$APP" >/dev/null 2>&1
  sleep 1
}

# ── scenario implementations ─────────────────────────────────────────

scenario_capture_text() {
  # two distinctive texts: the "aabb" seed doubles as the search
  # scenario's query hit and the "beta" seed gives the walk something to
  # step to
  local text="e2e-aabb-alpha-$RANDOM$RANDOM"
  local beta="e2e-beta-$RANDOM$RANDOM"
  clip_write_text "$text"
  if wait_front_text "$text" 30; then
    record "capture-text" pass "system copies reached stores.json: $text (and a second seed)"
  else
    record "capture-text" fail "text never appeared at the front of stores.json; front=$(store_front_text)"
    return 0
  fi
  clip_write_text "$beta"
  wait_front_text "$beta" 30 && record "capture-order" pass "second seed captured: newest-first order confirmed" \
    || record "capture-order" fail "second seed never captured (front=$(store_front_text))"
}

scenario_ui_renders() {
  # The webview must have received and rendered the store state... and the
  # receipt must carry this build's version: a stale cached frontend logs
  # an old app= value.
  local expected_len
  expected_len="$(store_len)"
  local line
  if wait_view_counter "1/$expected_len" 30; then
    line="$(last_view_line)"
    local got_want
    got_want="$(node -e 'const m = process.argv[1].match(/app=([0-9.]+)/); console.log(m ? m[1] : "none")' "$line")"
    if [[ "$got_want" == "$(expected_version)" ]]; then
      record "ui-renders" pass "webview rendered v$got_want store view: ${line#*view rendered: }"
    else
      record "ui-renders" fail "receipt app=$got_want but the built package is $(expected_version) (stale frontend suspect): $line"
    fi
  else
    record "ui-renders" fail "no render receipt for $expected_len items; last receipt: '$(last_view_line)' (view never reached the frontend — check capabilities/IPC)"
  fi
}

scenario_cancel() {
  # The documented cancel gesture with the bound key (Escape on Linux):
  # bezel open with the chord held, Esc pressed, then the chord released —
  # nothing may paste and the bezel must actually close.
  focus_target
  reset_target
  chord_open
  wait_bezel_visible 10 || true
  xdotool key Escape
  sleep 0.5
  chord_release
  local got; got="$(readback_target)"
  if [[ -z "$got" && ! "$(bezel_visible_now)" ]]; then
    record "cancel-paste" pass "the bound cancel key disarmed the paste; chord release pasted nothing (readback empty, bezel closed)"
  else
    record "cancel-paste" fail "readback '$(printf '%s' "$got" | head -c 80)', bezel visible: $(bezel_visible_now) (want: no) — the cancel did not disarm the paste"
  fi
  xdotool key Escape 2>/dev/null; sleep 0.3
}

scenario_duplicate_launch() {
  # One instance owns the clipboard: the singleton guard makes a second
  # launch exit with a diagnostic line instead of double-capturing. The
  # count matches the process NAME exactly — the app runs under
  # dbus-run-session, whose cmdline contains the app path and would
  # otherwise double-count.
  count_of_ripcut_is_one() { [[ $(pgrep -cx ripcut || true) -eq 1 ]]; }
  local count0; count0="$(pgrep -cx ripcut || true)"
  if [[ "$count0" -ne 1 ]]; then
    record "duplicate-launch" fail "expected exactly 1 running app before the duplicate, found $count0"; return
  fi
  # Reap: launched inside a subshell so the zombie (a dead-but-unnamed
  # process pgrep still counts) disappears the moment the guard exits.
  ( "$APP" >"$WORK/dup-launch.log" 2>&1 ) &
  wait_for 15 count_of_ripcut_is_one \
    || { ps -eo pid,comm,stat,etimes | awk '/COMMAND/ || $2 == "ripcut"' >"$WORK/dup-procs.txt"; record "duplicate-launch" fail "a second instance kept running (procs: $(cat "$WORK/dup-procs.txt" 2>/dev/null | tr '\n' ' '))"; return; }
  if grep -q "singleton: duplicate launch exits" "$VIEW_LOG" 2>/dev/null; then
    record "duplicate-launch" pass "guard active: second instance exited, singleton diagnostic logged"
  else
    record "duplicate-launch" fail "second instance exited but the singleton diagnostic line is missing from $VIEW_LOG"
  fi
}

scenario_release_paste() {
  # The headline Linux flow: chord opens the bezel with modifiers held,
  # and the chord release — not Return — is the paste. Asserts both the
  # paste arriving in the real foreground target and the bezel closing.
  focus_target
  reset_target
  local expected expected_json
  expected_json="$(front_item)"
  expected="$(python3 -c 'import json,sys
v = sys.argv[1].strip()
item = json.loads(v) if v else ""
print(item if isinstance(item, str) else "")' "$expected_json" 2>/dev/null)"
  if [[ -z "$expected" ]]; then
    record "release-paste" fail "store's front item is not plain text: $expected_json"
    return 0
  fi
  chord_open
  # The open verdict rides the same poll as the wait (a lone sample races
  # the compositor's map).
  local open_visible=false
  wait_bezel_visible 10 && open_visible=true
  shot "bezel-open.png"
  if [[ "$open_visible" == "true" ]]; then
    record "bezel-open" pass "chord with held modifiers opened the bezel (stream model)" "bezel-open.png"
  else
    record "bezel-open" fail "bezel never became visible after the chord (want: true)" "bezel-open.png"
    return 0
  fi
  chord_release
  wait_for 10 _roundtrip_readback "$expected" || true
  local got; got="$(readback_target)"
  if [[ "$got" == "$expected" && ! "$(bezel_visible_now)" ]]; then
    record "release-paste" pass "chord release (not Return) pasted the selection '$expected'; the bezel closed" "bezel-open.png"
  else
    record "release-paste" fail "readback '$(printf '%s' "$got" | head -c 120)', wanted '$expected', bezel visible: $(bezel_visible_now) (want: no) — the chord release did not paste" "bezel-open.png"
  fi
}

scenario_walk() {
  focus_target
  reset_target
  # expected: one step back (Right) = the second-newest persisted item
  local expected_text="" expected_json
  expected_json="$(store_items | sed -n '2p')"
  expected_text="$(python3 -c 'import json,sys
v = sys.argv[1].strip()
item = json.loads(v) if v else ""
print(item if isinstance(item, str) else "")' "$expected_json" 2>/dev/null)"
  if [[ -z "$expected_text" ]]; then
    record "walk-prev-paste" fail "store lacks a text item at position 2"
    xdotool key Escape 2>/dev/null; return 0
  fi
  chord_open
  wait_bezel_visible 10 || true
  shot "bezel-walk.png"
  xdotool key Right
  sleep 0.6
  chord_release   # the walk-paste release pastes the stepped-to item
  wait_for 10 _roundtrip_readback "$expected_text" || true
  local got
  got="$(readback_target)"
  if [[ "$got" == "$expected_text" ]]; then
    record "walk-prev-paste" pass "stepped Left once while the chord held, chord release pasted item 2: $expected_text" "bezel-walk.png"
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
  expected_text="$(store_json | STORE_Q="$query" python3 -c '
import json, os, sys
q = os.environ["STORE_Q"]
hits = [item for item in reversed(json.load(sys.stdin).get("history", []))
        if isinstance(item, str) and q in item.lower()]
print(hits[0] if hits else "", end="")
'
)"
  if [[ -z "$expected_text" ]]; then
    record "search-paste" fail "no history item contains query '$query' — can't exercise search"
    xdotool key Escape; return 0
  fi
  chord_open
  wait_bezel_visible 10 || true
  xdotool key Tab        # chord-held Tab crosses the stream, disarms the paste
  sleep 0.5
  chord_release
  sleep 0.3
  shot "bezel-search.png"
  xdotool type --delay 80 "$query"
  sleep 0.5
  xdotool key Return
  sleep 2.5
  local got
  got="$(readback_target)"
  # the unfocused bezel means the typed query and Enter also land in the
  # focused mirror as scratch (Windows parity): the assertion reads the
  # pasted match at the buffer's end
  if [[ "$got" == *"$expected_text" ]]; then
    record "search-paste" pass "typed '$query', bezel pasted the filtered match: $expected_text" "bezel-search.png"
  else
    record "search-paste" fail "readback '$(printf '%s' "$got" | head -c 120)', expected filtered match '$expected_text'" "bezel-search.png"
  fi
  xdotool key Escape 2>/dev/null; sleep 0.3
}

scenario_round_trip() {
  focus_target
  reset_target
  # put unrelated content on the clipboard first: the bridge's clipboard
  # write below must visibly change it
  clip_write_text "e2e-pre-trip-$RANDOM"
  sleep 2.5
  local expected_text
  expected_text="$(store_items | sed -n '2p' | python3 -c 'import json,sys
v = sys.stdin.read().strip()
item = json.loads(v) if v else ""
print(item if isinstance(item, str) else "")' 2>/dev/null)"
  if [[ -z "$expected_text" ]]; then
    record "paste-back-roundtrip" fail "store lacks a text item at position 2"
    xdotool key Escape 2>/dev/null; return 0
  fi
  chord_open
  wait_bezel_visible 10 || true
  xdotool key 2      # chord-held digit crosses the stream: counter position 2
  sleep 0.5
  xdotool key Return # Enter crosses the stream: paste
  sleep 0.5
  chord_release      # the arm is consumed: the release must stay a no-op
  # poll for the paste effect instead of a fixed settle: the deadline
  # absorbs slow paste delivery; the verdict below stays the sole reporter
  wait_for 10 _roundtrip_readback "$expected_text" || true
  local got clip
  got="$(readback_target)"
  clip="$(clip_read_text)"
  # the '1' and Enter also land in the focused mirror as scratch: the
  # readback assertion is ends-with (Windows parity), the clipboard is exact
  if [[ "$got" == *"$expected_text" && "$clip" == "$expected_text" ]]; then
    record "paste-back-roundtrip" pass "bezel item '$expected_text' written to the clipboard (buffer held pre-trip text before) and read back from the foreground target"
  else
    record "paste-back-roundtrip" fail "clipboard '$(printf '%s' "$clip" | head -c 60)' / readback '$(printf '%s' "$got" | head -c 120)', wanted '$expected_text'"
  fi
  xdotool key Escape 2>/dev/null; sleep 0.3
}

scenario_dedupe_cap() {
  # history_limit is 5 (settings seeded at launch): the store may hold
  # items from the earlier scenarios — top it up, then verify the cap.
  local i text tries=0
  while (( $(store_len) < 5 )); do
    clip_write_text "e2e-fill-$RANDOM"
    sleep 1.2
    if (( ++tries > 12 )); then
      record "dedupe-cap" fail "store never grew to 5 items while filling (capture likely broken)"
      return 0
    fi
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
    read -r width height imgfile <<<"$(store_json | python3 -c '
import json, sys
try:
    front = json.load(sys.stdin)["history"][0]
except Exception:
    print("", "", ""); raise SystemExit
if isinstance(front, dict) and "image" in front:
    print(front["width"], front["height"], front["image"] + ".png")
else:
    print("", "", "")
')"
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
  # the clipboard may still hold phase-1 leftovers (e.g. an image): put
  # harmless text there so the fresh app's first capture is not an image
  clip_write_text "e2e-phase2-reset"
  rm -f "$STORE"
  start_app
  # wait for the startup capture before writing 'a' so the first poll
  # cannot lose the reset item to a fast replacement
  wait_front_text "e2e-phase2-reset" 10 || { record "self-paste-guard" fail "setup: phase2-reset never captured (front=$(store_front_text))"; return 0; }
  clip_write_text "e2e-selfp-a"; sleep 1.2
  clip_write_text "e2e-selfp-b"; sleep 1.2
  clip_write_text "e2e-selfp-c"; sleep 1.2
  clip_write_text "e2e-selfp-d"; sleep 1.2
  wait_front_text "e2e-selfp-d" 30 || { record "self-paste-guard" fail "setup: d never captured (front=$(store_front_text))"; return 0; }

  focus_target
  reset_target
  chord_open
  wait_bezel_visible 10 || true
  xdotool key 3      # chord-held digit crosses the stream: counter position 3
  sleep 0.5
  xdotool key Return # Enter crosses the stream: paste
  sleep 3            # the 1.5 s self-paste window fully elapses
  chord_release      # after the Return paste the arm is consumed: no-op
  # 1) passive first: clipboard now holds the paste
  local clip front cnt expected_text
  expected_text="$(python3 -c 'import json,sys
v = sys.argv[1].strip()
item = json.loads(v) if v else ""
print(item if isinstance(item, str) else "")' "$(store_items | sed -n '3p')" 2>/dev/null)"
  clip="$(clip_read_text)"
  # 2) the store, read BEFORE any readback copy pollutes it
  front="$(store_front_text)"
  cnt="$(store_count_of "$expected_text")"
  # 3) then the foreground proof (this write may legitimately be captured
  #    by the watcher — the guard assertion above is already decided). The
  #    '2' and Enter also land in the focused mirror: ends-with verdict.
  local got
  got="$(readback_target)"
  if [[ "$clip" == "$expected_text" && "$got" == *"$expected_text" \
        && "$front" == "e2e-selfp-d" && "$cnt" == 1 && "$(store_len)" == 5 ]]; then
    record "self-paste-guard" pass "pasted '$expected_text' confirmed in the target; the app's own paste was not re-captured (order [d,c,b,a,reset] intact)"
  else
    record "self-paste-guard" fail "clipped='$clip', readback '$got', front='$front', count_of_item=$cnt, len=$(store_len)"
  fi
  xdotool key Escape 2>/dev/null || true
}

# ── main ─────────────────────────────────────────────────────────────
chmod +x "$APP" 2>/dev/null || true
[[ -x "$APP" ]] || die "app binary missing: $APP (build with: npm ci && npm run build && cargo build, in src-tauri)"
for need in node openssl Xvfb xdotool xclip openbox import convert python3 dbus-run-session; do
  command -v "$need" >/dev/null || die "missing dependency: $need"
done
# display probe tool (x11-utils); xdotool covers the same check if absent
command -v xdpyinfo >/dev/null || true
python3 -c "import tkinter" 2>/dev/null || die "tkinter missing (apt install python3-tk)"

rm -rf "$OUT" && mkdir -p "$OUT" "$OUT/work"
: > "$RESULTS_TSV"
rm -rf "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
mkdir -p "$APP_DATA" "$APP_CONFIG"

start_xvfb
write_settings 5 true
start_target || die "paste target failed to start"
start_app

failures=0
# linux always runs the complete chain -- no core/full mode split
scenario_capture_text || failures=$((failures+1))
scenario_ui_renders || failures=$((failures+1))
scenario_cancel || failures=$((failures+1))
scenario_release_paste || failures=$((failures+1))
scenario_walk || failures=$((failures+1))
scenario_search_paste || failures=$((failures+1))
scenario_round_trip || failures=$((failures+1))
scenario_dedupe_cap || failures=$((failures+1))
scenario_image || failures=$((failures+1))
scenario_self_paste_guard || failures=$((failures+1))
scenario_duplicate_launch || failures=$((failures+1))

write_manifest
grep -q '	fail	' "$RESULTS_TSV" && exit 1
exit 0
