# RipCut Repo Instructions

> **Push strategy:** MichielDean/RipCut is a **shared repo**. Every change — however small — lands through a branch + PR + auto-merge (see the `branch-strategy` skill). The direct-to-main path applies only to personal repos, and this is one.

Tauri 2 desktop clipboard manager (Rust backend, React/TS frontend, Vite).

## Signing Key Handling

The updater signing key is the root of update trust for every installed app.
The authoritative private key lives in the `pass` store as
`ripcut/tauri-updater-signing-key`; its public counterpart stays at
`~/.config/ripcut/tauri-updater.key.pub` and is embedded in
`src-tauri/tauri.conf.json` under `plugins.updater.pubkey`. CI consumes the
key through the GitHub secrets `TAURI_SIGNING_PRIVATE_KEY` and
`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`; re-provision them by streaming the
stored copy directly into `gh secret set`, e.g.
`pass show ripcut/tauri-updater-signing-key | gh secret set TAURI_SIGNING_PRIVATE_KEY -R MichielDean/RipCut`, keeping the secret password empty (`gh secret set --body ""`).

Always stream the key through a pipe straight into its destination so it
exists in the filesystem only at its two legitimate locations: the `pass`
store (GPG-encrypted) and the GitHub secrets service. A weekly automated
scan of `$HOME` and `/tmp` for the key's base64 prefix catches accidental
plaintext copies; investigate and `shred` any hit it reports.

## External Dependencies
Always use the latest version of dependncies, do not assume that you know. 
Always check the source for the latest version before using any library or building any code that uses it.

## Testing
Hard sleeps in tests are not acceptable. Reactive polling is always more effective.
If you find hard sleeps, they must be removed and never added back.

### e2e regression rule
Every reproduced real-use bug becomes a test at the exact seam where it
failed before its fix merges: an e2e scenario when the harness can reach
the seam, or a unit test at the app boundary it crosses when it can't.
Write assertions from the documented contract the behavior violates;
derive them from the spec, and update the contract statement in the same
change when the contract itself evolves. Assertions that tolerate
ambiguity (empty readbacks, fallback paths, "whatever the harness saw
last") defeat the suite and stay out.

## Code Comments

Write a comment only for what the code cannot say: an invariant, a
constraint, a quirk, or the reason behind a surprising choice — in as
few words as the fact holds. Prefer well-named types over prose; code
that needs a paragraph is a signal to restructure. Update or delete
comments when the code changes.

Long-form content (incidents, measured platform behavior, design
rationale) lives in `docs/`, one file per topic, earned only when
future sessions will consult it repeatedly. A one-line comment stays a
one-line comment. Narrative history stays out of both — git keeps it.

## README Currency

The README is the user-facing document for RipCut: treat it as part of every
behavior change. Before declaring done, reread the README against the
shipped change and update every section the change touched — bezel keys,
settings, install flow, platform notes, the use-it walkthrough. Consider it
automatically on any user-visible change (hotkeys, keys, UI, workflows,
settings); when the change touches none of them, leave the README alone.
Write or voice every README edit with the `readme-voice` skill
(`.opencode/skills/readme-voice/SKILL.md`).

## Commits

Enable the hooks once per clone or worktree:
`git config core.hooksPath .githooks`

`.githooks/pre-commit` keeps the tree warning-free: it fails the commit on
any Rust clippy warning (`cargo clippy --all-targets -D warnings`) or
TypeScript error (`tsc --noEmit`) in the staged files. Fix what it flags
before committing; keep it green.

Every commit subject is a release input: the pipeline's version job reads
it from main to decide the version bump, so write it in conventional commit
form. Squash merges take the PR title as the subject and the PR body as the
message, so title the PR in conventional commit form and put the change
summary in the PR body. Enable auto-merge on every PR right after opening it
(`gh pr merge <number> --repo MichielDean/RipCut --squash --auto`) so the PR
merges as soon as all required checks pass. Commit-message authoring, type
selection, and the pre-push dry run
live in `.opencode/skills/conventional-commits/SKILL.md`.
Load that skill whenever writing or reviewing a commit message in this repo.

Monitoring an open PR (branch bot churn cancels runs; artifact uploads flake)
goes through `.opencode/skills/pr-watch/pr-watch.sh` — never a hand-rolled
sleep loop; the skill's bounded exits are the report.

## Releases

Release procedure (version bumps, tag flow, signing artifacts, update-feed
verification) lives in `.opencode/skills/ripcut-release/SKILL.md`. Load that
skill whenever cutting or fixing a release, bumping the app version, touching
the updater config, or debugging CI release failures.
