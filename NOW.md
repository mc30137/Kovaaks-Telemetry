# 当前开发状态与换窗交接单

## 主线发布基线（2026-12-11，`v1.4.0`）

- **GitHub Release**：`v1.4.0` — UI 重构与官方历史整合。`origin/main` 纯净提交 `fc036ef`（父 `6eb6306`，45 文件 / +32,832 −3,936），标签 `v1.4.0`；附件 `kovaaks-telemetry-windows-x64.zip`（15,428,535 B，`A1AB63…C706`）与 `kovaaks-telemetry.exe`（20,519,807 B，`C383A1…A4DE`）。
- **本地 `main`**：`4474ac1`（`4e9654e` 第三步排版收敛 → `71642d2` 文档同步 → `4474ac1` 版本号 1.4.0），**仍不与 `origin/main` 同源，不直接推送**；发布走「`git archive` 纯净文件集 → 仓库外 worktree 提交 → `push HEAD:main`」流程，临时 worktree 已清理。
- **门禁实测**：`scripts/qa_gate.ps1` → **PASS**；`cargo test` **473 passed / 0 failed / 2 ignored**（13 套件）；`clippy` 108 = 基线；release 双 bin **0 警告**。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧语义确认，探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。

---

## 已闭环功能（第三步排版收敛，2026-12-11）

- **单源常量与对比度**：`palette::contrast_text_on` / `wcag_contrast`（WCAG 2.1 纯函数，单测不写全局主题）；`nav_icons::{NAV_WIDTH_EXPANDED(164), NAV_WIDTH_COLLAPSED(56)}`；`widgets::{hairline_h, paint_panel_edge_hairline}`。
- **历史页单一入口**：项目名只由 [history_shell.rs](src/gui/history_shell.rs) `render_scenario_trigger` 渲染；选中态统一经 `rebuild_history_rows → reconcile_history_selection`；官方历史底座见 [official_history.rs](src/gui/official_history.rs) 与 [perf_watcher.rs](src/collector/perf_watcher.rs)。
- **窄窗 / `1.35x` 细则**：`horizontal_wrapped` 换行、下拉三态 + `Escape`、手绘控件 `hovered()` + `has_focus()`、`☰` / `▾` 等字体缺字一律手绘。

## 二期预留（待下周额度重置）

- `Rating` 新 6 类跨场景能力模型 + `SensLab` 三大类最佳灵敏度算法（渲染层与 `SensHeroViewModel` 接口已就位）。
