# ============================================================================
# SCD pipe probe (roadmap item 63 follow-up 2) - PURE MEASUREMENT, the app
# is not touched.
#
# Question: could `SvtScdEssential` be fed through the app's VapourSynth
# (LSMAS) y4m pipe instead of its own FFMS2 file input, without changing
# the scene-cut list ONE frame?
#   - File mode rebuilds the FFMS2 index on EVERY run and decodes the movie
#     twice (Tool/SvtScdEssential/svt_scd_tool.c L946-961: CreateIndexer +
#     DoIndexing2, no ReadIndex) - the 4-min silent phase of the 2026-12-18
#     report, per analysis, uncachable.
#   - Pipe mode would share the app's single cached `.lwi` and decode once.
#
# Rule agreed BEFORE measuring: for every source the two lists must be
# identical, frame for frame. One difference -> the idea is dropped as-is
# (the 2026-12-18 rule was "SCD reads the source exactly as the author's
# script"). Speed is recorded but decides nothing on its own.
#
#   .\scripts\probe-scd-pipe.ps1          (all sources)
#   .\scripts\probe-scd-pipe.ps1 -Only Riddick
#
# Report -> Test-samples\bench\scd-pipe-probe.md ; exit code = mismatches.
# Run it on an IDLE machine (the fps numbers are the product).
# ============================================================================
param([string]$Only = '')

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$scd = Join-Path $root 'target\debug\tools\svt-av1-companion\SvtScdEssential.exe'
# Same resolution as the app (vs_probe::vapoursynth_paths): the exe lives
# in the package folder and needs the install root on PATH.
$vsRoot = Join-Path $root 'target\debug\tools\vapoursynth'
$vspipe = Join-Path $vsRoot 'lib\site-packages\vapoursynth\vspipe.exe'
if (-not (Test-Path $scd)) { Write-Error "missing $scd"; exit 1 }
if (-not (Test-Path $vspipe)) { Write-Error "missing $vspipe"; exit 1 }
$env:PATH = "$vsRoot;$env:PATH"

$work = Join-Path $root 'Test-samples\bench\scd-probe'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null
$reportPath = Join-Path $root 'Test-samples\bench\scd-pipe-probe.md'

# Real films of varied size/format (frame counts 2026-12-19, ffprobe):
# 10-bit HEVC everywhere; DV, HDR10+ and SDR all present.
$sources = @(
    'Cyrano-ORIG.mkv',       # 1792x1080  4908 frames
    'Endgame-ORIG.mkv',      # 3840x2160  1732 frames (DV P5)
    'See-ORIG.mkv',          # 2880x2160  1920 frames
    'Ghostbusters-ORIG.mkv', # 3840x1606  1750 frames
    'Riddick-ORIG.mkv'       # 3840x2160  1507 frames (DV P7)
)

# The tool's own per-frame line (SVT_SCD_PROGRESS=1): `N/M  F.FF fps ...`
$progressRe = '\b(\d+)/(\d+|\?)\s+([0-9.]+) fps'

function Get-Cuts([string]$cfgPath) {
    # One line: "ForceKeyFrames : 0f,161f,322f,..."
    if (-not (Test-Path $cfgPath)) { return $null }
    $text = (Get-Content $cfgPath -Raw).Trim()
    $m = [regex]::Match($text, 'ForceKeyFrames\s*:\s*(.*)$')
    if (-not $m.Success) { return $null }
    , @($m.Groups[1].Value.Trim() -split ',' | ForEach-Object { $_.Trim() })
}

function Get-LastFps([string]$errPath) {
    if (-not (Test-Path $errPath)) { return 'n/a' }
    $m = Select-String -Path $errPath -Pattern $progressRe -AllMatches |
        Select-Object -Last 1
    if ($m) { return $m.Matches[0].Groups[3].Value } else { return 'n/a' }
}

$rows = @()
$mismatches = 0
$log = @(
    '# SCD file-input vs LSMAS-pipe probe (2026-12-19)',
    '',
    'Rule (agreed before measuring): the cut lists must be **identical**.',
    'File mode = the author''s script path (FFMS2). Pipe mode = the app''s',
    'planned path (`vspipe -c y4m <raw LSMAS script> - | SvtScdEssential -`).',
    '',
    '| Source | File mode | Pipe mode | Cuts file | Cuts pipe | Lists identical |',
    '|---|---|---|---|---|---|'
    )
foreach ($name in $sources) {
    if ($Only -and $name -notlike "*$Only*") { continue }
    $src = Join-Path $root "Test-samples\$name"
    if (-not (Test-Path $src)) { $log += "| $name | - | SKIP | SKIP | - | - | source missing |"; continue }
    Write-Host "== $name"

    # --- Mode A: file input (what the app does today) ----------------------
    $cfgA = Join-Path $work ("{0}.file.cfg" -f $name)
    $errA = Join-Path $work ("{0}.file.err.txt" -f $name)
    $env:SVT_SCD_PROGRESS = '1'
    $tA = Measure-Command {
        cmd /c "`"$scd`" `"$src`" `"$cfgA`" 1> NUL 2> `"$errA`""
    }
    if ($LASTEXITCODE -ne 0) { Write-Error "file mode failed for $name (exit $LASTEXITCODE) - see $errA" }

    # --- Mode B: y4m pipe from the app's VapourSynth (no filter at all) ----
    # `cachedir` keeps the .lwi OUT of the user's movie folder (same rule as
    # the app's index cache, roadmap item 21).
    $vpy = Join-Path $work ("{0}.probe.vpy" -f $name)
    @(
        'import vapoursynth as vs'
        'core = vs.core'
        "clip = core.lsmas.LWLibavSource(source=r'$src', cachedir=r'$work')"
        'clip.set_output()'
    ) | Set-Content -Path $vpy -Encoding UTF8
    $cfgB = Join-Path $work ("{0}.pipe.cfg" -f $name)
    $errBv = Join-Path $work ("{0}.pipe.vspipe.err.txt" -f $name)
    $errB = Join-Path $work ("{0}.pipe.err.txt" -f $name)
    $tB = Measure-Command {
        cmd /c "`"$vspipe`" -c y4m `"$vpy`" - 2> `"$errBv`" | `"$scd`" - `"$cfgB`" 1> NUL 2> `"$errB`""
    }
    if ($LASTEXITCODE -ne 0) { Write-Error "pipe mode failed for $name (exit $LASTEXITCODE) - see $errB" }

    # --- Compare -------------------------------------------------------------
    $cutsA = Get-Cuts $cfgA
    $cutsB = Get-Cuts $cfgB
    if ($null -eq $cutsA -or $null -eq $cutsB) {
        $same = $false; $mismatches++
        $verdict = 'FAILED (unreadable list)'
    } elseif ($cutsA.Count -ne $cutsB.Count) {
        $same = $false; $mismatches++
        $verdict = "**NO** (count)"
    } else {
        $diff = 0
        for ($i = 0; $i -lt $cutsA.Count; $i++) { if ($cutsA[$i] -ne $cutsB[$i]) { $diff++ } }
        if ($diff -gt 0) { $mismatches++; $verdict = "**NO** ($diff frames)" } else { $verdict = 'YES' }
        $same = $diff -eq 0
    }
    Write-Host ("   file {0:N1}s | pipe {1:N1}s | cuts {2} vs {3} | {4}" -f `
        $tA.TotalSeconds, $tB.TotalSeconds, @($cutsA).Count, @($cutsB).Count, $verdict)
    $rows += ('| {0} | {1:N1} s ({2} fps) | {3:N1} s ({4} fps) | {5} | {6} | {7} |' -f `
        $name, $tA.TotalSeconds, (Get-LastFps $errA), $tB.TotalSeconds, (Get-LastFps $errB),
        @($cutsA).Count, @($cutsB).Count, $verdict)
}
$log += $rows
$log += @('', "Mismatches: $mismatches", '')
$log += 'Note: file-mode wall time includes its silent FFMS2 index (the'
$log += 'double decode); pipe-mode wall time includes vspipe startup and the'
$log += 'shared .lwi (cold on the first run of each source, warm afterwards -'
$log += 're-run the script to read the warm number, which is what the app sees).'
Set-Content -Path $reportPath -Value $log -Encoding UTF8
Write-Host "report -> $reportPath"
exit $mismatches
