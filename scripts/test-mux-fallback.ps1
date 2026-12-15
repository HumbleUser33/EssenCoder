# EssenCoder - mux safety net end-to-end. A failed MKV mux must NOT mark a
# finished encode as failed (the field case: 6 h of video lost because
# ffmpeg could not write a subtitle codec Matroska rejects). The worker must
# delete the unusable MKV, keep the finished video under a clear
# "<name>.video-only.webm" name, and report done-WITH-warning.
#
# The mux is failed on purpose: the Audio page selection references stream
# index 999, which does not exist in the source, so the pure mux builder
# refuses ("chosen audio track 999 is not in the source") BEFORE mkvmerge
# ever starts - deterministic, no codec tricks, and it lands in the exact
# same failure branch as any other mux failure. A second job muxes normally
# and must show no warning at all (the net never fires on success).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-mux-fallback.ps1
#            -Keep   keep Test-samples\bench\mux-fallback for inspection
param([switch]$Keep)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\mux-fallback'
$fails = 0
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

function New-FallbackJob([int]$id, [string]$srcPath, [string]$outPath, [string]$audioJson) {
    $escS = $srcPath.Replace('\', '\\')
    $escO = $outPath.Replace('\', '\\')
    @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": $id,
      "source": "$escS",
      "output": "$escO",
      "settings": {
        "speed": "Faster",
        "container": "Mkv",
        "rate_control": "Crf",
        "crf": 32.0,
        "filters": {},
        "audio": $audioJson
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
}

function Run-Job([string]$tag, [string]$jobPath) {
    $outF = Join-Path $work "$tag.out.txt"
    $errF = Join-Path $work "$tag.err.txt"
    cmd /c "`"$exe`" --headless `"$jobPath`"" 1> $outF 2> $errF
    $script:exitCode = $LASTEXITCODE
    (Get-Content $outF -ErrorAction SilentlyContinue) -join "`n"
}

Write-Host "== EssenCoder mux safety net test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

# --- source: tiny MP4 with video + audio ----------------------------------
$src = Join-Path $work 'src.mp4'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i sine=frequency=440:duration=3 -map 0:v -map 1:a -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac `"$src`""
Check ($LASTEXITCODE -eq 0) 'source built (video + audio)' "exit=$LASTEXITCODE"

# --- job A: mux blocked (Select asks for a stream the source lacks) -------
Write-Host "`n-- A: mux cannot write - the video must be kept with a warning"
$outA = Join-Path $work 'blocked-out.mkv'
$audio999 = '{"mode": "Select", "tracks": [{"stream_index": 999, "delay_ms": 0}]}'
[IO.File]::WriteAllText((Join-Path $work 'a.json'), (New-FallbackJob 921 $src $outA $audio999), $utf8NoBom)
$runA = Run-Job 'a' (Join-Path $work 'a.json')
Check ($script:exitCode -eq 0) 'A: job exit 0 (a mux failure is NOT an encode failure)' "exit=$script:exitCode"
Check ($runA -match 'FINAL ok=true') 'A: report says ok=true' ($runA -split "`n" | Select-String 'FINAL' | Out-String)
Check ($runA -match 'FINAL warning: the MKV mux failed') 'A: report carries the mux warning' ($runA -split "`n" | Select-String 'warning' | Out-String)
Check ($runA -match 'mux failed: the video is NOT lost') 'A: the keep message is on the job log' ($runA -split "`n" | Select-String 'kept' | Out-String)
Check ($runA -match 'chosen audio track 999 is not in the source') 'A: the mux builder refused the missing stream (the trigger)' ($runA -split "`n" | Select-String 'mux' | Out-String)
$kept = Join-Path $work 'blocked-out.video-only.webm'
Check (Test-Path $kept) 'A: the finished video was kept as blocked-out.video-only.webm' ''
if (Test-Path $kept) {
    $sz = (Get-Item $kept).Length
    Check ($sz -gt 10000) "A: kept video has real content ($sz bytes)" ''
    $probe = cmd /c "`"$ffprobe`" -v error -select_streams v:0 -show_entries stream=codec_name -of csv=p=0 `"$kept`" 2>&1"
    Check ($probe -match 'av1') 'A: the kept file is the AV1 encode' ($probe -join ' ')
}
Check (-not (Test-Path $outA)) 'A: no unusable MKV left at the output path' ''
$leftA = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($leftA.Count -eq 0) 'A: no mux/dv temp files left behind' ($leftA.Name -join ', ')

# --- job B: normal mux (the net stays out of the way) ----------------------
Write-Host "`n-- B: mux works - plain done, no warning anywhere"
$outB = Join-Path $work 'good-out.mkv'
$audioAll = '{"mode": "All", "tracks": []}'
[IO.File]::WriteAllText((Join-Path $work 'b.json'), (New-FallbackJob 922 $src $outB $audioAll), $utf8NoBom)
$runB = Run-Job 'b' (Join-Path $work 'b.json')
Check ($script:exitCode -eq 0) 'B: job ok' "exit=$script:exitCode"
Check ($runB -notmatch 'warning') 'B: no warning in the report' ($runB -split "`n" | Select-String 'warning' | Out-String)
Check (Test-Path $outB) 'B: the MKV exists' ''
$aud = @(cmd /c "`"$ffprobe`" -v error -select_streams a -show_entries stream=index -of csv=p=0 `"$outB`" 2>&1")
Check ($aud.Count -eq 1) 'B: the audio was muxed in' ($aud -join ' ')
Check (-not (Test-Path (Join-Path $work 'good-out.video-only.webm'))) 'B: no video-only file on the success path' ''

$leftB = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($leftB.Count -eq 0) 'no temp files left behind (both jobs)' ($leftB.Name -join ', ')

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
