$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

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

function Find-Button($root, [string]$name) {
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

function Invoke-Control($button) {
    $patterns = $button.GetSupportedPatterns()
if ($patterns.ProgrammaticName -contains 'InvokePatternIdentifiers.Pattern') {
    $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
} elseif ($patterns.ProgrammaticName -contains 'TogglePatternIdentifiers.Pattern') {
    $button.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle()
} elseif ($patterns.ProgrammaticName -contains 'ExpandCollapsePatternIdentifiers.Pattern') {
    $button.GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
} else {
    throw "No supported activation pattern for $($button.Current.Name)"
}
}

$server = $null
$browser = $null
$cleanupRoots = @()
try {
    Push-Location $repo
    try {
        cargo build
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
    } finally { Pop-Location }

    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 18765)
    try { $listener.Start() } finally { $listener.Stop() }

    $server = Start-Process -FilePath 'node.exe' -ArgumentList "`"$PSScriptRoot\security-server.cjs`"" -PassThru -WindowStyle Hidden
    $null = Wait-Until { try { Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18765/' | Out-Null; $true } catch { $null } } 'fixture server'

    # First isolated profile: normal bookmark add, persist, restart, open, remove.
    $testRoot = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-bookmarks-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot 'Pulse Browser') | Out-Null
    $executable = Join-Path $testRoot 'pulse-bookmarks.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable
    $sessionPath = Join-Path $testRoot 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($sessionPath,
        '{"tabs":["http://127.0.0.1:18765/"],"active_index":0}',
        [System.Text.UTF8Encoding]::new($false))
    $bookmarksFile = Join-Path $testRoot 'Pulse Browser\bookmarks.json'

    $env:LOCALAPPDATA = $testRoot
    $browser = Start-Process -FilePath $executable -PassThru
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited before loading the fixture' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-Button $candidate 'Bookmarks') { return $candidate }
        $null
    } 'browser main window'
    $null = Wait-Until {
        $address = Find-Name $root 'Search or enter address'
        if (-not $address) { return $null }
        $value = Get-Value $address
        if ($value -like '*127.0.0.1:18765*') { return $true }
        $null
    } 'fixture address loaded'

    $null = Wait-Until {
        $browser.Refresh()
        if ($browser.MainWindowTitle -like '*Pulse security fixture*') { return $true }
        $null
    } 'fixture document title'
    $bookmarksButton = Find-Button $root 'Bookmarks'
    if (-not $bookmarksButton) { throw 'Missing Bookmarks button' }
    Invoke-Control $bookmarksButton
    $addButton = Wait-Until { Find-Button $root 'Add current page to bookmarks' } 'bookmark add button'
    Invoke-Control $addButton
    $null = Wait-Until { Find-Name $root 'Bookmark added' } 'bookmark added status'

    $null = Wait-Until { if (Test-Path $bookmarksFile) { return $true } $null } 'bookmarks file created'
    $stored = @((Get-Content $bookmarksFile -Raw) | ConvertFrom-Json)
    if ($stored.Count -ne 1) { throw "Expected one bookmark, found $($stored.Count)" }
    if ($stored[0].url -ne 'http://127.0.0.1:18765/') { throw "Unexpected bookmark URL: $($stored[0].url)" }
    if ($stored[0].title -ne 'Pulse security fixture') { throw "Unexpected bookmark title: $($stored[0].title)" }
    Write-Output 'PASS bookmark added and saved'

    $openButton = Wait-Until { Find-Button $root 'Open bookmark Pulse security fixture' } 'saved bookmark in panel'
    if (-not $openButton) { throw 'Saved bookmark did not render in the panel' }
    Write-Output 'PASS saved bookmark renders in panel'

    $null = $browser.CloseMainWindow()
    if (-not $browser.WaitForExit(10000)) { throw 'Browser did not close for restart' }
    $browser = Start-Process -FilePath $executable -PassThru
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited during restart' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-Button $candidate 'Bookmarks') { return $candidate }
        $null
    } 'browser restarted'
    $null = Wait-Until {
        $address = Find-Name $root 'Search or enter address'
        if (-not $address) { return $null }
        $value = Get-Value $address
        if ($value -like '*127.0.0.1:18765*') { return $true }
        $null
    } 'fixture address after restart'
    $bookmarksButton = Find-Button $root 'Bookmarks'
    if (-not $bookmarksButton) { throw 'Missing Bookmarks button after restart' }
    Invoke-Control $bookmarksButton
    $openButton = Wait-Until { Find-Button $root 'Open bookmark Pulse security fixture' } 'restored bookmark in panel'
    Invoke-Control $openButton
    $null = Wait-Until {
        $address = Find-Name $root 'Search or enter address'
        if (-not $address) { return $null }
        $value = Get-Value $address
        if ($value -eq 'http://127.0.0.1:18765/') { return $true }
        $null
    } 'opened restored bookmark'
    Write-Output 'PASS bookmark restored and opened after restart'

    $removeButton = Wait-Until { Find-Button $root 'Remove bookmark Pulse security fixture' } 'remove button for restored bookmark'
    Invoke-Control $removeButton
    $null = Wait-Until { Find-Name $root 'Bookmark removed' } 'bookmark removed status'
    $null = Wait-Until {
        if (-not (Test-Path $bookmarksFile)) { return $null }
        $raw = (Get-Content $bookmarksFile -Raw).Trim()
        if ($raw -eq '[]') { return $true }
        $items = @($raw | ConvertFrom-Json)
        if ($items.Count -eq 0) { return $true }
        $null
    } 'bookmarks file cleared'
    Write-Output 'PASS bookmark removed and file cleared'

    # Second isolated profile: malformed bookmarks file must stay unchanged and
    # writes must be disabled with a visible error.
    $testRoot2 = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-bookmarks-bad-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot2
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot2 'Pulse Browser') | Out-Null
    $executable2 = Join-Path $testRoot2 'pulse-bookmarks-bad.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable2
    $sessionPath2 = Join-Path $testRoot2 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($sessionPath2,
        '{"tabs":["http://127.0.0.1:18765/"],"active_index":0}',
        [System.Text.UTF8Encoding]::new($false))
    $bookmarksFile2 = Join-Path $testRoot2 'Pulse Browser\bookmarks.json'
    $malformed = '{ not valid json'
    [System.IO.File]::WriteAllText($bookmarksFile2, $malformed, [System.Text.UTF8Encoding]::new($false))
    $malformedHash = (Get-FileHash -Path $bookmarksFile2 -Algorithm SHA256).Hash

    if ($browser -and -not $browser.HasExited) {
        $null = $browser.CloseMainWindow()
        if (-not $browser.WaitForExit(10000)) { Stop-Process -Id $browser.Id -Force }
    }
    $env:LOCALAPPDATA = $testRoot2
    $browser = Start-Process -FilePath $executable2 -PassThru
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited while loading malformed bookmarks' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-Button $candidate 'Bookmarks') { return $candidate }
        $null
    } 'browser with malformed bookmarks'
    $null = Wait-Until {
        $status = Find-NamePrefix $root 'Bookmarks disabled'
        if ($status) { return $true }
        $null
    } 'disabled bookmarks status'
    Write-Output 'PASS malformed bookmarks file disables writes with visible error'

    $bookmarksButton = Find-Button $root 'Bookmarks'
    if (-not $bookmarksButton) { throw 'Missing Bookmarks button for malformed profile' }
    $afterHash = (Get-FileHash -Path $bookmarksFile2 -Algorithm SHA256).Hash
    if ($afterHash -ne $malformedHash) { throw 'Malformed bookmarks file was changed' }
    $afterContent = [System.IO.File]::ReadAllText($bookmarksFile2)
    if ($afterContent -ne $malformed) { throw 'Malformed bookmarks file content was changed' }
    Write-Output 'PASS malformed bookmarks file is preserved unchanged'

    Write-Output 'PASS bookmarks smoke test'
} finally {
    $env:LOCALAPPDATA = $previousLocalAppData
    if ($browser -and -not $browser.HasExited) {
        $null = $browser.CloseMainWindow()
        if (-not $browser.WaitForExit(5000)) { Stop-Process -Id $browser.Id -Force }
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