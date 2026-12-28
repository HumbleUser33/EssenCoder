# ============================================================================
# EssenCoder standalone HDR-metadata extraction test (HDR page button).
#
#   .\scripts\test-hdr-extract.ps1
#
# Locks down the "Extract HDR metadata" pass (item 78 f, v0.9.0), driven
# headless through `--extract-hdr <source>`:
#   1. a COLD run on the MP4 hybrid writes BOTH layers into data/hdrcache
#      and pays the ffmpeg Annex-B detour first (the MP4 contract);
#   2. a WARM run reuses the cached extractions and starts NO tool and NO
#      stream copy (the cache makes the next encode warm too - same files);
#   3. temp hygiene: no pass-* folder with files survives a finished run;
#   4. a dead process's pass folder is swept on the next start;
#   5. a static-HDR10 source is refused with exit 2 (no layer to extract);
#   6. a DV P5 Matroska source extracts directly (no detour) and says so.
# Report -> Test-samples\bench\hdr-extract-report.md ; exit code = failures.
# ============================================================================
param([switch]$Keep)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$bench = Join-Path $root 'Test-samples\bench'
if (-not (Test-Path $bench)) { New-Item -ItemType Directory -Path $bench | Out-Null }
$reportPath = Join-Path $bench 'hdr-extract-report.md'

$work = Join-Path $bench 'hdr-extract-test'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null

$data = Join-Path $root 'target\debug\data'
$hdrcache = Join-Path $data 'hdrcache'
$passRoot = Join-Path $data 'hdr-extract'
$mp4 = Join-Path $root 'Test-samples\See-HDR10plus.mp4'
$static = Join-Path $root 'Test-samples\Hope-HDR10-10s.mkv'
$p5 = Join-Path $root 'Test-samples\Endgame-ORIG.mkv'

$script:failures = 0
$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }
function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if (-not $ok) { $script:failures++ }
    $tag = if ($ok) { 'PASS' } else { 'FAIL' }
    if ($detail) { Log "- [$tag] $name :: $detail" } else { Log "- [$tag] $name" }
}
function Run-Extract([string]$name, [string]$source) {
    $out = Join-Path $work "$name.out.txt"
    $errf = Join-Path $work "$name.err.txt"
    # Redirects INSIDE the cmd string (a PowerShell-side 2> turns a
    # legitimate stderr line - like the exit-2 refusal - into a terminating
    # error under $ErrorActionPreference = 'Stop' - the 2026-12-19 trap).
    cmd /c "`"$exe`" --extract-hdr `"$source`" 1> `"$out`" 2> `"$errf`""
    @{
        code = $LASTEXITCODE
        text = (((Get-Content $out -ErrorAction SilentlyContinue) -join "`n") + "`n" +
                ((Get-Content $errf -ErrorAction SilentlyContinue) -join "`n"))
    }
}

Log "# EssenCoder HDR-extract pass test - $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Log ""

# 0. Build gate (a script must never test yesterday's binary - 2026-12-17).
cmd /c "cargo build 2>&1" 1> (Join-Path $work 'build.txt') 2>&1
Check ($LASTEXITCODE -eq 0) 'cargo build' "exit=$LASTEXITCODE"
Check (Test-Path $exe) 'EssenCoder.exe' $exe
Check (Test-Path $mp4) 'See-HDR10plus.mp4 sample' $mp4
Check (Test-Path $static) 'Hope-HDR10-10s.mkv sample' $static
Check (Test-Path $p5) 'Endgame-ORIG.mkv sample' $p5

# The script owns the DEV metadata cache: start cold so the checks measure
# the extraction itself, not a run from a previous day.
if (Test-Path $hdrcache) { Remove-Item $hdrcache\* -Recurse -Force }

# 1. Cold run on the MP4 hybrid: detour + both tools, both layers cached.
$cold = Run-Extract 'cold' $mp4
Check ($cold.code -eq 0) 'cold exit 0' "code=$($cold.code)"
Check ($cold.text -match 'copying the video stream to an Annex-B bitstream') 'cold: Annex-B detour'
Check ($cold.text -match 'dovi_tool extract-rpu') 'cold: dovi_tool ran'
Check ($cold.text -match 'hdr10plus_tool extract') 'cold: hdr10plus_tool ran'
Check ($cold.text -match 'HDREX dovi \S+hdrcache[^\r\n]*\.rpu') 'cold: HDREX dovi <cache path>'
Check ($cold.text -match 'HDREX hdr10plus \S+hdrcache[^\r\n]*\.json') 'cold: HDREX hdr10plus <cache path>'
$doviFiles = @(Get-ChildItem $hdrcache -Filter 'dovi-*.rpu' -ErrorAction SilentlyContinue)
$h10pFiles = @(Get-ChildItem $hdrcache -Filter 'hdr10plus-*.json' -ErrorAction SilentlyContinue)
Check ($doviFiles.Count -ge 1) 'cold: RPU on disk in hdrcache' "$($doviFiles.Count) file(s)"
Check ($h10pFiles.Count -ge 1) 'cold: JSON on disk in hdrcache' "$($h10pFiles.Count) file(s)"

# 2. Warm run: every layer from the cache - no tool, no stream copy.
$warm = Run-Extract 'warm' $mp4
Check ($warm.code -eq 0) 'warm exit 0' "code=$($warm.code)"
Check ($warm.text -match 'reusing the cached dovi_tool extraction') 'warm: DV layer cached'
Check ($warm.text -match 'reusing the cached hdr10plus_tool extraction') 'warm: HDR10+ layer cached'
Check ($warm.text -notmatch 'Annex-B') 'warm: no stream copy on a cache hit'
Check ($warm.text -notmatch 'extract-rpu') 'warm: dovi_tool not run again'

# 3. Temp hygiene: no pass-* folder with files after finished runs.
$leftover = @(Get-ChildItem $passRoot -Recurse -File -ErrorAction SilentlyContinue)
Check ($leftover.Count -eq 0) 'no temp files left' "count=$($leftover.Count)"

# 4. A dead process's pass folder (name = pass-<pid>-<seq>, pid 999999 is
#    not alive) is swept when the next pass starts - the killed-app cleanup.
$dead = Join-Path $passRoot 'pass-999999-0'
New-Item -ItemType Directory -Force -Path $dead | Out-Null
Set-Content -Path (Join-Path $dead 'out.dvannexb-temp.hevc') -Value 'partial' -NoNewline
$sweep = Run-Extract 'sweep' $mp4
Check ($sweep.code -eq 0) 'sweep run exit 0' "code=$($sweep.code)"
Check (-not (Test-Path $dead)) 'dead-pid pass folder swept on start'

# 5. A static-HDR10 source: nothing to extract, an honest refusal.
$none = Run-Extract 'static' $static
Check ($none.code -eq 2) 'static HDR10 refused (exit 2)' "code=$($none.code)"
Check ($none.text -match 'no Dolby Vision or HDR10\+ metadata') 'static: honest reason'

# 6. DV P5 Matroska: direct extraction (mkv, no detour), profile logged.
$dvp5 = Run-Extract 'dvp5' $p5
Check ($dvp5.code -eq 0) 'DV P5 exit 0' "code=$($dvp5.code)"
Check ($dvp5.text -match 'profile 5') 'DV P5: profile detected'
Check ($dvp5.text -notmatch 'Annex-B') 'DV P5: mkv needs no detour'
Check ($dvp5.text -match 'HDREX dovi \S+\.rpu') 'DV P5: RPU cached'

if (-not $Keep) {
    # Keep the cache files the runs produced (they warm a later real encode)
    # but drop the report work folder's process outputs.
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
Log ""
Log "FAILURES: $script:failures"
Set-Content -Path $reportPath -Value ($script:lines -join "`n") -Encoding UTF8
exit $script:failures
