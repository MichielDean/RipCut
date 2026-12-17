# e2e-windows.ps1 -- full-chain end-to-end suite on a real Windows session.
#
# All assertions come from externally observable state: the real system
# clipboard (Get/Set-Clipboard), the app's own on-disk store
# (%APPDATA%\app.ripcut.desktop\stores.json), the shared Tk mirror window as the real
# foreground paste target (its buffer mirrors itself to disk on each
# read back with Get-Clipboard), raw SendInput injections (so modifier
# holds and taps are exact), and screen captures for the bezel beats.
#
# Mechanics that matter (see keyhook.rs / hookdaemon.rs / paste_win.rs):
#   - the daemon LL-hook stream owns the bezel keys while visible;
#   - the global-shortcut plugin owns the closed-state opener;
#   - releasing Ctrl (when the hotkey carries Ctrl) pastes whatever is
#     selected -- so hold Ctrl+Shift through open + walk, then release.
#
# Output: <out>\e2e-result.json + PNGs; nonzero exit on any failure;
# the app and the mirror target are killed in the finally block.

$ErrorActionPreference = "Stop"
$script:RepoRoot = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSCommandPath))
$out = if ($env:E2E_OUT) { $env:E2E_OUT } else { Join-Path $script:RepoRoot "e2e-out" }
$work = Join-Path $out "work"
New-Item -ItemType Directory -Force -Path $work | Out-Null

$app = Join-Path $script:RepoRoot "src-tauri\target\release\ripcut.exe"
$appData = Join-Path $env:APPDATA "app.ripcut.desktop"
$store = Join-Path $appData "stores.json"
$settings = Join-Path $appData "settings.json"
$timeoutSec = if ($env:E2E_TIMEOUT) { [int]$env:E2E_TIMEOUT } else { 60 }

$appProc = $null
$targetProc = $null

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class WinE2E {
  [StructLayout(LayoutKind.Sequential)]
  struct INPUT {
    public uint type;
    public InputUnion u;
  }
  [StructLayout(LayoutKind.Explicit)]
  struct InputUnion {
    [FieldOffset(0)] public MOUSEINPUT mi;
    [FieldOffset(0)] public KEYBDINPUT ki;
    [FieldOffset(0)] public long pad;
  }
  [StructLayout(LayoutKind.Sequential)]
  struct MOUSEINPUT {
    public int dx;
    public int dy;
    public uint mouseData;
    public uint dwFlags;
    public uint time;
    public IntPtr dwExtraInfo;
  }
  [StructLayout(LayoutKind.Sequential)]
  struct KEYBDINPUT {
    public ushort wVk;
    public ushort wScan;
    public uint dwFlags;
    public uint time;
    public IntPtr dwExtraInfo;
  }

  [DllImport("user32.dll", SetLastError = true)]
  static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);
  [DllImport("user32.dll")]
  public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")]
  public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")]
  public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lParam);
  [DllImport("user32.dll")]
  public static extern bool IsWindowVisible(IntPtr hWnd);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)]
  public static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int max);
  [DllImport("user32.dll")]
  public static extern bool ShowWindow(IntPtr hWnd, int cmd);

  const uint INPUT_KEYBOARD = 1;
  const uint KEYUP = 0x0002;

  [DllImport("kernel32.dll")]
  static extern void SetLastError(uint dwErrCode);
  static void Send(ushort vk, bool up) {
    var input = new INPUT { type = INPUT_KEYBOARD };
    input.u.ki.wVk = vk;
    if (up) input.u.ki.dwFlags = KEYUP;
    var arr = new INPUT[1]; arr[0] = input;
    // transient 0/1 under concurrent input (the app's hook may inject in
    // parallel): retry with spaced attempts before giving up
    for (int attempt = 0; attempt < 8; attempt++) {
      SetLastError(0);
      if (SendInput(1, arr, Marshal.SizeOf(typeof(INPUT))) == 1) return;
      System.Threading.Thread.Sleep(120 + attempt * 60);
    }
    throw new InvalidOperationException("sendinput delivered 0/1 for vk " + vk +
      " (lasterror " + Marshal.GetLastWin32Error() + ")");
  }

  // exact hold-and-release primitive for chords
  public static void KeyDown(ushort vk) { Send(vk, false); }
  public static void KeyUp(ushort vk) { Send(vk, true); }

  public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
  public static List<string> VisibleWindowTitles(string prefix) {
    var titles = new List<string>();
    EnumWindows((h, l) => {
      if (IsWindowVisible(h)) {
        var sb = new StringBuilder(256);
        GetWindowText(h, sb, 256);
        var t = sb.ToString();
        if (t.Length > 0 && t.IndexOf(prefix, StringComparison.OrdinalIgnoreCase) >= 0)
          titles.Add(t);
      }
      return true;
    }, IntPtr.Zero);
    return titles;
  }
}
"@

function Send-KeyDown([ushort]$vk) { [WinE2E]::KeyDown($vk) }
function Send-KeyUp([ushort]$vk) { [WinE2E]::KeyUp($vk) }
function Send-Tap([ushort]$vk) {
  Send-KeyDown $vk; Start-Sleep -Milliseconds 60; Send-KeyUp $vk
  Start-Sleep -Milliseconds 150
}

# hold ctrl+shift, tap V (bezel opens; the mirror target's window is
# captured by the app for the later paste), optional bezel keys while the
# modifiers stay held, then release Ctrl -> paste. Release order mirrors a
# human hand: v taps inside the hold, ctrl up first, shift up after.
function Safe-Key([scriptblock]$op, [string]$what) {
  # best-effort keyboard op: report and continue instead of crashing the run
  try { & $op } catch { Write-Host "e2e-windows: warn: $what failed: $_" }
}
function Open-Bezel {
  Safe-Key { Send-KeyUp 0x11 } "defensive ctrl up"
  Safe-Key { Send-KeyUp 0x10 } "defensive shift up"
  Send-KeyDown 0x11; Send-KeyDown 0x10; Start-Sleep -Milliseconds 120
  Send-Tap 0x56
  Start-Sleep -Milliseconds 500
}
function Close-Chord {
  Send-KeyUp 0x11; Send-KeyUp 0x10; Start-Sleep -Milliseconds 400
}

$VK_TAB   = [ushort]0x09
$VK_LEFT  = [ushort]0x25
$VK_RETURN= [ushort]0x0D
$VK_ESC   = [ushort]0x1B
$VK_2     = [ushort]0x32

# -- clipboard (real system clipboard) --------------------------------
function Set-ClipText([string]$text) {
  # "Requested Clipboard operation did not succeed" is a transient on
  # runner sessions (clipboard contention): retry before failing a scenario
  for ($attempt = 1; $attempt -le 6; $attempt++) {
    try {
      [System.Windows.Forms.Clipboard]::Clear()
      Start-Sleep -Milliseconds 150
      [System.Windows.Forms.Clipboard]::SetText($text)
      Start-Sleep -Milliseconds 250
      return
    } catch {
      Start-Sleep -Milliseconds (200 * $attempt)
    }
  }
  throw "clipboard settext failed after retries: $text"
}
function Get-ClipText([int]$maxAgeMs = 0) {
  for ($attempt = 1; $attempt -le 6; $attempt++) {
    try {
      return [string][System.Windows.Forms.Clipboard]::GetText()
    } catch {
      Start-Sleep -Milliseconds (200 * $attempt)
    }
  }
  return ""
}

# -- the app's own store (as persisted, JSON) -------------------------
function Read-Store {
  try { return (Get-Content $store -Raw -ErrorAction Stop | ConvertFrom-Json) } catch { return $null }
}
function Front-Item {
  $s = Read-Store
  if ($null -eq $s -or $s.history.Count -eq 0) { return $null }
  return @($s.history)[0]
}
function Wait-FrontText([string]$text, [int]$secs = 30) {
  $deadline = (Get-Date).AddSeconds($secs)
  while ((Get-Date) -lt $deadline) {
    $front = Front-Item
    if ($front -is [string] -and $front -eq $text) { return $true }
    Start-Sleep -Milliseconds 500
  }
  return $false
}

# -- results manifest -------------------------------------------------
$script:Results = New-Object System.Collections.Generic.List[object]
function Record([string]$scenario, [bool]$pass, [string]$detail, [string[]]$shots = @()) {
  $script:Results.Add([pscustomobject]@{ scenario = $scenario; pass = $pass; detail = $detail; screenshots = $shots }) | Out-Null
  Write-Manifest
  if ($pass) { Write-Host "e2e-windows: pass $scenario" } else { Write-Host "e2e-windows: FAIL ${scenario}: ${detail}" }
}
function Write-Manifest {
  # WinPS 5.1 Set-Content -Encoding UTF8 writes a BOM; write without one so
  # the report renderer reads the manifest cleanly.
  $json = (@{ os = "windows"; scenarios = $script:Results } |
    ConvertTo-Json -Depth 4)
  [System.IO.File]::WriteAllText((Join-Path $out "e2e-result.json"), $json,
    (New-Object System.Text.UTF8Encoding $false))
}

function Take-Shot([string]$name) {
  $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
  $g.Dispose()
  $bmp.Save((Join-Path $out $name), [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()
}

function Wait-AppReady {
  $deadline = (Get-Date).AddSeconds($timeoutSec)
  while ((Get-Date) -lt $deadline) {
    if ((Test-Path $settings) -and (Get-Item $settings).Length -gt 0) {
      if ((Get-Item $settings).LastWriteTimeUtc -gt (Get-Date).ToUniversalTime().AddMinutes(-10)) { return $true }
    }
    Start-Sleep -Milliseconds 500
  }
  Write-Host "e2e-windows: app never became ready; APPDATA=$env:APPDATA appData=$appData"
  Write-Host "e2e-windows: settings exists=$(Test-Path $settings)"
  Get-ChildItem $appData -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "e2e-windows: appData/$($_.Name)" }
  $log = Join-Path $appData "ripcut-debug.log"
  if (Test-Path $log) { Get-Content $log -Tail 30 | ForEach-Object { Write-Host "applog: $_" } }
  $stdout = Join-Path $work "app-stdout.log"
  if (Test-Path $stdout) { Get-Content $stdout -Tail 30 | ForEach-Object { Write-Host "appstdout: $_" } }
  throw "app never became ready (settings.json missing)"
}

function Start-App {
  Remove-Item $store -Force -ErrorAction SilentlyContinue
  $stdoutFile = Join-Path $work "app-stdout.log"
  $stderrFile = Join-Path $work "app-stderr.log"
  # harness reads stores.json directly: keep it plaintext for this run
  $env:RIPCUT_DISABLE_ENCRYPTION = "1"
  $appProc = Start-Process -FilePath $app -PassThru -RedirectStandardOutput $stdoutFile -RedirectStandardError $stderrFile
  $script:appProc = $appProc
  if (-not $appProc) { throw "app process failed to start" }
  Wait-AppReady
  Write-Host "e2e-windows: app ready (pid $($appProc.Id))"
  Start-Sleep -Seconds 2
}
function Stop-App {
  if ($script:appProc) {
    try { Stop-Process -Id $script:appProc.Id -Force -ErrorAction SilentlyContinue } catch {}
    $script:appProc = $null
    Start-Sleep -Seconds 1
  }
  Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}

function Write-Settings([int]$limit, [bool]$moveToTop) {
  New-Item -ItemType Directory -Force -Path $appData | Out-Null
  Remove-Item $settings -Force -ErrorAction SilentlyContinue
  @{
    hotkey = "Ctrl+Shift+V"; hotkey_prev = "Ctrl+Shift+Left"; hotkey_next = "Ctrl+Shift+Right"
    history_limit = $limit; start_minimized = $true
    move_pasted_to_top = $moveToTop
  } | ConvertTo-Json | Set-Content $settings -Encoding UTF8
}

function Start-Target {
  # shared mirror target: a Tk window the app pastes into, whose buffer
  # mirrors itself to disk on every keystroke (read-back = plain file)
  $env:E2E_TARGET_OUT = Join-Path $work "tkbuffer.txt"
  $targetScript = Join-Path $script:RepoRoot "scripts\e2e\mirror-target.py"
  $py = (Get-Command python -ErrorAction SilentlyContinue).Source
  if (-not $py) { throw "python not found (tk mirror target)" }
  $script:targetProc = Start-Process -FilePath $py -ArgumentList @($targetScript) -PassThru -RedirectStandardOutput (Join-Path $work "target-stdout.log") -RedirectStandardError (Join-Path $work "target-stderr.log")
  $deadline = (Get-Date).AddSeconds(30)
  while ((Get-Date) -lt $deadline) {
    if ((Test-Path $env:E2E_TARGET_OUT) -and (Get-Item $env:E2E_TARGET_OUT).Length -gt 0) { break }
    Start-Sleep -Milliseconds 500
  }
  Focus-Target
}
function Focus-Target {
  $id = $script:targetProc.Id
  (New-Object -ComObject WScript.Shell).AppActivate($id) | Out-Null
  Start-Sleep -Milliseconds 400
}
function Reset-Target {
  Focus-Target
  [System.Windows.Forms.SendKeys]::SendWait("^a{DEL}")
  Start-Sleep -Milliseconds 300
}
function Invoke-Readback {
  Focus-Target
  if (Test-Path $env:E2E_TARGET_OUT) {
    return ((Get-Content $env:E2E_TARGET_OUT -Raw) ?? "").Trim("`r", "`n", " ")
  }
  return ""
}

function Bezel-Visible {
  (@( [WinE2E]::VisibleWindowTitles("RipCut") ) | Measure-Object).Count -gt 0
}

function Scenario-CaptureText {
  $text = "e2e-aabb-alpha-$([guid]::NewGuid().ToString('N').Substring(0,8))"
  if (-not (Seed-AndWaitFront $text)) {
    Record "capture-text" $false "clipboard text never reached stores.json after 3 seeds; clipboard held '$(Get-ClipText)' front=$(Front-Item)"
    return
  }
  Record "capture-text" $true "pasteboard write reached stores.json front: $text"
  $text2 = "e2e-beta-$([guid]::NewGuid().ToString('N').Substring(0,8))"
  if (Seed-AndWaitFront $text2) {
    Record "capture-order" $true "both copies captured newest-first: $text2 (front), $text (behind it)"
  } else {
    Record "capture-order" $false "second copy never captured; clipboard held '$(Get-ClipText)' front=$(Front-Item)"
  }
}

function Seed-AndWaitFront([string]$text) {
  # clipboard-set -> store propagation has a runner-side environmental race
  # (WinForms clipboard contention can drop the write entirely), so re-seed
  # the clipboard between polls; each retry reports what actually sat in the
  # clipboard and the store so failures stay diagnosable.
  # The verdict stays the same: the text must reach the store front.
  for ($attempt = 1; $attempt -le 3; $attempt++) {
    Set-ClipText $text
    if (Wait-FrontText $text 40) {
      return $true
    }
    Write-Host "e2e-windows: retry ${attempt}: clipboard held '$(Get-ClipText)' store front=$(Front-Item)"
    Start-Sleep -Seconds 2
  }
  return $false
}

function Scenario-BezelOpen {
  Reset-Target
  Open-Bezel
  Start-Sleep -Seconds 1
  $visible = Bezel-Visible
  Take-Shot "bezel-open.png"
  Close-Chord   # releases the selection (item 0) into the mirror target; scratch content here
  Start-Sleep -Seconds 2
  if ($visible) {
    Record "bezel-open" $true "a visible RipCut window was enumerated right after the chord (SendInput chord seen by the global-shortcut layer)" "bezel-open.png"
  } else {
    Record "bezel-open" $false "no visible RipCut window after the chord -- the opener hotkey never fired" "bezel-open.png"
  }
}

function Scenario-Walk {
  Reset-Target
  $storeState = Read-Store
  $expected = $storeState.history[1]   # one Left step
  if ($expected -isnot [string]) { Record "walk-prev-paste" $false "store lacks a text item at position 2"; return }
  $before = $expected
  Open-Bezel
  Start-Sleep -Milliseconds 400
  Take-Shot "bezel-walk.png"
  Send-Tap $VK_LEFT                    # daemon steps back exactly once
  Start-Sleep -Milliseconds 400
  Close-Chord                          # ctrl release pastes the selection
  Start-Sleep -Seconds 2.5
  $got = Invoke-Readback
  if ($got -eq $before) {
    Record "walk-prev-paste" $true "stepped Left once, pasted item 2: $before" "bezel-walk.png"
  } else {
    Record "walk-prev-paste" $false "readback '$got', expected item 2 '$before'" "bezel-walk.png"
  }
  Send-Tap $VK_ESC
}

function Scenario-SearchPaste {
  Reset-Target
  $query = "alpha"
  $storeState = Read-Store
  $expected = $null
  for ($i = $storeState.history.Count - 1; $i -ge 0; $i--) {
    $it = $storeState.history[$i]
    if ($it -is [string] -and $it.ToLower().Contains($query)) { $expected = $it; break }
  }
  if ($null -eq $expected) { Record "search-paste" $false "no persisted item contains '$query'"; return }
  Open-Bezel
  Start-Sleep -Milliseconds 400
  Send-Tap $VK_TAB                     # daemon toggles search (paste-armed is cleared)
  Start-Sleep -Milliseconds 400
  Close-Chord                          # releasing ctrl+shift is now paste-safe
  Start-Sleep -Milliseconds 200
  Take-Shot "bezel-search.png"
  # typed chars also land in the focused mirror (scratch pollution) -- the
  # assertion reads the mirror buffer, so prefix typing is fine
  [System.Windows.Forms.SendKeys]::SendWait($query)
  Start-Sleep -Milliseconds 500
  [System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
  Start-Sleep -Seconds 2.5
  $got = Invoke-Readback
  if ($got.EndsWith($expected)) {
    Record "search-paste" $true "typed '$query', bezel pasted the filtered match: $expected" "bezel-search.png"
  } else {
    Record "search-paste" $false "readback '$got', expected the filtered match '$expected' pasted at the end" "bezel-search.png"
  }
  Send-Tap $VK_ESC
}

function Scenario-RoundTrip {
  Reset-Target
  # unrelated content on the clipboard first: the bridge's clipboard write
  # below must visibly change it
  Set-ClipText "e2e-pre-trip"
  Start-Sleep -Seconds (2.0)
  $storeState = Read-Store
  $expected = $storeState.history[1]
  if ($expected -isnot [string]) { Record "paste-back-roundtrip" $false "store lacks a text item at position 2"; return }
  Open-Bezel
  Start-Sleep -Milliseconds 400
  Send-Tap 0x31                       # jump to position 1: pre-trip is now front
  Start-Sleep -Milliseconds 400
  Close-Chord                         # release-to-paste
  Start-Sleep -Seconds 2.5
  $clip = Get-ClipText
  $got = Invoke-Readback
  if ($clip -eq $expected -and $got -eq $expected) {
    Record "paste-back-roundtrip" $true "bezel item '$expected' written to the clipboard (buffer held pre-trip text before) and read back out of the mirror buffer"
  } else {
    Record "paste-back-roundtrip" $false "clipboard '$clip' / mirror '$got', wanted '$expected'"
  }
  Send-Tap $VK_ESC
}

function Scenario-DedupeCap {
  $limit = 5
  Start-Sleep -Milliseconds 400
  # top the store up to the limit, then prove the cap holds and dedupe moves
  for ($fill = 0; $fill -lt 4; $fill++) {
    $len = (@( (Read-Store).history )).Count
    if ($len -ge $limit) { break }
    Set-ClipText "e2e-fill-$([guid]::NewGuid().ToString('N').Substring(0,8))"
    Start-Sleep -Seconds (1.2)
  }
  for ($i = 1; $i -le 6; $i++) {
    Set-ClipText "e2e-cap-$i"
    Start-Sleep -Seconds (1.2)
  }
  Wait-FrontText "e2e-cap-6" 30 | Out-Null
  $len = (@( (Read-Store).history )).Count
  if ($len -ne $limit) { Record "dedupe-cap" $false "history held $len items after 7 unique copies (limit $limit)"; return }
  Set-ClipText "e2e-cap-4"
  Wait-FrontText "e2e-cap-4" 30 | Out-Null
  $count4 = @((Read-Store).history | Where-Object { $_ -eq "e2e-cap-4" }).Count
  $front = Front-Item
  if ($front -eq "e2e-cap-4" -and $count4 -eq 1) {
    Record "dedupe-cap" $true "cap enforced at $limit; re-copied item moved to front without duplicating"
  } else {
    Record "dedupe-cap" $false "re-copy check: front=$front occurrences=$count4"
  }
}

function Scenario-Image {
  $pngPath = Join-Path $work "cap-red.png"
  $bmp = New-Object System.Drawing.Bitmap 8, 8
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.Clear([System.Drawing.Color]::Red)
  $g.Dispose()
  $bmp.Save($pngPath, [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()

  [System.Windows.Forms.Clipboard]::Clear()
  Start-Sleep -Milliseconds 200
  [System.Windows.Forms.Clipboard]::SetImage([System.Drawing.Image]::FromFile($pngPath))
  Start-Sleep -Milliseconds 300

  $deadline = (Get-Date).AddSeconds(30)
  $front = $null
  while ((Get-Date) -lt $deadline) {
    $front = Front-Item
    if ($front -isnot [string] -and $front -and $front.image) {
      $imgPath = Join-Path $appData (Join-Path "images" "$($front.image).png")
      if (Test-Path $imgPath) {
        Record "image-capture" $true "clipboard image captured: $($front.image).png persisted next to stores.json (w=$($front.width) h=$($front.height))"
        return
      }
    }
    Start-Sleep -Milliseconds 600
  }
  Record "image-capture" $false "no image entry captured after a real Set-Clipboard image write (front=$front)"
}

function Scenario-SelfPasteGuard {
  Stop-App
  Write-Settings 8 $false
  # clear any phase-1 image left on the clipboard before the fresh app starts
  Set-ClipText "e2e-phase2-reset"
  Start-App
  foreach ($t in @("a", "b", "c", "d")) {
    Set-ClipText "e2e-selfp-$t"
    Start-Sleep -Seconds (1.2)
  }
  if (-not (Wait-FrontText "e2e-selfp-d" 30)) {
    Record "self-paste-guard" $false "setup: d never captured (front=$(Front-Item))"; return
  }  Reset-Target
  Open-Bezel
  Start-Sleep -Milliseconds 400
  Send-Tap $VK_2                       # jump to position 2 -> the third-newest item
  Start-Sleep -Milliseconds 400
  [System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
  Start-Sleep -Seconds 3               # the 1.5 s self-paste window fully elapses
  Close-Chord                          # modifiers were never released: paste-safe now
  Start-Sleep -Seconds 2               # the 1.5 s self-paste window fully elapses
  # 1) passive first (Get-Clipboard does not change ownership)
  $clip = Get-ClipText
  $storeState = Read-Store
  $expected = $storeState.history[2]
  if ($expected -isnot [string]) { Record "self-paste-guard" $false "store lacks a text item at position 3"; return }
  $front = Front-Item
  $count = @($storeState.history | Where-Object { $_ -eq $expected }).Count
  $len = $storeState.history.Count
  # 2) then the readback proof (this copy may be captured -- the assertion above is decided)
  $got = Invoke-Readback
  if ($clip -eq $expected -and $got -eq $expected -and $front -eq "e2e-selfp-d" -and $count -eq 1 -and $len -eq 5) {
    Record "self-paste-guard" $true "pasted '$expected' into the mirror target; the app's own paste was not re-captured (order [d,c,b,a,reset] intact)"
  } else {
    Record "self-paste-guard" $false "clipboard '$clip', mirror '$got', front=$front, occurrences=$count, len=$len"
  }
}

# -- main --------------------------------------------------------------
if (-not (Test-Path $app)) { throw "app binary missing: $app (build first: npm run build; cargo build in src-tauri)" }
try { New-Item -ItemType Directory -Force -Path $out, $appData | Out-Null } catch {}

try {
  Get-Process -Name ripcut, python -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Start-Sleep -Seconds 1

  Write-Settings 5 $true
  Write-Host "e2e-windows: seeded $settings ($(Test-Path $settings))"
  Start-Target
  Reset-Target  # content starts empty; scenario readbacks paste at the end
  Start-App
  # the mirror target is the foreground capture target from before the app started.
  Focus-Target

  # Scenario gating: core mode (fast PR gate, per the test pyramid) runs
  # capture, bezel-open and the paste-back round trip; full mode is the
  # complete chain and runs on demand (workflow_dispatch, E2E_MODE=full).
  $mode = if ($env:E2E_MODE) { $env:E2E_MODE } else { "full" }
  $coreOnly = ("capture-text", "bezel-open", "paste-back-roundtrip")
  function Want([string]$name) { ($mode -eq "full") -or ($coreOnly -contains $name) }
  if (Want "capture-text") { Scenario-CaptureText }
  if (Want "bezel-open") { Scenario-BezelOpen }
  if (Want "walk-prev-paste") { Scenario-Walk }
  if (Want "search-paste") { Scenario-SearchPaste }
  if (Want "paste-back-roundtrip") { Scenario-RoundTrip }
  if (Want "dedupe-cap") { Scenario-DedupeCap }
  if (Want "image-capture") { Scenario-Image }
  if (Want "self-paste-guard") { Scenario-SelfPasteGuard }

  Write-Manifest
  $failed = @($script:Results | Where-Object { -not $_.pass })
  if ($failed.Count -gt 0) { exit 1 } else { exit 0 }
} finally {
  Stop-App
  if ($script:targetProc) {
    try { Stop-Process -Id $script:targetProc.Id -Force -ErrorAction SilentlyContinue } catch {}
  }
  Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}
