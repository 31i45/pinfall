#Requires -Version 7.0
# 依赖 PowerShell 7：`utf8NoBOM` 编码与 [IO.Path]::GetRelativePath
# 在 Windows PowerShell 5.1 上不可用。
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Zip,
    [Parameter(Mandatory = $true)][string]$Work,
    [string]$SourceRoot = (Split-Path -Parent $PSScriptRoot),
    # 离线 demo 的 canonical 摘要会随算法版本变化：M6.5 把 kw 段升到 0.3.0 后必须重算。
    # 2026-12-15 用同一份离线夹具在 Linux 上连续两次 build 得到同一值
    # （window=2026-12-10、docs=6、cells=3、keywords=5），尚未在 Windows 打包产物上复验；
    # 第一次真正的 Windows 打包验证若报 digest 不一致，以打包产物输出为准并回填这里。
    [string]$ExpectedBuildDigest = '2783f6721fb7f1f6c50e4da201a584586b814090e7fcff2f3956edb09550bb2e'
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
. (Join-Path $PSScriptRoot 'pe-imports.ps1')
$Zip = (Resolve-Path -LiteralPath $Zip).Path
$SourceRoot = (Resolve-Path -LiteralPath $SourceRoot).Path
if (Test-Path -LiteralPath $Work) { throw "Refusing to mix package verification runs: $Work" }
New-Item -ItemType Directory -Path $Work -Force | Out-Null
$Work = (Resolve-Path -LiteralPath $Work).Path
Expand-Archive -LiteralPath $Zip -DestinationPath $Work
$package = Join-Path $Work 'pinfall-windows-x86_64'
if (-not (Test-Path -LiteralPath $package -PathType Container)) { throw 'Package root is missing.' }

# 只有一个 GUI 子系统的 pinfall-app.exe；CLI 由 --internal-cli 分派。
# GUI 子系统进程用 `&` 调用时 PowerShell 不会可靠等待或捕获输出，必须用 Start-Process 重定向。
function Invoke-Cli {
    param(
        [Parameter(Mandatory = $true)][string]$Binary,
        [Parameter(Mandatory = $true)][string[]]$Arguments
    )
    $stdoutPath = Join-Path $Work 'cli-stdout.txt'
    $stderrPath = Join-Path $Work 'cli-stderr.txt'
    Remove-Item -LiteralPath $stdoutPath, $stderrPath -Force -ErrorAction SilentlyContinue
    $quoted = ($Arguments | ForEach-Object {
            if ($_ -match '\s') { '"{0}"' -f $_ } else { $_ }
        }) -join ' '
    $process = Start-Process -FilePath $Binary -ArgumentList $quoted -Wait -PassThru `
        -RedirectStandardOutput $stdoutPath -RedirectStandardError $stderrPath
    [pscustomobject]@{
        ExitCode = $process.ExitCode
        Output   = @(Get-Content -LiteralPath $stdoutPath -ErrorAction SilentlyContinue)
        Error    = @(Get-Content -LiteralPath $stderrPath -ErrorAction SilentlyContinue)
    }
}

$expectedHash = (Get-Content -LiteralPath "$Zip.sha256" -Raw).Split(' ')[0]
$actualHash = (Get-FileHash -LiteralPath $Zip -Algorithm SHA256).Hash.ToLowerInvariant()
if ($expectedHash -ne $actualHash) { throw "ZIP hash mismatch: $expectedHash != $actualHash" }

$documentHashes = @{}
foreach ($pair in @(
    @('docs/privacy.txt', 'PRIVACY.txt'),
    @('docs/portable-quick-start.txt', 'QUICK_START.txt'),
    @('LICENSE-MIT', 'LICENSE-MIT'),
    @('LICENSE-APACHE', 'LICENSE-APACHE'),
    @('NOTICE', 'NOTICE')
)) {
    $source = Join-Path $SourceRoot $pair[0]
    $shipped = Join-Path $package $pair[1]
    $sourceHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
    $shippedHash = (Get-FileHash -LiteralPath $shipped -Algorithm SHA256).Hash
    if ($sourceHash -ne $shippedHash) { throw "Shipped document differs: $($pair[1])" }
    $documentHashes[$pair[1]] = $shippedHash.ToLowerInvariant()
}
foreach ($binary in @('pinfall-app.exe')) {
    $path = Join-Path $package $binary
    if (-not (Test-Path -LiteralPath $path -PathType Leaf) -or (Get-Item -LiteralPath $path).Length -eq 0) {
        throw "Missing or empty binary: $binary"
    }
    if ((Get-PeSubsystem -Path $path) -ne 2) {
        throw "PE subsystem mismatch: $binary expected 2 (GUI), got $((Get-PeSubsystem -Path $path))"
    }
}

$indexPath = Join-Path $package 'THIRD_PARTY_INDEX.csv'
if (-not (Test-Path -LiteralPath $indexPath -PathType Leaf)) { throw 'Third-party index is missing.' }
$index = @(Import-Csv -LiteralPath $indexPath)
$licenseReferences = 0
$seenReferences = @{}
foreach ($row in $index) {
    if ([string]::IsNullOrWhiteSpace($row.Name) -or [string]::IsNullOrWhiteSpace($row.LicenseFiles)) {
        throw "Incomplete third-party index row: $($row | ConvertTo-Json -Compress)"
    }
    foreach ($relative in @($row.LicenseFiles -split ';')) {
        $normalized = $relative.Replace('\', '/')
        if ([string]::IsNullOrWhiteSpace($normalized) -or [IO.Path]::IsPathRooted($normalized) -or
            @($normalized.Split('/')) -contains '..') {
            throw "Unsafe license path: $relative"
        }
        if ($seenReferences.ContainsKey($normalized)) { throw "Duplicate license reference: $normalized" }
        $seenReferences[$normalized] = $true
        $path = Join-Path $package $normalized
        if (-not (Test-Path -LiteralPath $path -PathType Leaf) -or (Get-Item -LiteralPath $path).Length -eq 0) {
            throw "Missing or empty license: $normalized"
        }
        $licenseReferences++
    }
}
$thirdPartyRoot = Join-Path $package 'third-party'
$actualLicenses = @(Get-ChildItem -LiteralPath $thirdPartyRoot -Recurse -File |
    Where-Object Name -ne 'PACKAGE_METADATA.txt')
if ($actualLicenses.Count -ne $licenseReferences) {
    throw "License file count differs from unique index references: $licenseReferences != $($actualLicenses.Count)"
}
foreach ($file in $actualLicenses) {
    $relative = [IO.Path]::GetRelativePath($package, $file.FullName).Replace('\', '/')
    if (-not $seenReferences.ContainsKey($relative)) { throw "Unindexed third-party file: $relative" }
}
$requiredNotices = @(
    'third-party/regex-syntax-0.8.12/src/unicode_tables/LICENSE-UNICODE',
    'third-party/rust-stemmers-1.2.0/algorithms/LICENSE',
    'third-party/tracing-core-0.1.36/src/spin/LICENSE'
)
foreach ($relative in $requiredNotices) {
    $matches = @($index | Where-Object { @($_.LicenseFiles -split ';') -contains $relative })
    if ($matches.Count -ne 1 -or -not $seenReferences.ContainsKey($relative)) {
        throw "Required nested notice is not uniquely indexed: $relative"
    }
}

$peResults = @{}
foreach ($binary in @('pinfall-app.exe')) {
    $peResults[$binary] = @(Assert-StaticMsvcCrt -Path (Join-Path $package $binary))
}

$smoke = Join-Path $Work 'isolated-smoke'
$smokeAppData = Join-Path $smoke 'appdata'
$smokeTemp = Join-Path $smoke 'temp'
New-Item -ItemType Directory -Path $smokeAppData,$smokeTemp -Force | Out-Null
$previousAppData = $env:APPDATA
$previousTemp = $env:TEMP
$previousTmp = $env:TMP
Push-Location $smoke
try {
    $env:APPDATA = $smokeAppData
    $env:TEMP = $smokeTemp
    $env:TMP = $smokeTemp
    $cli = Join-Path $package 'pinfall-app.exe'
    $build = Invoke-Cli -Binary $cli -Arguments @(
        '--internal-cli',
        '--db', 'data/pinfall.sqlite',
        '--log-dir', 'data/logs',
        'build', '--window', 'day'
    )
    $buildOutput = $build.Output
    if ($build.ExitCode -ne 0) {
        throw "Portable offline build failed: $($build.Error -join "`n")"
    }
    $buildDigest = [regex]::Match(($buildOutput -join "`n"), 'digest=([0-9a-f]{64})').Groups[1].Value
    if ($buildDigest -ne $ExpectedBuildDigest) {
        throw "Unexpected offline build digest: $buildDigest != $ExpectedBuildDigest"
    }

    New-Item -ItemType Directory -Path data/out -Force | Out-Null
    foreach ($format in @('heatfield', 'json', 'csv', 'png')) {
        $export = Invoke-Cli -Binary $cli -Arguments @(
            '--internal-cli',
            '--db', 'data/pinfall.sqlite',
            '--log-dir', 'data/logs',
            'export', '--format', $format,
            '--out', 'data/out'
        )
        if ($export.ExitCode -ne 0) {
            throw "Portable export failed: $format $($export.Error -join "`n")"
        }
    }
    $heatfieldPath = Join-Path $smoke 'data/out/pinfall-day-20261210-heatfield.json'
    $field = Get-Content -LiteralPath $heatfieldPath -Raw | ConvertFrom-Json
    if ($field.schema -ne 3 -or $field.algo_version -ne 'heat-0.4.0+geo-0.3.0+kw-0.3.0+src-0.1.0') {
        throw "Unexpected exported HeatField version: $($field.algo_version)"
    }
    if ($null -eq $field.provenance -or $null -eq $field.cells[0].raw_score -or
        $null -eq $field.cells[0].baseline.state_basis) {
        throw 'Exported HeatField is missing v3 provenance, raw_score or baseline evidence.'
    }
    $exportFiles = @(Get-ChildItem -LiteralPath (Join-Path $smoke 'data/out') -File)
    if ($exportFiles.Count -ne 4) { throw "Expected four exports, found $($exportFiles.Count)" }
    if (@($exportFiles | Where-Object Length -eq 0).Count -ne 0) { throw 'Empty export produced.' }
    $bundle = Get-Content -LiteralPath (Join-Path $smoke 'data/out/pinfall-day-20261210-bundle.json') -Raw |
        ConvertFrom-Json
    if ($bundle.digest -ne $buildDigest) { throw 'Bundle digest differs from the build digest.' }
    $csvRows = @(Import-Csv -LiteralPath (Join-Path $smoke 'data/out/pinfall-day-20261210-places-keywords.csv'))
    if ($csvRows.Count -ne 6 -or @($csvRows[0].PSObject.Properties).Count -ne 21) {
        throw 'CSV export does not have six rows and 21 columns.'
    }
    $pngBytes = [IO.File]::ReadAllBytes((Join-Path $smoke 'data/out/pinfall-day-20261210-map.png'))
    $pngSignature = '89-50-4E-47-0D-0A-1A-0A'
    if ($pngBytes.Length -lt 24 -or [BitConverter]::ToString($pngBytes[0..7]) -ne $pngSignature) {
        throw 'PNG export signature is invalid.'
    }
    $pngWidth = [uint32]$pngBytes[16] * 16777216 + [uint32]$pngBytes[17] * 65536 +
        [uint32]$pngBytes[18] * 256 + [uint32]$pngBytes[19]
    $pngHeight = [uint32]$pngBytes[20] * 16777216 + [uint32]$pngBytes[21] * 65536 +
        [uint32]$pngBytes[22] * 256 + [uint32]$pngBytes[23]
    if ($pngWidth -ne 720 -or $pngHeight -ne 360) {
        throw "Unexpected PNG dimensions: $pngWidth x $pngHeight"
    }
    $exportHashes = [ordered]@{}
    foreach ($file in $exportFiles | Sort-Object Name) {
        $exportHashes[$file.Name] = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }

    $snapshotDir = Join-Path $smoke 'data/snapshots/pinfall.sqlite'
    New-Item -ItemType Directory -Path (Join-Path $smoke 'data/logs'),$snapshotDir -Force | Out-Null
    $seedFiles = @(
        'data/logs/pinfall.log',
        'data/logs/pinfall.log.1',
        'data/logs/other.log',
        'data/snapshots/pinfall.sqlite/.mirror-intent',
        'data/snapshots/pinfall.sqlite/notes.txt',
        'data/snapshots/pinfall.sqlite/snapshot-custom-20261210T000000.100000000Z-20261210T000001.100000000Z.json',
        'data/snapshots/pinfall.sqlite/.snapshot-day-20261210T000000Z-20261211T000000Z.json.123.4.tmp',
        'data/snapshots/pinfall.sqlite/.snapshot-day orphan.1.tmp',
        'data/pinfall.sqlite-wal',
        'data/pinfall.sqlite-shm',
        'data/pinfall.sqlite-journal',
        'settings.json'
    )
    foreach ($relative in $seedFiles) {
        [IO.File]::WriteAllText((Join-Path $smoke $relative), 'package verification fixture', [Text.UTF8Encoding]::new($false))
    }
    $clearDenied = Invoke-Cli -Binary $cli -Arguments @(
        '--internal-cli',
        '--db', 'data/pinfall.sqlite',
        '--log-dir', 'data/logs',
        'clear'
    )
    if ($clearDenied.ExitCode -eq 0 -or -not (Test-Path -LiteralPath 'data/pinfall.sqlite')) {
        throw 'Clear without --yes did not preserve the database and fail explicitly.'
    }
    $clear = Invoke-Cli -Binary $cli -Arguments @(
        '--internal-cli',
        '--db', 'data/pinfall.sqlite',
        '--log-dir', 'data/logs',
        'clear', '--yes'
    )
    if ($clear.ExitCode -ne 0) {
        throw "Portable clear failed: $($clear.Error -join "`n")"
    }
    $deleted = @(
        'data/pinfall.sqlite',
        'data/pinfall.sqlite-wal',
        'data/pinfall.sqlite-shm',
        'data/pinfall.sqlite-journal',
        'data/logs/pinfall.log',
        'data/logs/pinfall.log.1',
        'data/snapshots/pinfall.sqlite/.mirror-intent',
        'data/snapshots/pinfall.sqlite/snapshot-custom-20261210T000000.100000000Z-20261210T000001.100000000Z.json',
        'data/snapshots/pinfall.sqlite/.snapshot-day-20261210T000000Z-20261211T000000Z.json.123.4.tmp'
    )
    foreach ($relative in $deleted) {
        if (Test-Path -LiteralPath (Join-Path $smoke $relative)) { throw "Clear retained $relative" }
    }
    if (@(Get-ChildItem -LiteralPath $snapshotDir -File -Filter 'snapshot-*').Count -ne 0) {
        throw 'Clear retained generated snapshot mirrors.'
    }
    foreach ($relative in @(
        'data/logs/other.log',
        'data/snapshots/pinfall.sqlite/notes.txt',
        'data/snapshots/pinfall.sqlite/.snapshot-day orphan.1.tmp',
        'settings.json'
    )) {
        if (-not (Test-Path -LiteralPath (Join-Path $smoke $relative) -PathType Leaf)) {
            throw "Clear deleted an unmanaged file: $relative"
        }
    }
    if (@(Get-ChildItem -LiteralPath (Join-Path $smoke 'data/out') -File).Count -ne 4) {
        throw 'Clear changed exports.'
    }
    $secondClear = Invoke-Cli -Binary $cli -Arguments @(
        '--internal-cli',
        '--db', 'data/pinfall.sqlite',
        '--log-dir', 'data/logs',
        'clear', '--yes'
    )
    $secondClearOutput = $secondClear.Output
    if ($secondClear.ExitCode -ne 0 -or ($secondClearOutput -join "`n") -notmatch 'removed=0') {
        throw "Second clear was not an idempotent no-op: $($secondClearOutput -join "`n")"
    }
    if (Test-Path -LiteralPath 'data/logs/pinfall.log') { throw 'Clear recreated its log.' }
}
finally {
    $env:APPDATA = $previousAppData
    $env:TEMP = $previousTemp
    $env:TMP = $previousTmp
    Pop-Location
}

$result = [ordered]@{
    zip_sha256 = $actualHash
    third_party_packages = $index.Count
    license_references = $licenseReferences
    actual_license_files = $actualLicenses.Count
    required_nested_notices = $requiredNotices
    pe_dependencies = $peResults
    document_hashes = $documentHashes
    offline_build = @($buildOutput)
    build_digest = $buildDigest
    offline_exports = 4
    csv_rows = $csvRows.Count
    png_dimensions = @($pngWidth, $pngHeight)
    export_sha256 = $exportHashes
    isolated_appdata = $smokeAppData
    isolated_temp = $smokeTemp
    offline_clear = 'passed; idempotent retry removed=0'
}
$result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $Work 'verification.json') -Encoding utf8NoBOM
$result | ConvertTo-Json -Depth 6
