# 当前开发状态与换窗交接单

## v1.4.6 后续修复（源码）
- 基线 `3005f84`。覆盖采集与回放、首次落点/跟靶/平滑度、评分与历史、SensLab 和 AI Coach。复现后修复，独立限界和正常对照见新增回归；规则见两个分域契约。
- 不升级版本、不更改现有标签或 Release、不迁移旧会话。实机待验：自动灵敏度多档归桶，Steam live 采集、暂停后继续开火与回放。 Windows 的工具链和本机测试命令沿用 `AGENTS.md`。
- 数据/评分职责仍在原模块：采集与日志按有效目录保存，评估只聚合观测值；折返、平滑度、局型各复用现有判断。没有把 UI 评级写入对局 JSON。

## 最近发布：v1.4.6

- GitHub Release 及其 Windows 附件仍对应标签 `v1.4.6`（`3005f84`），不包含上述后续源码修复。

## v1.4.5 发布记录

- 已发布 **v1.4.5**（标签 `v1.4.5`，GitHub Release 附件 `kovaaks-telemetry-windows-x64.zip` 15,533,169 bytes + `kovaaks-telemetry.exe` 20,672,848 bytes）。发布说明 `dist/release_notes_v1.4.5.md`，`dist/` 不入库。
- 本版主体：整合远端 v1.4.4（35 项灵敏度比例、FOV 联动、仿射比例、合法 0 灵敏度）与本地 9 个提交——QA-BUG-007 新版 JSON 地图几何（`src/collector/sce_map_loader/json_map.rs`，生产入口实测 216/216 份地图有几何，含 112 份 JSON；未支持网格跳过，曲面和斜面仅取轴对齐外接盒）；QA-BUG-008～037 共 30 项审计缺陷修复并固化 `tests/qa_probe_audit.rs` / `tests/qa_probe_tray_reentrancy.rs` 回归探针；回放击杀/命中/空枪统一在 `src/replay_events.rs` 按主报告对账（历史文件不回写，FPV 文字与图例加深色底板，7 局虚高消除，VT Pasu 181 → 90）；Clippy 全目标 0 告警，`scripts/qa_gate.ps1` 告警基线降为 0。
- 版本号 `Cargo.toml` / `Cargo.lock` 升至 `1.4.5`（`updater.rs` 经 `env!("CARGO_PKG_VERSION")` 读取）。
- 本地门禁（本次发布实测）：`cargo test --no-fail-fast` **534 passed / 0 failed / 1 ignored**（15 个套件，1 项忽略为手工截图）；`cargo clippy --all-targets` 0 告警；`target\rel-v145` 下 release 双 bin 零警告。未跑 `scripts/qa_gate.ps1`（分项已逐一实测）。
- 真实数据离线验收 146 份报告、36 局回放，56 组渲染；两局 Tile Frenzy 各少一个定位点，Air Pure 仅有总数 4 缺少逐枪证据。未做新局实时录制；临时工作树已清理，无本轮启动的 GUI 或后台采集进程。
- 待实机验收：新版 JSON 地图箱体/曲面/斜墙目视复核；v1.4.4 遗留的 SensLab 35 项比例选择与 FOV 联动换算、设置页 FOV 输入同步、趋势卡 30 天/全部切换、独立跟随与慢保存提示。
- 发布包组装方式：`target\rel-v145` 编译 → `dist` 手工组装（未入库）。三个 Gemini 参考包仅本地保留未跟踪。

## 发布状态（2026-12-16，v1.4.4）

- 已发布 **v1.4.4**（标签 `v1.4.4`，GitHub Release 附件 `kovaaks-telemetry-windows-x64.zip` + `kovaaks-telemetry.exe`）。发布说明 `dist/release_notes_v1.4.4.md`，`dist/` 不入库。
- 本版主体：SensLab 与设置页灵敏度比例扩展——`SensScale::ALL_SELECTABLE` 21 → 35 项（对齐官方 `FovSensConfig.json`）；新增仿射比例（`BattlefieldV` / `Battlefield6` / `Gta5`）与 FOV 联动比例（`Pubg` / `Splitgate` / `Paladins`）；`AppSettings::fov_deg`（`#[serde(default)]`，60..=140）与设置页 / SensLab 计算器 FOV 输入、cm/360 ↔ 游戏内灵敏度 ↔ DPI 双向同步；`offsets_cache.json` 随最新游戏构建刷新。
- 修复审计探针发现的两处 0 灵敏度判定：`resolve_effective_sensitivity_meta` 与 `weaponsettings.ini` / `PrimaryUserSettings.json` 解析现按 `allows_zero_sens` 允许仿射/指数比例（GTA5 / Battlefield / PUBG）的合法 0 值，不再当作未设置回退自动探测；已补正式单测 `test_zero_sens_allowed_only_for_affine_or_exponential_scales`。
- 版本号 `Cargo.toml` / `Cargo.lock` 升至 `1.4.4`（`updater.rs` 经 `env!("CARGO_PKG_VERSION")` 读取）。
- 本地门禁：`cargo test --no-fail-fast` **518 passed / 0 failed / 2 ignored**（16 个套件；含本地 16 个临时审计探针，仓库内正式测试 502 passed / 0 failed / 2 ignored）；`target\rel-v144` 下 release 双 bin 零警告。未跑 clippy 与 `qa_gate.ps1 -ReleaseBuild`。
- 待实机验收：SensLab 35 项比例选择与 FOV 联动换算、设置页 FOV 输入同步、趋势卡 30 天/全部切换、独立跟随与慢保存提示（v1.4.2 遗留）。
- 发布包组装方式：`target\rel-v144` 编译 → `dist` 手工组装（脚本 `pack_v144.ps1` 在 Agent 工作区，未入库）。`Gemini-官方历史决策包/`、`Gemini-趋势图表包/`、`tests/audit_probe_w3.rs`、`tests/audit_probe_w10.rs`、`tests/audit_verify.rs` 为未跟踪参考/临时探针，不入库。

---

## 上一发布状态（2026-12-15，v1.4.3）

- 已发布 **v1.4.3**（标签 `v1.4.3`，GitHub Release 附件 `kovaaks-telemetry-windows-x64.zip` + `kovaaks-telemetry.exe`）。发布说明 `dist/release_notes_v1.4.3.md`，`dist/` 不入库。
- 本版主体：历史页同项目趋势卡重构。`30天 / 全部` 日期范围切换（默认 `All`，30 天为本地自然日闭区间）、取消 60 局硬截断、按单点间距的 `Sparse/Medium/Dense` 自适应、`All + Dense` 只留 PB 节点、居中滚动均值辅助线（暖色主题自动换亮青）、分数轴 PB 金点（全历史 PB 精确匹配 `run_id`，历次新高仅 `All` 且 >25 局时启用、跳前 15 局）、空态文案分流。契约见 `docs/contracts/gui_and_coach.md` §1.2。
- 版本号 `Cargo.toml` / `Cargo.lock` 升至 `1.4.3`（`updater.rs` 经 `env!("CARGO_PKG_VERSION")` 读取）。
- 本地门禁：`cargo test` **499 passed / 0 failed / 2 ignored**（13 个套件）；`target\rel-v143` 下 release 双 bin 零警告。未跑 clippy 与 `qa_gate.ps1 -ReleaseBuild`（用户机器 `target\release` 被运行中的托盘程序占用）。
- 待实机验收：趋势卡 30 天/全部切换、均值线配色、PB 金点、极窄窗与 `1.35x` 下页头图例；以及 v1.4.2 遗留的独立跟随、Steam 退出状态、慢保存提示。
- 发布包组装方式：`target\rel-v143` 编译 → `dist` 手工组装（脚本 `pack_v143.ps1` 在 Agent 工作区，未入库）。`Gemini-官方历史决策包/`、`Gemini-趋势图表包/` 作为外部参考保留未跟踪。

---

## 已闭环功能（第三步排版收敛，2026-12-11）

- **单源常量与对比度**：`palette::contrast_text_on` / `wcag_contrast`（WCAG 2.1 纯函数，单测不写全局主题）；`nav_icons::{NAV_WIDTH_EXPANDED(164), NAV_WIDTH_COLLAPSED(56)}`；`widgets::{hairline_h, paint_panel_edge_hairline}`。
- **历史页单一入口**：项目名只由 [history_shell.rs](src/gui/history_shell.rs) `render_scenario_trigger` 渲染；选中态统一经 `rebuild_history_rows → reconcile_history_selection`；官方历史底座见 [official_history.rs](src/gui/official_history.rs) 与 [perf_watcher.rs](src/collector/perf_watcher.rs)。
- **窄窗 / `1.35x` 细则**：`horizontal_wrapped` 换行、下拉三态 + `Escape`、手绘控件 `hovered()` + `has_focus()`、`☰` / `▾` 等字体缺字一律手绘。

## 二期预留（待下周额度重置）

- `Rating` 新 6 类跨场景能力模型 + `SensLab` 三大类最佳灵敏度算法（渲染层与 `SensHeroViewModel` 接口已就位）。
