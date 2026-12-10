# EssenCoder - direct-encoder probe of the --zones length crash.
#
# VERDICT HISTORY (2026-12-10): this bisect proved the 0xc0000409
# crash of a full-movie final pass is a plain CLI bug: SvtAv1EncApp
# copies every option value into a fixed 2048-byte buffer
# (COMMAND_LINE_MAX_SIZE, app_config.c) with strcpy_s, and the CRT
# parameter check __fastfail's when the value is longer (>2047 chars).
# 2024 chars encode, 2049 crash. Not DV, not grain, not container.
# Full write-up: docs/report-zones-2048-crash.md.
#
# NOTE: run synchronously (& + --frames) on purpose. Start-Process +
# HasExited reported phantom survivors here for a whole evening.
#
# Usage (array params need -Command, not -File):
#   powershell -ExecutionPolicy Bypass -Command "& scripts\repro-zones-bisect.ps1 -Counts 8,128,129,250"
param(
    [string]$Source = "",
    [int[]]$Counts = @(8, 64, 128, 136, 160, 250),
    [int]$Frames = 60
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$enc = Join-Path $root 'target\debug\tools\svt-av1\SvtAv1EncApp.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$inv = [Globalization.CultureInfo]::InvariantCulture
if (-not (Test-Path $enc)) { throw "missing $enc" }
if (-not $Source) { $Source = Join-Path $root 'Test-samples\Riddick-ORIG.mkv' }
if (-not (Test-Path $Source)) { throw "missing source $Source" }
$work = Join-Path $root 'Test-samples\bench\zonesbisect'
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

$s = cmd /c "`"$ffprobe`" -v error -select_streams v:0 -show_entries stream=nb_frames -of default=nw=1:nk=1 `"$Source`" 2>&1"
$frames = 1505
if ($s -match '^\s*(\d+)\s*$' -and [int]$Matches[1] -gt 100) { $frames = [int]$Matches[1] }
Write-Host "source: $((Split-Path $Source -Leaf)) - $frames frames"

# $n zones of ~frames/n, deterministic pseudo-random quarter CRFs
# (invariant culture: "30,5" would break the --zones format).
function Get-ZonesArg([int]$n, [int]$frames) {
    $step = [math]::Max(1, [math]::Floor($frames / $n))
    $sb = New-Object System.Text.StringBuilder
    $start = 0; $i = 0
    while ($i -lt $n -and $start -lt $frames) {
        $end = [math]::Min($start + $step - 1, $frames - 1)
        $q = 30.5 + (($i * 7919) % 31) * 0.25
        if ($i -gt 0) { [void]$sb.Append(';') }
        [void]$sb.Append([string]$start + ',' + $end + ',' + $q.ToString($inv))
        $start = $end + 1; $i++
    }
    return $sb.ToString()
}

$results = @{}
foreach ($n in $Counts) {
    $zones = Get-ZonesArg $n $frames
    $outF = Join-Path $work "z$n.out.txt"
    # 'Continue' around the call: the encoder writes info lines to
    # stderr, and with 2>&1 + ErrorActionPreference Stop PowerShell
    # throws a NativeCommandError on the very first banner line.
    $ErrorActionPreference = 'Continue'
    & $enc -i $Source -b "$work\z$n.ivf" --speed faster --rc 0 --crf 33 `
        --hide-banner 1 --frames $Frames --zones $zones 1> $outF 2>&1
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    $hex = '0x{0:x8}' -f $code
    if ($hex -eq '0xc0000409') { $verdict = 'CRASH 0xc0000409' }
    elseif ($code -eq 0) { $verdict = 'OK' }
    else { $verdict = "exit=$hex" }
    $results["$n"] = "$verdict (arg len $($zones.Length))"
    Write-Host ("  zones={0,-5} -> {1}" -f $n, $results["$n"])
}
Write-Host "`n== summary =="
$results.GetEnumerator() | ForEach-Object { "  {0,-5} {1}" -f $_.Key, $_.Value }
