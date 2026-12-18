# BackMyStack (bms) installer for Windows (prebuilt release binary, no build needed).
# Usage (PowerShell): irm https://raw.githubusercontent.com/BackMyStack/backmystack/main/install.ps1 | iex
param(
    [string]$Version = $env:BMS_VERSION,
    [string]$InstallDir = $(if ($env:BMS_INSTALL_DIR) { $env:BMS_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'BackMyStack\bin' }),
    [string]$Repo = $(if ($env:BMS_REPO) { $env:BMS_REPO } else { 'BackMyStack/backmystack' })
)
$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    Write-Error "Only Windows x64 prebuilt binaries are available; build from source with 'cargo install --path .' on other architectures."
}
if (-not $Version) {
    $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ 'User-Agent' = 'bms-install' }
    if (-not $rel.tag_name) { Write-Error "No published releases found for $Repo." }
    $Version = $rel.tag_name.TrimStart('v')
}
$Version = $Version.TrimStart('v')
$tag = "v$Version"
$asset = "backmystack-$Version-$target.zip"
$base = if ($env:BMS_DOWNLOAD_BASE) { $env:BMS_DOWNLOAD_BASE } else { "https://github.com/$Repo/releases/download" }
$url = "$base/$tag/$asset"
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("bms-install-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    Write-Host "Downloading BackMyStack $Version ($target)..."
    Invoke-WebRequest -Uri $url -OutFile (Join-Path $tmp $asset)
    Invoke-WebRequest -Uri "$url.sha256" -OutFile (Join-Path $tmp "$asset.sha256")
    $expected = ((Get-Content (Join-Path $tmp "$asset.sha256") -Raw).Trim() -split '\s+')[0].ToLower()
    $actual = (Get-FileHash (Join-Path $tmp $asset) -Algorithm SHA256).Hash.ToLower()
    if ($expected -ne $actual) { throw "SHA-256 verification failed for $asset" }
    Expand-Archive -Path (Join-Path $tmp $asset) -DestinationPath $tmp -Force
    $dir = Join-Path $tmp "backmystack-$Version-$target"
    if (-not (Test-Path $dir)) { throw "Unexpected archive layout (missing $dir)" }
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item (Join-Path $dir 'bms.exe') (Join-Path $InstallDir 'bms.exe') -Force
    Copy-Item (Join-Path $dir 'backmystack.exe') (Join-Path $InstallDir 'backmystack.exe') -Force
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($userPath -split ';') -notcontains $InstallDir) {
        $newPath = if ($userPath) { "$userPath;$InstallDir" } else { $InstallDir }
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        Write-Host "Added $InstallDir to your user PATH (open a new terminal to pick it up)."
    }
    Write-Host "Installed $InstallDir\bms.exe ($(& (Join-Path $InstallDir 'bms.exe') --version))"
    Write-Host ""
    Write-Host "Next steps:"
    Write-Host "  bms service install   # run unattended (Task Scheduler); installs restic/rclone if missing"
    Write-Host "  bms serve             # or run the web UI + scheduler in the foreground (http://127.0.0.1:8787)"
    Write-Host "Docs: https://backmystack.github.io/backmystack/"
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
