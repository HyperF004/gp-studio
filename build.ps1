param(
  [switch]$NoZip,
  [string]$Configuration = "release"
)
$ErrorActionPreference = "Stop"
$Root = $PSScriptRoot
Set-Location $Root

if ($Configuration -eq "release") {
  cargo build --release
} else {
  cargo build
}

$exe = Join-Path $Root "target\$Configuration\gp-studio.exe"
if (-not (Test-Path $exe)) { throw "build output not found: $exe" }

$dist = Join-Path $Root "dist\GPStudio"
New-Item -ItemType Directory -Path $dist -Force | Out-Null
Copy-Item $exe (Join-Path $dist "GPStudio.exe") -Force
Copy-Item (Join-Path $Root "README.md") $dist -Force
Copy-Item (Join-Path $Root "LICENSE") $dist -Force
$assets = Join-Path $dist "assets"
New-Item -ItemType Directory -Path $assets -Force | Out-Null
Copy-Item (Join-Path $Root "assets\GeneralUser-GS-LICENSE.txt") $assets -Force

if (-not $NoZip) {
  $zip = Join-Path $Root "dist\GPStudio-win64.zip"
  if (Test-Path $zip) { Remove-Item $zip -Force }
  Compress-Archive -Path (Join-Path $dist "*") -DestinationPath $zip
  Write-Host "zip: $zip"
}
Write-Host "exe: $(Join-Path $dist "GPStudio.exe")"