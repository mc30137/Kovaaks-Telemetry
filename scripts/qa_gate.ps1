<#
.SYNOPSIS
    QA 一键全量门禁（静态检查 / Linter + 全部单元 / 集成 / 离线压测回归 + 已知缺陷探针）。

.DESCRIPTION
    步骤：
      1. 工具链自检（rustc / cargo / clippy / rustfmt / Python）
      2. 静态检查 A：QA 自有 Rust 测试文件 `rustfmt --check`（阻断）
      3. 静态检查 B：Python 全量必检 `py_compile`（根目录 + 模板 + qa + scripts 全量 `.py`，保留 `ac_brief.py` 运行副本为可选）（阻断）
      4. Python 单元测试：`py -m unittest discover -s qa -p "test_*.py" -v`（阻断）
      5. Linter：`cargo clippy --all-targets`（**默认不阻断**）：
         - **QA 自有测试文件必须零告警**（阻断）；
         - 业务代码既有告警只做总数基线对比（默认 0，2026-12-17 复核），超基线标 WARN，
           `-StrictClippy` 时超基线或 Clippy 执行失败均阻断门禁。
      6. 全量回归：`cargo test`（lib 单测 + 全部集成套件，含 `.sce` 扫雷与离线对局压测机）（阻断）
      7. 离线普查回归：`py qa/sce_census.py`（阻断）
      8. 已知缺陷探针：`-- --ignored`（**不阻断**，结果写入 `known_bug_probes`）
      9. 可选：`-ReleaseBuild` 在隔离 `CARGO_TARGET_DIR` 下做 release 双 bin 构建（阻断）

    红线：绝不拉起 `kovaaks-telemetry.exe`；绝不写入 `output/sessions/`；破坏性变异全部在内存或临时目录完成。
    结果汇总写入 `qa/last_gate_report.json`，每步原始输出写入 `qa/logs/gate_*.log`。

.EXAMPLE
    pwsh -File scripts/qa_gate.ps1
.EXAMPLE
    pwsh -File scripts/qa_gate.ps1 -StrictClippy -ReleaseBuild
#>
[CmdletBinding()]
param(
    [switch]$SkipClippy,
    [switch]$StrictClippy,
    [switch]$ReleaseBuild,
    [int]$ClippyBaseline = 0
)

$ErrorActionPreference = 'Continue'
# Captured Python stdout is a pipe, not a Unicode console on Windows.
# The census prints Chinese labels; use the same encoding as the standalone CI check.
$env:PYTHONIOENCODING = 'utf-8'
$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

$logDir = Join-Path $repoRoot 'qa\logs'
if (-not (Test-Path $logDir)) { New-Item -ItemType Directory -Path $logDir -Force | Out-Null }

$steps = New-Object System.Collections.Generic.List[object]
$script:overallFail = $false

function Write-Banner([string]$text) {
    Write-Host ''
    Write-Host ("=" * 78)
    Write-Host "  $text"
    Write-Host ("=" * 78)
}

function Invoke-GateStep {
    param(
        [Parameter(Mandatory)][string]$Name,
        [Parameter(Mandatory)][string]$LogName,
        [Parameter(Mandatory)][scriptblock]$Action,
        [bool]$Blocking = $true,
        [string]$Detail = ''
    )
    Write-Banner $Name
    $log = Join-Path $logDir $LogName
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $global:LASTEXITCODE = 0
    try {
        $null = & $Action 2>&1 | Tee-Object -FilePath $log
        $code = $LASTEXITCODE
    } catch {
        $_ | Out-File -FilePath $log -Append -Encoding UTF8
        $code = 1
    }
    $sw.Stop()

    $status = if ($code -eq 0) { 'PASS' } else { 'FAIL' }
    if (-not $Blocking -and $code -ne 0) { $status = 'WARN' }
    if ($Blocking -and $code -ne 0) { $script:overallFail = $true }

    $steps.Add([pscustomobject]@{
            name      = $Name
            blocking  = $Blocking
            status    = $status
            exit_code = $code
            seconds   = [math]::Round($sw.Elapsed.TotalSeconds, 2)
            log       = "qa\logs\$LogName"
            detail    = $Detail
        })
    Write-Host ("[{0}] {1}（exit={2}，{3}s）" -f $status, $Name, $code, [math]::Round($sw.Elapsed.TotalSeconds, 1))
}

# ---------------------------------------------------------------------------
# 1. 工具链自检
# ---------------------------------------------------------------------------
Write-Banner '1. 工具链自检'
$toolchain = [ordered]@{}
foreach ($tool in @(
        @{ key = 'rustc'; exe = 'rustc'; args = @('--version') },
        @{ key = 'cargo'; exe = 'cargo'; args = @('--version') },
        @{ key = 'clippy'; exe = 'cargo'; args = @('clippy', '--version') },
        @{ key = 'rustfmt'; exe = 'rustfmt'; args = @('--version') },
        @{ key = 'python'; exe = 'py'; args = @('--version') }
    )) {
    $key = $tool.key
    try {
        $global:LASTEXITCODE = 0
        $toolOut = (& $tool.exe @($tool.args) 2>&1)
        $toolExit = $LASTEXITCODE
        $v = ($toolOut | Select-Object -First 1)
        if ($toolExit -ne 0 -or [string]::IsNullOrWhiteSpace("$v")) {
            $toolchain[$key] = 'MISSING'
            Write-Host ("  {0,-8} MISSING" -f $key)
        } else {
            $toolchain[$key] = "$v"
            Write-Host ("  {0,-8} {1}" -f $key, $v)
        }
    } catch {
        $toolchain[$key] = 'MISSING'
        Write-Host ("  {0,-8} MISSING" -f $key)
    }
}
$rustcHostOk = $false
if ($toolchain['rustc'] -ne 'MISSING') {
    try {
        $global:LASTEXITCODE = 0
        $rustcVv = (& rustc -Vv 2>&1)
        $rustcVvText = ($rustcVv | Out-String)
        $rustcHostLine = @($rustcVv | ForEach-Object { "$_" } | Where-Object { $_ -match '^host:\s*' } | Select-Object -First 1)
        $rustcHostOk = ($rustcVvText -match 'x86_64-pc-windows-gnu')
        if ($rustcHostLine.Count -gt 0) {
            $toolchain['rustc_host'] = $rustcHostLine[0].Trim()
        } else {
            $toolchain['rustc_host'] = 'UNKNOWN'
        }
        $toolchain['rustc_target_ok'] = $rustcHostOk
        Write-Host ("  rustc -Vv {0}（x86_64-pc-windows-gnu={1}）" -f $toolchain['rustc_host'], $rustcHostOk)
        if (-not $rustcHostOk) {
            Write-Host '  [WARN] rustc -Vv 未包含 x86_64-pc-windows-gnu，请确认锁定的 GNU 工具链'
        }
    } catch {
        $toolchain['rustc_host'] = 'UNAVAILABLE'
        $toolchain['rustc_target_ok'] = $false
        Write-Host '  rustc -Vv 获取失败'
    }
}
$branch = (git rev-parse --abbrev-ref HEAD 2>$null)
$head = (git rev-parse --short HEAD 2>$null)
Write-Host ("  branch   {0} @ {1}" -f $branch, $head)
$missingTools = New-Object System.Collections.Generic.List[string]
foreach ($requiredTool in @('cargo', 'rustc', 'rustfmt', 'python')) {
    if ($toolchain[$requiredTool] -eq 'MISSING') { $missingTools.Add($requiredTool) }
}
if (-not $SkipClippy -and $toolchain['clippy'] -eq 'MISSING') { $missingTools.Add('clippy') }
if ($missingTools.Count -gt 0) {
    Write-Error ("工具链缺失：{0}；门禁无法继续" -f ($missingTools -join ', '))
    exit 2
}

# ---------------------------------------------------------------------------
# 2. 静态检查 A：QA 自有 Rust 测试文件格式
# ---------------------------------------------------------------------------
$qaRustExpected = @(
    'tests\seed_mutation_stress_test.rs',
    'tests\sce_bulk_parse_test.rs',
    'tests\redteam_attack_test.rs',
    'tests\redteam_timescale_test.rs',
    'tests\redteam_mechanism_switch_test.rs',
    'tests\qa_probe_audit.rs',
    'tests\qa_probe_tray_reentrancy.rs'
)
$qaRustMissing = @($qaRustExpected | Where-Object { -not (Test-Path -LiteralPath $_ -PathType Leaf) })
$qaRustFiles = @($qaRustExpected | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf })
$rustDetail = "files=" + ($qaRustFiles -join ',')
if ($qaRustMissing.Count -gt 0) {
    $rustDetail += "; missing=" + ($qaRustMissing -join ',')
    Write-Host ("  [FAIL] 必检 QA Rust 测试文件缺失：{0}" -f ($qaRustMissing -join ', '))
    $script:overallFail = $true
}

Invoke-GateStep -Name '2. 静态检查 · rustfmt --check（QA 自有测试文件）' `
    -LogName 'gate_rustfmt.log' `
    -Detail $rustDetail `
    -Action {
        if ($qaRustFiles.Count -eq 0) { throw '必检 QA Rust 测试文件全部缺失' }
        rustfmt --check --edition 2021 @qaRustFiles
    } | Out-Null

# ---------------------------------------------------------------------------
# 3. 静态检查 B：Python 字节码编译（全量必检 .py）
# ---------------------------------------------------------------------------
$pyRequiredFiles = @(
    'kovaaks_mcp_server.py',
    'kovaaks_mcp_replay.py',
    'qa\sce_census.py',
    'scripts\sync_playlist_scenarios.py',
    'assets\ai_coach_template\ac_brief.py'
)
$pyRequiredDirs = @(
    'assets\ai_coach_template',
    'qa',
    'scripts'
)
$pyOptional = @(
    'output\ai coach\ac_brief.py'
)

$pyRequiredMissing = New-Object System.Collections.Generic.List[string]
$pyEmptyDirs = New-Object System.Collections.Generic.List[string]
$pyDirFiles = New-Object System.Collections.Generic.List[string]

foreach ($f in $pyRequiredFiles) {
    if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { $null = $pyRequiredMissing.Add($f) }
}
foreach ($d in $pyRequiredDirs) {
    if (-not (Test-Path -LiteralPath $d -PathType Container)) {
        $null = $pyRequiredMissing.Add("$d\")
        continue
    }
    $expanded = @(Get-ChildItem -LiteralPath $d -File -Filter '*.py' -ErrorAction SilentlyContinue | Sort-Object Name)
    if ($expanded.Count -eq 0) {
        $null = $pyEmptyDirs.Add("$d\*.py")
        continue
    }
    foreach ($item in $expanded) { $null = $pyDirFiles.Add($item.FullName) }
}

# 入库报告必须如实记录「被跳过的文件」，并对缺失清单一并阻断
$pySeen = @{}
$pyFiles = New-Object System.Collections.Generic.List[string]
foreach ($f in $pyRequiredFiles) {
    if (Test-Path -LiteralPath $f -PathType Leaf) {
        $full = (Resolve-Path -LiteralPath $f).Path
        if (-not $pySeen.ContainsKey($full.ToLowerInvariant())) {
            $pySeen[$full.ToLowerInvariant()] = $true
            $null = $pyFiles.Add($f)
        }
    }
}
foreach ($full in $pyDirFiles) {
    if (-not $pySeen.ContainsKey($full.ToLowerInvariant())) {
        $pySeen[$full.ToLowerInvariant()] = $true
        $null = $pyFiles.Add($full)
    }
}
$pyOptionalMissing = @()
foreach ($f in $pyOptional) {
    if (Test-Path -LiteralPath $f -PathType Leaf) {
        $full = (Resolve-Path -LiteralPath $f).Path
        if (-not $pySeen.ContainsKey($full.ToLowerInvariant())) {
            $pySeen[$full.ToLowerInvariant()] = $true
            $null = $pyFiles.Add($f)
        }
    } else {
        $pyOptionalMissing += $f
    }
}

$pyDetail = "files=" + ($pyFiles -join ',')
if ($pyRequiredMissing.Count -gt 0) {
    $pyDetail += "; required_missing=" + ($pyRequiredMissing -join ',')
    Write-Host ("  [FAIL] 必检 Python 文件/目录缺失：{0}" -f ($pyRequiredMissing -join ', '))
    $script:overallFail = $true
}
if ($pyEmptyDirs.Count -gt 0) {
    $pyDetail += "; empty_dirs=" + ($pyEmptyDirs -join ',')
    Write-Host ("  [FAIL] 必检 Python 目录展开为空：{0}" -f ($pyEmptyDirs -join ', '))
    $script:overallFail = $true
}
if ($pyFiles.Count -eq 0) {
    Write-Host '  [FAIL] 未展开到任何必检 Python 文件'
    $script:overallFail = $true
}
if ($pyOptionalMissing.Count -gt 0) {
    $pyDetail += "; optional_missing=" + ($pyOptionalMissing -join ',')
}

Invoke-GateStep -Name '3. 静态检查 · py_compile（全量必检 Python 脚本）' `
    -LogName 'gate_pycompile.log' `
    -Detail $pyDetail `
    -Action { py -m py_compile @pyFiles } | Out-Null

# ---------------------------------------------------------------------------
# 4. Python 单元测试（阻断）
# ---------------------------------------------------------------------------
Invoke-GateStep -Name '4. Python 单元测试 · py -m unittest discover -s qa' `
    -LogName 'gate_py_unittest.log' `
    -Action { py -m unittest discover -s qa -p "test_*.py" -v } | Out-Null

# ---------------------------------------------------------------------------
# 4b. Coach 模板与运行目录内容同步检查（阻断；无运行时目录时跳过）
# ---------------------------------------------------------------------------
Invoke-GateStep -Name '4b. 模板同步检查 · check_coach_template_sync.ps1' `
    -LogName 'gate_template_sync.log' `
    -Action { powershell -NoProfile -ExecutionPolicy Bypass -File 'scripts\check_coach_template_sync.ps1' -AllowMissingRuntime } | Out-Null

# ---------------------------------------------------------------------------
# 5. Linter：clippy（默认不阻断）
# ---------------------------------------------------------------------------
$clippyWarnings = -1
if ($SkipClippy) {
    Write-Banner '5. Linter · clippy（已按 -SkipClippy 跳过）'
} else {
    $prevTargetDir = $env:CARGO_TARGET_DIR
    try {
        $env:CARGO_TARGET_DIR = 'target\gate-clippy'
        $null = Invoke-GateStep -Name '5. Linter · cargo clippy --locked --all-targets' `
            -LogName 'gate_clippy.log' `
            -Blocking ([bool]$StrictClippy) `
            -Detail "baseline=$ClippyBaseline strict=$StrictClippy" `
            -Action { cargo clippy --locked --all-targets --message-format=short }
    } finally {
        $env:CARGO_TARGET_DIR = $prevTargetDir
    }

    $clippyLog = Join-Path $logDir 'gate_clippy.log'
    if (Test-Path $clippyLog) {
        $clippyWarnings = (Select-String -Path $clippyLog -Pattern ': warning: ').Count
        # QA 自有文件必须零告警（阻断）；业务代码既有告警只做基线对比（默认不阻断）
        $qaWarnings = (Select-String -Path $clippyLog -Pattern '^tests\\(seed_mutation_stress_test|sce_bulk_parse_test|redteam_attack_test|redteam_timescale_test|redteam_mechanism_switch_test|qa_probe_audit|qa_probe_tray_reentrancy)\.rs:.*: warning: ').Count
        Write-Host ("  clippy 告警数 = {0}（基线 {1}）；其中 QA 自有测试文件 = {2}" -f $clippyWarnings, $ClippyBaseline, $qaWarnings)
        if ($qaWarnings -gt 0) {
            Write-Host '  [FAIL] QA 自有测试文件存在 clippy 告警（必须清零）'
            $script:overallFail = $true
        }
        if ($clippyWarnings -gt $ClippyBaseline) {
            Write-Host '  [WARN] clippy 总告警数超过基线：请确认是否为本次改动引入的新告警'
            if ($StrictClippy) {
                $script:overallFail = $true
                Write-Host '  [FAIL] -StrictClippy：超过基线即判定门禁失败'
            }
        }
    }
}

# ---------------------------------------------------------------------------
# 6. 全量回归：cargo test
# ---------------------------------------------------------------------------
Invoke-GateStep -Name '6. 全量回归 · cargo test（单测 + 集成 + 离线压测）' `
    -LogName 'gate_cargo_test.log' `
    -Action { cargo test --locked } | Out-Null

$testTotals = [ordered]@{ passed = 0; failed = 0; ignored = 0; suites = 0 }
$testLog = Join-Path $logDir 'gate_cargo_test.log'
if (Test-Path $testLog) {
    foreach ($m in (Select-String -Path $testLog -Pattern 'test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored')) {
        $testTotals.passed += [int]$m.Matches[0].Groups[1].Value
        $testTotals.failed += [int]$m.Matches[0].Groups[2].Value
        $testTotals.ignored += [int]$m.Matches[0].Groups[3].Value
        $testTotals.suites += 1
    }
    Write-Host ("  合计：{0} passed / {1} failed / {2} ignored（{3} 个套件）" -f `
            $testTotals.passed, $testTotals.failed, $testTotals.ignored, $testTotals.suites)
}

# ---------------------------------------------------------------------------
# 7. 离线普查回归：真实语料 .sce 机制普查
# ---------------------------------------------------------------------------
if (Test-Path 'qa\sce_census.py') {
    Invoke-GateStep -Name '7. 离线普查回归 · py qa/sce_census.py' `
        -LogName 'gate_sce_census.log' `
        -Action { py qa\sce_census.py } | Out-Null
}

# ---------------------------------------------------------------------------
# 8. 已知缺陷探针（不阻断）
# ---------------------------------------------------------------------------
$probeFailures = New-Object System.Collections.Generic.List[string]
$probeBugIds = New-Object System.Collections.Generic.List[string]
$probeToBug = [ordered]@{}
foreach ($src in @('tests\sce_bulk_parse_test.rs', 'tests\seed_mutation_stress_test.rs')) {
    if (-not (Test-Path $src)) { continue }
    $pendingId = $null
    foreach ($line in (Get-Content $src)) {
        if ($line -match '#\[ignore\s*=\s*"(QA-BUG-\d{3})') {
            $pendingId = $Matches[1]
            if (-not $probeBugIds.Contains($pendingId)) { $probeBugIds.Add($pendingId) }
        } elseif ($pendingId -and $line -match '^\s*fn\s+([A-Za-z0-9_]+)') {
            $probeToBug[$Matches[1]] = $pendingId
            $pendingId = $null
        }
    }
}
foreach ($suite in @('sce_bulk_parse_test', 'seed_mutation_stress_test')) {
    if (-not (Test-Path "tests\$suite.rs")) { continue }
    $null = Invoke-GateStep -Name "8. 已知缺陷探针 · $suite -- --ignored" `
        -LogName "gate_probes_$suite.log" `
        -Blocking $false `
        -Detail '命中真实缺陷的探针保持 #[ignore]，失败不判定门禁失败' `
        -Action { cargo test --locked --test $suite -- --ignored --nocapture }

    $probeLog = Join-Path $logDir "gate_probes_$suite.log"
    if (Test-Path $probeLog) {
        foreach ($m in (Select-String -Path $probeLog -Pattern '^test (\S+) \.\.\. FAILED')) {
            $probeFailures.Add("$suite::$($m.Matches[0].Groups[1].Value)")
        }
        foreach ($m in (Select-String -Path $probeLog -Pattern 'QA-BUG-\d{3}' -AllMatches)) {
            foreach ($mm in $m.Matches) {
                if (-not $probeBugIds.Contains($mm.Value)) { $probeBugIds.Add($mm.Value) }
            }
        }
    }
}

# ---------------------------------------------------------------------------
# 9. 可选：隔离 target 下的 release 构建（零警告门禁）
# ---------------------------------------------------------------------------
if ($ReleaseBuild) {
    $prevTargetDir = $env:CARGO_TARGET_DIR
    try {
        $env:CARGO_TARGET_DIR = 'target\gate-release'
        Invoke-GateStep -Name '9. release 构建 · kovaaks-telemetry（隔离 target）' `
            -LogName 'gate_release_main.log' `
            -Action { cargo build --locked --release --bin kovaaks-telemetry } | Out-Null
        Invoke-GateStep -Name '9. release 构建 · dump-inspector（隔离 target）' `
            -LogName 'gate_release_inspector.log' `
            -Action { cargo build --locked --release --bin dump-inspector } | Out-Null
    } finally {
        $env:CARGO_TARGET_DIR = $prevTargetDir
    }
}

# ---------------------------------------------------------------------------
# 汇总
# ---------------------------------------------------------------------------
Write-Banner '门禁汇总'
$steps | Format-Table -AutoSize | Out-String -Width 200 | Write-Host

$overall = if ($script:overallFail) { 'FAIL' } else { 'PASS' }
$report = [ordered]@{
    generated_at_utc  = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    repo              = '.'
    branch            = "$branch"
    head              = "$head"
    head_dirty        = [bool](git status --porcelain 2>$null)
    toolchain         = $toolchain
    overall           = $overall
    steps             = $steps
    tests             = $testTotals
    clippy            = [ordered]@{
        warnings = $clippyWarnings
        baseline = $ClippyBaseline
        strict   = [bool]$StrictClippy
        skipped  = [bool]$SkipClippy
    }
    known_bug_probes  = [ordered]@{
        still_failing = $probeFailures
        bug_ids       = $probeBugIds
        probe_to_bug  = $probeToBug
        note          = '探针失败不判定门禁失败；详细输出见 qa/logs/gate_probes_*.log'
    }
}
$reportPath = Join-Path $repoRoot 'qa\last_gate_report.json'
$report | ConvertTo-Json -Depth 8 | Set-Content -Path $reportPath -Encoding UTF8

Write-Host ("总体结论：{0}" -f $overall)
Write-Host ("报告：{0}" -f $reportPath)
if ($probeFailures.Count -gt 0) {
    Write-Host ''
    Write-Host '仍未修复的已知缺陷探针（详见 qa/logs/gate_probes_*.log）：'
    $probeFailures | ForEach-Object { Write-Host "  - $_" }
}
exit $(if ($script:overallFail) { 1 } else { 0 })
