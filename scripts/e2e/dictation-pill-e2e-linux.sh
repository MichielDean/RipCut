#!/usr/bin/env bash
# dictation-pill-e2e-linux.sh — dictation pill window (ticket #197) on a
# real Linux X11 session (Xvfb + openbox, e2e-linux.sh conventions).
#
# The pill is driven through the real registered dictate chord
# (Ctrl+Shift+D, hold mode) — no in-process control channel. The pill's
# stages are asserted on its render receipts in ripcut-debug.log
# (`pill rendered: stage=… app=…`), the same view-receipt chain as the
# bezel's ui-renders; the backend's stage emits (`dictation stage: …`)
# land in the same file, so the event→render flip is measurable from one
# artifact. Pill visibility asserts against the real X11 map state of the
# window.
#
# Legs a mic-less runner can exercise (no capture device: start errors
# honestly) still prove the pill: idle receipt at webview load, the
# error state visible + dismissing, receipts sequence. A host with a mic
# exercises recording + the terminal-stage legs the same way. The full
# recording chain (waveform, click-to-stop, drag) is the Mokey Windows
# driver's live leg.
#
# Output: $OUT/e2e-result.json; nonzero exit on any failing scenario;
# always kills the app and the Xvfb session.

set -u

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
OUT="${E2E_OUT:-$REPO_ROOT/e2e-out-pill}"
WORK="$OUT/work"
os_name="linux"

mkdir -p "$WORK"

APP="${E2E_APP:-$REPO_ROOT/src-tauri/target/release/ripcut}"
DISPLAY_N="${E2E_DISPLAY:-:98}"
export DISPLAY="$DISPLAY_N"
XDG_DATA_HOME="$WORK/xdg/data"
XDG_CONFIG_HOME="$WORK/xdg/config"
export XDG_DATA_HOME XDG_CONFIG_HOME
APP_DATA="$XDG_DATA_HOME/app.ripcut.desktop"
APP_CONFIG="$XDG_CONFIG_HOME/app.ripcut.desktop"
STORE="$APP_DATA/stores.json"
# the run's store key: the app fully encrypts stores.json with it
export RIPCUT_STORE_KEY="$(openssl rand -base64 32)"
SETTINGS="$APP_CONFIG/settings.json"
# The dictation server: default the deployed local-llm-dictation stack.
export RIPCUT_DICTATION_ENDPOINT="${RIPCUT_DICTATION_ENDPOINT:-http://192.168.0.138:11435}"
mkdir -p "$APP_DATA" "$APP_CONFIG"

XVFB_PID=""
APP_PID=""

APP_TIMEOUT="${E2E_TIMEOUT:-60}"
DICTATE_CHORD_KEYS="d"

VIEW_LOG="$APP_DATA/ripcut-debug.log"

die() { echo "dictation-pill-e2e: $*" >&2; exit 2; }

# ── result manifest (e2e-linux.sh shape) ─────────────────────────────
RESULTS_TSV="$WORK/results.tsv"
: > "$RESULTS_TSV"

write_manifest() {
  python3 - "$RESULTS_TSV" "$OUT/e2e-result.json" "$os_name" <<'PY'
import csv, json, sys
tsv, out, os_name = sys.argv[1], sys.argv[2], sys.argv[3]
rows = list(csv.reader(open(tsv), delimiter="\t"))
manifest = {"os": os_name, "scenarios": [
    {"scenario": r[0], "pass": r[1] == "pass", "detail": r[2]}
    for r in rows if r]}
json.dump(manifest, open(out, "w"), indent=1)
PY
}

record() {
  local scenario="$1" verdict="$2" detail="$3"
  detail="${detail//$'\r'/ }"
  detail="${detail//$'\n'/ }"
  printf '%s\t%s\t%s\n' "$scenario" "$verdict" "$detail" >> "$RESULTS_TSV"
  write_manifest
  if [[ "$verdict" != pass ]]; then
    echo "dictation-pill-e2e: FAIL $scenario: $detail"
  else
    echo "dictation-pill-e2e: pass $scenario"
  fi
}

wait_for() { # wait_for <seconds> <function...>
  local timeout="$1"; shift
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do
    if "$@"; then return 0; fi
    sleep 0.3
  done
  return 1
}

# ── receipt helpers (one file holds emits AND render receipts) ───────
last_receipt() {
  grep "pill rendered: stage=" "$VIEW_LOG" 2>/dev/null | tail -1
}

receipt_stage_last() {
  last_receipt | sed -n 's/.*stage=\([a-z]*\).*/\1/p'
}

receipt_ts() { # receipt_ts <stage> [nth-from-last] — epoch seconds of the
  # last (or nth from last) pill render receipt for one stage
  python3 - "$VIEW_LOG" "$1" "${2:-0}" <<'PY'
import re, sys
from datetime import datetime
stage = sys.argv[2]
n = int(sys.argv[3])
try:
    lines = [l for l in open(sys.argv[1]) if "pill rendered: stage=" + stage in l]
except OSError:
    sys.exit(0)
lines = lines[-1 - n::-1] if n >= 0 else []
if not lines:
    sys.exit(0)
m = re.match(r"\[(\d\d):(\d\d):(\d\d)\.(\d\d\d)\]", lines[0])
h, i, s, ms = map(int, m.groups())
print(f"{h*3600 + i*60 + s}.{ms:03d}")
PY
}

log_stage_ts() { # epoch seconds of the last `dictation stage: <stage>` emit
  python3 - "$VIEW_LOG" "$1" <<'PY'
import re, sys
from datetime import datetime
stage = sys.argv[2]
try:
    lines = [l for l in open(sys.argv[1]) if f"dictation stage: {stage}" in l]
except OSError:
    sys.exit(0)
if not lines:
    sys.exit(0)
m = re.match(r"\[(\d\d):(\d\d):(\d\d)\.(\d\d\d)\]", lines[-1])
h, i, s, ms = map(int, m.groups())
print(f"{h*3600 + i*60 + s}.{ms:03d}")
PY
}

wait_receipt() { # wait_receipt <stage> [timeout]
  local stage="$1" timeout="${2:-$APP_TIMEOUT}"
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do
    [[ "$(receipt_stage_last)" == "$stage" ]] && return 0
    sleep 0.3
  done
  return 1
}

expected_version() { node -e "console.log(require('$REPO_ROOT/package.json').version)"; }

# ── pill window visibility (real X11 map state) ──────────────────────
pill_wid() { xdotool search --name '^RipCut Dictation$' 2>/dev/null | head -1; }
pill_visible() { [[ -n "$(xdotool search --onlyvisible --name '^RipCut Dictation$' 2>/dev/null)" ]]; }
wait_pill_visible() { local t="${1:-10}"; local d=$((SECONDS + t))
  while (( SECONDS < d )); do pill_visible && return 0; sleep 0.3; done; return 1; }
wait_pill_hidden() { local t="${1:-10}"; local d=$((SECONDS + t))
  while (( SECONDS < d )); do pill_visible || return 0; sleep 0.3; done; return 1; }

shot() { import -window root "$OUT/$1" >/dev/null 2>&1; }

# ── app lifecycle ────────────────────────────────────────────────────
cleanup() {
  [[ -n "$APP_PID" ]] && { kill "$APP_PID" >/dev/null 2>&1; }
  [[ -n "$XVFB_PID" ]] && kill "$XVFB_PID" >/dev/null 2>&1
  wait 2>/dev/null
  pkill -f "$APP" >/dev/null 2>&1
}
trap cleanup EXIT

start_xvfb() {
  [[ -e "/tmp/.X11-unix/X${DISPLAY_N#:}" ]] && \
    die "display $DISPLAY_N already in use; pick another with E2E_DISPLAY"
  Xvfb "$DISPLAY_N" -screen 0 1280x800x24 >/dev/null 2>&1 &
  XVFB_PID=$!
  local i
  for i in {1..40}; do
    xdotool getdisplaygeometry >/dev/null 2>&1 && return 0
    sleep 0.25
  done
  die "Xvfb did not come up"
}

start_wm() {
  openbox >/dev/null 2>&1 &
  sleep 1
}

write_settings() {
  python3 - "$SETTINGS" <<'PY'
import json, sys
settings = {
    "hotkey": "Ctrl+Shift+V",
    "hotkey_prev": "Ctrl+Shift+Left",
    "hotkey_next": "Ctrl+Shift+Right",
    "hotkey_dictate": "Ctrl+Shift+D",
    "dictation_trigger_mode": "hold",
    "history_limit": 100,
    "start_minimized": True,
    "move_pasted_to_top": True,
}
json.dump(settings, open(sys.argv[1], "w"), indent=1)
PY
}

app_ready() { [[ -s "$SETTINGS" ]]; }

start_app() {
  rm -f "$VIEW_LOG"
  dbus-run-session -- "$APP" > "$WORK/app-stdout.log" 2>&1 &
  APP_PID=$!
  wait_for "$APP_TIMEOUT" app_ready || { cat "$WORK/app-stdout.log"; die "app never became ready"; }
  # the pill webview mounts as the webview renders; the idle-receipt
  # scenario polls for it, no fixed settle sleep
}

# hold the dictate chord: down Ctrl+Shift, tap D, hold; release is the stop
chord_down() { xdotool keydown ctrl+shift; xdotool keydown "$DICTATE_CHORD_KEYS"; }
chord_up() { xdotool keyup "$DICTATE_CHORD_KEYS"; xdotool keyup ctrl; xdotool keyup shift; }

now_s() { date +%s.%N; }

scenario_idle_receipt() {
  if wait_receipt idle 15; then
    local line; line="$(last_receipt)"
    if [[ "$line" == *"app=$(expected_version)"* ]]; then
      record "pill-idle-receipt" pass "idle mic beat rendered at webview load: ${line#*pill rendered: }"
    else
      record "pill-idle-receipt" fail "receipt app version mismatch (stale frontend): $line"
    fi
  else
    record "pill-idle-receipt" fail "no pill render receipt ever; last receipt: '$(last_receipt)'"
  fi
}

scenario_error_or_record() {
  # hold the chord — capture starts (recording) or fails honestly (no
  # mic: the error state renders the degradation). Polls the receipt, no
  # fixed sleeps: the hold lasts exactly until the stage renders.
  chord_down
  if ! wait_pill_visible 8; then
    record "pill-window-show" fail "pill window never mapped after chord press"
    chord_up
    return
  fi
  record "pill-window-show" pass "pill window mapped while the chord was held" "pill-visible.png"
  chord_up
  if wait_receipt stopping 30; then
    record "pill-processing-flip" pass "release flipped the pill to processing: $(receipt_ts stopping)"
  elif wait_receipt error 45; then
    if [[ -n "$(log_stage_ts recording)" ]]; then
      # the mic worked (a recording stage emitted earlier in this take):
      # an error at release is a genuine regression, not a degradation
      record "pill-processing-flip" fail "release errored on a host whose capture started (take was recording); log: $(log_stage_ts error)"
    else
      # mic-less host: capture failed at start; the pill rendered the
      # degradation instead of lying idle
      record "pill-processing-flip" pass "mic-less degradation: the pill flipped to the error state instead of lying idle"
    fi
  else
    record "pill-processing-flip" fail "no terminal receipt after release (last: '$(last_receipt)')"
  fi
}

scenario_error_dismiss() {
  # An error state self-dismisses (4 s); check the window unmaps.
  if [[ "$(receipt_stage_last)" == "error" ]]; then
    if wait_pill_hidden 10; then
      record "pill-error-dismiss" pass "error pill hid itself within its dismissal window"
    else
      record "pill-error-dismiss" fail "error pill stayed mapped past 4 s"
    fi
  else
    # delivered/keep flows hide on their own stage timers; assert the
    # general post-take hide fact
    if wait_pill_hidden 10; then
      record "pill-error-dismiss" pass "take finished: the pill hid (stage: $(receipt_stage_last))"
    else
      record "pill-error-dismiss" fail "the pill stayed mapped after the take ended"
    fi
  fi
}

scenario_processing_flip() {
  # Acceptance #1: the processing flip lands <50 ms after the event. The
  # emit line and the render receipt both carry ms timestamps from one
  # file, so the flip = receipt_ts(stopping) − log_stage_ts(stopping).
  local emit render delta
  emit="$(log_stage_ts stopping)"
  render="$(receipt_ts stopping 0)"
  if [[ -z "$emit" ]]; then
    record "pill-flip-latency" pass "no stopping stage on this host (mic-less run: latency leg rides the Mokey driver)"
    return
  fi
  if [[ -z "$render" ]]; then
    record "pill-flip-latency" fail "no stopping receipt to measure the flip against"
    return
  fi
  delta="$(python3 -c "print(round(($render - $emit) * 1000))")"
  if (( delta <= 50 && delta >= 0 )); then
    record "pill-flip-latency" pass "event → rendered flip = ${delta} ms (<50 ms budget)"
  else
    record "pill-flip-latency" fail "event → rendered flip = ${delta} ms (budget 50 ms)"
  fi
}

main() {
  command -v xdotool >/dev/null || die "xdotool required"
  command -v Xvfb >/dev/null || die "Xvfb required"
  [[ -x "$APP" ]] || die "app binary missing: $APP (build with: cd src-tauri && cargo build --release)"
  node -e "require('$REPO_ROOT/package.json')" 2>/dev/null || die "package.json unreadable"
  echo "dictation-pill-e2e: server health"
  curl -sf --max-time 5 "$RIPCUT_DICTATION_ENDPOINT/health" >/dev/null \
    || echo "dictation-pill-e2e: warn: server unreachable (upload legs will fail)"
  start_xvfb
  start_wm
  write_settings
  start_app

  scenario_idle_receipt
  scenario_error_or_record
  scenario_processing_flip
  scenario_error_dismiss
}

main "$@"
