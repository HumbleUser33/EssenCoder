# ============================================================================
# FFT3dNeoCL throughput probe (throwaway tool, kept for re-measurement).
#
#   .\scripts\fft3d-perf.ps1
#
# WARNING (2026-12-08): the §2 worker-scaling numbers of an earlier run of
# this script are WRONG - stdout was consumed through PowerShell, which
# throttled the pipeline (1.9x instead of the real ~3.7x at 4 workers, and
# the FFT3D two-speed state skewed the rest). The authoritative figures are
# in docs/fft3dneocl-diagnostic.md and docs/scoring-parallel-vship.md.
# This script remains valid only as the variant-matrix repro (§1).
#
# Reproduces the measurements of docs/fft3d-performance.md on the real
# Riddick chain: variant matrix (threads, planes, order, bt, block size)
# and concurrent-worker scaling, with GPU utilization / VRAM sampled
# every 300 ms. Needs Test-samples\Riddick-ORIG.mkv and fft3dneocl.dll.
# ============================================================================
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$vs = "target\debug\tools\vapoursynth"
$env:PATH = "$vs;$env:PATH"
$vsp = "$vs\lib\site-packages\vapoursynth\vspipe.exe"
$tmp = "$env:TEMP\opencode"
$src = Join-Path $root 'Test-samples\Riddick-ORIG.mkv'
$fft3d = Join-Path $vs 'lib\site-packages\vapoursynth\plugins\fft3dneocl.dll'
$frames = 300

if (-not (Test-Path $src)) { "SKIP: $src not found"; exit 0 }
if (-not (Test-Path $fft3d)) { "SKIP: fft3dneocl.dll not installed"; exit 0 }

$head = "import vapoursynth as vs`n`ncore = vs.core`nclip = core.lsmas.LWLibavSource(source=r'$src')`nclip = core.std.Crop(clip, left=0, top=280, right=0, bottom=280)`n"
$head1 = "import vapoursynth as vs`n`ncore = vs.core`ncore.num_threads = 1`nclip = core.lsmas.LWLibavSource(source=r'$src')`nclip = core.std.Crop(clip, left=0, top=280, right=0, bottom=280)`n"
$resize = "clip = core.resize.Spline36(clip, width=1920, height=800)"
$tail = "`nclip.set_output()`n"
$f = "clip = core.fft3dneocl.FFT3D(clip, bt=5, sharpen=0.3)"

$variants = [ordered]@{
  'base'        = $head + $f + "`n" + $resize + $tail
  'threads1'    = $head1 + $f + "`n" + $resize + $tail
  'lumaonly'    = $head + "clip = core.fft3dneocl.FFT3D(clip, bt=5, sharpen=0.3, planes=[0])`n" + $resize + $tail
  'resizefirst' = $head + $resize + "`n" + $f + "`n" + $tail
  'bw64'        = $head + "clip = core.fft3dneocl.FFT3D(clip, bt=5, sharpen=0.3, bw=64, bh=64)`n" + $resize + $tail
  'bt1'         = $head + "clip = core.fft3dneocl.FFT3D(clip, bt=1, sharpen=0.3)`n" + $resize + $tail
  'bt3'         = $head + "clip = core.fft3dneocl.FFT3D(clip, bt=3, sharpen=0.3)`n" + $resize + $tail
  'nosharpen'   = $head + "clip = core.fft3dneocl.FFT3D(clip, bt=5)`n" + $resize + $tail
}

# Sampler job: GPU utilization / VRAM while vspipe processes exist.
function Start-Sampler([string]$csv) {
    Start-Job -ArgumentList $csv {
        param($csv)
        foreach ($i in 1..800) {
            $p = @(Get-Process vspipe -ErrorAction SilentlyContinue)
            if (($p.Count -eq 0) -and $i -gt 15) { break }
            $g = & nvidia-smi --query-gpu=utilization.gpu,memory.used --format=csv,noheader,nounits
            "$((Get-Date).ToString('HH:mm:ss.fff')),$($p.Count),$($g -replace ', ', ',')" | Add-Content $csv
            Start-Sleep -Milliseconds 300
        }
    }
}
function Stop-Sampler($job, [string]$csv, [double]$secs) {
    Stop-Job $job -ErrorAction SilentlyContinue; Remove-Job $job -Force -ErrorAction SilentlyContinue
    $rows = @(Import-Csv $csv -Header time,nproc,util,vram -ErrorAction SilentlyContinue | Where-Object { $_.util })
    if ($rows.Count -le 3) { return 'gpu util=?' }
    $utils = @($rows | ForEach-Object { [double]$_.util })
    $meanU = [math]::Round(($utils | Measure-Object -Average).Average)
    $vram = ($rows | ForEach-Object { [double]$_.vram } | Measure-Object -Maximum).Maximum
    "gpu util mean=$meanU%  vrampeak=${vram}MiB"
}

"## 1. variants (single vspipe, $frames frames)"
foreach ($name in $variants.Keys) {
  $vpy = Join-Path $tmp "fft3dbench-$name.vpy"
  [IO.File]::WriteAllText($vpy, $variants[$name])
  $csv = Join-Path $tmp "fft3dbench-$name.samples.csv"
  Remove-Item $csv -ErrorAction SilentlyContinue
  $job = Start-Sampler $csv
  $t0 = Get-Date
  & $vsp -s 0 -e ($frames - 1) -c y4m --filter-time $vpy -- 2> "$tmp\fft3dbench-$name.err.txt" | Out-Null
  $secs = ((Get-Date) - $t0).TotalSeconds
  $stats = Stop-Sampler $job $csv $secs
  $fftline = (Get-Content "$tmp\fft3dbench-$name.err.txt" -EA SilentlyContinue | Select-String 'FFT3D ').Line
  "=== $name : $([math]::Round($frames / $secs, 1)) fps === $stats"
  "    $fftline"
}

"`n## 2. concurrent workers (base chain, split frame ranges)"
$vpy = Join-Path $tmp "fft3dbench-base.vpy"
foreach ($n in 1, 2, 3, 4) {
  $csv = Join-Path $tmp "conc-$n.csv"
  Remove-Item $csv -ErrorAction SilentlyContinue
  $job = Start-Sampler $csv
  $t0 = Get-Date
  $per = [math]::Ceiling($frames / $n)
  $procs = @()
  for ($w = 0; $w -lt $n; $w++) {
    $s = $w * $per
    $e = [math]::Min($s + $per - 1, $frames - 1)
    if ($s -gt $e) { break }
    $procs += Start-Process -FilePath $vsp -ArgumentList @('-s', $s, '-e', $e, '-c', 'y4m', $vpy, '--') `
        -NoNewWindow -PassThru -RedirectStandardError "$tmp\conc-$n-w$w.err.txt"
  }
  $procs | ForEach-Object { $_.WaitForExit() }
  $secs = ((Get-Date) - $t0).TotalSeconds
  $stats = Stop-Sampler $job $csv $secs
  $agg = $frames / $secs
  "workers=$n : wall=$([math]::Round($secs,1))s aggregate=$([math]::Round($agg,1)) fps (per-worker $([math]::Round($agg/$n,1)))  $stats"
}
