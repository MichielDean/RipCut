---
name: ripcut-release
description: RipCut release procedure. Triggers on releasing, tagging, bumping version, updater config, latest.json, signing artifacts, or CI release failures.
---

# RipCut Release

## Steps

1. **Bump the version in three files**: `package.json`, `src-tauri/tauri.conf.json`, and `src-tauri/Cargo.toml` (keep them identical). Update `src-tauri/Cargo.lock` by running `cargo check` in `src-tauri` (CI runs `cargo test --locked`, so a stale lock file breaks CI).
2. **Run the gates locally, in the worktree**: `npm ci && npm run build`, then `cargo test --locked` in `src-tauri`.
3. **Releases run through `pipeline.yml`**: its `version` job computes the
   version from conventional commits (conventional-changelog-action),
   bumps the version modules, heals Cargo.lock, and tags vX on main; the
   same run then runs build + e2e, and the approval-gated `promote` job
   ships. To cut a release, push a conventional-commit to `main`. Manual
   tagging is no longer part of the flow.

   When the release completes, verify the version-module sync
   actually landed: the run must show `version sync pushed directly to
   main` (from `scripts/sync-version-modules.sh`: the `ACTIONS_PUSH_TOKEN`
   secret pushing as the admin identity, tree + staged-content assertions
   before the commit, and the git-native `set -e` failure handling). A
   rejected push fails the release loudly — read the sync
   step's log for the rejection reason before calling the release done. The
   current token is the full-scope classic `ghp_` PAT (repo + workflow
   scopes, no expiry) stored in `pass` at `github/ripcut-release-sync-pat`
   — treat the pass entry and the repo secret as one identity; keep them in
   sync with `pass show github/ripcut-release-sync-pat | head -1 | gh secret
   set ACTIONS_PUSH_TOKEN --repo MichielDean/RipCut`. Keep the classic PAT:
   a contents-only fine-grained PAT or a `gho_` gh CLI OAuth token has
   historically dropped ruleset-bypass credit, and a 90-day expiry re-arms
   the breakage. A rejected push in CI most often points at the
   checkout-injected GITHUB_TOKEN credential include, which
   `sync-version-modules.sh` strips — diagnose that before rotating
   anything.
4. **Immutable releases**: the repo has GitHub immutable releases on (`gh api repos/MichielDean/RipCut/immutable-releases`). A release seals the instant it publishes: assets attach to draft releases only, and publishing burns the tag name forever — deleting a published release makes `vX.Y.Z` unusable for any future release (burned 2026-12-12: `v0.3.11`). A failed promote before publish is safe to re-run; a published-but-empty release cannot be repaired, so the promote job drafts, attaches every asset plus `latest.json`, and only then publishes.
5. **Verify the release assets**: `gh release view vX.Y.Z -R MichielDean/RipCut` must list deb + AppImage (linux), dmg + app.tar.gz (macOS), setup.exe + msi (windows), each installer with its `.sig` signature file, plus `latest.json`.
6. **Verify the live update feed**: `curl -sL https://github.com/MichielDean/RipCut/releases/latest/download/latest.json` shows the new version and signed entries under `platforms` for every platform.

## Reference

- **Windows-only code is uncheckable from Linux** (`cfg(windows)` modules like `keyhook.rs`): Windows-only fixes only surface in CI. After a release run reveals one, fix and push to main; the pipeline cuts the next version - a published release's tag cannot be re-cut (see immutable releases in step 4).
- **Two `[[bin]]` entries** exist (`ripcut` + `hookdaemon`); the `default-run = "ripcut"` line in `Cargo.toml` is what lets the Tauri bundler find the main binary. Keep it.
- **Updater support**: in-app updates apply on NSIS-installed Windows (not MSI), AppImage Linux (not deb), and the macOS app. Other installers get updates by re-download.
- **Signing key storage**: see AGENTS.md "Signing Key Handling" — the key lives in `pass` as `ripcut/tauri-updater-signing-key`; CI uses the two GitHub secrets. Changing the key changes the embedded `pubkey` and strands older installs, so regenerate only deliberately.
- **CI runs free** while the repo stays public; a private RipCut triggers GitHub's spending-limit block, where every job dies at start with a billing message in the run annotations.
