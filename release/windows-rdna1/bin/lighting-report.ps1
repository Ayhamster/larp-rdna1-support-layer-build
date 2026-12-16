# Keep a short count-only history for comparisons. Never copy the raw log,
# title path, user name, device name, save contents or environment values.
function Save-LightingReport([string]$Log, [string]$Csv, [string]$Profile, [int]$ExitCode) {
    $counts = [ordered]@{
        UTC = [DateTime]::UtcNow.ToString('o')
        Profile = $Profile
        Exit = $ExitCode
        Gather = ''; Captured = ''; NoColour = ''; Conflict = ''; NoAO = ''
        Combine = ''; Recorded = ''; NoTarget = ''; Failed = ''
        LightPoints = ''; Paired = ''; Lit = ''
        ScatterChecks = ''; Matched = ''; Filtered = ''; NoScene = ''; OtherTarget = ''; Aborted = ''
        ScatterPoints = ''; Reduced = ''; LightPasses = ''; Proxy = ''; Haze = ''; ExposureLimited = ''
        SteadyUnreadable = ''
    }
    $sets = [ordered]@{
        'RDNA 1 Relight commands' = @{gather='Gather';captured='Captured';no_colour='NoColour';conflict='Conflict';no_ao='NoAO';combine='Combine';recorded='Recorded';no_target='NoTarget';failed='Failed'}
        'RDNA 1 lighting GPU samples' = @{light_points='LightPoints';paired='Paired';lit='Lit';scatter_points='ScatterPoints';reduced='Reduced'}
        'RDNA 1 in-place scattering commands' = @{checked='ScatterChecks';matched='Matched';filtered='Filtered';no_scene='NoScene';different_target='OtherTarget';aborted='Aborted'}
        'RDNA 1 totals' = @{light='LightPasses';proxy='Proxy';haze='Haze';limited='ExposureLimited'}
        'RDNA 1 steady lighting inputs' = @{not_readable='SteadyUnreadable'}
    }
    $ansi = [string][char]27 + '\[[0-9;]*m'
    foreach ($line in [IO.File]::ReadLines($Log)) {
        if (-not $line.Contains('RDNA 1 ')) { continue }
        $plain = $line -replace $ansi, ''
        foreach ($key in $sets.Keys) {
            if (-not $plain.Contains($key)) { continue }
            $fields = $sets[$key]
            foreach ($pair in [regex]::Matches($plain, '(?:^|\s)([a-z_]+)=([0-9]{1,20})(?=\s|$)')) {
                $name = $pair.Groups[1].Value
                if ($fields.ContainsKey($name)) { $counts[$fields[$name]] = $pair.Groups[2].Value }
            }
            break
        }
    }
    [pscustomobject]$counts | Export-Csv -LiteralPath $Csv -NoTypeInformation -Encoding UTF8 -Append
    Write-Host "Saved lighting counts to $Csv"
}
