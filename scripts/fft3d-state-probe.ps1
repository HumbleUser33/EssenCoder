# FFT3D driver-state probe (docs/fft3dneocl-diagnostic.md).
#
# Decides whether the machine is in the "fresh" state (~63-65 fps on this
# chain, right after boot or long deep idle) or the "aged" state the driver
# settles into (~30-34 fps), and shows that the aged cap is per-process:
# N concurrent workers still each run ~30 fps (~N x 30 aggregate).
#
# IMPORTANT: vspipe stdout is redirected to NUL through cmd. Piping y4m
# through PowerShell (`| Out-Null`) is a slow consumer that caps aggregate
# throughput around ~59 fps - it skewed the 2026-12-07 scaling numbers.
#
# Usage:  .\scripts\fft3d-state-probe.ps1 [-Frames 300] [-Workers 4]
param(
  [int]$Frames = 300,
  [int]$Workers = 4
)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$vs = "target\debug\tools\vapoursynth"
$env:PATH = "$vs;$env:PATH"
$vsp = "$vs\lib\site-packages\vapoursynth\vspipe.exe"
$tmp = "$env:TEMP\opencode"
New-Item -ItemType Directory -Path $tmp -Force | Out-Null
$src = Join-Path $root 'Test-samples\Riddick-ORIG.mkv'

$vpy = Join-Path $tmp 'fft3dbase.vpy'
[IO.File]::WriteAllText($vpy, @"
import vapoursynth as vs

core = vs.core
clip = core.lsmas.LWLibavSource(source=r'__SRC__')
clip = core.std.Crop(clip, left=0, top=280, right=0, bottom=280)
clip = core.fft3dneocl.FFT3D(clip, bt=5, sharpen=0.3)
clip = core.resize.Spline36(clip, width=1920, height=800)
clip.set_output()
"@.Replace('__SRC__', $src))

# Run vspipe on frames [s..e] (stdout to NUL) while sampling GPU state and
# the vspipe processes' dedicated/shared VRAM counters every second.
# Returns the fps vspipe itself printed, plus the sample summary.
function Invoke-Probe([int]$s, [int]$e, [string]$tag) {
  $err = "$tmp\state-probe-$tag.err.txt"
  $cmd = Start-Process cmd -WindowStyle Hidden -PassThru -ArgumentList `
    "/c `"`"$vsp`" -s $s -e $e -c y4m `"$vpy`" - 1>nul 2>`"$err`"`""
  $utils = @(); $clks = @(); $vrams = @(); $thr = @{}; $ded = 0; $shr = 0
  while (-not $cmd.WaitForExit(1000)) {
    $q = nvidia-smi --query-gpu=utilization.gpu,clocks.sm,memory.used,clocks_throttle_reasons.active --format=csv,noheader,nounits
    if ($q) {
      $a = ($q -split ',').Trim()
      $utils += [double]$a[0]; $clks += [double]$a[1]; $vrams += [double]$a[2]; $thr[$a[3]] = 1
    }
    $dedNow = 0; $shrNow = 0
    foreach ($id in @(Get-Process vspipe -EA SilentlyContinue | ForEach-Object Id)) {
      $g = @(Get-Counter "\GPU Process Memory(pid_${id}_*)\Shared Usage","\GPU Process Memory(pid_${id}_*)\Dedicated Usage" -EA SilentlyContinue).CounterSamples
      $dedNow += ($g | Where-Object Path -match 'dedicated' | Measure-Object CookedValue -Sum).Sum
      $shrNow += ($g | Where-Object Path -match 'shared' | Measure-Object CookedValue -Sum).Sum
    }
    $ded = [math]::Max($ded, [math]::Round($dedNow / 1MB))
    $shr = [math]::Max($shr, [math]::Round($shrNow / 1MB))
  }
  $fps = $null
  $line = (Select-String -Path $err -Pattern 'Output \d+ frames in [\d.]+ seconds \(([\d.]+) fps\)').Line
  if ($line) { $fps = [double]::Parse([regex]::Match($line, '\(([\d.]+) fps\)').Groups[1].Value, [Globalization.CultureInfo]::InvariantCulture) }
  $utilMean = if ($utils) { [math]::Round(($utils | Measure-Object -Average).Average) } else { '?' }
  $clkRange = if ($clks) { "$($clks | Measure-Object -Minimum | ForEach-Object Minimum)/$($clks | Measure-Object -Maximum | ForEach-Object Maximum)" } else { '?' }
  $vramMax = if ($vrams) { [math]::Round(($vrams | Measure-Object -Maximum).Maximum) } else { '?' }
  [pscustomobject]@{
    tag = $tag; fps = $fps; utilMean = $utilMean; clk = $clkRange
    vramMax = $vramMax; dedMiB = $ded; shrMiB = $shr; throttle = ($thr.Keys | Sort-Object) -join '/'
  }
}

"clip: $src  frames: $Frames  (chain: crop 3840x1600 -> FFT3D bt=5 -> Spline36 1920x800)"
""
"## 1. three single probes back-to-back (2 s apart)"
$singles = @()
foreach ($run in 1..3) {
  $r = Invoke-Probe 0 ($Frames - 1) "single$run"
  $singles += $r
  "  run {0}: {1} fps | gpu util mean={2}% | clk={3} | vram max={4} MiB | vspipe ded={5} MiB shared={6} MiB | throttle={7}" -f `
    $run, $r.fps, $r.utilMean, $r.clk, $r.vramMax, $r.dedMiB, $r.shrMiB, $r.throttle
  Start-Sleep -Seconds 2
}
$singleFps = ($singles | ForEach-Object { $_.fps } | Measure-Object -Average).Average
""
# With a short window the per-process start-up (OpenCL context + first
# kernels, ~1-2 s) dominates and the scaling curve looks flat, so give
# each worker at least 300 frames - capped at the test clip length.
$cFrames = [math]::Min(1500, [math]::Max($Frames, $Workers * 300))
"## 2. $Workers concurrent probes over split frame ranges ($cFrames frames)"
$per = [math]::Ceiling($cFrames / $Workers)
$procs = @()
$t0 = Get-Date
for ($w = 0; $w -lt $Workers; $w++) {
  $s = $w * $per
  $e = [math]::Min($s + $per - 1, $cFrames - 1)
  if ($s -gt $e) { break }
  $err = "$tmp\state-probe-conc$w.err.txt"
  $cmd = Start-Process cmd -WindowStyle Hidden -PassThru -ArgumentList `
    "/c `"`"$vsp`" -s $s -e $e -c y4m `"$vpy`" - 1>nul 2>`"$err`"`""
  $procs += [pscustomobject]@{ w = $w; cmd = $cmd; err = $err; frames = $e - $s + 1 }
}
while (@($procs | Where-Object { -not $_.cmd.HasExited }).Count -gt 0) { Start-Sleep -Milliseconds 500 }
$wall = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
$agg = [math]::Round($cFrames / $wall, 1)
foreach ($p in $procs) {
  $line = (Select-String -Path $p.err -Pattern 'Output \d+ frames in [\d.]+ seconds \(([\d.]+) fps\)').Line
  $fps = if ($line) { [regex]::Match($line, '\(([\d.]+) fps\)').Groups[1].Value } else { 'FAILED' }
  "  worker {0}: {1} fps ({2} frames)" -f $p.w, $fps, $p.frames
}
"  wall=${wall}s aggregate=${agg} fps"
""
"## verdict"
if ($singleFps -ge 55) {
  "single-process average {0:F1} fps -> FRESH state (see docs/fft3dneocl-diagnostic.md)" -f $singleFps
} else {
  "single-process average {0:F1} fps -> AGED state (only device re-init resets it)" -f $singleFps
}
$aggRatio = if ($singleFps -gt 0) { [math]::Round($agg / $singleFps, 1) } else { '?' }
"concurrency scales {0}x -> the cap is per-process, the GPU has the rest" -f $aggRatio
