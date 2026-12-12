# EssenCoder - e2e test: Dolby Vision Profile 5 from an MP4 - passthrough.
#
# History: a P5 purchase in MP4 encoded violet; converting only the RPU
# metadata to 8.1 relabelled pixels that live in Dolby Vision's own color
# space (measured 2026-12-12). The proven route (StaxRip comparison,
# AGENTS.md item 31) keeps the RPU UNTOUCHED and lets the player convert
# colors at render time, which needs the container-level Dolby Vision
# configuration record: mkvmerge writes it (ffmpeg cannot, measured), so
# the MKV mux runs through mkvmerge first for any DV output. The app then:
#   - reads the profile (with the ffmpeg Annex-B detour when dovi_tool
#     cannot open the container),
#   - re-embeds the P5 RPU untouched (--dolby-vision-rpu) + the three
#     proven color flags (primaries 9 / transfer 16 / range 1, NO matrix),
#   - muxes via mkvmerge (record) -> ffmpeg (audio/subtitles preserved),
#   - caches the raw RPU and reuses it on the warm run.
# A source whose container declares profile 5 goes through the same
# passthrough (the old skip gate is gone).
#
# Checks (needs the movie, like the other DV sections - it skips itself):
#   1. a 60 s cut is probed as hevc in the mov family;
#   2. cold job: Annex-B detour line, dovi_tool extract, the P5 embed
#      line, --dolby-vision-rpu + the exact color flags, the mkvmerge
#      record step, FINAL ok;
#   3. ffprobe of the final MKV: AV1, DOVI configuration record with
#      dv_profile=10, bt2020/smpte2084 with NO matrix label, audio copied;
#   4. no Annex-B / dvtemp / dvstep-temp leftovers, no dovi-p81 entry;
#   5. warm job: cached raw RPU reused, no re-extraction, mkvmerge still
#      writes the record, sizes match +-15 %;
#   6. crop job: the L5 guard runs on the P5 RPU (rewrite/verified or a
#      stated reason it cannot break), the cropped size lands, and the
#      record is still written.
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-dovi-mp4.ps1
#               [-Movie <path.mp4>]   keep work files with -Keep
param([switch]$Keep, [string]$Movie = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ff = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffp = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$mkvmerge = Join-Path $root 'target\debug\tools\mkvmerge\mkvmerge.exe'
$work = Join-Path $root 'Test-samples\bench\dovimp4'
$cacheDir = Join-Path $root 'target\debug\data\hdrcache'
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
if (-not (Test-Path $exe)) { throw "missing $exe (cargo build first)" }
if (-not (Test-Path $mkvmerge)) {
    throw "missing $mkvmerge - the DV mux step needs it (Tools page install)"
}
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
"dovi_tool MP4 P5 passthrough e2e on: $Movie"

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

# --- job builders (direct input: no filters unless asked, no boost) -----
function New-Job([string]$tag, [string]$outName, [string]$filtersJson = '{}') {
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
        "filters": $filtersJson, "grain": { "mode": "Off" }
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

# --- cold run: profile 5 detected -> untouched embed + mkvmerge record --
"`n-- cold run (60 s 4K DV P5 sample at CRF 45 - a few minutes)"
$cold = Run-Headless (New-Job 'cold' 'out-cold.mkv') 'cold'
Check ($cold.txt -match 'FINAL ok=true') 'cold encode finished OK' (([regex]::Match($cold.txt, 'FINAL reason: (.*)')).Groups[1].Value)
Check ($cold.log -match 'copying the video stream to an Annex-B bitstream') 'Annex-B detour ran for the MP4 source' 'no detour line'
Check ($cold.log -match 'extracting the DV layer: dovi_tool extract-') 'dovi_tool extracted the RPU' 'no extract line'
Check ($cold.log -match 'Dolby Vision profile 5: re-embedding the RPU untouched') `
    'the P5 passthrough line was logged' 'no passthrough line'
Check ($cold.log -notmatch 'converting the RPU to profile 8\.1') 'no RPU conversion (player-side colors)' 'conversion line present'
Check ($cold.log -match '--dolby-vision-rpu') 'the encoder got the P5 RPU' '--dolby-vision-rpu missing'
Check ($cold.log -match '--color-primaries 9 --transfer-characteristics 16 --color-range 1') `
    'the encoder got the three P5 color flags' (([regex]::Match($cold.log, '(?m)^.*color-primaries.*$')).Value)
Check ($cold.log -notmatch 'matrix-coefficients') 'no matrix flag on a P5 encode (ICtCp pixels)' 'matrix flag present'
Check ($cold.log -match 'writing the container record with mkvmerge') 'the mkvmerge DV-record step ran' 'no mkvmerge step line'
Check ($cold.log -match 'mkvmerge: Dolby Vision record written') 'mkvmerge reported success' 'no record-written line'

# --- the final MKV carries the DV record and the P5 colors ---------------
$mkv = Join-Path $work 'out-cold.mkv'
$vp = & $ffp -v error -select_streams v:0 -show_streams -of json $mkv 2>&1 | Out-String
Check ($vp -match '"codec_name":\s*"av1"') 'output video is AV1' $vp
Check ($vp -match 'DOVI configuration record' -and $vp -match '"dv_profile":\s*10') `
    'the MKV carries the Dolby Vision record (dv_profile 10)' 'no DOVI side data'
Check ($vp -match '"dv_bl_signal_compatibility_id":\s*0') 'the record declares no HDR10 fallback (P5)' 'unexpected bl id'
Check ($vp -match '"color_primaries":\s*"bt2020"' -and $vp -match '"color_transfer":\s*"smpte2084"') `
    'output is labeled BT.2020 + PQ (the three flags landed)' $vp
Check ($vp -notmatch '"color_space":\s*"bt2020nc"') 'no bt2020nc matrix in the output' 'matrix label present'
$ac = & $ffp -v error -select_streams a -show_entries stream=index -of csv=p=0 $mkv 2>&1 | Out-String
Check ($ac.Trim().Length -gt 0) 'audio tracks were copied into the MKV' 'no audio'

# --- no temp litter, no converted-cache entry -----------------------------
$left = @(Get-ChildItem $work -Filter '*dvannexb*'; Get-ChildItem $work -Filter '*dvtemp*';
    Get-ChildItem $work -Filter '*.hevc'; Get-ChildItem $work -Filter '*dvstep-temp*')
Check ($left.Count -eq 0) 'no Annex-B / dvtemp / dvstep leftovers' ($left.Name -join ', ')
Check (@(Get-ChildItem $cacheDir -Filter 'dovi-p81-*' -ErrorAction SilentlyContinue).Count -eq 0) `
    'no profile-8.1 cache entry written' 'p81 entry present'

# --- warm run: the cached raw RPU still shortens the path -----------------
"`n-- warm run (cached raw RPU, no detour, record still written)"
$warm = Run-Headless (New-Job 'warm' 'out-warm.mkv') 'warm'
Check ($warm.txt -match 'FINAL ok=true') 'warm encode finished OK' (([regex]::Match($warm.txt, 'FINAL reason: (.*)')).Groups[1].Value)
Check ($warm.log -match 'reusing the cached dovi_tool extraction') 'warm run reused the cached raw RPU' 'no reuse line'
Check ($warm.log -notmatch 'dovi_tool extract-') 'warm run never extracted again' 'extract line present'
Check ($warm.log -notmatch 'Annex-B bitstream first') 'warm run never re-ran the detour' 'detour line present'
Check ($warm.log -match 'Dolby Vision profile 5: re-embedding the RPU untouched') `
    'the P5 passthrough repeats on the warm run' 'no passthrough line'
Check ($warm.log -match 'mkvmerge: Dolby Vision record written') 'the warm run also writes the DV record' 'no record-written line'
$wvp = & $ffp -v error -select_streams v:0 -show_streams -of json (Join-Path $work 'out-warm.mkv') 2>&1 | Out-String
Check ($wvp -match '"dv_profile":\s*10') 'warm MKV carries the DV record too' 'no DOVI side data'

$szC = (Get-Item $mkv).Length
$szW = (Get-Item (Join-Path $work 'out-warm.mkv')).Length
$rel = [Math]::Abs($szC - $szW) / [double][Math]::Max($szC, 1)
Check ($rel -lt 0.15) 'warm output size matches cold (+-15%)' "cold=$szC warm=$szW rel=$rel"

# --- crop run: the L5 guard on a P5 RPU ----------------------------------
"`n-- crop run (64 px top+bottom: L5 guard + DV record on the cropped frame)"
$crop = Run-Headless (New-Job 'crop' 'out-crop.mkv' '{"crop": {"left": 0, "top": 64, "right": 0, "bottom": 64}}') 'crop'
Check ($crop.txt -match 'FINAL ok=true') 'crop encode finished OK' (([regex]::Match($crop.txt, 'FINAL reason: (.*)')).Groups[1].Value)
Check ($crop.log -match 'checking the L5 active-area metadata') 'the L5 guard ran on the P5 RPU' 'no guard line'
Check ($crop.log -match 'rewritten for the crop and verified|no L5 geometry|already describes a full frame') `
    'the L5 guard gave its verdict' 'no verdict line'
Check ($crop.log -notmatch 'encoding WITHOUT the DV layer') 'the L5 guard did not drop the P5 layer' 'layer dropped'
Check ($crop.log -match '--dolby-vision-rpu') 'the crop encode still carries the P5 RPU' '--dolby-vision-rpu missing'
Check ($crop.log -match 'mkvmerge: Dolby Vision record written') 'the crop output got the DV record' 'no record-written line'
$cp = & $ffp -v error -select_streams v:0 -show_entries stream=width,height -of default=nw=1 (Join-Path $work 'out-crop.mkv') 2>&1 | Out-String
Check ($cp -match 'width=3840' -and $cp -match 'height=2032') 'the crop landed (3840x2032)' $cp
$cvp = & $ffp -v error -select_streams v:0 -show_streams -of json (Join-Path $work 'out-crop.mkv') 2>&1 | Out-String
Check ($cvp -match '"dv_profile":\s*10') 'crop MKV carries the DV record too' 'no DOVI side data'

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
if ($fails.Count) { "`n$($fails.Count) FAILED"; exit 1 } else { "`nall checks passed" }
