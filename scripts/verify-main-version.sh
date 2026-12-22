#!/usr/bin/env bash
# Verify that origin/main's version modules hold the release tag's version.
# Usage: verify-main-version.sh <version> [branch]
# Reads the version back from the remote branch (not the local tree) so
# every path — the already-in-sync early exit and the post-push path —
# proves main itself holds the version before the release proceeds.
set -euo pipefail

VERSION="$1"
BRANCH="${2:-main}"
BASE="origin/$BRANCH"
STATUS=0

git fetch origin "$BRANCH" --quiet

for file in package.json src-tauri/tauri.conf.json; do
  got=$(git show "$BASE:$file" | python3 -c "import json,sys; print(json.load(sys.stdin)['version'])")
  if [[ "$got" != "$VERSION" ]]; then
    echo "error: $BRANCH holds '$got' in $file, expected '$VERSION' — syncing failed silently"
    STATUS=1
    continue
  fi
  echo "$file = $got on $BASE"
done

got=$(git show "$BASE:src-tauri/Cargo.toml" | grep -m1 '^version = ' | grep -o '[0-9][0-9.]*')
if [[ "$got" != "$VERSION" ]]; then
  echo "error: $BRANCH holds '$got' in src-tauri/Cargo.toml, expected '$VERSION' — syncing failed silently"
  STATUS=1
else
  echo "src-tauri/Cargo.toml = $got on $BASE"
fi

[[ $STATUS -eq 0 ]] || exit 1
echo "verified: $BASE holds version $VERSION across all version modules"
