# Draws host.ico and client.ico, the .png files for Linux, and the larger ones
# for macOS. Usage: powershell -File assets\make-icons.ps1 [-Preview file.png]
param([string]$Preview)
Add-Type -AssemblyName System.Drawing
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

function Rounded([double]$x, [double]$y, [double]$w, [double]$h, [double]$r) {
    $p = New-Object Drawing.Drawing2D.GraphicsPath; $d = [Math]::Max(0.1, $r * 2)
    $p.AddArc($x, $y, $d, $d, 180, 90); $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90); $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure(); return $p
}
function Brush([string]$c) { New-Object Drawing.SolidBrush ([Drawing.ColorTranslator]::FromHtml($c)) }

# Two overlapping screens; the lit one is the PC this app belongs on.
function Draw([int]$size, [bool]$isHost) {
    $b = New-Object Drawing.Bitmap $size, $size, ([Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [Drawing.Graphics]::FromImage($b); $g.SmoothingMode = 'AntiAlias'; $g.PixelOffsetMode = 'HighQuality'
    $u = $size / 32.0
    # Small sizes drop the plate: at 16 px it would only eat into the drawing.
    if ($size -ge 40) {
        $plate = Rounded (0.5 * $u) (0.5 * $u) (31 * $u) (31 * $u) (7 * $u)
        $grad = New-Object Drawing.Drawing2D.LinearGradientBrush (New-Object Drawing.RectangleF 0, 0, $size, $size), ([Drawing.ColorTranslator]::FromHtml('#2b333d')), ([Drawing.ColorTranslator]::FromHtml('#12161b')), 90
        $g.FillPath($grad, $plate); $k = 0.80; $o = 3.2 * $u
    } else { $k = 1.0; $o = 0 }
    $s = $u * $k
    $back = @(1, 4, 19, 14); $front = @(11, 13, 20, 15)
    $lit = '#4cc2a0'; $dim = '#7d8b9b'
    $cb = $(if ($isHost) { $lit } else { $dim }); $cf = $(if ($isHost) { $dim } else { $lit })
    $r = 2.6 * $s
    $g.FillPath((Brush $cb), (Rounded ($o + $back[0] * $s) ($o + $back[1] * $s) ($back[2] * $s) ($back[3] * $s) $r))
    # Cut a gap around the front screen so the two never blur together.
    $gap = [Math]::Max(1.0, 1.7 * $s)
    $cut = Rounded ($o + $front[0] * $s - $gap) ($o + $front[1] * $s - $gap) ($front[2] * $s + 2 * $gap) ($front[3] * $s + 2 * $gap) ($r + $gap)
    if ($size -ge 40) { $g.FillPath((Brush '#1b2027'), $cut) } else { $g.CompositingMode = 'SourceCopy'; $g.FillPath((Brush 'Transparent'), $cut); $g.CompositingMode = 'SourceOver' }
    $g.FillPath((Brush $cf), (Rounded ($o + $front[0] * $s) ($o + $front[1] * $s) ($front[2] * $s) ($front[3] * $s) $r))
    $g.Dispose(); return $b
}
function Png($b) { $m = New-Object IO.MemoryStream; $b.Save($m, [Drawing.Imaging.ImageFormat]::Png); return , $m.ToArray() }

$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256
foreach ($kind in 'host', 'client') {
    $images = foreach ($s in $sizes) { , (Png (Draw $s ($kind -eq 'host'))) }
    $f = New-Object IO.MemoryStream; $w = New-Object IO.BinaryWriter $f
    $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$sizes.Count)
    $at = 6 + 16 * $sizes.Count
    for ($i = 0; $i -lt $sizes.Count; $i++) {
        $dim8 = [byte]($sizes[$i] % 256)
        $w.Write($dim8); $w.Write($dim8); $w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]32)
        $w.Write([uint32]$images[$i].Length); $w.Write([uint32]$at); $at += $images[$i].Length
    }
    foreach ($im in $images) { $w.Write([byte[]]$im) }
    [IO.File]::WriteAllBytes((Join-Path $here "$kind.ico"), $f.ToArray())
    [IO.File]::WriteAllBytes((Join-Path $here "$kind.png"), $images[-1])
    # macOS wants room around the plate.
    $large = New-Object Drawing.Bitmap 1024, 1024, ([Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [Drawing.Graphics]::FromImage($large); $g.DrawImageUnscaled((Draw 824 ($kind -eq 'host')), 100, 100); $g.Dispose()
    [IO.File]::WriteAllBytes((Join-Path $here "$kind-mac.png"), (Png $large))
}
if ($Preview) {
    $p = New-Object Drawing.Bitmap 760, 420; $g = [Drawing.Graphics]::FromImage($p)
    $row = 0
    foreach ($bg in '#f3f3f3', '#202020') {
        $g.FillRectangle((Brush $bg), 0, $row * 210, 760, 210); $x = 10
        foreach ($h in $true, $false) { foreach ($s in 128, 64, 48, 32, 24, 16) { $g.DrawImageUnscaled((Draw $s $h), $x, $row * 210 + 40); $x += $s + 8 }; $x += 20 }
        $row++
    }
    $p.Save($Preview)
}
