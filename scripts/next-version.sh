#!/usr/bin/env bash
# Semantic version calculation from conventional commits (dry run).
#   scripts/next-version.sh            → prints "<current> <next> <should_release>" (tab-separated)
#   scripts/next-version.sh --current  → prints current version only
# Rules (in precedence order, judging subjects since the last v* tag):
#   subject contains "!:"                       → major
#   subject starts with "feat" / "feat("        → minor
#   subject starts with "fix" / "fix("          → patch
#   any other subject (chore/docs/ci/refactor)  → patch (always ship)
# With no commits since the last tag, next == current and should_release is false.
set -euo pipefail
cd "$(dirname "$0")/.."
CURRENT=$(grep -o '"version": *"[^"]*"' src-tauri/tauri.conf.json |
          head -1 | grep -o '[0-9][0-9.]*')
if [ "${1:-}" = "--current" ]; then echo "$CURRENT"; exit 0; fi

TAG=$(git describe --tags --match 'v*' --abbrev=0 2>/dev/null || true)
if [ -n "$TAG" ]; then
  RANGE="$TAG..HEAD"
else
  RANGE="HEAD"
fi

bump=none
while IFS= read -r subject; do
  case "$subject" in
    *'!:'*)            bump=major ;;
    'feat'|'feat:'*|'feat('*)  [ "$bump" != major ]  && bump=${bump/none/}  && [ "$bump" != major ] && bump=minor || true ;;
    'fix'|'fix:'*|'fix('*)     [ "$bump" != major ] && [ "$bump" != minor ] && bump=patch || true ;;
esac
done < <(git log $RANGE --format=%s)

# No commits since the last v* tag: nothing to ship.
if [ -z "$(git log $RANGE --format=%s | head -1)" ]; then
  echo -e "$CURRENT\t$CURRENT\tfalse"
  exit 0
fi

MAJOR=$(cut -d. -f1 <<<"$CURRENT")
MINOR=$(cut -d. -f2 <<<"$CURRENT")
PATCH=$(cut -d. -f3 <<<"$CURRENT")
case "$bump" in
  none)  echo -e "$CURRENT\t$MAJOR.$MINOR.$((PATCH+1))\ttrue" ;;
  major) echo -e "$CURRENT\t$((MAJOR+1)).0.0\ttrue" ;;
  minor) echo -e "$CURRENT\t$MAJOR.$((MINOR+1)).0\ttrue" ;;
  patch) echo -e "$CURRENT\t$MAJOR.$MINOR.$((PATCH+1))\ttrue" ;;
esac
