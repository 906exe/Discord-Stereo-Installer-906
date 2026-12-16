# Stereo Installer 906 - Rust Edition - one-line bootstrap.
# Downloads the latest release binary and launches it with any arguments passed through.
$ErrorActionPreference = 'Stop'
$repo = '906exe/Discord-Stereo-Installer-906'
$asset = 'stereo-installer-906.exe'
$dir = Join-Path $env:LOCALAPPDATA 'StereoInstaller906'
$exe = Join-Path $dir $asset
$url = "https://raw.githubusercontent.com/906exe/Discord-Stereo-Installer-906/main/README.md"

Write-Host 'Stereo Installer 906 - Rust Edition' -ForegroundColor Green
Write-Host "Downloading $asset ..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path $dir | Out-Null

try {
    $tmp = "$exe.download"
    Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing
    if ((Get-Item $tmp).Length -lt 1MB) { throw 'Downloaded file is too small' }
    Move-Item -Force $tmp $exe
} catch {
    Write-Host "Download failed: $($_.Exception.Message)" -ForegroundColor Red
    Write-Host "No release published yet or no network. Build from source with: cargo build --release" -ForegroundColor Yellow
    exit 1
}

Write-Host 'Launching Stereo Installer 906...' -ForegroundColor Cyan
& $exe @args
