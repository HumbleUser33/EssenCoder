# ============================================================================
# A1 probe: what does LSMAS (bundled R82) do with a `.lwi` index left by a
# KILLED indexer? The pre-warm (item 65) must never let a reader trust a
# half-written index. Rule agreed before measuring: if the next run silently
# accepts a partial file, the app must delete its own partial on every
# interruption; if the reader refuses and rebuilds, a hard kill is safe by
# construction.
#
#   .\scripts\probe-lwi-partial.ps1 [-Source <file>]
#
# Steps: timed cold build -> kill at 5/20/50 % of that duration -> reload
# (rebuild or trust?) -> deterministic 60 % truncation -> reload -> frame
# count check. Artifacts: Test-samples\bench\prewarm-probe\. Measured
# 2026-12-19 on Riddick-ORIG.mkv: every partial index was REFUSED
# ("Unexpected end of file while reading index entry.") and rebuilt; the
# file is only complete-or-rejected, never trusted half.
# ============================================================================
param(
    [string]$Source = 'Test-samples\Riddick-ORIG.mkv'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
$vsRoot = Join-Path $root 'target\debug\tools\vapoursynth'
$vspipe = Join-Path $vsRoot 'lib\site-packages\vapoursynth\vspipe.exe'
$src = (Resolve-Path $Source).Path
$dir = Join-Path $root 'Test-samples\bench\prewarm-probe'
if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
$env:PATH = "$vsRoot;$env:PATH"
$lwi = Join-Path $dir 'probe.lwi'
$vpy = Join-Path $dir 'probe.vpy'

# vspipe --info only reports nodes the script SET as output - a .vpy
# without clip.set_output() exits 0 printing NOTHING (measured, twice).
Set-Content $vpy "import vapoursynth as vs`ncore = vs.core`nclip = core.lsmas.LWLibavSource(source=r'$src', cachefile=r'$lwi')`nclip.set_output()"

function Reload([string]$tag) {
    Remove-Item "$dir\$tag.o.txt", "$dir\$tag.e.txt" -Force -EA SilentlyContinue
    $t = Get-Date
    cmd /c "`"$vspipe`" --info `"$vpy`" > `"$dir\$tag.o.txt`" 2> `"$dir\$tag.e.txt`"" | Out-Null
    $sec = [math]::Round(((Get-Date) - $t).TotalSeconds, 1)
    $rebuilt = Select-String -Path "$dir\$tag.e.txt" -Pattern 'Creating lwi index file' -Quiet
    $f = Select-String -Path "$dir\$tag.o.txt" -Pattern 'Frames:\s+(\d+)' | Select-Object -First 1
    @{
        sec = $sec
        rebuilt = [bool]$rebuilt
        frames = if ($f) { $f.Matches[0].Groups[1].Value } else { '?' }
    }
}

# Cold build once: the kill offsets are fractions of this duration.
Remove-Item $lwi -Force -EA SilentlyContinue
$t0 = Get-Date
cmd /c "`"$vspipe`" --info `"$vpy`" 1>NUL 2>NUL" | Out-Null
$buildMs = [math]::Round(((Get-Date) - $t0).TotalMilliseconds)
"source: $src"
"cold build: ${buildMs} ms, index=$((Get-Item $lwi).Length) B"

foreach ($frac in @(0.05, 0.2, 0.5)) {
    Remove-Item $lwi -Force -EA SilentlyContinue
    $p = Start-Process -FilePath $vspipe -ArgumentList '--info', "`"$vpy`"" `
        -RedirectStandardOutput "$dir\k.o.txt" -RedirectStandardError "$dir\k.e.txt" `
        -PassThru -NoNewWindow
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $seen = 'file absent'
    while ($sw.Elapsed.TotalMilliseconds -lt ($buildMs * $frac)) {
        $f = Get-Item $lwi -EA SilentlyContinue
        if ($f -and $seen -eq 'file absent' -and $f.Length -gt 0) {
            $seen = "first byte at $([math]::Round($sw.Elapsed.TotalMilliseconds)) ms"
        }
    }
    $sizeAtKill = (Get-Item $lwi -EA SilentlyContinue).Length
    Stop-Process -Id $p.Id -Force -EA SilentlyContinue
    Start-Sleep -Milliseconds 300
    $atKill = if ($sizeAtKill) { "${sizeAtKill} B" } else { 'ABSENT' }
    $r = Reload 'afterkill'
    "kill at ${frac}x ($seen; at-kill: $atKill) -> reload: $($r.sec)s rebuilt=$($r.rebuilt) frames=$($r.frames)"
}

"truncation: cut a complete index to 60 %"
$full = Get-Item $lwi
$fullSize = $full.Length
$fs = [IO.File]::Open($lwi, 'Open'); $fs.SetLength([long]($fullSize * 0.6)); $fs.Close()
$r = Reload 'trunc'
"truncated ($([math]::Round($fullSize * 0.6)) of $fullSize B) -> reload: $($r.sec)s rebuilt=$($r.rebuilt) frames=$($r.frames) fileNow=$((Get-Item $lwi).Length) B"
$errT = Get-Content "$dir\trunc.e.txt" | Where-Object { $_ -notmatch 'Creating lwi' } | Select-Object -First 2
if ($errT) { "reader said: $errT" }
"done"
