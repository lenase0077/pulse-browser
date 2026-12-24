# ONE targeted, bounded, REAL WebView2 verification for rune-shell shared
# persistent profile. Isolated throwaway LOCALAPPDATA; no real user data;
# no production changes; no broad tests. Reuses production
# examples/seed_permission.rs (built by the caller) to seed a saved
# notification ALLOW BEFORE startup.
#
# CHECK 1: cookie written in one tab visible in another + persists after restart.
# CHECK 2: seeded saved notification ALLOW revoked before first remote navigation.
#
# WARNING: DISRUPTIVE / VISIBLE WINDOW. This script launches real rune-shell
# WebView2 windows (no SendKeys/mouse automation, but visible GUI windows can
# interrupt or steal focus depending on Windows behavior). Do NOT run from an
# agent while a user is working. Preferred non-disruptive coverage: headless
# Rune tree/unit tests (cargo test) and documented selftest modes run only on an
# isolated desktop/session with explicit opt-in.
param(
    [string]$SeedPermissionExe = '',
    [string]$RuneShellExe = '',
    [int]$Port = 18766,
    [switch]$AllowVisibleWindow
)

if (-not $AllowVisibleWindow -and $env:RUNE_SHELL_ALLOW_VISIBLE_SMOKE -ne '1') {
    throw @"
REFUSED: shared-profile-smoke.ps1 launches visible rune-shell WebView2 windows and may interrupt active work.
Run only on an isolated desktop/session. Opt in explicitly with:
  -AllowVisibleWindow  OR  RUNE_SHELL_ALLOW_VISIBLE_SMOKE=1
Preferred non-disruptive checks: cargo test in experiments/rune-shell (headless Rune tree/unit tests).
See experiments/rune-shell/README.md "Non-disruptive testing" section.
"@
}

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($SeedPermissionExe)) {
    $SeedPermissionExe = Join-Path $PSScriptRoot '......	argetdebugexamplesseed_permission.exe'
}
if ([string]::IsNullOrWhiteSpace($RuneShellExe)) {
    $RuneShellExe = Join-Path $PSScriptRoot '..	argetdebugune-shell.exe'
}

$experiment = Split-Path -Parent $PSScriptRoot

$tmpBase = Join-Path ([System.IO.Path]::GetTempPath()) 'opencode'
New-Item -ItemType Directory -Force -Path $tmpBase | Out-Null
$root = Join-Path $tmpBase ('rune-shared-profile-' + [guid]::NewGuid())
$localAppData = Join-Path $root 'LocalAppData'
$profile = Join-Path $localAppData 'RuneShell\WebView2'
$scratchSession = Join-Path $root 'session.json'
$scratchBookmarks = Join-Path $root 'bookmarks.json'
New-Item -ItemType Directory -Force -Path $localAppData | Out-Null

$origin = "http://127.0.0.1:$Port"
$server = $null
$prevLocalAppData = $env:LOCALAPPDATA
$prevTemp = $env:TEMP

try {
    $fixture = Join-Path $experiment 'testsshared-profile-fixture.cjs'
    $server = Start-Process -FilePath 'node.exe' -ArgumentList @(('"' + $fixture + '"'), "$Port") -PassThru -WindowStyle Hidden
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    $up = $false
    do { Start-Sleep -Milliseconds 200; try { $null = Invoke-WebRequest -UseBasicParsing "$origin/" -TimeoutSec 2; $up = $true } catch { } } while (-not $up -and [DateTime]::UtcNow -lt $deadline)
    if (-not $up) { throw 'fixture server did not start' }

    $env:LOCALAPPDATA = $localAppData

    if (-not (Test-Path $SeedPermissionExe)) { throw "seed_permission not found: $SeedPermissionExe" }
    & $SeedPermissionExe $profile $origin
    if ($LASTEXITCODE -ne 0) { throw "seed_permission failed: $LASTEXITCODE" }
    if (-not (Test-Path $profile)) { throw "seeded profile not found: $profile" }
    $prefs = Get-ChildItem -Recurse -Force -Path $profile | Where-Object { -not $_.PSIsContainer -and $_.Name -eq 'Preferences' } | Select-Object -First 1 -ExpandProperty FullName
    if (-not $prefs) { throw 'Preferences not found in seeded profile' }
    $json = Get-Content $prefs -Raw | ConvertFrom-Json
    $notif = $json.profile.content_settings.exceptions.notifications
    $seeded = $notif.PSObject.Properties | Where-Object { $_.Name -eq ($origin + ',*') } | Select-Object -First 1
    if (-not $seeded) { throw ("no persisted notification grant for " + $origin) }
    if ([int]$seeded.Value.setting -ne 1) { throw ("seeded grant not ALLOW (setting=1): " + $seeded.Value.setting) }
    Write-Output ("CHECK2_seed persisted_ALLOW_setting=1 origin=" + $origin + " preferences=" + $prefs)

    $env:RUNE_SHELL_SHARED_PROFILE_SELFTEST = '1'
    $env:RUNE_SHELL_PROBE_PHASE = 'fresh'
    $env:RUNE_SHELL_PROBE_ORIGIN = $origin
    $env:RUNE_SHELL_SESSION = $scratchSession
    $env:RUNE_SHELL_BOOKMARKS = $scratchBookmarks
    $env:RUNE_PERF_WARN = '0'
    $prevEAP = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    & $RuneShellExe
    $freshExit = $LASTEXITCODE

    $env:RUNE_SHELL_PROBE_PHASE = 'restart'
    & $RuneShellExe
    $restartExit = $LASTEXITCODE
    $ErrorActionPreference = $prevEAP

    Write-Output ("RESULT fresh_exit=" + $freshExit + " restart_exit=" + $restartExit)
    Write-Output ("isolated_LOCALAPPDATA=" + $localAppData)
} finally {
    $env:LOCALAPPDATA = $prevLocalAppData
    $env:TEMP = $prevTemp
    if ($server -and -not $server.HasExited) { Stop-Process -Id $server.Id -Force }
}
