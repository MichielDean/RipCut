#!/usr/bin/env bash
# Approve (or inspect) the promote approval gate of a release pipeline run,
# then verify the release published and the live update feed reflects it.
# Usage: approve-promote.sh <run-id> [--check-only] [--repository <owner/name>]
# Approving publishes the release; a published release is permanent
# (updater tags are immutable), so run with --check-only first when unsure.
set -euo pipefail

REPO=MichielDean/RipCut
DRY=false
[[ -n "${1:-}" ]] || { echo "usage: $0 <run-id> [--check-only] [--repository <owner/name>]"; exit 2; }

for arg in "$@"; do
  case "$arg" in
    --check-only) DRY=true;;
    --repository) next=1;;
    *)
      if [[ "${next:-}" == "1" ]]; then REPO="$arg"; next=; else RUN_ID="$arg"; fi;;
  esac
done
[[ -n "${RUN_ID:-}" ]] || { echo "error: no run id given"; exit 2; }

run_state() {
  gh run view "$RUN_ID" -R "$REPO" --json status,conclusion \
    --jq '.status + (if .conclusion then " " + .conclusion else "" end)'
}
promote_jobs() {
  gh run view "$RUN_ID" -R "$REPO" --json jobs \
    --jq '[.jobs[] | select(.name | test("promote")) | (.name + " " + .status + " " + (.conclusion // "-"))] | join("\n")'
}

state="$(run_state)"
case "$state" in
  "completed failure"|"completed cancelled"|"completed timed_out")
    echo "run is already $state; there is nothing to approve"; exit 1;;
esac

env_ids="$(gh api "repos/$REPO/actions/runs/$RUN_ID/pending_deployments" --jq '[.[].environment.id]' 2>/dev/null)"
if [[ "$env_ids" == "[]" ]]; then
  echo "no gate is pending (run: $state)"
  echo "promote jobs:"
  promote_jobs
  echo "release:"; gh release view -R "$REPO" --json tagName,isDraft --jq '"  " + .tagName + (if .isDraft then " (draft)" else " (published)" end)'
  exit 0
fi

echo "gate pending, environments: $env_ids (run: $state)"
if $DRY; then
  echo "check-only: leaving the gate pending"
  exit 0
fi

# the body keys go top-level: gh drops a "payload" wrapper with a 422; the
# response is an array of deployment reviews, so no jq filter on it
printf '{"state":"approved","environment_ids":%s,"comment":"approved per user instruction"}' "$env_ids" |
  gh api "repos/$REPO/actions/runs/$RUN_ID/pending_deployments" -X POST --input - >/dev/null
sleep 5
[[ "$(gh api "repos/$REPO/actions/runs/$RUN_ID/pending_deployments" --jq 'length' 2>/dev/null)" == "0" ]] ||
  { echo "approval did not take; gate still pending"; exit 1; }
echo "approved; promote job:"
sleep 10
promote_jobs

# publishing runs after the assets attach; verify the real surface
echo "waiting for the release to publish"
for _ in $(seq 1 60); do
  tag="$(gh release view -R "$REPO" --json tagName,isDraft --jq 'select(.isDraft | not) | .tagName' 2>/dev/null || true)"
  if [[ -n "$tag" ]]; then
    echo "PUBLISHED: $tag"
    gh release view "$tag" -R "$REPO" --json assets --jq '"assets: " + (.assets | map(.name) | join(", "))'
    curl -sL "https://github.com/$REPO/releases/latest/download/latest.json" -o /tmp/latest-feed-check.json
    python3 - <<PYEOF
import json
d = json.load(open('/tmp/latest-feed-check.json'))
print('feed version:', d['version'])
print('platforms:', sorted(d['platforms']))
PYEOF
    exit 0
  fi
  case "$(run_state)" in
    "completed failure"|"completed cancelled") echo "run failed before publishing; read the promote job log"; promote_jobs; exit 1;;
  esac
  sleep 30
done
echo "release is still not published after 30 minutes; check the promote job"; promote_jobs
exit 1
