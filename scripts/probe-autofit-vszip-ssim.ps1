# ============================================================================
# Cross-check: does vs-zip's CPU `SSIMULACRA2` score the SAME frame pairs as
# the GPU VShip one? (The XPSNR calibration measured an overlap: no dB
# threshold reproduces the /100 verdicts side-for-side - see
# autofit-xpsnr-calib.md. The fallback keeps the metric and drops the VShip
# binary: same algorithm, already installed, no new dependency.)
#
#   .\scripts\probe-autofit-vszip-ssim.ps1
#
# Reads the per-frame VShip JSONs + .vpy files the calibration probe left in
# Test-samples\bench\xpsnr-calib, reruns every pair with
# `core.vszip.SSIMULACRA2(ref, clip)`, reports the per-frame difference, and
# re-runs the agreed threshold check (a bar must separate the same verdict
# sets at sigma 3 and on the rungs above 3) with the vszip numbers.
# See also gets rungs 5/6 (its app-measured ladder sits the only /100 point
# under the floor - the calibration never probed it).
# Report -> Test-samples\bench\xpsnr-calib\vszip-ssim-check.md
# ============================================================================
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $root
$vsRoot = Join-Path $root 'target\debug\tools\vapoursynth'
$vspipe = Join-Path $vsRoot 'lib\site-packages\vapoursynth\vspipe.exe'
$env:PATH = "$vsRoot;$env:PATH"
$work = Join-Path $root 'Test-samples\bench\xpsnr-calib'

$script:lines = New-Object System.Collections.Generic.List[string]
function Log([string]$s) { $script:lines.Add($s); Write-Host $s }

function Run-Vspipe([string]$vpy, [string]$json) {
    # Success = props written (Start-Process .ExitCode is unreliable, see
    # probe-autofit-xpsnr.ps1). FFT3D hang guard: 5 min + one fresh retry.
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

Log "# vszip CPU SSIMULACRA2 vs VShip GPU - $(Get-Date -Format 'yyyy-MM-dd HH:mm')"
Log ""

# Existing per-frame pairs (the calibration probe left them), plus See 5/6.
$pairs = @()
foreach ($vpyFile in Get-ChildItem $work -Filter 's-*.vpy') {
    $name = $vpyFile.BaseName  # s-<label>-<sig>-<frame>
    $tail = $name -split '-'
    $pairs += @{
        Label = ($tail[1..($tail.Count - 3)] -join '-')
        Sigma = [double]::Parse($tail[-2], [Globalization.CultureInfo]::InvariantCulture)
        Frame = [uint64]$tail[-1]
        Vpy   = $vpyFile.FullName
    }
}
$seeVpy = Get-ChildItem $work -Filter 's-See-ORIG.mkv-4-*.vpy' | Select-Object -First 1
if ($seeVpy) {
    $seeText = Get-Content $seeVpy.FullName -Raw
    # Rungs 5/6 of See: the calibration probe did not run them, but the
    # APP's own VShip ladder did (AUTOFIT ladder line, recorded in the
    # app verdict): s5 = 58/100, s6 = 54/100 - the only /100 point under
    # the floor, so the floor check needs them with that verdict attached.
    $appQual = @{ 5.0 = 58.0; 6.0 = 54.0 }
    foreach ($sig in @(5.0, 6.0)) {
        $sigS = $sig.ToString('0.0', [Globalization.CultureInfo]::InvariantCulture)
        foreach ($f in ($pairs | Where-Object { $_.Label -eq 'See-ORIG.mkv' -and $_.Sigma -eq 4 }).Frame) {
            $z = $seeText -replace 'sigma=[\d.]+', "sigma=$sigS"
            $nv = Join-Path $work "s-See-ORIG.mkv-$sigS-$f.vpy"
            Set-Content $nv $z -NoNewline
            $pairs += @{ Label = 'See-ORIG.mkv'; Sigma = $sig; Frame = $f; Vpy = $nv; VshipApp = $appQual[$sig] }
        }
    }
}

$script:rows = New-Object System.Collections.Generic.List[object]
foreach ($g in ($pairs | Group-Object { "$($_.Label)|$($_.Sigma)" })) {
    $label = $g.Group[0].Label; $sig = $g.Group[0].Sigma
    $zVals = @(); $vVals = @()
    foreach ($p in $g.Group) {
        $zjson = Join-Path $work ("z-{0}-{1}-{2}.json" -f $label, ($sig -replace '\.0$'), $p.Frame)
        $ztext = (Get-Content $p.Vpy -Raw) -replace 'core\.vship\.SSIMULACRA2\(ref, clip, numStream=2\)', 'core.vszip.SSIMULACRA2(ref, clip)'
        $zvpy = $zjson -replace '\.json$', '.vpy'
        Set-Content $zvpy $ztext -NoNewline
        $ok = Run-Vspipe $zvpy $zjson
        $z = if ($ok) { Mean-Prop $zjson 'SSIMULACRA2' } else { $null }
        $v = Mean-Prop ($p.Vpy -replace '\.vpy$', '.json') '_SSIMULACRA2'
        if ($null -eq $v -and $p.ContainsKey('VshipApp')) { $v = $p.VshipApp }
        if ($null -ne $z) { $zVals += $z }
        if ($null -ne $v) { $vVals += $v }
    }
    if ($zVals.Count -eq 0 -or $vVals.Count -eq 0) {
        Log ("  {0} sigma {1}: FAILED (vszip {2}/5, vship {3}/5)" -f $label, $sig, $zVals.Count, $vVals.Count)
        continue
    }
    $zm = [math]::Round(($zVals | Measure-Object -Average).Average, 1)
    $vm = [math]::Round(($vVals | Measure-Object -Average).Average, 1)
    $diffs = 0..([Math]::Min($zVals.Count, $vVals.Count) - 1) | ForEach-Object { [math]::Abs($zVals[$_] - $vVals[$_]) }
    $maxd = [math]::Round(($diffs | Measure-Object -Maximum).Maximum, 3)
    Log ("  {0,-24} sigma={1}  vszip={2,5}  vship={3,5}  max per-frame diff={4}" -f $label, $sig, $zm, $vm, $maxd)
    $script:rows.Add([pscustomobject]@{ Source = $label; Sigma = $sig; Vszip = $zm; Vship = $vm })
}

Log ""
Log "## Threshold check with vszip numbers (sets defined by the VShip /100 verdicts)"
$s3 = @($script:rows | Where-Object { $_.Sigma -eq 3.0 })
$below = @($s3 | Where-Object { $_.Vship -lt 75.0 }); $above = @($s3 | Where-Object { $_.Vship -ge 75.0 })
if ($below.Count -gt 0 -and $above.Count -gt 0) {
    $maxB = ($below | Measure-Object Vszip -Maximum).Maximum
    $minA = ($above | Measure-Object Vszip -Minimum).Minimum
    $sep = $maxB -lt $minA
    Log ("T_min: reject-max={0} accept-min={1} -> separates={2}" -f $maxB, $minA, $sep)
    if ($sep) { Log ("  candidate bar = {0}" -f [math]::Round(($maxB + $minA) / 2.0, 1)) } else { Log "  !! OVERLAP" }
} else { Log ("T_min: below={0} above={1} points" -f $below.Count, $above.Count) }
$strong = @($script:rows | Where-Object { $_.Sigma -gt 3.0 })
$lo = @($strong | Where-Object { $_.Vship -lt 55.0 }); $hi = @($strong | Where-Object { $_.Vship -ge 55.0 })
if ($lo.Count -gt 0 -and $hi.Count -gt 0) {
    $maxLo = ($lo | Measure-Object Vszip -Maximum).Maximum
    $minHi = ($hi | Measure-Object Vszip -Minimum).Minimum
    $sep2 = $maxLo -lt $minHi
    Log ("T_floor: reject-max={0} accept-min={1} -> separates={2}" -f $maxLo, $minHi, $sep2)
    if ($sep2) { Log ("  candidate floor = {0}" -f [math]::Round(($maxLo + $minHi) / 2.0, 1)) } else { Log "  !! OVERLAP" }
} else { Log ("T_floor: reject={0} accept={1} points" -f $lo.Count, $hi.Count) }

$report = Join-Path $work 'vszip-ssim-check.md'
[IO.File]::WriteAllLines($report, $script:lines)
Write-Host "report: $report"
