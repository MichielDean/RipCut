# RipCut Repo Instructions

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

## Code Comments

Write a comment only where it states something the code cannot say on its
own: an invariant, a constraint, a platform or library quirk, or the reason
behind a surprising choice. State it in as few words as the fact holds, and
prefer well-named types and APIs over explanatory prose — code that needs a
paragraph is a signal to restructure the code first. When the code changes,
update or delete its comments: a stale comment is worse than a missing one.

Long-form content (incident narratives, measured platform behavior, design
rationale) lives in `docs/` under a topic file. The `docs/` bar is high: a
file earns its place only when future sessions will consult it repeatedly.
A fact a one-line comment covers stays in that comment. Narrative history
("this bug appeared when...", "this used to live in...") stays out of both
comments and `docs/` — it belongs in the session report, and git already
keeps the history.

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

## Releases

Release procedure (version bumps, tag flow, signing artifacts, update-feed
verification) lives in `.opencode/skills/ripcut-release/SKILL.md`. Load that
skill whenever cutting or fixing a release, bumping the app version, touching
the updater config, or debugging CI release failures.
