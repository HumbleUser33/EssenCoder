# EssenCoder - HDR10+ from an MP4 container end-to-end (AGENTS.md item 33).
# Field bug: an HDR10+ (or DV) source in MP4 lost its dynamic layer because
# hdr10plus_tool, like dovi_tool, refuses MP4 ("Invalid input file type").
# The fix routes BOTH extractions through the ffmpeg Annex-B detour.
#
# The sample is a permanent LOCAL file (Test-samples, gitignored): a 15 s
# video-only stream copy of the user's real HDR10+ MP4, cut from 0 with no
# -ss (a copy cut from 0 always starts on a keyframe with its SEI). Each run
# cuts its own 12 s copy from it so the metadata cache is cold for job A.
# Recreate it if missing (origin: E:\Transfert, a removable drive):
#   ffmpeg -t 15 -i "<the 19.8 GB original>" -map 0:v:0 -c copy -an -sn Test-samples\See-HDR10plus.mp4
#
# Checks: cold run logs both detours + the encoder flag; the output MKV
# carries HDR10+ frame side data; no Annex-B temps survive; the warm run
# reuses the cache and runs NO tool and NO copy.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-hdr10plus-mp4.ps1
#            -Source <path>   override the sample source file
param(
    [string]$Source = '',
    [switch]$Keep
)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if (-not $Source) { $Source = Join-Path $root 'Test-samples\See-HDR10plus.mp4' }
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\hdr10plus-mp4'
$fails = 0
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

function New-Mp4HdrJob([int]$id, [string]$srcPath, [string]$outPath) {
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
        "crf": 40.0,
        "filters": {},
        "audio": {}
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

Write-Host "== EssenCoder HDR10+-in-MP4 test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
if (-not (Test-Path $Source)) {
    throw "source not found: $Source`n  recreate the local sample (see the header comment) or pass -Source <path>"
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

# --- 1) sample: 12 s video-only stream copy, unique name (cold cache) -----
$stamp = (Get-Date).Ticks
$src = Join-Path $work "see12-$stamp.mp4"
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -t 12 -i `"$Source`" -map 0:v:0 -c copy -an -sn `"$src`""
Check ($LASTEXITCODE -eq 0) 'sample cut from the real HDR10+ MP4' "exit=$LASTEXITCODE"
$sides = & $ffprobe -v error -select_streams v:0 -read_intervals "%+#5" -show_frames `
    -show_entries frame=side_data_list -of default=nw=1 $src 2>&1 | Out-String
Check ($sides -match 'HDR10\+') 'sample carries the HDR10+ SEI' ($sides.Substring(0, [Math]::Min(200, $sides.Length)))
Check ($sides -match 'Dolby Vision') 'sample carries the Dolby Vision RPU too' ''

# --- 2) job A: cold run - detours + flags + no temp leftovers --------------
Write-Host "`n-- A: cold run (detour expected for DV and HDR10+)"
$outA = Join-Path $work 'out-a.mkv'
$jobA = Join-Path $work 'a.json'
[IO.File]::WriteAllText($jobA, (New-Mp4HdrJob 931 $src $outA), $utf8NoBom)
$runA = Run-Job 'a' $jobA
Check ($script:exitCode -eq 0) 'A: job exit 0' "exit=$script:exitCode"
Check ($runA -match 'FINAL ok=true') 'A: FINAL ok=true' ($runA -split "`n" | Select-String 'FINAL' | Out-String)
Check ($runA -match '(?i)copying the video stream to an Annex-B bitstream first \(dovi_tool') `
    'A: DV detour logged' ''
Check ($runA -match '(?i)copying the video stream to an Annex-B bitstream first \(hdr10plus_tool') `
    'A: HDR10+ detour logged' ($runA -split "`n" | Select-String 'Annex-B' | Out-String)
Check ($runA -match 'hdr10plus-.*\.json|reordering metadata') 'A: the HDR10+ JSON was produced' ''
Check (Test-Path $outA) 'A: output MKV exists' ''
# The encoder consumed the JSON: its --hdr10plus-json flag is in the command line.
$logsDir = Join-Path (Split-Path $exe) 'data\logs'
$jobLog = (Get-ChildItem $logsDir -Filter 'encode-*.log' -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1)
$enc = if ($jobLog) { (Get-Content $jobLog.FullName -ErrorAction SilentlyContinue) -join "`n" } else { '' }
$combined = $runA + "`n" + $enc
Check ($combined -match '--hdr10plus-json') 'A: the HDR10+ JSON reached the encoder (--hdr10plus-json)' ''
$sidesOut = & $ffprobe -v error -select_streams v:0 -read_intervals "%+#5" -show_frames `
    -show_entries frame=side_data_list -of default=nw=1 $outA 2>&1 | Out-String
Check ($sidesOut -match 'HDR10\+|SMPTE2094-40') 'A: the OUTPUT MKV carries HDR10+ frame side data' `
    ($sidesOut.Substring(0, [Math]::Min(200, $sidesOut.Length)))
$left = Get-ChildItem (Split-Path $outA) -File | Where-Object { $_.Name -match 'annexb' }
Check ($left.Count -eq 0) 'A: no Annex-B temp left next to the output' ($left.Name -join ', ')
$dvLeft = Get-ChildItem (Split-Path $outA) -File | Where-Object { $_.Name -match 'dvtemp|hdr10plus-temp' }
Check ($dvLeft.Count -eq 0) 'A: no extraction temp left' ($dvLeft.Name -join ', ')

# --- 3) job B: warm run - cache hit, no tool, no copy ----------------------
Write-Host "`n-- B: warm run (cache hit expected, no copy, no tool)"
$outB = Join-Path $work 'out-b.mkv'
$jobB = Join-Path $work 'b.json'
[IO.File]::WriteAllText($jobB, (New-Mp4HdrJob 932 $src $outB), $utf8NoBom)
$runB = Run-Job 'b' $jobB
Check ($script:exitCode -eq 0) 'B: job exit 0' "exit=$script:exitCode"
Check ($runB -match 'FINAL ok=true') 'B: FINAL ok=true' ''
Check ($runB -match 'reusing the cached hdr10plus_tool extraction') 'B: HDR10+ cache reused' `
    ($runB -split "`n" | Select-String 'reusing' | Out-String)
Check ($runB -match 'reusing the cached dovi_tool extraction') 'B: DV cache reused' ''
Check ($runB -notmatch 'copying the video stream to an Annex-B') 'B: no Annex-B copy on the warm run' ''
Check (Test-Path $outB) 'B: output MKV exists' ''

$allLeft = Get-ChildItem $work -File | Where-Object { $_.Name -match 'annexb' }
Check ($allLeft.Count -eq 0) 'no Annex-B temp anywhere in the work folder' ($allLeft.Name -join ', ')

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== RESULT: $fails fail(s) =="
exit ($fails -gt 0)
