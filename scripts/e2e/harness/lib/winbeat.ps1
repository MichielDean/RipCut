## winbeat.ps1 — the windows beat server: ONE powershell process (STA) that
## owns the injected-key state, the WinForms Clipboard and the screen
## geometry for the whole run. The node harness streams one command per
## line over stdin and reads one "ok <result>" line back per command, so
## chords (keydown/keyup pairs) keep their held state between node calls
## the way SendInput semantics require — a fresh process per beat would
## release every held modifier.
##
## Commands:
##   keydown <vk> | keyup <vk> | tap <vk> | sleep <ms> | keys <SendKeys expr>
##   clipset <urlencoded-text> | clipget | clipclear | clipimg <path>
##   clipmarkers (the conceal assert)
##   shot <name> | fg <pid> | getfg | count | scanconsole | quit
param()
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public static class WinE2E {
  static WinE2E() {
    // physical pixels everywhere: an unaware server virtualizes
    // GetWindowRect/SetCursorPos and clicks land outside the pill. Plain
    // statement form: the CI server runs Windows PowerShell 5.1, whose
    // Add-Type compiler is C# 5 (no discard assignments)
    try { SetProcessDPIAware(); } catch {}
  }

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

  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out Rect rc);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool OpenClipboard(IntPtr h);
  [DllImport("user32.dll")] public static extern bool CloseClipboard();
  [DllImport("user32.dll")] public static extern bool IsClipboardFormatAvailable(uint format);
  [DllImport("user32.dll", CharSet = CharSet.Ansi)] public static extern uint RegisterClipboardFormatA(string name);
  public struct Rect { public int Left, Top, Right, Bottom; }
  const uint LEFTDOWN = 0x0002;
  const uint LEFTUP = 0x0004;

  // the pill's physical rect, found by EXACT title: FindWindowW has been
  // observed to miss window handles EnumWindows finds (Mokey), so the
  // lookup is the same enumeration every time
  static IntPtr NamedWindow(string title) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((h, l) => {
      var sb = new StringBuilder(256);
      GetWindowText(h, sb, 256);
      if (sb.ToString() == title) { found = h; return false; }
      return true;
    }, IntPtr.Zero);
    return found;
  }

  public static string PillRect(string title) {
    IntPtr h = NamedWindow(title);
    if (h == IntPtr.Zero) return "";
    Rect r;
    GetWindowRect(h, out r);
    return r.Left + " " + r.Top + " " + (r.Right - r.Left) + " " + (r.Bottom - r.Top);
  }

  public static void Click(int x, int y) {
    SetCursorPos(x, y);
    System.Threading.Thread.Sleep(120); // the click-through poll flips the mode
    mouse_event(LEFTDOWN, 0, 0, 0, UIntPtr.Zero);
    System.Threading.Thread.Sleep(60);
    mouse_event(LEFTUP, 0, 0, 0, UIntPtr.Zero);
  }

  // Drags the named window dx pixels right from a body-anchored grab; the
  // reply is the moved distance (negative: the window was not found).
  public static int DragBy(string title, int dx) {
    IntPtr h = NamedWindow(title);
    if (h == IntPtr.Zero) return -1;
    Rect r;
    GetWindowRect(h, out r);
    int left = r.Left;
    int grabX = left + (r.Right - r.Left) * 2 / 5;
    int y = (r.Top + r.Bottom) / 2;
    SetCursorPos(grabX, y);
    System.Threading.Thread.Sleep(150);
    mouse_event(LEFTDOWN, 0, 0, 0, UIntPtr.Zero);
    System.Threading.Thread.Sleep(80);
    for (int step = 1; step <= 8; step++) {
      SetCursorPos(grabX + (dx / 8) * step, y);
      System.Threading.Thread.Sleep(40);
    }
    mouse_event(LEFTUP, 0, 0, 0, UIntPtr.Zero);
    System.Threading.Thread.Sleep(300);
    IntPtr after = NamedWindow(title);
    if (after == IntPtr.Zero) return -1;
    GetWindowRect(after, out r);
    return r.Left - left;
  }

  // The registered clipboard formats present right now, '|' joined (the
  // concealed dictation write carries the history-exclusion markers the
  // app itself registered).
  public static string ClipMarkers() {
    string[] names = new string[] {
      "ExcludeClipboardContentFromMonitorProcessing",
      "CanIncludeInClipboardHistory",
      "CanUploadToCloudClipboard",
    };
    List<string> present = new List<string>();
    foreach (string n in names) {
      if (ClipFormatPresent(n)) present.Add(n);
    }
    return string.Join("|", present.ToArray());
  }

  static bool ClipFormatPresent(string name) {
    uint f = RegisterClipboardFormatA(name);
    if (f == 0) return false;
    if (!OpenClipboard(IntPtr.Zero)) return false;
    try { return IsClipboardFormatAvailable(f); } finally { CloseClipboard(); }
  }
}
"@

$inputStream = [Console]::In
$output = [Console]::Out

function Send-Reply([string]$s) { $output.WriteLine("ok $s"); $output.Flush() }
function Url-Decode([string]$s) { [System.Uri]::UnescapeDataString($s) }

$VK_ESC = 0x1B

while ($true) {
  $line = $inputStream.ReadLine()
  if ($null -eq $line) { break }
  if ($line -eq 'quit') { break }
  $parts = $line.Split(' ', 2)
  $cmd = $parts[0]
  $arg = if ($parts.Length -gt 1) { $parts[1] } else { '' }
  try {
    switch ($cmd) {
      'keydown' { [WinE2E]::KeyDown([Convert]::ToUInt32($arg, 16)); Send-Reply '' }
      'keyup' { [WinE2E]::KeyUp([Convert]::ToUInt32($arg, 16)); Send-Reply '' }
      'tap' { [WinE2E]::KeyDown([Convert]::ToUInt32($arg, 16)); Start-Sleep -Milliseconds 60; [WinE2E]::KeyUp([Convert]::ToUInt32($arg, 16)); Send-Reply '' }
      'sleep' { Start-Sleep -Milliseconds ([int]$arg); Send-Reply '' }
      'keys' { [System.Windows.Forms.SendKeys]::SendWait((Url-Decode $arg)); Send-Reply '' }
      'clipset' { [System.Windows.Forms.Clipboard]::SetImage([System.Drawing.Image]::FromFile((Url-Decode $arg))); Send-Reply '' }
      'clipclear' { [System.Windows.Forms.Clipboard]::Clear(); Send-Reply '' }
      'clipget' {
        $t = [System.Windows.Forms.Clipboard]::GetText()
        Send-Reply ([System.Uri]::EscapeDataString($t))
      }
      'clipset-b64' {
        [System.Windows.Forms.Clipboard]::SetText([System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String((Url-Decode $arg)))); Send-Reply ''
      }
      'clipimg' {
        $file = (Url-Decode $arg)
        $last = ''
        for ($i = 0; $i -lt 4; $i++) {
          try {
            $bmp = New-Object System.Drawing.Bitmap $file
            [System.Windows.Forms.Clipboard]::Clear()
            Start-Sleep -Milliseconds 150
            [System.Windows.Forms.Clipboard]::SetImage($bmp)
            $bmp.Dispose()
            $last = ''
            break
          } catch { $last = $_.Exception.Message; Start-Sleep -Milliseconds 300 }
        }
        if ($last) {
          $output.WriteLine("err $([System.Uri]::EscapeDataString($last))")
        } else {
          Send-Reply ''
        }
      }
      'clipgettext' {
        Send-Reply ([System.Uri]::EscapeDataString([System.Windows.Forms.Clipboard]::GetText()))
      }
      'pillscan' {
        Send-Reply ([WinE2E]::PillRect('RipCut Dictation'))
      }
      'pillclick' {
        # x y: physical coordinates (the server is DPI-aware)
        [WinE2E]::Click([int]$parts[1], [int]$parts[2])
        Send-Reply ''
      }
      'pilldrag' {
        Send-Reply (([WinE2E]::DragBy('RipCut Dictation', [int]$parts[1])).ToString())
      }
      'bezelscan' {
        Send-Reply (([WinE2E]::VisibleWindowTitles('RipCut') -join '|'))
      }
      'clipmarkers' {
        Send-Reply ([WinE2E]::ClipMarkers())
      }
      'shot' {
        $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
        $bmp = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
        $g.Dispose()
        $bmp.Save((Url-Decode $arg), [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose()
        Send-Reply ''
      }
      'fg' { (New-Object -ComObject WScript.Shell).AppActivate([int]$arg) | Out-Null; Send-Reply '' }
      'getfg' { Send-Reply ([WinE2E]::ForegroundProcessId()) }
      'count' { Send-Reply (@(Get-Process -Name ripcut -ErrorAction SilentlyContinue).Count) }
      'scanconsole' {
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
"@ -ErrorAction SilentlyContinue
        Send-Reply (([ConsoleScan]::Scan() -join ' '))
      }
      default { $output.WriteLine("err unknown command $cmd"); $output.Flush() }
    }
  } catch {
    $err = [System.Uri]::EscapeDataString($_.Exception.Message)
    $output.WriteLine("err $err"); $output.Flush()
  }
}
