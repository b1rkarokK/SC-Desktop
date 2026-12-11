param(
    [ValidateRange(30, 1800)][int]$Seconds = 180,
    [string]$AppFolder = (Join-Path $env:LOCALAPPDATA 'SC Desk'),
    [string]$OutputFolder = (Join-Path $PSScriptRoot '../reports')
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Path $OutputFolder -Force | Out-Null
$output = Join-Path $OutputFolder ('network-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.jsonl')
$logDir = Join-Path $AppFolder 'data/local/logs'
if (-not (Test-Path -LiteralPath $logDir)) { throw 'SC Desk log directory was not found. Pass -AppFolder with the installed application folder.' }
$offsets = @{}
Get-ChildItem -LiteralPath $logDir -File -Filter '*.log' | ForEach-Object { $offsets[$_.FullName] = $_.Length }
function Write-Record($record) {
    $record['captured_at'] = [DateTime]::UtcNow.ToString('o')
    $record | ConvertTo-Json -Compress | Add-Content -LiteralPath $output -Encoding UTF8
}
Write-Record @{ event = 'capture_started'; duration_seconds = $Seconds; privacy = 'Only allowlisted event names, hosts, status codes, durations and numeric track ids. No URLs, tokens, titles, cookies or response bodies.' }
Write-Host 'Recording locally. Turn VPN off, try a NEW track, wait 30 seconds, then turn VPN back on.'
Write-Host "The recording stops automatically. File: $output"
$until = [DateTime]::UtcNow.AddSeconds($Seconds)
$nextProbe = [DateTime]::MinValue
while ([DateTime]::UtcNow -lt $until) {
    Get-ChildItem -LiteralPath $logDir -File -Filter '*.log' | ForEach-Object {
        $file = $_
        if (-not $offsets.ContainsKey($file.FullName)) { $offsets[$file.FullName] = 0L }
        if ($file.Length -lt $offsets[$file.FullName]) { $offsets[$file.FullName] = 0L }
        $stream = [IO.File]::Open($file.FullName, 'Open', 'Read', 'ReadWrite')
        try {
            [void]$stream.Seek($offsets[$file.FullName], 'Begin')
            $reader = New-Object IO.StreamReader($stream, [Text.Encoding]::UTF8)
            while ($null -ne ($line = $reader.ReadLine())) {
                $event = switch -Regex ($line) {
                    'bypass: server answered' { 'tls_answer'; break }
                    'bypass: greeting failed' { 'tls_failure'; break }
                    'bypass: route interrupted' { 'tls_route_interrupted'; break }
                    'direct SoundCloud probe timed out' { 'direct_probe_timeout'; break }
                    'audio analysis finished' { 'audio_analysis'; break }
                    'audio prepared' { 'audio_prepared'; break }
                    'bypass: connection ended' { 'connection_ended'; break }
                    'bypass: connection target=' { 'tls_connection'; break }
                    'stream resolved track=' { 'stream_resolved'; break }
                    'track fetched ms=' { 'audio_fetched'; break }
                    'track load failed' { 'audio_failed'; break }
                    'body cut off, resuming' { 'audio_body_interrupted'; break }
                    'network retry' { 'network_retry'; break }
                    'HTTP request failed' { 'http_status'; break }
                    'cutting the TLS greeting from now on' { 'auto_bypass_activated'; break }
                    default { $null }
                }
                if ($event) {
                    $record = @{ event = $event }
                    if ($line -match '^(\S+)') { $record['app_time'] = $Matches[1] }
                    if ($line -match '(?:host=|target=)"?([a-zA-Z0-9.-]+)') { $record['host'] = $Matches[1] }
                    foreach ($field in @('track','ms','strategy','attempt','breaks','have','status')) {
                        if ($line -match ("\b" + $field + '=(\d+)')) { $record[$field] = $Matches[1] }
                    }
                    if ($line -match '\bok=(true|false)') { $record['ok'] = $Matches[1] }
                    if ($line -match '\bcut=(true|false)') { $record['cut'] = $Matches[1] }
                    $record['error_kind'] = switch -Regex ($line) {
                        '10054|reset by peer' { 'connection_reset'; break }
                        '10053' { 'connection_aborted'; break }
                        'timed out|timeout' { 'timeout'; break }
                        'DNS|dns' { 'dns'; break }
                        default { 'unspecified' }
                    }
                    Write-Record $record
                }
            }
            $offsets[$file.FullName] = $stream.Position
        } finally { $stream.Dispose() }
    }
    if ([DateTime]::UtcNow -ge $nextProbe) {
        foreach ($hostName in @('api-v2.soundcloud.com', 'playback.media-streaming.soundcloud.cloud')) {
            $timer = [Diagnostics.Stopwatch]::StartNew()
            $status = & curl.exe --silent --noproxy '*' --output NUL --write-out '%{http_code}' --connect-timeout 2 --max-time 3 "https://$hostName/" 2>$null
            Write-Record @{ event = 'windows_https_probe'; host = $hostName; status = "$status"; exit_code = $LASTEXITCODE; ms = $timer.ElapsedMilliseconds }
        }
        $nextProbe = [DateTime]::UtcNow.AddSeconds(8)
    }
    Start-Sleep -Milliseconds 500
}
Write-Record @{ event = 'capture_finished' }
Write-Host "Finished: $output"
