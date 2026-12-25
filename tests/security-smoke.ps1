$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$repo = Split-Path -Parent $PSScriptRoot
$downloads = (New-Object -ComObject Shell.Application).NameSpace('shell:Downloads').Self.Path
$download = Join-Path $downloads 'pulse-security-fixture-7a59c2.txt'
if (Test-Path $download) {
    throw "Refusing to run: the fixture download already exists at $download"
}

$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 18765)
try { $listener.Start() } finally { $listener.Stop() }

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

$server = $null
$browser = $null
$previousLocalAppData = $env:LOCALAPPDATA
$cleanupRoots = @()
try {
    Push-Location $repo
    try {
        cargo build
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
        cargo build --example seed_permission
        if ($LASTEXITCODE -ne 0) { throw 'cargo build --example seed_permission failed' }
    } finally { Pop-Location }

    $testRoot = Join-Path (Join-Path $previousLocalAppData 'Temp\opencode') ("pulse-security-" + [guid]::NewGuid())
    $cleanupRoots += $testRoot
    New-Item -ItemType Directory -Force -Path (Join-Path $testRoot 'Pulse Browser') | Out-Null
    $executable = Join-Path $testRoot 'pulse-test.exe'
    Copy-Item (Join-Path $repo 'target\debug\pulse-browser.exe') $executable
    $sessionPath = Join-Path $testRoot 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($sessionPath,
        '{"tabs":["http://127.0.0.1:18765/"],"active_index":0}',
        [System.Text.UTF8Encoding]::new($false))

    $server = Start-Process -FilePath 'node.exe' -ArgumentList "`"$PSScriptRoot\security-server.cjs`"" -PassThru -WindowStyle Hidden
    $null = Wait-Until { try { Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18765/events' } catch { $null } } 'fixture server'

    # Seed a real persisted notification ALLOW grant into the isolated WebView2
    # profile BEFORE starting the main browser, using only this newly created
    # test profile under $env:LOCALAPPDATA\Temp\opencode (never the user
    # profile). The browser must revoke it before any remote page is served.
    # Seed first, while LOCALAPPDATA still points at the real (untouched) root,
    # then redirect LOCALAPPDATA to the isolated test root for the browser.
    $origin = 'http://127.0.0.1:18765'
    $webview2Path = Join-Path $testRoot 'Pulse Browser\WebView2'
    $seedExecutable = Join-Path $repo 'target\debug\examples\seed_permission.exe'
    & $seedExecutable $webview2Path $origin
    if ($LASTEXITCODE -ne 0) { throw "seed_permission failed with exit code $LASTEXITCODE" }
    if (-not (Test-Path $webview2Path)) { throw "seeded WebView2 profile not found: $webview2Path" }

    # Prove a preexisting notification ALLOW (setting=1) is persisted before the
    # browser starts. WebView2 stores it under EBWebView/Default/Preferences.
    $preferencesFile = Get-ChildItem -Recurse -Force -Path $webview2Path |
        Where-Object { -not $_.PSIsContainer -and $_.Name -eq 'Preferences' } |
        Select-Object -First 1 -ExpandProperty FullName
    if (-not $preferencesFile) { throw "WebView2 Preferences not found under $webview2Path" }
    $preferences = Get-Content $preferencesFile -Raw | ConvertFrom-Json
    $notifications = $preferences.profile.content_settings.exceptions.notifications
    $seeded = $null
    if ($notifications) {
        $seeded = $notifications.PSObject.Properties |
            Where-Object { $_.Name -eq "$origin,*" } | Select-Object -First 1
    }
    if (-not $seeded) { throw "No persisted notification grant for $origin in $preferencesFile" }
    if ([int]$seeded.Value.setting -ne 1) { throw "Persisted notification grant is not ALLOW (setting=1): $($seeded.Value.setting)" }
    Write-Output 'PASS preexisting notification ALLOW seeded into isolated WebView2 profile before browser start'

    # An isolated LOCALAPPDATA isolates the session and WebView2 profile.
    $env:LOCALAPPDATA = $testRoot
    $browser = Start-Process -FilePath $executable -PassThru
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited before loading the fixture' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-Name $candidate 'Attempt popup') { return $candidate }
        $null
    } 'browser fixture controls'
    $profilePath = Join-Path $testRoot 'Pulse Browser\WebView2'
    if (-not (Test-Path $profilePath)) { throw "WebView2 profile not found: $profilePath" }
    Write-Output 'PASS WebView2 profile uses the local app data directory'

    # The remote page is only served after the permission gate; the seeded
    # preexisting ALLOW must already be revoked, so at-load query is 'denied'.
    $null = Wait-Until { Find-Name $root 'Notification permission: denied' } 'notification permission revoked before remote page'
    Write-Output 'PASS browser revokes preexisting notification ALLOW before serving remote page'

    foreach ($name in @('Attempt popup', 'Request notification permission', 'Request location permission', 'Attempt download')) {
        $element = Find-Name $root $name
        if (-not $element) { throw "Missing control: $name" }
        $element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    }

    foreach ($expected in @('Popup: blocked', 'Notification: denied', 'Location error: 1')) {
        $null = Wait-Until { Find-Name $root $expected } $expected
        Write-Output "PASS $expected"
    }
    $null = Wait-Until {
        $events = (Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18765/events').Content | ConvertFrom-Json
        if ($events -contains '/download') { return $true }
        $false
    } 'download request'
    # Keep checking briefly after the server sees the request so a delayed
    # download cannot be mistaken for a successful cancellation.
    $deadline = [DateTime]::UtcNow.AddSeconds(2)
    do {
        if (Test-Path $download) { throw "Download was not blocked: $download" }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $deadline)
    $events = (Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:18765/events').Content | ConvertFrom-Json
    if ($events -contains '/popup') { throw 'Popup endpoint was reached' }
    Write-Output 'PASS download requested without creating the fixture file'
    Write-Output 'PASS popup endpoint was not reached'

    $cookie = Find-Name $root 'Set test cookie'
    if (-not $cookie) { throw 'Missing cookie control' }
    $cookie.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    $null = Wait-Until { Find-Name $root 'Cookie: present' } 'test cookie set'
    $null = $browser.CloseMainWindow()
    if (-not $browser.WaitForExit(10000)) { throw 'Browser did not close for restart' }
    $browser = Start-Process -FilePath $executable -PassThru
    $root = Wait-Until {
        $browser.Refresh()
        if ($browser.HasExited) { throw 'browser exited during restart' }
        if ($browser.MainWindowHandle -eq 0) { return $null }
        $candidate = [System.Windows.Automation.AutomationElement]::FromHandle($browser.MainWindowHandle)
        if (Find-Name $candidate 'Cookie: present') { return $candidate }
        $null
    } 'persisted cookie after restart'
    Write-Output 'PASS WebView2 cookie persists after restart'
    # After restart the initial notification permission state is 'denied'
    # (persisted revocation), not merely 'prompt' or a prompt handler.
    $null = Wait-Until { Find-Name $root 'Notification permission: denied' } 'notification permission denied after restart'
    Write-Output 'PASS notification permission initial state is denied after restart'
    Write-Output "Isolated test data: $testRoot"
} finally {
    $env:LOCALAPPDATA = $previousLocalAppData
    if ($browser -and -not $browser.HasExited) {
        $null = $browser.CloseMainWindow()
        if (-not $browser.WaitForExit(5000)) { Stop-Process -Id $browser.Id }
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
