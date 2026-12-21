# EssenCoder - HDR10 static metadata survives the pipe (AGENTS.md item 74).
# Field bug: the HDR page said "none found in the source" for a file that
# carries a mastering display, the Video page listed no mastering luminance,
# and a FILTERED (piped) HDR10 encode sent no --mastering-display at all, so
# the output lost the block an HDR10 player maps the picture by.
#
# Root cause (measured with the bundled ffmpeg 8.1.2 on two files of the same
# family): ffprobe prints the mastering values as rationals in TWO shapes.
#   Riddick-ORIG.mkv / See-ORIG.mkv   "35400/50000"      "10000000/10000"
#   Hope-ORIG.mkv                     "11878269/16777216" "250/1"
# The parse took the NUMERATOR only - right for the first shape, and for the
# second it clamped every coordinate to 65535, which `is_plausible` rejects as
# a "nothing configured" block (item 44's guard). The fix evaluates the
# fraction and re-scales to the CTA-861.3 unit, which is right for both.
#
# Sample: a permanent LOCAL file (Test-samples, gitignored) - a 10 s stream
# copy of the user's HDR10 cut, from 0, no -ss. Recreate if missing:
#   ffmpeg -t 10 -i Test-samples\Hope-ORIG.mkv -map 0:v:0 -map 0:a:0 -c copy Test-samples\Hope-HDR10-10s.mkv
# It is kept because the reduced-fraction shape is what the bug is about - a
# file printed the other way would pass the test while the bug stayed.
#
# Checks: the sample really is the reduced shape; the PIPED job (resize ->
# VapourSynth) stamps the probed mastering display and content light, with no
# "no plausible mastering" warning, and its output carries both blocks back
# (the WebM privacy strip included); the DIRECT job sends no flags and its
# output still carries them (the encoder reads the container - item 72); no
# temp leftovers.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-hdr-static.ps1
#            -Source <path>   override the HDR10 sample file
param(
    [string]$Source = '',
    [switch]$Keep
)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if (-not $Source) { $Source = Join-Path $root 'Test-samples\Hope-HDR10-10s.mkv' }
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\hdr-static'
$fails = 0
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

# A job on the HDR10 sample. $resize sends the picture through VapourSynth,
# which is the path where the app must write the HDR10 flags itself.
function New-HdrJob([int]$id, [string]$srcPath, [string]$outPath, [bool]$resize) {
    $escS = $srcPath.Replace('\', '\\')
    $escO = $outPath.Replace('\', '\\')
    $filters = if ($resize) {
        '"resize": { "enabled": true, "width": 1920, "keep_aspect": true }'
    } else { '' }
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
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 40.0,
        "filters": { $filters }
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

function FrameSideData([string]$path) {
    (& $ffprobe -v error -select_streams v:0 -read_intervals "%+#3" -show_frames `
        -show_entries frame=side_data_list -of default=nw=1 $path 2>&1 | Out-String)
}

# The mastering block as JSON, because the shape of its values is what this
# test is about (`default=nw=1` prints key=value and hides the quotes).
function MasteringJson([string]$path) {
    (& $ffprobe -v error -select_streams v:0 -read_intervals "%+#1" -show_frames `
        -show_entries frame=side_data_list -of json $path 2>&1 | Out-String)
}

Write-Host "== EssenCoder HDR10 static metadata test =="
foreach ($f in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $f)) { throw "missing: $f (cargo build first)" }
}
if (-not (Test-Path $Source)) {
    throw "source not found: $Source`n  recreate the local sample (see the header comment) or pass -Source <path>"
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

# --- 1) the sample must BE the reduced-fraction shape -----------------------
$sides = FrameSideData $Source
Check ($sides -match 'Mastering display metadata') 'sample carries a mastering display' ''
$masterJson = MasteringJson $Source
Check ($masterJson -match '"red_x":\s*"(\d+)/16777216"') `
    'sample prints it in the reduced shape (the one the old parse dropped)' `
    (($masterJson -split "`n" | Select-String 'red_x' | Select-Object -First 1 | Out-String).Trim())
Check ($sides -match 'Content light level metadata') 'sample carries a content light block' ''

# --- 2) piped job: the app must stamp what it probed -----------------------
Write-Host "`n-- A: filtered job (resize -> VapourSynth): the flags must be on the line"
$outA = Join-Path $work 'piped.webm'
$jobA = Join-Path $work 'piped.json'
[IO.File]::WriteAllText($jobA, (New-HdrJob 941 $Source $outA $true), $utf8NoBom)
$runA = Run-Job 'piped' $jobA
Check ($script:exitCode -eq 0) 'A: job exit 0' "exit=$script:exitCode"
Check ($runA -match 'FINAL ok=true') 'A: FINAL ok=true' ($runA -split "`n" | Select-String 'FINAL' | Out-String)
Check ($runA -match 'HDR flags for the pipe') 'A: the job really ran through the pipe' ''
Check ($runA -match '--mastering-display G\(0\.17,0\.797\).*L\(250,0\.05\)') `
    'A: the probed mastering display reached the encoder' `
    (($runA -split "`n" | Select-String 'mastering-display' | Select-Object -First 1 | Out-String).Trim())
Check ($runA -match '--content-light 250,100') 'A: the content light reached the encoder' ''
Check ($runA -notmatch 'without plausible mastering-display') `
    'A: no "HDR without plausible mastering" warning' ''
$outSidesA = FrameSideData $outA
Check ($outSidesA -match 'Mastering display metadata') `
    'A: the OUTPUT carries the mastering display back' ($outSidesA.Substring(0, [Math]::Min(200, $outSidesA.Length)))
Check ($outSidesA -match 'Content light level metadata') 'A: the OUTPUT carries the content light back' ''

# --- 3) direct job: no flags, the encoder reads the container (item 72) ----
Write-Host "`n-- B: unfiltered job: no flags expected, the file still carries the block"
$outB = Join-Path $work 'direct.webm'
$jobB = Join-Path $work 'direct.json'
[IO.File]::WriteAllText($jobB, (New-HdrJob 942 $Source $outB $false), $utf8NoBom)
$runB = Run-Job 'direct' $jobB
Check ($script:exitCode -eq 0) 'B: job exit 0' "exit=$script:exitCode"
Check ($runB -match 'FINAL ok=true') 'B: FINAL ok=true' ''
Check ($runB -notmatch 'HDR flags for the pipe') 'B: no pipe, no flags line' ''
Check ($runB -notmatch '--mastering-display') 'B: the command line carries no --mastering-display' ''
$outSidesB = FrameSideData $outB
Check ($outSidesB -match 'Mastering display metadata') `
    'B: the OUTPUT still carries the mastering display (the encoder read the source)' `
    ($outSidesB.Substring(0, [Math]::Min(200, $outSidesB.Length)))

# --- 4) temp hygiene -------------------------------------------------------
$left = Get-ChildItem $work -File | Where-Object { $_.Name -match 'temp|essencoder-|\.ivf$|\.y4m$' }
Check ($left.Count -eq 0) 'no temp file left in the work folder' ($left.Name -join ', ')

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== RESULT: $fails fail(s) =="
exit ($fails -gt 0)
