# Kovaaks Telemetry 项目轻量路由索引（`PROJECT_INDEX.md`）

> **Agent 首要路由守则（按需检索，禁止盲目通读）**：
> 1. 本文件是新窗口定位入口。请根据当前任务类型，**按需选择**下方对应文件或章节读取，**严禁把所有文档或源码全读一遍**。
> 2. 凡标注 `[⚠️大文件: 禁通读]` 的源码（>500 行），**必须先用 `grep` / 符号搜索定位函数或结构体行号，再按行号切片读取（每次 80–150 行）**。
> 3. 本次改动模块的行数为 `v1.3.4` 工作树实测值（`wc -l` 口径）；合入新任务包后若某文件膨胀 >200 行，顺手更新对应行。

---

## 一、任务类型 → 最小读取入口（按需选择，非全文必读清单）

| 当前任务类型 | 应读取的最小上下文入口 | 严禁默认读取的内容 |
| :--- | :--- | :--- |
| **接续开发进度 / 换窗交接 / 查待办** | `NOW.md`（全文，≤60 行） | 禁读 `docs/archive/*`、禁通读 `AGENTS.md` |
| **修改采集 / 解算 / 导出 / 内存探针** | `AGENTS.md` §1（开发铁律）+ §2.2–2.3（采集解算契约）+ §4.1（冻结契约） | 禁读 `src/gui/*`、禁读 `output/sessions/*` |
| **修改 egui 界面 / 图表 / 双模回放** | `AGENTS.md` §1.1–1.5 + §2.4–2.6（页面、Bento 定高、SensLab 双层隔离） | 禁读 `src/process/*`、禁通读 `app.rs` / `pages.rs` |
| **修改 AI Coach 脚本（`ac_brief.py` / `recorder.py`）** | `assets/ai_coach_template/AGENTS.md` + `DATA_SCHEMA.md` | 禁读 Rust `src/process/*` 与 `src/gui/*` |
| **执行练枪对局复盘（担任 AI 教练）** | `output/ai coach/CLAUDE.md` → `state/coach_state.json` → `coaching_log.md`（**仅末尾 40–50 行**） | 禁通读全部历史 JSON、禁读 Rust 源码 |
| **追溯历史 Bug / 为什么不用某方案** | 先 `grep` `docs/archive/AGENTS_history_2026-11.md` 或 `.workbuddy/memory/archive/*.md` | 无冲突时不主动读取任何归档文件 |
| **查验收结论 / 历史蒸馏规范** | `docs/TASK_J_ACCEPTANCE.md`、`docs/DISTILLATION_SOP.md` | 不必读取源码 |

---

## 二、五层架构源码地图与大文件检索指南

### Layer 0 —— 跨模块冻结契约与入口
- `src/types.rs` (742 行) `[先查 struct 名]`：`BotSnapshot`、`WorldFrameSnapshot`、`OfficialPerfSummary`、`AiCoachSessionReport`、`SessionReplayData`、`ReplayMapBox`。**铁律：新增字段必加 `#[serde(default)]`**。
- `src/main.rs` (2521 行) `[⚠️大文件: 禁通读]`：守护进程主循环、`CompletedRoundFrames`、`select_round_index_for_perf`（时间窗配对）、`trim_frames_to_actual_round`（赛前/尾帧裁剪）、`save_session_report_json`。
- `src/replay_recorder.rs` (1100 行) `[⚠️大文件: 禁通读]`：导出期 125Hz 确定性抽取、`UidAllocator`、零阶保持增量 `moved_deltas`、`build_replay_json_with_target_duration`。
- `src/lib.rs` (11 行)：crate 根，模块导出。

### Layer 1 —— UE4.26 进程挂载与只读反射（`src/process/` + `src/bin/`）
- `src/process/attach.rs` (163 行)：`OpenProcess(PROCESS_VM_READ)` 与 `ReadProcessMemory` 封装。
- `src/process/scanner.rs` (267 行)：`.text` 段 AOB 扫描（`GWorld` / `GNames` / `GUObjectArray`）及离线 PE 边界保护。
- `src/process/ue4_reflection.rs` (516 行)：`FNamePool` 解码、`UStruct` 属性链遍历与 `offsets_cache.json`。
- `src/bin/dump_inspector.rs` (319 行)：命令行实机内存诊断（`--once` 500Hz 基准、`--dump-sdk`）。

### Layer 2 —— 500Hz 内存采样、RawInput 与官方 `.perf` 对账（`src/collector/`）
- `src/collector/memory_sampler.rs` (1565 行) `[⚠️禁通读]`：500Hz 采样、`resolve_bot_collider_geometry`（Sphere/Capsule/Box 识别）、50ms 开局快扫。
- `src/collector/perf_watcher.rs` (1487 行) `[⚠️禁通读]`：`.perf` 与 `Stats.csv` 解析、`parse_hms_to_sec_of_day`（实际墙钟 vs 场景预算）。
- `src/collector/sce_map_loader.rs` (327 行)：`.sce` `[Map Data]` brush AABB 解析（3D 回放靶室背景几何）。
- `src/collector/sensitivity.rs` (1097 行) `[⚠️禁通读]`：KovaaK's 灵敏度只读解析与 21 款游戏 `SensScale` 换算。
- `src/collector/raw_input.rs` (192 行) / `ring_buffer.rs` (61 行)：1000Hz 鼠标增量消息泵与 60,000 帧环形缓冲。

### Layer 3 & 4 —— 3D 靶面投影、6 维解算与报告导出（`src/math/` + `src/analytics/` + `src/exporter/`）
- `src/math/projection_3d.rs` (527 行)：视射线到局部正交靶面 `(u,v)` 投影、`compute_shape_normalized_radius`。
- `src/math/kinematics.rs` (328 行) / `submovement.rs` (299 行)：Savitzky-Golay 求导、LDLJ、8–25Hz FFT 震颤、Meyer 子运动拆解。
- `src/analytics/`：`tracking_analyzer.rs` (611)、`heatmap.rs` (363)、`reaction_analyzer.rs` (258)、`flick_analyzer.rs` (406)、`switching_analyzer.rs` (189)、`smoothness_analyzer.rs` (179)。
- `src/exporter/ai_coach_schema.rs` (1694 行) `[⚠️禁通读]`：`analyze_session` 总入口、`detect_beam_tracking_session`（双签名光束判定）、开局盲窗基线补偿、`infer_primary_geometry_from_frames`。

### Layer 5 —— `eframe`/`egui` 桌面客户端（`src/gui/`）
- `src/gui/app.rs` (8638 行) `[🚨超大文件: 严禁通读]`：主窗口壳层、导航栏、History 侧栏、`render_session_comparison_bar`、`render_global_kpi_ribbon`（7 卡 KPI 含准心移速与对局对比差值）、`render_head_to_head_comparison_panel`、`render_settings_page`。检索词：`KovaaksCoachApp`、`render_global_kpi_ribbon`。
- `src/gui/pages.rs` (4079 行) `[🚨严禁通读]`：`render_overview_page`（Bento 仪表盘、`bento_card` 定高契约、UTC 训练日历）、`render_rating_page`（应用内六维评分）。
- `src/gui/sens_lab.rs` (3311 行) `[🚨严禁通读]`：SensLab 页面、`cluster_runs_into_buckets`、二次回归、`build_objective_ai_sensitivity_packet`。
- `src/gui/coach_export.rs` (5486 行) `[🚨严禁通读]`：AI 教练模态弹窗、一键导出、`coach_state.json` 徽章同步。
- `src/gui/data.rs` (3213 行) `[⚠️禁通读]`：会话加载缓存、`aggregate_same_scenario_reports`、`resolve_crosshair_angular_speed_deg_s`（三层准心移速解析）、`find_same_scenario_pb_entry`（同项目 PB 定位）、光束两层判定、旧存档自愈。
- `src/gui/tabs/`（History 页 7 个 Tab，顺序：`热力图 & 空间` → `八方向雷达` → `反应 & 动力学` → `平滑 & 疲劳` → `逐发时序` → `历史进化` → `回放`）：
  - `heatmap.rs` (1752) `[⚠️禁通读]` + `src/gui/aimlabs_heatmap.rs` (1020) `[⚠️禁通读]`：经典五环热力图 + Aimlabs 珠光 3D 靶面（P98/P95 稳健归一化）。
  - `polar8way.rs` (1389) `[⚠️禁通读]`、`progression.rs` (746)、`timeline.rs` (707)、`reaction_fitts.rs` (700)、`mechanics.rs` (617)。
  - `src/gui/replay_panel.rs` (4225) `[⚠️禁通读]` + `replay_math.rs` (1981)：Tab 7 3D 回放 / RefleK's 2D 轨迹（含右下角可拖动靶面微距悬浮窗）与双局并排同步回放对比（标签栏最后一页）。
- 其他 GUI 模块：`comparison_insights.rs`（对局预设对比结论）、`local_insights.rs` (1959) `[⚠️禁通读]`、`widgets.rs` (2193)、`updater.rs` (1086)、`settings.rs` (1049，`AppSettings` 与 `scaffold_ai_coach_workspace`)、`glossary.rs` (138)、`html_report.rs` (576)、`theme.rs` (126)、`i18n.rs` (20，`tr(lang, 中文, English)` 中文在前)。

### v1.3.4 复盘入口

- 点击空枪、盲拉角与视野网格分别见 `classify_timing`、`sensor_angles` 与 `build_fov_grid`。跟枪重捕和水平折返见 `analyze_tracking_segments`。
- `src/gui/review_charts.rs`（456 行）绘制空枪比例、跟枪位置与 5×3 视野分区。历史页的 `render_history_top_verdict_banner` 与评分页共享应用内诊断。
- `src/gui/replay_math.rs` 的 `ReplayPerformance` 生成五秒窗口曲线，`shot_time_ms` 对齐截短回放。灵敏度页的 `render_sensor_calibration` 绘制双向偏角与横纵轴对照。

### AI Coach Python 模板与 MCP 服务（`assets/ai_coach_template/` → 同步至 `output/ai coach/`）
- `ac_brief.py` (2778 行) `[🚨超大文件: 严禁通读]`：全源运动学简报生成器（`--new` / `--exported` / `--sync-memory` / `--sens-audit` / `--mark-analyzed`）。**修改后必须同步两处**。
- `kinematics.py` (1205) `[⚠️禁通读]`、`recorder.py` (1137，含 `MemorySyncScheduler`)、`perf_parser.py` (617)、`sources.py` (592)、`sce_parser.py` (281)。
- `kovaaks_mcp_server.py` (576 行)：stdio MCP 服务（`read_telemetry_data` / `read_project_source`，路径限制在项目根目录内）。

---

## 三、文档与状态文件分工（静态宪法 / 动态进度 / 历史归档）

| 文件 | 定位 | 何时读 |
| :--- | :--- | :--- |
| `AGENTS.md` | 项目长期宪法（铁律 + 架构契约 + 冻结接口） | 改代码前按任务查对应小节 |
| `PROJECT_INDEX.md` | 本文件，路由入口 | 新窗口第一读 |
| `NOW.md` | 当前分支状态、门禁基线、待验收项（≤60 行） | 仅接续进度 / 换窗交接 |
| `docs/DISTILLATION_SOP.md` | 两阶段历史蒸馏标准作业流 | 每 3–4 个任务包或每两周 |
| `docs/TASK_J_ACCEPTANCE.md` | Task J 验收记录 | 查历史验收 |
| `docs/archive/AGENTS_history_2026-11.md` | 任务包 G/I/J 及更早封板日志 | 仅追溯 / 回归排障 |

---

## 四、常用命令与门禁（详见 `AGENTS.md` §1.4 / §2.7）

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo test
cargo build --release --bin kovaaks-telemetry
cargo build --release --bin dump-inspector
```
需要覆盖更新 `target\release` 时，若 GUI 正在运行，可直接 `Stop-Process -Name kovaaks-telemetry -Force -ErrorAction SilentlyContinue` 关闭后再构建；仅做临时门禁验证时也可用 `CARGO_TARGET_DIR=target\gate-release`。
