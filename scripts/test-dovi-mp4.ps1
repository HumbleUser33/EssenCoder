# EssenCoder - e2e test: Dolby Vision Profile 5 from an MP4 - honest skip.
#
# History: a P5 purchase in MP4 encoded violet; the first fix converted the
# RPU metadata to 8.1 and stamped PQ - which only relabelled pixels that
# live in Dolby Vision's own color space (measured 2026-12-12: source and
# output frames identical modulo encode loss, PSNR Y ~29.5 dB - metadata
# conversion never touches pixels). The app now (AGENTS.md item 30):
#   - reads the profile (with the ffmpeg Annex-B detour when dovi_tool
#     cannot open the container),
#   - drops the DV layer with a clear warning when it is Profile 5,
#   - does NOT stamp BT.2020/PQ onto the output (no wrong HDR label),
#   - still caches the raw RPU and reuses it on the warm run (no repeat
#     of the heavy steps), and encodes everything else untouched.
# A source whose container declares profile 5 straight away is skipped
# even earlier (dynamic_hdr_plan gate, no tool call) - not testable with
# this cut (the dvcC box does not survive a stream copy, so detection
# goes through the frame-RPU path here).
#
# Checks (needs the movie, like the other DV sections - it skips itself):
#   1. a 60 s cut is probed as hevc in the mov family;
#   2. cold job: Annex-B detour line, dovi_tool extract, the P5 drop
#      warning, FINAL ok, and NO conversion / stamp / --dolby-vision-rpu;
#   3. ffprobe of the MKV: AV1, no HDR label stamped, audio copied;
#   4. no Annex-B / dvtemp leftovers, no dovi-p81 cache entry;
#   5. warm job: cached raw RPU reused, no re-extraction, same warning,
#      sizes match +-15 %.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-dovi-mp4.ps1
#               [-Movie <path.mp4>]   keep work files with -Keep
param([switch]$Keep, [string]$Movie = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ff = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffp = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$work = Join-Path $root 'Test-samples\bench\dovimp4'
$cacheDir = Join-Path $root 'target\debug\data\hdrcache'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
if (-not (Test-Path $exe)) { throw "missing $exe (cargo build first)" }
if (-not $Movie -or -not (Test-Path $Movie)) {
    $Movie = Get-ChildItem 'C:\Users\Bruno\Desktop' -Recurse -Depth 1 -Filter '*.mp4' -ErrorAction SilentlyContinue |
        Where-Object { $_.Length / 1GB -gt 5 } | Select-Object -First 1 -ExpandProperty FullName
}

$fails = New-Object System.Collections.Generic.List[string]
function Check([bool]$cond, [string]$name, [string]$detail) {
    if ($cond) { "PASS : $name" }
    else { "FAIL : $name ($detail)"; [void]$fails.Add($name) }
}

if (-not (Test-Path $Movie)) {
    "SKIP : no large DV MP4 found (pass -Movie <path>) - nothing to test"
    exit 0
}
"dovi_tool MP4 P5 e2e on: $Movie"

Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $work | Out-Null

# --- 60 s cut (stream copy: seconds, the DV RPUs stay in) --------------
# NO -ss on purpose: an input-seek stream copy produces an edit-list the
# bundled ffprobe reads as zero frames (`-read_intervals "%+#1"` empty),
# and the app's first-frame DV probe would then see nothing. The opening
# minutes of the movie carry RPUs just the same (measured).
$sample = Join-Path $work 'sample.mp4'
cmd /c "`"$ff`" -y -hide_banner -loglevel error -i `"$Movie`" -t 60 -c copy `"$sample`""
Check ($LASTEXITCODE -eq 0) '60 s sample cut' "exit=$LASTEXITCODE"
if ($fails.Count) { "`n$($fails.Count) FAILED"; exit 1 }
$probe = & $ffp -v error -select_streams v:0 -show_entries stream=codec_name -show_entries format=format_name -of default=nw=1 $sample 2>&1 | Out-String
Check ($probe -match 'codec_name=hevc') 'sample video is HEVC' $probe
Check ($probe -match 'format_name=mov,') 'sample container is the mov family' $probe

# The metadata cache must start without this sample's entries (the run
# measures the fresh path; like the other sections, only this folder).
if (Test-Path $cacheDir) {
    Remove-Item (Join-Path $cacheDir 'dovi-*.rpu'), (Join-Path $cacheDir 'dovi-*.json') -Force -ErrorAction SilentlyContinue
}

# --- job builders (direct input: no filters, no boost, no grain) -------
function New-Job([string]$tag, [string]$outName) {
    $out = Join-Path $work $outName
    $json = @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 1,
      "source": "$($sample.Replace('\', '\\'))",
      "output": "$($out.Replace('\', '\\'))",
      "settings": {
        "speed": "Faster",
        "container": "Mkv",
        "rate_control": "Crf",
        "crf": 45.0,
        "filters": {}, "grain": { "mode": "Off" }
      },
      "state": { "state": "queued" }
    }
  ]
}
"@
    $jobFile = Join-Path $work "job-$tag.json"
    [IO.File]::WriteAllText($jobFile, $json, $utf8NoBom)
    $jobFile
}

function Run-Headless([string]$jobFile, [string]$tag) {
    $outF = Join-Path $work "run-$tag.out.txt"
    cmd /c "`"$exe`" --headless `"$jobFile`"" 1> $outF 2> (Join-Path $work "run-$tag.err.txt")
    $txt = Get-Content $outF -Raw
    $logM = [regex]::Match($txt, 'log=(\S+\.log)')
    $encLog = if ($logM.Success -and (Test-Path $logM.Groups[1].Value)) { Get-Content $logM.Groups[1].Value -Raw } else { '' }
    @{ txt = $txt; log = $encLog; exit = $LASTEXITCODE }
}

# --- cold run: profile 5 detected -> honest drop -------------------------
"`n-- cold run (60 s 4K DV P5 sample at CRF 45 - a few minutes)"
$cold = Run-Headless (New-Job 'cold' 'out-cold.mkv') 'cold'
Check ($cold.txt -match 'FINAL ok=true') 'cold encode finished OK' (([regex]::Match($cold.txt, 'FINAL reason: (.*)')).Groups[1].Value)
Check ($cold.log -match 'copying the video stream to an Annex-B bitstream') 'Annex-B detour ran for the MP4 source' 'no detour line'
Check ($cold.log -match 'extracting the DV layer: dovi_tool extract-') 'dovi_tool extracted the RPU' 'no extract line'
Check ($cold.log -match 'Dolby Vision profile 5 in the extracted RPU: encoding WITHOUT the DV layer') `
    'the P5 drop warning was logged' 'no drop warning'
Check ($cold.log -notmatch 'converting the RPU to profile 8\.1') 'no RPU conversion (disabled pending pixel remap)' 'conversion line present'
Check ($cold.log -notmatch 'stamped BT\.2020') 'no PQ stamp line' 'stamp line present'
Check ($cold.log -notmatch '--dolby-vision-rpu') 'the encoder got NO DV layer' '--dolby-vision-rpu present'

# --- the MKV carries no false HDR label ----------------------------------
$mkv = Join-Path $work 'out-cold.mkv'
$vp = & $ffp -v error -select_streams v:0 -show_entries stream=codec_name,color_primaries,color_transfer -of default=nw=1 $mkv 2>&1 | Out-String
Check ($vp -match 'codec_name=av1') 'output video is AV1' $vp
Check ($vp -notmatch 'color_primaries=bt2020' -and $vp -notmatch 'color_transfer=smpte2084') `
    'output is NOT labeled HDR (no wrong PQ stamp)' $vp
$ac = & $ffp -v error -select_streams a -show_entries stream=index -of csv=p=0 $mkv 2>&1 | Out-String
Check ($ac.Trim().Length -gt 0) 'audio tracks were copied into the MKV' 'no audio'

# --- no temp litter, no converted-cache entry -----------------------------
$left = @(Get-ChildItem $work -Filter '*dvannexb*'; Get-ChildItem $work -Filter '*dvtemp*'; Get-ChildItem $work -Filter '*.hevc')
Check ($left.Count -eq 0) 'no Annex-B / dvtemp leftovers' ($left.Name -join ', ')
Check (@(Get-ChildItem $cacheDir -Filter 'dovi-p81-*' -ErrorAction SilentlyContinue).Count -eq 0) `
    'no profile-8.1 cache entry written' 'p81 entry present'

# --- warm run: the cached raw RPU still shortens the path -----------------
"`n-- warm run (cached raw RPU, no detour, same warning, still no layer)"
$warm = Run-Headless (New-Job 'warm' 'out-warm.mkv') 'warm'
Check ($warm.txt -match 'FINAL ok=true') 'warm encode finished OK' (([regex]::Match($warm.txt, 'FINAL reason: (.*)')).Groups[1].Value)
Check ($warm.log -match 'reusing the cached dovi_tool extraction') 'warm run reused the cached raw RPU' 'no reuse line'
Check ($warm.log -notmatch 'dovi_tool extract-') 'warm run never extracted again' 'extract line present'
Check ($warm.log -notmatch 'Annex-B bitstream first') 'warm run never re-ran the detour' 'detour line present'
Check ($warm.log -match 'Dolby Vision profile 5 in the extracted RPU: encoding WITHOUT the DV layer') `
    'the P5 warning repeats on the warm run' 'no drop warning'
Check ($warm.log -notmatch '--dolby-vision-rpu') 'warm run also encodes without the DV layer' '--dolby-vision-rpu present'

$szC = (Get-Item $mkv).Length
$szW = (Get-Item (Join-Path $work 'out-warm.mkv')).Length
$rel = [Math]::Abs($szC - $szW) / [double][Math]::Max($szC, 1)
Check ($rel -lt 0.15) 'warm output size matches cold (+-15%)' "cold=$szC warm=$szW rel=$rel"

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
if ($fails.Count) { "`n$($fails.Count) FAILED"; exit 1 } else { "`nall checks passed" }
