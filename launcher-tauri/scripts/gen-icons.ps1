# Generates launcher-tauri/src-tauri/icons/icon.png and icon.ico (256x256)
# at build time using built-in Windows .NET System.Drawing so no binary files
# need to be committed to git.
param(
    [string]$OutDir = (Join-Path $PSScriptRoot '..\src-tauri\icons')
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$size = 256
$bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
$g.Clear([System.Drawing.Color]::Transparent)

# Dark rounded-square backdrop with rose/violet DarlingLucia accent gradient
$rect = New-Object System.Drawing.Rectangle(12, 12, 232, 232)
$path = New-Object System.Drawing.Drawing2D.GraphicsPath
$r = 48
$path.AddArc($rect.X, $rect.Y, $r, $r, 180, 90)
$path.AddArc($rect.Right - $r, $rect.Y, $r, $r, 270, 90)
$path.AddArc($rect.Right - $r, $rect.Bottom - $r, $r, $r, 0, 90)
$path.AddArc($rect.X, $rect.Bottom - $r, $r, $r, 90, 90)
$path.CloseFigure()

$bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
    (New-Object System.Drawing.Point(0, 0)),
    (New-Object System.Drawing.Point(256, 256)),
    [System.Drawing.Color]::FromArgb(255, 22, 18, 36),
    [System.Drawing.Color]::FromArgb(255, 11, 10, 18)
)
$g.FillPath($bgBrush, $path)

$borderPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 244, 63, 94), 6)
$g.DrawPath($borderPen, $path)

# Bold "DL" monogram
$font = New-Object System.Drawing.Font('Segoe UI', 96, [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)
$textBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
    (New-Object System.Drawing.Point(40, 40)),
    (New-Object System.Drawing.Point(220, 220)),
    [System.Drawing.Color]::FromArgb(255, 251, 113, 133),
    [System.Drawing.Color]::FromArgb(255, 168, 85, 247)
)
$sf = New-Object System.Drawing.StringFormat
$sf.Alignment = [System.Drawing.StringAlignment]::Center
$sf.LineAlignment = [System.Drawing.StringAlignment]::Center
$g.DrawString('DL', $font, $textBrush, (New-Object System.Drawing.RectangleF(0, 8, 256, 248)), $sf)

$pngPath = Join-Path $OutDir 'icon.png'
$bmp.Save($pngPath, [System.Drawing.Imaging.ImageFormat]::Png)

# Write valid PNG-embedded 256x256 .ico container
$pngBytes = [System.IO.File]::ReadAllBytes($pngPath)
$icoPath = Join-Path $OutDir 'icon.ico'
$ms = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter($ms)
$bw.Write([uint16]0)      # reserved
$bw.Write([uint16]1)      # type = icon
$bw.Write([uint16]1)      # count = 1
$bw.Write([byte]0)        # width 256
$bw.Write([byte]0)        # height 256
$bw.Write([byte]0)        # palette
$bw.Write([byte]0)        # reserved
$bw.Write([uint16]1)      # planes
$bw.Write([uint16]32)     # bpp
$bw.Write([uint32]$pngBytes.Length)
$bw.Write([uint32]22)     # offset
$bw.Write($pngBytes)
$bw.Flush()
[System.IO.File]::WriteAllBytes($icoPath, $ms.ToArray())

$bw.Dispose(); $ms.Dispose(); $sf.Dispose(); $textBrush.Dispose(); $font.Dispose()
$borderPen.Dispose(); $bgBrush.Dispose(); $path.Dispose(); $g.Dispose(); $bmp.Dispose()
Write-Host "Generated $pngPath and $icoPath"
