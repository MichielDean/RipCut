---
description: Semantic versioning and CI release flow for this repo. Use for any commit-message authoring, version bumping, or release question. Covers the version decision, the dry-run script, and how the approval gate publishes.
---

# Semantic versioning — RipCut

Version decision is mechanical, from conventional commit subjects since the
last `v*` tag (`scripts/next-version.sh` is the authority: subjects
containing `!:` → major, `feat`-prefixed → minor, `fix`-prefixed → patch,
anything else → patch where commits exist). Commit-message authoring rules
live in `.opencode/skills/conventional-commits/SKILL.md`; keep authoring
guidance there and version calculation in this file.

## Dry run

Always run the calculation before releasing or after a run's version comes
into question:

```sh
scripts/next-version.sh          # prints "<current>\t<next>\t<should_release>"
scripts/next-version.sh --current
```

The CI pipeline runs the same script in its `semver` job, prints the result
in the run Summary report, and gates the release on it: `should_release`
false (no commits since the last tag) skips the approval gate and the
release entirely.

## The publish stage (after visual approval)

Approving the `release-approval` gate publishes. The pipeline then:

1. Bumps the version in `package.json`, `src-tauri/tauri.conf.json`,
   `src-tauri/Cargo.toml`, and the `ripcut` entry in `src-tauri/Cargo.lock`
   — all four stay identical.
2. Commits `chore(release): vX.Y.Z` and pushes the `vX.Y.Z` tag to main.
3. Dispatches the tag-driven `release` workflow, which builds signed
   installers for all three OSes and publishes the release (non-draft) via
   `tauri-action`.

Manual releases follow `.opencode/skills/ripcut-release/SKILL.md`; the
version-bump step in that procedure is the same four-file edit, so the
pipeline stage is the automation of that skill's release procedure.
