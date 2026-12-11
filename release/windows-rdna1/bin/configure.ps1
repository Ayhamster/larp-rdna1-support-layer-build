# Resolves the game folder on first launch and records it beside the launcher.
param([string]$GameDir)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $PSScriptRoot

if (-not $GameDir) {
    $GameDir = Read-Host 'Enter the folder containing game_scarlett_master.exe'
}
$GameDir = $GameDir.Trim().Trim('"')
if (-not $GameDir -or -not (Test-Path -LiteralPath (Join-Path $GameDir 'game_scarlett_master.exe') -PathType Leaf)) {
    throw "Could not find game_scarlett_master.exe in '$GameDir'. Run series-s.cmd again and enter the correct folder."
}
$resolved = (Resolve-Path -LiteralPath $GameDir).Path
$resolved | Set-Content -LiteralPath (Join-Path $here 'game-dir.txt') -Encoding UTF8
$resolved
