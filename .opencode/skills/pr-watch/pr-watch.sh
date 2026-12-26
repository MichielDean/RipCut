#!/usr/bin/env bash
# pr-watch.sh — wait for a GitHub PR to merge, driving past the three
# ways a bare "poll until merged" loop stalls (see SKILL.md).
#
# Usage: pr-watch.sh <pr-number> [max-minutes] [flake-reruns]
# Exit codes: 0 merged, 1 hard CI failure, 2 flake rerun budget
# exhausted, 3 unresolvable merge block, 4 time budget exhausted,
# 5 PR closed/rejected.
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
    echo "$line" >> /tmp/pr-watch-${PR}.log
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

fix_conflict() {
  local br; br="$(branch)"
  case "$(echo "$S" | cut -d'|' -f3)" in
    BEHIND) return 0 ;; # branch updates are the bot's job; merge proceeds
  esac
  say "branch DIRTY: merging origin/main into $br and pushing"
  git fetch origin "$br" 2>/dev/null || return 1
  git checkout -B "$br" "origin/$br" 2>/dev/null || return 1
  if ! git merge origin/main --no-edit >/dev/null 2>&1; then
    git merge --abort 2>/dev/null
    say "merge conflicts: human decision needed"
    return 1
  fi
  git push origin "$br" >/dev/null 2>&1 && say "main merged in; CI retriggered"
}

RETRIES_DONE=0
AM_REARM=0
BLOCKED_HITS=0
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
    DIRTY) fix_conflict ;;
  esac

  RUN="$(latest_run)"
  RUN_ID="${RUN%% /*}"; RUN_STATUS="$(echo "$RUN" | cut -d'/' -f2 | tr -d ' ')"
  RUN_CONCL="$(echo "$RUN" | cut -d'/' -f3 | tr -d ' ')"
  if [ "$RUN_STATUS" = "completed" ]; then
    case "$RUN_CONCL" in
      success)
        [ "$RUN_ID" = "$LAST_GREEN" ] || say "branch run $RUN_ID passed"
        LAST_GREEN="$RUN_ID"
        MS="$(echo "$S" | cut -d'|' -f3)"
        # GitHub clears auto-merge whenever the head moves, and the branch
        # bot's update step can skip its run — an armed-but-BEHIND PR sits
        # unmerged forever unless the watch re-arms and unblocks it. All
        # attempts are bounded; a stubborn BLOCKED is a human decision.
        case "$MS" in
          BEHIND|BLOCKED)
            if [ "$(gh_pr pr view "$PR" --json autoMergeRequest -q 'if .autoMergeRequest then "yes" else "no" end' 2>/dev/null)" != "yes" ]; then
              gh_pr pr merge "$PR" --squash --auto >/dev/null 2>&1 \
                && say "auto-merge re-armed (mergeState=$MS)"
            fi
            if [ "$MS" = "BLOCKED" ] && [ "$(gh_pr pr view "$PR" --json autoMergeRequest -q 'if .autoMergeRequest then "yes" else "no" end' 2>/dev/null)" != "yes" ]; then
              BLOCKED_HITS=$((BLOCKED_HITS + 1))
              if [ "$BLOCKED_HITS" -ge 3 ]; then
                say "all checks green but merge stays BLOCKED and auto-merge cannot arm (approvals/branch rules): human decision"
                exit 3
              fi
            fi
            if [ "$MS" = "BEHIND" ] && [ "$AM_REARM" -lt 2 ]; then
              AM_REARM=$((AM_REARM + 1))
              gh_pr pr update-branch >/dev/null 2>&1 \
                && say "branch updated (BEHIND with bot idle); watching new head"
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
