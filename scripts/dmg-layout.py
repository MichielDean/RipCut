#!/usr/bin/env python3
"""Write Finder view state (.DS_Store) into a tauri-built macOS DMG.

The tauri bundler styles the DMG by scripting Finder from its vendored
create-dmg script, but on CI it passes --skip-jenkins, so the release
DMG ships with no .DS_Store and Finder opens it with the default view
(no branded background, no drag-to-Applications arrow). This rewrites
that file directly, headless, using the values from
src-tauri/tauri.conf.json (bundle > macOS > dmg); the background image
the bundler already embedded under .background/ is referenced in place.

Requires: ds-store (and its mac_alias dependency). Run on the CI
runner after `tauri build`, before the dmg is staged/published.

Usage: dmg-layout.py [--conf path] [--dmg path]
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import subprocess
import sys
import tempfile


def run(cmd: list[str], **kw) -> str:
    p = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if p.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd)} failed:\n{p.stderr or p.stdout}")
    return p.stdout


def attach(dmg: str) -> str:
    out = run(["hdiutil", "attach", "-readwrite", "-noverify", "-noautoopen", dmg])
    # lines end with "<blockdevice>\t<fs>\t/volumes/<name>"
    for line in out.strip().splitlines():
        parts = line.split("\t")
        if len(parts) == 3 and parts[2].startswith("/Volumes/"):
            return parts[2]
    raise RuntimeError(f"could not find mount point in hdiutil attach output:\n{out}")


def detach(volume: str) -> None:
    run(["hdiutil", "detach", "-force", volume])


def build_dsstore(volume: str, conf: dict) -> bytes:
    from ds_store import DSStore
    from mac_alias import Alias

    dmg = conf["bundle"]["macOS"]["dmg"]
    app_name = f"{conf['productName']}.app"
    win_w = int(dmg["windowSize"]["width"])
    win_h = int(dmg["windowSize"]["height"])

    bwsp = {
        "ShowStatusBar": False,
        "WindowBounds": f"{{{{{10}, {60}}}, {{{win_w}, {win_h}}}}}",
        "ContainerShowSidebar": False,
        "PreviewPaneVisibility": False,
        "SidebarWidth": 180,
        "ShowTabView": False,
        "ShowToolbar": False,
        "ShowPathbar": False,
        "ShowSidebar": False,
    }

    icvp: dict = {
        "viewOptionsVersion": 1,
        "backgroundType": 0,
        "backgroundColorRed": 1.0,
        "backgroundColorGreen": 1.0,
        "backgroundColorBlue": 1.0,
        "gridOffsetX": 0.0,
        "gridOffsetY": 0.0,
        "gridSpacing": 100.0,
        "arrangeBy": "none",
        "showIconPreview": False,
        "showItemInfo": False,
        "labelOnBottom": True,
        "textSize": 16.0,
        "iconSize": 128.0,
        "scrollPositionX": 0.0,
        "scrollPositionY": 0.0,
    }

    # the bundler already copied the background image into the volume
    # (create-dmg --background); reference it via an alias record
    bg_dir = os.path.join(volume, ".background")
    background_alias = None
    if os.path.isdir(bg_dir):
        for name in sorted(os.listdir(bg_dir)):
            background_alias = Alias.for_file(os.path.join(bg_dir, name)).to_bytes()
            break
    if background_alias is not None:
        icvp["backgroundType"] = 2
        icvp["backgroundImageAlias"] = background_alias

    path = os.path.join(volume, ".DS_Store")
    with DSStore.open(path, "w+") as store:
        store["."]["vSrn"] = ("long", 1)
        store["."]["bwsp"] = bwsp
        store["."]["icvp"] = icvp
        store["."]["icvl"] = ("type", b"icnv")
        store[app_name]["Iloc"] = (
            int(dmg["appPosition"]["x"]),
            int(dmg["appPosition"]["y"]),
        )
        store["Applications"]["Iloc"] = (
            int(dmg["applicationFolderPosition"]["x"]),
            int(dmg["applicationFolderPosition"]["y"]),
        )

    # read it back and assert the layout round-trips through the store
    with DSStore.open(path, "r+") as check:
        plist = check["."]["icvp"]
        if isinstance(plist, tuple):
            plist = plist[1]
        if plist.get("backgroundType") != 2 or "backgroundImageAlias" not in plist:
            raise RuntimeError("background alias missing from written icvp plist")
        locs = {
            name: check[name]["Iloc"] for name in (app_name, "Applications")
        }
    with open(path, "rb") as f:
        data = f.read()
    if not data or data[:8] != b"\x00\x00\x00\x01Bud1":
        raise RuntimeError("written .DS_Store has an unexpected header")
    print(f".DS_Store written: icvp ok, icon locations {locs}, {len(data)} bytes")
    return data


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--conf", default="src-tauri/tauri.conf.json")
    p.add_argument("--dmg", default=None)
    args = p.parse_args()

    with open(args.conf) as f:
        conf = json.load(f)

    dmg = args.dmg
    if not dmg:
        hits = glob.glob("src-tauri/target/release/bundle/dmg/*.dmg")
        if not hits:
            print("error: no dmg found; pass --dmg", file=sys.stderr)
            return 1
        dmg = hits[0]
    print(f"writing finder layout into {dmg}")

    workdir = tempfile.mkdtemp(prefix="dmg-layout-")
    rw_base = os.path.join(workdir, "rw.dmg")
    out = run(["hdiutil", "convert", dmg, "-format", "UDRW", "-o", rw_base])
    # convert reports the file it wrote on its "created:" line
    created = [
        line.removeprefix("created: ").strip()
        for line in out.splitlines()
        if line.startswith("created: ")
    ]
    rw = created[-1] if created else rw_base + ".dmg"
    if not os.path.isfile(rw):
        raise RuntimeError(f"hdiutil convert did not report a usable path: {out}")

    original = dmg
    volume = None
    try:
        volume = attach(rw)
        build_dsstore(volume, conf)
    finally:
        try:
            detach(volume)
        except Exception as e:  # noqa: BLE001 - best effort on error teardown
            print(f"warning: detach failed: {e}", file=sys.stderr)

    out = os.path.join(workdir, "final.dmg")
    run(["hdiutil", "convert", rw, "-format", "UDZO", "-o", out])
    os.replace(out, original)

    # validate the finished artifact end-to-end: mount the exact file
    # that will be published and confirm .DS_Store is present and parseable
    volume = None
    try:
        volume = attach(original)
        store_path = os.path.join(volume, ".DS_Store")
        if not os.path.isfile(store_path):
            raise RuntimeError("final dmg has no .DS_Store")
        from ds_store import DSStore

        with DSStore.open(store_path, "r+") as check:
            plist = check["."]["icvp"]
            if isinstance(plist, tuple):
                plist = plist[1]
            if plist.get("backgroundType") != 2:
                raise RuntimeError("final dmg .DS_Store lost the background alias")
            check["Applications"]["Iloc"]
        print(f"validated {original}: .DS_Store present and parses after UDZO")
    finally:
        try:
            detach(volume)
        except Exception as e:  # noqa: BLE001 - best effort on error teardown
            print(f"warning: detach failed: {e}", file=sys.stderr)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
