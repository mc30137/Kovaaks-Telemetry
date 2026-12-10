# 当前开发状态与换窗交接单

## 最新闭环功能（2026-12-10，`main @ 2c282c2`，Codex GPT 已终审签收）

- **功能清单**：Tab 7 3D 射击热点叠加（[replay_spatial_overlay.rs](src/gui/replay_spatial_overlay.rs)）、暂停态 3D 自由环顾（`FpvViewCamera` + `sequence_id` 同槽切换复位）、目标颜色同步 KovaaK's 与自定义（`replay_custom_target_rgb` + 线性 sRGB 修复）、Tab 1 5×3 视野分区默认折叠（[review_charts.rs](src/gui/review_charts.rs)）。
- **门禁与交付（`2c282c2`）**：`cargo test` **313 lib passed** + 全部集成测试绿（仅 `QA-BUG-007` 保留 `#[ignore]`）；`cargo build --release --bin kovaaks-telemetry` 与 `--bin dump-inspector` 均 **0 警告**；本地 `target\release\kovaaks-telemetry.exe` 已重编；无残留 worktree 或后台 GUI 进程。
- **主工作树未提交重构（注意勿误覆盖）**：`AGENTS.md` / `PROJECT_INDEX.md` / `qa/BUG_PATTERNS.md` / `docs/contracts/` / `src/gui/pages/`（另 `Gemini-官方历史决策包/` 未跟踪）。

---

## 主线发布基线（2026-12-10，`v1.3.9`）

- **GitHub Release**：`v1.3.9`（`origin/main` 纯净提交 `6eb6306`，父 `dcf413c`，91 文件；本地全历史归档 `3135a39`，**不直接推送本地 `main`**）；发布说明 `dist/release_notes_v1.3.9.md`。
- **已发布修复（`QA-BUG-001~006`）**：`sce_map_loader.rs`（目录回溯 / lossy 解码 / `ScenarioMapStatus` 四态 / `MapScale` 与越界丢弃）、回放双入口 `apply_scenario_map_to_sequence`、`switching_analyzer.rs` 击杀因果守卫、`ai_coach_schema.rs` 光束连续性守卫。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧语义确认，原探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。
- **v1.3.9 发布前门禁**：`scripts/qa_gate.ps1 -ReleaseBuild` → `cargo test` 368 passed / 2 ignored、`clippy` 108=基线、`rustfmt`/`py_compile`/`sce_census` 全绿。
- **下次发布约定**：以 `origin/main` 为父用临时 `GIT_INDEX_FILE` 仅 `update-index` 纯净发布集（91 文件口径，不含 `AGENTS.md`/`NOW.md`/`PROJECT_INDEX.md`/`docs/archive`/`output/`/`qa/`）。
