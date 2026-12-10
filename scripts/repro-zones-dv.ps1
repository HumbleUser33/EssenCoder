# EssenCoder - reproduction attempt for the final-pass hard crash
# (SvtAv1EncApp.exe failfast 0xc0000409) seen on a full Dolby Vision
# movie with 1378 --zones + --dolby-vision-rpu + --fgs-table
# (docs/report-zones-dv-log.md, "Update 2026-12-10").
#
# The encoder died ~4 s after starting (around frame 17), so every run
# only needs the encoder to get past its startup window: a survivor is
# killed at the window end (the app's job object takes the children), a
# crashed run leaves a FINAL line to classify.
#
# Zones are written straight into the job file (settings.zones) - that
# is exactly what Auto-Boost hands the final pass, so no fast pass or
# scoring is needed. The DV RPU extraction and --dolby-vision-rpu
# happen on their own from the source's DOVI record, like the real job.
#
# The local DV sample (Riddick-ORIG, the test-boost S11 file) is only
# ~1 min (~1.5k frames), so the ladder varies the ZONE COUNT at three
# densities instead of a movie-length slice:
#   D-real   ~14 zones  (110-frame zones, the movie's average size)
#   D-mid    ~250 zones
#   D-dense  ~1000 zones (1-2 frames each - far denser than any real
#             Auto-Boost output; probes a count/size limit)
#   T-grain  grain Table only (isolates fgs-table + DV)
#   T-trio   dense zones + grain Table (the full crash configuration)
#   C-ctrl   dense zones on a NON-DV source (must not crash)
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\repro-zones-dv.ps1
#          [-Dv <file.mkv>] [-Ctrl <file.mkv>] [-Runs 1] [-WindowSecs 90] [-Keep]
param(
    [string]$Dv = "",
    [string]$Ctrl = "",
    [int]$Runs = 1,
    [int]$WindowSecs = 90,
    [switch]$Keep
)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\zonesdv'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$inv = [Globalization.CultureInfo]::InvariantCulture
if (-not (Test-Path $exe)) { throw "missing $exe (cargo build first)" }

if (-not $Dv) { $Dv = Join-Path $root 'Test-samples\Riddick-ORIG.mkv' }
if (-not (Test-Path $Dv)) { throw "missing DV source: $Dv" }

# --- DV presence check (so the ladder labels mean what they say) --------
function Test-Dovi([string]$file) {
    $j = cmd /c "`"$ffprobe`" -v error -select_streams v:0 -show_streams -of json `"$file`" 2>&1" | Out-String
    return $j -match 'dovi|DOVI configuration'
}
if (-not (Test-Dovi $Dv)) { Write-Warning "$($Dv | Split-Path -Leaf) shows no DOVI record - the DV tests would be meaningless" }
if (-not $Ctrl) {
    foreach ($cand in @('Sample2', 'Sample', 'Cyrano-ORIG')) {
        $p = Join-Path $root "Test-samples\$cand.mkv"
        if ((Test-Path $p) -and -not (Test-Dovi $p)) { $Ctrl = $p; break }
    }
}

Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

function Get-FrameCount([string]$file) {
    $s = cmd /c "`"$ffprobe`" -v error -select_streams v:0 -show_entries stream=nb_frames,avg_frame_rate -of default=nw=1 `"$file`" 2>&1"
    if ($s -match 'nb_frames=(\d+)' -and [int]$Matches[1] -gt 100) { return [int]$Matches[1] }
    $fpsS = ($s | Select-String 'avg_frame_rate=([\d/]+)').Matches[0].Groups[1].Value
    $num, $den = $fpsS -split '/'
    $fps = if ([int]$den -gt 0) { [double]$num / [int]$den } else { 24.0 }
    $durOut = cmd /c "`"$ffprobe`" -v error -show_entries format=duration -of csv=p=0 `"$file`" 2>&1"
    $dur = [double]::Parse(($durOut | Select-Object -First 1), $inv)
    return [math]::Floor($dur * $fps) - 2
}

# --- job file with N zones baked in --------------------------------------
# Quality: deterministic pseudo-random CRF 30.5-38.0 in quarter steps,
# formatted with the invariant culture ("30,5" would break JSON).
function Write-Job([string]$tag, [string]$src, [int]$zoneCount, [int]$frames, [string]$grainJson) {
    $zones = ''
    if ($zoneCount -gt 0) {
        $step = [math]::Max(1, [math]::Floor($frames / $zoneCount))
        $sb = New-Object System.Text.StringBuilder
        $start = 0; $i = 0
        while ($i -lt $zoneCount -and $start -lt $frames) {
            $end = [math]::Min($start + $step - 1, $frames - 1)
            $q = 30.5 + (($i * 7919) % 31) * 0.25
            if ($i -gt 0) { [void]$sb.Append(',') }
            [void]$sb.Append('{ "start": ' + $start + ', "end": ' + $end + ', "quality": ' + $q.ToString($inv) + ' }')
            $start = $end + 1; $i++
        }
        $zones = "[" + $sb.ToString() + "]"
    } else { $zones = '[]' }
    $escS = $src.Replace('\', '\\')
    $escO = (Join-Path $work "$tag.webm").Replace('\', '\\')
    $json = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 1,
      "source": "$escS",
      "output": "$escO",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 33.0,
        "zones": $zones,
        "filters": {}$grainJson
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    [IO.File]::WriteAllText((Join-Path $work "$tag.job.json"), $json, $utf8NoBom)
}

# Run one job headless; classify by what shows up in stdout:
#   CRASH     the failfast code (decimal 3221226505 = 0xc0000409)
#   COMPLETED / OTHER / SURVIVED (killed at window end)
function Invoke-Run([string]$tag, [int]$window) {
    $outF = Join-Path $work "$tag.out.txt"
    $p = Start-Process -FilePath $exe -ArgumentList @('--headless', "`"$work\$tag.job.json`"") `
        -RedirectStandardOutput $outF -RedirectStandardError (Join-Path $work "$tag.err.txt") `
        -PassThru -NoNewWindow
    $deadline = (Get-Date).AddSeconds($window)
    while (-not $p.HasExited -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
    $txt = ''
    if (-not $p.HasExited) {
        Stop-Process -Id $p.Id -Force   # job object takes the encoder / vspipe
        Start-Sleep -Seconds 2
        $txt = (Get-Content $outF -Raw -ErrorAction SilentlyContinue)
        if ($txt -match '3221226505') { $verdict = 'CRASH (0xc0000409) - REPRODUCED' }
        else { $verdict = 'SURVIVED (killed at window end)' }
    }
    else {
        $txt = (Get-Content $outF -Raw -ErrorAction SilentlyContinue)
        if ($txt -match '3221226505') { $verdict = 'CRASH (0xc0000409) - REPRODUCED' }
        elseif ($txt -match 'FINAL ok=true') { $verdict = 'COMPLETED' }
        elseif ($txt -match 'FINAL reason: (.*)') { $verdict = 'OTHER: ' + $Matches[1].Trim() }
        else { $verdict = "EXITED code=$($p.ExitCode) (no FINAL line)" }
    }
    Write-Host ("  {0,-10} -> {1}" -f $tag, $verdict)
    return $verdict
}

$frames = Get-FrameCount $Dv
Write-Host "DV source: $($Dv | Split-Path -Leaf) - $frames frames"

$steps = [ordered]@{
    'd-real'  = @{ zones = [math]::Max(2, [math]::Round($frames / 110)); grain = ', "grain": { "mode": "Off" }'; win = $WindowSecs }
    'd-mid'   = @{ zones = [math]::Min(250, [math]::Floor($frames / 2)); grain = ', "grain": { "mode": "Off" }'; win = $WindowSecs }
    'd-dense' = @{ zones = 1000; grain = ', "grain": { "mode": "Off" }'; win = $WindowSecs }
    't-trio'  = @{ zones = 1000; grain = ', "grain": { "mode": "Table" }'; win = ($WindowSecs + 600) }
}

$results = @{}
try {
    foreach ($tag in $steps.Keys) {
        $s = $steps[$tag]
        for ($r = 1; $r -le $Runs; $r++) {
            $t = if ($Runs -gt 1) { "$tag-$r" } else { $tag }
            Write-Host "$t : zones=$($s.zones) grain=$($s.grain -replace '[^A-Za-z]', '')"
            Write-Job $t $Dv $s.zones $frames $s.grain
            $results[$t] = Invoke-Run $t $s.win
        }
    }
    # Control: dense zones without DV (the config alone must be harmless).
    if ($Ctrl) {
        Write-Host "c-ctrl : zones=1000 on non-DV $((Split-Path $Ctrl -Leaf))"
        Write-Job 'c-ctrl' $Ctrl 1000 (Get-FrameCount $Ctrl) ', "grain": { "mode": "Off" }'
        $results['c-ctrl'] = Invoke-Run 'c-ctrl' $WindowSecs
    }
    else { Write-Host "control skipped (no non-DV file found)" }
    # Grain table + DV without zones.
    Write-Host 't-grain : grain Table only (no zones)'
    Write-Job 't-grain' $Dv 0 (Get-FrameCount $Dv) ', "grain": { "mode": "Table" }'
    $results['t-grain'] = Invoke-Run 't-grain' ($WindowSecs + 600)
}
finally {
    Write-Host "`n== summary =="
    $results.GetEnumerator() | ForEach-Object { "  {0,-10} {1}" -f $_.Key, $_.Value }
    $crash = @($results.Values | Where-Object { $_ -like 'CRASH*' }).Count
    Write-Host "`ncrashes: $crash / $($results.Count)"
    if (-not $Keep) {
        if ($crash -eq 0) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
        else { Write-Host "crash evidence kept in $work" }
    }
}
