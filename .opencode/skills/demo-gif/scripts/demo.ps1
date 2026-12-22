# RipCut demo recorder: runs inside the interactive desktop session.
# Builds its own backdrop, editor and key overlay, injects real keys with
# SendInput, and records the primary monitor (above the taskbar) to MP4.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices;
public class DemoKeys {
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  public static string Fg() { var sb = new System.Text.StringBuilder(256); GetWindowText(GetForegroundWindow(), sb, 256); return sb.ToString(); }

  [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public InputUnion u; }
  [StructLayout(LayoutKind.Explicit)] struct InputUnion { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; [FieldOffset(0)] public long pad; }
  [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx; public int dy; public uint mouseData; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
  [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] p, int size);
  [DllImport("user32.dll")] static extern uint MapVirtualKey(uint code, uint type);
  static void Send(ushort vk, bool up) {
    var input = new INPUT { type = 1 };
    input.u.ki.wVk = vk;
    input.u.ki.wScan = (ushort)MapVirtualKey(vk, 0);
    if (up) input.u.ki.dwFlags = 0x0002;
    var arr = new INPUT[1]; arr[0] = input;
    for (int attempt = 0; attempt < 8; attempt++) {
      if (SendInput(1, arr, Marshal.SizeOf(typeof(INPUT))) == 1) return;
      System.Threading.Thread.Sleep(120 + attempt * 60);
    }
    throw new InvalidOperationException("sendinput delivered 0/1 for vk " + vk);
  }
  public static void Down(ushort vk) { Send(vk, false); }
  public static void Up(ushort vk) { Send(vk, true); }
  public static void Tap(ushort vk) { Send(vk, false); System.Threading.Thread.Sleep(40); Send(vk, true); }
}
"@

$Out = 'C:\Users\mokey\ripcut-demo'
$VK = @{ Ctrl = 0x11; Shift = 0x10; V = 0x56; C = 0x43; Home = 0x24; End = 0x23; Left = 0x25; Right = 0x27; Down = 0x28; Enter = 0x0D; Two = 0x32 }

function Col($hex) { $h = $hex.TrimStart('#'); [System.Drawing.Color]::FromArgb(255, [Convert]::ToInt32($h.Substring(0,2),16), [Convert]::ToInt32($h.Substring(2,2),16), [Convert]::ToInt32($h.Substring(4,2),16)) }
# ── colors and fonts ────────────────────────────────────────────────
$C = @{ bg = '#0B0B0F'; panel = '#1E1F29'; bar = '#282A36'; fg = '#F8F8F2'; dim = '#6272A4'; accent = '#FF79C6'; lit = '#E8A33D'; pill = '#2A2A34'; pillFg = '#B9B9C6' }
$mono = New-Object System.Drawing.Font('Consolas', 17, [System.Drawing.FontStyle]::Regular)
$ui = New-Object System.Drawing.Font('Segoe UI', 13, [System.Drawing.FontStyle]::Regular)
$uiBold = New-Object System.Drawing.Font('Segoe UI', 13, [System.Drawing.FontStyle]::Bold)
$uiSmall = New-Object System.Drawing.Font('Segoe UI', 11, [System.Drawing.FontStyle]::Regular)
$keyFont = New-Object System.Drawing.Font('Consolas', 19, [System.Drawing.FontStyle]::Bold)

function Label($parent, $text, $font, $fg, $bg) {
  $l = New-Object System.Windows.Forms.Label
  $l.Text = $text; $l.Font = $font; $l.ForeColor = (Col $fg); $l.BackColor = (Col $bg)
  $l.AutoSize = $false; $l.Parent = $parent
  return $l
}

# ── backdrop: covers the whole primary monitor ──────────────────────
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$backdrop = New-Object System.Windows.Forms.Form
$backdrop.FormBorderStyle = 'None'; $backdrop.ShowInTaskbar = $false; $backdrop.Bounds = $screen
$backdrop.BackColor = (Col $C.bg); $backdrop.Text = 'DemoBackdrop'
$backdrop.StartPosition = 'Manual'

# ── editor: a code-editor window with a release script open ─────────
$EW = 1240; $EH = 780
$EX = [int](($screen.Width - $EW) / 2); $EY = 250
$editor = New-Object System.Windows.Forms.Form
$editor.FormBorderStyle = 'None'; $editor.ShowInTaskbar = $false; $editor.StartPosition = 'Manual'
$editor.Bounds = New-Object System.Drawing.Rectangle($EX, $EY, $EW, $EH)
$editor.BackColor = (Col $C.panel); $editor.Text = 'DemoEditor'

$bar = New-Object System.Windows.Forms.Panel
$bar.Size = New-Object System.Drawing.Size($EW, 52); $bar.Location = New-Object System.Drawing.Point(0, 0)
$bar.BackColor = (Col $C.bar); $bar.Parent = $editor
$dots = Label $bar ([char]0x25CF + '  ' + [char]0x25CF + '  ' + [char]0x25CF) $ui $C.fg $C.bar
$dots.Location = New-Object System.Drawing.Point(22, 8); $dots.Size = New-Object System.Drawing.Size(160, 36)
$fname = Label $bar 'release.sh' $ui $C.fg $C.bar; $fname.Location = New-Object System.Drawing.Point(150, 11); $fname.Size = New-Object System.Drawing.Size(300, 34)
$folder = Label $bar 'ripcut \ scripts' $ui $C.accent $C.bar; $folder.Location = New-Object System.Drawing.Point(($EW - 300), 11); $folder.Size = New-Object System.Drawing.Size(260, 34); $folder.TextAlign = 'MiddleRight'

$body = New-Object System.Windows.Forms.Panel
$body.Location = New-Object System.Drawing.Point(0, 52); $body.Size = New-Object System.Drawing.Size($EW, ($EH - 52))
$body.BackColor = (Col $C.panel); $body.Parent = $editor

$lines = @(
  '#!/usr/bin/env bash',
  'set -euo pipefail',
  '',
  'cargo build --release --locked',
  'npm run build',
  'codesign --sign "Developer ID" dist/RipCut.app',
  'git push origin v$VERSION',
  '',
  'gh release create "v$VERSION" --notes-file notes.md'
)
$gutter = New-Object System.Windows.Forms.RichTextBox
$gutter.BorderStyle = 'None'; $gutter.Font = $mono; $gutter.ReadOnly = $true; $gutter.BackColor = (Col $C.panel); $gutter.ForeColor = (Col $C.dim)
$gutter.Location = New-Object System.Drawing.Point(20, 14); $gutter.Size = New-Object System.Drawing.Size(90, ($body.Height - 28))
$gutter.Parent = $body; $gutter.Text = ''; $gutter.ScrollBars = 'None'; $gutter.TabStop = $false
function Gutter-Text($n) { ((1..$n | ForEach-Object { "$_" + [char]0x2029 }) -join '') }
$gutter.RightMargin = 60
$text = New-Object System.Windows.Forms.RichTextBox
$text.BorderStyle = 'None'; $text.Font = $mono
$text.BackColor = (Col $C.panel); $text.ForeColor = (Col $C.fg); $text.ReadOnly = $false; $text.WordWrap = $false; $text.ShortcutsEnabled = $true
$text.ScrollBars = 'None'
$text.Location = New-Object System.Drawing.Point(118, 14); $text.Size = New-Object System.Drawing.Size(($EW - 160), ($body.Height - 28))
$text.Parent = $body
$text.Text = (($lines -join "`r`n") + "`r`n")
$gutter.Text = Gutter-Text 9
$script:gutterBase = $lines.Count

# ── narration bar: bottom center caption ────────────────────────────
$OW = 1500; $OH = 130
$overlay = New-Object System.Windows.Forms.Form
$overlay.FormBorderStyle = 'None'; $overlay.ShowInTaskbar = $false; $overlay.StartPosition = 'Manual'
$overlay.TopMost = $true; $overlay.BackColor = (Col '#14141A'); $overlay.Text = 'DemoKeys'
$overlay.Bounds = New-Object System.Drawing.Rectangle([int](($screen.Width - $OW) / 2), ($screen.Height - 300), $OW, $OH)
function Say($line) {
  $cap.Text = $line
  $script:overlay.Refresh()
  [System.Windows.Forms.Application]::DoEvents()
}
$cap = New-Object System.Windows.Forms.Label
$cap.AutoSize = $false; $cap.Text = ''; $cap.Font = New-Object System.Drawing.Font('Segoe UI', 26, [System.Drawing.FontStyle]::Bold)
$cap.ForeColor = (Col '#FFFFFF'); $cap.BackColor = (Col '#14141A')
$cap.TextAlign = 'MiddleCenter'; $cap.Dock = 'Fill'; $cap.Parent = $overlay
Say ''
function Pump { [System.Windows.Forms.Application]::DoEvents() }
function Wait($ms) { $sw = [System.Diagnostics.Stopwatch]::StartNew(); while ($sw.ElapsedMilliseconds -lt $ms) { Pump; Start-Sleep -Milliseconds 30 } }
function Flush($label) {
  $t = ($text.Text -replace "`r", '')
  Set-Content -Path "$Out\buffer.txt" -Value $t -NoNewline
  "--- $label : " + (($t -split "`n" | Where-Object { $_ } | Select-Object -Last 3) -join ' | ')
}

# ── actions ─────────────────────────────────────────────────────────
function Focus-Editor { $editor.Activate(); $text.Focus() | Out-Null; Wait 150 }
function Tap($vk, $label) { [DemoKeys]::Tap($vk); Wait 220 }
function Copy-Line($n) {
  $sk = [System.Windows.Forms.SendKeys]
  $sk::SendWait('^{HOME}'); for ($i2 = 1; $i2 -lt $n; $i2++) { $sk::SendWait('{DOWN}') }; $sk::SendWait('{HOME}'); Wait 250
  $sk::SendWait('+{END}'); Wait 900; Wait 300
  $sk::SendWait('^c'); Wait 700; Wait 900
  $cb = ''; try { $cb = (Get-Clipboard -Raw) } catch { $cb = '<unreadable>' }
}
function To-End { [System.Windows.Forms.SendKeys]::SendWait('^{END}') }
function Open-Chord {
  [DemoKeys]::Down($VK.Ctrl); [DemoKeys]::Down($VK.Shift); Wait 350
  [DemoKeys]::Tap($VK.V); Wait 2400
}
function Close-Chord { [DemoKeys]::Up($VK.Shift); [DemoKeys]::Up($VK.Ctrl) }

$rec = Join-Path $Out 'record.ps1'
Set-Content -Path "$Out\buffer.txt" -Value '' -NoNewline
Remove-Item "$Out\raw.mp4" -ErrorAction SilentlyContinue

$backdrop.Show(); $backdrop.Activate() | Out-Null
$editor.Show(); $editor.Activate() | Out-Null
$overlay.Show($backdrop); $overlay.TopMost = $true
Focus-Editor
function Paint-Colors {
  foreach ($needle in '#!/usr/bin/env bash', 'set -euo pipefail') {
    $at = $text.Text.IndexOf($needle); if ($at -ge 0) { $text.Select($at, $needle.Length); $text.SelectionColor = (Col '#8BE9FD') }
  }
  $at = $text.Text.IndexOf('gh release create'); if ($at -ge 0) { $text.Select($at, 11); $text.SelectionColor = (Col '#50FA7B') }
  $at = $text.Text.IndexOf('npm run build'); if ($at -ge 0) { $text.Select($at, 3); $text.SelectionColor = (Col '#50FA7B') }
  $text.Select(0, 0)
}
try { Paint-Colors } catch { 'paint: ' + $_ }
[System.Windows.Forms.SendKeys]::SendWait('{ESC}'); Wait 400; [System.Windows.Forms.SendKeys]::SendWait('{ESC}'); Wait 1200

$ffArgs = @('-loglevel', 'error', '-y', '-f', 'gdigrab', '-framerate', '20', '-offset_x', '970', '-offset_y', '190',
  '-video_size', '1500x1080', '-i', 'desktop',
  '-c:v', 'libx264', '-preset', 'ultrafast', '-t', '60', '-crf', '16', '-pix_fmt', 'yuv444p', "$Out\raw.mp4")
$ff = Start-Process -FilePath "$Out\ffmpeg.exe" -ArgumentList $ffArgs -PassThru -WindowStyle Hidden
Wait 2500
Say 'Copying — every copy lands in history'

Say 'Here is a release script in a code editor'
To-End; Tap $VK.Enter ''; Tap $VK.Enter ''; Wait 1500

Say 'Copy the release command — it lands in RipCut history'
Copy-Line 9; Wait 300; To-End; Tap $VK.Enter ''; Wait 400
Say 'Copy the codesign step — history grows'
Copy-Line 6; Wait 300; To-End; Tap $VK.Enter ''; Wait 400
Say 'Copy the build step — history grows again'
Copy-Line 4; Wait 300; To-End; Wait 1200
Say 'The newest copy always sits on top'
Wait 1600

Say 'Hold Ctrl+Shift and tap V — the bezel appears'
Open-Chord
Wait 1300
Say 'Right arrow steps back one item'
Tap $VK.Right ([string][char]0x2192); Wait 1700
Say '…and another step to reach an older copy'
Tap $VK.Left ([string][char]0x2190); Wait 1700
Say 'Release the chord — RipCut pastes what is selected'
Close-Chord; Wait 2600; Flush 'chord 1'; Tap $VK.Enter ''; Wait 500
Say 'The paste landed in the editor'
Wait 1800

Say 'Copy once more — history keeps growing'
Copy-Line 5; Wait 300; To-End; Wait 1200

Say 'Chord again: Ctrl+Shift, then V'
Open-Chord
Wait 1300
Say 'Two steps back…'
Tap $VK.Right ([string][char]0x2192); Wait 1500
Tap $VK.Right ([string][char]0x2192); Wait 1500
Say '…release — pasted'
Close-Chord; Wait 2600; Flush 'chord 2'; Tap $VK.Enter ''; Wait 500
Say 'RipCut — your clipboard history, one chord away'
Wait 3000
$ff.WaitForExit(70000) | Out-Null; Wait 300
$overlay.Close(); $editor.Close(); $backdrop.Close()
[System.Windows.Forms.SendKeys]::SendWait('{ESC}'); Wait 400
'recording done'
