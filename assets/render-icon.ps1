# Render the same artwork for the Windows icon group and the in-app fallback.
Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = 'Stop'

function New-IconFrame([int]$Size) {
    $sourceSize = $Size * 6
    $source = [Drawing.Bitmap]::new($sourceSize, $sourceSize)
    $frame = [Drawing.Bitmap]::new($Size, $Size)
    $canvas = [Drawing.Graphics]::FromImage($source)
    $target = [Drawing.Graphics]::FromImage($frame)
    $tile = [Drawing.Drawing2D.GraphicsPath]::new()
    $halfDisc = [Drawing.Drawing2D.GraphicsPath]::new()
    try {
        $canvas.SmoothingMode = [Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $canvas.ScaleTransform($sourceSize / 100.0, $sourceSize / 100.0)

        $tile.AddArc(4, 4, 46, 46, 180, 90)
        $tile.AddArc(50, 4, 46, 46, 270, 90)
        $tile.AddArc(50, 50, 46, 46, 0, 90)
        $tile.AddArc(4, 50, 46, 46, 90, 90)
        $tile.CloseFigure()
        $canvas.FillPath([Drawing.Brushes]::Black, $tile)

        $disc = [Drawing.RectangleF]::new(22, 23, 54, 54)
        $canvas.FillEllipse([Drawing.Brushes]::White, $disc)
        # Keep the open half readable at the smallest tray sizes.
        $inset = if ($Size -le 24) { 8 } else { 6 }
        $disc.Inflate(-$inset, -$inset)
        $halfDisc.AddArc($disc, 90, 180)
        $halfDisc.CloseFigure()
        $canvas.FillPath([Drawing.Brushes]::Black, $halfDisc)

        $target.CompositingMode = [Drawing.Drawing2D.CompositingMode]::SourceCopy
        $target.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $target.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $target.DrawImage($source, 0, 0, $Size, $Size)

        $png = [IO.MemoryStream]::new()
        try {
            $frame.Save($png, [Drawing.Imaging.ImageFormat]::Png)
            return ,$png.ToArray()
        } finally {
            $png.Dispose()
        }
    } finally {
        foreach ($resource in @($halfDisc, $tile, $target, $canvas, $frame, $source)) {
            $resource.Dispose()
        }
    }
}

$sizes = 16, 20, 24, 32, 40, 48, 64, 96, 128, 256
$frames = @{}
foreach ($size in $sizes) {
    $frames[$size] = New-IconFrame $size
}
[IO.File]::WriteAllBytes((Join-Path $PSScriptRoot 'dimkit.png'), $frames[64])

$stream = [IO.File]::Create((Join-Path $PSScriptRoot 'dimkit.ico'))
$writer = [IO.BinaryWriter]::new($stream)
try {
    $writer.Write([uint16]0)
    $writer.Write([uint16]1)
    $writer.Write([uint16]$sizes.Count)
    $offset = 6 + 16 * $sizes.Count
    foreach ($size in $sizes) {
        # The directory encodes 256 pixels as zero.
        $writer.Write([byte]($size % 256))
        $writer.Write([byte]($size % 256))
        $writer.Write([uint16]0)
        $writer.Write([uint16]1)
        $writer.Write([uint16]32)
        $writer.Write([uint32]$frames[$size].Length)
        $writer.Write([uint32]$offset)
        $offset += $frames[$size].Length
    }
    foreach ($size in $sizes) {
        $writer.Write([byte[]]$frames[$size])
    }
} finally {
    $writer.Dispose()
}
