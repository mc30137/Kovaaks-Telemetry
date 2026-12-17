# KovaaK's Route 3 Telemetry — 开源协作与双仓入口（`AGENTS.md`）

## 1. 双仓库协作规范（方案 C）

本仓库为**公开源码仓库**，只维护源码、构建配置、测试套件、开源工具链脚本与开源展示文档；内部开发文档、项目路由（`PROJECT_INDEX.md`）、交接进度（`NOW.md`）、完整工程宪法、分域契约（`docs/contracts/`）、历史归档（`docs/archive/`）、QA 缺陷记录（`qa/`）及脱敏慢放样本统一单一维护在同级独立私有资料仓：

- 私有仓库地址：`https://github.com/mc30137/Kovaaks-Telemetry-Private.git`
- 推荐同级目录：同一普通父目录 `Kovaaks/` 下并列存放 `Kovaaks/Kovaaks-Telemetry`（本公开源码仓）与 `Kovaaks/Kovaaks-Telemetry-Private`（即 `../Kovaaks-Telemetry-Private`，不使用双远端，不在私有仓重复存放源码；父目录 `Kovaaks/` 不初始化 Git）。

授权的云端 / 本地 Agent 请先检出或读取 `../Kovaaks-Telemetry-Private/DUAL_REPO_WORKFLOW.md`、`PROJECT_INDEX.md` 与 `NOW.md`。

**「同步 / 推送 GitHub」默认准则**：当用户要求同步或推送 GitHub 时，默认分别检查并处理两个独立仓库；严禁将私有文档、脱敏样本、全量个人对局（`output/`）、个人配置（`telemetry_settings.json`）、本地记忆（`.workbuddy/`）、密钥、编译缓存或运行日志提交到公开 `main`。

## 2. 开源开发与构建底线

- **只读采集红线**：进程读取严格限制为 `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` + `ReadProcessMemory`；输入采集仅允许 `RIDEV_INPUTSINK` 被动监听。禁止 `WriteProcessMemory`、DLL 注入、Inline Hook、`SendInput` 或篡改官方 `.perf` / `Stats.csv`。
- **工具链与锁版本**：Windows 目标固定为 `x86_64-pc-windows-gnu`（`rustc 1.100.0`），`Cargo.lock` 已锁定兼容版本，严禁盲目 `cargo update`。
- **常用构建与门禁**：
  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo build --release --bin kovaaks-telemetry
  cargo build --release --bin dump-inspector
  cargo test
  pwsh -File scripts/qa_gate.ps1
  powershell -ExecutionPolicy Bypass -File scripts/test_release_privacy.ps1
  ```
- **跨层核心契约**：
  - `src/types.rs` 新增导出或侧车字段必须加 `#[serde(default)]`。
  - `tr(lang, 中文, English)` 固定中文在前；新增中文文案保持自然。
  - 修改 `assets/ai_coach_template/` 后须跑 `py -m py_compile` 并同步本地运行时副本验证。
  - `.ps1` 脚本须兼容 Windows PowerShell 5.1（禁写 `&&`、`||` 等 pwsh 7+ 专属语法）。
  - 严禁将应用内主观六维评分（`Rating`）或手部甜点写入导出 JSON。
