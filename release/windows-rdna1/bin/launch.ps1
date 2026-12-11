# Starts LARP from series-s.cmd. The first run asks where the game is installed.
# The game path, options, saves, shader cache and logs stay in this Larp folder.
param([switch]$Intro, [switch]$SeriesS, [switch]$Chapter3, [string]$GameDir)
$ErrorActionPreference = 'Stop'
$bin = $PSScriptRoot
$here = Split-Path -Parent $bin

$gameFile = Join-Path $here 'game-dir.txt'
$title = $null
if (-not $GameDir -and (Test-Path -LiteralPath $gameFile -PathType Leaf)) {
    $storedFolder = ([string](Get-Content -LiteralPath $gameFile -TotalCount 1)).Trim()
    if ($storedFolder) {
        $title = Join-Path $storedFolder 'game_scarlett_master.exe'
    }
}
if (-not $title -or -not (Test-Path -LiteralPath $title -PathType Leaf)) {
    $resolvedFolder = & (Join-Path $bin 'configure.ps1') -GameDir $GameDir
    $title = Join-Path $resolvedFolder 'game_scarlett_master.exe'
}

# options.ini: `key = value` lines, `;` starts a comment. A key left out keeps the value below.
$ini = Join-Path $here 'options.ini'
$opt = @{ frame_rate = '60'; stream_budget = 'default'; save_profile = 'default' }
if (Test-Path $ini) {
    foreach ($line in Get-Content $ini) {
        $t = ($line -replace '[;#].*$', '').Trim()
        if (-not $t) { continue }
        $k, $v = $t -split '=', 2 | ForEach-Object { $_.Trim().ToLowerInvariant() }
        # A key this version does not know (left from an older package, as wave_lanes) is skipped, not fatal.
        if ($null -eq $v -or -not $opt.ContainsKey($k)) { Write-Warning "${ini}: skipped, not an option of this version: $line"; continue }
        $opt[$k] = $v
    }
}
if ($opt['frame_rate'] -notin '30', '40', '60') {
    throw "${ini}: frame_rate is 30, 40 or 60, not $($opt['frame_rate'])"
}
if ($opt['stream_budget'] -notmatch '^(default|[1-9][0-9]{0,6})$') {
    throw "${ini}: stream_budget is default or a number of MB (as 2000), not $($opt['stream_budget'])"
}

if ($opt['save_profile'] -notin 'default', 'chapter3') {
    throw "${ini}: save_profile is default or chapter3, not $($opt['save_profile'])"
}
$useChapter3 = $Chapter3 -or $opt['save_profile'] -eq 'chapter3'

# Only these switches: none taken over from the shell this is started in.
Get-ChildItem env:LARP_* | ForEach-Object { Remove-Item "env:$($_.Name)" }

# Imontlaji RDNA 1 Test3 profile.
$env:LARP_ALLOW_NO_RT = '1'
$env:LARP_RT_FALLBACK = 'no-bvh'
$env:LARP_KEPT_MIPS_MB = '128'

# Leave both frame generation settings to LARP's in-game F10 menu.
if ($SeriesS) {
    $env:LARP_UPSCALER = 'fsr'
    $env:LARP_UPSCALER_SCALE = 'balanced'
    $env:LARP_SHARPENING = '0.3'
    $env:LARP_SHADOW_LIFT = '0.10'
    $env:LARP_AMBIENT_FILL = '0.10'
    if ($opt['stream_budget'] -eq 'default') {
        $opt['stream_budget'] = '2650'
    }
}
$env:LARP_CACHE_DIR = Join-Path $here 'cache'
$dataFolder = if ($useChapter3) { 'data-chapter3-full-house' } else { 'data' }
$env:LARP_DATA_DIR = Join-Path $here $dataFolder
if ($useChapter3 -and -not (Test-Path -LiteralPath (Join-Path $env:LARP_DATA_DIR '7952987A\saves') -PathType Container)) {
    throw 'The Chapter 3 profile is missing its save. Extract the Chapter 3 ZIP again or set save_profile = default in options.ini.'
}
$env:LARP_FRAME_RATE = $opt['frame_rate']
$env:LARP_DLSS_PATH = Join-Path $bin 'dlss'
$env:LARP_FSR_PATH = Join-Path $bin 'fsr'
$env:LARP_DS_TRIGGERS = '1'
$env:LARP_PROMPTS = 'auto'
$env:LARP_TRAINER = '1'
# Optional: uncomment to enable MFGUnlocker (DLSS FG on RTX 30-series) or HDR10 output:
# $env:LARP_MFG_UNLOCKER = '1'
# $env:LARP_HDR = '1'

$logs = Join-Path $here 'logs'
New-Item -ItemType Directory -Force $env:LARP_CACHE_DIR, $env:LARP_DATA_DIR, $logs | Out-Null
$logName = if ($useChapter3) { 'play-chapter3' } else { 'play' }
$log = Join-Path $logs "$logName.log"
if (Test-Path -LiteralPath $log -PathType Leaf) {
    Copy-Item -LiteralPath $log -Destination (Join-Path $logs "$logName.previous.log") -Force
}
Set-Location $here
$args_ = @('run', "`"$title`"", '--execute')
if ($SeriesS) { $args_ += @('--console', 'series-s') }
if ($opt['stream_budget'] -ne 'default') { $args_ += @('--stream-budget', $opt['stream_budget']) }
$args_ += '--'
if (-not $Intro) { $args_ += '-skipToIIS' }
# LarpCity build line
$buildFile = Join-Path $here 'BUILD.txt'
if (Test-Path -LiteralPath $buildFile) { Write-Host (Get-Content -LiteralPath $buildFile -TotalCount 1) }
Write-Host "game: $title, as an Xbox Series $(if ($SeriesS) { 'S' } else { 'X' })"
Write-Host "options.ini: $($opt['frame_rate']) frames a second, stream budget $($opt['stream_budget'])"
Write-Host "log:  $log"
$p = Start-Process -FilePath (Join-Path $bin 'larp.exe') -ArgumentList $args_ -NoNewWindow -PassThru `
    -RedirectStandardOutput $log -RedirectStandardError "$log.err"
$null = $p.Handle
$p.WaitForExit()
Get-Content "$log.err" | Add-Content $log
Remove-Item -LiteralPath "$log.err"
Write-Host "exit $($p.ExitCode)"
exit $p.ExitCode
