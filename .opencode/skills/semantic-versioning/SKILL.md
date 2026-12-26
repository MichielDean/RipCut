---
description: Semantic versioning and CI release flow for this repo. Use for any commit-message authoring, version bumping, or release question. Covers the version decision, how the tag is cut, and how the approval gate publishes.
---

# Semantic versioning — RipCut

Version calculation is off the shelf: **conventional-changelog-action**
running in `pipeline.yml`'s `version` job. No homegrown script participates
in
the decision. Subjects containing `!:` → major, `feat`-prefixed → minor,
`fix`-prefixed → patch, any other type → no release (the workflow runs
with `default_bump: false`, so pushes made only of `chore`/`docs`/`ci`/
`refactor`/`test` subjects get no tag). Commit-message authoring rules live
in `.opencode/skills/conventional-commits/SKILL.md`; keep authoring
guidance there and version calculation in this file.

## How a version is decided

On every push to main, `pipeline.yml`'s `version` job computes the next
version from the conventional commits since the last `v*` tag and pushes
the `vX`
tag directly on main. There is no Release PR and no homegrown script:
pushing ordinary work to main IS the release decision, and the tag is the
single source of truth for the version. A follow-up commit keeps main's
version files (`package.json`, `src-tauri/tauri.conf.json`,
`src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`) in line with the tag when
branch protection allows the push.

## The pipeline stages

The same run that tags continues through the stages (stage logic lives in
the reusable workflows `test.yml`, `e2e.yml`, `build.yml`, `draft.yml`
next to `pipeline.yml`; publishing is a Releases-page click, and
`verify-feed.yml` checks the feed after a release is published):


1. One build+sign per OS stamps the tag's version into the installers via
   a tauri inline config override, then rust + frontend tests and e2e run
   on the tagged tree across all three OSes, and the `stage-draft` job
   attaches every asset plus `latest.json` to a draft release.
2. Publishing is the publish button on that draft, on the Releases page:
   drafts show as unshipped (the updater feed ignores them), and the
   `release: published` listener verifies the live feed on all three OSes.

Plain main pushes never build or stage drafts — only pushes that produced
a tag (and manual `v*` tag pushes) do.

## Dry run of the next version

```sh
git log "$(git describe --tags --match 'v*' --abbrev=0)..main" --format=%s
```

Read like conventional-changelog with `default_bump: false`: `!:` in a
subject → major, leading `feat` → minor, leading `fix` → patch, any other
type → no bump. A push of only non-releasing types means the log produces
no version — expected, not a failure. A surprise bump or an unintended
skipped release means some subject parses as a different type than
intended — reword it before the PR merges.
