# 一键构建并打包开源纯净 Release 压缩包（Windows x64 GNU）
# 用法：powershell -ExecutionPolicy Bypass -File .\scripts\package_release.ps1
param([ValidateSet("x86_64-pc-windows-gnu", "x86_64-pc-windows-msvc")][string]$Target = "x86_64-pc-windows-gnu")

$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "release_privacy.ps1")

$repoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $repoRoot

if (-not $env:USERPROFILE) { throw "USERPROFILE is required to sanitize Windows release paths." }
$userHome = [IO.Path]::GetFullPath($env:USERPROFILE)
$cargoHome = Join-Path $userHome ".cargo"
if ($env:CARGO_HOME) { $cargoHome = [IO.Path]::GetFullPath($env:CARGO_HOME) }
$cargoBin = Join-Path $cargoHome "bin"
if (Test-Path -LiteralPath $cargoBin) { $env:PATH = "$cargoBin;$env:PATH" }

Write-Host "[1/4] 编译 Release 主程序与内存诊断工具..." -ForegroundColor Cyan
$targetDir = Join-Path $repoRoot "target\\release-privacy"
$originalFlags = $env:CARGO_ENCODED_RUSTFLAGS
$baseFlags = @()
if ($null -ne $originalFlags) {
    $baseFlags = $originalFlags -split [char]31
} elseif ($env:RUSTFLAGS) {
    $baseFlags = $env:RUSTFLAGS -split '\s+'
}
try {
    $env:CARGO_ENCODED_RUSTFLAGS = New-ReleaseRustFlags -BaseFlags $baseFlags -RepoRoot $repoRoot -CargoHome $cargoHome -UserHome $userHome
    cargo build --locked --release --target $Target --target-dir $targetDir --bin kovaaks-telemetry --bin dump-inspector
    if ($LASTEXITCODE -ne 0) { throw "Release compilation failed ($LASTEXITCODE)" }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $originalFlags
}

$buildDir = Join-Path (Join-Path $targetDir $Target) "release"
$releaseBins = @("kovaaks-telemetry.exe", "dump-inspector.exe") | ForEach-Object { Join-Path $buildDir $_ }
Assert-ReleasePrivacy -Files $releaseBins -LocalRoots @($userHome, $cargoHome, $repoRoot)

Write-Host "[2/4] 组装纯净分发目录（绝不包含个人 output/、日志；附带 UE4 偏移缓存）..." -ForegroundColor Cyan
$distRoot = Join-Path $repoRoot "dist"
$pkgDir = Join-Path $distRoot "kovaaks-telemetry-windows-x64"
$zipPath = Join-Path $distRoot "kovaaks-telemetry-windows-x64.zip"

if (Test-Path $pkgDir) { Remove-Item -Recurse -Force $pkgDir }
if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
New-Item -ItemType Directory -Path $pkgDir -Force | Out-Null

Copy-Item -LiteralPath $releaseBins -Destination $pkgDir
if (Test-Path (Join-Path $repoRoot "README.md")) {
    Copy-Item (Join-Path $repoRoot "README.md") $pkgDir
}
if (Test-Path (Join-Path $repoRoot "UPDATE_GUIDE.md")) {
    Copy-Item (Join-Path $repoRoot "UPDATE_GUIDE.md") $pkgDir
}
if (Test-Path (Join-Path $repoRoot "LICENSE")) {
    Copy-Item (Join-Path $repoRoot "LICENSE") $pkgDir
}
# 附带 380 个 UE4 类的属性偏移缓存：新用户解压即用，免去首次启动的实时反射扫描等待。
# 该文件只含类名/属性偏移，不含任何个人信息与对局数据。
$offsetsCache = Join-Path $repoRoot "offsets_cache.json"
if (Test-Path $offsetsCache) {
    Copy-Item $offsetsCache $pkgDir
} else {
    Write-Warning "offsets_cache.json 缺失：发布包将退化为首次启动实时反射扫描"
}

# 快速上手说明与设置页的独立跟随建议保持一致
$quickStart = @"
KovaaK's Route 3 Telemetry & AI Coach (Windows x64)
===================================================

1. 首次使用
   双击 kovaaks-telemetry.exe，在设置中确认保存目录、游戏安装路径和鼠标 DPI。

2. 独立跟随游戏（推荐）
   在设置中开启「跟随 KovaaK's 自动启动」。登录 Windows 后软件会在托盘待机。
   如果之前配置过 Steam 启动选项，请移除遥测启动命令，保留其他游戏参数。
   关闭窗口会收起到托盘，右键托盘图标可完全退出。

3. 安全与只读声明
   本工具严格只读 OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION) + ReadProcessMemory，
   配合 Windows RawInput 被动监听，绝不向游戏写入内存、注入 DLL 或发送模拟输入。
"@
Set-Content -Path (Join-Path $pkgDir "QUICKSTART.txt") -Value $quickStart -Encoding UTF8

Write-Host "[3/4] 压缩归档发布包..." -ForegroundColor Cyan
$stagedFiles = @(Get-ChildItem -LiteralPath $pkgDir -File | ForEach-Object { $_.FullName })
Assert-ReleasePrivacy -Files $stagedFiles -LocalRoots @($userHome, $cargoHome, $repoRoot)
Compress-Archive -Path "$pkgDir\*" -DestinationPath $zipPath -CompressionLevel Optimal

Write-Host "[4/4] 完成！发布产物位于: $zipPath" -ForegroundColor Green
Get-Item $zipPath | Select-Object Name, Length, FullName
