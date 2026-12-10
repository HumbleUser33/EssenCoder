# EssenCoder - e2e test: long zone lists survive through the -c config file.
#
# Regression test for the encoder's 2048-byte option-value crash
# (docs/report-zones-2048-crash.md): the app must hand a too-long
# --zones list over in a config file instead of the command line,
# with the FULL zone count reaching the encoder (no merging).
#
# A 990-zone job on the Riddick sample must:
#   - write "<encode log> ... 990 zones written to the encoder config file";
#   - encoder-print "Parsed 990 zones" (merged CLI fallback = ~154);
#   - finish FINAL ok=true;
#   - leave no *.essencoder-zones.cfg behind.
#
# Note: the app's own messages (the handoff line) go to the per-encode
# log file whose path the FINAL line prints, not to stdout. The zone
# tail stops before the sample's frame count and every zone keeps
# start <= end (the encoder rejects degenerate zones).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-zones-cfg.ps1
param([switch]$Keep)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$src = Join-Path $root 'Test-samples\Riddick-ORIG.mkv'
$work = Join-Path $root 'Test-samples\bench\zonescfg'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$inv = [Globalization.CultureInfo]::InvariantCulture
if (-not (Test-Path $exe)) { throw "missing $exe (cargo build first)" }
if (-not (Test-Path $src)) { throw "missing sample $src" }

Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

$fails = New-Object System.Collections.Generic.List[string]
function Check([bool]$cond, [string]$name, [string]$detail) {
    if ($cond) { "PASS : $name" }
    else { "FAIL : $name ($detail)"; [void]$fails.Add($name) }
}

# --- job file with 990 zones, no degenerate last zone (the encoder
# rejects start > end, so the tail must stop before the frame count) ---
$zs = New-Object System.Text.StringBuilder
$start = 0
for ($i = 0; $i -lt 990; $i++) {
    $end = $start + 1
    $q = 30.5 + (($i * 7919) % 31) * 0.25
    if ($i -gt 0) { [void]$zs.Append(';') }
    [void]$zs.Append([string]$start + ',' + [string]$end + ',' + $q.ToString($inv))
    $start = $end + 1
}
$json = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 1,
      "source": "$($src.Replace('\', '\\'))",
      "output": "$(Join-Path $work 'out.webm' | ForEach-Object { $_.Replace('\', '\\') })",
      "settings": {
        "speed": "Faster",
        "container": "WebM",
        "rate_control": "Crf",
        "crf": 33.0,
        "zones": [$(($zs.ToString() -split ';' | ForEach-Object {
            $p = $_ -split ','
            '{ "start": ' + $p[0] + ', "end": ' + $p[1] + ', "quality": ' + $p[2] + ' }'
        }) -join ',')],
        "filters": {}, "grain": { "mode": "Off" }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
[IO.File]::WriteAllText((Join-Path $work 'job.json'), $json, $utf8NoBom)
# Sanity: the JSON itself must parse and hold 990 zones.
$parsed = Get-Content (Join-Path $work 'job.json') -Raw | ConvertFrom-Json
Check ($parsed.jobs[0].settings.zones.Count -eq 990) 'job file has 990 zones' "got $($parsed.jobs[0].settings.zones.Count)"

# --- headless run -----------------------------------------------------
"running the 990-zone job (encodes the full sample)..."
$outF = Join-Path $work 'run.out.txt'
cmd /c "`"$exe`" --headless `"$(Join-Path $work 'job.json')`"" 1> $outF 2> (Join-Path $work 'run.err.txt')
$txt = Get-Content $outF -Raw
# The handoff line lives in the per-encode log file named by FINAL.
$logM = [regex]::Match($txt, 'log=(\S+\.log)')
$encLog = if ($logM.Success -and (Test-Path $logM.Groups[1].Value)) {
    Get-Content $logM.Groups[1].Value -Raw
} else { '' }
Check ($txt -match 'Parsed 990 zones') 'encoder parsed all 990 zones (config file worked)' 'not in log - merged fallback?'
Check ($encLog -match '990 zones written to the encoder config file') 'app logged the config-file handoff' "no such line in $($logM.Groups[1].Value)"
Check ($txt -match 'FINAL ok=true') 'encode finished OK' (([regex]::Match($txt, 'FINAL reason: (.*)')).Groups[1].Value)
$left = @(Get-ChildItem $work -Filter '*.essencoder-zones.cfg' -ErrorAction SilentlyContinue)
Check ($left.Count -eq 0) 'no zones config file left behind' ($left.Name -join ', ')

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
if ($fails.Count) { "`n$($fails.Count) FAILED"; exit 1 } else { "`nall checks passed" }
