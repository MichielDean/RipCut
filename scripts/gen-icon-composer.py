#!/usr/bin/env python3
"""Generate the Icon Composer package (src-tauri/icons/AppIcon.icon).

macOS 26+ (Tahoe and later) auto-generates a dark rendition for apps
that ship only a legacy .icns — selectively, with no opt-out — which
rendered RipCut's brown tile black in Finder dark mode. Shipping an
Icon Composer .icon with an explicit dark variant stops the system
from inventing one: both appearances resolve to the artwork we ship.

This writes one full-canvas layer (the artwork extracted from
icon.icns' largest representation, 512@2x = 1024) and an icon.json
whose dark appearance uses the identical image and fill, per the
product decision to keep the icon the same in light and dark mode.

One-time generator; commit the output. Requires Pillow + icnsutil
(python3 -m pip install pillow icnsutil), run from the repo root:

    python3 scripts/gen-icon-composer.py

Hand-editing the generated icon.json risks actool silently skipping
the Assets.car emission (it can exit 0 with only a warning); if the
document needed manual changes, round-trip it through Icon Composer
and treat "Assets.car exists in the built app" as the only success
signal.
"""

from __future__ import annotations

import json
import os
import struct

CANVAS = 1024
ICONS_DIR = os.path.join("src-tauri", "icons")
OUT_DIR = os.path.join(ICONS_DIR, "AppIcon.icon")

# tile brown (150,87,34) as normalized srgb, used as both fills so the
# background matches the artwork in every appearance
FILL = "srgb:0.58824,0.34118,0.13333,1.00000"


def largest_icns_png(icns_path: str) -> tuple[int, int, bytes]:
    """Extract the largest PNG rendition from an icns (ic10 = 1024)."""
    from icnsutil import IcnsFile

    best = None  # (w, h, png bytes)
    for data in IcnsFile(icns_path).media.values():
        if data[:4] == b"\x89PNG":
            w, h = struct.unpack(">II", data[16:24])
            if best is None or (w, h) > (best[0], best[1]):
                best = (w, h, data)
    if best is None:
        raise RuntimeError(f"no png renditions in {icns_path}")
    return best


def main() -> int:
    icns_path = os.path.join(ICONS_DIR, "icon.icns")
    layer_w, layer_h, layer_png = largest_icns_png(icns_path)
    print(f"largest icns rendition: {layer_w}x{layer_h}")

    assets = os.path.join(OUT_DIR, "Assets")
    os.makedirs(assets, exist_ok=True)
    layer_name = "app-layer.png"
    with open(os.path.join(assets, layer_name), "wb") as f:
        f.write(layer_png)

    doc = {
        "fill-specializations": [{"value": {"solid": FILL}}],
        "groups": [
            {
                "lighting": "individual",
                "specular": False,
                "translucency": {"enabled": False, "value": 0},
                "shadow": {"kind": "none", "opacity": 0},
                "blur-material": None,
                "layers": [
                    {
                        "name": "app",
                        # identical dark variant: the pin that keeps the
                        # system from auto-generating its own dark tile
                        "image-name-specializations": [
                            {"value": layer_name},
                            {"appearance": "dark", "value": layer_name},
                        ],
                        "glass": False,
                        "hidden-specializations": [{"value": False}],
                    }
                ],
            }
        ],
        "supported-platforms": {"squares": "shared"},
    }
    with open(os.path.join(OUT_DIR, "icon.json"), "w") as f:
        json.dump(doc, f, indent=2)
        f.write("\n")

    print(f"wrote {OUT_DIR}/icon.json and Assets/{layer_name} ({layer_w}x{layer_h})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
