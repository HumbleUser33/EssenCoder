# ============================================================================
# EssenCoder crop end-to-end test (fast, self-contained).
#
#   .\scripts\test-crop.ps1
#
# Builds a 1920x1080 video with 140px black bars, then runs headless jobs:
#   1. crop only        -> encoder-native --crop, output must be 1920x800;
#   2. crop + resize    -> VapourSynth path, std.Crop before the resize,
#                          aspect derived from the CROPPED frame (960x400);
#   3. crop + Auto-Boost-> fast pass, metrics and final pass all agree on
#                          the cropped geometry;
#   4. invalid crop     -> the job must fail with "invalid crop".
#   5. Dolby Vision L5  -> (needs Test-samples\Ghostbusters-ORIG.mkv) the
#                          active-area metadata is re-computed for a crop
#                          on a patched segment, verified, and the DV
#                          layer survives the encode.
#   6. crop on a .y4m   -> the encoder cannot crop raw inputs, so the job
#                          must be forced through the VapourSynth pipe.
#   7. cropdetect round -> a true 42/42 letterbox must come back 42/42
#                          (ffmpeg's default round=16 re-centers the box
#                          and eats rows) - needs Test-samples\Endgame-ORIG.mkv.
#
# Needs VapourSynth + vs-zip installed (scripts\install-vapoursynth.ps1).
# Report -> Test-samples\bench\crop-report.md ; exit code = failures.
# ============================================================================
param([switch]$Keep)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$bench = Join-Path $root 'Test-samples\bench'
if (-not (Test-Path $bench)) { New-Item -ItemType Directory -Path $bench | Out-Null }
$reportPath = Join-Path $bench 'crop-report.md'

$work = Join-Path $bench 'crop-test'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null
$source = Join-Path $work 'bars.mp4'

$script:failures = 0
$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }
function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if (-not $ok) { $script:failures++ }
    $tag = if ($ok) { 'PASS' } else { 'FAIL' }
    if ($detail) { Log "- [$tag] $name :: $detail" } else { Log "- [$tag] $name" }
}
function Probe-Size([string]$path) {
    (& $ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 $path 2>&1 | Select-Object -First 1)
}
function Run-Job([string]$name, [string]$jobJson, [string]$outFile) {
    $jobFile = Join-Path $work "$name.job.json"
    [IO.File]::WriteAllText($jobFile, $jobJson, (New-Object System.Text.UTF8Encoding($false)))
    $encLog = Join-Path $work "$name.out.txt"
    cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $encLog 2> (Join-Path $work "$name.err.txt")
    $code = $LASTEXITCODE
    $text = ((Get-Content $encLog -ErrorAction SilentlyContinue) -join "`n")
    return @{ code = $code; text = $text }
}

Log "# EssenCoder crop test - $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Log ""

# ---------------------------------------------------------------------------
# 0. Prerequisites + source: white 1920x800 content centered in a 1920x1080
#    frame -> exactly 140px black bars top and bottom.
# ---------------------------------------------------------------------------
Check (Test-Path $exe) 'EssenCoder.exe built' $exe
Check (Test-Path $ffmpeg) 'ffmpeg present' $ffmpeg
& $ffmpeg -hide_banner -loglevel error -y `
    -f lavfi -i "testsrc2=s=1920x800:r=25:d=4" `
    -vf "pad=1920:1080:0:140:black" -c:v libx264 -preset ultrafast -pix_fmt yuv420p $source 2>&1 | ForEach-Object { Log "  ffmpeg: $_" }
Check ((Test-Path $source) -and ((Get-Item $source).Length -gt 10000)) 'barred source generated' "size=$((Get-Item $source -ErrorAction SilentlyContinue).Length) B"
Log ""

$escSrc = $source -replace '\\', '\\'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

# ---------------------------------------------------------------------------
# 1. Crop only: no other filter -> direct path, encoder-native --crop.
# ---------------------------------------------------------------------------
Log "## 1. crop only (encoder --crop)"
$out1 = Join-Path $work 'cropped.webm'
$job1 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 900,
      "source": "$escSrc",
      "output": "$($out1 -replace '\\', '\\')",
      "settings": {
        "speed": "Fast",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "filters": { "crop": { "left": 0, "top": 140, "right": 0, "bottom": 140 } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'crop-direct' $job1 $out1
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'direct crop encode ok' "exit=$($r.code)"
Check ($r.text -match '--crop 1920:800:0:140') 'encoder got --crop 1920:800:0:140'
$size1 = Probe-Size $out1
Check ($size1 -eq '1920,800') 'output is 1920x800' "ffprobe: $size1"
Log ""

# ---------------------------------------------------------------------------
# 2. Crop + resize: pipeline path. std.Crop must run before the resize and
#    keep_aspect must use the CROPPED aspect: 960 x (800/2) = 960x400.
# ---------------------------------------------------------------------------
Log "## 2. crop + resize (VapourSynth std.Crop)"
$out2 = Join-Path $work 'cropped-resized.webm'
$job2 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 901,
      "source": "$escSrc",
      "output": "$($out2 -replace '\\', '\\')",
      "settings": {
        "speed": "Fast",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "filters": {
          "crop": { "left": 0, "top": 140, "right": 0, "bottom": 140 },
          "resize": { "enabled": true, "width": 960, "keep_aspect": true }
        }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'crop-resize' $job2 $out2
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'pipeline crop encode ok' "exit=$($r.code)"
$size2 = Probe-Size $out2
Check ($size2 -eq '960,400') 'output is 960x400 (post-crop aspect)' "ffprobe: $size2"
Log ""

# ---------------------------------------------------------------------------
# 3. Crop + Auto-Boost: fast pass, metrics and final pass must agree on the
#    cropped geometry (a mismatch would fail in the vs-zip comparison).
# ---------------------------------------------------------------------------
Log "## 3. crop + Auto-Boost (geometry consistency)"
$out3 = Join-Path $work 'boosted-cropped.webm'
$job3 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 902,
      "source": "$escSrc",
      "output": "$($out3 -replace '\\', '\\')",
      "settings": {
        "speed": "Fast",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "boost": { "enabled": true, "fast_speed": "Faster", "metric": "Xpsnr", "aggressive": false, "unshackle": false },
        "filters": { "crop": { "left": 0, "top": 140, "right": 0, "bottom": 140 } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'boost-crop' $job3 $out3
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'boost + crop encode ok' "exit=$($r.code)"
Check ($r.text -match 'Auto-Boost 1/4: fast pass') 'fast pass ran'
Check ($r.text -match 'Auto-Boost 2/4: scoring') 'metrics ran'
Check ($r.text -match '--crop 1920:800:0:140') 'fast pass got --crop'
$size3 = Probe-Size $out3
Check ($size3 -eq '1920,800') 'boost output is 1920x800' "ffprobe: $size3"
Log ""

# ---------------------------------------------------------------------------
# 4. Invalid crop (swallows the frame): must fail with a readable reason.
# ---------------------------------------------------------------------------
Log "## 4. invalid crop is rejected"
$out4 = Join-Path $work 'badcrop.webm'
$job4 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 903,
      "source": "$escSrc",
      "output": "$($out4 -replace '\\', '\\')",
      "settings": {
        "speed": "Fast",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "filters": { "crop": { "top": 1000, "bottom": 1000 } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'bad-crop' $job4 $out4
Check ($r.code -ne 0) 'invalid crop fails' "exit=$($r.code)"
Check ($r.text -match 'invalid crop') 'failure reason mentions the crop'
Check (-not (Test-Path $out4)) 'no output file written'
Log ""

# ---------------------------------------------------------------------------
# 5. Dolby Vision L5 crop guard (needs the Ghostbusters P8 sample).
#    A 2s segment gets fake L5 letterbox bars (L100 R100 T140 B140)
#    injected with dovi_tool; cropping 40 top/bottom must leave the
#    active area at L100 T100 R100 B100, verified by the worker before
#    the encode, and the DV layer must survive into the MKV.
#    5b runs the un-patched segment (offsets all zero): no change needed.
# ---------------------------------------------------------------------------
$gb = Join-Path $root 'Test-samples\Ghostbusters-ORIG.mkv'
$dovi = Join-Path $root 'target\debug\tools\dovi_tool\dovi_tool.exe'
if (-not (Test-Path $gb)) {
    Log "## 5. Dolby Vision L5 guard: SKIPPED (Test-samples\Ghostbusters-ORIG.mkv absent)"
    Log ""
}
elseif (-not (Test-Path $dovi)) {
    Log "## 5. Dolby Vision L5 guard: SKIPPED (dovi_tool not installed)"
    Log ""
}
else {
    Log "## 5. Dolby Vision L5 crop guard"
    # ffmpeg/dovi_tool chatter on stderr is normal here; judge by file checks.
    $ErrorActionPreference = 'Continue'
    $seg = Join-Path $work 'gb-seg.hevc'
    & $ffmpeg -hide_banner -loglevel error -y -ss 40 -t 2 -i $gb -c copy -bsf:v hevc_mp4toannexb $seg 2>&1 |
        ForEach-Object { Log "  ffmpeg: $_" }
    $rpu = Join-Path $work 'gb-seg.rpu'
    & $dovi extract-rpu -i $seg -o $rpu | Out-Null
    $cfg = Join-Path $work 'gb-l5.json'
    '{"active_area":{"crop":false,"presets":[{"id":0,"left":100,"right":100,"top":140,"bottom":140}],"edits":{"all":0}}}' |
        Set-Content -Encoding ascii $cfg
    $mod = Join-Path $work 'gb-seg-mod.rpu'
    & $dovi editor -i $rpu -j $cfg -o $mod | Out-Null
    $fixed = Join-Path $work 'gb-seg-fixed.hevc'
    & $dovi inject-rpu -i $seg -r $mod -o $fixed | Out-Null
    Check ((Test-Path $fixed) -and ((Get-Item $fixed).Length -gt 10000)) 'patched DV segment built' $fixed
    Log ""

    # 5a. patched bars + a 40px crop -> offsets recomputed, encoded patched.
    Log "### 5a. non-zero L5 rewritten for the crop"
    $out5 = Join-Path $work 'dv-guard.mkv'
    $job5 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 950,
      "source": "$($fixed -replace '\\', '\\')",
      "output": "$($out5 -replace '\\', '\\')",
      "settings": {
        "speed": "Fast",
        "container": "Mkv",
        "rate_control": "Crf",
        "crf": 40.0,
        "filters": { "crop": { "left": 0, "top": 40, "right": 0, "bottom": 40 } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    $r = Run-Job 'dv-guard' $job5 $out5
    Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'DV + crop encode ok' "exit=$($r.code)"
    Check ($r.text -match 'rewritten for the crop and verified \(target L100 T100 R100 B100\)') `
        'L5 rewritten and verified (L100 T100 R100 B100)'
    Check ($r.text -match 'dvtemp-crop\.rpu') 'encoder got the patched RPU'
    Check ($r.text -notmatch 'encoding WITHOUT the DV layer') 'DV layer not dropped'
    $size5 = Probe-Size $out5
    Check ($size5 -eq '3840,1526') 'output is 3840x1526 (cropped)' "ffprobe: $size5"
    $side5 = (& $ffprobe -v error -select_streams v:0 -show_entries stream_side_data_list -print_format json $out5 2>$null) -join ''
    Check ($side5 -match 'DOVI configuration record') 'DOVI config record in the output MKV'
    Log ""

    # 5b. un-patched segment: L5 offsets are zero, so any crop is consistent.
    Log "### 5b. zero-offset L5 passes through unchanged"
    $out5b = Join-Path $work 'dv-zero.mkv'
    $job5b = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 951,
      "source": "$($seg -replace '\\', '\\')",
      "output": "$($out5b -replace '\\', '\\')",
      "settings": {
        "speed": "Fast",
        "container": "Mkv",
        "rate_control": "Crf",
        "crf": 40.0,
        "filters": { "crop": { "left": 0, "top": 40, "right": 0, "bottom": 40 } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    $r = Run-Job 'dv-zero' $job5b $out5b
    Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'zero-offset encode ok' "exit=$($r.code)"
    Check ($r.text -match 'already describes a full frame') 'no-change path logged'
    Check ($r.text -notmatch 'dvtemp-crop\.rpu') 'encoder got the plain RPU'
    $ErrorActionPreference = 'Stop'
    Log ""
}

# ---------------------------------------------------------------------------
# 6. Crop on a raw .y4m: the encoder refuses its own --crop there
#    ("crop requires an FFMS2 container input"), so even a crop-only job
#    must go through the VapourSynth pipe (std.Crop) instead.
# ---------------------------------------------------------------------------
Log "## 6. crop on a raw .y4m (forced VapourSynth pipe)"
$y4m = Join-Path $work 'bars.y4m'
& $ffmpeg -hide_banner -loglevel error -y `
    -f lavfi -i "testsrc2=s=640x400:r=25:d=2" `
    -vf "pad=640:480:0:40:black" -pix_fmt yuv420p $y4m 2>&1 | ForEach-Object { Log "  ffmpeg: $_" }
Check ((Test-Path $y4m)) 'y4m source generated' $y4m
$out6 = Join-Path $work 'y4m-crop.webm'
$job6 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 904,
      "source": "$($y4m -replace '\\', '\\')",
      "output": "$($out6 -replace '\\', '\\')",
      "settings": {
        "speed": "Fast",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "filters": { "crop": { "left": 0, "top": 40, "right": 0, "bottom": 40 } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'y4m-crop' $job6 $out6
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'y4m + crop encodes fine' "exit=$($r.code)"
Check ($r.text -match 'using the VapourSynth pipe \(std\.Crop\)') 'the forced pipe is logged'
Check ($r.text -notmatch '--crop 640:') 'the encoder --crop is never used'
$size6 = Probe-Size $out6
Check ($size6 -eq '640,400') 'output is 640x400 (cropped)' "ffprobe: $size6"
Log ""

# ---------------------------------------------------------------------------
# 7. cropdetect rounding (Endgame regression): a true 42/42 letterbox must
#    come back 42/42. ffmpeg's cropdetect default round=16 rounded the box
#    to h=2064 and re-centered it, so detection reported 48/48 - six rows
#    of real picture eaten. Frame 716 (t=29.85 s at 24 fps) has content
#    verified row-by-row at exactly rows 42..2117.
# ---------------------------------------------------------------------------
$endgame = Join-Path $root 'Test-samples\Endgame-ORIG.mkv'
if (-not (Test-Path $endgame)) {
    Log "## 7. cropdetect rounding: SKIPPED (Test-samples\Endgame-ORIG.mkv absent)"
    Log ""
}
else {
    Log "## 7. cropdetect rounding (a true 42/42 stays 42/42)"
    $cd = & $exe --crop-detect $endgame --crop-detect-at 29.85 2>&1 | Out-String
    $raw = ($cd -split "`n" | Select-String 'CROPDETECT-RAW' | Select-Object -First 1) -as [string]
    $merged = ($cd -split "`n" | Select-String 'CROPDETECT merged' | Select-Object -First 1) -as [string]
    Check ($cd -match 'CROPDETECT-RAW w=3840 h=2076 x=0 y=42') `
        'round=2 keeps the true box 3840x2076+0+42' $raw
    Check ($cd -notmatch 'h=2064') 'no 16px-rounded box (h=2064) anywhere'
    Check ($cd -match 'CROPDETECT merged l=0 t=42 r=0 b=42') 'merged borders are 42/42 exactly' $merged
    Log ""
}

if (-not $Keep -and (Test-Path $work)) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }

Log "## Result: $($script:failures) failure(s)"
[IO.File]::WriteAllLines($reportPath, $script:lines, $utf8NoBom)
Log "report -> $reportPath"
exit $script:failures
