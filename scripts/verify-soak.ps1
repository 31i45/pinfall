[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Work,
    [Parameter(Mandatory = $true)][string]$ExpectedAppSha256,
    [Parameter(Mandatory = $true)][string]$ExpectedZipSha256,
    [Parameter(Mandatory = $true)][string]$ExpectedDatabasePath,
    [Parameter(Mandatory = $true)][string]$ExpectedDatabaseSha256
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$Work = (Resolve-Path -LiteralPath $Work).Path
$runPath = Join-Path $Work 'run.json'
$summaryPath = Join-Path $Work 'summary.json'
$samplesPath = Join-Path $Work 'samples.csv'
foreach ($path in @($runPath, $summaryPath, $samplesPath)) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Required soak evidence is missing: $path"
    }
}
$run = Get-Content -LiteralPath $runPath -Raw | ConvertFrom-Json
$summary = Get-Content -LiteralPath $summaryPath -Raw | ConvertFrom-Json
$samples = @(Import-Csv -LiteralPath $samplesPath)
if ($samples.Count -eq 0) { throw 'Soak samples are empty.' }

$failures = [Collections.Generic.List[string]]::new()
function Assert-Check([bool]$Condition, [string]$Message) {
    if (-not $Condition) { $failures.Add($Message) }
}
function Get-Mean([double[]]$Values) {
    return ($Values | Measure-Object -Average).Average
}
function Get-SlopePerHour($Points, [string]$Metric) {
    $count = $Points.Count
    $sumX = 0.0
    $sumY = 0.0
    $sumXX = 0.0
    $sumXY = 0.0
    foreach ($point in $Points) {
        $x = [double]$point.elapsed_seconds / 3600.0
        $y = [double]$point.$Metric
        $sumX += $x
        $sumY += $y
        $sumXX += $x * $x
        $sumXY += $x * $y
    }
    $denominator = $count * $sumXX - $sumX * $sumX
    if ($denominator -le 0) { return $null }
    return ($count * $sumXY - $sumX * $sumY) / $denominator
}

Assert-Check ($run.requested_duration_minutes -eq 480) 'Requested duration is not 480 minutes.'
Assert-Check ($run.interval_seconds -eq 60) 'Sampling interval is not 60 seconds.'
Assert-Check ($run.app_sha256 -eq $ExpectedAppSha256.ToLowerInvariant()) 'App SHA256 does not match the release candidate.'
Assert-Check ($run.zip_sha256 -eq $ExpectedZipSha256.ToLowerInvariant()) 'ZIP SHA256 does not match the release candidate.'
$ExpectedDatabasePath = [IO.Path]::GetFullPath($ExpectedDatabasePath)
Assert-Check ([string]::Equals($run.database_path, $ExpectedDatabasePath, [StringComparison]::OrdinalIgnoreCase)) 'Database path does not match the release evidence.'
$expectedDatabaseName = [IO.Path]::GetFileName($ExpectedDatabasePath)
$expectedDatabaseRows = @(@($run.database_before) | Where-Object name -eq $expectedDatabaseName)
Assert-Check ($expectedDatabaseRows.Count -eq 1) 'Run metadata lacks a unique before-state for the expected database.'
if ($expectedDatabaseRows.Count -eq 1) {
    Assert-Check ($expectedDatabaseRows[0].sha256 -eq $ExpectedDatabaseSha256.ToLowerInvariant()) 'Database SHA256 does not match the release evidence.'
}
Assert-Check ($summary.completed_480_minutes -eq $true) 'Monitor did not record completion of 480 minutes.'
Assert-Check ([double]$summary.elapsed_seconds -ge 28800) 'Measured wall-clock duration is below 28800 seconds.'
Assert-Check ($summary.terminal_error -eq '') "Monitor recorded an error: $($summary.terminal_error)"
Assert-Check ($summary.process_was_alive_before_test_stop -eq $true) 'App was not alive before the test stop.'
Assert-Check ($summary.database_unchanged -eq $true) 'Monitor reported changed source database files.'
Assert-Check ($summary.sample_count -eq $samples.Count) 'Summary sample count differs from raw CSV.'
Assert-Check ($samples.Count -ge 480) 'Fewer than 480 raw samples were recorded.'
$sourceFailureCount = $failures.Count
Assert-Check (@($run.database_before).Count -eq @($summary.database_after).Count) 'Source file count changed.'

foreach ($before in @($run.database_before)) {
    $matches = @(@($summary.database_after) | Where-Object name -eq $before.name)
    Assert-Check ($matches.Count -eq 1) "Missing or duplicate after-state for $($before.name)."
    if ($matches.Count -eq 1) {
        $after = $matches[0]
        foreach ($field in @('length', 'last_write_utc', 'sha256')) {
            Assert-Check ($before.$field -eq $after.$field) "Source $($before.name) changed: $field."
        }
    }
}
$databaseComparisonPassed = ($failures.Count -eq $sourceFailureCount)

# Independently re-hash the live source database files (if still present) and
# compare against the pre-soak state recorded in run.json. This makes the
# read-only invariant reproducible without trusting the monitor's own
# after-state report. A mismatch is fatal; absence is recorded but not fatal
# (the monitor's recorded before/after comparison still gates).
$databaseDir = [IO.Path]::GetDirectoryName($ExpectedDatabasePath)
$liveDatabase = [Collections.Generic.List[object]]::new()
$liveDatabaseAttempted = $false
$liveDatabaseMatched = $true
foreach ($before in @($run.database_before)) {
    $livePath = Join-Path $databaseDir $before.name
    $entry = [ordered]@{
        name = $before.name
        path = $livePath
        exists = $false
        length = $null
        last_write_utc = $null
        sha256 = $null
        matches_before = $null
    }
    if (Test-Path -LiteralPath $livePath -PathType Leaf) {
        $liveDatabaseAttempted = $true
        $entry.exists = $true
        $liveItem = Get-Item -LiteralPath $livePath
        $entry.length = [long]$liveItem.Length
        $entry.last_write_utc = $liveItem.LastWriteTimeUtc.ToString('o')
        $entry.sha256 = (Get-FileHash -LiteralPath $livePath -Algorithm SHA256).Hash.ToLowerInvariant()
        $matchesLength = ($entry.length -eq [long]$before.length)
        $matchesSha = ($entry.sha256 -eq [string]$before.sha256)
        try {
            $matchesMtime = (([DateTime]$entry.last_write_utc) -eq ([DateTime]$before.last_write_utc))
        }
        catch {
            $matchesMtime = $false
        }
        # Content (length + SHA256) is the definitive immutability proof and
        # gates pass/fail. mtime is corroborating evidence only; an mtime-only
        # change without a content change must not fail the run.
        $entry.matches_before = ($matchesLength -and $matchesSha)
        $entry.mtime_matches = $matchesMtime
        if (-not $entry.matches_before) { $liveDatabaseMatched = $false }
    }
    $liveDatabase.Add([pscustomobject]$entry)
}
if ($liveDatabaseAttempted -and -not $liveDatabaseMatched) {
    $failures.Add('Independent live re-hash of source database files does not match the pre-soak state.')
}

$maxGap = 0.0
$previous = $null
$index = 0
foreach ($sample in $samples) {
    $elapsed = [double]$sample.elapsed_seconds
    Assert-Check ($sample.pid -eq [string]$run.pid) "PID changed at sample $index."
    Assert-Check ($sample.responding -eq 'True') "App was not responding at sample $index."
    Assert-Check ([long]$sample.main_window_handle -ne 0) "Main window handle was zero at sample $index."
    Assert-Check ($sample.tcp_count -eq '0') "TCP connection count was nonzero at sample $index."
    Assert-Check ($sample.tcp_error -eq '') "TCP sampling failed at sample ${index}: $($sample.tcp_error)"
    Assert-Check ($sample.read_only_copy_count -eq '0') "Read-only copy remained at sample $index."
    Assert-Check ([long]$sample.working_set_bytes -gt 0) "Invalid working set at sample $index."
    Assert-Check ([long]$sample.private_bytes -gt 0) "Invalid private bytes at sample $index."
    Assert-Check ([int]$sample.handles -gt 0) "Invalid handle count at sample $index."
    Assert-Check ([int]$sample.threads -gt 0) "Invalid thread count at sample $index."
    if ($null -ne $previous) {
        $gap = $elapsed - [double]$previous.elapsed_seconds
        Assert-Check ($gap -gt 0) "Elapsed time was not strictly increasing at sample $index."
        Assert-Check ($gap -le 75) "Sampling gap exceeded 75 seconds at sample ${index}: $gap."
        Assert-Check ([double]$sample.cpu_total_seconds -ge [double]$previous.cpu_total_seconds) "CPU total decreased at sample $index."
        if ($gap -gt $maxGap) { $maxGap = $gap }
    }
    $previous = $sample
    $index += 1
}
Assert-Check ([double]$samples[0].elapsed_seconds -le 15) 'First sample was not captured near startup.'
Assert-Check ([double]$samples[-1].elapsed_seconds -ge 28740) 'Last sample does not cover the final scheduled minute.'

$first = $samples[0]
$last = $samples[-1]
$averageCpu = if ([double]$last.elapsed_seconds -gt [double]$first.elapsed_seconds) {
    [math]::Round(([double]$last.cpu_total_seconds - [double]$first.cpu_total_seconds) /
        ([double]$last.elapsed_seconds - [double]$first.elapsed_seconds) * 100, 6)
}
else {
    $null
}
$firstHour = @($samples | Select-Object -First ([math]::Min(60, $samples.Count)))
$lastHour = @($samples | Select-Object -Last ([math]::Min(60, $samples.Count)))
$analysis = [ordered]@{
    schema = 1
    verified_at = [DateTimeOffset]::Now.ToString('o')
    work = $Work
    passed = ($failures.Count -eq 0)
    failures = @($failures)
    app_sha256 = $run.app_sha256
    zip_sha256 = $run.zip_sha256
    pid = $run.pid
    sample_count = $samples.Count
    monitor_elapsed_seconds = [double]$summary.elapsed_seconds
    first_sample_elapsed_seconds = [double]$first.elapsed_seconds
    last_sample_elapsed_seconds = [double]$last.elapsed_seconds
    maximum_sample_gap_seconds = [math]::Round($maxGap, 3)
    database_unchanged_independently_compared = $databaseComparisonPassed
    live_rehash_attempted = $liveDatabaseAttempted
    live_rehash_matches_before = $liveDatabaseMatched
    live_database = @($liveDatabase)
    first = $first
    last = $last
    delta = [ordered]@{
        working_set_bytes = [long]$last.working_set_bytes - [long]$first.working_set_bytes
        private_bytes = [long]$last.private_bytes - [long]$first.private_bytes
        handles = [int]$last.handles - [int]$first.handles
        threads = [int]$last.threads - [int]$first.threads
        cpu_total_seconds = [math]::Round([double]$last.cpu_total_seconds - [double]$first.cpu_total_seconds, 6)
    }
    first_hour_mean = [ordered]@{
        working_set_bytes = Get-Mean ($firstHour | ForEach-Object { [double]$_.working_set_bytes })
        private_bytes = Get-Mean ($firstHour | ForEach-Object { [double]$_.private_bytes })
        handles = Get-Mean ($firstHour | ForEach-Object { [double]$_.handles })
        threads = Get-Mean ($firstHour | ForEach-Object { [double]$_.threads })
    }
    last_hour_mean = [ordered]@{
        working_set_bytes = Get-Mean ($lastHour | ForEach-Object { [double]$_.working_set_bytes })
        private_bytes = Get-Mean ($lastHour | ForEach-Object { [double]$_.private_bytes })
        handles = Get-Mean ($lastHour | ForEach-Object { [double]$_.handles })
        threads = Get-Mean ($lastHour | ForEach-Object { [double]$_.threads })
    }
    linear_trend_per_hour = [ordered]@{
        working_set_bytes = Get-SlopePerHour $samples 'working_set_bytes'
        private_bytes = Get-SlopePerHour $samples 'private_bytes'
        handles = Get-SlopePerHour $samples 'handles'
        threads = Get-SlopePerHour $samples 'threads'
    }
    average_idle_cpu_single_core_percent = $averageCpu
}
$json = $analysis | ConvertTo-Json -Depth 8
[IO.File]::WriteAllText((Join-Path $Work 'analysis.json'), $json, [Text.UTF8Encoding]::new($false))
$json
if ($failures.Count -gt 0) {
    throw "Soak verification failed: $($failures -join '; ')"
}
