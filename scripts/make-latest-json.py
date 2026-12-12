#!/usr/bin/env python3
"""Generate the tauri updater feed (latest.json) from the promoted,
signed bundle artifacts. Usage: make-latest-json.py <tag> <bundles-dir>"""
import json, sys, pathlib, urllib.request

TAG = sys.argv[1]
BUNDLES = sys.argv[2]
BASE = f"https://github.com/MichielDean/RipCut/releases/download/{TAG}"

# platform key -> (artifact fragment, sig suffix)
# the dmg is a manual download, not an updater target (it carries no
# signature) - the macOS updater downloads the app.tar.gz
MAP = {
    "darwin-aarch64": "app.tar.gz",
    "linux-x86_64": "AppImage",
    "linux-x86_64-appimage": "AppImage",
    "linux-x86_64-deb": "deb",
    "windows-x86_64": "exe",
    "windows-x86_64-msi": "msi",
    "windows-x86_64-nsis": "exe",
}

def find(fragment):
    hits = [p for p in pathlib.Path(BUNDLES).rglob("*" + fragment) if ".sig" not in p.name]
    hits.sort(key=lambda p: len(p.name))
    return hits[0] if hits else None

platforms = {}
for key, fragment in MAP.items():
    artifact = find(fragment)
    if artifact is None:
        continue
    sig = artifact.with_name(artifact.name + ".sig")
    if not sig.exists():
        continue
    platforms[key] = {
        "signature": sig.read_text().strip(),
        "url": f"{BASE}/{artifact.name}",
    }

notes = f"RipCut {TAG}"
feed = {
    "version": TAG.lstrip("v"),
    "notes": notes,
    "pub_date": __import__("datetime").datetime.now(__import__("datetime").timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ"),
    "platforms": platforms,
}
open("latest.json", "w").write(json.dumps(feed, indent=1))
missing = set(MAP) - set(platforms)
if missing:
    print("latest.json: missing platform artifacts:", sorted(missing))
    sys.exit(1)
print("latest.json generated:", list(platforms.keys()))
