[CmdletBinding()]
param(
    [ValidateRange(1, 1440)][int]$Minutes = 60,
    [ValidateRange(5, 600)][int]$IntervalSeconds = 30,
    [string]$AppPath = 'target\release\pinfall-app.exe',
    [string]$DbPath = '',
    [string]$OutDir = '',
    [string]$ZipSha256 = '',
    [ValidateRange(10, 600)][int]$StartupTimeoutSeconds = 90,
    [ValidateRange(5, 120)][int]$StopTimeoutSeconds = 15
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

# 阈值：与 docs/soak-test.md 第 4 节一一对应，改动必须同步文档。
$MemoryLimitBytes = 600MB
$WarmupSeconds = 600
$WarmupGrowthLimitBytes = 32MB
$WarmupGrowthLimitPercent = 10.0
$CpuMedianLimitPercent = 1.0
$CpuP95LimitPercent = 5.0
$CpuStopPercent = 10.0
$CpuStopSeconds = 300
$HandleDriftLimit = 5
$ThreadDriftLimit = 2
$WindowLossStopSamples = 2
$MemoryStopSamples = 2
$HandleGrowthStopSamples = 12
$HandleGrowthStopDelta = 48
$ReadOnlyCopyPrefix = 'pinfall-read-only-v1-'
$SourceSuffixes = @('-wal', '-shm', '-journal')

# ---------- 前置校验（失败即抛错退出，不产生半套证据） ----------
$repoRoot = Split-Path -Parent $PSScriptRoot
if (-not [IO.Path]::IsPathRooted($AppPath)) {
    $AppPath = Join-Path $repoRoot $AppPath
}
if (-not (Test-Path -LiteralPath $AppPath -PathType Leaf)) {
    throw "App binary not found: $AppPath"
}
$AppPath = (Resolve-Path -LiteralPath $AppPath).Path

if ([string]::IsNullOrWhiteSpace($DbPath)) {
    # 八日真实库：默认取自当前用户 TEMP。必须在隔离子进程环境之前解析。
    $DbPath = Join-Path $env:TEMP 'pinfall-multiday\run3-heat03\real.sqlite'
}
if (-not (Test-Path -LiteralPath $DbPath -PathType Leaf)) {
    throw "Source database not found: $DbPath"
}
$DbPath = (Resolve-Path -LiteralPath $DbPath).Path

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $env:TEMP ("pinfall-soak-" + [DateTime]::Now.ToString('yyyyMMdd-HHmmss'))
}
if (Test-Path -LiteralPath $OutDir) {
    if (@(Get-ChildItem -LiteralPath $OutDir -Force).Count -ne 0) {
        throw "Refusing to mix soak runs in a non-empty directory: $OutDir"
    }
}
else {
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
}
$OutDir = (Resolve-Path -LiteralPath $OutDir).Path

$isolatedAppData = Join-Path $OutDir 'appdata'
$isolatedLocalAppData = Join-Path $OutDir 'localappdata'
$isolatedTemp = Join-Path $OutDir 'temp'
New-Item -ItemType Directory -Path $isolatedAppData, $isolatedLocalAppData, $isolatedTemp -Force | Out-Null
$samplesPath = Join-Path $OutDir 'samples.csv'
$summaryPath = Join-Path $OutDir 'summary.json'
$runPath = Join-Path $OutDir 'run.json'
$stdoutPath = Join-Path $OutDir 'app-stdout.log'
$stderrPath = Join-Path $OutDir 'app-stderr.log'

function Get-FileState([string]$Path) {
    $item = Get-Item -LiteralPath $Path
    return [ordered]@{
        name = $item.Name
        path = $item.FullName
        length = [long]$item.Length
        last_write_utc = $item.LastWriteTimeUtc.ToString('o')
        sha256 = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    }
}

function Get-DatabaseState([string]$Path) {
    $states = [Collections.Generic.List[object]]::new()
    foreach ($candidate in @($Path) + @($SourceSuffixes | ForEach-Object { $Path + $_ })) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            $states.Add([pscustomobject](Get-FileState $candidate))
        }
    }
    return , $states
}

function Get-ReadOnlyCopyCount([string]$Directory) {
    if (-not (Test-Path -LiteralPath $Directory -PathType Container)) { return 0 }
    return @(Get-ChildItem -LiteralPath $Directory -Directory -Force -ErrorAction SilentlyContinue |
        Where-Object { $_.Name.StartsWith($ReadOnlyCopyPrefix, [StringComparison]::Ordinal) }).Count
}

function Get-Median([double[]]$Values) {
    if ($Values.Count -eq 0) { return 0.0 }
    $sorted = @($Values | Sort-Object)
    $middle = [int][math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2 -eq 1) { return [double]$sorted[$middle] }
    return ([double]$sorted[$middle - 1] + [double]$sorted[$middle]) / 2.0
}

function Get-Percentile([double[]]$Values, [double]$Percentile) {
    if ($Values.Count -eq 0) { return 0.0 }
    $sorted = @($Values | Sort-Object)
    $index = [int][math]::Ceiling($Percentile * $sorted.Count) - 1
    if ($index -lt 0) { $index = 0 }
    if ($index -ge $sorted.Count) { $index = $sorted.Count - 1 }
    return [double]$sorted[$index]
}

$tcpSamplingSupported = $null -ne (Get-Command -Name Get-NetTCPConnection -ErrorAction SilentlyContinue)

# ---------- 记录源库前态 ----------
$databaseBefore = Get-DatabaseState $DbPath
$appSha256 = (Get-FileHash -LiteralPath $AppPath -Algorithm SHA256).Hash.ToLowerInvariant()
$startedAt = [DateTimeOffset]::UtcNow
$arguments = "--db `"$DbPath`""

$rows = [Collections.Generic.List[object]]::new()
$notes = [Collections.Generic.List[string]]::new()
$terminalError = ''
$exitCode = $null
$stopMethod = 'not started'

# ---------- 启动子进程（隔离 APPDATA/LOCALAPPDATA/TEMP，不写源库） ----------
$previousEnvironment = @{
    APPDATA = $env:APPDATA
    LOCALAPPDATA = $env:LOCALAPPDATA
    TEMP = $env:TEMP
    TMP = $env:TMP
}
try {
    $env:APPDATA = $isolatedAppData
    $env:LOCALAPPDATA = $isolatedLocalAppData
    $env:TEMP = $isolatedTemp
    $env:TMP = $isolatedTemp
    $process = Start-Process -FilePath $AppPath -ArgumentList $arguments -WorkingDirectory $OutDir `
        -PassThru -RedirectStandardOutput $stdoutPath -RedirectStandardError $stderrPath
}
finally {
    foreach ($name in @($previousEnvironment.Keys)) {
        Set-Item -Path "Env:$name" -Value $previousEnvironment[$name]
    }
}

$run = [ordered]@{
    schema = 1
    started_at_utc = $startedAt.ToString('o')
    requested_duration_minutes = $Minutes
    interval_seconds = $IntervalSeconds
    app_path = $AppPath
    app_sha256 = $appSha256
    zip_sha256 = $ZipSha256.ToLowerInvariant()
    database_path = $DbPath
    database_before = @($databaseBefore)
    pid = $process.Id
    command_line = "$AppPath $arguments"
    out_dir = $OutDir
    isolated_appdata = $isolatedAppData
    isolated_localappdata = $isolatedLocalAppData
    isolated_temp = $isolatedTemp
}
$run | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $runPath -Encoding utf8NoBOM

# ---------- 等待主窗句柄 ----------
$startupWatch = [Diagnostics.Stopwatch]::StartNew()
$windowReady = $false
$startupSeconds = $null
while ($startupWatch.Elapsed.TotalSeconds -lt $StartupTimeoutSeconds) {
    if ($process.HasExited) { break }
    Start-Sleep -Milliseconds 100
    try { $process.Refresh() } catch { }
    if ($process.MainWindowHandle -ne 0) {
        $windowReady = $true
        $startupSeconds = [math]::Round($startupWatch.Elapsed.TotalSeconds, 3)
        break
    }
}
$startupWatch.Stop()
if (-not $windowReady) {
    $exitCode = if ($process.HasExited) { $process.ExitCode } else { $null }
    $terminalError = if ($process.HasExited) {
        "process exited before the main window appeared (exit code $exitCode)"
    }
    else {
        "main window handle did not appear within $StartupTimeoutSeconds seconds"
    }
    $notes.Add($terminalError)
}

# ---------- 采样 ----------
$totalSeconds = $Minutes * 60
$sampleClock = [Diagnostics.Stopwatch]::StartNew()
$previousCpuSeconds = $null
$previousElapsed = $null
$windowLossStreak = 0
$memoryOverStreak = 0
$cpuOverStart = $null
$handleGrowthStart = $null
$handleGrowthSamples = 0
$stoppedEarly = $false

if ($windowReady) {
    while (-not $stoppedEarly) {
        # 进程刚退出时 Refresh() 可能抛异常；这里吞掉，存活状态以 HasExited 为准。
        try { $process.Refresh() } catch { }
        $alive = -not $process.HasExited
        $responding = $false
        $windowHandle = 0L
        $workingSet = 0L
        $privateBytes = 0L
        $cpuTotal = 0.0
        $handles = 0
        $threads = 0
        if ($alive) {
            try { $responding = [bool]$process.Responding } catch { $responding = $false }
            $windowHandle = [long]$process.MainWindowHandle
            $workingSet = [long]$process.WorkingSet64
            $privateBytes = [long]$process.PrivateMemorySize64
            $cpuTotal = [double]$process.TotalProcessorTime.TotalSeconds
            $handles = [int]$process.HandleCount
            $threads = @($process.Threads).Count
        }
        $tcpCount = 0
        $tcpError = ''
        if ($alive) {
            if ($tcpSamplingSupported) {
                try {
                    $tcpCount = @(Get-NetTCPConnection -OwningProcess $process.Id -ErrorAction SilentlyContinue).Count
                }
                catch {
                    $tcpError = $_.Exception.Message
                }
            }
            else {
                $tcpError = 'Get-NetTCPConnection is unavailable; TCP sampling is unsupported on this host'
            }
        }
        $copyCount = Get-ReadOnlyCopyCount $isolatedTemp
        $elapsed = [math]::Round($sampleClock.Elapsed.TotalSeconds, 3)
        $cpuPercent = $null
        if ($null -ne $previousCpuSeconds -and $alive -and $elapsed -gt $previousElapsed) {
            $cpuPercent = [math]::Round(
                ($cpuTotal - $previousCpuSeconds) / ($elapsed - $previousElapsed) * 100.0, 6)
        }
        $note = ''
        if (-not $alive) { $note = 'process exited' }
        elseif (-not $responding) { $note = 'not responding' }
        elseif ($windowHandle -eq 0) { $note = 'main window handle is zero' }
        elseif ($copyCount -gt 0) { $note = 'transient read-only copy observed' }

        $row = [pscustomobject]([ordered]@{
                timestamp_utc = [DateTimeOffset]::UtcNow.ToString('o')
                elapsed_seconds = $elapsed
                pid = $process.Id
                alive = $alive
                responding = $responding
                main_window_handle = $windowHandle
                working_set_bytes = $workingSet
                private_bytes = $privateBytes
                cpu_total_seconds = [math]::Round($cpuTotal, 3)
                cpu_percent = if ($null -eq $cpuPercent) { '' } else { $cpuPercent }
                handles = $handles
                threads = $threads
                tcp_count = $tcpCount
                tcp_error = $tcpError
                read_only_copy_count = $copyCount
                note = $note
            })
        $rows.Add($row)
        if ($rows.Count -eq 1) {
            $row | Export-Csv -LiteralPath $samplesPath -NoTypeInformation -Encoding utf8NoBOM
        }
        else {
            $row | Export-Csv -LiteralPath $samplesPath -NoTypeInformation -Encoding utf8NoBOM -Append
        }

        # ---------- 停止条件 ----------
        if (-not $alive) {
            $terminalError = "process exited before the scheduled stop (exit code $($process.ExitCode))"
            $notes.Add($terminalError)
            $stoppedEarly = $true
            break
        }
        if ($windowHandle -eq 0 -or -not $responding) {
            $windowLossStreak += 1
            if ($windowLossStreak -ge $WindowLossStopSamples) {
                $terminalError = "main window handle or responsiveness was lost for $windowLossStreak consecutive samples"
                $notes.Add($terminalError)
                $stoppedEarly = $true
                break
            }
        }
        else {
            $windowLossStreak = 0
        }
        if ($workingSet -gt $MemoryLimitBytes -or $privateBytes -gt $MemoryLimitBytes) {
            $memoryOverStreak += 1
            if ($memoryOverStreak -ge $MemoryStopSamples) {
                $terminalError = "working set or private bytes exceeded $($MemoryLimitBytes / 1MB) MB for $memoryOverStreak consecutive samples"
                $notes.Add($terminalError)
                $stoppedEarly = $true
                break
            }
        }
        else {
            $memoryOverStreak = 0
        }
        if ($null -ne $cpuPercent) {
            if ($cpuPercent -gt $CpuStopPercent) {
                if ($null -eq $cpuOverStart) { $cpuOverStart = $elapsed }
                elseif (($elapsed - $cpuOverStart) -ge $CpuStopSeconds) {
                    $terminalError = "single-core CPU stayed above $CpuStopPercent% for more than $CpuStopSeconds seconds"
                    $notes.Add($terminalError)
                    $stoppedEarly = $true
                    break
                }
            }
            else {
                $cpuOverStart = $null
            }
        }
        if ($null -eq $handleGrowthStart) {
            $handleGrowthStart = $handles
            $handleGrowthSamples = 0
        }
        elseif ($handles -gt $handleGrowthStart) {
            $handleGrowthSamples += 1
            if ($handleGrowthSamples -ge $HandleGrowthStopSamples -and
                ($handles - $handleGrowthStart) -ge $HandleGrowthStopDelta) {
                $terminalError = "handle count kept growing for $handleGrowthSamples consecutive samples (+$($handles - $handleGrowthStart))"
                $notes.Add($terminalError)
                $stoppedEarly = $true
                break
            }
        }
        else {
            $handleGrowthStart = $handles
            $handleGrowthSamples = 0
        }

        $previousCpuSeconds = $cpuTotal
        $previousElapsed = $elapsed

        if ($sampleClock.Elapsed.TotalSeconds -ge $totalSeconds) { break }
        $remaining = $totalSeconds - $sampleClock.Elapsed.TotalSeconds
        Start-Sleep -Milliseconds ([int]([math]::Max(0, [math]::Min($IntervalSeconds, $remaining)) * 1000))
    }
}
$sampleClock.Stop()
$elapsedSeconds = [math]::Round($sampleClock.Elapsed.TotalSeconds, 3)

# ---------- 停止进程 ----------
try { $process.Refresh() } catch { }
$aliveBeforeStop = -not $process.HasExited
if ($aliveBeforeStop) {
    $closeRequested = $false
    try { $closeRequested = $process.CloseMainWindow() } catch { $closeRequested = $false }
    if ($closeRequested -and $process.WaitForExit($StopTimeoutSeconds * 1000)) {
        $stopMethod = 'CloseMainWindow'
    }
    else {
        # 主窗关闭在存在托盘时被 handle_close 取消并隐藏，进程不会退出；这里必须强制结束。
        Stop-Process -Id $process.Id -Force
        $process.WaitForExit()
        $stopMethod = if ($closeRequested) { 'Stop-Process after close was cancelled' } else { 'Stop-Process (no closeable main window)' }
    }
    $notes.Add("stop method: $stopMethod")
}
else {
    $stopMethod = 'process had already exited'
}
$exitCode = if ($process.HasExited) { $process.ExitCode } else { $null }
$finishedAt = [DateTimeOffset]::UtcNow

# ---------- 停止后检查 ----------
$readOnlyCopiesAfter = Get-ReadOnlyCopyCount $isolatedTemp
$sourceDir = [IO.Path]::GetDirectoryName($DbPath)
$readOnlyCopiesInSourceDir = Get-ReadOnlyCopyCount $sourceDir
$databaseAfter = Get-DatabaseState $DbPath
$sourceUnchanged = $databaseBefore.Count -eq $databaseAfter.Count
if ($sourceUnchanged) {
    for ($i = 0; $i -lt $databaseBefore.Count; $i++) {
        $before = $databaseBefore[$i]
        $after = $databaseAfter[$i]
        if ($before.name -ne $after.name -or $before.length -ne $after.length -or
            $before.sha256 -ne $after.sha256 -or $before.last_write_utc -ne $after.last_write_utc) {
            $sourceUnchanged = $false
            break
        }
    }
}

$panicCount = 0
$errorLineCount = 0
$duplicateErrorLines = @()
foreach ($logPath in @($stderrPath, $stdoutPath)) {
    if (-not (Test-Path -LiteralPath $logPath -PathType Leaf)) { continue }
    $lines = @(Get-Content -LiteralPath $logPath)
    $panicCount += @($lines | Where-Object { $_ -match 'panicked at|thread .* panicked' }).Count
    $errorLines = @($lines | Where-Object { $_ -match '\bERROR\b' })
    $errorLineCount += $errorLines.Count
    $duplicateErrorLines += @($errorLines | Group-Object | Where-Object Count -gt 1 | ForEach-Object Name)
}

# ---------- 统计 ----------
$cpuPercents = [Collections.Generic.List[double]]::new()
foreach ($row in $rows) {
    if ($row.cpu_percent -is [double]) { $cpuPercents.Add([double]$row.cpu_percent) }
}
$workingSets = @($rows | ForEach-Object { [double]$_.working_set_bytes })
$privates = @($rows | ForEach-Object { [double]$_.private_bytes })
$warmupCutoffSeconds = [math]::Min($WarmupSeconds, [math]::Max(60, $elapsedSeconds / 2))
$warmupRows = @($rows | Where-Object { [double]$_.elapsed_seconds -le $warmupCutoffSeconds })
$afterWarmupRows = @($rows | Where-Object { [double]$_.elapsed_seconds -gt $warmupCutoffSeconds })

$warmupWorkingSet = if ($warmupRows.Count -gt 0) {
    ($warmupRows | ForEach-Object { [double]$_.working_set_bytes } | Measure-Object -Average).Average
}
else { 0.0 }
$warmupPrivate = if ($warmupRows.Count -gt 0) {
    ($warmupRows | ForEach-Object { [double]$_.private_bytes } | Measure-Object -Average).Average
}
else { 0.0 }
$maxWorkingSet = if ($workingSets.Count -gt 0) { ($workingSets | Measure-Object -Maximum).Maximum } else { 0.0 }
$maxPrivate = if ($privates.Count -gt 0) { ($privates | Measure-Object -Maximum).Maximum } else { 0.0 }
$afterWarmupWorkingSetMax = if ($afterWarmupRows.Count -gt 0) {
    ($afterWarmupRows | ForEach-Object { [double]$_.working_set_bytes } | Measure-Object -Maximum).Maximum
}
else { $warmupWorkingSet }
$afterWarmupPrivateMax = if ($afterWarmupRows.Count -gt 0) {
    ($afterWarmupRows | ForEach-Object { [double]$_.private_bytes } | Measure-Object -Maximum).Maximum
}
else { $warmupPrivate }
$workingSetGrowth = $afterWarmupWorkingSetMax - $warmupWorkingSet
$privateGrowth = $afterWarmupPrivateMax - $warmupPrivate
$workingSetGrowthPercent = if ($warmupWorkingSet -gt 0) { $workingSetGrowth / $warmupWorkingSet * 100.0 } else { 0.0 }
$privateGrowthPercent = if ($warmupPrivate -gt 0) { $privateGrowth / $warmupPrivate * 100.0 } else { 0.0 }

$firstRow = if ($rows.Count -gt 0) { $rows[0] } else { $null }
$lastAliveRow = @($rows | Where-Object alive) | Select-Object -Last 1
$handleAnchorRow = if ($lastAliveRow) { $lastAliveRow } else { $firstRow }
$handlesLast = if ($handleAnchorRow) { [int]$handleAnchorRow.handles } else { 0 }
$threadsLast = if ($handleAnchorRow) { [int]$handleAnchorRow.threads } else { 0 }
$handlesFirst = if ($firstRow) { [int]$firstRow.handles } else { 0 }
$threadsFirst = if ($firstRow) { [int]$firstRow.threads } else { 0 }
# 句柄/线程漂移基线取 warmup 结束后的第一条存活样本：启动阶段 wgpu/运行时会先建线程池再撤掉，
# 用第一帧当基线会把这段正常瞬态误判成漂移。没有 warmup 后样本时退回全量首条并显式标记。
$warmupBaselineRow = @($afterWarmupRows | Where-Object alive) | Select-Object -First 1
$warmupBaselineIsFallback = $null -eq $warmupBaselineRow
if ($warmupBaselineIsFallback) { $warmupBaselineRow = $firstRow }
$handlesWarmupBaseline = if ($warmupBaselineRow) { [int]$warmupBaselineRow.handles } else { 0 }
$threadsWarmupBaseline = if ($warmupBaselineRow) { [int]$warmupBaselineRow.threads } else { 0 }
$warmupBaselineElapsed = if ($warmupBaselineRow) { [double]$warmupBaselineRow.elapsed_seconds } else { 0.0 }
$warmupBaselineNote = if ($warmupBaselineIsFallback) {
    ' (fallback to the first sample: no post-warmup sample)'
}
else { '' }
if ($warmupBaselineIsFallback) {
    $notes.Add('no sample recorded after warmup; handle/thread drift fell back to the first sample as baseline')
}
$tcpMax = if ($rows.Count -gt 0) { ($rows | ForEach-Object { [int]$_.tcp_count } | Measure-Object -Maximum).Maximum } else { 0 }
$tcpErrors = @($rows | Where-Object { $_.tcp_error -ne '' }).Count
$copyMaxDuringRun = if ($rows.Count -gt 0) { ($rows | ForEach-Object { [int]$_.read_only_copy_count } | Measure-Object -Maximum).Maximum } else { 0 }
$allAlive = $rows.Count -gt 0 -and @($rows | Where-Object { -not $_.alive }).Count -eq 0
$allWindows = $rows.Count -gt 0 -and @($rows | Where-Object { [long]$_.main_window_handle -eq 0 -or -not $_.responding }).Count -eq 0

$scheduledSeconds = $Minutes * 60
$completedFullDuration = $elapsedSeconds -ge ($scheduledSeconds - 1.5 * $IntervalSeconds)
$completed480Minutes = ($Minutes -eq 480) -and ($elapsedSeconds -ge 28800) -and ($terminalError -eq '')

# ---------- 判定 ----------
$checks = [ordered]@{}
function Add-Check([string]$Name, [bool]$Passed, [string]$Detail) {
    $script:checks[$Name] = [ordered]@{ passed = $Passed; detail = $Detail }
}
Add-Check 'app_alive_for_all_samples' $allAlive "samples=$($rows.Count); early_exit=$(-not $allAlive)"
Add-Check 'window_handle_and_responsiveness' $allWindows 'main window handle > 0 and process responding at every sample'
Add-Check 'memory_ceiling' ($maxWorkingSet -le $MemoryLimitBytes -and $maxPrivate -le $MemoryLimitBytes) `
    ("working_set_max={0:N1} MB; private_max={1:N1} MB; limit={2:N0} MB" -f ($maxWorkingSet / 1MB), ($maxPrivate / 1MB), ($MemoryLimitBytes / 1MB))
Add-Check 'memory_warmup_growth' (($workingSetGrowth -le $WarmupGrowthLimitBytes -or $workingSetGrowthPercent -le $WarmupGrowthLimitPercent) -and
    ($privateGrowth -le $WarmupGrowthLimitBytes -or $privateGrowthPercent -le $WarmupGrowthLimitPercent)) `
    ("working_set +{0:N1} MB ({1:N2}%); private +{2:N1} MB ({3:N2}%); warmup_baseline={4:N1}/{5:N1} MB" -f
        ($workingSetGrowth / 1MB), $workingSetGrowthPercent, ($privateGrowth / 1MB), $privateGrowthPercent,
        ($warmupWorkingSet / 1MB), ($warmupPrivate / 1MB))
Add-Check 'cpu_median' ((Get-Median $cpuPercents.ToArray()) -le $CpuMedianLimitPercent) `
    ("median={0:N3}% single-core; limit={1}%" -f (Get-Median $cpuPercents.ToArray()), $CpuMedianLimitPercent)
Add-Check 'cpu_p95' ((Get-Percentile $cpuPercents.ToArray() 0.95) -le $CpuP95LimitPercent) `
    ("p95={0:N3}% single-core; limit={1}%" -f (Get-Percentile $cpuPercents.ToArray() 0.95), $CpuP95LimitPercent)
Add-Check 'handles_drift' ([math]::Abs($handlesLast - $handlesWarmupBaseline) -le $HandleDriftLimit) `
    ("warmup_baseline={0} at {1:N0}s{2}; last={3}; first={4}; limit=±{5}" -f
        $handlesWarmupBaseline, $warmupBaselineElapsed, $warmupBaselineNote, $handlesLast, $handlesFirst, $HandleDriftLimit)
Add-Check 'threads_drift' ([math]::Abs($threadsLast - $threadsWarmupBaseline) -le $ThreadDriftLimit) `
    ("warmup_baseline={0} at {1:N0}s{2}; last={3}; first={4}; limit=±{5}" -f
        $threadsWarmupBaseline, $warmupBaselineElapsed, $warmupBaselineNote, $threadsLast, $threadsFirst, $ThreadDriftLimit)
Add-Check 'tcp_connections_zero' ($tcpMax -eq 0 -and $tcpErrors -eq 0) `
    "tcp_max=$tcpMax; tcp_sampling_errors=$tcpErrors"
Add-Check 'read_only_copies_released_on_exit' ($readOnlyCopiesAfter -eq 0 -and $readOnlyCopiesInSourceDir -eq 0) `
    "leftover_in_isolated_temp=$readOnlyCopiesAfter; leftover_in_source_dir=$readOnlyCopiesInSourceDir; max_during_run=$copyMaxDuringRun"
Add-Check 'source_database_unchanged' $sourceUnchanged `
    "files=$($databaseBefore.Count); length+mtime+sha256 compared"
Add-Check 'no_panic_or_duplicate_error' ($panicCount -eq 0 -and $duplicateErrorLines.Count -eq 0) `
    "panic_lines=$panicCount; error_lines=$errorLineCount; duplicate_error_lines=$($duplicateErrorLines.Count)"
Add-Check 'duration_completed' $completedFullDuration `
    ("elapsed={0:N1}s; scheduled={1}s" -f $elapsedSeconds, $scheduledSeconds)

$failureReasons = [Collections.Generic.List[string]]::new()
foreach ($name in @($checks.Keys)) {
    if (-not $checks[$name].passed) { $failureReasons.Add("${name}: $($checks[$name].detail)") }
}
if (-not [string]::IsNullOrWhiteSpace($terminalError)) { $failureReasons.Add("terminal: $terminalError") }
$result = if ($failureReasons.Count -eq 0) { 'PASS' } else { 'FAIL' }

# ---------- 摘要 ----------
$summary = [ordered]@{
    schema = 1
    result = $result
    failure_reasons = @($failureReasons)
    requested_minutes = $Minutes
    interval_seconds = $IntervalSeconds
    sample_count = $rows.Count
    elapsed_seconds = $elapsedSeconds
    scheduled_seconds = $scheduledSeconds
    completed_full_duration = $completedFullDuration
    completed_480_minutes = $completed480Minutes
    started_at_utc = $startedAt.ToString('o')
    finished_at_utc = $finishedAt.ToString('o')
    startup_seconds = $startupSeconds
    pid = $process.Id
    app_path = $AppPath
    app_sha256 = $appSha256
    zip_sha256 = $ZipSha256.ToLowerInvariant()
    database_path = $DbPath
    process_was_alive_before_test_stop = $aliveBeforeStop
    exited_early = -not $allAlive
    stop_method = $stopMethod
    exit_code = $exitCode
    terminal_error = $terminalError
    metrics = [ordered]@{
        cpu_median_percent = [math]::Round((Get-Median $cpuPercents.ToArray()), 6)
        cpu_p95_percent = [math]::Round((Get-Percentile $cpuPercents.ToArray() 0.95), 6)
        cpu_max_percent = if ($cpuPercents.Count -gt 0) { ($cpuPercents.ToArray() | Measure-Object -Maximum).Maximum } else { 0.0 }
        working_set_first_bytes = if ($firstRow) { [long]$firstRow.working_set_bytes } else { 0 }
        working_set_last_bytes = if ($handleAnchorRow) { [long]$handleAnchorRow.working_set_bytes } else { 0 }
        working_set_max_bytes = [long]$maxWorkingSet
        private_first_bytes = if ($firstRow) { [long]$firstRow.private_bytes } else { 0 }
        private_last_bytes = if ($handleAnchorRow) { [long]$handleAnchorRow.private_bytes } else { 0 }
        private_max_bytes = [long]$maxPrivate
        warmup_seconds = $warmupCutoffSeconds
        warmup_working_set_mean_bytes = [long]$warmupWorkingSet
        warmup_private_mean_bytes = [long]$warmupPrivate
        working_set_warmup_growth_bytes = [long]$workingSetGrowth
        working_set_warmup_growth_percent = [math]::Round($workingSetGrowthPercent, 4)
        private_warmup_growth_bytes = [long]$privateGrowth
        private_warmup_growth_percent = [math]::Round($privateGrowthPercent, 4)
        handles_first = $handlesFirst
        handles_last = $handlesLast
        handles_warmup_baseline = $handlesWarmupBaseline
        threads_first = $threadsFirst
        threads_last = $threadsLast
        threads_warmup_baseline = $threadsWarmupBaseline
        warmup_baseline_elapsed_seconds = [math]::Round($warmupBaselineElapsed, 3)
        warmup_baseline_is_fallback = $warmupBaselineIsFallback
        tcp_max = $tcpMax
        tcp_sampling_errors = $tcpErrors
        read_only_copy_max_during_run = $copyMaxDuringRun
        read_only_copies_after_exit = $readOnlyCopiesAfter
        read_only_copies_in_source_dir = $readOnlyCopiesInSourceDir
        panic_lines = $panicCount
        error_lines = $errorLineCount
        duplicate_error_lines = @($duplicateErrorLines)
    }
    checks = $checks
    database_after = @($databaseAfter)
    database_unchanged = $sourceUnchanged
    evidence = [ordered]@{
        samples_csv = $samplesPath
        run_json = $runPath
        app_stdout_log = $stdoutPath
        app_stderr_log = $stderrPath
    }
    notes = @($notes)
}
$summary | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $summaryPath -Encoding utf8NoBOM

Write-Host "Soak finished: $result"
Write-Host "Samples: $($rows.Count) over $elapsedSeconds s (requested $Minutes min, interval $IntervalSeconds s)"
Write-Host "Summary: $summaryPath"
Write-Host "Samples CSV: $samplesPath"
Write-Host "Run metadata: $runPath"
Write-Host "Isolated env (delete after archiving evidence): $OutDir"
if ($failureReasons.Count -gt 0) {
    Write-Host 'Failures:'
    foreach ($reason in $failureReasons) { Write-Host "  - $reason" }
    Write-Host 'Exit code: 1'
    exit 1
}
Write-Host 'Exit code: 0'
exit 0
