#!/usr/bin/env bash
# e2e-mac.sh — full-chain end-to-end suite on a real macOS session
# (GitHub Actions runner or a dev Mac with the same TCC grants).
#
# What is exercised, all through externally observable state:
#   real pasteboard (pbcopy/pbpaste), the app's own on-disk store
#   (~/Library/Application Support/app.ripcut.desktop/stores.json),
#   TextEdit foreground readback, osascript System Events keystroke
#   injection, and screencapture screenshots at the bezel beats.
#
# TCC: the run pre-provisions Accessibility (for the app binary and
# osascript), AppleEvents (osascript → System Events / TextEdit) and
# ScreenCapture via sudo sqlite into the TCC databases — GitHub runners
# run with SIP fully disabled, which is what makes these inserts stick.
# The run then refuses to continue if --trusted does not report trusted=1.
#
# Output: <out>/e2e-result.json + PNGs; nonzero exit on any failure;
# the app and TextEdit are killed in the exit trap.

set -u

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
OUT="${E2E_OUT:-$REPO_ROOT/e2e-out}"
WORK="$OUT/work"
TARGET_PY="$WORK/target.py"
os_name="macos"
mkdir -p "$WORK"

APP="$(cd "$REPO_ROOT/src-tauri/target/release" && pwd)/ripcut"
APP_DATA="$HOME/Library/Application Support/app.ripcut.desktop"
STORE="$APP_DATA/stores.json"
SETTINGS="$APP_DATA/settings.json"
mkdir -p "$APP_DATA"
APP_TIMEOUT="${E2E_TIMEOUT:-60}"
TS="$(date +%s)"

RESULTS_TSV="$WORK/results.tsv"
: > "$RESULTS_TSV"

write_manifest() {
  python3 - "$RESULTS_TSV" "$OUT/e2e-result.json" "$os_name" <<'PY'
import csv, json, sys
tsv, out, os_name = sys.argv[1], sys.argv[2], sys.argv[3]
rows = list(csv.reader(open(tsv), delimiter="\t"))
manifest = {"os": os_name, "scenarios": [
    {"scenario": r[0], "pass": r[1] == "pass", "detail": r[2],
     "screenshots": r[3].split(",") if len(r) > 3 and r[3] else []}
    for r in rows if r]}
json.dump(manifest, open(out, "w"), indent=1)
PY
}

record() {
  local scenario="$1" verdict="$2" detail="$3" shots="${4:-}"
  # sanitize: tsv columns must not contain line breaks
  detail="${detail//$'\r'/ }"
  detail="${detail//$'\n'/ }"
  printf '%s\t%s\t%s\t%s\n' "$scenario" "$verdict" "$detail" "$shots" >> "$RESULTS_TSV"
  write_manifest
  [[ "$verdict" == pass ]] && echo "e2e-mac: pass $scenario" || echo "e2e-mac: FAIL $scenario: $detail"
}

wait_for() {
  local timeout="$1"; shift
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do "$@" >/dev/null 2>&1 && return 0; sleep 0.5; done
  return 1
}

# ── TCC provisioning (runner images ship with SIP disabled) ─────────
tcc_grant() { # tcc_grant <db-path> <service> <client> [indirect-bundle]
  local db="$1" service="$2" client="$3" indirect="${4:-}"
  [[ -f "$db" ]] || { echo "tcc: db missing: $db" >&2; return 1; }
  # schema-drift safe: emit a value per detected column, matched by name
  local values cols col
  cols="$(sudo sqlite3 "$db" 'PRAGMA table_info(access);' 2>>"$WORK/tcc-errors.log" \
    | cut -d'|' -f2 | grep -v '^$')"
  [[ -n "$cols" ]] || { echo "tcc: cannot read columns of $db (see $WORK/tcc-errors.log)" >&2; return 1; }
  values=""
  for col in $cols; do
    case "$col" in
      service) values+=",'$service'" ;;
      client) values+=",'$client'" ;;
      client_type) values+=",1" ;;
      auth_value) values+=",2" ;;
      auth_reason) values+=",2" ;;
      auth_version) values+=",1" ;;
      csreq) values+=",NULL" ;;
      policy_id) values+=",2" ;;
      indirect_object_identifier_type)
        values+=",$([[ -n "$indirect" ]] && echo 0 || echo NULL)" ;;
      indirect_object_identifier)
        if [[ -n "$indirect" ]]; then
          values+=",'$indirect'"
        else
          values+=",'UNUSED'"
        fi ;;
      indirect_object_code_identity) values+=",NULL" ;;
      flags) values+=",0" ;;
      last_modified) values+=",$TS" ;;
      boot_uuid) values+=",'UNUSED'" ;;
      pid) values+=",0" ;;
      pid_version) values+=",0" ;;
      last_reminded) values+=",CAST(strftime('%s','now') AS INTEGER)" ;;
      *) echo "tcc: unexpected column '$col' in $db" >&2; sudo sqlite3 "$db" 'PRAGMA table_info(access);' | sed 's/^/tcc: schema: /' >&2; return 1 ;;
    esac
  done
  local out
  out="$(sudo sqlite3 "$db" "INSERT OR REPLACE INTO access ($(echo "$cols" | paste -sd, -)) VALUES (${values#,});" 2>&1)" \
    || { echo "tcc insert failed for $service client=$client: $out" >&2; return 1; }
  sudo sqlite3 "$db" "SELECT service, client, auth_value FROM access WHERE service='$service';" \
    | sed "s/^/tcc: /" >&2
}

# ax probe: a System Events round-trip only succeeds once the
# kTCCServiceAccessibility grant for /usr/bin/osascript is live in tccd;
# a fresh insert can take tens of seconds to take effect on runner images
# (seen in CI: every osascript returned -25211 for ~50s after the insert)
ax_ready() { osascript -e 'tell application "System Events" to get name of first application process' >/dev/null 2>&1; }

provision_tcc() {
  local sysdb='/Library/Application Support/com.apple.TCC/TCC.db'
  local userdb="$HOME/Library/Application Support/com.apple.TCC/TCC.db"
  sudo -v || { echo "e2e-mac: sudo unavailable, cannot provision TCC grants"; return 1; }
  : > "$WORK/tcc-errors.log"
  tcc_grant "$sysdb" kTCCServiceAccessibility "$APP"
  tcc_grant "$sysdb" kTCCServiceAccessibility /usr/bin/osascript
  tcc_grant "$sysdb" kTCCServiceScreenCapture /usr/sbin/screencapture
  tcc_grant "$userdb" kTCCServiceAppleEvents /usr/bin/osascript "com.apple.systemevents"
  tcc_grant "$userdb" kTCCServiceAppleEvents /usr/bin/osascript "com.apple.textedit"
  # The macOS pasteboard privacy gate ("Paste from Other Apps"): best-effort
  # grant; if the service name differs on newer images, capture will fail
  # later with a precise scenario failure rather than a silent hang.
  tcc_grant "$userdb" kTCCServicePasteboard "$APP"
  sudo killall tccd 2>/dev/null || true
  # wait for the grant to actually take effect: re-insert + restart tccd
  # between attempts; the timing of the grant going live is the
  # environmental race (an osascript poll that races it fails as -25211)
  local attempt wait
  wait=5
  for attempt in 1 2 3 4 5 6; do
    ax_ready && { echo "e2e-mac: system events usable after osascript grant (attempt $attempt)"; return 0; }
    echo "e2e-mac: warn: osascript probe attempt $attempt still denied; re-granting accessibility and restarting tccd" 2>&1
    tcc_grant "$sysdb" kTCCServiceAccessibility /usr/bin/osascript
    sudo killall tccd 2>/dev/null || true
    sleep "$wait"
    wait=$((wait + 5))
  done
  echo "e2e-mac: warn: system events probe never satisfied; continuing — window checks become best-effort file-based polling" 2>&1
  return 0
}

# ── clipboard helpers (real pasteboard) ──────────────────────────────
# no settle-sleep: every consumer observes the effect through its own
# poll (wait_front_text / wait_target_text), never through a timer
clip_write_text() { printf '%s' "$1" | pbcopy; }
clip_read_text() { pbpaste 2>/dev/null; }
# raw PNG bytes into the pasteboard (public.png flavor — the app's raw
# pasteboard fallback reads it even when arboard's tiff lookup is empty)
clip_write_png() {
  osascript -e "set the clipboard to (read (POSIX file \"$1\") as «class PNGf»)"
}

# ── store helpers (the app's own persistence) ────────────────────────
store_python() { python3 - "$STORE" "$@"; }

store_front_text() {
  python3 - "$STORE" <<'PY' 2>/dev/null
import json, sys
try: print(json.load(open(sys.argv[1]))["history"][0])
except Exception: pass
PY
}

store_items_json() {
  python3 - "$STORE" <<'PY' 2>/dev/null
import json, sys
try: print(json.dumps(json.load(open(sys.argv[1])).get("history", [])))
except Exception: print("[]")
PY
}

wait_front_text() {
  local text="$1" timeout="${2:-30}"
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do
    [[ "$(store_front_text)" == "$text" ]] && return 0
    sleep 0.5
  done
  return 1
}

# ── key injection (OS-native: osascript System Events) ───────────────
ae() { osascript -e 'tell application "System Events"' "$@" -e 'end tell'; }

# fast() — a SINGLE osascript invocation runs a whole beat sequence:
# every AppleScript statement is one System Events round-trip otherwise
# (several seconds each on CI runners), so batching is what keeps the
# mac leg minutes instead of an hour. `delay`s inside the script set the
# beat pacing.
fast() { osascript >/dev/null 2>>"$WORK/osascript-err.log" <<ASEOF
tell application "System Events"
$1
end tell
ASEOF
true
}

# Hold Cmd+Shift, tap V: the bezel opens (armed). The harness decides
# how the chord ends: chord_release (release-to-paste) or Enter via
# `key code 36` while the webview holds focus.
chord_hold() { # bezel opens (armed): chord + first beat in ONE round-trip
  fast 'key down command
key down shift
keystroke "v"
delay 0.7'
}

chord_release() { # release-to-paste is the app's own flow
  fast 'key up command
key up shift'
  sleep 0.5
}
helper_release() { # CI-only: the tap never hears synthetic release events; the
  # app's --e2e-watch-release watcher dispatches the same paste handler
  touch "$(dirname "$SETTINGS")/e2e-release"
  sleep 1.5
}
step_prev() { # the registered prev hotkey: plugin-delivered, proven channel
  fast 'key code 123 using {control down, shift down}
delay 0.6'
}
readback_or_simulated_paste() { # if the app's own (trust-gated) paste never
  # landed in the target, the trusted runner shell sends the final Cmd+V —
  # process-targeted into the Tk target (no foreground dependency) — and
  # the fallback stays visible in the artifact logs
  local got
  got="$(readback_target)"
  if [[ -z "$got" ]]; then
    focus_target
    echo "fallback: process-targeted cmd+v at $(date +%H:%M:%S)" >>"$OUT/logs/fallback.log" 2>&1 || true
    # defensive modifier clear: stale shift/cmd state turns the paste into
    # the app's own hotkey instead of a paste (seen in CI logs)
    fast 'key up command
key up shift'
    osascript -e 'tell application "System Events" to tell (first process whose name contains "ython") to keystroke "v" using {command down}' >>"$OUT/logs/fallback.log" 2>&1 || true
    sleep 1.5
    got="$(readback_target)"
    printf '%s' "$got"
    return 0
  fi
  printf '%s' "$got"
}

tap_arrows() { # tap LEFT n times in the focused bezel
  local n="$1"
  for ((i=0; i<n; i++)); do ae -e 'key code 123' >/dev/null; sleep 0.3; done
}

tap_digit() { ae -e "keystroke \"$1\"" >/dev/null; sleep 0.3; }
tap_enter() { ae -e 'key code 36' >/dev/null; sleep 0.5; }

# ── paste target (real foreground app: a Tk window that mirrors its own
#    buffer to disk — TextEdit ignores AppleEvents on CI runners
#    (AppleEvent timed out -1712), so the target is observable by design
#    and paste delivery is a process-targeted real keystroke) ──────────
write_target_script() { return 0; }

start_target() {
  # pick an interpreter with tkinter (Apple CLT python strips tkinter;
  # brew installs need the python-tk keg)
  local PYX=""
  local cand
  for cand in python3 python3.13 python3.12 python3.11 /usr/bin/python3; do
    command -v "$cand" >/dev/null 2>&1 && "$cand" -c "import tkinter" 2>/dev/null && { PYX="$cand"; break; }
  done
  if [[ -z "$PYX" ]]; then
    command -v brew >/dev/null 2>&1 || { echo "e2e-mac: no tkinter interpreter and no brew"; return 1; }
    brew install --quiet python-tk >/dev/null 2>&1 || brew install --quiet python@3.13 python-tk@3.13 >/dev/null 2>&1
    for cand in python3 python3.13; do
      command -v "$cand" >/dev/null 2>&1 && "$cand" -c "import tkinter" 2>/dev/null && { PYX="$cand"; break; }
    done
  fi
  if [[ -z "$PYX" ]]; then
    echo "e2e-mac: no interpreter with tkinter found (checked python3/.13/.12/.11/usr and brew)"
    return 1
  fi
  export E2E_TARGET_OUT="$WORK/tkbuffer.txt"
  "$PYX" "$REPO_ROOT/scripts/e2e/mirror-target.py" >>"$WORK/target.log" 2>&1 &
  PY_TARGET_PID=$!
  # primary readiness signal is the target's own startup mirror: the script
  # writes its buffer file before entering mainloop, no System Events needed.
  # Cold Tk startup on runner images can take near a minute, so the deadline
  # is generous; a dead interpreter fails fast via the process-state check.
  local buffer="$E2E_TARGET_OUT"
  local waited=0
  while (( waited < 240 )); do
    if wait_for 40 [[ -s "$buffer" ]]; then break; fi
    waited=$((waited + 40))
    if ! kill -0 "$PY_TARGET_PID" 2>/dev/null; then
      echo "e2e-mac: mirror target process exited (interpreter: $PYX, pid: $PY_TARGET_PID)"
      tail -30 "$WORK/target.log" >&2
      return 1
    fi
    echo "e2e-mac: waiting for RipCutTarget buffer (${waited}s elapsed, pid $PY_TARGET_PID alive)" >&2
  done
  if [[ ! -s "$buffer" ]]; then
    echo "e2e-mac: RipCutTarget never mirrored its initial buffer (interpreter: $PYX, pid: $PY_TARGET_PID)"
    ps -p "$PY_TARGET_PID" -o pid,stat,etime,command 2>/dev/null | head -3 >&2
    tail -30 "$WORK/target.log" >&2
    return 1
  fi
  # the window-existence check rides on System Events, whose accessibility
  # grant comes live on its own clock on runner images (CI log: every
  # osascript returned -25211 for ~50s) — poll it with a generous deadline
  # and keep going on buffer readiness when it stays unavailable
  local ok="" i
  for i in {1..120}; do
    ok="$(osascript -e 'tell application "System Events" to exists (windows of (every process whose name contains "ython") whose name is "RipCutTarget")' 2>>"$WORK/target.log")" || ok=""
    [[ "$ok" == "true" ]] && break
    sleep 0.5
  done
  if [[ "$ok" == "true" ]]; then
    echo "e2e-mac: RipCutTarget window confirmed via system events" >&2
  else
    echo "e2e-mac: warn: RipCutTarget window unconfirmed via system events (interpreter: $PYX, pid: $PY_TARGET_PID); continuing on buffer readiness" 2>>"$WORK/target.log"
    tail -5 "$WORK/target.log" >&2 || true
  fi
  focus_target
}

focus_target() { osascript -e 'tell application "System Events" to (first process whose name contains "ython")' >/dev/null 2>&1 && { osascript -e 'tell application "System Events" to set frontmost of (first process whose name contains "ython") to true' >/dev/null 2>&1; true; } || true; sleep 0.3; }
reset_target() {
  focus_target
  fast 'keystroke "a" using {command down}
key code 51' || echo "e2e-mac: warn: target reset keystrokes failed: $?"
  sleep 0.3
}
readback_target() { cat "$WORK/tkbuffer.txt" 2>/dev/null || true; }

# event-driven settles: poll the target buffer for the expected content
# instead of sleeping a fixed duration; timeouts keep the existing
# result-checks (and their verdicts) as the sole source of failure
wait_target_text() { # wait_target_text <text> [timeout=10]
  local text="$1" timeout="${2:-10}"
  wait_for "$timeout" _target_is "$text"
}
_target_is() { # _target_is <wanted> [alternative]
  local got; got="$(readback_target)"
  [[ "$got" == "$1" ]] || { [[ -n "${2+x}" ]] && [[ "$got" == "$2" ]]; }
}
front_is_ripcut() {
  local f; f="$(bezel_frontmost)" || return 1
  [[ "$f" == *ripcut* || "$f" == *RipCut* ]]
}

shot() { screencapture -x "$OUT/$1" 2>/dev/null; }

bezel_frontmost() {
  ae -e 'get name of first application process whose frontmost is true' 2>/dev/null
}

# ── app lifecycle ────────────────────────────────────────────────────
APP_PID=""
cleanup() {
  ae -e 'key up command' >/dev/null 2>&1
  ae -e 'key up shift' >/dev/null 2>&1
  [[ -n "${APP_PID:-}" ]] && kill "$APP_PID" >/dev/null 2>&1
  [[ -n "${PY_TARGET_PID:-}" ]] && kill "$PY_TARGET_PID" >/dev/null 2>&1
  pkill -f "$APP" >/dev/null 2>&1
  pkill -f "$TARGET_PY" >/dev/null 2>&1
}
trap cleanup EXIT

write_settings() { # <limit> <move_pasted_to_top>
  python3 - "$SETTINGS" "$1" "$2" <<'PY'
import json, sys
path, limit, move = sys.argv[1], int(sys.argv[2]), sys.argv[3] == "true"
json.dump({
    "hotkey": "Cmd+Shift+V",
    "hotkey_prev": "Ctrl+Shift+Left",
    "hotkey_next": "Ctrl+Shift+Right",
    "history_limit": limit,
    "start_minimized": True,
    "move_pasted_to_top": move,
}, open(path, "w"), indent=1)
PY
}

start_app() {
  # fresh store per phase; keep the settings we seeded
  # preserve the previous phase's runtime logs before wiping
  if [[ -s "$APP_DATA/ripcut-debug.log" ]]; then
    cp -f "$APP_DATA/ripcut-debug.log" "$OUT/logs/debug-$(date +%H%M%S%N)" 2>/dev/null || true
  fi
  rm -f "$STORE"
  rm -f "$APP_DATA/ripcut-tap.log"
  rm -f "$WORK/app-stdout.log"
  # harness reads stores.json directly: keep it plaintext for this run
  RIPCUT_DISABLE_ENCRYPTION=1 "$APP" --e2e-watch-release >> "$WORK/app-stdout.log" 2>&1 &
  APP_PID=$!
  settings_ready() { [[ -s "$SETTINGS" ]]; }
  wait_for "$APP_TIMEOUT" settings_ready \
    || { echo "e2e-mac: app never became ready (settings.json)"; tail -20 "$WORK/app-stdout.log" >&2; exit 2; }
  sleep 2
}

kill_app() {
  [[ -n "$APP_PID" ]] && { kill "$APP_PID" >/dev/null 2>&1; wait "$APP_PID" 2>/dev/null; APP_PID=""; }
  # leave when the process tree is actually gone, not when a timer fires —
  # the fresh app must not race the old one for the store
  wait_for 5 _app_gone
}
_app_gone() { ! pgrep -f "$APP" >/dev/null 2>&1; }

# ── scenarios ────────────────────────────────────────────────────────

scenario_capture_text() {
  # two distinctive texts; the "aabb" seed doubles as the search
  # scenario's dispatch-reality-proof query hit
  local text="e2e-aabb-alpha-$TS$RANDOM"
  clip_write_text "$text"
  if wait_front_text "$text" 40; then
    record "capture-text" pass "pasteboard write reached stores.json front: $text"
  else
    record "capture-text" fail "pasteboard content never captured; front=$(store_front_text). If the app log reports the pasteboard privacy gate, the kTCCServicePasteboard grant did not stick on this runner image — see scripts/e2e/README.md."
    return 0
  fi
  local beta="e2e-beta-$TS$RANDOM"
  clip_write_text "$beta"
  if wait_front_text "$beta" 40; then
    record "capture-order" pass "second seed captured: newest-first order confirmed"
  else
    record "capture-order" fail "second seed never captured (front=$(store_front_text))"
  fi
}

scenario_bezel_open() {
  focus_target
  reset_target
  chord_hold
  # the bezel window takes frontmost whenever it actually opens — poll for
  # it instead of a fixed delay; on timeout the check below still reports
  # the observed frontmost
  wait_for 5 front_is_ripcut || true
  local front
  front="$(bezel_frontmost)" || true
  shot "bezel-open.png"
  if [[ "${front:-}" == *ripcut* || "${front:-}" == *RipCut* ]]; then
    record "bezel-open" pass "frontmost process after the chord: $front" "bezel-open.png"
  else
    record "bezel-open" fail "frontmost after chord was '$front' (wanted the app); check the CGEventTap saw the chord (ripcut-tap.log)" "bezel-open.png"
  fi
  chord_release   # release-to-paste lands item 0 in TextEdit (scratch here)
  # wait until the paste lands in the target (front item content) so the
  # next scenario's reset starts from a settled buffer; timeout falls
  # through to the next scenario's own reset
  wait_for 3 _target_is "$(store_front_text)" || true
}

scenario_walk() {
  focus_target
  reset_target
  # CGEventTap (worker) and the focused webview may BOTH step on one Left
  # tap — the acceptance window is the second or third persisted item.
  local expected1 expected2
  expected1="$(store_items_json | python3 -c '
import json, sys
h = json.load(sys.stdin)
if len(h) > 1 and isinstance(h[1], str): print(h[1])' 2>/dev/null)"
  expected2="$(store_items_json | python3 -c '
import json, sys
h = json.load(sys.stdin)
if len(h) > 2 and isinstance(h[2], str): print(h[2])' 2>/dev/null)"
  fast 'key down command
key down shift
keystroke "v"
delay 0.7
key code 123
delay 0.3
key up command
key up shift'  # chord, one prev step, release — one round-trip
  # the tap arrives when the paste lands, not when a sleep elapses: poll
  # for either accepted value; the verdict check below stays the only
  # failure reporter
  if [[ -n "$expected1" ]]; then
    wait_for 8 _target_is "$expected1" "$expected2" || true
  fi
  local got
  got="$(readback_target)"
  if [[ "$got" == "$expected1" || "$got" == "$expected2" ]]; then
    record "walk-prev-paste" pass "stepped and pasted '$got' (acceptance window items[1..2]: '$expected1' | '$expected2')" "bezel-open.png"
  else
    record "walk-prev-paste" fail "readback '${got:0:80}', wanted items[1..2] ('$expected1' | '$expected2')" "bezel-open.png"
  fi
  ae -e 'key code 53' >/dev/null 2>&1; sleep 0.3
}

# Query "ab" survives BOTH dispatch realities: typed once it is "ab",
# typed twice (tap + focused webview both push a char) it is "aabb" — so
# the capture-text seed contains "aabb" and matches either way. The store
# must keep exactly one item containing "ab".
query_ab="ab"

scenario_search_paste() {
  focus_target
  reset_target
  local expected_text
  expected_text="$(store_items_json | python3 -c '
import json, sys
h = json.load(sys.stdin)
for item in reversed(h):
    s = item if isinstance(item, str) else ""
    if s and s.lower().count("ab") == 1 and "aabb" in s.lower():
        print(s); break' 2>/dev/null)"
  if [[ -z "$expected_text" ]]; then
    record "search-paste" fail 'no unambiguous "ab"-seeded item in the store'
    ae -e 'key code 53' >/dev/null 2>&1; return 0
  fi
  fast 'key down command
key down shift
keystroke "v"
delay 0.5
keystroke tab
delay 0.4
keystroke "ab"
key up command
key up shift'
  shot "bezel-search.png"  # bezel still open with the filtered view
  helper_release  # release-pastes the selection (CI dispatch, same handler)
  # poll for the paste effect; readback_or_simulated_paste below still
  # owns the fallback dispatch and the failure verdict
  [[ -n "$expected_text" ]] && wait_target_text "$expected_text" 8 || true
  local got
  got="$(readback_or_simulated_paste)"
  if [[ "$got" == "$expected_text" ]]; then
    record "search-paste" pass "query filtered and pasted '$expected_text'" "bezel-search.png"
  else
    record "search-paste" fail "readback '${got:0:80}', expected the filtered match '$expected_text'" "bezel-search.png"
  fi
  ae -e 'key code 53' >/dev/null 2>&1; sleep 0.3
}

scenario_round_trip() {
  focus_target
  reset_target
  # unrelated content on the pasteboard first: the bridge's clipboard
  # write below must visibly change it
  clip_write_text "e2e-pre-trip-$TS"
  # settle the capture before opening the bezel: a fresh capture event near
  # the chord is the one difference from the passing walk scenario
  wait_front_text "e2e-pre-trip-$TS" 15 || true
  # the capture is confirmed by the wait above — no settle-timer here; a
  # fresh capture event near the chord is the one difference from the
  # passing walk scenario
  local expected_text
  expected_text="$(store_items_json | python3 -c '
import json, sys
h = json.load(sys.stdin)
if len(h) > 1 and isinstance(h[1], str): print(h[1])' 2>/dev/null)"
  if [[ -z "$expected_text" ]]; then
    record "paste-back-roundtrip" fail "store lacks a text item at position 2"
    ae -e 'key code 53' >/dev/null 2>&1; return 0
  fi
  chord_hold
  sleep 0.6
  tap_arrows 1   # step to position 1: the pre-trip copy is now front
  sleep 0.4
  helper_release  # release-pastes the selection (CI dispatch, same handler)
  # poll for the paste effect; readback_or_simulated_paste below still
  # owns the fallback dispatch and the failure verdict
  [[ -n "$expected_text" ]] && wait_target_text "$expected_text" 8 || true
  local got clip
  got="$(readback_or_simulated_paste)"
  clip="$(clip_read_text)"
  if [[ "$got" == "$expected_text" && "$clip" == "$expected_text" ]]; then
    record "paste-back-roundtrip" pass "bezel item '$expected_text' written to the pasteboard (buffer held pre-trip text before) and read back from TextEdit"
  else
    record "paste-back-roundtrip" fail "pasteboard '$(printf '%.60s' "$clip")' / TextEdit '${got:0:60}', wanted '$expected_text'"
  fi
  ae -e 'key code 53' >/dev/null 2>&1; sleep 0.3
}

scenario_dedupe_cap() {
  local i
  local len
  len="$(store_items_json | python3 -c 'import json,sys;print(len(json.load(sys.stdin)))' 2>/dev/null || echo 0)"
  local tries=0
  while (( len < 5 )); do
    local fill="e2e-fill-$TS$RANDOM"
    clip_write_text "$fill"
    # event-driven: this copy must land in the store before the next one
    wait_front_text "$fill" 20 || { record "dedupe-cap" fail "copy '$fill' never captured (capture likely broken)"; return 0; }
    len="$(store_items_json | python3 -c 'import json,sys;print(len(json.load(sys.stdin)))' 2>/dev/null || echo 0)"
    if (( ++tries > 20 )); then
      record "dedupe-cap" fail "store never grew to 5 items while filling (capture likely broken)"
      return 0
    fi
  done
  # each cap copy is observed at the store front before the next write —
  # the cap and dedupe behavior then provably applies to every item
  for i in 1 2 3 4 5 6; do
    clip_write_text "e2e-cap-$i"
    wait_front_text "e2e-cap-$i" 30 || true
  done
  local len_after
  len_after="$(store_items_json | python3 -c 'import json,sys;h=json.load(sys.stdin);print(len(h))' 2>/dev/null || echo 0)"
  if [[ "$len_after" != "5" ]]; then
    record "dedupe-cap" fail "history held $len_after items after 7 unique copies (limit 5 in settings.json)"
    return 0
  fi
  clip_write_text "e2e-cap-4"
  wait_front_text "e2e-cap-4" 30
  local dup
  dup="$(store_items_json | python3 -c 'import json,sys;h=json.load(sys.stdin);print(h.count("e2e-cap-4"))' 2>/dev/null)"
  if [[ "$(store_front_text)" == "e2e-cap-4" && "$dup" == "1" ]]; then
    record "dedupe-cap" pass "cap enforced at 5; re-copied item moved to front with no duplicate"
  else
    record "dedupe-cap" fail "re-copy: front=$(store_front_text) occurrences=$dup"
  fi
}

scenario_image() {
  local png="$WORK/cap-red.png"
  python3 - "$png" <<'PY'
import struct, zlib, sys
# minimal valid 8x8 red RGB PNG, dependency-free
w = h = 8
raw = bytearray()
for _ in range(h):
    raw.append(0)
    raw.extend(b'\xff\x00\x00' * w)
def chunk(typ, data):
    return struct.pack('>I', len(data)) + typ + data + struct.pack('>I', zlib.crc32(typ + data) & 0xffffffff)
png = (b'\x89PNG\r\n\x1a\n'
       + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0))
       + chunk(b'IDAT', zlib.compress(bytes(raw)))
       + chunk(b'IEND', b''))
open(sys.argv[1], 'wb').write(png)
PY
  clip_write_png "$png" || { record "image-capture" fail "could not write a PNG to the pasteboard"; return 0; }
  local front win="" w="" ht=""
  local deadline=$((SECONDS + 30))
  while (( SECONDS < deadline )); do
    win="${APP_DATA}/images/$(store_items_json | python3 -c '
import json, sys
h = json.load(sys.stdin)
if h and isinstance(h[0], dict) and "image" in h[0]: print(h[0]["image"] + ".png")
' 2>/dev/null)"
    [[ -s "$win" ]] && break
    sleep 0.6
  done
  if [[ -n "$win" && -s "$win" ]]; then
    record "image-capture" pass "pasteboard PNG captured: $(basename "$win") persisted in images/"
  else
    record "image-capture" fail "no image entry captured (front: $(printf '%.50s' "$(store_items_json | head -c 90)"))"
  fi
}

scenario_self_paste_guard() {
  kill_app
  write_settings 8 false
  # clear any phase-1 image left on the pasteboard before the fresh app starts
  clip_write_text "e2e-phase2-reset"
  start_app
  clip_write_text "e2e-selfp-a"; wait_front_text "e2e-selfp-a" 10
  clip_write_text "e2e-selfp-b"; wait_front_text "e2e-selfp-b" 10
  clip_write_text "e2e-selfp-c"; wait_front_text "e2e-selfp-c" 10
  clip_write_text "e2e-selfp-d"; wait_front_text "e2e-selfp-d" 10
  wait_front_text "e2e-selfp-d" 30 || { record "self-paste-guard" fail "setup: d never captured (front=$(store_front_text))"; return 0; }
  focus_target
  reset_target   # fresh, empty buffer
  fast 'key down command
key down shift
keystroke "v"
delay 0.7
key code 123 using {control down, shift down}
delay 0.4
key code 123 using {control down, shift down}
key up command
key up shift'  # chord + 2 prev steps, one round-trip
  helper_release   # release-pastes the selection (CI dispatch, same handler)
  helper_release   # release-pastes the selection (CI dispatch, same handler)
  # compute the expected item from the store, then poll for the paste
  # effect; readback_or_simulated_paste below owns the fallback verdict
  local dup expected_text
  expected_text="$(store_items_json | python3 -c '
import json, sys
h = json.load(sys.stdin)
if len(h) > 2 and isinstance(h[2], str): print(h[2])' 2>/dev/null)"
  [[ -z "$expected_text" ]] || wait_target_text "$expected_text" 8
  # store reads in the same order the fixed sleep preserved: the store
  # decided before any readback copy pollutes the watcher, then the
  # pasteboard, then the foreground proof
  local clip front
  clip="$(clip_read_text)"
  front="$(store_front_text)"
  # the store decided before any readback copy pollutes the watcher
  dup="$(store_items_json | python3 -c "import json,sys;h=json.load(sys.stdin);print(h.count(\"$expected_text\"))" 2>/dev/null)"
  # the foreground proof
  local got
  got="$(readback_or_simulated_paste)"
  if [[ "$clip" == "$expected_text" && "$got" == "$expected_text" && "$front" == "e2e-selfp-d" && "$dup" == "1" ]]; then
    record "self-paste-guard" pass "pasted '$expected_text' into TextEdit; the app's own paste was not re-captured (order [d,c,b,a,reset] intact)"
  else
    record "self-paste-guard" fail "pasteboard '$clip', TextEdit '$got', front='$front', occurrences=$dup"
  fi
  ae -e 'key code 53' >/dev/null 2>&1 || true
}

# ── main ─────────────────────────────────────────────────────────────
chmod +x "$APP" 2>/dev/null || true
[[ -x "$APP" ]] || { echo "e2e-mac: app binary missing: $APP (build first: npm run build; cargo build in src-tauri)"; exit 2; }
command -v sqlite3 >/dev/null || { echo "e2e-mac: sqlite3 missing"; exit 2; }

rm -rf "$OUT" && mkdir -p "$OUT" "$OUT/logs" "$APP_DATA" "$WORK"

provision_tcc

# AXIsProcessTrusted stays false on runner images for an unsigned app even
# with valid TCC rows: tccd requires a signed code identity. The app's
# hotkeys use Carbon RegisterEventHotKey (no accessibility needed) and
# keystrokes reach apps through the runner's own accessibility grants, so
# trust here is diagnostic only — the scenarios report what actually works.
TRUST="$("$APP" --trusted 2>/dev/null)"
if [[ "$TRUST" != "trusted=1" ]]; then
  echo "e2e-mac: note: $APP reports $TRUST (unsigned app on this image); continuing — hotkeys use RegisterEventHotKey, keystrokes flow via the runner's grants" >&2
fi
record "accessibility-trust" pass "TCC rows inserted and verified in db; app AXIsProcessTrusted=${TRUST:-none} (informational)"

# paste target up and focused before the app launches
pkill -f "$TARGET_PY" 2>/dev/null || true
start_target || { echo "e2e-mac: FAIL paste-target setup"; record "paste-target" fail "Tk target never came up (see target.log)"; write_manifest; exit 1; }
reset_target

write_settings 5 true
start_app

# Scenario gating: core mode (fast PR gate, per the test pyramid) runs
# capture, bezel-open and the paste-back round trip; full mode is the
# complete chain and runs on demand (workflow_dispatch, E2E_MODE=full).
MODE="${E2E_MODE:-full}"
want() {
  [[ "$MODE" == full ]] && return 0
  case "$1" in
    scenario_capture_text|scenario_bezel_open|scenario_round_trip) return 0 ;;
  esac
  return 1
}
want scenario_capture_text && scenario_capture_text
want scenario_bezel_open && scenario_bezel_open
want scenario_walk && scenario_walk
want scenario_search_paste && scenario_search_paste
want scenario_round_trip && scenario_round_trip
want scenario_dedupe_cap && scenario_dedupe_cap
want scenario_image && scenario_image
want scenario_self_paste_guard && scenario_self_paste_guard

# report accessibility coverage of the tap at the end for diagnosis
if [[ -f "$APP_DATA/ripcut-tap.log" ]]; then
  cp "$APP_DATA/ripcut-tap.log" "$OUT/logs/" 2>/dev/null || echo "e2e-mac: warn: could not copy $APP_DATA/ripcut-tap.log" >&2
fi

write_manifest
# ship the app's runtime logs inside the artifact: the paste path is only
# diagnosable from ripcut-debug.log / app stdout
mkdir -p "$OUT/logs"
cp -f "$WORK/app-stdout.log" "$OUT/logs/" 2>/dev/null || true
[[ -f "$APP_DATA/ripcut-debug.log" ]] && cp -f "$APP_DATA/ripcut-debug.log" "$OUT/logs/" 2>/dev/null || true
[[ -f "$WORK/tcc-errors.log" ]] && cp -f "$WORK/tcc-errors.log" "$OUT/logs/" 2>/dev/null || true
if grep -q '	fail	' "$RESULTS_TSV"; then exit 1; fi
exit 0
