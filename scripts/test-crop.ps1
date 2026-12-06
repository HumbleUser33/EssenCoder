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

if (-not $Keep -and (Test-Path $work)) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }

Log "## Result: $($script:failures) failure(s)"
[IO.File]::WriteAllLines($reportPath, $script:lines, $utf8NoBom)
Log "report -> $reportPath"
exit $script:failures
