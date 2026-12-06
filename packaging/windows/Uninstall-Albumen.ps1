# SPDX-License-Identifier: Apache-2.0
# Remove the Albumen programs and the Start menu shortcut.
# Ask before removing the data folder. Never remove the photo folder.

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Here = Split-Path -Parent $MyInvocation.MyCommand.Path
$Local = Join-Path $env:LOCALAPPDATA 'albumen\bin\albumen.exe'
$Beside = Join-Path $Here 'albumen.exe'
if (Test-Path -LiteralPath $Beside) {
    $Albumen = $Beside
} elseif (Test-Path -LiteralPath $Local) {
    $Albumen = $Local
} else {
    throw 'albumen.exe was not found beside this script or in %LOCALAPPDATA%\albumen\bin'
}

$Plan = & $Albumen uninstall
$Plan | Write-Output
if ($LASTEXITCODE -ne 0) { throw 'uninstall plan failed' }

function Plan-Value([string]$Name) {
    foreach ($Line in $Plan) {
        $Prefix = "  ${Name}: "
        if ($Line.StartsWith($Prefix)) { return $Line.Substring($Prefix.Length) }
    }
    ''
}

$Data = Plan-Value 'data'
$ProgramDir = Plan-Value 'program-dir'
$ProgramRemove = Plan-Value 'program-dir-remove'
$Library = Plan-Value 'library'

Write-Output 'Albumen removes its programs and the Start menu shortcut.'
Write-Output 'Your photos stay in their folder.'

$RemoveData = $false
if ([Console]::IsInputRedirected) {
    Write-Output 'data folder: kept'
} else {
    $Answer = Read-Host "Remove Albumen's data folder at $Data ? Your photos stay where they are. [y/N]"
    if ($Answer -eq 'y' -or $Answer -eq 'Y') { $RemoveData = $true }
}

if ($RemoveData) {
    & $Albumen uninstall --apply --remove-data
} else {
    & $Albumen uninstall --apply
}
if ($LASTEXITCODE -ne 0) { throw 'uninstall failed' }

$Known = @(
    'albumen.exe',
    'albumen-desktop.exe',
    'albumen-mcp.exe',
    'albumen-receive.exe'
)
if ($ProgramRemove -eq 'yes' -and $ProgramDir -and $ProgramDir -ne 'unset' -and $ProgramDir -ne $Library) {
    foreach ($Name in $Known) {
        $Path = Join-Path $ProgramDir $Name
        if (Test-Path -LiteralPath $Path) {
            Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
        }
    }
}

$Shortcut = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Albumen.lnk'
if (Test-Path -LiteralPath $Shortcut) {
    Remove-Item -LiteralPath $Shortcut -Force
}

Write-Output 'uninstalled'
Write-Output 'photos: kept'
