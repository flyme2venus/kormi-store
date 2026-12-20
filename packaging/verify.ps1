#requires -Version 5.1
<#
Read-only check of the kormi-store release artifacts and packaging assets.
Never writes, moves or deletes files.

Usage (from kormi-store\):
    powershell -ExecutionPolicy Bypass -File packaging\verify.ps1
    powershell -ExecutionPolicy Bypass -File packaging\verify.ps1 -Root C:\path\to\kormi-store
#>
[CmdletBinding()]
param(
    [string]$Root = ''
)

# $PSScriptRoot is not populated inside param() defaults on Windows PowerShell 5.1, so the
# default (kormi-store\, the parent of this script's folder) is resolved here instead. It must be
# resolved to an absolute path because the script may be invoked with a relative -File path.
if (-not $Root) {
    $scriptDir = $PSScriptRoot
    if (-not $scriptDir) { $scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path }
    $Root = Split-Path -Parent $scriptDir
}

$ErrorActionPreference = 'Stop'
$script:Failures = 0
$ExpectedVersion = '0.1.2'
$ExpectedInstallers = @(
    "kormi-store_${ExpectedVersion}_x64-setup.exe",
    "kormi-store_${ExpectedVersion}_x64_en-US.msi"
)

function Write-Ok([string]$Message)   { Write-Host "[ok]   $Message" }
function Write-Info([string]$Message) { Write-Host "[info] $Message" }
function Write-Warn([string]$Message) { Write-Host "[warn] $Message" }
function Write-Fail([string]$Message) { Write-Host "[FAIL] $Message"; $script:Failures++ }

function Get-Sha256([string]$Path) {
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Read-U16([byte[]]$Bytes, [int]$Offset) {
    [int]$Bytes[$Offset] + ([int]$Bytes[$Offset + 1] * 256)
}

function Read-U32([byte[]]$Bytes, [int]$Offset) {
    [uint32]$Bytes[$Offset] + ([uint32]$Bytes[$Offset + 1] * 256) + ([uint32]$Bytes[$Offset + 2] * 65536) + ([uint32]$Bytes[$Offset + 3] * 16777216)
}

function Read-U32BE([byte[]]$Bytes, [int]$Offset) {
    ([uint32]$Bytes[$Offset] * 16777216) + ([uint32]$Bytes[$Offset + 1] * 65536) + ([uint32]$Bytes[$Offset + 2] * 256) + [uint32]$Bytes[$Offset + 3]
}

if (-not (Test-Path -LiteralPath $Root -PathType Container)) {
    Write-Host "[FAIL] root directory not found: $Root"
    exit 2
}
$Root = (Resolve-Path -LiteralPath $Root).Path
Write-Host "kormi-store packaging check"
Write-Host "root: $Root"
Write-Host ""

# ---------------------------------------------------------------- project files
Write-Host "Project files"
foreach ($name in @('Packager.toml', 'Cargo.toml', 'Cargo.lock', 'LICENSE', 'NOTICE')) {
    $path = Join-Path $Root $name
    if (Test-Path -LiteralPath $path -PathType Leaf) {
        $len = (Get-Item -LiteralPath $path).Length
        if ($len -gt 0) { Write-Ok "$name ($len bytes)" } else { Write-Fail "$name is empty" }
    } else {
        Write-Fail "$name is missing"
    }
}

$tomlPath = Join-Path $Root 'Packager.toml'
if (Test-Path -LiteralPath $tomlPath -PathType Leaf) {
    $tomlText = Get-Content -LiteralPath $tomlPath -Raw
    # Paths referenced from Packager.toml (icons, installer-icon, license-file, ...).
    $refs = [regex]::Matches($tomlText, '"((?:packaging/|LICENSE)[^"]*)"') | ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique
    foreach ($ref in $refs) {
        $p = Join-Path $Root ($ref -replace '/', '\')
        if (Test-Path -LiteralPath $p -PathType Leaf) {
            Write-Ok "Packager.toml reference: $ref"
        } else {
            Write-Fail "Packager.toml reference missing: $ref"
        }
    }
}
Write-Host ""

# ---------------------------------------------------------------- icons
Write-Host "Icons (packaging\icons)"
$iconDir = Join-Path $Root 'packaging\icons'
# 64x64 exists only as an entry inside icon.ico, not as a standalone PNG.
$pngSizes = [ordered]@{
    '16x16.png' = 16; '32x32.png' = 32; '48x48.png' = 48; '128x128.png' = 128
    '256x256.png' = 256; '512x512.png' = 512; 'icon.png' = 512
}
foreach ($entry in $pngSizes.GetEnumerator()) {
    $file = Join-Path $iconDir $entry.Key
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
        Write-Fail "missing icon: packaging\icons\$($entry.Key)"
        continue
    }
    $bytes = [System.IO.File]::ReadAllBytes($file)
    $isPng = $bytes.Length -ge 24 -and $bytes[0] -eq 0x89 -and $bytes[1] -eq 0x50 -and $bytes[2] -eq 0x4E -and $bytes[3] -eq 0x47
    if (-not $isPng) {
        Write-Fail "$($entry.Key) is not a valid PNG"
        continue
    }
    $w = Read-U32BE $bytes 16
    $h = Read-U32BE $bytes 20
    $expected = [int]$entry.Value
    if ($w -eq $expected -and $h -eq $expected) {
        Write-Ok ("{0}: {1}x{2}, {3} bytes" -f $entry.Key, $w, $h, $bytes.Length)
    } else {
        Write-Fail ("{0}: expected {1}x{1}, got {2}x{3}" -f $entry.Key, $expected, $w, $h)
    }
}

$icoPath = Join-Path $iconDir 'icon.ico'
if (-not (Test-Path -LiteralPath $icoPath -PathType Leaf)) {
    Write-Fail "missing icon: packaging\icons\icon.ico"
} else {
    $ico = [System.IO.File]::ReadAllBytes($icoPath)
    if ($ico.Length -lt 6 -or (Read-U16 $ico 0) -ne 0 -or (Read-U16 $ico 2) -ne 1) {
        Write-Fail "icon.ico does not have a valid ICO header"
    } else {
        $count = Read-U16 $ico 4
        $sizes = @()
        $valid = $true
        for ($i = 0; $i -lt $count; $i++) {
            $off = 6 + 16 * $i
            $w = [int]$ico[$off]; if ($w -eq 0) { $w = 256 }
            $h = [int]$ico[$off + 1]; if ($h -eq 0) { $h = 256 }
            $bytesInRes = Read-U32 $ico ($off + 8)
            $imageOff = Read-U32 $ico ($off + 12)
            $sizes += ("{0}x{1}" -f $w, $h)
            if ($bytesInRes -le 0 -or ($imageOff + $bytesInRes) -gt $ico.Length) {
                $valid = $false
                Write-Fail ("icon.ico entry {0} ({1}x{2}) is out of bounds" -f $i, $w, $h)
            }
        }
        $hasSmall = $sizes -contains '16x16'
        $hasLarge = $sizes -contains '256x256'
        if ($valid -and $count -ge 4 -and $hasSmall -and $hasLarge) {
            Write-Ok ("icon.ico: {0} entries [{1}], {2} bytes" -f $count, ($sizes -join ', '), $ico.Length)
        } elseif ($valid) {
            Write-Warn ("icon.ico: {0} entries [{1}] (expected at least 16x16..256x256)" -f $count, ($sizes -join ', '))
        }
    }
}
Write-Host ""

# ---------------------------------------------------------------- release exe
Write-Host "Release executable"
$exe = Join-Path $Root 'target\release\kormi-store.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    Write-Fail "target\release\kormi-store.exe not found (run: cargo build --release -p kormi-store)"
} else {
    $item = Get-Item -LiteralPath $exe
    $sha = Get-Sha256 $exe
    Write-Ok ("kormi-store.exe: {0:N0} bytes ({1:N2} MiB)" -f $item.Length, ($item.Length / 1MB))
    Write-Info ("SHA-256: {0}" -f $sha)
    Write-Info ("modified: {0}" -f $item.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss'))

    $vi = $item.VersionInfo
    $fileVersion = if ($vi.FileVersion) { $vi.FileVersion } else { '(none)' }
    $productName = if ($vi.ProductName) { $vi.ProductName } else { '(none)' }
    $fileDesc = if ($vi.FileDescription) { $vi.FileDescription } else { '(none)' }
    Write-Info ("version resource: FileVersion={0}; ProductName={1}; FileDescription={2}" -f $fileVersion, $productName, $fileDesc)
    if ($productName -eq 'Kormi Store' -and $fileDesc -eq 'Kormi Store') {
        Write-Ok "ProductName / FileDescription: Kormi Store"
    } else {
        Write-Fail "version resource names are '$productName' / '$fileDesc' (expected 'Kormi Store')"
    }
    if ($fileVersion -eq $ExpectedVersion) {
        Write-Ok "FileVersion: $ExpectedVersion"
    } else {
        Write-Fail "version resource FileVersion is '$fileVersion' (expected '$ExpectedVersion')"
    }

    # PE subsystem: 2 = Windows GUI, 3 = Windows console.
    $head = [System.IO.File]::ReadAllBytes($exe)
    if ($head.Length -gt 0x100) {
        $peOff = Read-U32 $head 0x3C
        if ($peOff + 0x60 -lt $head.Length -and $head[$peOff] -eq 0x50 -and $head[$peOff + 1] -eq 0x45) {
            $optOff = [int]$peOff + 24
            $magic = Read-U16 $head $optOff
            if ($magic -eq 0x10B -or $magic -eq 0x20B) {
                $subsystem = Read-U16 $head ($optOff + 68)
                if ($subsystem -eq 2) {
                    Write-Ok "PE subsystem: Windows GUI (2)"
                } elseif ($subsystem -eq 3) {
                    Write-Warn "PE subsystem: Windows console (3) - release builds should set #![cfg_attr(not(debug_assertions), windows_subsystem = `"windows`")] in crates\kormi-store\src\main.rs"
                } else {
                    Write-Warn "PE subsystem: $subsystem (expected 2 = Windows GUI)"
                }
            }
        }
    }
}
Write-Host ""

# ---------------------------------------------------------------- installers
Write-Host "Built installers (target\release)"
$releaseDir = Join-Path $Root 'target\release'
if (Test-Path -LiteralPath $releaseDir -PathType Container) {
    foreach ($name in $ExpectedInstallers) {
        $path = Join-Path $releaseDir $name
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            Write-Fail "expected installer not found: $name (run: cargo packager --release -p kormi-store --formats nsis / wix)"
        } else {
            $inst = Get-Item -LiteralPath $path
            Write-Ok ("{0}: {1:N0} bytes ({2:N2} MiB), SHA-256 {3}" -f $inst.Name, $inst.Length, ($inst.Length / 1MB), (Get-Sha256 $inst.FullName))
        }
    }
    # Installers from other versions left in target\release are stale (warn only).
    $stale = @(Get-ChildItem -LiteralPath $releaseDir -File | Where-Object {
        ($_.Name -like 'kormi-store_*-setup.exe' -or $_.Name -like 'kormi-store_*.msi') -and ($ExpectedInstallers -notcontains $_.Name)
    } | Sort-Object Name)
    foreach ($inst in $stale) {
        Write-Warn ("stale installer from another version: {0}" -f $inst.Name)
    }
} else {
    Write-Fail "target\release does not exist (run: cargo build --release -p kormi-store and build both installers)"
}
Write-Host ""

if ($script:Failures -gt 0) {
    Write-Host ("FAILED: {0} check(s) failed." -f $script:Failures)
    exit 1
}
Write-Host "All required checks passed."
exit 0
