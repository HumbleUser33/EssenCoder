# EssenCoder - count-vs-length matrix for the --zones 0xc0000409 crash.
#
# This is the battery that pinned the crash on the ARGUMENT LENGTH,
# not the zone count (all runs synchronous, `--frames 60`):
#   count=128 len=1535 OK   |  count=128 len=2313 CRASH  <- count held
#   count=200 len=2481 CRASH|  count= 80 len=1995 OK     <- both varied
#   count= 64 len=1595 OK   |  count=100 len=2494 CRASH
# Boundary: 2024 chars encode, 2049 crash -> COMMAND_LINE_MAX_SIZE
# (2048) in the encoder's app_config.c + strcpy_s. Full write-up:
# docs/report-zones-2048-crash.md. EssenCoder's guard: encode.rs
# ZONES_ARG_MAX_CHARS + fit_zones_arg.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\repro-zones-isolate.ps1 [-Source <mkv>]
param(
    [string]$Source = "",
    [int]$Frames = 60
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$enc = Join-Path $root 'target\debug\tools\svt-av1\SvtAv1EncApp.exe'
$inv = [Globalization.CultureInfo]::InvariantCulture
if (-not (Test-Path $enc)) { throw "missing $enc" }
if (-not $Source) { $Source = Join-Path $root 'Test-samples\Riddick-ORIG.mkv' }
$work = Join-Path $root 'Test-samples\bench\zonesiso'
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

function Run-Case([string]$label, [int]$count, [int]$step, [int]$frameBase) {
    $zs = New-Object System.Text.StringBuilder
    $start = $frameBase
    for ($i = 0; $i -lt $count; $i++) {
        $end = $start + $step - 1
        $q = 30.5 + (($i * 7919) % 31) * 0.25
        if ($i -gt 0) { [void]$zs.Append(';') }
        [void]$zs.Append([string]$start + ',' + $end + ',' + $q.ToString($inv))
        $start = $end + 1
    }
    $s = $zs.ToString()
    # 'Continue' around the call (stderr info lines + 2>&1 would make
    # PowerShell throw under Stop).
    $ErrorActionPreference = 'Continue'
    & $enc -i $Source -b "$work\$label.ivf" --speed faster --rc 0 --crf 33 `
        --hide-banner 1 --frames $Frames --zones $s 1> "$work\$label.txt" 2>&1
    $hex = '0x{0:x8}' -f $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    $verdict = if ($hex -eq '0xc0000409') { 'CRASH 0xc0000409' } elseif ($LASTEXITCODE -eq 0) { 'OK' } else { "exit=$hex" }
    Write-Host ("  {0,-9} count={1,-4} step={2,-5} len={3,-5} -> {4}" -f $label, $count, $step, $s.Length, $verdict)
}

# Count held, length varied: the decisive pair is A (long numbers) vs C.
Run-Case 'C64'  64  300 100000000
Run-Case 'A128' 128 300 100000000
# Length held high, count varied: passes at 80, fails from ~83 up.
Run-Case 'B80'  80  300 100000000
Run-Case 'F100' 100 300 100000000
# Dense tiny zones: many short entries, long string.
Run-Case 'D200' 200 2   0
Run-Case 'E500' 500 1   0
# Exact-boundary pair (COMMAND_LINE_MAX_SIZE = 2048 incl. NUL).
Run-Case 'K81'  81  300 100000000
Run-Case 'K82'  82  300 100000000
