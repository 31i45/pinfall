function Get-PeSubsystem {
    param([Parameter(Mandatory = $true)][string]$Path)

    $bytes = [IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Invalid DOS header: $Path"
    }
    $peOffset = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($peOffset -lt 0x40 -or $peOffset + 24 -gt $bytes.Length -or
        [BitConverter]::ToUInt32($bytes, $peOffset) -ne 0x00004550) {
        throw "Invalid PE header: $Path"
    }
    $optionalOffset = $peOffset + 24
    if ($optionalOffset + 0x46 -gt $bytes.Length) {
        throw "Truncated PE optional header: $Path"
    }
    $magic = [BitConverter]::ToUInt16($bytes, $optionalOffset)
    if ($magic -ne 0x10B -and $magic -ne 0x20B) {
        throw "Unsupported PE optional-header magic 0x$($magic.ToString('X')): $Path"
    }
    return [BitConverter]::ToUInt16($bytes, $optionalOffset + 0x44)
}

function Get-PeImportNames {
    param([Parameter(Mandatory = $true)][string]$Path)

    $bytes = [IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Invalid DOS header: $Path"
    }
    $peOffset = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($peOffset -lt 0x40 -or $peOffset + 24 -gt $bytes.Length -or
        [BitConverter]::ToUInt32($bytes, $peOffset) -ne 0x00004550) {
        throw "Invalid PE header: $Path"
    }

    $sectionCount = [BitConverter]::ToUInt16($bytes, $peOffset + 6)
    $optionalSize = [BitConverter]::ToUInt16($bytes, $peOffset + 20)
    $optionalOffset = $peOffset + 24
    if ($optionalOffset + $optionalSize -gt $bytes.Length) {
        throw "Truncated PE optional header: $Path"
    }
    $magic = [BitConverter]::ToUInt16($bytes, $optionalOffset)
    $directoryOffset = switch ($magic) {
        0x10B { $optionalOffset + 96 }
        0x20B { $optionalOffset + 112 }
        default { throw "Unsupported PE optional-header magic 0x$($magic.ToString('X')): $Path" }
    }
    if ($directoryOffset + 16 -gt $optionalOffset + $optionalSize) {
        throw "PE import directory is missing: $Path"
    }

    $sectionOffset = $optionalOffset + $optionalSize
    if ($sectionOffset + 40 * $sectionCount -gt $bytes.Length) {
        throw "Truncated PE section table: $Path"
    }
    $sections = @()
    for ($index = 0; $index -lt $sectionCount; $index++) {
        $offset = $sectionOffset + 40 * $index
        $sections += [pscustomobject]@{
            VirtualAddress = [BitConverter]::ToUInt32($bytes, $offset + 12)
            VirtualSize = [BitConverter]::ToUInt32($bytes, $offset + 8)
            RawSize = [BitConverter]::ToUInt32($bytes, $offset + 16)
            RawOffset = [BitConverter]::ToUInt32($bytes, $offset + 20)
        }
    }
    function Convert-Rva([uint32]$Rva) {
        foreach ($section in $sections) {
            if ($Rva -lt $section.VirtualAddress) { continue }
            $span = [math]::Max([uint64]$section.VirtualSize, [uint64]$section.RawSize)
            $relative = [uint64]$Rva - [uint64]$section.VirtualAddress
            if ($relative -lt $span) {
                $offset = [uint64]$section.RawOffset + $relative
                if ($offset -ge $bytes.Length) { throw "RVA points outside the file: $Rva" }
                return [int]$offset
            }
        }
        throw "RVA does not belong to a section: $Rva"
    }

    $importRva = [BitConverter]::ToUInt32($bytes, $directoryOffset + 8)
    $importSize = [BitConverter]::ToUInt32($bytes, $directoryOffset + 12)
    if ($importRva -eq 0) { return @() }
    if ($importSize -lt 20) { throw "Invalid PE import directory size: $Path" }
    $descriptorOffset = Convert-Rva $importRva
    $descriptorCount = [math]::Floor($importSize / 20)
    $imports = @()
    for ($index = 0; $index -lt $descriptorCount; $index++) {
        $offset = $descriptorOffset + 20 * $index
        if ($offset + 20 -gt $bytes.Length) { throw "Truncated PE import descriptor: $Path" }
        $fields = @()
        for ($field = 0; $field -lt 5; $field++) {
            $fields += [BitConverter]::ToUInt32($bytes, $offset + 4 * $field)
        }
        if (@($fields | Where-Object { $_ -ne 0 }).Count -eq 0) { break }
        $nameRva = $fields[3]
        if ($nameRva -eq 0) { throw "PE import descriptor has no name: $Path" }
        $nameOffset = Convert-Rva $nameRva
        $end = $nameOffset
        while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) { $end++ }
        if ($end -eq $bytes.Length -or $end -eq $nameOffset) {
            throw "Invalid PE import DLL name: $Path"
        }
        $imports += [Text.Encoding]::ASCII.GetString($bytes, $nameOffset, $end - $nameOffset)
    }
    return @($imports)
}

function Assert-StaticMsvcCrt {
    param([Parameter(Mandatory = $true)][string]$Path)

    $imports = @(Get-PeImportNames -Path $Path)
    if (@($imports | Where-Object { $_ -ieq 'KERNEL32.dll' }).Count -eq 0) {
        throw "PE import parse did not find KERNEL32.dll: $Path"
    }
    $dynamic = @($imports | Where-Object {
        $lower = $_.ToLowerInvariant()
        $lower -match '^(vcruntime|msvcp|msvcr|ucrtbase).*\.dll$' -or
            ($lower.StartsWith('api-ms-win-crt-') -and $lower.EndsWith('.dll'))
    })
    if ($dynamic.Count -gt 0) {
        throw "Dynamic MSVC/UCRT imports found in $Path`: $($dynamic -join ', ')"
    }
    return $imports
}
