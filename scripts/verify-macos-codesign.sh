#!/bin/bash
# Verify the shipped macOS app carries the release code-signing identity,
# not ad hoc. TCC refuses to attribute the Input Monitoring registration
# (and keys its grants) to ad-hoc cdhashes — this is the regression guard
# that catches builds silently falling back to identity "-".
set -u

APP="$1"
shift || true
TAR="${1:-}"

[ -d "$APP" ] || { echo "error: app bundle not found: $APP" >&2; exit 1; }

check() {
  local target="$1" out
  # verbose=4 or higher is what actually prints the Authority lines
  out=$(codesign -dv --verbose=4 "$target" 2>&1)
  echo "$out"
  if echo "$out" | grep -qi "Signature=adhoc"; then
    echo "error: $target is ad-hoc signed (TCC cannot attribute permissions)" >&2
    exit 1
  fi
  if ! echo "$out" | grep -q "^Authority="; then
    echo "error: $target carries no signing certificate" >&2
    exit 1
  fi
  if ! echo "$out" | grep -q "Authority=RipCut Release"; then
    echo "error: $target is signed with an unexpected identity (expected RipCut Release)" >&2
    exit 1
  fi
  echo "ok: $target signed by RipCut Release"
}

check "$APP"

# the updater artifact ships the app inside a tarball; verify the copy
# users receive through the update feed too
if [ -n "$TAR" ]; then
  [ -f "$TAR" ] || { echo "error: updater tarball not found: $TAR" >&2; exit 1; }
  WORK=$(mktemp -d)
  tar -xzf "$TAR" -C "$WORK"
  INNER=$(find "$WORK" -name "*.app" -maxdepth 3 | head -1)
  check "$INNER"
  rm -rf "$WORK"
fi
