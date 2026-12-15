# ============================================================================
# EssenCoder probe: does the Auto-Boost metric sampling step change decisions?
#
#   .\scripts\probe-boost-sample-step.ps1
#   .\scripts\probe-boost-sample-step.ps1 -Cases cyrano-2min -Steps "1,2"
#
# WHY THIS EXISTS. The app scores `clip[::step]` and defaults step 3: one
# XPSNR value per 3 frames, each expanded back over its 3 frames for the
# scene median. Upstream v2.1 scores EVERY frame. v2.1's reference is a
# MEDIAN (v2.0 used a mean plus an exclusive 15th percentile, which a thin
# sample feeds badly), so sampling should be safe here - but "should" is not
# a measurement. This probe runs the full pipeline twice per source (step 1
# and step 3, everything else identical, same CRF) and compares what the
# encoder would actually be told: the per-scene CRF adjustment.
#
# WHAT IT DOES PER CASE
#   1. cut one 720p clip (no filters: the step is the only variable);
#   2. one Auto-Boost run per step (different output names, the analysis
#      cache cleared between runs - the step IS part of the cache key, but a
#      clear makes "every run scored fresh" true by construction);
#   3. read back what the app decided (`boost-state.json` zones + keyframes)
#      and what it measured (`props.json` samples -> per-scene medians,
#      expanded exactly like boost.rs `samples_to_frames`);
#   4. per pair: |dAdjustment| median / p90 / max, the share above 0.25 /
#      0.5 CRF, sign flips, the per-scene MEDIAN SCORE delta (dB - the
#      sampling noise itself), scene-list equality, and the wall cost.
#
# PRE-ANNOUNCED DECISION RULE (agreed before measuring, every case must hold
# it to keep the 3):
#   - median |dAdj| <= 0.25 CRF, NO scene above 0.5 CRF, at most 1 sign flip
#         -> the sampling step does not move decisions: keep 3 (upstream's 1
#            would buy nothing for 3x the scoring);
#   - any case outside that
#         -> flip the shipped default to 1 (every frame, upstream's choice)
#            and report the wall-clock price of it.
#
# Report -> Test-samples\bench\boost-sample-step-report.md ; the abtemp
# folders stay in the work dir so every number can be re-checked by hand.
# ============================================================================
param(
    # Comma list of case keys, or 'all'.
    [string]$Cases = 'all',
    # Comma list of sampling steps; the first is the reference (upstream 1).
    [string]$Steps = '1,3',
    [double]$Crf = 30.0
)

$ErrorActionPreference = 'Stop'
$root = (Get-Location).Path
$bench = Join-Path $root 'Test-samples\bench'
$reportPath = Join-Path $bench 'boost-sample-step-report.md'
$work = Join-Path $bench 'boost-sample-step-probe'

if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null

$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
foreach ($p in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $p)) { throw "missing: $p (cargo build first)" }
}

# Same case table as the CRF-reuse probe (HDR + two SDR, scene counts 10-23).
$ALL_CASES = @(
    [pscustomobject]@{ Key = 'riddick-hdr'; File = 'Test-samples\Riddick-ORIG.mkv'; Start = 0; Sec = 60; Sdr = $false },
    [pscustomobject]@{ Key = 'cyrano-2min'; File = 'Test-samples\Cyrano-ORIG.mkv'; Start = 0; Sec = 120; Sdr = $false },
    [pscustomobject]@{ Key = 'sample2-90s'; File = 'Test-samples\Sample2-ORIG.mkv'; Start = 0; Sec = 90; Sdr = $false }
)
$stepList = @($Steps -split '[,\s]+' | Where-Object { $_ } | ForEach-Object { [int]$_ })
if ($stepList.Count -lt 2) { throw 'at least two steps are needed (-Steps 1,3)' }
$caseList = if ($Cases -eq 'all') { $ALL_CASES } else {
    $want = $Cases -split '[,\s]+'
    @($ALL_CASES | Where-Object { $want -contains $_.Key })
}
if ($caseList.Count -eq 0) { throw "no case matches -Cases $Cases" }

$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }

function Run-Tool([string]$file, [object[]]$toolArgs, [string]$label) {
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $out = & "$file" @toolArgs 2>&1
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prev
    if ($code -ne 0) {
        $text = ($out | ForEach-Object { "$_" }) -join ' '
        if ($text.Length -gt 400) { $text = $text.Substring(0, 400) }
        throw "$label failed (exit $code): $text"
    }
    return $out
}

function Median([double[]]$values) {
    if ($values.Count -eq 0) { return 0.0 }
    $s = @($values | Sort-Object)
    $mid = [int][math]::Floor($s.Count / 2)
    if ($s.Count % 2 -eq 1) { return [double]$s[$mid] }
    return ([double]$s[$mid - 1] + [double]$s[$mid]) / 2.0
}

function Quantile([double[]]$sorted, [double]$p) {
    if ($sorted.Count -eq 0) { return 0.0 }
    $pos = $p * ($sorted.Count + 1)
    if ($pos -le 1) { return $sorted[0] }
    if ($pos -ge $sorted.Count) { return $sorted[-1] }
    $lo = [math]::Floor($pos) - 1
    $frac = $pos - [math]::Floor($pos)
    return $sorted[$lo] + $frac * ($sorted[$lo + 1] - $sorted[$lo])
}

# The per-SAMPLE scores (one per scored frame, XPSNR planes combined by
# boost.rs weighted_xpsnr: every plane capped at 60 dB first).
function Get-FrameScores([string]$propsPath) {
    $frames = [IO.File]::ReadAllText($propsPath) | ConvertFrom-Json
    $cap = { param($s) if ($null -eq $s) { 60.0 } else { [math]::Min([double]$s, 60.0) } }
    @($frames | ForEach-Object {
        $y = (& $cap $_.PSObject.Properties['XPSNR_Y'].Value)
        $u = (& $cap $_.PSObject.Properties['XPSNR_U'].Value)
        $v = (& $cap $_.PSObject.Properties['XPSNR_V'].Value)
        $mse = { param($s) [math]::Pow(255.0, 2) / [math]::Pow(10.0, $s / 10.0) }
        $w = (4.0 * (& $mse $y) + (& $mse $u) + (& $mse $v)) / 6.0
        10.0 * [math]::Log10([math]::Pow(255.0, 2) / $w)
    })
}

# Per-scene medians exactly like boost.rs generate_zones: each sample covers
# `step` frames (samples_to_frames), the global median is over frames[0..n].
function Get-SceneMedians([object]$state, [double[]]$samples) {
    $step = [int]$state.sample_step
    $n = [int]$state.nframes
    $frames = New-Object System.Collections.Generic.List[double]
    foreach ($s in $samples) {
        for ($k = 0; $k -lt $step; $k++) {
            $frames.Add($s)
            if ($frames.Count -ge $n) { break }
        }
        if ($frames.Count -ge $n) { break }
    }
    $kf = @($state.keyframes)
    $scenes = @()
    for ($i = 0; $i -lt $kf.Count; $i++) {
        $start = [int]$kf[$i]
        if ($start -ge $n) { break }
        $end = if ($i + 1 -lt $kf.Count) { [math]::Min([int]$kf[$i + 1], $n) } else { $n }
        if ($end -le $start) { $end = $start + 1 }
        $stop = [math]::Min($end, $frames.Count)
        if ($stop -le $start) { continue }
        $scenes += [pscustomobject]@{
            Start   = $start
            Median  = (Median @($frames[$start..($stop - 1)]))
            Samples = ($stop - $start)
        }
    }
    return [pscustomobject]@{ Global = (Median @($frames[0..([math]::Min($n, $frames.Count) - 1)])); Scenes = $scenes }
}

Log "# Auto-Boost sampling-step probe (XPSNR, v2.1 median difference, CRF $Crf)"
Log ""
Log "- date: $(Get-Date -Format 'yyyy-MM-dd HH:mm'), encoder: bundled SVT-AV1-Essential, fast speed: Faster, no filters, steps compared: $($stepList -join ' / ')"
Log ""

$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$allVerdicts = @()

foreach ($case in $caseList) {
    $src = Join-Path $root $case.File
    if (-not (Test-Path $src)) { Log "## case $($case.Key): SKIPPED (missing $src)"; Log ""; continue }

    Log "## case $($case.Key) ($($case.File), -ss $($case.Start), $($case.Sec) s, SDR tonemap: $(if ($case.Sdr) { 'yes' } else { 'no' }))"
    $clip = Join-Path $work "$($case.Key).mp4"
    $vf = @('scale=1280:720')
    $colorArgs = @()
    if ($case.Sdr) {
        $vf += 'zscale=t=linear:npl=100'
        $vf += 'format=gbrpf32le'
        $vf += 'zscale=p=bt709'
        $vf += 'tonemap=tonemap=mobius:desat=0'
        $vf += 'zscale=t=bt709:m=bt709:r=tv'
        $vf += 'format=yuv420p'
        $colorArgs = @('-colorspace', 'bt709', '-color_primaries', 'bt709', '-color_trc', 'bt709')
    } else {
        $vf += 'format=yuv420p'
    }
    $cutArgs = @('-hide_banner', '-loglevel', 'error', '-y',
        '-ss', "$($case.Start)", '-t', "$($case.Sec)", '-i', $src,
        '-vf', ($vf -join ','), '-c:v', 'libx264', '-preset', 'fast', '-crf', '12')
    Run-Tool $ffmpeg ($cutArgs + $colorArgs + @('-an', $clip)) 'ffmpeg cut' | Out-Null
    $dur = (Run-Tool $ffprobe @('-v', 'error', '-select_streams', 'v:0', '-show_entries', 'stream=duration', '-of', 'csv=p=0', $clip)) -join ''
    Log "- clip: $clip ($dur)"

    $runs = @()
    $escSrc = $clip -replace '\\', '\\'
    foreach ($step in $stepList) {
        $tag = "step$step"
        $out = Join-Path $work "$($case.Key)-$tag.webm"
        $jobFile = Join-Path $work "$($case.Key)-$tag.job.json"
        $json = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 900,
      "source": "$escSrc",
      "output": "$(($out -replace '\\', '\\'))",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": $Crf,
        "boost": { "enabled": true, "fast_speed": "Faster", "sample_step": $step, "scoring_jobs": 1, "aggressive": false, "unshackle": false }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
        [IO.File]::WriteAllText($jobFile, $json, $utf8NoBom)
        # The step is part of the analysis cache key, but clear anyway: the
        # probe measures fresh scoring, never a cache answer.
        Remove-Item (Join-Path $root 'target\debug\data\boostcache\*') -Force -ErrorAction SilentlyContinue
        $stdout = Join-Path $work "$($case.Key)-$tag.out.txt"
        $wall = Measure-Command {
            cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $stdout 2> (Join-Path $work "$($case.Key)-$tag.err.txt")
        }
        $code = $LASTEXITCODE
        if ($code -ne 0) { throw "$($case.Key) step $step exited $code - see $stdout" }
        $text = (Get-Content $stdout -ErrorAction SilentlyContinue) -join "`n"
        $abtemp = Join-Path $work "$($case.Key)-$tag.abtemp"
        $stateFile = Join-Path $abtemp 'boost-state.json'
        if (-not (Test-Path $stateFile)) { throw "$($case.Key) step $step left no $stateFile" }
        $state = Get-Content $stateFile -Raw | ConvertFrom-Json
        $fastFps = if ($text -match 'fast pass finished \((\d+) frames, ([\d.]+) s, ([\d.]+) fps\)') { [double]$matches[3] } else { $null }
        $logMedian = if ($text -match '\(([\d.]+) median score\)') { [double]$matches[1] } else { $null }
        $scores = Get-FrameScores (Join-Path $abtemp 'props.json')
        $med = Get-SceneMedians $state $scores
        # The adjustment the encoder was told: base CRF - zone CRF.
        $adj = @($state.zones | ForEach-Object { [math]::Round($Crf - [double]$_.quality, 4) })
        $wallS = [math]::Round($wall.TotalSeconds, 1)
        $runs += [pscustomobject]@{
            Step     = $step
            Scenes   = @($state.zones | ForEach-Object { "$($_.start)-$($_.end)" })
            Adj      = $adj
            Med      = $med
            Nsamples = $scores.Count
            Nframes  = $state.nframes
            FastFps  = $fastFps
            LogMed   = $logMedian
            Global   = [math]::Round($med.Global, 3)
            Wall     = $wallS
        }
        Log "- step $step : $($state.zones.Count) scenes, $($state.nframes) frames, $($scores.Count) scored samples, HDR curve: $(if ($text -match 'PQ-optimized curve') { 'yes' } else { 'no' }), global median score $([math]::Round($med.Global, 2)) (log $logMedian), fast pass $fastFps fps, wall $wallS s"
    }

    # ---- scene list must not depend on the step ----------------------------
    $base = $runs[0]
    foreach ($r in $runs[1..($runs.Count - 1)]) {
        $sameCount = $base.Scenes.Count -eq $r.Scenes.Count
        $diffBounds = 0
        if ($sameCount) {
            for ($k = 0; $k -lt $base.Scenes.Count; $k++) {
                if ($base.Scenes[$k] -ne $r.Scenes[$k]) { $diffBounds++ }
            }
        }
        Log "- scenes: step $($base.Step) vs $($r.Step) -> $(if ($sameCount) { "same count ($($base.Scenes.Count)), $diffBounds boundary/boundaries differ" } else { "DIFFERENT counts ($($base.Scenes.Count) vs $($r.Scenes.Count))" })"
    }

    # ---- per-pair comparison -----------------------------------------------
    $pairs = @()
    for ($i = 0; $i -lt $runs.Count; $i++) {
        for ($j = $i + 1; $j -lt $runs.Count; $j++) {
            $a = $runs[$i]; $b = $runs[$j]
            # Per-scene MEDIAN SCORE delta: the sampling noise itself, in dB.
            $sm = [math]::Min($a.Med.Scenes.Count, $b.Med.Scenes.Count)
            $dScore = New-Object System.Collections.Generic.List[double]
            for ($k = 0; $k -lt $sm; $k++) {
                if ($a.Med.Scenes[$k].Start -eq $b.Med.Scenes[$k].Start) {
                    $dScore.Add([math]::Abs($a.Med.Scenes[$k].Median - $b.Med.Scenes[$k].Median))
                }
            }
            $scoreMed = [math]::Round((Median ([double[]]$dScore)), 3)
            $scoreMax = if ($dScore.Count) { [math]::Round(($dScore | Measure-Object -Maximum).Maximum, 3) } else { 0.0 }

            # Per-scene ADJUSTMENT delta: what the encoder is told, in CRF.
            $m = [math]::Min($a.Adj.Count, $b.Adj.Count)
            $dd = New-Object System.Collections.Generic.List[double]
            $flips = 0
            for ($k = 0; $k -lt $m; $k++) {
                $x = $a.Adj[$k]; $y = $b.Adj[$k]
                $dd.Add([math]::Abs($x - $y))
                if ($x -ne 0 -and $y -ne 0 -and [math]::Sign($x) -ne [math]::Sign($y)) { $flips++ }
            }
            $sorted = @($dd | Sort-Object)
            $medAdj = [math]::Round((Median $sorted), 3)
            $p90 = [math]::Round((Quantile $sorted 0.90), 3)
            $max = if ($sorted.Count) { [math]::Round($sorted[-1], 3) } else { 0.0 }
            $over25 = @($sorted | Where-Object { $_ -gt 0.25 }).Count
            $over50 = @($sorted | Where-Object { $_ -gt 0.5 }).Count
            $share25 = if ($sorted.Count) { [math]::Round(100.0 * $over25 / $sorted.Count, 1) } else { 0.0 }
            $share50 = if ($sorted.Count) { [math]::Round(100.0 * $over50 / $sorted.Count, 1) } else { 0.0 }
            $wallD = [math]::Round($b.Wall - $a.Wall, 1)
            Log "- step $($a.Step) vs $($b.Step): scene median |d| median $scoreMed max $scoreMax dB | boost decision: median |dAdj| $medAdj, p90 $p90, max $max, >0.25: $share25%, >0.5: $share50%, sign flips $flips/$m | wall +$wallD s (samples $($b.Nsamples) vs $($a.Nsamples))"
            $pairs += [pscustomobject]@{ Pair = "step$($a.Step)-vs-step$($b.Step)"; Med = $medAdj; Max = $max; Share50 = $share50; Flips = $flips }
        }
    }

    # Pre-announced rule per case: median <= 0.25 AND no scene > 0.5 AND <= 1 flip.
    $worstMed = ($pairs | Measure-Object -Property Med -Maximum).Maximum
    $worstShare = ($pairs | Measure-Object -Property Share50 -Maximum).Maximum
    $totalFlips = ($pairs | Measure-Object -Property Flips -Sum).Sum
    $neutral = ($worstMed -le 0.25) -and ($worstShare -eq 0) -and ($totalFlips -le 1)
    $verdict = if ($neutral) { 'step is decision-neutral here' } else { 'step changes decisions' }
    Log "- case verdict: $verdict (worst median |dAdj| $worstMed, worst share >0.5 $worstShare%, flips $totalFlips)"
    $allVerdicts += [pscustomobject]@{ Case = $case.Key; Pairs = $pairs; WorstMed = $worstMed; WorstShare = $worstShare; Flips = $totalFlips; Neutral = $neutral }
    Log ""
}

# ---------------------------------------------------------------------------
# Final verdict
# ---------------------------------------------------------------------------
Log '## verdict (rule agreed before measuring)'
foreach ($v in $allVerdicts) {
    Log "- $($v.Case): worst median |dAdj| $($v.WorstMed), worst share >0.5 $($v.WorstShare)%, sign flips $($v.Flips) -> $(if ($v.Neutral) { 'neutral' } else { 'NOT neutral' })"
}
$allNeutral = -not ($allVerdicts | Where-Object { -not $_.Neutral })
$ref = $stepList[0]
$other = $stepList[1..($stepList.Count - 1)] -join '/'
if ($allNeutral) {
    Log "- FINAL VERDICT: SAMPLING AT STEP $other IS DECISION-NEUTRAL vs STEP $ref - keep the shipped default $([int]::Max(1, [int]$other.Split('/')[0])): scoring every frame buys nothing measurable."
} else {
    Log "- FINAL VERDICT: STEP $ref CHANGES DECISIONS - the shipped default must become 1 (score every frame, upstream's choice); the wall rows above carry the price."
}
Log ""
Log "- reading the numbers: 'scene median |d|' is the sampling noise on the score itself (dB); 'boost decision' is what the encoder is told (CRF). The decision is what the rule judges."
Log "- the fast pass cost is identical between runs (same encode); the wall delta is the scoring stage and the final pass with slightly different zones."

Set-Content -Path $reportPath -Value $script:lines -Encoding UTF8
Log ""
Log "report -> $reportPath"
