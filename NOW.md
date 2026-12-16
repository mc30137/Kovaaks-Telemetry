# 当前开发状态与换窗交接单

## 本地 main 整合（2026-12-17，未发布）

- 合入远端 v1.4.4（`9083e8f`）与本地 QA 修复（`84ea39d`）。`src/gui/settings.rs` 的 `manual_sens_is_zero` 区分手动零值与自动读取，`src/collector/sensitivity.rs` 和 `tests/qa_probe_audit.rs` 覆盖配置解析及显式零值。
- `codex/v1.3.4-analytics` 的采集、分析与导出实现已在 v1.3.4 发布版中核对，保留后续 UI 演进，仅补齐分支合并关系。
- 隔离门禁通过。全量测试 525 通过、0 失败、2 忽略（手工截图、QA-BUG-007），无头画廊 2 通过、1 忽略。release 双程序零警告。Clippy 128 条告警，超过非阻断基线 108。报告留在本机 `target/qa-integration-20261217/`。
- QA-BUG-007 单独探针仍失败，实机验收项沿用下文。三个 Gemini 参考包仅本地保留。此次未启动 GUI、未推送、未改发布标签。

## 发布状态（2026-12-16，v1.4.4）

- 已发布 **v1.4.4**（标签 `v1.4.4`，GitHub Release 附件 `kovaaks-telemetry-windows-x64.zip` + `kovaaks-telemetry.exe`）。发布说明 `dist/release_notes_v1.4.4.md`，`dist/` 不入库。
- 本版主体：SensLab 与设置页灵敏度比例扩展——`SensScale::ALL_SELECTABLE` 21 → 35 项（对齐官方 `FovSensConfig.json`）；新增仿射比例（`BattlefieldV` / `Battlefield6` / `Gta5`）与 FOV 联动比例（`Pubg` / `Splitgate` / `Paladins`）；`AppSettings::fov_deg`（`#[serde(default)]`，60..=140）与设置页 / SensLab 计算器 FOV 输入、cm/360 ↔ 游戏内灵敏度 ↔ DPI 双向同步；`offsets_cache.json` 随最新游戏构建刷新。
- 修复审计探针发现的两处 0 灵敏度判定：`resolve_effective_sensitivity_meta` 与 `weaponsettings.ini` / `PrimaryUserSettings.json` 解析现按 `allows_zero_sens` 允许仿射/指数比例（GTA5 / Battlefield / PUBG）的合法 0 值，不再当作未设置回退自动探测；已补正式单测 `test_zero_sens_allowed_only_for_affine_or_exponential_scales`。
- 版本号 `Cargo.toml` / `Cargo.lock` 升至 `1.4.4`（`updater.rs` 经 `env!("CARGO_PKG_VERSION")` 读取）。
- 本地门禁：`cargo test --no-fail-fast` **518 passed / 0 failed / 2 ignored**（16 个套件；含本地 16 个临时审计探针，仓库内正式测试 502 passed / 0 failed / 2 ignored）；`target\rel-v144` 下 release 双 bin 零警告。未跑 clippy 与 `qa_gate.ps1 -ReleaseBuild`。
- 待实机验收：SensLab 35 项比例选择与 FOV 联动换算、设置页 FOV 输入同步、趋势卡 30 天/全部切换、独立跟随与慢保存提示（v1.4.2 遗留）。
- 发布包组装方式：`target\rel-v144` 编译 → `dist` 手工组装（脚本 `pack_v144.ps1` 在 Agent 工作区，未入库）。`Gemini-官方历史决策包/`、`Gemini-趋势图表包/`、`tests/audit_probe_w3.rs`、`tests/audit_probe_w10.rs`、`tests/audit_verify.rs` 为未跟踪参考/临时探针，不入库。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧语义确认，探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。

---

## 上一发布状态（2026-12-15，v1.4.3）

- 已发布 **v1.4.3**（标签 `v1.4.3`，GitHub Release 附件 `kovaaks-telemetry-windows-x64.zip` + `kovaaks-telemetry.exe`）。发布说明 `dist/release_notes_v1.4.3.md`，`dist/` 不入库。
- 本版主体：历史页同项目趋势卡重构。`30天 / 全部` 日期范围切换（默认 `All`，30 天为本地自然日闭区间）、取消 60 局硬截断、按单点间距的 `Sparse/Medium/Dense` 自适应、`All + Dense` 只留 PB 节点、居中滚动均值辅助线（暖色主题自动换亮青）、分数轴 PB 金点（全历史 PB 精确匹配 `run_id`，历次新高仅 `All` 且 >25 局时启用、跳前 15 局）、空态文案分流。契约见 `docs/contracts/gui_and_coach.md` §1.2。
- 版本号 `Cargo.toml` / `Cargo.lock` 升至 `1.4.3`（`updater.rs` 经 `env!("CARGO_PKG_VERSION")` 读取）。
- 本地门禁：`cargo test` **499 passed / 0 failed / 2 ignored**（13 个套件）；`target\rel-v143` 下 release 双 bin 零警告。未跑 clippy 与 `qa_gate.ps1 -ReleaseBuild`（用户机器 `target\release` 被运行中的托盘程序占用）。
- 待实机验收：趋势卡 30 天/全部切换、均值线配色、PB 金点、极窄窗与 `1.35x` 下页头图例；以及 v1.4.2 遗留的独立跟随、Steam 退出状态、慢保存提示。
- 发布包组装方式：`target\rel-v143` 编译 → `dist` 手工组装（脚本 `pack_v143.ps1` 在 Agent 工作区，未入库）。`Gemini-官方历史决策包/`、`Gemini-趋势图表包/` 作为外部参考保留未跟踪。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧语义确认，探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。

---

## 已闭环功能（第三步排版收敛，2026-12-11）

- **单源常量与对比度**：`palette::contrast_text_on` / `wcag_contrast`（WCAG 2.1 纯函数，单测不写全局主题）；`nav_icons::{NAV_WIDTH_EXPANDED(164), NAV_WIDTH_COLLAPSED(56)}`；`widgets::{hairline_h, paint_panel_edge_hairline}`。
- **历史页单一入口**：项目名只由 [history_shell.rs](src/gui/history_shell.rs) `render_scenario_trigger` 渲染；选中态统一经 `rebuild_history_rows → reconcile_history_selection`；官方历史底座见 [official_history.rs](src/gui/official_history.rs) 与 [perf_watcher.rs](src/collector/perf_watcher.rs)。
- **窄窗 / `1.35x` 细则**：`horizontal_wrapped` 换行、下拉三态 + `Escape`、手绘控件 `hovered()` + `has_focus()`、`☰` / `▾` 等字体缺字一律手绘。

## 二期预留（待下周额度重置）

- `Rating` 新 6 类跨场景能力模型 + `SensLab` 三大类最佳灵敏度算法（渲染层与 `SensHeroViewModel` 接口已就位）。
