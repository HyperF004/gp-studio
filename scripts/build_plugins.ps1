#Requires -Version 7.0
<#
.SYNOPSIS
  构建 GP Studio 示例插件并安装到 plugins/ 目录。
.DESCRIPTION
  构建 gp-plugin-note-counter 与 gp-plugin-practice-plan（cargo build --release --offline），
  然后把 DLL 与 plugin.json 写入 Dest 下的 note-counter/ 和 practice-plan/。
  可重复执行：每次覆盖 DLL、重写 plugin.json。
.PARAMETER Dest
  安装目录，默认是仓库根目录下的 plugins。
.PARAMETER NoBuild
  跳过 cargo build，直接用 target\release 中已有的 DLL 安装。
#>
[CmdletBinding()]
param(
  [string]$Dest = (Join-Path (Split-Path -Parent $PSScriptRoot) 'plugins'),
  [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

# ---- Rust 环境：优先当前 CARGO_HOME，缺失时回退到本机工具链 ---------------
$FallbackCargoHome  = 'E:\re-guitarpro\tools\rust\cargo'
$FallbackRustupHome = 'E:\re-guitarpro\tools\rust\rustup'
$FallbackToolBin    = 'E:\tools\w64devkit\w64devkit\bin'   # GNU target 需要的 as/dlltool

function Add-PathFront([string]$Dir) {
  if (-not $Dir -or -not (Test-Path -LiteralPath $Dir)) { return }
  $parts = $env:PATH.Split([IO.Path]::PathSeparator, [StringSplitOptions]::RemoveEmptyEntries)
  if ($parts -notcontains $Dir) { $env:PATH = $Dir + [IO.Path]::PathSeparator + $env:PATH }
}

$cargoHomeLooksValid = $env:CARGO_HOME -and (Test-Path -LiteralPath (Join-Path $env:CARGO_HOME 'bin'))
if (-not $cargoHomeLooksValid -and (Test-Path -LiteralPath (Join-Path $FallbackCargoHome 'bin'))) {
  $env:CARGO_HOME = $FallbackCargoHome
  Write-Host "CARGO_HOME 未设置或无效，回退到 $FallbackCargoHome"
}
if ($env:CARGO_HOME) { Add-PathFront (Join-Path $env:CARGO_HOME 'bin') }
if (-not $env:RUSTUP_HOME -and (Test-Path -LiteralPath $FallbackRustupHome)) {
  $env:RUSTUP_HOME = $FallbackRustupHome
}
Add-PathFront $FallbackToolBin   # 已在 PATH 中则不动

$Plugins = @(
  [ordered]@{
    Dir         = 'note-counter'
    Package     = 'gp-plugin-note-counter'
    Dll         = 'gp_note_counter.dll'
    Id          = 'studio.gp.note-counter'
    Name        = '音符统计'
    Description = '统计每条音轨的音符、音域与技巧数量'
  },
  [ordered]@{
    Dir         = 'practice-plan'
    Package     = 'gp-plugin-practice-plan'
    Dll         = 'gp_practice_plan.dll'
    Id          = 'studio.gp.practice-plan'
    Name        = '练习建议'
    Description = '根据音域与技巧分布生成分段练习计划'
  }
)

$TargetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
$ReleaseDir = Join-Path $TargetRoot 'release'

# ---- 1. 构建 -------------------------------------------------------------
if (-not $NoBuild) {
  if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "找不到 cargo：请设置 CARGO_HOME，或把 Rust 工具链的 bin 目录加入 PATH"
  }
  Write-Host '==> cargo build --release --offline -p gp-plugin-note-counter -p gp-plugin-practice-plan'
  & cargo build --release --offline -p gp-plugin-note-counter -p gp-plugin-practice-plan
  if ($LASTEXITCODE -ne 0) { throw "cargo build 失败，退出码 $LASTEXITCODE" }
} else {
  Write-Host "==> -NoBuild：跳过 cargo build，使用 $ReleaseDir 中已有的 DLL"
}

# ---- 2. 安装：复制 DLL + 写 plugin.json（每次覆盖） ------------------------
New-Item -ItemType Directory -Path $Dest -Force | Out-Null
$Dest = (Resolve-Path -LiteralPath $Dest).Path
$Installed = @()
# 被运行中宿主加载的旧 DLL 只能改名、不能删除；统一挪到临时目录，避免污染 plugins/。
$ParkDir = Join-Path ([IO.Path]::GetTempPath()) 'gp-plugin-parked'
New-Item -ItemType Directory -Path $ParkDir -Force | Out-Null
Get-ChildItem -LiteralPath $ParkDir -File -ErrorAction SilentlyContinue |
  Remove-Item -Force -ErrorAction SilentlyContinue

foreach ($p in $Plugins) {
  $src = Join-Path $ReleaseDir $p.Dll
  if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
    throw "找不到构建产物 $src；去掉 -NoBuild 重新构建，或先运行 cargo build --release --offline -p $($p.Package)"
  }

  $dir = Join-Path $Dest $p.Dir
  New-Item -ItemType Directory -Path $dir -Force | Out-Null
  # 清掉上次被运行中宿主占住而来不及删除的旧映像
  Get-ChildItem -LiteralPath $dir -Filter '*.old-*' -File -ErrorAction SilentlyContinue |
    Remove-Item -Force -ErrorAction SilentlyContinue

  $dllDst = Join-Path $dir $p.Dll
  $staging = "$dllDst.new"
  Copy-Item -LiteralPath $src -Destination $staging -Force
  # 目标 DLL 可能正被运行中的 GP Studio 加载（Windows 会拒绝覆盖）：
  # 先把暂存文件放上位；若目标被占用，就把旧文件改名让位，再放新文件。
  $placed = $false
  for ($attempt = 1; $attempt -le 4 -and -not $placed; $attempt++) {
    try {
      Move-Item -LiteralPath $staging -Destination $dllDst -Force -ErrorAction Stop
      $placed = $true
    } catch {
      if (Test-Path -LiteralPath $dllDst) {
        $parked = Join-Path $ParkDir ($p.Dll + '.' + [DateTime]::Now.ToString('yyyyMMddHHmmssfff'))
        try { Move-Item -LiteralPath $dllDst -Destination $parked -ErrorAction Stop } catch { }
      }
      Start-Sleep -Milliseconds 300
    }
  }
  if (-not $placed) {
    Remove-Item -LiteralPath $staging -Force -ErrorAction SilentlyContinue
    throw "无法写入 $dllDst：目标被占用且无法替换。请退出正在运行的 GP Studio 或其它加载该 DLL 的程序后重试。"
  }

  $manifest = [ordered]@{
    id          = $p.Id
    name        = $p.Name
    version     = '0.1.0'
    api         = 1
    library     = $p.Dll
    description = $p.Description
    author      = 'GP Studio'
    commands    = @('analyze')
  }
  $json = ($manifest | ConvertTo-Json -Depth 5) + [Environment]::NewLine
  $jsonPath = Join-Path $dir 'plugin.json'
  Set-Content -LiteralPath $jsonPath -Value $json -Encoding utf8NoBOM -NoNewline

  # 回读自检：清单可解析、关键字段正确、DLL 与构建产物一致
  $check = Get-Content -LiteralPath $jsonPath -Raw -Encoding utf8 | ConvertFrom-Json
  if ($check.id -ne $p.Id -or $check.api -ne 1 -or $check.library -ne $p.Dll -or @($check.commands).Count -eq 0) {
    throw "plugin.json 自检失败：$jsonPath"
  }
  $hashSrc = (Get-FileHash -LiteralPath $src -Algorithm SHA256).Hash
  $hashDst = (Get-FileHash -LiteralPath $dllDst -Algorithm SHA256).Hash
  if ($hashSrc -ne $hashDst) { throw "DLL 复制后校验不一致：$dllDst" }

  $Installed += [pscustomobject]@{
    Dir  = $p.Dir
    Id   = $p.Id
    Name = $p.Name
    Dll  = $dllDst
    Size = (Get-Item -LiteralPath $dllDst).Length
    Json = $jsonPath
  }
}

# ---- 3. 中文摘要 ----------------------------------------------------------
Write-Host ''
Write-Host "插件已安装到：$Dest"
foreach ($row in $Installed) {
  Write-Host ("  - {0}（{1}）  命令: analyze" -f $row.Name, $row.Id)
  Write-Host ("      目录: {0}" -f (Split-Path -Parent $row.Dll))
  Write-Host ("      DLL : {0}（{1} 字节）" -f $row.Dll, $row.Size)
  Write-Host ("      清单: {0}" -f $row.Json)
}
Write-Host ("共安装 {0} 个插件。" -f $Installed.Count)
$parked = @(Get-ChildItem -LiteralPath $ParkDir -File -ErrorAction SilentlyContinue)
if ($parked.Count -gt 0) {
  Write-Host ("提示：{0} 个旧 DLL 仍被运行中的 GP Studio 占用，已移到 {1}；下次运行本脚本会自动清理。" -f $parked.Count, $ParkDir)
}
