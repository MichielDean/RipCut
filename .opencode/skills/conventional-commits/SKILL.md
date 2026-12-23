---
description: Conventional commit authoring for this repo. Use whenever writing
  or reviewing a commit message here, formatting a release commit, deciding a
  breaking-change marker, or checking a push's version impact with the pipeline's version job.
---

# Conventional commits — RipCut

Every commit subject on main is machine-read by conventional-changelog-
action (via the pipeline's `version` job), so the subject is a release
input, not prose.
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
  - `chore`, `docs`, `ci`, `refactor`, `test` — releases nothing: when the
    push consists only of these types it gets no tag and no release. A
    change in one of these types that should ship gets a `fix:` (or
    `feat:`) subject itself, or a `fix:` companion commit on the same push.
- Mark a breaking change even when the version bump consequence feels
  large: the `!:` marker is the only mechanism the script honors, so an
  unmarked breaking `feat` silently ships as a minor bump.
- Title every PR by the highest release tier present across the PR's
  commits. Squash merge takes the PR title as the main-branch commit
  subject, so the title is the only type the version job ever reads: a
  `docs:` or `refactor:` title over a PR that carries any `feat` or `fix`
  work suppresses version bumps and hides real changes. Check the whole
  commit list (`feat!` > `feat` > `fix` > `test` > `chore`/`docs`/`ci`/
  `refactor`) and give the title the tier of the most significant commit;
  the summary then describes the title commit's scope. A PR whose subject
  undercuts its own contents is the defect to check before merge.
- Non-draft release-state changes (`chore(release): vX.Y.Z`) are produced
  by the pipeline approval gate itself; write that exact form only when
  bumping versions by hand per the release skill.

## Verify a push before landing it

Before cutting a release, dry-run the bump locally by reading the
conventional commits since the last `v*` tag (`git log vPREV..main
--format=%s`): a surprise bump means some subject parses as a different
type than intended — reword it before the PR merges.

Version calculation rules, tag-driven release flow, and the publish
stage live in `.opencode/skills/semantic-versioning/SKILL.md`; load that
skill for releases and version decisions, load this one for authoring the
messages that feed it.
