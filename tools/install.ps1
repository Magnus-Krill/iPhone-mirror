# Install iphone-mirror on Windows: Git, Rust, the C++ build tools, GStreamer, the binary.
# Run from a clone:  powershell -ExecutionPolicy Bypass -File tools\install.ps1
# Or without one:    irm https://raw.githubusercontent.com/Magnus-Krill/iphone-mirror-windows/main/tools/install.ps1 | iex
$ErrorActionPreference = 'Stop'
$repo = 'https://github.com/Magnus-Krill/iphone-mirror-windows.git'

function Install-Tool($id, [string[]]$extra) {
    Write-Host "== $id"
    # Exits non-zero when the package is already installed, so success is checked afterwards.
    winget install -e --id $id --accept-package-agreements --accept-source-agreements @extra
}
function Update-Path {
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' +
        [Environment]::GetEnvironmentVariable('Path', 'User')
}

Install-Tool Git.Git
# Build tools first: without them the Rust installer offers to install all of Visual Studio.
Install-Tool Microsoft.VisualStudio.BuildTools @('--override',
    '--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
Install-Tool Rustlang.Rustup
# /TYPE=devel: runtime plus the headers and pkg-config files the build needs.
Install-Tool gstreamerproject.gstreamer @('--scope', 'machine', '--custom', '/TYPE=devel')
Update-Path

$gst = [Environment]::GetEnvironmentVariable('GSTREAMER_1_0_ROOT_MSVC_X86_64', 'Machine')
if (-not $gst) { $gst = 'C:\Program Files\gstreamer\1.0\msvc_x86_64' }
$pc = Join-Path $gst 'lib\pkgconfig'
if (-not (Test-Path (Join-Path $pc 'gstreamer-1.0.pc'))) {
    throw "GStreamer development files not found in $gst. Reinstall GStreamer with the 'Runtime and development headers' type."
}
[Environment]::SetEnvironmentVariable('PKG_CONFIG_PATH', $pc, 'User')
$bin = Join-Path $gst 'bin'
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (($userPath -split ';') -notcontains $bin) {
    [Environment]::SetEnvironmentVariable('Path', "$userPath;$bin", 'User')
}
$env:PKG_CONFIG_PATH = $pc
Update-Path

foreach ($tool in 'git', 'rustup') {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "$tool is missing; rerun the script." }
}
rustup default stable
if ($LASTEXITCODE) { throw 'rustup failed' }

# Use the clone this script lives in, or make one.
$dir = if ($PSScriptRoot) { Split-Path $PSScriptRoot } else { '' }
if (-not $dir -or -not (Test-Path (Join-Path $dir 'linux\Cargo.toml'))) {
    $dir = Join-Path (Get-Location) 'iphone-mirror-windows'
    if (-not (Test-Path $dir)) {
        git clone $repo $dir
        if ($LASTEXITCODE) { throw 'git clone failed' }
    }
}
cargo install --path (Join-Path $dir 'linux') --locked
if ($LASTEXITCODE) { throw 'build failed' }

$auto = Read-Host 'Start iphone-mirror automatically with Windows? [y/N]'
if ($auto -match '^[yYjJ]') {
    $link = Join-Path ([Environment]::GetFolderPath('Startup')) 'iphone-mirror.lnk'
    $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
    $shortcut.TargetPath = Join-Path $env:USERPROFILE '.cargo\bin\iphone-mirror.exe'
    $shortcut.Save()
}

Write-Host ''
Write-Host 'Done. Open a new PowerShell window, then:'
Write-Host '  1. Run iphone-mirror pair and tap this PC in the device''s Bluetooth settings.'
Write-Host '  2. Follow ''Device setup'' in linux\README.md.'
Write-Host '  3. Run iphone-mirror and start Screen Mirroring on the device.'
