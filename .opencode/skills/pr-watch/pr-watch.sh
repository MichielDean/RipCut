#!/usr/bin/env bash
# pr-watch.sh — wait for a GitHub PR to merge, driving past the three
# ways a bare "poll until merged" loop stalls (see SKILL.md).
#
# Usage: pr-watch.sh <pr-number> [max-minutes] [flake-reruns]
# Exit codes: 0 merged, 1 hard CI failure, 2 flake rerun budget
# exhausted, 3 unresolvable merge block, 4 time budget exhausted,
# 5 PR closed/rejected, 6 green checks on a stale branch.
set -u

PR="${1:?usage: pr-watch.sh <pr-number> [max-minutes] [flake-reruns]}"
MAX_MIN="${2:-30}"
RERUNS="${3:-2}"
REPO_URL="$(git -C "$(pwd)" remote get-url origin 2>/dev/null || true)"
REPO="${REPO_URL:-https://github.com/MichielDean/RipCut}"
REPO="${REPO#https://github.com/}"; REPO="${REPO%.git}"
DEADLINE=$(( $(date +%s) + MAX_MIN * 60 ))

gh_pr() { gh "$@" --repo "$REPO"; }
function say() {
  # Verdicts land live in two places: the stderr (which escapes any
  # `| tail` pipe the caller wrapped around this script, so a caller
  # buffering stdout reads them immediately) and the sidecar log
  # (PR_WATCH_LOG, default /tmp/pr-watch-<pr>.log), which a background
  # caller polls mid-run instead of waiting for the shell to exit.
  local line="-- pr-watch: $*"
  echo "$line" >&2
  if [ -n "${PR_WATCH_LOG:-}" ]; then
    echo "$line" >> "$PR_WATCH_LOG"
  else
    echo "$line" >> "/tmp/pr-watch-${PR}.log"
  fi
  echo "$line"
}

state() {
  gh_pr pr view "$PR" --json state,mergedAt,mergeStateStatus \
    -q '.state + "|" + (.mergedAt // "") + "|" + .mergeStateStatus' 2>/dev/null \
    || echo "|?|?"
}

branch() { gh_pr pr view "$PR" --json headRefName -q .headRefName 2>/dev/null; }

# The run carrying the PR's CURRENT head: an older sha's completed run is
# stale watch-state, never a verdict (the CI registration of a fresh push
# lags the push, and a watcher that judged a stale run raced exactly that
# gap). No matching run yet = "none", and the poll re-checks.
latest_run() {
  local br head
  br="$(branch)"; [ -n "$br" ] || { echo "none / none / none"; return; }
  head="$(gh_pr pr view "$PR" --json headRefOid --jq .headRefOid 2>/dev/null | cut -c1-40)"
  [ -n "$head" ] || { echo "none / none / none"; return; }
  gh run list --repo "$REPO" --branch "$br" --limit 15 \
    --json databaseId,status,conclusion,headSha \
    -q ".[] | select(.headSha == \"$head\") | (.databaseId|tostring) + \" / \" + .status + \" / \" + (.conclusion // \"-\") + \" / \" + .headSha" \
    2>/dev/null | head -1 || echo "none / none / none"
}

# A failure is flake-shaped when its failing job's log ends in the
# artifact-upload / runner post-cleanup class: the legs themselves
# passed (the log tail is cleanup chatter, not leg failures). Those get
# reruns; anything else is a hard failure.
is_flake() {
  local jid="$1"
  gh run view --repo "$REPO" --job "$jid" --log-failed 2>/dev/null |
    grep -qiE "upload-artifact|Post job cleanup|no artifact matches"
}

rerun_failed() {
  say "rerunning failed jobs of run $1 (flake-shaped)"
  gh run rerun --repo "$REPO" "$1" --failed 2>/dev/null
}

# fix_conflict: 0 = fixed and pushed, 1 = unresolvable (exit 3),
# 2 = transient (retry on the next poll, bounded by DIRTY_RETRIES).
# Failure stderr is captured into the verdict so exit 3 is diagnosable.
fix_conflict() {
  local br err; br="$(branch)"
  if [ -z "$br" ]; then say "transient: cannot read PR branch; retrying next poll"; return 2; fi
  say "branch DIRTY: merging origin/main into $br and pushing"
  err="$(git fetch origin "$br" 2>&1)" || { say "transient: fetch of $br failed ($err); retrying next poll"; return 2; }
  err="$(git checkout -B "$br" "origin/$br" 2>&1)" || { say "transient: checkout of $br from origin failed ($err); retrying next poll"; return 2; }
  if ! err="$(git merge origin/main --no-edit 2>&1)"; then
    git merge --abort 2>/dev/null
    say "merge conflicts with origin/main: human decision needed ($err)"
    return 1
  fi
  err="$(git push origin "$br" 2>&1)" || { say "push of merged $br refused (unresolvable merge block): $err"; return 1; }
  say "main merged in; CI retriggered"
}

DIRTY_RETRIES=0
RETRIES_DONE=0
LAST_GREEN=""
S=""
while :; do
  [ "$(date +%s)" -ge "$DEADLINE" ] && { say "time budget exhausted ($MAX_MIN min); latest: ${RUN:-unpolled}"; exit 4; }

  S="$(state)"; STATE="${S%%|*}"; MERGED_TIME="$(echo "$S" | cut -d'|' -f2)"
  if [ "$STATE" = "MERGED" ]; then
    say "PR #$PR merged at $MERGED_TIME"
    exit 0
  fi
  [ "$STATE" = "CLOSED" ] && { say "PR #$PR closed without merging"; exit 5; }

  case "$(echo "$S" | cut -d'|' -f3)" in
    DIRTY)
      fix_conflict; RC=$?
      if [ "$RC" -eq 1 ]; then exit 3; fi
      if [ "$RC" -eq 2 ] && [ $((DIRTY_RETRIES++)) -ge 5 ]; then
        say "DIRTY fix kept failing transiently; giving up (unresolvable merge block)"
        exit 3
      fi ;;
  esac

  RUN="$(latest_run)"
  RUN_ID="${RUN%% /*}"; RUN_STATUS="$(echo "$RUN" | cut -d'/' -f2 | tr -d ' ')"
  RUN_CONCL="$(echo "$RUN" | cut -d'/' -f3 | tr -d ' ')"
  if [ "$RUN_STATUS" = "completed" ]; then
    case "$RUN_CONCL" in
      success)
        [ "$RUN_ID" = "$LAST_GREEN" ] || say "branch run $RUN_ID passed"
        LAST_GREEN="$RUN_ID"
        # The watch surfaces verdicts; reconciliation is the agent's.
        # A green run on a BEHIND branch cannot merge until the branch is
        # updated and auto-merge re-armed (GitHub clears it whenever the
        # head moves), so hand that back instead of sleeping it out.
        case "$(echo "$S" | cut -d'|' -f3)" in
          BEHIND)
            say "checks green but branch HEAD ($(echo "$RUN" | cut -d'/' -f4)) is stale: update branch, re-arm auto-merge, then re-run the watch"
            exit 6 ;;
          BLOCKED)
            if [ "$(gh_pr pr view "$PR" --json autoMergeRequest -q 'if .autoMergeRequest then "yes" else "no" end' 2>/dev/null)" != "yes" ]; then
              say "checks green but merge BLOCKED with auto-merge disarmed: approvals or branch rules need a human"
              exit 3
            fi ;;
        esac ;;
      failure)
        FAILED_JOBS="$(gh run view --repo "$REPO" "$RUN_ID" --json jobs \
          -q '.jobs[] | select(.conclusion=="failure") | [.databaseId, .name] | @tsv' 2>/dev/null | head -3)"
        FLAKY=""
        for jid in $(echo "$FAILED_JOBS" | cut -f1); do
          is_flake "$jid" && FLAKY=yes && break
        done
        # the run already carries the PR's current head (latest_run
        # resolves it), so a rerun here cannot poison a newer run
        if [ -n "$FLAKY" ] && [ "$RETRIES_DONE" -lt "$RERUNS" ]; then
          RETRIES_DONE=$((RETRIES_DONE + 1))
          rerun_failed "$RUN_ID"
          sleep 60
          continue
        fi
        say "hard failure in run $RUN_ID (jobs: $(echo "$FAILED_JOBS" | cut -f2 | tr '\n' ' '); flake-reruns used: $RETRIES_DONE)"
        exit 1
        ;;
      cancelled) say "run cancelled (branch churn): re-arming on the newest branch run" ;;
    esac
  fi
  sleep 60
done
