param([string]$OutDir = $PSScriptRoot)
# Draws the Setup art: app.ico (the composer ring gauge) and the wizard
# images at 100% / 150% / 200% scale. Called by build.ps1 when any is missing.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$ink = [Drawing.Color]::FromArgb(32, 35, 41)
$accent = [Drawing.Color]::FromArgb(53, 102, 190)
$track = [Drawing.Color]::FromArgb(216, 224, 237)

function New-Canvas([int]$Width, [int]$Height) {
  $bitmap = [Drawing.Bitmap]::new($Width, $Height, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
  $g = [Drawing.Graphics]::FromImage($bitmap)
  $g.SmoothingMode = 'AntiAlias'; $g.TextRenderingHint = 'AntiAliasGridFit'; $g.InterpolationMode = 'HighQualityBicubic'
  return $bitmap, $g
}

# The ring gauge: a light track with a 30% arc from twelve o'clock.
function Draw-Ring($g, [single]$X, [single]$Y, [single]$Size) {
  $stroke = [Math]::Max(1.5, $Size * 0.16)
  $inset = $stroke / 2 + $Size * 0.04
  $rect = [Drawing.RectangleF]::new($X + $inset, $Y + $inset, $Size - 2 * $inset, $Size - 2 * $inset)
  $pen = [Drawing.Pen]::new($track, $stroke); $g.DrawEllipse($pen, $rect); $pen.Dispose()
  $pen = [Drawing.Pen]::new($accent, $stroke); $pen.StartCap = 'Round'; $pen.EndCap = 'Round'
  $g.DrawArc($pen, $rect, -90, 108); $pen.Dispose()
}

# app.ico: PNG frames, the format Windows Vista and later read natively.
$sizes = 16, 20, 24, 32, 40, 48, 64, 96, 128, 256
$frames = foreach ($size in $sizes) {
  $bitmap, $g = New-Canvas $size $size
  Draw-Ring $g 0 0 $size
  $g.Dispose()
  $stream = [IO.MemoryStream]::new(); $bitmap.Save($stream, [Drawing.Imaging.ImageFormat]::Png); $bitmap.Dispose()
  , $stream.ToArray()
}
$out = [IO.File]::Create((Join-Path $OutDir 'app.ico'))
$w = [IO.BinaryWriter]::new($out)
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
  $s = $sizes[$i]; $b = if ($s -ge 256) { 0 } else { $s }
  $w.Write([byte]$b); $w.Write([byte]$b); $w.Write([byte]0); $w.Write([byte]0)
  $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$frames[$i].Length); $w.Write([uint32]$offset)
  $offset += $frames[$i].Length
}
foreach ($frame in $frames) { $w.Write([byte[]]$frame) }
$w.Dispose(); $out.Dispose()

function Save-Bmp($bitmap, [string]$Name) {
  # Inno Setup wants opaque 24-bit bitmaps.
  $flat = [Drawing.Bitmap]::new($bitmap.Width, $bitmap.Height, [Drawing.Imaging.PixelFormat]::Format24bppRgb)
  $g = [Drawing.Graphics]::FromImage($flat); $g.Clear([Drawing.Color]::White); $g.DrawImage($bitmap, 0, 0, $bitmap.Width, $bitmap.Height); $g.Dispose()
  $flat.Save((Join-Path $OutDir $Name), [Drawing.Imaging.ImageFormat]::Bmp); $flat.Dispose(); $bitmap.Dispose()
}

foreach ($pair in @(@(1.0, 164), @(1.5, 246), @(2.0, 328))) {
  $scale = $pair[0]; $width = [int](164 * $scale); $height = [int](314 * $scale)
  $bitmap, $g = New-Canvas $width $height
  $base = [Drawing.Drawing2D.LinearGradientBrush]::new([Drawing.Point]::new(0, 0), [Drawing.Point]::new(0, $height), [Drawing.Color]::White, [Drawing.Color]::FromArgb(233, 237, 244))
  $g.FillRectangle($base, 0, 0, $width, $height); $base.Dispose()
  $ring = 72 * $scale; $top = $height * 0.26
  Draw-Ring $g (($width - $ring) / 2) $top $ring
  $center = [Drawing.StringFormat]::new(); $center.Alignment = 'Center'
  $title = [Drawing.Font]::new('Microsoft YaHei UI', [single](16 * $scale), [Drawing.FontStyle]::Bold, [Drawing.GraphicsUnit]::Pixel)
  $sub = [Drawing.Font]::new('Microsoft YaHei UI', [single](11 * $scale), [Drawing.FontStyle]::Regular, [Drawing.GraphicsUnit]::Pixel)
  $textTop = $top + $ring + 18 * $scale
  $brush = [Drawing.SolidBrush]::new($ink)
  $g.DrawString('Codex 用量监视器', $title, $brush, [Drawing.RectangleF]::new(0, $textTop, $width, 26 * $scale), $center); $brush.Dispose()
  $brush = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(134, 140, 150))
  $g.DrawString('上下文与 Token 用量', $sub, $brush, [Drawing.RectangleF]::new(0, $textTop + 28 * $scale, $width, 20 * $scale), $center); $brush.Dispose()
  $title.Dispose(); $sub.Dispose(); $g.Dispose()
  Save-Bmp $bitmap "wizard-$($pair[1]).bmp"
}

foreach ($size in 55, 83, 110) {
  $bitmap, $g = New-Canvas $size $size
  $g.Clear([Drawing.Color]::White)
  $inner = $size * 0.8
  Draw-Ring $g (($size - $inner) / 2) (($size - $inner) / 2) $inner
  $g.Dispose()
  Save-Bmp $bitmap "wizard-small-$size.bmp"
}
Write-Host "art -> $OutDir"
