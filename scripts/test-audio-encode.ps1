# EssenCoder - Opus audio encode end-to-end: the Audio page "Encode to
# Opus" path run headless. A cold job encodes the chosen AAC track with
# the StaxRip method (find gain -> FLAC -> libopus) beside the encoder and
# the mux mounts the finished file with the source's language, title and
# delay; a chosen track that already is Opus is copied, never re-encoded;
# the loudness lands near the -24 LUFS target; a second job with the same
# settings reuses the cached encode; the WebM stays video-only.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-audio-encode.ps1
#            -Keep   keep Test-samples\bench\audio-encode-test for inspection
param([switch]$Keep)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\audio-encode-test'
$cache = Join-Path $root 'target\debug\data\opuscache'
$fails = 0
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

# Remove only THIS test's cache entries (the stamp names the source): the
# cold run must be cold without wiping other cached tracks.
function Clear-TestOpusCache {
    if (-not (Test-Path $cache)) { return }
    @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue) | ForEach-Object {
        if ((Get-Content $_.FullName -Raw) -match 'audio-encode-test') {
            Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue
            $data = Join-Path $cache ($_.Name -replace '\.json$', '')
            Remove-Item $data -Force -ErrorAction SilentlyContinue
        }
    }
}

# ffprobe one object per stream: type, codec, sample rate, start_time and
# the language/title tags.
function Probe-StreamsFull([string]$path) {
    $txt = (cmd /c "`"$ffprobe`" -v error -show_streams `"$path`" 2>&1") -join "`n"
    @(($txt -split '\[STREAM\]') | Select-Object -Skip 1 | ForEach-Object {
        $b = $_
        $get = { param($k)
            if ($b -match "(?m)^$k=([^\r\n]*)`$") { $Matches[1] } else { '' } }
        $sRaw = & $get 'start_time'
        if ($sRaw -notmatch '^-?[\d.]+$') { $sRaw = '0' }
        $start = [double]$sRaw
        [pscustomobject]@{
            Type  = & $get 'codec_type'
            Codec = & $get 'codec_name'
            Rate  = & $get 'sample_rate'
            Start = $start
            Lang  = if ($b -match '(?m)^TAG:language=([^\r\n]*)$') { $Matches[1] } else { '' }
            Title = if ($b -match '(?m)^TAG:title=([^\r\n]*)$') { $Matches[1] } else { '' }
        }
    })
}

# The Opus settings of this test: Select tracks 1 (+17 ms) and 3, the
# re-encode on, everything else at the shipped defaults (auto bitrate,
# normalize -24 LUFS).
function Opus-AudioJson {
    ', "audio": { "mode": "Select", "tracks": [ { "stream_index": 1, "delay_ms": 17 }, { "stream_index": 3, "delay_ms": 0 } ], "opus": { "reencode": true } }'
}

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

function Run-Job([string]$tag, [string]$jobPath) {
    $outF = Join-Path $work "$tag.out.txt"
    $errF = Join-Path $work "$tag.err.txt"
    cmd /c "`"$exe`" --headless `"$jobPath`"" 1> $outF 2> $errF
    $script:exitCode = $LASTEXITCODE
    (Get-Content $outF -ErrorAction SilentlyContinue) -join "`n"
}

Write-Host "== EssenCoder Opus audio encode test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null
Clear-TestOpusCache

# --- the source: 320x240 video + three audio tracks ----------------------
# Track 1 AAC eng with a title carrying "17ms", track 2 AAC fre (NOT chosen),
# track 3 already Opus jpn (chosen: must be copied, never re-encoded).
$src = Join-Path $work 'src.mkv'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i sine=frequency=440:duration=3 -f lavfi -i sine=frequency=880:duration=3 -f lavfi -i sine=frequency=1320:duration=3 -map 0:v -map 1:a -map 2:a -map 3:a -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a:0 aac -c:a:1 aac -c:a:2 libopus -b:a:2 96k -metadata:s:a:0 language=eng -metadata:s:a:0 title=Commentary-768Kbps-17ms -metadata:s:a:1 language=fre -metadata:s:a:2 language=jpn `"$src`""
Check ($LASTEXITCODE -eq 0) 'test source built (AAC eng + AAC fre + Opus jpn)' "exit=$LASTEXITCODE"
$srcStreams = Probe-StreamsFull $src
Check (@($srcStreams | Where-Object Codec -eq 'opus').Count -eq 1 -and @($srcStreams | Where-Object Codec -eq 'aac').Count -eq 2) 'source: tracks 1-2 AAC, track 3 Opus' ($srcStreams | Out-String)

# --- E: cold run - the audio pass encodes beside the video ----------------
Write-Host "`n-- E: cold job (find gain -> FLAC -> libopus, then mount)"
$outE = Join-Path $work 'cold.mkv'
[IO.File]::WriteAllText((Join-Path $work 'e.json'), (New-AudioJob 911 $outE 'Mkv' (Opus-AudioJson)), $utf8NoBom)
$runE = Run-Job 'e' (Join-Path $work 'e.json')
Check ($script:exitCode -eq 0) 'E: job ok' "exit=$script:exitCode"
Check ($runE -match 'audio: encoding 1 track\(s\) to Opus beside the video') 'E: pass started for the one encodable track' ($runE -split "`n" | Select-String 'audio' | Out-String)
Check ($runE -match 'audio: 1 track\(s\) ready for the mux') 'E: finished file reported to the mux' ($runE -split "`n" | Select-String 'audio' | Out-String)
Check ($runE -match 'mux: 1 track\(s\) mounted from the finished Opus files') 'E: mux mounted the Opus file' ($runE -split "`n" | Select-String 'mux' | Out-String)
Check ($runE -notmatch 'reused from the Opus cache') 'E: cold run re-encodes (nothing reused)' ''
Check ($runE -match 'FINAL ok=true') 'E: FINAL ok=true' ''

$stE = Probe-StreamsFull $outE
$audE = @($stE | Where-Object Type -eq 'audio')
Check (@($stE | Where-Object Type -eq 'video').Count -eq 1) 'E: one video stream' ($stE | Out-String)
Check ($audE.Count -eq 2) 'E: exactly the two chosen audio tracks' ($stE | Out-String)
Check (@($audE | Where-Object Lang -eq 'fre').Count -eq 0) 'E: the unchosen fre track is gone' ($audE | Out-String)
Check (@($audE | Where-Object Codec -eq 'opus').Count -eq 2) 'E: both audio tracks are Opus (encoded + copied)' ($audE | Out-String)
Check (@($audE | Where-Object Rate -eq '48000').Count -eq 2) 'E: both at the codec 48 kHz' ($audE | Out-String)
$eng = @($audE | Where-Object Lang -eq 'eng')
$jpn = @($audE | Where-Object Lang -eq 'jpn')
Check ($eng.Count -eq 1 -and $jpn.Count -eq 1) 'E: language carried over (eng + jpn)' ($audE | Out-String)
Check ($eng[0].Title -match '768Kbps') 'E: track title carried over' "title=$($eng[0].Title)"
Check ([Math]::Abs($eng[0].Start - 0.017) -le 0.03) 'E: +17 ms delay lands on the Opus track (start_time 0.017)' ($audE | Out-String)
Check ([Math]::Abs($jpn[0].Start) -le 0.03) 'E: the copied track keeps start 0' ($audE | Out-String)

# Loudness of the re-encoded track (a:0, the first mapped audio): the
# two-pass loudnorm should sit near the -24 LUFS target.
$lufsTxt = (cmd /c "`"$ffmpeg`" -hide_banner -i `"$outE`" -map 0:a:0 -af loudnorm=print_format=summary -f null NUL 2>&1") -join "`n"
if ($lufsTxt -match 'Input Integrated:\s*(-?[\d.]+)') {
    $i = [double]$Matches[1]
    Check ([Math]::Abs($i + 24.0) -le 1.5) "E: loudness normalized (measured $i LUFS, target -24)" ""
} else {
    Check $false 'E: loudness measurable on the re-encoded track' $lufsTxt
}

# Cache accounting: exactly one entry for this source, no intermediate.
$stamps = @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue |
    Where-Object { (Get-Content $_.FullName -Raw) -match 'audio-encode-test' })
Check ($stamps.Count -eq 1) 'E: one Opus track cached in data/opuscache' "count=$($stamps.Count)"
$flacLeft = @(Get-ChildItem $cache -Filter '*.flac' -ErrorAction SilentlyContinue)
Check ($flacLeft.Count -eq 0) 'E: no FLAC intermediate left in the cache' ($flacLeft.Name -join ', ')
$tmpLeft = @(Get-ChildItem $cache -Filter '*.tmp-*' -ErrorAction SilentlyContinue)
Check ($tmpLeft.Count -eq 0) 'E: no staged leftover in the cache' ($tmpLeft.Name -join ', ')

# --- F: warm run - same settings, the cache answers ------------------------
Write-Host "`n-- F: warm job (same settings, cached encode)"
$outF2 = Join-Path $work 'warm.mkv'
[IO.File]::WriteAllText((Join-Path $work 'f.json'), (New-AudioJob 912 $outF2 'Mkv' (Opus-AudioJson)), $utf8NoBom)
$runF = Run-Job 'f' (Join-Path $work 'f.json')
Check ($script:exitCode -eq 0) 'F: job ok' "exit=$script:exitCode"
Check ($runF -match 'audio: 1 track\(s\) reused from the Opus cache') 'F: cached encode reused' ($runF -split "`n" | Select-String 'audio' | Out-String)
Check ($runF -match 'mux: 1 track\(s\) mounted from the finished Opus files') 'F: warm mux mounts the cached file' ($runF -split "`n" | Select-String 'mux' | Out-String)
$stF = Probe-StreamsFull $outF2
$audF = @($stF | Where-Object Type -eq 'audio')
Check ($audF.Count -eq 2 -and @($audF | Where-Object Lang -eq 'eng').Count -eq 1) 'F: warm output carries the same two tracks' ($stF | Out-String)

# --- G: WebM cannot carry audio, whatever the Audio page says -------------
Write-Host "`n-- G: WebM stays video-only"
$outG = Join-Path $work 'webm-out.webm'
[IO.File]::WriteAllText((Join-Path $work 'g.json'), (New-AudioJob 913 $outG 'WebM' (Opus-AudioJson)), $utf8NoBom)
$runG = Run-Job 'g' (Join-Path $work 'g.json')
Check ($script:exitCode -eq 0) 'G: job ok' "exit=$script:exitCode"
$stG = Probe-StreamsFull $outG
Check (@($stG | Where-Object { $_.Type -ne 'video' }).Count -eq 0) 'G: video only in the WebM' ($stG | Out-String)
$stamps2 = @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue |
    Where-Object { (Get-Content $_.FullName -Raw) -match 'audio-encode-test' })
Check ($stamps2.Count -eq 1) 'G: the WebM job encoded no audio at all' "count=$($stamps2.Count)"

# --- leftovers -------------------------------------------------------------
$leftover = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($leftover.Count -eq 0) 'no mux temp file left behind' ($leftover.Name -join ', ')

Clear-TestOpusCache
if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
