# 当前开发状态与换窗交接单

## 本地 main（2026-12-12，v1.4.0 发布后修复）

- 代码 `f6e1492`。末局扫描、非阻塞提交和退出等待见 `src/round_delivery.rs`、`src/main.rs`、`src/collector/perf_watcher.rs`。退出最多等待 10 秒。
- `src/gui/coach_export.rs` 仅清理同名侧车，L3 复制失败保留上次版本并报错。`assets/ai_coach_template/ac_brief.py` 按局判断复盘状态，保留升级前水位。分域契约、索引已同步。
- `scripts/qa_gate.ps1 -ReleaseBuild` 通过。Rust 477 通过、0 失败、2 忽略，两个 release 程序零警告。Clippy 122，与 38f726b 相同，高于脚本基线 108。`py -B qa/test_coach_progress.py` 6 项通过。
- 待实机验证快速退出后的末局落盘、连续结算时采样稳定性。无常驻测试进程，临时 worktree 在交付时清理。
- 已发布版本仍为 v1.4.0。本地 main 与 origin/main 不同源，不直接推送。发布走仓库外独立工作树流程。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧语义确认，探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。

---

## 已闭环功能（第三步排版收敛，2026-12-11）

- **单源常量与对比度**：`palette::contrast_text_on` / `wcag_contrast`（WCAG 2.1 纯函数，单测不写全局主题）；`nav_icons::{NAV_WIDTH_EXPANDED(164), NAV_WIDTH_COLLAPSED(56)}`；`widgets::{hairline_h, paint_panel_edge_hairline}`。
- **历史页单一入口**：项目名只由 [history_shell.rs](src/gui/history_shell.rs) `render_scenario_trigger` 渲染；选中态统一经 `rebuild_history_rows → reconcile_history_selection`；官方历史底座见 [official_history.rs](src/gui/official_history.rs) 与 [perf_watcher.rs](src/collector/perf_watcher.rs)。
- **窄窗 / `1.35x` 细则**：`horizontal_wrapped` 换行、下拉三态 + `Escape`、手绘控件 `hovered()` + `has_focus()`、`☰` / `▾` 等字体缺字一律手绘。

## 二期预留（待下周额度重置）

- `Rating` 新 6 类跨场景能力模型 + `SensLab` 三大类最佳灵敏度算法（渲染层与 `SensHeroViewModel` 接口已就位）。
