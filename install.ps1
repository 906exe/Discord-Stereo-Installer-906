# Stereo Installer 906 - Rust Edition - one-line bootstrap.
# First run downloads the latest release binary; later runs launch the cached copy directly.
# Usage: irm https://raw.githubusercontent.com/906exe/Discord-Stereo-Installer-906/main/install.ps1 | iex
# Args:  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/906exe/Discord-Stereo-Installer-906/main/install.ps1))) -CheckOnly
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$ProgressPreference = 'SilentlyContinue'

$repo  = '906exe/Discord-Stereo-Installer-906'
$asset = 'stereo-installer-906.exe'
$dir   = Join-Path $env:LOCALAPPDATA 'StereoInstaller906'
$exe   = Join-Path $dir $asset
$meta  = "$exe.meta"
$url   = "https://github.com/$repo/releases/latest/download/$asset"

function Get-RemoteInfo {
    try {
        $r = Invoke-WebRequest -Uri $url -Method Head -UseBasicParsing -TimeoutSec 8
        return [PSCustomObject]@{
            Length       = [int64]$r.Headers['Content-Length']
            ETag         = [string]$r.Headers['ETag']
            LastModified = [string]$r.Headers['Last-Modified']
        }
    } catch { return $null }
}

function Test-Cache {
    param($Remote)
    if (-not (Test-Path $exe)) { return $false }
    $fi = Get-Item $exe
    if ($fi.Length -lt 1MB) { return $false }
    if (-not $Remote) { return $true }   # offline: keep the working copy
    if ($Remote.Length -gt 0 -and $fi.Length -ne $Remote.Length) { return $false }
    if (Test-Path $meta) {
        try {
            $m = Get-Content $meta -Raw | ConvertFrom-Json
            if ($Remote.ETag -and $m.ETag -and $m.ETag -ne $Remote.ETag) { return $false }
            if ($Remote.LastModified -and $m.LastModified -and $m.LastModified -ne $Remote.LastModified) { return $false }
        } catch { }
    }
    return $true
}

function Save-Meta {
    param($Remote)
    if (-not $Remote) { return }
    try {
        [PSCustomObject]@{
            ETag         = $Remote.ETag
            LastModified = $Remote.LastModified
            Length       = $Remote.Length
            SavedAt      = (Get-Date).ToString('o')
        } | ConvertTo-Json | Set-Content -Path $meta -Encoding UTF8 -Force
    } catch { }
}

function Install-Cached {
    param($Remote)
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $tmp = "$exe.download"
    Remove-Item $tmp -Force -ErrorAction SilentlyContinue
    Write-Host 'Stereo Installer 906 - installation...' -ForegroundColor Green
    Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing -TimeoutSec 300
    $len = (Get-Item $tmp).Length
    if ($len -lt 1MB) { throw 'Downloaded file is too small' }
    if ($Remote -and $Remote.Length -gt 0 -and $len -ne $Remote.Length) { throw "Size mismatch ($len != $($Remote.Length))" }
    Move-Item -Force $tmp $exe
    Save-Meta $Remote
}

$remote = Get-RemoteInfo
if (-not (Test-Cache $remote)) {
    try { Install-Cached $remote }
    catch {
        Remove-Item "$exe.download" -Force -ErrorAction SilentlyContinue
        if (Test-Path $exe) {
            Write-Host 'Update failed - launching the installed version.' -ForegroundColor Yellow
        } else {
            Write-Host "Download failed: $($_.Exception.Message)" -ForegroundColor Red
            Write-Host 'No release published yet or no network. Build from source with: cargo build --release' -ForegroundColor Yellow
            exit 1
        }
    }
}
& $exe @args
