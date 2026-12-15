<#
.SYNOPSIS
    Generates resources/icon.png from resources/icon.svg.
.DESCRIPTION
    Renders the SVG with a local Chrome or Edge on a magenta page, then
    key-keys the magenta background to transparent and writes a 512x512 PNG.
    Modeled after the MyGo Launcher icon generation script.
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
$svg = Join-Path $root 'resources\icon.svg'
$png = Join-Path $root 'resources\icon.png'
if (-not (Test-Path $svg)) { throw "Source SVG not found: $svg" }

function Find-RenderBrowser {
    $candidates = @(
        "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
        "${env:ProgramFiles(x86)}\Google\Chrome\Application\chrome.exe",
        "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe",
        "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
    )
    foreach ($c in $candidates) { if (Test-Path $c) { return $c } }
    throw 'Chrome or Edge is required to render the SVG.'
}

$browser = Find-RenderBrowser
$id = [guid]::NewGuid().ToString('N')
$tmpDir = Join-Path $root 'resources\.render'
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$htmlPath = Join-Path $tmpDir ("render_" + $id + ".html")
$renderTmp = Join-Path $tmpDir ("render_" + $id + ".png")
$keyedTmp = Join-Path $tmpDir ("keyed_" + $id + ".png")
$profile = Join-Path $tmpDir ("profile_" + $id)
$svgText = Get-Content $svg -Raw
$html = "<!DOCTYPE html><html><head><meta charset=`"utf-8`"><style>html,body{margin:0;padding:0;background:#FF00FF;overflow:hidden}</style></head><body style='margin:0;padding:0'>$svgText</body></html>"
[System.IO.File]::WriteAllText($htmlPath, $html, (New-Object System.Text.UTF8Encoding($false)))
& $browser --headless --disable-gpu --user-data-dir="$($profile.Replace('\','/'))" --screenshot="$($renderTmp.Replace('\','/'))" --window-size=512,512 --force-device-scale-factor=1 --virtual-time-budget=3000 "file:///$($htmlPath.Replace('\','/'))" | Out-Null
$seen = $false
for ($i = 0; $i -lt 40; $i++) {
    if (Test-Path $renderTmp) { $seen = $true; break }
    Start-Sleep -Milliseconds 250
}
Remove-Item $htmlPath -Force -ErrorAction SilentlyContinue
Remove-Item $profile -Recurse -Force -ErrorAction SilentlyContinue
if (-not $seen) { throw "SVG render failed: $renderTmp" }

Add-Type -AssemblyName System.Drawing
$srcBmp = [System.Drawing.Bitmap]::FromFile((Resolve-Path $renderTmp))
$bmp = New-Object System.Drawing.Bitmap($srcBmp.Width, $srcBmp.Height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.DrawImage($srcBmp, 0, 0, $srcBmp.Width, $srcBmp.Height)
$g.Dispose(); $srcBmp.Dispose()
$rect = New-Object System.Drawing.Rectangle(0, 0, $bmp.Width, $bmp.Height)
$data = $bmp.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadWrite, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$stride = $data.Stride
$bytes = New-Object byte[] ($stride * $bmp.Height)
[System.Runtime.InteropServices.Marshal]::Copy($data.Scan0, $bytes, 0, $bytes.Length)
for ($y = 0; $y -lt $bmp.Height; $y++) {
    $row = $y * $stride
    for ($x = 0; $x -lt $bmp.Width; $x++) {
        $i = $row + $x * 4
        $B = $bytes[$i]; $G = $bytes[$i + 1]; $R = $bytes[$i + 2]
        if ($R -gt 248 -and $B -gt 248) {
            $a = $G
            $bytes[$i] = 255; $bytes[$i + 1] = 255; $bytes[$i + 2] = 255; $bytes[$i + 3] = $a
        } else {
            $bytes[$i + 3] = 255
        }
    }
}
[System.Runtime.InteropServices.Marshal]::Copy($bytes, 0, $data.Scan0, $bytes.Length)
$bmp.UnlockBits($data)
$bmp.Save($keyedTmp, [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
Copy-Item -Path $keyedTmp -Destination $png -Force
Remove-Item $renderTmp, $keyedTmp -Force -ErrorAction SilentlyContinue
Remove-Item $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
Write-Output "Generated: $png"
