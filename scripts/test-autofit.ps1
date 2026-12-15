# EssenCoder - auto FFT3D fitting end-to-end (AGENTS.md item 35).
#
# Drives the `--autofit` headless mode over real sources and checks:
#   1) cold run on a grainy film: probe steps logged, "denoise" verdict with
#      the bench-calibrated luma-only settings, the size ladder line, the
#      sigma 4..6 skip under the very-noisy limit, cache entry written;
#   2) warm run: served from the cache instantly, no probe steps at all;
#   3) a different crop signature re-analyses (and then caches that too);
#   4) an HDR film (Riddick) goes through the tonemap probe path fine;
#   5) a grain-free synthetic clip gets the clean-skip verdict;
#   6) killing the probe mid-run leaves no orphan vspipe/ffmpeg;
#   7) temp hygiene: every autofit-tmp-<pid> folder is gone afterwards;
#   8) the 1:1 comparison samples land next to the cache entry (three P6
#      PPMs of 480x270, all different) and a warm run serves them;
#   9) a synthetic VERY noisy clip (static noise): the grain meter is over
#      the 18% limit, sigma 4..6 are probed, and the size trade-off lifts
#      the verdict above sigma 2 (measured: sigma 4, -29% vs -19%).
#
# Expected verdicts are measurements, not guesses: Sample-ORIG (grainy)
# denoise=1 sigma=2 (shrink 12.8%); Riddick-ORIG is grainy too (15.1%) -
# it stands for the HDR path here; the skip branch uses a synthetic flat
# clip (lossless FFV1, measured shrink -19%: the filter removes nothing).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\test-autofit.ps1
#            [-Grainy <mkv>] [-Clean <mkv>] [-Keep]
param(
    [string]$Grainy = '',
    [string]$Clean = '',
    [switch]$Keep
)
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
# The two reference films live where the rest of the suite looks for them
# (Test-samples\X-ORIG.mkv). The 2026-12-12 fitting reports were measured from
# a temporary Opti\ working copy, so a file still sitting there is honoured.
function Find-Sample([string]$name) {
    foreach ($dir in @('', 'Opti')) {
        $p = if ($dir) { Join-Path $root "Test-samples\$dir\$name" }
             else { Join-Path $root "Test-samples\$name" }
        if (Test-Path $p) { return $p }
    }
    Join-Path $root "Test-samples\$name"
}
if (-not $Grainy) { $Grainy = Find-Sample 'Sample-ORIG.mkv' }
if (-not $Clean) { $Clean = Find-Sample 'Riddick-ORIG.mkv' }
$data = Join-Path $root 'target\debug\data'
$cache = Join-Path $data 'autofitcache'
$fails = 0

function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if ($ok) { Write-Host "  [PASS] $name" }
    else { $script:fails++; Write-Host "  [FAIL] $name :: $detail" }
}

# Runs the probe headless and returns @{ exit; text; secs }.
function Run-Autofit([string[]]$probeArgs) {
    $outF = Join-Path $env:TEMP "autofit-e2e-$PID.txt"
    $t0 = Get-Date
    cmd /c "`"$exe`" $($probeArgs -join ' ')" 1> $outF 2>&1
    [pscustomobject]@{
        exit = $LASTEXITCODE
        text = (Get-Content $outF -ErrorAction SilentlyContinue) -join "`n"
        secs = ((Get-Date) - $t0).TotalSeconds
    }
}

# The machine line: AUTOFIT denoise=N sigma=N shrink=N qual_y2=... ...
# (shrink can be negative: the filter made the frames bigger = clean film.)
function Get-Verdict([string]$text) {
    if ($text -match 'AUTOFIT denoise=(\d+) sigma=(-?[\d.]+) shrink=(-?[\d.]+) qual_y2=(\S+) qual_y3=(\S+) cached=(\d+) frames=(\S+)') {
        [pscustomobject]@{
            denoise = [int]$Matches[1]; sigma = [double]$Matches[2]
            shrink = [double]$Matches[3]; qual2 = $Matches[4]; qual3 = $Matches[5]
            cached = [int]$Matches[6]; frames = $Matches[7]
        }
    }
}

Write-Host "== EssenCoder auto-FFT3D fitting test =="
foreach ($f in @($exe, $ffmpeg,
        'target\debug\tools\vapoursynth\lib\site-packages\vapoursynth\vspipe.exe',
        'target\debug\tools\vapoursynth\plugins\fft3dneocl.dll',
        'target\debug\tools\vship\libvship.dll')) {
    $p = if ([IO.Path]::IsPathRooted($f)) { $f } else { Join-Path $root $f }
    if (-not (Test-Path $p)) { throw "missing: $p (cargo build + the Tools page first)" }
}
foreach ($s in @($Grainy, $Clean)) {
    if (-not (Test-Path $s)) { throw "source not found: $s" }
}

# --- 1) cold run on the grainy film ----------------------------------------
Write-Host "`n[1] cold probe on the grainy source"
Remove-Item (Join-Path $cache 'autofit-*.json') -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $cache 'autofit-*.meta') -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $cache 'autofit-*.ppm') -Force -ErrorAction SilentlyContinue
$gq = (Get-Item $Grainy).FullName; $cq = (Get-Item $Clean).FullName
$r1 = Run-Autofit @("--autofit", "`"$gq`"")
$v1 = Get-Verdict $r1.text
Check ($r1.exit -eq 0) 'cold run exits 0' "exit=$($r1.exit)"
Check ($null -ne $v1) 'machine line printed' $r1.text.Substring([Math]::Max(0, $r1.text.Length - 300))
Check ($v1.cached -eq 0) 'cold run is not a cache hit'
Check ($null -ne $v1 -and $v1.denoise -eq 1) 'grainy film gets a denoise verdict' "denoise=$($v1.denoise)"
Check ($null -ne $v1 -and $v1.shrink -ge 8.0) 'measured complexity drop over the 8% grain bar' "shrink=$($v1.shrink)"
Check ($null -ne $v1 -and @(2.0, 3.0, 4.0, 5.0, 6.0) -contains $v1.sigma) 'sigma is a measured ladder value' "sigma=$($v1.sigma)"
$reason = if ($r1.text -match 'AUTOFIT reason: (.+)') { $Matches[1] } else { '' }
Check ($reason -match 'luma') 'reason says luma-only' $reason
# The size ladder line (chosen sigma starred): every measured rung prints
# its PNG-byte saving and detail score.
Check ($r1.text -match 'AUTOFIT ladder s2[^|]+\|\s+s3\*?\s') 'ladder line printed with the 2/3 rungs'
# This source measures ~13% of grain, below the 18% very-noisy limit: the
# strong rungs must NOT be probed (their rounds still advance the bar).
Check ($r1.text -match 'sigma 4\.\.6 not measured') 'below the very-noisy limit the strong rungs are skipped'
Check ($r1.text -match '\[autofit \d+/\d+\] sampling brightness') 'brightness sampling steps logged'
Check ($r1.text -match '\[autofit \d+/\d+\] test frame') 'PNG candidate steps logged'
Check ($r1.text -match '\[autofit \d+/\d+\] detail check') 'detail (SSIMULACRA2) steps logged'
$cacheFiles = @(Get-ChildItem $cache -Filter 'autofit-*.json' -ErrorAction SilentlyContinue)
Check ($cacheFiles.Count -ge 1) 'cache entry written' "count=$($cacheFiles.Count)"

# --- 2) warm run: served from the cache, no tools ---------------------------
Write-Host "`n[2] warm probe on the same source (cache)"
$r2 = Run-Autofit @("--autofit", "`"$gq`"")
$v2 = Get-Verdict $r2.text
Check ($r2.exit -eq 0 -and $null -ne $v2) 'warm run exits 0 with a line'
Check ($v2.cached -eq 1) 'warm run reports cached=1' "cached=$($v2.cached)"
Check ($v2.denoise -eq $v1.denoise -and $v2.sigma -eq $v1.sigma) 'verdict identical to the fresh one'
Check ($r2.secs -lt 10) 'warm answer is instant' "$([math]::Round($r2.secs,1)) s"
Check ($r2.text -notmatch '\[autofit \d+/\d+\]') 'warm run does no probe step'

# --- 3) a different crop is a different feed (re-analyse) -------------------
Write-Host "`n[3] crop signature invalidates the fit"
$r3 = Run-Autofit @("--autofit", "`"$gq`"", "--autofit-crop", "0,0,0,120")
$v3 = Get-Verdict $r3.text
Check ($r3.exit -eq 0 -and $null -ne $v3) 'cropped run exits 0 with a line'
Check ($v3.cached -eq 0) 'crop change re-analyses (no wrong-cache reuse)' "cached=$($v3.cached)"
$cacheFiles = @(Get-ChildItem $cache -Filter 'autofit-*.json' -ErrorAction SilentlyContinue)
Check ($cacheFiles.Count -ge 2) 'the cropped fit is cached too' "count=$($cacheFiles.Count)"
$r3b = Run-Autofit @("--autofit", "`"$gq`"", "--autofit-crop", "0,0,0,120")
$v3b = Get-Verdict $r3b.text
Check ($v3b.cached -eq 1 -and $v3b.sigma -eq $v3.sigma) 'cropped fit served from cache'

# --- 4) the HDR film through the tonemap probe path --------------------------
# Riddick is a DV/HDR source: its PNGs go through the bench's Hable chain.
# (Measured: it is a grainy film too - the verdict is the point of [5], not
# of this one. What this section proves is the HDR feed path + cache.)
Write-Host "`n[4] probe on the HDR film"
$r4 = Run-Autofit @("--autofit", "`"$cq`"")
$v4 = Get-Verdict $r4.text
Check ($r4.exit -eq 0 -and $null -ne $v4) 'HDR run exits 0 with a line' "exit=$($r4.exit)"
Check ($v4.cached -eq 0) 'HDR run is a cold probe' "cached=$($v4.cached)"
Check ($r4.text -match '\[autofit \d+/\d+\] detail check') 'HDR detail (SSIMULACRA2) steps ran'
$cacheFiles = @(Get-ChildItem $cache -Filter 'autofit-*.json' -ErrorAction SilentlyContinue)
Check ($cacheFiles.Count -ge 3) 'HDR fit cached too' "count=$($cacheFiles.Count)"
$r4b = Run-Autofit @("--autofit", "`"$cq`"")
$v4b = Get-Verdict $r4b.text
Check ($v4b.cached -eq 1 -and $v4b.sigma -eq $v4.sigma) 'HDR fit served from cache'

# --- 5) a grain-free synthetic clip gets the skip verdict --------------------
# Flat gray + a black box encoded lossless (FFV1): zero film grain, zero
# compression noise. The test filter removes nothing there - measured
# shrink -19% (it makes the PNG bigger) - so the probe must skip.
# (Smooth-but-detailed lavfi sources like gradients/mandelbrot measure
# ~10%: their edge dither reads as grain. Flat content is the true zero.)
Write-Host "`n[5] synthetic clean clip (the skip branch)"
$work = Join-Path $root 'Test-samples\bench\autofit'
New-Item -ItemType Directory -Path $work -Force | Out-Null
$stamp = (Get-Date).Ticks
$cleanSynth = Join-Path $work "clean-synthetic-$stamp.mkv"
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i `"color=c=0x808080:s=1920x1080:r=24,drawbox=x=100:y=100:w=400:h=200:color=black:t=fill`" -t 48 -pix_fmt yuv420p -c:v ffv1 `"$cleanSynth`""
Check ($LASTEXITCODE -eq 0) 'synthetic clip generated' "ffmpeg exit=$($LASTEXITCODE)"
$r5 = Run-Autofit @("--autofit", "`"$cleanSynth`"")
$v5 = Get-Verdict $r5.text
Check ($r5.exit -eq 0 -and $null -ne $v5) 'synthetic run exits 0 with a line' "exit=$($r5.exit)"
Check ($null -ne $v5 -and $v5.denoise -eq 0) 'clean clip skips the denoiser' "denoise=$($v5.denoise) shrink=$($v5.shrink)"
Check ($null -ne $v5 -and $v5.shrink -lt 8.0) 'measured shrink stays under the 8% bar' "shrink=$($v5.shrink)"
$reason5 = if ($r5.text -match 'AUTOFIT reason: (.+)') { $Matches[1] } else { '' }
Check ($reason5 -match 'clean film') 'reason says the film is clean' $reason5
$r5b = Run-Autofit @("--autofit", "`"$cleanSynth`"")
$v5b = Get-Verdict $r5b.text
Check ($v5b.cached -eq 1 -and $v5b.denoise -eq 0) 'clean verdict served from cache'
if (-not $Keep) { Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue }

# --- 6) killing the probe mid-run leaves no orphan ---------------------------
Write-Host "`n[6] kill mid-run: no orphan children"
Remove-Item (Join-Path $cache 'autofit-*.json') -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $cache 'autofit-*.meta') -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $cache 'autofit-*.ppm') -Force -ErrorAction SilentlyContinue
$killOut = Join-Path $env:TEMP "autofit-kill-$PID.txt"
Remove-Item $killOut -Force -ErrorAction SilentlyContinue
$p = Start-Process -FilePath $exe -ArgumentList @('--autofit', "`"$gq`"") `
    -RedirectStandardOutput $killOut -PassThru -NoNewWindow
# Wait until the PNG phase started (children are then live)...
$seen = $false
$deadline = (Get-Date).AddMinutes(5)
while ((Get-Date) -lt $deadline) {
    $txt = Get-Content $killOut -Raw -ErrorAction SilentlyContinue
    if ($txt -match 'candidate ') { $seen = $true; break }
    if ($p.HasExited) { break }
    Start-Sleep -Milliseconds 500
}
Check $seen 'the run reached the frame phase before the kill'
if (-not $p.HasExited) {
    Stop-Process -Id $p.Id -Force
    $p.WaitForExit()
}
# The spawn job guard kills every child with the process; give the OS a beat.
Start-Sleep -Seconds 4
$orphans = @(Get-Process vspipe, ffmpeg -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -like (Join-Path $root 'target\debug\tools\*') })
Check ($orphans.Count -eq 0) 'no vspipe/ffmpeg survived the kill' ($orphans.Name -join ',')

# --- 7) temp hygiene: no autofit-tmp-* with a dead pid ----------------------
Write-Host "`n[7] temp hygiene"
$dead = @(Get-ChildItem $data -Directory -Filter 'autofit-tmp-*' -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^autofit-tmp-(\d+)$' -and -not (Get-Process -Id ([int]$Matches[1]) -ErrorAction SilentlyContinue) })
# The killed run's folder may still sit there (a killed process cannot
# clean up) - the NEXT run must sweep it.
if ($dead.Count -ge 1) {
    Write-Host "  (leftover from the killed run: $($dead.Name -join ', ') - sweeping via a new run)"
}
$r6 = Run-Autofit @("--autofit", "`"$gq`"")  # warm cache = seconds
Check ($r6.exit -eq 0) 'the sweep run exits 0'
$dead2 = @(Get-ChildItem $data -Directory -Filter 'autofit-tmp-*' -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -match '^autofit-tmp-(\d+)$' -and -not (Get-Process -Id ([int]$Matches[1]) -ErrorAction SilentlyContinue) })
Check ($dead2.Count -eq 0) 'the next run swept the dead leftover folder' ($dead2.Name -join ',')

# --- 8) the 1:1 comparison samples (Denoise page pictures) -------------------
# A fresh analysis renders three 480x270 PPMs beside its cache entry (the
# reference, the recommended strength, one sigma too strong). They are
# cached with the fit and removed with it. A cold run pays ~1-2 s for
# them; a warm run just serves the files.
Write-Host "`n[8] comparison samples on disk"
Remove-Item (Join-Path $cache 'autofit-*.json') -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $cache 'autofit-*.meta') -Force -ErrorAction SilentlyContinue
Remove-Item (Join-Path $cache 'autofit-*.ppm') -Force -ErrorAction SilentlyContinue
$r7 = Run-Autofit @("--autofit", "`"$gq`"")
$v7 = Get-Verdict $r7.text
Check ($r7.exit -eq 0 -and $null -ne $v7 -and $v7.cached -eq 0) 'fresh run for the samples' "exit=$($r7.exit)"
$sl = $null
if ($r7.text -match 'AUTOFIT samples frame=(\d+) region=(\d+),(\d+),(\d+)x(\d+) over_sigma=([\d.]+) over_qual=(\S+) files=(.+)') {
    $sl = [pscustomobject]@{
        frame = [int]$Matches[1]; x = [int]$Matches[2]; y = [int]$Matches[3]
        w = [int]$Matches[4]; h = [int]$Matches[5]; over = [double]$Matches[6]
    }
}
Check ($null -ne $sl) 'the samples machine line printed' $r7.text.Substring([Math]::Max(0, $r7.text.Length - 200))
Check ($r7.text -match '\[autofit \d+/\d+\] comparison picture off') 'the three picture steps logged'
if ($null -ne $sl) {
    Check ($sl.frame -gt 0) 'the sample frame number is real' ($sl.frame)
    Check (($sl.x % 2) -eq 0 -and ($sl.y % 2) -eq 0) 'the region origin is even-aligned' "$($sl.x),$($sl.y)"
    Check ($sl.w -eq 480 -and $sl.h -eq 270) 'the region is the 480x270 window' "$($sl.w)x$($sl.h)"
    Check ($sl.over -gt $v7.sigma) 'the too-strong sigma is above the chosen one' "over=$($sl.over) sigma=$($v7.sigma)"
}
$ppms = @{}
foreach ($k in @('off', 'best', 'over')) {
    $f = @(Get-ChildItem $cache -Filter "autofit-*.sample-$k.ppm" -ErrorAction SilentlyContinue)
    Check ($f.Count -eq 1) "sample $k written" "count=$($f.Count)"
    if ($f.Count -eq 1) {
        $bytes = [IO.File]::ReadAllBytes($f[0].FullName)
        $head = [Text.Encoding]::ASCII.GetString($bytes[0..14])
        Check ($head.StartsWith('P6') -and $head -match '480\s+270') "sample $k is a P6 480x270 PPM" $head
        $hash = [BitConverter]::ToString(([Security.Cryptography.SHA256]::Create()).ComputeHash($bytes))
        $ppms[$k] = $hash
    }
}
Check ($ppms.ContainsKey('off') -and $ppms['off'] -ne $ppms['best']) 'the reference differs from the recommended'
Check ($ppms.ContainsKey('over') -and $ppms['off'] -ne $ppms['over'] -and $ppms['best'] -ne $ppms['over']) 'the too-strong picture differs from both'
$r7b = Run-Autofit @("--autofit", "`"$gq`"")
Check ($r7b.text -match 'AUTOFIT samples ') 'a warm run serves the pictures from the cache'
$ppms2 = @(Get-ChildItem $cache -Filter 'autofit-*.sample-*.ppm' -ErrorAction SilentlyContinue)
Check ($ppms2.Count -eq 3) 'the warm run did not rewrite or orphan files' "count=$($ppms2.Count)"

# --- 9) very noisy synthetic: the extended ladder + the size climb -----------
# Static (spatial) uniform noise, strength 8: temporal fusion cannot remove
# it, so every sigma has to work spatially and the ladder shows a real SIZE
# gradient. Measured 2026-12-13 (calibration run): grain meter ~40%,
#   s2 -19.3% 78/100 | s3 -22.5% 74/100 | s4* -29.3% 69/100 | s5 -32.8% 67 | s6 -33.0% 67
# -> sigma 4 accepted: +4 points of saved complexity per step, above the
# 55/100 floor. (sigma 3's own score sits near the 75 bar, so the accepted
# sigma is 3 or 4 depending on small byte jitter - 2 is impossible: the
# climb over the bar always pays here.)
Write-Host "`n[9] very noisy synthetic (extended ladder + size trade-off)"
$work9 = Join-Path $root 'Test-samples\bench\autofit-noisy'
New-Item -ItemType Directory -Path $work9 -Force | Out-Null
$noisySynth = Join-Path $work9 "noisy-synthetic-8-$stamp.mkv"
$fc9 = 'color=c=0x808080:s=848x480:r=24,noise=c0s=8:c0f=u:c1s=8:c1f=u:c2s=8:c2f=u'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i `"$fc9`" -t 20 -pix_fmt yuv420p -c:v ffv1 `"$noisySynth`""
Check ($LASTEXITCODE -eq 0) 'very noisy clip generated' "ffmpeg exit=$($LASTEXITCODE)"
$r9 = Run-Autofit @("--autofit", "`"$noisySynth`"")
$v9 = Get-Verdict $r9.text
Check ($r9.exit -eq 0 -and $null -ne $v9) 'noisy run exits 0 with a line' "exit=$($r9.exit)"
Check ($null -ne $v9 -and $v9.denoise -eq 1) 'noisy clip gets a denoise verdict'
Check ($null -ne $v9 -and $v9.shrink -ge 18.0) 'grain meter over the 18% very-noisy limit' "shrink=$($v9.shrink)"
Check ($r9.text -notmatch 'sigma 4\.\.6 not measured') 'the strong rungs were probed'
Check ($r9.text -match 'candidate y4') 'sigma 4 PNG round logged'
Check ($r9.text -match 'candidate y6') 'sigma 6 PNG round logged'
Check ($r9.text -match 'detail check on frame \d+ \(sigma 5\)') 'sigma 5 detail round logged'
Check ($r9.text -match 'AUTOFIT ladder s2 .* s3 .* s4\*? .* s5 .* s6 ') 'ladder shows all five rungs'
Check ($null -ne $v9 -and @(3.0, 4.0) -contains $v9.sigma) 'the size climb beats sigma 2' "sigma=$($v9.sigma)"
$reason9 = if ($r9.text -match 'AUTOFIT reason: (.+)') { $Matches[1] } else { '' }
if ($v9.sigma -gt 3.0) {
    Check ($reason9 -match 'wins on size') 'reason names the size trade-off' $reason9
}
$r9b = Run-Autofit @("--autofit", "`"$noisySynth`"")
$v9b = Get-Verdict $r9b.text
Check ($v9b.cached -eq 1 -and $v9b.sigma -eq $v9.sigma) 'the traded verdict is cached'
if (-not $Keep) { Remove-Item $work9 -Recurse -Force -ErrorAction SilentlyContinue }

if (-not $Keep) {
    Remove-Item (Join-Path $env:TEMP "autofit-e2e-$PID.txt") -Force -ErrorAction SilentlyContinue
    Remove-Item $killOut -Force -ErrorAction SilentlyContinue
}

Write-Host ""
if ($fails -eq 0) { Write-Host "ALL PASS"; exit 0 }
Write-Host "$fails FAILURE(S)"; exit 1
