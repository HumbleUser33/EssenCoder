# EssenCoder - Subtitles page end-to-end (0.5.0 phase 2). A job picks the
# source subtitles to keep, adds external subtitle files, and delays them:
#   A. a job file WITHOUT a "subs" field (pre-0.5.0) still copies every
#      source subtitle (serde default All - old queue files unchanged);
#   B. Select + one external file: only the ticked source subtitle lands,
#      the external file lands after it with its delay (first packet
#      shifted +250 ms), the other source subtitle is gone;
#   C. None + an external file: -S on the source, the file still rides;
#   D. a vanished external file is SKIPPED with a log line - the mux and
#      the job succeed anyway (a subtitle never costs the movie).
#
# Builds one tiny MKV source (video + audio + srt + ass) and two external
# SRT files with the bundled ffmpeg, encodes headless, verifies the output
# streams and their text with ffprobe.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-subtitles-page.ps1
#            -Keep   keep Test-samples\bench\subtitles-page for inspection
param([switch]$Keep)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\subtitles-page'
$fails = 0
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

# ffprobe one object per subtitle stream: index, codec, and the pts of
# its FIRST packet. (A delayed track's stream start_time stays 0 in
# Matroska: mkvmerge --sync shifts the packets themselves, which is what
# a player follows - measured on job B.)
function Probe-Subs([string]$path) {
    $j = & $ffprobe -v error -select_streams s -show_streams -show_packets -of json "$path" 2>$null | ConvertFrom-Json
    @($j.streams | ForEach-Object {
            $idx = [int]$_.index
            $pk = @($j.packets | Where-Object { [int]$_.stream_index -eq $idx } | Sort-Object { [double]$_.pts_time })
            [pscustomobject]@{
                Index    = $idx
                Codec    = $_.codec_name
                FirstPts = if ($pk.Count) { [double]$pk[0].pts_time } else { -1.0 }
            }
        })
}

# The subtitle text of output stream $k as one line (SRT payload dump).
function Dump-Sub([string]$path, [int]$k) {
    $tmp = Join-Path $work "dump-$k.txt"
    cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -i `"$path`" -map `"s:$k`" -f srt `"$tmp`"" 2>&1 | Out-Null
    if (Test-Path $tmp) { (Get-Content $tmp -Raw) -replace '\s+', ' ' } else { '' }
}

# One-job job file; $subsJson is the whole "subs" value or '' to omit it.
function New-PageJob([int]$id, [string]$srcPath, [string]$outPath, [string]$subsJson) {
    $escS = $srcPath.Replace('\', '\\')
    $escO = $outPath.Replace('\', '\\')
    $subsLine = if ($subsJson) { ", `"subs`": $subsJson" } else { '' }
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
        "filters": {}$subsLine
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

Write-Host "== EssenCoder Subtitles page test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

# --- source: video + audio + srt + ass, and the external files -----------
$src = Join-Path $work 'src.mkv'
Set-Content (Join-Path $work 'src-one.srt') -Encoding ascii -Value @"
1
00:00:00,500 --> 00:00:01,500
SRC ONE MARKER

"@
Set-Content (Join-Path $work 'ext-eng.srt') -Encoding ascii -Value @"
1
00:00:00,500 --> 00:00:01,500
EXT ENG MARKER

"@
Set-Content (Join-Path $work 'src-two.ass') -Encoding ascii -Value @"
[V4+ Styles]
Format: Name, Fontname, Fontsize
Dialogue: 0,0:00:00.50,0:00:01.50,Default,,0,0,0,,SRC TWO MARKER

"@
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc=size=320x240:rate=24:duration=3 -f lavfi -i sine=frequency=440:duration=3 -i `"$(Join-Path $work 'src-one.srt')`" -i `"$(Join-Path $work 'src-two.ass')`" -map 0:v -map 1:a -map 2:s -map 3:s -c:v libx264 -preset ultrafast -pix_fmt yuv420p -c:a aac -c:s:0 srt -c:s:1 ass `"$src`""
Check ($LASTEXITCODE -eq 0) 'source built (video + audio + srt + ass)' "exit=$LASTEXITCODE"
$srcSubs = @(Probe-Subs $src)
Check ($srcSubs.Count -eq 2) 'source really carries two subtitle tracks' ($srcSubs | Out-String)
$srcSrt = @($srcSubs | Where-Object Codec -eq 'subrip')
Check ($srcSrt.Count -eq 1 -and $srcSubs.Count -eq 2) 'source codecs: one subrip + one ass' ($srcSubs | Out-String)
# The ffprobe stream index of the subrip track (what the page names).
$srtIdx = $srcSrt[0].Index

# --- job A: no "subs" field at all (a pre-0.5.0 job file) ------------------
Write-Host "`n-- A: legacy job file - every source subtitle still copied"
$outA = Join-Path $work 'legacy.mkv'
[IO.File]::WriteAllText((Join-Path $work 'a.json'), (New-PageJob 931 $src $outA ''), $utf8NoBom)
$runA = Run-Job 'a' (Join-Path $work 'a.json')
Check ($script:exitCode -eq 0) 'A: job ok' "exit=$script:exitCode"
$subA = @(Probe-Subs $outA)
Check ($subA.Count -eq 2) 'A: both source subtitles copied' ($subA | Out-String)
Check ((Dump-Sub $outA 0) -match 'SRC ONE MARKER') 'A: the srt text survived' ''

# --- job B: Select one track + one external file with a delay --------------
Write-Host "`n-- B: Select the srt, add an external file at +250 ms"
$escExt = (Join-Path $work 'ext-eng.srt').Replace('\', '\\')
$subsB = "{ `"mode`": `"Select`", `"tracks`": [ { `"stream_index`": $srtIdx, `"delay_ms`": 0 } ], `"external`": [ { `"path`": `"$escExt`", `"delay_ms`": 250 } ] }"
$outB = Join-Path $work 'select.mkv'
[IO.File]::WriteAllText((Join-Path $work 'b.json'), (New-PageJob 932 $src $outB $subsB), $utf8NoBom)
$runB = Run-Job 'b' (Join-Path $work 'b.json')
Check ($script:exitCode -eq 0) 'B: job ok' "exit=$script:exitCode"
Check ($runB -match '--subtitle-tracks \d+') 'B: the mux selected subtitle TIDs' ($runB -split "`n" | Select-String 'muxing' | Out-String)
Check ($runB -match '--sync 0:250') 'B: the external file carries its delay' ($runB -split "`n" | Select-String 'muxing' | Out-String)
$subB = @(Probe-Subs $outB)
Check ($subB.Count -eq 2) 'B: exactly the ticked track + the external file' ($subB | Out-String)
Check (@($subB | Where-Object Codec -eq 'ass').Count -eq 0) 'B: the unticked ass track is gone' ($subB | Out-String)
Check ((Dump-Sub $outB 0) -match 'SRC ONE MARKER') 'B: the kept source subtitle text intact' ''
Check ((Dump-Sub $outB 1) -match 'EXT ENG MARKER') 'B: the external file text intact (mkvmerge converted it)' ''
# mkvmerge --sync shifts the packets: the external file's first cue is
# 0.500 in its SRT, +250 ms makes it 0.750 while the source track stays.
$shiftB = $subB[1].FirstPts - $subB[0].FirstPts
Check ([Math]::Abs($shiftB - 0.25) -le 0.01) "B: the external delay landed (first pts shift $shiftB s)" ($subB | Out-String)
Check ($subB[0].Index -lt $subB[1].Index) 'B: source track before the external file' ($subB | Out-String)

# --- job C: None + the external file ---------------------------------------
Write-Host "`n-- C: no source subtitle, the external file still lands"
$subsC = "{ `"mode`": `"None`", `"tracks`": [], `"external`": [ { `"path`": `"$escExt`", `"delay_ms`": 0 } ] }"
$outC = Join-Path $work 'none.mkv'
[IO.File]::WriteAllText((Join-Path $work 'c.json'), (New-PageJob 933 $src $outC $subsC), $utf8NoBom)
$runC = Run-Job 'c' (Join-Path $work 'c.json')
Check ($script:exitCode -eq 0) 'C: job ok' "exit=$script:exitCode"
Check ($runC -match ' -S ') 'C: the source contributed no subtitle (-S)' ($runC -split "`n" | Select-String 'muxing' | Out-String)
$subC = @(Probe-Subs $outC)
Check ($subC.Count -eq 1 -and ((Dump-Sub $outC 0) -match 'EXT ENG MARKER')) 'C: the external file alone in the MKV' ($subC | Out-String)

# --- job D: an external file that vanished ---------------------------------
Write-Host "`n-- D: a missing external file is skipped, the job succeeds"
$gone = Join-Path $work 'gone.srt'
$escGone = $gone.Replace('\', '\\')
$subsD = "{ `"mode`": `"All`", `"tracks`": [], `"external`": [ { `"path`": `"$escGone`", `"delay_ms`": 0 } ] }"
$outD = Join-Path $work 'gone.mkv'
[IO.File]::WriteAllText((Join-Path $work 'd.json'), (New-PageJob 934 $src $outD $subsD), $utf8NoBom)
$runD = Run-Job 'd' (Join-Path $work 'd.json')
Check ($script:exitCode -eq 0) 'D: job ok (a subtitle never costs the movie)' "exit=$script:exitCode"
Check ($runD -match 'FINAL ok=true') 'D: report says ok=true' ($runD -split "`n" | Select-String 'FINAL' | Out-String)
Check ($runD -match 'subtitle file\(s\) not found') 'D: the skip is on the log' ($runD -split "`n" | Select-String 'subtitle file' | Out-String)
$subD = @(Probe-Subs $outD)
Check ($subD.Count -eq 2) 'D: the source subtitles muxed normally' ($subD | Out-String)

# --- leftovers --------------------------------------------------------------
$left = @(Get-ChildItem $work -Filter '*.mux-temp.*' -ErrorAction SilentlyContinue)
Check ($left.Count -eq 0) 'no mux temp files left behind' ($left.Name -join ', ')

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
