[CmdletBinding()]
param(
    [switch]$Execute
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false

$RepoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..')).TrimEnd('\')
if ([string]::IsNullOrWhiteSpace($env:TEMP)) { throw 'TEMP is not set; refusing to run.' }
$TempRoot = [System.IO.Path]::GetFullPath($env:TEMP).TrimEnd('\')

# Directories that must never be deleted, even if a pattern above would match them.
$ProtectedPaths = @(
    (Join-Path $TempRoot 'pinfall-multiday'),
    (Join-Path $RepoRoot 'data\cache'),
    (Join-Path $RepoRoot 'fixtures'),
    (Join-Path $RepoRoot 'assets'),
    (Join-Path $RepoRoot 'docs')
)

function Get-DirectorySizeMiB {
    param([string]$Path)
    [int64]$bytes = 0
    $files = Get-ChildItem -LiteralPath $Path -Recurse -File -Force -ErrorAction SilentlyContinue
    foreach ($file in $files) { $bytes += $file.Length }
    return [math]::Round($bytes / 1MB, 2)
}

function Get-FreeGiB {
    param([string]$Root)
    $letter = $Root.Substring(0, 1).ToUpperInvariant()
    $drive = Get-PSDrive -Name $letter -PSProvider FileSystem -ErrorAction SilentlyContinue
    if ($null -eq $drive) { return $null }
    return [math]::Round($drive.Free / 1GB, 2)
}

function Test-SafeCandidate {
    param([string]$Path, [string]$AllowedParent, [string[]]$Patterns)
    if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
    $full = [System.IO.Path]::GetFullPath($Path).TrimEnd('\')
    if ($full -eq '' -or $full -eq [System.IO.Path]::GetPathRoot($full).TrimEnd('\')) { return $false }
    $parent = [System.IO.Path]::GetFullPath((Split-Path -Parent $full)).TrimEnd('\')
    if ($parent -ne $AllowedParent) { return $false }
    if (-not $full.StartsWith($AllowedParent + '\', [System.StringComparison]::OrdinalIgnoreCase)) { return $false }
    $name = Split-Path -Leaf $full
    $matched = $false
    foreach ($pattern in $Patterns) {
        if ($name -like $pattern) { $matched = $true; break }
    }
    if (-not $matched) { return $false }
    foreach ($protectedPath in $ProtectedPaths) {
        $protectedFull = [System.IO.Path]::GetFullPath($protectedPath).TrimEnd('\')
        if ($full.Equals($protectedFull, [System.StringComparison]::OrdinalIgnoreCase)) { return $false }
    }
    return $true
}

$Specs = @(
    @{ Parent = (Join-Path $RepoRoot 'target'); Patterns = @('gaps-*'); Type = 'target-gaps' },
    @{ Parent = (Join-Path $RepoRoot 'dist'); Patterns = @('package-verification-*'); Type = 'dist-verification' },
    @{ Parent = (Join-Path $RepoRoot 'dist'); Patterns = @('release-candidate-*'); Type = 'dist-release-candidate' },
    @{ Parent = (Join-Path $RepoRoot 'dist'); Patterns = @('release-gates-*'); Type = 'dist-release-gates' },
    @{ Parent = (Join-Path $RepoRoot 'dist'); Patterns = @('pinfall-windows-x86_64'); Type = 'dist-unpacked' }
)

$Candidates = New-Object System.Collections.ArrayList
foreach ($spec in $Specs) {
    $parent = $spec.Parent
    if (-not (Test-Path -LiteralPath $parent -PathType Container)) { continue }
    $items = Get-ChildItem -LiteralPath $parent -Directory -Force -Filter $spec.Patterns[0] -ErrorAction SilentlyContinue
    foreach ($item in $items) {
        [void]$Candidates.Add([pscustomobject]@{
            Path = $item.FullName
            Parent = $parent
            Patterns = $spec.Patterns
            Type = $spec.Type
            SizeMiB = (Get-DirectorySizeMiB -Path $item.FullName)
            IsReparsePoint = (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
        })
    }
}

if (Test-Path -LiteralPath $TempRoot -PathType Container) {
    $tempItems = Get-ChildItem -LiteralPath $TempRoot -Directory -Force -Filter 'pinfall-*' -ErrorAction SilentlyContinue
    foreach ($item in $tempItems) {
        if ($item.Name -eq 'pinfall-multiday') { continue }
        [void]$Candidates.Add([pscustomobject]@{
            Path = $item.FullName
            Parent = $TempRoot
            Patterns = @('pinfall-*')
            Type = 'temp-run-dir'
            SizeMiB = (Get-DirectorySizeMiB -Path $item.FullName)
            IsReparsePoint = (($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
        })
    }
}

$Mode = if ($Execute) { 'EXECUTE' } else { 'DRY-RUN' }
Write-Output "pinfall workspace cleanup ($Mode)"
Write-Output "Repo root: $RepoRoot"
Write-Output "Temp root: $TempRoot"

$drives = @(
    @{ Name = 'D'; Path = $RepoRoot },
    @{ Name = 'C'; Path = $TempRoot }
)
$beforeFree = @{}
foreach ($drive in $drives) {
    $free = Get-FreeGiB -Root $drive.Path
    $beforeFree[$drive.Name] = $free
    Write-Output ("Free space before on {0}: {1} GiB" -f $drive.Name, $free)
}
Write-Output ''

$totalMiB = 0
$deleted = New-Object System.Collections.ArrayList
$skipped = New-Object System.Collections.ArrayList
$failed = New-Object System.Collections.ArrayList

foreach ($candidate in ($Candidates | Sort-Object -Property Type, Path)) {
    $totalMiB += [double]$candidate.SizeMiB
    $label = "[{0}] {1} | {2} MiB | {3}" -f $candidate.Type, $candidate.Path, $candidate.SizeMiB, $Mode
    if (-not (Test-SafeCandidate -Path $candidate.Path -AllowedParent $candidate.Parent -Patterns $candidate.Patterns)) {
        Write-Output ("REFUSE {0} (failed safety validation)" -f $candidate.Path)
        [void]$skipped.Add($candidate.Path)
        continue
    }
    if ($candidate.IsReparsePoint) {
        Write-Output ("SKIP   {0} (reparse point)" -f $candidate.Path)
        [void]$skipped.Add($candidate.Path)
        continue
    }
    Write-Output $label
    if (-not $Execute) { continue }
    try {
        Remove-Item -LiteralPath $candidate.Path -Recurse -Force -ErrorAction Stop
        if (Test-Path -LiteralPath $candidate.Path) {
            throw 'path still exists after removal'
        }
        [void]$deleted.Add($candidate.Path)
    } catch {
        Write-Output ("FAILED {0}: {1}" -f $candidate.Path, $_.Exception.Message)
        [void]$failed.Add($candidate.Path)
    }
}

Write-Output ''
Write-Output ("Candidates: {0} | total size: {1} MiB ({2} GiB)" -f $Candidates.Count, [math]::Round($totalMiB, 2), [math]::Round($totalMiB / 1024, 2))
Write-Output ("Deleted: {0} | skipped: {1} | failed: {2}" -f $deleted.Count, $skipped.Count, $failed.Count)
foreach ($drive in $drives) {
    $free = Get-FreeGiB -Root $drive.Path
    $delta = if ($null -ne $free -and $null -ne $beforeFree[$drive.Name]) { [math]::Round($free - $beforeFree[$drive.Name], 2) } else { 'n/a' }
    Write-Output ("Free space after on {0}: {1} GiB (delta {2} GiB)" -f $drive.Name, $free, $delta)
}

if (-not $Execute) {
    Write-Output ''
    Write-Output 'Dry run only. Re-run with -Execute to delete the listed directories.'
}

if ($failed.Count -gt 0) {
    Write-Output ''
    Write-Output 'Cleanup failed for:'
    foreach ($item in $failed) { Write-Output "  $item" }
    exit 1
}
exit 0
