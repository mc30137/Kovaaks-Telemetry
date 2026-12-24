# KovaaK's Route 3 Telemetry — 开源协作与双仓入口（`AGENTS.md`）

## 1. 公开源码与项目记忆

本仓库可独立构建和测试，无需私有资料。使用与构建见 [README.md](README.md)，升级见 [UPDATE_GUIDE.md](UPDATE_GUIDE.md)。已发布版本以 [GitHub Releases](https://github.com/mc30137/Kovaaks-Telemetry/releases) 的标签和附件为准，`main` 可能包含未发布的修复。

- **公开仓**：代码、测试、`qa/*.py`、`tests/fixtures/` 中的公共回归样本及展示文档。门禁输出留在本地。`assets/ai_coach_template/AGENTS.md` 是交付给用户的教练模板，不是开发交接单。
- **授权维护者**：两个独立仓库同级放在普通目录 `Kovaaks/` 下，不嵌套、不共用远端，父目录不初始化 Git。授权访问私有资料时，从 `../Kovaaks-Telemetry-Private/` 依次读取 `DUAL_REPO_WORKFLOW.md`、`PROJECT_INDEX.md` 和 `NOW.md`；契约、交接、内部 QA 记录及脱敏慢放样本只在那里维护。
- **同步前**：分别核对目标仓库、分支和暂存差异，只向用户授权的仓库推送。私有资料、真实对局、个人设置、本地记忆、密钥、日志及编译产物不得提交到公开仓。

## 2. 开源开发与构建底线

- **只读采集红线**：进程读取严格限制为 `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` + `ReadProcessMemory`；输入采集仅允许 `RIDEV_INPUTSINK` 被动监听。禁止 `WriteProcessMemory`、DLL 注入、Inline Hook、`SendInput` 或篡改官方 `.perf` / `Stats.csv`。
- **工具链与锁版本**：Windows 目标固定为 `x86_64-pc-windows-gnu`（`rustc 1.100.0`），`Cargo.lock` 已锁定兼容版本，严禁盲目 `cargo update`。
- **常用构建与门禁**：
  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo build --locked --release --bin kovaaks-telemetry
  cargo build --locked --release --bin dump-inspector
  cargo test --locked
  py -m unittest discover -s qa -p "test_*.py"
  pwsh -File scripts/qa_gate.ps1
  powershell -ExecutionPolicy Bypass -File scripts/test_release_privacy.ps1
  ```
- **覆盖编译前自动关闭占用进程**：重编 `target\release\kovaaks-telemetry.exe` 前，若本机已有旧进程占用文件锁，直接执行 `Stop-Process -Name kovaaks-telemetry -Force -ErrorAction SilentlyContinue` 关闭后再构建，无需另行询问（仅做无头门禁可用 `CARGO_TARGET_DIR=target\gate-release`）。
- **跨层核心契约**：
  - `src/types.rs` 新增导出或侧车字段必须加 `#[serde(default)]`。
  - `tr(lang, 中文, English)` 固定中文在前；新增中文文案保持自然。
  - 修改 `assets/ai_coach_template/` 后须跑 `py -m py_compile` 并同步本地运行时副本验证。
  - `.ps1` 脚本须兼容 Windows PowerShell 5.1（禁写 `&&`、`||` 等 pwsh 7+ 专属语法）。
  - 严禁将应用内主观六维评分（`Rating`）或手部甜点写入导出 JSON。
