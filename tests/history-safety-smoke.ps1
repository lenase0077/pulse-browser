$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class HistorySafetySmokeNative {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
}
'@

$repo = Split-Path -Parent $PSScriptRoot
$previousLocalAppData = $env:LOCALAPPDATA
$browsers = @()
$server = $null
$cleanupRoots = @()

function Wait-Until($check, [string]$message) {
    $deadline = [DateTime]::UtcNow.AddSeconds(60)
    do {
        $result = & $check
        if ($result) { return $result }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out: $message"
}

function Find-AutomationId($root, [string]$id) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
    $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Find-Name($root, [string]$name) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $name)
    $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Find-HistorySafetyIndicator($root) {
    $element = Find-AutomationId $root 'history-safety'
    if (-not $element) { return $null }
    # The compact toolbar text is CSS-uppercased, but its accessible name is
    # the full warning from aria-label. Treat that as the visible/on state.
    if ($element.Current.Name -ine 'History recording paused for this tab. Open a new tab to resume recording.') {
        return $null
    }
    if ($element.Current.IsOffscreen) { return $null }
    $bounds = $element.Current.BoundingRectangle
    if ($bounds.Width -le 0 -or $bounds.Height -le 0) { return $null }
    return $element
}

function Find-NamePrefix($root, [string]$prefix) {
    $all = $root.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($element in $all) {
        $name = $element.Current.Name
        if ($name -and $name.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
            return $element
        }
    }
    return $null
}

function Get-ToggleState($element) {
    $pattern = $element.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    return $pattern.Current.ToggleState -eq [System.Windows.Automation.ToggleState]::On
}

function Open-HistoryPanel($root) {
    if (Find-AutomationId $root 'history-clear') { return }
    $button = Find-AutomationId $root 'history-button'
    if (-not $button) { throw 'Missing history button' }
    Invoke-Control $button
    $null = Wait-Until { Find-AutomationId $root 'history-clear' } 'history panel'
}

function Find-ButtonByName($root, [string]$name) {
    $buttons = $root.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::Button))
    foreach ($button in $buttons) {
        if ($button.Current.Name -eq $name) { return $button }
    }
    return $null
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
    } elseif ($names -contains 'TogglePatternIdentifiers.Pattern') {
        $element.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
    } elseif ($names -contains 'ExpandCollapsePatternIdentifiers.Pattern') {
        $element.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
    } else {
        throw "No supported activation pattern for $($element.Current.Name)"
    }
}

function Navigate-To($root, [string]$url) {
    $address = Find-AutomationId $root 'address'
    if (-not $address) { throw 'Missing address field' }
    if ($browser -and -not $browser.HasExited) {
        $shell = New-Object -ComObject WScript.Shell
        $null = $shell.AppActivate($browser.Id)
    }
    if ($root.Current.NativeWindowHandle -ne 0) {
        [HistorySafetySmokeNative]::SetForegroundWindow($root.Current.NativeWindowHandle) | Out-Null
    }
    Start-Sleep -Milliseconds 200
    $address.SetFocus()
    Start-Sleep -Milliseconds 200
    $pattern = $address.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $pattern.SetValue($url)
    Start-Sleep -Milliseconds 200
    [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
    Start-Sleep -Milliseconds 200
}

function Wait-ServerEvent($expected) {
    $null = Wait-Until {
        try {
            $events = (Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18816/events').Content | ConvertFrom-Json
            if (@($events) -contains $expected) { return $true }
        } catch { }
        $null
    } "server request $expected"
}

function Wait-Address($root, [string]$expected) {
    $null = Wait-Until {
        $address = Find-AutomationId $root 'address'
        if (-not $address) { return $null }
        $value = Get-Value $address
        if ($value -like "*$expected*") { return $true }
        $null
    } "address $expected"
}

function Set-HistoryConsent($root, [bool]$enabled) {
    $toggle = Find-AutomationId $root 'history-toggle'
    if (-not $toggle) { throw 'Missing history consent control' }
    if ((Get-ToggleState $toggle) -ne $enabled) {
        $toggle.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
        Start-Sleep -Milliseconds 200
    }
    $toggle = Find-AutomationId $root 'history-toggle'
    if (-not $toggle -or ((Get-ToggleState $toggle) -ne $enabled)) {
        throw "History consent did not reach $enabled"
    }
}

function Open-HistoryPanel($root) {
    if (Find-AutomationId $root 'history-clear') { return }
    $button = Find-AutomationId $root 'history-button'
    if (-not $button) { throw 'Missing history button' }
    Invoke-Control $button
    $null = Wait-Until { Find-AutomationId $root 'history-clear' } 'history panel'
}

function Get-Sha256($path) {
    if (-not (Test-Path $path)) { return $null }
    return (Get-FileHash -Path $path -Algorithm SHA256).Hash
}

try {
    Push-Location $repo
    try {
        cargo build
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    } finally { Pop-Location }

    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 18816)
    try { $listener.Start() } finally { $listener.Stop() }

    $server = Start-Process -FilePath 'node.exe' -ArgumentList "`"$PSScriptRoot\history-server.cjs`" 18816" -PassThru -WindowStyle Hidden
    $null = Wait-Until { try { Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18816/' | Out-Null; $true } catch { $null } } 'history fixture server'

    $testRoot = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-history-safety-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot 'Pulse Browser') | Out-Null
    $executable = Join-Path $testRoot 'pulse-history-safety.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable
    $sessionPath = Join-Path $testRoot 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($sessionPath,
        '{"tabs":["http://127.0.0.1:18816/"],"active_index":0}',
        [System.Text.UTF8Encoding]::new($false))
    $historyFile = Join-Path $testRoot 'Pulse Browser\history.json'

    $env:LOCALAPPDATA = $testRoot
    $browser = Start-Process -FilePath $executable -PassThru
    $browsers = @($browser)
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited before loading the fixture' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-AutomationId $candidate 'history-button') { return $candidate }
        $null
    } 'browser main window'
    Wait-Address $root '127.0.0.1:18816'

    # Trigger the navigation tracker tombstone cap. 128 navigations evict the
    # first id; the 129th new tombstone disables the tracker for this tab.
    $navigationCount = 257
    for ($i = 0; $i -lt $navigationCount; $i++) {
        $url = "http://127.0.0.1:18816/nav-$i"
        Navigate-To $root $url
        Wait-ServerEvent "/nav-$i"
        if (($i % 50) -eq 0) { Start-Sleep -Milliseconds 100 }
    }
    Start-Sleep -Seconds 2

    $warning = Wait-Until { Find-HistorySafetyIndicator $root } 'history safety warning after cutoff'
    if (-not $warning) { throw 'History safety warning did not appear after cutoff' }
    Write-Output 'PASS history tracker cutoff sets persistent warning'

    Open-HistoryPanel $root
    $panelWarning = Wait-Until { Find-NamePrefix $root 'History recording paused' } 'history panel warning text'
    if (-not $panelWarning) { throw 'History panel warning text is missing' }
    Write-Output 'PASS history panel shows actionable warning text'

    # New tab has a fresh tracker and must not inherit the disabled warning.
    # Positively prove the click created and selected a new tab before
    # asserting the warning is absent.
    $newTab = Find-AutomationId $root 'new-tab'
    if (-not $newTab) { throw 'Missing New tab button' }
    Invoke-Control $newTab
    Wait-Address $root 'pulse-home.localhost'
    $newTabButton = Wait-Until { Find-ButtonByName $root 'pulse-home.localhost' } 'new tab button'
    if (-not $newTabButton) { throw 'New tab was not created' }
    $originalTab = Find-ButtonByName $root '127.0.0.1'
    if (-not $originalTab) { throw 'Missing original tab button' }
    if (Find-HistorySafetyIndicator $root) { throw 'History safety warning leaked to a new tab' }
    Write-Output 'PASS new tab does not inherit the disabled warning'

    $originalTab = Find-ButtonByName $root '127.0.0.1'
    if (-not $originalTab) { throw 'Missing original tab button' }
    Invoke-Control $originalTab
    Start-Sleep -Seconds 1
    $warningAgain = Wait-Until { Find-HistorySafetyIndicator $root } 'history safety warning restored on original tab'
    if (-not $warningAgain) { throw 'History safety warning did not restore on original tab' }
    Write-Output 'PASS history safety warning is per-tab'

    # Toggle history off and back on. The warning must remain because the
    # tracker is disabled for this tab's lifetime.
    Set-HistoryConsent $root $false
    Start-Sleep -Seconds 1
    if (-not (Find-HistorySafetyIndicator $root)) { throw 'History safety warning disappeared when history was disabled' }
    Set-HistoryConsent $root $true
    Start-Sleep -Seconds 1
    if (-not (Find-HistorySafetyIndicator $root)) { throw 'History safety warning disappeared when history was re-enabled' }
    if (Test-Path $historyFile) {
        $history = Get-Content $historyFile -Raw | ConvertFrom-Json
        if (@($history.entries).Count -ne 0) { throw "History recorded despite disabled tracker: $(@($history.entries).Count)" }
    }
    Navigate-To $root 'http://127.0.0.1:18816/?q=safety-disabled-check'
    Wait-ServerEvent '/?q=safety-disabled-check'
    Wait-Address $root 'q=safety-disabled-check'
    Start-Sleep -Seconds 2
    if (Test-Path $historyFile) {
        $history = Get-Content $historyFile -Raw | ConvertFrom-Json
        if (@($history.entries).Count -ne 0) { throw "Disabled tracker recorded a visit after re-enabling history: $(@($history.entries).Count)" }
    }
    Write-Output 'PASS disabled tracker blocks recording after history is enabled'
    Write-Output 'PASS history safety warning persists across history enable/disable'

    # Visible 560px sizing: keep native child geometry and check toolbar controls.
    if ($root.Current.NativeWindowHandle -ne 0) {
        [HistorySafetySmokeNative]::SetWindowPos($root.Current.NativeWindowHandle, [IntPtr]::Zero, 0, 0, 560, 800, 0x0004 -bor 0x0010) | Out-Null
    }
    Start-Sleep -Seconds 2
    $rootBounds = $root.Current.BoundingRectangle
    if ($rootBounds.Width -lt 560) { throw "Window is narrower than 560px: $($rootBounds.Width)" }
    $controlNames = @('Go back', 'Go forward', 'Reload', 'Bookmarks', 'History', 'Search or enter address')
    $controls = @()
    foreach ($name in $controlNames) {
        $element = Find-Name $root $name
        if (-not $element) { throw "Missing toolbar control at 560px: $name" }
        $controls += $element
    }
    $warningControl = Find-HistorySafetyIndicator $root
    if (-not $warningControl) { throw 'History safety warning is not visible at 560px' }
    $controls += $warningControl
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
    Open-HistoryPanel $root
    $panelWarning = Wait-Until { Find-NamePrefix $root 'History recording paused' } 'history panel warning text'
    if (-not $panelWarning) { throw 'History panel warning text is missing' }
    Write-Output 'PASS history safety warning is visible at 560px'

    Write-Output 'PASS history safety smoke test'
} finally {
    $env:LOCALAPPDATA = $previousLocalAppData
    if ($browser -and -not $browser.HasExited) {
        $null = $browser.CloseMainWindow()
        if (-not $browser.WaitForExit(10000)) { Stop-Process -Id $browser.Id -Force }
    }
    if ($server -and -not $server.HasExited) { Stop-Process -Id $server.Id }
    foreach ($dir in $cleanupRoots) {
        if (-not $dir) { continue }
        for ($i = 0; $i -lt 6 -and (Test-Path -LiteralPath $dir); $i++) {
            Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $dir) { Start-Sleep -Milliseconds 400 }
        }
    }
}
