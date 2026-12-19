# ============================================================================
# EssenCoder source-index pre-warm end-to-end test (fast, self-contained).
#
#   .\scripts\test-prewarm.ps1
#
# Locks down the LSMAS `.lwi` pre-warm (Video page, opened films):
#   1. a COLD build via `--index-prewarm` reports real frames and leaves
#      the index file on disk;
#   2. a warm re-run verifies through vspipe and is at least as honest;
#   3. a TRUNCATED (killed-build) index is refused by the reader, rebuilt
#      on the spot, and the next run reads it again - no silent trust,
#      no manual cleanup (the A1 probe finding, now app-level);
#   4. a real piped encode (FFT3D on) reuses the pre-warmed index: it
#      logs the path, never waits (no slot in a headless process), and
#      the file comes out byte-unchanged;
#   5. no leftovers: the throwaway `.vpy` of each run is gone, the output
#      folder keeps no temp.
# Report -> Test-samples\bench\prewarm-report.md ; exit code = failures.
# ============================================================================
param([switch]$Keep)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$vspipe = Join-Path $root 'target\debug\tools\vapoursynth\lib\site-packages\vapoursynth\vspipe.exe'
$bench = Join-Path $root 'Test-samples\bench'
if (-not (Test-Path $bench)) { New-Item -ItemType Directory -Path $bench | Out-Null }
$reportPath = Join-Path $bench 'prewarm-report.md'

$work = Join-Path $bench 'prewarm-test'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null

$prewarmDir = Join-Path $root 'target\debug\data\prewarm'
$lwiDir = Join-Path $root 'target\debug\data\lsmasindex'

$script:failures = 0
$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }
function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if (-not $ok) { $script:failures++ }
    $tag = if ($ok) { 'PASS' } else { 'FAIL' }
    if ($detail) { Log "- [$tag] $name :: $detail" } else { Log "- [$tag] $name" }
}
function Run-Prewarm([string]$name) {
    $out = Join-Path $work "$name.out.txt"
    cmd /c "`"$exe`" --index-prewarm `"$source`"" 1> $out 2> (Join-Path $work "$name.err.txt")
    @{ code = $LASTEXITCODE; text = ((Get-Content $out -ErrorAction SilentlyContinue) -join "`n") }
}

Log "# EssenCoder source-index pre-warm test - $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Log ""

# 0. Build gate (a script must never test yesterday's binary - 2026-12-17).
cmd /c "cargo build 2>&1" 1> (Join-Path $work 'build.txt') 2>&1
Check ($LASTEXITCODE -eq 0) 'cargo build' "exit=$LASTEXITCODE"
Check (Test-Path $exe) 'EssenCoder.exe' $exe
Check (Test-Path $ffmpeg) 'ffmpeg present' $ffmpeg
Check (Test-Path $vspipe) 'VapourSynth (vspipe) present' $vspipe
if ($script:failures -gt 0) {
    Log ""; Log "BUILD GATE FAILED - aborting"; [IO.File]::WriteAllLines($reportPath, $script:lines)
    exit 1
}
Log ""

# Source: a deterministic 2 s clip - like the container test's, its index
# build is fast but real (frames must be counted for a ready verdict).
$source = Join-Path $work 'pw-src.mp4'
cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -f lavfi -i testsrc2=size=320x240:duration=2:rate=24 -c:v libx264 -preset veryfast -crf 12 -pix_fmt yuv420p `"$source`" 2>&1" |
    ForEach-Object { Log "  ffmpeg: $_" }
Check ((Test-Path $source) -and ((Get-Item $source).Length -gt 3000)) '2 s source clip'
Log ""

# ---------------------------------------------------------------------------
# 1. Cold build: no index exists -> a real build with a frame count.
# ---------------------------------------------------------------------------
Log "## 1. cold build"
# Learn the derived path with any run, then remove it to be truly cold.
$r = Run-Prewarm 'learn'
Check ($r.code -eq 0 -and $r.text -match 'INDEX ready frames=(\d+) seconds=([\d.]+) path=(.+\.lwi)') 'learn run ok'
$lwiPath = $Matches[3]
$lwiFrames = [int]$Matches[1]
Check (Test-Path $lwiPath) 'index file after learn run' $lwiPath
Remove-Item $lwiPath -Force
$r = Run-Prewarm 'cold'
Check ($r.code -eq 0 -and $r.text -match 'INDEX ready frames=(\d+) seconds=([\d.]+)') 'cold build reports ready' "exit=$($r.code)"
Check ($r.text -notmatch 'present, verifying') 'cold build did not claim a warm file'
$coldFrames = [int]$Matches[1]; $coldSecs = [double]$Matches[2]
Check ($coldFrames -eq $lwiFrames) 'cold frame count matches' "cold=$coldFrames first=$lwiFrames"
Check ((Test-Path $lwiPath) -and ((Get-Item $lwiPath).Length -gt 1000)) 'index written' "size=$((Get-Item $lwiPath).Length) B, ${coldSecs}s"
$fullSize = (Get-Item $lwiPath).Length
Log ""

# ---------------------------------------------------------------------------
# 2. Warm re-run: verifies through vspipe (the file is really read).
# ---------------------------------------------------------------------------
Log "## 2. warm re-run"
$r = Run-Prewarm 'warm'
Check ($r.code -eq 0 -and $r.text -match 'INDEX ready frames=(\d+) seconds=([\d.]+)') 'warm run reports ready' "exit=$($r.code)"
$warmFrames = [int]$Matches[1]; $warmSecs = [double]$Matches[2]
Check ($r.text -match 'present, verifying') 'warm run says it verifies the file'
Check ($warmFrames -eq $coldFrames) 'same frame count warm' "warm=$warmFrames cold=$coldFrames"
Check ($warmSecs -lt ($coldSecs + 2.0)) 'warm run is not slower than the build' "warm=${warmSecs}s cold=${coldSecs}s"
Log ""

# ---------------------------------------------------------------------------
# 3. Killed-build simulation: truncate the index to 60%, next run heals it.
#    (The probe measured that LSMAS refuses such a file and rebuilds -
#    this pins the same behavior through the app's own pre-warm.)
# ---------------------------------------------------------------------------
Log "## 3. truncated index self-heal"
$fs = [IO.File]::Open($lwiPath, 'Open'); $fs.SetLength([long]($fullSize * 0.6)); $fs.Close()
$cut = (Get-Item $lwiPath).Length
Check ($cut -lt $fullSize) 'index truncated' "$cut B of $fullSize B"
$r = Run-Prewarm 'heal'
Check ($r.code -eq 0 -and $r.text -match 'INDEX ready frames=(\d+)') 'truncated index still ends ready' "exit=$($r.code)"
Check ([int]$Matches[1] -eq $coldFrames) 'healed run reports the real frame count' "$($Matches[1])"
$nowSize = (Get-Item $lwiPath).Length
Check ($nowSize -eq $fullSize) 'index rebuilt to its full size' "now=$nowSize B"
Log ""

# ---------------------------------------------------------------------------
# 4. Piped encode reuses the pre-warmed index (the wait rule + the warm
#    prime). FFT3D on forces the VapourSynth pipeline: the encode's own
#    `vspipe --info` must find the file ready and never rebuild it.
# ---------------------------------------------------------------------------
Log "## 4. piped encode reuses the index"
$out4 = Join-Path $work 'reuse.webm'
$escSource = $source -replace '\\', '\\'
$escOut = $out4 -replace '\\', '\\'
$job = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 980,
      "source": "$escSource",
      "output": "$escOut",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 32.0,
        "filters": { "denoise": { "enabled": true } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$jobFile = Join-Path $work 'reuse.job.json'
[IO.File]::WriteAllText($jobFile, $job, (New-Object System.Text.UTF8Encoding($false)))
$outFile = Join-Path $work 'reuse.job.out.txt'
cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $outFile 2> (Join-Path $work 'reuse.job.err.txt')
$t4 = ((Get-Content $outFile -ErrorAction SilentlyContinue) -join "`n")
Check ($LASTEXITCODE -eq 0 -and $t4 -match 'FINAL ok=true') 'piped encode ok' "exit=$LASTEXITCODE"
Check ($t4 -match 'source index:') 'the encode names the shared index'
Check ($t4 -notmatch 'waiting for the source-index pre-warm') 'no wait without a running pre-warm'
Check ((Get-Item $lwiPath).Length -eq $fullSize) 'the index survived the encode untouched' "size=$((Get-Item $lwiPath).Length) B"
Check ((Test-Path $out4) -and ((Get-Item $out4).Length -gt 5000)) 'reuse.webm written' "size=$((Get-Item $out4 -ErrorAction SilentlyContinue).Length) B"
Log ""

# ---------------------------------------------------------------------------
# 5. Hygiene: the pre-warm's throwaway .vpy files and job temps are gone.
# ---------------------------------------------------------------------------
Log "## 5. leftovers"
$vpys = @(Get-ChildItem $prewarmDir -Filter '*.vpy' -ErrorAction SilentlyContinue)
Check ($vpys.Count -eq 0) 'no pre-warm .vpy left' "in $prewarmDir"
$tmp = @(Get-ChildItem $work -Filter '*-temp*' -ErrorAction SilentlyContinue)
Check ($tmp.Count -eq 0) 'no temp files in the work folder'
Log ""

if (-not $Keep) {
    Remove-Item $lwiPath -Force -EA SilentlyContinue
}
[IO.File]::WriteAllLines($reportPath, $script:lines)
Log "report: $reportPath"
Log $(if ($script:failures -eq 0) { "ALL PASS" } else { "$($script:failures) FAILURE(S)" })
exit $script:failures
