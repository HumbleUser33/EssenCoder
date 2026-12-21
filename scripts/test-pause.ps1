# ============================================================================
# EssenCoder "pause the final encode" end-to-end test.
#
#   .\scripts\test-pause.ps1
#
# What it proves (the Pause button freezes SvtAv1EncApp with
# ntdll!NtSuspendProcess and resumes it - the risks are losing frames,
# corrupting the file, or orphaning a frozen process):
#   0. cargo build first (an exe on disk may be older than the code);
#   1. the plain encode repeated twice: the frame count it writes and its
#      run-to-run size spread - that spread is the tolerance section 2 is
#      measured against (SVT-AV1 is NOT byte-reproducible here, measured);
#   2. a frozen-and-resumed encode reports the freeze, finishes with
#      ok=true, costs about the hold time, writes the same frame count, and
#      its size differs by less than a plain repeat's (the pause changed
#      nothing but the clock);
#   3. Cancel WHILE paused: the app resumes the encoder before killing it
#      ("resuming the frozen encoder before killing it"), the job reports
#      cancelled, no orphan SvtAv1EncApp survives.
# The source is a NOISY 720p clip on purpose (a flat synthetic one encodes at
# 250 fps and the freeze would land after the encoder was gone - measured:
# noisy 20 s 720p = ~7 s), and the freeze is driven by a FRAME FRACTION, not
# a timer, so it lands mid-encode whatever the machine's speed.
# Report -> Test-samples\bench\pause-report.md ; exit code = failures.
# ============================================================================
param([switch]$Keep)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$bench = Join-Path $root 'Test-samples\bench'
if (-not (Test-Path $bench)) { New-Item -ItemType Directory -Path $bench | Out-Null }
$reportPath = Join-Path $bench 'pause-report.md'

$work = Join-Path $bench 'pause-test'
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
function Orphan-Encoders {
    @(Get-Process -Name 'SvtAv1EncApp' -ErrorAction SilentlyContinue)
}
function Frames-Of([string]$path) {
    # The honest "did a frame get lost?" measure: count what the CONTAINER
    # really holds (decoded), independently of the encoder's own words.
    $t = cmd /c "`"$ffprobe`" -v error -select_streams v:0 -count_frames -show_entries stream=nb_read_frames -of csv=p=0 `"$path`" 2>nul"
    $n = @($t | Where-Object { $_ -match '^\d+$' } | Select-Object -First 1)
    if ($n.Count -gt 0) { [long]$n[0] } else { 0 }
}
# One headless run. Extra args carry --pause-at-frac / --pause-hold / --cancel-after.
function Run-Job([string]$name, [string]$jobJson, [string[]]$extraArgs = @()) {
    $jobFile = Join-Path $work "$name.job.json"
    # No BOM: serde_json refuses one (Set-Content -Encoding UTF8 writes it).
    [IO.File]::WriteAllText($jobFile, $jobJson, (New-Object System.Text.UTF8Encoding($false)))
    $out = Join-Path $work "$name.out.txt"
    $args = @('--headless', "`"$jobFile`"") + $extraArgs
    $t0 = Get-Date
    cmd /c "`"$exe`" $($args -join ' ')" 1> $out 2> (Join-Path $work "$name.err.txt")
    $code = $LASTEXITCODE
    $wall = [Math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
    $text = ((Get-Content $out -ErrorAction SilentlyContinue) -join "`n")
    $size = 0
    if ($text -match 'FINAL ok=\w+ cancelled=\w+ size=(\d+) bytes') { $size = [long]$Matches[1] }
    return @{ code = $code; text = $text; size = $size; wall = $wall }
}
function Job-Json([int]$id, [string]$source, [string]$output) {
    $esc = { param($p) $p -replace '\\', '\\' }
    @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": $id,
      "source": "$(& $esc $source)",
      "output": "$(& $esc $output)",
      "settings": { "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 32.0 },
      "state": { "state": "queued" }
    }
  ]
}
"@
}

Log "# EssenCoder pause test - $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Log ""

# ---------------------------------------------------------------------------
# 0. Build gate (the exe on disk is not the code under test until built).
# ---------------------------------------------------------------------------
Log "## 0. build"
cmd /c "cd /d `"$root`" && cargo build 2>&1" | ForEach-Object { Log "  $_" }
Check ($LASTEXITCODE -eq 0) 'cargo build succeeded' "exit=$LASTEXITCODE"
Check (Test-Path $exe) 'EssenCoder.exe exists' $exe
Check (Test-Path $ffmpeg) 'ffmpeg present' $ffmpeg
if ($script:failures -gt 0) {
    Log ""; Log "SETUP FAILED - aborting"; Set-Content -Path $reportPath -Value $script:lines
    exit $script:failures
}

$source = Join-Path $work 'p-src.mp4'
cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -f lavfi -i testsrc2=size=1280x720:duration=20:rate=25 -vf noise=alls=60:allf=t -c:v libx264 -preset veryfast -crf 14 -pix_fmt yuv420p `"$source`" 2>&1" |
    ForEach-Object { Log "  ffmpeg: $_" }
Check ((Test-Path $source) -and ((Get-Item $source).Length -gt 5000000)) '20 s noisy 720p source cut' "size=$([Math]::Round((Get-Item $source).Length / 1MB, 1)) MB"
Log ""

# ---------------------------------------------------------------------------
# 1. Reproducibility baseline: the SAME job twice, no pause.
#    The pause A/B can only claim "nothing changed" if repeating the run
#    changes nothing either - measured first, never assumed.
# ---------------------------------------------------------------------------
Log "## 1. reproducibility baseline (two plain runs)"
$outA = Join-Path $work 'base-a.webm'
$outB = Join-Path $work 'base-b.webm'
$a = Run-Job 'base-a' (Job-Json 981 $source $outA)
$b = Run-Job 'base-b' (Job-Json 982 $source $outB)
Check ($a.code -eq 0 -and $a.text -match 'FINAL ok=true') 'baseline A ok' "exit=$($a.code) size=$($a.size) wall=$($a.wall)s"
Check ($b.code -eq 0 -and $b.text -match 'FINAL ok=true') 'baseline B ok' "exit=$($b.code) size=$($b.size) wall=$($b.wall)s"
$fa = Frames-Of $outA
$fb = Frames-Of $outB
Check ($fa -gt 0 -and $fa -eq $fb) 'both plain runs wrote the full frame count' "A=$fa B=$fb frames"
# Byte-reproducible? Measured here: NO (SVT-AV1's own run-to-run variance,
# the same finding as docs/boost-crf-reuse.md item 17). So section 2 cannot
# gate on a hash - it gates on the FRAME COUNT plus the spread these two
# plain runs show, which is the honest A/B: "the pause changed the file no
# more than simply running the job twice did".
$spread = [Math]::Abs($a.size - $b.size)
# Tolerance for section 2: twice the noise a plain repeat already produces
# (never a made-up number, and never zero for an encoder that is not
# byte-reproducible).
$tol = [Math]::Max(2 * $spread, 1024)
Log "  (info) run-to-run spread of the plain encode: $spread B of $($b.size) B -> section 2 tolerance $tol B"
Check ($fb -gt 0) 'the plain encode wrote a countable file' "$fb frames"
Log ""

# ---------------------------------------------------------------------------
# 2. The pause itself: freeze 30% into the final encode, hold 6 s.
# ---------------------------------------------------------------------------
Log "## 2. one pause during the final encode (--pause-at-frac 0.3 --pause-hold 6)"
$outC = Join-Path $work 'paused-c.webm'
$c = Run-Job 'paused-c' (Job-Json 983 $source $outC) @('--pause-at-frac', '0.3', '--pause-hold', '6')
Check ($c.text -match 'PAUSE suspended=true') 'the encoder was frozen' (($c.text -split "`n" | Where-Object { $_ -match '^PAUSE' }) -join ' | ')
Check ($c.text -match 'PAUSE resumed=true') 'the encoder was resumed again'
Check ($c.code -eq 0 -and $c.text -match 'FINAL ok=true') 'the resumed encode finished ok' "exit=$($c.code) size=$($c.size) wall=$($c.wall)s"
Check (Test-Path $outC) 'the file was written' "size=$((Get-Item $outC -ErrorAction SilentlyContinue).Length) B"
Check ($c.wall -ge ($b.wall + 5)) 'the run really waited for the hold' "paused=$($c.wall)s plain=$($b.wall)s"
$fc = Frames-Of $outC
Check ($fc -eq $fb) 'no frame lost by the freeze' "paused=$fc frames plain=$fb frames"
$delta = [Math]::Abs($c.size - $b.size)
Check ($delta -le $tol) 'the paused file differs no more than a plain repeat does' "difference=$delta B tolerance=$tol B"
Check ($c.text -notmatch 'FAILED') 'the paused run logged no failure'
Log ""

# ---------------------------------------------------------------------------
# 3. Cancel WHILE paused: the resume must come first, no orphan.
#    The hold is 600 s on purpose: only the cancel ends this encode.
# ---------------------------------------------------------------------------
Log "## 3. Cancel while paused (--pause-at-frac 0.2 --cancel-after 6)"
$outD = Join-Path $work 'cancelled-d.webm'
$d = Run-Job 'cancelled-d' (Job-Json 984 $source $outD) @('--pause-at-frac', '0.2', '--pause-hold', '600', '--cancel-after', '6')
Check ($d.text -match 'PAUSE suspended=true') 'the encode was frozen when the cancel fired'
Check ($d.text -match 'resuming the frozen encoder before killing it') 'the cancel resumed the frozen encoder first'
Check ($d.code -eq 3 -or $d.text -match 'cancelled=true') 'the job reports cancelled' "exit=$($d.code)"
Start-Sleep -Seconds 2
$orphans = Orphan-Encoders
Check ($orphans.Count -eq 0) 'no orphan SvtAv1EncApp process survived' ($orphans.Id -join ',')
Log "  (info) partial output after a cancel: $(if (Test-Path $outD) { "$(Get-Item $outD | ForEach-Object { $_.Length }) B" } else { 'none' })"
$left = @(Get-ChildItem $work -Filter '*essencoder*' -ErrorAction SilentlyContinue)
Check ($left.Count -eq 0) 'no temp file left behind'

# ---------------------------------------------------------------------------
# 4. The same pause on a PIPED encode (a filter sends the frames through
#    vspipe): here the freeze also stalls the producer, and the risk is a
#    dead pipe or a lost frame rather than a slow clock.
# ---------------------------------------------------------------------------
Log "## 4. pause during a filtered (vspipe-fed) encode"
$jobPiped = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 985,
      "source": "$(($source -replace '\\', '\\'))",
      "output": "$((Join-Path $work 'piped-e.webm') -replace '\\', '\\')",
      "settings": {
        "speed": "Fast", "container": "WebM", "rate_control": "Crf", "crf": 32.0,
        "filters": { "resize": { "enabled": true, "width": 960, "height": 540, "keep_aspect": false } }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
$outE = Join-Path $work 'piped-e.webm'
$e = Run-Job 'piped-e' $jobPiped @('--pause-at-frac', '0.3', '--pause-hold', '6')
Check ($e.text -match '\[cmd\] final pass feed:') 'the encode really ran through the filter pipeline' (($e.text -split "`n" | Where-Object { $_ -match '\[cmd\] final pass feed' } | Select-Object -First 1))
Check ($e.text -match 'PAUSE suspended=true') 'the piped encoder was frozen'
Check ($e.text -match 'PAUSE resumed=true') 'and resumed again'
Check ($e.code -eq 0 -and $e.text -match 'FINAL ok=true') 'the piped encode finished ok' "exit=$($e.code) wall=$($e.wall)s"
$fe = Frames-Of $outE
Check ($fe -eq $fb) 'the piped freeze lost no frame either' "piped=$fe frames plain=$fb frames"
Check ($e.text -notmatch 'FAILED') 'the piped run logged no failure'

Log ""
Log "## Orphan check (whole run)"
Check ((Orphan-Encoders).Count -eq 0) 'no encoder process at the end'

if (-not $Keep) {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
Log ""
Log "RESULT: $script:failures failure(s)"
Set-Content -Path $reportPath -Value $script:lines
exit $script:failures
