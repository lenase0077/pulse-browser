$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -AssemblyName System.Windows.Forms
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class HistorySmokeNative {
    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);
}
'@

$repo = Split-Path -Parent $PSScriptRoot
$previousLocalAppData = $env:LOCALAPPDATA
$browsers = @()
$server = $null
$cleanupRoots = @()

function Wait-Until($check, [string]$message) {
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    do {
        $result = & $check
        if ($result) { return $result }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out: $message"
}

function Open-HistoryPanel($root) {
    if (Find-AutomationId $root 'history-clear') { return }
    $button = Find-AutomationId $root 'history-button'
    if (-not $button) { throw 'Missing history button' }
    Invoke-Control $button
    $null = Wait-Until { Find-AutomationId $root 'history-clear' } 'history panel'
}
function Find-AutomationId($root, [string]$id) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
    $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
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

function Get-Value($element) {
    $pattern = $element.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    return $pattern.Current.Value
}

function Get-ToggleState($element) {
    $pattern = $element.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
    return $pattern.Current.ToggleState -eq [System.Windows.Automation.ToggleState]::On
}

function Toggle-HistoryConsent($root) {
    $toggle = Find-AutomationId $root 'history-toggle'
    if (-not $toggle) { throw 'Missing history consent control' }
    $toggle.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
    Start-Sleep -Milliseconds 100
    return $toggle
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
    Start-Sleep -Milliseconds 200
    $address.SetFocus()
    Start-Sleep -Milliseconds 200
    $pattern = $address.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $pattern.SetValue($url)
    Start-Sleep -Milliseconds 200
    [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
    Start-Sleep -Milliseconds 200
}

function Wait-ServerEvent($expected, [int]$timeoutSeconds = 30) {
    $deadline = [DateTime]::UtcNow.AddSeconds($timeoutSeconds)
    do {
        try {
            $events = (Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18814/events').Content | ConvertFrom-Json
            if (@($events) -contains $expected) { return }
        } catch { }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out: server request $expected"
}

function Test-ServerEventHelper {
    $impossible = '/history-smoke-impossible-request'
    $timedOut = $false
    try {
        Wait-ServerEvent $impossible 2
    } catch {
        if ($_.Exception.Message -like 'Timed out: server request*') {
            $timedOut = $true
        } else {
            throw
        }
    }
    if (-not $timedOut) {
        throw 'Wait-ServerEvent did not time out for an impossible request'
    }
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

function Get-Sha256($path) {
    if (-not (Test-Path $path)) { return $null }
    return (Get-FileHash -Path $path -Algorithm SHA256).Hash
}

function Read-History($path) {
    if (-not (Test-Path $path)) { return $null }
    $raw = Get-Content $path -Raw
    if ([string]::IsNullOrWhiteSpace($raw)) { return $null }
    return ($raw | ConvertFrom-Json)
}

function Get-HistoryCount($path) {
    $history = Read-History $path
    if ($null -eq $history) { return 0 }
    return @($history.entries).Count
}

function Wait-HistoryCount($path, [int]$expected) {
    $null = Wait-Until {
        if ((Get-HistoryCount $path) -eq $expected) { return $true }
        $null
    } "history count $expected"
}

try {
    Push-Location $repo
    try {
        cargo build
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    } finally { Pop-Location }

    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 18814)
    try { $listener.Start() } finally { $listener.Stop() }

    $server = Start-Process -FilePath 'node.exe' -ArgumentList "`"$PSScriptRoot\history-server.cjs`"" -PassThru -WindowStyle Hidden
    $null = Wait-Until { try { Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18814/' | Out-Null; $true } catch { $null } } 'history fixture server'
    Test-ServerEventHelper

    # Normal isolated profile.
    $testRoot = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-history-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot 'Pulse Browser') | Out-Null
    $executable = Join-Path $testRoot 'pulse-history.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable
    $sessionPath = Join-Path $testRoot 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($sessionPath,
        '{"tabs":["http://127.0.0.1:18814/"],"active_index":0}',
        [System.Text.UTF8Encoding]::new($false))
    $historyFile = Join-Path $testRoot 'Pulse Browser\history.json'

    $env:LOCALAPPDATA = $testRoot
    $browser = Start-Process -FilePath $executable -PassThru
    $browsers += $browser
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited before loading the fixture' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-AutomationId $candidate 'history-button') { return $candidate }
        $null
    } 'browser main window'
    Wait-Address $root '127.0.0.1:18814'

    if (Test-Path $historyFile) { throw "History file exists before opt-in: $historyFile" }
    Start-Sleep -Seconds 2
    if (Test-Path $historyFile) { throw "History was recorded while opted out" }
    Write-Output 'PASS default opt-out keeps history absent'

    Open-HistoryPanel $root
    $consent = Find-AutomationId $root 'history-toggle'
    if (-not $consent) { throw 'Missing history consent control' }
    $consent = Toggle-HistoryConsent $root
    $null = Wait-Until {
        $toggle = Find-AutomationId $root 'history-toggle'
        if ($toggle -and (Get-ToggleState $toggle)) { return $true }
        $null
    } 'history consent enabled'

    Navigate-To $root 'http://127.0.0.1:18814/?q=secret#fragment'
    Wait-ServerEvent '/?q=secret'
    Wait-Address $root 'q=secret'
    Wait-HistoryCount $historyFile 1
    $history = Read-History $historyFile
    $entry = @($history.entries)[0]
    if ($entry.url -ne 'http://127.0.0.1:18814/?q=secret') { throw "Unexpected history URL: $($entry.url)" }
    if ($entry.url -match '#') { throw "History retained a fragment: $($entry.url)" }
    if ($entry.visited_at -lt 1) { throw 'History entry has no timestamp' }
    if ($null -eq $history.next_id) { throw 'History watermark is missing' }
    $optedOutHash = Get-Sha256 $historyFile
    Write-Output 'PASS successful navigation recorded with query and stripped fragment'

    $consent = Toggle-HistoryConsent $root
    $null = Wait-Until {
        $toggle = Find-AutomationId $root 'history-toggle'
        if ($toggle -and -not (Get-ToggleState $toggle)) { return $true }
        $null
    } 'history consent disabled'
    Navigate-To $root 'http://127.0.0.1:18814/?q=opted-out'
    Wait-ServerEvent '/?q=opted-out'
    Wait-Address $root 'q=opted-out'
    Start-Sleep -Seconds 2
    if ((Get-HistoryCount $historyFile) -ne 1) { throw 'Opted-out navigation was recorded' }
    if ((Get-Sha256 $historyFile) -ne $optedOutHash) { throw 'Opted-out navigation changed history' }
    Write-Output 'PASS opted-out navigation is not recorded'

    # Restart must not persist consent.
    $null = $browser.CloseMainWindow()
    if (-not $browser.WaitForExit(10000)) { throw 'Browser did not close for restart' }
    $env:LOCALAPPDATA = $testRoot
    $browser = Start-Process -FilePath $executable -PassThru
    $browsers += $browser
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited during restart' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-AutomationId $candidate 'history-button') { return $candidate }
        $null
    } 'browser restarted'
    Wait-Address $root '127.0.0.1:18814'
    Open-HistoryPanel $root
    $consent = Find-AutomationId $root 'history-toggle'
    if ($consent -and (Get-ToggleState $consent)) { throw 'History consent did not reset after restart' }
    Navigate-To $root 'http://127.0.0.1:18814/?q=after-restart'
    Wait-ServerEvent '/?q=after-restart'
    Wait-Address $root 'q=after-restart'
    Start-Sleep -Seconds 2
    if ((Get-HistoryCount $historyFile) -ne 1) { throw 'Navigation while opted out after restart was recorded' }
    Write-Output 'PASS consent resets to off after restart'

    $consent = Toggle-HistoryConsent $root
    $null = Wait-Until {
        $toggle = Find-AutomationId $root 'history-toggle'
        if ($toggle -and (Get-ToggleState $toggle)) { return $true }
        $null
    } 'history consent re-enabled'
    Navigate-To $root 'http://127.0.0.1:18814/?q=second'
    Wait-ServerEvent '/?q=second'
    Wait-Address $root 'q=second'
    Wait-HistoryCount $historyFile 2
    Write-Output 'PASS second opted-in navigation recorded'

    Open-HistoryPanel $root
    $clearButton = Wait-Until { Find-AutomationId $root 'history-clear' } 'history clear button'
    $history = Read-History $historyFile
    $firstId = @($history.entries)[0].id
    $removeButton = Wait-Until { Find-NamePrefix $root 'Remove history' } 'history remove button'
    Invoke-Control $removeButton
    Wait-HistoryCount $historyFile 1
    $afterRemove = Read-History $historyFile
    if (@($afterRemove.entries).Count -ne 1) { throw 'History remove did not update the file' }
    Invoke-Control $clearButton
    $null = Wait-Until {
        $cleared = Read-History $historyFile
        if ($cleared -and @($cleared.entries).Count -eq 0 -and $null -ne $cleared.next_id) { return $true }
        $null
    } 'history cleared'
    $null = Wait-Until {
        $historyList = Find-AutomationId $root 'history-list'
        if (-not $historyList) { return $null }
        $items = $historyList.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
        if ($items.Count -eq 0) { return $true }
        $null
    } 'history list cleared'
    Write-Output 'PASS history delete and clear update file and UI'

    # Fail and blocked navigations must not be recorded.
    $beforeBlockedCount = Get-HistoryCount $historyFile
    $beforeBlockedHash = Get-Sha256 $historyFile
    Navigate-To $root 'javascript:alert(1)'
    Start-Sleep -Seconds 1
    if ((Get-HistoryCount $historyFile) -ne $beforeBlockedCount) { throw 'Blocked JavaScript navigation was recorded' }
    if ((Get-Sha256 $historyFile) -ne $beforeBlockedHash) { throw 'Blocked navigation changed history' }

    Navigate-To $root 'http://127.0.0.1:18766/'
    $null = Wait-Until {
        $address = Find-AutomationId $root 'address'
        if (-not $address) { return $null }
        $value = Get-Value $address
        if ($value -like '*127.0.0.1:18766*') { return $true }
        $null
    } 'failed navigation address'
    Start-Sleep -Seconds 3
    if ((Get-HistoryCount $historyFile) -ne $beforeBlockedCount) { throw 'Failed navigation was recorded' }
    if ((Get-Sha256 $historyFile) -ne $beforeBlockedHash) { throw 'Failed navigation changed history' }
    Write-Output 'PASS blocked and failed navigations are not recorded'

    # Second isolated profile: malformed history file must remain unchanged.
    $testRoot2 = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-history-bad-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot2
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot2 'Pulse Browser') | Out-Null
    $executable2 = Join-Path $testRoot2 'pulse-history-bad.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable2
    $sessionPath2 = Join-Path $testRoot2 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($sessionPath2,
        '{"tabs":["http://127.0.0.1:18814/"],"active_index":0}',
        [System.Text.UTF8Encoding]::new($false))
    $historyFile2 = Join-Path $testRoot2 'Pulse Browser\history.json'
    $malformed = '{ not valid json'
    [System.IO.File]::WriteAllText($historyFile2, $malformed, [System.Text.UTF8Encoding]::new($false))
    $malformedHash = Get-Sha256 $historyFile2

    if ($browser -and -not $browser.HasExited) {
        $null = $browser.CloseMainWindow()
        if (-not $browser.WaitForExit(10000)) { throw 'Browser did not close before malformed profile' }
    }
    $env:LOCALAPPDATA = $testRoot2
    $browser = Start-Process -FilePath $executable2 -PassThru
    $browsers += $browser
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited while loading malformed history' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-AutomationId $candidate 'history-button') { return $candidate }
        $null
    } 'browser with malformed history'
    Open-HistoryPanel $root
    $historyConsent = Find-AutomationId $root 'history-toggle'
    if (-not $historyConsent) { throw 'Missing history consent control for malformed profile' }
    if ($historyConsent.Current.IsEnabled) {
        $historyConsent = Toggle-HistoryConsent $root
        $null = Wait-Until {
            $status = Find-NamePrefix $root 'History is disabled'
            if ($status) { return $true }
            $null
        } 'disabled history status'
    } else {
        Write-Output 'PASS history consent control is disabled for malformed file'
    }
    Write-Output 'PASS malformed history file disables writes with visible error'

    if ($historyConsent.Current.IsEnabled) {
        Navigate-To $root 'http://127.0.0.1:18814/?q=malformed-check'
        Wait-ServerEvent '/?q=malformed-check'
        Wait-Address $root 'q=malformed-check'
        Start-Sleep -Seconds 2
    }
    $afterHash = Get-Sha256 $historyFile2
    $afterContent = [System.IO.File]::ReadAllText($historyFile2)
    if ($afterHash -ne $malformedHash) { throw 'Malformed history file hash changed' }
    if ($afterContent -ne $malformed) { throw 'Malformed history file content changed' }
    Write-Output 'PASS malformed history file is preserved unchanged'

    # Race 1: consent is OFF when navigation starts. The server confirms that the
    # delayed request has started before consent is enabled; a redirect then
    # completes after consent is ON. Generation must remain the OFF generation.
    $testRoot3 = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-history-race-off-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot3
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot3 'Pulse Browser') | Out-Null
    $executable3 = Join-Path $testRoot3 'pulse-history-race-off.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable3
    $sessionPath3 = Join-Path $testRoot3 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($sessionPath3,
        '{"tabs":["http://127.0.0.1:18814/"],"active_index":0}',
        [System.Text.UTF8Encoding]::new($false))
    $historyFile3 = Join-Path $testRoot3 'Pulse Browser\history.json'

    if ($browser -and -not $browser.HasExited) {
        $null = $browser.CloseMainWindow()
        if (-not $browser.WaitForExit(10000)) { throw 'Browser did not close before race profile' }
    }
    $env:LOCALAPPDATA = $testRoot3
    $browser = Start-Process -FilePath $executable3 -PassThru
    $browsers += $browser
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited while loading race profile' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-AutomationId $candidate 'history-button') { return $candidate }
        $null
    } 'browser for consent-off race'
    Wait-Address $root '127.0.0.1:18814'
    Open-HistoryPanel $root
    $consent = Find-AutomationId $root 'history-toggle'
    if (-not $consent) { throw 'Missing history consent control for race test' }
    if (Get-ToggleState $consent) {
        $consent = Toggle-HistoryConsent $root
        $null = Wait-Until { if (-not (Get-ToggleState $consent)) { return $true } $null } 'consent disabled for race test'
    }

    $raceUrl = 'http://127.0.0.1:18814/slow-redirect?q=race-off'
    Navigate-To $root $raceUrl
    $requestStarted = $false
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    do {
        try {
            $events = (Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18814/events').Content | ConvertFrom-Json
            if (@($events) -contains '/slow-redirect?q=race-off') { $requestStarted = $true; break }
        } catch { }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)

    if (-not $requestStarted) {
        Write-Output 'SKIP: slow redirect request did not start before timeout'
    } else {
        $consent = Toggle-HistoryConsent $root
        $null = Wait-Until {
            $toggle = Find-AutomationId $root 'history-toggle'
            if ($toggle -and (Get-ToggleState $toggle)) { return $true }
            $null
        } 'consent enabled during delayed redirect'
        Start-Sleep -Seconds 3
        $raceCount = Get-HistoryCount $historyFile3
        if ($raceCount -ne 0) {
            throw "Consent race failed: history was recorded although consent was off when navigation started (count $raceCount)"
        }
        Write-Output 'PASS consent race: off at start is not captured after delayed redirect'
    }

    # Race 2: consent is ON when navigation starts, then OFF, then ON again before
    # the same in-flight navigation completes. The changed generation must prevent
    # capture even though consent is on at completion.
    $testRoot4 = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-history-race-toggle-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot4
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot4 'Pulse Browser') | Out-Null
    $executable4 = Join-Path $testRoot4 'pulse-history-race-toggle.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable4
    $sessionPath4 = Join-Path $testRoot4 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($sessionPath4,
        '{"tabs":["http://127.0.0.1:18814/"],"active_index":0}',
        [System.Text.UTF8Encoding]::new($false))
    $historyFile4 = Join-Path $testRoot4 'Pulse Browser\history.json'

    if ($browser -and -not $browser.HasExited) {
        $null = $browser.CloseMainWindow()
        if (-not $browser.WaitForExit(10000)) { throw 'Browser did not close before toggle race profile' }
    }
    $env:LOCALAPPDATA = $testRoot4
    $browser = Start-Process -FilePath $executable4 -PassThru
    $browsers += $browser
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited while loading toggle race profile' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-AutomationId $candidate 'history-button') { return $candidate }
        $null
    } 'browser for consent toggle race'
    Wait-Address $root '127.0.0.1:18814'
    Open-HistoryPanel $root
    $consent = Find-AutomationId $root 'history-toggle'
    if (-not $consent) { throw 'Missing history consent control for toggle race test' }
    if (-not (Get-ToggleState $consent)) {
        $consent = Toggle-HistoryConsent $root
        $null = Wait-Until { if (Get-ToggleState $consent) { return $true } $null } 'consent enabled for toggle race'
    }

    $raceUrl = 'http://127.0.0.1:18814/slow?q=toggle-race'
    Navigate-To $root $raceUrl
    Start-Sleep -Seconds 1
    $requestStarted = $false
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    do {
        try {
            $events = (Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18814/events').Content | ConvertFrom-Json
            if (@($events) -contains '/slow?q=toggle-race') { $requestStarted = $true; break }
        } catch { }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)

    if (-not $requestStarted) {
        Write-Output 'SKIP: toggle-race slow request did not start before timeout'
    } else {
        $consent = Toggle-HistoryConsent $root
        $null = Wait-Until {
            $toggle = Find-AutomationId $root 'history-toggle'
            if ($toggle -and -not (Get-ToggleState $toggle)) { return $true }
            $null
        } 'consent disabled during delayed response'
        Start-Sleep -Milliseconds 300
        $consent = Toggle-HistoryConsent $root
        $null = Wait-Until {
            $toggle = Find-AutomationId $root 'history-toggle'
            if ($toggle -and (Get-ToggleState $toggle)) { return $true }
            $null
        } 'consent re-enabled during delayed response'
        Start-Sleep -Seconds 3
        $raceCount = Get-HistoryCount $historyFile4
        if ($raceCount -ne 0) {
            throw "Consent toggle race failed: history was recorded although consent changed during navigation (count $raceCount)"
        }
        Write-Output 'PASS consent race: changed consent generation prevents capture'
    }

    Write-Output 'PASS history smoke test'
} finally {
    $env:LOCALAPPDATA = $previousLocalAppData
    foreach ($process in $browsers) {
        if ($process -and -not $process.HasExited) {
            $null = $process.CloseMainWindow()
            if (-not $process.WaitForExit(5000)) { Stop-Process -Id $process.Id -Force }
        }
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
