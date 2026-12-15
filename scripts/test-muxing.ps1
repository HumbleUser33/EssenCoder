# EssenCoder - Muxing page end-to-end (0.5.0 phase 3). One MKV source
# (video + two audios eng/fre + one srt + two chapters), then jobs that
# exercise what the Muxing page writes into the mkvmerge call:
#   A. a job file WITHOUT a "mux" field (pre-0.5.0): everything keeps the
#      source's own values - order, languages, default flag, chapters;
#   B. order [fre audio first] + a track name + Default on/off + a
#      subtitle language and Forced flag - all verified with ffprobe on
#      the finished MKV (stream order, tags, dispositions);
#   C. chapters off (and a stale order entry of another movie, ignored):
#      the MKV has no chapters and the default order comes back.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-muxing.ps1
#            -Keep   keep Test-samples\bench\muxing for inspection
param([switch]$Keep)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\muxing'
$fails = 0
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

# ffprobe one object per stream of one codec type (a/s/v): index (file
# order!), language/title tags, default/forced dispositions.
function Probe-Streams([string]$path, [char]$type) {
    $j = & $ffprobe -v error -select_streams $type -show_streams -of json "$path" 2>$null | ConvertFrom-Json
    @($j.streams | ForEach-Object {
            [pscustomobject]@{
                Index  = [int]$_.index
                Lang   = $_.tags.language
                Title  = $_.tags.title
                Def    = [int]$_.disposition.default
                Forced = [int]$_.disposition.forced
            }
        })
}

function Count-Chapters([string]$path) {
    $j = & $ffprobe -v error -show_chapters -of json "$path" 2>$null | ConvertFrom-Json
    @($j.chapters).Count
}

# One-job job file; $muxJson is the whole "mux" value or '' to omit it.
function New-MuxJob([int]$id, [string]$srcPath, [string]$outPath, [string]$muxJson) {
    $escS = $srcPath.Replace('\', '\\')
    $escO = $outPath.Replace('\', '\\')
    $muxLine = if ($muxJson) { ", `"mux`": $muxJson" } else { '' }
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
        "filters": {}$muxLine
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

Write-Host "== EssenCoder Muxing page test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

# --- source ---------------------------------------------------------------
Set-Content (Join-Path $work 'src.srt') -Encoding ascii -Value @"
1
00:00:00,500 --> 00:00:01,500
SRC SUB MARKER

"@
Set-Content (Join-Path $work 'chapters.txt') -Encoding ascii -Value @"
;FFMETADATA1

[CHAPTER]
TIMEBASE=1/1000
START=0
END=1500
title=One

[CHAPTER]
TIMEBASE=1/1000
START=1500
END=3000
title=Two

"@
$src = Join-Path $work 'src.mkv'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i sine=frequency=440:duration=3 -f lavfi -i sine=frequency=660:duration=3 -i `"$(Join-Path $work 'src.srt')`" -i `"$(Join-Path $work 'chapters.txt')`" -map 0:v -map 1:a -map 2:a -map 3:s -map_chapters 4 -metadata:s:a:0 language=eng -metadata:s:a:1 language=fre -metadata:s:s:0 language=eng -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -c:s srt `"$src`""
Check ($LASTEXITCODE -eq 0) 'source built (video + eng/fre audio + srt + 2 chapters)' "exit=$LASTEXITCODE"
$srcAudio = @(Probe-Streams $src 'a')
Check ($srcAudio.Count -eq 2) 'source has two audio tracks' ($srcAudio | Out-String)
Check (@(Probe-Streams $src 's').Count -eq 1) 'source has one subtitle track' ''
Check ((Count-Chapters $src) -eq 2) 'source has two chapters' ''
$fre = @($srcAudio | Where-Object Lang -eq 'fre')
$eng = @($srcAudio | Where-Object Lang -eq 'eng')
Check ($fre.Count -eq 1 -and $eng.Count -eq 1) 'source audio languages eng/fre' ($srcAudio | Out-String)
$freIdx = $fre[0].Index
$engIdx = $eng[0].Index
$srcSub = @(Probe-Streams $src 's')
$subIdx = $srcSub[0].Index
Check ($eng[0].Def -eq 1) 'the source marks the eng audio default (the baseline)' ($srcAudio | Out-String)

# --- job A: no "mux" field (a pre-0.5.0 job file) ---------------------------
Write-Host "`n-- A: legacy job file - every source value passes through"
$outA = Join-Path $work 'legacy.mkv'
[IO.File]::WriteAllText((Join-Path $work 'a.json'), (New-MuxJob 941 $src $outA ''), $utf8NoBom)
$runA = Run-Job 'a' (Join-Path $work 'a.json')
Check ($script:exitCode -eq 0) 'A: job ok' "exit=$script:exitCode"
$aAudio = @(Probe-Streams $outA 'a')
Check ($aAudio.Count -eq 2 -and $aAudio[0].Lang -eq 'eng') 'A: source order kept (eng first)' ($aAudio | Out-String)
Check ($aAudio[0].Def -eq 1) 'A: the source default flag survived' ($aAudio | Out-String)
Check ($aAudio[0].Lang -ne 'dut') 'A: nothing renamed' ($aAudio | Out-String)
Check ((Count-Chapters $outA) -eq 2) 'A: chapters kept by default' ''

# --- job B: order + name + Default + language + Forced ----------------------
Write-Host "`n-- B: move the fre audio first, name it, flip flags, set the subtitle to dut + forced"
$muxB = "{ `"keep_chapters`": true, `"order`": [ {`"Source`": $freIdx} ], `"overrides`": [" +
"{`"target`": {`"Source`": $freIdx}, `"name`": `"French VO`", `"default_flag`": true}, " +
"{`"target`": {`"Source`": $engIdx}, `"default_flag`": false}, " +
"{`"target`": {`"Source`": $subIdx}, `"language`": `"dut`", `"forced_flag`": true} ] }"
$outB = Join-Path $work 'edits.mkv'
[IO.File]::WriteAllText((Join-Path $work 'b.json'), (New-MuxJob 942 $src $outB $muxB), $utf8NoBom)
$runB = Run-Job 'b' (Join-Path $work 'b.json')
Check ($script:exitCode -eq 0) 'B: job ok' "exit=$script:exitCode"
Check ($runB -match '--track-order 0:0,1:\d+,1:\d+,1:\d+') 'B: a real track order was written' ($runB -split "`n" | Select-String 'track-order' | Out-String)
$bAudio = @(Probe-Streams $outB 'a')
Check ($bAudio.Count -eq 2 -and $bAudio[0].Lang -eq 'fre') 'B: the fre audio is the FIRST audio of the MKV' ($bAudio | Out-String)
Check ($bAudio[0].Title -eq 'French VO') 'B: the track name landed' ($bAudio | Out-String)
Check ($bAudio[0].Def -eq 1 -and $bAudio[1].Def -eq 0) 'B: Default yes on fre, no on eng' ($bAudio | Out-String)
$bSub = @(Probe-Streams $outB 's')
Check ($bSub[0].Lang -eq 'dut') 'B: the subtitle language is dut now' ($bSub | Out-String)
Check ($bSub[0].Forced -eq 1) 'B: the subtitle is Forced' ($bSub | Out-String)
Check ((Count-Chapters $outB) -eq 2) 'B: chapters kept' ''

# --- job C: chapters off + a stale order entry ------------------------------
Write-Host "`n-- C: chapters off; an order entry of another movie is ignored"
$muxC = "{ `"keep_chapters`": false, `"order`": [ {`"Source`": 999} ], `"overrides`": [] }"
$outC = Join-Path $work 'nochapters.mkv'
[IO.File]::WriteAllText((Join-Path $work 'c.json'), (New-MuxJob 943 $src $outC $muxC), $utf8NoBom)
$runC = Run-Job 'c' (Join-Path $work 'c.json')
Check ($script:exitCode -eq 0) 'C: job ok (stale order entry ignored)' "exit=$script:exitCode"
Check ((Count-Chapters $outC) -eq 0) 'C: the MKV has no chapters' ''
$cAudio = @(Probe-Streams $outC 'a')
Check ($cAudio.Count -eq 2 -and $cAudio[0].Lang -eq 'eng') 'C: default order back (eng first)' ($cAudio | Out-String)
Check ($cAudio[0].Def -eq 1) 'C: the source default flag still passes' ($cAudio | Out-String)

# --- leftovers --------------------------------------------------------------
$left = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($left.Count -eq 0) 'no mux temp files left behind' ($left.Name -join ', ')

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
