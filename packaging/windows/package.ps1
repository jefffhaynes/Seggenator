# Packages a Windows build of dseg as a .zip archive and an .msi installer.
#
#   packaging\windows\package.ps1 -Version 0.1.0 -Target x86_64-pc-windows-msvc -OutDir dist
#
# The binaries come from target\<Target>\release, and the third-party notices from
# target\notices\THIRD-PARTY-NOTICES.txt, written by packaging/notices/generate.sh. Run it
# from the repository root, with WiX Toolset v5 installed as a .NET tool along with its UI
# extension:
#   dotnet tool install --global wix --version 5.0.2
#   wix extension add --global WixToolset.UI.wixext/5.0.2

param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Target,
    [Parameter(Mandatory)] [string] $OutDir
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$arch = switch -Wildcard ($Target) {
    'x86_64-*' { @{ Name = 'x86_64'; Msi = 'x64' } }
    'aarch64-*' { @{ Name = 'aarch64'; Msi = 'arm64' } }
    default { throw "package.ps1: no package architecture for $Target" }
}

$repo = (Get-Location).Path
$binDir = Join-Path $repo "target\$Target\release"
foreach ($exe in 'dseg.exe', 'dseg-app.exe') {
    if (-not (Test-Path (Join-Path $binDir $exe))) { throw "package.ps1: $binDir\$exe is not built" }
}
$notices = Join-Path $repo 'target\notices\THIRD-PARTY-NOTICES.txt'
if (-not (Test-Path $notices)) {
    throw "package.ps1: $notices is missing; run packaging/notices/generate.sh on Linux or macOS, or take it from a release run"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$out = (Resolve-Path $OutDir).Path

# The archive: the two programs, to put on the PATH by hand.
$name = "dseg-$Version-$($arch.Name)-windows"
$stage = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
$dir = Join-Path $stage $name
New-Item -ItemType Directory -Force -Path $dir | Out-Null
Copy-Item (Join-Path $binDir 'dseg.exe'), (Join-Path $binDir 'dseg-app.exe') $dir
Copy-Item packaging\archive-README.md (Join-Path $dir 'README.md')
Copy-Item LICENSE-MIT (Join-Path $dir 'LICENSE-MIT.txt')
Copy-Item LICENSE-APACHE (Join-Path $dir 'LICENSE-APACHE.txt')
Copy-Item $notices $dir
$zip = Join-Path $out "$name.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path $dir -DestinationPath $zip
Remove-Item -Recurse -Force $stage
Write-Host "Wrote $zip"

# The installer. Windows Installer versions are numbers only, so a pre-release such as
# 0.2.0-rc.1 installs as 0.2.0.
$msiVersion = ($Version -split '[-+]')[0]
$msi = Join-Path $out "$name.msi"
wix build packaging\windows\dseg.wxs `
    -arch $arch.Msi `
    -ext WixToolset.UI.wixext `
    -d "Version=$msiVersion" `
    -d "BinDir=$binDir" `
    -d "RepoDir=$repo" `
    -o $msi
if ($LASTEXITCODE -ne 0) { throw "wix build failed with exit code $LASTEXITCODE" }
Remove-Item -ErrorAction SilentlyContinue ([IO.Path]::ChangeExtension($msi, '.wixpdb'))
Write-Host "Wrote $msi"
