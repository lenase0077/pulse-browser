# Bounded real GUI automation: repeated Ctrl+T / Ctrl+W must work while
# WebView2 page has focus AND while Rune toolbar has focus.
# Isolated env only; no production data; no user browser killed.
# Observes real stdout log lines emitted by rune-shell.
#
# WARNING: DISRUPTIVE / FOCUS-STEALING. This script creates a real visible
# rune-shell window, brings it to the foreground, moves the mouse, clicks, and
# sends global Ctrl+T/Ctrl+W keys via SendKeys. It WILL interrupt the user's
# desktop session. Do NOT run it from an agent while a user is working.
# Preferred non-disruptive coverage: headless Rune tree/unit tests in
# experiments/rune-shell/src/main.rs (cargo test) and bounded selftest env
# modes documented in README. Focus-dependent WebView2 shortcuts cannot be
# proven headlessly; run this only on an isolated desktop/session with explicit
# opt-in.
param(
  [string]$Exe = (Join-Path $PSScriptRoot '..\target\debug\rune-shell.exe'),
  [switch]$AllowFocusStealing
)

if (-not $AllowFocusStealing -and $env:RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE -ne '1') {
  throw @"
REFUSED: shortcut-focus-smoke.ps1 is disruptive (visible window + foreground + mouse + global SendKeys).
It steals focus and interrupts active work. Run only on an isolated desktop/session.
Opt in explicitly with: -AllowFocusStealing  OR  RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE=1
Preferred non-disruptive checks: cargo test in experiments/rune-shell (headless Rune tree/unit tests).
See experiments/rune-shell/README.md "Non-disruptive testing" section.
"@
}

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class ShortcutSmokeNative {
  public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, UIntPtr dwExtraInfo);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string lpClassName, string lpWindowName);
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
  public static IntPtr FindMainWindowForPid(uint pid) {
    IntPtr found = IntPtr.Zero;
    EnumWindows((hWnd, lParam) => {
      uint wpid; GetWindowThreadProcessId(hWnd, out wpid);
      if (wpid != pid) return true;
      if (!IsWindowVisible(hWnd)) return true;
      var sb = new StringBuilder(512);
      GetWindowText(hWnd, sb, sb.Capacity);
      var t = sb.ToString();
      if (string.IsNullOrEmpty(t)) return true;
      if (t.IndexOf("Pulse", StringComparison.OrdinalIgnoreCase) >= 0) { found = hWnd; return false; }
      if (found == IntPtr.Zero) found = hWnd;
      return true;
    }, IntPtr.Zero);
    if (found == IntPtr.Zero) {
      IntPtr byName = FindWindow(null, "Pulse Browser");
      if (byName != IntPtr.Zero) {
        uint wpid; GetWindowThreadProcessId(byName, out wpid);
        if (wpid == pid) found = byName;
      }
    }
    return found;
  }
}
"@

function Wait-Until([scriptblock]$Check, [string]$Message, [int]$Seconds = 30) {
  $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
  do {
    $r = & $Check
    if ($r) { return $r }
    Start-Sleep -Milliseconds 200
  } while ([DateTime]::UtcNow -lt $deadline)
  throw "Timed out: $Message"
}

function Get-TabCount([string]$LogPath) {
  if (-not (Test-Path $LogPath)) { return 0 }
  $text = Get-Content $LogPath -Raw -ErrorAction SilentlyContinue
  if (-not $text) { return 0 }
  # last "tabs=N" from add/close logs
  $m = [regex]::Matches($text, 'RUNE_SHELL_TABS (?:add|close)[^\n]*?tabs=(\d+)')
  if ($m.Count -eq 0) { return 1 }
  return [int]$m[$m.Count - 1].Groups[1].Value
}

function Wait-TabCount([string]$LogPath, [int]$Expected, [string]$What, [int]$Seconds = 15) {
  Wait-Until {
    $c = Get-TabCount $LogPath
    if ($c -eq $Expected) { return $c }
    $null
  } "tab count == $Expected ($What); last=$(Get-TabCount $LogPath)" $Seconds | Out-Null
}

function Click-Point([int]$X, [int]$Y) {
  [ShortcutSmokeNative]::SetCursorPos($X, $Y) | Out-Null
  Start-Sleep -Milliseconds 80
  [ShortcutSmokeNative]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero) # left down
  Start-Sleep -Milliseconds 40
  [ShortcutSmokeNative]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero) # left up
  Start-Sleep -Milliseconds 200
}

function Get-MainHwnd($Proc) {
  $Proc.Refresh()
  $h = [ShortcutSmokeNative]::FindMainWindowForPid([uint32]$Proc.Id)
  if ($h -ne [IntPtr]::Zero) { return $h }
  if ($Proc.MainWindowHandle -ne 0) { return [IntPtr]$Proc.MainWindowHandle }
  return [IntPtr]::Zero
}

function Focus-Window($Proc) {
  $h = Get-MainHwnd $Proc
  if ($h -ne [IntPtr]::Zero) {
    [ShortcutSmokeNative]::ShowWindowAsync($h, 9) | Out-Null # SW_RESTORE
    [ShortcutSmokeNative]::SetForegroundWindow($h) | Out-Null
    Start-Sleep -Milliseconds 200
  }
}

function Get-WindowRect($Proc) {
  $h = Get-MainHwnd $Proc
  if ($h -eq [IntPtr]::Zero) { throw 'No window handle' }
  $r = New-Object ShortcutSmokeNative+RECT
  if (-not [ShortcutSmokeNative]::GetWindowRect($h, [ref]$r)) { throw 'GetWindowRect failed' }
  return $r
}

function Focus-Page($Proc) {
  Focus-Window $Proc
  $r = Get-WindowRect $Proc
  $cx = [int](($r.Left + $r.Right) / 2)
  # click well below chrome; use 280px from top as safe content area
  $cy = [int]($r.Top + 280)
  Click-Point $cx $cy
  Start-Sleep -Milliseconds 300
}

function Focus-Toolbar($Proc) {
  Focus-Window $Proc
  $r = Get-WindowRect $Proc
  $cx = [int](($r.Left + $r.Right) / 2)
  # address bar row inside chrome
  $cy = [int]($r.Top + 95)
  Click-Point $cx $cy
  Start-Sleep -Milliseconds 250
  try {
    $h = Get-MainHwnd $Proc
    if ($h -ne [IntPtr]::Zero) {
      $root = [System.Windows.Automation.AutomationElement]::FromHandle($h)
      $cond = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::AutomationIdProperty, 'address')
      $addr = $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
      if ($addr) {
        try { $addr.SetFocus() } catch {}
      }
    }
  } catch {}
  Start-Sleep -Milliseconds 200
}

if (-not (Test-Path $Exe)) { throw "rune-shell executable not found: $Exe" }

$tmpBase = Join-Path ([System.IO.Path]::GetTempPath()) 'opencode'
New-Item -ItemType Directory -Force -Path $tmpBase | Out-Null
$rootDir = Join-Path $tmpBase ('rune-shortcut-smoke-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $rootDir | Out-Null
$localAppData = Join-Path $rootDir 'LocalAppData'
$logOut = Join-Path $rootDir 'rune-shell.out.log'
$logErr = Join-Path $rootDir 'rune-shell.err.log'
New-Item -ItemType Directory -Force -Path $localAppData | Out-Null

$prevLocal = $env:LOCALAPPDATA
$prevTemp = $env:TEMP
$prevTmp = $env:TMP
$prevSession = $env:RUNE_SHELL_SESSION
$prevBookmarks = $env:RUNE_SHELL_BOOKMARKS
$prevSelftest = $env:RUNE_SHELL_SELFTEST
$prevShared = $env:RUNE_SHELL_SHARED_PROFILE_SELFTEST
$prevWarn = $env:RUNE_PERF_WARN
$proc = $null
try {
  $env:LOCALAPPDATA = $localAppData
  $env:TEMP = $rootDir
  $env:TMP = $rootDir
  $env:RUNE_SHELL_SESSION = Join-Path $rootDir 'session.json'
  $env:RUNE_SHELL_BOOKMARKS = Join-Path $rootDir 'bookmarks.json'
  Remove-Item Env:\RUNE_SHELL_SELFTEST -ErrorAction SilentlyContinue
  Remove-Item Env:\RUNE_SHELL_SHARED_PROFILE_SELFTEST -ErrorAction SilentlyContinue
  Remove-Item Env:\RUNE_SHELL_ZOOM_SELFTEST -ErrorAction SilentlyContinue
  Remove-Item Env:\RUNE_SHELL_BOOKMARK_SELFTEST -ErrorAction SilentlyContinue
  Remove-Item Env:\RUNE_SHELL_SESSION_SELFTEST -ErrorAction SilentlyContinue
  $env:RUNE_PERF_WARN = '0'

  $proc = Start-Process -FilePath $Exe -PassThru -RedirectStandardOutput $logOut -RedirectStandardError $logErr
  Wait-Until {
    $proc.Refresh()
    if ($proc.HasExited) { throw "rune-shell exited early: $($proc.ExitCode)" }
    $text = if (Test-Path $logOut) { Get-Content $logOut -Raw -ErrorAction SilentlyContinue } else { '' }
    $ready = ($text -match 'permissions_ready=true' -or $text -match 'permission_gate ready') -and ($text -match 'local_page_loaded=true' -or $text -match 'RUNE_SHELL current_url resolved=https://rune-home.localhost/')
    if (-not $ready) { return $null }
    $h = Get-MainHwnd $proc
    if ($h -eq [IntPtr]::Zero) { return $null }
    return $true
  } 'rune-shell window + permissions ready + local page' 60 | Out-Null

  Start-Sleep -Milliseconds 1000
  Write-Output "PASS startup permissions_ready and local page loaded"

  # --- PAGE FOCUSED: repeated Ctrl+T, then repeated Ctrl+W ---
  Focus-Page $proc
  for ($i = 1; $i -le 3; $i++) {
    Focus-Window $proc
    [System.Windows.Forms.SendKeys]::SendWait('^t')
    Wait-TabCount $logOut (1 + $i) "page-focus Ctrl+T #$i" 15
  }
  Write-Output "PASS page-focus repeated Ctrl+T created tabs (count=$(Get-TabCount $logOut))"

  Focus-Page $proc
  for ($i = 1; $i -le 3; $i++) {
    Focus-Window $proc
    [System.Windows.Forms.SendKeys]::SendWait('^w')
    $expected = 4 - $i
    Wait-TabCount $logOut $expected "page-focus Ctrl+W #$i" 15
  }
  Write-Output "PASS page-focus repeated Ctrl+W closed tabs (count=$(Get-TabCount $logOut))"

  # --- TOOLBAR FOCUSED: repeated Ctrl+T, then repeated Ctrl+W ---
  Focus-Toolbar $proc
  for ($i = 1; $i -le 3; $i++) {
    Focus-Window $proc
    [System.Windows.Forms.SendKeys]::SendWait('^t')
    Wait-TabCount $logOut (1 + $i) "toolbar-focus Ctrl+T #$i" 15
  }
  Write-Output "PASS toolbar-focus repeated Ctrl+T created tabs (count=$(Get-TabCount $logOut))"

  Focus-Toolbar $proc
  for ($i = 1; $i -le 3; $i++) {
    Focus-Window $proc
    [System.Windows.Forms.SendKeys]::SendWait('^w')
    $expected = 4 - $i
    Wait-TabCount $logOut $expected "toolbar-focus Ctrl+W #$i" 15
  }
  Write-Output "PASS toolbar-focus repeated Ctrl+W closed tabs (count=$(Get-TabCount $logOut))"

  Write-Output "RESULT PASS repeated Ctrl+T/Ctrl+W worked with page focus and toolbar focus"
}
finally {
  if ($proc -and -not $proc.HasExited) {
    try { $proc.CloseMainWindow() | Out-Null } catch {}
    Start-Sleep -Milliseconds 800
    $proc.Refresh()
    if (-not $proc.HasExited) { try { Stop-Process -Id $proc.Id -Force } catch {} }
  }
  $env:LOCALAPPDATA = $prevLocal
  $env:TEMP = $prevTemp
  $env:TMP = $prevTmp
  if ($null -eq $prevSession) { Remove-Item Env:\RUNE_SHELL_SESSION -ErrorAction SilentlyContinue } else { $env:RUNE_SHELL_SESSION = $prevSession }
  if ($null -eq $prevBookmarks) { Remove-Item Env:\RUNE_SHELL_BOOKMARKS -ErrorAction SilentlyContinue } else { $env:RUNE_SHELL_BOOKMARKS = $prevBookmarks }
  if ($null -eq $prevSelftest) { Remove-Item Env:\RUNE_SHELL_SELFTEST -ErrorAction SilentlyContinue } else { $env:RUNE_SHELL_SELFTEST = $prevSelftest }
  if ($null -eq $prevShared) { Remove-Item Env:\RUNE_SHELL_SHARED_PROFILE_SELFTEST -ErrorAction SilentlyContinue } else { $env:RUNE_SHELL_SHARED_PROFILE_SELFTEST = $prevShared }
  if ($null -eq $prevWarn) { Remove-Item Env:\RUNE_PERF_WARN -ErrorAction SilentlyContinue } else { $env:RUNE_PERF_WARN = $prevWarn }
  Write-Output "LOG_OUT=$logOut"
  Write-Output "LOG_ERR=$logErr"
}
