[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$Version = "1.0.0"
)

$ErrorActionPreference = "Stop"

$repoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
Set-Location $repoRoot

if (-not $SkipBuild) {
    Write-Host "[1/6] Building release binary: cargo build --release -p glassdesk-app"
    & cargo build --release -p glassdesk-app
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release -p glassdesk-app failed with exit code $LASTEXITCODE"
    }
} else {
    Write-Host "[1/6] Skipping cargo build (-SkipBuild specified)"
}

$exePath = Join-Path $repoRoot "target\release\glassdesk.exe"
if (-not (Test-Path $exePath)) {
    throw "Release binary not found at $exePath"
}

$exeFile = Get-Item $exePath
$sizeMb = [Math]::Round($exeFile.Length / 1MB, 2)
Write-Host "[2/6] Verifying binary size: $sizeMb MB ($($exeFile.Length) bytes)"
if ($exeFile.Length -gt (15 * 1024 * 1024)) {
    throw "Release binary exceeds 15 MB limit: $sizeMb MB"
}

# Parse PE Optional Header Subsystem (2 = IMAGE_SUBSYSTEM_WINDOWS_GUI)
$fs = [System.IO.File]::OpenRead($exePath)
try {
    $br = New-Object System.IO.BinaryReader($fs)
    $fs.Seek(0x3C, [System.IO.SeekOrigin]::Begin) | Out-Null
    $peOffset = $br.ReadInt32()
    $fs.Seek($peOffset, [System.IO.SeekOrigin]::Begin) | Out-Null
    $peSig = $br.ReadUInt32()
    if ($peSig -ne 0x00004550) {
        throw "Invalid PE signature: 0x$($peSig.ToString('X8'))"
    }
    # COFF Header (20 bytes) + OptionalHeader.Subsystem offset (68 bytes)
    $fs.Seek($peOffset + 4 + 20 + 68, [System.IO.SeekOrigin]::Begin) | Out-Null
    $subsystem = $br.ReadUInt16()
} finally {
    $fs.Dispose()
}

Write-Host "[3/6] Verifying PE Subsystem: $subsystem (expected 2 = WINDOWS_GUI)"
if ($subsystem -ne 2) {
    throw "Expected PE Subsystem 2 (IMAGE_SUBSYSTEM_WINDOWS_GUI), found $subsystem"
}

$verInfo = $exeFile.VersionInfo
Write-Host "[4/6] Verifying VERSIONINFO: ProductName='$($verInfo.ProductName)', FileVersion='$($verInfo.FileVersion)'"
if ($verInfo.ProductName -ne "GlassDesk" -or $verInfo.FileVersion -ne "1.0.0.0") {
    throw "VERSIONINFO mismatch: ProductName='$($verInfo.ProductName)', FileVersion='$($verInfo.FileVersion)'"
}

$distDir = Join-Path $repoRoot "dist"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null

$stageName = "GlassDesk-v$Version-win64-portable"
$stageDir = Join-Path $distDir $stageName
if (Test-Path $stageDir) {
    Remove-Item -Recurse -Force $stageDir
}
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null

Copy-Item $exePath (Join-Path $stageDir "glassdesk.exe")

$restoreCmd = @"
@echo off
"%~dp0glassdesk.exe" --restore-desktop-icons
pause
"@
Set-Content -Path (Join-Path $stageDir "Restore-Desktop-Icons.cmd") -Value $restoreCmd -Encoding Ascii

$readmeTxt = @"
GlassDesk v$Version (Portable Windows 11 x64)
=============================================

Quick Start / Hướng dẫn nhanh:
1. Run glassdesk.exe (or create an empty file named "portable.flag" next to glassdesk.exe
   to keep database, backups, icon cache, and logs inside this folder).
2. Global Hotkey / Phím tắt: Ctrl + Alt + G toggles the Liquid Glass overlay.
3. System Tray / Khay hệ thống: Right-click the tray icon to open Settings, toggle
   autostart, toggle hiding native desktop icons, or exit cleanly.
4. CLI Helpers:
   - glassdesk.exe --export-backup <path.json>
   - glassdesk.exe --import-backup <path.json>
   - glassdesk.exe --restore-desktop-icons   (or run Restore-Desktop-Icons.cmd)

Requirements: Windows 11 24H2 (or Windows 10/11 x64) with DirectX 12 GPU.
"@
Set-Content -Path (Join-Path $stageDir "PORTABLE_README.txt") -Value $readmeTxt -Encoding UTF8

$zipPath = Join-Path $distDir "$stageName.zip"
if (Test-Path $zipPath) {
    Remove-Item -Force $zipPath
}
Write-Host "[5/6] Creating portable archive: $zipPath"
Compress-Archive -Path (Join-Path $stageDir "*") -DestinationPath $zipPath -CompressionLevel Optimal
$zipInfo = Get-Item $zipPath
$zipMb = [Math]::Round($zipInfo.Length / 1MB, 2)
Write-Host "      Portable ZIP size: $zipMb MB ($($zipInfo.Length) bytes)"

$sumsPath = Join-Path $distDir "SHA256SUMS.txt"
$hashLines = @(
    "$((Get-FileHash -Path $exePath -Algorithm SHA256).Hash.ToLowerInvariant())  glassdesk.exe",
    "$((Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant())  $stageName.zip"
)

# Optional Inno Setup 6 compilation if ISCC.exe is installed
$iscc = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1
if (-not $iscc) {
    $candidates = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    )
    $iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}

if ($iscc) {
    Write-Host "[6/6] Compiling Inno Setup installer via $iscc"
    $issPath = Join-Path $repoRoot "packaging\inno\GlassDesk.iss"
    & $iscc $issPath
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }
    $setupExe = Join-Path $distDir "GlassDesk-v$Version-win64-setup.exe"
    if (Test-Path $setupExe) {
        $hashLines += "$((Get-FileHash -Path $setupExe -Algorithm SHA256).Hash.ToLowerInvariant())  GlassDesk-v$Version-win64-setup.exe"
    }
} else {
    Write-Host "[6/6] ISCC.exe (Inno Setup 6) not found locally; skipping .exe installer build (GlassDesk.iss is ready)."
}

Set-Content -Path $sumsPath -Value $hashLines -Encoding Ascii
Write-Host "SHA256SUMS.txt:"
Get-Content $sumsPath | ForEach-Object { Write-Host "  $_" }
