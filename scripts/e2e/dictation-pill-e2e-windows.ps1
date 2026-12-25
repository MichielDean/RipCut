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
[DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
public struct RECT { public int Left, Top, Right, Bottom; }
'@ -Name WinApi -Namespace DictPillE2E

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

# last line matching a pattern as `[HH:MM:SS.mmm] ...` → epoch seconds
function Log-LatestTs([string]$pattern) {
  $lines = Log-Lines $pattern
  if ($lines.Count -eq 0) { return $null }
  if ($lines[$lines.Count - 1] -match '^\[(\d\d):(\d\d):(\d\d)\.(\d\d\d)\]') {
    return ([int]$Matches[1]) * 3600 + ([int]$Matches[2]) * 60 + ([int]$Matches[3]) + ([int]$Matches[4]) / 1000.0
  }
  return $null
}

# the receipt log is cleared per app launch to scope the assertions
$pillTitle = "RipCut Dictation"
function Pill-Window {
  return [DictPillE2E.WinApi]::FindWindowW($null, $pillTitle)
}
function Pill-Visible {
  $h = Pill-Window
  return ($h -ne [IntPtr]::Zero) -and [DictPillE2E.WinApi]::IsWindowVisible($h)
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
  [DictPillE2E.WinApi]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 60
  [DictPillE2E.WinApi]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
  return $true
}

$version = ""
try {
  Get-Process -Name ripcut, python -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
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
  Wait-Until { (Test-Path $settings) -and ((Get-Item $settings).LastWriteTime -gt (Get-Date).AddSeconds(-40)) } 20 | Out-Null
  Start-Sleep -Seconds 2

  # 1 — idle receipt (the pill webview's first beat at load)
  $version = ""
  $receipt = Log-Lines "pill rendered: stage=idle"
  if ($receipt.Count -gt 0) {
    if ($receipt[$receipt.Count - 1] -match "app=([\d.]+)") { $version = $Matches[1] }
    $exeVersion = (Get-Item $app).VersionInfo.ProductVersion
    if ($version -eq $exeVersion) {
      Record "pill-idle-receipt" $true "idle mic beat rendered at webview load (app=$version matches the binary)"
    } else {
      Record "pill-idle-receipt" $false "receipt app=$version but binary is $exeVersion (stale frontend)"
    }
  } else {
    Record "pill-idle-receipt" $false "no pill render receipt in $debugLog"
  }

  # 2+3 — hold the chord: pill maps, recording stage renders
  Send-HoldDictate 3000
  # the hold above already released; the window-visible check needs the
  # pill during a hold — run a second hold and probe inside it
  $sawVisible = $false
  $sawRecording = $false
  $holdLenBefore = 0
  [ushort]$VK_CTRL = 0x11; [ushort]$VK_ALT = 0x12; [ushort]$VK_D = 0x44
  [DictPillE2E2.Keys]::Key($VK_CTRL, $false); [DictPillE2E2.Keys]::Key($VK_ALT, $false); [DictPillE2E2.Keys]::Key($VK_D, $false)
  $visibleDeadline = (Get-Date).AddSeconds(8)
  while ((Get-Date) -lt $visibleDeadline) {
    if (Pill-Visible) { $sawVisible = $true; break }
    Start-Sleep -Milliseconds 200
  }
  if ($sawVisible) {
    Start-Sleep -Milliseconds 700
    $sawRecording = Log-Matches "pill rendered: stage=recording"
    # 4 — levels flowing while recording (real mic levels, ~1/s samples)
    Start-Sleep -Milliseconds 1200
    $levels = @(Log-Lines "dictation level: sample=")
    $levelOk = $levels.Count -gt 0
    if ($sawRecording) {
      Record "pill-window-show" $true "the pill window was visible and mapped during the hold (FindWindow + IsWindowVisible)"
    } else {
      Record "pill-window-show" $false "pill visible but no recording receipt; log: $((Log-Lines 'pill rendered')[-1])"
    }
    if ($levelOk) {
      Record "pill-levels" $true "waveform fed off real levels: $($levels[-1]) (+$($levels.Count - 1) more samples)"
    } else {
      Record "pill-levels" $false "no `dictation level:` samples while recording"
    }
  } else {
    Record "pill-window-show" $false "the pill window never became visible during the hold"
    Record "pill-levels" $false "skipped: the pill never showed"
  }

  # 5 — release flips to processing; measure emit→receipt flip
  $releaseStart = Get-Date
  [DictPillE2E2.Keys]::Key($VK_D, $true); [DictPillE2E2.Keys]::Key($VK_ALT, $true); [DictPillE2E2.Keys]::Key($VK_CTRL, $true)
  $flipped = Wait-Until { Log-Matches "pill rendered: stage=(stopping|transcribing|delivered|discarded|error|cancelled)" } 30
  if ($flipped) {
    $emitTs = Log-LatestTs "dictation stage: stopping"
    $renderTs = Log-LatestTs "pill rendered: stage=stopping"
    if ($null -ne $emitTs -and $null -ne $renderTs) {
      $flip = [math]::Round(($renderTs - $emitTs) * 1000)
      if ($flip -le 50 -and $flip -ge 0) {
        Record "pill-flip-latency" $true "event → rendered flip = $flip ms (≤50 ms budget)"
      } else {
        Record "pill-flip-latency" $false "event → rendered flip = $flip ms (budget 50 ms)"
      }
    } else {
      Record "pill-flip-latency" $false "stopping stage emit/receipt pair missing (emit=$emitTs render=$renderTs)"
    }
  } else {
    Record "pill-flip-latency" $false "no terminal-stage receipt within 30 s of the release"
  }

  # 8 — the pill dismisses after the take ends
  $dismissed = Wait-Until { -not (Pill-Visible) } 12
  Record "pill-dismiss" $dismissed "the pill window unmapped after the take ended (stage timer)"

  # 7 — the cancel X: click at ~12% across the body while a fresh take records
  $cancelReceiptBefore = (Log-Lines "pill rendered: stage=cancelled").Count
  Send-HoldStart
  Start-Sleep -Milliseconds 1500
  if (Pill-Visible) {
    $ok = Click-Pill 0.12
    Wait-Until { (Log-Lines "pill rendered: stage=cancelled").Count -gt $cancelReceiptBefore } 10 | Out-Null
    $cancelledNow = (Log-Lines "pill rendered: stage=cancelled").Count -gt $cancelReceiptBefore
    if ($ok -and $cancelledNow) {
      Record "pill-cancel-x" $true "the hover ✕ cancelled the take (receipt + same cancel path as the hotkey)"
    } else {
      Record "pill-cancel-x" $false "click ok=$ok cancelled receipt=$cancelledNow; log: $((Log-Lines 'pill rendered')[-1])"
    }
  } else {
    Record "pill-cancel-x" $false "the pill did not show for the cancel leg"
  }
  Send-HoldEnd
  Start-Sleep -Seconds 2

  # 6 — click-to-stop: a fresh take, a click on the body center stops it
  $stopBefore = (Log-Lines "dictation stage: stopping").Count
  Send-HoldStart
  Start-Sleep -Milliseconds 1500
  if (Pill-Visible) {
    $ok = Click-Pill 0.6
    Wait-Until { (Log-Lines "dictation stage: stopping").Count -gt $stopBefore } 10 | Out-Null
    $stoppedNow = (Log-Lines "dictation stage: stopping").Count -gt $stopBefore
    if ($ok -and $stoppedNow) {
      Record "pill-click-stop" $true "a body click stopped the take (stopping stage fired through the hotkey's stop path)"
    } else {
      Record "pill-click-stop" $false "click ok=$ok stopping receipt=$stoppedNow; log: $((Log-Lines 'pill rendered')[-1])"
    }
  } else {
    Record "pill-click-stop" $false "the pill did not show for the click-stop leg"
  }
  Send-HoldEnd
  Start-Sleep -Seconds 2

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
