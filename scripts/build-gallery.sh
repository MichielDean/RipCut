# Builds an HTML gallery from per-OS screenshot artifacts. Usage:
#   scripts/build-gallery.sh <downloaded-artifacts-dir> > gallery.html
# The directory layout is shots-<os>/<os>/<state>.png.
set -euo pipefail
ROOT="${1:?usage: build-gallery.sh <dir>}"
TITLES="history|search|favorites"

cat <<'HEADER'
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>RipCut preview gallery</title>
<style>
  body { font-family: sans-serif; background: #1b1b1f; color: #eaeaf2; margin: 2rem; }
  h2 { margin-top: 2rem; color: #f0c674; }
  figure { display: inline-block; margin: 0.5rem; text-align: center; }
  img { border: 1px solid #444; border-radius: 6px; max-width: 480px; }
  figcaption { font-size: 0.85rem; color: #9a9aa5; margin-top: 0.3rem; }
  p.desc { font-size: 0.8rem; color: #77777f; margin: 0.2rem 0 0.6rem; max-width: 480px; text-align: left; }
</style>
</head>
<body>
<h1>RipCut real-window previews</h1>
HEADER

for os_dir in "$ROOT"/*; do
  os=$(basename "$os_dir")
  # artifacts arrive as shots-<os>/<os>/...; flatten one level if present
  if [ ! -e "$os_dir/settings.png" ] && [ -d "$os_dir/$os" ]; then
    os_dir="$os_dir/$os"
  fi
  # Prefer the manifest the capture binary writes (real captions and
  # descriptions); fall back to bare filenames when it is missing.
  declare -A CAP=() DESC=()
  if [ -f "$os_dir/manifest.json" ]; then
    while IFS=$'\t' read -r file caption desc; do
      CAP[$file]="$caption"; DESC[$file]="$desc"
    done < <(node -e '
      const fs = require("fs");
      const m = JSON.parse(fs.readFileSync(process.argv[1] + "/manifest.json", "utf8"));
      for (const s of m.shots) console.log([s.file, s.caption, s.description].join("\t"));
    ' "$os_dir")
  fi
  echo "<h2>$os</h2>"
  for png in "$os_dir"/*.png; do
    name=$(basename "$png" .png)
    rel=${png#${ROOT}/}
    caption=${CAP[$name.png]:-$os / $name}
    desc=${DESC[$name.png]:-}
    echo "<figure><a href=\"$rel\"><img src=\"$rel\" width=\"480\" alt=\"$caption\"></a>"
    echo "<figcaption>$caption</figcaption>"
    [ -n "$desc" ] && echo "<p class='desc'>$desc</p>"
    echo "</figure>"
  done
  unset CAP DESC
done

echo "</body></html>"
