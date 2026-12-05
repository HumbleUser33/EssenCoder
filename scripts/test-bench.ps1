# ============================================================================
# EssenCoder end-to-end test bench (run by the agent; the user only validates
# the result afterwards). PowerShell 5.1 compatible.
#
#   .\scripts\test-bench.ps1              full bench (encodes ~8 min)
#   .\scripts\test-bench.ps1 -SkipMpc     no MPC-HC playback step
#
# Everything it does, and every check, is written to
# Test-samples\bench\report.md; screenshots next to it. Exit code = number
# of failed checks.
# ============================================================================
param(
    [switch]$SkipGui,
    [switch]$SkipEncodes,
    [switch]$SkipMpc
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$exe = Join-Path $root 'target\debug\EssenCoder.exe'
$ffprobe = Join-Path $root 'target\debug\tools\ffmpeg\bin\ffprobe.exe'
$mpcExe = 'C:\Program Files\MPC-HC\mpc-hc64.exe'
$mediainfo = (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Filter MediaInfo.exe -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
$bench = Join-Path $root 'Test-samples\bench'
if (-not (Test-Path $bench)) { New-Item -ItemType Directory -Path $bench | Out-Null }
# Canonical (versioned) job definitions live in scripts\bench; copy them to
# the working folder so the bench runs from a clean checkout.
Copy-Item (Join-Path $root 'scripts\bench\*.job.json') $bench -Force
$reportPath = Join-Path $bench 'report.md'

$script:failures = 0
$script:lines = New-Object System.Collections.Generic.List[string]

function Log([string]$s) {
    $script:lines.Add($s)
    Write-Host $s
}
function Check([bool]$ok, [string]$name, [string]$detail = '') {
    if (-not $ok) { $script:failures++ }
    $tag = if ($ok) { 'PASS' } else { 'FAIL' }
    if ($detail) { Log "- [$tag] $name :: $detail" } else { Log "- [$tag] $name" }
}
function Note([string]$s) { Log "  . $s" }

function Take-Screenshot([string]$path) {
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $b = New-Object System.Drawing.Bitmap([System.Windows.Forms.Screen]::PrimaryScreen.Bounds.Width, [System.Windows.Forms.Screen]::PrimaryScreen.Bounds.Height)
    $g = [System.Drawing.Graphics]::FromImage($b)
    $g.CopyFromScreen(0, 0, 0, 0, $b.Size)
    $b.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $b.Dispose()
    Log "  screenshot -> $path"
}
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public class Win32Bench { [DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr hWnd); [DllImport("user32.dll")] public static extern bool ShowWindow(System.IntPtr hWnd, int nCmdShow); }'

function Get-FrameSideData([string]$file) {
    $out = & $ffprobe -v error -select_streams v:0 -read_intervals "%+#3" -show_frames -show_entries frame=side_data_list -of json $file 2>&1
    return ($out -join "`n")
}

# Reads the source's real content light (MaxCLL/MaxFALL). Returns the
# "CLL,FALL" string when the source carries a non-zero value, or empty
# when it has no content light or a 0/0 placeholder (DV P7 sources often
# carry an empty content light SEI).
function Get-SourceContentLight([string]$file) {
    $json = & $ffprobe -v error -select_streams v:0 -read_intervals "%+#1" -show_frames -show_entries frame=side_data_list -of json $file 2>$null | Out-String
    try {
        $parsed = $json | ConvertFrom-Json
        foreach ($frame in $parsed.frames) {
            foreach ($side in $frame.side_data_list) {
                if ($side.side_data_type -eq 'Content light level metadata') {
                    $cll = [int]$side.max_content
                    $fall = [int]$side.max_average
                    if ($cll -gt 0 -or $fall -gt 0) { return "$cll,$fall" }
                }
            }
        }
    } catch {}
    return ''
}
function Get-FormatDuration([string]$file) {
    # InvariantCulture: the French locale would choke on the "." decimal.
    $d = & $ffprobe -v error -show_entries format=duration -of default=nk=1:nw=1 $file 2>&1
    try { return [double]::Parse(($d | Select-Object -First 1).ToString().Trim(), [System.Globalization.CultureInfo]::InvariantCulture) } catch { return -1 }
}

Log "# EssenCoder test bench - $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')"
Log ""
Log "exe: $exe ($((Get-Item $exe).LastWriteTime))"
Log "mediainfo: $mediainfo"
Log ""

# ---------------------------------------------------------------------------
# 0. Clean slate
# ---------------------------------------------------------------------------
Get-Process EssenCoder, mpc-hc64 -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep 1
foreach ($pattern in @('*.mux-temp*', '*.dvtemp.rpu', '*.hdr10plus-temp.json')) {
    $left = Get-ChildItem $bench -Filter $pattern -ErrorAction SilentlyContinue
    if ($left) { $left | Remove-Item -Force }
}

# ---------------------------------------------------------------------------
# 1. GUI smoke test: the app must start, render, and stay alive.
# ---------------------------------------------------------------------------
if (-not $SkipGui) {
    Log "## 1. GUI launch"
    $p = Start-Process $exe -PassThru
    Start-Sleep 8
    $p.Refresh()
    $alive = -not $p.HasExited
    Check $alive 'app starts and stays up (8 s)'
    if ($alive) {
        $proc = Get-Process -Id $p.Id
        $title = $proc.MainWindowTitle
        Check ($title -like '*EssenCoder*') 'window title is EssenCoder' "title='$title'"
        [Win32Bench]::ShowWindow($proc.MainWindowHandle, 9) | Out-Null
        [Win32Bench]::SetForegroundWindow($proc.MainWindowHandle) | Out-Null
        Start-Sleep 2
        Take-Screenshot (Join-Path $bench 'gui.png')
        $proc.CloseMainWindow() | Out-Null
        Start-Sleep 3
        if (-not $proc.HasExited) { $proc.Kill() }
    }
    Log ""
}

# ---------------------------------------------------------------------------
# 2. Headless encodes (same pipeline as the GUI).
# ---------------------------------------------------------------------------
$jobRuns = @(
    @{ file = 'bench-sample2.job.json'; dv = $true; hdr10plus = $true; grain = '--film-grain 8'; width = '1280' },
    @{ file = 'bench-sample.job.json'; dv = $true; hdr10plus = $false; grain = '--film-grain 8'; width = '1280' },
    @{ file = 'bench-photon.job.json'; dv = $true; hdr10plus = $false; photon = 3200; width = '640' }
)
if (-not $SkipEncodes) {
    foreach ($jr in $jobRuns) {
        $jf = Join-Path $bench $jr.file
        $jobJson = Get-Content $jf -Raw | ConvertFrom-Json
        $out = $jobJson.jobs[0].output
        $name = [IO.Path]::GetFileNameWithoutExtension($out)
        Log "## 2.${name} headless encode"
        if (Test-Path $out) { Remove-Item $out -Force }
        $encLog = Join-Path $bench "$name.out.txt"
        $errLog = Join-Path $bench "$name.err.txt"
        $t0 = Get-Date
        # cmd /c keeps the real exit code ($LASTEXITCODE): with
        # Start-Process -PassThru, ExitCode comes back empty on PS 5.1.
        cmd /c "`"$exe`" --headless `"$jf`"" 1> $encLog 2> $errLog
        $mins = [math]::Round(((Get-Date) - $t0).TotalMinutes, 1)
        $code = $LASTEXITCODE
        Check ($code -eq 0) "$name exit code" "exit=$code after ${mins} min"
        $enc = if (Test-Path $encLog) { Get-Content $encLog } else { @() }

        # Pipeline steps visible in the log.
        Check (($enc -join "`n") -match 'extracting the DV layer') "$name DV extraction logged"
        if ($jr.hdr10plus) {
            Check (($enc -join "`n") -match 'extracting the HDR10\+ layer') "$name HDR10+ extraction logged"
        }
        Check (($enc -join "`n") -match 'muxing audio/subtitle') "$name mux step logged"
        Check (($enc -join "`n") -match 'FINAL ok=true') "$name FINAL ok=true"

        # Grain flags as configured (Manual jobs) and mode exclusivity.
        if ($jr.grain) {
            Check (($enc -join "`n") -match [regex]::Escape($jr.grain)) "$name encoder got '$($jr.grain)'"
            Check (($enc -join "`n") -notmatch '--photon-noise') "$name no photon flags in a film-grain job"
        }
        if ($jr.photon) {
            Check (($enc -join "`n") -match "--photon-noise $($jr.photon)") "$name encoder got photon-noise ISO"
            Check (($enc -join "`n") -match '--photon-noise-chroma 1') "$name encoder got photon chroma"
            Check (($enc -join "`n") -notmatch '--film-grain') "$name no film-grain flags in a photon job"
            # The encoder would warn and use BT.709 if the app failed to
            # pass the probed transfer characteristics through the pipe.
            Check (($enc -join "`n") -notmatch 'defaulting to BT\.709') "$name photon got the real transfer characteristics"
        }

        # Output file + video streams.
        $okSize = (Test-Path $out) -and ((Get-Item $out).Length -gt 50000)
        Check $okSize "$name output exists and is plausible" "size=$((Get-Item $out -ErrorAction SilentlyContinue).Length) B"
        if ($okSize) {
            $vcodec = & $ffprobe -v error -select_streams v:0 -show_entries stream=codec_name,width,height -of csv=p=0 $out 2>&1
            Note "video stream: $vcodec"
            Check (($vcodec -join '') -match 'av1') "$name video codec is AV1"
            Check (($vcodec -join '') -match $jr.width) "$name resized to $($jr.width) width" "stream=$vcodec"
            $acodec = & $ffprobe -v error -select_streams a:0 -show_entries stream=codec_name -of csv=p=0 $out 2>&1
            $srcAcodec = & $ffprobe -v error -select_streams a:0 -show_entries stream=codec_name -of csv=p=0 $jobJson.jobs[0].source 2>&1
            if ([string]$srcAcodec) {
                $hasAudio = -not [string]::IsNullOrEmpty("$acodec")
                Check $hasAudio "$name audio track present (copy-mux)" "audio=$acodec"
            } else {
                Note 'source has no audio track, mux check skipped'
            }

            # Dynamic/static HDR side data in the encoded frames.
            $sd = Get-FrameSideData $out
            Check ($sd -match 'Dolby Vision') "$name frames carry Dolby Vision RPU"
            if ($jr.hdr10plus) {
                Check ($sd -match 'SMPTE2094-40') "$name frames carry HDR10+ (SMPTE2094-40)"
            }
            Check ($sd -match 'Mastering display') "$name frames carry mastering display"
            # Only assert content light when the source carries a real value:
            # a 0/0 SEI is a "not specified" placeholder (DV P7 often has one),
            # which the app correctly declines to write as --content-light 0,0.
            $srcLight = Get-SourceContentLight $jobJson.jobs[0].source
            if ($srcLight) {
                Check ($sd -match 'Content light') "$name frames carry content light level" "source MaxCLL/FALL=$srcLight"
            } else {
                Note 'source content light is 0/0 (unspecified), skipping that check'
            }

            # Duration must match the source (nothing truncated).
            $dOut = Get-FormatDuration $out
            $dSrc = Get-FormatDuration $jobJson.jobs[0].source
            $dOk = ($dOut -ge 0) -and ([math]::Abs($dOut - $dSrc) -lt 2.0)
            Check $dOk "$name duration matches source" "out=$dOut s src=$dSrc s"

            # MediaInfo declares the metadata as the user expects.
            $mi = ''
            if ($mediainfo) { $mi = (& $mediainfo $out 2>&1) -join "`n" }
            $hdrLine = ($mi -split "`n" | Where-Object { $_ -match 'HDR format|Mastering display|Dolby Vision|Max Light' } | Select-Object -First 6)
            foreach ($l in $hdrLine) { Note ("mediainfo: " + $l.Trim()) }
            if ($jr.hdr10plus) {
                Check ($mi -match 'HDR10\+|ST 2094') "$name MediaInfo reports HDR10+ (SMPTE ST 2094 / HDR10+)"
            }
            Check ($mi -match 'Dolby Vision') "$name MediaInfo reports Dolby Vision"

            # No temp files left behind.
            $temps = @(Get-ChildItem $bench -Filter '*.mux-temp*'; Get-ChildItem $bench -Filter '*.dvtemp.rpu'; Get-ChildItem $bench -Filter '*.hdr10plus-temp.json' -ErrorAction SilentlyContinue)
            Check ($temps.Count -eq 0) "$name no temp files left" (($temps | ForEach-Object Name) -join ', ')
        }
        Log ""
    }

    # -----------------------------------------------------------------------
    # 3. Cancel test: a cancelled encode must clean its temp files and the
    #    final output must NOT be written.
    # -----------------------------------------------------------------------
    Log "## 3. cancel mid-encode"
    $jf = Join-Path $bench 'bench-sample2.job.json'
    $cancelOut = Join-Path $bench 'Sample2.canceltest.mkv'
    $jfCancel = Join-Path $bench 'bench-cancel.job.json'
    $json = Get-Content $jf -Raw
    $json = $json -replace [regex]::Escape($jobRuns[0].file), 'bench-cancel.job.json'
    $json = $json -replace 'Sample2\.bench\.mkv', 'Sample2.canceltest.mkv'
    $json = $json -replace '"id": 901', '"id": 903'
    [IO.File]::WriteAllText($jfCancel, $json, (New-Object System.Text.UTF8Encoding($false)))
    if (Test-Path $cancelOut) { Remove-Item $cancelOut -Force }
    cmd /c "`"$exe`" --headless `"$jfCancel`" --cancel-after 40" 1> (Join-Path $bench 'cancel.out.txt') 2> (Join-Path $bench 'cancel.err.txt')
    Check ($LASTEXITCODE -eq 3) 'cancel exit code is 3' "exit=$LASTEXITCODE"
    Check (-not (Test-Path $cancelOut)) 'cancelled encode left no final output'
    Start-Sleep 2
    $temps = @(Get-ChildItem $bench -Filter '*.mux-temp*'; Get-ChildItem $bench -Filter '*.dvtemp.rpu'; Get-ChildItem $bench -Filter '*.hdr10plus-temp.json' -ErrorAction SilentlyContinue)
    Check ($temps.Count -eq 0) 'cancelled encode left no temp files' (($temps | ForEach-Object Name) -join ', ')
    Log ""
}

# ---------------------------------------------------------------------------
# 4. MPC-HC playback smoke test (does the player open it without crashing).
# ---------------------------------------------------------------------------
if (-not $SkipMpc) {
    Log "## 4. MPC-HC playback"
    $play = Join-Path $bench 'Sample2.bench.mkv'
    if (Test-Path $play) {
        $m = Start-Process $mpcExe -ArgumentList "`"$play`"" -PassThru
        Start-Sleep 22
        $mp = Get-Process -Id $m.Id -ErrorAction SilentlyContinue
        if ($mp) {
            Check (-not $mp.HasExited) 'MPC-HC still playing after 22 s'
            Check ($mp.MainWindowTitle -like '*Sample2.bench*') 'MPC-HC window shows the file' "title='$($mp.MainWindowTitle)'"
            Take-Screenshot (Join-Path $bench 'mpc.png')
            $mp.CloseMainWindow() | Out-Null
            Start-Sleep 2
            if (-not $mp.HasExited) { $mp.Kill() }
        } else {
            Check $false 'MPC-HC still playing after 22 s' 'process is gone (crash?)'
        }
    } else {
        Check $false 'MPC-HC playback skipped: bench output missing' $play
    }
    Log ""
}

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------
Log ""
Log "## Result: $($script:failures) failure(s)"
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllLines($reportPath, $script:lines, $utf8NoBom)
Log "report -> $reportPath"
exit $script:failures
