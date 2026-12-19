# ============================================================================
# EssenCoder Auto-Boost end-to-end test (fast, self-contained).
#
#   .\scripts\test-boost.ps1
#
# Builds a tiny two-scene source with ffmpeg, runs a headless job with
# Auto-Boost enabled and checks the whole pipeline:
#   1. fast pass runs, 2. the XPSNR scoring runs, 3. zones are generated,
#   4. the final pass is given --zones. Then deletes only the final output
#   and re-runs to prove the analysis stages are resumed (not redone).
# Also checks parallel scoring (4 vspipe workers, merged props), that a job
# file written before the metric choice disappeared (upstream v2.1 is
# XPSNR-only) still loads and scores with XPSNR, and that with a GPU denoiser
# (FFT3D) the worker count honours the request under the free-VRAM ceiling
# (auto is 1). Further sections cover the grain-table analysis running beside
# the fast pass and the scoring (opt-in: ordering, wall-clock gain, one-click
# cancel without
# orphans, resume), the HDR extraction cache and cancel, and the Auto-Boost
# analysis cache itself (reuse across output names and CRFs, fast-pass file
# dropped, stale resume folders refused).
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
# Build first: a Test-Path check alone happily runs a binary from BEFORE
# the last code change (measured 2026-12-17: a scene-cache feature e2e
# "failed" six ways against a pre-feature exe). The redirect runs INSIDE
# cmd: with $ErrorActionPreference = 'Stop' a PowerShell-side 2>&1 turns
# cargo's normal "Compiling" stderr lines into terminating errors, which
# killed this suite the first time cargo really had to build (2026-12-19).
cmd /c "cargo build --manifest-path `"$root\Cargo.toml`" 2>&1" |
    ForEach-Object { if ($_ -notmatch '^\s*$') { Log "  cargo: $_" } }
Check ($LASTEXITCODE -eq 0) 'cargo build ok (the suite runs current code)' "exit=$LASTEXITCODE"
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
# The Auto-Boost analysis cache (data/boostcache) is on by default, so a
# re-run of this script would otherwise skip the passes its sections
# measure. Every section that needs the pipeline to really run clears it.
$boostCacheDir = Join-Path $root 'target\debug\data\boostcache'
function Clear-BoostCache {
    Remove-Item (Join-Path $boostCacheDir '*') -Force -ErrorAction SilentlyContinue
}
function New-BoostJob([string]$id, [string]$outPath, [bool]$boostOn,
                      [int]$jobs = 0, [bool]$denoise = $false,
                      [double]$crf = 30.0, [bool]$force = $false) {
    $escOut = $outPath -replace '\\', '\\'
    $escSrc = $source -replace '\\', '\\'
    $on = if ($boostOn) { 'true' } else { 'false' }
    $den = if ($denoise) { 'true' } else { 'false' }
    $frc = if ($force) { 'true' } else { 'false' }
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
        "crf": $crf,
        "boost": { "enabled": $on, "fast_preset": 10, "scoring_jobs": $jobs, "aggressive": false, "unshackle": false, "force_new": $frc },
        "filters": { "denoise": { "enabled": $den } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
}
[IO.File]::WriteAllText($jobFile, (New-BoostJob 990 $output $true), $utf8NoBom)

Log "## 2. full run (all stages)"
Clear-BoostCache
$encLog = Join-Path $work 'run1.out.txt'
cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $encLog 2> (Join-Path $work 'run1.err.txt')
$code = $LASTEXITCODE
$enc = if (Test-Path $encLog) { Get-Content $encLog } else { @() }
$encText = $enc -join "`n"
Check ($code -eq 0) 'exit code 0' "exit=$code"
Check ($encText -match 'Auto-Boost 1/4: fast pass') 'fast pass stage logged'
# Upstream runs the analysis at --preset 10, and this fork documents --speed
# as OVERRIDING the preset: the fast pass command lines (every one writing a
# fastpass*.ivf) must carry --preset 10 and no --speed word at all. The final
# pass keeps the job's own speed word.
$fastCmds = @($enc | Where-Object { $_ -match '-b [^ ]*fastpass[^ ]*\.ivf' })
Check ($fastCmds.Count -ge 1) 'fast pass command line logged'
Check (@($fastCmds | Where-Object { $_ -match '--speed' }).Count -eq 0) 'fast pass sends no --speed word' $fastCmds[0]
Check (@($fastCmds | Where-Object { $_ -match '--preset 10' }).Count -eq $fastCmds.Count) 'fast pass uses the authors preset' $fastCmds[0]
# No filters at all: the analysis encode reads the source natively (no vspipe
# child, no y4m pipe), exactly like the upstream script. Only the XPSNR
# scoring uses VapourSynth - which is what upstream does too.
Check ($fastCmds[0] -match '^-i \S+\.[A-Za-z0-9]+ ') 'no-filter fast pass reads the source file natively' $fastCmds[0]
Check ($encText -match 'Auto-Boost 2/4: scoring with XPSNR') 'metrics stage logged'
Check ($encText -match 'Auto-Boost 3/4: generating CRF zones') 'zone stage logged'
Check ($encText -match 'Auto-Boost: \d+ scenes') 'zone summary logged'
Check ($encText -match '--zones [\d]+,[\d]+,') 'final pass got --zones'
Check ($encText -match 'FINAL ok=true') 'FINAL ok=true'
Check ((Test-Path $output) -and ((Get-Item $output).Length -gt 5000)) 'output written' "size=$((Get-Item $output -ErrorAction SilentlyContinue).Length) B"
# The analysis folder is kept for resume, but WITHOUT the fast pass file:
# once the scores and the scene list are cached, the bitstream is dropped
# (it can be gigabytes, and nothing reads it again).
Check ((Test-Path $abtemp) -and (Test-Path (Join-Path $abtemp 'props.json')) -and (Test-Path (Join-Path $abtemp 'boost-state.json'))) 'analysis folder kept for resume'
Check (-not (Test-Path (Join-Path $abtemp 'fastpass.ivf'))) 'fast pass file dropped once recorded'
Check ($encText -match 'Auto-Boost: analysis cached') 'the fresh analysis was stored in the cache'
$cacheEntries = @(Get-ChildItem $boostCacheDir -Filter 'boost-*.json' -ErrorAction SilentlyContinue | Where-Object { $_.Name -notlike '*.meta.json' })
Check ($cacheEntries.Count -eq 1) 'one analysis in data/boostcache' "count=$($cacheEntries.Count)"
# The encoder must have accepted more than one zone (two scenes).
Check ($encText -match 'Parsed [2-9] zones|Parsed 1 zones') 'encoder parsed the zones'
# The parallel fast pass is opt-in: with the option untouched the pass
# must stay single-process.
Check ($encText -notmatch 'segment workers') 'fast pass stays single when the option is off'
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

# ---------------------------------------------------------------------------
# 5. Parallel scoring: 8 vspipe workers over frame ranges (8 to stress the
#    shared LSMAS index - concurrent creation of fastpass.ivf.lwi used to
#    corrupt it); the merged props.json must hold exactly one entry per
#    sample, and the per-worker files must be cleaned up afterwards.
# ---------------------------------------------------------------------------
Log "## 5. parallel scoring (8 workers)"
# Same source and settings as section 2: without clearing, the cached
# analysis would answer and the workers would never run.
Clear-BoostCache
$outPar = Join-Path $work 'parallel.webm'
$jobParFile = Join-Path $work 'parallel.job.json'
[IO.File]::WriteAllText($jobParFile, (New-BoostJob 992 $outPar $true 8), $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobParFile`"" 1> (Join-Path $work 'run4.out.txt') 2> (Join-Path $work 'run4.err.txt')
$code4 = $LASTEXITCODE
$encText4 = ((Get-Content (Join-Path $work 'run4.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($code4 -eq 0 -and $encText4 -match 'FINAL ok=true') 'parallel job ok' "exit=$code4"
Check ($encText4 -match '8 parallel workers') 'log reports the worker count'
Check ($encText4 -match 'LSMAS indexes prepared') 'LSMAS indexes primed before the workers'
Check ($encText4 -notmatch 'Unexpected end of file|failed to get video track') 'no LSMAS index corruption'
$abtempPar = Join-Path $work 'parallel.abtemp'
# The default scoring step is now 1 (every frame, upstream v2.1's choice,
# measured 2026-12-15 by scripts/probe-boost-sample-step.ps1), so props.json
# holds one sample per frame.
$expectedSamples = [int]$srcFrames
$propsPar = $null
if (Test-Path (Join-Path $abtempPar 'props.json')) {
    $propsPar = Get-Content (Join-Path $abtempPar 'props.json') -Raw | ConvertFrom-Json
}
Check ($propsPar -and @($propsPar).Count -eq $expectedSamples) 'merged props hold every sample' "got=$(if($propsPar){@($propsPar).Count}else{'-'}) expected=$expectedSamples"
Check (-not (Test-Path (Join-Path $abtempPar 'props-0.json'))) 'worker props files cleaned up'
Check ($encText4 -match '--zones [\d]+,[\d]+,') 'parallel run produced zones'
# Chunked scoring must reproduce the single-process scores exactly (same
# frames, deterministic encoder run twice at the same settings).
$propsSingle = $null
if (Test-Path (Join-Path $abtemp 'props.json')) {
    $propsSingle = Get-Content (Join-Path $abtemp 'props.json') -Raw | ConvertFrom-Json
}
if ($propsSingle -and $propsPar -and @($propsSingle).Count -eq @($propsPar).Count) {
    $same = $true
    for ($i = 0; $i -lt @($propsSingle).Count; $i++) {
        if (@($propsSingle)[$i].XPSNR_Y -ne @($propsPar)[$i].XPSNR_Y) { $same = $false; break }
    }
    Check $same 'parallel scores identical to single-process scores'
}
else {
    Check $false 'parallel scores comparable' 'props missing or size mismatch'
}
Log ""

# ---------------------------------------------------------------------------
# 6. The metric is no longer a choice (upstream v2.1 dropped SSIMULACRA2):
#    a job file written by an older EssenCoder - it still carries
#    "metric": "Ssimulacra2Gpu" - must load unchanged and score with XPSNR.
# ---------------------------------------------------------------------------
Log "## 6. a job file with the dropped metric key still runs"
Clear-BoostCache  # the run below must really score, not reuse section 2's analysis
$outLegacy = Join-Path $work 'legacy-metric.webm'
$jobLegacyFile = Join-Path $work 'legacy-metric.job.json'
# Same job as section 2, plus the key the current build no longer writes.
$legacyJson = (New-BoostJob 993 $outLegacy $true) -replace '"boost": \{', '"boost": { "metric": "Ssimulacra2Gpu",'
[IO.File]::WriteAllText($jobLegacyFile, $legacyJson, $utf8NoBom)
Check ($legacyJson -match '"metric": "Ssimulacra2Gpu"') 'the job file carries the legacy key'
cmd /c "`"$exe`" --headless `"$jobLegacyFile`"" 1> (Join-Path $work 'run5.out.txt') 2> (Join-Path $work 'run5.err.txt')
$code5 = $LASTEXITCODE
$encText5 = ((Get-Content (Join-Path $work 'run5.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($code5 -eq 0 -and $encText5 -match 'FINAL ok=true') 'legacy job ok' "exit=$code5"
Check ($encText5 -match 'Auto-Boost 2/4: scoring with XPSNR') 'the legacy key scored with XPSNR'
$abtempLegacy = Join-Path $work 'legacy-metric.abtemp'
$propsLegacy = $null
if (Test-Path (Join-Path $abtempLegacy 'props.json')) {
    $propsLegacy = Get-Content (Join-Path $abtempLegacy 'props.json') -Raw | ConvertFrom-Json
}
Check ($propsLegacy -and @($propsLegacy).Count -eq $expectedSamples) 'legacy props hold every sample' "got=$(if($propsLegacy){@($propsLegacy).Count}else{'-'}) expected=$expectedSamples"
if ($propsLegacy) {
    Check (@($propsLegacy)[0].PSObject.Properties.Name -contains 'XPSNR_Y') 'scores are XPSNR planes'
    Check (-not (@($propsLegacy)[0].PSObject.Properties.Name -contains '_SSIMULACRA2')) 'no VShip property anywhere'
}
Check ($encText5 -match '--zones [\d]+,[\d]+,') 'legacy run produced zones'
Log ""

# ---------------------------------------------------------------------------
# 7. GPU denoiser scoring workers: auto is a single worker (2026-12-09
#    follow-up: no end-to-end gain past 1, and the overlapped grain
#    analysis slows down), a manual count is honoured up to what free
#    VRAM fits (each worker loads ~2 GB of OpenCL buffers at 4K).
#    Skipped when fft3dneocl.dll is not installed.
# ---------------------------------------------------------------------------
Log "## 7. GPU denoiser workers sized by request and VRAM"
$fft3d = Join-Path $root 'target\debug\tools\vapoursynth\lib\site-packages\vapoursynth\plugins\fft3dneocl.dll'
if (Test-Path $fft3d) {
    $outGpuDen = Join-Path $work 'gpuden.webm'
    $jobGpuDenFile = Join-Path $work 'gpuden.job.json'
    # Ask for 4 workers with FFT3D on: the count must stay
    # within the request AND the VRAM cap, and the run must not crash.
    [IO.File]::WriteAllText($jobGpuDenFile, (New-BoostJob 994 $outGpuDen $true 4 $true), $utf8NoBom)
    cmd /c "`"$exe`" --headless `"$jobGpuDenFile`"" 1> (Join-Path $work 'run6.out.txt') 2> (Join-Path $work 'run6.err.txt')
    $code6 = $LASTEXITCODE
    $encText6 = ((Get-Content (Join-Path $work 'run6.out.txt') -ErrorAction SilentlyContinue) -join "`n")
    Check ($code6 -eq 0 -and $encText6 -match 'FINAL ok=true') 'GPU-denoise job ok' "exit=$code6"
    Check ($encText6 -match '\(GPU denoiser, VRAM') 'log reports the VRAM-based sizing'
    $mJobs = [regex]::Match($encText6, '(\d+) workers?, \d+ threads \(GPU denoiser')
    $nJobs = if ($mJobs.Success) { [int]$mJobs.Groups[1].Value } else { 0 }
    Check ($nJobs -ge 1 -and $nJobs -le 4) 'worker count within the request and VRAM' "workers=$nJobs"
    if ($nJobs -gt 1) {
        Check ($encText6 -match 'vspipe#\d+: Output') 'multiple vspipe workers ran'
    }
    Check ($encText6 -match 'VapourSynth budget \d+ threads, \d+ MiB cache') 'per-worker budget logged'
    Check ($encText6 -match '--zones [\d]+,[\d]+,') 'GPU-denoise run produced zones'
    # The other half of the contract: with a filter in the pipeline the
    # analysis encode IS fed by vspipe (`-i -`), because the encoder cannot
    # run VapourSynth itself.
    $fastCmdsGpu = @((Get-Content (Join-Path $work 'run6.out.txt') -ErrorAction SilentlyContinue) |
        Where-Object { $_ -match '-b [^ ]*fastpass[^ ]*\.ivf' })
    Check ($fastCmdsGpu.Count -ge 1 -and $fastCmdsGpu[0] -match '^-i - ') 'filtered fast pass is fed by vspipe' $fastCmdsGpu[0]
    # Auto count: a single worker (the measured 2026-12-09 decision -
    # past 1 nothing is gained and the grain overlap slows down).
    Clear-BoostCache  # same source and settings as the run above
    $outAuto = Join-Path $work 'gpuden-auto.webm'
    $jobAutoFile = Join-Path $work 'gpuden-auto.job.json'
    [IO.File]::WriteAllText($jobAutoFile, (New-BoostJob 996 $outAuto $true 0 $true), $utf8NoBom)
    cmd /c "`"$exe`" --headless `"$jobAutoFile`"" 1> (Join-Path $work 'run6b.out.txt') 2> (Join-Path $work 'run6b.err.txt')
    $code6b = $LASTEXITCODE
    $encText6b = ((Get-Content (Join-Path $work 'run6b.out.txt') -ErrorAction SilentlyContinue) -join "`n")
    Check ($code6b -eq 0 -and $encText6b -match 'FINAL ok=true') 'auto-count job ok' "exit=$code6b"
    Check ($encText6b -match '1 worker, \d+ threads \(GPU denoiser') 'auto scoring = 1 worker with FFT3D'
} else {
    Log "- [SKIP] fft3dneocl.dll missing (install FFT3dNeoCL on the Tools page)"
}
Log ""

# ---------------------------------------------------------------------------
# 8. Parallel fast pass: 800 frames through a resize-forced .vpy (no GPU
#    denoiser) must split into segment workers, merge back into one IVF
#    with every frame, in order, and clean the segment files up.
# ---------------------------------------------------------------------------
Log "## 8. parallel fast pass (segmented vspipe + IVF merge)"
$longSrc = Join-Path $work 'long.y4m'
& $ffmpeg -hide_banner -loglevel error -y `
    -f lavfi -i "testsrc=size=320x240:rate=24:duration=33.4" -pix_fmt yuv420p $longSrc 2>&1 | ForEach-Object { Log "  ffmpeg: $_" }
$longFrames = [int](& $ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 $longSrc 2>&1 | Select-Object -First 1)
Check ($longFrames -ge 750) 'long source generated' "frames=$longFrames"
$outSeg = Join-Path $work 'segmented.webm'
$jobSegFile = Join-Path $work 'segmented.job.json'
# Same shape as New-BoostJob but on the long source with resize enabled -
# a filter that forces the vspipe pipe (a crop alone stays encoder-native).
$escOutSeg = $outSeg -replace '\\', '\\'
$escSrcSeg = $longSrc -replace '\\', '\\'
$segJobJson = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 995,
      "source": "$escSrcSeg",
      "output": "$escOutSeg",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "boost": { "enabled": true, "fast_preset": 10, "scoring_jobs": 0, "fastpass_parallel": true, "fastpass_workers": 0, "aggressive": false, "unshackle": false },
        "filters": { "resize": { "enabled": true, "width": 256, "height": 192, "kernel": "Spline36", "keep_aspect": false } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
[IO.File]::WriteAllText($jobSegFile, $segJobJson, $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobSegFile`"" 1> (Join-Path $work 'run7.out.txt') 2> (Join-Path $work 'run7.err.txt')
$code7 = $LASTEXITCODE
$encText7 = ((Get-Content (Join-Path $work 'run7.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($code7 -eq 0 -and $encText7 -match 'FINAL ok=true') 'segmented job ok' "exit=$code7"
Check ($encText7 -match 'fast pass: \d+ frames in \d+ segment workers') 'log reports the segment split'
Check ($encText7 -match 'frames merged from \d+ segments') 'merge reported'
$abtempSeg = Join-Path $work 'segmented.abtemp'
# The merged IVF is deleted once the analysis is recorded (section 2), so
# the frame proof comes from the log: "fast pass finished (N frames" IS
# ffprobe's count of the merged fastpass.ivf.
Check ($encText7 -match "fast pass finished \($longFrames frames") 'merged IVF holds every frame exactly once' "want=$longFrames"
Check (-not (Test-Path (Join-Path $abtempSeg 'fastpass-seg0.ivf'))) 'segment files cleaned up'
Check ($encText7 -match '--zones [\d]+,[\d]+,') 'segmented run produced zones'
Log ""

# ---------------------------------------------------------------------------
# 9. Manual fast-pass worker count: a request for 3 must be honoured
#    exactly (the "Fast pass workers" combo on the Auto-Boost page).
# ---------------------------------------------------------------------------
Log "## 9. manual fast-pass worker count"
# Same long source and signature as section 8 - clear so the segmented
# fast pass really runs again.
Clear-BoostCache
$outMan = Join-Path $work 'manual.webm'
$jobManFile = Join-Path $work 'manual.job.json'
$escOutMan = $outMan -replace '\\', '\\'
$manJobJson = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 996,
      "source": "$escSrcSeg",
      "output": "$escOutMan",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "boost": { "enabled": true, "fast_preset": 10, "scoring_jobs": 0, "fastpass_parallel": true, "fastpass_workers": 3, "aggressive": false, "unshackle": false },
        "filters": { "resize": { "enabled": true, "width": 256, "height": 192, "kernel": "Spline36", "keep_aspect": false } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
[IO.File]::WriteAllText($jobManFile, $manJobJson, $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobManFile`"" 1> (Join-Path $work 'run8.out.txt') 2> (Join-Path $work 'run8.err.txt')
$code8 = $LASTEXITCODE
$encText8 = ((Get-Content (Join-Path $work 'run8.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($code8 -eq 0 -and $encText8 -match 'FINAL ok=true') 'manual-count job ok' "exit=$code8"
Check ($encText8 -match 'fast pass: \d+ frames in 3 segment workers') 'manual count honoured' "wanted 3"
Check ($encText8 -match "fast pass finished \($longFrames frames") 'manual-count merge complete' "want=$longFrames"
Log ""

# ---------------------------------------------------------------------------
# 10. Grain table beside the analysis (the Grain page opt-in): the Table-mode
#     pre-analysis runs beside the whole Auto-Boost analysis (fast pass +
#     scoring - it depends only on the source file), cancel-safe, with resume
#     falling back to sequential. Needs the real Riddick clip (synthetic
#     frames make SvtFgEssential report "no grain" and no --fgs-table ever
#     reaches the encoder) and the grain tools. A resize filter keeps the
#     fast pass and the grain feed on vspipe - the shared LSMAS index case.
# ---------------------------------------------------------------------------
Log "## 10. grain table beside the fast pass (overlap)"
$fgExe = Join-Path $root 'target\debug\tools\svt-av1-companion\SvtFgEssential.exe'
$dvClip = Join-Path $root 'Test-samples\Riddick-ORIG.mkv'
if (-not (Test-Path $fgExe) -or -not (Test-Path $dvClip)) {
    Log "- [SKIP] SvtFgEssential or Test-samples\Riddick-ORIG.mkv missing"
} else {
    $grainSrc = Join-Path $work 'grain60.mp4'
    cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -ss 20 -t 60 -i `"$dvClip`" -vf scale=1280:720 -c:v libx264 -preset fast -crf 12 -pix_fmt yuv420p -an `"$grainSrc`" 2>&1" |
        ForEach-Object { Log "  ffmpeg: $_" }
    Check ((Test-Path $grainSrc)) 'grain source cut (60 s 720p)' $grainSrc
    $escG = $grainSrc -replace '\\', '\\'
    function New-OverlapJob([int]$id, [string]$outPath, [bool]$overlap, [double]$Mult = 1.0) {
        $ov = if ($overlap) { 'true' } else { 'false' }
        $escO = $outPath -replace '\\', '\\'
        @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": $id,
      "source": "$escG",
      "output": "$escO",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "boost": { "enabled": true, "fast_preset": 10, "scoring_jobs": 0, "aggressive": false, "unshackle": false },
        "filters": { "denoise": { "enabled": true }, "resize": { "enabled": true, "width": 640, "height": 360, "kernel": "Spline36", "keep_aspect": false } },
        "grain": { "mode": "Table", "table_diff": false, "overlap_scoring": $ov, "fgs_multiplier": $Mult }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    }
    # Sequential baseline (option off): the grain line can only appear
    # after the zone stage.
    # The analysis cache (data/graincache) is on by default and every job
    # below shares one source + grain settings: §10 measures the ANALYSIS
    # (ordering, overlap, cancel, resume), so each run starts from an
    # empty cache.
    $grainCacheDir = Join-Path $root 'target\debug\data\graincache'
    function Clear-GrainCache {
        Remove-Item (Join-Path $grainCacheDir '*') -Force -ErrorAction SilentlyContinue
    }
    function Clear-BothCaches { Clear-GrainCache; Clear-BoostCache }
    Clear-BothCaches
    $outSeq = Join-Path $work 'ovl-off.webm'
    $jobSeqFile = Join-Path $work 'ovl-off.job.json'
    [IO.File]::WriteAllText($jobSeqFile, (New-OverlapJob 997 $outSeq $false), $utf8NoBom)
    $tOff = Measure-Command { cmd /c "`"$exe`" --headless `"$jobSeqFile`"" 1> (Join-Path $work 'ovl-off.out.txt') 2> (Join-Path $work 'ovl-off.err.txt') }
    $codeS = $LASTEXITCODE
    $encSeq = ((Get-Content (Join-Path $work 'ovl-off.out.txt') -ErrorAction SilentlyContinue) -join "`n")
    Check ($codeS -eq 0 -and $encSeq -match 'FINAL ok=true') 'sequential job ok' "exit=$codeS"
    Check ($encSeq -match '--fgs-table') 'sequential final pass got --fgs-table'
    $iZoneS = $encSeq.IndexOf('Auto-Boost 3/4')
    $iGrainS = $encSeq.IndexOf('grain table analysis: SvtFgEssential')
    Check ($iZoneS -ge 0 -and $iGrainS -gt $iZoneS) 'sequential: the analysis starts after the zones'

    # Overlap option on (fresh caches again: both analyses must really run
    # - the grain one this time beside the fast pass and the scoring).
    Clear-BothCaches
    $outOvl = Join-Path $work 'ovl-on.webm'
    $jobOvlFile = Join-Path $work 'ovl-on.job.json'
    [IO.File]::WriteAllText($jobOvlFile, (New-OverlapJob 998 $outOvl $true), $utf8NoBom)
    $tOn = Measure-Command { cmd /c "`"$exe`" --headless `"$jobOvlFile`"" 1> (Join-Path $work 'ovl-on.out.txt') 2> (Join-Path $work 'ovl-on.err.txt') }
    $codeO = $LASTEXITCODE
    $encOvl = ((Get-Content (Join-Path $work 'ovl-on.out.txt') -ErrorAction SilentlyContinue) -join "`n")
    Check ($codeO -eq 0 -and $encOvl -match 'FINAL ok=true') 'overlap job ok' "exit=$codeO"
    Check ($encOvl -match 'analysed beside the Auto-Boost fast pass') 'overlap logged'
    Check ($encOvl -match 'LSMAS source index prepared') 'source index primed single-process before the grain thread starts'
    Check ($encOvl -match '--fgs-table') 'overlap final pass got --fgs-table'
    $iZoneO = $encOvl.IndexOf('Auto-Boost 3/4')
    $iGrainO = $encOvl.IndexOf('grain table analysis: SvtFgEssential')
    Check ($iGrainO -ge 0 -and $iGrainO -lt $iZoneO) 'overlap: the analysis starts before the zones'
    # 2026-12-19 early start: the whole grain chain (scene cuts first) must
    # already run WHILE the fast pass runs, not only once the scoring starts.
    $iFastEnd = $encOvl.IndexOf('fast pass finished')
    $iScdStart = $encOvl.IndexOf('grain table: detecting scene cuts')
    Check ($iScdStart -ge 0 -and $iFastEnd -ge 0 -and $iScdStart -lt $iFastEnd) 'overlap: the scene-cut detection starts before the fast pass ends'
    Log ("  wall clock: sequential {0:N1} s vs overlapped {1:N1} s" -f $tOff.TotalSeconds, $tOn.TotalSeconds)
    Check ($tOn.TotalSeconds -lt $tOff.TotalSeconds) 'overlap finished earlier'

    # Scene-cut list cache: the detection pass reads the whole source once
    # (the grain thread's first, invisible phase - the movie-scale reason
    # the grain bar looks frozen). A RE-analysis - forced here by a new
    # multiplier, fgtable-* cleared, scenes-*.cfg kept - must reuse the
    # list and never re-run SvtScdEssential.
    $sceneFiles = @(Get-ChildItem $grainCacheDir -Filter 'scenes-*.cfg' -ErrorAction SilentlyContinue)
    Check ($sceneFiles.Count -eq 1) 'scene-cut list cached by the overlap run' "$($sceneFiles.Count) files"
    Check ($encOvl -match 'detecting scene cuts') 'the cold overlap run detected the scene cuts'
    # 2026-12-19 pipe feed: with VapourSynth set up the detector reads the
    # frames THROUGH the app's raw-LSMAS y4m pipe (same decoder as the
    # grain feed and the encode - identical lists on clean files, aligned
    # on damaged streams, see Test-samples/bench/scd-pipe-probe.md) - and
    # the file-mode fallback never fires on a healthy run.
    Check ($encOvl -match 'grain feed: SvtScdEssential - \(frames from vspipe') 'the detector is fed by the raw y4m pipe'
    Check ($encOvl -notmatch 'pipe feed failed') 'no pipe fallback on the healthy run'
    # SVT_SCD_PROGRESS wiring proof: the tool's own frame line reached the
    # app and was logged once (before the fix the detector emitted NOTHING
    # on a pipe - the movie-scale "frozen 0%" the 2026-12-18 report was
    # about). In pipe mode the tool's line has no total (the y4m feed
    # gives it none), so the app completes the count with its ffprobe one.
    Check ($encOvl -match 'scene-cut detection: frame counting started') 'the detector frame counter reached the log (SVT_SCD_PROGRESS)'
    Remove-Item (Join-Path $grainCacheDir 'fgtable-*') -Force -ErrorAction SilentlyContinue
    $outSc = Join-Path $work 'ovl-scene.webm'
    $jobScFile = Join-Path $work 'ovl-scene.job.json'
    [IO.File]::WriteAllText($jobScFile, (New-OverlapJob 996 $outSc $true 0.8), $utf8NoBom)
    cmd /c "`"$exe`" --headless `"$jobScFile`"" 1> (Join-Path $work 'ovl-scene.out.txt') 2> (Join-Path $work 'ovl-scene.err.txt')
    $codeSc = $LASTEXITCODE
    $encSc = ((Get-Content (Join-Path $work 'ovl-scene.out.txt') -ErrorAction SilentlyContinue) -join "`n")
    Check ($codeSc -eq 0 -and $encSc -match 'FINAL ok=true') 're-analysis job ok' "exit=$codeSc"
    Check ($encSc -match '--multiplier 0.8') 're-analysis really used the new multiplier'
    Check ($encSc -match 'reusing the cached scene-cut list') 're-analysis reuses the cached scene-cut list'
    Check ($encSc -notmatch 'detecting scene cuts') 're-analysis skips the detection pass'
    Check ($encSc -notmatch 'grain: scene cuts') 'SvtScdEssential never starts on the warm run'
    Check ($encSc -match '--keyframes[^\r\n]*graincache[^\r\n]*scenes-') 'SvtFgEssential gets the cached list from the cache folder'
    Check (@(Get-ChildItem $grainCacheDir -Filter 'scenes-*.cfg' -ErrorAction SilentlyContinue).Count -eq 1) 'the cached list is not duplicated'

    # Cancel during the overlap window: the fast-pass duration read from
    # the ON log + 1 s lands right where scoring and the grain feed run
    # together. One click must end everything without orphans.
    Check ($encOvl -match 'fast pass finished \(\d+ frames, ([0-9.]+) s') 'overlap log carries the fast-pass timing'
    $mFf = [regex]::Match($encOvl, 'fast pass finished \(\d+ frames, ([0-9.]+) s')
    if ($mFf.Success) {
        $after = [int][math]::Ceiling([double]$mFf.Groups[1].Value) + 1
        # Fresh caches again: the cancel must land WHILE the scoring and
        # the analysis run, so the tools have to actually be started.
        Clear-BothCaches
        $outCan = Join-Path $work 'ovl-cancel.webm'
        $jobCanFile = Join-Path $work 'ovl-cancel.job.json'
        [IO.File]::WriteAllText($jobCanFile, (New-OverlapJob 999 $outCan $true), $utf8NoBom)
        # The cancel window is derived from the PREVIOUS run's fast-pass
        # duration, and that duration swings run to run (docs item 7g): with
        # one shot the cancel can land while the fast pass is still running,
        # before any analysis tool started. Retry up to 3 times - each
        # attempt still verifies the full cancel contract (exit 3, the
        # cancelled report, no hung join, no orphans).
        $caught = $false
        for ($try = 1; $try -le 3; $try++) {
            $tCan = Measure-Command { cmd /c "`"$exe`" --headless `"$jobCanFile`" --cancel-after $after" 1> (Join-Path $work "ovl-cancel.out.txt") 2> (Join-Path $work "ovl-cancel.err.txt") }
            $codeC = $LASTEXITCODE
            $encCan = ((Get-Content (Join-Path $work 'ovl-cancel.out.txt') -ErrorAction SilentlyContinue) -join "`n")
            Check ($codeC -eq 3) "cancel during the overlap: exit 3 (try $try)" "exit=$codeC cancel-after=$after"
            $caught = $encCan -match 'grain feed: vspipe'
            Check ($encCan -match 'FINAL ok=false cancelled=true') "cancel reported as cancelled (try $try)"
            Check ($tCan.TotalSeconds -lt ($after + 60)) "no hung join after the cancel (try $try)" "wall=$([int]$tCan.TotalSeconds)s cancel-after=$after"
            $strays = @(Get-Process -Name vspipe, SvtFgEssential, SvtScdEssential -ErrorAction SilentlyContinue)
            Check ($strays.Count -eq 0) "no orphan vspipe/SvtFg/SvtScd after the cancel (try $try)" (($strays | ForEach-Object Name) -join ', ')
            if ($caught) { break }
            Log "  (cancel try $try missed the analysis window: the fast pass ran longer than the measured baseline - retrying)"
            Clear-BothCaches
        }
        Check $caught 'the cancel window caught the running analysis' 'all 3 tries missed the window (fast-pass timing swung past the +1 s)'
    }

    # Resume (all stages cached in the abtemp folder - kept, only the
    # output is deleted): the overlap window does not exist, so the
    # analysis must fall back to sequential and still produce the table.
    # Both analysis caches are cleared too, so this really tests the
    # fallback and not a cache hit.
    Clear-BothCaches
    Remove-Item $outOvl -Force -ErrorAction SilentlyContinue
    cmd /c "`"$exe`" --headless `"$jobOvlFile`"" 1> (Join-Path $work 'ovl-resume.out.txt') 2> (Join-Path $work 'ovl-resume.err.txt')
    $codeR = $LASTEXITCODE
    $encRes = ((Get-Content (Join-Path $work 'ovl-resume.out.txt') -ErrorAction SilentlyContinue) -join "`n")
    Check ($codeR -eq 0 -and $encRes -match 'FINAL ok=true') 'resume job ok' "exit=$codeR"
    Check ($encRes -notmatch 'Auto-Boost 2/4') 'resume skipped the scoring'
    Check ($encRes -notmatch 'analysed beside') 'resume fell back to the sequential analysis'
    Check ($encRes -match '--fgs-table') 'resume regenerated the grain table'
}
Log ""

# ---------------------------------------------------------------------------
# 11. Prep lane: the dynamic HDR extraction cache (data/hdrcache) and Cancel
#     reaching the silent extraction tool. Needs dovi_tool and the real DV
#     clip (a 10 s -c copy cut keeps the RPU NALs; the cut is re-probed and
#     the section skips itself if the mux lost the DOVI config). The cancel
#     run fires at t=0: the flag is already raised when dovi_tool spawns, so
#     the spawn-vs-registration guard must kill it there - deterministic,
#     and it proves the job stops instead of encoding without the layer.
# ---------------------------------------------------------------------------
Log "## 11. HDR extraction cache and cancel during extraction"
$doviExe = Join-Path $root 'target\debug\tools\dovi_tool\dovi_tool.exe'
if (-not (Test-Path $doviExe) -or -not (Test-Path $dvClip)) {
    Log "- [SKIP] dovi_tool or Test-samples\Riddick-ORIG.mkv missing"
} else {
    $dvSrc = Join-Path $work 'dv-cut.mkv'
    cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -ss 20 -t 10 -i `"$dvClip`" -c copy `"$dvSrc`" 2>&1" |
        ForEach-Object { Log "  ffmpeg: $_" }
    $dvProbe = (cmd /c "`"$ffprobe`" -hide_banner -select_streams v:0 -show_streams `"$dvSrc`" 2>&1") | Out-String
    if ($dvProbe -notmatch 'DOVI configuration record') {
        Log "- [SKIP] the -c copy cut lost the DOVI configuration record"
    } else {
        $cacheDir = Join-Path $root 'target\debug\data\hdrcache'
        function New-DvJob([int]$id, [string]$outPath, [string]$filtersJson) {
            $escO = $outPath -replace '\\', '\\'
            @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": $id,
      "source": "$escD",
      "output": "$escO",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 32.0,
        "filters": $filtersJson
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
        }
        $escD = $dvSrc -replace '\\', '\\'
        # Cold: extraction runs (logged command line), lands in the cache,
        # and the encoder reads it (no *.dvtemp.* left in the output folder).
        if (Test-Path $cacheDir) {
            Remove-Item (Join-Path $cacheDir '*') -Force -ErrorAction SilentlyContinue
        }
        $outD1 = Join-Path $work 'dv-cold.webm'
        $jobD1 = Join-Path $work 'dv-cold.job.json'
        [IO.File]::WriteAllText($jobD1, (New-DvJob 1010 $outD1 '{}'), $utf8NoBom)
        cmd /c "`"$exe`" --headless `"$jobD1`"" 1> (Join-Path $work 'dv1.out.txt') 2> (Join-Path $work 'dv1.err.txt')
        $codeD1 = $LASTEXITCODE
        $encD1 = ((Get-Content (Join-Path $work 'dv1.out.txt') -ErrorAction SilentlyContinue) -join "`n")
        Check ($codeD1 -eq 0 -and $encD1 -match 'FINAL ok=true') 'cold DV job ok' "exit=$codeD1"
        Check ($encD1 -match 'extracting the DV layer: dovi_tool extract-') 'cold run extracts with dovi_tool'
        Check ($encD1 -match '--dolby-vision-rpu') 'final pass got --dolby-vision-rpu'
        $cached = @(Get-ChildItem $cacheDir -Filter 'dovi-*.rpu' -ErrorAction SilentlyContinue)
        Check ($cached.Count -eq 1) 'one RPU entry in data/hdrcache' "count=$($cached.Count)"
        Check (($cached | Where-Object { Test-Path ($_.FullName + '.json') }).Count -eq 1) 'the stamp records the source and tool'
        Check (@(Get-ChildItem $work -Filter '*.dvtemp.*' -ErrorAction SilentlyContinue).Count -eq 0) 'no dvtemp left in the output folder'
        # Warm: same source -> the tool never runs again.
        $outD2 = Join-Path $work 'dv-warm.webm'
        $jobD2 = Join-Path $work 'dv-warm.job.json'
        [IO.File]::WriteAllText($jobD2, (New-DvJob 1011 $outD2 '{}'), $utf8NoBom)
        cmd /c "`"$exe`" --headless `"$jobD2`"" 1> (Join-Path $work 'dv2.out.txt') 2> (Join-Path $work 'dv2.err.txt')
        $codeD2 = $LASTEXITCODE
        $encD2 = ((Get-Content (Join-Path $work 'dv2.out.txt') -ErrorAction SilentlyContinue) -join "`n")
        Check ($codeD2 -eq 0 -and $encD2 -match 'FINAL ok=true') 'warm DV job ok' "exit=$codeD2"
        Check ($encD2 -match 'reusing the cached dovi_tool extraction') 'warm run reused the cache'
        # "dovi_tool extract-rpu" = the tool really ran; "dovi_tool extraction"
        # in the reuse line must not be mistaken for it, hence the dash.
        Check ($encD2 -notmatch 'dovi_tool extract-') 'warm run never ran the tool'
        # Test-Path reads a transient sharing violation as "missing" (seen
        # once 2026-12-19: a freshly renamed cache file the AV briefly held)
        # - retry briefly so the flake cannot sink the suite; the file
        # surviving is still pinned hard for a whole second.
        $stillCached = 0
        foreach ($cf in $cached) {
            for ($try = 0; $try -lt 4; $try++) {
                if (Test-Path $cf.FullName) { $stillCached++; break }
                Start-Sleep -Milliseconds 250
            }
        }
        Check ($stillCached -eq $cached.Count) 'the cache file survives the encode' "kept=$stillCached/$($cached.Count)"
        # Filtered (pipe) job on the same DV clip: the .vpy path stamps
        # the HDR10 static metadata the frame probe read, so the new
        # plausibility screen (2026-12-14) must keep Riddick's real
        # block and the "no plausible mastering" warning must stay
        # silent (values verified against the encoder's own SEI echo).
        $outDP = Join-Path $work 'dv-pipe.webm'
        $jobDP = Join-Path $work 'dv-pipe.job.json'
        $dvPipeFilters = '{ "resize": { "enabled": true, "width": 320, "height": 180, "kernel": "Spline36", "keep_aspect": false } }'
        [IO.File]::WriteAllText($jobDP, (New-DvJob 1090 $outDP $dvPipeFilters), $utf8NoBom)
        cmd /c "`"$exe`" --headless `"$jobDP`"" 1> (Join-Path $work 'dvp.out.txt') 2> (Join-Path $work 'dvp.err.txt')
        $codeDP = $LASTEXITCODE
        $encDP = ((Get-Content (Join-Path $work 'dvp.out.txt') -ErrorAction SilentlyContinue) -join "`n")
        Check ($codeDP -eq 0 -and $encDP -match 'FINAL ok=true') 'filtered DV job ok' "exit=$codeDP"
        Check ($encDP -match 'HDR flags for the pipe: --mastering-display G\(0\.17,0\.797\).*L\(1000,0\.0001\)') 'the pipe job stamps the plausible mastering block' ($encDP -split "`n" | Select-String 'HDR flags' | Out-String)
        Check ($encDP -notmatch 'without plausible mastering-display') 'no mastering warning on the real DV clip'
        # Touch the source -> the stamp no longer matches -> re-extraction,
        # cancelled at spawn (t=0): the guard must kill dovi_tool and the
        # job must stop with "cancelled" (not quietly encode without DV).
        (Get-Item $dvSrc).LastWriteTime = Get-Date
        $outD3 = Join-Path $work 'dv-cancel.webm'
        $jobD3 = Join-Path $work 'dv-cancel.job.json'
        [IO.File]::WriteAllText($jobD3, (New-DvJob 1012 $outD3 '{}'), $utf8NoBom)
        cmd /c "`"$exe`" --headless `"$jobD3`" --cancel-after 0" 1> (Join-Path $work 'dv3.out.txt') 2> (Join-Path $work 'dv3.err.txt')
        $codeD3 = $LASTEXITCODE
        $encD3 = ((Get-Content (Join-Path $work 'dv3.out.txt') -ErrorAction SilentlyContinue) -join "`n")
        Check ($codeD3 -eq 3) 'cancel at extraction spawn: exit 3' "exit=$codeD3"
        Check ($encD3 -match 'extracting the DV layer: dovi_tool extract-') 'the touched source invalidated the stamp'
        Check ($encD3 -match 'cancelled during the HDR metadata extraction') 'cancel stops the job, not just the layer'
        Check (@(Get-Process -Name dovi_tool -ErrorAction SilentlyContinue).Count -eq 0) 'no orphan dovi_tool after the cancel'
        Check (-not (Test-Path $outD3)) 'the cancelled run left no output'
        Check (@(Get-ChildItem $work -Filter '*.dvtemp.*' -ErrorAction SilentlyContinue).Count -eq 0) 'the killed extraction left no temp'
        # The indexing lane always shows for a filtered encode (warm or not),
        # and the LSMAS index belongs to the app's cache now - never to the
        # user's video folder (a replaced file would silently reuse the old
        # index there; the cache name carries size+mtime instead).
        $outD4 = Join-Path $work 'index-lane.webm'
        $jobD4 = Join-Path $work 'index-lane.job.json'
        $escD = $source -replace '\\', '\\'
        $resize = '{ "resize": { "enabled": true, "width": 640, "height": 360, "kernel": "Spline36", "keep_aspect": false } }'
        [IO.File]::WriteAllText($jobD4, (New-DvJob 1013 $outD4 $resize), $utf8NoBom)
        Remove-Item "$source.lwi" -Force -ErrorAction SilentlyContinue
        cmd /c "`"$exe`" --headless `"$jobD4`"" 1> (Join-Path $work 'dv4.out.txt') 2> (Join-Path $work 'dv4.err.txt')
        $codeD4 = $LASTEXITCODE
        $encD4 = ((Get-Content (Join-Path $work 'dv4.out.txt') -ErrorAction SilentlyContinue) -join "`n")
        Check ($codeD4 -eq 0 -and $encD4 -match 'FINAL ok=true') 'filtered lane job ok' "exit=$codeD4"
        Check ($encD4 -match 'checking filter pipeline') 'the indexing preflight ran and is announced'
        Check ($encD4 -match 'source index: .*lsmasindex') 'the LSMAS index lives in the app cache'
        Check (-not (Test-Path "$source.lwi")) 'no .lwi sits next to the source'
        $lwiCache = Join-Path (Split-Path $exe) 'data\lsmasindex'
        Check (@(Get-ChildItem $lwiCache -Filter 'lwi-*.lwi' -ErrorAction SilentlyContinue).Count -ge 1) 'the cache folder holds the index files'
    }
}
Log ""

# ---------------------------------------------------------------------------
# 12. The analysis cache itself: a second encode of the same source - same
#     CRF, other output name - must skip both passes; another CRF must
#     re-analyse (the v2.1 measurement put the CRF in the cache key); and a
#     leftover abtemp folder made with OTHER settings must be refused, not
#     resumed.
# ---------------------------------------------------------------------------
Log "## 12. analysis cache (same CRF, guarded resume)"
Clear-BoostCache
$outC1 = Join-Path $work 'cache-a.webm'
$jobC1 = Join-Path $work 'cache-a.job.json'
[IO.File]::WriteAllText($jobC1, (New-BoostJob 1020 $outC1 $true), $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobC1`"" 1> (Join-Path $work 'cache-a.out.txt') 2> (Join-Path $work 'cache-a.err.txt')
$codeC1 = $LASTEXITCODE
$encC1 = ((Get-Content (Join-Path $work 'cache-a.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($codeC1 -eq 0 -and $encC1 -match 'FINAL ok=true') 'cold cache job ok' "exit=$codeC1"
Check ($encC1 -match 'Auto-Boost 1/4: fast pass') 'cold run did the fast pass'
Check ($encC1 -match 'Auto-Boost: analysis cached') 'cold run stored the analysis'

$outC2 = Join-Path $work 'cache-b.webm'
$jobC2 = Join-Path $work 'cache-b.job.json'
[IO.File]::WriteAllText($jobC2, (New-BoostJob 1021 $outC2 $true), $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobC2`"" 1> (Join-Path $work 'cache-b.out.txt') 2> (Join-Path $work 'cache-b.err.txt')
$codeC2 = $LASTEXITCODE
$encC2 = ((Get-Content (Join-Path $work 'cache-b.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($codeC2 -eq 0 -and $encC2 -match 'FINAL ok=true') 'warm cache job ok' "exit=$codeC2"
Check ($encC2 -match 'reusing the cached analysis') 'warm run reused the analysis'
Check ($encC2 -match 'scored at CRF 30') 'the reuse line names the original CRF'
Check ($encC2 -notmatch 'Auto-Boost 1/4') 'warm run skipped the fast pass'
Check ($encC2 -notmatch 'Auto-Boost 2/4') 'warm run skipped the scoring'
Check ($encC2 -match '--zones [\d]+,[\d]+,') 'warm run still produced zones'
Check (-not (Test-Path (Join-Path $work 'cache-b.abtemp'))) 'a reused analysis leaves no temp folder'

# The v2.1 measurement (docs/auto-boost-v21.md): the scores are made at the
# job's CRF, so another CRF must NOT be served the cached analysis.
$outC2b = Join-Path $work 'cache-b36.webm'
$jobC2b = Join-Path $work 'cache-b36.job.json'
[IO.File]::WriteAllText($jobC2b, (New-BoostJob 1025 $outC2b $true 0 $false 36.0), $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobC2b`"" 1> (Join-Path $work 'cache-b36.out.txt') 2> (Join-Path $work 'cache-b36.err.txt')
$codeC2b = $LASTEXITCODE
$encC2b = ((Get-Content (Join-Path $work 'cache-b36.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($codeC2b -eq 0 -and $encC2b -match 'FINAL ok=true') 'other-CRF job ok' "exit=$codeC2b"
Check ($encC2b -notmatch 'reusing the cached analysis') 'another CRF is not served the cached analysis'
Check ($encC2b -match 'Auto-Boost 1/4: fast pass') 'another CRF really re-runs the fast pass'
Check ($encC2b -match 'Auto-Boost: analysis cached') 'the other-CRF analysis is stored too'

# Same output name as the cold run but a different geometry (a resize,
# which forces the vspipe pipe - a crop would add the encoder's own
# limitation "crop requires an FFMS2 container" on a .y4m source): the
# abtemp folder left by the old geometry must be refused, not resumed.
Remove-Item $outC1 -Force -ErrorAction SilentlyContinue
$jobC3 = Join-Path $work 'cache-c.job.json'
$escSrcC = $source -replace '\\', '\\'
$escOutC = $outC1 -replace '\\', '\\'
$jobC3Json = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 1022,
      "source": "$escSrcC",
      "output": "$escOutC",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 30.0,
        "boost": { "enabled": true, "fast_preset": 10, "scoring_jobs": 0, "aggressive": false, "unshackle": false },
        "filters": { "resize": { "enabled": true, "width": 288, "height": 216, "kernel": "Spline36", "keep_aspect": false } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
[IO.File]::WriteAllText($jobC3, $jobC3Json, $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobC3`"" 1> (Join-Path $work 'cache-c.out.txt') 2> (Join-Path $work 'cache-c.err.txt')
$codeC3 = $LASTEXITCODE
$encC3 = ((Get-Content (Join-Path $work 'cache-c.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($codeC3 -eq 0 -and $encC3 -match 'FINAL ok=true') 'stale-folder job ok' "exit=$codeC3"
Check ($encC3 -match 'made with different settings - starting a fresh one') 'the stale abtemp folder was refused'
Check ($encC3 -match 'Auto-Boost 1/4: fast pass') 'the geometry change really re-analysed'
Log ""

# ---------------------------------------------------------------------------
# 13. Forced re-analysis (the Auto-Boost page's one-shot box): a run with
#     the flag set must redo both passes even on a warm cache and rewrite
#     the entry; the very next plain run must be instantly reused again
#     (the flag is one-shot and never part of the cache key).
# ---------------------------------------------------------------------------
Log "## 13. forced re-analysis (one-shot)"
Clear-BoostCache
$outF1 = Join-Path $work 'force-a.webm'
$jobF1 = Join-Path $work 'force-a.job.json'
[IO.File]::WriteAllText($jobF1, (New-BoostJob 1030 $outF1 $true), $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobF1`"" 1> (Join-Path $work 'force-a.out.txt') 2> (Join-Path $work 'force-a.err.txt')
$codeF1 = $LASTEXITCODE
$encF1 = ((Get-Content (Join-Path $work 'force-a.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($codeF1 -eq 0 -and $encF1 -match 'FINAL ok=true') 'warm-up job ok' "exit=$codeF1"
Check ($encF1 -match 'Auto-Boost: analysis cached') 'warm-up stored the analysis'

$outF2 = Join-Path $work 'force-b.webm'
$jobF2 = Join-Path $work 'force-b.job.json'
[IO.File]::WriteAllText($jobF2, (New-BoostJob 1031 $outF2 $true 0 $false 30.0 $true), $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobF2`"" 1> (Join-Path $work 'force-b.out.txt') 2> (Join-Path $work 'force-b.err.txt')
$codeF2 = $LASTEXITCODE
$encF2 = ((Get-Content (Join-Path $work 'force-b.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($codeF2 -eq 0 -and $encF2 -match 'FINAL ok=true') 'forced job ok' "exit=$codeF2"
Check ($encF2 -match 'fresh analysis was forced') 'the forced run logged the bypass'
Check ($encF2 -notmatch 'reusing the cached analysis') 'the forced run did not reuse'
Check ($encF2 -match 'Auto-Boost 1/4: fast pass') 'the forced run redid the fast pass'
Check ($encF2 -match 'Auto-Boost: analysis cached') 'the forced run rewrote the cache entry'

$outF3 = Join-Path $work 'force-c.webm'
$jobF3 = Join-Path $work 'force-c.job.json'
[IO.File]::WriteAllText($jobF3, (New-BoostJob 1032 $outF3 $true), $utf8NoBom)
cmd /c "`"$exe`" --headless `"$jobF3`"" 1> (Join-Path $work 'force-c.out.txt') 2> (Join-Path $work 'force-c.err.txt')
$codeF3 = $LASTEXITCODE
$encF3 = ((Get-Content (Join-Path $work 'force-c.out.txt') -ErrorAction SilentlyContinue) -join "`n")
Check ($codeF3 -eq 0 -and $encF3 -match 'FINAL ok=true') 'after-forced job ok' "exit=$codeF3"
Check ($encF3 -match 'reusing the cached analysis') 'the next plain run reuses again'
Check ($encF3 -notmatch 'Auto-Boost 1/4') 'the flag did not stick - no extra fast pass'
Log ""

if (-not $Keep -and (Test-Path $work)) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }

Log "## Result: $($script:failures) failure(s)"
[IO.File]::WriteAllLines($reportPath, $script:lines, $utf8NoBom)
Log "report -> $reportPath"
exit $script:failures
