# EssenCoder - grain-phase feed probe (scene cuts + grain table).
#
# Field report 2026-12-20: with 0.7.0 the "scene cuts" and "grain
# analysis" phases felt slow and used only ~20% of a 7800X3D. Both
# analysis tools are single-threaded by design (SvtFgEssential's own
# help: "Automatic analysis processes one frame at a time"), so the
# question is which FEED keeps that one core best supplied. This probe
# times every feed variant for both phases and prices the app's
# progress-counting hop (y4m::pump_frames) against a direct pipe.
#
# Rules agreed before measuring (2026-12-20):
#   - metric per variant: median wall seconds over -Runs alternating
#     runs, plus EFFECTIVE CORES (cumulative CPU seconds of all child
#     processes / wall seconds) and the tool's own fps;
#   - a feed replaces the app default only if it wins >10% median wall
#     on EVERY source tested AND produces identical results: SCD lists
#     byte-compared, grain tables sha256-compared;
#   - the LSMAS index is built once (warm) and primed like the app does
#     at movie open; FFMS2 file mode rebuilds its own index every run
#     (that is part of what is being priced);
#   - normal priority (the user's phases ran alone); the app's overlapped
#     BELOW_NORMAL regime is a separate question.
# Run the machine otherwise idle (the CPU counter watches process names,
# so a stray ffmpeg elsewhere would skew it).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\probe-grain-feed.ps1
#            -Source <file> [-Name <short>] [-Runs 2]
param(
    [Parameter(Mandatory = $true)][string]$Source,
    [string]$Name = '',
    [int]$Runs = 2
)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
$tools = Join-Path $root 'target\debug\tools'
$vspipe = Join-Path $tools 'vapoursynth\lib\site-packages\vapoursynth\vspipe.exe'
$ffmpeg = Join-Path $tools 'ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $tools 'ffmpeg\bin\ffprobe.exe'
$scd = Join-Path $tools 'svt-av1-companion\SvtScdEssential.exe'
$fg = Join-Path $tools 'svt-av1-companion\SvtFgEssential.exe'
$hopExe = Join-Path $root 'target\debug\examples\grain-hop.exe'
# Same environment the app gives its vspipe children (the install root
# first on PATH, see grain_pass/detect_scene_cuts).
$vsRoot = Join-Path $tools 'vapoursynth'
$env:PATH = "$vsRoot;$env:PATH"
if (-not $Name) { $Name = (Get-Item $Source).BaseName }
$work = Join-Path $root "Test-samples\bench\grain-feed-probe\$Name"
$srcPath = (Resolve-Path -LiteralPath $Source).Path

foreach ($f in @($vspipe, $ffmpeg, $ffprobe, $scd, $fg)) {
    if (-not (Test-Path $f)) { throw "missing tool: $f" }
}
# Build gate (a stale example would silently measure old code).
cmd /c "cargo build -p essencoder-core --example grain-hop 2>&1" | Out-Null
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $hopExe)) {
    throw "cargo build --example grain-hop failed (exit=$LASTEXITCODE)"
}

Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null
$lwi = Join-Path $work 'feed.lwi'

# The raw-source script the app renders for the scene-cut detector
# (filters::render_scd_vpy, no filter at all, shared-index cachefile).
$vpy = Join-Path $work 'raw.vpy'
$pySrc = $srcPath.Replace('\', '\\')
$pyIdx = $lwi.Replace('\', '\\')
@"
# scene-cut feed (probe copy of render_scd_vpy) - do not edit.
import vapoursynth as vs

core = vs.core
clip = core.lsmas.LWLibavSource(source='$pySrc', cachefile='$pyIdx')
clip.set_output()
"@ | Set-Content -LiteralPath $vpy -Encoding ascii -NoNewline

# Frames (the bar's denominator, like the app's ffprobe count).
$dur = [double](& $ffprobe -v error -show_entries format=duration -of csv=p=0 $srcPath)
$fpsLine = & $ffprobe -v error -select_streams v:0 -show_entries stream=r_frame_rate -of csv=p=0 $srcPath
$fr, $se = $fpsLine.Split('/')
$frames = [math]::Round($dur * ([double]$fr / [double]$se))
Write-Host "source: $srcPath"
Write-Host "frames~$frames duration ${dur}s"

$watch = 'vspipe', 'SvtScdEssential', 'SvtFgEssential', 'ffmpeg', 'grain-hop'

function Invoke-Measured([string]$phase, [string]$variant, [int]$run, [string]$batchText) {
    $bat = Join-Path $work ("{0}-{1}-{2}.cmd" -f $phase, $variant, $run)
    $batText = "@echo off`r`nset `"SVT_SCD_PROGRESS=1`"`r`n$batchText`r`n"
    [IO.File]::WriteAllText($bat, $batText)
    $outF = Join-Path $work ("{0}-{1}-{2}.out.txt" -f $phase, $variant, $run)
    $errF = Join-Path $work ("{0}-{1}-{2}.err.txt" -f $phase, $variant, $run)
    $cpu = @{}
    $last = @{}
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = Start-Process -FilePath 'cmd.exe' -ArgumentList "/c `"$bat`"" `
        -NoNewWindow -PassThru `
        -RedirectStandardOutput $outF -RedirectStandardError $errF
    $deadline = $sw.Elapsed + [TimeSpan]::FromMinutes(45)
    while (-not $proc.HasExited) {
        if ($sw.Elapsed -gt $deadline) {
            cmd /c "taskkill /T /F /PID $($proc.Id)" | Out-Null
            throw "$phase/$variant exceeded 45 min"
        }
        foreach ($p in (Get-Process -Name $watch -ErrorAction SilentlyContinue)) {
            try { $t = $p.TotalProcessorTime } catch { continue }
            if ($last.ContainsKey($p.Id)) {
                $d = ($t - $last[$p.Id]).TotalSeconds
                if ($d -gt 0) { $cpu[$p.ProcessName] = $cpu[$p.ProcessName] + $d }
            }
            $last[$p.Id] = $t
        }
        Start-Sleep -Milliseconds 250
    }
    $sw.Stop()
    $wall = $sw.Elapsed.TotalSeconds
    $cpuTotal = ($cpu.Values | Measure-Object -Sum).Sum
    if (-not $cpuTotal) { $cpuTotal = 0.0 }
    $cpuBy = ($cpu.GetEnumerator() | Sort-Object Name | ForEach-Object { '{0}={1:N1}s' -f $_.Name, $_.Value }) -join ' '
    [pscustomobject]@{
        Phase = $phase; Variant = $variant; Run = $run
        Wall = [math]::Round($wall, 1); Cores = [math]::Round($cpuTotal / $wall, 2)
        CpuBy = $cpuBy; Exit = $proc.ExitCode; ErrFile = $errF
    }
}

function HashOf([string]$path) {
    if (-not (Test-Path $path)) { return 'missing' }
    # .NET straight, not Get-FileHash: that cmdlet failed to resolve in
    # the run's PowerShell for reasons the probe should not depend on.
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $fs = [IO.File]::OpenRead($path)
    try { $bytes = $sha.ComputeHash($fs) } finally { $fs.Dispose() }
    (([BitConverter]::ToString($bytes) -replace '-', '').Substring(0, 12))
}

function Report([System.Collections.IDictionary]$rows, [string]$title) {
    Write-Host ""
    Write-Host "== $title =="
    $lines = @('| variant | runs wall (s) | median | eff. cores | fps | out hash |',
               '|---|---|---|---|---|---|')
    foreach ($g in ($rows.Values | Group-Object Variant | Sort-Object Name)) {
        $walls = @($g.Group | ForEach-Object { $_.Wall } | Sort-Object)
        $median = if ($walls.Count % 2 -eq 0) {
            ($walls[$walls.Count / 2 - 1] + $walls[$walls.Count / 2]) / 2
        } else {
            $walls[($walls.Count - 1) / 2]
        }
        $cores = ($g.Group | Measure-Object -Property Cores -Average).Average
        $fps = [math]::Round($frames / $median, 1)
        $hash = $g.Group[0].Hash
        foreach ($r in $g.Group) {
            Write-Host ("PROBE name={0} phase={1} variant={2} run={3} wall_s={4} cores={5} cpu={6} exit={7}" -f `
                $Name, $r.Phase, $r.Variant, $r.Run, $r.Wall, $r.Cores, $r.CpuBy, $r.Exit)
        }
        $lines += ('| {0} | {1} | {2} | {3:N2} | {4} | {5} |' -f `
            $g.Name, ($walls -join ', '), $median, $cores, $fps, $hash)
    }
    return ($lines -join "`n")
}

# --- prime the shared LSMAS index once (like the movie-open pre-warm) -----
Write-Host "`n-- priming the LSMAS index (untimed by design, warm feeds only)"
$t0 = Get-Date
cmd /c "`"$vspipe`" --info `"$vpy`" >nul 2> `"$(Join-Path $work 'prime.err.txt')`""
if ($LASTEXITCODE -ne 0) {
    Write-Host "  prime FAILED (exit=$LASTEXITCODE):" (Get-Content (Join-Path $work 'prime.err.txt') -TotalCount 6)
    throw "vspipe --info failed - see prime.err.txt"
}
Write-Host ("  index ready in {0:N0}s" -f ((Get-Date) - $t0).TotalSeconds)

# =======================================================================
# Phase 1: scene cuts (SvtScdEssential)
# =======================================================================
$scdRows = @{}
$scdVariants = [ordered]@{
    'scd-vspipe'  = "`"$vspipe`" -c y4m `"$vpy`" - | `"$scd`" - `"$work\scd-vspipe.cfg`""
    'scd-ffmpeg'  = "`"$ffmpeg`" -hide_banner -loglevel error -y -i `"$srcPath`" -strict -1 -f yuv4mpegpipe - | `"$scd`" - `"$work\scd-ffmpeg.cfg`""
    'scd-file'    = "`"$scd`" `"$srcPath`" `"$work\scd-file.cfg`""
}
for ($run = 1; $run -le $Runs; $run++) {
    foreach ($k in $scdVariants.Keys) {
        Write-Host ("-- scd {0} run {1}" -f $k, $run)
        $r = Invoke-Measured 'scd' $k $run $scdVariants[$k]
        $r | Add-Member -NotePropertyName Hash -NotePropertyValue (HashOf "$work\scd-$($k.Substring(4)).cfg")
        $scdRows["$k-$run"] = $r
    }
}
# The grain table gets one fixed keyframe list (the app default feed) so
# the feed variants are the only variable.
$kfCfg = "$work\scd-vspipe.cfg"
if (-not (Test-Path $kfCfg)) { throw "no keyframe cfg from the scd runs" }

# =======================================================================
# Phase 2: grain table (SvtFgEssential, Auto = --strength -1)
# =======================================================================
function FgArgs([string]$tablePath, [string]$sourceToken) {
    $a = @('--source', $sourceToken, '--table', "`"$tablePath`"", '--strength', '-1', '--seed', '-1',
           '--keyframes', "`"$kfCfg`"")
    $a -join ' '
}
$fgVariants = [ordered]@{
    'fg-vspipe-hop'   = "`"$hopExe`" `"$vspipe`" `"$vpy`" `"$fg`" " + (FgArgs "$work\fg-vspipe-hop.tbl" '-')
    'fg-vspipe-direct'= "`"$vspipe`" -c y4m `"$vpy`" - | `"$fg`" " + (FgArgs "$work\fg-vspipe-direct.tbl" '-')
    'fg-ffmpeg'       = "`"$ffmpeg`" -hide_banner -loglevel error -y -i `"$srcPath`" -strict -1 -f yuv4mpegpipe - | `"$fg`" " + (FgArgs "$work\fg-ffmpeg.tbl" '-')
    'fg-file'         = "`"$fg`" " + (FgArgs "$work\fg-file.tbl" "`"$srcPath`"")
    'fg-vspipe-fast'  = "`"$vspipe`" -c y4m `"$vpy`" - | `"$fg`" " + (FgArgs "$work\fg-vspipe-fast.tbl" '-') + ' --fast'
}
$fgRows = @{}
for ($run = 1; $run -le $Runs; $run++) {
    foreach ($k in $fgVariants.Keys) {
        Write-Host ("-- grain {0} run {1}" -f $k, $run)
        $r = Invoke-Measured 'grain' $k $run $fgVariants[$k]
        $r | Add-Member -NotePropertyName Hash -NotePropertyValue (HashOf "$work\$k.tbl")
        $fgRows["$k-$run"] = $r
    }
}

# --- ceiling: vspipe alone (decode + y4m write, no consumer) -------------
Write-Host "-- vspipe alone (throughput ceiling)"
$ce = Invoke-Measured 'ceiling' 'vspipe-only' 1 "`"$vspipe`" -c y4m `"$vpy`" - >nul"
$ce | Add-Member -NotePropertyName Hash -NotePropertyValue '-'

$rep = @(
    "# Grain-phase feed probe - $Name",
    "",
    "- source: ``$srcPath`` (~$frames frames, ${dur}s)",
    "- date: $(Get-Date -Format 'yyyy-MM-dd HH:mm')",
    "- rules: header of scripts/probe-grain-feed.ps1 (median wall, effective cores, identical results to win)",
    "",
    (Report $scdRows 'Scene cuts (SvtScdEssential)'),
    "",
    (Report $fgRows 'Grain table (SvtFgEssential Auto)'),
    "",
    (Report @{ 'c1' = $ce } 'Ceiling (vspipe decode + y4m write alone)'),
    "",
    "SCD list hashes: " + (($scdVariants.Keys | ForEach-Object { "$_=$(HashOf "$work\scd-$($_.Substring(4)).cfg")" }) -join ' '),
    "Grain table hashes: " + (($fgVariants.Keys | ForEach-Object { "$_=$(HashOf "$work\$_.tbl")" }) -join ' ')
) -join "`n"
[IO.File]::WriteAllText((Join-Path $work 'report.md'), $rep)
Write-Host ""
Write-Host $rep
Write-Host ""
Write-Host "report: $work\report.md"
