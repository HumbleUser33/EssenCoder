# EssenCoder - subtitle mux end-to-end: an MKV job whose source carries
# mov_text subtitles (the MP4 format whose ffmpeg mux refused - it cost a
# 6 h encode its mux in the field) must succeed. mkvmerge reads mov_text
# natively and writes it as SRT (the 0.5.0 mux migration), while copyable
# codecs (ass, subrip) pass through untouched.
#
# Builds two tiny sources with the bundled ffmpeg (an MP4 with two
# mov_text tracks, an MKV with ass + srt), encodes them headless, and
# verifies the output streams (count, codecs, text round-trip) with ffprobe.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-subtitles.ps1
#            -Keep   keep Test-samples\bench\subtitles-test for inspection
param([switch]$Keep)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\subtitles-test'
$fails = 0
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

# ffprobe one line per subtitle stream: "index,codec,language".
function Probe-Subs([string]$path) {
    $lines = cmd /c "`"$ffprobe`" -v error -select_streams s -show_entries stream=index,codec_name:stream_tags=language -of csv=p=0 `"$path`" 2>&1"
    @($lines | ForEach-Object {
        $p = $_ -split ','
        if ($p.Count -ge 2) {
            [pscustomobject]@{ Index = [int]$p[0]; Codec = $p[1]; Lang = $p[2] }
        }
    })
}

# The subtitle text of output stream $k as one line (SRT payload dump).
function Dump-Sub([string]$path, [int]$k) {
    $tmp = Join-Path $work "dump-$k.txt"
    cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -i `"$path`" -map `"s:$k`" -f srt `"$tmp`"" 2>&1 | Out-Null
    if (Test-Path $tmp) { (Get-Content $tmp -Raw) -replace '\s+', ' ' } else { '' }
}

# One-job job file (video + all audio + all subtitles: Audio page default).
function New-SubJob([int]$id, [string]$srcPath, [string]$outPath) {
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
        "filters": {}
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

Write-Host "== EssenCoder subtitle mux test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

Set-Content (Join-Path $work 'sub1.srt') -Encoding ascii -Value @"
1
00:00:00,500 --> 00:00:01,500
SUB ONE MARKER

"@
Set-Content (Join-Path $work 'sub2.srt') -Encoding ascii -Value @"
1
00:00:00,500 --> 00:00:01,500
SUB TWO MARKER

"@
Set-Content (Join-Path $work 'ass1.ass') -Encoding ascii -Value @"
[V4+ Styles]
Format: Name, Fontname, Fontsize
Dialogue: 0,0:00:00.50,0:00:01.50,Default,,0,0,0,,ASS STYLED MARKER

"@

# --- source 1: MP4 with two mov_text tracks (the failing case) -----------
$srcMp4 = Join-Path $work 'src-movtext.mp4'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i sine=frequency=440:duration=3 -i `"$(Join-Path $work 'sub1.srt')`" -i `"$(Join-Path $work 'sub2.srt')`" -map 0:v -map 1:a -map 2:s -map 3:s -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -c:s mov_text `"$srcMp4`""
Check ($LASTEXITCODE -eq 0) 'MP4 source built (video + audio + 2 mov_text)' "exit=$LASTEXITCODE"
$subs = Probe-Subs $srcMp4
Check ($subs.Count -eq 2 -and @($subs | Where-Object Codec -eq 'mov_text').Count -eq 2) `
    'source really carries mov_text (the rejected codec)' ($subs | Out-String)

# --- source 2: MKV with ass + srt (must stay a copy) ----------------------
$srcMkv = Join-Path $work 'src-copy.mkv'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -i `"$(Join-Path $work 'ass1.ass')`" -i `"$(Join-Path $work 'sub1.srt')`" -map 0:v -map 1:s -map 2:s -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:s:0 ass -c:s:1 srt `"$srcMkv`""
Check ($LASTEXITCODE -eq 0) 'MKV source built (video + ass + srt)' "exit=$LASTEXITCODE"

# --- job A: mov_text source - the regression itself -----------------------
Write-Host "`n-- A: mov_text MP4 -> MKV (used to fail the whole job)"
$outA = Join-Path $work 'movtext-out.mkv'
[IO.File]::WriteAllText((Join-Path $work 'a.json'), (New-SubJob 911 $srcMp4 $outA), $utf8NoBom)
$runA = Run-Job 'a' (Join-Path $work 'a.json')
Check ($script:exitCode -eq 0) 'A: job ok (the mux no longer dies on mov_text)' "exit=$script:exitCode"
Check ($runA -match 'muxing audio/subtitle tracks\.\.\. mkvmerge') 'A: the mux runs through mkvmerge (reads mov_text natively)' ($runA -split "`n" | Select-String 'mux' | Out-String)
Check ($runA -notmatch '-c copy') 'A: no ffmpeg codec override anywhere (pure copy mux)' ($runA -split "`n" | Select-String 'muxing' | Out-String)
$subs = Probe-Subs $outA
Check ($subs.Count -eq 2) 'A: both subtitle tracks are in the MKV' ($subs | Out-String)
Check (@($subs | Where-Object Codec -eq 'subrip').Count -eq 2) 'A: both became subrip' ($subs | Out-String)
Check ((Dump-Sub $outA 0) -match 'SUB ONE MARKER' -and (Dump-Sub $outA 1) -match 'SUB TWO MARKER') `
    'A: subtitle text survives the conversion' ''
$aud = @(cmd /c "`"$ffprobe`" -v error -select_streams a -show_entries stream=index -of csv=p=0 `"$outA`" 2>&1")
Check ($aud.Count -eq 1) 'A: the audio track is unaffected' ($aud -join ' ')

# --- job B: copyable codecs stay a copy -----------------------------------
Write-Host "`n-- B: ass + srt MKV -> MKV (nothing to convert)"
$outB = Join-Path $work 'copy-out.mkv'
[IO.File]::WriteAllText((Join-Path $work 'b.json'), (New-SubJob 912 $srcMkv $outB), $utf8NoBom)
$runB = Run-Job 'b' (Join-Path $work 'b.json')
Check ($script:exitCode -eq 0) 'B: job ok' "exit=$script:exitCode"
Check ($runB -notmatch '-c:s:') 'B: no codec override in the mux command' ($runB -split "`n" | Select-String 'muxing' | Out-String)
$subs = Probe-Subs $outB
Check (@($subs | Where-Object Codec -eq 'ass').Count -eq 1) 'B: ass copied as-is (styles kept)' ($subs | Out-String)
Check (@($subs | Where-Object Codec -eq 'subrip').Count -eq 1) 'B: srt copied as-is' ($subs | Out-String)

# --- leftovers -------------------------------------------------------------
$leftover = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($leftover.Count -eq 0) 'no mux temp file left behind' ($leftover.Name -join ', ')

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
