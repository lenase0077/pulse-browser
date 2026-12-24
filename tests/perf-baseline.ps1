<#
.SYNOPSIS
  Reproducible Windows performance baseline for Pulse Browser.

.DESCRIPTION
  Builds the release binary, runs the browser with an isolated LOCALAPPDATA and
  WebView2 profile under %LOCALAPPDATA%\Temp\opencode, drives it with UI
  Automation, and emits raw JSON measurements. No results are compared to other
  browsers and no optimization claims are made. Test roots are never deleted.

  Scenarios: cold-1, cold-4, warm-1, warm-4 (profile state and tab count).
#>
[CmdletBinding()]
param(
    [ValidateSet('cold-1', 'cold-4', 'warm-1', 'warm-4')]
    [string[]]$Scenarios = @('cold-1', 'cold-4', 'warm-1', 'warm-4'),
    [ValidateRange(1, 10)]
    [int]$Trials = 2,
    [int]$SettleMs = 2000,
    [int]$SampleCount = 5,
    [int]$SampleIntervalMs = 250,
    [int]$ReadinessTimeoutSeconds = 30,
    [string]$ResultsPath
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$repo = Split-Path -Parent $PSScriptRoot
$script:originalLocalAppData = $env:LOCALAPPDATA
if (-not $script:originalLocalAppData) { throw 'LOCALAPPDATA is not set' }
$script:tempBase = Join-Path $script:originalLocalAppData 'Temp\opencode'
if (-not (Test-Path $script:tempBase)) {
    New-Item -ItemType Directory -Force -Path $script:tempBase | Out-Null
}

function Wait-Until {
    param(
        [scriptblock]$Check,
        [string]$Message,
        [int]$TimeoutSeconds = 30,
        [int]$PollMs = 25
    )
    $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
    do {
        $result = & $Check
        if ($result) { return $result }
        Start-Sleep -Milliseconds $PollMs
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Timed out: $Message"
}

function Find-Name($root, [string]$name) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::NameProperty, $name)
    $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}

function Find-VisibleName($root, [string]$name) {
    $element = Find-Name $root $name
    if (-not $element) { return $null }
    try { if ($element.Current.IsOffscreen) { return $null } } catch { }
    return $element
}

function Get-TabItems($root) {
    $condition = [System.Windows.Automation.PropertyCondition]::new(
        [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
        [System.Windows.Automation.ControlType]::TabItem)
    $collection = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, $condition)
    return $collection
}

function Select-TabByIndex($root, [int]$index) {
    $lastError = 'no attempt made'
    for ($attempt = 0; $attempt -lt 3; $attempt++) {
        # Selecting a tab re-renders the strip, so fetch fresh elements each time.
        $items = @(Get-TabItems $root)
        if ($index -ge $items.Count) { throw "tab index $index out of range ($($items.Count) items)" }
        $item = $items[$index]
        try {
            $pattern = $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
            if ($pattern) { $pattern.Select(); return 'SelectionItemPattern' }
            $lastError = 'SelectionItemPattern unavailable'
        } catch { $lastError = "SelectionItemPattern: $($_.Exception.Message)" }
        try {
            $pattern = $item.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern)
            if ($pattern) { $pattern.Invoke(); return 'InvokePattern' }
            $lastError = 'InvokePattern unavailable'
        } catch { $lastError = "InvokePattern: $($_.Exception.Message)" }
        Start-Sleep -Milliseconds 100
    }
    throw "Tab selection failed after 3 attempts: $lastError"
}

function Get-FreeLoopbackPort {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    try {
        $listener.Start()
        return $listener.LocalEndpoint.Port
    } finally {
        $listener.Stop()
    }
}

function New-TestRoot {
    $root = Join-Path $script:tempBase ("pulse-perf-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path (Join-Path $root 'Pulse Browser') | Out-Null
    return $root
}

function Write-Session {
    param([string]$Root, [int]$Port, [int]$TabCount)
    $urls = @()
    for ($i = 0; $i -lt $TabCount; $i++) { $urls += "http://127.0.0.1:$Port/p$i" }
    $json = @{ tabs = $urls; active_index = 0 } | ConvertTo-Json -Compress
    $path = Join-Path $Root 'Pulse Browser\session.json'
    [System.IO.File]::WriteAllText($path, $json, [System.Text.UTF8Encoding]::new($false))
}

function Get-Events {
    param([int]$Port)
    $response = Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$Port/events" -TimeoutSec 5
    return @($response.Content | ConvertFrom-Json)
}

function Wait-EventPath {
    param([int]$Port, [string]$Path, [int]$TimeoutSeconds)
    return Wait-Until {
        $events = Get-Events -Port $Port
        $found = @($events | Where-Object { $_.path -eq $Path })
        if ($found.Count -gt 0) { return $found[0] }
        $null
    } "fixture request $Path" $TimeoutSeconds
}

function Assert-RealProfileIdle {
    $realProfile = (Join-Path $script:originalLocalAppData 'Pulse Browser\WebView2').Replace('/', '\').ToLowerInvariant()
    $processes = Get-CimInstance Win32_Process -Filter "Name='pulse-browser.exe' OR Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue
    foreach ($process in $processes) {
        $commandLine = ([string]$process.CommandLine).Replace('/', '\').ToLowerInvariant()
        if ($commandLine.Contains($realProfile)) {
            throw "A process is using the real Pulse Browser profile (PID $($process.ProcessId)); aborting"
        }
    }
}

function Stop-OwnProcess {
    param($Process, [string]$ExpectedPath)
    if (-not $Process) { return }
    try { $Process.Refresh() } catch { }
    $exited = $false
    try { $exited = $Process.HasExited } catch { }
    if ($exited) { return }
    if (-not $ExpectedPath) {
        try { $ExpectedPath = $Process.Path } catch { }
    }
    $current = Get-Process -Id $Process.Id -ErrorAction SilentlyContinue
    if (-not $current) { return }
    if ($ExpectedPath -and $current.Path -and
        -not $current.Path.Equals($ExpectedPath, [System.StringComparison]::OrdinalIgnoreCase)) {
        return
    }
    try { $null = $Process.CloseMainWindow() } catch { }
    try { if ($Process.WaitForExit(5000)) { return } } catch { }
    # Re-check identity before a forced stop so a recycled PID cannot be killed.
    $stillRunning = Get-Process -Id $Process.Id -ErrorAction SilentlyContinue
    if (-not $stillRunning) { return }
    if ($ExpectedPath -and $stillRunning.Path -and
        -not $stillRunning.Path.Equals($ExpectedPath, [System.StringComparison]::OrdinalIgnoreCase)) {
        return
    }
    Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
}

function Start-FixtureServer {
    param(
        [string]$ScriptPath,
        [int]$Port,
        [int]$TimeoutSeconds,
        [string]$NodePath
    )
    $executable = $NodePath
    if (-not $executable -or -not (Test-Path -LiteralPath $executable)) {
        throw 'node.exe path is invalid'
    }
    $process = Start-Process -FilePath $executable -ArgumentList @("`"$ScriptPath`"", "$Port") -PassThru -WindowStyle Hidden
    try {
        $null = Wait-Until {
            try { $process.Refresh() } catch { }
            if ($process.HasExited) {
                throw "fixture server exited during startup (exit code $($process.ExitCode))"
            }
            try {
                $response = Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$Port/events" -TimeoutSec 2
                return ($response.StatusCode -eq 200)
            } catch { return $null }
        } "fixture server on port $Port" $TimeoutSeconds
        return $process
    } catch {
        # The caller never receives $process on this path, so clean it up here.
        Stop-OwnProcess -Process $process -ExpectedPath $executable
        throw
    }
}

function Get-ProcessTreeSnapshot {
    param(
        [int]$BrowserPid,
        [string]$ExePath,
        [string]$ProfilePath,
        [int]$SampleIndex = -1
    )

    $exeLeaf = [System.IO.Path]::GetFileName($ExePath)
    $exeNormalized = $ExePath.Replace('/', '\')
    $profileNormalized = $ProfilePath.Replace('/', '\').TrimEnd('\').ToLowerInvariant()

    $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)
    $byId = @{}
    $byParent = @{}
    foreach ($process in $all) {
        $byId[[int]$process.ProcessId] = $process
        $parent = [int]$process.ParentProcessId
        if (-not $byParent.ContainsKey($parent)) {
            $byParent[$parent] = [System.Collections.Generic.List[object]]::new()
        }
        $byParent[$parent].Add($process)
    }

    $included = [System.Collections.Generic.List[object]]::new()
    $excluded = [System.Collections.Generic.List[object]]::new()
    $errorMessage = $null
    $webview2Descendants = 0
    $webview2ProfileMatches = 0

    if (-not $byId.ContainsKey($BrowserPid)) {
        $errorMessage = "browser process $BrowserPid not found"
    } else {
        $browser = $byId[$BrowserPid]
        $browserPath = ([string]$browser.ExecutablePath).Replace('/', '\')
        if (-not $browserPath.Equals($exeNormalized, [System.StringComparison]::OrdinalIgnoreCase)) {
            $errorMessage = "browser PID does not match the copied executable: $browserPath"
        } else {
            $included.Add($browser)
            $queue = [System.Collections.Generic.Queue[int]]::new()
            $queue.Enqueue($BrowserPid)
            $seen = [System.Collections.Generic.HashSet[int]]::new()
            $null = $seen.Add($BrowserPid)
            while ($queue.Count -gt 0) {
                $parent = $queue.Dequeue()
                $children = @()
                if ($byParent.ContainsKey($parent)) { $children = @($byParent[$parent]) }
                $parentIsOursWebView = $false
                if ($byId.ContainsKey($parent) -and
                    [string]$byId[$parent].Name -eq 'msedgewebview2.exe') {
                    $parentIsOursWebView = $true
                }
                foreach ($child in $children) {
                    $childPid = [int]$child.ProcessId
                    if (-not $seen.Add($childPid)) { continue }
                    $name = [string]$child.Name
                    $isWebView = $name.Equals('msedgewebview2.exe', [System.StringComparison]::OrdinalIgnoreCase)
                    if ($isWebView) { $webview2Descendants++ }
                    $commandLine = ([string]$child.CommandLine).Replace('/', '\').ToLowerInvariant()
                    $pathMatch = $isWebView -and $commandLine.Contains($profileNormalized)
                    if ($pathMatch) { $webview2ProfileMatches++ }
                    $matchedBy = $null
                    if ($name.Equals($exeLeaf, [System.StringComparison]::OrdinalIgnoreCase)) {
                        $executable = ([string]$child.ExecutablePath).Replace('/', '\')
                        if ($executable.Equals($exeNormalized, [System.StringComparison]::OrdinalIgnoreCase)) {
                            $matchedBy = 'copied-executable'
                        }
                    } elseif ($isWebView) {
                        if ($pathMatch) { $matchedBy = 'isolated-profile-command-line' }
                        elseif ($parentIsOursWebView) { $matchedBy = 'parent-webview2' }
                    }
                    if ($matchedBy) {
                        $included.Add($child)
                        $queue.Enqueue($childPid)
                    } else {
                        $sample = $commandLine
                        if ($sample.Length -gt 200) { $sample = $sample.Substring(0, 200) }
                        $excluded.Add([pscustomobject][ordered]@{
                            pid = $childPid
                            name = $name
                            reason = 'not attributable to the copied executable or isolated profile'
                            command_line_sample = $sample
                        })
                    }
                }
            }
        }
    }

    $rows = @()
    if (-not $errorMessage) {
        foreach ($process in $included) {
            $proc = Get-Process -Id ([int]$process.ProcessId) -ErrorAction SilentlyContinue
            if (-not $proc) { continue }
            $rows += [pscustomobject][ordered]@{
                pid = [int]$process.ProcessId
                name = [string]$process.Name
                private_bytes = [int64]$proc.PrivateMemorySize64
                working_set_bytes = [int64]$proc.WorkingSet64
            }
        }
    }

    return [pscustomobject][ordered]@{
        sample_index = $SampleIndex
        error = $errorMessage
        private_bytes_total = [int64](($rows | Measure-Object -Property private_bytes -Sum).Sum)
        working_set_bytes_total = [int64](($rows | Measure-Object -Property working_set_bytes -Sum).Sum)
        webview2_descendants = $webview2Descendants
        webview2_profile_matches = $webview2ProfileMatches
        processes = @($rows)
        excluded = @($excluded.ToArray())
    }
}

function Get-MemorySamples {
    param(
        [int]$BrowserPid,
        [string]$ExePath,
        [string]$ProfilePath,
        [int]$Count,
        [int]$IntervalMs
    )
    $samples = @()
    for ($i = 0; $i -lt $Count; $i++) {
        $samples += Get-ProcessTreeSnapshot -BrowserPid $BrowserPid -ExePath $ExePath -ProfilePath $ProfilePath -SampleIndex $i
        if ($i -lt ($Count - 1)) { Start-Sleep -Milliseconds $IntervalMs }
    }
    return $samples
}

function Get-SourceHashes {
    param([string]$RepoRoot)

    # Only project source directories and named fixtures are inspected. Nothing
    # under target/ or .git/ is read, and no secret or credential files are
    # enumerated. Paths are sorted ordinally so metadata is reproducible.
    $roots = @()
    foreach ($candidate in @('src', 'examples', 'tests', 'benches')) {
        $path = Join-Path $RepoRoot $candidate
        if (Test-Path -LiteralPath $path -PathType Container) { $roots += $candidate }
    }

    $relativePaths = [System.Collections.Generic.List[string]]::new()
    foreach ($root in $roots) {
        $files = Get-ChildItem -LiteralPath (Join-Path $RepoRoot $root) -Recurse -File -Filter '*.rs' -ErrorAction SilentlyContinue
        foreach ($file in $files) {
            $relativePaths.Add($file.FullName.Substring($RepoRoot.Length + 1).Replace('\', '/'))
        }
    }
    foreach ($relative in @(
        'Cargo.toml', 'Cargo.lock', 'src/chrome.html',
        'tests/perf-server.cjs', 'tests/perf-page.html', 'tests/perf-baseline.ps1'
    )) {
        if (Test-Path -LiteralPath (Join-Path $RepoRoot $relative)) { $relativePaths.Add($relative) }
    }

    $unique = [string[]]@($relativePaths | Select-Object -Unique)
    [Array]::Sort($unique, [System.StringComparer]::Ordinal)
    $hashes = [ordered]@{}
    foreach ($relative in $unique) {
        $full = Join-Path $RepoRoot $relative.Replace('/', '\')
        $hashes[$relative] = (Get-FileHash -Algorithm SHA256 -LiteralPath $full).Hash
    }
    return [pscustomobject]@{
        hashes = $hashes
        roots = @($roots)
        count = $hashes.Count
    }
}

# ---------------------------------------------------------------------------
# Setup
# ---------------------------------------------------------------------------
if (-not $PSScriptRoot) { throw 'PSScriptRoot is empty' }
$serverScript = Join-Path $PSScriptRoot 'perf-server.cjs'
$pageTemplate = Join-Path $PSScriptRoot 'perf-page.html'
foreach ($required in @($serverScript, $pageTemplate)) {
    if (-not (Test-Path -LiteralPath $required)) { throw "Missing fixture file: $required" }
}

Assert-RealProfileIdle

Push-Location $repo
try {
    & cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'cargo build --release failed' }
    $cargoVersion = ((& cargo --version 2>&1) | Out-String).Trim()
    $rustcVersion = ((& rustc --version 2>&1) | Out-String).Trim()
} finally {
    Pop-Location
}

$releaseExe = Join-Path $repo 'target\release\pulse-browser.exe'
if (-not (Test-Path $releaseExe)) { throw "Release executable not found: $releaseExe" }
$exeHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $releaseExe).Hash
$osInfo = Get-CimInstance Win32_OperatingSystem
$webview2Info = Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -ErrorAction SilentlyContinue
$nodeCommand = Get-Command node.exe -ErrorAction SilentlyContinue
if (-not $nodeCommand) { throw 'node.exe was not found on PATH' }
$nodePath = $nodeCommand.Source

$sourceInfo = Get-SourceHashes -RepoRoot $repo
$sourceHashes = $sourceInfo.hashes

$runs = [System.Collections.Generic.List[object]]::new()

# ---------------------------------------------------------------------------
# Runs
# ---------------------------------------------------------------------------
foreach ($scenario in $Scenarios) {
    $parts = $scenario -split '-'
    $profileState = $parts[0]
    $tabCount = [int]$parts[1]
    $port = Get-FreeLoopbackPort
    $server = $null
    $scenarioRoot = $null
    if ($profileState -eq 'warm') { $scenarioRoot = New-TestRoot }

    try {
        $server = Start-FixtureServer -ScriptPath $serverScript -Port $port -TimeoutSeconds $ReadinessTimeoutSeconds -NodePath $nodePath
        foreach ($trial in 1..$Trials) {
            $root = if ($profileState -eq 'warm') { $scenarioRoot } else { New-TestRoot }
            $copiedExe = Join-Path $root 'pulse-perf.exe'
            $profilePath = Join-Path $root 'Pulse Browser\WebView2'
            Copy-Item -LiteralPath $releaseExe -Destination $copiedExe -Force
            if (-not (Test-Path -LiteralPath $copiedExe)) { throw "Copy failed: $copiedExe" }
            Write-Session -Root $root -Port $port -TabCount $tabCount

            $timings = [ordered]@{
                start_process_ms = 0
                window_ms = 0
                chrome_ready_ms = 0
                first_request_ms = 0
                first_page_visible_ms = 0
            }
            $run = [ordered]@{
                scenario = $scenario
                trial = $trial
                profile_state = $profileState
                tab_count = $tabCount
                test_root = $root
                isolated_profile = $profilePath
                copied_executable = $copiedExe
                status = 'pending'
                timings_ms = $timings
            }
            $browser = $null
            $stopwatch = $null
            $rootElement = $null
            try {
                $env:LOCALAPPDATA = $root
                $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
                $browser = Start-Process -FilePath $copiedExe -PassThru
                $timings.start_process_ms = $stopwatch.Elapsed.TotalMilliseconds

                $windowHandle = Wait-Until {
                    $browser.Refresh()
                    if ($browser.HasExited) { throw "browser exited before showing a window (exit code $($browser.ExitCode))" }
                    if ($browser.MainWindowHandle -ne [IntPtr]::Zero) { return $browser.MainWindowHandle }
                    $null
                } "browser window" $ReadinessTimeoutSeconds
                $timings.window_ms = $stopwatch.Elapsed.TotalMilliseconds

                $rootElement = [System.Windows.Automation.AutomationElement]::FromHandle($windowHandle)
                $expectedAddress = "http://127.0.0.1:$port/p0"
                $null = Wait-Until {
                    $browser.Refresh()
                    if ($browser.HasExited) { throw "browser exited before chrome was ready (exit code $($browser.ExitCode))" }
                    $field = Find-Name $rootElement 'Search or enter address'
                    if (-not $field) { return $null }
                    try {
                        $valuePattern = $field.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
                        if ($valuePattern -and $valuePattern.Current.Value -eq $expectedAddress) { return $field }
                    } catch { }
                    $null
                } "address input showing $expectedAddress" $ReadinessTimeoutSeconds
                $timings.chrome_ready_ms = $stopwatch.Elapsed.TotalMilliseconds

                $firstEvent = Wait-EventPath -Port $port -Path '/p0' -TimeoutSeconds $ReadinessTimeoutSeconds
                $timings.first_request_ms = $stopwatch.Elapsed.TotalMilliseconds
                $run.first_page_request = [ordered]@{
                    path = $firstEvent.path
                    epoch_ms = $firstEvent.epoch_ms
                    monotonic_ms = $firstEvent.monotonic_ms
                }

                $null = Wait-Until {
                    Find-VisibleName $rootElement 'PERF_READY_0'
                } 'first page marker visible' $ReadinessTimeoutSeconds
                $timings.first_page_visible_ms = $stopwatch.Elapsed.TotalMilliseconds

                Start-Sleep -Milliseconds $SettleMs
                $run.memory_after_first_tab = @(Get-MemorySamples -BrowserPid $browser.Id -ExePath $copiedExe -ProfilePath $profilePath -Count $SampleCount -IntervalMs $SampleIntervalMs)

                if ($tabCount -gt 1) {
                    $tabItems = @(Get-TabItems $rootElement)
                    if ($tabItems.Count -ne $tabCount) {
                        throw "expected $tabCount tab items, found $($tabItems.Count)"
                    }
                    $activations = @()
                    for ($i = 1; $i -lt $tabCount; $i++) {
                        $activationTimer = [System.Diagnostics.Stopwatch]::StartNew()
                        $selectMethod = Select-TabByIndex -Root $rootElement -Index $i
                        $event = Wait-EventPath -Port $port -Path "/p$i" -TimeoutSeconds $ReadinessTimeoutSeconds
                        $null = Wait-Until {
                            Find-VisibleName $rootElement "PERF_READY_$i"
                        } "tab $i marker visible" $ReadinessTimeoutSeconds
                        $activationTimer.Stop()
                        $activations += [ordered]@{
                            tab_index = $i
                            select_method = $selectMethod
                            request_epoch_ms = $event.epoch_ms
                            request_monotonic_ms = $event.monotonic_ms
                            activation_to_visible_ms = $activationTimer.Elapsed.TotalMilliseconds
                        }
                    }
                    $run.tab_activations = @($activations)
                    Start-Sleep -Milliseconds $SettleMs
                    $run.memory_after_all_tabs = @(Get-MemorySamples -BrowserPid $browser.Id -ExePath $copiedExe -ProfilePath $profilePath -Count $SampleCount -IntervalMs $SampleIntervalMs)
                }

                $run.status = 'ok'
            } catch {
                $run.status = 'failed'
                $run.error = $_.Exception.Message
                try {
                    if ($rootElement) {
                        $all = $rootElement.FindAll(
                            [System.Windows.Automation.TreeScope]::Descendants,
                            [System.Windows.Automation.Condition]::TrueCondition)
                        $names = @($all | ForEach-Object { $_.Current.Name } | Where-Object { $_ })
                        $run.ui_diagnostic = [ordered]@{
                            descendant_count = $all.Count
                            names = $names
                        }
                    }
                } catch { }
            } finally {
                if ($stopwatch) { $stopwatch.Stop() }
                Stop-OwnProcess -Process $browser -ExpectedPath $copiedExe
                $env:LOCALAPPDATA = $script:originalLocalAppData
            }
            $runs.Add([pscustomobject]$run)
        }
    } finally {
        Stop-OwnProcess -Process $server -ExpectedPath $nodePath
    }
}

$result = [ordered]@{
    schema_version = 1
    captured_at_utc = [DateTime]::UtcNow.ToString('o')
    environment = [ordered]@{
        os_caption = $osInfo.Caption
        os_version = $osInfo.Version
        os_build_number = $osInfo.BuildNumber
        webview2_version = $webview2Info.pv
        webview2_name = $webview2Info.name
        rustc = $rustcVersion
        cargo = $cargoVersion
        node_path = $nodePath
        release_exe_sha256 = $exeHash
        source_hash_roots = @($sourceInfo.roots)
        source_hash_count = $sourceInfo.count
        source_sha256 = $sourceHashes
    }
    config = [ordered]@{
        scenarios = @($Scenarios)
        trials = $Trials
        settle_ms = $SettleMs
        sample_count = $SampleCount
        sample_interval_ms = $SampleIntervalMs
        readiness_timeout_seconds = $ReadinessTimeoutSeconds
        poll_interval_ms = 25
        build_profile = 'release'
        port_mode = 'ephemeral-loopback'
    }
    runs = @($runs.ToArray())
}

$json = $result | ConvertTo-Json -Depth 12
if ($ResultsPath) {
    [System.IO.File]::WriteAllText($ResultsPath, $json, [System.Text.UTF8Encoding]::new($false))
    [Console]::Error.WriteLine("Results written to $ResultsPath")
}
Write-Output $json
