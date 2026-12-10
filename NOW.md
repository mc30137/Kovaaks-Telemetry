# 当前开发状态与换窗交接单

## 当前主线基线（2026-12-10，`main`，已发布 v1.3.9）

- **发布状态**：`v1.3.9` 已推送 `origin/main` 并发布为 Latest Release：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.9>
  - 纯净发布提交 `6eb6306`（父 `dcf413c`，91 文件，仅 11 个变更：`Cargo.toml` / `Cargo.lock` 升版 + 9 个 `src/` 修复文件）。
  - 本地 `main` 归档提交 `3135a39`（升版 + `qa/last_gate_report.json`）；本地全历史与远端压缩历史无共同祖先，**不直接推送本地 `main`**。
  - 附件（远端 size / digest 已核验一致）：
    - `kovaaks-telemetry-windows-x64.zip` = 15,059,715 B，SHA-256 `6F9222102C4BF7D0C8D33507CE705B479F9FFFFF97590B53AC8653EFC972BFAF`
    - `kovaaks-telemetry.exe` = 20,085,391 B，SHA-256 `ECD9E7E0E01BE8D8DE519D327F5426BCEA89FBDED81123766E30DA5C1594B81E`
  - 发布说明：`dist/release_notes_v1.3.9.md`。
- **已修复并发布（`QA-BUG-001~006`）**：
  - `src/collector/sce_map_loader.rs`：`find_workshop_root()` 目录回溯（001）、`read_sce_text()` lossy 解码（002）、`load_scenario_map()` 单次扫盘与 `ScenarioMapStatus` 四态显式诊断（003）、`parse_map_scale()` 单位换算与 `finalize_brush()` 整块越界/溢出丢弃（006）。
  - `src/gui/app.rs` / `src/gui/replay_math.rs` / `src/gui/replay_panel.rs`：两处回放加载入口统一走 `apply_scenario_map_to_sequence()`，降级状态落入 `ReplaySequence::map_status` 并由回放页 `scenario_map_degradation_hint()` 显式提示（003）。
  - `src/analytics/switching_analyzer.rs`：击杀因果守卫对齐 `ai_coach_schema`（`weapon_counter_valid` + 同武器正增量、`lmb_pressed` 含首帧、`frame_idx <= kill_frame_idx`、非有限时间过滤与乱序窗口归一化）（004）。
  - `src/exporter/ai_coach_schema.rs`：`passes_beam_continuity_guard()` 三条光束签名统一叠加连续性守卫（005）。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧 `rotation` 与 `mesh` 基尺寸语义确认；显式诊断已闭环，原探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。
- **门禁实测（发布前，`main @ 9f34c61` + 升版）**：
  - `scripts/qa_gate.ps1 -ReleaseBuild` → **PASS**：`cargo test` **368 passed / 0 failed / 2 ignored**（12 套件；忽略项 = 手工截图 + `QA-BUG-007`）；`clippy` **108 = 基线 108**（QA 自有文件 **0 告警**）；`rustfmt` / `py_compile`（4 份脚本全覆盖）/ `sce_census` 全绿。
  - `scripts/package_release.ps1`：`target\release` 双 bin **零警告**（v1.3.9），`dist\` 已刷新；发布前后均无残留 `kovaaks-telemetry.exe` 进程。
- **下次发布约定**：沿用纯净树流程 —— 以 `origin/main`（当前 `6eb6306`）为父，用临时 `GIT_INDEX_FILE` 从上一版标签树 `read-tree` 后仅 `update-index` 发布文件集（保持 91 文件口径，**不含** `AGENTS.md` / `NOW.md` / `PROJECT_INDEX.md` / `docs/archive` / `output/` / `qa/` / 新增 QA 测试与 `.sce` 夹具），`commit-tree` → 推 `main` → 打标签 → `gh release create`。
- **待人工实机复核**：回放页新版 JSON `[Map Data]` 降级提示样式，以及此前 v1.3.4–v1.3.8 桌面 UI 验收项；用户若正运行旧版 GUI 需重启以加载 v1.3.9。
- **工作区残留**：`Gemini-官方历史决策包/` 保持未跟踪、未纳入发布。

## UI 重构 B 系列（`feat/ui-redesign-foundation` 线，未进 `main`）

- **基线**：`1cdcd5f fix(history): 补全 B3b/B4 合入后 history_shell 导入并清零编译告警`；B1–B5 已合入该分支，B6 在独立 worktree `Kovaaks-WT-ui-redesign-B6` 进行中（未合入）。
- **B7（生产入口无头回归）已在 `feat/b7-headless-regression` 完成**（worktree `Kovaaks-WT-ui-redesign-B7`，唯一源码改动 `src/gui/app.rs`）：
  - 生产代码：`update()` 的 `PrimaryNavPage::History` 分支整段抽为 `KovaaksCoachApp::render_history_page(ctx, requested_tab, requested_session, requested_rating_page)`，行为不变（654 insertions / 636 deletions，纯移动+缩进）。
  - 测试（`mod tests` 末尾）：矩阵工况 1360×840 / 900×760 × 1.35x × 折叠/展开导航 × 中英；真实点击 `Telemetry → OfficialPerf → OfficialCsv → Telemetry` 并断言官方局切换后 `current_report` / `current_replay` 立即清零；官方局置灰 Tab 点击弹降级卡并可返回局内曲线；回放页窄窗大字体视口尺寸与滚动可见性。
  - 门禁实测：`cargo test` 全绿（lib 369 passed / 1 ignored，12 套件 0 failed）；`cargo build --release --bin kovaaks-telemetry --bin dump-inspector` 零警告；B7 新增代码 `rustfmt` / `clippy` 零告警（仓内既有业务告警未动）。
- **待办**：B7 分支合入 `feat/ui-redesign-foundation`；B6 合入后需重跑 B7 矩阵（历史页壳层由 B6 改动）。
