# EssenCoder - build the portable release: self-contained folder + zip.
#
# Assembles dist\stage\EssenCoder-vX.Y.Z\ with the release exe, the tools
# folder (copied from the dev tools dir, minus ffplay.exe, *.pdb debug
# symbols and __pycache__), LICENSE, NOTICE.md and a README, then runs a
# headless smoke encode using ONLY files inside the package, and finally
# zips it (the unzipped folder is exactly what was smoke-tested, minus the
# data/ the smoke run created).
#
# Usage: powershell -ExecutionPolicy Bypass -File scripts\package.ps1
#          -ToolsDir <dir>   source tools (default ..\target\debug\tools)
#          -SkipBuild        reuse the current target\release\EssenCoder.exe
#          -KeepPlay         keep ffplay.exe (167 MB, never used by the app)
#          -SkipSmoke        skip the headless smoke encode

param(
    [string]$ToolsDir = "",
    [string]$OutDir = "",
    [switch]$SkipBuild,
    [switch]$KeepPlay,
    [switch]$SkipSmoke
)
$ErrorActionPreference = "Stop"

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if ([string]::IsNullOrEmpty($ToolsDir)) { $ToolsDir = Join-Path $root "target\debug\tools" }
if ([string]::IsNullOrEmpty($OutDir)) { $OutDir = Join-Path $root "dist" }
$ToolsDir = (Resolve-Path $ToolsDir).Path

# ---- 1. version ------------------------------------------------------------
$version = ""
$inWs = $false
foreach ($line in Get-Content (Join-Path $root "Cargo.toml")) {
    if ($line -match '^\[workspace\.package\]') { $inWs = $true; continue }
    if ($line -match '^\[') { $inWs = $false }
    if ($inWs -and $line -match '^version\s*=\s*"([^"]+)"') { $version = $Matches[1]; break }
}
if (-not $version) { throw "could not read [workspace.package] version from Cargo.toml" }
$appName = "EssenCoder-v$version"
$appDir = Join-Path (Join-Path $OutDir "stage") $appName
Write-Host "packaging $appName (tools: $ToolsDir)"

# ---- 2. release build -------------------------------------------------------
if (-not $SkipBuild) {
    Push-Location $root
    # cmd /c wrapper on purpose: with $ErrorActionPreference Stop, a bare
    # native call turns cargo's normal "Compiling" stderr into a terminating
    # NativeCommandError for any caller that pipes 2>&1 (the trap that bit
    # test-boost/test-grain - same fix).
    cmd /c "cargo build --release -p essencoder 2>&1"
    $code = $LASTEXITCODE
    Pop-Location
    if ($code -ne 0) { throw "cargo build --release failed" }
}
$builtExe = Join-Path $root "target\release\EssenCoder.exe"
if (-not (Test-Path $builtExe)) { throw "missing $builtExe (run without -SkipBuild)" }

# ---- 3. assemble the folder --------------------------------------------------
$stage = Split-Path $appDir -Parent
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $appDir | Out-Null

Copy-Item $builtExe (Join-Path $appDir "EssenCoder.exe")
foreach ($f in @("LICENSE", "NOTICE.md")) {
    $src = Join-Path $root $f
    if (-not (Test-Path $src)) { throw "missing $src - it must ship with the release" }
    Copy-Item $src $appDir
}

# The AV1 screen normally regenerates the encoder option list from the
# installed SvtAv1EncApp; this copy is the fallback for a folder where no
# encoder has been installed yet.
$helpDir = Join-Path $appDir "docs"
New-Item -ItemType Directory -Force -Path $helpDir | Out-Null
$helpTxt = Get-ChildItem (Join-Path $root "docs") -Filter "SvtAv1EncApp-full-help-*.txt" |
    Sort-Object Name | Select-Object -Last 1
if (-not $helpTxt) { throw "no docs\SvtAv1EncApp-full-help-*.txt to ship" }
Copy-Item $helpTxt.FullName $helpDir

@"
EssenCoder v$version - portable AV1 encoder front end for SVT-AV1-Essential

  * Unzip anywhere, including a USB stick: no installer, no registry, no admin.
  * Run EssenCoder.exe. The app and everything it writes (tools/, data/)
    stay inside this folder.
  * All helper tools are bundled in tools\. The in-app Tools screen checks
    them and can download official updates (or fetch them yourself and drop
    them into tools\, see NOTICE.md for the sources).
  * The AV1 screen opens the encoder's full option list: generated from the
    installed encoder, or from docs\ when none is installed yet.

Requires 64-bit Windows 10/11 on an x86-64 CPU.
Third-party licenses: NOTICE.md.
"@ | Set-Content -Path (Join-Path $appDir "README.txt") -Encoding ascii

# Tools: verbatim copy except ffmpeg's ffplay (never used, 167 MB), the
# VapourSynth .pdb debug symbols (~80 MB, never loaded at runtime) and
# Python caches. robocopy exit codes 0-7 are success, 8+ are failure.
$rc = @($ToolsDir, (Join-Path $appDir "tools"), "/E", "/XD", "__pycache__",
        "/R:1", "/W:1", "/NFL", "/NDL", "/NJH", "/NJS")
$xf = @("*.pdb")
# Backups left next to a hand-swapped DLL (*.v10bak) are dev clutter.
$xf += @("*.v10bak")
if (-not $KeepPlay) { $xf += "ffplay.exe" }
$rc += @("/XF") + $xf
& robocopy @rc | Out-Null
if ($LASTEXITCODE -ge 8) { throw "robocopy failed with code $LASTEXITCODE" }
# The svt-fg companion release also ships the encoder itself; the app uses
# tools\svt-av1\SvtAv1EncApp.exe, so the duplicate goes.
$dup = Join-Path $appDir "tools\svt-av1-companion\SvtAv1EncApp.exe"
if (Test-Path $dup) { Remove-Item $dup -Force }
# tools\vship is a pre-0.6.6 leftover: the app dropped VShip (its last user
# was the Denoise detail probe) and the manifest has no entry for it, so the
# folder must not ride along into the zip - ~30 MB of dead weight.
$dead = Join-Path $appDir "tools\vship"
if (Test-Path $dead) { Remove-Item $dead -Recurse -Force }
# mkvmerge: the app only ever runs tools\mkvmerge\mkvmerge.exe, and since
# 0.5.0 that is the program writing the final MKV (every track, chapters,
# the Dolby Vision record). The portable suite's other tools, GUI, locales
# and docs (~230 MB) never ship - the exe itself is self-contained.
# `.installed.json` stays with the exe: it is the record that says which
# release is installed. Deleting it made every first launch of the zip
# offer an "update" for the newest mkvmerge (0.5.0 bug, roadmap item 57).
$mtx = Join-Path $appDir "tools\mkvmerge"
if (Test-Path $mtx) {
    Get-ChildItem $mtx -Exclude "mkvmerge.exe", ".installed.json" | Remove-Item -Recurse -Force
    if (-not (Test-Path (Join-Path $mtx "mkvmerge.exe"))) {
        throw "tools\mkvmerge exists but has no mkvmerge.exe"
    }
}

# Hard requirements the app cannot run without.
$required = @(
    "tools\manifest.json",
    "tools\svt-av1\SvtAv1EncApp.exe",
    "tools\ffmpeg\bin\ffmpeg.exe",
    "tools\ffmpeg\bin\ffprobe.exe",
    "tools\mkvmerge\mkvmerge.exe",
    "tools\vapoursynth\lib\site-packages\vapoursynth\vspipe.exe",
    "tools\vapoursynth\lib\site-packages\vapoursynth\plugins\LSMASHSource.dll",
    "tools\vapoursynth\lib\site-packages\vapoursynth\plugins\vszip\vszip.dll"
)
$missing = @($required | Where-Object { -not (Test-Path (Join-Path $appDir $_)) })
if ($missing.Count -gt 0) {
    throw "package incomplete, missing: $($missing -join ', ') (fix the dev tools dir first)"
}
# Optional tools: report only. (mkvmerge is NOT here: it writes the MKV.)
$optional = [ordered]@{
    "grain table tools" = "tools\svt-av1-companion\SvtFgEssential.exe"
    "Dolby Vision tool" = "tools\dovi_tool\dovi_tool.exe"
    "HDR10+ tool"       = "tools\hdr10plus_tool\hdr10plus_tool.exe"
    "FFT3dNeoCL"        = "tools\vapoursynth\lib\site-packages\vapoursynth\plugins\fft3dneocl.dll"
}
foreach ($k in $optional.Keys) {
    $state = if (Test-Path (Join-Path $appDir $optional[$k])) { "included" } else { "absent (optional)" }
    Write-Host ("  {0,-20} {1}" -f $k, $state)
}

# ---- 4. smoke test with the packaged files only ------------------------------
if (-not $SkipSmoke) {
    Write-Host "smoke test (headless plain encode from the package)..."
    $smoke = Join-Path $env:TEMP "essencoder-package-smoke"
    if (Test-Path $smoke) { Remove-Item $smoke -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $smoke | Out-Null
    $src = Join-Path $smoke "smoke.mp4"
    $outv = Join-Path $smoke "smoke.mkv"
    # Video AND an audio track, MKV out: the default container is MKV, and
    # the program writing it is the packaged mkvmerge - so the smoke test
    # proves that path, not just the encoder.
    & (Join-Path $appDir "tools\ffmpeg\bin\ffmpeg.exe") -hide_banner -loglevel error -y `
        -f lavfi -i "smptebars=size=320x240:rate=24:duration=2" `
        -f lavfi -i "sine=frequency=440:duration=2" -map 0:v -map 1:a `
        -pix_fmt yuv420p -c:v libx264 -preset ultrafast -c:a aac $src
    if (-not (Test-Path $src)) { throw "smoke: ffmpeg from the package failed to run" }
    $esc = { param($p) $p -replace '\\', '\\' }
    @"
{
  "schema_version": 1,
  "jobs": [
    {
      "id": 1,
      "source": "$(& $esc $src)",
      "output": "$(& $esc $outv)",
      "settings": { "speed": "Faster", "container": "Mkv", "rate_control": "Crf", "crf": 32.0 },
      "state": { "state": "queued" }
    }
  ]
}
"@ | Set-Content -Path (Join-Path $smoke "job.json") -Encoding ascii
    cmd /c "`"$(Join-Path $appDir 'EssenCoder.exe')`" --headless `"$(Join-Path $smoke 'job.json')`"" `
        1> (Join-Path $smoke "run.out.txt") 2> (Join-Path $smoke "run.err.txt")
    $code = $LASTEXITCODE
    # "FINAL ok=true" is the headless runner's own success marker; the size
    # floor only proves a real container was written (a CRF-32 test source
    # can be a few KB, so no aggressive threshold here).
    $outText = if (Test-Path (Join-Path $smoke "run.out.txt")) {
        Get-Content (Join-Path $smoke "run.out.txt") -Raw
    } else { "" }
    $ok = ($code -eq 0) -and ($outText -match 'FINAL ok=true') -and
          (Test-Path $outv) -and ((Get-Item $outv).Length -gt 1000)
    if (-not $ok) {
        Get-Content (Join-Path $smoke "run.err.txt") -ErrorAction SilentlyContinue | Select-Object -Last 5
        throw "smoke test failed (exit=$code, output=$outv)"
    }
    # The MKV must hold BOTH tracks and the run must be warning-free: a mux
    # that gave up leaves a `.video-only.webm` and a done-with-warning job,
    # which "FINAL ok=true" alone would not notice.
    $kinds = @(& (Join-Path $appDir "tools\ffmpeg\bin\ffprobe.exe") -v error `
        -show_entries stream=codec_type -of csv=p=0 $outv 2>$null) -join '+'
    if ($kinds -notmatch 'video' -or $kinds -notmatch 'audio') {
        throw "smoke: the muxed MKV lacks a track ($kinds) - packaged mkvmerge broken?"
    }
    $kept = @(Get-ChildItem $smoke -Filter '*.video-only.*' -ErrorAction SilentlyContinue)
    if ($kept.Count -gt 0 -or $outText -match 'FINAL warning:') {
        throw "smoke: the mux reported a problem ($($kept.Name -join ', '))"
    }
    Write-Host "smoke ok: mkv $((Get-Item $outv).Length) bytes, streams $kinds"
    # The run creates data/ next to the exe; ship without user state.
    Remove-Item (Join-Path $appDir "data") -Recurse -Force -ErrorAction SilentlyContinue
}

# ---- 5. zip ------------------------------------------------------------------
$zip = Join-Path $OutDir "$appName-win64-portable.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
$sw = [System.Diagnostics.Stopwatch]::StartNew()
# bsdtar (built into Windows 10+) writes spec-compliant zip entries and keeps
# the EssenCoder-vX.Y.Z/ top folder; .NET's ZipFile is the fallback.
$tar = Join-Path $env:SystemRoot "System32\tar.exe"
if (Test-Path $tar) {
    & $tar -a -cf $zip -C $stage $appName
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path $zip)) { throw "tar failed with code $LASTEXITCODE" }
}
else {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $stage, $zip, [System.IO.Compression.CompressionLevel]::Optimal, $false)
}
$sw.Stop()

# ---- 6. report ---------------------------------------------------------------
function Folder-MB($p) {
    $s = (Get-ChildItem $p -Recurse -File | Measure-Object Length -Sum).Sum
    "{0,8:N1} Mo" -f ($s / 1MB)
}
Write-Host ""
Write-Host ("folder  {0}" -f (Folder-MB $appDir))
foreach ($d in Get-ChildItem (Join-Path $appDir "tools") -Directory) {
    Write-Host ("  {0,-22}{1}" -f $d.Name, (Folder-MB $d.FullName))
}
Write-Host ("zip     {0}  in {1:N0}s" -f (Folder-MB $zip), $sw.Elapsed.TotalSeconds)
# .NET API directly: Get-FileHash is not available in every PowerShell host.
$fs = [System.IO.File]::OpenRead($zip)
try { $hashBytes = [System.Security.Cryptography.SHA256]::Create().ComputeHash($fs) }
finally { $fs.Dispose() }
Write-Host ("sha256  {0}" -f (($hashBytes | ForEach-Object { $_.ToString('x2') }) -join ''))
Write-Host ""
Write-Host "release zip: $zip"
