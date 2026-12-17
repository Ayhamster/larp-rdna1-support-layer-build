# Starts LARP from series-s.cmd. The first run asks where the game is installed.
# The game path, options, saves, shader cache and logs stay in this Larp folder.
[CmdletBinding()]
param([switch]$Intro, [string]$GameDir, [switch]$NoWorld, [switch]$NoFG)
$ErrorActionPreference = 'Stop'
$bin = $PSScriptRoot
$here = Split-Path -Parent $bin

if (-not (Test-Path -LiteralPath (Join-Path $bin 'larp.exe') -PathType Leaf)) {
    throw 'Missing bin/larp.exe. Extract the complete ZIP first.'
}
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

# The Series S launcher always uses Relight. Older auxiliary INI files
# cannot switch the renderer back to an earlier lighting preset.
$opt = @{ frame_rate = '60'; stream_budget = 'default'; upscaler_scale = 'balanced'; world_controls = 'on'; frame_generation = '2x' }
foreach ($file in 'options.ini','rdna1.ini') {
    $ini = Join-Path $here $file
    if (-not (Test-Path -LiteralPath $ini -PathType Leaf)) { continue }
    foreach ($line in Get-Content -LiteralPath $ini) {
        $t = ($line -replace '[;#].*$', '').Trim()
        if (-not $t) { continue }
        $k, $v = $t -split '=', 2 | ForEach-Object { $_.Trim().ToLowerInvariant() }
        if ($null -eq $v -or -not $opt.ContainsKey($k)) {
            Write-Warning "$file skipped an unknown option ($line)"
            continue
        }
        $opt[$k] = $v
    }
}
if ($opt.frame_rate -notin '30', '40', '60') { throw 'frame_rate must be 30, 40 or 60.' }
if ($opt.stream_budget -notmatch '^(default|[1-9][0-9]{0,6})$') { throw 'stream_budget must be default or a number of MB.' }
$scale = $opt.upscaler_scale
if ($scale -notin 'balanced', 'quality', 'performance') { throw 'upscaler_scale must be balanced, quality or performance.' }

if ($opt.world_controls -notin 'on','off') { throw 'world_controls must be on or off.' }
if ($opt.frame_generation -notin '2x','off','game') { throw 'frame_generation must be 2x, off or game.' }
$world = $opt.world_controls -eq 'on' -and -not $NoWorld
$generation = if ($NoFG) { 'off' } else { $opt.frame_generation }
$profile = if ($world) { 'world' } else { 'relight' }

# Discard inherited overrides, including every automatic benchmark route.
Get-ChildItem env:LARP_* | ForEach-Object { Remove-Item "env:$($_.Name)" }
$env:LARP_ALLOW_NO_RT = '1'
$env:LARP_RT_FALLBACK = 'no-bvh'
$env:LARP_LOG = 'info'
$env:LARP_RDNA1_PERF = 'balanced'
$env:LARP_KEPT_MIPS_MB = '64'
$env:LARP_KEEP_WORLD_LOAD = '1'
$env:LARP_UPSCALER = 'fsr'
$env:LARP_UPSCALER_SCALE = $scale
$env:LARP_SHARPENING = '0.3'
$env:LARP_FOG_VOLUMES = 'thin-haze'
$env:LARP_CLEAR_DROPPED_RT = '0'
$env:LARP_RDNA1_LIGHTING = 'relight'
$env:LARP_AMBIENT_FILL = '0.02'
$env:LARP_SHADOW_LIFT = '0.08'
$env:LARP_CACHE_DIR = Join-Path $here 'cache'
$env:LARP_DATA_DIR = Join-Path $here 'data'
$env:LARP_FRAME_RATE = $opt['frame_rate']
$env:LARP_DLSS_PATH = Join-Path $bin 'dlss'
$env:LARP_FSR_PATH = Join-Path $bin 'fsr'
$env:LARP_DS_TRIGGERS = '1'
$env:LARP_PROMPTS = 'auto'
$env:LARP_TRAINER = '1'
if ($world) { $env:LARP_ROUTE = 'world' }
if ($generation -eq '2x') { $env:LARP_FRAME_GENERATOR = 'fsr' }
if ($generation -ne 'game') { $env:LARP_FRAME_GENERATION = $generation }

$logs = Join-Path $here 'logs'
foreach ($directory in $env:LARP_CACHE_DIR, $env:LARP_DATA_DIR, $logs) {
    [void][System.IO.Directory]::CreateDirectory($directory)
}
$logName = 'play'
$log = Join-Path $logs "$logName.log"
# If the last launcher stopped before merging stderr, that file can
# hold the whole session. Retain it separately before starting a new run.
if (Test-Path -LiteralPath "$log.err" -PathType Leaf) {
    Copy-Item -LiteralPath "$log.err" -Destination (Join-Path $logs "$logName.previous.log.err") -Force
}
if (Test-Path -LiteralPath $log -PathType Leaf) {
    Copy-Item -LiteralPath $log -Destination (Join-Path $logs "$logName.previous.log") -Force
}
Set-Location -LiteralPath $here
$args_ = @('run', "`"$title`"", '--execute', '--console', 'series-s')
if ($opt['stream_budget'] -ne 'default') { $args_ += @('--stream-budget', $opt['stream_budget']) }
$args_ += '--'
if (-not $Intro) { $args_ += '-skipToIIS' }
# LarpCity build line
$buildFile = Join-Path $here 'BUILD.txt'
if (Test-Path -LiteralPath $buildFile) { Write-Host (Get-Content -LiteralPath $buildFile -TotalCount 1) }
Write-Host "Series S   $title"
if ($world) {
    Write-Host 'World Controls   F4 or both bumpers + right stick click in free roam (build 1.0.2.1)'
}
Write-Host "Profile $profile   Relight   Thin haze   FSR $scale   FG $generation   Cap $($opt.frame_rate)   Stream budget $($opt.stream_budget)"
Write-Host 'Lighting counts are logged on exit. Ctrl+F3 is optional for frame timing.'
Write-Host "log:  $log"
# Use literal file handles. Start-Process treats square brackets in the
# redirect paths as wildcard expressions, even inside an absolute path.
$p = New-Object System.Diagnostics.Process
$p.StartInfo.FileName = Join-Path $bin 'larp.exe'
$p.StartInfo.WorkingDirectory = $here
$p.StartInfo.Arguments = $args_ -join ' '
$p.StartInfo.UseShellExecute = $false
$p.StartInfo.RedirectStandardOutput = $true
$p.StartInfo.RedirectStandardError = $true
$outFile = [IO.File]::Create($log, 65536, [IO.FileOptions]::Asynchronous)
try {
    $errFile = [IO.File]::Create("$log.err", 65536, [IO.FileOptions]::Asynchronous)
    try {
        if (-not $p.Start()) { throw 'Could not start bin/larp.exe.' }
        # Drain both pipes at once or the child can block on a full pipe.
        $stdout = $p.StandardOutput.BaseStream.CopyToAsync($outFile)
        $stderr = $p.StandardError.BaseStream.CopyToAsync($errFile)
        $p.WaitForExit()
        $stdout.GetAwaiter().GetResult() | Out-Null
        $stderr.GetAwaiter().GetResult() | Out-Null
        $code = $p.ExitCode
    } finally { $errFile.Dispose() }
} finally {
    $outFile.Dispose()
    $p.Dispose()
}
# Append in binary mode so Windows PowerShell cannot corrupt UTF-8 diagnostic text.
$dest = [IO.File]::Open($log, [IO.FileMode]::Append, [IO.FileAccess]::Write, [IO.FileShare]::Read)
try {
    $errStream = [IO.File]::OpenRead("$log.err")
    try { $errStream.CopyTo($dest) } finally { $errStream.Dispose() }
} finally { $dest.Dispose() }
Remove-Item -LiteralPath "$log.err"
$tag = "RDNA1 profile=$profile lighting=relight fog=thin-haze performance=balanced mesh=standard scale=$scale cap=$($opt.frame_rate) budget=$($opt.stream_budget) generation=$generation data=data exit=$code"
[IO.File]::AppendAllText($log, [Environment]::NewLine + $tag + [Environment]::NewLine)
try {
    . (Join-Path $bin 'lighting-report.ps1')
    Save-LightingReport $log (Join-Path $logs 'lighting.csv') $profile $code
} catch {
    Write-Warning "The lighting report could not be updated. Counts remain in $log. $_"
}
try {
    . (Join-Path $bin 'measure.ps1')
    Save-RdnaMeasurements $log (Join-Path $logs 'frame-times.csv') $tag
} catch {
    Write-Warning "Could not update the results CSV. The measurements are still in $log. $_"
}
try {
    . (Join-Path $bin 'performance-report.ps1')
    Save-PerformanceReport $log (Join-Path $logs 'performance.csv') $profile $scale $generation $code
} catch {
    Write-Warning "Could not update the performance report. See $log. $_"
}
try {
    . (Join-Path $bin 'relight-trace.ps1')
    Save-RelightTrace $log (Join-Path $logs 'relight-trace.csv') $profile
} catch {
    Write-Warning "Could not update the lighting intervals. See $log. $_"
}
Write-Host "exit $code"
exit $code
