# EssenCoder - e2e test: Dolby Vision extraction from an MP4 (P5 -> 8.1).
#
# The Avengers failure: a Dolby Vision Profile 5 purchase in MP4. dovi_tool
# only reads Matroska and raw HEVC ("Invalid input file type"), the
# container declares no HDR at all, and the P5 base layer's pixel values
# are unusable without the RPU mapping - a naive encode comes out violet.
# The pipeline must: copy the HEVC stream to Annex-B with ffmpeg, extract
# the RPU, convert it to profile 8.1 (dovi_tool editor, mode 3), stamp
# BT.2020 + PQ color flags on the output, and cache the result.
#
# Checks (needs the movie, like the other DV sections - it skips itself):
#   1. a 60 s cut is probed as hevc in the mov family;
#   2. cold job: Annex-B detour line, dovi_tool extract, profile-5
#      detection, conversion + verification, color stamp line, FINAL ok;
#   3. the encoder got the converted RPU (dovi-p81-<hash>.rpu in its line);
#   4. ffprobe of the MKV: smpte2084 + bt2020 + audio tracks copied;
#   5. no Annex-B / dvtemp leftovers anywhere;
#   6. warm job: "reusing the cached profile-8.1" line, zero tool calls.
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
"dovi_tool MP4 e2e on: $Movie"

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
# measures the fresh path; like the other sections, only its own files).
if (Test-Path $cacheDir) {
    $key = 'sample.mp4'  # entries are keyed by full path; clear this folder fully:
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

# --- cold run: the whole new pipeline ---------------------------------
"`n-- cold run (60 s 4K DV P5 sample at CRF 45 - a few minutes)"
$cold = Run-Headless (New-Job 'cold' 'out-cold.mkv') 'cold'
Check ($cold.txt -match 'FINAL ok=true') 'cold encode finished OK' (([regex]::Match($cold.txt, 'FINAL reason: (.*)')).Groups[1].Value)
Check ($cold.log -match 'copying the video stream to an Annex-B bitstream') 'Annex-B detour ran for the MP4 source' 'no detour line'
Check ($cold.log -match 'extracting the DV layer: dovi_tool extract-') 'dovi_tool extracted the RPU' 'no extract line'
Check ($cold.log -match 'Dolby Vision profile 5 detected: converting the RPU to profile 8\.1') 'profile 5 detected and conversion started' 'no detection line'
Check ($cold.log -match 'RPU converted to profile 8\.1 and verified') 'converted RPU verified' 'no verify line'
Check ($cold.log -match 'stamped BT\.2020 primaries \+ PQ transfer') 'the color-stamp line was logged' 'no stamp line'
Check ($cold.log -match '--dolby-vision-rpu (\S*dovi-p81-\S+\.rpu)') 'the encoder got the converted (p81) RPU' 'no --dolby-vision-rpu to a dovi-p81 file'

# --- the MKV must be a proper HDR10-flagged file ------------------------
$mkv = Join-Path $work 'out-cold.mkv'
$vp = & $ffp -v error -select_streams v:0 -show_entries stream=codec_name,color_primaries,color_transfer,color_space -of default=nw=1 $mkv 2>&1 | Out-String
Check ($vp -match 'codec_name=av1') 'output video is AV1' $vp
Check ($vp -match 'color_primaries=bt2020') 'output primaries stamped bt2020' $vp
Check ($vp -match 'color_transfer=smpte2084') 'output transfer stamped PQ (smpte2084)' $vp
$ac = & $ffp -v error -select_streams a -show_entries stream=index -of csv=p=0 $mkv 2>&1 | Out-String
Check ($ac.Trim().Length -gt 0) 'audio tracks were copied into the MKV' 'no audio'

# --- no temp litter -----------------------------------------------------
$left = @(Get-ChildItem $work -Filter '*dvannexb*'; Get-ChildItem $work -Filter '*dvtemp*'; Get-ChildItem $work -Filter '*.hevc')
Check ($left.Count -eq 0) 'no Annex-B / dvtemp leftovers' ($left.Name -join ', ')
$coldP81 = @(Get-ChildItem $cacheDir -Filter 'dovi-p81-*.rpu' -ErrorAction SilentlyContinue)
$coldRaw = @(Get-ChildItem $cacheDir -Filter 'dovi-*.rpu' -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -notlike 'dovi-p81-*' })
Check ($coldP81.Count -eq 1) 'converted RPU cached under its own kind' "found $($coldP81.Count)"
Check ($coldRaw.Count -ge 1) 'raw RPU also cached' "found $($coldRaw.Count)"

# --- warm run: cached converted RPU, zero extraction tool calls ---------
"`n-- warm run (must reuse the cache end to end)"
$warm = Run-Headless (New-Job 'warm' 'out-warm.mkv') 'warm'
Check ($warm.txt -match 'FINAL ok=true') 'warm encode finished OK' (([regex]::Match($warm.txt, 'FINAL reason: (.*)')).Groups[1].Value)
Check ($warm.log -match 'reusing the cached profile-8\.1 Dolby Vision RPU') 'warm run reused the cached converted RPU' 'no reuse line'
Check ($warm.log -notmatch 'dovi_tool extract-') 'warm run never extracted again' 'extract line present'
Check ($warm.log -notmatch 'Annex-B bitstream first') 'warm run never re-ran the detour' 'detour line present'

$szC = (Get-Item $mkv).Length
$szW = (Get-Item (Join-Path $work 'out-warm.mkv')).Length
$rel = [Math]::Abs($szC - $szW) / [double][Math]::Max($szC, 1)
Check ($rel -lt 0.15) 'warm output size matches cold (+-15%)' "cold=$szC warm=$szW rel=$rel"

if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }
if ($fails.Count) { "`n$($fails.Count) FAILED"; exit 1 } else { "`nall checks passed" }
