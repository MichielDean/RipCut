---
name: ripcut-release
description: RipCut release procedure. Triggers on releasing, tagging, bumping version, updater config, latest.json, signing artifacts, or CI release failures.
---

# RipCut Release

## Steps

1. **Bump the version in three files**: `package.json`, `src-tauri/tauri.conf.json`, and `src-tauri/Cargo.toml` (keep them identical). Update `src-tauri/Cargo.lock` by running `cargo check` in `src-tauri` (CI runs `cargo test --locked`, so a stale lock file breaks CI).
2. **Run the gates locally, in the worktree**: `npm ci && npm run build`, then `cargo test --locked` in `src-tauri`.
3. **Releases run through `pipeline.yml`; promoting is a publish click**:
   push a conventional commit to `main` (manual tagging is retired). The
   `version` job computes the version from the commit subjects, bumps the
   version modules, heals Cargo.lock, and tags `vX` on main; the same run
   then runs build + e2e, and the `stage-draft` job attaches every asset
   plus a generated `latest.json` to a **draft release** on the Releases
   page. Verify the run shows `version sync pushed directly to main`; a
   rejected sync fails the release loudly — read the sync step's log
   before calling the release done, and start with the "Release push
   identity" note in Reference.
   From there the draft is the whole publish flow: the Releases page shows
   the unshipped draft (Draft badge; the updater feed ignores drafts), and
   publishing is **open the draft → Publish release**. Don't want to
   release yet? Leave the draft alone — it reads as pending on the page
   and nothing queues behind it.
   After the click, `verify-feed.yml` (release-published listener)
   verifies the feed on all three OSes; check its runs before calling the
   release done.
4. **Immutable releases**: the repo has GitHub immutable releases on (`gh api repos/MichielDean/RipCut/immutable-releases`). A release seals the instant it publishes: assets attach to draft releases only, and publishing burns the tag name forever — deleting a published release makes `vX.Y.Z` unusable for any future release (burned 2026-12-12: `v0.3.11`). A staged draft is unshipped and safe: rerun the pipeline to restage its assets; the draft stage refuses to touch an already-published tag.
5. **Verify the release assets**: `gh release view vX.Y.Z -R MichielDean/RipCut` must list deb + AppImage (linux), dmg + app.tar.gz (macOS), setup.exe + msi (windows), each installer with its `.sig` signature file, plus `latest.json`.
6. **Verify the live update feed**: `curl -sL https://github.com/MichielDean/RipCut/releases/latest/download/latest.json` shows the new version and signed entries under `platforms` for every platform.

## Reference

- **Release push identity**: the version-sync push to main carries the
  `main release checks` ruleset's required status checks, so it pushes with
  the admin's ruleset bypass: the classic `ghp_` PAT (repo + workflow
  scopes, no expiry) stored in `pass` at
  `github/ripcut-release-sync-pat`, mirrored into the repo secret with
  `pass show github/ripcut-release-sync-pat | head -1 | gh secret set ACTIONS_PUSH_TOKEN --repo MichielDean/RipCut`
  — the pass entry and the secret hold one identity; sync them together.
  Keep the classic PAT: a contents-only fine-grained PAT or a `gho_` gh CLI
  OAuth token has historically dropped bypass credit, and a 90-day expiry
  re-arms the breakage. A rejected sync push in CI most often points at
  `actions/checkout`'s injected GITHUB_TOKEN credential include, which
  `sync-version-modules.sh` strips; confirm the mechanism in the rejected
  log before touching the secret.
- **Windows-only code is uncheckable from Linux** (`cfg(windows)` modules like `keyhook.rs`): Windows-only fixes only surface in CI. After a release run reveals one, fix and push to main; the pipeline cuts the next version - a published release's tag cannot be re-cut (see immutable releases in step 4).
- **Two `[[bin]]` entries** exist (`ripcut` + `hookdaemon`); the `default-run = "ripcut"` line in `Cargo.toml` is what lets the Tauri bundler find the main binary. Keep it.
- **Updater support**: in-app updates apply on NSIS-installed Windows (not MSI), AppImage Linux (not deb), and the macOS app. Other installers get updates by re-download.
- **Signing key storage**: see AGENTS.md "Signing Key Handling" — the key lives in `pass` as `ripcut/tauri-updater-signing-key`; CI uses the two GitHub secrets. Changing the key changes the embedded `pubkey` and strands older installs, so regenerate only deliberately.
- **CI runs free** while the repo stays public; a private RipCut triggers GitHub's spending-limit block, where every job dies at start with a billing message in the run annotations.
