# Regenerates EssenCoder's application icon from code (no binary source).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\gen-icon.ps1
#
# Draws the chosen design ("B": a geometric white E with film-strip
# sprocket holes along the top and bottom edges of a dark rounded square)
# at 512 px, then exports:
#   crates/app/resources/EssenCoder.ico   - embedded into the exe (build.rs)
#   crates/app/resources/EssenCoder.png   - 256 px, the runtime window icon
# The proposal sheet that produced this choice is assets/icon-proposals.png.
Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = 'Stop'

$M = 512
$bgTop = [System.Drawing.Color]::FromArgb(255, 42, 49, 66)
$bgBot = [System.Drawing.Color]::FromArgb(255, 22, 27, 36)
$ring  = [System.Drawing.Color]::FromArgb(255, 57, 68, 90)

function New-RoundedPath([single]$x, [single]$y, [single]$w, [single]$h, [single]$r) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    [void]$p.AddArc($x, $y, $d, $d, 180, 90)
    [void]$p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    [void]$p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    [void]$p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    [void]$p.CloseFigure()
    $p
}

function Resize-Bitmap($src, [int]$size) {
    $dst = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($dst)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.DrawImage($src, (New-Object System.Drawing.Rectangle(0, 0, $size, $size)))
    $g.Dispose()
    $dst
}

function New-Master {
    $bmp = New-Object System.Drawing.Bitmap($M, $M, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.Clear([System.Drawing.Color]::Transparent)

    $path = New-RoundedPath 8 8 496 496 104
    $brush = New-Object System.Drawing.Drawing2D.LinearGradientBrush( `
        (New-Object System.Drawing.Point(0, 0)), (New-Object System.Drawing.Point(0, $M)), $bgTop, $bgBot)
    $g.FillPath($brush, $path)
    $pen = New-Object System.Drawing.Pen($ring, 5)
    $g.DrawPath($pen, $path)

    # The E (arms shorter in the middle, like the chosen proposal).
    $bar = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::White)
    $wB = 52
    $g.FillRectangle($bar, 150, 132, $wB, 248)
    $g.FillRectangle($bar, 150, 132, 232, $wB)
    $g.FillRectangle($bar, 150, 230, 176, $wB)
    $g.FillRectangle($bar, 150, 328, 232, $wB)

    # Film-strip perforations: three bright rounded squares per edge.
    foreach ($hx in 118, 244, 370) {
        $hp = New-RoundedPath $hx 52 40 40 12
        $g.FillPath($bar, $hp)
        $hp2 = New-RoundedPath $hx 420 40 40 12
        $g.FillPath($bar, $hp2)
    }
    $g.Dispose()
    $bmp
}

# ICO container: header + one entry per size, each entry a PNG blob
# (PNG-compressed icon entries are valid for every size since Vista).
function New-Ico([System.Drawing.Bitmap]$master, [string]$path, [int[]]$sizes) {
    $blobs = @()
    foreach ($s in $sizes) {
        $tmp = Join-Path $env:TEMP "essencoder-ico-$s.png"
        $small = Resize-Bitmap $master $s
        $small.Save($tmp, [System.Drawing.Imaging.ImageFormat]::Png)
        $small.Dispose()
        $bytes = [IO.File]::ReadAllBytes($tmp)
        Remove-Item $tmp -Force
        $blobs += , $bytes   # comma: keep each PNG blob as one element
    }
    $ms = New-Object System.IO.MemoryStream
    $bw = New-Object System.IO.BinaryWriter($ms)
    $bw.Write([uint16]0)                  # reserved
    $bw.Write([uint16]1)                  # type: icon
    $bw.Write([uint16]$sizes.Count)
    $offset = 6 + 16 * $sizes.Count
    for ($i = 0; $i -lt $sizes.Count; $i++) {
        $s = $sizes[$i]
        $code = if ($s -ge 256) { 0 } else { $s }  # 256 px is stored as 0
        $bw.Write([byte]$code)            # width
        $bw.Write([byte]$code)            # height
        $bw.Write([byte]0)                # palette colors
        $bw.Write([byte]0)                # reserved
        $bw.Write([uint16]1)              # color planes
        $bw.Write([uint16]32)             # bits per pixel
        $bw.Write([uint32]$blobs[$i].Length)
        $bw.Write([uint32]$offset)
        $offset += $blobs[$i].Length
    }
    foreach ($b in $blobs) { $bw.Write($b) }
    [IO.File]::WriteAllBytes($path, $ms.ToArray())
    $bw.Dispose()
}

$res = Join-Path (Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)) 'crates\app\resources'
if (-not (Test-Path $res)) { New-Item -ItemType Directory -Path $res | Out-Null }

$master = New-Master
$master.Save((Join-Path $res 'icon-master.png'), [System.Drawing.Imaging.ImageFormat]::Png)
(Resize-Bitmap $master 256).Save((Join-Path $res 'EssenCoder.png'), [System.Drawing.Imaging.ImageFormat]::Png)
New-Ico $master (Join-Path $res 'EssenCoder.ico') @(16, 24, 32, 48, 64, 128, 256)
$master.Dispose()
Write-Output "wrote $res\EssenCoder.ico + EssenCoder.png"
