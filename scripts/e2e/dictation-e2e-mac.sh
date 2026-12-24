#!/usr/bin/env bash
# dictation-e2e-mac.sh — dictation-delivery end-to-end on a real macOS
# session (work-mac / GitHub runner). The dev-wav trigger (--dictate-dev,
# #195) runs one take through the real chain on the real deployment:
#   wav → transport upload → last-dictation slot (dictations.json) →
#   dictation paste plan → concealed clipboard write → Cmd+V into the
#   focused mirror target.
#
# Asserted on externally observable state:
#   1. the transcript pasted into the mirror target
#   2. the same text recorded as the last-dictation slot (dictations.json)
#   3. clipboard carries the ConcealedType history-skip marker
#   4. the concealed write was NOT ingested into clipboard history
#      (stores.json history read through the run's RIPCUT_STORE_KEY)
#
# Endpoint: RIPCUT_DICTATION_ENDPOINT (default: the deployed server).
# Speech: `say` → afconvert 16 kHz mono PCM16 wav. Output: $OUT/e2e-result.json.

set -u
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
OUT="${E2E_OUT:-$REPO_ROOT/e2e-out-dictation}"
WORK="$OUT/work"
mkdir -p "$WORK"

export PATH="/opt/homebrew/bin:/usr/local/bin:$PATH"
APP="$(cd "$REPO_ROOT/src-tauri/target/release" && pwd)/ripcut"
APP_DATA="$HOME/Library/Application Support/app.ripcut.desktop"
DICTATIONS="$APP_DATA/dictations.json"
STORE="$APP_DATA/stores.json"
export RIPCUT_DICTATION_ENDPOINT="${RIPCUT_DICTATION_ENDPOINT:-http://192.168.0.138:11435}"
RESULTS_TSV="$WORK/results.tsv"
: > "$RESULTS_TSV"

# the run's store key (the app encrypts stores.json with it; reads decrypt
# through store_read.js with the same value — see scripts/e2e/store_read.js)
STORE_KEY="$(python3 -c 'import base64,os; print(base64.b64encode(os.urandom(32)).decode())')"
export RIPCUT_STORE_KEY="$STORE_KEY"

cleanup() {
  [[ -n "${APP_PID:-}" ]] && kill "$APP_PID" 2>/dev/null
  [[ -n "${TARGET_PID:-}" ]] && kill "$TARGET_PID" 2>/dev/null
  osascript -e 'tell application "System Events" to set frontmost of (first process whose name is "Finder") to true' >/dev/null 2>&1
}
trap cleanup EXIT

record() {
  local scenario="$1" verdict="$2" detail="$3"
  detail="${detail//$'\r'/ }"; detail="${detail//$'\n'/ }"
  printf '%s\t%s\t%s\n' "$scenario" "$verdict" "$detail" >> "$RESULTS_TSV"
  [[ "$verdict" == pass ]] && echo "dictation-e2e: pass $scenario" || echo "dictation-e2e: FAIL $scenario: $detail"
}

[[ -x "$APP" ]] || { echo "dictation-e2e: app binary missing: $APP (build release first)"; exit 2; }
command -v node >/dev/null || { echo "dictation-e2e: node missing (store reads decrypt through store_read.js)"; exit 2; }

# speech fixture: say → afconvert to a transport-shaped wav (16 kHz mono LEI16)
say -o "$WORK/fixture.aiff" "Hello from RipCut dictation delivery, spoken for the end to end run." || exit 2
afconvert -f WAVE -d LEI16@16000 -c 1 "$WORK/fixture.aiff" "$WORK/fixture.wav" || exit 2

# mirror target: a real focusable GUI window that mirrors its buffer to disk
export E2E_TARGET_OUT="$WORK/tkbuffer.txt"
E2E_TARGET_EV="$WORK/tkevents.txt" python3 "$SCRIPT_DIR/mirror-target.py" >"$WORK/target-stdout.log" 2>"$WORK/target-stderr.log" &
TARGET_PID=$!

# the target must hold the frontmost position: the paste address
sleep 1
osascript -e 'tell application "System Events" to set frontmost of (first application process whose name is "python3" or name is "Python" or name is "RipCutTarget") to true' >/dev/null
FN="$(osascript -e 'tell application "System Events" to get name of first application process whose frontmost is true' 2>/dev/null)"
echo "dictation-e2e: frontmost=$FN"

# launch: the dev trigger fires the whole chain after the delay
"$APP" --trusted --dictate-dev "$WORK/fixture.wav" --dictate-delay 5000 \
  >"$WORK/app-stdout.log" 2>"$WORK/app-stderr.log" &
APP_PID=$!

TRANSCRIPT=""
deadline=$((SECONDS + 90))
while (( SECONDS < deadline )); do
  if [[ -s "$WORK/tkbuffer.txt" ]]; then
    got="$(python3 - "$WORK/tkbuffer.txt" <<'EOF'
import sys
text = open(sys.argv[1]).read()
# the mirror target starts with 'start'; anything pasted lands after it
pasted = text[5:].strip()
print(pasted.strip("\n")[:200])
EOF
)"
    [ -n "$got" ] && { TRANSCRIPT="$got"; break; }
  fi
  sleep 0.3
done

# 1. paste landed
if [ -n "$TRANSCRIPT" ]; then
  record "dictation-deliver" pass "pasted into the focused mirror target: '$TRANSCRIPT'"
else
  record "dictation-deliver" fail "nothing arrived in the mirror target within 90 s" 
  echo "--- app-stderr ---"; tail -20 "$WORK/app-stderr.log"
  exit 1
fi

sleep 1
# 2. slot recorded, and the slot text matches what got pasted
python3 - "$DICTATIONS" "$TRANSCRIPT" >"$WORK/slot.json" <<'EOF'
import json, sys
path, pasted = sys.argv[1], sys.argv[2]
result = {"ok": False, "detail": ""}
try:
    with open(path) as fh:
        entries, next_id = json.load(fh)
    head = entries[-1] if entries else None
    if not head:
        result["detail"] = "no entries in the dictation store"
    elif head.get("text", "").strip() != pasted.strip():
        result["detail"] = f"slot text mismatch: {head.get('text','')[:80]!r} != {pasted[:80]!r}"
    elif head.get("id") is None or head.get("created_ms") is None:
        result["detail"] = f"slot shape incomplete: {head}"
    else:
        result["ok"] = True
        result["detail"] = f"slot head text matches the pasted transcript (id={head['id']})"
except FileNotFoundError:
    result["detail"] = "dictations.json missing — the slot never persisted"
except Exception as e:
    result["detail"] = f"dictations.json unreadable: {e}"
print(json.dumps(result))
EOF
slot="$(cat "$WORK/slot.json")"
python3 -c 'import json,sys; sys.exit(0 if json.load(open(sys.argv[1]))["ok"] else 1)' "$WORK/slot.json" \
  && record "dictation-slot" pass "$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["detail"])' "$WORK/slot.json")" \
  || record "dictation-slot" fail "$slot"

# 3. concealed write shape on the pasteboard
PB_TYPES="$(echo 'import AppKit; print("\n".join(NSPasteboard.general.types()))' | swift - 2>"$WORK/swift-err.log")"
if grep -q "org.nspasteboard.ConcealedType" <<<"$PB_TYPES"; then
  record "dictation-conceal" pass "pasteboard carries org.nspasteboard.ConcealedType (history managers skip the write)"
else
  record "dictation-conceal" fail "ConcealedType marker absent; pasteboard types: $(echo "$PB_TYPES" | tr '\n' ' ' | cut -c1-160)"
fi

# 4. poller suppression: the history store must not hold the take
STORE_JSON="$(node "$SCRIPT_DIR/store_read.js" "$STORE" 2>"$WORK/store-read-err.log")"
if [[ -n "$STORE_JSON" ]]; then
  HITS="$(python3 - "$TRANSCRIPT" <<<"$STORE_JSON" <<'EOF'
import json, sys
pasted = sys.argv[1].strip()
try:
    store = json.load(sys.stdin)
    hits = [h for h in store.get("history", []) if isinstance(h, str) and h.strip() == pasted]
    print(len(hits))
except Exception:
    print("?")
EOF
)"
  [[ "$HITS" == "0" ]] && record "dictation-suppressed" pass "clipboard history holds 0 copies of the take (concealed + poller-suppressed)" \
    || record "dictation-suppressed" fail "history holds $HITS copies of the take (readback: $(tail -2 "$WORK/store-read-err.log" 2>/dev/null | tr '\n' ' '))"
else
  record "dictation-suppressed" fail "store read failed: $(tail -2 "$WORK/store-read-err.log" 2>/dev/null | tr '\n' ' ')"
fi

# restart survival: the slot file outlives the process that wrote it
# (unit tests reopen the file; here the app is killed by the exit trap
# before the slot is read in any later run, so the disk read above —
# $DICTATIONS — is the restart form of the assertion)

# result json
python3 - "$RESULTS_TSV" "$OUT/e2e-result.json" <<'EOF'
import csv, json, sys
tsv, out = sys.argv[1], sys.argv[2]
rows = list(csv.reader(open(tsv), delimiter="\t"))
json.dump({"os": "macos-dictation", "scenarios": [
    {"scenario": r[0], "pass": r[1] == "pass", "detail": r[2]} for r in rows if r]},
    open(out, "w"), indent=1)
EOF
python3 -c 'import json,sys; sys.exit(0 if all(s["pass"] for s in json.load(open(sys.argv[1]))["scenarios"]) else 1)' "$OUT/e2e-result.json"
