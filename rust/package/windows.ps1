<#
.SYNOPSIS
Makes the Windows package of the Rust wvt: wvt-<version>-windows-x64.zip.

.DESCRIPTION
It needs Visual Studio 2022 or later with "Desktop development with C++", Rust, Python 3, and vcpkg for
librtlsdr. The ZIP has wvt.exe, iqgen.exe, their DLLs, the Microsoft C++ runtime, the documents and
the examples, like that of scripts\build.ps1 -Package.
#>
[CmdletBinding()]
param(
    # The folder for the ZIP.
    [string]$Out = '',
    # The version (default: the last git tag).
    [string]$Version = '',
    # The vcpkg folder (default: VCPKG_ROOT, VCPKG_INSTALLATION_ROOT).
    [string]$Vcpkg = '',
    [switch]$NoRtlsdr,
    # The UHD folder (lib\uhd.lib, bin\uhd.dll), for USRPs.
    [string]$UhdDir = '',
    # The folder with bb_api.lib and bb_api.dll, for the BB60.
    [string]$BbApiDir = '',
    # The GPU, with the CUDA toolkit.
    [switch]$Cuda
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Out) { $Out = Join-Path $root 'build-package' }
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path

function Run([string]$exe, [string[]]$argv) {
    Write-Host "+ $exe $argv"
    & $exe @argv
    if ($LASTEXITCODE -ne 0) { throw "$exe stopped with exit code $LASTEXITCODE" }
}

if (-not $Version) {
    $tag = git -C $root describe --tags --abbrev=0
    $Version = if ($LASTEXITCODE -eq 0) { $tag -replace '^v', '' } else { '' }
}
if ($Version -notmatch '^\d+(\.\d+)*$') { $Version = '1.0.0' }

$features = @('window')
$dlls = @()
if (-not $NoRtlsdr) {
    $dir = @($Vcpkg, $env:VCPKG_ROOT, $env:VCPKG_INSTALLATION_ROOT) |
        Where-Object { $_ -and (Test-Path (Join-Path $_ 'vcpkg.exe')) } | Select-Object -First 1
    if (-not $dir) { throw 'vcpkg not found: set VCPKG_ROOT, give -Vcpkg, or give -NoRtlsdr' }
    $installed = Join-Path $Out 'vcpkg_installed'
    Run (Join-Path $dir 'vcpkg.exe') @('install', '--triplet', 'x64-windows',
        "--x-manifest-root=$(Join-Path $PSScriptRoot 'vcpkg')", "--x-install-root=$installed")
    $env:RTLSDR_DIR = Join-Path $installed 'x64-windows'
    $features += 'rtlsdr'
    # rtlsdr.dll, and those that it needs (libusb, pthreads).
    $dlls += Get-ChildItem (Join-Path $env:RTLSDR_DIR 'bin') -Filter *.dll
}
if ($UhdDir) {
    $env:UHD_DIR = $UhdDir
    $features += 'uhd'
    $have = @($dlls | ForEach-Object { $_.Name })
    $dlls += Get-ChildItem (Join-Path $UhdDir 'bin') -Filter *.dll | Where-Object { $_.Name -notin $have }
}
if ($BbApiDir) {
    $env:BB_API_DIR = $BbApiDir
    $features += 'bb60'
    $dlls += Get-ChildItem $BbApiDir -Filter *.dll
}
if ($Cuda) { $features += 'gpu' }

if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $Out 'target' }
$list = $features -join ','
# Named, so that Windows on ARM makes the same package.
$target = 'x86_64-pc-windows-msvc'
Push-Location (Join-Path $root 'rust')
try {
    Run 'rustup' @('target', 'add', $target)
    Run 'cargo' @('build', '--release', '--locked', '-p', 'wvt-cli', '--target', $target, '--features', $list)
}
finally { Pop-Location }

# A folder in the ZIP, so that it does not spill its files.
$name = "wvt-$Version-windows-x64"
$folder = Join-Path $Out $name
if (Test-Path $folder) { Remove-Item -Recurse -Force $folder }
New-Item -ItemType Directory $folder | Out-Null
$release = Join-Path $env:CARGO_TARGET_DIR "$target\release"
Copy-Item (Join-Path $release 'wvt-rs.exe') (Join-Path $folder 'wvt.exe')
Copy-Item (Join-Path $release 'iqgen.exe') $folder
$dlls | ForEach-Object { Copy-Item $_.FullName $folder }

# The C++ runtime (not the Universal C runtime, which Windows 10 has).
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $vswhere -latest -products * -property installationPath
$crt = Get-ChildItem (Join-Path $vs 'VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT') -Directory |
    Sort-Object { [version]$_.Parent.Parent.Name } | Select-Object -Last 1
if (-not $crt) { throw "no C++ runtime in $vs\VC\Redist" }
Copy-Item (Join-Path $crt.FullName '*.dll') $folder

# Not config\: wvt would take that folder next to the program for its configuration.
Run 'python' @((Join-Path $PSScriptRoot 'documents.py'), $folder, (Join-Path $folder 'examples'),
    $target, $list)

$zip = Join-Path $Out "$name.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive $folder $zip
Get-ChildItem $folder | Format-Table Name, Length | Out-String | Write-Host
Write-Host "$zip ($([math]::Round((Get-Item $zip).Length / 1MB, 1)) MB)"
