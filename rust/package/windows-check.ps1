<#
.SYNOPSIS
Starts the programs of the ZIP that windows.ps1 made, from an empty folder.
#>
param([string]$Out = (Join-Path $PSScriptRoot '..\..\build-package'))
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
$zip = Get-ChildItem (Join-Path $Out 'wvt-*-windows-x64.zip') | Select-Object -First 1
if (-not $zip) { throw "no ZIP in $Out" }
$dest = Join-Path ([IO.Path]::GetTempPath()) "wvt-zip-$([guid]::NewGuid())"
Expand-Archive $zip.FullName -DestinationPath $dest
$dir = (Get-ChildItem $dest -Directory | Select-Object -First 1).FullName

# Only the folders of Windows: a DLL that is not in the package makes the start fail.
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
function Run([string]$exe, [string[]]$argv) {
    Write-Host "+ $exe $argv"
    & (Join-Path $dir $exe) @argv | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$exe $argv`: exit code $LASTEXITCODE" }
}
# A program for the debug runtime starts here, with Visual Studio, but not elsewhere.
$debug = 'ucrtbased.dll', 'vcruntime140d.dll', 'vcruntime140_1d.dll', 'msvcp140d.dll'
$bad = Get-ChildItem $dir -Recurse -Include *.dll, *.exe | Where-Object {
    $text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($_.FullName)).ToLowerInvariant()
    $debug | Where-Object { $text.Contains($_) }
}
if ($bad) { throw "these need the debug C runtime: $($bad.Name -join ', ')" }
# The manifest and the version of windows/wvt.rc.
foreach ($exe in 'wvt.exe', 'iqgen.exe') {
    $path = Join-Path $dir $exe
    # The number: .NET leaves out all the texts when there is no FileVersion among them.
    if ((Get-Item $path).VersionInfo.FileMajorPart -lt 1) { throw "$exe has no version information" }
    if (-not [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($path)).Contains('longPathAware')) { throw "$exe has no manifest" }
}
foreach ($file in 'MANUAL.md', 'LICENSE', 'THIRD_PARTY_RUST.md', 'manual\layout.png', 'examples\wvt.conf.example') {
    if (-not (Test-Path (Join-Path $dir $file))) { throw "$file is missing" }
}

$data = Join-Path $dest 'data'
New-Item -ItemType Directory $data | Out-Null
$common = @('--no-log-file', '--no-config')
Run 'wvt.exe' ($common + '--help')
Run 'wvt.exe' ($common + '--list-devices')
Run 'iqgen.exe' @("$data\a.sigmf-data", '--fmt', 'ci16')
Run 'wvt.exe' ($common + @("$data\a.sigmf-meta", '--chan', '300k:150k', '--audio', 'nfm', '--audio-out', "$data\a.wav", '--segment', '0.5:1.5'))
Run 'wvt.exe' ($common + @('--device', 'sim', '-c', '100M', '-r', '1M', '--no-gui', '--record', "$data\rec", '--record-duration', '1'))
# The renderer of Windows in software (WARP) is enough for both pictures.
Run 'wvt.exe' ($common + @("$data\a.sigmf-meta", '--headless', '--screenshot', "$data\a.ppm"))
Run 'wvt.exe' ($common + @("$data\a.sigmf-meta", '--screenshot', "$data\b.ppm"))
# 1 s of audio is 96 kB.
foreach ($file in 'a.wav', 'a.ppm', 'b.ppm') {
    if ((Get-Item (Join-Path $data $file)).Length -lt 90000) { throw "$file is too small" }
}
if ((Get-ChildItem "$data\rec_*.sigmf-data").Length -ne 4000000) { throw 'the recording is not complete' }
if (Get-Process wvt, iqgen -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$dir*" }) { throw 'a program still runs' }
# Windows can hold a program for a moment after its end (the virus scanner).
for ($i = 0; (Test-Path $dest) -and $i -lt 10; $i++) {
    Remove-Item -Recurse -Force $dest -ErrorAction SilentlyContinue
    if (Test-Path $dest) { Start-Sleep 1 }
}
Write-Host 'the package is good'
