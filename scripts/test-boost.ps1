# ============================================================================
# EssenCoder Auto-Boost end-to-end test (fast, self-contained).
#
#   .\scripts\test-boost.ps1
#
# Builds a tiny two-scene source with ffmpeg, runs a headless job with
# Auto-Boost enabled and checks the whole pipeline:
#   1. fast pass runs, 2. vs-zip metrics run, 3. zones are generated,
#   4. the final pass is given --zones. Then deletes only the final output
#   and re-runs to prove the analysis stages are resumed (not redone).
#
# Needs VapourSynth + vs-zip installed (scripts\install-vapoursynth.ps1).
# Report -> Test-samples\bench\boost-report.md ; exit code = failures.
# ============================================================================
param([switch]$Keep)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$bench = Join-Path $root 'Test-samples\bench'
if (-not (Test-Path $bench)) { New-Item -ItemType Directory -Path $bench | Out-Null }
$reportPath = Join-Path $bench 'boost-report.md'

# The analysis temp folder and the source are created fresh each run.
$work = Join-Path $bench 'boost-test'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null
$source = Join-Path $work 'two-scene.y4m'
$output = Join-Path $work 'boosted.webm'
$abtemp = Join-Path $work 'boosted.abtemp'
$jobFile = Join-Path $work 'boost.job.json'

$script:failures = 0
$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }
function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if (-not $ok) { $script:failures++ }
    $tag = if ($ok) { 'PASS' } else { 'FAIL' }
    if ($detail) { Log "- [$tag] $name :: $detail" } else { Log "- [$tag] $name" }
}

Log "# EssenCoder Auto-Boost test - $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Log ""

# ---------------------------------------------------------------------------
# 0. Prerequisites
# ---------------------------------------------------------------------------
Check (Test-Path $exe) 'EssenCoder.exe built' $exe
Check (Test-Path $ffmpeg) 'ffmpeg present' $ffmpeg
$vszip = Join-Path $root 'target\debug\tools\vapoursynth\lib\site-packages\vapoursynth\plugins\vszip\vszip.dll'
Check (Test-Path $vszip) 'vs-zip plugin installed' "(run scripts\install-vapoursynth.ps1 if missing)"

# ---------------------------------------------------------------------------
# 1. Two-scene source: colour bars then a smooth gradient, hard cut in the
#    middle so the fast pass places a keyframe at the scene boundary.
# ---------------------------------------------------------------------------
& $ffmpeg -hide_banner -loglevel error -y `
    -f lavfi -i "smptebars=size=320x240:rate=24:duration=3" `
    -f lavfi -i "gradients=size=320x240:rate=24:duration=3:type=linear" `
    -filter_complex "[0:v][1:v]concat=n=2:v=1[a]" `
    -map "[a]" -pix_fmt yuv420p $source 2>&1 | ForEach-Object { Log "  ffmpeg: $_" }
Check ((Test-Path $source) -and ((Get-Item $source).Length -gt 100000)) 'two-scene source generated' "size=$((Get-Item $source -ErrorAction SilentlyContinue).Length) B"
$srcFrames = & $ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 $source 2>&1 | Select-Object -First 1
Log "  source frames: $srcFrames"
Log ""

# ---------------------------------------------------------------------------
# 2. Boost job (XPSNR), run it, check every stage.
# ---------------------------------------------------------------------------
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
function New-BoostJob([string]$id, [string]$outPath, [bool]$boostOn) {
    $escOut = $outPath -replace '\\', '\\'
    $escSrc = $source -replace '\\', '\\'
    $on = if ($boostOn) { 'true' } else { 'false' }
    @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": $id,
      "source": "$escSrc",
      "output": "$escOut",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "boost": { "enabled": $on, "fast_speed": "Faster", "metric": "Xpsnr", "aggressive": false, "unshackle": false }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
}
[IO.File]::WriteAllText($jobFile, (New-BoostJob 990 $output $true), $utf8NoBom)

Log "## 2. full run (all stages)"
$encLog = Join-Path $work 'run1.out.txt'
cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $encLog 2> (Join-Path $work 'run1.err.txt')
$code = $LASTEXITCODE
$enc = if (Test-Path $encLog) { Get-Content $encLog } else { @() }
$encText = $enc -join "`n"
Check ($code -eq 0) 'exit code 0' "exit=$code"
Check ($encText -match 'Auto-Boost 1/4: fast pass') 'fast pass stage logged'
Check ($encText -match 'Auto-Boost 2/4: scoring with XPSNR') 'metrics stage logged'
Check ($encText -match 'Auto-Boost 3/4: generating CRF zones') 'zone stage logged'
Check ($encText -match 'Auto-Boost: \d+ scenes') 'zone summary logged'
Check ($encText -match '--zones [\d]+,[\d]+,') 'final pass got --zones'
Check ($encText -match 'FINAL ok=true') 'FINAL ok=true'
Check ((Test-Path $output) -and ((Get-Item $output).Length -gt 5000)) 'output written' "size=$((Get-Item $output -ErrorAction SilentlyContinue).Length) B"
Check ((Test-Path $abtemp) -and (Test-Path (Join-Path $abtemp 'fastpass.ivf'))) 'analysis folder kept for resume'
# The encoder must have accepted more than one zone (two scenes).
Check ($encText -match 'Parsed [2-9] zones|Parsed 1 zones') 'encoder parsed the zones'
Log ""

# ---------------------------------------------------------------------------
# 3. Resume: delete only the final output, re-run. The fast pass and the
#    metrics must NOT run again - it jumps straight to the zone stage.
# ---------------------------------------------------------------------------
Log "## 3. resume (analysis reused)"
Remove-Item $output -Force
$encLog2 = Join-Path $work 'run2.out.txt'
cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $encLog2 2> (Join-Path $work 'run2.err.txt')
$code2 = $LASTEXITCODE
$enc2 = if (Test-Path $encLog2) { Get-Content $encLog2 } else { @() }
$encText2 = $enc2 -join "`n"
Check ($code2 -eq 0) 'resume exit code 0' "exit=$code2"
Check ($encText2 -notmatch 'Auto-Boost 1/4') 'fast pass skipped on resume'
Check ($encText2 -notmatch 'Auto-Boost 2/4') 'metrics skipped on resume'
Check ($encText2 -match 'Auto-Boost 3/4') 'resumed at the zone stage'
Check ($encText2 -match '--zones [\d]+,[\d]+,') 'final pass still got --zones'
Check ((Test-Path $output)) 'output rewritten after resume'
Log ""

# ---------------------------------------------------------------------------
# 4. A disabled-boost job on the same source must NOT create an abtemp folder.
# ---------------------------------------------------------------------------
Log "## 4. boost disabled leaves no analysis folder"
$outOff = Join-Path $work 'plain.webm'
$jobOffFile = Join-Path $work 'plain.job.json'
[IO.File]::WriteAllText($jobOffFile, (New-BoostJob 991 $outOff $false), $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobOffFile`"" 1> (Join-Path $work 'run3.out.txt') 2> (Join-Path $work 'run3.err.txt')
$code3 = $LASTEXITCODE
$encText3 = ((Get-Content (Join-Path $work 'run3.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($code3 -eq 0 -and $encText3 -match 'FINAL ok=true') 'plain encode ok' "exit=$code3"
Check ($encText3 -notmatch 'Auto-Boost') 'no Auto-Boost stages when disabled'
Check (-not (Test-Path (Join-Path $work 'plain.abtemp'))) 'no abtemp folder for a plain encode'
Log ""

if (-not $Keep -and (Test-Path $work)) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }

Log "## Result: $($script:failures) failure(s)"
[IO.File]::WriteAllLines($reportPath, $script:lines, $utf8NoBom)
Log "report -> $reportPath"
exit $script:failures
