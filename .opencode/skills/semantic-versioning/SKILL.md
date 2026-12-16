---
description: Semantic versioning and CI release flow for this repo. Use for any commit-message authoring, version bumping, or release question. Covers the version decision, how the tag is cut, and how the approval gate publishes.
---

# Semantic versioning — RipCut

Version calculation is off the shelf: **conventional-changelog-action**
running as the `release-tag` workflow. No homegrown script participates in
the decision. Subjects containing `!:` → major, `feat`-prefixed → minor,
everything else → patch — the mechanical rules the conventional-changelog
preset implements and the repo follows. Commit-message authoring rules live
in `.opencode/skills/conventional-commits/SKILL.md`; keep authoring
guidance there and version calculation in this file.

## How a version is decided

On every push to main, the `release-tag` workflow reads the conventional
commits since the last `v*` tag and, when the changelog is non-empty:

1. bumps `package.json`, `src-tauri/tauri.conf.json`, and the
   `version = "x"` line in `src-tauri/Cargo.toml` (string replacement,
   comments preserved), and heals the `ripcut` entry in `src-tauri/Cargo.lock`
   with `cargo update -p ripcut` via the pre-commit hook — all four stay
   identical;
2. writes the changelog, commits `chore(release): vX`, and tags `vX` on
   main.

There is no Release PR: pushing ordinary work to main IS the release
decision, and manual tagging stays out of the flow.

## The pipeline stages

The tag push runs `pipeline.yml` on the tagged tree:

1. Rust + frontend tests, one build+sign per OS, and e2e run on the tagged
   tree across all three OSes.
2. The approval-gated `promote` job verifies the tag tree's version files
   match the tag, drafts the release, attaches every asset plus
   `latest.json`, then publishes (immutable releases: assets attach to
   drafts only).

Plain main pushes never build or promote here — only `v*` tags do.

## Dry run of the next version

```sh
git log "$(git describe --tags --match 'v*' --abbrev=0)..main" --format=%s
```

Read like conventional-changelog: `!:` in a subject → major, leading
`feat` → minor, anything else → patch. A surprise bump means some subject
parses as a different type than intended — reword it before the PR merges.
