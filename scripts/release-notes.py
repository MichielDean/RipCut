#!/usr/bin/env python3
"""Build user-facing release notes from conventional commits. Usage:
release-notes.py <range>   (e.g. v1.2.2..v1.2.3, or v1.2.3 for first tag)"""
import re
import subprocess
import sys

rng = sys.argv[1]
log = subprocess.run(
    ["git", "log", "--pretty=%s", rng], capture_output=True, text=True
).stdout.splitlines()

sections = {
    "breaking": ("## Breaking changes", []),
    "feat": ("## Features", []),
    "fix": ("## Fixes", []),
}
for subject in log:
    m = re.match(r"^(breaking|feat|fix)(\(([^)]*)\))?:\s*(.+)", subject)
    if not m:
        # docs/ci/test/chore/refactor commits carry no user-facing change;
        # user-visible content of those kinds ships as fix:
        continue
    label = f" ({m.group(3)})" if m.group(3) else ""
    sections[m.group(1)][1].append(f"- {m.group(4)}{label}")

lines = []
for key in ("breaking", "feat", "fix"):
    title, items = sections[key]
    if items:
        lines.append(title)
        lines.extend(items)
        lines.append("")
if not lines:
    lines.append("Maintenance release.")
print("\n".join(lines))
