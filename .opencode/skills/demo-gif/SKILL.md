---
description: Re-record the README demo GIF (screenshots/demo.gif). Use after any
  user-visible bezel or key change that the demo shows — walk direction,
  hotkeys, bezel keys, paste flow — or whenever demo.gif itself needs a
  refresh.
---

# Demo GIF — re-record screenshots/demo.gif

The README demo is a real recording of RipCut on a Windows machine
(`home-win`, reachable by `ssh -o BatchMode=yes home-win`). The scripts and
the narration live here in the skill, not on that machine — deploy them
fresh every run so the skill is the single home. The installed RipCut on
`home-win` is whatever the last release put in `C:\Program Files\RipCut`;
a recording must show the change being demoed, so install a build of the
branch first when the change is unreleased.

## One: get a build with the change onto home-win

1. Confirm the recording machine answers: `ssh -o BatchMode=yes home-win 'dir C:\Users\mokey\ripcut-demo'`.
2. If the change is unreleased, download its Windows CI artifacts and
   install them: stop the running app (`taskkill /F /IM ripcut.exe` and
   `taskkill /F /IM hookdaemon.exe`), copy `ripcut.exe` and
   `hookdaemon.exe` into `C:\Program Files\RipCut\`, then start
   `ripcut.exe` again. Confirm `(Get-Process ripcut).FileVersion` and a
   walk in the new direction prove the right build is running.
3. If the change is already in the installed release, skip to step two.
   Never record old behavior under a caption describing new behavior.

## Two: deploy and adjust the narration

1. `scp` `scripts/demo.ps1`, `scripts/go.ps1` and `scripts/run.cmd` into
   `home-win:C:/Users/mokey/ripcut-demo/`.
2. Edit the narration in `scripts/demo.ps1` first and deploy the edited
   copy. The top half builds the fake editor, caption bar and key overlay
   and never changes; the scripted section between the first
   `Say 'Copying…'` line and `$ff.WaitForExit` is the story. Each caption
   is one `Say` line, each hold one `Wait` number, each key one
   `Copy-Line`/`Tap`/`Open-Chord`/`Close-Chord`. The `Tap $VK.*` codes and
   the `[string][char]0x…` glyph pairs must agree: they key the arrow and
   show its glyph. Copy the whole function list rather than inventing new
   helpers — `demo.ps1` is self-contained by design.

## Three: record

1. Run `powershell -NoProfile -ExecutionPolicy Bypass -File C:\Users\mokey\ripcut-demo\go.ps1`
   over SSH as a background-friendly call (it runs the demo on a scheduled
   task in the desktop session and returns quickly), then wait the story's
   length plus slack (the recipe: launch with `timeout 40`, wait 95 s).
2. `scp` the finished `C:/Users/mokey/ripcut-demo/raw.mp4` to local
   `/tmp/opencode/ripcut-win/` and read the last lines of
   `run.log` — every `Flush` line must show history steps moving (and in
   the direction the captions claim). A missing `recording done` means
   the run died; fix and go again before converting anything.

## Four: convert and review

1. Convert with the palette recipe (keep it: a plain convert balloons the
   file past 4 MB with banding), adjusting only the trim window to the
   new story's length:

   `ffmpeg -ss 2.6 -to <story end> -i raw.mp4 -vf "fps=15,scale=840:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=160:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle" -loop 0 demo.gif`

2. Make one review contact sheet before committing:
   `ffmpeg -i raw.mp4 -vf "fps=1/4,scale=500:-1" f/%02d.png && montage f/*.png -tile 4x -geometry 500x360+2+2 story.png`
   and read `story.png`. Every caption must render, every captioned
   action must show its effect (counter moving, history stepping, paste
   landing), and the bezel glyphs must match the captions. Re-record on
   any mismatch — the GIF is the front page; a frame sheet catches an
   off-direction walk before GitHub does.
3. Copy the finished gif to `screenshots/demo.gif` and to
   `home-win:C:/Users/mokey/ripcut-demo/ripcut-demo-annotated.gif` (the
   on-machine preview copy), commit it on the change's branch, and keep
   the alt text and bezel-keys table in README.md agreeing with what the
   frames show.
