# EssenCoder - zones really apply at the frame boundaries (P4 check).
#
# The encoder prints corrupt frame numbers in its "Zone N: frames X-Y"
# lines - both for a CLI --zones list and for the -c config-file handoff
# (docs/report-zones-2048-crash.md, docs/report-zones-dv-log.md): the
# numbers are a display bug, but it must be PROVEN that the zones still
# take effect at the real frames before trusting a 6 h Auto-Boost run.
#
# Method: a 300-frame synthetic clip, encoded three times at CRF 30:
#   A: no zones                      - reference sizes
#   B: --zones 0,99,20;100,199,45;200,299,20   (CLI)
#   C: the same list in -c zones.cfg           (the app's handoff)
# The PSNR of every encoded frame against the source then shows exactly
# where the quality changed: frames 100..199 must collapse (CRF 45) and
# the transitions must sit at 100 and 200 (+/- 8 frames of encoder
# lookahead slack). B and C must measure the same (the config file is not
# a degraded path). Per-frame PSNR (not IVF packet sizes): the fast build
# also writes 5-byte temporal-delimiter packets into the IVF, which would
# shift a packet-index based measurement.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-zones-apply.ps1
#            -Keep   keep Test-samples\bench\zonesapply for inspection
param([switch]$Keep)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$svt = Join-Path $root 'target\debug\tools\svt-av1\SvtAv1EncApp.exe'
$work = Join-Path $root 'Test-samples\bench\zonesapply'
$fails = 0

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

# Per-frame PSNR (average) against the source, in decode order.
function Get-Psnr([string]$path) {
    $stats = Join-Path $work ('psnr-' + [IO.Path]::GetFileNameWithoutExtension($path) + '.log')
    Remove-Item $stats -Force -ErrorAction SilentlyContinue
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    # Single quotes inside the filter graph: the path may contain spaces
    # and the ffmpeg parser must see them as one value (cmd passes them on).
    # cd first, relative file names: backslashes in a filter-graph path are
    # escape characters for ffmpeg ("No option name near '\Users\...'").
    $leaf = Split-Path -Leaf $path
    $leafRef = Split-Path -Leaf $y4m
    $leafStats = Split-Path -Leaf $stats
    cmd /c "cd /d `"$work`" && `"$ffmpeg`" -hide_banner -loglevel error -i `"$leaf`" -i `"$leafRef`" -lavfi psnr=stats_file=$leafStats -f null -" 1> $null 2> $null
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($code -ne 0) { throw "psnr pass failed on $path (exit $code)" }
    @((Get-Content $stats) | ForEach-Object {
        # Lines read "n:1 mse_avg:... psnr_avg:48.99 ..." (n starts at 1 -
        # order is decode order, index the array from 0, not by n).
        [double]([regex]::Match($_, 'psnr_avg:([0-9.]+)').Groups[1].Value)
    })
}

function Mean([double[]]$a, [int]$from, [int]$to) {
    ($a[$from..$to] | Measure-Object -Average).Average
}

# First frame of a sustained crossing below (dir=-1) / above (dir=1) the
# midpoint of two window levels, searched in [from..to].
function Find-Transition([double[]]$a, [int]$from, [int]$to, [double]$mid, [int]$dir) {
    for ($i = $from; $i -le $to; $i++) {
        $run = $a[$i..([Math]::Min($i + 2, $to))]
        $crossed = if ($dir -lt 0) { ($run | Where-Object { $_ -lt $mid }).Count -eq 3 }
                   else { ($run | Where-Object { $_ -gt $mid }).Count -eq 3 }
        if ($crossed) { return $i }
    }
    return -1
}

Write-Host "== EssenCoder zone application test =="
foreach ($f in @($ffmpeg, $svt)) {
    if (-not (Test-Path $f)) { throw "missing: $f" }
}
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

# --- 300 frames of busy synthetic content -------------------------------
$y4m = Join-Path $work 'base.y4m'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i testsrc2=size=320x240:rate=24:duration=12.5 -pix_fmt yuv420p `"$y4m`""
Check ($LASTEXITCODE -eq 0) '300-frame y4m built' "exit=$LASTEXITCODE"

$zoneList = '0,99,20;100,199,45;200,299,20'
[IO.File]::WriteAllText((Join-Path $work 'zones.cfg'), "Zones $zoneList`n")

# --- three encodes (same flags except the zone handoff) ------------------
# cmd redirection on purpose: the encoder is chatty on stderr, and
# PowerShell turns that into a terminating error under ErrorActionPreference.
function Run-Encode([string]$tag, [string[]]$extra, [string]$log) {
    $out = Join-Path $work "$tag.ivf"
    $logF = Join-Path $work $log
    $cli = "-i `"$y4m`" -b `"$out`" --speed faster --crf 30 --hide-banner 1"
    foreach ($e in $extra) {
        if ($e -match '[ ;"]') { $cli += " `"$e`"" } else { $cli += " $e" }
    }
    # ErrorActionPreference relaxed around the child: PowerShell turns any
    # redirected stderr of a native command into a terminating error, and
    # the encoder is chatty on stderr by design.
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    cmd /c "`"$svt`" $cli" 1> $null 2> $logF
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    Check ($code -eq 0 -and (Test-Path $out)) "$tag encoded" "exit=$code"
}
Write-Host "`n-- encoding A (no zones), B (CLI), C (-c config file)"
Run-Encode 'a' @() 'a.log'
Run-Encode 'b' @('--zones', $zoneList) 'b.log'
Run-Encode 'c' @('-c', (Join-Path $work 'zones.cfg')) 'c.log'
if ($fails) { throw 'an encode failed, aborting' }
Write-Host '-- measuring per-frame PSNR (3 passes)'
$pa = Get-Psnr (Join-Path $work 'a.ivf')
$pb = Get-Psnr (Join-Path $work 'b.ivf')
$pc = Get-Psnr (Join-Path $work 'c.ivf')
Check ($pa.Count -eq 300 -and $pb.Count -eq 300 -and $pc.Count -eq 300) 'per-frame PSNR measured for all 300 frames' "A=$($pa.Count) B=$($pb.Count) C=$($pc.Count)"

$cfgLog = Get-Content (Join-Path $work 'c.log') -Raw
Check ($cfgLog -match 'Parsed 3 zones') 'C: encoder parsed the 3 zones from the config file' ($cfgLog -split "`n" | Select-String 'zones' | Select-Object -First 2 | Out-String)

# --- the low-CRF window must collapse in BOTH zone runs ------------------
# Windows keep 10+ frames away from the boundaries (encoder lookahead).
foreach ($run in @(@('B', $pb), @('C', $pc))) {
    $name = $run[0]; $p = $run[1]
    $w1 = Mean $p 10 89; $w2 = Mean $p 110 189; $w3 = Mean $p 210 289
    $w1a = Mean $pa 10 89; $w2a = Mean $pa 110 189
    ("  {0}: mean PSNR dB  zone1(20)={1:N1}  zone2(45)={2:N1}  zone3(20)={3:N1}  base(30) zone2={4:N1}" -f $name, $w1, $w2, $w3, $w2a) | Write-Host
    Check ($w2 -lt $w1 - 6 -and $w2 -lt $w3 - 6) "$name : the CRF 45 zone sits >= 6 dB under its CRF 20 neighbours" "w2=$w2 w1=$w1 w3=$w3"
    Check ($w1 -gt $w1a + 0.5) "$name : the CRF 20 zone is clearly above the CRF 30 base" "w1=$w1 base=$w1a"
    Check ($w2 -lt $w2a - 2) "$name : the CRF 45 zone is clearly under the CRF 30 base" "w2=$w2 base=$w2a"
    # Boundaries: the crossings must land on 100 and 200 (+/- lookahead slack).
    $mid = ($w1 + $w2) / 2
    $t1 = Find-Transition $p 90 115 $mid -1
    $mid2 = ($w2 + $w3) / 2
    $t2 = Find-Transition $p 190 215 $mid2 1
    Check ([Math]::Abs($t1 - 100) -le 8) "$name : the quality drop is at frame ~100 (measured $t1)" "t1=$t1"
    Check ([Math]::Abs($t2 - 200) -le 8) "$name : the quality rise is at frame ~200 (measured $t2)" "t2=$t2"
}

# B vs C: the config file is not a degraded path (same recipe, same zones).
$lenB = (Get-Item (Join-Path $work 'b.ivf')).Length
$lenC = (Get-Item (Join-Path $work 'c.ivf')).Length
$diff = [Math]::Abs($lenB - $lenC) / [Math]::Max($lenB, 1)
Check ($diff -lt 0.05) 'B and C produced the same file size (config file = CLI)' ("B=$lenB C=$lenC diff={0:P1}" -f $diff)

# Informational: the printed zone numbers (the display bug under study).
Write-Host "`n-- what the encoder PRINTS for the zones (display bug, informational):"
foreach ($log in @('b.log', 'c.log')) {
    (Get-Content (Join-Path $work $log) | Select-String 'Zone \d+: frames') | ForEach-Object { "  {0}: {1}" -f $log, $_.ToString().Trim() } | Write-Host
}

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
Write-Host "`n== Result: $fails failure(s) =="
if ($fails -gt 0) { exit 1 }
