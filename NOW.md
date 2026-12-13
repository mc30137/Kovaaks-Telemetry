# 当前开发状态与换窗交接单

## 发布状态（2026-12-13，v1.4.2）

- 已发布 **v1.4.2**（标签 `v1.4.2`，GitHub Release 附件 `kovaaks-telemetry-windows-x64.zip` + `kovaaks-telemetry.exe`）。发布说明 `dist/release_notes_v1.4.2.md`，`dist/` 不入库。
- 与远端历史的关系：`origin/main` 为压缩后的 27 条独立历史，本地 `main` 为 165 条完整历史，二者无共同祖先。本次以 `git merge --allow-unrelated-histories origin/main -X ours` 合并，代码侧保留本地实现，文档取远端 v1.4.1 版（README / UPDATE_GUIDE / `scripts/package_release.ps1` 的独立跟随文案）。
- 版本号 `Cargo.toml` / `Cargo.lock` 已升至 `1.4.2`（`updater.rs` 经 `env!("CARGO_PKG_VERSION")` 读取）。
- 本地门禁：`cargo test` **486 passed / 0 failed / 2 ignored**；`target\rel-v142` 下 release 双 bin 零警告。本次未跑 clippy 与 `qa_gate.ps1 -ReleaseBuild`（用户机器 `target\release` 被运行中的托盘程序占用）。
- 待实机验收：独立跟随、游戏退出后 Steam 状态、慢保存提示、最大字体窄窗回放与历史页布局。
- 发布包组装方式：`target\rel-v142` 编译 → `dist` 手工组装（脚本临时版在 Agent 工作区 `pack_v142.ps1`，未入库）。`Gemini-官方历史决策包/` 作为外部参考保留未跟踪。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧语义确认，探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。

---

## 已闭环功能（第三步排版收敛，2026-12-11）

- **单源常量与对比度**：`palette::contrast_text_on` / `wcag_contrast`（WCAG 2.1 纯函数，单测不写全局主题）；`nav_icons::{NAV_WIDTH_EXPANDED(164), NAV_WIDTH_COLLAPSED(56)}`；`widgets::{hairline_h, paint_panel_edge_hairline}`。
- **历史页单一入口**：项目名只由 [history_shell.rs](src/gui/history_shell.rs) `render_scenario_trigger` 渲染；选中态统一经 `rebuild_history_rows → reconcile_history_selection`；官方历史底座见 [official_history.rs](src/gui/official_history.rs) 与 [perf_watcher.rs](src/collector/perf_watcher.rs)。
- **窄窗 / `1.35x` 细则**：`horizontal_wrapped` 换行、下拉三态 + `Escape`、手绘控件 `hovered()` + `has_focus()`、`☰` / `▾` 等字体缺字一律手绘。

## 二期预留（待下周额度重置）

- `Rating` 新 6 类跨场景能力模型 + `SensLab` 三大类最佳灵敏度算法（渲染层与 `SensHeroViewModel` 接口已就位）。
