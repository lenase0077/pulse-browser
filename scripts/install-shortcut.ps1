param(
    [switch]$Rebuild,
    [switch]$Desktop
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $repo 'target\release\pulse-browser.exe'

if ($Rebuild -or -not (Test-Path $exe)) {
    Push-Location $repo
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed' }
    } finally {
        Pop-Location
    }
}

$shell = New-Object -ComObject WScript.Shell
$startMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
$targets = @((Join-Path $startMenuDir 'Pulse Browser.lnk'))
if ($Desktop) {
    $desktopDir = [Environment]::GetFolderPath('Desktop')
    $targets += (Join-Path $desktopDir 'Pulse Browser.lnk')
}

foreach ($lnkPath in $targets) {
    $shortcut = $shell.CreateShortcut($lnkPath)
    $shortcut.TargetPath = $exe
    $shortcut.WorkingDirectory = $repo
    $shortcut.Description = 'Pulse Browser'
    $shortcut.IconLocation = "$exe,0"
    $shortcut.Save()
    Write-Output "Created shortcut: $lnkPath"
}
