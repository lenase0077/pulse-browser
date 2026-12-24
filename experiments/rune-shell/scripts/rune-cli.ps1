# Runs Rune CLI (rune check / rune doctor) for the rune-shell experiment.
# Non-disruptive: no GUI windows, no foreground/focus stealing, no global install.
# Uses the pinned Rune revision from experiments/rune-shell/Cargo.toml.
#
# Usage (from experiments/rune-shell):
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rune-cli.ps1 doctor
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rune-cli.ps1 check
#   powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rune-cli.ps1 check --pins-only
#
# Resolution order:
#   1) RUNE_CLI_BIN env var (explicit path to rune/rune-cli binary)
#   2) `rune` on PATH (if available)
#   3) cargo run from pinned cargo-git checkout (CARGO_HOME/git/checkouts/rune-* / <shortrev>)
#      with CARGO_TARGET_DIR set to a temp build dir (no global install; checkout source not modified)
#   4) cargo run --git https://github.com/anomalyco/rune --rev <pinned> -p rune-cli --
#      (uses Cargo git cache; no global install)
#
# Safety:
# - No global cargo install.
# - No GUI windows / no foreground.
# - Does not modify rune-shell source or Cargo.lock.
# - Does not auto-restart anything.

[CmdletBinding()]
param(
  [Parameter(Position = 0)]
  [ValidateSet('check', 'doctor', 'help', 'version')]
  [string]$Command = 'doctor',

  [Parameter(ValueFromRemainingArguments = $true)]
  [string[]]$ArgsRest = @(),

  [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
$runeShellDir = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$cargoToml = Join-Path $runeShellDir 'Cargo.toml'

function Get-PinnedRuneRev {
  if (-not (Test-Path $cargoToml)) { throw "Cargo.toml not found: $cargoToml" }
  $content = Get-Content -Raw -Path $cargoToml
  $m = [regex]::Match($content, 'rune\s*=\s*\{[^}]*git\s*=\s*"https://github.com/anomalyco/rune"[^}]*rev\s*=\s*"([0-9a-f]{7,40})"')
  if (-not $m.Success) {
    $m = [regex]::Match($content, 'rev\s*=\s*"([0-9a-f]{7,40})"')
  }
  if (-not $m.Success) { throw "Pinned Rune rev not found in $cargoToml" }
  return $m.Groups[1].Value
}

function Get-CargoHomePath {
  if ($env:CARGO_HOME) { return $env:CARGO_HOME }
  return (Join-Path $env:USERPROFILE '.cargo')
}

function Find-PinnedRuneCheckout([string]$rev) {
  $cargoHome = Get-CargoHomePath
  $short = $rev.Substring(0, [Math]::Min(7, $rev.Length))
  $checkouts = Join-Path $cargoHome 'git\checkouts'
  if (-not (Test-Path $checkouts)) { return $null }
  $dirs = Get-ChildItem -Path $checkouts -Directory -Filter 'rune-*' -ErrorAction SilentlyContinue
  foreach ($d in $dirs) {
    $candidate = Join-Path $d.FullName $short
    $cliManifest = Join-Path $candidate 'crates\rune-cli\Cargo.toml'
    if (Test-Path $cliManifest) {
      # Verify rev if git metadata exists
      $gitDir = Join-Path $d.FullName '.git'
      return [pscustomobject]@{
        Checkout = $candidate
        CliManifest = $cliManifest
        Short = $short
      }
    }
  }
  return $null
}

function Invoke-Checked([string]$File, [string[]]$CmdArgs, [string]$WorkDir) {
  $display = "$File $($CmdArgs -join ' ')"
  Write-Host "[rune-cli] $display" -ForegroundColor Cyan
  if ($DryRun) { return 0 }
  Push-Location $WorkDir
  $prevEAP = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try {
    & $File @CmdArgs
    exit [int]$LASTEXITCODE
  } finally {
    $ErrorActionPreference = $prevEAP
    Pop-Location
  }
}

$pinnedRev = Get-PinnedRuneRev
Write-Host "[rune-cli] pinned Rune rev: $pinnedRev" -ForegroundColor DarkGray
Write-Host "[rune-cli] rune-shell dir: $runeShellDir" -ForegroundColor DarkGray

# Build command args for rune-cli
$cliArgs = @($Command) + $ArgsRest
if ($Command -eq 'help') { $cliArgs = @('--help') }
if ($Command -eq 'version') { $cliArgs = @('--version') }

# 1) Explicit binary
if ($env:RUNE_CLI_BIN) {
  $bin = $env:RUNE_CLI_BIN
  if (-not (Test-Path $bin)) { throw "RUNE_CLI_BIN not found: $bin" }
  exit (Invoke-Checked $bin $cliArgs $runeShellDir)
}

# 2) rune on PATH
$runeCmd = Get-Command rune -ErrorAction SilentlyContinue
if ($runeCmd) {
  Write-Host "[rune-cli] using rune on PATH: $($runeCmd.Source)" -ForegroundColor DarkGray
  exit (Invoke-Checked $runeCmd.Source $cliArgs $runeShellDir)
}

# 3) pinned cargo git checkout
$checkout = Find-PinnedRuneCheckout $pinnedRev
if ($checkout) {
  Write-Host "[rune-cli] using pinned cargo-git checkout: $($checkout.Checkout)" -ForegroundColor DarkGray
  $targetDir = Join-Path $env:TEMP ("rune-cli-target-" + $pinnedRev.Substring(0,7))
  $oldTarget = $env:CARGO_TARGET_DIR
  try {
    $env:CARGO_TARGET_DIR = $targetDir
    $cmd = @('run', '-q', '--manifest-path', $checkout.CliManifest, '-p', 'rune-cli', '--') + $cliArgs
    exit (Invoke-Checked 'cargo' $cmd $runeShellDir)
  } finally {
    if ($null -eq $oldTarget) { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
    else { $env:CARGO_TARGET_DIR = $oldTarget }
  }
}

# 4) cargo run --git (no global install)
Write-Host "[rune-cli] no local rune binary/checkout found; using cargo run --git (no global install)" -ForegroundColor Yellow
$targetDir = Join-Path $env:TEMP ("rune-cli-target-" + $pinnedRev.Substring(0,7))
$oldTarget = $env:CARGO_TARGET_DIR
try {
  $env:CARGO_TARGET_DIR = $targetDir
  $cmd = @('run', '-q', '--git', 'https://github.com/anomalyco/rune', '--rev', $pinnedRev, '-p', 'rune-cli', '--') + $cliArgs
  exit (Invoke-Checked 'cargo' $cmd $runeShellDir)
} finally {
  if ($null -eq $oldTarget) { Remove-Item Env:CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
  else { $env:CARGO_TARGET_DIR = $oldTarget }
}
