---
name: pr-watch
description: Wait for a PR to merge, driving past cancelled runs (branch-update churn), behind/dirty branches, and flake-shaped CI failures. Invoke whenever a PR is open with auto-merge armed and "monitor until merged" is wanted — do not hand-roll a sleep-loop.
---

# PR watch

## Rule

Waiting on a PR is a bounded script, never a hand-rolled sleep loop: cancelled
runs are normal churn (the branch bot re-pushes the PR branch every time main
moves and GitHub cancels the in-flight run), a `DIRTY` branch needs one merge
of `origin/main`, and artifact-upload failures on self-hosted runners are
rerun — bounded — instead of read as a code failure. A bare loop that breaks
on the first cancelled run leaves "monitoring" false failures standing; one
without a time budget waits forever.

## Steps

1. `bash .opencode/skills/pr-watch/pr-watch.sh <pr-number> [max-minutes] [flake-reruns]`
   from any checkout of the repo (defaults: 30 min, 2 flake reruns). Run it in
   the background; it exits with one status line.

   Arm it with the **PR number only**, never a run id: the watcher resolves
   the branch's newest run itself, so it follows head changes and rerun
   churn without re-arming; a caller-supplied run id goes stale the moment
   the head changes. Re-arm (same command) after every push to the branch.
   While it runs, read verdicts live from the stderr (they escape a `| tail`
   pipe, which buffers stdout until the script exits) or by polling the
   sidecar log (`PR_WATCH_LOG`, default `/tmp/pr-watch-<pr>.log`) — a
   buffered `| tail` waiting for the exit is how a failed run sits unseen
   for its whole timeout.

2. Read the exit code:
   - `0` merged — proceed with landing the plane (sync primary checkout,
     remove the worktree, verify the merge commit).
   - `1` hard CI failure — the failing job log belongs in the report; the
     script already ruled out the flake shapes it knows (upload-artifact,
     post-cleanup).
   - `2` rerun budget exhausted — reruns were tried and the run still failed;
     same treatment as 1.
   - `3` unresolvable merge block — two shapes, both needing a human: a
     conflicted `origin/main` merge (resolve the conflicts yourself, push,
     then call again), or a green merge BLOCKED with auto-merge disarmed
     (re-arm the squash auto-merge / satisfy approvals or branch rules),
     then re-run the watch.
   - `4` time budget exhausted — CI is still in flight; rerun the call or
     scale `[max-minutes]` to the pipeline's real duration (the pipeline's
     slowest leg sets it — on this repo Windows e2e runs ~10 min, so 25-30 is
     the working floor).
   - `5` PR closed without merging — check why before any restart.
   - `6` checks green, branch behind — reconcile (update the branch,
     re-arm the squash auto-merge GitHub cleared on the last head move),
     then re-run the watch.

## Boundary

This skill waits on PRs. A wait on a release publishing (the staged draft
on the Releases page, or the `release: published` feed-verify run) belongs
to the `ripcut-release` skill's publish steps; route release waits there
so the two bounded scripts stay single-purpose.

3. Record what the watch did (rerun counts, exit code) alongside the PR
   reference in the session's handoff — "the pieces passed, the merge is still
   pending" is the honest form when the watch times out.

## Script mechanics (what it survives, and what it never does)

- GitHub clears auto-merge whenever the head moves, so an all-green run
  on a BEHIND branch cannot merge until the agent reconciles: the watch
  exits 6 with that verdict (checks green, branch stale) instead of
  waiting out its budget, and the agent updates the branch, re-arms the
  squash auto-merge, and re-runs the watch. The watch itself never pushes
  to the branch or re-arms auto-merge; a BLOCKED merge with auto-merge
  disarmed exits 3 for the same reason (approvals or branch rules).
- Every state transition (merge, hard failure, rerun, budget exit) lands
  on stderr and in the sidecar log at the moment it happens — a watch a
  shell wraps in `| tail` still surfaces its verdicts the moment the
  script decides them.
- A cancelled run re-arms the watch on the newest branch run; it never
  interprets a cancellation as a failure. An all-green branch run with a
  BEHIND branch updates the branch once (the bot goes idle), and an all-green
  unmerged PR re-arms the squash auto-merge (GitHub clears it whenever the
  head moves) — both watched live in #206/#211 before the behavior landed.
- `BEHIND` is left to the branch bot (it owns those updates); `DIRTY` gets
  exactly one `origin/main` merge-in and push per poll. A conflicted merge
  or a push refusal is unresolvable and aborts the watch with exit 3
  immediately, with the conflicting output in the verdict; transient fix
  failures (fetch/checkout flake, lock contention) retry on the next poll,
  bounded — five consecutive transient failures abort with exit 3. The
  script resolves nothing by hand and never force-pushes.
- Flake-shaped failures (the failing job's log ends in the artifact-upload /
  post-cleanup class) rerun the failed jobs up to `[flake-reruns]` times; one
  rerun budget per watch, not per job.
- Every exit is bounded: the wall-clock budget expires with exit 4, and every
  other exit is a state the loop cannot resolve on its own.

- The script merges into the PR branch via `git checkout -B` when it must fix
  a `DIRTY` state; run it from the repo's primary checkout so the primary
  tracks what was pushed. When the PR is the branch being watched, prefer the
  `git-worktree` skill's flow for any code change that surfaces from the fix.
