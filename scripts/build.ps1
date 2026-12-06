<#
.SYNOPSIS
Configures and builds wvt on Windows (docs/design/windows-port-plan.md, Phase 3).

.DESCRIPTION
This script is the Windows version of scripts/build.sh. It uses CMake with
Visual Studio 2022 (MSVC, 64-bit). The build folder is build.windows at the
top of the source tree.

The script uses vcpkg when it finds it: first -Vcpkg, then $env:VCPKG_ROOT,
then the vcpkg of Visual Studio. vcpkg then installs the libraries in
vcpkg.json (protobuf, librtlsdr, libzmq with the draft API) in the build
folder. Without vcpkg, each optional library is used if CMake finds it.

UHD and the Signal Hound SDK are not in vcpkg. Install UHD with the installer
from Ettus Research and give -UhdDir. Give the Signal Hound SDK with
-SignalHoundSdk.

.EXAMPLE
scripts\build.ps1
Builds wvt in build.windows with all the features that it finds.

.EXAMPLE
scripts\build.ps1 -Test -Package
Builds, runs the self-checks, and makes the ZIP package.

.EXAMPLE
scripts\build.ps1 -NoVcpkg -NoZmq -NoProtobuf
Builds the file viewer without vcpkg and without network access.

.EXAMPLE
scripts\build.ps1 -DryRun -- -DCMAKE_CUDA_ARCHITECTURES=89
Shows the commands with one more CMake argument, and does not run them.
#>
[CmdletBinding()]
param(
    # Release (default), Debug, RelWithDebInfo or MinSizeRel.
    [ValidateSet('Release', 'Debug', 'RelWithDebInfo', 'MinSizeRel')]
    [string]$Type = 'Release',
    # The build folder (default: build.windows).
    [string]$BuildDir = '',
    # Parallel compile jobs (default: all CPUs).
    [int]$Jobs = 0,
    # The CMake generator (default: Visual Studio 17 2022).
    [string]$Generator = 'Visual Studio 17 2022',
    # The vcpkg folder (the one with scripts\buildsystems\vcpkg.cmake).
    [string]$Vcpkg = '',
    # Do not use vcpkg.
    [switch]$NoVcpkg,
    # The UHD folder (the one with lib\cmake\uhd), for the USRP backend.
    [string]$UhdDir = '',
    # A librtlsdr build without vcpkg (include\, lib\, bin\).
    [string]$RtlsdrDir = '',
    # The Signal Hound SDK folder, for the BB60 backend.
    [string]$SignalHoundSdk = '',
    # Delete the build folder first.
    [switch]$Clean,
    # Run the self-checks (ctest) after the build.
    [switch]$Test,
    # Make the ZIP package (cpack) after the build.
    [switch]$Package,
    # Show the commands, do not run them.
    [switch]$DryRun,
    # Compiler warnings are errors.
    [switch]$Werror,
    # The BB60 backend with the simulated device (no SDK).
    [switch]$BbSim,
    [switch]$NoRtlsdr, [switch]$WithRtlsdr,
    [switch]$NoUhd, [switch]$WithUhd,
    [switch]$NoBb, [switch]$WithBb,
    [switch]$NoAudio,
    [switch]$NoCuda, [switch]$WithCuda,
    # No .proto field names for the ZMQ Protobuf formats.
    [switch]$NoProtobuf,
    # Use libprotobuf only if CMake finds it (the default without vcpkg).
    [switch]$AutoProtobuf,
    [switch]$NoZmq,
    # No native file dialogs.
    [switch]$NoDialogs,
    # All the optional features off: file viewer, simulator and generator only.
    [switch]$Minimal,
    # More CMake arguments (after --).
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$CMakeArgs = @()
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $BuildDir) { $BuildDir = Join-Path $root 'build.windows' }
if ($Jobs -le 0) { $Jobs = [Environment]::ProcessorCount }

function Fail([string]$msg) {
    Write-Error "build.ps1: $msg" -ErrorAction Continue
    exit 1
}

# Shows a command, and runs it if -DryRun is not given. Stops on an error.
function Run([string]$exe, [string[]]$argv) {
    $shown = ($argv | ForEach-Object { if ($_ -match '\s') { "`"$_`"" } else { $_ } }) -join ' '
    Write-Host "+ $exe $shown"
    if ($DryRun) { return }
    & $exe @argv
    if ($LASTEXITCODE -ne 0) { Fail "$exe stopped with exit code $LASTEXITCODE" }
}

# CMake: on PATH, or the copy in Visual Studio.
function Find-Tool([string]$name) {
    $c = Get-Command $name -ErrorAction SilentlyContinue
    if ($c) { return $c.Source }
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path $vswhere) {
        $vs = & $vswhere -latest -products * -property installationPath
        if ($vs) {
            $p = Join-Path $vs "Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\$name.exe"
            if (Test-Path $p) { return $p }
        }
    }
    return $null
}

$cmake = Find-Tool 'cmake'
if (-not $cmake) { Fail 'CMake not found. Install CMake 3.21 or later, or Visual Studio 2022 with "C++ CMake tools".' }
$ctest = Join-Path (Split-Path $cmake) 'ctest.exe'
$cpack = Join-Path (Split-Path $cmake) 'cpack.exe'

# vcpkg: -Vcpkg, then VCPKG_ROOT, then the vcpkg of Visual Studio 2022.
$vcpkgRoot = ''
if (-not $NoVcpkg) {
    foreach ($d in @($Vcpkg, $env:VCPKG_ROOT, $env:VCPKG_INSTALLATION_ROOT)) {
        if ($d -and (Test-Path (Join-Path $d 'scripts\buildsystems\vcpkg.cmake'))) { $vcpkgRoot = $d; break }
    }
    if ($Vcpkg -and -not $vcpkgRoot) { Fail "no vcpkg in $Vcpkg (scripts\buildsystems\vcpkg.cmake is missing)" }
    if (-not $vcpkgRoot) {
        Write-Host 'build.ps1: vcpkg not found. Optional libraries are used only if CMake finds them.'
        Write-Host '           Set VCPKG_ROOT or give -Vcpkg to get protobuf, librtlsdr and libzmq from vcpkg.'
    }
}

$cfg = @('-S', $root, '-B', $BuildDir, '-G', $Generator)
if ($Generator -like 'Visual Studio*') { $cfg += @('-A', 'x64') }
else { $cfg += "-DCMAKE_BUILD_TYPE=$Type" }
if ($vcpkgRoot) {
    $cfg += "-DCMAKE_TOOLCHAIN_FILE=$(Join-Path $vcpkgRoot 'scripts\buildsystems\vcpkg.cmake')"
    $cfg += '-DVCPKG_TARGET_TRIPLET=x64-windows'
}

function Feature([string]$name, [string]$value) { $script:cfg += "-DWVT_WITH_$name=$value" }
if ($Minimal) {
    $NoRtlsdr = $NoUhd = $NoBb = $NoAudio = $NoCuda = $NoProtobuf = $NoZmq = $NoDialogs = $true
}
if ($NoRtlsdr) { Feature RTLSDR OFF } elseif ($WithRtlsdr) { Feature RTLSDR ON }
if ($NoUhd) { Feature UHD OFF } elseif ($WithUhd) { Feature UHD ON }
if ($NoBb) { Feature BB OFF } elseif ($WithBb) { Feature BB ON }
if ($NoAudio) { Feature AUDIO OFF }
if ($NoCuda) { Feature CUDA OFF } elseif ($WithCuda) { Feature CUDA ON }
if ($NoZmq) { Feature ZMQ OFF }
if ($NoDialogs) { $cfg += '-DWVT_WITH_NFD=OFF' }
# WVT_WITH_PROTOBUF is ON by default: CMake stops if libprotobuf is missing.
# vcpkg supplies it; without vcpkg, AUTO.
if ($NoProtobuf) { Feature PROTOBUF OFF }
elseif ($AutoProtobuf -or -not $vcpkgRoot) { Feature PROTOBUF AUTO }
if ($Werror) { $cfg += '-DWVT_WERROR=ON' }
if ($BbSim) { $cfg += '-DWVT_BB_SIM=ON' }
if ($UhdDir) { $cfg += "-DUHD_DIR=$(Join-Path $UhdDir 'lib\cmake\uhd')" }
if ($RtlsdrDir) { $cfg += "-DRTLSDR_DIR=$RtlsdrDir" }
if ($SignalHoundSdk) { $cfg += "-DSIGNALHOUND_SDK_DIR=$SignalHoundSdk" }
foreach ($a in $CMakeArgs) { if ($a -ne '--') { $cfg += $a } }

if ($Clean -and (Test-Path $BuildDir)) {
    Write-Host "+ Remove-Item -Recurse $BuildDir"
    if (-not $DryRun) { Remove-Item -Recurse -Force $BuildDir }
}

Run $cmake $cfg
Run $cmake @('--build', $BuildDir, '--config', $Type, '--parallel', "$Jobs")
if ($Test) {
    Run $ctest @('--test-dir', $BuildDir, '-C', $Type, '--output-on-failure', '-j', "$Jobs")
}
if ($Package) {
    Push-Location $BuildDir
    try { Run $cpack @('-C', $Type, '--config', 'CPackConfig.cmake') }
    finally { Pop-Location }
}

$exe = if ($Generator -like 'Visual Studio*') { Join-Path $BuildDir "$Type\wvt.exe" } else { Join-Path $BuildDir 'wvt.exe' }
if (-not $DryRun) { Write-Host "build.ps1: done. Start wvt with: $exe" }
