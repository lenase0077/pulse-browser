$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $env:PULSE_DEV_UI = "1"
    & cargo run
    $exitCode = $LASTEXITCODE
}
finally {
    Pop-Location
}

exit $exitCode
