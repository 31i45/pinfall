#Requires -Version 7.0
# 依赖 PowerShell 7：`utf8NoBOM` 编码、[IO.Path]::GetRelativePath 与
# ZipArchiveEntry.LastWriteTime 的 UTC 赋值在 Windows PowerShell 5.1 上不可用。
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot 'pe-imports.ps1')
$packageName = 'pinfall-windows-x86_64'
$outputRoot = Join-Path $root 'dist'
$packageDir = Join-Path $outputRoot $packageName
$zipPath = Join-Path $outputRoot "$packageName.zip"
$hashPath = "$zipPath.sha256"

Push-Location $root
try {
    & cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc |
        Set-Variable -Name metadataJson
    if ($LASTEXITCODE -ne 0) {
        throw 'cargo metadata 失败'
    }
    $metadata = $metadataJson | ConvertFrom-Json

    $previousRustFlags = $env:RUSTFLAGS
    try {
        $staticCrtFlag = '-Ctarget-feature=+crt-static'
        $env:RUSTFLAGS = if ([string]::IsNullOrWhiteSpace($previousRustFlags)) {
            $staticCrtFlag
        }
        else {
            "$previousRustFlags $staticCrtFlag"
        }
        & cargo build --locked --release -p pinfall-app
        if ($LASTEXITCODE -ne 0) {
            throw 'release 构建失败'
        }
    }
    finally {
        $env:RUSTFLAGS = $previousRustFlags
    }

    # 单 exe 发布：GUI 与 CLI 是同一个二进制，许可树只需按 app 解析（app 已依赖 cli）。
    $tree = & cargo tree --locked -p pinfall-app `
        --target x86_64-pc-windows-msvc --edges normal,build --prefix none --format '{p}'
    if ($LASTEXITCODE -ne 0) {
        throw 'cargo tree 失败'
    }
    $shipped = @{}
    foreach ($line in $tree) {
        if ($line -match '^(\S+) v(\S+)$') {
            $shipped["$($Matches[1])@$($Matches[2])"] = $true
        }
    }

    if (Test-Path -LiteralPath $packageDir) {
        Remove-Item -LiteralPath $packageDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $packageDir -Force | Out-Null

    # 发布包只带一个可执行文件：GUI 与 CLI 由同一 exe 的参数分派提供。
    foreach ($binary in @('pinfall-app.exe')) {
        $source = Join-Path $metadata.target_directory "release/$binary"
        if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
            throw "发布二进制不存在：$source"
        }
        $destination = Join-Path $packageDir $binary
        Copy-Item -LiteralPath $source -Destination $destination
        $sourceHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
        $copiedHash = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash
        if ($sourceHash -ne $copiedHash) {
            throw "二进制复制校验失败：$binary"
        }
        Assert-StaticMsvcCrt -Path $destination | Out-Null
        # 单 exe 必须是 GUI 子系统：CLI 模式靠参数分派与 AttachConsole，不再带控制台 exe。
        $subsystem = Get-PeSubsystem -Path $destination
        if ($subsystem -ne 2) {
            throw "PE 子系统不符合预期：$binary 期望 2，实际 $subsystem"
        }
    }

    foreach ($notice in @('LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE')) {
        Copy-Item -LiteralPath (Join-Path $root $notice) -Destination $packageDir
    }

    foreach ($document in @(
        @{ Source = 'docs/privacy.txt'; Destination = 'PRIVACY.txt' },
        @{ Source = 'docs/portable-quick-start.txt'; Destination = 'QUICK_START.txt' }
    )) {
        $source = Join-Path $root $document.Source
        $destination = Join-Path $packageDir $document.Destination
        Copy-Item -LiteralPath $source -Destination $destination
        $sourceHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
        $copiedHash = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash
        if ($sourceHash -ne $copiedHash) {
            throw "随包说明复制校验失败：$($document.Destination)"
        }
    }

    $supplemental = Get-Content -LiteralPath (Join-Path $root 'licenses/supplemental.json') -Raw |
        ConvertFrom-Json
    $thirdPartyRoot = Join-Path $packageDir 'third-party'
    New-Item -ItemType Directory -Path $thirdPartyRoot | Out-Null
    $index = [System.Collections.Generic.List[object]]::new()
    $licenseFileCount = 0

    $external = @(
        $metadata.packages |
            Where-Object {
                $null -ne $_.source -and $shipped.ContainsKey("$($_.name)@$($_.version)")
            } |
            Sort-Object name, version
    )

    foreach ($package in $external) {
        $safeName = "$($package.name)-$($package.version)" -replace '[<>:"/\\|?*]', '_'
        $destination = Join-Path $thirdPartyRoot $safeName
        New-Item -ItemType Directory -Path $destination | Out-Null
        $manifestDir = Split-Path -Parent $package.manifest_path
        $files = @(
            Get-ChildItem -LiteralPath $manifestDir -File -ErrorAction SilentlyContinue |
                Where-Object { $_.Name -match '^(LICENSE|LICENCE|NOTICE|COPYRIGHT|COPYING)' }
        )

        if (-not [string]::IsNullOrWhiteSpace($package.license_file)) {
            $declaredFile = Join-Path $manifestDir $package.license_file
            if (Test-Path -LiteralPath $declaredFile -PathType Leaf) {
                $files += Get-Item -LiteralPath $declaredFile
            }
        }

        if ($package.name -eq 'epaint_default_fonts') {
            $files += @(
                Get-ChildItem -LiteralPath (Join-Path $manifestDir 'fonts') -Filter '*.txt' `
                    -File -ErrorAction SilentlyContinue
            )
        }

        $files = @($files | Sort-Object FullName -Unique)
        $relativeFiles = [System.Collections.Generic.List[string]]::new()
        foreach ($file in $files) {
            Copy-Item -LiteralPath $file.FullName -Destination $destination
            $relativeFiles.Add("third-party/$safeName/$($file.Name)")
        }

        $supplementalProperty = $supplemental.PSObject.Properties[$package.name]
        $supplementalSource = ''
        $upstreamSources = @()
        if ($null -ne $supplementalProperty) {
            $entry = $supplementalProperty.Value
            $supplementalFileProperty = $entry.PSObject.Properties['file']
            if ($null -ne $supplementalFileProperty -and
                -not [string]::IsNullOrWhiteSpace([string]$supplementalFileProperty.Value)) {
                $supplementalFile = Join-Path $root $supplementalFileProperty.Value
                if (-not (Test-Path -LiteralPath $supplementalFile -PathType Leaf)) {
                    throw "补充许可证不存在：$supplementalFile"
                }
                $targetName = "upstream-$([IO.Path]::GetFileName($supplementalFile))"
                Copy-Item -LiteralPath $supplementalFile -Destination (Join-Path $destination $targetName)
                $relativeFiles.Add("third-party/$safeName/$targetName")
                $supplementalSource = $entry.source
            }

            $upstreamFilesProperty = $entry.PSObject.Properties['upstream_files']
            if ($null -ne $upstreamFilesProperty) {
                foreach ($upstreamFile in @($upstreamFilesProperty.Value)) {
                    $upstreamPath = ([string]$upstreamFile.path).Replace('\', '/')
                    if ([string]::IsNullOrWhiteSpace($upstreamPath) -or
                        [IO.Path]::IsPathRooted($upstreamPath) -or
                        @($upstreamPath.Split('/')) -contains '..') {
                        throw "上游许可证必须使用安全的包内相对路径：$($package.name) $upstreamPath"
                    }
                    $upstreamSourceFile = Join-Path $manifestDir $upstreamPath
                    if (-not (Test-Path -LiteralPath $upstreamSourceFile -PathType Leaf)) {
                        throw "上游嵌套许可证不存在：$upstreamSourceFile"
                    }
                    $upstreamSource = [string]$upstreamFile.source
                    if ([string]::IsNullOrWhiteSpace($upstreamSource)) {
                        throw "上游嵌套许可证缺少来源 URL：$($package.name) $upstreamPath"
                    }

                    $upstreamDestination = Join-Path $destination $upstreamPath
                    New-Item -ItemType Directory -Path (Split-Path -Parent $upstreamDestination) -Force |
                        Out-Null
                    Copy-Item -LiteralPath $upstreamSourceFile -Destination $upstreamDestination
                    $sourceHash = (Get-FileHash -LiteralPath $upstreamSourceFile -Algorithm SHA256).Hash
                    $copiedHash = (Get-FileHash -LiteralPath $upstreamDestination -Algorithm SHA256).Hash
                    if ($sourceHash -ne $copiedHash) {
                        throw "上游嵌套许可证复制校验失败：$($package.name) $upstreamPath"
                    }
                    $relativeFiles.Add("third-party/$safeName/$upstreamPath")
                    $upstreamSources += "$upstreamPath=$upstreamSource"
                }
            }
        }

        $hasLicense = @(
            $files | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYRIGHT|COPYING)' }
        ).Count -gt 0
        if (-not $hasLicense -and $null -eq $supplementalProperty) {
            throw "依赖缺少许可证文本或补充映射：$($package.name) $($package.version)"
        }

        $metadataLines = @(
            "Package: $($package.name)"
            "Version: $($package.version)"
            "Declared license: $($package.license)"
            "Authors: $($package.authors -join ', ')"
            "Repository: $($package.repository)"
            "Source: $($package.source)"
            "Supplemental license source: $supplementalSource"
        )
        foreach ($upstreamSource in $upstreamSources) {
            $metadataLines += "Upstream file source: $upstreamSource"
        }
        $metadataLines += ''
        $metadataText = $metadataLines -join [Environment]::NewLine
        [IO.File]::WriteAllText(
            (Join-Path $destination 'PACKAGE_METADATA.txt'),
            $metadataText,
            [Text.UTF8Encoding]::new($false)
        )

        $licenseFileCount += $relativeFiles.Count
        $index.Add([pscustomobject]@{
            Name = $package.name
            Version = $package.version
            License = $package.license
            Repository = $package.repository
            LicenseFiles = $relativeFiles -join ';'
        })
    }

    $requiredNestedNotices = @(
        'third-party/regex-syntax-0.8.12/src/unicode_tables/LICENSE-UNICODE',
        'third-party/rust-stemmers-1.2.0/algorithms/LICENSE',
        'third-party/tracing-core-0.1.36/src/spin/LICENSE'
    )
    foreach ($requiredNotice in $requiredNestedNotices) {
        if (-not (Test-Path -LiteralPath (Join-Path $packageDir $requiredNotice) -PathType Leaf)) {
            throw "必需的上游嵌套许可证未打包：$requiredNotice"
        }
        $indexMatches = @(
            $index | Where-Object { @($_.LicenseFiles -split ';') -contains $requiredNotice }
        )
        if ($indexMatches.Count -ne 1) {
            throw "必需的上游嵌套许可证未唯一记录在索引中：$requiredNotice"
        }
    }

    $index | Export-Csv -LiteralPath (Join-Path $packageDir 'THIRD_PARTY_INDEX.csv') `
        -NoTypeInformation -Encoding utf8NoBOM

    New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null
    foreach ($artifact in @($zipPath, $hashPath)) {
        if (Test-Path -LiteralPath $artifact) {
            Remove-Item -LiteralPath $artifact -Force
        }
    }
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $entries = [Collections.Generic.SortedDictionary[string, string]]::new([StringComparer]::Ordinal)
    foreach ($file in @(Get-ChildItem -LiteralPath $packageDir -Recurse -File)) {
        $entryName = [IO.Path]::GetRelativePath($outputRoot, $file.FullName).Replace('\', '/')
        $entries.Add($entryName, $file.FullName)
    }
    $archive = [IO.Compression.ZipFile]::Open($zipPath, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($item in $entries.GetEnumerator()) {
            $entry = $archive.CreateEntry($item.Key, [IO.Compression.CompressionLevel]::Optimal)
            $entry.LastWriteTime = [DateTimeOffset]::new(1980, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
            $inputStream = [IO.File]::OpenRead($item.Value)
            $outputStream = $entry.Open()
            try {
                $inputStream.CopyTo($outputStream)
            }
            finally {
                $outputStream.Dispose()
                $inputStream.Dispose()
            }
        }
    }
    finally {
        $archive.Dispose()
    }

    $hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText(
        $hashPath,
        "$hash *$packageName.zip`n",
        [Text.UTF8Encoding]::new($false)
    )
    $recordedHash = [IO.File]::ReadAllText($hashPath).Split(' ')[0]
    $verifiedHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($recordedHash -ne $verifiedHash) {
        throw 'ZIP SHA256 复验失败'
    }

    Write-Output "PACKAGE_DIR=$packageDir"
    Write-Output "PACKAGE_ZIP=$zipPath"
    Write-Output "SHA256=$verifiedHash"
    Write-Output "THIRD_PARTY_PACKAGES=$($external.Count)"
    Write-Output "LICENSE_FILES=$licenseFileCount"
}
finally {
    Pop-Location
}
