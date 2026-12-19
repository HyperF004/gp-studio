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

if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
$exe = Join-Path $Root "target\$Configuration\gp-studio.exe"
if (-not (Test-Path $exe)) { throw "build output not found: $exe" }

$dist = Join-Path $Root "dist\GPStudio"
New-Item -ItemType Directory -Path $dist -Force | Out-Null
Copy-Item $exe (Join-Path $dist "GPStudio.exe") -Force
# Match the Facet compiler lookup in crates/gp-studio/build.rs.
$cxx = @($env:GP_FACET_CXX, "E:/facet-proto/tools/winlibs/mingw64/bin/g++.exe",
    "C:/Program Files/WinLibs/bin/g++.exe", "g++.exe") |
    Where-Object { $_ } | ForEach-Object {
        Get-Command $_ -CommandType Application -ErrorAction SilentlyContinue
    } | Select-Object -First 1
if ($cxx) {
    foreach ($dll in "libstdc++-6.dll", "libgcc_s_seh-1.dll", "libwinpthread-1.dll") {
        $runtime = Join-Path (Split-Path $cxx.Path) $dll
        Copy-Item -LiteralPath $runtime -Destination (Split-Path $exe) -Force
        Copy-Item -LiteralPath $runtime -Destination $dist -Force
    }
}
Copy-Item (Join-Path $Root "README.md") $dist -Force
Copy-Item (Join-Path $Root "LICENSE") $dist -Force
Copy-Item (Join-Path $Root "NOTICE") $dist -Force
$assets = Join-Path $dist "assets"
New-Item -ItemType Directory -Path $assets -Force | Out-Null
Copy-Item (Join-Path $Root "assets\GeneralUser-GS-LICENSE.txt") $assets -Force
Copy-Item (Join-Path $Root "assets\Bravura-OFL.txt") $assets -Force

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
$soundDocs = Join-Path $Root "docs\sound-source-interface.md"
if (Test-Path $soundDocs) { Copy-Item $soundDocs (Join-Path $dist "sound-source-interface.md") -Force }

if (-not $NoZip) {
  $zip = Join-Path $Root "dist\GPStudio-win64.zip"
  if (Test-Path $zip) { Remove-Item $zip -Force }
  Compress-Archive -Path (Join-Path $dist "*") -DestinationPath $zip
  Write-Host "zip: $zip"
}
Write-Host "exe: $(Join-Path $dist "GPStudio.exe")"
