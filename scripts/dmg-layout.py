#!/usr/bin/env python3
"""Write Finder view state (.DS_Store) into a tauri-built macOS DMG.

The tauri bundler styles the DMG by scripting Finder from its vendored
create-dmg script, but on CI it passes --skip-jenkins, so the release
DMG ships with no .DS_Store and Finder opens it with the default view
(no branded background, no drag-to-Applications arrow). This rewrites
that file directly, headless, using the values from
src-tauri/tauri.conf.json (bundle > macOS > dmg), where positions are
Finder Iloc icon CENTER points (not top-left corners); the background image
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
import struct
import subprocess
import sys
import time
import tempfile
import zlib


def run(cmd: list[str], **kw) -> str:
    p = subprocess.run(cmd, capture_output=True, text=True, **kw)
    if p.returncode != 0:
        raise RuntimeError(f"{' '.join(cmd)} failed:\n{p.stderr or p.stdout}")
    return p.stdout


def attach(dmg: str, readonly: bool = False) -> str:
    # runner sandboxes intermittently refuse hdiutil attach with
    # "Operation not permitted" and no stderr detail — the same step can
    # pass minutes apart in the same tree. A bounded retry rides the
    # transient refusal out instead of failing the release stage
    options = ["hdiutil", "attach"]
    if readonly:
        options += ["-readonly", "-nobrowse"]
    else:
        options += ["-readwrite", "-noverify", "-noautoopen"]
    out = ""
    for attempt in range(1, 4):
        try:
            out = run(options + [dmg])
            break
        except RuntimeError as e:
            if "Operation not permitted" not in (e.args[0] or ""):
                raise
            print(f"attach attempt {attempt}/3 refused by the sandbox, retrying in 5s: {e}", file=sys.stderr)
            if attempt < 3:
                time.sleep(5)
    else:
        raise RuntimeError("hdiutil attach refused 3/3 times (sandbox)")
    # lines end with "<blockdevice>\t<fs>\t/volumes/<name>"
    for line in out.strip().splitlines():
        parts = line.split("\t")
        if len(parts) == 3 and parts[2].startswith("/Volumes/"):
            return parts[2]
    raise RuntimeError(f"could not find mount point in hdiutil attach output:\n{out}")


def detach(volume: "str | None") -> None:
    """Detach a volume, tolerating 'never attached' on error paths."""
    if volume is None:
        raise RuntimeError("detach: nothing was attached")
    run(["hdiutil", "detach", "-force", volume])


def png_chunks(data: bytes) -> list[tuple[bytes, bytes]]:
    pos = 8
    out = []
    while pos < len(data):
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        kind = data[pos + 4 : pos + 8]
        out.append((kind, data[pos + 8 : pos + 8 + length]))
        pos += 12 + length
    return out


def build_png(chunks: list[tuple[bytes, bytes]]) -> bytes:
    out = b"\x89PNG\r\n\x1a\n"
    for kind, body in chunks:
        out += (
            struct.pack(">I", len(body))
            + kind
            + body
            + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF)
        )
    return out


# pHYs stores pixels per meter; 144 dpi = 144/0.0254
DPI_TO_PPM = lambda dpi: round(dpi / 0.0254)


def ensure_png_dpi(path: str, dpi: int) -> str:
    """Give a png a pHYs chunk so Finder scales it as a retina asset.

    Finder assumes 72 dpi when a png has no pHYs, drawing 2x artwork at
    1:1 (double size). Rewrites only the pHYs chunk; every other byte is
    kept identical. Returns 'ok' when a chunk was added or fixed,
    'present' when the file already carried the exact dpi.
    """
    with open(path, "rb") as f:
        data = f.read()
    chunks = png_chunks(data)
    target = DPI_TO_PPM(dpi)
    for i, (kind, body) in enumerate(chunks):
        if kind == b"pHYs":
            if body == struct.pack(">IIB", target, target, 1):
                return "present"
            chunks[i] = (kind, struct.pack(">IIB", target, target, 1))
            break
    else:
        # pHYs must immediately follow IHDR and precede IDAT
        chunks.insert(1, (b"pHYs", struct.pack(">IIB", target, target, 1)))
    tmp = path + ".tmp"
    with open(tmp, "wb") as f:
        f.write(build_png(chunks))
    os.replace(tmp, path)
    return "ok"


def png_dpi(path: str) -> float | None:
    """Read dpi back from a png's pHYs chunk (None when absent)."""
    with open(path, "rb") as f:
        data = f.read()
    for kind, body in png_chunks(data):
        if kind == b"pHYs":
            x_ppm, _, _ = struct.unpack(">IIB", body[:9])
            return x_ppm * 0.0254
    return None


def build_dsstore(volume: str, conf: dict, bg_dpi: int = 144) -> None:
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
    # (create-dmg --background); give it a pHYs chunk first so Finder
    # renders the 2x artwork at point size (no dpi metadata means Finder
    # assumes 72 dpi and draws it double), then reference it via an
    # alias record
    bg_dir = os.path.join(volume, ".background")
    background_alias = None
    if os.path.isdir(bg_dir):
        for name in sorted(os.listdir(bg_dir)):
            bg_path = os.path.join(bg_dir, name)
            dpi_status = ensure_png_dpi(bg_path, bg_dpi)
            if dpi_status == "ok":
                print(f"background {name}: set dpi {bg_dpi} (pHYs)")
            background_alias = Alias.for_file(bg_path).to_bytes()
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
    if background_alias is not None:
        for name in sorted(os.listdir(bg_dir)):
            got = png_dpi(os.path.join(bg_dir, name))
            if got is None or abs(got - bg_dpi) > 0.5:
                raise RuntimeError(
                    f"background {name} dpi is {got}, expected {bg_dpi}"
                )
    with open(path, "rb") as f:
        data = f.read()
    if not data or data[:8] != b"\x00\x00\x00\x01Bud1":
        raise RuntimeError("written .DS_Store has an unexpected header")
    print(f".DS_Store written: icvp ok, icon locations {locs}, {len(data)} bytes")


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--conf", default="src-tauri/tauri.conf.json")
    p.add_argument("--dmg", default=None)
    p.add_argument(
        "--bg-dpi",
        type=int,
        default=144,
        help="dpi stamped into the background png's pHYs chunk (default 144: "
        "Finder renders the 2x artwork at window point size)",
    )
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
        build_dsstore(volume, conf, args.bg_dpi)
    finally:
        if volume is not None:
            try:
                detach(volume)
            except Exception as e:  # noqa: BLE001 - best effort on error teardown
                print(f"warning: detach failed: {e}", file=sys.stderr)

    out = os.path.join(workdir, "final.dmg")
    run(["hdiutil", "convert", rw, "-format", "UDZO", "-o", out])
    os.replace(out, original)

    # validate the finished artifact end-to-end: mount the exact file
    # that will be published and confirm .DS_Store is present and
    # parseable, and the background carries the retina dpi
    volume = None
    try:
        volume = attach(original, readonly=True)
        store_path = os.path.join(volume, ".DS_Store")
        if not os.path.isfile(store_path):
            raise RuntimeError("final dmg has no .DS_Store")
        from ds_store import DSStore

        # read-only mount: open the store read-only as well
        with DSStore.open(store_path, "r") as check:
            plist = check["."]["icvp"]
            if isinstance(plist, tuple):
                plist = plist[1]
            if plist.get("backgroundType") != 2:
                raise RuntimeError("final dmg .DS_Store lost the background alias")
            check["Applications"]["Iloc"]
        bg_dir = os.path.join(volume, ".background")
        if os.path.isdir(bg_dir):
            for name in sorted(os.listdir(bg_dir)):
                got = png_dpi(os.path.join(bg_dir, name))
                if got is None or abs(got - args.bg_dpi) > 0.5:
                    raise RuntimeError(
                        f"final dmg background {name} dpi is {got}, "
                        f"expected {args.bg_dpi}"
                    )
        print(
            f"validated {original}: .DS_Store present, background at "
            f"{args.bg_dpi} dpi"
        )
    finally:
        if volume is not None:
            try:
                detach(volume)
            except Exception as e:  # noqa: BLE001 - best effort on error teardown
                print(f"warning: detach failed: {e}", file=sys.stderr)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
