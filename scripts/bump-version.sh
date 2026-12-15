#!/usr/bin/env bash
# One version truth for the release chain. The version fact is minted here
# and verified here; CI calls the script instead of restating regexes and
# grep chains inline, so a version-fix lands once and runs on a laptop.
#   --apply <version>     rewrite the four version files in the working tree
#   --verify <version>    check the working tree matches (exit 1 on drift)
#   --verify-tag <tag>    check the lock version inside a tag's tree matches
#                         the tag (tag with or without the v prefix)
set -euo pipefail

usage() {
  echo "usage: scripts/bump-version.sh --apply <version>" >&2
  echo "       scripts/bump-version.sh --verify <version>" >&2
  echo "       scripts/bump-version.sh --verify-tag <tag>" >&2
  exit 2
}

[[ $# -eq 2 ]] || usage
MODE="$1"
ARG="$2"
ARG="${ARG#v}" # accept v-prefixed tags everywhere; versions are unprefixed

case "$MODE" in
--apply)
  python3 - "$ARG" <<'PY'
import re, sys
NEW = sys.argv[1]
s = open('package.json').read()
open('package.json','w').write(re.sub(r'"version": "[^"]*"', '"version": "' + NEW + '"', s, count=1))
s = open('src-tauri/tauri.conf.json').read()
open('src-tauri/tauri.conf.json','w').write(re.sub(r'"version": "[^"]*"', '"version": "' + NEW + '"', s, count=1))
s = open('src-tauri/Cargo.toml').read()
s = re.sub(r'^(version = ")[^"]*(")', r'\g<1>' + NEW + r'\g<2>', s, count=1, flags=re.M)
open('src-tauri/Cargo.toml','w').write(s)
s = open('src-tauri/Cargo.lock').read()
s = re.sub(r'(name = "ripcut"\nversion = ")[^"]*(")', r'\g<1>' + NEW + r'\g<2>', s, count=1)
open('src-tauri/Cargo.lock','w').write(s)
PY
  ;;
--verify)
  python3 - "$ARG" <<'PY'
import re, sys
NEW = sys.argv[1]
errors = []
package = re.search(r'"version": "([^"]*)"', open('package.json').read()).group(1)
if package != NEW:
    errors.append(f"package.json version {package} != {NEW}")
conf = re.search(r'"version": "([^"]*)"', open('src-tauri/tauri.conf.json').read()).group(1)
if conf != NEW:
    errors.append(f"tauri.conf.json version {conf} != {NEW}")
toml = re.search(r'^version = "([^"]*)"', open('src-tauri/Cargo.toml').read(), re.M).group(1)
if toml != NEW:
    errors.append(f"Cargo.toml version {toml} != {NEW}")
lock = re.search(r'(name = "ripcut"\nversion = ")([^"]*)"', open('src-tauri/Cargo.lock').read()).group(2)
if lock != NEW:
    errors.append(f"Cargo.lock version {lock} != {NEW}")
if errors:
    print('\n'.join(f"version mismatch: {e}" for e in errors))
    sys.exit(1)
PY
  ;;
--verify-tag)
  # the lock version lives in the tagged tree (the bump commit), not in a
  # pre-bump checkout. The verified version goes to stdout; diagnostics
  # go to stderr, so callers capture exactly the version.
  LOCKVER=$(git show "v$ARG:src-tauri/Cargo.lock" \
    | grep -m1 -A1 'name = "ripcut"' \
    | grep '^version' \
    | grep -oE '[0-9]+\.[0-9]+\.[0-9]+') \
    || { echo "verify-tag: cannot read lock version from v$ARG" >&2; exit 1; }
  if [[ "$LOCKVER" != "$ARG" ]]; then
    echo "verify-tag: lock version $LOCKVER != tag v$ARG" >&2
    exit 1
  fi
  echo "$LOCKVER"
  echo "lock version $LOCKVER matches tag v$ARG" >&2
  ;;
*)
  usage
  ;;
esac
