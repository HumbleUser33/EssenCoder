# EssenCoder - Opus audio encode end-to-end: the Audio page "Encode to
# Opus" path run headless. A cold job encodes the chosen tracks with the
# StaxRip method (FLAC copy -> gain measurement -> libopus, the loudnorm and
# the downmix applied on the way in, all tracks cooking at the same time)
# beside the encoder and the mux mounts the finished file with the source's
# language, title and delay; a chosen track that already is Opus is copied,
# never re-encoded; the loudness lands near the -24 LUFS target; a second job
# with the same settings reuses the cached encode; the "Volume measure"
# choice is a real second reference (Official R128 measures with ebur128
# folded into the FLAC write and gets its own cache entry, the StaxRip
# reference keeps its cached file); the muxed Opus tracks carry the
# statistics tags MediaInfo reads for the bitrate (copies stay untouched);
# the WebM stays video-only.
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
            Type     = & $get 'codec_type'
            Codec    = & $get 'codec_name'
            Rate     = & $get 'sample_rate'
            Channels = & $get 'channels'
            Start    = $start
            Lang     = if ($b -match '(?m)^TAG:language=([^\r\n]*)$') { $Matches[1] } else { '' }
            Title    = if ($b -match '(?m)^TAG:title=([^\r\n]*)$') { $Matches[1] } else { '' }
            Stats    = if ($b -match '(?m)^TAG:_STATISTICS_TAGS=([^\r\n]*)$') { $Matches[1] } else { '' }
            Bps      = if ($b -match '(?m)^TAG:BPS=([^\r\n]*)$') { $Matches[1] } else { '' }
        }
    })
}

# The Opus settings of this test: Select tracks 1 (+17 ms), 3 (already
# Opus -> copy) and 4 (5.1), the re-encode on, everything else at the
# shipped defaults (auto bitrate, normalize -24 LUFS).
function Opus-AudioJson {
    ', "audio": { "mode": "Select", "tracks": [ { "stream_index": 1, "delay_ms": 17 }, { "stream_index": 3, "delay_ms": 0 }, { "stream_index": 4, "delay_ms": 0 } ], "opus": { "reencode": true } }'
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

# --- the source: 320x240 video + four audio tracks -----------------------
# Track 1 AAC eng with a title carrying "17ms", track 2 AAC fre (NOT chosen),
# track 3 already Opus jpn (chosen: must be copied, never re-encoded),
# track 4 AAC 5.1(side) spa - the channel layout of real 5.1 sources
# (TrueHD/DTS decode as side-surround), the case libopus rejects without
# the canonical layout argument.
$src = Join-Path $work 'src.mkv'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i sine=frequency=440:duration=3 -f lavfi -i sine=frequency=880:duration=3 -f lavfi -i sine=frequency=1320:duration=3 -f lavfi -i `"aevalsrc=0.4*sin(2*PI*330*t)|0.4*sin(2*PI*330*t)|0.3*sin(2*PI*990*t)|0.2*sin(2*PI*60*t)|0.3*sin(2*PI*1320*t)|0.3*sin(2*PI*1320*t):c=5.1(side):d=3`" -map 0:v -map 1:a -map 2:a -map 3:a -map 4:a -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a:0 aac -c:a:1 aac -c:a:2 libopus -b:a:2 96k -c:a:3 aac -b:a:3 320k -metadata:s:a:0 language=eng -metadata:s:a:0 title=Commentary-768Kbps-17ms -metadata:s:a:1 language=fre -metadata:s:a:2 language=jpn -metadata:s:a:3 language=spa `"$src`""
Check ($LASTEXITCODE -eq 0) 'test source built (AAC eng + AAC fre + Opus jpn + AAC 5.1 spa)' "exit=$LASTEXITCODE"
$srcStreams = Probe-StreamsFull $src
Check (@($srcStreams | Where-Object Codec -eq 'opus').Count -eq 1 -and @($srcStreams | Where-Object Codec -eq 'aac').Count -eq 3 -and @($srcStreams | Where-Object { $_.Codec -eq 'aac' -and $_.Channels -eq '6' }).Count -eq 1) 'source: tracks 1-2 AAC, track 3 Opus, track 4 AAC 6ch' ($srcStreams | Out-String)

# --- E: cold run - the audio pass encodes beside the video ----------------
Write-Host "`n-- E: cold job (FLAC -> gain -> libopus beside the video, then mount)"
$outE = Join-Path $work 'cold.mkv'
[IO.File]::WriteAllText((Join-Path $work 'e.json'), (New-AudioJob 911 $outE 'Mkv' (Opus-AudioJson)), $utf8NoBom)
$runE = Run-Job 'e' (Join-Path $work 'e.json')
Check ($script:exitCode -eq 0) 'E: job ok' "exit=$script:exitCode"
Check ($runE -match 'audio: encoding 2 track\(s\) to Opus beside the video') 'E: pass started for the two encodable tracks' ($runE -split "`n" | Select-String 'audio' | Out-String)
Check ($runE -match 'audio: 2 track\(s\) ready for the mux') 'E: finished files reported to the mux' ($runE -split "`n" | Select-String 'audio' | Out-String)
Check ($runE -match 'mux: 2 track\(s\) mounted from the finished Opus files') 'E: mux mounted the Opus files' ($runE -split "`n" | Select-String 'mux' | Out-String)
Check ($runE -notmatch 'reused from the Opus cache') 'E: cold run re-encodes (nothing reused)' ''
Check ($runE -match 'FINAL ok=true') 'E: FINAL ok=true' ''

$stE = Probe-StreamsFull $outE
$audE = @($stE | Where-Object Type -eq 'audio')
Check (@($stE | Where-Object Type -eq 'video').Count -eq 1) 'E: one video stream' ($stE | Out-String)
Check ($audE.Count -eq 3) 'E: exactly the three chosen audio tracks' ($stE | Out-String)
Check (@($audE | Where-Object Lang -eq 'fre').Count -eq 0) 'E: the unchosen fre track is gone' ($audE | Out-String)
Check (@($audE | Where-Object Codec -eq 'opus').Count -eq 3) 'E: all three audio tracks are Opus (2 encoded + 1 copied)' ($audE | Out-String)
Check (@($audE | Where-Object Rate -eq '48000').Count -eq 3) 'E: all three at the codec 48 kHz' ($audE | Out-String)
Check (@($audE | Where-Object { $_.Codec -eq 'opus' -and $_.Channels -eq '6' }).Count -eq 1) 'E: the 5.1(side) track came out 6-channel Opus' ($audE | Out-String)
$eng = @($audE | Where-Object Lang -eq 'eng')
$jpn = @($audE | Where-Object Lang -eq 'jpn')
$spa = @($audE | Where-Object Lang -eq 'spa')
Check ($eng.Count -eq 1 -and $jpn.Count -eq 1 -and $spa.Count -eq 1) 'E: languages carried over (eng + jpn + spa)' ($audE | Out-String)
Check ($eng[0].Title -match '768Kbps') 'E: track title carried over' "title=$($eng[0].Title)"
Check ([Math]::Abs($eng[0].Start - 0.017) -le 0.03) 'E: +17 ms delay lands on the Opus track (start_time 0.017)' ($audE | Out-String)
# The delay applied here is +17 ms, so the zero-delay check must be
# tighter than that (measured: untouched tracks land on exactly 0).
Check (@($audE | Where-Object { [Math]::Abs($_.Start) -lt 0.008 }).Count -eq 2) 'E: the untouched tracks keep start 0' ($audE | Out-String)
# MediaInfo shows a Matroska Opus track's bitrate / stream size only
# through mkvmerge's statistics tags (measured 2026-12-14): the mux must
# write them from the ffprobe over each finished cache file...
foreach ($lang in 'eng', 'spa') {
    $t = @($audE | Where-Object Lang -eq $lang)[0]
    Check ($t.Stats -match 'BPS .*NUMBER_OF_FRAMES NUMBER_OF_BYTES') "E: $lang track has the statistics tag set" "stats=$($t.Stats)"
    Check ($t.Bps -match '^\d+$' -and [double]$t.Bps -gt 50000) "E: $lang track carries a measured BPS" "bps=$($t.Bps)"
}
# ... and never fabricate one on the track that was only copied (its
# ffmpeg-made source file has no statistics tags of its own).
Check ($jpn[0].Stats -eq '' -and $jpn[0].Bps -eq '') 'E: the copied Opus track keeps its tagless source' "stats=$($jpn[0].Stats) bps=$($jpn[0].Bps)"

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
Check ($stamps.Count -eq 2) 'E: two Opus tracks cached in data/opuscache' "count=$($stamps.Count)"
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
Check ($runF -match 'audio: 2 track\(s\) reused from the Opus cache') 'F: cached encode reused' ($runF -split "`n" | Select-String 'audio' | Out-String)
Check ($runF -match 'mux: 2 track\(s\) mounted from the finished Opus files') 'F: warm mux mounts the cached files' ($runF -split "`n" | Select-String 'mux' | Out-String)
$stF = Probe-StreamsFull $outF2
$audF = @($stF | Where-Object Type -eq 'audio')
Check ($audF.Count -eq 3 -and @($audF | Where-Object { $_.Codec -eq 'opus' -and $_.Channels -eq '6' }).Count -eq 1) 'F: warm output carries the same three tracks' ($stF | Out-String)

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
Check ($stamps2.Count -eq 2) 'G: the WebM job encoded no audio at all' "count=$($stamps2.Count)"

# --- H: the loudness reference, and both tracks at once -------------------
# The Audio page's "Volume measure" choice: `StaxRip` (the default, ffmpeg's
# own loudnorm numbers, a separate measurement pass over the FLAC) vs
# `OfficialR128` (the ebur128 scanner, folded into the FLAC write - no
# measurement pass at all). Each option gets its own cache entry.
Write-Host "`n-- H: official R128 reference (measurement folded into the FLAC write)"

function Measure-OfficialLufs([string]$path, [string]$map) {
    $txt = (cmd /c "`"$ffmpeg`" -hide_banner -i `"$path`" -map $map -af ebur128=peak=true:framelog=quiet -f null NUL 2>&1") -join "`n"
    # Greedy prefix: the LAST summary is the one for the whole stream, and
    # the number sits under its "Integrated loudness:" sub-heading.
    if ($txt -match '(?s).*Integrated loudness:\s+I:\s*(-?[\d.]+)') { return [double]$Matches[1] }
    $null
}

$opusTrack1 = ', "audio": { "mode": "Select", "tracks": [ { "stream_index": 1, "delay_ms": 0 } ], "opus": { "reencode": true'
$jsonH1 = $opusTrack1 + ', "measure": "OfficialR128" } }'
$outH1 = Join-Path $work 'official.mkv'
[IO.File]::WriteAllText((Join-Path $work 'h1.json'), (New-AudioJob 914 $outH1 'Mkv' $jsonH1), $utf8NoBom)
$runH1 = Run-Job 'h1' (Join-Path $work 'h1.json')
Check ($script:exitCode -eq 0) 'H1: official-referenced job ok' "exit=$script:exitCode"
$linesH1 = $runH1 -split "`n"
Check (($linesH1 | Where-Object { $_ -match 'audio: track 1 FLAC' }).Count -eq 1) 'H1: the FLAC write ran' ($linesH1 | Select-String 'audio' | Out-String)
Check ($runH1 -match 'gain measured with the FLAC write \(ebur128\)') 'H1: the measure rode on the FLAC write (no extra pass)' ($linesH1 | Select-String 'audio' | Out-String)
Check ($runH1 -notmatch 'gain measured in') 'H1: no separate gain pass ran at all' ($linesH1 | Select-String 'audio' | Out-String)
Check ($runH1 -match 'audio: track 1 Opus written') 'H1: the Opus encode ran' ($linesH1 | Select-String 'audio' | Out-String)
Check ($runH1 -notmatch 'reused from the Opus cache') 'H1: the other reference is never served' ($linesH1 | Select-String 'audio' | Out-String)
$off = Measure-OfficialLufs $outH1 '0:a:0'
Check ($null -ne $off -and [Math]::Abs($off + 24.0) -le 1.5) "H1: at the target BY THE OFFICIAL METER (measured $off LUFS)" ''

# H2: the same track with the shipped reference is still the E entry - the
# two references sit side by side in the cache, never over each other.
$jsonH2 = $opusTrack1 + ' } }'
$outH2 = Join-Path $work 'staxrip-again.mkv'
[IO.File]::WriteAllText((Join-Path $work 'h2.json'), (New-AudioJob 915 $outH2 'Mkv' $jsonH2), $utf8NoBom)
$runH2 = Run-Job 'h2' (Join-Path $work 'h2.json')
Check ($script:exitCode -eq 0) 'H2: default-referenced job ok' "exit=$script:exitCode"
Check ($runH2 -match 'audio: 1 track\(s\) reused from the Opus cache') 'H2: the default reference reuses E encode (no re-encode)' ($runH2 -split "`n" | Select-String 'audio' | Out-String)
# (the pass always announces itself; what must be absent is the stage lines)
Check ($runH2 -notmatch 'track \d+ FLAC') 'H2: no stage ran at all for the reused track' ($runH2 -split "`n" | Select-String 'audio' | Out-String)

# H3: the official option answers from its own entry too.
$outH3 = Join-Path $work 'official-again.mkv'
[IO.File]::WriteAllText((Join-Path $work 'h3.json'), (New-AudioJob 916 $outH3 'Mkv' $jsonH1), $utf8NoBom)
$runH3 = Run-Job 'h3' (Join-Path $work 'h3.json')
Check ($runH3 -match 'audio: 1 track\(s\) reused from the Opus cache') 'H3: the official entry is cached too' ($runH3 -split "`n" | Select-String 'audio' | Out-String)
$stampsH = @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue |
    Where-Object { (Get-Content $_.FullName -Raw) -match 'audio-encode-test' })
Check ($stampsH.Count -eq 3) 'H: three cache entries (E x2 default + 1 official)' "count=$($stampsH.Count)"

# H4: the cold E run had two tracks to encode and cooked them at the same
# time: with the old sequential pass, every line of track 1 would come
# before track 4's first one.
$linesE = (Get-Content (Join-Path $work 'e.out.txt') -ErrorAction SilentlyContinue)
$iTrack4Flac = [Array]::IndexOf($linesE, ($linesE | Where-Object { $_ -match 'audio: track 4 FLAC' } | Select-Object -First 1))
$iTrack1Opus = [Array]::IndexOf($linesE, ($linesE | Where-Object { $_ -match 'audio: track 1 Opus written' } | Select-Object -First 1))
Check ($iTrack4Flac -ge 0 -and $iTrack1Opus -ge 0 -and $iTrack4Flac -lt $iTrack1Opus) 'H4: the tracks overlap (track 4 while track 1 still encodes)' "track4flac=$iTrack4Flac track1opus=$iTrack1Opus"
# Every stage records its own duration: that is what diagnoses a slow field
# machine without a repro.
Check (@($linesE | Where-Object { $_ -match 'audio: track \d+ (FLAC|gain measured|Opus written).* in \d+(\.\d+)? s' }).Count -ge 5) 'H4: every audio stage logs its duration' (($linesE | Select-String 'audio: track') -join ' | ')

# The reference gap on this synthetic 5.1 track, for the record only (real
# surrounds differ by 2.7 LU, synthetic tones less).
$staxOff = Measure-OfficialLufs $outE '0:a:0'
Write-Host "  (info) E track measured by the official meter: $staxOff LUFS / by loudnorm: -24 (its own reference)"

# --- leftovers -------------------------------------------------------------
$leftover = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($leftover.Count -eq 0) 'no mux temp file left behind' ($leftover.Name -join ', ')

Clear-TestOpusCache
if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
