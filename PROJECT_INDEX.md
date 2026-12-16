# Kovaaks Telemetry 项目轻量路由索引（`PROJECT_INDEX.md`）

> **Agent 首要路由守则（按需检索，禁止盲目通读）**：
> 1. 本文件是新窗口定位入口。请根据当前任务类型，**按需选择**下方对应文件或章节读取，**严禁把所有文档或源码全读一遍**。
> 2. 凡标注 `[⚠️大文件: 禁通读]` 的源码（>500 行），**必须先用 `grep` / 符号搜索定位函数或结构体行号，再按行号切片读取（每次 80–150 行）**。
> 3. 本次改动模块的行数为 `v1.3.9` 工作树实测值（`Get-Content` 行数口径，2026-12-11 复核）；合入新任务包后若某文件膨胀 >200 行，顺手更新对应行。

---

## 一、任务类型 → 最小读取入口（按需选择，非全文必读清单）

| 当前任务类型 | 应读取的最小上下文入口 | 严禁默认读取的内容 |
| :--- | :--- | :--- |
| **反重力派单 / Codex 选模 / 前端与 DeepSeek 提示词** | [协作手册](docs/contracts/agent_routing.md)（按角色复制） | 单角色接单无需读取其他角色的任务或历史会话 |
| **接续开发进度 / 换窗交接 / 查待办** | `NOW.md`（全文，≤60 行） | 禁读 `docs/archive/*`、禁通读 `AGENTS.md` |
| **修改采集 / 解算 / 导出 / 内存探针 / QA** | `AGENTS.md` §1 + `docs/contracts/telemetry_and_qa.md` | 禁读 `src/gui/*`、禁读 `output/sessions/*` |
| **修改 egui 界面 / 图表 / 双模回放 / SensLab** | `AGENTS.md` §1 + `docs/contracts/gui_and_coach.md` | 禁读 `src/process/*`、禁通读 `app.rs` / `pages/overview.rs` |
| **修改 AI Coach 脚本（`ac_brief.py` / `recorder.py`）** | `assets/ai_coach_template/AGENTS.md` + `DATA_SCHEMA.md` | 禁读 Rust `src/process/*` 与 `src/gui/*` |
| **执行练枪对局复盘（担任 AI 教练）** | `output/ai coach/CLAUDE.md` → `state/coach_state.json` → `coaching_log.md`（**仅末尾 40–50 行**） | 禁通读全部历史 JSON、禁读 Rust 源码 |
| **追溯历史 Bug / 为什么不用某方案** | 先 `grep` `docs/archive/AGENTS_history_2026-11.md`、`docs/archive/AGENTS_history_2026-12.md` 或 `.workbuddy/memory/archive/*.md` | 无冲突时不主动读取任何归档文件 |
| **查历史验收结论 / 蒸馏规范** | `docs/DISTILLATION_SOP.md`、`docs/archive/TASK_J_ACCEPTANCE.md`、`docs/archive/ai_replay_tiers_acceptance.md` | 不必读取源码 |

---

## 二、五层架构源码地图与大文件检索指南

### Layer 0 —— 跨模块冻结契约与入口
- `src/types.rs` (673 行) `[⚠️禁通读 | 先查 struct 名]`：`BotSnapshot`、`WorldFrameSnapshot`、`OfficialPerfSummary`、`AiCoachSessionReport`、`SessionReplayData`、`ReplayMapBox`。**铁律：新增字段必加 `#[serde(default)]`**。
- `src/main.rs` (2845 行) `[🚨超大文件: 严禁通读]`：守护进程主循环、`CompletedRoundFrames`、`select_round_index_for_perf`（时间窗配对）、`trim_frames_to_actual_round`（赛前/尾帧裁剪）、`save_session_report_json`。
- `src/round_delivery.rs`：末局成绩扫描、单槽非阻塞投递与限时退出。共享退出请求、托盘关闭分流与延迟保存提示见 `src/gui/exit.rs`。
- `src/replay_recorder.rs` (1208 行) `[⚠️禁通读]`：导出期 125Hz 确定性抽取、`UidAllocator`、零阶保持增量 `moved_deltas`、`build_replay_json_for_report`。
- `src/replay_events.rs`：新回放写入和旧回放加载共用的击杀对账入口 `reconcile`，按主报告时间窗匹配命中证据。
- `src/temp_util.rs` (272 行)：临时文件原子写入与目录辅助；`src/lib.rs` (12 行)：crate 根，模块导出。

### Layer 1 —— UE4.26 进程挂载与只读反射（`src/process/` + `src/bin/`）
- `src/process/attach.rs` (260 行)：`OpenProcess(PROCESS_VM_READ)` 与 `ReadProcessMemory` 封装。
- `src/process/scanner.rs` (503 行) `[⚠️禁通读]`：`.text` 段 AOB 扫描（`GWorld` / `GNames` / `GUObjectArray`）及离线 PE 边界保护。
- `src/process/ue4_reflection.rs` (745 行) `[⚠️禁通读]`：`FNamePool` 解码、`UStruct` 属性链遍历与 `offsets_cache.json`。
- `src/bin/dump_inspector.rs` (319 行)：命令行实机内存诊断（`--once` 500Hz 基准、`--dump-sdk`）。

### Layer 2 —— 500Hz 内存采样、RawInput 与官方 `.perf` 对账（`src/collector/`）
- `src/collector/memory_sampler.rs` (1828 行) `[⚠️禁通读]`：500Hz 采样、`resolve_bot_collider_geometry`（Sphere/Capsule/Box 识别）、50ms 开局快扫。
- `src/collector/perf_watcher.rs` (2313 行) `[⚠️禁通读]`：`.perf` 与 `Stats.csv` 解析、`parse_hms_to_sec_of_day`（实际墙钟 vs 场景预算）。
- `src/collector/sce_map_loader.rs` (777 行) `[⚠️禁通读]`：`.sce` 查找、缓存、旧版 brush 与 `parse_scenario_map` 统一诊断。新版对象变换、网格轴心与边界用例见 `src/collector/sce_map_loader/json_map.rs` 的 `object_bounds`。
- `src/collector/sensitivity.rs` (1836 行) `[⚠️禁通读]`：KovaaK's 灵敏度与主题配色只读解析（`detect_kovaaks_palette` 含线性 sRGB 转换与 `EnemyBodyColor` 同步）及 35 项 `SensScale` 换算（含仿射与 FOV 联动）。
- `src/collector/raw_input.rs` (192 行) / `ring_buffer.rs` (239 行)：1000Hz 鼠标增量消息泵与 60,000 帧环形缓冲。

### Layer 3 & 4 —— 3D 靶面投影、6 维解算与报告导出（`src/math/` + `src/analytics/` + `src/exporter/`）
- `src/math/projection_3d.rs` (669 行) `[⚠️禁通读]`：视射线到局部正交靶面 `(u,v)` 投影、`compute_shape_normalized_radius`。
- `src/math/kinematics.rs` (328 行) / `submovement.rs` (283 行)：Savitzky-Golay 求导、LDLJ、8–25Hz FFT 震颤、Meyer 子运动拆解。
- `src/analytics/`：`tracking_analyzer.rs` (599 `[⚠️禁通读]`)、`heatmap.rs` (350)、`reaction_analyzer.rs` (258)、`flick_analyzer.rs` (401)、`switching_analyzer.rs` (242)、`smoothness_analyzer.rs` (179)。
- `src/exporter/ai_coach_schema.rs` (2298 行) `[⚠️禁通读]`：`analyze_session` 总入口、`detect_beam_tracking_session`（双签名光束判定）、开局盲窗基线补偿、`infer_primary_geometry_from_frames`。

### Layer 5 —— `eframe`/`egui` 桌面客户端（`src/gui/`）
- `src/gui/app.rs` (10766 行) `[🚨超大文件: 严禁通读]`：主窗口壳层、导航栏、`reconcile_history_selection`（选中/项目键单一收敛）、`render_session_comparison_bar`、`render_global_kpi_ribbon`（7 卡 KPI 含准心移速与对局对比差值）、`render_head_to_head_comparison_panel`、`render_settings_page`。检索词：`KovaaksCoachApp`、`reconcile_history_selection`、`render_global_kpi_ribbon`。
- `src/gui/pages/`（共 3 模块，`mod.rs` 显式重导出旧 `gui::pages::*` 路径）：
  - `pages/mod.rs` (195 行)：`PageNavActions`、自然日与时长格式化基础工具及统一导出。
  - `pages/overview.rs` (2710 行) `[🚨严禁通读]`：`render_overview_page`（Bento 仪表盘、`bento_card` 定高契约、UTC 训练日历）。
  - `pages/rating.rs` (1553 行) `[⚠️禁通读]`：`render_rating_page`（应用内六维评分、手部紧张度与 ±8% 灵敏度参考）。
- `src/gui/sens_lab.rs` (4025 行) `[🚨严禁通读]`：SensLab 页面、`cluster_runs_into_buckets`、二次回归、`build_objective_ai_sensitivity_packet`。
- `src/gui/coach_export.rs` (7540 行) `[🚨严禁通读]`：AI 教练双栏工作台、一键导出、`coach_state.json` 账本对账与徽章同步。
- `src/gui/data.rs` (3230 行) `[⚠️禁通读]`：会话加载缓存、`aggregate_same_scenario_reports`、`resolve_crosshair_angular_speed_deg_s`（三层准心移速解析）、`find_same_scenario_pb_entry`（同项目 PB 定位）、光束两层判定、旧存档自愈。
- `src/gui/tabs/`（History 页 7 个 Tab，顺序：`热力图 & 空间` → `八方向雷达` → `反应 & 动力学` → `平滑 & 疲劳` → `逐发时序` → `历史进化` → `回放`）：
  - `heatmap.rs` (1965) `[⚠️禁通读]` + `src/gui/aimlabs_heatmap.rs` (1075) `[⚠️禁通读]`：经典五环热力图 + Aimlabs 珠光 3D 靶面（P98/P95 稳健归一化）。
  - `polar8way.rs` (1659) `[⚠️禁通读]`、`progression.rs` (834) `[⚠️禁通读]`、`timeline.rs` (702) `[⚠️禁通读]`、`reaction_fitts.rs` (730) `[⚠️禁通读]`、`mechanics.rs` (614) `[⚠️禁通读]`。
  - `src/gui/replay_panel.rs` (5028) `[🚨严禁通读]` + `replay_math.rs` (2203) `[⚠️禁通读]` + `replay_spatial_overlay.rs` (578)：Tab 7 3D 回放 / RefleK's 2D 轨迹（含全对局 3D 射击热点叠加、暂停态自由环顾、墙地天与目标配色同步/自定义、右下角靶面微距悬浮窗）与双局并排同步回放对比。
- 其他 GUI 模块：`nav_icons.rs` (628 行，纯 `Painter` 6 枚线性导航图标 + `NAV_WIDTH_EXPANDED`/`NAV_WIDTH_COLLAPSED` + `nav_toggle_button` + `badge_label`)、`official_history.rs`（官方历史只读索引、tag20+弱容差去重与 `RunCapabilities`）、`history_shell.rs` (1840 行 `[⚠️禁通读]`，`render_scenario_trigger`/`render_scenario_popup`/右栏抽屉) + `history_trend.rs` + `official_detail.rs` (1295 行 `[⚠️禁通读]`)、`review_charts.rs` (1701 `[⚠️禁通读]`，含默认折叠的 5×3 视野分区)、`comparison_insights.rs` (1175 `[⚠️禁通读]`)、`local_insights.rs` (2118 `[⚠️禁通读]`)、`widgets.rs` (2238 行 `[⚠️禁通读]`，含 `paint_left_accent_bar`/`hairline_h`/`paint_panel_edge_hairline`)、`settings.rs` (1677 行 `[⚠️禁通读]`，`AppSettings` 与 `scaffold_ai_coach_workspace`)、`storage_panel.rs` (1281 `[⚠️禁通读]`)、`updater.rs` (1207 `[⚠️禁通读]`)、`onboarding.rs` (960 `[⚠️禁通读]`)、`html_report.rs` (576 `[⚠️禁通读]`)、`screenshot_gallery.rs` (513 `[⚠️禁通读]`)、`screenshot.rs` (441)、`theme.rs` (510 行，含 `palette::contrast_text_on`/`on_accent_text`)、`tray.rs` (427)、`glossary.rs` (166)、`i18n.rs` (16，`tr(lang, 中文, English)` 中文在前)。

### 复盘诊断与视野网格入口

- 点击空枪、盲拉角与视野网格分别见 `classify_timing`、`sensor_angles` 与 `build_fov_grid`。跟枪重捕和水平折返见 `analyze_tracking_segments`。
- `src/gui/review_charts.rs`（1487 行）`[⚠️禁通读]` 绘制空枪比例、跟枪位置与 5×3 视野分区。历史页的 `render_history_top_verdict_banner` 与评分页共享应用内诊断。
- `src/gui/replay_math.rs` 的 `ReplayPerformance` 生成五秒窗口曲线，`shot_time_ms` 对齐截短回放。灵敏度页的 `render_sensor_calibration` 绘制双向偏角与横纵轴对照。

### AI Coach Python 模板与 MCP 服务（`assets/ai_coach_template/` → 同步至 `output/ai coach/`）
- `ac_brief.py` (3392 行) `[🚨超大文件: 严禁通读]`：全源运动学简报生成器（`--new` / `--exported` / `--sync-memory` / `--sens-audit` / `--mark-analyzed`）。**修改后必须同步两处**。复盘进度回归见 `qa/test_coach_progress.py`。
- `kinematics.py` (1205) `[⚠️禁通读]`、`recorder.py` (1155 `[⚠️禁通读]`，含 `MemorySyncScheduler`)、`perf_parser.py` (690 `[⚠️禁通读]`)、`sources.py` (592 `[⚠️禁通读]`)、`sce_parser.py` (403)。
- `kovaaks_mcp_server.py` (1065 行) `[⚠️禁通读]`：stdio MCP 服务（`read_telemetry_data` / `read_project_source`，路径限制在项目根目录内）。

---

## 三、文档与状态文件分工（静态宪法 / 动态进度 / 历史归档）

| 文件 | 定位 | 何时读 |
| :--- | :--- | :--- |
| `AGENTS.md` | 项目轻量宪法（≤ 18 KB 防截断：铁律 + 防膨胀规范 + 路由） | 自动加载，改代码前确认对应规范 |
| `docs/contracts/telemetry_and_qa.md` | 采集 / 解算 / 回放 / QA / 冻结接口分域契约 | 修改底层采集、解算、QA 时按需阅读 |
| `docs/contracts/gui_and_coach.md` | GUI / Bento / 回放 / SensLab / AI Coach 分域契约 | 修改前端 UI、SensLab、AI Coach 时按需阅读 |
| `PROJECT_INDEX.md` | 本文件，路由入口 | 新窗口第一读 |
| `NOW.md` | 当前分支状态、门禁基线、待验收项（≤60 行） | 仅接续进度 / 换窗交接 |
| `docs/DISTILLATION_SOP.md` | 两阶段历史蒸馏标准作业流 | 每 3–4 个任务包或每两周 |
| `docs/archive/AGENTS_history_2026-11.md` | 任务包 G/I/J 及更早封板日志 | 仅追溯 / 回归排障 |
| `docs/archive/AGENTS_history_2026-12.md` | v1.3.6 发布记录与 2026-12-08 账本对账归档 | 仅追溯 / 回归排障 |
| `docs/archive/TASK_J_ACCEPTANCE.md` | Task J 验收记录（2026-11-30） | 仅查历史验收 |
| `docs/archive/ai_replay_tiers_acceptance.md` | 三档回放导出本地验收回执（2026-12-01） | 仅查历史验收 |

---

## 四、常用命令与门禁（详见 `AGENTS.md` §1.4 / §2.7）

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo test
cargo build --release --bin kovaaks-telemetry
cargo build --release --bin dump-inspector
```
需要覆盖更新 `target\release` 时，若 GUI 正在运行，可直接 `Stop-Process -Name kovaaks-telemetry -Force -ErrorAction SilentlyContinue` 关闭后再构建；仅做临时门禁验证时也可用 `CARGO_TARGET_DIR=target\gate-release`。
