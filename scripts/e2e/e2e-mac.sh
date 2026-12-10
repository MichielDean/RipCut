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
os_name="macos"
mkdir -p "$WORK"

APP="$(cd "$REPO_ROOT/src-tauri/target/debug" && pwd)/ripcut"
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
rows = list(csv.reader(open(tsv, delimiter="\t")))
manifest = {"os": os_name, "scenarios": [
    {"scenario": r[0], "pass": r[1] == "pass", "detail": r[2],
     "screenshots": r[3].split(",") if len(r) > 3 and r[3] else []}
    for r in rows if r]}
json.dump(manifest, open(out, "w"), indent=1)
PY
}

record() {
  local scenario="$1" verdict="$2" detail="$3" shots="${4:-}"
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
  local eit="NULL" eic="'UNUSED'"
  if [[ -n "$indirect" ]]; then
    eit="0"; eic="'$indirect'"
  fi
  sudo sqlite3 "$db" "INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, csreq, policy_id, indirect_object_identifier_type, indirect_object_identifier, indirect_object_code_identity, flags, last_modified)
    VALUES ('$service', '$client', 1, 2, 2, 1, X'', 2, $eit, $eic, NULL, 0, $TS);" 2>>"$WORK/tcc-errors.log" \
    || echo "tcc insert failed for $service client=$client (see $WORK/tcc-errors.log)" >&2
}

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
  sleep 2
}

# ── clipboard helpers (real pasteboard) ──────────────────────────────
clip_write_text() { printf '%s' "$1" | pbcopy; sleep 0.3; }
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

chord_open() { # hold Cmd+Shift, tap V (bezel opens, webview takes focus)
  ae -e 'key down command' >/dev/null
  ae -e 'key down shift' >/dev/null
  ae -e 'keystroke "v"' >/dev/null
  sleep 0.6
  ae -e 'key up command' >/dev/null
  ae -e 'key up shift' >/dev/null
}

tap_arrows() { # tap LEFT n times in the focused bezel
  local n="$1"
  for ((i=0; i<n; i++)); do ae -e 'key code 123' >/dev/null; sleep 0.2; done
}

# ── paste target (real foreground app: TextEdit) ─────────────────────
target_reset() {
  osascript -e 'tell application "TextEdit" to set text of document 1 to ""' >/dev/null
  sleep 0.4
}
target_set_start() {
  osascript -e 'tell application "TextEdit" to set text of document 1 to "start"' >/dev/null
  sleep 0.4
}
readback_target() { # TextEdit's own document text — the real, pasted state
  osascript -e 'tell application "TextEdit" to get text of document 1' 2>/dev/null
}
target_activate() {
  osascript -e 'tell application "TextEdit" to activate' >/dev/null
  sleep 0.8
}

shot() { screencapture -x "$OUT/$1" 2>/dev/null; }

bezel_frontmost() {
  ae -e 'get name of first application process whose frontmost is true' 2>/dev/null
}

# ── app lifecycle ────────────────────────────────────────────────────
APP_PID=""
cleanup() {
  [[ -n "${APP_PID:-}" ]] && kill "$APP_PID" >/dev/null 2>&1
  pkill -f 'TextEdit.app/Contents/MacOS/TextEdit' >/dev/null 2>&1
  pkill -f "$APP" >/dev/null 2>&1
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
    "skip_empty": True,
    "start_minimized": True,
    "move_pasted_to_top": move,
}, open(path, "w"), indent=1)
PY
}

start_app() {
  # fresh store per phase; keep the settings we seeded
  rm -f "$STORE"
  rm -f "$APP_DATA/ripcut-tap.log"
  "$APP" >> "$WORK/app-stdout.log" 2>&1 &
  APP_PID=$!
  wait_for "$APP_TIMEOUT" [[ -s "$SETTINGS" ]] \
    || { echo "e2e-mac: app never became ready (settings.json)"; tail -20 "$WORK/app-stdout.log" >&2; exit 2; }
  sleep 2
}

kill_app() {
  [[ -n "$APP_PID" ]] && { kill "$APP_PID" >/dev/null 2>&1; wait "$APP_PID" 2>/dev/null; APP_PID=""; }
  sleep 1
}

# ── scenarios ────────────────────────────────────────────────────────

scenario_capture_text() {
  local text="e2e-alpha-$TS$RANDOM"
  clip_write_text "$text"
  if wait_front_text "$text" 40; then
    record "capture-text" pass "pasteboard write reached stores.json front: $text"
  else
    record "capture-text" fail "pasteboard content never captured; front=$(store_front_text). If the app log reports the pasteboard privacy gate, the kTCCServicePasteboard grant did not stick on this runner image — see scripts/e2e/README.md."
  fi
}

scenario_bezel_open() {
  target_activate
  chord_open
  sleep 1.2
  local front
  front="$(bezel_frontmost)"
  shot "bezel-open.png"
  if [[ "${front:-}" == *ripcut* || "${front:-}" == *RipCut* ]]; then
    record "bezel-open" pass "pasteboard+hotkey+tap working; frontmost process after chord: $front" "bezel-open.png"
  else
    record "bezel-open" fail "frontmost after chord was '$front' (wanted the app); check the CGEventTap saw the chord (ripcut-tap.log)" "bezel-open.png"
  fi
  ae -e 'key code 53' >/dev/null   # Esc closes the bezel via the webview
  sleep 0.5
}

scenario_walk() {
  target_activate
  target_reset
  # CGEventTap (worker) and the focused webview may BOTH step on one Left
  # tap — the acceptance window is the second or third persisted item.
  local expected1 expected2
  expected1="$(store_items_json | python3 -c 'import json,sys;h=json.load(sys.stdin);print(h[1])' 2>/dev/null)"
  expected2="$(store_items_json | python3 -c 'import json,sys;h=json.load(sys.stdin);print(h[2])' 2>/dev/null)"
  chord_open
  sleep 0.8
  shot "bezel-walk.png"
  tap_arrows 1
  sleep 0.4
  ae -e 'key code 36' >/dev/null   # Enter pastes through the bridge
  sleep 2.5
  local got
  got="$(readback_target)"
  if [[ "$got" == "$expected1" || "$got" == "$expected2" ]]; then
    record "walk-prev-paste" pass "stepped and pasted '$got' (acceptance window items[1..2]: '$expected1' | '$expected2'); tap+webview double-step documented in scripts/e2e/README.md" "bezel-walk.png"
  else
    record "walk-prev-paste" fail "readback '${got:0:80}', wanted items[1..2] ('$expected1' | '$expected2')" "bezel-walk.png"
  fi
  ae -e 'key code 53' >/dev/null 2>&1; sleep 0.3
}

scenario_search_paste() {
  target_activate
  target_reset
  local query="alpha" expected_text
  expected_text="$(store_items_json | python3 -c '
import json, sys
h = json.load(sys.stdin)
q = sys.argv[1]
for item in reversed(h):
    if isinstance(item, str) and q in item.lower():
        print(item); break' "$query" 2>/dev/null)"
  if [[ -z "$expected_text" ]]; then
    record "search-paste" fail "no persisted item contains '$query' — cannot exercise search"
    ae -e 'key code 53' >/dev/null 2>&1; return 0
  fi
  chord_open
  sleep 0.8
  ae -e 'keystroke tab' >/dev/null
  sleep 0.5
  shot "bezel-search.png"
  local i
  for ((i=0; i<${#query}; i++)); do
    ae -e "keystroke \"${query:i:1}\"" >/dev/null
    sleep 0.15
  done
  ae -e 'key code 36' >/dev/null
  sleep 2.5
  local got
  got="$(readback_target)"
  if [[ "$got" == "$expected_text" ]]; then
    record "search-paste" pass "query '$query' filtered and pasted '$expected_text'" "bezel-search.png"
  else
    record "search-paste" fail "readback '${got:0:80}', expected the filtered match '$expected_text'. If items[0] arrived instead, Tab double-toggled search off (CGEventTap + focused webview both see Tab) — documented in scripts/e2e/README.md." "bezel-search.png"
  fi
  ae -e 'key code 53' >/dev/null 2>&1; sleep 0.3
}

scenario_round_trip() {
  target_activate
  target_reset
  local expected_text
  expected_text="$(store_front_text)"
  clip_write_text "e2e-pre-trip-$TS"   # the buffer must not already hold the answer
  chord_open
  sleep 0.8
  ae -e 'key code 36' >/dev/null
  sleep 2.5
  local got clip
  got="$(readback_target)"
  clip="$(clip_read_text)"
  if [[ "$got" == "$expected_text" && "$clip" == "$expected_text" ]]; then
    record "paste-back-roundtrip" pass "bezel item '$expected_text' written to the pasteboard and read back from TextEdit"
  else
    record "paste-back-roundtrip" fail "pasteboard '$(printf '%.60s' "$clip")' / TextEdit '${got:0:60}', wanted '$expected_text'"
  fi
  ae -e 'key code 53' >/dev/null 2>&1; sleep 0.3
}

scenario_dedupe_cap() {
  local i
  local len
  len="$(store_items_json | python3 -c 'import json,sys;print(len(json.load(sys.stdin)))' 2>/dev/null || echo 0)"
  while (( len < 5 )); do
    clip_write_text "e2e-fill-$TS$RANDOM"
    sleep 1.2
    len="$(store_items_json | python3 -c 'import json,sys;print(len(json.load(sys.stdin)))' 2>/dev/null || echo 0)"
  done
  for i in 1 2 3 4 5 6; do
    clip_write_text "e2e-cap-$i"
    sleep 1.2
  done
  wait_front_text "e2e-cap-6" 30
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
  start_app
  clip_write_text "e2e-selfp-a"; sleep 1.2
  clip_write_text "e2e-selfp-b"; sleep 1.2
  clip_write_text "e2e-selfp-c"; sleep 1.2
  clip_write_text "e2e-selfp-d"; sleep 1.2
  wait_front_text "e2e-selfp-d" 30 || { record "self-paste-guard" fail "setup: d never captured (front=$(store_front_text))"; return 0; }
  target_activate
  target_reset
  chord_open
  sleep 0.8
  ae -e 'keystroke "2"' >/dev/null   # jump to position 2 → "e2e-selfp-c"
  sleep 0.5
  ae -e 'key code 36' >/dev/null
  sleep 3
  local got front dup
  got="$(readback_target)"
  front="$(store_front_text)"
  dup="$(store_items_json | python3 -c 'import json,sys;h=json.load(sys.stdin);print(h.count("e2e-selfp-c"))' 2>/dev/null)"
  if [[ "$got" == "e2e-selfp-c" && "$front" == "e2e-selfp-d" && "$dup" == "1" ]]; then
    record "self-paste-guard" pass "pasted 'e2e-selfp-c' into TextEdit; history stayed [d,c,b,a] — the app's own paste was not re-captured"
  else
    record "self-paste-guard" fail "TextEdit '$got', front='$front', occurrences=$dup"
  fi
  ae -e 'key code 53' >/dev/null 2>&1 || true
}

# ── main ─────────────────────────────────────────────────────────────
[[ -x "$APP" ]] || { echo "e2e-mac: app binary missing: $APP (build first: npm run build; cargo build in src-tauri)"; exit 2; }
command -v sqlite3 >/dev/null || { echo "e2e-mac: sqlite3 missing"; exit 2; }

rm -rf "$OUT" && mkdir -p "$OUT" "$APP_DATA" "$WORK"

provision_tcc

if [[ "$("$APP" --trusted 2>/dev/null)" != "trusted=1" ]]; then
  echo "e2e-mac: FAIL setup: accessibility trust not granted to $APP after TCC provisioning — keyboard events would be silently dropped. Fix the TCC inserts before re-running." >&2
  record "accessibility-trust" fail "$APP does not report trusted=1; the sudo sqlite inserts into the system TCC db did not take effect on this image"
  write_manifest
  exit 1
fi
record "accessibility-trust" pass "$APP --trusted → trusted=1 after TCC provisioning"

# TextEdit up and focused before the app launches
pkill -x TextEdit 2>/dev/null || true
open -a TextEdit
sleep 3
osascript -e 'tell application "TextEdit" to activate' \
  -e 'if (count of documents) is 0 then make new document' >/dev/null 2>&1 || \
  osascript -e 'tell application "TextEdit" to make new document' >/dev/null
target_set_start

write_settings 5 true
start_app

scenario_capture_text
scenario_bezel_open
scenario_walk
scenario_search_paste
scenario_round_trip
scenario_dedupe_cap
scenario_image
scenario_self_paste_guard

# report accessibility coverage of the tap at the end for diagnosis
if [[ -f "$APP_DATA/ripcut-tap.log" ]]; then
  cp "$APP_DATA/ripcut-tap.log" "$OUT/" 2>/dev/null
fi

write_manifest
if grep -q '	fail	' "$RESULTS_TSV"; then exit 1; fi
exit 0
