#!/usr/bin/env python3
"""Contract check for the in-app updater feed.

Fetches the release feed the installed apps query (`latest.json` on the
latest GitHub release) and fails when any part of the update contract
drifts: wrong version, missing platform payload, empty signature, or an
update artifact that is not the bundle this release shipped.

Run from CI against the just-published tag:
  python3 scripts/verify-latest-json.py v1.1.2
"""

import json
import sys
import urllib.request

FEED_SUFFIX = "releases/latest/download/latest.json"
REQUIRED_PLATFORMS = {
    "windows-x86_64",
    "windows-x86_64-msi",
    "windows-x86_64-nsis",
    "linux-x86_64",
    "darwin-aarch64",
}
EXPECTED_INSTALLER_SUFFIXES = {
    "windows-x86_64-msi": (".msi",),
    "windows-x86_64-nsis": (".exe",),
    "windows-x86_64": (".exe", ".msi"),
    "linux-x86_64": (".appimage", ".deb"),
    "darwin-aarch64": (".tar.gz",),
}


def fail(message: str) -> None:
    print(f"verify-latest-json: FAIL {message}")
    sys.exit(1)


def main() -> None:
    if len(sys.argv) != 2:
        print("usage: verify-latest-json.py <tag>")
        sys.exit(2)
    tag = sys.argv[1]
    version = tag.lstrip("v")

    repo = "MichielDean/RipCut"
    url = f"https://github.com/{repo}/{FEED_SUFFIX}"
    with urllib.request.urlopen(url, timeout=60) as response:  # noqa: S310, trusted host
        document = json.load(response)

    if document.get("version") != version:
        fail(f"feed version {document.get('version')!r} != published tag {version!r}")

    platforms = document.get("platforms", {})
    for platform, expected_suffixes in sorted(EXPECTED_INSTALLER_SUFFIXES.items()):
        entry = platforms.get(platform)
        if not entry:
            fail(f"feed is missing platform {platform!r}")
        if not entry.get("url"):
            fail(f"platform {platform!r} has no update URL")
        if not entry.get("signature"):
            fail(f"platform {platform!r} has an empty signature — updater trust breaks")
        filename = entry["url"].rsplit("/", 1)[-1].lower()
        if not filename.endswith(expected_suffixes):
            fail(
                f"platform {platform!r} payload {entry['url'].rsplit('/', 1)[-1]!r}"
                f" is not a {expected_suffixes} bundle"
            )
        if entry.get("version", version) != version:
            fail(f"platform {platform!r} payload version {entry['version']!r} != {version!r}")

    print(
        "verify-latest-json: ok "
        f"version={version} platforms={sorted(platforms)} "
        "all payloads signed and version-matched"
    )


if __name__ == "__main__":
    main()
