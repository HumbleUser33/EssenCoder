# ============================================================================
# New-verdict bench for the XPSNR detail rule (user decision 2026-12-19:
# keep XPSNR for the Denoise "Analyze film" metric and RE-DEFINE what is a
# good verdict against real encodes - the /100 SSIMULACRA2 bars cannot map
# to dB (autofit-xpsnr-calib.md: overlap), and vs-zip's CPU SSIMULACRA2 is
# NOT the VShip metric (vszip-ssim-check.md: up to 17 points apart).
#
#   .\scripts\probe-autofit-verdicts.ps1
#
# Rule agreed BEFORE measuring:
#   * the user judges each encode at normal viewing distance:
#     OK (still film-like) or TROP ABIMÉ (plastic/waxy, smeared detail);
#   * monotone assumption: a strength too strong implies stronger ones too;
#   * T_min: max(XPSNR_Y @ sigma 3 | sigma 3 judged bad) < T_min <
#     min(XPSNR_Y @ sigma 3 | sigma 3 judged good);
#   * T_floor: same shape over the judged ladder rungs above 3;
#   * if no threshold separates the sets -> STOP and discuss again.
#
# For each source (the 5 titles + the synthetic very-noisy clip): a 25 s
# clip is stream-copied around the middle probe frame, then encoded through
# the app's own headless pipeline (MKV video-only so Dolby Vision plays
# correctly, CRF 28 = the shipped default, Speed Fast) with: no denoiser,
# luma bt5 sigma 2, sigma 3 (and sigma 4, 5 when the grain meter says the
# film is very noisy, >= 18 %). Filenames carry the strength: watching is
# not blind, the recorded XPSNR_Y values are NOT shown to the judge.
# Outputs -> Test-samples\bench\verdicts\ (GRILLE.md + encode-report.md).
# ============================================================================
param([switch]$Extra)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$vsRoot = Join-Path $root 'target\debug\tools\vapoursynth'
$vspipe = Join-Path $vsRoot 'lib\site-packages\vapoursynth\vspipe.exe'
$env:PATH = "$vsRoot;$env:PATH"
$calib = Join-Path $root 'Test-samples\bench\xpsnr-calib'
$work = Join-Path $root 'Test-samples\bench\verdicts'
if (-not (Test-Path $work)) { New-Item -ItemType Directory -Force -Path $work | Out-Null }

$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }

$CLIP_SECS = 25
$CRF = 28

function Source-Fps([string]$file) {
    $r = cmd /c "`"$ffprobe`" -v error -select_streams v:0 -show_entries stream=r_frame_rate -of default=nw=1:nk=1 `"$file`""
    $frac = ($r | Select-Object -First 1)
    if ($frac -match '^(\d+)/(\d+)$') { return [double]$Matches[1] / [double]$Matches[2] }
    return 24.0
}
function Run-Autofit([string]$src) {
    $out = Join-Path $work ("af-" + (Split-Path $src -Leaf) + ".txt")
    cmd /c "`"$exe`" --autofit `"$src`" 1> `"$out`" 2> `"$out.err.txt`"" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "autofit failed on $src (exit=$LASTEXITCODE)" }
    $t = ((Get-Content $out) -join "`n")
    if ($t -notmatch 'AUTOFIT denoise=\d sigma=[\d.]+ shrink=([\d.]+).*frames=([\d+]+)') {
        throw "no AUTOFIT line for $src"
    }
    @{ shrink = [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture)
       frames = ($Matches[2] -split '\+' | ForEach-Object { [int]$_ }) }
}

# XPSNR_Y of a rung when the calibration probe has no per-frame JSON for it
# (the app's exact detail geometry, vszip XPSNR temporal=False).
function Xpsnr-Rung([string]$srcFile, [double]$sigma) {
    $tag = "$sigma" -replace '\.0$', ''
    $o = cmd /c "`"$exe`" --index-prewarm `"$srcFile`" 2>&1"
    $lwi = (($o -join "`n") | Select-String -Pattern 'path=(.+\.lwi)' | Select-Object -First 1)
    if (-not $lwi) { return $null }
    $idx = $lwi.Matches[0].Groups[1].Value
    $af = Run-Autofit $srcFile
    $vals = @()
    foreach ($f in $af.frames) {
        $sigS = $sigma.ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)
        $vpy = @"
# verdict bench - do not edit
import vapoursynth as vs

core = vs.core
clip = core.lsmas.LWLibavSource(source=r'$srcFile', cachefile=r'$idx')
clip = clip[${f}:$($f + 5)]
ref = clip
clip = core.fft3dneocl.FFT3D(clip, planes=[0], bt=5, sigma=$sigS)
if clip.format != ref.format:
    clip = clip.resize.Bilinear(format=ref.format)
core.vszip.XPSNR(ref, clip, temporal=False).set_output()
"@
        $vn = Join-Path $calib "xv-$tag-$f.vpy"
        $jn = Join-Path $calib "xv-$tag-$f.json"
        Set-Content $vn $vpy -NoNewline
        Remove-Item $jn, "$jn.err.txt" -Force -EA SilentlyContinue
        $p = Start-Process $vspipe -ArgumentList '-j', "`"$jn`"", "`"$vn`"", '--' `
            -PassThru -NoNewWindow -RedirectStandardOutput "$jn.out.txt" -RedirectStandardError "$jn.err.txt"
        if (-not $p.WaitForExit(300000)) { Stop-Process -Id $p.Id -Force -EA SilentlyContinue; continue }
        if (-not (Test-Path $jn)) { continue }
        try { $arr = (Get-Content $jn -Raw) | ConvertFrom-Json } catch { continue }
        foreach ($it in $arr) { if ($null -ne $it.XPSNR_Y) { $vals += [double]$it.XPSNR_Y } }
    }
    if ($vals.Count -eq 0) { return $null }
    [math]::Round(($vals | Measure-Object -Average).Average, 2)
}
function Calib-Xpsnr([string]$label, [double]$sigma) {
    $files = @(Get-ChildItem $calib -Filter "x-$label-$sigma-*.json" -EA SilentlyContinue)
    if ($files.Count -eq 0) { return $null }
    $vals = @()
    foreach ($fj in $files) {
        try { $arr = (Get-Content $fj.FullName -Raw) | ConvertFrom-Json } catch { continue }
        $fv = @($arr | ForEach-Object { $_.XPSNR_Y } | Where-Object { $null -ne $_ })
        if ($fv.Count -gt 0) { $vals += (($fv | Measure-Object -Average).Average) }
    }
    if ($vals.Count -eq 0) { return $null }
    [math]::Round(($vals | Measure-Object -Average).Average, 2)
}

Log "# Verdict bench (XPSNR rule, user-judged) - $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
Log "# rule: dB thresholds must reproduce the human OK/bad sets (see header)"
Log ""

$benchSources = New-Object System.Collections.Generic.List[object]
$names = @('Endgame-ORIG.mkv', 'Cyrano-ORIG.mkv', 'Ghostbusters-ORIG.mkv', 'See-ORIG.mkv', 'Hope-ORIG.mkv')
if ($Extra) {
    # Round 2 (user verdicts 2026-12-19): Cyrano/Ghostbusters were judged
    # BRUITe even at sigma 3 -> measure their limits at 4/5; + the two new
    # titles the user named (Riddick: clean modern grain; Sample: very
    # grainy 90s print).
    $names = @('Cyrano-ORIG.mkv', 'Ghostbusters-ORIG.mkv', 'Riddick-ORIG.mkv', 'Sample-ORIG.mkv')
}
foreach ($s in $names) {
    $p = Join-Path $root "Test-samples\$s"
    if (Test-Path $p) { $benchSources.Add(@{ Label = $s; Path = (Resolve-Path $p).Path }) }
}
if (-not $Extra) {
    # The synthetic very-noisy clip from the calibration run (same recipe).
    $noisy = Join-Path $calib 'noisy-synthetic.mkv'
    if (-not (Test-Path $noisy)) {
        $fc = 'color=c=0x808080:s=848x480:r=24,noise=c0s=8:c0f=u:c1s=8:c1f=u:c2s=8:c2f=u'
        cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i `"$fc`" -t 20 -pix_fmt yuv420p -c:v ffv1 `"$noisy`"" | Out-Null
    }
    if (Test-Path $noisy) { $benchSources.Add(@{ Label = 'synth-noisy'; Path = (Resolve-Path $noisy).Path }) }
}

$grille = New-Object System.Collections.Generic.List[string]
$grille.Add("# Grille de visionnage - reglages anti-bruit a juger")
$grille.Add("")
$grille.Add("Pour chaque fichier : ouvrez-le ( MPC-VRC / MPC-HC ), regardez une scene")
$grille.Add(" mouvementee 30 secondes, a distance normale. Repondez une seule chose :")
$grille.Add(" le grain a-t-il encore l'air d'un film ( OK ), ou est-ce trop lisse /")
$grille.Add(" effet plastique / details fondus ( TROP ABIME ) ? Le fichier 'off' est le")
$grille.Add(" temoin sans filtre : comparez les autres a lui.")
$grille.Add("")
$dataRows = New-Object System.Collections.Generic.List[object]
$jobSeq = 700

foreach ($s in $benchSources) {
    Log "## $($s.Label)"
    $af = Run-Autofit $s.Path
    $forced = $null
    if ($Extra -and ($s.Label -eq 'Cyrano-ORIG.mkv' -or $s.Label -eq 'Ghostbusters-ORIG.mkv')) { $forced = @(4.0, 5.0) }
    $rungs = if ($forced) { $forced } else {
        $r = @(2.0, 3.0)
        if ($af.shrink -ge 18.0) { $r += @(4.0, 5.0) }
        if ($af.shrink -ge 30.0) { $r += @(6.0) }
        $r
    }
    $doOff = -not $forced   # Cyrano/Ghostbusters already have their off + 2/3 files
    Log "  grain meter: $($af.shrink)% -> candidates: $(if ($doOff) { 'off, ' })$($rungs -join ', ')"
    # 25 s clip around the middle probe frame (stream copy, keyframe cut).
    $fps = Source-Fps $s.Path
    $mid = $af.frames[[int]($af.frames.Count / 2)]
    $tStart = [math]::Max(0, [math]::Round($mid / $fps, 1) - 2).ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)
    $clip = Join-Path $work "$($s.Label)-clip.mkv"
    cmd /c "`"$ffmpeg`" -hide_banner -loglevel error -y -ss $tStart -i `"$($s.Path)`" -t $CLIP_SECS -c copy -avoid_negative_ts make_zero `"$clip`" 2>&1" |
        ForEach-Object { Log "  ffmpeg: $_" }
    if (-not (Test-Path $clip) -or (Get-Item $clip).Length -lt 5000) { Log "  !! clip failed - source skipped"; Log ""; continue }
    $grille.Add("## $($s.Label)  (clip de ${CLIP_SECS}s autour de l'image $mid)")
    $grille.Add("")
    foreach ($cand in ((@(0.0) * [int]$doOff) + $rungs)) {
        $tag = if ($cand -eq 0.0) { 'off' } else { 's' + ($cand.ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)) }
        $out = Join-Path $work "$($s.Label)-$tag.mkv"
        $jobSeq++
        $denoise = if ($cand -eq 0.0) {
            '{ "denoise": { "enabled": false } }'
        } else {
            $sigJ = $cand.ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)
            "{ `"denoise`": { `"enabled`": true, `"sigma`": $sigJ, `"bt`": 5, `"plane_y`": true, `"plane_u`": false, `"plane_v`": false, `"sharpen`": 0.0 } }"
        }
        $job = "{`"schema_version`":1,`"jobs`":[{`"id`":$jobSeq,`"source`":`"$($clip -replace '\\','\\')`",`"output`":`"$($out -replace '\\','\\')`",`"settings`":{`"speed`":`"Fast`",`"container`":`"Mkv`",`"rate_control`":`"Crf`",`"crf`":$CRF.0,`"audio`":{`"mode`":`"None`",`"tracks`":[]},`"subs`":{`"mode`":`"None`"},`"filters`":$denoise},`"state`":{`"state`":`"queued`"}}]}"
        $jf = Join-Path $work "job-$jobSeq.json"
        [IO.File]::WriteAllText($jf, $job, (New-Object System.Text.UTF8Encoding($false)))
        $t0 = Get-Date
        $of = Join-Path $work "job-$jobSeq.out.txt"
        cmd /c "`"$exe`" --headless `"$jf`" 1> `"$of`" 2> `"$of.err.txt`"" | Out-Null
        $ok = ($LASTEXITCODE -eq 0) -and ((Get-Content $of -ErrorAction SilentlyContinue) -join "`n") -match 'FINAL ok=true'
        $sec = [math]::Round(((Get-Date) - $t0).TotalSeconds)
        if (-not $ok) { Log "  !! encode $tag FAILED (see $of)"; continue }
        $x = Calib-Xpsnr $s.Label $cand
        if ($null -eq $x -and $cand -ne 0.0) { $x = Xpsnr-Rung $s.Path $cand }
        $dataRows.Add([pscustomobject]@{ Source = $s.Label; Cand = $tag; Sigma = $cand; Xpsnr = $x; Sec = $sec })
        Log ("  {0,-6} encoded in {1}s  XPSNR_Y={2}" -f $tag, $sec, $(if ($x) { $x } else { '-' }))
        $grille.Add("- ``$($s.Label)-$tag.mkv``  ->  OK / TROP ABIME : ............")
    }
    $grille.Add("")
}

$sfx = if ($Extra) { '-extra' } else { '' }
$report = Join-Path $work "encode-report$sfx.md"
Log ""
Log "## XPSNR_Y data (hidden from the judge on purpose)"
foreach ($r in $dataRows) { Log ("  {0,-24} {1,-5} XPSNR_Y={2,6} ({3}s encode)" -f $r.Source, $r.Cand, $r.Xpsnr, $r.Sec) }
[IO.File]::WriteAllLines($report, $script:lines)
[IO.File]::WriteAllLines((Join-Path $work "GRILLE$sfx.md"), $grille)
Log ""
Log "grille de visionnage : $work\GRILLE$sfx.md"
Log "rapport d'encodage   : $report"
