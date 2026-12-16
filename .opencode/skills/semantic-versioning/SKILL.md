---
description: Semantic versioning and CI release flow for this repo. Use for any commit-message authoring, version bumping, or release question. Covers the version decision, the release PR, and how the approval gate publishes.
---

# Semantic versioning — RipCut

Version calculation is off the shelf: **release-please** (Release PRs from
conventional commits). No homegrown script participates in the decision.
Subjects containing `!:` → major, `feat`-prefixed → minor, everything else →
patch — the mechanical rules release-please implements and the repo follows.
Commit-message authoring rules live in
`.opencode/skills/conventional-commits/SKILL.md`; keep authoring guidance
there and version calculation in this file.

## How a version is decided

On every push to main, the `release-please` workflow updates a single
Release PR (`release-please-config.json`): it bumps `package.json`,
`src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`, the `ripcut` entry in
`src-tauri/Cargo.lock` — all four stay identical — and the changelog, and
re-runs the lock resolver on the PR branch. Merging that PR is the release
decision.

## The pipeline stages

Merging the Release PR means main's version files already name the next
version, so the pipeline does zero math:

1. `release-init` reads the version from `src-tauri/tauri.conf.json` and
   tags it `vX.Y.Z` when the tag does not exist yet (tag-before-build).
2. Build + e2e run on the tagged tree across all three OSes.
3. The approval-gated `promote` job drafts the release, attaches every
   asset plus `latest.json`, then publishes (immutable releases: assets
   attach to drafts only).

A push without an untagged version (any ordinary merge) skips `release-init`
tagging and `promote` never even requests the approval environment — the
gate exists only for pushes that tag a release.

Manual releases follow `.opencode/skills/ripcut-release/SKILL.md`; keep the
four-file edit identical when bumping by hand.
