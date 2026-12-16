# Keep each completed run in the same CSV. The renderer writes decimal points
# regardless of the Windows language. Ignore incomplete or unrelated log lines.
function Show-RdnaMeasurements([string]$Csv) {
    Write-Host 'Latest 10 completed runs'
    Import-Csv -LiteralPath $Csv -Encoding UTF8 | Select-Object -Last 10 |
        Format-Table -Property Profile,FPS,Low1,P99ms,Over50ms,Gen,Output,Upscaler,Scale -AutoSize |
        Out-Host
}

function Save-RdnaMeasurements([string]$Log, [string]$Csv, [string]$Tag) {
    $config = @{}
    foreach ($field in ($Tag -split ' ')) {
        $key, $value = $field -split '=', 2
        if ($value) { $config[$key] = $value }
    }
    $pattern = 'RDNA1_RESULT v1,([0-9]+(?:,[0-9]+\.[0-9]+){6}(?:,[0-9]+){3},(?:off|[a-zA-Z0-9]+-[0-9]+x),[0-9]+x[0-9]+,[a-zA-Z0-9]+,[0-9]+\.[0-9]+,(?:HDR|SDR),-?[0-9]+\.[0-9]+(?:,[0-9]+){4},[0-9]+\.[0-9]+,[0-9]+)(?![a-zA-Z0-9.,])'
    $records = @(
        foreach ($line in Select-String -LiteralPath $Log -Pattern $pattern -Encoding UTF8) {
            $s = $line.Matches[0].Groups[1].Value -split ','
            [pscustomobject][ordered]@{
                LoggedUTC = [DateTime]::UtcNow.ToString('o')
                Profile = $config.profile
                FPS = $s[2]
                Low1 = $s[3]
                P95ms = $s[4]
                P99ms = $s[5]
                WorstMs = $s[6]
                Over50ms = $s[7]
                Over100ms = $s[8]
                PeakMiB = $s[9]
                Gen = $s[10]
                Output = $s[11]
                Upscaler = $s[12]
                Scale = $s[13]
                Range = $s[14]
                ExposureEV = $s[15]
                TextureDrop = $s[16]
                LightPasses = $s[17]
                LocalFogHits = $s[18]
                HazeHits = $s[19]
                GPUDetileMiB = $s[20]
                NewPipelines = $s[21]
                Frames = $s[0]
                Seconds = $s[1]
                Lighting = $config.lighting
                Fog = $config.fog
                Performance = $config.performance
                Mesh = $config.mesh
                Cap = $config.cap
                StreamMB = $config.budget
                Data = $config.data
                ExitCode = $config.exit
            }
        }
    )
    if ($records.Count -eq 0) { return }
    $records | Export-Csv -LiteralPath $Csv -Encoding UTF8 -NoTypeInformation -Append
    Write-Host "Saved $($records.Count) measurement(s) to $Csv"
    Show-RdnaMeasurements $Csv
}
