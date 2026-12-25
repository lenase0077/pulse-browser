$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class StartPageSmokeNative {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
}
'@

$repo = Split-Path -Parent $PSScriptRoot
$previousLocalAppData = $env:LOCALAPPDATA

function Wait-Until($check, [string]$message) {
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    do {
        $result = & $check
        if ($result) { return $result }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out: $message"
}

function Find-Name($root, [string]$name) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $name)
    $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Find-AutomationId($root, [string]$id) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
    $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Get-Value($element) {
    $pattern = $element.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    return $pattern.Current.Value
}

function Get-ToggleState($element) {
    $pattern = $element.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    return $pattern.Current.ToggleState -eq [System.Windows.Automation.ToggleState]::On
}

function Invoke-Control($element) {
    $patterns = $element.GetSupportedPatterns()
    $names = @($patterns | ForEach-Object { $_.ProgrammaticName })
    if ($names -contains 'InvokePatternIdentifiers.Pattern') {
        $element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    } elseif ($names -contains 'ExpandCollapsePatternIdentifiers.Pattern') {
        $element.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
    } else {
        throw "No supported activation pattern for $($element.Current.Name)"
    }
}

function Wait-Address($root, [string]$expected) {
    $null = Wait-Until {
        $address = Find-AutomationId $root 'address'
        if (-not $address) { return $null }
        $value = Get-Value $address
        if ($expected -eq 'pulse-home.localhost') {
            if ($value -eq '') { return $true }
            return $null
        }
        if ($value -like "*$expected*") { return $true }
        $null
    } "address $expected"
}

function Wait-Name($root, [string]$name) {
    $null = Wait-Until {
        if (Find-Name $root $name) { return $true }
        $null
    } "UI text $name"
}

$browser = $null
$cleanupRoots = @()
try {
    Push-Location $repo
    try {
        cargo build
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    } finally { Pop-Location }

    $testRoot = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-start-page-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot 'Pulse Browser') | Out-Null
    $executable = Join-Path $testRoot 'pulse-start-page.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable

    $env:LOCALAPPDATA = $testRoot
    $browser = Start-Process -FilePath $executable -PassThru
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited before loading the start page' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-AutomationId $candidate 'history-button') { return $candidate }
        $null
    } 'browser main window'

    Wait-Address $root 'pulse-home.localhost'
    Wait-Name $root 'Pulse'
    Wait-Name $root 'Static local page. No network request is made by this page.'
    Write-Output 'PASS new session loads the local start page'

    $newTab = Find-AutomationId $root 'new-tab'
    if (-not $newTab) { throw 'Missing New tab button' }
    Invoke-Control $newTab
    Wait-Address $root 'pulse-home.localhost'
    Wait-Name $root 'Pulse'
    Write-Output 'PASS new tab loads the local start page'

    $bookmarksFile = Join-Path $testRoot 'Pulse Browser\bookmarks.json'
    $bookmarksButton = Find-AutomationId $root 'bookmarks-button'
    if (-not $bookmarksButton) { throw 'Missing Bookmarks button' }
    Invoke-Control $bookmarksButton
    $bookmarkAdd = Wait-Until { Find-AutomationId $root 'bookmark-add' } 'bookmark add button'
    $bookmarkAdd.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
    $null = Wait-Until { Find-Name $root 'Cannot bookmark this page' } 'non-bookmarkable status'
    if (Test-Path $bookmarksFile) { throw "Start page was bookmarked: $bookmarksFile" }
    Write-Output 'PASS local start page is not bookmarkable'

    $historyFile = Join-Path $testRoot 'Pulse Browser\history.json'
    $historyButton = Find-AutomationId $root 'history-button'
    if (-not $historyButton) { throw 'Missing History button' }
    Invoke-Control $historyButton
    $historyToggle = Wait-Until { Find-AutomationId $root 'history-toggle' } 'history toggle'
    if (-not (Get-ToggleState $historyToggle)) {
        $historyToggle.SetFocus()
        [System.Windows.Forms.SendKeys]::SendWait(' ')
    }
    $null = Wait-Until { if (Get-ToggleState $historyToggle) { return $true } $null } 'history enabled'
    $reload = Find-Name $root 'Reload'
    if (-not $reload) { throw 'Missing Reload button' }
    Invoke-Control $reload
    Start-Sleep -Seconds 2
    if (Test-Path $historyFile) { throw "Start page was recorded in history: $historyFile" }
    Write-Output 'PASS local start page is not recorded with history enabled'

    $null = $browser.CloseMainWindow()
    if (-not $browser.WaitForExit(10000)) { throw 'Browser did not close for restart' }
    $browser = Start-Process -FilePath $executable -PassThru
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited during restart' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-AutomationId $candidate 'history-button') { return $candidate }
        $null
    } 'browser restarted'
    Wait-Address $root 'pulse-home.localhost'
    Wait-Name $root 'Pulse'
    Wait-Name $root 'Static local page. No network request is made by this page.'
    Write-Output 'PASS restart restores the local start page'

    if ($root.Current.NativeWindowHandle -ne 0) {
        [StartPageSmokeNative]::SetWindowPos($root.Current.NativeWindowHandle, [IntPtr]::Zero, 0, 0, 560, 800, 0x0004 -bor 0x0010) | Out-Null
    }
    Start-Sleep -Seconds 2
    $rootBounds = $root.Current.BoundingRectangle
    if ($rootBounds.Width -lt 560) { throw "Window is narrower than 560px: $($rootBounds.Width)" }
    $requiredIds = @(
        'back-button',
        'forward-button',
        'reload-button',
        'address',
        'bookmarks-button',
        'history-button',
        'downloads-button',
        'customize-button'
    )
    $controls = @()
    foreach ($id in $requiredIds) {
        $el = Find-AutomationId $root $id
        if (-not $el) { throw "Missing toolbar control at 560px: $id" }
        $controls += $el
    }
    foreach ($control in $controls) {
        $bounds = $control.Current.BoundingRectangle
        if ($bounds.Width -le 0 -or $bounds.Height -le 0) {
            throw "A toolbar control has no visible bounds: $($control.Current.Name)"
        }
        if ($bounds.Left -lt $rootBounds.Left -or $bounds.Top -lt $rootBounds.Top -or
            $bounds.Right -gt $rootBounds.Right -or $bounds.Bottom -gt $rootBounds.Bottom) {
            throw "A toolbar control is outside the window at 560px: $($control.Current.Name)"
        }
    }
    for ($i = 0; $i -lt $controls.Count; $i++) {
        for ($j = $i + 1; $j -lt $controls.Count; $j++) {
            $a = $controls[$i].Current.BoundingRectangle
            $b = $controls[$j].Current.BoundingRectangle
            if ($a.Left -lt $b.Right -and $b.Left -lt $a.Right -and
                $a.Top -lt $b.Bottom -and $b.Top -lt $a.Bottom) {
                throw "Toolbar controls overlap at 560px: $($controls[$i].Current.Name) and $($controls[$j].Current.Name)"
            }
        }
    }
    Write-Output 'PASS visible controls fit at the 560px minimum width'

    Write-Output 'PASS start page smoke test'
} finally {
    $env:LOCALAPPDATA = $previousLocalAppData
    if ($browser -and -not $browser.HasExited) {
        $null = $browser.CloseMainWindow()
        if (-not $browser.WaitForExit(5000)) { Stop-Process -Id $browser.Id -Force }
    }
    foreach ($dir in $cleanupRoots) {
        if (-not $dir) { continue }
        for ($i = 0; $i -lt 6 -and (Test-Path -LiteralPath $dir); $i++) {
            Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $dir) { Start-Sleep -Milliseconds 400 }
        }
    }
}