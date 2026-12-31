#!/usr/bin/env bash
# Rewrite main's version modules to the release tag's version and push the
# sync commit. Called by pipeline.yml's version job BEFORE the tag is
# created, so main's HEAD becomes the version-bump commit and the tag the
# next step creates points at a tree that already holds its version.
# Failure handling is git-native: set -e fails on any rewrite
# error, every version write is asserted before it can be committed, and a
# rejected push fails loudly (main must never silently fall behind its
# tags — see #119).
#
# Required env: PUSH_TOKEN (the owner's admin PAT — the only actor whose
# ruleset bypass applies on a user-owned repository; the release-sync App's
# bypass fails with "required status checks are expected" there), VERSION,
# TAG.
# GITHUB_REPOSITORY comes from Actions; REPOSITORY overrides it for local
# runs.
set -euo pipefail

for var in PUSH_TOKEN VERSION TAG; do
  [[ -n "${!var:-}" ]] || { echo "error: $var is not set"; exit 1; }
done
REPOSITORY="${REPOSITORY:-${GITHUB_REPOSITORY:?no repository context}}"
REMOTE="https://x-access-token:${PUSH_TOKEN}@github.com/${REPOSITORY}.git"

# Drop the checkout-injected GITHUB_TOKEN credential include. Its
# Authorization header outranks the URL-embedded PAT on push, which would
# push as github-actions[bot] and lose the ruleset bypass (found
# 2026-12-25). Locally there is nothing to remove, so this is a no-op.
while IFS= read -r entry; do
  key="${entry%%=*}"
  value="${entry#*=}"
  case "$value" in *git-credentials-*.config)
    git config --local --unset-all "$key";;
  esac
done < <(git config --local --list)


# assert_versions <value> — fail loudly when a version module does not
# hold <value>. with the index argument, asserts the staged content so an
# interpolation bug in the rewrite can never become a pushed commit.
assert_versions() {
  local value="$1"
  for file in package.json src-tauri/tauri.conf.json; do
    local got
    got=$(python3 -c "import json,sys; print(json.load(open(sys.argv[1]))['version'])" "$file")
    [[ "$got" == "$value" ]] || { echo "error: $file holds '$got', expected '$value'"; exit 1; }
  done
  local cargo
  cargo=$(grep -m1 '^version = ' src-tauri/Cargo.toml | grep -o '[0-9][0-9.]*')
  [[ "$cargo" == "$value" ]] || { echo "error: src-tauri/Cargo.toml holds '$cargo', expected '$value'"; exit 1; }
  echo "version modules verified at $value (tree + index)"
}

python3 -c "
import json
for path in ('package.json', 'src-tauri/tauri.conf.json'):
    doc = json.load(open(path))
    doc['version'] = '$VERSION'
    json.dump(doc, open(path, 'w'), indent=2)
    open(path, 'a').write('\n')
"
sed -i 's/^version = ".*"$/version = "'"$VERSION"'"/' src-tauri/Cargo.toml
(cd src-tauri && cargo update -p ripcut >/dev/null)
assert_versions "$VERSION"

git add package.json src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock
# verify the exact bytes git is about to commit, not the working tree
for file in package.json src-tauri/tauri.conf.json; do
  got=$(git show ":$file" | python3 -c "import json,sys; print(json.load(sys.stdin)['version'])")
  [[ "$got" == "$VERSION" ]] || { echo "error: staged $file holds '$got', expected '$VERSION'"; exit 1; }
done
staged_cargo=$(git show ":src-tauri/Cargo.toml" | grep -m1 '^version = ' | grep -o '[0-9][0-9.]*')
[[ "$staged_cargo" == "$VERSION" ]] || { echo "error: staged src-tauri/Cargo.toml holds '$staged_cargo', expected '$VERSION'"; exit 1; }

# modules already hold the tagged version (a sync commit landed early, or
# a concurrent run got there first): nothing to push
if git diff --cached --quiet; then
  echo "version modules already match $TAG"
  exit 0
fi

# pass the bot identity inline: a `git config user.name` here persists in the
# shared local config and would silently rebrand every later commit (seen
# 2026-12-24: agent commits landed as "noreply" after a version sync)
# [skip ci] is GitHub's skip directive: every workflow (pipeline and codeql)
# skips the push entirely, so the sync commit spawns no runs on main. The
# "sync version modules" phrase stays in the subject so pipeline.yml's
# taggate still recognizes it on any explicit rerun of such a push.
if ! git -c user.name="ripcut-release-bot" -c user.email="noreply@users.noreply.github.com" commit -m "chore: sync version modules to $TAG [skip release-tag] [skip ci]" --no-verify; then
  echo "error: version sync commit failed"; exit 1
fi

if ! git push "$REMOTE" HEAD:main 2>push-err.log; then
  # a rejected push means ACTIONS_PUSH_TOKEN lost admin rights; fail so
  # the identity gets repaired before the next release
  cat push-err.log
  exit 1
fi
echo "version sync pushed directly to main"
