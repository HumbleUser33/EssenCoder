# ============================================================================
# Calibration probe for the Denoise "Analyze film" detail metric: SSIMULACRA2
# (VShip) vs XPSNR-Y (vs-zip), measured on the SAME frame pairs.
#
#   .\scripts\probe-autofit-xpsnr.ps1 [-Sources a.mkv,b.mkv]
#
# Rule agreed BEFORE measuring (2026-12-19, phase B of the v0.6.6 plan): the
# XPSNR thresholds must reproduce the existing verdicts point for point -
#   * QUALITY_MIN (75/100 on the sigma-3 rung)  ->  T_min on XPSNR_Y,
#   * QUALITY_FLOOR (55/100 on rungs above 3)   ->  T_floor on XPSNR_Y,
# i.e. every measured (source, rung) pair must land on the same side of the
# dB threshold as it lands of the /100 bar. If no threshold separates the
# same sets, STOP and discuss before touching the code.
#
# For each source: the app's own `--autofit` runs once (its picks + ladder +
# verdict), then every pick frame x rung gets two vspipe passes with the
# app's exact detail-chain geometry (`probe_qual_vpy`): VShip SSIMULACRA2
# (cross-check of the report's value) and vs-zip XPSNR temporal=False.
# Synthetic clips carry the extra rungs 7/8 so the floor region (qual < 55)
# gets real measured points and not extrapolation.
# Report -> Test-samples\bench\autofit-xpsnr-calib.md
# ============================================================================
param(
    [string[]]$Sources = @(
        'Test-samples\Endgame-ORIG.mkv',
        'Test-samples\Cyrano-ORIG.mkv',
        'Test-samples\Ghostbusters-ORIG.mkv',
        'Test-samples\See-ORIG.mkv',
        'Test-samples\Hope-ORIG.mkv'
    )
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffmpeg = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffmpeg.exe'
$vsRoot = Join-Path $root 'target\debug\tools\vapoursynth'
$vspipe = Join-Path $vsRoot 'lib\site-packages\vapoursynth\vspipe.exe'
$env:PATH = "$vsRoot;$env:PATH"
$work = Join-Path $root 'Test-samples\bench\xpsnr-calib'
if (-not (Test-Path $work)) { New-Item -ItemType Directory -Force -Path $work | Out-Null }
$stamp = Get-Date -Format 'yyyy-MM-dd HH:mm'

$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }

# --- one metric pass of the app's exact detail geometry ------------------
# (a French Windows would interpolate [double] as "2,0" - format invariant)
function Qual-Vpy([string]$srcFile, [string]$idx, [uint64]$f, [double]$sigma, [string]$finalCall) {
    $sig = $sigma.ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)
@"
# probe (xpsnr calibration) - do not edit
import vapoursynth as vs

core = vs.core
clip = core.lsmas.LWLibavSource(source=r'$srcFile', cachefile=r'$idx')
clip = clip[${f}:$($f + 5)]
ref = clip
clip = core.fft3dneocl.FFT3D(clip, planes=[0], bt=5, sigma=$sig)
if clip.format != ref.format:
    clip = clip.resize.Bilinear(format=ref.format)
$finalCall
"@
}
function Run-Vspipe([string]$vpy, [string]$json) {
    # NOTE: Start-Process -PassThru can leave .ExitCode empty even on a
    # clean run (measured 2026-12-19) - the props JSON, written only after
    # every frame succeeded, is the reliable success signal.
    for ($try = 1; $try -le 2; $try++) {
        Remove-Item $json, "$json.out.txt", "$json.err.txt" -Force -EA SilentlyContinue
        $p = Start-Process $vspipe -ArgumentList '-j', "`"$json`"", "`"$vpy`"", '--' `
            -PassThru -NoNewWindow `
            -RedirectStandardOutput "$json.out.txt" -RedirectStandardError "$json.err.txt"
        if (-not $p.WaitForExit(300000)) {
            Stop-Process -Id $p.Id -Force -EA SilentlyContinue
            Start-Sleep -Milliseconds 500
            continue
        }
        Start-Sleep -Milliseconds 200
        if (Test-Path $json) {
            $t = Get-Content $json -Raw
            if (-not [string]::IsNullOrWhiteSpace($t)) {
                try { $t | ConvertFrom-Json | Out-Null; return $true } catch { }
            }
        }
        if ($try -eq 2) {
            $err = (Get-Content "$json.err.txt" -EA SilentlyContinue | Select-Object -Last 3) -join ' '
            Log "  !! vspipe produced no props: $err"
            return $false
        }
    }
    return $false
}
function Mean-Prop([string]$json, [string]$key) {
    if (-not (Test-Path $json)) { return $null }
    $t = Get-Content $json -Raw
    if ([string]::IsNullOrWhiteSpace($t)) { return $null }
    try { $arr = $t | ConvertFrom-Json } catch { return $null }
    $vals = @($arr | ForEach-Object { $_.$key } | Where-Object { $null -ne $_ })
    if ($vals.Count -eq 0) { return $null }
    [math]::Round(($vals | Measure-Object -Average).Average, 3)
}
function Index-Path([string]$srcFile) {
    $o = cmd /c "`"$exe`" --index-prewarm `"$srcFile`"" 2>&1
    $l = ($o | Select-Object -First 1 | Out-String)
    if ($l -match 'path=(.+\.lwi)') { return $Matches[1] }
    if ($l -match 'INDEX ready.*path=(.+\.lwi)') { return $Matches[1] }
    $m = ($o -join "`n")
    if ($m -match 'path=(.+\.lwi)') { return $Matches[1] }
    return $null
}

Log "# XPSNR-vs-SSIMULACRA2 calibration - $stamp"
Log "# rule: a dB threshold must reproduce every /100 verdict side-for-side"
Log ""

$points = New-Object System.Collections.Generic.List[object]

function Measure-Source([string]$label, [string]$srcFile, [double[]]$rungs) {
    Log "## $label"
    $out = cmd /c "`"$exe`" --autofit `"$srcFile`"" 2>&1
    $text = $out -join "`n"
    if ($text -notmatch 'AUTOFIT denoise=(\d) sigma=([\d.]+) shrink=([\d.-]+) qual_y2=([\d.n/a]+) qual_y3=([\d.n/a]+).*frames=([\d+]+)') {
        Log "  !! no AUTOFIT line - skipped"; Log ""; return
    }
    $sigma = [double]$Matches[2]; $shrink = [double]$Matches[3]
    $frames = $Matches[6] -split '\+' | ForEach-Object { [uint64]$_ }
    $ladderLine = if ($text -match 'AUTOFIT ladder (.+)') { $Matches[1].Trim() } else { 'n/a' }
    Log "  app verdict: sigma=$sigma shrink=$shrink ladder: $ladderLine"
    $idx = Index-Path $srcFile
    if (-not $idx) { Log '  !! no index path - skipped'; Log ''; return }
    $abs = (Resolve-Path $srcFile).Path
    foreach ($sig in $rungs) {
        $xVals = @(); $sVals = @()
        foreach ($f in $frames) {
            $xJson = Join-Path $work "x-$label-$sig-$f.json"
            $sJson = Join-Path $work "s-$label-$sig-$f.json"
            $vx = Qual-Vpy $abs $idx $f $sig 'core.vszip.XPSNR(ref, clip, temporal=False).set_output()'
            $vs2 = Qual-Vpy $abs $idx $f $sig 'core.vship.SSIMULACRA2(ref, clip, numStream=2).set_output()'
            Set-Content -Path (Join-Path $work "x-$label-$sig-$f.vpy") -Value $vx -NoNewline
            Set-Content -Path (Join-Path $work "s-$label-$sig-$f.vpy") -Value $vs2 -NoNewline
            $okx = Run-Vspipe (Join-Path $work "x-$label-$sig-$f.vpy") $xJson
            $oks = Run-Vspipe (Join-Path $work "s-$label-$sig-$f.vpy") $sJson
            $x = if ($okx) { Mean-Prop $xJson 'XPSNR_Y' } else { $null }
            $s = if ($oks) { Mean-Prop $sJson '_SSIMULACRA2' } else { $null }
            if ($null -ne $x) { $xVals += $x }
            if ($null -ne $s) { $sVals += $s }
        }
        if ($xVals.Count -eq 0 -or $sVals.Count -eq 0) {
            Log ("  rung {0}: FAILED (x {1}/{2}, ssim {3}/{4})" -f $sig, $xVals.Count, $frames.Count, $sVals.Count, $frames.Count)
            continue
        }
        $xm = [math]::Round(($xVals | Measure-Object -Average).Average, 2)
        $sm = [math]::Round(($sVals | Measure-Object -Average).Average, 1)
        Log ("  rung {0}: XPSNR_Y={1,6} dB  SSIMULACRA2={2,5}/100  ({3} frames)" -f $sig, $xm, $sm, $xVals.Count)
        $points.Add([pscustomobject]@{
            Source = $label; Sigma = $sig; Xpsnr = $xm; Ssim = $sm
        })
    }
    Log ""
}

foreach ($s in $Sources) {
    if (-not (Test-Path $s)) { Log "## $(Split-Path $s -Leaf) - NOT PRESENT, skipped"; Log ""; continue }
    Measure-Source (Split-Path $s -Leaf) (Resolve-Path $s).Path @(2.0, 3.0, 4.0)
}

# Synthetic very-noisy clip (the item-41 recipe) - with the extended rungs
# 7/8 so the floor region gets real points, and the clean flat clip.
$noisy = Join-Path $work 'noisy-synthetic.mkv'
$fc = 'color=c=0x808080:s=848x480:r=24,noise=c0s=8:c0f=u:c1s=8:c1f=u:c2s=8:c2f=u'
cmd /c "`"$ffmpeg`" -y -hide_banner -loglevel error -f lavfi -i `"$fc`" -t 20 -pix_fmt yuv420p -c:v ffv1 `"$noisy`""
if ($LASTEXITCODE -eq 0) { Measure-Source 'synth-noisy' $noisy @(2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0) }

# ---------------------------------------------------------------------------
# The threshold decision (side-for-side, per the agreed rule).
# ---------------------------------------------------------------------------
Log "## Threshold check"
$s3 = @($points | Where-Object { $_.Sigma -eq 3.0 })
$below = @($s3 | Where-Object { $_.Ssim -lt 75.0 }); $above = @($s3 | Where-Object { $_.Ssim -ge 75.0 })
if ($below.Count -gt 0 -and $above.Count -gt 0) {
    $maxB = ($below | Measure-Object Xpsnr -Maximum).Maximum
    $minA = ($above | Measure-Object Xpsnr -Minimum).Minimum
    $sep = $maxB -lt $minA
    Log ("T_min (bar 75 on sigma 3): below-set max={0} dB, above-set min={1} dB -> separates={2}" -f $maxB, $minA, $sep)
    if ($sep) { Log ("  candidate T_min = {0}" -f [math]::Round(($maxB + $minA) / 2.0, 1)) }
    else { Log "  !! OVERLAP - stop and discuss (agreed rule)" }
} else {
    Log ("T_min: cannot decide - below={0} above={1} points" -f $below.Count, $above.Count)
}
$strong = @($points | Where-Object { $_.Sigma -gt 3.0 })
$lo = @($strong | Where-Object { $_.Ssim -lt 55.0 }); $hi = @($strong | Where-Object { $_.Ssim -ge 55.0 })
if ($lo.Count -gt 0 -and $hi.Count -gt 0) {
    $maxLo = ($lo | Measure-Object Xpsnr -Maximum).Maximum
    $minHi = ($hi | Measure-Object Xpsnr -Minimum).Minimum
    $sep2 = $maxLo -lt $minHi
    Log ("T_floor (bar 55 on rungs >3): below-set max={0} dB, above-set min={1} dB -> separates={2}" -f $maxLo, $minHi, $sep2)
    if ($sep2) { Log ("  candidate T_floor = {0}" -f [math]::Round(($maxLo + $minHi) / 2.0, 1)) }
    else { Log "  !! OVERLAP - stop and discuss (agreed rule)" }
} else {
    Log ("T_floor: cannot decide from data - below={0} above={1} points" -f $lo.Count, $hi.Count)
    $minSeen = ($strong | Measure-Object Ssim -Minimum).Minimum
    Log "  lowest /100 qual measured on a strong rung: $minSeen"
}
Log ""
Log "## All points"
foreach ($p in $points) { Log ("  {0,-24} sigma={1}  XPSNR_Y={2,6}  SSIM={3,5}" -f $p.Source, $p.Sigma, $p.Xpsnr, $p.Ssim) }

$report = Join-Path $work 'autofit-xpsnr-calib.md'
[IO.File]::WriteAllLines($report, $script:lines)
Write-Host "report: $report"
