# Catch the sporadic FFT3dNeoCL driver stall and capture a memory dump of
# the frozen vspipe (see docs/fft3dneocl-diagnostic.md, "Follow-up
# 2026-12-13"). Each iteration: clear the auto-fit cache, run the real
# headless probe, and watch every vspipe child: a process whose CPU time
# stops advancing for 15+ s while it stays alive is the stall - dump it
# with procdump, then kill and stop. An idle gap separates iterations on
# purpose: the observed hangs came after the GPU had been left alone, not
# during continuous hammering.
#
# Usage:  .\scripts\fft3d-hang-catch.ps1 [-Source Test-samples\Sample-ORIG.mkv]
#         [-Iters 6] [-GapSec 240]
# Dumps land in $env:TEMP\fft-hangs. Open a dump's thread list with any
# Windows debugger (WinDbg `~*kb`) to see which nvoglv64/OpenCL call the
# vspipe is waiting in.
param(
    [string]$Source = "Test-samples\Sample-ORIG.mkv",
    [int]$Iters = 6,
    [int]$GapSec = 240
)
$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
$exe = "$root\target\debug\EssenCoder.exe"
$cache = "$root\target\debug\data\autofitcache"
$dumpDir = "$env:TEMP\fft-hangs"
$pd = "$env:TEMP\procdump64.exe"
New-Item -ItemType Directory -Force -Path $dumpDir | Out-Null
if (-not (Test-Path $pd)) {
    Write-Output "downloading procdump (Sysinternals)..."
    Invoke-WebRequest -Uri "https://live.sysinternals.com/procdump64.exe" -OutFile $pd -UseBasicParsing
}
$log = "$dumpDir\catch.log"
"catch start $(Get-Date -Format o) source=$Source iters=$Iters gap=$GapSec" | Set-Content $log
for ($iter = 1; $iter -le $Iters; $iter++) {
    Add-Content $log "iter ${iter}: sleeping ${GapSec}s (idle gap), then run"
    Start-Sleep $GapSec
    Remove-Item "$cache\*" -Recurse -Force -ErrorAction SilentlyContinue
    $out = "$dumpDir\run-$iter.out"
    $p = Start-Process -FilePath $exe -ArgumentList @("--autofit", $Source) `
        -WorkingDirectory $root -RedirectStandardOutput $out -RedirectStandardError "$dumpDir\run-$iter.err" -PassThru -NoNewWindow
    $seen = @{}
    $caught = $false
    while (-not $p.HasExited) {
        Start-Sleep 2
        $vs = Get-Process vspipe -ErrorAction SilentlyContinue
        if (-not $vs) { $seen = @{}; continue }
        $key = "$($vs.Id)"
        $cpu = [math]::Round($vs.CPU, 3)
        if ($seen.ContainsKey($key) -and $seen[$key].cpu -eq $cpu -and $cpu -gt 1) {
            $flat = ((Get-Date) - $seen[$key].since).TotalSeconds
            if ($flat -ge 15) {
                Add-Content $log "iter ${iter}: vspipe pid $key stuck at cpu=$cpu for $([math]::Round($flat))s -> dumping"
                & $pd -accepteula -mm -q $vs.Id "$dumpDir\hang-iter$iter-$key.dmp" 2>&1 | ForEach-Object { Add-Content $log "  procdump: $_" }
                Start-Sleep 2
                $caught = $true
                Stop-Process -Id $vs.Id -Force -ErrorAction SilentlyContinue
                break
            }
        } else {
            $seen[$key] = @{ cpu = $cpu; since = Get-Date }
        }
    }
    if ($caught) {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        Add-Content $log "iter ${iter}: CAUGHT - dump(s) in $dumpDir"
        break
    }
    Add-Content $log "iter ${iter}: run finished exit=$($p.ExitCode) | $(Get-Content $out -Tail 1)"
}
"catch end $(Get-Date -Format o)" | Add-Content $log
