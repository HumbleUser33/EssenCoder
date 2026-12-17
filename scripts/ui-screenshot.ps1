<#
.SYNOPSIS
    Screenshots the EssenCoder window for visual review (development helper).

.DESCRIPTION
    Launches the built app, finds its real window, lifts it above every other
    window, checks that it really is visible, and saves one PNG per page. The
    app takes `--page <name>` (see Section::from_name) so any sidebar page can
    be shot without clicking, and `-Open <file>` passes the app's `--open`,
    which loads a source exactly as the Video page's Open button does (probe
    included) - the only way to see a page with real tracks in it. DPI-aware on purpose: the PNG is captured in
    real screen pixels, so it is sharp on a scaled display.

    What measuring on this machine taught the script to do:
      - the process owns SEVERAL windows titled "EssenCoder" (winit registers
        every one of them under the same class), and `Process.MainWindowHandle`
        picks one that is not the visible one - so the window is found by
        enumerating the process's own unowned visible windows and taking the
        largest;
      - PrintWindow(PW_RENDERFULLCONTENT) yields a black image (the window is
        GPU-composited), so the rectangle is photographed off the screen;
      - from a background process, SetForegroundWindow and the TOPMOST raise
        need the current foreground thread's input queue attached, otherwise
        they return "ok" and change nothing;
      - even then nothing proves the app ended up on top, so before grabbing,
        WindowFromPoint is asked for the centre of the window: a different
        window means the PNG would lie, and the script says who blocks it.

    Nothing is installed or changed: the app runs from its own build folder
    (target/debug) with its own data/, and the process is killed at the end.

.EXAMPLE
    scripts\ui-screenshot.ps1
    scripts\ui-screenshot.ps1 -Page 'video','muxing','encode'
    scripts\ui-screenshot.ps1 -Exe target\release\EssenCoder.exe -Tag after
    # a page full of real data (the app's own --open, probe included):
    scripts\ui-screenshot.ps1 -Page 'muxing','audio' -Open 'Test-samples\Sample-ORIG.mkv'
    # the window of an app that is ALREADY running (mid-encode capture):
    scripts\ui-screenshot.ps1 -AttachPid 12345 -WinW 1040 -WinH 880 -Tag live
#>
param(
    # Sidebar page names: tools, video, audio, subs, crop, denoise, resize,
    # av1, grain, auto-boost, muxing, encode, profiles.
    [string[]]$Page = @('tools'),
    [string]$Exe = 'target\debug\EssenCoder.exe',
    [string]$OutDir = "$env:TEMP\opencode\ui-shots",
    [string]$Tag = 'before',
    # A source to load at startup (the app's --open): pages then show real
    # tracks instead of "open a file first".
    [string]$Open = '',
    # Shoot the window of an app that is ALREADY running (pid) instead of
    # launching one: for capturing a live encode mid-progress. Nothing is
    # started and nothing is killed in this mode.
    [int]$AttachPid = 0,
    [int]$WinW = 1280,
    [int]$WinH = 860,
    # Extra wait after the window appears (tool versions, probes, animations).
    [int]$SettleMs = 4500
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$sig = @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class Win32Shot {
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int n);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr h, uint cmd);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, IntPtr pid);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int max);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, StringBuilder s, int max);
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool attach);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint flags);
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
'@
Add-Type -TypeDefinition $sig
# Physical pixels: the PNG then matches what the eye sees on a scaled display.
[void][Win32Shot]::SetProcessDPIAware()

# Where the window goes: the same spot for every shot, fully on screen.
$script:WinX = 30
$script:WinY = 20
$script:TargetPid = 0

function Window-Area([IntPtr]$h) {
    $r = New-Object Win32Shot+RECT
    if (-not [Win32Shot]::GetWindowRect($h, [ref]$r)) { return 0 }
    return [long]($r.Right - $r.Left) * ($r.Bottom - $r.Top)
}

# The app's real window: visible, unowned (a popup or a helper window has an
# owner), big enough to be the main one, largest of them all. MainWindowHandle
# cannot be trusted here - measured, it returned a sibling window.
function Find-AppWindow([int]$processId) {
    $script:TargetPid = $processId
    $candidates = New-Object System.Collections.Generic.List[object]
    $cb = [Win32Shot+EnumProc] {
        param($h, $l)
        $pid2 = [uint32]0
        [void][Win32Shot]::GetWindowThreadProcessId($h, [ref]$pid2)
        if ($pid2 -eq $script:TargetPid -and [Win32Shot]::IsWindowVisible($h) `
            -and [Win32Shot]::GetWindow($h, 4) -eq [IntPtr]::Zero) {   # GW_OWNER = 4
            $area = Window-Area $h
            if ($area -gt 20000) {
                $candidates.Add([pscustomobject]@{ Handle = $h; Area = $area }) | Out-Null
            }
        }
        return $true
    }
    [void][Win32Shot]::EnumWindows($cb, [IntPtr]::Zero)
    if ($candidates.Count -eq 0) { return $null }
    $best = $candidates | Sort-Object Area -Descending | Select-Object -First 1
    if ($candidates.Count -gt 1) {
        Write-Output ("  note: {0} candidate windows for this pid, took the largest ({1} px)" -f `
            $candidates.Count, $best.Area)
    }
    return $best.Handle
}

# Describe a window in one line (who blocked the shot, which window was taken).
function Describe-Window([IntPtr]$h) {
    $t = New-Object System.Text.StringBuilder 256
    [void][Win32Shot]::GetWindowTextW($h, $t, 256)
    $cls = New-Object System.Text.StringBuilder 256
    [void][Win32Shot]::GetClassNameW($h, $cls, 256)
    $ownerPid = [uint32]0
    [void][Win32Shot]::GetWindowThreadProcessId($h, [ref]$ownerPid)
    $owner = try { (Get-Process -Id $ownerPid -ErrorAction Stop).ProcessName } catch { '?' }
    return 'pid={0} ({1}) class=''{2}'' title=''{3}''' -f $ownerPid, $owner, $cls.ToString(), $t.ToString()
}

# Lift the window above all others. From a background process this needs the
# foreground thread's input queue attached: without it, Windows answers "true"
# to SetForegroundWindow/SetWindowPos and moves nothing.
function Force-OnTop([IntPtr]$hwnd) {
    $fg = [Win32Shot]::GetForegroundWindow()
    $fgTid = [Win32Shot]::GetWindowThreadProcessId($fg, [IntPtr]::Zero)
    $selfTid = [Win32Shot]::GetCurrentThreadId()
    $attached = $fgTid -ne 0 -and [Win32Shot]::AttachThreadInput($selfTid, $fgTid, $true)
    # HWND_TOPMOST(-1) + SWP_SHOWWINDOW(0x40); NOACTIVATE deliberately not set,
    # the raise only sticks when the window really gets activated.
    [void][Win32Shot]::SetWindowPos($hwnd, [IntPtr](-1), $script:WinX, $script:WinY, `
        $script:WinW, $script:WinH, 0x40)
    [void][Win32Shot]::BringWindowToTop($hwnd)
    [void][Win32Shot]::SetForegroundWindow($hwnd)
    if ($attached) { [void][Win32Shot]::AttachThreadInput($selfTid, $fgTid, $false) }
}

# Would a click at the window's centre hit that window? The only honest proof
# before photographing its rectangle.
function Test-Visible([IntPtr]$hwnd) {
    $rect = New-Object Win32Shot+RECT
    [void][Win32Shot]::GetWindowRect($hwnd, [ref]$rect)
    $pt = New-Object Win32Shot+POINT
    $pt.X = [int](($rect.Left + $rect.Right) / 2)
    $pt.Y = [int](($rect.Top + $rect.Bottom) / 2)
    $hit = [Win32Shot]::WindowFromPoint($pt)
    if ($hit -eq [IntPtr]::Zero) { return $false }
    return ($hit -eq $hwnd) -or ([Win32Shot]::GetAncestor($hit, 2) -eq $hwnd)
}

# True when a few sampled pixels carry real content: a failed GPU capture is
# fully black, a dark themed app is not (it has text, lines, icons).
function Test-HasContent([System.Drawing.Bitmap]$bmp) {
    $bright = 0
    foreach ($fx in 0.1, 0.3, 0.5, 0.7, 0.9) {
        foreach ($fy in 0.1, 0.3, 0.5, 0.7, 0.9) {
            $x = [Math]::Min([int]($bmp.Width * $fx), $bmp.Width - 1)
            $y = [Math]::Min([int]($bmp.Height * $fy), $bmp.Height - 1)
            $c = $bmp.GetPixel($x, $y)
            if ([Math]::Max([Math]::Max($c.R, $c.G), $c.B) -gt 24) { $bright++ }
        }
    }
    return $bright -ge 2
}

function Grab-Window([IntPtr]$hwnd, [string]$out) {
    $client = New-Object Win32Shot+RECT
    [void][Win32Shot]::GetClientRect($hwnd, [ref]$client)
    $bmp = $null
    $note = ''
    if ($client.Right -gt 50 -and $client.Bottom -gt 50) {
        $bmp = [System.Drawing.Bitmap]::new($client.Right, $client.Bottom,
            [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $gfx = [System.Drawing.Graphics]::FromImage($bmp)
        $hdc = $gfx.GetHdc()
        # PW_CLIENTONLY(1) | PW_RENDERFULLCONTENT(2)
        $printed = [Win32Shot]::PrintWindow($hwnd, $hdc, 3)
        $gfx.ReleaseHdc($hdc)
        if ($printed -and (Test-HasContent $bmp)) {
            $note = 'PrintWindow'
        }
        else {
            $gfx.Dispose(); $bmp.Dispose(); $bmp = $null
        }
    }
    if (-not $bmp) {
        # Screen grab of the rectangle - only honest if the window is really
        # on top, so lift it, verify, retry, and say who blocks it if not.
        $visible = $false
        for ($try = 1; $try -le 5; $try++) {
            Force-OnTop $hwnd
            Start-Sleep -Milliseconds 350
            if (Test-Visible $hwnd) { $visible = $true; break }
        }
        if (-not $visible) {
            $rect = New-Object Win32Shot+RECT
            [void][Win32Shot]::GetWindowRect($hwnd, [ref]$rect)
            $pt = New-Object Win32Shot+POINT
            $pt.X = [int](($rect.Left + $rect.Right) / 2)
            $pt.Y = [int](($rect.Top + $rect.Bottom) / 2)
            Write-Warning ("the app window stays under another one ({0}) - the PNG may show that window" -f `
                (Describe-Window ([Win32Shot]::WindowFromPoint($pt))))
        }
        $rect = New-Object Win32Shot+RECT
        [void][Win32Shot]::GetWindowRect($hwnd, [ref]$rect)
        $bmp = [System.Drawing.Bitmap]::new($rect.Right - $rect.Left, $rect.Bottom - $rect.Top)
        $gfx = [System.Drawing.Graphics]::FromImage($bmp)
        $gfx.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bmp.Size)
        $note = 'screen grab'
    }
    $size = '{0} x {1}' -f $bmp.Width, $bmp.Height
    $bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
    $gfx.Dispose()
    $bmp.Dispose()
    Write-Output "saved $out ($size px, $note)"
}

$exePath = (Resolve-Path $Exe).Path
if ($Open) {
    if (-not (Test-Path -LiteralPath $Open)) { throw "--open source not found: $Open" }
    # Absolute: the launched app must find it whatever its own working folder.
    $Open = (Resolve-Path -LiteralPath $Open).Path
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

if ($AttachPid -gt 0) {
    # Attach mode: the app is already running (its own pid given); find its
    # window, lift it the same way, shoot once, touch nothing else.
    $hwnd = [IntPtr]::Zero
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline -and $hwnd -eq [IntPtr]::Zero) {
        $found = Find-AppWindow $AttachPid
        if ($found) { $hwnd = $found } else { Start-Sleep -Milliseconds 250 }
    }
    if ($hwnd -eq [IntPtr]::Zero) { throw "no window found for pid $AttachPid" }
    [void][Win32Shot]::ShowWindow($hwnd, 9)   # SW_RESTORE
    Force-OnTop $hwnd
    Start-Sleep -Milliseconds $SettleMs
    Grab-Window $hwnd (Join-Path $OutDir ("{0}-attached.png" -f $Tag))
    return
}

foreach ($name in $Page) {
    $appArgs = @('--page', $name)
    if ($Open) { $appArgs += @('--open', $Open) }
    $proc = Start-Process -FilePath $exePath -ArgumentList $appArgs `
        -PassThru -WindowStyle Hidden
    try {
        $deadline = (Get-Date).AddSeconds(30)
        $hwnd = [IntPtr]::Zero
        while ((Get-Date) -lt $deadline -and $hwnd -eq [IntPtr]::Zero) {
            $proc.Refresh()
            $found = Find-AppWindow $proc.Id
            if ($found) { $hwnd = $found }
            else { Start-Sleep -Milliseconds 250 }
        }
        if ($hwnd -eq [IntPtr]::Zero) {
            Write-Warning "no window appeared for page '$name'"
            continue
        }
        [void][Win32Shot]::ShowWindow($hwnd, 9)   # SW_RESTORE
        Force-OnTop $hwnd
        Start-Sleep -Milliseconds $SettleMs
        Grab-Window $hwnd (Join-Path $OutDir ("{0}-{1}.png" -f $Tag, $name))
    }
    finally {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    }
}
