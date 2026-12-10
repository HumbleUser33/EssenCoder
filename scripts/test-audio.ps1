# EssenCoder - Audio page end-to-end: the MKV mux honours the Audio page
# choices (every track / no audio / chosen tracks with per-track delay),
# WebM stays video-only, and an old job file without the "audio" key keeps
# the historic "copy everything" behaviour.
#
# Builds a tiny 4-stream source (video + 2 AAC audio + SRT subtitle) with
# the bundled ffmpeg, encodes it four times headless, and verifies the
# output streams with ffprobe (track counts + the delay as start_time).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-audio.ps1
#            -Keep   keep Test-samples\bench\audio-test for inspection
param([switch]$Keep)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\audio-test'
$fails = 0
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

# ffprobe one line per stream: "index,codec_type,start_time".
function Probe-Streams([string]$path) {
    $lines = cmd /c "`"$ffprobe`" -v error -show_entries stream=index,codec_type,start_time -of csv=p=0 `"$path`" 2>&1"
    @($lines | ForEach-Object {
        $p = $_ -split ','
        if ($p.Count -ge 2) {
            [pscustomobject]@{
                Index = [int]$p[0]
                Type = $p[1]
                Start = if ($p.Count -ge 3) { [double]$p[2] } else { 0.0 }
            }
        }
    })
}

# One-job job file; $audioJson is '' (legacy file) or the "audio" member.
function New-AudioJob([int]$id, [string]$outPath, [string]$container, [string]$audioJson) {
    $escS = $src.Replace('\', '\\')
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
        "container": "$container",
        "rate_control": "Crf",
        "crf": 32.0,
        "filters": {}$audioJson
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
}

# Run one headless job file; returns the captured stdout.
function Run-Job([string]$tag, [string]$jobPath) {
    $outF = Join-Path $work "$tag.out.txt"
    $errF = Join-Path $work "$tag.err.txt"
    cmd /c "`"$exe`" --headless `"$jobPath`"" 1> $outF 2> $errF
    $script:exitCode = $LASTEXITCODE
    (Get-Content $outF -ErrorAction SilentlyContinue) -join "`n"
}

Write-Host "== EssenCoder audio mux test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

# --- the source: 320x240 video + two AAC tracks + one SRT subtitle ------
Set-Content (Join-Path $work 'subs.srt') -Encoding ascii -Value @"
1
00:00:00,500 --> 00:00:02,500
EssenCoder audio test

"@
$src = Join-Path $work 'src.mkv'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i sine=frequency=440:duration=3 -f lavfi -i sine=frequency=880:duration=3 -i `"$(Join-Path $work 'subs.srt')`" -map 0:v -map 1:a -map 2:a -map 3:s -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -c:s srt `"$src`""
Check ($LASTEXITCODE -eq 0) 'test source built (video + 2 audio + sub)' "exit=$LASTEXITCODE"
$srcStreams = Probe-Streams $src
$srcAudio = @($srcStreams | Where-Object Type -eq 'audio')
$srcSubs = @($srcStreams | Where-Object Type -eq 'subtitle')
Check ($srcAudio.Count -eq 2 -and $srcSubs.Count -eq 1) 'source has audio 1+2 and a subtitle' ($srcStreams | Out-String)

# --- job A: legacy file (no "audio" key) = copy everything ---------------
Write-Host "`n-- A: legacy job, no audio setting"
$outA = Join-Path $work 'all.mkv'
[IO.File]::WriteAllText((Join-Path $work 'a.json'), (New-AudioJob 901 $outA 'Mkv' ''), $utf8NoBom)
$runA = Run-Job 'a' (Join-Path $work 'a.json')
Check ($script:exitCode -eq 0) 'A: job ok' "exit=$script:exitCode"
$st = Probe-Streams $outA
Check (@($st | Where-Object Type -eq 'audio').Count -eq 2) 'A: both audio tracks copied' ($st | Out-String)
Check (@($st | Where-Object Type -eq 'subtitle').Count -eq 1) 'A: subtitle kept' ($st | Out-String)

# --- job B: no audio ------------------------------------------------------
Write-Host "`n-- B: mode None"
$outB = Join-Path $work 'none.mkv'
$audioB = ', "audio": { "mode": "None", "tracks": [] }'
[IO.File]::WriteAllText((Join-Path $work 'b.json'), (New-AudioJob 902 $outB 'Mkv' $audioB), $utf8NoBom)
$runB = Run-Job 'b' (Join-Path $work 'b.json')
Check ($script:exitCode -eq 0) 'B: job ok' "exit=$script:exitCode"
$st = Probe-Streams $outB
Check (@($st | Where-Object Type -eq 'audio').Count -eq 0) 'B: no audio track in the MKV' ($st | Out-String)
Check (@($st | Where-Object Type -eq 'subtitle').Count -eq 1) 'B: subtitle still kept' ($st | Out-String)

# --- job C: selection with a per-track delay ------------------------------
# Track 1 +250 ms, track 2 untouched: the mux must mount the source twice
# and the 250 ms must land on that track's start_time.
Write-Host "`n-- C: Select track 1 (+250 ms) and track 2 (0 ms)"
$outC = Join-Path $work 'select.mkv'
$audioC = ', "audio": { "mode": "Select", "tracks": [ { "stream_index": 1, "delay_ms": 250 }, { "stream_index": 2, "delay_ms": 0 } ] }'
[IO.File]::WriteAllText((Join-Path $work 'c.json'), (New-AudioJob 903 $outC 'Mkv' $audioC), $utf8NoBom)
$runC = Run-Job 'c' (Join-Path $work 'c.json')
Check ($script:exitCode -eq 0) 'C: job ok' "exit=$script:exitCode"
Check ($runC -match '-itsoffset 0.250') 'C: mux command carries the delay' ($runC -split "`n" | Select-String 'muxing' | Out-String)
$st = Probe-Streams $outC
$audC = @($st | Where-Object Type -eq 'audio')
Check ($audC.Count -eq 2) 'C: exactly the two chosen tracks' ($st | Out-String)
Check (@($st | Where-Object Type -eq 'subtitle').Count -eq 1) 'C: subtitle kept' ($st | Out-String)
# Tracks come out in stream order: 1 (delayed) then 2 (as-is).
$delayed = @($audC | Where-Object { [Math]::Abs($_.Start - 0.25) -le 0.03 }).Count
$plain = @($audC | Where-Object { [Math]::Abs($_.Start) -le 0.03 }).Count
Check ($delayed -eq 1 -and $plain -eq 1) 'C: +250 ms lands on the right track (start_time 0.250 / 0.000)' ($audC | Out-String)

# --- job D: WebM cannot carry audio at all --------------------------------
Write-Host "`n-- D: WebM stays video-only whatever the Audio page says"
$outD = Join-Path $work 'webm-out.webm'
[IO.File]::WriteAllText((Join-Path $work 'd.json'), (New-AudioJob 904 $outD 'WebM' $audioC), $utf8NoBom)
$runD = Run-Job 'd' (Join-Path $work 'd.json')
Check ($script:exitCode -eq 0) 'D: job ok' "exit=$script:exitCode"
$st = Probe-Streams $outD
Check (@($st | Where-Object { $_.Type -ne 'video' }).Count -eq 0) 'D: video only in the WebM' ($st | Out-String)

# --- leftovers ------------------------------------------------------------
$leftover = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($leftover.Count -eq 0) 'no mux temp file left behind' ($leftover.Name -join ', ')

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
