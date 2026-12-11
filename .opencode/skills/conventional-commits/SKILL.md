---
description: Conventional commit authoring for this repo. Use whenever writing
  or reviewing a commit message here, formatting a release commit, deciding a
  breaking-change marker, or verifying a push's version impact with
  scripts/next-version.sh.
---

# Conventional commits — RipCut

Every commit subject on main is machine-read by `scripts/next-version.sh`
and the pipeline's `semver` job, so the subject is a release input, not prose.
Write every subject as:

```
<type>[(scope)]: <imperative summary>
<type>[(scope)]!: <imperative summary>   ← breaking change
```

Rules:

- Lowercase, imperative summary ("add clipboard search"), 72 chars or fewer.
- Include the scope when it names a real subsystem: `src-tauri`, `ui`,
  `ci`, `release`, `hooks`, `shots`. Omit it rather than inventing one.
- Choose the type by the release effect it should produce, from the same
  precedence the script uses (highest wins across the whole push):
  - `feat` — new user-visible capability → minor version.
  - `feat!` (or `!:` anywhere in the subject) — breaks compatibility →
    major version.
  - `fix` — user-visible defect repair → patch version.
  - `chore`, `docs`, `ci`, `refactor`, `test` — everything else → patch
    version (every approved main push ships).
- Mark a breaking change even when the version bump consequence feels
  large: the `!:` marker is the only mechanism the script honors, so an
  unmarked breaking `feat` silently ships as a minor bump.
- Non-draft release-state changes (`chore(release): vX.Y.Z`) are produced
  by the pipeline approval gate itself; write that exact form only when
  bumping versions by hand per the release skill.

## Verify a push before landing it

Run the dry run before pushing to main so the version effect and the
`should_release` decision are confirmed, matching what the `semver` job
will print in the run Summary:

```sh
scripts/next-version.sh          # "<current>\t<next>\t<should_release>"
```

A surprise `next` value means some subject on the branch parses as a
different type than intended — find and reword it before the push.

Version calculation rules, tag-driven release flow, and the publish
stage live in `.opencode/skills/semantic-versioning/SKILL.md`; load that
skill for releases and version decisions, load this one for authoring the
messages that feed it.
