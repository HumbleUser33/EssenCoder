# What would EssenCoder do to this file's audio? A friendly wrapper around
# the app's `--audio-gain` mode: per audio track it prints the loudness
# measurement (integrated loudness, loudness range, true peak, sample peak)
# and the ONE static gain each volume choice of the Audio page would apply -
# with the reason when a choice cannot be reached.
#
# NOTHING is encoded and nothing is written, so it is safe on a movie you
# have already spent hours on. A full track takes about a minute per hour of
# film (ffmpeg has to listen to all of it once).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\check-audio-gain.ps1 <file>
#            [-Stream <ffprobe index>]   only one track (e.g. 4)
#            [-Exe <path to EssenCoder.exe>]   default: target\debug, or the
#                                              EssenCoder.exe next to the repo
#
# Reading the output: "I -20.3 LUFS" is how loud the track is, "-20 LUFS:
# +0.3 dB" is what the shipped choice would do to it, "(already at or above
# the target)" means the volume floor leaves it alone, "(no headroom left:
# limited by the true peak)" means the peaks stopped the boost before the
# target - a track can be quiet AND peaky at the same time.
param(
    [Parameter(Mandatory = $true, Position = 0)][string]$Source,
    [int]$Stream = -1,
    [string]$Exe = ''
)
$ErrorActionPreference = 'Stop'

if (-not (Test-Path $Source)) { throw "no such file: $Source" }
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if (-not $Exe) {
    foreach ($cand in @((Join-Path $root 'target\debug\EssenCoder.exe'),
                        (Join-Path (Split-Path -Parent $root) 'EssenCoder.exe'))) {
        if (Test-Path $cand) { $Exe = $cand; break }
    }
}
if (-not $Exe -or -not (Test-Path $Exe)) {
    throw "EssenCoder.exe not found (built or packaged): pass -Exe <path>"
}
Write-Host "EssenCoder: $Exe"

if ($Stream -ge 0) {
    & $Exe --audio-gain $Source --audio-gain-at $Stream
} else {
    & $Exe --audio-gain $Source
}
Write-Host "(exit code $LASTEXITCODE - 0 every track answered, 1 nothing measurable on the requested track, 2 ffmpeg missing)"
