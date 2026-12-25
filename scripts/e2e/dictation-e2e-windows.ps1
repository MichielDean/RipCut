# dictation-e2e-windows.ps1 — dictation-delivery end-to-end on a real
# Windows session (Mokey / GitHub runner). The dev-wav trigger
# (--dictate-dev, #195) runs one take through the real chain on the real
# deployment: wav → transport upload → last-dictation slot
# (dictations.json) → dictation paste plan → concealed clipboard write →
# Ctrl+V into the focused mirror target.
#
# Parametrized for Mokey (no local full-crate build): set RIPCUT_E2E_EXE
# to the installed ripcut.exe from the CI artifact.
#
# Asserted on externally observable state:
#   1. the transcript pasted into the mirror target
#   2. the same text recorded as the last-dictation slot (dictations.json)
#   3. clipboard carries ExcludeClipboardContentFromMonitorProcessing
#   4. the concealed write was NOT ingested into clipboard history
#      (stores.json history read through the run's RIPCUT_STORE_KEY)
#
# Endpoint: RIPCUT_DICTATION_ENDPOINT (default: the deployed server).

$ErrorActionPreference = "Stop"

$script:RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$out = if ($env:E2E_OUT) { $env:E2E_OUT } else { Join-Path $script:RepoRoot "e2e-out-dictation" }
$work = Join-Path $out "work"
New-Item -ItemType Directory -Force -Path $work | Out-Null

$app = if ($env:RIPCUT_E2E_EXE) { $env:RIPCUT_E2E_EXE } else { Join-Path $script:RepoRoot "src-tauri\target\release\ripcut.exe" }
$appData = Join-Path $env:APPDATA "app.ripcut.desktop"
$dictations = Join-Path $appData "dictations.json"
$store = Join-Path $appData "stores.json"
$settings = Join-Path $appData "settings.json"
$endpoint = if ($env:RIPCUT_DICTATION_ENDPOINT) { $env:RIPCUT_DICTATION_ENDPOINT } else { "http://192.168.0.138:11435" }
if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
  Write-Host "dictation-e2e-windows: node missing - store reads decrypt through store_read.js (winget install openjs.nodejs)"
  exit 2
}

# the run's store key (the app encrypts stores.json with it; harness reads
# decrypt through store_read.js with the same value)
$rngBytes = New-Object byte[] 32
[System.Security.Cryptography.RandomNumberGenerator]::Fill($rngBytes)
$env:RIPCUT_STORE_KEY = [Convert]::ToBase64String($rngBytes)

Add-Type -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool OpenClipboard(IntPtr hWndNewOwner);
[DllImport("user32.dll")] public static extern bool CloseClipboard();
[DllImport("user32.dll")] public static extern bool IsClipboardFormatAvailable(uint format);
[DllImport("user32.dll")] public static extern uint RegisterClipboardFormatA(string lpszFormat);
'@ -Name ClipApi -Namespace DictE2E
# the app write sets the arboard exclude-from-history/monitoring/cloud
# formats (the ns_pasteboard convention on macOS); each is registered
$EXCLUDE_HISTORY = [DictE2E.ClipApi]::RegisterClipboardFormatA("ExcludeClipboardContentFromMonitorProcessing")
$EXCLUDE_CLOUD = [DictE2E.ClipApi]::RegisterClipboardFormatA("CanUploadToCloudClipboard")
$EXCLUDE_MONITOR = [DictE2E.ClipApi]::RegisterClipboardFormatA("CanIncludeInClipboardHistory")

function Test-PasteboardFormat([uint32]$format) {
  if (-not [DictE2E.ClipApi]::OpenClipboard([IntPtr]::Zero)) { return $false }
  try { return [DictE2E.ClipApi]::IsClipboardFormatAvailable($format) } finally { [DictE2E.ClipApi]::CloseClipboard() | Out-Null }
}

$script:Results = @()
function Record {
  param([string]$scenario, [bool]$pass, [string]$detail)
  $script:Results += [pscustomobject]@{ scenario = $scenario; pass = $pass; detail = $detail }
  if ($pass) { Write-Host "dictation-e2e: pass $scenario" } else { Write-Host "dictation-e2e: FAIL ${scenario}: $detail" }
}

function Wait-Until([scriptblock]$condition, [int]$secs) {
  $deadline = (Get-Date).AddSeconds($secs)
  while ((Get-Date) -lt $deadline) { if (& $condition) { return $true }; Start-Sleep -Milliseconds 300 }
  return $false
}

# a real speech wav: SAPI 16 kHz mono PCM16
$wav = Join-Path $work "fixture.wav"
if (-not (Test-Path $wav)) {
  $fixtureScript = Join-Path $work "make-fixture.ps1"
  @"
Add-Type -AssemblyName System.Speech
`$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
`$fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono)
`$s.SetOutputToWaveFile('$wav', `$fmt)
`$s.Speak('Hello from RipCut dictation delivery, spoken for the end to end run.')
`$s.Dispose()
"@ | Set-Content $fixtureScript -Encoding UTF8
  powershell -NoProfile -ExecutionPolicy Bypass -File $fixtureScript
  if (-not (Test-Path $wav)) { throw "fixture wav was not produced" }
}

try {
  Get-Process -Name ripcut, python -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Wait-Until { $null -eq (Get-Process -Name ripcut -ErrorAction SilentlyContinue) } 5 | Out-Null

  New-Item -ItemType Directory -Force -Path $appData | Out-Null
  Remove-Item $store -Force -ErrorAction SilentlyContinue
  Remove-Item $dictations -Force -ErrorAction SilentlyContinue
  @{
    hotkey = "Ctrl+Shift+V"; hotkey_prev = "Ctrl+Shift+Left"; hotkey_next = "Ctrl+Shift+Right"
    history_limit = 5; start_minimized = $true; move_pasted_to_top = $true; cancel_key = "space"
  } | ConvertTo-Json | Set-Content $settings -Encoding UTF8

  # mirror target: the paste address
  $env:E2E_TARGET_OUT = Join-Path $work "tkbuffer.txt"
  $env:E2E_TARGET_EV = Join-Path $work "tkevents.txt"
  Remove-Item $env:E2E_TARGET_EV -Force -ErrorAction SilentlyContinue
  $py = (Get-Command python -ErrorAction SilentlyContinue).Source
  if (-not $py) { throw "python not found (tk mirror target)" }
  $targetScript = Join-Path $script:RepoRoot "scripts\e2e\mirror-target.py"
  $script:targetProc = Start-Process -FilePath $py -ArgumentList @($targetScript) -PassThru -RedirectStandardOutput (Join-Path $work "target-stdout.log") -RedirectStandardError (Join-Path $work "target-stderr.log")
  Wait-Until { (Test-Path $env:E2E_TARGET_OUT) -and ((Get-Item $env:E2E_TARGET_OUT).Length -gt 0) } 30 | Out-Null

  # the target must already hold the foreground position: the delivery
  # fires after the delay and injects into whatever holds focus
  (New-Object -ComObject WScript.Shell).AppActivate($script:targetProc.Id) | Out-Null
  Add-Type -MemberDefinition '[DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow(); [DllImport("user32.dll")] public static extern int SetForegroundWindow(IntPtr h);' -Name FgApi -Namespace DictE2E
  Add-Type -AssemblyName System.Windows.Forms

  # launch with the dev trigger; delay gives focus time to settle
  $stdoutFile = Join-Path $work "app-stdout.log"
  $stderrFile = Join-Path $work "app-stderr.log"
  $env:RIPCUT_DICTATION_ENDPOINT = $endpoint
  $appProc = Start-Process -FilePath $app -PassThru -RedirectStandardOutput $stdoutFile -RedirectStandardError $stderrFile -ArgumentList @("--dictate-dev", $wav, "--dictate-delay", "8000")
  Wait-Until { (Test-Path $appData) -and (Get-ChildItem $appData -Filter "*" -ErrorAction SilentlyContinue | Measure-Object).Count -gt 0 } 10 | Out-Null

  function Focus-TargetNow {
    (New-Object -ComObject WScript.Shell).AppActivate($script:targetProc.Id) | Out-Null
    if ([DictE2E.FgApi]::GetForegroundWindow() -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 100 }
  }
  Focus-TargetNow

  # wait for the delivery: readback holds something pasted after 'start'
  function Invoke-Readback {
    Focus-TargetNow
    if (Test-Path $env:E2E_TARGET_OUT) { return ((Get-Content $env:E2E_TARGET_OUT -Raw) ?? "").Trim("`r", "`n", " ") }
    return ""
  }
  $pasted = ""
  if (Wait-Until {
        $r = Invoke-Readback
        $r.Length -gt 0 -and $r -ne "start"
      } 90) {
    $r = (Invoke-Readback) -replace '^start', ''
    $pasted = $r.Trim()
    if ($pasted.Length -gt 0) { Record "dictation-deliver" $true "pasted into the focused mirror target: '$($pasted.Substring(0, [Math]::Min(120, $pasted.Length)))'" }
  }
  if ($pasted.Length -eq 0) {
    Record "dictation-deliver" $false "nothing arrived in the mirror target within 90 s"
    if (Test-Path $stderrFile) { Get-Content $stderrFile -Tail 20 | ForEach-Object { Write-Host "appstderr: $_" } }
    exit 1
  }

  # slot recorded, and the slot text matches what got pasted
  Start-Sleep -Seconds 1
  $slotOk = $false; $slotDetail = ""
  try {
    $entriesAndId = Get-Content $dictations -Raw | ConvertFrom-Json
    $entries = $entriesAndId[0]
    $head = $entries[$entries.Count - 1]
    if ($null -eq $head) { $slotDetail = "no entries in the dictation store" }
    elseif ($head.text.Trim() -ne $pasted.Trim()) { $slotDetail = "slot text mismatch: '$($head.text.Substring(0, [Math]::Min(80, $head.text.Length)))' != '$($pasted.Substring(0, [Math]::Min(80, $pasted.Length)))'" }
    elseif ($null -eq $head.id -or $null -eq $head.created_ms) { $slotDetail = "slot shape incomplete" }
    else { $slotOk = $true; $slotDetail = "slot head text matches the pasted transcript (id=$($head.id))" }
  } catch { $slotDetail = "dictations.json unreadable: $_ (path=$dictations)" }
  Record "dictation-slot" $slotOk $slotDetail

  # concealed write shape on the pasteboard
  Start-Sleep -Milliseconds 500
  $hidden = (Test-PasteboardFormat $EXCLUDE_HISTORY) -and (Test-PasteboardFormat $EXCLUDE_MONITOR)
  Record "dictation-conceal" $hidden "ExcludeClipboardContentFromMonitorProcessing + CanIncludeInClipboardHistory present on the pasteboard"

  # poller suppression: the history store must not hold the take
  try {
    $storeJson = node (Join-Path $script:RepoRoot "scripts\e2e\store_read.js") $store | ConvertFrom-Json
    $hits = @($storeJson.history | Where-Object { $_ -is [string] -and $_.Trim() -eq $pasted.Trim() }).Count
    Record "dictation-suppressed" ($hits -eq 0) "clipboard history holds $hits copies of the take (concealed + poller-suppressed)"
  } catch {
    Record "dictation-suppressed" $false "store read failed: $_"
  }
} finally {
  try {
    $appProc | Stop-Process -Force -ErrorAction SilentlyContinue
    if ($script:targetProc) { $script:targetProc | Stop-Process -Force -ErrorAction SilentlyContinue }
    Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  } catch {}
}

# ─── hotkey-triggered legs (#196): the registered dictate chord drives
# capture — no dev trigger. Raw SendInput for the chord (Ctrl+Alt+D,
# hold mode): start, hold, release routes the routed stop path; Esc
# mid-hold cancels; a silent hold discards via the gate. Observables are
# the app log (the register line, the cancel/discard lines) and the
# mirror readback / dictations.json slot for a delivered take.

function Write-DictationSettings {
  param([string]$mode)
  try {
    $existing = if (Test-Path $settings) { Get-Content $settings -Raw | ConvertFrom-Json } else { [pscustomobject]@{} }
  } catch { $existing = [pscustomobject]@{} }
  $existing | Add-Member -NotePropertyName hotkey_dictate -NotePropertyValue "Ctrl+Alt+D" -Force
  $existing | Add-Member -NotePropertyName dictation_trigger_mode -NotePropertyValue $mode -Force
  $existing | ConvertTo-Json -Depth 5 | Set-Content $settings -Encoding UTF8
}

function Log-Contains([string]$needle, [string]$log) {
  # -SimpleMatch with the RAW needle: regex::Escape escapes spaces and
  # quotes on .NET 9, and an escaped needle never matches a literal
  # SimpleMatch probe.
  if (-not (Test-Path $log)) { return $false }
  return (Select-String -Path $log -Pattern $needle -SimpleMatch -Quiet)
}

function Tail-Of([string]$log, [int]$take = 3) {
  if (-not (Test-Path $log)) { return "" }
  return ((Get-Content $log -Tail $take | Select-String "dictation" | ForEach-Object { $_.Line }) -join " ")
}

try {
  # fresh profile state stays from the dev leg; the hotkey app keeps it
  # and adds its own takes
  Write-DictationSettings "hold"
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
'@ -Name Keys2 -Namespace DictE2E2
  [ushort]$VK_CTRL = 0x11; [ushort]$VK_ALT = 0x12; [ushort]$VK_D = 0x44; [ushort]$VK_ESC = 0x1B
  function Send-HoldDictate([int]$ms) {
    [DictE2E2.Keys2]::Key($VK_CTRL, $false); [DictE2E2.Keys2]::Key($VK_ALT, $false); [DictE2E2.Keys2]::Key($VK_D, $false)
    Start-Sleep -Milliseconds $ms
    [DictE2E2.Keys2]::Key($VK_D, $true); [DictE2E2.Keys2]::Key($VK_ALT, $true); [DictE2E2.Keys2]::Key($VK_CTRL, $true)
    Start-Sleep -Milliseconds 400
  }
  Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Wait-Until { $null -eq (Get-Process -Name ripcut -ErrorAction SilentlyContinue) } 5 | Out-Null
  Remove-Item $store -Force -ErrorAction SilentlyContinue
  Remove-Item $dictations -Force -ErrorAction SilentlyContinue

  # fresh mirror target: the focused paste address for this phase
  $env:E2E_TARGET_OUT = Join-Path $work "tkbuffer.txt"
  $env:E2E_TARGET_EV = Join-Path $work "tkevents.txt"
  Remove-Item $env:E2E_TARGET_OUT -Force -ErrorAction SilentlyContinue
  $script:target2Proc = Start-Process -FilePath $py -ArgumentList $targetScript -PassThru -RedirectStandardOutput (Join-Path $work "target2-stdout.log") -RedirectStandardError (Join-Path $work "target2-stderr.log")
  Wait-Until { (Test-Path $env:E2E_TARGET_OUT) -and ((Get-Item $env:E2E_TARGET_OUT).Length -gt 0) } 30 | Out-Null

  $hotkeyLog = Join-Path $work "app-hotkey.log"
  $hotkeyErr = Join-Path $work "app-hotkey-stderr.log"
  $env:RIPCUT_DICTATION_ENDPOINT = $endpoint
  $hotkeyProc = Start-Process -FilePath $app -PassThru -RedirectStandardOutput $hotkeyLog -RedirectStandardError $hotkeyErr
  Wait-Until { (Test-Path $settings) -and ((Get-Item $settings).LastWriteTime -gt (Get-Date).AddSeconds(-30)) } 15 | Out-Null

  # reactive: tauri init takes a few seconds before the registration
  # log line lands
  Wait-Until { Log-Contains 'dictate="Ctrl+Alt+D"' $hotkeyLog } 20 | Out-Null
  if (Log-Contains 'dictate="Ctrl+Alt+D"' $hotkeyLog) {
    Record "dictate-hotkey-register" $true "the dictate chord is an OS-level registration (the shortcuts log names it)"
  } else {
    Record "dictate-hotkey-register" $false "no dictate chord in the registration log: $((($hotkeyLog | ForEach-Object { if (Test-Path $_) { (Select-String -Path $_ -Pattern 'global shortcuts').Line } } ) -join ' '))"
  }

  function Read-Target {
    if (Test-Path $env:E2E_TARGET_OUT) { return ((Get-Content $env:E2E_TARGET_OUT -Raw) ?? "") }
    return ""
  }
  function Target-Appended([int]$offset) {
    $t = Read-Target
    if ($t.Length -le $offset) { return "" }
    return ($t.Substring($offset) -replace "`r|`n", " ").Trim()
  }
  $targetLen = (Read-Target).Length

  # leg 1 — hold-to-talk routes the real chain (Mokey's mic records the
  # room: a silent room gate-discards, sound delivers — either proves the
  # chord press/release drove capture, asserted on the log + state).
  Send-HoldDictate 2600
  # reactive: the stop path runs async — poll for the paste / slot /
  # discard log instead of checking once
  $routed = Wait-Until {
    ((Target-Appended $targetLen).Length -gt 0) -or (Test-Path $dictations) -or
      (Log-Contains "dictation take discarded" $hotkeyLog)
  } 45
  $slotUpdated = (Test-Path $dictations)
  $appended = (Target-Appended $targetLen)
  $discarded = Log-Contains "dictation take discarded" $hotkeyLog
  if (($appended.Length -gt 0) -or $slotUpdated) {
    Record "dictate-hotkey-hold" $true "held Ctrl+Alt+D drove capture→stop: target got '$($appended.Substring(0, [Math]::Min(90, $appended.Length)))' (or a slot was recorded: dictations.json exists)"
  } elseif ($discarded) {
    Record "dictate-hotkey-hold" $true "held Ctrl+Alt+D drove capture→stop: the gate discarded the room (silent mic), no paste"
  } else {
    Record "dictate-hotkey-hold" $false "no paste, no slot, no discard log; log: $(Tail-Of $hotkeyLog)"
  }

  # leg 2 — the cancel gesture mid-take: ESC down while held, then release
  $cancelLen = (Read-Target).Length
  [DictE2E2.Keys2]::Key($VK_CTRL, $false); [DictE2E2.Keys2]::Key($VK_ALT, $false); [DictE2E2.Keys2]::Key($VK_D, $false)
  Start-Sleep -Milliseconds 900
  [DictE2E2.Keys2]::Key($VK_ESC, $false); Start-Sleep -Milliseconds 160; [DictE2E2.Keys2]::Key($VK_ESC, $true)
  Start-Sleep -Milliseconds 400
  [DictE2E2.Keys2]::Key($VK_D, $true); [DictE2E2.Keys2]::Key($VK_ALT, $true); [DictE2E2.Keys2]::Key($VK_CTRL, $true)
  Start-Sleep -Milliseconds 400
  Wait-Until { Log-Contains "dictation take cancelled (discard gesture)" $hotkeyLog } 15 | Out-Null
  $cancelled = Log-Contains "dictation take cancelled (discard gesture)" $hotkeyLog
  $noPaste = -not (Wait-Until { (Target-Appended $cancelLen).Length -gt 0 } 10)
  if ($cancelled -and $noPaste) {
    Record "dictate-esc-cancel" $true "ESC mid-hold cancelled the take (log), the later release pasted nothing"
  } else {
    Record "dictate-esc-cancel" $false "cancelled=$cancelled noPaste=$noPaste; log: $(Tail-Of $hotkeyLog 2)"
  }

  # leg 3 — silent hold discards without speech
  Send-HoldDictate 1700
  Wait-Until { Log-Contains "dictation take discarded" $hotkeyLog } 40 | Out-Null
  $silentDiscard = Log-Contains "dictation take discarded" $hotkeyLog
  $silentNoPaste = -not (Wait-Until { (Target-Appended $targetLen).Length -gt 0 } 30)
  if ($silentDiscard -and $silentNoPaste) {
    Record "dictate-silent-discard" $true "release with no speech discards silently (gate log), no paste"
  } elseif (-not $silentDiscard) {
    Record "dictate-silent-discard" $false "no gate-discard log within 40 s (a delivered take means the mic gated open); log: $(Tail-Of $hotkeyLog 3)"
  } else {
    $junk = ((Read-Target).Substring($targetLen) -replace "`r|`n", " ").Trim()
    Record "dictate-silent-discard" $false "discard path ran but the target received text: $($junk.Substring(0, [Math]::Min(90, $junk.Length)))"
  }

} finally {
  try {
    if ($hotkeyProc) { $hotkeyProc | Stop-Process -Force -ErrorAction SilentlyContinue }
    if ($script:target2Proc) { $script:target2Proc | Stop-Process -Force -ErrorAction SilentlyContinue }
    Get-Process -Name ripcut -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  } catch {}
}

$json = @{ os = "windows-dictation"; scenarios = $script:Results } | ConvertTo-Json -Depth 3
$json | Set-Content (Join-Path $out "e2e-result.json") -Encoding UTF8
$failed = @($script:Results | Where-Object { -not $_.pass })
if ($failed.Count -gt 0) { exit 1 } else { exit 0 }
