# EssenCoder - one-time VapourSynth setup for the filter pipeline.
#
# Builds a fully portable VapourSynth inside the tools folder:
#   python embed 3.12  +  VapourSynth R82 wheel  +  LSMASHSource (lsmas)
#   +  FFT3dNeoCL (GPU denoiser, from the GitHub release or the app updater)
#   +  vs-zip (SSIMULACRA2 / XPSNR metrics for Auto-Boost)
#   +  VShip (GPU SSIMULACRA2 for Auto-Boost, Codeberg Vulkan build)
#
# Layout (verified working, do not change without re-testing):
#   tools\vapoursynth\python312.exe / python312.dll / python312._pth
#   tools\vapoursynth\lib\site-packages\vapoursynth\        (vspipe.exe + package)
#   tools\vapoursynth\lib\site-packages\vapoursynth\plugins\ (LSMASHSource.dll, fft3dneocl.dll, vszip\, libvship.dll)
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts\install-vapoursynth.ps1
#         -Root <dir>   install somewhere else (default: ..\target\debug\tools\vapoursynth)

param(
    [string]$Root = ""
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrEmpty($Root)) {
    $Root = Join-Path $PSScriptRoot "..\target\debug\tools\vapoursynth"
}
$Root = (New-Item -ItemType Directory -Force -Path $Root).FullName
$tmp = New-Item -ItemType Directory -Force -Path (Join-Path $env:TEMP "essencoder-vs-setup")

$pythonUrl = "https://www.python.org/ftp/python/3.12.10/python-3.12.10-embed-amd64.zip"
$vsUrl     = "https://github.com/vapoursynth/vapoursynth/releases/download/R82/VapourSynth64-Portable-R82.zip"
# LSMASHSource (lsmas) from PyPI: resolve the win_amd64 wheel URL via the API
# (L-SMASH-Works GitHub only publishes 7z, which cannot be extracted here).
$fftUrl    = "https://github.com/HumbleUser33/FFT3dNeoCL/releases/download/FFT3dNeoCL-v1.0/FFT3dNeoCL-v1.0-win-x64.zip"

function Get-Zip([string]$url, [string]$dest) {
    if (-not (Test-Path $dest)) {
        Write-Host "downloading $url"
        Invoke-WebRequest -Uri $url -OutFile $dest -UseBasicParsing
    }
    else {
        Write-Host "using cached $(Split-Path $dest -Leaf)"
    }
    return $dest
}

# PS 5.1's Expand-Archive sometimes hits a broken .NET overload
# ("ExtractToDirectory and 3 arguments"); delete the destination first and
# use the 2-argument zip API directly instead.
Add-Type -AssemblyName System.IO.Compression.FileSystem
function Expand-Zip([string]$zipPath, [string]$dest) {
    if (Test-Path $dest) { Remove-Item $dest -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    [System.IO.Compression.ZipFile]::ExtractToDirectory($zipPath, $dest)
}

# ---- Python embeddable ------------------------------------------------------
$pyZip = Get-Zip $pythonUrl (Join-Path $tmp "python-embed.zip")
$pyDir = Join-Path $tmp "py-extract"
Expand-Zip $pyZip $pyDir
Copy-Item "$pyDir\*" $Root -Recurse -Force
# ._pth makes the interpreter see site-packages (and its _importlib shim).
Set-Content -Path (Join-Path $Root "python312._pth") -Value "python312.zip`n.`nlib\site-packages`nimport site" -NoNewline

# ---- VapourSynth (wheel inside the portable zip) -----------------------------
$vsZip  = Get-Zip $vsUrl (Join-Path $tmp "vs-portable.zip")
$vsDir  = Join-Path $tmp "vs-extract"
Expand-Zip $vsZip $vsDir
$wheel  = Get-ChildItem $vsDir -Recurse -Filter "vapoursynth-*.whl" | Select-Object -First 1
if (-not $wheel) { throw "vapoursynth wheel not found inside the portable zip" }
Copy-Item $wheel.FullName (Join-Path $tmp "vs-wheel.zip") -Force
$whlDir = Join-Path $tmp "vs-wheel"
Expand-Zip (Join-Path $tmp "vs-wheel.zip") $whlDir
$pkgSrc = Join-Path $whlDir "vapoursynth"
if (-not (Test-Path $pkgSrc)) { throw "vapoursynth package missing from the wheel" }
$pkgDst = Join-Path $Root "lib\site-packages\vapoursynth"
New-Item -ItemType Directory -Force -Path $pkgDst | Out-Null
Copy-Item "$pkgSrc\*" $pkgDst -Recurse -Force

# ---- LSMASHSource (lsmas): wheel is a zip, copy the plugin DLL --------------
Write-Host "resolving the lsmas wheel URL from PyPI..."
$pypi = Invoke-RestMethod "https://pypi.org/pypi/vapoursynth-lsmas/json"
$lsmasAsset = $pypi.urls | Where-Object { $_.filename -like "*win_amd64.whl" } | Select-Object -First 1
if (-not $lsmasAsset) { throw "no win_amd64 wheel published for vapoursynth-lsmas" }
Write-Host "lsmas $($lsmasAsset.filename)"
Copy-Item (Get-Zip $lsmasAsset.url (Join-Path $tmp "lsmas.whl")) (Join-Path $tmp "lsmas.zip") -Force
$lsmasDir = Join-Path $tmp "lsmas-extract"
Expand-Zip (Join-Path $tmp "lsmas.zip") $lsmasDir
$lsmasDll = Get-ChildItem $lsmasDir -Recurse -Filter "LSMASHSource.dll" | Select-Object -First 1
if (-not $lsmasDll) { throw "LSMASHSource.dll not found in the lsmas wheel" }
New-Item -ItemType Directory -Force -Path (Join-Path $pkgDst "plugins") | Out-Null
Copy-Item $lsmasDll.FullName (Join-Path $pkgDst "plugins\LSMASHSource.dll") -Force

# ---- FFT3dNeoCL: release zip, or the copy installed by the app updater ------
$fftTarget = Join-Path $pkgDst "plugins\fft3dneocl.dll"
$updaterCopy = Join-Path $Root "plugins\fft3dneocl.dll"
if (Test-Path $updaterCopy) {
    Copy-Item $updaterCopy $fftTarget -Force
    Write-Host "fft3dneocl.dll taken from the app-updater folder"
}
else {
    $fftZip = Get-Zip $fftUrl (Join-Path $tmp "fft3dneocl.zip")
    $fftDir = Join-Path $tmp "fft3dneocl-extract"
    Expand-Zip $fftZip $fftDir
    $fftDll = Get-ChildItem $fftDir -Recurse -Filter "fft3dneocl.dll" | Select-Object -First 1
    if (-not $fftDll) { throw "fft3dneocl.dll not found in the release zip" }
    Copy-Item $fftDll.FullName $fftTarget -Force
}

# ---- vs-zip: SSIMULACRA2 + XPSNR metrics (Auto-Boost) ------------------------
Write-Host "resolving the vs-zip wheel URL from PyPI..."
$vszipPypi = Invoke-RestMethod "https://pypi.org/pypi/vapoursynth-vszip/json"
# Prefer the cp312 wheel (matches the embedded Python), fall back to abi3/none.
$vszipAsset = $vszipPypi.urls | Where-Object { $_.filename -like "*cp312*win_amd64.whl" } | Select-Object -First 1
if (-not $vszipAsset) {
    $vszipAsset = $vszipPypi.urls | Where-Object { $_.filename -like "*win*whl" } | Select-Object -First 1
}
if (-not $vszipAsset) { throw "no win_amd64 wheel published for vapoursynth-vszip" }
Write-Host "vszip $($vszipAsset.filename)"
Copy-Item (Get-Zip $vszipAsset.url (Join-Path $tmp "vszip.whl")) (Join-Path $tmp "vszip.zip") -Force
$vszipDir = Join-Path $tmp "vszip-extract"
Expand-Zip (Join-Path $tmp "vszip.zip") $vszipDir
# The plugin lives in a 'vszip' folder next to a manifest.vs inside the wheel.
$vszipManifest = Get-ChildItem $vszipDir -Recurse -Filter "manifest.vs" | Select-Object -First 1
if (-not $vszipManifest) { throw "manifest.vs not found in the vs-zip wheel" }
$vszipTarget = Join-Path $pkgDst "plugins\vszip"
if (Test-Path $vszipTarget) { Remove-Item $vszipTarget -Recurse -Force }
Copy-Item $vszipManifest.Directory.FullName $vszipTarget -Recurse -Force

# ---- VShip: GPU SSIMULACRA2 for Auto-Boost (Vulkan build) --------------------
# Codeberg release; libvship.dll is the VapourSynth plugin (the Vulkan
# backend runs on Nvidia, AMD and Intel; the zip's FFVship.exe/ffms2.dll are
# not needed). The app updater would install the same file under tools\vship.
$vshipTarget = Join-Path $pkgDst "plugins\libvship.dll"
$vshipUpdaterCopy = Join-Path $Root "..\vship\libvship.dll"
if (Test-Path $vshipUpdaterCopy) {
    Copy-Item $vshipUpdaterCopy $vshipTarget -Force
    Write-Host "libvship.dll taken from the app-updater folder (tools\vship)"
}
else {
    $vshipUrl = "https://codeberg.org/Line-fr/Vship/releases/download/v5.1.2/FFVship_Vulkan.zip"
    $vshipZip = Get-Zip $vshipUrl (Join-Path $tmp "vship-vulkan.zip")
    $vshipDir = Join-Path $tmp "vship-extract"
    Expand-Zip $vshipZip $vshipDir
    $vshipDll = Get-ChildItem $vshipDir -Recurse -Filter "libvship.dll" | Select-Object -First 1
    if (-not $vshipDll) { throw "libvship.dll not found in the VShip release zip" }
    Copy-Item $vshipDll.FullName $vshipTarget -Force
    # Also keep a copy where the app updater would put it (portable layout).
    $vshipToolsDir = New-Item -ItemType Directory -Force -Path (Join-Path $Root "..\vship")
    Copy-Item $vshipDll.FullName (Join-Path $vshipToolsDir.FullName "libvship.dll") -Force
}

# ---- Verify -------------------------------------------------------------------
Write-Host "`nChecking the installation..."
$env:PATH = "$Root;$env:PATH"
& (Join-Path $pkgDst "vspipe.exe") --version
if ($LASTEXITCODE -ne 0) { throw "vspipe failed to start" }
Set-Content -Path (Join-Path $tmp "check.vpy") -Value @(
    "import vapoursynth as vs",
    "core = vs.core",
    "print('plugins:', 'lsmas' if hasattr(core, 'lsmas') else 'MISSING lsmas')",
    "print('fft3dneocl:', 'ok' if hasattr(core, 'fft3dneocl') else 'MISSING fft3dneocl')",
    "print('vszip:', 'ok' if hasattr(core, 'vszip') else 'MISSING vszip')",
    "print('vship:', 'ok' if hasattr(core, 'vship') else 'MISSING vship')"
) -Encoding ascii
& (Join-Path $pkgDst "vspipe.exe") --info (Join-Path $tmp "check.vpy") 2>&1 | Select-String "plugins:|fft3dneocl:|vszip:|vship:"
if ($LASTEXITCODE -ne 0) { throw "script check failed" }

Write-Host "`nVapourSynth is ready in $Root"
