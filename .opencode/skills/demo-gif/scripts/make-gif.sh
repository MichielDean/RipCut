#!/usr/bin/env bash
# Convert a demo recording to the README GIF and a review contact sheet.
# Usage: make-gif.sh raw.mp4 <trim-start> <trim-end> [outdir]
set -euo pipefail
RAW=${1:?usage: make-gif.sh raw.mp4 <trim-start> <trim-end> [outdir]}
SS=${2:?pass trim start, e.g. 2.6}
TO=${3:?pass trim end in seconds of the recording}
OUT=${4:-/tmp/opencode/ripcut-win}
GIF="$OUT/demo.gif"

rm -f "$GIF" "$OUT"/f/*.png
FFPROBE() { ffprobe -v error "$@"; }
DUR=$(FFPROBE -show_entries format=duration -of csv=p=0 "$RAW")
echo "raw duration: $DUR"

ffmpeg -loglevel error -y -ss "$SS" -to "$TO" -i "$RAW" \
  -vf "fps=15,scale=840:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=160:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle" \
  -loop 0 "$GIF"
mkdir -p "$OUT/f"
ffmpeg -loglevel error -y -i "$RAW" -vf "fps=1/4,scale=500:-1" "$OUT/f/%02d.png"
montage "$OUT"/f/*.png -tile 4x -geometry 500x360+2+2 -background '#333' "$OUT/story.png" 2>/dev/null \
  || echo "montage unavailable: build the contact sheet from $OUT/f frames by hand"
ls -la "$GIF"
echo "review $OUT/story.png before committing; copy $GIF to screenshots/demo.gif when it passes"
