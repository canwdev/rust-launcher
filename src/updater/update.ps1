# Runs outside the application so Windows can replace the running exe.
# Parameters come from RUST_LAUNCHER_UPDATE_* environment variables.
$ErrorActionPreference = 'Stop'
$ParentId = [int]$env:RUST_LAUNCHER_UPDATE_PARENT
$Source = $env:RUST_LAUNCHER_UPDATE_SOURCE
$Target = $env:RUST_LAUNCHER_UPDATE_TARGET
$Expected = $env:RUST_LAUNCHER_UPDATE_SHA256
$Relaunch = $env:RUST_LAUNCHER_UPDATE_RELAUNCH
try {
    Remove-Item -Path Env:RUST_LAUNCHER_UPDATE_*
    $parent = Get-Process -Id $ParentId -ErrorAction SilentlyContinue
    if ($parent) { $parent.WaitForExit() }
    $actual = (Get-FileHash -LiteralPath $Source -Algorithm SHA256).Hash.ToLower()
    if (-not $Expected -or $actual -ne $Expected.ToLower()) {
        throw 'the update package changed after it was verified'
    }
    $copied = $false
    for ($i = 0; $i -lt 50; $i++) {
        try {
            Copy-Item -LiteralPath $Source -Destination $Target -Force -ErrorAction Stop
            $copied = $true
            break
        } catch {
            Start-Sleep -Milliseconds 200
        }
    }
    if (-not $copied) { throw 'could not replace the application' }
    Remove-Item -LiteralPath $Source -Force -ErrorAction SilentlyContinue
    if ($Relaunch -eq '1') {
        Start-Process -FilePath $Target -WorkingDirectory (Split-Path -Parent $Target)
    }
    exit 0
} catch {
    if ($Relaunch -eq '1' -and $Target -and (Test-Path -LiteralPath $Target)) {
        try { Start-Process -FilePath $Target -WorkingDirectory (Split-Path -Parent $Target) }
        catch { Write-Error 'could not restart the application' -ErrorAction Continue }
    }
    exit 1
}
