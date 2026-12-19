# ============================================================================
# EssenCoder grain-table end-to-end test (fast, self-contained).
#
#   .\scripts\test-grain.ps1
#
# Takes 4 s of real film-grain footage (Test-samples\Riddick-ORIG.mkv -
# synthetic testsrc2 noise is rejected by the analyser: 0 frames produce
# grain parameters), then runs headless jobs:
#   1. no grain            -> baseline size;
#   2. grain table (auto), NO denoiser -> since v0.4.0 the external analysis
#                             does not run there: the job gets the encoder's
#                             own Auto-FGS (--film-grain -1 --fgs-seed -1,
#                             upstream's -fg), no tools, no table, no cache;
#   2b. grain table (auto) WITH FFT3D -> SvtScdEssential + SvtFgEssential
#                             pre-analysis, encoder gets --fgs-table (the
#                             case the pre-analysis exists for);
#   3. grain table (diff)  -> denoised reference converted to .y4m, analysis
#                             runs, encoder gets --fgs-table;
#   4. auto + denoiser on  -> the analysis must NOT run FFT3D: it gets a
#                             geometry-only .vpy while the encode still
#                             denoises (needs fft3dneocl.dll);
#   5. diff + denoiser on  -> the --target "denoised copy" is written from
#                             the filter pipeline, not from the raw source.
#   6. cancel during the analysis -> one click ends the whole job.
#   7. analysis cache       -> the section-2b job again must NOT run the
#                             tools (cached table); a multiplier change and
#                             diff mode must re-analyse (cache miss / no
#                             cache for diff).
# Sections 2b and 4-7 need fft3dneocl.dll: with no denoiser the external
# analysis never runs, and they measure that analysis.
# Report -> Test-samples\bench\grain-report.md ; exit code = failures.
# ============================================================================
param([switch]$Keep)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$bench = Join-Path $root 'Test-samples\bench'
if (-not (Test-Path $bench)) { New-Item -ItemType Directory -Path $bench | Out-Null }
$reportPath = Join-Path $bench 'grain-report.md'

$work = Join-Path $bench 'grain-test'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null

# Fresh grain cache: the section 7 checks count entries written by THIS
# run. The debug tree's data folder is the test workspace, not user data.
$grainCache = Join-Path $root 'target\debug\data\graincache'
function Clear-GrainCache {
    Remove-Item (Join-Path $grainCache '*') -Force -Recurse -ErrorAction SilentlyContinue
}
Clear-GrainCache

$script:failures = 0
$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }
function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if (-not $ok) { $script:failures++ }
    $tag = if ($ok) { 'PASS' } else { 'FAIL' }
    if ($detail) { Log "- [$tag] $name :: $detail" } else { Log "- [$tag] $name" }
}
function Skip-Section([string]$name) {
    Log "- [SKIP] section $name (needs fft3dneocl.dll: since v0.4.0 the external grain analysis only runs when a denoiser is in the pipeline)"
    Log ""
}
function Grain-Energy([string]$path) {
    # cmd /c so ffmpeg's stderr (where the metadata lines are printed)
    # merges into stdout without tripping $ErrorActionPreference.
    $out = cmd /c "`"$ffmpeg`" -hide_banner -i `"$path`" -vf sobel,signalstats,metadata=print:key=lavfi.signalstats.YAVG -f null - 2>&1"
    $vals = @($out | ForEach-Object { if ($_ -match 'YAVG=(\d+)') { [double]$Matches[1] } })
    if ($vals.Count -eq 0) { return -1 }
    ($vals | Measure-Object -Average).Average
}
function Run-Job([string]$name, [string]$jobJson, [string]$extra = '') {
    $jobFile = Join-Path $work "$name.job.json"
    [IO.File]::WriteAllText($jobFile, $jobJson, (New-Object System.Text.UTF8Encoding($false)))
    $encLog = Join-Path $work "$name.out.txt"
    cmd /c "`"$exe`" --headless `"$jobFile`" $extra" 1> $encLog 2> (Join-Path $work "$name.err.txt")
    $code = $LASTEXITCODE
    $text = ((Get-Content $encLog -ErrorAction SilentlyContinue) -join "`n")
    return @{ code = $code; text = $text }
}

Log "# EssenCoder grain-table test - $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Log ""

# ---------------------------------------------------------------------------
# 0. Prerequisites + source. Real footage only: the analyser reports
#    "0 frame(s) produced grain parameters" on synthetic noise.
# ---------------------------------------------------------------------------
# Build first (same trap test-boost documents: Test-Path alone can run a
# binary from before the last code change; redirect inside cmd so cargo's
# stderr does not trip $ErrorActionPreference).
cmd /c "cargo build --manifest-path `"$root\Cargo.toml`" 2>&1" |
    ForEach-Object { if ($_ -notmatch '^\s*$') { Log "  cargo: $_" } }
Check ($LASTEXITCODE -eq 0) 'cargo build ok (the suite runs current code)' "exit=$LASTEXITCODE"
Check (Test-Path $exe) 'EssenCoder.exe built' $exe
Check (Test-Path $ffmpeg) 'ffmpeg present' $ffmpeg
$fg = Join-Path $root 'target\debug\tools\svt-av1-companion\SvtFgEssential.exe'
$scd = Join-Path $root 'target\debug\tools\svt-av1-companion\SvtScdEssential.exe'
Check (Test-Path $fg) 'SvtFgEssential installed' $fg
Check (Test-Path $scd) 'SvtScdEssential installed' $scd
# Since the v0.4.0 rule the external analysis only runs when FFT3D is in the
# pipeline (GrainSettings::table_analysis_needed), so the sections that
# measure the tools themselves need the plugin.
$fft3d = Join-Path $root 'target\debug\tools\vapoursynth\lib\site-packages\vapoursynth\plugins\fft3dneocl.dll'

$dv = Join-Path $root 'Test-samples\Riddick-ORIG.mkv'
if (-not (Test-Path $dv)) {
    Log "`nSKIP: Test-samples\Riddick-ORIG.mkv not found (real film grain required)."
    [IO.File]::WriteAllLines($reportPath, $script:lines)
    exit 0
}
$source = Join-Path $work 'grain-src.mp4'
cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -ss 20 -t 4 -i `"$dv`" -vf scale=1280:720 -c:v libx264 -preset fast -crf 12 -pix_fmt yuv420p -an `"$source`" 2>&1" |
    ForEach-Object { Log "  ffmpeg: $_" }
Check ((Test-Path $source) -and ((Get-Item $source).Length -gt 10000)) '720p sample cut' "size=$((Get-Item $source -ErrorAction SilentlyContinue).Length) B"
$srcEnergy = Grain-Energy $source
Log "  source grain energy (sobel YAVG): $('{0:N1}' -f $srcEnergy)"
Log ""

$esc = { param($p) $p -replace '\\', '\\' }

# ---------------------------------------------------------------------------
# 1. Baseline: same encode without any grain mode.
# ---------------------------------------------------------------------------
Log "## 1. baseline (no grain)"
$out1 = Join-Path $work 'plain.webm'
$job1 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 950,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out1)",
      "settings": { "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 30.0 },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'plain' $job1
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'baseline encode ok' "exit=$($r.code)"
Check ($r.text -notmatch '--fgs-table') 'baseline has no --fgs-table'
$size1 = (Get-Item $out1 -ErrorAction SilentlyContinue).Length
$energy1 = Grain-Energy $out1
Log "  plain: size=$size1 grain energy=$('{0:N1}' -f $energy1)"
Log ""

# ---------------------------------------------------------------------------
# 2. Grain table (Auto) with NO denoiser: the external analysis is pointless
#    there (GrainSettings::table_analysis_needed) - the encoder sees the very
#    frames FFT3D would have denoised and the encode keeps its grain, so a
#    table would stack grain on grain. The job therefore runs upstream's -fg:
#    the encoder analyses what it encodes (--film-grain -1 --fgs-seed -1).
#    No SvtFg/SvtScd call, no table, no cache entry.
# ---------------------------------------------------------------------------
Log "## 2. grain table (auto) WITHOUT FFT3D = the encoder's own analysis"
$out2n = Join-Path $work 'fgs-internal.webm'
$job2n = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 951,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out2n)",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 30.0,
        "grain": { "mode": "Table", "table_diff": false, "table_scene_cuts": true, "fgs_multiplier": 1.0 }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'fgs-internal' $job2n
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'auto-without-FFT3D job ok' "exit=$($r.code)"
Check ($r.text -match 'no FFT3D denoise in the pipeline') 'the skip is announced in the log'
Check ($r.text -notmatch 'SvtFgEssential') 'no external grain analysis ran'
Check ($r.text -notmatch 'detecting scene cuts') 'no SvtScdEssential pre-pass either'
Check ($r.text -notmatch '--fgs-table') 'no grain table handed to the encoder'
Check ($r.text -match '--film-grain -1') 'the encoder got --film-grain -1'
Check ($r.text -match '--fgs-seed -1') 'with the anti-repetition seed (the authors -fg)'
Check ((@(Get-ChildItem $grainCache -Filter '*.tbl' -ErrorAction SilentlyContinue)).Count -eq 0) 'no grain analysis cached'
$size2n = (Get-Item $out2n -ErrorAction SilentlyContinue).Length
$energy2n = Grain-Energy $out2n
Log "  internal: size=$size2n grain energy=$('{0:N1}' -f $energy2n) (baseline $size1 / $('{0:N1}' -f $energy1))"
$left2n = Get-ChildItem $work -Filter '*grain*temp*' -ErrorAction SilentlyContinue
Check ($null -eq $left2n) 'auto-without-FFT3D temp files cleaned up' (($left2n | ForEach-Object Name) -join ', ')
Log ""

# ---------------------------------------------------------------------------
# 2b. Grain table (Auto) WITH FFT3D: the case the pre-analysis exists for -
#     SCD scene cuts + SvtFgEssential --strength -1 measured BEFORE the
#     denoiser, encoder embeds the table with --fgs-table.
# ---------------------------------------------------------------------------
Log "## 2b. grain table - auto with FFT3D (the external analysis)"
if (Test-Path $fft3d) {
    $out2 = Join-Path $work 'fgs-auto.webm'
    $job2 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 957,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out2)",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 30.0,
        "grain": { "mode": "Table", "table_diff": false, "table_scene_cuts": true, "fgs_multiplier": 1.0 },
        "filters": { "denoise": { "enabled": true } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    # Sections 2b, 4 and 7 share one cache key (same source, same feed,
    # same grain settings): clear first so this really measures an analysis.
    Clear-GrainCache
    $r = Run-Job 'fgs-auto' $job2
    Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'auto table encode ok' "exit=$($r.code)"
    Check ($r.text -match 'detecting scene cuts') 'scene-cut pre-pass ran'
    Check ($r.text -match 'SvtFgEssential --source .* --strength -1 --seed -1') 'FG auto args'
    Check ($r.text -match 'grain table ready: [1-9]\d*/\d+ frames') 'analysis produced grain parameters'
    Check ($r.text -match '--fgs-table \S+grain-temp\.tbl') 'encoder got --fgs-table'
    Check ($r.text -notmatch '--film-grain') 'no --film-grain next to the table'
    $size2 = (Get-Item $out2 -ErrorAction SilentlyContinue).Length
    $energy2 = Grain-Energy $out2
    # No size assertion against the plain baseline: this encode ALSO denoises,
    # and a denoised film is much smaller than a plain one - the grain table
    # is measured against the denoised encode (section 4), not against this.
    Log "  auto+FFT3D: size=$size2 grain energy=$('{0:N1}' -f $energy2)"
    $left = Get-ChildItem $work -Filter '*grain*temp*' -ErrorAction SilentlyContinue
    Check ($null -eq $left) 'grain temp files cleaned up' (($left | ForEach-Object Name) -join ', ')
    Log ""
} else {
    Skip-Section '2b'
}

# ---------------------------------------------------------------------------
# 3. Grain table (Difference mode): source vs a denoised copy.
# ---------------------------------------------------------------------------
Log "## 3. grain table - difference mode"
$denoised = Join-Path $work 'grain-dn.mp4'
cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -i `"$source`" -vf nlmeans=s=4:p=7:r=5 -c:v libx264 -preset fast -crf 14 -pix_fmt yuv420p -an `"$denoised`" 2>&1" |
    ForEach-Object { Log "  ffmpeg: $_" }
Check ((Test-Path $denoised) -and ((Get-Item $denoised).Length -gt 10000)) 'denoised reference made'
$out3 = Join-Path $work 'fgs-diff.webm'
$job3 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 952,
      "source": "$(& $esc $denoised)",
      "output": "$(& $esc $out3)",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 30.0,
        "grain": { "mode": "Table", "table_diff": true, "table_reference": "$(& $esc $source)" }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'fgs-diff' $job3
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'diff table encode ok' "exit=$($r.code)"
Check ($r.text -match 'converting the denoised video') 'denoised video converted to y4m'
Check ($r.text -match 'SvtFgEssential --source - --target .*grain-dn-temp\.y4m') 'FG diff args (grainy pipe + denoised y4m file)'
Check ($r.text -match 'grain table ready: [1-9]\d*/\d+ frames') 'diff analysis produced grain parameters'
Check ($r.text -match '--fgs-table \S+grain-temp\.tbl') 'encoder got --fgs-table (diff)'
$left = Get-ChildItem $work -Filter '*grain*temp*' -ErrorAction SilentlyContinue
Check ($null -eq $left) 'diff temp files cleaned up' (($left | ForEach-Object Name) -join ', ')
Log ""

# ---------------------------------------------------------------------------
# 4. Auto mode with the denoiser ON: the analysis must NOT run FFT3D. It
#    gets a dedicated geometry-only .vpy (grain is measured before the
#    denoiser removes it, 2026-12-07), while the encode itself still
#    denoises. Skipped when fft3dneocl.dll is not installed.
# ---------------------------------------------------------------------------
Log "## 4. grain table - auto with denoiser on (analysis excludes it)"
if (Test-Path $fft3d) {
    $out4 = Join-Path $work 'fgs-auto-filters.webm'
    $job4 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 953,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out4)",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 30.0,
        "grain": { "mode": "Table", "table_diff": false },
        "filters": { "denoise": { "enabled": true } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    # Same cache key as section 2b - wipe it so the geometry-only feed and
    # the "no FFT3D on the analysis" claims are really measured here.
    Clear-GrainCache
    $r = Run-Job 'fgs-auto-filters' $job4
    Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'auto+filters encode ok' "exit=$($r.code)"
    Check ($r.text -match 'grain feed: vspipe -c y4m .*grain-analysis-temp\.vpy') 'analysis fed by the geometry-only vpy'
    Check ($r.text -notmatch 'grain feed: vspipe -c y4m .*essencoder\.vpy') 'the encode pipeline vpy is NOT fed to the analyser'
    Check ($r.text -match 'denoiser is excluded on purpose') 'log says the denoiser is excluded'
    $encodeVpy = $out4 -replace '\.webm$', '.essencoder.vpy'
    Check ((Test-Path $encodeVpy) -and ((Get-Content $encodeVpy -Raw) -match 'fft3dneocl')) 'the encode itself still denoises' $encodeVpy
    Check ($r.text -match 'grain table ready: [1-9]\d*/\d+ frames') 'auto+filters analysis produced grain parameters'
    Check ($r.text -match '--fgs-table \S+grain-temp\.tbl') 'encoder got --fgs-table (auto+filters)'
    $m = [regex]::Match($r.text, 'grain table ready: [^\r\n]*')
    if ($m.Success) { Log "  $($m.Value)" }
    $left = Get-ChildItem $work -Filter '*grain*temp*' -ErrorAction SilentlyContinue
    Check ($null -eq $left) 'auto+filters temp files cleaned up' (($left | ForEach-Object Name) -join ', ')
    Log ""

    # -------------------------------------------------------------------------
    # 5. Difference mode with the denoiser ON: the --target copy is the
    #    filtered stream (pipeline vspipe), not an ffmpeg copy of the source.
    # -------------------------------------------------------------------------
    Log "## 5. grain table - difference with denoiser on"
    $out5 = Join-Path $work 'fgs-diff-filters.webm'
    $job5 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 954,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out5)",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 30.0,
        "grain": { "mode": "Table", "table_diff": true, "table_reference": "$(& $esc $source)" },
        "filters": { "denoise": { "enabled": true } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    $r = Run-Job 'fgs-diff-filters' $job5
    Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'diff+filters encode ok' "exit=$($r.code)"
    Check ($r.text -match 'writing the filtered copy \(vspipe\)') 'denoised target written from the pipeline'
    Check ($r.text -match 'SvtFgEssential --source - --target .*grain-dn-temp\.y4m') 'diff args (grainy pipe + filtered target)'
    Check ($r.text -match 'grain table ready: [1-9]\d*/\d+ frames') 'diff+filters analysis produced grain parameters'
    Check ($r.text -match '--fgs-table \S+grain-temp\.tbl') 'encoder got --fgs-table (diff+filters)'
    $left = Get-ChildItem $work -Filter '*grain*temp*' -ErrorAction SilentlyContinue
    Check ($null -eq $left) 'diff+filters temp files cleaned up' (($left | ForEach-Object Name) -join ', ')
    Log ""
} else {
    Log "- [SKIP] fft3dneocl.dll missing (install FFT3dNeoCL on the Tools page)"
    Log ""
}

# ---------------------------------------------------------------------------
# 6. One Cancel click during the grain analysis must end the job.
#    `--cancel-after` raises the same flag + kills the same pid slot as the
#    GUI button. Before the fix, the killed analysis looked like an analysis
#    failure ("encoding without it") and the final pass started anyway -
#    only a second click stopped it, so a single one would have completed
#    a full unwanted encode (exit 0 + output file).
# ---------------------------------------------------------------------------
Log "## 6. cancel during the grain analysis (one click)"
if (-not (Test-Path $fft3d)) {
    Skip-Section '6'
} else {
    # Dedicated long source: the 4 s clips above finish the whole job (probe,
    # analysis, encode) in ~1.5-2.5 s, before the cancel timer even fires.
    # At 90 s the final pass cannot start before ~8 s (probe + scene cuts +
    # analysis measured), so --cancel-after 3 deterministically lands while
    # the grain stage still runs. FFT3D is on: without a denoiser the analysis
    # would not run at all (section 2) and there would be nothing to cancel.
    $source6 = Join-Path $work 'cancel-src.mp4'
    cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -ss 20 -t 90 -i `"$dv`" -vf scale=1280:720 -c:v libx264 -preset veryfast -crf 14 -pix_fmt yuv420p -an `"$source6`" 2>&1" |
        ForEach-Object { Log "  ffmpeg: $_" }
    $out6 = Join-Path $work 'cancel-grain.webm'
    $job6 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 955,
      "source": "$(& $esc $source6)",
      "output": "$(& $esc $out6)",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 30.0,
        "grain": { "mode": "Table", "table_diff": false, "table_scene_cuts": true, "fgs_multiplier": 1.0 },
        "filters": { "denoise": { "enabled": true } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    $r = Run-Job 'cancel-grain' $job6 '--cancel-after 3'
    Check ($r.code -eq 3 -and $r.text -match 'cancelled=true') 'job ended as cancelled' "exit=$($r.code)"
    Check ($r.text -match 'cancelled during the grain table pre-analysis') 'the cancel stopped it at the grain stage'
    Check (-not (Test-Path $out6)) 'no output written by a cancelled job'
    $left6 = Get-ChildItem $work -Filter '*grain*temp*' -ErrorAction SilentlyContinue
    Check ($null -eq $left6) 'cancelled grain temp files cleaned up' (($left6 | ForEach-Object Name) -join ', ')
    Log ""
}

# ---------------------------------------------------------------------------
# 7. Auto analysis cache: the section-2 job cached its table (same source,
#    same feed, same settings). The identical job again must NOT run the
#    tools - the encoder reads the cached table directly. A multiplier
#    change means a different table and must re-analyse; diff mode never
#    uses the cache.
# ---------------------------------------------------------------------------
Log "## 7. grain analysis cache (auto only)"
if (-not (Test-Path $fft3d)) {
    Skip-Section '7'
} else {
$cachedTables = @(Get-ChildItem $grainCache -Filter 'fgtable-*.tbl' -ErrorAction SilentlyContinue)
Check ($cachedTables.Count -ge 1) 'auto analysis is cached by the FFT3D sections' "dir=$grainCache"
$out7 = Join-Path $work 'fgs-auto-cached.webm'
$job7 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 956,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out7)",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 30.0,
        "grain": { "mode": "Table", "table_diff": false, "table_scene_cuts": true, "fgs_multiplier": 1.0 },
        "filters": { "denoise": { "enabled": true } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'fgs-auto-cached' $job7
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'cached auto encode ok' "exit=$($r.code)"
Check ($r.text -match 'reusing the cached film-grain analysis') 'second auto run reused the cache'
Check ($r.text -notmatch 'detecting scene cuts') 'scene-cut pre-pass skipped'
Check ($r.text -notmatch 'grain table ready') 'SvtFgEssential not run on a cache hit'
Check ($r.text -match '--fgs-table \S+fgtable-[0-9a-f]{16}\.tbl') 'encoder got the cached table directly'
$size7 = (Get-Item $out7 -ErrorAction SilentlyContinue).Length
# Same table bytes and settings. The tolerance is a percentage, not the old
# 64 bytes: with FFT3D in the pipeline the encode is not reproducible frame
# to frame (OpenCL), so only the order of magnitude can be pinned.
Check ([math]::Abs($size7 - $size2) -le [math]::Max(1024, 0.15 * $size2)) 'cached encode matches the fresh one' "cached=$size7 fresh=$size2"
# A different multiplier produces a different table: the grain analysis
# must re-run. What must NOT re-run is the scene-cut detection (0.6.1):
# its list is cached per source, independent of the multiplier. So pin
# the EXACT table-cache line here - the loose 'reusing the cached' also
# matched the cached scene-cut list line and cried "cache hit" wrongly.
$out7b = Join-Path $work 'fgs-auto-mult.webm'
$job7b = $job7.Replace('"fgs_multiplier": 1.0', '"fgs_multiplier": 0.8').Replace((& $esc $out7), (& $esc $out7b))
$r = Run-Job 'fgs-auto-mult' $job7b
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'multiplier-0.8 encode ok' "exit=$($r.code)"
Check ($r.text -notmatch 'reusing the cached film-grain analysis') 'multiplier change did not hit the table cache'
Check ($r.text -match 'reusing the cached scene-cut list') 'multiplier change reused the cached scene-cut list'
Check ($r.text -match '--multiplier 0.8') 're-analysis ran with the new multiplier'
Check ($r.text -match 'grain table ready') 'multiplier change re-ran the grain analysis'
# Diff mode never uses the cache: re-run the section-3 job on a new output.
$out7c = Join-Path $work 'fgs-diff-again.webm'
$job7c = $job3.Replace((& $esc $out3), (& $esc $out7c))
$r = Run-Job 'fgs-diff-again' $job7c
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'diff re-run encode ok' "exit=$($r.code)"
Check ($r.text -notmatch 'reusing the cached') 'diff mode never hits the cache'
Check ($r.text -match 'converting the denoised video') 'diff re-analysed (converted its target again)'
$left7 = Get-ChildItem $work -Filter '*grain*temp*' -ErrorAction SilentlyContinue
Check ($null -eq $left7) 'cache test temp files cleaned up' (($left7 | ForEach-Object Name) -join ', ')
Check ((@(Get-ChildItem $grainCache -Filter '*.tmp-*' -ErrorAction SilentlyContinue)).Count -eq 0) 'no half-written cache entries' ($cachedTables.Name -join ', ')
Log ""
}

# ---------------------------------------------------------------------------
# Summary.
# ---------------------------------------------------------------------------
$pass = $script:lines | Where-Object { $_ -match '\[PASS\]' } | Measure-Object | Select-Object -ExpandProperty Count
Log "==> $pass passed, $($script:failures) failed"
Log "report: $reportPath"
[IO.File]::WriteAllLines($reportPath, $script:lines)
if (-not $Keep) {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
exit $script:failures
