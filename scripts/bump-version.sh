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
  # The apply heredoc fails loudly when a file's version pattern doesn't
  # match: a silent no-op would let release-init tag and publish a
  # release whose files disagree with the tag.
  python3 - "$ARG" <<'PY'
import re, sys
NEW = sys.argv[1]
errors = []

def apply(path, pattern, sub, flags=0):
    s = open(path).read()
    changed, n = re.subn(pattern, sub, s, count=1, flags=flags)
    if n == 0:
        errors.append(f"{path}: version pattern not found")
    open(path, 'w').write(changed)

apply('package.json', r'"version": "[^"]*"', '"version": "' + NEW + '"')
apply('src-tauri/tauri.conf.json', r'"version": "[^"]*"', '"version": "' + NEW + '"')
apply('src-tauri/Cargo.toml', r'^(version = ")[^"]*(")', r'\g<1>' + NEW + r'\g<2>', re.M)
apply('src-tauri/Cargo.lock', r'(name = "ripcut"\nversion = ")[^"]*(")', r'\g<1>' + NEW + r'\g<2>')
if errors:
    print('\n'.join(f"version bump failed: {e}" for e in errors))
    sys.exit(1)
# the v prefix is stripped at the top of the script, so files never carry it
PY
  # the script may run from any cwd: call itself by absolute path
  "$0" --verify "$ARG"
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
