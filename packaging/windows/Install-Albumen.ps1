# SPDX-License-Identifier: Apache-2.0
# Copy Albumen into %LOCALAPPDATA%\albumen\bin and create a per-user
# Start menu shortcut. No administrator, no download, no photo-folder writes.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
if (-not $env:LOCALAPPDATA) { throw 'LOCALAPPDATA is not set' }
$Dest = Join-Path $env:LOCALAPPDATA 'albumen\bin'
New-Item -ItemType Directory -Force -Path $Dest | Out-Null

$Names = @(
    'albumen.exe',
    'albumen-desktop.exe',
    'albumen-mcp.exe',
    'albumen-receive.exe',
    'README.txt',
    'SHA256SUMS',
    'Uninstall-Albumen.ps1',
    'Uninstall-Albumen.cmd'
)
foreach ($Name in $Names) {
    $Source = Join-Path $Here $Name
    if (Test-Path -LiteralPath $Source) {
        $Installed = Join-Path $Dest $Name
        Copy-Item -LiteralPath $Source -Destination $Installed -Force
        Unblock-File -LiteralPath $Installed -ErrorAction SilentlyContinue
    }
}

$Desktop = Join-Path $Dest 'albumen-desktop.exe'
if (-not (Test-Path -LiteralPath $Desktop)) {
    throw 'albumen-desktop.exe is not in this folder'
}

$Programs = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
New-Item -ItemType Directory -Force -Path $Programs | Out-Null
$ShortcutPath = Join-Path $Programs 'Albumen.lnk'
$Shell = New-Object -ComObject WScript.Shell
$Shortcut = $Shell.CreateShortcut($ShortcutPath)
$Shortcut.TargetPath = $Desktop
$Shortcut.WorkingDirectory = $Dest
$Shortcut.Description = 'Albumen'
$Shortcut.Save()

Write-Output "installed: $Dest"
Write-Output "shortcut: $ShortcutPath"
