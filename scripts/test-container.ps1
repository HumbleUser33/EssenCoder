# ============================================================================
# EssenCoder container / output-name end-to-end test (fast, self-contained).
#
#   .\scripts\test-container.ps1
#
# The bug this locks down: an MKV job whose output path still ended in
# `.webm` (left over from another session or typed by hand) silently wrote
# a WebM file. The container choice must win over the file name at every
# entry point:
#   1. MKV job pointed at a stale `.webm` name -> the log reports the fit,
#      guard.mkv is a real Matroska file holding the copied source audio,
#      guard.webm does not exist, no temp leftovers;
#   2. MKV job with a correct `.mkv` name -> written as-is, no fit logged;
#   3. WebM job -> written as-is as a WebM, no fit logged.
# Report -> Test-samples\bench\container-report.md ; exit code = failures.
# ============================================================================
param([switch]$Keep)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$bench = Join-Path $root 'Test-samples\bench'
if (-not (Test-Path $bench)) { New-Item -ItemType Directory -Path $bench | Out-Null }
$reportPath = Join-Path $bench 'container-report.md'

$work = Join-Path $bench 'container-test'
if (Test-Path $work) { Remove-Item $work -Recurse -Force }
New-Item -ItemType Directory -Force -Path $work | Out-Null

$script:failures = 0
$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }
function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if (-not $ok) { $script:failures++ }
    $tag = if ($ok) { 'PASS' } else { 'FAIL' }
    if ($detail) { Log "- [$tag] $name :: $detail" } else { Log "- [$tag] $name" }
}
function Doc-Type([string]$path) {
    # ffprobe reports "matroska,webm" for BOTH containers (one demuxer):
    # the real difference is the EBML DOCTYPE string in the header, so
    # read the first bytes and look for it directly.
    $bytes = [IO.File]::ReadAllBytes($path)
    $head = [Text.Encoding]::ASCII.GetString($bytes, 0, [Math]::Min(4096, $bytes.Length))
    if ($head -match 'webm') { return 'webm' }
    if ($head -match 'matroska') { return 'matroska' }
    return 'unknown'
}
function Has-Audio([string]$path) {
    $t = cmd /c "`"$ffprobe`" -v error -show_entries stream=codec_type -of csv=p=0 `"$path`" 2>nul"
    (@($t | Where-Object { $_ -match 'audio' }).Count -gt 0)
}
function Run-Job([string]$name, [string]$jobJson) {
    $jobFile = Join-Path $work "$name.job.json"
    [IO.File]::WriteAllText($jobFile, $jobJson, (New-Object System.Text.UTF8Encoding($false)))
    $out = Join-Path $work "$name.out.txt"
    cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $out 2> (Join-Path $work "$name.err.txt")
    $code = $LASTEXITCODE
    $text = ((Get-Content $out -ErrorAction SilentlyContinue) -join "`n")
    return @{ code = $code; text = $text }
}

Log "# EssenCoder container test - $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Log ""

Check (Test-Path $exe) 'EssenCoder.exe built (run cargo build first!)' $exe
Check (Test-Path $ffmpeg) 'ffmpeg present' $ffmpeg

# Source: 2 s of testsrc2 WITH an AAC track - the MKV path must copy it,
# which is what makes this a container test and not just a rename test.
$source = Join-Path $work 'ct-src.mp4'
cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -f lavfi -i testsrc2=size=320x240:duration=2:rate=24 -f lavfi -i sine=frequency=440:duration=2 -c:v libx264 -preset veryfast -crf 12 -pix_fmt yuv420p -c:a aac -shortest `"$source`" 2>&1" |
    ForEach-Object { Log "  ffmpeg: $_" }
Check ((Test-Path $source) -and ((Get-Item $source).Length -gt 5000)) '2 s audio+video source cut'
Log ""

$esc = { param($p) $p -replace '\\', '\\' }

# ---------------------------------------------------------------------------
# 1. The regression: MKV container, stale `.webm` output name.
# ---------------------------------------------------------------------------
Log "## 1. MKV job pointed at a stale .webm name"
$out1 = Join-Path $work 'guard.webm'
$job1 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 970,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out1)",
      "settings": { "speed": "Fast", "container": "Mkv", "rate_control": "Crf", "crf": 32.0 },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'guard' $job1
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'guard encode ok' "exit=$($r.code)"
Check ($r.text -match 'fitted to the MKV container') 'the rename is reported'
$mkv1 = [IO.Path]::ChangeExtension($out1, '.mkv')
Check (Test-Path $mkv1) 'guard.mkv written' "size=$((Get-Item $mkv1 -ErrorAction SilentlyContinue).Length) B"
Check (-not (Test-Path $out1)) 'no guard.webm exists'
Check ((Doc-Type $mkv1) -eq 'matroska') 'guard.mkv really is Matroska' (Doc-Type $mkv1)
Check (Has-Audio $mkv1) 'the source audio was copied into guard.mkv'
Check ($r.text -match 'muxing audio/subtitle tracks') 'the remux step ran'
$left = @(Get-ChildItem $work -Filter 'guard.mux-temp*' -ErrorAction SilentlyContinue)
Check ($left.Count -eq 0) 'mux temp cleaned up'
Log ""

# ---------------------------------------------------------------------------
# 2. MKV container with a correct .mkv name: untouched, no fit message.
# ---------------------------------------------------------------------------
Log "## 2. MKV job with a correct .mkv name"
$out2 = Join-Path $work 'plain.mkv'
$job2 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 971,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out2)",
      "settings": { "speed": "Fast", "container": "Mkv", "rate_control": "Crf", "crf": 32.0 },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'plain-mkv' $job2
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'mkv encode ok' "exit=$($r.code)"
Check ($r.text -notmatch 'fitted') 'no fit message for an already-correct name'
Check (Test-Path $out2) 'plain.mkv written'
Check ((Doc-Type $out2) -eq 'matroska') 'plain.mkv really is Matroska' (Doc-Type $out2)
Log ""

# ---------------------------------------------------------------------------
# 3. WebM container: still a direct WebM, untouched.
# ---------------------------------------------------------------------------
Log "## 3. WebM job (control)"
$out3 = Join-Path $work 'plain.webm'
$job3 = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 972,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $out3)",
      "settings": { "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 32.0 },
      "state": { "state": "queued" }
    }
  ]
}
"@
$r = Run-Job 'plain-webm' $job3
Check ($r.code -eq 0 -and $r.text -match 'FINAL ok=true') 'webm encode ok' "exit=$($r.code)"
Check ($r.text -notmatch 'fitted') 'no fit message for a matching WebM name'
Check (Test-Path $out3) 'plain.webm written'
Check ((Doc-Type $out3) -eq 'webm') 'plain.webm really is WebM' (Doc-Type $out3)
Log ""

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
