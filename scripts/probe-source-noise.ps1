# ============================================================================
# Source-noise flicker probe: why does the PNG grain meter confuse Hope
# (user wants NO filter) with Ghostbusters (user wants sigma >= 4)?
# Hypothesis 2026-12-19: the meter measures one static frame (spatial), the
# eye reacts to TEMPORAL grain - noise that flickers between frames.
# ffmpeg signalstats YDIF = mean absolute luma difference to the previous
# frame: on real scenes the median over a clip is dominated by grain flicker
# (motion inflates the mean, the median resists it).
#   .\scripts\probe-source-noise.ps1
# Reads the bench's own off files (Test-samples\bench\verdicts\*-off.mkv) -
# same 25 s windows the user judged. Prints MEDIAN / P90 YDIF per source.
# ============================================================================
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$work = Join-Path $root 'Test-samples\bench\verdicts'

foreach ($off in (Get-ChildItem $work -Filter '*-off.mkv' | Sort-Object Name)) {
    $raw = cmd /c "`"$ffmpeg`" -hide_banner -i `"$($off.FullName)`" -vf `"signalstats,metadata=print:key=lavfi.signalstats.YDIF`" -f null - 2>&1"
    $vals = @()
    foreach ($l in $raw) {
        if ($l -match 'YDIF=([\d.]+)') { $vals += [double]$Matches[1] }
    }
    if ($vals.Count -lt 10) { Write-Host ("{0,-30} no YDIF data ({1})" -f $off.BaseName, $vals.Count); continue }
    $sorted = $vals | Sort-Object
    $median = $sorted[[int]($sorted.Count / 2)]
    $p90 = $sorted[[int]($sorted.Count * 0.9)]
    Write-Host ("{0,-30} median={1,5}  p90={2,5}  n={3}" -f $off.BaseName, $median, $p90, $vals.Count)
}
