# Convert the cumulative GPU counters to short intervals after the game exits.
# Only emit counters, elapsed time, known settings and the renderer ID.
function Save-RelightTrace([string]$Log, [string]$Csv, [string]$Profile) {
    $ansi = [string][char]27 + '\[[0-9;]*m'
    $started = $null
    $sec = $render = $generation = $build = ''
    $old = @(0L,0L,0L,0L,0L)
    $rows = New-Object 'System.Collections.Generic.List[object]'
    foreach ($raw in [IO.File]::ReadLines($Log)) {
        if (-not ($raw.Contains('lighting GPU samples') -or $raw.Contains('max_render') -or
            $raw.Contains('frame generation:') -or $raw.Contains('SHA-256') -or $null -eq $started)) { continue }
        $line = $raw -replace $ansi, ''
        if ($line -match '^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,7})?Z)\s') {
            $now = [DateTimeOffset]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture)
            if ($null -eq $started) { $started = $now }
            $sec = [long][Math]::Floor(($now - $started).TotalSeconds)
        }
        if ($line -match '^exe\s+.*?SHA-256 ([a-f0-9]{64})\b') { $build = $Matches[1].Substring(0,12) }
        if ($line -match 'max_render=(\d{1,5}x\d{1,5})\b') { $render = $Matches[1] }
        if ($line -match 'frame generation: on, .*?\((\d+x)\)') { $generation = $Matches[1] }
        if ($line.Contains('frame generation: off;')) { $generation = 'off' }
        if ($line -notmatch 'RDNA 1 lighting GPU samples\s+light_points=(\d+)\s+paired=(\d+)\s+lit=(\d+)\s+scatter_points=(\d+)\s+reduced=(\d+)\b') { continue }
        $new = @([long]$Matches[1],[long]$Matches[2],[long]$Matches[3],[long]$Matches[4],[long]$Matches[5])
        $delta = for ($i = 0; $i -lt 5; $i++) { $new[$i] - $old[$i] }
        $old = $new
        if (-not ($delta -ne 0)) { continue }
        $rows.Add([pscustomobject][ordered]@{
            Seconds = $sec; Profile = $Profile; RendererSHA12 = $build; MaxRender = $render; FG = $generation
            LightPoints = $delta[0]; Paired = $delta[1]; Lit = $delta[2]
            ScatterPoints = $delta[3]; Reduced = $delta[4]
        })
    }
    if ($rows.Count -eq 0) {
        $rows.Add([pscustomobject][ordered]@{
            Seconds = $sec; Profile = $Profile; RendererSHA12 = $build; MaxRender = $render; FG = $generation
            LightPoints = ''; Paired = ''; Lit = ''; ScatterPoints = ''; Reduced = ''
        })
        Write-Warning 'No lighting GPU samples were reported in this run.'
    }
    $rows | Export-Csv -LiteralPath $Csv -NoTypeInformation -Encoding UTF8
    Write-Host "Lighting intervals saved to $Csv"
}
