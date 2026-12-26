<#
.SYNOPSIS
    检查 assets\ai_coach_template\ 与本地运行时目录（默认 output\ai coach）之间的 16 个托管文件是否一致。

.DESCRIPTION
    严格只读检查：绝不复制、覆盖或修改任何运行时文件。

    托管文件清单与 src/gui/settings.rs 的 scaffold_ai_coach_workspace 保持一致：
    AGENTS.md、CLAUDE.md、DATA_SCHEMA.md、RESEARCH_PROTOCOL.md、ac_brief.py、training_goals.py、route3_evidence.py、route3_replay.py、route3_sensitivity.py、
    kinematics.py、perf_parser.py、
    sce_parser.py、sources.py、recorder.py、make-brief.bat、recorder_ctl.bat。

    比较规则：以 UTF-8 读取模板文件与运行时文件，仅将 CRLF（\r\n）归一化为 LF（\n），
    其余所有空白与字符原样保留，随后做精确字符串相等比较（区分大小写）。

    退出码：
      0  全部 16 个文件一致；或运行时目录不存在且已指定 -AllowMissingRuntime
      1  模板缺失 / 运行时目录缺失 / 运行时文件缺失或内容不一致 / 读取失败

.PARAMETER RuntimeDir
    运行时目录。相对路径基于仓库根目录解析；默认 output\ai coach。

.PARAMETER AllowMissingRuntime
    运行时目录不存在时视为跳过（打印提示并 exit 0），而不是报错。

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\check_coach_template_sync.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\check_coach_template_sync.ps1 -RuntimeDir 'output\ai coach' -AllowMissingRuntime
#>
[CmdletBinding()]
param(
    [string]$RuntimeDir = 'output\ai coach',
    [switch]$AllowMissingRuntime
)

$ErrorActionPreference = 'Stop'

# 16 个托管文件清单（与 src/gui/settings.rs 一致）
$managedFiles = @(
    'AGENTS.md',
    'CLAUDE.md',
    'DATA_SCHEMA.md',
    'RESEARCH_PROTOCOL.md',
    'ac_brief.py',
    'training_goals.py',
    'route3_evidence.py',
    'route3_replay.py',
    'route3_sensitivity.py',
    'kinematics.py',
    'perf_parser.py',
    'sce_parser.py',
    'sources.py',
    'recorder.py',
    'make-brief.bat',
    'recorder_ctl.bat'
)

$repoRoot = Split-Path -Parent $PSScriptRoot
$templateDir = Join-Path $repoRoot 'assets\ai_coach_template'

function Read-Utf8Exact {
    param([Parameter(Mandatory = $true)][string]$Path)
    $utf8 = New-Object System.Text.UTF8Encoding($false, $false)
    # detectEncodingFromByteOrderMarks = $false：不吞掉/不猜测 BOM，按原始字符读入
    $reader = New-Object System.IO.StreamReader($Path, $utf8, $false)
    try {
        return $reader.ReadToEnd()
    } finally {
        $reader.Close()
    }
}

function Convert-ToLfOnly {
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Text)
    # 仅将 \r\n 归一化为 \n；孤立 \r 及其他所有空白与字符原样保留
    return $Text.Replace("`r`n", "`n")
}

# ---------------------------------------------------------------------------
# 1. 解析运行时目录（相对路径拼接到仓库根目录）
# ---------------------------------------------------------------------------
if ([string]::IsNullOrWhiteSpace($RuntimeDir)) {
    Write-Host '[FAIL] -RuntimeDir 不能为空'
    exit 1
}

if ([System.IO.Path]::IsPathRooted($RuntimeDir)) {
    $runtimeRoot = $RuntimeDir
} else {
    $runtimeRoot = Join-Path $repoRoot $RuntimeDir
}

# ---------------------------------------------------------------------------
# 2. 校验模板目录下的 16 个托管文件全部存在
# ---------------------------------------------------------------------------
$templateMissing = New-Object System.Collections.Generic.List[string]
foreach ($name in $managedFiles) {
    $tplPath = Join-Path $templateDir $name
    if (-not (Test-Path -LiteralPath $tplPath -PathType Leaf)) {
        $null = $templateMissing.Add($name)
    }
}
if ($templateMissing.Count -gt 0) {
    Write-Host ("[FAIL] 模板目录缺少 {0} 个托管文件（{1}）：{2}" -f `
            $templateMissing.Count, $templateDir, ($templateMissing -join ', '))
    exit 1
}

# ---------------------------------------------------------------------------
# 3. 运行时目录不存在：按 -AllowMissingRuntime 决定跳过或失败
# ---------------------------------------------------------------------------
if (-not (Test-Path -LiteralPath $runtimeRoot)) {
    if ($AllowMissingRuntime) {
        Write-Host ("[SKIP] 运行时目录不存在，已按 -AllowMissingRuntime 跳过检查：{0}" -f $runtimeRoot)
        exit 0
    }
    Write-Host ("[FAIL] 运行时目录不存在：{0}（如属预期，请加 -AllowMissingRuntime）" -f $runtimeRoot)
    exit 1
}
if (-not (Test-Path -LiteralPath $runtimeRoot -PathType Container)) {
    Write-Host ("[FAIL] 运行时路径不是目录：{0}" -f $runtimeRoot)
    exit 1
}

# ---------------------------------------------------------------------------
# 4. 逐个比对（只读）
# ---------------------------------------------------------------------------
$okCount = 0
$failed = New-Object System.Collections.Generic.List[string]

foreach ($name in $managedFiles) {
    $tplPath = Join-Path $templateDir $name
    $runPath = Join-Path $runtimeRoot $name

    if (-not (Test-Path -LiteralPath $runPath -PathType Leaf)) {
        Write-Host ("[MISSING] {0}（运行时文件不存在）" -f $name)
        $null = $failed.Add($name)
        continue
    }

    try {
        $tplText = Convert-ToLfOnly (Read-Utf8Exact -Path $tplPath)
        $runText = Convert-ToLfOnly (Read-Utf8Exact -Path $runPath)
    } catch {
        Write-Host ("[ERROR] {0}（读取失败：{1}）" -f $name, $_.Exception.Message)
        $null = $failed.Add($name)
        continue
    }

    if ([string]::Equals($tplText, $runText, [System.StringComparison]::Ordinal)) {
        Write-Host ("[OK] {0}" -f $name)
        $okCount += 1
    } else {
        Write-Host ("[DIFF] {0}（运行时内容与模板不一致）" -f $name)
        $null = $failed.Add($name)
    }
}

# ---------------------------------------------------------------------------
# 5. 汇总
# ---------------------------------------------------------------------------
if ($failed.Count -gt 0) {
    Write-Host ("[FAIL] 托管文件检查未通过：{0}/{1} 一致；异常文件（{2} 个）：{3}" -f `
            $okCount, $managedFiles.Count, $failed.Count, ($failed -join ', '))
    Write-Host ("       模板目录：{0}" -f $templateDir)
    Write-Host ("       运行时目录：{0}" -f $runtimeRoot)
    exit 1
}

Write-Host ("[OK] 全部 {0}/{1} 个托管文件与模板一致（仅归一化 CRLF→LF）" -f $okCount, $managedFiles.Count)
Write-Host ("     模板目录：{0}" -f $templateDir)
Write-Host ("     运行时目录：{0}" -f $runtimeRoot)
exit 0