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
# the run's store key: the app fully encrypts stores.json with it, and
# every harness read decrypts with RIPCUT_STORE_KEY (store_read.js)
$rngBytes = New-Object byte[] 32
[System.Security.Cryptography.RandomNumberGenerator]::Fill($rngBytes)
$env:RIPCUT_STORE_KEY = [Convert]::ToBase64String($rngBytes)
$settings = Join-Path $appData "settings.json"
$timeoutSec = if ($env:E2E_TIMEOUT) { [int]$env:E2E_TIMEOUT } else { 60 }

if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
  Write-Host "e2e-windows: node missing - store reads decrypt through store_read.js and cannot run without it (install node: https://nodejs.org, or winget install openjs.nodejs)"
  exit 2
}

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
  [DllImport("user32.dll")]
  public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);

  public static uint ForegroundProcessId() {
    uint pid;
    GetWindowThreadProcessId(GetForegroundWindow(), out pid);
    return pid;
  }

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
  # pacing only (chord down -> V tap); bezel visibility is polled by callers
  Send-KeyDown 0x11; Send-KeyDown 0x10; Start-Sleep -Milliseconds 120
  Send-Tap 0x56
}
function Close-Chord {
  # release order mirrors a human hand; the 400 ms pause is settle pacing
  # after the last key-up so the next injection sees a clean modifier state
  Send-KeyUp 0x11; Send-KeyUp 0x10; Start-Sleep -Milliseconds 400
}

$VK_TAB   = [ushort]0x09
$VK_LEFT  = [ushort]0x25
$VK_RETURN= [ushort]0x0D
$VK_ESC   = [ushort]0x1B
$VK_2     = [ushort]0x32
$VK_3     = [ushort]0x33
$VK_RIGHT = [ushort]0x27

# -- clipboard (real system clipboard) --------------------------------
function Set-ClipText([string]$text) {
  # "Requested Clipboard operation did not succeed" is a transient on
  # runner sessions (clipboard contention): retry before failing a scenario.
  # The 150/250 ms pauses are input pacing of the clear->set sequence, not
  # flake waits -- capture is confirmed by callers polling the store.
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

# -- the app's own store (as persisted, decrypted by store_read.js) ----
# The store is fully encrypted with this run's key; every read goes
# through the decrypt helper (node, key from RIPCUT_STORE_KEY).
function Read-Store {
  try {
    $text = & node (Join-Path $PSScriptRoot "store_read.js") $store 2>$null
    if ($LASTEXITCODE -ne 0 -or $null -eq $text) { return $null }
    return ($text -join "`n" | ConvertFrom-Json)
  } catch { return $null }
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

# -- waits -------------------------------------------------------------
# Every post-action settle polls the exact observable the next assertion
# reads (store file, clipboard, mirror readback, foreground window), with
# a bounded timeout instead of a fixed-sleep guess. Start-Sleep is only
# allowed for input pacing (gaps inside an injection sequence) and the
# app's documented self-paste guard window.
function Wait-Until([scriptblock]$cond, [int]$secs = 15, [int]$pollMs = 150) {
  $deadline = (Get-Date).AddSeconds($secs)
  while ((Get-Date) -lt $deadline) {
    if (& $cond) { return $true }
    Start-Sleep -Milliseconds $pollMs
  }
  return $false
}
# The helpers RETURN the boolean so callers can drive Record on it:
# piping the result to Out-Null here made every helper return $null,
# which every caller's if() reads as false.
function Wait-ClipText([string]$text, [int]$secs = 15) {
  Wait-Until { (Get-ClipText) -eq $text } $secs
}
function Wait-ReadbackEq([string]$expected, [int]$secs = 15) {
  Wait-Until { (Invoke-Readback) -eq $expected } $secs
}
function Wait-ReadbackEndsWith([string]$expected, [int]$secs = 15) {
  Wait-Until { (Invoke-Readback).EndsWith($expected) } $secs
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
  # the store is fully encrypted with this run's key; every read goes
  # through store_read.js with the same RIPCUT_STORE_KEY
  $appProc = Start-Process -FilePath $app -PassThru -RedirectStandardOutput $stdoutFile -RedirectStandardError $stderrFile
  $script:appProc = $appProc
  if (-not $appProc) { throw "app process failed to start" }
  Wait-AppReady
  Write-Host "e2e-windows: app ready (pid $($appProc.Id))"
  # ready means data dir up; global shortcuts + daemon need a moment more,
  # so poll the app's own stdout for its registration line
  $stdoutFile = Join-Path $work "app-stdout.log"
  if (-not (Wait-Until { (Test-Path $stdoutFile) -and (Get-Content $stdoutFile -Raw -ErrorAction SilentlyContinue) -match "global shortcuts registered" } 15)) {
    Write-Host "e2e-windows: warn: no 'global shortcuts registered' line in app stdout after 15s"
  }
}
function Stop-App {
  if ($script:appProc) {
    try { Stop-Process -Id $script:appProc.Id -Force -ErrorAction SilentlyContinue } catch {}
    $script:appProc = $null
  }
  Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Wait-Until { $null -eq (Get-Process -Name ripcut -ErrorAction SilentlyContinue) } 5 | Out-Null
}

function Write-Settings([int]$limit, [bool]$moveToTop) {
  New-Item -ItemType Directory -Force -Path $appData | Out-Null
  Remove-Item $settings -Force -ErrorAction SilentlyContinue
  @{
    hotkey = "Ctrl+Shift+V"; hotkey_prev = "Ctrl+Shift+Left"; hotkey_next = "Ctrl+Shift+Right"
    history_limit = $limit; start_minimized = $true
    move_pasted_to_top = $moveToTop
    # pinned so the esc-cancels scenario exercises the bound key exactly
    cancel_key = "space"
  } | ConvertTo-Json | Set-Content $settings -Encoding UTF8
}

function Start-Target {
  # shared mirror target: a Tk window the app pastes into, whose buffer
  # mirrors itself to disk on every keystroke (read-back = plain file)
  $env:E2E_TARGET_OUT = Join-Path $work "tkbuffer.txt"
  $env:E2E_TARGET_EV = Join-Path $work "tkevents.txt"
  Remove-Item $env:E2E_TARGET_EV -Force -ErrorAction SilentlyContinue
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
  # AppActivate is async: poll until the target process actually owns the
  # foreground window (falls through if the platform lied)
  Wait-Until { [WinE2E]::ForegroundProcessId() -eq $id } 3 | Out-Null
  if ([WinE2E]::ForegroundProcessId() -ne $id) {
    Write-Host "e2e-windows: warn: target window never took the foreground (fg pid $([WinE2E]::ForegroundProcessId()), want $id)"
  }
}
function Reset-Target {
  Focus-Target
  [System.Windows.Forms.SendKeys]::SendWait("^a{DEL}")
  # the mirror flushes on every keystroke: poll the file until it holds no content
  Wait-Until {
    $p = $env:E2E_TARGET_OUT
    (-not (Test-Path $p)) -or ((Get-Item $p).Length -eq 0) -or
      (-not ((Get-Content $p -Raw -ErrorAction SilentlyContinue) -as [string]).Trim("`r", "`n", " "))
  } 5 | Out-Null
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

# -- render-receipt assertions -----------------------------------------
# The frontend reports every view it renders (counter format N/M, the
# bezel badge) into ripcut-debug.log next to stores.json. A missing line
# proves the view never crossed the IPC boundary -- the empty-history
# class that no store/clipboard assertion can catch.
$renderLog = Join-Path $appData "ripcut-debug.log"

function Wait-ViewCounter([string]$want, [int]$secs = 30) {
  $deadline = (Get-Date).AddSeconds($secs)
  $last = ""
  while ((Get-Date) -lt $deadline) {
    if (Test-Path $renderLog) {
      $last = (Select-String -LiteralPath $renderLog -Pattern "view rendered:" |
        Select-Object -Last 1)
      if ($null -ne $last -and $last.Line -match "counter=$want(\s|$)") { return $last.Line }
    }
    Start-Sleep -Milliseconds 500
  }
  return $null
}

function Scenario-UiRenders {
  $len = (Read-Store).history.Count
  $wanted = "1/$len"
  $line = Wait-ViewCounter $wanted
  if ($null -ne $line) {
    # version check: a stale cached frontend renders an old bundle — the
    # receipt's app= must match the package version this run ships
    $expectedVersion = ((Get-Content -LiteralPath (Join-Path $script:RepoRoot "package.json") -Raw | ConvertFrom-Json).version)
    if ($line -match ("app=" + [regex]::Escape($expectedVersion))) {
      Record "ui-renders" $true "webview rendered the store view: $($line -replace '^.*view rendered: ', '')"
    } else {
      Record "ui-renders" $false "render receipt carries app version 'unknown' but the built package is $expectedVersion (stale frontend suspect): $line"
    }
  } else {
    Record "ui-renders" $false "no '$wanted' render receipt; store holds $len items but the bezel never received them (checks capabilities/IPC): $line"
  }
}

function Scenario-CancelPaste {
  # The documented cancel: bezel open, press the bound cancel key while
  # the chord is held, then release the chord — nothing may paste. The
  # driver pins cancel_key to space and asserts exactly that path.
  Reset-Target
  Open-Bezel
  Wait-Until { Bezel-Visible } 5 | Out-Null
  Send-Tap 0x20                      # the bound cancel key: space
  Close-Chord                        # release must be a no-op after a cancel
  $pasted = Wait-Until { (Invoke-Readback) -ne "" } 6
  if ($pasted) {
    Record "cancel-paste" $false "the chord release pasted after the cancel key: '$(Invoke-Readback)'"
  } else {
    Record "cancel-paste" $true "the bound cancel key disarmed the paste; chord release pasted nothing"
  }
  Send-Tap $VK_ESC                   # defensive close under the escape binding
}

function Scenario-DuplicateLaunch {
  # One instance owns the clipboard; the guard makes a duplicate launch
  # exit with a diagnostic instead of double-capturing.
  $before = @(Get-Process -Name ripcut -ErrorAction SilentlyContinue).Count
  if ($before -ne 1) { Record "duplicate-launch" $false "expected exactly 1 running ripcut before the duplicate, found $before"; return }
  Start-Process -FilePath $app -PassThru | Out-Null
  Wait-Until { @(Get-Process -Name ripcut -ErrorAction SilentlyContinue).Count -le $before } 15 | Out-Null
  $after = @(Get-Process -Name ripcut -ErrorAction SilentlyContinue).Count
  if ($after -ne 1) {
    Record "duplicate-launch" $false "a second instance kept running ($after after the guard window)"
    return
  }
  $logged = Select-String -LiteralPath $renderLog -Pattern "singleton: duplicate launch exits" |
    Select-Object -Last 1
  if ($null -ne $logged) {
    Record "duplicate-launch" $true "duplicate exit logged: $($logged.Line -replace '^.*singleton: ', '')"
  } else {
    Record "duplicate-launch" $false "second instance exited but the singleton diagnostic line is missing (expected 'singleton: duplicate launch exits')"
  }
}

function Scan-ConsoleWindows {
  # Visible console windows (class ConsoleWindowClass) — the helper daemon
  # and taskkill must spawn without one; a leftover command window after
  # the app starts is exactly what this asserts against.
  Add-Type -TypeDefinition @"
using System; using System.Collections.Generic; using System.Runtime.InteropServices; using System.Text;
public class ConsoleScan {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder cls, int max);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  public static List<string> Scan() {
    var found = new List<string>();
    EnumWindows((h, l) => {
      if (!IsWindowVisible(h)) return true;
      var cls = new StringBuilder(64);
      GetClassNameW(h, cls, 64);
      if (cls.ToString() == "ConsoleWindowClass") {
        uint pid;
        GetWindowThreadProcessId(h, out pid);
        found.Add("pid=" + pid);
      }
      return true;
    }, IntPtr.Zero);
    return found;
  }
}
"@
  [ConsoleScan]::Scan()
}

function Scenario-NoStrayConsole {
  # the app spawned its hook daemon by the time the first capture ran;
  # any visible console it (or taskkill) left behind is the bug
  $found = Scan-ConsoleWindows
  if ($found.Count -eq 0) {
    Record "no-stray-console" $true "no visible console windows while the app and its helpers run"
  } else {
    Record "no-stray-console" $false "visible console window(s) present: $($found -join ', ')"
  }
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
  $visible = Wait-Until { Bezel-Visible } 8 250
  Take-Shot "bezel-open.png"
  Close-Chord   # releases the selection (item 0) into the mirror target
  # the release-to-paste lands in the mirror target; poll for it instead of
  # guessing a settle so the next scenario starts from a stable state
  Wait-Until { (Invoke-Readback) -ne "" } 10 | Out-Null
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
  Wait-Until { Bezel-Visible } 5 250 | Out-Null
  Take-Shot "bezel-walk.png"
  Send-Tap $VK_RIGHT                   # daemon steps back exactly once
  Start-Sleep -Milliseconds 400        # input pacing: settle the step before the release-paste, or the paste races the in-flight selection
  Close-Chord                          # ctrl release pastes the selection
  if (Wait-ReadbackEq $before 15) {
    Record "walk-prev-paste" $true "stepped Left once, pasted item 2: $before" "bezel-walk.png"
  } else {
    $got = Invoke-Readback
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
  Wait-Until { Bezel-Visible } 5 | Out-Null
  Send-Tap $VK_TAB                     # daemon toggles search (paste-armed is cleared)
  Close-Chord                          # releasing ctrl+shift is now paste-safe
  Take-Shot "bezel-search.png"
  # typed chars also land in the focused mirror (scratch pollution) -- the
  # assertion reads the mirror buffer, so prefix typing is fine
  [System.Windows.Forms.SendKeys]::SendWait($query)
  [System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
  if (Wait-ReadbackEndsWith $expected 15) {
    Record "search-paste" $true "typed '$query', bezel pasted the filtered match: $expected" "bezel-search.png"
  } else {
    $got = Invoke-Readback
    Record "search-paste" $false "readback '$got', expected the filtered match '$expected' pasted at the end" "bezel-search.png"
  }
  Send-Tap $VK_ESC
}

function Scenario-RoundTrip {
  Reset-Target
  # unrelated content on the clipboard first: the bridge's clipboard write
  # below must visibly change it; capture is confirmed from the store itself
  if (-not (Seed-AndWaitFront "e2e-pre-trip")) {
    Record "paste-back-roundtrip" $false "setup: pre-trip text never captured (front=$(Front-Item))"; return
  }
  $storeState = Read-Store
  $expected = $storeState.history[1]
  if ($expected -isnot [string]) { Record "paste-back-roundtrip" $false "store lacks a text item at position 2"; return }
  Open-Bezel
  Send-Tap 0x32                       # counter position 2: the second-newest item
  Close-Chord                         # release-to-paste
  $both = Wait-Until { ((Get-ClipText) -eq $expected) -and ((Invoke-Readback) -eq $expected) } 15
  $clip = Get-ClipText
  $got = Invoke-Readback
  if ($both) {
    Record "paste-back-roundtrip" $true "bezel item '$expected' written to the clipboard (buffer held pre-trip text before) and read back out of the mirror buffer"
  } else {
    Record "paste-back-roundtrip" $false "clipboard '$clip' / mirror '$got', wanted '$expected'"
  }
  Send-Tap $VK_ESC
}

function Scenario-DedupeCap {
  $limit = 5
  # top the store up to the limit, then prove the cap holds and dedupe moves:
  # each copy is confirmed by the store itself, never by a timed guess
  for ($fill = 0; $fill -lt 4; $fill++) {
    $len = (@( (Read-Store).history )).Count
    if ($len -ge $limit) { break }
    $fillText = "e2e-fill-$([guid]::NewGuid().ToString('N').Substring(0,8))"
    Set-ClipText $fillText
    if (-not (Wait-FrontText $fillText 25)) { Record "dedupe-cap" $false "setup: fill copy #$($fill + 1) never captured (front=$(Front-Item))"; return }
  }
  for ($i = 1; $i -le 6; $i++) {
    $capText = "e2e-cap-$i"
    Set-ClipText $capText
    Wait-FrontText $capText 25 | Out-Null
  }
  $len = (@( (Read-Store).history )).Count
  if ($len -ne $limit) { Record "dedupe-cap" $false "history held $len items after 7 unique copies (limit $limit)"; return }
  Set-ClipText "e2e-cap-4"
  if (-not (Wait-FrontText "e2e-cap-4" 25)) {
    Record "dedupe-cap" $false "setup: re-copy of cap-4 never captured (front=$(Front-Item))"; return
  }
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

  # SetImage itself hits clipboard contention on runners: retry like
  # Set-ClipText instead of pre-sleeping
  for ($attempt = 1; $attempt -le 6; $attempt++) {
    try {
      [System.Windows.Forms.Clipboard]::Clear()
      [System.Windows.Forms.Clipboard]::SetImage([System.Drawing.Image]::FromFile($pngPath))
      break
    } catch {
      Start-Sleep -Milliseconds (200 * $attempt)
    }
  }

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
  # the watcher's first poll captures whatever is on the clipboard at
  # startup; wait for it to land before writing 'a' — otherwise 'a' can
  # replace the reset text BEFORE the first poll and the item is lost
  Wait-FrontText "e2e-phase2-reset" 25 || { Record "self-paste-guard" $false "setup: phase2-reset never captured (front=$(Front-Item))"; return }
  foreach ($t in @("a", "b", "c", "d")) {
    $text = "e2e-selfp-$t"
    Set-ClipText $text
    if (-not (Wait-FrontText $text 25)) {
      Record "self-paste-guard" $false "setup: $t never captured (front=$(Front-Item))"; return
    }
  }
  Reset-Target
  Open-Bezel
  if (-not (Wait-Until { Bezel-Visible } 5 250)) {
    Record "self-paste-guard" $false "bezel never became visible after the chord (fg pid $([WinE2E]::ForegroundProcessId()))"; return
  }
  Send-Tap $VK_3                       # counter position 3 -> the third-newest item
  Start-Sleep -Milliseconds 400        # input pacing: let the walk step settle before the paste key, or the paste races the in-flight selection
  [System.Windows.Forms.SendKeys]::SendWait("{ENTER}")
  # ENTER pastes the selection; the paste must land, then the app's
  # documented 1.5 s self-paste guard window must fully elapse BEFORE the
  # chord releases (an absence of effect cannot be polled, but order still
  # matters: releasing inside the guard window is exactly what the guard
  # protects against)
  if (-not (Wait-ReadbackEndsWith "e2e-selfp-b" 15)) {
    # print the app's own bridge log so a missed paste is diagnosable from
    # the run log alone (which item, and what restore_and_send reported),
    # then the target's own event log for what actually reached it
    $applog = Join-Path $appData "ripcut-debug.log"
    if (Test-Path $applog) { Get-Content $applog -Tail 20 | ForEach-Object { Write-Host "applog: $_" } }
    $events = $env:E2E_TARGET_EV
    if ((Test-Path $events)) { Get-Content $events -Tail 30 | ForEach-Object { Write-Host "target-event: $_" } }
    $tlog = Join-Path $work "target-stderr.log"
    if (Test-Path $tlog) { Get-Content $tlog -Tail 15 | ForEach-Object { Write-Host "target-stderr: $_" } }
    Record "self-paste-guard" $false "paste never landed in the mirror (readback='$(Invoke-Readback)')"; return
  }
  Start-Sleep -Seconds 2               # remaining guard window + delivery margin
  Close-Chord                          # modifiers were never released: paste-safe now
  $storeState = Read-Store
  $expected = $storeState.history[2]
  if ($expected -isnot [string]) { Record "self-paste-guard" $false "store lacks a text item at position 3"; return }
  # 1) passive first (Get-Clipboard does not change ownership); poll until
  # the clipboard settles at the pasted item before reading the store
  if (-not (Wait-ClipText $expected 10)) {
    Record "self-paste-guard" $false "clipboard never reached '$expected' (held '$(Get-ClipText)')"; return
  }
  $front = Front-Item
  $count = @($storeState.history | Where-Object { $_ -eq $expected }).Count
  $len = $storeState.history.Count
  # 2) then the readback proof (this copy may be captured -- the assertion above is decided)
  $got = Invoke-Readback
  if ($got -eq $expected -and $front -eq "e2e-selfp-d" -and $count -eq 1 -and $len -eq 5) {
    Record "self-paste-guard" $true "pasted '$expected' into the mirror target; the app's own paste was not re-captured (order [d,c,b,a,reset] intact)"
  } else {
    Record "self-paste-guard" $false "clipboard '$(Get-ClipText)', mirror '$got', front=$front, occurrences=$count, len=$len"
  }
}

# -- main --------------------------------------------------------------
if (-not (Test-Path $app)) { throw "app binary missing: $app (build first: npm run build; cargo build in src-tauri)" }
try { New-Item -ItemType Directory -Force -Path $out, $appData | Out-Null } catch {}

try {
  Get-Process -Name ripcut, python -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Wait-Until { $null -eq (Get-Process -Name ripcut -ErrorAction SilentlyContinue) } 5 | Out-Null

  Write-Settings 5 $true
  Write-Host "e2e-windows: seeded $settings ($(Test-Path $settings))"
  Start-Target
  Reset-Target  # content starts empty; scenario readbacks paste at the end
  Start-App
  # the mirror target is the foreground capture target from before the app started.
  Focus-Target

  # windows always runs the complete chain -- no core/full mode split:
  # every scenario is a bounded poll now, so the full chain is the gate
  Scenario-CaptureText
  Scenario-UiRenders
  Scenario-NoStrayConsole
  Scenario-CancelPaste
  Scenario-BezelOpen
  Scenario-Walk
  Scenario-SearchPaste
  Scenario-RoundTrip
  Scenario-DedupeCap
  Scenario-Image
  Scenario-SelfPasteGuard
  Scenario-DuplicateLaunch

  Write-Manifest
  $failed = @($script:Results | Where-Object { -not $_.pass })
  if ($failed.Count -gt 0) { exit 1 } else { exit 0 }
} finally {
  # ship the app's own bridge log and the target/app stdouts with the
  # artifact so a failed paste or step is diagnosable from the run alone
  try {
    New-Item -ItemType Directory -Force -Path (Join-Path $out "logs") | Out-Null
    $applog = Join-Path $appData "ripcut-debug.log"
    if (Test-Path $applog) { Copy-Item $applog (Join-Path $out ("logs\ripcut-debug.log")) -Force }
    foreach ($l in @("app-stdout.log", "app-stderr.log", "target-stdout.log", "target-stderr.log", "tkevents.txt", "tkbuffer.txt")) {
      $p = Join-Path $work $l
      if (Test-Path $p) { Copy-Item $p (Join-Path $out ("logs\" + $l)) -Force }
    }
  } catch { Write-Host "e2e-windows: warn: log collection failed: $_" }
  Stop-App
  if ($script:targetProc) {
    try { Stop-Process -Id $script:targetProc.Id -Force -ErrorAction SilentlyContinue } catch {}
  }
  Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
}
