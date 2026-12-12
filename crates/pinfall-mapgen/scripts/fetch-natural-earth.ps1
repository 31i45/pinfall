#requires -Version 5.1
<#
.SYNOPSIS
    Fetch the pinned Natural Earth 1:50m admin_0_countries and lakes GeoJSON into data/cache/.

.DESCRIPTION
    The raw data (~3 MiB countries + ~0.9 MiB lakes) is intentionally not committed. This
    script downloads the pinned v5.1.2 GeoJSON for both layers, verifies size and SHA256,
    and writes them to data/cache/ne_50m_admin_0_countries.geojson and
    data/cache/ne_50m_lakes.geojson.

    Upstream raw.githubusercontent.com may be unreachable in some networks; mirrors
    are only transport shims. Identity is anchored by SHA256, not by the mirror.

    `pinfall-mapgen --build` needs both files: countries for the national grid, lakes for
    subtracting water bodies. A missing lakes file is a hard error, never a silent skip.

.PARAMETER Destination
    Target path of the countries file. Defaults to
    <repo>/data/cache/ne_50m_admin_0_countries.geojson. The lakes file is written next to it
    as ne_50m_lakes.geojson.

.PARAMETER Force
    Re-download even when the cached files already match the pinned digests.
#>
[CmdletBinding()]
param(
    [string]$Destination,
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$sourceName = 'Natural Earth 1:50m admin_0_countries'
$sourceVersion = 'v5.1.2'
$upstream = 'https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_50m_admin_0_countries.geojson'
$expectedSha = '3E458FC036AD0A66411F2C1E6CAC49C5D7BFB81CB1123BC513B22511A2B7FDEB'
$expectedBytes = 3083490

$lakesName = 'Natural Earth 1:50m lakes'
$lakesUpstream = 'https://raw.githubusercontent.com/nvkelso/natural-earth-vector/v5.1.2/geojson/ne_50m_lakes.geojson'
$lakesSha = 'D350B75978B26FE839B797C2C529B2FB8F47FB3983C03F4964E36D5DF9378A52'
$lakesBytes = 876018

if (-not $Destination) {
    $repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..')).Path
    $Destination = Join-Path $repoRoot 'data/cache/ne_50m_admin_0_countries.geojson'
}
$Destination = [System.IO.Path]::GetFullPath($Destination)
$lakesDestination = Join-Path (Split-Path -Parent $Destination) 'ne_50m_lakes.geojson'

function Test-PinnedFile {
    param([string]$Path, [long]$Bytes, [string]$Sha)
    if (-not (Test-Path -LiteralPath $Path)) { return $false }
    $item = Get-Item -LiteralPath $Path
    if ($item.Length -ne $Bytes) { return $false }
    $hash = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    return $hash -eq $Sha
}

function Get-PinnedFile {
    param([string]$Name, [string]$Url, [string]$Path, [long]$Bytes, [string]$Sha)

    if ((Test-PinnedFile -Path $Path -Bytes $Bytes -Sha $Sha) -and -not $Force) {
        Write-Host "cache OK: $Path"
        Write-Host "  $Name  $Bytes B  sha256 $Sha"
        return
    }

    $directory = Split-Path -Parent $Path
    if ($directory) {
        New-Item -ItemType Directory -Force -Path $directory | Out-Null
    }

    $candidates = @(
        $Url,
        "https://ghfast.top/$Url",
        "https://gh-proxy.com/$Url"
    )

    foreach ($candidate in $candidates) {
        $temp = "$Path.download"
        Write-Host "fetching $candidate"
        try {
            Invoke-WebRequest -Uri $candidate -OutFile $temp -UseBasicParsing
        }
        catch {
            Write-Warning "transport failed: $($_.Exception.Message)"
            Remove-Item -LiteralPath $temp -Force -ErrorAction SilentlyContinue
            continue
        }
        if (Test-PinnedFile -Path $temp -Bytes $Bytes -Sha $Sha) {
            Move-Item -LiteralPath $temp -Destination $Path -Force
            Write-Host "wrote $Path"
            Write-Host "  $Name  $Bytes B  sha256 $Sha"
            return
        }
        $actualHash = (Get-FileHash -LiteralPath $temp -Algorithm SHA256).Hash
        $actualBytes = (Get-Item -LiteralPath $temp).Length
        Write-Warning "digest mismatch from ${candidate}: $actualBytes B sha256 $actualHash"
        Remove-Item -LiteralPath $temp -Force -ErrorAction SilentlyContinue
    }

    throw "could not obtain $Name with sha256 $Sha"
}

Get-PinnedFile -Name "$sourceName $sourceVersion" -Url $upstream -Path $Destination `
    -Bytes $expectedBytes -Sha $expectedSha
Get-PinnedFile -Name "$lakesName $sourceVersion" -Url $lakesUpstream -Path $lakesDestination `
    -Bytes $lakesBytes -Sha $lakesSha

Write-Host 'data cache ready: countries + lakes'
