# 一键构建并打包开源纯净 Release 压缩包（Windows x64 GNU）
# 用法：powershell -ExecutionPolicy Bypass -File .\scripts\package_release.ps1
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
Set-Location $repoRoot

if ($env:USERPROFILE) {
    $cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    if (Test-Path $cargoBin) {
        $env:PATH = "$cargoBin;$env:PATH"
    }
}

Write-Host "[1/4] 编译 Release 主程序与内存诊断工具..." -ForegroundColor Cyan
cargo build --release --bin kovaaks-telemetry
if ($LASTEXITCODE -ne 0) { throw "kovaaks-telemetry 编译失败 ($LASTEXITCODE)" }

cargo build --release --bin dump-inspector
if ($LASTEXITCODE -ne 0) { throw "dump-inspector 编译失败 ($LASTEXITCODE)" }

Write-Host "[2/4] 组装纯净分发目录（绝不包含个人 output/、日志；附带 UE4 偏移缓存）..." -ForegroundColor Cyan
$distRoot = Join-Path $repoRoot "dist"
$pkgDir = Join-Path $distRoot "kovaaks-telemetry-windows-x64"
$zipPath = Join-Path $distRoot "kovaaks-telemetry-windows-x64.zip"

if (Test-Path $pkgDir) { Remove-Item -Recurse -Force $pkgDir }
if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
New-Item -ItemType Directory -Path $pkgDir -Force | Out-Null

Copy-Item (Join-Path $repoRoot "target\release\kovaaks-telemetry.exe") $pkgDir
Copy-Item (Join-Path $repoRoot "target\release\dump-inspector.exe") $pkgDir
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

# 生成纯中文+英文快速上手说明，方便解压后直接按照 Steam 启动项方式使用
$quickStart = @"
KovaaK's Route 3 Telemetry & AI Coach (Windows x64)
===================================================

1. 推荐启动方式（跟随 KovaaK's 启动，无需后台常驻）
   在 Steam 中右键 KovaaK's -> 属性 -> 启动选项，填入：
   "<你的解压路径>\kovaaks-telemetry.exe" --launch %command%

2. 独立启动
   直接双击 kovaaks-telemetry.exe，进入左侧「软件设置」：
   - 选择你的对局数据保存目录（系统将自动在该目录下创建 sessions/ 与 AI Coach/ 工作区）
   - 确认 KovaaK's 游戏安装路径及鼠标 DPI / 握法
   - 如需开机静默启动，可在「软件设置」中手动勾选可选开关

3. 安全与只读声明
   本工具严格只读 OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION) + ReadProcessMemory，
   配合 Windows RawInput 被动监听，绝不向游戏写入内存、注入 DLL 或发送模拟输入。
"@
Set-Content -Path (Join-Path $pkgDir "QUICKSTART.txt") -Value $quickStart -Encoding UTF8

Write-Host "[3/4] 压缩归档发布包..." -ForegroundColor Cyan
Compress-Archive -Path "$pkgDir\*" -DestinationPath $zipPath -CompressionLevel Optimal

Write-Host "[4/4] 完成！发布产物位于: $zipPath" -ForegroundColor Green
Get-Item $zipPath | Select-Object Name, Length, FullName
