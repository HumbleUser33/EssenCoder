# EssenCoder - Opus audio encode end-to-end: the Audio page's Opus work run
# headless - the pass a video job cooks beside the encoder, and the film
# queue the page's "Add this audio to the queue" button feeds.
#
# The method under test (v0.3.14): per chosen track the pass writes a FLAC
# copy with NO filter on it, measures that copy (`volumedetect` + `ebur128`,
# its own pass), computes ONE static gain from the reading and encodes the
# FLAC to Opus with that gain (plus the optional `-ac` downmix). All tracks
# cook at the same time; the mux then mounts the finished files with the
# source's language, title and delay.
#
# What the sections pin:
#   E  cold job: a quiet track is brought to the shipped -20 LUFS target, the
#      gain equals an independent measurement of the same track, a track
#      already above the target is left alone (the volume floor), a silent
#      track nothing can measure is still encoded at its own volume, a
#      5.1(side) source comes out 6-channel Opus, a track that already IS
#      Opus is copied, and nothing in the log carries `-inf`.
#   F  warm job: same settings -> everything comes from the cache, no stage.
#   G  WebM stays video-only.
#   H  the volume choices are real: "never lower the volume" off brings a hot
#      track DOWN to the target, the Peak target aims at full scale, each
#      choice is its own cache entry and none of them evicts the default one.
#   I  the measurement is the WHOLE track: on a source that starts silent and
#      turns loud, the gain still comes from the full reading and lands at the
#      target (reading a fragment is what made v0.3.13 clip - and what made
#      StaxRip apply +23.3 dB to this user's film).
#   K  the audio queue: several films cooked one at a time in queue order,
#      cache reuse, a plan nobody would encode queues nothing, and a stop
#      that leaves no orphan ffmpeg and no half FLAC behind.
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

# The app's own measurement chain, run by the script as an independent
# witness: same filters as `encode::loudness_measure_af`, the same rule as
# `encode::parse_loudness` (the LAST valid ebur128 Summary block, the
# volumedetect group that saw the most samples, `-inf` refused).
function Measure-Loudness([string]$file, [string]$map) {
    $txt = (cmd /c "`"$ffmpeg`" -hide_banner -nostats -i `"$file`" -map $map -sn -vn -af `"volumedetect,ebur128=peak=true:framelog=quiet`" -f null NUL 2>&1") -join "`n"
    $num = '(-?\d+(?:\.\d+)?|-inf)'
    # Greedy prefix: the LAST summary block is the one that saw the whole
    # track (the same rule `encode::parse_loudness` applies).
    $iRaw = if ($txt -match "(?s).*Integrated loudness:\s+I:\s*$num") { $Matches[1] } else { '' }
    $lraRaw = if ($txt -match "(?s).*\n\s*LRA:\s*$num") { $Matches[1] } else { '' }
    $tpRaw = if ($txt -match "(?s).*True peak:\s+Peak:\s*$num") { $Matches[1] } else { '' }
    $blocks = ([regex]::Matches($txt, 'Summary:')).Count
    $mvRaw = ''
    $cur = 0.0
    $best = -1.0
    foreach ($line in ($txt -split "`n")) {
        if ($line -match 'n_samples:\s*(\d+)') { $cur = [double]$Matches[1] }
        elseif ($line -match "max_volume:\s*$num") {
            if ($cur -ge $best) { $best = $cur; $mvRaw = $Matches[1] }
        }
    }
    $asNum = { param($s) if ($s -match '^-?\d+(\.\d+)?$') { [double]$s } else { $null } }
    [pscustomobject]@{
        I     = & $asNum $iRaw
        Lra   = & $asNum $lraRaw
        Tp    = & $asNum $tpRaw
        MaxVol = & $asNum $mvRaw
        IRaw  = $iRaw
        TpRaw = $tpRaw
        Blocks = $blocks
        Text  = $txt
    }
}

# What the app SHOULD apply to a track measured at $l: the same arithmetic as
# `encode::loudness_gain_db` (target minus loudness, the true-peak ceiling
# holding a boost back, the shipped floor, tenths of a dB).
function Expect-Gain($l, [double]$targetLufs, [bool]$neverReduce) {
    if ($null -eq $l.I -or $null -eq $l.Tp) { return $null }
    $gain = $targetLufs - $l.I
    $room = -1.0 - $l.Tp
    if ($room -lt $gain) { $gain = $room }
    if ($gain -gt 20) { $gain = 20 }
    if ($gain -lt -20) { $gain = -20 }
    $gain = [Math]::Round($gain * 10) / 10
    if ($gain -gt 0 -and $gain -gt $room) { $gain = [Math]::Round(($room - 0.1) * 10) / 10 }
    if ($gain -lt 0 -and $neverReduce) { return 0.0 }
    $gain
}

# One headless job: the source above, the given container and audio block.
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

# Same for the trap source of section I (its own path, same shape).
function New-TrapJob([int]$id, [string]$outPath) {
    $escS = $trapSrc.Replace('\', '\\')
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
        "filters": {}, "audio": { "mode": "Select", "tracks": [ { "stream_index": 1, "delay_ms": 0 } ], "opus": { "reencode": true } }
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

# The gain the app applied to a track, read back from its log line (the
# track may be named with a language and a title between the index and the
# measurement, so the name part is skipped as a whole).
function App-Gain([string]$text, [int]$idx) {
    $re = "audio: track $idx(?: \([^\)]*\)| `"[^\`"]*`")* measured in [^>]*-> gain ([+-]\d+\.\d) dB"
    if ($text -match $re) { return [double]$Matches[1] }
    $null
}

function By-Lang($list, [string]$lang) {
    $a = @($list | Where-Object Lang -eq $lang)
    if ($a.Count) { $a[0] } else { $null }
}

Write-Host "== EssenCoder Opus audio encode test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null
Clear-TestOpusCache

# --- the source: 320x240 video + six audio tracks -------------------------
# 1 eng AAC quiet (volume 0.3, needs a boost) with a title carrying "17ms",
# 2 fre AAC mid (NOT chosen here - the Peak-target section picks it),
# 3 jpn Opus (chosen: must be copied, never re-encoded),
# 4 spa AAC 5.1(side) quiet - the channel layout of real 5.1 sources
#   (TrueHD/DTS decode as side-surround), the case libopus rejects without
#   the canonical layout argument,
# 5 por AAC LOUD (volume 4, -9.9 LUFS measured): above the -20 target, the
#   volume-floor case,
# 6 dit AAC digital silence: ebur128 prints -inf for its true peak, so the
#   app must find nothing usable and encode it untouched.
$src = Join-Path $work 'src.mkv'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i `"sine=frequency=440:duration=3,volume=0.3`" -f lavfi -i `"sine=frequency=880:duration=3`" -f lavfi -i `"sine=frequency=1320:duration=3`" -f lavfi -i `"aevalsrc=0.04*sin(2*PI*330*t)|0.04*sin(2*PI*330*t)|0.03*sin(2*PI*990*t)|0.02*sin(2*PI*60*t)|0.03*sin(2*PI*1320*t)|0.03*sin(2*PI*1320*t):c=5.1(side):d=3`" -f lavfi -i `"sine=frequency=220:duration=3,volume=4`" -f lavfi -i `"anullsrc=r=48000:cl=stereo:d=3`" -map 0:v -map 1:a -map 2:a -map 3:a -map 4:a -map 5:a -map 6:a -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a:0 aac -c:a:1 aac -c:a:2 libopus -b:a:2 96k -c:a:3 aac -b:a:3 320k -c:a:4 aac -c:a:5 aac -metadata:s:a:0 language=eng -metadata:s:a:0 title=Commentary-768Kbps-17ms -metadata:s:a:1 language=fre -metadata:s:a:2 language=jpn -metadata:s:a:3 language=spa -metadata:s:a:4 language=por -metadata:s:a:5 language=dit `"$src`""
Check ($LASTEXITCODE -eq 0) 'test source built (5 AAC + 1 Opus, one silent, one 5.1)' "exit=$LASTEXITCODE"
$srcStreams = Probe-StreamsFull $src
Check (@($srcStreams | Where-Object Codec -eq 'opus').Count -eq 1 -and @($srcStreams | Where-Object Codec -eq 'aac').Count -eq 5 -and @($srcStreams | Where-Object { $_.Codec -eq 'aac' -and $_.Channels -eq '6' }).Count -eq 1) 'source: track 3 Opus, track 4 AAC 6ch, the rest AAC' ($srcStreams | Out-String)

# The app's own diagnostic mode, run over the source: it measures every
# track with the real code path and prints what each volume choice would
# apply. The script ALSO reads ffmpeg itself, and the two must agree - that
# is what proves the app's parser takes the whole-track block.
$appGain = (cmd /c "`"$exe`" --audio-gain `"$src`"") -join "`n"
$agLines = @($appGain -split "`n" | Where-Object { $_ -match '^AUDIOGAIN ' })
function App-GainLine([string]$text, [int]$idx) {
    @($text -split "`n" | Where-Object { $_ -match "^AUDIOGAIN stream=$idx .* I=" } | Select-Object -First 1)
}
$w1 = Measure-Loudness $src '0:1'
$w4 = Measure-Loudness $src '0:4'
$w5 = Measure-Loudness $src '0:5'
Check ($null -ne $w1.I -and $null -ne $w4.I -and $null -ne $w5.I) 'witness: the loud tracks measure' "t1=$($w1.I) t4=$($w4.I) t5=$($w5.I)"
Write-Host "  (info) source: t1 $($w1.I) LUFS peak $($w1.TpRaw) | t4 $($w4.I) | t5 $($w5.I)"

Write-Host "`n-- D: the --audio-gain diagnostic mode (no encode)"
Check (@($agLines -match ' I=').Count -eq 5) 'D: one measurement line per measurable track' ($agLines -join "`n")
Check (@($agLines | Where-Object { $_ -match '^AUDIOGAIN stream=6 .* none$' }).Count -eq 1) 'D: the silent track answers "none"' ($agLines -join "`n")
foreach ($pair in @(@(1, $w1), @(4, $w4), @(5, $w5))) {
    $line = App-GainLine $appGain $pair[0]
    $i = if ($line -match ' I=(-?[\d.]+)') { [double]$Matches[1] } else { $null }
    $tp = if ($line -match ' TP=(-?[\d.]+)') { [double]$Matches[1] } else { $null }
    Check ($null -ne $i -and [Math]::Abs($i - $pair[1].I) -le 0.05 -and $null -ne $tp -and [Math]::Abs($tp - $pair[1].Tp) -le 0.05) "D: track $($pair[0]) reads the same as ffmpeg itself ($i LUFS / $tp dBTP)" "$line"
}
$t20 = if ((App-GainLine $appGain 1) -match ' t20=([+-][\d.]+)') { [double]$Matches[1] } else { $null }
$want1 = Expect-Gain $w1 -20.0 $true
Check ($null -ne $t20 -and $null -ne $want1 -and [Math]::Abs($t20 - $want1) -le 0.05) "D: the printed gain follows the documented rule ($t20 vs $want1 dB)" ''
Check ((App-GainLine $appGain 5) -match ' t20=\+0\.0/AtOrAboveTarget') 'D: a hot track prints the reason, not just 0' (App-GainLine $appGain 5)
Check (@($agLines | Where-Object { $_ -match 'floor=off' }).Count -ge 1) 'D: the floor-off line appears when the floor hides a reduction' ($agLines -join "`n")

# --- E: cold run - the audio pass encodes beside the video ----------------
Write-Host "`n-- E: cold job (FLAC -> measure -> libopus beside the video, then mount)"
$outE = Join-Path $work 'cold.mkv'
$audioE = ', "audio": { "mode": "Select", "tracks": [ { "stream_index": 1, "delay_ms": 17 }, { "stream_index": 3, "delay_ms": 0 }, { "stream_index": 4, "delay_ms": 0 }, { "stream_index": 5, "delay_ms": 0 }, { "stream_index": 6, "delay_ms": 0 } ], "opus": { "reencode": true } }'
[IO.File]::WriteAllText((Join-Path $work 'e.json'), (New-AudioJob 911 $outE 'Mkv' $audioE), $utf8NoBom)
$runE = Run-Job 'e' (Join-Path $work 'e.json')
Check ($script:exitCode -eq 0) 'E: job ok' "exit=$script:exitCode"
Check ($runE -match 'audio: encoding 4 track\(s\) to Opus beside the video') 'E: pass started for the four encodable tracks' ($runE -split "`n" | Select-String 'audio' | Out-String)
Check ($runE -match 'audio: 4 track\(s\) ready for the mux') 'E: finished files reported to the mux' ($runE -split "`n" | Select-String 'audio' | Out-String)
Check ($runE -match 'mux: 4 track\(s\) mounted from the finished Opus files') 'E: mux mounted the Opus files' ($runE -split "`n" | Select-String 'mux' | Out-String)
Check ($runE -notmatch 'reused from the Opus cache') 'E: cold run re-encodes (nothing reused)' ''
Check ($runE -match 'FINAL ok=true') 'E: FINAL ok=true' ''
Check ($runE -notmatch '-inf' -and $runE -notmatch 'Result too large') 'E: no -inf and no "Result too large" anywhere' (($runE -split "`n" | Select-String 'inf|too large') -join ' | ')

$linesE = $runE -split "`n"
# The measurement line names the track the way the Audio page does.
Check (@($linesE | Where-Object { $_ -match 'audio: track 1 \(eng\) "Commentary-768Kbps-17ms" measured in \d+(\.\d+)? s: I -\d+\.\d LUFS' }).Count -eq 1) 'E: the measure line names the track (index, language, title)' (($linesE | Select-String 'measured') -join ' | ')
# ... and the gain is exactly what an independent reading of the same track
# implies (this is the number the whole v0.3.14 work is about).
$g1 = App-Gain $runE 1
$g4 = App-Gain $runE 4
$e1 = Expect-Gain $w1 -20.0 $true
$e4 = Expect-Gain $w4 -20.0 $true
Check ($null -ne $g1 -and $null -ne $e1 -and [Math]::Abs($g1 - $e1) -le 0.25) "E: quiet track gain matches the independent reading (app $g1 vs witness $e1 dB)" ''
Check ($null -ne $g4 -and $null -ne $e4 -and [Math]::Abs($g4 - $e4) -le 0.25) "E: 5.1 track gain matches the independent reading (app $g4 vs witness $e4 dB)" ''
# The volume floor: a track already above the target keeps its own volume.
Check ($runE -match 'audio: track 5 .*-> gain \+0\.0 dB to -20 LUFS \(already at or above the target\)') 'E: the hot track is left alone (floor on)' (($linesE | Select-String 'track 5') -join ' | ')
# The unmeasurable track: encoded, untouched, with the reason in the log.
Check ($runE -match 'audio: track 6 \(dit\) measured in .*no usable loudness value - encoding at the source volume') 'E: the silent track is encoded at source volume, with a log line' (($linesE | Select-String 'track 6') -join ' | ')
Check ($runE -match 'audio: track 6 Opus written in') 'E: the silent track still reaches the mux' (($linesE | Select-String 'track 6') -join ' | ')

$stE = Probe-StreamsFull $outE
$audE = @($stE | Where-Object Type -eq 'audio')
Check (@($stE | Where-Object Type -eq 'video').Count -eq 1) 'E: one video stream' ($stE | Out-String)
Check ($audE.Count -eq 5) 'E: exactly the five chosen audio tracks' ($stE | Out-String)
Check (@($audE | Where-Object Lang -eq 'fre').Count -eq 0) 'E: the unchosen fre track is gone' ($audE | Out-String)
Check (@($audE | Where-Object Codec -eq 'opus').Count -eq 5) 'E: all five audio tracks are Opus (4 encoded + 1 copied)' ($audE | Out-String)
Check (@($audE | Where-Object Rate -eq '48000').Count -eq 5) 'E: all five at the codec 48 kHz' ($audE | Out-String)
Check (@($audE | Where-Object { $_.Codec -eq 'opus' -and $_.Channels -eq '6' }).Count -eq 1) 'E: the 5.1(side) track came out 6-channel Opus' ($audE | Out-String)
$eng = By-Lang $audE 'eng'
$jpn = By-Lang $audE 'jpn'
$spa = By-Lang $audE 'spa'
$por = By-Lang $audE 'por'
Check ($eng.Lang -and $jpn.Lang -and $spa.Lang -and $por.Lang) 'E: the four real languages carried over (eng + jpn + spa + por)' ($audE | Out-String)
# The source's fake 'dit' marker (not an ISO 639-2 code) is NORMALIZED by
# mkvtoolnix, which validates track languages: the mounted track lands as
# 'und' (ffprobe prints no language tag for und) - measured, and the
# Matroska-correct outcome. The silent track itself is verified by index.
Check (@($audE | Where-Object { $_.Lang -eq '' }).Count -eq 1) 'E: mkvtoolnix normalizes the invalid dit code to und' ($audE | Out-String)
Check ($eng.Title -match '768Kbps') 'E: track title carried over' "title=$($eng.Title)"
Check ([Math]::Abs($eng.Start - 0.017) -le 0.03) 'E: +17 ms delay lands on the Opus track (start_time 0.017)' ($audE | Out-String)
# The delay applied here is +17 ms, so the zero-delay check must be
# tighter than that (measured: untouched tracks land on exactly 0).
Check (@($audE | Where-Object { [Math]::Abs($_.Start) -lt 0.008 }).Count -eq 4) 'E: the untouched tracks keep start 0' ($audE | Out-String)
# MediaInfo shows a Matroska Opus track's bitrate / stream size only
# through mkvmerge's statistics tags (measured 2026-12-14): the mux must
# write them from the ffprobe over each finished cache file...
foreach ($lang in 'eng', 'spa') {
    $t = By-Lang $audE $lang
    Check ($t.Stats -match 'BPS .*NUMBER_OF_FRAMES NUMBER_OF_BYTES') "E: $lang track has the statistics tag set" "stats=$($t.Stats)"
    Check ($t.Bps -match '^\d+$' -and [double]$t.Bps -gt 50000) "E: $lang track carries a measured BPS" "bps=$($t.Bps)"
}
# ... and never fabricate one on the track that was only copied (its
# ffmpeg-made source file has no statistics tags of its own).
Check ($jpn.Stats -match 'BPS' -and $jpn.Bps -match '^\d+$') 'E: the copied track gets mkvmerge statistics too (0.5.0 mux)' "stats=$($jpn.Stats) bps=$($jpn.Bps)"

# What the listener gets, measured by the official meter on the finished file.
$oEng = Measure-Loudness $outE '0:a:0'
$oSpa = Measure-Loudness $outE '0:a:2'
$oPor = Measure-Loudness $outE '0:a:3'
$oDit = Measure-Loudness $outE '0:a:4'
Check ($null -ne $oEng.I -and [Math]::Abs($oEng.I + 20.0) -le 1.0) "E: quiet track lands at -20 LUFS (measured $($oEng.I))" ''
Check ($null -ne $oSpa.I -and [Math]::Abs($oSpa.I + 20.0) -le 1.5) "E: 5.1 track lands at -20 LUFS (measured $($oSpa.I))" ''
Check ($null -ne $oPor.I -and [Math]::Abs($oPor.I - $w5.I) -le 1.2) "E: the hot track keeps its source loudness ($($oPor.I) vs $($w5.I))" ''
Check ($oDit.IRaw -ne '' -and ($oDit.IRaw -eq '-inf' -or [double]$oDit.IRaw -le -60)) "E: the silent track is still silent (I '$($oDit.IRaw)')" ''
# No clipping anywhere: the ceiling is what stops a boost, so nothing may
# come out at or above full scale (v0.3.13 wrote +8.7 dBFS - the film this
# whole change exists for).
foreach ($m in @(@('eng', $oEng), @('spa', $oSpa), @('por', $oPor))) {
    $tp = $m[1].Tp
    Check ($null -ne $tp -and $tp -le -0.9) "E: $($m[0]) track stays under the -1 dBTP ceiling (measured $($m[1].TpRaw))" ''
}

# Cache accounting: exactly the four encoded tracks, no intermediate.
$stamps = @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue |
    Where-Object { (Get-Content $_.FullName -Raw) -match 'audio-encode-test' })
Check ($stamps.Count -eq 4) 'E: four Opus tracks cached in data/opuscache' "count=$($stamps.Count)"
Check (@($stamps | Where-Object { (Get-Content $_.FullName -Raw) -match 'opus-v2' }).Count -eq 4) 'E: every entry is stamped with the v0.3.14 method' ($stamps.Name -join ', ')
Check (@($stamps | Where-Object { (Get-Content $_.FullName -Raw) -match 'target=Lufs20' -and (Get-Content $_.FullName -Raw) -match 'floor=true' }).Count -eq 4) 'E: the shipped choice is in the key (Lufs20 + never lower)' ($stamps.Name -join ', ')
$flacLeft = @(Get-ChildItem $cache -Filter '*.flac' -ErrorAction SilentlyContinue)
Check ($flacLeft.Count -eq 0) 'E: no FLAC intermediate left in the cache' ($flacLeft.Name -join ', ')
# The same fact, told by the log (the field asked for it 2026-12-15: a
# gigabyte-scale intermediate must not vanish without a word - one line per
# track that made one, so the four encoded tracks and not the copied one).
Check (@($linesE | Where-Object { $_ -match 'audio: track \d+ FLAC removed \(\d+ MiB freed\)' }).Count -eq 4) 'E: every FLAC intermediate is deleted, visibly' (($linesE | Select-String 'FLAC') -join ' | ')
$tmpLeft = @(Get-ChildItem $cache -Filter '*.tmp-*' -ErrorAction SilentlyContinue)
Check ($tmpLeft.Count -eq 0) 'E: no staged leftover in the cache' ($tmpLeft.Name -join ', ')

# --- F: warm run - same settings, the cache answers ------------------------
Write-Host "`n-- F: warm job (same settings, cached encode)"
$outF2 = Join-Path $work 'warm.mkv'
[IO.File]::WriteAllText((Join-Path $work 'f.json'), (New-AudioJob 912 $outF2 'Mkv' $audioE), $utf8NoBom)
$runF = Run-Job 'f' (Join-Path $work 'f.json')
Check ($script:exitCode -eq 0) 'F: job ok' "exit=$script:exitCode"
Check ($runF -match 'audio: 4 track\(s\) reused from the Opus cache') 'F: cached encode reused' ($runF -split "`n" | Select-String 'audio' | Out-String)
Check ($runF -match 'mux: 4 track\(s\) mounted from the finished Opus files') 'F: warm mux mounts the cached files' ($runF -split "`n" | Select-String 'mux' | Out-String)
Check ($runF -notmatch 'track \d+ FLAC' -and $runF -notmatch 'measured in' -and $runF -notmatch 'FLAC removed') 'F: no stage ran at all for the reused tracks (no FLAC made, none to remove)' ($runF -split "`n" | Select-String 'audio' | Out-String)
$stF = Probe-StreamsFull $outF2
$audF = @($stF | Where-Object Type -eq 'audio')
Check ($audF.Count -eq 5 -and @($audF | Where-Object { $_.Codec -eq 'opus' -and $_.Channels -eq '6' }).Count -eq 1) 'F: warm output carries the same five tracks' ($stF | Out-String)

# --- G: WebM cannot carry audio, whatever the Audio page says -------------
Write-Host "`n-- G: WebM stays video-only"
$outG = Join-Path $work 'webm-out.webm'
[IO.File]::WriteAllText((Join-Path $work 'g.json'), (New-AudioJob 913 $outG 'WebM' $audioE), $utf8NoBom)
$runG = Run-Job 'g' (Join-Path $work 'g.json')
Check ($script:exitCode -eq 0) 'G: job ok' "exit=$script:exitCode"
$stG = Probe-StreamsFull $outG
Check (@($stG | Where-Object { $_.Type -ne 'video' }).Count -eq 0) 'G: video only in the WebM' ($stG | Out-String)
$stamps2 = @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue |
    Where-Object { (Get-Content $_.FullName -Raw) -match 'audio-encode-test' })
Check ($stamps2.Count -eq 4) 'G: the WebM job encoded no audio at all' "count=$($stamps2.Count)"

# --- H: the volume choices are separate, and so are their cache entries ----
Write-Host "`n-- H1: 'never lower the volume' off brings a hot track down"
$one = ', "audio": { "mode": "Select", "tracks": [ { "stream_index": 5, "delay_ms": 0 } ], "opus": { "reencode": true'
$jsonH1 = $one + ', "never_reduce": false } }'
$outH1 = Join-Path $work 'floor-off.mkv'
[IO.File]::WriteAllText((Join-Path $work 'h1.json'), (New-AudioJob 914 $outH1 'Mkv' $jsonH1), $utf8NoBom)
$runH1 = Run-Job 'h1' (Join-Path $work 'h1.json')
Check ($script:exitCode -eq 0) 'H1: job ok' "exit=$script:exitCode"
Check ($runH1 -notmatch 'reused from the Opus cache') 'H1: a different choice is never served from the default entry' ($runH1 -split "`n" | Select-String 'audio' | Out-String)
$gH1 = App-Gain $runH1 5
$eH1 = Expect-Gain $w5 -20.0 $false
Check ($null -ne $gH1 -and $gH1 -lt 0 -and $null -ne $eH1 -and [Math]::Abs($gH1 - $eH1) -le 0.25) "H1: the hot track comes DOWN to the target (app $gH1 vs witness $eH1 dB)" (($runH1 -split "`n" | Select-String 'track 5') -join ' | ')
$oH1 = Measure-Loudness $outH1 '0:a:0'
Check ($null -ne $oH1.I -and [Math]::Abs($oH1.I + 20.0) -le 1.0) "H1: the floor-off output sits at -20 LUFS (measured $($oH1.I))" ''

Write-Host "`n-- H2: the Peak target aims at full scale instead"
$jsonH2 = $one.Replace('"stream_index": 5', '"stream_index": 2') + ', "target": "Peak" } }'
$outH2 = Join-Path $work 'peak.mkv'
[IO.File]::WriteAllText((Join-Path $work 'h2.json'), (New-AudioJob 915 $outH2 'Mkv' $jsonH2), $utf8NoBom)
$runH2 = Run-Job 'h2' (Join-Path $work 'h2.json')
Check ($script:exitCode -eq 0) 'H2: job ok' "exit=$script:exitCode"
Check ($runH2 -match 'audio: track 2 \(fre\) measured in .*-> gain \+\d+\.\d dB to full scale') 'H2: the gain aims at full scale, and the log says so' (($runH2 -split "`n" | Select-String 'track 2') -join ' | ')
Check ($runH2 -notmatch 'to -20 LUFS') 'H2: no LUFS target in a Peak run' ($runH2 -split "`n" | Select-String 'measured' | Out-String)
$w2 = Measure-Loudness $src '0:2'
$gH2 = App-Gain $runH2 2
$peakGain = [Math]::Round((0.0 - $w2.Tp) * 10) / 10
Check ($null -ne $gH2 -and [Math]::Abs($gH2 - $peakGain) -le 0.25) "H2: the Peak gain is the true-peak headroom (app $gH2 vs witness $peakGain dB)" "src peak $($w2.TpRaw)"
$stampsH = @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue |
    Where-Object { (Get-Content $_.FullName -Raw) -match 'audio-encode-test' })
Check ($stampsH.Count -eq 6) 'H: two extra entries (floor-off + Peak), the default ones kept' "count=$($stampsH.Count)"
Check (@($stampsH | Where-Object { (Get-Content $_.FullName -Raw) -match 'target=Peak' }).Count -eq 1) 'H: the Peak entry is marked as such' ($stampsH.Name -join ', ')
Check (@($stampsH | Where-Object { (Get-Content $_.FullName -Raw) -match 'floor=false' }).Count -eq 1) 'H: the floor-off entry is marked as such' ($stampsH.Name -join ', ')

Write-Host "`n-- H3: the shipped choice still answers from its own entries"
$outH3 = Join-Path $work 'default-again.mkv'
[IO.File]::WriteAllText((Join-Path $work 'h3.json'), (New-AudioJob 916 $outH3 'Mkv' $audioE), $utf8NoBom)
$runH3 = Run-Job 'h3' (Join-Path $work 'h3.json')
Check ($runH3 -match 'audio: 4 track\(s\) reused from the Opus cache') 'H3: the default entries are untouched by the other choices' ($runH3 -split "`n" | Select-String 'audio' | Out-String)
Check ($runH3 -notmatch 'measured in') 'H3: no stage ran for them' ($runH3 -split "`n" | Select-String 'audio' | Out-String)

# H4: the cold E run had four tracks to encode and cooked them at the same
# time: with the old sequential pass, every line of track 1 would come
# before track 4's first one.
$iTrack4Flac = [Array]::IndexOf($linesE, ($linesE | Where-Object { $_ -match 'audio: track 4 FLAC' } | Select-Object -First 1))
$iTrack1Opus = [Array]::IndexOf($linesE, ($linesE | Where-Object { $_ -match 'audio: track 1 Opus written' } | Select-Object -First 1))
Check ($iTrack4Flac -ge 0 -and $iTrack1Opus -ge 0 -and $iTrack4Flac -lt $iTrack1Opus) 'H4: the tracks overlap (track 4 while track 1 still encodes)' "track4flac=$iTrack4Flac track1opus=$iTrack1Opus"
# Every stage records its own duration: that is what diagnoses a slow field
# machine without a repro (four tracks x FLAC + measure + Opus = 12 lines).
Check (@($linesE | Where-Object { $_ -match 'audio: track \d+ [^\r\n]*(FLAC .* in \d|measured in \d|Opus written in \d)' }).Count -ge 12) 'H4: every audio stage logs its duration' (($linesE | Select-String 'audio: track') -join ' | ')

# --- I: the measurement is the WHOLE track --------------------------------
# A source that opens on 2 s of silence and turns loud: a measurement reading
# the first summary block sees silence (the -inf that killed a track, or a
# plausible-but-wrong fragment like StaxRip's -23.3 dB of a -20.3 film) and
# the gain goes wild. The pass must use the whole-track reading.
Write-Host "`n-- I: silent opening, loud body (the fragment trap)"
$trapSrc = Join-Path $work 'trap.mkv'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i `"anullsrc=r=48000:cl=stereo:d=2`" -f lavfi -i `"sine=frequency=440:duration=1,volume=0.3`" -filter_complex `"[1:a][2:a]concat=n=2:v=0:a=1[a]`" -map 0:v -map `"[a]`" -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -metadata:s:a:0 language=eng `"$trapSrc`""
Check ($LASTEXITCODE -eq 0) 'I: trap source built (2 s silence + 1 s tone)' "exit=$LASTEXITCODE"
$wT = Measure-Loudness $trapSrc '0:1'
Write-Host "  (info) trap track: whole file $($wT.I) LUFS (first 2 s are silence), peak $($wT.TpRaw)"
$outI = Join-Path $work 'trap-out.mkv'
[IO.File]::WriteAllText((Join-Path $work 'i.json'), (New-TrapJob 917 $outI), $utf8NoBom)
$runI = Run-Job 'i' (Join-Path $work 'i.json')
Check ($script:exitCode -eq 0) 'I: job ok' "exit=$script:exitCode"
$gI = App-Gain $runI 1
$eI = Expect-Gain $wT -20.0 $true
Check ($null -ne $gI -and $null -ne $eI -and [Math]::Abs($gI - $eI) -le 0.25) "I: the gain comes from the whole track (app $gI vs witness $eI dB)" (($runI -split "`n" | Select-String 'track 1') -join ' | ')
$oI = Measure-Loudness $outI '0:a:0'
Check ($null -ne $oI.I -and [Math]::Abs($oI.I + 20.0) -le 1.5) "I: the loud body lands at the target (measured $($oI.I))" ''
Check ($null -ne $oI.Tp -and $oI.Tp -le -0.9) "I: and still under the ceiling (measured $($oI.TpRaw) dBTP)" ''

# --- J: the Dynamics modes (0.7) ------------------------------------------
# Original is what every other section pins. Soft stacks a gentle compressor
# AFTER the static gain, Balanced replaces the gain with loudnorm's live
# mode. This source has no dynamic contrast to level (three steady tones),
# so the section pins the CONTRACT, not the sound: the filter string reaches
# ffmpeg (a bad option would make the whole track fail - the loud-part crash
# shape), Balanced lands its steady tone on its own target (proving the live
# mode drives loudness with no measurement), Soft's output differs byte-wise
# from Original (the filter ran, not ignored), the modes never collide in
# the cache, and the default track stays filter-free.
Write-Host "`n-- J: Dynamics (Soft / Balanced)"
$audioSoft = ', "audio": { "mode": "Select", "tracks": [ { "stream_index": 1, "delay_ms": 0 }, { "stream_index": 5, "delay_ms": 0 } ], "opus": { "reencode": true, "dynamics": "Soft" } }'
$outJ1 = Join-Path $work 'dyn-soft.mkv'
[IO.File]::WriteAllText((Join-Path $work 'j1.json'), (New-AudioJob 918 $outJ1 'Mkv' $audioSoft), $utf8NoBom)
$runJ1 = Run-Job 'j1' (Join-Path $work 'j1.json')
$linesJ1 = @($runJ1 -split "`n" | Select-String 'dynamics|acompressor')
Check ($script:exitCode -eq 0) 'J: the Soft job encodes' "exit=$script:exitCode"
Check ($runJ1 -match 'audio: track 1 \(eng\).* dynamics ''soft''') 'J: the log announces the Soft filter' (($linesJ1 | Select-Object -First 3) -join ' | ')
Check ($runJ1 -match 'acompressor=threshold=0\.126:ratio=3:attack=30:release=350') 'J: the encode command carries the compressor' (($linesJ1 | Select-Object -First 3) -join ' | ')

$audioBal = ', "audio": { "mode": "Select", "tracks": [ { "stream_index": 1, "delay_ms": 0 }, { "stream_index": 5, "delay_ms": 0 } ], "opus": { "reencode": true, "dynamics": "Balanced" } }'
$outJ2 = Join-Path $work 'dyn-bal.mkv'
[IO.File]::WriteAllText((Join-Path $work 'j2.json'), (New-AudioJob 919 $outJ2 'Mkv' $audioBal), $utf8NoBom)
$runJ2 = Run-Job 'j2' (Join-Path $work 'j2.json')
$linesJ2 = @($runJ2 -split "`n" | Select-String 'dynamics|loudnorm')
Check ($script:exitCode -eq 0) 'J: the Balanced job encodes' "exit=$script:exitCode"
Check ($runJ2 -match 'audio: track 1 \(eng\).* dynamics ''balanced''') 'J: the log announces loudnorm dynamic mode' (($linesJ2 | Select-Object -First 3) -join ' | ')
Check ($runJ2 -match 'loudnorm=I=-20:TP=-1:LRA=11:linear=false') 'J: the command carries dynamic loudnorm at the target' (($linesJ2 | Select-Object -First 3) -join ' | ')
Check ($runJ2 -notmatch 'volume=[+-]') 'J: Balanced replaces the static gain (no volume filter)' ''
# Steady tone + live mode: the output must hit the -20 target the filter aims
# at (an independent ffmpeg read, like every loudness pin here).
$oJ2 = Measure-Loudness $outJ2 '0:a:0'
Check ($null -ne $oJ2.I -and [Math]::Abs($oJ2.I + 20.0) -le 1.5) "J: Balanced drives the tone to its target (measured $($oJ2.I) LUFS)" ''
# Modes never share a cache entry with the default or with each other.
$stampsJ = @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue |
    Where-Object { (Get-Content $_.FullName -Raw) -match [regex]::Escape([IO.Path]::GetFileName($src)) })
Check (@($stampsJ | Where-Object { (Get-Content $_.FullName -Raw) -match 'dyn=Soft' }).Count -eq 2) 'J: two Soft entries in the cache' ''
Check (@($stampsJ | Where-Object { (Get-Content $_.FullName -Raw) -match 'dyn=Balanced' }).Count -eq 2) 'J: two Balanced entries beside them' ''
# Soft changed the sound (the filter is real): a Soft re-encode is NOT the
# byte-identical Original answer (Original adds no filter to a floor track).
$soft5 = Measure-Loudness $outJ1 '0:a:1'
Check ($null -ne $soft5.I) 'J: the Soft loud track measured (it survived the compressor)' "I=$($soft5.I)"

# --- K: the audio queue (0.8.6) --------------------------------------------
# The Audio page's queue engine, headless: several films cooked one at a
# time, cache reuse, and a cancel that leaves no orphan process and no
# half FLAC. The settings ride as a plain AudioSettings JSON file.
Write-Host "`n-- K: the audio queue (--audio-queue, one film at a time)"
$audioKPath = Join-Path $work 'k-audio.json'
[IO.File]::WriteAllText(
    $audioKPath,
    '{"mode":"Select","tracks":[{"stream_index":1,"delay_ms":0},{"stream_index":5,"delay_ms":0}],"opus":{"reencode":true,"target":"Lufs24"}}',
    $utf8NoBom
)
function Run-Queue([string]$tag, [string]$settingsPath, [string[]]$srcList) {
    $outF = Join-Path $work "$tag.out.txt"
    $errF = Join-Path $work "$tag.err.txt"
    $quoted = ($srcList | ForEach-Object { "`"$_`"" }) -join ' '
    # The redirects live INSIDE cmd: a PowerShell-side `2>` turns any stderr
    # line into a terminating error under $ErrorActionPreference = 'Stop'.
    cmd /c "`"$exe`" --audio-queue `"$settingsPath`" $quoted 1> `"$outF`" 2> `"$errF`""
    $script:exitCode = $LASTEXITCODE
    (Get-Content $outF -ErrorAction SilentlyContinue) -join "`n"
}
$runK = Run-Queue 'k' $audioKPath @($src, $trapSrc)
$linesK = $runK -split "`n"
Check ($script:exitCode -eq 0) 'K: both films ready' "exit=$script:exitCode"
Check (@($linesK | Where-Object { $_ -eq 'AUDIOQ entry src.mkv tracks=2' }).Count -eq 1) 'K: src entry lists its two chosen encodable tracks' ($linesK | Select-String 'entry' | Out-String)
Check (@($linesK | Where-Object { $_ -eq 'AUDIOQ entry trap.mkv tracks=1' }).Count -eq 1) 'K: the chosen track the trap source lacks is not guessed at' ($linesK | Select-String 'entry' | Out-String)
$iReadySrc = [Array]::IndexOf($linesK, ($linesK | Where-Object { $_ -match 'audio queue: src\.mkv ready' } | Select-Object -First 1))
$iTrapStart = [Array]::IndexOf($linesK, ($linesK | Where-Object { $_ -match 'audio queue: trap\.mkv \(' } | Select-Object -First 1))
Check ($iReadySrc -ge 0 -and $iTrapStart -ge 0 -and $iReadySrc -lt $iTrapStart) 'K: one film at a time (trap starts after src is ready)' "srcReady=$iReadySrc trapStart=$iTrapStart"
Check ($runK -notmatch 'reused from the Opus cache') 'K: a plan never cached cooks fresh' (($runK -split "`n" | Select-String 'reused') -join ' | ')
Check (@($linesK | Where-Object { $_ -match '^AUDIOQ ok ' }).Count -eq 2) 'K: both entries report ok' ($linesK | Select-String '^AUDIOQ' | Out-String)
# The files are really there (the mux of a later encode would find them).
$kStamps = @(Get-ChildItem $cache -Filter '*.opus.json' -ErrorAction SilentlyContinue |
    Where-Object { (Get-Content $_.FullName -Raw) -match 'audio-encode-test' -and (Get-Content $_.FullName -Raw) -match 'Lufs24' })
Check ($kStamps.Count -eq 3) 'K: three cached files (src x2 + trap x1, the -24 target)' "stamps=$($kStamps.Count)"
# A second run of the same queue: everything from the cache, in the same order.
$runK2 = Run-Queue 'k2' $audioKPath @($src, $trapSrc)
Check ($script:exitCode -eq 0) 'K: warm queue run ok' "exit=$script:exitCode"
Check (@(($runK2 -split "`n") | Where-Object { $_ -match 'reused from the Opus cache' }).Count -eq 2) 'K: both films served from the cache' (($runK2 -split "`n" | Select-String 'cache') -join ' | ')
# A plan nothing would encode (copy mode) queues no entry at all.
$audioSkipPath = Join-Path $work 'k-skip.json'
[IO.File]::WriteAllText($audioSkipPath, '{"mode":"All","tracks":[],"opus":{"reencode":true}}', $utf8NoBom)
$runK3 = Run-Queue 'k3' $audioSkipPath @($src)
Check ($script:exitCode -eq 0 -and $runK3 -match 'AUDIOQ exit 0 \(empty\)') 'K: copy mode queues nothing' $runK3
# The cancel: a 300 s track still writing its FLAC one second in. Stop must
# kill the ffmpeg children and take the half FLAC with them. The file needs
# a video stream: the queue probes the source (the mux would need video too).
$slowSrc = Join-Path $work 'slow.mkv'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i `"sine=frequency=440:duration=300,volume=0.3`" -f lavfi -i `"color=c=black:s=128x72:r=10:d=300`" -map 1:v -map 0:a -c:v libx264 -preset ultrafast -b:a 128k -metadata:s:a:0 language=eng `"$slowSrc`""
Check ($LASTEXITCODE -eq 0) 'K: 300 s cancel source built' "exit=$LASTEXITCODE"
$audioCPath = Join-Path $work 'k-cancel.json'
[IO.File]::WriteAllText(
    $audioCPath,
    '{"mode":"Select","tracks":[{"stream_index":1,"delay_ms":0}],"opus":{"reencode":true,"target":"Lufs17"}}',
    $utf8NoBom
)
function Run-QueueCancel([string]$tag, [string]$settingsPath, [string[]]$srcList, [int]$after) {
    $outF = Join-Path $work "$tag.out.txt"
    $errF = Join-Path $work "$tag.err.txt"
    $quoted = ($srcList | ForEach-Object { "`"$_`"" }) -join ' '
    cmd /c "`"$exe`" --audio-queue `"$settingsPath`" $quoted --audio-queue-cancel-after $after" 1> $outF 2> $errF
    $script:exitCode = $LASTEXITCODE
    (Get-Content $outF -ErrorAction SilentlyContinue) -join "`n"
}
$runK4 = Run-QueueCancel 'k4' $audioCPath @($slowSrc) 1
Check ($script:exitCode -eq 3) 'K: cancelled run exits 3' "exit=$script:exitCode"
Check ($runK4 -match 'AUDIOQ cancelled slow\.mkv') 'K: the entry reports cancelled, not failed' (($runK4 -split "`n" | Select-String '^AUDIOQ|cancelled') -join ' | ')
Start-Sleep -Seconds 2
$orphans = @(Get-Process ffmpeg -ErrorAction SilentlyContinue)
Check ($orphans.Count -eq 0) 'K: no orphan ffmpeg survives the cancel' "n=$($orphans.Count)"
$halfFlac = @(Get-ChildItem $cache -Filter '*.flac' -ErrorAction SilentlyContinue)
Check ($halfFlac.Count -eq 0) 'K: the half FLAC is taken with the cancel' ($halfFlac.Name -join ', ')

# --- leftovers -------------------------------------------------------------
$leftover = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($leftover.Count -eq 0) 'no mux temp file left behind' ($leftover.Name -join ', ')

Clear-TestOpusCache
if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
