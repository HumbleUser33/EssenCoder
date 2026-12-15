# ============================================================================
# EssenCoder probe: does the Auto-Boost analysis depend on the final CRF?
#
#   .\scripts\probe-boost-crf-reuse.ps1
#   .\scripts\probe-boost-crf-reuse.ps1 -Cases cyrano -Crfs "30,36"
#
# WHY THIS EXISTS. The fast pass is encoded at the user's CRF
# (`run_fast_pass` clones the settings and only changes speed / zones /
# two-pass / grain), so the scene scores are taken at that operating point.
# Auto-Boost v2.1 corrects each scene by `(global median - scene median) * 4`
# CRF per dB, so a shift that hits every frame equally cancels in that
# difference - only the NON-uniform part of a CRF effect can move a zone. An
# analysis cache shared across CRFs is correct while those scene medians keep
# their distance; this measures how much they move, with the current
# multiplier in front (v2.1 is much steeper than the old ratio formula:
# 4 CRF/dB against ~0.8 CRF/dB at XPSNR 25, so the same dB drift moves the
# zones about five times as far).
#
# First measured 2026-12-11 under the v2.0 ratio maths (docs/boost-crf-
# reuse.md); re-issued 2026-12-15 for the v2.1 port (docs/auto-boost-v21.md).
#
# MEASURED 2026-12-15 (v2.1, this script): 4 sources (2 HDR, 1 tonemapped SDR,
# 1 long SDR) x CRF 24/30/36, 65 scenes - the scene LIST never moved, but the
# boost DECISION moves by a median of up to 1.375 CRF (up to 70% of scenes
# over 0.5 CRF). Rule agreed before measuring: median > 0.25 CRF -> the CRF
# enters boostcache::analysis_signature, which it now does. Re-run this probe
# whenever the fast pass, the metric or the multiplier changes: a flatter
# operating point could take the CRF back out of the key.
#
# MEASURED FACT THAT SHAPED THE PROTOCOL (2026-12-11): with HDR/PQ content
# the Essential encoder prints "HDR content with PQ transfer detected,
# switching to PQ-optimized curve" and the CRF scale then maps to a much
# narrower distortion range - a 12-step CRF spread moved the mean XPSNR by
# ~1 dB and the boost decision almost not at all. SDR content is the case
# that can decide the design, so the matrix below mixes HDR sources, an
# explicitly tonemapped SDR version of one of them (same scenes, same
# motion, SDR curve only), and a long SDR source for scene count.
#
# WHAT IT DOES PER CASE
#   1. cut one clip (720p, no filters: the CRF is the only variable);
#   2. run the full Auto-Boost pipeline once per CRF (a different output
#      name each time, so every run does its own fast pass + scoring);
#   3. compare, per CRF pair:
#      - the per-FRAME score delta (mean + stdev): a uniform delta would
#        leave every scene median gap untouched, the stdev is what moves them;
#      - the per-SCENE boost decision, i.e. the adjustment
#        (base CRF - zone CRF): median / p90 / max |delta| and the share of
#        scenes moving by more than 0.25 / 0.5 CRF;
#      - the scene list itself (keyframes from the fast pass).
#
# PRE-ANNOUNCED DECISION RULE (agreed before measuring, worst case wins):
#   - median |dAdj| <= 0.25 and < 5 % of scenes above 0.5, in EVERY case
#         -> reuse the analysis for ANY final CRF (CRF out of the signature);
#   - median <= 0.25 in every case but some cases above the 5 % share
#         -> reuse only inside a measured CRF distance (store the CRF used);
#   - any case with a median > 0.25
#         -> the CRF belongs in the cache signature (a CRF change re-runs
#            the fast pass and the scoring).
#
# Report -> Test-samples\bench\boost-crf-report.md ; the analysis folders
# stay in the work dir so every number can be re-checked by hand.
# ============================================================================
param(
    # A string, not an int array: `powershell -File script.ps1 -Crfs 24,30,36`
    # binds array parameters as one joined value (it produced a nonsense
    # "CRF 243036" on the first run of this probe).
    [string]$Crfs = '24,30,36',
    # Comma list of case keys, or 'all'.
    [string]$Cases = 'all'
)

$ErrorActionPreference = 'Stop'
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$root = (Get-Location).Path
$bench = Join-Path $root 'Test-samples\bench'
$reportPath = Join-Path $bench 'boost-crf-report.md'
$work = Join-Path $bench 'boost-crf-probe'

if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null

$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
foreach ($p in @($exe, $ffmpeg, $ffprobe)) {
    if (-not (Test-Path $p)) { throw "missing: $p (cargo build first)" }
}

# name / source / start / seconds / SDR tonemap / expected curve
$ALL_CASES = @(
    [pscustomobject]@{ Key = 'riddick-hdr'; File = 'Test-samples\Riddick-ORIG.mkv'; Start = 0; Sec = 60; Sdr = $false },
    # Same 60 s, same scenes, tonemapped to BT.709: isolates the PQ curve.
    [pscustomobject]@{ Key = 'riddick-sdr'; File = 'Test-samples\Riddick-ORIG.mkv'; Start = 0; Sec = 60; Sdr = $true },
    # The long one (the source is 205 s): the scene-count workhorse.
    [pscustomobject]@{ Key = 'cyrano-2min'; File = 'Test-samples\Cyrano-ORIG.mkv'; Start = 0; Sec = 120; Sdr = $false },
    [pscustomobject]@{ Key = 'sample2-90s'; File = 'Test-samples\Sample2-ORIG.mkv'; Start = 0; Sec = 90; Sdr = $false }
)
$crfList = @($Crfs -split '[,\s]+' | Where-Object { $_ } | ForEach-Object { [int]$_ })
if ($crfList.Count -lt 2) { throw 'at least two CRFs are needed to compare (-Crfs 24,30,36)' }
$caseList = if ($Cases -eq 'all') { $ALL_CASES } else {
    $want = $Cases -split '[,\s]+'
    @($ALL_CASES | Where-Object { $want -contains $_.Key })
}
if ($caseList.Count -eq 0) { throw "no case matches -Cases $Cases" }

$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }

# Native tools write progress to stderr even on success: never let that look
# like a failure under ErrorActionPreference=Stop.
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

function Quantile([double[]]$sorted, [double]$p) {
    if ($sorted.Count -eq 0) { return 0.0 }
    $pos = $p * ($sorted.Count + 1)
    if ($pos -le 1) { return $sorted[0] }
    if ($pos -ge $sorted.Count) { return $sorted[-1] }
    $lo = [math]::Floor($pos) - 1
    $frac = $pos - [math]::Floor($pos)
    return $sorted[$lo] + $frac * ($sorted[$lo + 1] - $sorted[$lo])
}

# The per-frame scores the app aggregates: XPSNR (upstream v2.1 dropped the
# other metrics), combined from the three planes by boost.rs
# `weighted_xpsnr` - every plane capped at 60 dB first, then weighted
# (4*Y + U + V) / 6 in the MSE domain and back to dB. vs-zip prints a
# bit-identical plane as JSON null (real infinity); it becomes the cap.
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

Log "# Auto-Boost CRF-reuse probe (XPSNR, v2.1 median difference, CRF $($crfList -join '/'))"
Log ""
Log "- date: $(Get-Date -Format 'yyyy-MM-dd HH:mm'), encoder: bundled SVT-AV1-Essential, fast speed: Faster, sample step: default (1), no filters"
Log ""

$allCaseVerdicts = @()
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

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
    $dur = (Run-Tool $ffprobe @('-v', 'error', '-select_streams', 'v:0', '-show_entries', 'stream=duration,transfer_characteristics,colour_primaries', '-of', 'csv=p=0', $clip)) -join '/'
    Log "- clip: $clip ($dur)"

    # ---- one full pipeline per CRF ----------------------------------------
    $runs = @()
    $escSrc = $clip -replace '\\', '\\'
    foreach ($crf in $crfList) {
        $out = Join-Path $work "$($case.Key)-crf$crf.webm"
        $jobFile = Join-Path $work "$($case.Key)-crf$crf.job.json"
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
        "crf": $([double]$crf),
        "boost": { "enabled": true, "fast_speed": "Faster", "aggressive": false, "unshackle": false }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
        [IO.File]::WriteAllText($jobFile, $json, $utf8NoBom)
        # The app's Auto-Boost analysis cache (data/boostcache) would answer
        # every CRF after the first one - this probe measures the FRESH
        # scoring per CRF, so it starts each run from an empty cache.
        Remove-Item (Join-Path $root 'target\debug\data\boostcache\*') -Force -ErrorAction SilentlyContinue
        $stdout = Join-Path $work "$($case.Key)-crf$crf.out.txt"
        $wall = Measure-Command {
            cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $stdout 2> (Join-Path $work "$($case.Key)-crf$crf.err.txt")
        }
        $code = $LASTEXITCODE
        if ($code -ne 0) { throw "$($case.Key) CRF $crf exited $code - see $stdout" }
        $text = (Get-Content $stdout -ErrorAction SilentlyContinue) -join "`n"
        $abtemp = Join-Path $work "$($case.Key)-crf$crf.abtemp"
        $stateFile = Join-Path $abtemp 'boost-state.json'
        if (-not (Test-Path $stateFile)) { throw "$($case.Key) CRF $crf left no $stateFile" }
        $state = Get-Content $stateFile -Raw | ConvertFrom-Json
        $medianScore = if ($text -match '\(([\d.]+) median score\)') { [double]$matches[1] } else { $null }
        $pq = [bool]($text -match 'PQ-optimized curve')
        $fastFps = if ($text -match 'fast pass finished \((\d+) frames, ([\d.]+) s, ([\d.]+) fps\)') { [double]$matches[3] } else { $null }
        $scores = Get-FrameScores (Join-Path $abtemp 'props.json')
        $adj = @($state.zones | ForEach-Object { [math]::Round($crf - [double]$_.quality, 4) })
        $meanAdj = if ($adj.Count) { [math]::Round(($adj | Measure-Object -Average).Average, 2) } else { $null }
        $wallS = [int]$wall.TotalSeconds
        $runs += [pscustomobject]@{
            Crf      = $crf
            Scenes   = @($state.zones | ForEach-Object { "$($_.start)-$($_.end)" })
            Adj      = $adj
            Scores   = $scores
            Median   = $medianScore
            MeanAdj  = $meanAdj
            Nframes  = $state.nframes
            FastFps  = $fastFps
            Pq       = $pq
            Wall     = $wallS
        }
        Log "- CRF $crf : $($state.zones.Count) scenes, $($state.nframes) frames, HDR curve: $(if ($pq) { 'yes' } else { 'no' }), global median score $medianScore, mean adjustment $meanAdj, fast pass $fastFps fps, wall $wallS s"
    }

    # ---- scene list stability ---------------------------------------------
    $base = $runs[0]
    $aligned = $true
    foreach ($r in $runs[1..($runs.Count - 1)]) {
        $sameCount = $base.Scenes.Count -eq $r.Scenes.Count
        $diffBounds = 0
        if ($sameCount) {
            for ($k = 0; $k -lt $base.Scenes.Count; $k++) {
                if ($base.Scenes[$k] -ne $r.Scenes[$k]) { $diffBounds++ }
            }
        }
        if (-not $sameCount -or $diffBounds -gt 0) { $aligned = $false }
        Log "- scenes: CRF $($base.Crf) vs $($r.Crf) -> $(if ($sameCount) { "same count ($($base.Scenes.Count)), $diffBounds boundary/boundaries differ" } else { "DIFFERENT counts ($($base.Scenes.Count) vs $($r.Scenes.Count))" })"
    }

    # ---- per-pair comparison ----------------------------------------------
    $pairs = @()
    for ($i = 0; $i -lt $runs.Count; $i++) {
        for ($j = $i + 1; $j -lt $runs.Count; $j++) {
            $a = $runs[$i]; $b = $runs[$j]
            $n = [math]::Min($a.Scores.Count, $b.Scores.Count)
            $d = New-Object System.Collections.Generic.List[double]
            for ($k = 0; $k -lt $n; $k++) { $d.Add($a.Scores[$k] - $b.Scores[$k]) }
            $meanDelta = [math]::Round(($d | Measure-Object -Average).Average, 3)
            $sd = [math]::Round([math]::Sqrt((($d | ForEach-Object { [math]::Pow($_ - $meanDelta, 2) } | Measure-Object -Sum).Sum / [math]::Max(1, $n - 1))), 3)

            $m = [math]::Min($a.Adj.Count, $b.Adj.Count)
            $dd = New-Object System.Collections.Generic.List[double]
            $flips = 0
            for ($k = 0; $k -lt $m; $k++) {
                $dd.Add([math]::Abs($a.Adj[$k] - $b.Adj[$k]))
                if ($a.Adj[$k] * $b.Adj[$k] -lt 0) { $flips++ }
            }
            $sorted = @($dd | Sort-Object)
            $med = [math]::Round((Quantile $sorted 0.5), 3)
            $p90 = [math]::Round((Quantile $sorted 0.9), 3)
            $max = [math]::Round($sorted[-1], 3)
            $over25 = [math]::Round(100.0 * (@($sorted | Where-Object { $_ -gt 0.25 }).Count) / [math]::Max(1, $m), 1)
            $over50 = [math]::Round(100.0 * (@($sorted | Where-Object { $_ -gt 0.5 }).Count) / [math]::Max(1, $m), 1)
            $pairs += [pscustomobject]@{
                Pair = "$($a.Crf)|$($b.Crf)"; CrfGap = [math]::Abs($a.Crf - $b.Crf)
                FrameMean = $meanDelta; FrameSd = $sd
                Median = $med; P90 = $p90; Max = $max; Over25 = $over25; Over50 = $over50; Flips = $flips; N = $m
            }
            Log ("- CRF $($a.Crf) vs $($b.Crf): per-frame score delta mean $meanDelta (stdev $sd) | " +
                "boost decision: median |d| $med, p90 $p90, max $max, >0.25: $over25%, >0.5: $over50%, sign flips $flips/$m")
        }
    }

    $caseMedian = ($pairs | Measure-Object -Property Median -Maximum).Maximum
    $caseOver50 = ($pairs | Measure-Object -Property Over50 -Maximum).Maximum
    $verdict = if (-not $aligned) { 'keyframes unstable' }
    elseif ($caseMedian -le 0.25 -and $caseOver50 -lt 5) { 'reuse for any CRF' }
    elseif ($caseMedian -le 0.25) { 'reuse within a distance' }
    else { 'CRF in the signature' }
    Log "- case verdict: $verdict (worst median $caseMedian, worst share >0.5 $caseOver50%)"
    $allCaseVerdicts += [pscustomobject]@{
        Case = $case.Key; Scenes = $base.Scenes.Count; Frames = $base.Nframes
        Runs = $runs.Count; PqRuns = @($runs | Where-Object { $_.Pq }).Count
        Median = $caseMedian; Over50 = $caseOver50; Aligned = $aligned; Verdict = $verdict
    }
    Log ""
}

# ---- the pre-announced rule, applied to the worst case ---------------------
Log "## verdict (rule agreed before the measurement)"
foreach ($c in $allCaseVerdicts) {
    Log "- $($c.Case): $($c.Scenes) scenes / $($c.Frames) frames, HDR curve in $($c.PqRuns)/$($c.Runs) runs, worst median |dAdj| $($c.Median), worst >0.5 share $($c.Over50)% -> $($c.Verdict)"
}
$worstMedian = ($allCaseVerdicts | Measure-Object -Property Median -Maximum).Maximum
$worstOver50 = ($allCaseVerdicts | Measure-Object -Property Over50 -Maximum).Maximum
$anyUnaligned = @($allCaseVerdicts | Where-Object { -not $_.Aligned }).Count -gt 0
$gap = ($crfList | Measure-Object -Maximum).Maximum - ($crfList | Measure-Object -Minimum).Minimum
Log "- scenes compared in total: $(($allCaseVerdicts | Measure-Object -Property Scenes -Sum).Sum), CRF spread: $gap"
if ($anyUnaligned) {
    $final = 'THE SCENE LIST ITSELF MOVES with the CRF: scores from another CRF cannot be aligned scene by scene, so the analysis must not be shared across CRFs.'
}
elseif ($worstMedian -le 0.25 -and $worstOver50 -lt 5) {
    $final = "REUSE FOR ANY CRF: in every case the median |dAdj| stayed <= 0.25 and under 5% of scenes moved by more than 0.5 over a $gap-step CRF spread. The analysis cache does NOT need the CRF in its signature."
}
elseif ($worstMedian -le 0.25) {
    $final = "REUSE WITHIN A MEASURED DISTANCE: medians stay small but up to $worstOver50% of scenes move by more than 0.5. Cache the analysis and reuse it only inside a CRF distance the data supports (the state must record the CRF the fast pass used)."
}
else {
    $final = "CRF IN THE SIGNATURE: a case reached a median |dAdj| of $worstMedian (> 0.25), so a CRF change must re-run the fast pass and the scoring."
}
Log "- FINAL VERDICT: $final"
Log ""
Log "- reading the numbers: 'per-frame score delta mean' is the CRF effect itself, its stdev is the part that is NOT uniform and therefore the part that moves the per-scene medians the zone formula compares. A stdev near 0 means the scene gaps cannot move."
Log "- the fast pass speed is subject to the FFT3D / driver-state anomaly (docs/fft3dneocl-diagnostic.md); it changes pass duration, not the CRF dependence measured here."

[IO.File]::WriteAllLines($reportPath, $script:lines, $utf8NoBom)
Write-Host ""
Write-Host "report -> $reportPath"
