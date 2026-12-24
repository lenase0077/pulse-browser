# Headless UI snapshot for rune-shell (Rune tooling: --tree/--snap, no visible window).
# Non-disruptive: no foreground window, no global input, no autorestart.
# Uses an isolated temp profile/session/bookmarks by default.
#
# Usage (from experiments/rune-shell):
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\headless-ui-snapshot.ps1 -Mode tree
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\headless-ui-snapshot.ps1 -Mode snap -OutFile .\artifacts\ui.png
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\headless-ui-snapshot.ps1 -Mode tree -Size 560x720 -Settle
#
# Notes:
# - Requires a built rune-shell binary (or pass -Build to cargo build --release first).
# - Headless Rune tooling renders offscreen; it does not open a visible GUI window.
# - This is NOT a pixel-verified WebView2 page capture. --snap captures Rune's rendered output;
#   WebView2 child composition/page pixels may be unavailable/unverified in headless captures.
# - Uses isolated LOCALAPPDATA/TEMP/session/bookmarks under %TEMP%\opencode\rune-shell-headless-*.
# - No global install. No production Pulse data is touched.

[CmdletBinding()]
param(
  [ValidateSet('tree', 'snap')]
  [string]$Mode = 'tree',

  [string]$OutFile = '',

  [string]$Size = '900x720',

  [switch]$Settle,

  [string]$At = '0.5',

  [string]$Exe = '',

  [switch]$Build,

  [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$runeShellDir = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$timestamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$isolatedRoot = Join-Path $env:TEMP ("opencode\rune-shell-headless-" + $timestamp + "-" + $PID)
$localAppData = Join-Path $isolatedRoot 'LocalAppData'
$appData = Join-Path $isolatedRoot 'AppData'
$tempDir = Join-Path $isolatedRoot 'Temp'
$sessionFile = Join-Path $isolatedRoot 'session.json'
$bookmarksFile = Join-Path $isolatedRoot 'bookmarks.json'
$logOut = Join-Path $isolatedRoot 'rune-shell.out.log'
$logErr = Join-Path $isolatedRoot 'rune-shell.err.log'

if (-not $OutFile) {
  $ext = if ($Mode -eq 'tree') { 'json' } else { 'png' }
  $OutFile = Join-Path $isolatedRoot ("ui-snapshot.$ext")
}
$OutFile = [System.IO.Path]::GetFullPath($OutFile)
$outDir = Split-Path -Parent $OutFile
if ($outDir -and -not (Test-Path $outDir)) { New-Item -ItemType Directory -Force -Path $outDir | Out-Null }

if (-not $Exe) {
  $Exe = Join-Path $runeShellDir 'target\release\rune-shell.exe'
  if (-not (Test-Path $Exe)) {
    $Exe = Join-Path $runeShellDir 'target\debug\rune-shell.exe'
  }
}

if ($Build) {
  Write-Host "[headless-snapshot] building rune-shell (release)..." -ForegroundColor Cyan
  if (-not $DryRun) {
    Push-Location $runeShellDir
    try {
      & cargo build --release
      if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed: $LASTEXITCODE" }
    } finally { Pop-Location }
    $Exe = Join-Path $runeShellDir 'target\release\rune-shell.exe'
  }
}

if (-not $DryRun -and -not (Test-Path $Exe)) {
  throw "rune-shell executable not found: $Exe. Pass -Build or -Exe <path>."
}

New-Item -ItemType Directory -Force -Path $localAppData, $appData, $tempDir | Out-Null

$argList = @()
if ($Mode -eq 'tree') {
  $argList += @('--tree', $OutFile)
} else {
  $argList += @('--snap', $OutFile)
}
$argList += @('--size', $Size, '--at', $At)
if ($Settle) { $argList += '--settle' }

# Isolated environment; no production Pulse data; no visible smoke flags.
$oldEnv = @{}
$setEnv = @{
  'LOCALAPPDATA' = $localAppData
  'APPDATA' = $appData
  'TEMP' = $tempDir
  'TMP' = $tempDir
  'RUNE_SHELL_SESSION' = $sessionFile
  'RUNE_SHELL_BOOKMARKS' = $bookmarksFile
  'RUNE_PERF_WARN' = '0'
}
foreach ($k in $setEnv.Keys) {
  $oldEnv[$k] = [Environment]::GetEnvironmentVariable($k, 'Process')
  [Environment]::SetEnvironmentVariable($k, $setEnv[$k], 'Process')
}

# Ensure disruptive smoke flags are not inherited.
$remove = @(
  'RUNE_SHELL_SELFTEST','RUNE_SHELL_BOOKMARK_SELFTEST','RUNE_SHELL_SESSION_SELFTEST',
  'RUNE_SHELL_SHARED_PROFILE_SELFTEST','RUNE_SHELL_ZOOM_SELFTEST',
  'RUNE_SHELL_ISOLATED_WIN32_CHILD','RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE',
  'RUNE_SHELL_ALLOW_VISIBLE_SMOKE','RUNE_SHELL_SHORTCUT_FOCUS_SELFTEST'
)
foreach ($k in $remove) {
  if (-not $oldEnv.ContainsKey($k)) { $oldEnv[$k] = [Environment]::GetEnvironmentVariable($k, 'Process') }
  Remove-Item "Env:$k" -ErrorAction SilentlyContinue
}

Write-Host "[headless-snapshot] mode=$Mode size=$Size at=$At settle=$($Settle.IsPresent)" -ForegroundColor Cyan
Write-Host "[headless-snapshot] exe=$Exe" -ForegroundColor DarkGray
Write-Host "[headless-snapshot] out=$OutFile" -ForegroundColor DarkGray
Write-Host "[headless-snapshot] isolated=$isolatedRoot" -ForegroundColor DarkGray
Write-Host "[headless-snapshot] command: $Exe $($argList -join ' ')" -ForegroundColor DarkGray

if ($DryRun) {
  Write-Host "[headless-snapshot] dry-run; no process launched." -ForegroundColor Yellow
  exit 0
}

try {
  Push-Location $runeShellDir
  $prevEAP = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try {
    & $Exe @argList *> $logOut
    $exit = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = $prevEAP
    Pop-Location
  }

  if ($exit -ne 0) {
    Write-Host "[headless-snapshot] FAILED exit=$exit" -ForegroundColor Red
    if (Test-Path $logOut) { Get-Content -Tail 120 $logOut | Write-Host }
    exit $exit
  }

  if (-not (Test-Path $OutFile)) {
    throw "Snapshot command exited 0 but output file missing: $OutFile"
  }

  $item = Get-Item $OutFile
  Write-Host "[headless-snapshot] OK output=$($item.FullName) bytes=$($item.Length)" -ForegroundColor Green
  Write-Host "[headless-snapshot] log=$logOut" -ForegroundColor DarkGray
  Write-Host "[headless-snapshot] NOTE: headless Rune tooling capture; WebView2 child page pixels may be unverified in --snap mode." -ForegroundColor DarkYellow
  exit 0
} finally {
  foreach ($k in $oldEnv.Keys) {
    $v = $oldEnv[$k]
    if ($null -eq $v -or $v -eq '') { Remove-Item "Env:$k" -ErrorAction SilentlyContinue }
    else { [Environment]::SetEnvironmentVariable($k, $v, 'Process') }
  }
}
