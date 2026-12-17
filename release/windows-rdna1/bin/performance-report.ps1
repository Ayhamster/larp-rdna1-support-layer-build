# Summarise the renderer's periodic samples, independently of frame generation.
# The CSV contains only counts, validated profile names, sizes and measurements.
function Get-RdnaMedian($Values) {
    if (-not $Values.Count) { return '' }
    $v = @($Values | Sort-Object)
    $mid = [int][Math]::Floor($v.Count / 2)
    $value = $v[$mid]
    if (($v.Count % 2) -eq 0) { $value = ($v[$mid - 1] + $value) / 2.0 }
    return $value.ToString('0.##', [Globalization.CultureInfo]::InvariantCulture)
}

function Save-PerformanceReport(
    [string]$Log, [string]$Csv, [string]$Profile,
    [string]$Scale, [string]$Generation, [int]$ExitCode
) {
    $ansi = [string][char]27 + '\[[0-9;]*m'
    $invariant = [Globalization.CultureInfo]::InvariantCulture
    $fps = New-Object 'System.Collections.Generic.List[double]'
    $ms = New-Object 'System.Collections.Generic.List[double]'
    $gpu = New-Object 'System.Collections.Generic.List[int]'
    $prep = New-Object 'System.Collections.Generic.List[double]'
    $wait = New-Object 'System.Collections.Generic.List[double]'
    $attempts = [long]0
    $total = $target = $memory = $over = $peak = 0
    $pending = $false
    $heap = $render = $outputSize = $genSeen = ''
    foreach ($raw in [IO.File]::ReadLines($Log)) {
        if (-not $raw.Contains('larp_gpu::')) { continue }
        $line = $raw -replace $ansi, ''
        if ($line.Contains('draws/frame')) {
            $pending = $false
            if ($line -notmatch 'larp_gpu::host:\s+(\d{1,6}(?:\.\d+)?) fps, (\d{1,8}(?:\.\d+)?) ms/frame .*?, (\d{1,9}) draws/frame;') { continue }
            $total++
            # Use the same workload cutoff as the original outdoor trace.
            if ([int]$Matches[3] -lt 5000) { continue }
            $rate = [double]::Parse($Matches[1], $invariant)
            $fps.Add($rate)
            $ms.Add([double]::Parse($Matches[2], $invariant))
            if ($rate -ge 20) { $target++ }
            if ($line -match 'the card about (\d{1,3})% busy') { $gpu.Add([int]$Matches[1]) }
            if ($line -match '\((\d{1,8}(?:\.\d+)?) ms preparing: .*?; (\d{1,8}(?:\.\d+)?) ms on the GPU;') {
                $prep.Add([double]::Parse($Matches[1], $invariant))
                $wait.Add([double]::Parse($Matches[2], $invariant))
            }
            $pending = $true
        } elseif ($pending -and $line -match "larp_gpu::host:\s+card memory, .*?own in use (\d{1,8}) MB of a budget of (\d{1,8}) MB") {
            $pending = $false
            $memory++
            $extra = [int]$Matches[1] - [int]$Matches[2]
            if ($extra -gt 0) { $over++; $peak = [Math]::Max($peak, $extra) }
        } elseif ($line -match 'placed textures: host textures .*heaps of (\d{1,4}) MB') {
            $heap = $Matches[1]
        } elseif ($line -match 'max_render=(\d{1,5}x\d{1,5}) max_upscale=(\d{1,5}x\d{1,5})') {
            $render = $Matches[1]
            $outputSize = $Matches[2]
        } elseif ($line -match 'frame generation: on, .*?\((\d+x)\)') {
            $genSeen = $Matches[1]
        } elseif ($line.Contains('frame generation: off;')) {
            $genSeen = 'off'
        } elseif ($line -match 'RDNA 1 streaming: scene reserve .*?refused=(\d{1,12})\b') {
            $attempts += [long]$Matches[1]
        }
    }
    $summary = [pscustomobject][ordered]@{
        UTC = [DateTime]::UtcNow.ToString('o')
        Profile = $Profile
        Scale = $Scale
        MaxRender = $render
        MaxOutput = $outputSize
        GenerationSetting = $Generation
        GenerationSeen = $genSeen
        HeapMiB = $heap
        Samples = $total
        BusySamples = $fps.Count
        MedianFPS = Get-RdnaMedian $fps
        MedianFrameMs = Get-RdnaMedian $ms
        AtLeast20 = $target
        MedianGPUBusyPct = Get-RdnaMedian $gpu
        MedianPrepMs = Get-RdnaMedian $prep
        MedianWaitMs = Get-RdnaMedian $wait
        StreamRefusalsLogged = $attempts
        MemorySamples = $memory
        OverBudget = $over
        PeakOverMiB = if ($memory) { $peak } else { '' }
        Exit = $ExitCode
    }
    $summary | Export-Csv -LiteralPath $Csv -NoTypeInformation -Encoding UTF8 -Append
    if ($fps.Count) {
        Write-Host "Busy scenes (5000+ draws/frame)   Median $($summary.MedianFPS) rendered FPS   $target/$($fps.Count) samples at 20+"
    } else {
        Write-Host 'No samples reached 5000 draws/frame. Ctrl+F3 can time a lighter scene.'
    }
    Write-Host "Performance summary saved to $Csv"
}
