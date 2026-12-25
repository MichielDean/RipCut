# dictation-pill-e2e-windows.ps1 — dictation pill window (ticket #197) on
# a real Windows session (Mokey). The registered dictate chord
# (Ctrl+Alt+D, hold mode) drives capture; the pill's legs assert on the
# view-receipt chain in ripcut-debug.log (`dictation stage: …` emits and
# `pill rendered: stage=…` receipts share one ms-timestamped file, so the
# event→render flip is measurable), the real map state of the pill window
# (FindWindow + IsWindowVisible), and the throttled level-sample log
# lines for the waveform.
#
# Pill legs:
#   1. pill-idle-receipt   — idle beat rendered at webview load (app=<version>)
#   2. pill-window-show    — FindWindow('RipCut Dictation') visible during a hold
#   3. pill-recording      — recording receipt while the chord is held
#   4. pill-levels         — real mic levels in the `dictation level:` log
#   5. pill-flip-latency   — release → processing receipt ≤50 ms (emit ts vs receipt ts)
#   6. pill-click-stop     — a mouse click on the pill body stops the take (routed path)
#   7. pill-cancel-x       — a click on the ✕ while recording cancels the take
#   8. pill-dismiss        — the pill window unmaps after the take ends
#
# Parametrized for Mokey (no local full-crate build): set RIPCUT_E2E_EXE
# to the installed ripcut.exe from the CI artifact. Endpoint:
# RIPCUT_DICTATION_ENDPOINT (default the deployed server).

$ErrorActionPreference = "Stop"

$script:RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$out = if ($env:E2E_OUT) { $env:E2E_OUT } else { Join-Path $script:RepoRoot "e2e-out-pill" }
$work = Join-Path $out "work"
New-Item -ItemType Directory -Force -Path $work | Out-Null

$app = if ($env:RIPCUT_E2E_EXE) { $env:RIPCUT_E2E_EXE } else { Join-Path $script:RepoRoot "src-tauri\target\release\ripcut.exe" }
$appData = Join-Path $env:APPDATA "app.ripcut.desktop"
$debugLog = Join-Path $appData "ripcut-debug.log"
$settings = Join-Path $appData "settings.json"
$endpoint = if ($env:RIPCUT_DICTATION_ENDPOINT) { $env:RIPCUT_DICTATION_ENDPOINT } else { "http://192.168.0.138:11435" }

Add-Type -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string cls, string title);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
public struct POINT { public int X, Y; }
[DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
public struct RECT { public int Left, Top, Right, Bottom; }
'@ -Name WinApi -Namespace DictPillE2E
# physical pixels everywhere: a DPI-unaware probe virtualizes
# GetWindowRect/SetCursorPos and clicks land outside the pill
[void][DictPillE2E.WinApi]::SetProcessDPIAware()

Add-Type -MemberDefinition @'
[DllImport("user32.dll")] public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);

[StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public KEYBDINPUT ki; public uint padding; }
[StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
public static void Key(ushort vk, bool up) {
  var input = new INPUT { type = 1 };
  input.ki.wVk = vk;
  if (up) input.ki.dwFlags = 0x0002;
  var arr = new INPUT[1]; arr[0] = input;
  int retries = 0;
  while (SendInput(1, arr, System.Runtime.InteropServices.Marshal.SizeOf(typeof(INPUT))) == 0 && retries++ < 8) { System.Threading.Thread.Sleep(150); }
}
'@ -Name Keys -Namespace DictPillE2E2

$script:Results = @()
function Record {
  param([string]$scenario, [bool]$pass, [string]$detail)
  $script:Results += [pscustomobject]@{ scenario = $scenario; pass = $pass; detail = $detail }
  if ($pass) { Write-Host "dictation-pill-e2e: pass $scenario" } else { Write-Host "dictation-pill-e2e: FAIL ${scenario}: $detail" }
}

function Wait-Until([scriptblock]$condition, [int]$secs) {
  $deadline = (Get-Date).AddSeconds($secs)
  while ((Get-Date) -lt $deadline) { if (& $condition) { return $true }; Start-Sleep -Milliseconds 300 }
  return $false
}

function Log-Matches([string]$pattern) {
  if (-not (Test-Path $debugLog)) { return $false }
  return (Select-String -Path $debugLog -Pattern $pattern -Quiet)
}

function Log-Lines([string]$pattern) {
  if (-not (Test-Path $debugLog)) { return @() }
  return @(Select-String -Path $debugLog -Pattern $pattern | ForEach-Object { $_.Line })
}

function Log-LatestTs([string]$pattern) {
  $line = (Select-String -Path $debugLog -Pattern $pattern | Select-Object -Last 1).Line
  if (-not $line) { return $null }
  $m = [regex]::Match($line, '^\[(\d\d):(\d\d):(\d\d)\.(\d\d\d)\]')
  if (-not $m.Success) { return $null }
  return (([int]$m.Groups[1].Value * 3600) + ([int]$m.Groups[2].Value * 60) + ([int]$m.Groups[3].Value) + (([int]$m.Groups[4].Value) / 1000.0))
}

# the receipt log is cleared per app launch to scope the assertions
$pillTitle = "RipCut Dictation"
function Pill-Window {
  # FindWindow first; the EnumWindows exact-title lookup is the fallback
  # (the Mokey run caught FindWindowW missing a window EnumWindows sees)
  $h = [DictPillE2E.WinApi]::FindWindowW($null, $pillTitle)
  if ($h -eq [IntPtr]::Zero) {
    $h = [PillEnum]::FindExact($pillTitle)
  }
  return $h
}
function Pill-Visible {
  $h = Pill-Window
  return ($h -ne [IntPtr]::Zero) -and [DictPillE2E.WinApi]::IsWindowVisible($h)
}

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public class PillEnum {
  public delegate bool EnumProc(IntPtr h, IntPtr lp);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern bool EnumWindows(EnumProc cb, IntPtr lp);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder sb, int max);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  public static IntPtr FindExact(string title) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, lp) => {
      var t = new StringBuilder(256);
      GetWindowTextW(h, t, 256);
      if (t.ToString() == title) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }
  public static string Dump() {
    var outSb = new StringBuilder();
    EnumWindows((h, lp) => {
      var t = new StringBuilder(256);
      GetWindowTextW(h, t, 256);
      var title = t.ToString();
      if (title.Length > 0 && title.IndexOf("ripcut", StringComparison.OrdinalIgnoreCase) >= 0) {
        uint pid;
        GetWindowThreadProcessId(h, out pid);
        outSb.Append("title='").Append(title).Append("' visible=").Append(IsWindowVisible(h)).Append(" ");
      }
      return true;
    }, IntPtr.Zero);
    return outSb.ToString();
  }
}
'@

function Dump-WindowTitles {
  try {
    return [PillEnum]::Dump()
  } catch {
    return "enum failed: $($_.Exception.Message)"
  }
}

function Send-HoldDictate([int]$ms) {
  [ushort]$VK_CTRL = 0x11; [ushort]$VK_ALT = 0x12; [ushort]$VK_D = 0x44
  [DictPillE2E2.Keys]::Key($VK_CTRL, $false); [DictPillE2E2.Keys]::Key($VK_ALT, $false); [DictPillE2E2.Keys]::Key($VK_D, $false)
  Start-Sleep -Milliseconds $ms
  [DictPillE2E2.Keys]::Key($VK_D, $true); [DictPillE2E2.Keys]::Key($VK_ALT, $true); [DictPillE2E2.Keys]::Key($VK_CTRL, $true)
}

function Send-HoldStart {
  [ushort]$VK_CTRL = 0x11; [ushort]$VK_ALT = 0x12; [ushort]$VK_D = 0x44
  [DictPillE2E2.Keys]::Key($VK_CTRL, $false); [DictPillE2E2.Keys]::Key($VK_ALT, $false); [DictPillE2E2.Keys]::Key($VK_D, $false)
}
function Send-HoldEnd {
  [ushort]$VK_CTRL = 0x11; [ushort]$VK_ALT = 0x12; [ushort]$VK_D = 0x44
  [DictPillE2E2.Keys]::Key($VK_D, $true); [DictPillE2E2.Keys]::Key($VK_ALT, $true); [DictPillE2E2.Keys]::Key($VK_CTRL, $true)
}

# click inside the pill window at a fraction across its body (x: 0..1)
function Click-Pill([double]$xFrac) {
  $h = Pill-Window
  if ($h -eq [IntPtr]::Zero) { return $false }
  $r = New-Object DictPillE2E.WinApi+RECT
  [void][DictPillE2E.WinApi]::GetWindowRect($h, [ref]$r)
  $x = [int]($r.Left + ($r.Right - $r.Left) * $xFrac)
  $y = [int](($r.Top + $r.Bottom) / 2)
  [void][DictPillE2E.WinApi]::SetCursorPos($x, $y)
  Start-Sleep -Milliseconds 120   # the click-through poll flips the mode
  # the cursor must actually sit inside the pill: a DPI-virtualized
  # SetCursorPos (process unaware of scaling) lands elsewhere and the
  # click-through window swallows the click as a pass-through
  $cursorPoint = New-Object DictPillE2E.WinApi+POINT
  [void][DictPillE2E.WinApi]::GetCursorPos([ref]$cursorPoint)
  $inside = ($cursorPoint.X -ge $r.Left) -and ($cursorPoint.X -lt $r.Right) -and ($cursorPoint.Y -ge $r.Top) -and ($cursorPoint.Y -lt $r.Bottom)
  if (-not $inside) { Write-Host "dictation-pill-e2e: warn: cursor landed outside the pill rect ($($cursorPoint.X),$($cursorPoint.Y) vs $($r.Left) $($r.Top) $($r.Right) $($r.Bottom))" }
  [DictPillE2E.WinApi]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 60
  [DictPillE2E.WinApi]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
  return $true
}

$version = ""
try {
  # Kill only the app instance (never a blanket python kill — the
  # deployment's dictation endpoint may be running here).
  Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Wait-Until { $null -eq (Get-Process -Name ripcut -ErrorAction SilentlyContinue) } 5 | Out-Null

  New-Item -ItemType Directory -Force -Path $appData | Out-Null
  # settings: explicit dictate chord + hold mode
  try {
    $existing = if (Test-Path $settings) { Get-Content $settings -Raw | ConvertFrom-Json } else { [pscustomobject]@{} }
  } catch { $existing = [pscustomobject]@{} }
  $existing | Add-Member -NotePropertyName hotkey -NotePropertyValue "Ctrl+Shift+V" -Force
  $existing | Add-Member -NotePropertyName hotkey_prev -NotePropertyValue "Ctrl+Shift+Left" -Force
  $existing | Add-Member -NotePropertyName hotkey_next -NotePropertyValue "Ctrl+Shift+Right" -Force
  $existing | Add-Member -NotePropertyName hotkey_dictate -NotePropertyValue "Ctrl+Alt+D" -Force
  $existing | Add-Member -NotePropertyName dictation_trigger_mode -NotePropertyValue "hold" -Force
  $existing | Add-Member -NotePropertyName start_minimized -NotePropertyValue $true -Force
  $existing | ConvertTo-Json -Depth 5 | Set-Content $settings -Encoding UTF8

  Remove-Item $debugLog -Force -ErrorAction SilentlyContinue
  $env:RIPCUT_DICTATION_ENDPOINT = $endpoint
  # no focus stealing: the pill is non-focusable, so the target keeps the
  # keyboard while the take runs
  $appLog = Join-Path $work "app-pill.log"
  $appProc = Start-Process -FilePath $app -PassThru -RedirectStandardOutput $appLog -RedirectStandardError (Join-Path $work "app-pill-err.log")
  # the app is ready when the pill webview's idle receipt lands (the log
  # was cleared above; the receipt is the webview-mounted fact)
  $appUp = Wait-Until { Log-Matches "pill rendered: stage=idle app=" } 30
  if (-not $appUp) { throw "app never rendered the pill webview (no idle receipt in $debugLog)" }
  Start-Sleep -Milliseconds 500

  # receipts are asserted per leg against leg-local baselines: take-1
  # receipts can never vouch for a later leg (stale positives are worse
  # than a fail)
  $recordingBase   = @(Log-Lines "pill rendered: stage=recording").Count
  $levelBase       = @(Log-Lines "dictation level: sample=").Count
  # the flip leg's take-pair guard: a sentinel the leg-1 release stamp
  # always overwrites when the pill showed; a never-visible run leaves it
  # far future so no stale pair can ever pass the `-ge $release` compare
  $script:releaseOfDaySec = [double]::MaxValue

  # 1 — idle receipt (the pill webview's first beat at load)
  $receipt = Log-Lines "pill rendered: stage=idle"
  $verHit = Select-String -Path $debugLog -Pattern "pill rendered: stage=idle app=([0-9.]+)" | Select-Object -Last 1
  $version = ""
  if ($verHit) { $version = $verHit.Matches[0].Groups[1].Value }
  if ($receipt.Count -gt 0) {
    $lastIdle = $receipt[$receipt.Count - 1]
    $exeVersion = (Get-Item $app).VersionInfo.ProductVersion
    if ($version -eq $exeVersion) {
      Record "pill-idle-receipt" $true "idle mic beat rendered at webview load (app=$version matches the binary)"
    } else {
      Record "pill-idle-receipt" $false "receipt app=$version but binary is $exeVersion (stale frontend); count=$($receipt.Count) elements=[$(($receipt | ForEach-Object { "'$_'" }) -join ' ')]"
    }
  } else {
    Record "pill-idle-receipt" $false "no pill render receipt in $debugLog"
  }

  # 2,3,4 — hold the chord: pill maps, a NEW recording receipt renders,
  # NEW level samples flow (all vs the baselines above)
  Send-HoldStart
  $holdDeadline = (Get-Date).AddSeconds(8)
  $sawVisible = $false
  while ((Get-Date) -lt $holdDeadline) {
    if (Pill-Visible) { $sawVisible = $true; break }
    Start-Sleep -Milliseconds 200
  }
  if (-not $sawVisible) {
    # the chain ran (recording receipts prove it) but FindWindow never
    # found the pill: dump every ripcut-named window's title+visibility
    # so the run names the fixture mismatch instead of a bare fail
    Record "pill-window-show" $false "the pill window never became visible during the hold; ripcut windows: $((Dump-WindowTitles) -join ' | ')"
    Record "pill-levels" $false "skipped: the pill never showed"
    Send-HoldEnd
  } else {
    # hold until this take's recording receipt and fresh level samples
    # land (reactive: the take itself decides how long the hold lasts)
    Wait-Until {
      ((@(Log-Lines "pill rendered: stage=recording").Count) -gt $recordingBase) -and
      ((@(Log-Lines "dictation level: sample=").Count) -gt $levelBase)
    } 10 | Out-Null
    $recordingNew = @(Log-Lines "pill rendered: stage=recording").Count -gt $recordingBase
    if ($recordingNew) {
      Record "pill-window-show" $true "the pill window was visible and mapped during the hold; this take rendered recording (FindWindow + IsWindowVisible + new receipt)"
    } else {
      Record "pill-window-show" $false "pill visible but no recording receipt for this take; log: $((Log-Lines 'pill rendered')[-1])"
    }
    $levelsNew = @(Log-Lines "dictation level: sample=").Count - $levelBase
    if ($levelsNew -gt 0) {
      $levels = @(Log-Lines "dictation level: sample=")
      Record "pill-levels" $true "waveform fed off real levels: $($levels[-1]) ($levelsNew new samples this take)"
    } else {
      Record "pill-levels" $false "no new `dictation level:` samples during this recording take"
    }
    Start-Sleep -Milliseconds 800
    $script:releaseOfDaySec = [double]((Get-Date).TimeOfDay.TotalSeconds) - 0.2
    Send-HoldEnd
  }

  # 5 — release flips to processing; measure emit→receipt flip, only for
  # this take's pair (both stamps are time-of-day seconds; a pair before
  # the release stamp belongs to an earlier take and never counts)
  $flipped = Wait-Until {
    $emit = Log-LatestTs "dictation stage: stopping"
    $render = Log-LatestTs "pill rendered: stage=stopping"
    ($null -ne $emit) -and ($null -ne $render) -and ($emit -ge $script:releaseOfDaySec) -and ($render -ge $script:releaseOfDaySec)
  } 30
  if ($flipped) {
    $emitTs = Log-LatestTs "dictation stage: stopping"
    $renderTs = Log-LatestTs "pill rendered: stage=stopping"
    $flip = [math]::Round(($renderTs - $emitTs) * 1000)
    if ($flip -le 50 -and $flip -ge 0) {
      Record "pill-flip-latency" $true "event → rendered flip = $flip ms (≤50 ms budget)"
    } else {
      Record "pill-flip-latency" $false "event → rendered flip = $flip ms (budget 50 ms)"
    }
  } else {
    Record "pill-flip-latency" $false "no stopping-stage emit/receipt pair after this take's release (release stamp: $script:releaseOfDaySec)"
  }

  # 8 — the pill dismisses after the take ends
  $dismissed = Wait-Until { -not (Pill-Visible) } 12
  Record "pill-dismiss" $dismissed "the pill window unmapped after the take ended (stage timer)"

  # 7 — the cancel X: click at ~12% across the body while a fresh take records
  $cancelReceiptBefore = (Log-Lines "pill rendered: stage=cancelled").Count
  Send-HoldStart
  if (Wait-Until { Pill-Visible } 6) {
    # click and re-click on a short poll: the click-through poll needs a
    # tick to flip the pill interactive, so one click may arrive early
    $cancelledNow = $false
    for ($attempt = 0; $attempt -lt 4 -and -not $cancelledNow; $attempt++) {
      $ok = Click-Pill 0.08
      $cancelledNow = Wait-Until { (Log-Lines "pill rendered: stage=cancelled").Count -gt $cancelReceiptBefore } 3
    }
    if ($cancelledNow) {
      Record "pill-cancel-x" $true "the ✕ cancelled the take after $($attempt + 1) click(s) (receipt + same cancel path as the hotkey)"
    } else {
      Record "pill-cancel-x" $false "clicks ok=$ok, no cancelled receipt; log: $((Log-Lines 'pill rendered')[-1])"
    }
  } else {
    Record "pill-cancel-x" $false "the pill did not show for the cancel leg"
  }
  Send-HoldEnd
  Start-Sleep -Seconds 2

  # 6 — click-to-stop: a fresh take, a body-center click stops it. Same
  # click-poll discipline: one click may arrive before the mode flip.
  $stopBefore = (Log-Lines "dictation stage: stopping").Count
  Send-HoldStart
  if (Wait-Until { Pill-Visible } 6) {
    $stoppedNow = $false
    for ($attempt = 0; $attempt -lt 4 -and -not $stoppedNow; $attempt++) {
      $ok = Click-Pill 0.6
      $stoppedNow = Wait-Until { (Log-Lines "dictation stage: stopping").Count -gt $stopBefore } 3
    }
    if ($stoppedNow) {
      Record "pill-click-stop" $true "a body click stopped the take after $($attempt + 1) click(s) (stopping stage through the hotkey's stop path)"
    } else {
      Record "pill-click-stop" $false "clicks ok=$ok, no stopping stage; log: $((Log-Lines 'pill rendered')[-1])"
    }
  } else {
    Record "pill-click-stop" $false "the pill did not show for the click-stop leg"
  }
  Send-HoldEnd
  Start-Sleep -Seconds 2

  # 9 — drag persists: drag the pill +80px right while recording, then the
  # remembered position applies at the next take (pill-geometry.json +
  # the moved rect assert both the move and the persistence)
  Send-HoldStart
  if (Wait-Until { Pill-Visible } 6) {
    $h = Pill-Window
    $rBefore = New-Object DictPillE2E.WinApi+RECT
    [void][DictPillE2E.WinApi]::GetWindowRect($h, [ref]$rBefore)
    [void][DictPillE2E.WinApi]::SetCursorPos($rBefore.Left + 40, ($rBefore.Top + $rBefore.Bottom) / 2)
    Start-Sleep -Milliseconds 150
    [DictPillE2E.WinApi]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 80
    foreach ($step in 1..8) {
      [void][DictPillE2E.WinApi]::SetCursorPos($rBefore.Left + 40 + $step * 10, ($rBefore.Top + $rBefore.Bottom) / 2)
      Start-Sleep -Milliseconds 40
    }
    [DictPillE2E.WinApi]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 400
    $h = Pill-Window
    $rAfter = New-Object DictPillE2E.WinApi+RECT
    [void][DictPillE2E.WinApi]::GetWindowRect($h, [ref]$rAfter)
    $moved = ($rAfter.Left - $rBefore.Left)
    $geometry = Test-Path (Join-Path $appData "pill-geometry.json")
    if ($moved -gt 40 -and $geometry) {
      Record "pill-drag-persist" $true "the pill moved $moved px with the drag and pill-geometry.json was written (remembered position)"
    } else {
      Record "pill-drag-persist" $false "moved=$moved px, geometry=$geometry; rect $($rBefore.Left) -> $($rAfter.Left)"
    }
  } else {
    Record "pill-drag-persist" $false "the pill did not show for the drag leg"
  }
  Send-HoldEnd
  Start-Sleep -Seconds 2

} catch {
  # a mid-run terminating error must name itself: a silent exit without
  # a manifest is a wasted run
  $script:Results += [pscustomobject]@{ scenario = "driver-error"; pass = $false; detail = $_.Exception.ToString() }
} finally {
  try {
    if ($appProc) { $appProc | Stop-Process -Force -ErrorAction SilentlyContinue }
    Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  } catch {}
}

$version = (Get-Item $app).VersionInfo.ProductVersion
$json = @{ os = "windows-dictation-pill"; app_version = $version; scenarios = $script:Results } | ConvertTo-Json -Depth 3
$json | Set-Content (Join-Path $out "e2e-result.json") -Encoding UTF8
$failed = @($script:Results | Where-Object { -not $_.pass })
if ($failed.Count -gt 0) { exit 1 } else { exit 0 }
