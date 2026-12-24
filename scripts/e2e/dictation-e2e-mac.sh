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
# Paste target: the compiled AppKit mirror target (mirror-target.swift),
# per scripts/e2e/e2e-mac.sh — the platform's frontmost paste address.
# Speech fixture: `say` → afconvert 16 kHz mono LEI16 wav.
# Endpoint: RIPCUT_DICTATION_ENDPOINT (default: the deployed server).
# Output: $OUT/e2e-result.json; nonzero exit when any scenario fails.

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
STORE_KEY="$(openssl rand -base64 32)"
export RIPCUT_STORE_KEY="$STORE_KEY"

# ── the mirror paste target (compiled AppKit window, e2e-mac conventions) ──
TARGET_BIN="$WORK/mirror-target"
TARGET_LOG="$WORK/target.log"
compile_target() {
  if [[ ! -x "$TARGET_BIN" ]]; then
    swiftc -O "$REPO_ROOT/scripts/e2e/mirror-target.swift" -o "$TARGET_BIN" \
      2>>"$TARGET_LOG" || { echo "dictation-e2e: mirror target build failed (see $TARGET_LOG)"; exit 2; }
  fi
}

launch_target() {
  export E2E_TARGET_OUT="$WORK/tkbuffer.txt"
  E2E_TARGET_FRONTMOST="keep" "$TARGET_BIN" >>"$TARGET_LOG" 2>&1 &
  TARGET_PID=$!
}

wait_target() {
  local deadline=$((SECONDS + 60))
  while (( SECONDS < deadline )); do
    [[ -s "$WORK/tkbuffer.txt" ]] && kill -0 "$TARGET_PID" 2>/dev/null && return 0
    sleep 0.3
  done
  echo "dictation-e2e: mirror target never became ready (see $TARGET_LOG)" >&2
  return 1
}

focus_target() {
  local fn=""
  for i in {1..40}; do
    osascript -e 'tell application "System Events" to set frontmost of (first process whose name contains "irror-t") to true' >/dev/null 2>&1 || true
    fn="$(osascript -e 'tell application "System Events" to get name of first application process whose frontmost is true' 2>/dev/null || true)"
    [[ "$fn" == *"irror-t"* ]] && return 0
    sleep 0.5
  done
  echo "dictation-e2e: mirror target never became frontmost (last: $fn)" >&2
  return 1
}

cleanup() {
  [[ -n "${APP_PID:-}" ]] && kill "$APP_PID" 2>/dev/null
  [[ -n "${TARGET_PID:-}" ]] && kill "$TARGET_PID" 2>/dev/null
}

record() {
  local scenario="$1" verdict="$2" detail="$3"
  detail="${detail//$'\r'/ }"; detail="${detail//$'\n'/ }"
  printf '%s\t%s\t%s\n' "$scenario" "$verdict" "$detail" >> "$RESULTS_TSV"
  [[ "$verdict" == pass ]] && echo "dictation-e2e: pass $scenario" || echo "dictation-e2e: FAIL $scenario: $detail"
}

command -v node >/dev/null || { echo "dictation-e2e: node missing (store reads decrypt through store_read.js)"; exit 2; }
[[ -x "$APP" ]] || { echo "dictation-e2e: app binary missing: $APP (build release first)"; exit 2; }

# speech fixture: say → afconvert to a transport-shaped wav (16 kHz mono LEI16)
say -o "$WORK/fixture.aiff" "Hello from RipCut dictation delivery, spoken for the end to end run." || exit 2
afconvert -f WAVE -d LEI16@16000 -c 1 "$WORK/fixture.aiff" "$WORK/fixture.wav" || exit 2

compile_target
launch_target
wait_target || exit 1
focus_target || exit 1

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
# the target starts with 'start'; anything pasted lands after it
pasted = text[5:].strip()
print(pasted[:200])
EOF
)"
    [ -n "$got" ] && { TRANSCRIPT="$got"; break; }
  fi
  sleep 0.3
done
cleanup

# 1. paste landed
if [ -n "$TRANSCRIPT" ]; then
  record "dictation-deliver" pass "pasted into the focused mirror target: '$TRANSCRIPT'"
else
  record "dictation-deliver" fail "nothing arrived in the mirror target within 90 s"
  echo "--- app-stderr ---"; tail -20 "$WORK/app-stderr.log"
  echo "--- target ---"; tail -10 "$TARGET_LOG"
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
echo 'import AppKit; print("\n".join(NSPasteboard.general.types()))' | swift - >"$WORK/pb-types.txt" 2>"$WORK/swift-err.log"
if grep -q "org.nspasteboard.ConcealedType" "$WORK/pb-types.txt"; then
  record "dictation-conceal" pass "pasteboard carries org.nspasteboard.ConcealedType (history managers skip the write)"
else
  record "dictation-conceal" fail "ConcealedType marker absent; pasteboard types: $(tr '\n' ' ' <"$WORK/pb-types.txt" | cut -c1-160)"
fi

# 4. poller suppression: the history store must not hold the take
STORE_JSON="$(node "$SCRIPT_DIR/store_read.js" "$STORE" 2>"$WORK/store-read-err.log")"
if [[ -n "$STORE_JSON" ]]; then
  HITS="$(python3 -c "import sys, json
pasted = sys.argv[1].strip()
store = json.load(sys.stdin)
print(len([h for h in store.get('history', []) if isinstance(h, str) and h.strip() == pasted]))
" "$TRANSCRIPT" <<<"$STORE_JSON")"
  [[ "$HITS" == "0" ]] && record "dictation-suppressed" pass "clipboard history holds 0 copies of the take (concealed + poller-suppressed)" \
    || record "dictation-suppressed" fail "history holds $HITS copies of the take"
else
  record "dictation-suppressed" fail "store read failed: $(tail -2 "$WORK/store-read-err.log" 2>/dev/null | tr '\n' ' ')"
fi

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
