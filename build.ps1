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

# Plugins: optional example plugins installed by scripts/build_plugins.ps1.
# The whole plugins/ tree is copied as-is so plugin.json and the DLLs stay
# next to each other; the developer guide ships beside the executable.
$plugins = Join-Path $Root "plugins"
if (Test-Path $plugins) {
  $distPlugins = Join-Path $dist "plugins"
  if (Test-Path $distPlugins) { Remove-Item $distPlugins -Recurse -Force }
  Copy-Item $plugins $distPlugins -Recurse -Force
}
$pluginDocs = Join-Path $Root "docs\plugins.md"
if (Test-Path $pluginDocs) { Copy-Item $pluginDocs (Join-Path $dist "plugins.md") -Force }
$rseDocs = Join-Path $Root "docs\rse-linein.md"
if (Test-Path $rseDocs) { Copy-Item $rseDocs (Join-Path $dist "rse-linein.md") -Force }
$rseFxDocs = Join-Path $Root "docs\rse-effects.md"
if (Test-Path $rseFxDocs) { Copy-Item $rseFxDocs (Join-Path $dist "rse-effects.md") -Force }

if (-not $NoZip) {
  $zip = Join-Path $Root "dist\GPStudio-win64.zip"
  if (Test-Path $zip) { Remove-Item $zip -Force }
  Compress-Archive -Path (Join-Path $dist "*") -DestinationPath $zip
  Write-Host "zip: $zip"
}
Write-Host "exe: $(Join-Path $dist "GPStudio.exe")"