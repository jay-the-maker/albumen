# SPDX-License-Identifier: Apache-2.0
# Build the unsigned Albumen MSIX package with MakeAppx from the Windows SDK.
#
# Usage:
#   powershell -NoProfile -File scripts/package-msix.ps1 -BinDir <folder with albumen.exe, albumen-app.exe, albumen-mcp.exe, albumen-receive.exe> -OutDir <folder> [-Artifact albumen-windows-x86_64] [-Arch x64|arm64] [-PackageVersion 1.0.0.0] [-IdentityName <name>] [-Publisher <CN=...>] [-PublisherDisplayName <name>] [-UnsignedTestIdentity]
#
# The package is left unsigned. The Microsoft Store signs Store submissions
# itself. A GitHub download of an MSIX needs a signature before Windows
# installs it; see docs/windows-msix.md.
#
# Identity: -IdentityName, -Publisher, and -PublisherDisplayName, or the
# environment variables ALBUMEN_MSIX_IDENTITY_NAME, ALBUMEN_MSIX_PUBLISHER, and
# ALBUMEN_MSIX_PUBLISHER_DISPLAY_NAME. Without them the manifest carries
# placeholder values, which are fine for CI and local testing only.
# -UnsignedTestIdentity adds the OID that Windows requires before it installs
# an unsigned package with Add-AppxPackage -AllowUnsigned (Windows 11).
#
# Writes only inside -OutDir and its own staging folder under TEMP.

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$BinDir,
    [string]$OutDir = (Get-Location).Path,
    [string]$Artifact = 'albumen-windows-x86_64',
    [ValidateSet('x64', 'arm64')][string]$Arch = 'x64',
    [string]$PackageVersion = '1.0.0.0',
    [string]$IdentityName = $env:ALBUMEN_MSIX_IDENTITY_NAME,
    [string]$Publisher = $env:ALBUMEN_MSIX_PUBLISHER,
    [string]$PublisherDisplayName = $env:ALBUMEN_MSIX_PUBLISHER_DISPLAY_NAME,
    [switch]$UnsignedTestIdentity
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot

if ([string]::IsNullOrWhiteSpace($IdentityName)) { $IdentityName = 'AlbumenPhotoLibrary.Placeholder' }
if ([string]::IsNullOrWhiteSpace($Publisher)) { $Publisher = 'CN=Albumen Placeholder' }
if ([string]::IsNullOrWhiteSpace($PublisherDisplayName)) { $PublisherDisplayName = 'Albumen' }

if ($PackageVersion -notmatch '^[1-9][0-9]*\.[0-9]+\.[0-9]+\.0$') {
    throw "PackageVersion must be four numbers, start above 0, and end in .0 (the Store reserves the last part): $PackageVersion"
}
foreach ($part in $PackageVersion.Split('.')) {
    if ([int]$part -gt 65535) { throw "PackageVersion part above 65535: $PackageVersion" }
}

$UnsignedOid = 'OID.2.25.311729368913984317654407730594956997722=1'
if ($UnsignedTestIdentity -and $Publisher -notmatch [regex]::Escape($UnsignedOid)) {
    $Publisher = "$Publisher, $UnsignedOid"
}

function Find-MakeAppx {
    if ($env:MAKEAPPX -and (Test-Path $env:MAKEAPPX)) { return $env:MAKEAPPX }
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    if (Test-Path $kits) {
        $candidates = Get-ChildItem -Path $kits -Directory |
            Where-Object { $_.Name -match '^10\.' } |
            Sort-Object { [version]$_.Name } -Descending |
            ForEach-Object { $v = $_.FullName; foreach ($h in @('x64', 'arm64', 'x86')) { Join-Path $v "$h\makeappx.exe" } } |
            Where-Object { Test-Path $_ }
        if ($candidates) { return @($candidates)[0] }
    }
    $cmd = Get-Command makeappx.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    throw 'MakeAppx.exe was not found. Install the Windows SDK, or set MAKEAPPX to its path.'
}

function Find-Python {
    # The python3.exe alias from the Microsoft Store stub is on PATH on many
    # Windows installs and exits 9009 without running Python, so each
    # candidate has to answer --version before it is used.
    foreach ($name in @('python3', 'python', 'py')) {
        $cmd = Get-Command $name -ErrorAction SilentlyContinue
        if (-not $cmd) { continue }
        $ok = $false
        try {
            $null = & $cmd.Source --version 2>&1
            $ok = ($LASTEXITCODE -eq 0)
        } catch {
            $ok = $false
        }
        if ($ok) { return $cmd.Source }
    }
    throw 'Python 3 is required to generate the logo assets.'
}

$MakeAppx = Find-MakeAppx
$Python = Find-Python

$Bins = @('albumen.exe', 'albumen-app.exe', 'albumen-mcp.exe', 'albumen-receive.exe')
foreach ($bin in $Bins) {
    if (-not (Test-Path (Join-Path $BinDir $bin))) { throw "missing binary: $bin in $BinDir" }
}

$OutDir = [IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$Stage = Join-Path ([IO.Path]::GetTempPath()) ("albumen-msix-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

try {
    foreach ($bin in $Bins) { Copy-Item (Join-Path $BinDir $bin) (Join-Path $Stage $bin) }
    foreach ($doc in @('LICENSE', 'README.md')) {
        $src = Join-Path $Root $doc
        if (Test-Path $src) { Copy-Item $src (Join-Path $Stage $doc) }
    }

    & $Python (Join-Path $Root 'scripts\generate-windows-assets.py') (Join-Path $Stage 'Assets')
    if ($LASTEXITCODE -ne 0) { throw 'generating the logo assets failed' }

    $manifest = Get-Content -Raw -Encoding UTF8 (Join-Path $Root 'packaging\windows\AppxManifest.xml')
    $escape = { param($v) [Security.SecurityElement]::Escape($v) }
    $manifest = $manifest.Replace('@IDENTITY_NAME@', (& $escape $IdentityName))
    $manifest = $manifest.Replace('@PUBLISHER@', (& $escape $Publisher))
    $manifest = $manifest.Replace('@PUBLISHER_DISPLAY_NAME@', (& $escape $PublisherDisplayName))
    $manifest = $manifest.Replace('@VERSION@', $PackageVersion)
    $manifest = $manifest.Replace('@ARCH@', $Arch)
    if ($manifest -match '@[A-Z_]+@') { throw "unfilled placeholder in the manifest: $($Matches[0])" }
    [IO.File]::WriteAllText((Join-Path $Stage 'AppxManifest.xml'), $manifest, (New-Object Text.UTF8Encoding($false)))

    $Package = Join-Path $OutDir "$Artifact.msix"
    if (Test-Path $Package) { Remove-Item -Force $Package }
    & $MakeAppx pack /d $Stage /p $Package /o | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx failed with exit code $LASTEXITCODE" }

    # Read the package back and check its manifest and contents.
    $Check = Join-Path $Stage 'unpacked'
    & $MakeAppx unpack /p $Package /d $Check /o | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "MakeAppx unpack failed with exit code $LASTEXITCODE" }
    [xml]$packed = Get-Content -Raw (Join-Path $Check 'AppxManifest.xml')
    $id = $packed.Package.Identity
    if ($id.Name -ne $IdentityName) { throw "packed identity name is $($id.Name)" }
    if ($id.Publisher -ne $Publisher) { throw "packed publisher is $($id.Publisher)" }
    if ($id.Version -ne $PackageVersion) { throw "packed version is $($id.Version)" }
    foreach ($bin in $Bins) {
        if (-not (Test-Path (Join-Path $Check $bin))) { throw "package is missing $bin" }
    }
    if (Test-Path (Join-Path $Check 'AppxSignature.p7x')) { throw 'package is signed; this script writes unsigned packages' }

    $hash = (Get-FileHash -Algorithm SHA256 -Path $Package).Hash.ToLowerInvariant()
    "$hash  $Artifact.msix" | Set-Content -Encoding ascii (Join-Path $OutDir "$Artifact.msix.sha256")

    Write-Output "msix: $Package"
    Write-Output "  identity: $IdentityName"
    Write-Output "  publisher: $Publisher"
    Write-Output "  version: $PackageVersion ($Arch)"
    Write-Output "  sha256: $hash"
    Write-Output "  signed: no"
}
finally {
    Remove-Item -Recurse -Force $Stage -ErrorAction SilentlyContinue
}
