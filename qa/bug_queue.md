# QA 缺陷队列（`qa/bug_queue.md`）

> 用途：QA 底座撞出的**真实业务缺陷**唯一登记处。本阶段（QA 基建）**只登记、不修业务代码**。
> 修复 Agent 接手后：把状态改为 `FIXED` 并在「修复说明」中写明修复提交与回归证据；判定为非缺陷则改 `REJECTED` 并写明理由。
>
> 状态枚举：`CONFIRMED`（已复现、待修复）/ `FIXED`（已修复且门禁回归通过）/ `REJECTED`（非缺陷或口径约定，附理由）。
> 严重级别：`P0`（数据失真 / 崩溃 / 不可恢复损坏）、`P1`（指标误导 / 静默降级）、`P2`（体验 / 边角）。

---

## 0. 登记规范（每条必须写全 7 个字段）

| 字段 | 要求 |
| :--- | :--- |
| **Bug ID** | `QA-BUG-xxx`，按登记顺序递增，永不复用 |
| **严重级别** | `P0` / `P1` / `P2` |
| **状态** | `CONFIRMED` / `FIXED` / `REJECTED` |
| **触发入口** | 真实数据入口（文件 / 函数 / 命令），写清路径与调用链 |
| **复现测试命令** | 必须是一条**可直接粘贴执行**的命令（优先 `cargo test --test <文件> <用例名> -- --ignored`） |
| **真实报错日志** | 原样粘贴终端输出 / 断言失败文本，**禁止改写或美化** |
| **预期行为** | 用不变量语言描述「正确系统应当满足什么」，不描述实现 |

补充字段（可选）：**修复说明**、**关联模式**（指向 `qa/BUG_PATTERNS.md` 的模式编号）、**首次发现时间**。

---

## 1. 缺陷登记表（速览）

| Bug ID | 级别 | 状态 | 一句话摘要 | 触发入口 |
| :--- | :--- | :--- | :--- | :--- |
| QA-BUG-001 | P1 | FIXED | 创意工坊 `.sce` 在生产查找入口下永远命中不到（steamapps 层级推导错位），186 个场景回放几何静默降级 | `src/collector/sce_map_loader.rs::find_sce_file` |
| QA-BUG-002 | P2 | FIXED | 非 UTF-8（带 8 字节二进制头）的 `.sce` 被 `read_to_string` 静默丢弃几何 | `src/collector/sce_map_loader.rs::load_scenario_map_boxes` |
| QA-BUG-003 | P2 | FIXED | 新版 JSON 格式 `[Map Data]` 未被解析器支持，112/215 真实场景静默产出空几何（改为显式 `UnsupportedFormat` 诊断） | `src/collector/sce_map_loader.rs::parse_sce_map_boxes` |
| QA-BUG-004 | P1 | FIXED | 未匹配官方成绩时，`>16` 靶槽位更替被 `detect_kills` 当作击杀，零开火局产生 304 个伪击杀与伪 TTK | `src/analytics/switching_analyzer.rs::detect_kills` |
| QA-BUG-005 | P1 | FIXED | `detect_beam_tracking_session` 签名一/二无连续性守卫，≥40 发/秒 burst + 秒级停火被误判为连续光束，逐发数据被清空 | `src/exporter/ai_coach_schema.rs::detect_beam_tracking_session` |
| QA-BUG-006 | P1 | FIXED | `.sce` 顶点单位未乘头部 `MapScale`，回放 3D 靶室几何整体错位 N 倍（本轮修复中交叉验证发现） | `src/collector/sce_map_loader.rs::parse_sce_map_boxes` |
| QA-BUG-007 | P2 | FIXED | 新版 JSON `[Map Data]` 缺少回放背景几何（已支持常用静态对象） | `src/collector/sce_map_loader.rs::parse_sce_map_boxes` |
| QA-BUG-008 | P0 | FIXED | Overview / Rating 自定义日期输入非 ASCII 文本按字节切片 panic | `src/gui/pages/mod.rs::parse_ymd_days` |
| QA-BUG-009 | P0 | FIXED | History 自定义时间范围输入非 ASCII 文本按字节切片 panic | `src/gui/data.rs::parse_valid_day_str` |
| QA-BUG-010 | P0 | FIXED | 托盘右键菜单期间 WM_TIMER 重入 `tray_wnd_proc` 触发 RefCell 重借 panic → 进程 abort | `src/gui/tray.rs::tray_wnd_proc` |
| QA-BUG-011 | P1 | FIXED | 仿射/指数游戏的合法 0 灵敏度被当作「未设置」哨兵，手动配置回退/丢失 | `src/gui/settings.rs::resolve_effective_sensitivity_meta` |
| QA-BUG-012 | P1 | FIXED | SensLab 换算失败仍落盘新比例并保留旧 `horizontal_sens`，全局 meta 错配 | `src/gui/app.rs::apply_sens_profile_from_lab` |
| QA-BUG-013 | P1 | FIXED | `probe_live_ini_cm360` 忽略 `settings.fov_deg`，auto 模式导出 `cm_per_360` 错算 | `src/main.rs::probe_live_ini_cm360` |
| QA-BUG-014 | P2 | FIXED | 自动读取/换游戏目录切到 FOV 联动比例后 `fov_input` 不刷新，显示与生效换算不一致 | `src/gui/app.rs::refresh_detected_sensitivity` |
| QA-BUG-015 | P2 | FIXED | >160s 回放环形截断把末帧存活/位移状态烘焙到新队首，保留窗口起点失真 | `src/replay_recorder.rs::push_replay_frame` |
| QA-BUG-016 | P2 | FIXED | CSV-only >300s 长局 `timestamp_utc` 回推跨度被 300s 上限钳制，起点偏晚 | `src/collector/perf_watcher.rs::parse_stats_csv_standalone` |
| QA-BUG-017 | P2 | FIXED | `persist_noclobber` 的 `Unsupported` 回退分支在 Windows exFAT/FAT32 不可达，非 NTFS 保存目录导出必失败 | `src/temp_util.rs::persist_noclobber` |
| QA-BUG-018 | P2 | FIXED | ProgressionTab 仅 1 局时把本局自身当作历史均值/PB，标题「历史 1 局」误导 | `src/gui/tabs/progression.rs::ui` |
| QA-BUG-019 | P2 | FIXED | ProgressionTab 先 `take(max_history_runs)` 再定位当前局，较早的当前选中局被截断无高亮 | `src/gui/tabs/progression.rs::ui` |
| QA-BUG-020 | P2 | FIXED | Trace2D 选中击杀区间循环未被事件跳转清除，跳转后播放头被拉回选中击杀 | `src/gui/replay_panel.rs::jump_to_event` |
| QA-BUG-021 | P2 | FIXED | 双局并排回放 900×760@1.35x 页眉左右文本重叠（FPV HUD 左上读数与场景名亦重叠、底部图例被裁） | `src/gui/replay_panel.rs::paint_replay_pane_header` |
| QA-BUG-022 | P2 | FIXED | 应用字体链缺字 `▾`/`▸`/`✓` 仍直接写入 UI 文本（侧栏日期筛选、review_charts 折叠按钮等） | `src/gui/app.rs:5691 / src/gui/review_charts.rs:1034` |
| QA-BUG-023 | P2 | FIXED | MCP `read_telemetry_data` 经 `replay_file` 字段路径穿越读取项目根外文件 | `kovaaks_mcp_server.py::_replay_summary` |
| QA-BUG-024 | P2 | FIXED | MCP 八方向最弱/最强扇区把 `0.0%` 在靶率当缺失（`or 100.0`），真实对局输出错误扇区 | `kovaaks_mcp_server.py::_directional_8way_summary` |
| QA-BUG-025 | P2 | FIXED | 损坏/截断的 `.krun.gz` 未捕获异常，`ac_brief.py` 所有命令及自动同步整体崩溃 | `assets/ai_coach_template/sources.py:_scan_native_runs` |
| QA-BUG-026 | P2 | FIXED | refleks 路径的截断 `.perf` 未捕获异常，简报生成崩溃 | `assets/ai_coach_template/perf_parser.py::parse_refleks_file` |
| QA-BUG-027 | P2 | FIXED | MCP `read_project_source` 先整文件读入再切片，2MB 上限被绕过（大二进制整份进内存） | `kovaaks_mcp_server.py::_is_binary` |
| QA-BUG-028 | P2 | FIXED | `qa/sce_census.py` 传相对 `--json-out/--md-out` 时 `os.makedirs('')` 崩溃 | `qa/sce_census.py::write_reports` |
| QA-BUG-029 | P1 | FIXED | 非有限相机/目标坐标 + 开火帧导致 `lock_intended_target` 空切片越界 panic，导出/回放构建崩溃 | `src/math/projection_3d.rs:360` |
| QA-BUG-030 | P2 | FIXED | MCP `read_telemetry_data` 对脏字段/脏侧车未捕获异常，且 `duration_ms` 过大时 2s 窗口循环无上界挂死 | `kovaaks_mcp_server.py::_build_replay_ai_digest_py` |
| QA-BUG-031 | P1 | FIXED | 外部 `coach_state.json` 的 `active_prescription.created_at` 非 ASCII 本地化日期触发字节切片 panic | `src/gui/coach_export.rs::evaluate_prescription_progress` |
| QA-BUG-032 | P2 | FIXED | 六维全低分仍产出「表现突出」亮点（亮点/短板门禁首项恒通过，中性兜底不可达） | `src/gui/local_insights.rs:637-640 / 1668-1671` |
| QA-BUG-033 | P2 | FIXED | 全程稳定维度 `acc_drift` 为 `[-1,0)` 时显示非法符号 `+-0.5%` | `src/gui/local_insights.rs:521-524` |
| QA-BUG-034 | P2 | FIXED | 官方 0 击杀非光束局疲劳分段 `avg_ttk_ms` 仍由启发式伪击杀派生（overall TTK 已归零但派生字段泄漏） | `src/exporter/ai_coach_schema.rs:785-787` |
| QA-BUG-035 | P2 | FIXED | 180° 反向开火投影落到靶心 `r_norm≈0`，热力图计为 100% bullseye | `src/math/projection_3d.rs:210-223` |
| QA-BUG-036 | P2 | FIXED | 光束疲劳分段跨段计数器差归属错误，`acc_pct` 可达 101%（越界 >100%） | `src/analytics/reaction_analyzer.rs:192-243` |
| QA-BUG-037 | P2 | FIXED | 半透明填充大量误用 `Color32::from_rgba_unmultiplied`（线性预乘偏实），违背 AGENTS §1.8.9（存量 52 处/48 处非黑） | `src/gui/pages/overview.rs:1751` 等 |

---

## 2. 缺陷详情

### QA-BUG-001 —— 创意工坊 `.sce` 在生产查找入口下永远命中不到

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：`src/collector/sce_map_loader.rs::find_sce_file` ← `load_scenario_map_boxes` ← `src/gui/app.rs:1473` / `src/gui/app.rs:1522`（回放 3D 靶室背景几何）。数据来源：本机 `%STEAM_LIBRARY%\steamapps\workshop\content\824270\<item_id>\*.sce`（186 个）。
- **根因（只读分析，未改代码）**：`detect_kovaaks_game_dir()`（`perf_watcher.rs::check_fps_aim_trainer_dir`）返回的是**内层数据根** `...\steamapps\common\FPSAimTrainer\FPSAimTrainer`；而 `find_sce_file` 用 `game_dir.parent().and_then(|p| p.parent())` 推导 `steamapps`，得到 `...\steamapps\common`，于是创意工坊搜索根被错算为 `...\steamapps\common\workshop\content\824270`（不存在）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_workshop_scenarios_must_be_reachable_by_production_lookup -- --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `qa/logs/known_bug_probes_sce.txt`）：

  ```
  thread 'sce_workshop_scenarios_must_be_reachable_by_production_lookup' (54240) panicked at tests\sce_bulk_parse_test.rs:456:5:
  共 82 个创意工坊场景在生产查找入口下返回 0 个包围盒（前 10 个）：
  Tile Frenzy  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1352676992\Tile Frenzy.sce)
  Tile Frenzy Mini  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1521448699\Tile Frenzy Mini.sce)
  Ascended Tracking 90 Small  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1563028985\Ascended Tracking 90 Small.sce)
  Ascended Tracking v3  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1589530283\Ascended Tracking v3.sce)
  Pokeball Frenzy Auto Small  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1614233702\Pokeball Frenzy Auto Small.sce)
  Tile Frenzy 180 Strafing 200 Percent Tracking  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1622704051\Tile Frenzy 180 Strafing 200 Percent Tracking.sce)
  Jumbo 1wall6targets TE  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1644785403\Jumbo 1wall6targets TE.sce)
  1w2ts reload  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1779358976\1w2ts reload.sce)
  fuglaaPressure  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1836716316\fuglaaPressure.sce)
  Close LS Easy Dodge  (%STEAM_LIBRARY%\steamapps\workshop\content\824270\1845089024\Close LS Easy Dodge.sce)
  test sce_workshop_scenarios_must_be_reachable_by_production_lookup ... FAILED
  ```

  > 探针只统计「含 `[Map Data]` 且含 `vertices` 关键字」的工坊文件（82 个），以排除 QA-BUG-003 的格式差异干扰。
- **预期行为**：本机已安装、且含可解析 `[Map Data]` 的创意工坊场景，必须能被 `load_scenario_map_boxes` 命中并产出包围盒；**不得**在没有任何诊断信号的情况下静默降级为自适应靶室。
- **影响面**：本机 215 个 `.sce` 中 186 个来自创意工坊（86.5%），即绝大多数对局的回放 3D 靶室背景当前都是自适应兜底。
- **关联模式**：BUG-PATTERN-06（解析失败静默跳过）
- **首次发现**：2026-12-09（QA 基建第 3 项 · `.sce` 批量扫雷）
- **修复说明**：
  - **根因**：`find_sce_file` 用固定的 `game_dir.parent().parent()` 推导 `steamapps`，而 `detect_kovaaks_game_dir()` 返回的是内层数据根，层级少算一层，创意工坊根被错算到不存在的 `...\steamapps\common\workshop\content\824270`。
  - **修改文件**：`src/collector/sce_map_loader.rs`（新增 `find_workshop_root()`：对 `game_dir.ancestors()` 最多回溯 8 层，按「目录真实存在」判定 `<steamapps>/workshop/content/824270`；兼容内层根 / 外层根 / `KOVAAKS_GAME_DIR` 自定义路径）。
  - **回归测试**：`tests/sce_bulk_parse_test.rs::sce_workshop_scenarios_must_be_reachable_by_production_lookup`（已移除 `#[ignore]`，常驻执行）；单元测试 `src/collector/sce_map_loader.rs::tests::test_find_workshop_root_walks_up_to_steamapps`。
  - **修复后实测**：本机 186 个工坊 `.sce` 全部可被生产查找入口命中（`[SCE] production_local_checked=21`；`sce_workshop_scenarios_must_be_reachable_by_production_lookup ... ok`）。

### QA-BUG-002 —— 非 UTF-8 `.sce`（带 8 字节二进制头）被静默丢弃几何

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/collector/sce_map_loader.rs::load_scenario_map_boxes`（`std::fs::read_to_string(path).ok()` → `unwrap_or_default()`）。数据来源：本机 3 个带二进制头的工坊 `.sce`：`uv VBR Micro 2ts.sce`、`1w2ts Pasu Perfected Goated.sce`、`eth 1w4tes Micro.sce`（头部 `e6 ac 5b f5 01 00 00 00` + 长度，其后为正常文本）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_non_utf8_scenario_must_not_silently_lose_geometry -- --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  thread 'sce_non_utf8_scenario_must_not_silently_lose_geometry' (39520) panicked at tests\sce_bulk_parse_test.rs:528:5:
  共 1 个非 UTF-8 场景在生产路径下丢失几何：
  uv VBR Micro 2ts  (lossy 可解析 81 个包围盒，生产路径返回 0)
  test sce_non_utf8_scenario_must_not_silently_lose_geometry ... FAILED
  ```

- **预期行为**：对非 UTF-8 编码的真实场景文件，解析器应按字节 / lossy 方式读取并产出几何；若确实无法解析，也必须显式标记「几何不可用」，**不得**静默返回空 `Vec`。
- **关联模式**：BUG-PATTERN-06（解析失败静默跳过）
- **首次发现**：2026-12-09（QA 基建第 3 项）
- **修复说明**：
  - **根因**：`load_scenario_map_boxes` 用 `std::fs::read_to_string(path).ok()` 读文件，非 UTF-8 直接 `Err`，被 `.ok()` 吞掉后 `unwrap_or_default()` 返回空 `Vec`，与「解析成功但无几何」完全无法区分。
  - **修改文件**：`src/collector/sce_map_loader.rs`（新增 `read_sce_text()`：`std::fs::read` + `String::from_utf8_lossy`）。
  - **回归测试**：`tests/sce_bulk_parse_test.rs::sce_non_utf8_scenario_must_not_silently_lose_geometry`（已移除 `#[ignore]`）；单元测试 `src/collector/sce_map_loader.rs::tests::test_read_sce_text_tolerates_binary_header`（使用真实工坊文件的 12 字节二进制头结构）。
  - **修复后实测**：`uv VBR Micro 2ts` 生产路径与 lossy 参考解析一致，不再丢失几何。

### QA-BUG-003 —— 新版 JSON 格式 `[Map Data]` 未被解析器支持，112/215 真实场景静默产出空几何

- **严重级别**：P2
- **状态**：FIXED（按「显式诊断信号」路径收敛；几何解析见 QA-BUG-007）
- **触发入口**：`src/collector/sce_map_loader.rs::parse_sce_map_boxes`（只识别旧版 `brush` / `vertices` / `faces` 文本结构）。数据来源：本机 104 个工坊 `.sce` 的 `[Map Data]` 为 JSON（顶层键 `materialSets` / `objects` / `version`，`objects[].location|rotation|scale|mesh|type`，**无 `vertices` 行**）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_all_map_data_files_must_not_silently_degrade -- --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  thread 'sce_all_map_data_files_must_yield_geometry' (52424) panicked at tests\sce_bulk_parse_test.rs:487:5:
  共 215 个含 `[Map Data]` 的真实场景中有 112 个解析出 0 个包围盒（前 10 个）：
  Piano Tiles I 50% SLOW.sce
  Surge Tags Training Clicking.sce
  Clicking Bounce.sce
  Clicking Dodgy.sce
  ...
  test sce_all_map_data_files_must_yield_geometry ... FAILED
  ```

- **预期行为**：含 `[Map Data]` 段的真实场景必须产出几何（或显式给出「该格式不支持 / 几何降级」的诊断信号），**不得**静默返回空 `Vec` 让回放背景无声退化为自适应靶室。
- **备注（修复后复核）**：112 个文件**全部**是新版 JSON `[Map Data]`（`map_data_is_json` 实测 `json_files=112`）；队列原备注中的「8 个 `[Map Data]` 内无可用 `vertices`」经复核同样是 JSON 格式文件（`1w2ts Pasu Perfected Goated.sce` / `eth 1w4tes Micro.sce`）。旧版 legacy 文件 103 个，修复后全部 `Parsed`。
- **关联模式**：BUG-PATTERN-06（解析失败静默跳过）
- **首次发现**：2026-12-09（QA 基建第 3 项）
- **修复说明**：
  - **根因**：`parse_sce_map_boxes` 只识别旧版 `brush` / `vertices` / `faces` 文本结构；JSON 段被静默跳过并返回空 `Vec`，调用方与「解析成功但无几何」「找不到文件」完全无法区分。
  - **处置口径（走队列预期行为中「显式给出格式不支持 / 几何降级诊断信号」分支）**：新增 `ScenarioMapStatus { Parsed, UnsupportedFormat, Empty, NotFound }` 与 `load_scenario_map()`（单次扫盘 + 统一缓存，返回 `ScenarioMapLoad { boxes, status }`），JSON `[Map Data]` 显式报告 `UnsupportedFormat`，**不再静默降级**。
  - **为什么不直接产出 JSON 几何**：`objects[].rotation` 三分量语义（绕 Z 的 yaw 还是绕 X 的 roll）与各 `mesh` 基尺寸缺乏引擎侧规范；用 5 种旋转约定对真实遥测做「靶标 / 相机嵌入实体 brush」判别结果相近（1–2 个），不具判别力；双格式同名地图 `boxer1spnobounds`（`.map` 10 brush vs `.json` 10 brush、尺寸集合完全对应）**位置集合 0 匹配**，说明两者是不同修订版，无法反推。强行产出几何会得到比自适应兜底更误导的错误房间几何，故保留为待人工 / 引擎侧确认的后续项（**已单独登记为 QA-BUG-007**）。
  - **修改文件**：`src/collector/sce_map_loader.rs`（新增 `classify_map_data()` / `MapDataFormat` / `ScenarioMapStatus` / `ScenarioMapLoad` / `load_scenario_map()`；`load_scenario_map_boxes()` / `probe_scenario_map_status()` 收敛为薄包装）；`src/gui/replay_math.rs`（`ReplaySequence::map_status` + `set_map_load()` + `map_is_degraded()`）；`src/gui/app.rs`（两处回放加载入口统一走 `apply_scenario_map_to_sequence()`）；`src/gui/replay_panel.rs`（`scenario_map_degradation_hint()` 显式提示）；`tests/sce_bulk_parse_test.rs`。
  - **回归测试**：`tests/sce_bulk_parse_test.rs::sce_all_map_data_files_must_not_silently_degrade`（改走**生产入口** `load_scenario_map`，并断言几何与状态自洽、薄包装结论一致）；端到端回归 `src/gui/app.rs::tests::test_apply_scenario_map_exposes_status_end_to_end`（`app.rs` → `ReplaySequence` → 回放页降级标记）；单元测试 `src/collector/sce_map_loader.rs::tests::{test_classify_map_data_detects_json_and_legacy, test_load_scenario_map_reports_status_through_shared_cache}`。
  - **原探针不删除、不弱化**：`sce_all_map_data_files_must_yield_geometry` 已按 §3 约定原样恢复并挂 `#[ignore = "QA-BUG-007：..."]`，见 QA-BUG-007。
  - **修复后实测**：`[SCE] no_silent_degrade: parsed=103 unsupported=112 json_files=112`。

### QA-BUG-004 —— 未匹配官方成绩时，>16 靶槽位更替被误判为击杀（零开火局 304 个伪击杀 + 伪 TTK）

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：`src/analytics/switching_analyzer.rs::detect_kills` ← `src/exporter/ai_coach_schema.rs::analyze_session`（`perf_file_matched == false && official_shots_fired == 0` 时回退启发式击杀数）。合成语料：`tests/seed_mutation_stress_test.rs::stress_d_slot_churn_beyond_16_targets_must_not_fake_kills`（16 槽位、每 500 ms 整体换一批 Actor、**全程 0 开火 / 0 命中 / 从未按开火键**、10 秒）。
- **根因（只读分析，未改代码）**：`MAX_TRACKED_BOTS = 16`，采样层每帧只保留前 16 个槽位；密集场景中 Actor 在槽位间更替，`detect_kills` 在下一帧找不到 `prev_bot` 时走「目标消失 = 击杀」分支，**不校验该消失是否由玩家射击造成**（射击数 / 命中数全程为 0）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test seed_mutation_stress_test stress_d_slot_churn_beyond_16_targets_must_not_fake_kills -- --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `qa/logs/known_bug_probes_stress.txt`）：

  ```
  [QA-BUG-004 证据] 零开火 10s、16 槽位每 500ms 换一批 Actor → kills_total=304 avg_ttk_ms=31.25 accuracy_pct=0 shot_events=0 perf_matched=false

  thread 'stress_d_slot_churn_beyond_16_targets_must_not_fake_kills' (43444) panicked at tests\seed_mutation_stress_test.rs:744:5:
  assertion `left == right` failed: [d/槽位搅动] 零开火局产生 304 个击杀（伪击杀）：目标消失 / 血量归零被当成了玩家击杀
    left: 304
   right: 0
  test stress_d_slot_churn_beyond_16_targets_must_not_fake_kills ... FAILED
  ```

- **预期行为**：
  1. **零开火局不得产生任何击杀**：当帧窗内 `shots_fired_total` 无增量且从未出现 `lmb_pressed` 时，`kills_total` 必须为 0；
  2. 由「目标消失 / 血量归零」推出的击杀，必须能被**射击事件**因果支撑（例如同窗口内存在命中增量），否则不得计入；
  3. 0 击杀局三项 TTK 必须为 `0.0`（当前 304 个伪击杀带出 `avg_ttk_ms = 31.25` 的伪 TTK）。
- **影响面**：任何 `.perf` 未匹配的对局（匹配失败 / 离线回填 / 旧存档）在密集多靶场景下会凭空产生数百击杀，直接污染六维评分、AI Coach 导出与 TTK / 转火分析。
- **关联模式**：BUG-PATTERN-14（启发式回退缺少因果前置条件）
- **首次发现**：2026-12-09（QA 基建第 4 项 · 离线对局压测机）
- **修复说明**：
  - **根因**：`detect_kills` 把「下一帧找不到 `prev_bot`」直接判为击杀（`None => (true, !has_capture_gap)`），**完全不校验该消失是否由玩家射击造成**；`analyze_session` 在未匹配官方成绩时又回退到 `kills.len()`，于是槽位换批 / 回合重置 / 场景切换都能凭空产生击杀。
  - **修改文件**：`src/analytics/switching_analyzer.rs`（新增 `KILL_EVIDENCE_WINDOW_MS = 250.0`、`collect_shot_evidence_times()`、`has_shot_evidence()`；击杀必须满足「判定帧前 250 ms（跨采集缺口时向前扩展到上一帧）内存在开火 / 命中 / 伤害计数正增量或左键按下」，否则不产生击杀事件）。
  - **连带口径**：`src/replay_recorder.rs` 复用 `detect_kills`，回放击杀标记口径同步收紧；既有单测 `detect_kills_ignores_respawn_jump_across_capture_gap_and_records_final_kill_once` 的夹具补上开火计数增量（**断言未弱化**）。
  - **回归测试**：`tests/seed_mutation_stress_test.rs::stress_d_slot_churn_beyond_16_targets_must_not_fake_kills`（已移除 `#[ignore]`）；新增单元测试 `src/analytics/switching_analyzer.rs::tests::{detect_kills_requires_shot_evidence, detect_kills_accepts_kill_backed_by_shot_evidence, detect_kills_accepts_kill_backed_by_counter_delta}`。
  - **修复后实测**：`[QA-BUG-004 证据] 零开火 10s、16 槽位每 500ms 换一批 Actor → kills_total=0 avg_ttk_ms=0 accuracy_pct=0 shot_events=0 perf_matched=false`；真实光束 / 点击对局与 `test_zero_official_kills_suppresses_heuristic_false_kills` 对照组仍按预期产出击杀。

### QA-BUG-005 —— 高频 burst + 秒级停火被误判为连续光束，逐发数据被不可恢复清空

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：`src/exporter/ai_coach_schema.rs::detect_beam_tracking_session`（签名一「中位间隔 ≤ 25 ms」与签名二「中位 ≤ 45 ms + 批量写入」**均无连续性守卫**，命中即刻 `return true`）→ `analyze_session` 走光束口径（`shot_events` 置空、`flick_kinetics` / `reaction_time_funnel_ms` / `directional_anisotropy_8way` / `click_disturbance` 归零）。合成语料：`tests/seed_mutation_stress_test.rs::probe_high_freq_burst_with_pauses_must_not_be_beam`（6 段 × 20 发 20 ms burst，段间 3 秒停火）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test seed_mutation_stress_test probe_high_freq_burst_with_pauses_must_not_be_beam -- --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `qa/logs/known_bug_probes_stress.txt`）：

  ```
  [QA-BUG-005 证据] 6 段×20 发 20ms burst + 段间 3s 停火 → is_beam_tracking_session=true shot_events=0 kills_total=5 accuracy_pct=100 avg_ttk_ms=3400

  thread 'probe_high_freq_burst_with_pauses_must_not_be_beam' (51400) panicked at tests\seed_mutation_stress_test.rs:1247:5:
  6 段 20 发 20ms burst + 段间 3s 停火的离散点射被误判为连续光束：签名一（中位间隔 ≤ 25ms）缺少连续性守卫
  test probe_high_freq_burst_with_pauses_must_not_be_beam ... FAILED
  ```

- **预期行为**：
  1. 只有**全程连续**的高频射击才可判为连续光束；存在秒级停火断档（开火首尾跨度覆盖率 / 断档占比不满足连续性判据）时必须保留逐发口径；
  2. 判为光束会导致 `shot_events` 清空与四项逐发指标归零，属于**不可逆的数据销毁**，因此判定必须保守（宁可少判光束，不可误判光束）；
  3. 修复不得误伤真实光束 —— 守卫用例 `guard_continuous_high_freq_beam_must_still_be_beam`（连续 30 s、20 ms 节拍必须仍判光束）与本探针互为约束，必须同时通过。
- **影响面**：快速点射 / 高 CPS 连点 / 带换弹停顿的连发场景会被误判为光束，Shot Timeline、反应漏斗、8 方向各向异性、点击牵拉四类分析整页失效且无任何提示。
- **关联模式**：BUG-PATTERN-15（不可逆降级判据缺少保守性守卫）
- **首次发现**：2026-12-09（QA 基建第 4 项 · 离线对局压测机）
- **修复说明**：
  - **根因**：签名一（中位 ≤ 25 ms）与签名二（中位 ≤ 45 ms + 批量写入）命中即 `return true`，没有任何连续性守卫；离散点射只要拿到极小中位间隔就能整片清空逐发数据。
  - **修改文件**：`src/exporter/ai_coach_schema.rs`（抽出 `passes_beam_continuity_guard()`：覆盖率 ≥ 50% 且停火断档累计 ≤ 35%，断档阈值 `max(中位 × 8, 250 ms)`；三条签名统一叠加该守卫，签名三不再单独内联实现）。
  - **回归测试**：`tests/seed_mutation_stress_test.rs::probe_high_freq_burst_with_pauses_must_not_be_beam`（已移除 `#[ignore]`）与互为约束的 `guard_continuous_high_freq_beam_must_still_be_beam` 守卫、`tests/redteam_attack_test.rs`、`tests/redteam_mechanism_switch_test.rs`（8 用例）、`tests/redteam_timescale_test.rs` 全部保持通过。
  - **修复后实测**：`[QA-BUG-005 证据] 6 段×20 发 20ms burst + 段间 3s 停火 → is_beam_tracking_session=false shot_events=120 kills_total=5 accuracy_pct=100 avg_ttk_ms=3400`（逐发数据完整保留）；真实慢放光束会话 `real_slowmo_beam_timeline_must_still_be_detected_as_beam` 仍判为光束。

### QA-BUG-006 —— `.sce` 顶点单位未乘头部 `MapScale`，回放 3D 靶室几何整体错位 N 倍

- **严重级别**：P1
- **状态**：FIXED（本轮修复中交叉验证发现，超出原队列 5 条范围；同函数内一并修复）
- **触发入口**：`src/collector/sce_map_loader.rs::parse_sce_map_boxes`（顶点直接当作世界 cm 使用，未读取头部 `MapScale=`）。数据来源：本机 215 个 `.sce`（`MapScale` 实测值域 `0.99–10.0`，fixtures 为 `6.0 / 3.8125 / 4.0 / 10.0`）。
- **发现方式（真实遥测交叉验证）**：
  - `.sce` 内嵌 `[Map Data]` 的 brush 顶点与游戏 `FPSAimTrainer\maps\*.map` **逐字节几何一致**（`1wall 6targets small`：26 brush 全等），说明顶点是**地图单位**而非世界 cm；
  - 用真实回放侧车（`cam_origin_cm` / `cam_keys` / `target_catalog[].anchor_pos_cm` 均为世界 cm）验证：`1wall 6targets small`（`MapScale=4.0`）不缩放时 **0/98** 个遥测点落在房间 AABB 内，×`MapScale` 后 **98/98**；`Air Pure Easier No UFO`(6.0) 0/13→9/13；`PGTI Voltaic Easy 80%`(4.0) 0/2→1/2；`Air CELESTIAL No UFO Medium`(6.0) 1/3→3/3；`Tile Frenzy`(1.0) 19/20 不变（无回归）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_fixtures_must_apply_map_scale -- --nocapture
  ```

- **预期行为**：解析出的包围盒必须与遥测世界坐标同单位（世界 cm）；任何真实对局的相机 / 靶标坐标都应落在房间包围盒内。
- **影响面**：回放 3D 靶室背景整体错位 N 倍（`MapScale=4.0` 时房间小 4 倍、相机与靶标全部悬在房间外），直接影响回放页空间判读。
- **关联模式**：BUG-PATTERN-06（解析失败静默跳过）/ 单位口径缺失
- **首次发现**：2026-12-10（修复 QA-BUG-001/002 时的真实遥测交叉验证）
- **修复说明**：
  - **根因**：`parse_sce_map_boxes` 从未读取 `.sce` 头部 `MapScale=`，把地图单位顶点直接当作世界 cm。
  - **修改文件**：`src/collector/sce_map_loader.rs`（新增 `parse_map_scale()`：只扫 `[Map Data]` 之前的头部，非法 / 非有限 / 越界 `[0.05, 100.0]` 一律回退 `1.0`；`parse_vec3(line, scale)` 在坐标过滤前完成换算）。
  - **回归测试**：`tests/sce_bulk_parse_test.rs::sce_fixtures_must_apply_map_scale`（测试侧独立实现 `raw_brush_aabbs()` 抽取未过滤的原始 brush AABB，断言每个生产包围盒都能由原始顶点 × `MapScale` 得到，容差 `scale × 0.5 + 1 cm`）；单元测试 `src/collector/sce_map_loader.rs::tests::{test_parse_applies_map_scale_to_vertices, test_parse_ignores_invalid_map_scale}`。
  - **非空性复核**：对 103 个 live 旧格式文件 + 7 个 fixtures 应用 `MapScale` 并按世界 cm 过滤后，**无一文件变为空几何**，既有非空探针仍成立。

### QA-BUG-007 —— 新版 JSON `[Map Data]` 的静态对象未生成回放几何

- **严重级别**：P2
- **状态**：FIXED（2026-12-17，`4096edd`）
- **触发入口**：`src/collector/sce_map_loader.rs::parse_sce_map_boxes`（修复前只识别旧版 `brush` / `vertices` / `faces` 文本结构）。数据来源：本机 112 个 JSON `.sce` 的 `[Map Data]` 为 JSON（顶层键 `materialSets` / `objects` / `version`）。
- **与 QA-BUG-003 的边界**：QA-BUG-003 的**显式诊断**已闭环（`load_scenario_map` → `app.rs` → `ReplaySequence::map_status` → 回放页提示）；本条处理**几何解析本身**，不允许用「改断言迁就实现」把它伪装成已修复。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_all_map_data_files_must_yield_geometry -- --nocapture
  ```

- **真实报错日志**（修复前记录，原断言现已常驻）：

  ```
  thread 'sce_all_map_data_files_must_yield_geometry' (52424) panicked at tests\sce_bulk_parse_test.rs:487:5:
  共 215 个含 `[Map Data]` 的真实场景中有 112 个解析出 0 个包围盒（前 10 个）：
  Piano Tiles I 50% SLOW.sce
  Surge Tags Training Clicking.sce
  Clicking Bounce.sce
  Clicking Dodgy.sce
  ...
  test sce_all_map_data_files_must_yield_geometry ... FAILED
  ```

- **预期行为**：含 `[Map Data]` 段的真实场景必须全部产出几何。
- **原阻塞原因**：`objects[].rotation` 三分量语义与各 `mesh` 基尺寸缺乏引擎侧规范；双格式同名地图位置集合 0 匹配，无法反推。强行产出几何会得到比自适应兜底更误导的错误房间几何。
- **关联模式**：BUG-PATTERN-06（解析失败静默跳过）
- **修复说明**：`4096edd` 引入 `src/collector/sce_map_loader/json_map.rs`。通过相邻墙板和地面接缝验证角点、缩放与旋转，另识别两份完整 JSON 后的 NUL 二进制尾段。仅输出已支持对象的轴对齐背景盒，覆盖范围见采集契约 §5。
- **回归证据**：同机 216 份含地图段的场景全部产出几何，含 112 份 JSON。生产入口 `parsed=216 unsupported=0 json_files=112`。无实机目录时使用仓库内真实归档继续执行非空断言。缺少版本和对象的 JSON 仍由缓存状态单测验证 `UnsupportedFormat`。
- **首次发现**：2026-12-09（QA 基建第 3 项 · `.sce` 批量扫雷；2026-12-10 终审复核时从 QA-BUG-003 中拆分登记）

---

### QA-BUG-008 —— Overview / Rating 自定义日期输入非 ASCII 文本按字节切片 panic

- **严重级别**：P0
- **状态**：FIXED
- **触发入口**：`src/gui/pages/mod.rs:59-66` `parse_ymd_days`，经 Overview 页「最近训练项目统计图」→ 范围选「自定义」→ 两个 TextEdit（`src/gui/pages/overview.rs:1005-1020`，每帧调用 `parse_ymd_days`）或 Rating 页自定义日期区间（`src/gui/pages/rating.rs:123/336-337`）。输入/粘贴 `2026-11-中`、`2026年11月` 即触发。
- **根因**：先按字节校验 `b.len() >= 10 && b[4] == b'-' && b[7] == b'-'`，随后 `day[0..4]` / `day[5..7]` / `day[8..10]` 直接按字节下标切片，未确认第 10 字节是 UTF-8 字符边界。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib audit_qa_probes::qa_bug_008_parse_ymd_days_must_reject_non_ascii_without_panic -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/date_probes.log`）：

  ```
  test gui::pages::audit_qa_probes::qa_bug_008_parse_ymd_days_must_reject_non_ascii_without_panic ...
  thread 'gui::pages::audit_qa_probes::qa_bug_008_parse_ymd_days_must_reject_non_ascii_without_panic' (11460) panicked at src\gui\pages\mod.rs:66:21:
  end byte index 10 is not a char boundary; it is inside '中' (bytes 8..11 of string)
  note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
  FAILED
  ```

- **预期行为**：任意非法/非 ASCII 日期输入必须安全返回 `None`（由调用方标红并回退默认范围），不得 panic 导致 GUI 更新线程崩溃。
- **关联模式**：BUG-PATTERN-01（外部字符串按字节下标切片）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w9/w5）
- **修复说明**：已修复：`src/gui/pages/mod.rs::parse_ymd_days` 先 trim 再校验 ASCII 并用 `get(..)` 切片；`qa_bug_008` 已转常驻守卫通过。

### QA-BUG-009 —— History 自定义时间范围输入非 ASCII 文本按字节切片 panic

- **严重级别**：P0
- **状态**：FIXED
- **触发入口**：`src/gui/data.rs:1612-1617` `parse_valid_day_str` ← `filter_same_scenario_entries` ← `ensure_aggregated_view`；History 页数据范围栏（`src/gui/app.rs:6710-6714/6735-6739`）选「自定义」后输入 `2026-11-中`、`2026年11月`。
- **根因**：`if s.len() < 10 { return None; } let prefix = &s[..10];` 在校验前先按字节下标切片，第 10 字节落在多字节字符内部即 panic。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib audit_qa_probes::qa_bug_009_custom_date_filter_must_reject_non_ascii_without_panic -- --ignored --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  test gui::data::audit_qa_probes::qa_bug_009_custom_date_filter_must_reject_non_ascii_without_panic ...
  thread 'gui::data::audit_qa_probes::qa_bug_009_custom_date_filter_must_reject_non_ascii_without_panic' (23908) panicked at src\gui\data.rs:1617:20:
  end byte index 10 is not a char boundary; it is inside '中' (bytes 8..11 of string)
  note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
  FAILED
  ```

- **预期行为**：非法日期前缀安全返回 `None`，不参与时间范围过滤，不得 panic。
- **关联模式**：BUG-PATTERN-01（外部字符串按字节下标切片）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w5/w9）
- **修复说明**：已修复：`src/gui/data.rs::parse_valid_day_str` 改用 `get(..10)`；`qa_bug_009` 已转常驻守卫通过。

### QA-BUG-010 —— 托盘右键菜单模态循环期间消息重入 `tray_wnd_proc` 触发 RefCell 重借 panic → 进程 abort

- **严重级别**：P0
- **状态**：FIXED
- **触发入口**：`src/gui/tray.rs:192-193` `TRAY_STATE.with(|cell| { let mut borrow = cell.borrow_mut(); ... })`；在 `WM_TRAY_CALLBACK`（右键 `WM_RBUTTONUP`）分支持可变借用调用 `show_context_menu(hwnd)` → `TrackPopupMenu`（`tray.rs:166`）进入模态消息循环；菜单打开期间同线程收到 `WM_TIMER`（`SetTimer(hwnd, TRAY_TIMER_ID, 500ms)`，`tray.rs:369`）或另一条 `WM_TRAY_CALLBACK` 消息，重入 `tray_wnd_proc` 再次 `borrow_mut()` → `RefCell already borrowed`。真实用户右键托盘图标弹出菜单并停留 >0.5s 即可命中。
- **根因**：`RefCell<Option<TrayThreadState>>` 的 `RefMut` 守卫跨越了会泵消息的 Win32 模态 API（`TrackPopupMenu`）；`extern "system"` 窗口过程内 panic 无法 unwind → `panic in a function that cannot unwind` → 进程 abort，采集/写盘线程一起死亡，未落盘回合丢失。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test qa_probe_tray_reentrancy qa_bug_010_tray_context_menu_reentrancy_aborts -- --ignored --nocapture --test-threads=1
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/tray_probe.log`）：

  ```
  test qa_bug_010_tray_context_menu_reentrancy_aborts ... [probe] tray hwnd=328694
  [probe] SendMessage WM_TRAY_CALLBACK WM_RBUTTONUP

  thread 'kovaaks-tray' (23324) panicked at src\gui\tray.rs:193:35:
  RefCell already borrowed
  note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

  thread 'kovaaks-tray' (23324) panicked at /rustc/0ef1bc386059596dada8fb65b50425aab2ea637a/library/core\src\panicking.rs:225:5:
  panic in a function that cannot unwind
  ...
  thread caused non-unwinding panic. aborting.
  error: test failed, to rerun pass `--test qa_probe_tray_reentrancy`

  Caused by:
    process didn't exit successfully: ... (exit code: 0xc0000409, STATUS_STACK_BUFFER_OVERRUN)
  ```

- **预期行为**：托盘窗口过程对重入安全：打开/操作托盘菜单、定时同步图标或收到其他消息时不得 panic/abort，进程保持运行。
- **关联模式**：无（Win32 窗口过程重入 + `RefCell` 借用跨模态循环；建议沉淀为新模式）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w4）
- **修复说明**：已修复：`src/gui/tray.rs::tray_wnd_proc` 改用 `try_borrow_mut()` + `DeferredTrayAction` 退出借用后再弹菜单/销毁窗口；`qa_bug_010` 已转常驻守卫通过。

### QA-BUG-011 —— 仿射/指数游戏合法 0 灵敏度被当作「未设置」哨兵，手动配置回退/丢失

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：设置页/灵敏度教练选 GTA 5 / Battlefield V / Battlefield 6 / PUBG（`SensScale::allows_zero_sens()` 为真）并输入游戏内灵敏度 `0`（`app.rs:1189-1190` 显式允许，设置页预览显示 `≈ 34.84 cm/360°`）→ `auto_save_hardware_settings` 持久化 `horizontal_sens: 0.0`；或自动读取 `weaponsettings.ini` 中 `HorizontalSens=0.000000` + `SensScale=GTA 5`。
- **根因**：`AppSettings.horizontal_sens == 0.0` 仍被当作「未手动设置、改用自动探测」的哨兵：`src/gui/settings.rs:640`（`resolve_effective_sensitivity_meta` 判 `> 0.0`）、`src/gui/app.rs:646`（启动回填输入框）、`src/gui/app.rs:1257`（同步按钮 `.filter(|v| *v > 0.0)`）；同时 `src/collector/sensitivity.rs:774`（`parse_weaponsettings_ini`）与 `:728`（`parse_primary_user_settings_json_full`）也丢弃 `<= 0.0` 的灵敏度。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test qa_probe_audit qa_bug_011_zero_sens_must_not_be_treated_as_unset -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_audit_probes.log`）：

  ```
  test qa_bug_011_zero_sens_must_not_be_treated_as_unset ... [QA-BUG-011] 设置页预览 pill 用 0 灵敏度算得 34.84 cm/360
  [QA-BUG-011] resolve(None detected) = None

  thread 'qa_bug_011_zero_sens_must_not_be_treated_as_unset' (9692) panicked at tests\qa_probe_audit.rs:31:5:
  手动 0 灵敏度（gta5 合法值）被当成未设置：resolve 返回 None
  ```

  w1 额外实测（同一根因，有自动探测时）：`[ZERO] key=gta5 ... resolve(detected_valorant_0.35)=Some(("auto_weaponsettings_ini", "gta5", 0.35, 32.93, 800))`（应为手动 `gta5 0.0 → 34.84 cm`）；`bfv 99.75→90.27`、`bf6 493.74→391.08`、`pubg 228.62→224.97`；重启回填后 `0` 输入消失。
- **预期行为**：`horizontal_sens=0.0` 且比例属于 `allows_zero_sens` 时必须作为合法手动灵敏度参与换算，产出 `source="manual_settings"` 与正确的 `cm_per_360`；自动读取同样不得丢弃 0 灵敏度；只有非零哨兵场景（沿用自动探测）才回退探测值。
- **关联模式**：状态哨兵与合法值混用（无对应既有模式）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w1）
- **修复说明**：已修复：`src/collector/sensitivity.rs` 与 `src/gui/settings.rs` 新增 `manual_sens_is_zero` 放行合法 `0.0`；`qa_bug_011` 已转常驻守卫通过。

### QA-BUG-012 —— SensLab 换算失败仍落盘新比例并保留旧 `horizontal_sens`，全局 meta 错配

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：SensLab 页面（默认 800 DPI、35.00 cm/360° 或任意先前 manual 值）切换换算比例下拉为 `GTA 5`（@800DPI 最慢仅 34.84 cm，35cm 超限）→ `SensLabState::on_scale_changed` 返回 `SensProfileSync { horizontal_sens: None, base_cm: 35.0, ... }` 并显示警告「物理基准保持不变」→ `KovaaksCoachApp::apply_sens_profile_from_lab`（`src/gui/app.rs:1337-1371`）落盘。
- **根因**：`horizontal_sens: None` 分支只清空 `sens_input`、保留旧 `self.settings.horizontal_sens`（例：0.35），随后仍写 `settings.sens_scale="gta5"` 并 `resolve_effective_sensitivity_meta` → 把旧数值套到新比例上产出 `manual_settings gta5 0.35 = 32.93 cm/360°`，推送给 `shared_state.sensitivity_meta` 与 AI Coach 硬件档案；重启后 SensLab 基准被改写为 32.93cm，与「物理基准保持不变」矛盾。若旧值为 auto 0.0 且存在自动探测，则回退探测值套新比例，同样 32.93cm。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_012_sens_lab_failed_conversion_must_not_persist_stale_sens -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_012.log`）：

  ```
  test gui::app::tests::qa_bug_012_sens_lab_failed_conversion_must_not_persist_stale_sens ... [QA-BUG-012] lab warning=Some("GTA 5 在 800 DPI 下最慢仅支持 34.84 cm/360°（当前基准 35.00 cm 已超出范围，物理基准保持不变）") sync=SensProfileSync { dpi: 800, scale: Gta5, horizontal_sens: None, base_cm: 35.0, fov_deg: 103.0 }
  [QA-BUG-012] persisted scale=gta5 sens=0.35 sens_input="" meta=Some(("manual_settings", "gta5", 0.35, 32.93))

  thread 'gui::app::tests::qa_bug_012_sens_lab_failed_conversion_must_not_persist_stale_sens' (23352) panicked at src\gui\app.rs:11213:9:
  换算失败却产出旧灵敏度套新比例的错误 manual meta: Some(("manual_settings", "gta5", 0.35, 32.93))
  ```

- **预期行为**：换算失败时必须保持物理基准不变且不得让全局 `SensitivityMeta`/`shared_state`/AI Coach 档案记录基于旧数值或错配比例算出的「有效灵敏度」；设置页不应出现「灵敏度空 + 落盘旧值」的撕裂状态（应保留旧比例旧灵敏度，或清空 `horizontal_sens` 使 auto 语义一致）。
- **关联模式**：BUG-PATTERN-17 邻域（多入口状态局部更新导致错配）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w1）
- **修复说明**：已修复：`src/gui/app.rs::apply_sens_profile_from_lab` 换算失败时不落盘新比例与旧数值；`qa_bug_012` 已转常驻守卫通过。

### QA-BUG-013 —— `probe_live_ini_cm360` 忽略 `settings.fov_deg`，auto 模式导出 `cm_per_360` 错算

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：自动探测/设置使 KovaaK's 比例为 `pubg`（或 `splitgate`/`paladins`）且用户设置了非默认 FOV（如 `fov_deg=100`，`horizontal_sens=0` 沿自动模式）→ 完成一局结算 → `export_rounds`（`src/main.rs:1100`）调 `probe_live_ini_cm360` → `save_session_report_json`（`src/main.rs:1176-1185`）在 `base.source != "manual_settings"` 时用 `end_cm` 覆盖 `final_sens.cm_per_360`。
- **根因**：`src/main.rs:436-439` `probe_live_ini_cm360` 调 `compute_cm_per_360(dpi, sens, scale)`，内部固定使用 `SensScale::default_fov()`（PUBG=90），未传入 `settings.fov_deg`；而 `resolve_effective_sensitivity_meta` 使用 `eff_fov=100`。同一局 shared_state/SensLab 显示 32.61cm，落盘会话 JSON 与下游洞察/导出却写 36.23cm。`src/gui/onboarding.rs:616` 也调用默认 FOV 版本（同类遗漏）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --bin kovaaks-telemetry qa_bug_013_live_ini_cm360_must_use_effective_fov -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_013.log`）：

  ```
  test audit_qa_probes::qa_bug_013_live_ini_cm360_must_use_effective_fov ... [QA-BUG-013] detected=Some(DetectedKovaaksSens { horizontal_sens: 40.0, sens_scale: "pubg", source_path: "%USERPROFILE%\\AppData\\Local\\Temp\\kw_qa_fov_25072\\Saved\\SaveGames\\weaponsettings.ini", dpi: None })
  [QA-BUG-013] resolve cm(fov=100)=32.61 vs probe_live_ini_cm360 cm(default fov)=36.23

  thread 'audit_qa_probes::qa_bug_013_live_ini_cm360_must_use_effective_fov' (6984) panicked at src\main.rs:2917:9:
  auto 模式落盘会用 probe cm=36.23 覆盖 resolve cm=32.61（FOV 口径不一致）
  ```

- **预期行为**：会话归档、开局/终局探测与 onboarding 摘要必须与 `resolve_effective_sensitivity_meta` 使用同一生效 FOV 口径；auto 模式下 `session_meta.sensitivity.cm_per_360` 不得与同一时刻的 shared_state/SensLab 冲突。
- **关联模式**：BUG-PATTERN-16 邻域（换算口径未贯穿调用链）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w1）
- **修复说明**：已修复：`src/main.rs` 新增 `probe_live_ini_cm360_with_fov` 并同步 `AppSharedState.fov_deg`；`qa_bug_013` 已转常驻守卫通过。

### QA-BUG-014 —— 自动读取/换游戏目录切到 FOV 联动比例后 `fov_input` 不刷新，显示与生效换算不一致

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：软件启动时 `sens_scale_input` 为非 FOV 比例（如旧配置 `valorant`/探测 `strinova`，`settings.fov_deg=0`）→ `fov_input` 初始化为 `"103"`；用户点击设置页「自动读取 KovaaK's 灵敏度」或更换游戏目录，且探测到的比例为 `pubg`/`splitgate`/`paladins` → `src/gui/app.rs:1105-1171` `refresh_detected_sensitivity`（`apply_kovaaks_game_dir` 同路径）更新 `sens_scale_input="pubg"` 但全程未更新 `fov_input`。
- **根因**：`fov_input` 仅在构造、`apply_sens_profile_from_lab`、设置页手动换比例分支写入；`refresh_detected_sensitivity` 缺失同步。结果：设置页 FOV 框显示 103、预览 pill 按 103 计算（≈31.67cm），而 `resolve_effective_sensitivity_meta` 用 `settings.fov_deg=0→PUBG 默认 90` 得 36.23cm；随后任意 `hw_changed` 编辑（改握法/DPI 等）触发 `auto_save_hardware_settings` 把 `fov_input=103` 静默落盘为 `settings.fov_deg=103`，换算突变约 12.6%，并让 SensLab 出现旧 base_cm + 新 fov 的自相矛盾。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_014_auto_detect_fov_input_must_match_effective_fov -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_014.log`）：

  ```
  test gui::app::tests::qa_bug_014_auto_detect_fov_input_must_match_effective_fov ... [QA-BUG-014] before: scale_input=strinova fov_input=103
  [QA-BUG-014] after: scale_input=pubg fov_input=103 meta=Some(("pubg", 36.23))

  thread 'gui::app::tests::qa_bug_014_auto_detect_fov_input_must_match_effective_fov' (2680) panicked at src\gui\app.rs:11262:9:
  assertion `left == right` failed: 自动读取切到 PUBG 后 FOV 输入框仍为过期的 103，而生效 meta 用 PUBG 默认 90 计算
    left: "103"
   right: "90"
  ```

- **预期行为**：设置页可见 FOV 输入框必须等于当前生效并用于换算的 FOV；修改 grip/DPI 等无关字段不得改变灵敏度物理换算结果。
- **关联模式**：BUG-PATTERN-17 邻域（状态同步遗漏）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w1）
- **修复说明**：已修复：`src/gui/app.rs` 自动读取/换游戏目录同步刷新 `fov_input`；`qa_bug_014` 已转常驻守卫通过。

### QA-BUG-015 —— >160s 回放环形截断把末帧存活/位移状态烘焙到新队首

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/replay_recorder.rs:209-233` `push_replay_frame` ← `build_session_replay`（`save_session_report_json` 落盘回放侧车）；任何 125Hz 帧数超过 `MAX_REPLAY_FRAMES = 20_000`（约 160s）的真实长局（如长时 Freeplay/跟踪训练）触发环形截断。
- **根因**：`out_frames.push_back(tuple); if len > MAX && pop_front()` 后，把调用方传入的 `last_alive` / `last_reported_delta`（循环当前/末帧状态）写入 `new_front`。但新队首是窗口内第二早的源帧（`t ≈ 源窗口起点`），其真实存活集合/位置应为该帧时刻状态，而非末帧状态；导致保留窗口起点到下一次状态变化期间解码出的存活靶标与位移全部错误。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test qa_probe_audit qa_bug_015_truncated_replay_front_state_must_match_source_time -- --ignored --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  test qa_bug_015_truncated_replay_front_state_must_match_source_time ... [QA-BUG-015] source_start_ms=Some(8000) first.alive=[1, 2] catalog=2

  thread 'qa_bug_015_truncated_replay_front_state_must_match_source_time' (6524) panicked at tests\qa_probe_audit.rs:123:5:
  assertion `left == right` failed: 截断后新队首存活集合应等于源窗口起点时刻（单靶），实际被末帧双靶状态覆盖: [1, 2]
    left: 2
   right: 1
  ```

- **预期行为**：截断后新队首解码出的 `alive_uids` 与各目标零阶保持位置必须等于源窗口起点时刻的状态，后续帧与源时间轴逐帧一致。
- **关联模式**：BUG-PATTERN-07 邻域（时间轴/状态烘焙时序错位）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w4）
- **修复说明**：已修复：`src/replay_recorder.rs` 维护随 `pop_front()` 同步推进的队首零阶保持状态；`qa_bug_015` 已转常驻守卫通过。

### QA-BUG-016 —— CSV-only >300s 长局 `timestamp_utc` 回推跨度被 300s 上限钳制

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/collector/perf_watcher.rs:1184-1210` `parse_stats_csv_standalone`（供 `src/gui/official_history.rs` 为无 `.perf` 伴随的纯 `Stats.csv` 官方历史补全时间戳）；真实 >300s 且只有 CSV 的长局。
- **根因**：`let span_sec = (summary.duration_sec + pause_sec).clamp(0.0, 300.0);` 把回推跨度钳制在 300s；而同文件 `PerfWatcher` 纯 CSV 兜底路径（`perf_watcher.rs:902-909`）按 `end_ms - (active_sec + pause)` 无上限计算。`official_history.rs` 以 `timestamp_utc` 作为 `epoch_ms` 排序/合并锚点，于是 >300s 的 CSV-only 局起点偏晚 `(duration+pause-300)s`。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test qa_probe_audit qa_bug_016_csv_only_long_run_timestamp_span_not_clamped_to_300s -- --ignored --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  test qa_bug_016_csv_only_long_run_timestamp_span_not_clamped_to_300s ... [QA-BUG-016] duration=390 wall_end=1797425723872 ts=2026-12-16T12:50:23Z span_sec=300.872

  thread 'qa_bug_016_csv_only_long_run_timestamp_span_not_clamped_to_300s' (20100) panicked at tests\qa_probe_audit.rs:153:5:
  390s 长局起点应回推约 390s，实际仅回推 300.872s（被 300s 上限钳制）
  ```

- **预期行为**：`parse_stats_csv_standalone` 与 `PerfWatcher` 纯 CSV 兜底路径对同一 CSV 产出同一时间戳口径：起点 = 文件落盘时刻 −（实测墙钟时长 + 暂停时长），不得被 300s 静默截断。
- **关联模式**：BUG-PATTERN-16 邻域（解析降级口径不一致）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w2）
- **修复说明**：已修复：`src/collector/perf_watcher.rs::parse_stats_csv_standalone` 移除 300s 跨度硬截断；`qa_bug_016` 已转常驻守卫通过。

### QA-BUG-017 —— `persist_noclobber` 的 `Unsupported` 回退分支在 Windows exFAT/FAT32 不可达

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/temp_util.rs:105-124` `AtomicTempFile::persist_noclobber` ← `export_rounds`→`save_session_report_json`（主报告 `main.rs:1331` 与 replay 侧车 `main.rs:1312`）；用户把「对局保存目录」选到 U 盘/SD 卡（exFAT/FAT32）或部分网络共享/ReFS 时，`fs::hard_link(&self.path, dest)` 失败。
- **根因**：回退分支仅匹配 `e.kind() == io::ErrorKind::Unsupported`；`CreateHardLinkW` 在 FAT/exFAT 返回 WinError 1 (`ERROR_INVALID_FUNCTION`)，部分 SMB/ReFS 返回 50 (`ERROR_NOT_SUPPORTED`)。本机 Rust 1.100.0 实测 `std::io::Error::from_raw_os_error(1/50).kind()` 均为 `Uncategorized`，仅 120 (`ERROR_CALL_NOT_IMPLEMENTED`) 为 `Unsupported`，故 rename 回退分支在 Windows 上实际为死代码，`hard_link` 失败原样返回 Err → 每局导出失败、回合帧被丢弃（`export_rounds` 仅记日志/`export_error`）。
- **复现测试命令 / 证据**（本机仅 NTFS 卷，无法物理构造 exFAT 目录；以下验证 Win32 错误码映射与静态分支）：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  $src = Join-Path $env:TEMP "kw_qa_errkind.rs"
  @'
  fn main() { for c in [1i32, 50, 120, 5] { println!("winerror {c} -> {:?}", std::io::Error::from_raw_os_error(c).kind()); } }
  '@ | Set-Content -Encoding UTF8 $src
  rustc $src -o (Join-Path $env:TEMP "kw_qa_errkind.exe"); & (Join-Path $env:TEMP "kw_qa_errkind.exe")
  ```

  ```
  winerror 1 -> Uncategorized
  winerror 50 -> Uncategorized
  winerror 120 -> Unsupported
  winerror 5 -> PermissionDenied
  ```

- **预期行为**：硬链接不可用（`Unsupported`/`Uncategorized`/`InvalidInput` 等非 `AlreadyExists` 且目标不存在）时按注释走 `fs::rename` 原子提交回退，保存目录位于非 NTFS 文件系统时仍能正常导出且不覆盖既有文件。
- **关联模式**：BUG-PATTERN-16 邻域（外部文件系统假设未验证）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w4）
- **修复说明**：已修复：`src/temp_util.rs::persist_noclobber` 在 Windows 额外识别错误码 `1` / `50` 走 `fs::rename` 回退。

### QA-BUG-018 —— ProgressionTab 仅 1 局时把本局自身当作历史均值/PB，标题「历史 1 局」误导

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/gui/tabs/progression.rs:150-159`（`history_excl` 排除当前局后为空 → `history_excl = matched.clone()` 把当前局重新纳入）→ 标题与 `draw_progression_comparison_table`；任意场景首局/唯一一局后打开 History→「历史进化」Tab。
- **根因**：注释明确要求「均值 / PB 必须排除当前局自身」，但 `history_excl` 为空时回退 `matched.clone()`，导致单局时「历史均值 = 本局」「较均值变化 +0.00」「历史最佳 ★PB」全部由本局自身充当。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_018_single_run_progression_must_not_compare_with_self -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_018.log`）：

  ```
  test gui::tabs::progression::audit_qa_probes::qa_bug_018_single_run_progression_must_not_compare_with_self ... [QA-BUG-018] texts=["排除 0 发空局与合成演示数据 (live_telemetry_verify / a8f9d2c1e4b5)", "包含 RawInput 历史回填会话", "窗口局数:", "近10局", "近20局", "近35局", "近50局", "本局 vs 同场景历史均值 (不含本局) vs 历史最佳 (PB)  —  Solo Scenario (历史 1 局)", ...]

  thread 'gui::tabs::progression::audit_qa_probes::qa_bug_018_single_run_progression_must_not_compare_with_self' (28060) panicked at src\gui\tabs\progression.rs:923:9:
  同场景仅当前局 1 局时不得把本局自身计入历史样本（历史1局=true, +0.00=false, ★PB=false）：[...]
  ```

- **预期行为**：除当前局外无其他历史样本时，历史样本数必须为 0，均值/PB/较均值变化显示为「—/暂无历史样本」，不得用当前局自身充当 PB。
- **关联模式**：BUG-PATTERN-05 邻域（退化样本展示误导）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w6）
- **修复说明**：已修复：`src/gui/tabs/progression.rs` 单局不再将自身纳入 `history_excl`；`qa_bug_018` 已转常驻守卫通过。

### QA-BUG-019 —— ProgressionTab 先 `take(max_history_runs)` 再定位当前局，较早的当前选中局被截断无高亮

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/gui/tabs/progression.rs:86-119`：`.filter(...is_cur => true...).take(self.max_history_runs)` 在 epoch 降序列表上先截断，随后才 `current_idx = position(path == current)`；同场景历史超过窗口上限（默认 20，可调 10/35/50）且选中较早一局时触发。
- **根因**：注释写明「若当前选中的就是该文件，始终保留以便在图中高亮定位」，但 `take` 在结束即截断，当前局排在 N+1 位被丢弃，`current_idx` 变 `None`，4 张走势图均无金色当前局高亮。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_019_progression_window_must_keep_current_run -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_019.log`）：

  ```
  test gui::tabs::progression::audit_qa_probes::qa_bug_019_progression_window_must_keep_current_run ... [QA-BUG-019] current_highlight_circles=0

  thread 'gui::tabs::progression::audit_qa_probes::qa_bug_019_progression_window_must_keep_current_run' (9988) panicked at src\gui\tabs\progression.rs:1010:9:
  当前选中局（第 21 早）被 take(20) 截断，4 张走势图均无金色当前局高亮（current_highlight_circles=0）
  ```

- **预期行为**：当前选中局无论多早都必须保留在序列中并可被 `current_idx` 定位/金色高亮，其余窗口配额再按最近 N 局截取。
- **关联模式**：BUG-PATTERN-17 邻域（选中态与列表截断错位）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w6）
- **修复说明**：已修复：`src/gui/tabs/progression.rs` 窗口截断前保底当前选中局；`qa_bug_019` 已转常驻守卫通过。

### QA-BUG-020 —— Trace2D 选中击杀区间循环未被事件跳转清除，跳转后播放头被拉回选中击杀

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：History→回放→2D 轨迹模式点击底部击杀胶囊选中某次击杀（`trace2d_selected_kill=Some`，`replay_panel.rs:3246-3248`）→ 再点底部「上一空枪 / 下一空枪 / 上次击杀 / 下次击杀」（`replay_panel.rs:1755-1762` 调 `jump_to_event`）。
- **根因**：`src/gui/replay_panel.rs:487-517` `jump_to_event` 只更新 playhead/speed/playing，不清 `trace2d_selected_kill`；随后 `replay_panel.rs:664-674` 仍按选中击杀生成 `loop_range=(ks,ke)`，`advance`（`:543-552`）在 `playhead>=ke` 时立即重置回 `ks`，把刚跳到的新事件位置拉回选中击杀区间/起点。其它导航入口（`jump_to_shot_slowmo`、最佳/最差 5s、时间轴拖动）均已清空该状态。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_020_jump_to_event_must_clear_trace2d_selected_kill -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_020.log`）：

  ```
  test gui::replay_panel::tests::qa_bug_020_jump_to_event_must_clear_trace2d_selected_kill ... [QA-BUG-020] playhead=4650 selected_kill=Some(7)

  thread 'gui::replay_panel::tests::qa_bug_020_jump_to_event_must_clear_trace2d_selected_kill' (24728) panicked at src\gui\replay_panel.rs:5672:9:
  jump_to_event 后 trace2d_selected_kill 仍为 Some(7)，2D 模式会继续按选中击杀区间循环并覆盖跳转结果
  ```

- **预期行为**：任何事件跳转/时间轴定位入口都必须清除 `trace2d_selected_kill` 选中态，使跳转后的播放头按目标事件正常播放，不再被旧击杀循环区间覆盖。
- **关联模式**：BUG-PATTERN-17 邻域（多入口状态清理不一致）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w6）
- **修复说明**：已修复：`src/gui/replay_panel.rs::jump_to_event` 命中跳转后清空 `trace2d_selected_kill`；`qa_bug_020` 已转常驻守卫通过。

### QA-BUG-021 —— 双局并排回放 900×760@1.35x 页眉左右文本重叠（FPV HUD 左上读数与场景名亦重叠、底部图例被裁）

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：History→回放→开启「双局同播」，当前局与对比局均有 report（含 `timestamp_utc` 时左文本更长）；900×760 @1.35x 字体缩放（AGENTS §1.8.13 强制双工况）。同工况 3D FPV 视口内（`replay_panel.rs:2913-3057`）左 HUD 读数（167pt）与右对齐长场景名（42 字符截断 232pt）在约 330pt 栏宽内重叠约 93pt；底部图例整段 251pt 从 x=left+108 起被 `paint_fpv_fitted` 裁剪掉约 29pt。
- **根因**：`paint_replay_pane_header`（`src/gui/replay_panel.rs:1895-1975`）左右两段 `painter.text` 均无像素省略/宽度约束（仅各自 clip 到栏边界），左文本起点 `left+10` 宽约 272pt 与右时钟右对齐起点重合；FPV HUD 同样按字符数截断场景名、未按 `available_width` 做像素省略或换行。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_021_dual_replay_header_texts_must_not_overlap_narrow_large_font -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_021.log`）：

  ```
  test gui::replay_panel::tests::qa_bug_021_dual_replay_header_texts_must_not_overlap_narrow_large_font ... [QA-BUG-021] headers=[("当前对局  ·  Score 1234.5 · Acc 85.2% · 2026-12-15 20:00", [[18.0 87.5] - [290.0 102.5]]), ("对比基准  ·  Score 1234.5 · Acc 85.2% · 2026-12-15 20:00", [[346.3 87.5] - [618.3 102.5]])] clocks=[("00:00.00 / 00:00.01", [[193.3 88.5] - [320.3 101.5]]), ("00:00.00 / 00:00.01", [[521.7 88.5] - [648.7 101.5]]), ...]

  thread 'gui::replay_panel::tests::qa_bug_021_dual_replay_header_texts_must_not_overlap_narrow_large_font' (15788) panicked at src\gui\replay_panel.rs:5777:21:
  双栏回放页眉在 900×760@1.35x 重叠：header="当前对局  ·  Score 1234.5 · Acc 85.2% · 2026-12-15 20:00" [[18.0 87.5] - [290.0 102.5]] vs clock="00:00.00 / 00:00.01" [[193.3 88.5] - [320.3 101.5]]
  ```

- **预期行为**：窄窗 + 最大字体缩放（1.35x）下，双栏回放页眉左右信息、FPV HUD 读数与场景名、底部图例均不得重叠或被裁切（手绘文本须按像素宽度省略/换行）。
- **关联模式**：BUG-PATTERN-19（无像素限宽手绘文本裁切）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w6）
- **修复说明**：已修复（本地）：`src/gui/replay_panel.rs` 新增 `layout_single_line_ellipsized`，`paint_replay_pane_header` 与 `paint_fpv_hud_and_legend` 按剩余像素宽度省略/缩短文案；`qa_bug_021` 2 条无头回归通过。

### QA-BUG-022 —— 应用字体链缺字 `▾`/`▸`/`✓` 仍直接写入 UI 文本

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/gui/app.rs:5691/5694`（History 侧栏日期筛选下拉按钮 `format!("{} ({}{}) ▾", ...)`）；`src/gui/review_charts.rs:1034/1036/1625`（热力图页「▾ 收起 15 格 / ▸ 展开 15 格」折叠按钮）；另 `U+2713 '✓'` 出现在 `app.rs:1241/1306/1369/5252/5447`、`sens_lab.rs:2393`、`storage_panel.rs:626` 等可见状态文案。
- **根因**：`docs/contracts/gui_and_coach.md:30` 明确「字体字形 ▾(U+25BE) / ☰(U+2630) 在本机字体链缺字，一律 `Painter` 手绘」；但上述 `egui::Button`/`tr` 文案仍直接写入 `▾`/`▸`。字体探针按 `theme.rs::configure_visuals_and_fonts` 同序加载本机字体链，`has_glyph` 返回 false，渲染为豆腐块（`✓` 同）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_022_ui_text_glyphs_must_exist_in_app_font_chain -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_022.log`）：

  ```
  test gui::theme::audit_qa_probes::qa_bug_022_ui_text_glyphs_must_exist_in_app_font_chain ... [QA-BUG-022] glyph '▾' U+25BE has_glyph=false

  thread 'gui::theme::audit_qa_probes::qa_bug_022_ui_text_glyphs_must_exist_in_app_font_chain' (8996) panicked at src\gui\theme.rs:527:13:
  应用字体链缺字 '▾'（U+25BE），直接写入 UI 文本会渲染为豆腐块
  ```

  w9 探针补充：`U+25B8 '▸' has_glyph=false`、`U+2713 '✓' has_glyph=false`（同字体链）。
- **预期行为**：所有可见图标/状态符号必须使用本机字体链实际包含的字形或 `Painter` 手绘，不得渲染为缺字豆腐块；新增/存量文案与契约 `docs/contracts/gui_and_coach.md:30` 一致。
- **关联模式**：BUG-PATTERN-19 邻域（字体缺字与手绘图标契约）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w9）
- **修复说明**：已修复（本地）：`src/gui/theme.rs` 追加 `seguisym.ttf` 符号字体兜底；`widgets.rs`/`history_shell.rs`/`app.rs`/`review_charts.rs` 改用 `Painter` 手绘箭头并清除 `app.rs`/`sens_lab.rs`/`storage_panel.rs` UI 文本中的 `▾`/`▸`/`✓`；`qa_bug_022` 已转常驻守卫通过。

### QA-BUG-023 —— MCP `read_telemetry_data` 经 `replay_file` 字段路径穿越读取项目根外文件

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`kovaaks_mcp_server.py:600` `sidecar = report_path.parent / replay_name`（`replay_name` 来自被读会话 JSON 的 `replay_file` 字段）；MCP 工具 `read_telemetry_data` 读取 `output/sessions/.../<report>.json`。项目内任一含 `replay_file` 的会话 JSON（可被外部分享/下载/手工修改）写入 `"../../../../secret.json"` 或绝对路径即触发；`ac_brief.py:1848-1854` `_resolve_route3_replay_sidecar_path` 有同类 `os.path.join` 拼接。
- **根因**：`_resolve_inside_project` 只校验入参 `path` 本身，未对 JSON 内部 `replay_file` 做「纯文件名/项目根内」约束；`sidecar.is_file()` 后直接读取任意路径并返回文件大小、JSON 字段与 `ai_digest`（任意根外文件还可作为存在性/大小探针）。
- **复现测试命令**：

  ```powershell
  py - <<'PY'
  import os, sys, json, tempfile
  from pathlib import Path
  root = Path(tempfile.mkdtemp(prefix='kw_mcp_trav_')); proj = root / 'proj'
  (proj / 'output/sessions/2026-12-12').mkdir(parents=True)
  (root / 'secret.json').write_text(json.dumps({'replay_version': 9, 'duration_ms': 424242, 'frames': [1], 'events': [1], 'target_catalog': [1]}), encoding='utf-8')
  (proj / 'output/sessions/2026-12-12/trav.json').write_text(json.dumps({'session_meta': {'scenario_name': 'X', 'timestamp_utc': '2026-12-12T10:00:00Z', 'duration_sec': 60.0, 'integrity_check': {}}, 'replay_file': '../../../../secret.json'}), encoding='utf-8')
  os.environ['KOVAAKS_PROJECT_ROOT'] = str(proj)
  sys.path.insert(0, '.')
  import kovaaks_mcp_server as m
  print(m.read_telemetry_data('output/sessions/2026-12-12/trav.json').get('replay_file'))
  PY
  ```

- **真实报错日志**（实测输出）：

  ```
  replay_file= {'file': '../../../../secret.json', 'exists': True, 'sidecar_source': 'same_dir', 'size_kb': 0.1, 'replay_version': 9, 'duration_ms': 424242, 'base_interval_ms': None, 'frame_count': 1, 'event_count': 1, 'target_catalog_size': 1, 'is_truncated_window': False, 'ai_digest': {'tier': 'L2', 'is_beam_tracking_session': False, 'pacing_2s_windows': [], 'miss_micro_replays_350ms': []}}
  ```

  w8r 补充：改成绝对路径同样命中；根外 `secret.txt` 返回 `{"exists": true, "size_kb": ..., "parse_error": true}`。
- **预期行为**：MCP 读取范围必须与 `_resolve_inside_project` 一致限制在项目根内；`replay_file` 只允许报告同目录/`output/sessions/<date>/` 内的纯文件名，拒绝 `..`、绝对路径、`\\?\` 等。
- **关联模式**：无（路径限制只校验入参不校验 JSON 内次级路径）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w8r）
- **修复说明**：已修复：`kovaaks_mcp_server.py` 与 `assets/ai_coach_template/ac_brief.py`（已同步至 `output/ai coach/`）限制 `replay_file` 为纯文件名且在允许目录内，Windows 实测通过。

### QA-BUG-024 —— MCP 八方向最弱/最强扇区把 `0.0%` 在靶率当缺失（`or 100.0`）

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`kovaaks_mcp_server.py:251-252` `_directional_8way_summary`；真实对局 `output/sessions/2026-11-30/VT_Pasu_Novice_S5_1796017833.json`（同局 `exported_sessions` 副本同样命中），其 `directional_anisotropy_8way` 中 `S` 扇区 `sample_frames=58 ≥ 20`、`time_on_target_pct=0.0`。
- **根因**：`float(kv[1].get("time_on_target_pct") or 100.0)` 把数值 `0.0`（falsy）当作缺失并替换成 100.0，于是 S 扇区被判为最强候选而非最弱；strongest 用 `or 0.0` 同模式。对照 `ac_brief.py:2233-2238` 用 `.get("time_on_target_pct", 100.0)` 是正确的。
- **复现测试命令**：

  ```powershell
  py -c "import sys; sys.path.insert(0,'.'); import kovaaks_mcp_server as m; d=m.read_telemetry_data('output/sessions/2026-11-30/VT_Pasu_Novice_S5_1796017833.json'); print(d['tracking_analysis']['directional_8way'])"
  ```

- **真实报错日志**（实测输出）：

  ```
  {"weakest": {"sector": "NW", "sample_frames": 6087, "time_on_target_pct": 19.12, ...}, "strongest": {"sector": "N", "sample_frames": 254, "time_on_target_pct": 29.53, ...}}
  ```

  同文件原始八方向：`S (58, 0.0)`、`NW (6087, 19.12272)`、`N (254, 29.52756)`；`ac_brief.py` 同局输出「最弱 S（在靶 0.000%）」。
- **预期行为**：`time_on_target_pct` 缺失（`None`）才回退默认值，数值 `0.0` 必须作为合法最低在靶率参与最弱/最强比较；MCP 与 `ac_brief.py` 口径一致。
- **关联模式**：BUG-PATTERN-05 邻域（合法 0 值与缺失值混用）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w8r）
- **修复说明**：已修复：`kovaaks_mcp_server.py::_directional_8way_summary` 显式判 `is None`，不再把 `0.0` 当缺失（注：实际出错为 `weakest`，非 `strongest`），Windows 实测通过。

### QA-BUG-025 —— 损坏/截断的 `.krun.gz` 未捕获异常，`ac_brief.py` 所有命令及自动同步整体崩溃

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`assets/ai_coach_template/sources.py:216` `_scan_native_runs` 中 `pp.parse_krun_gz(p)` 无 try/except（同源 `sources.py:458` `load_full_run` native 分支也无保护）；任一 `data/runs/**/*.krun.gz` 截断/非 gzip/非 JSON/trace 短行 → `py ac_brief.py --list 1/--status/--new/--sync-memory` 与 `recorder.py` 自动同步全部 rc=1、无输出。解析异常点 `perf_parser.py:584`（gzip/json）与 `:586`（trace 行不足 4 项 `IndexError`）。
- **根因**：同一文件对 `_scan_kovaak_csvs`（`:172-175`）与 `load_full_run` 的 CSV/perf 分支（`:472-476`）均做了 try/except，唯独 native `.krun.gz` 扫描/加载路径遗漏，且 `_scan_native_runs` 在缓存未命中时因崩溃不会写缓存。
- **复现测试命令**：

  ```powershell
  py - <<'PY'
  import tempfile, shutil, os, gzip, json, subprocess, sys
  root = tempfile.mkdtemp(prefix='kw_qa_py_')
  for f in ['ac_brief.py','kinematics.py','perf_parser.py','recorder.py','sources.py','sce_parser.py']:
      shutil.copy(os.path.join('assets/ai_coach_template', f), root)
  os.makedirs(os.path.join(root, 'data', 'runs', '2026-12'), exist_ok=True)
  with open(os.path.join(root, 'data', 'runs', '2026-12', 'bad.krun.gz'), 'wb') as f:
      f.write(gzip.compress(json.dumps({'scenario': 'X', 'trace': [[0,1,2,3]]}).encode())[:20])
  r = subprocess.run([sys.executable, os.path.join(root, 'ac_brief.py'), '--list', '1'], capture_output=True, text=True, cwd=root)
  print('rc=', r.returncode); print('\n'.join(r.stderr.splitlines()[-6:])); print('stdout len', len(r.stdout))
  PY
  ```

- **真实报错日志**（实测输出）：

  ```
  rc= 1
  stderr tail:     while data := self.read(sys.maxsize):
                    ~~~~~~~~~^^^^^^^^^^^^^^
    File "%USERPROFILE%\.workbuddy\binaries\python\versions\3.13.12\Lib\gzip.py", line 568, in read
      raise EOFError("Compressed file ended before the "
  EOFError: Compressed file ended before the end-of-stream marker was reached
  stdout len 0
  ```

  w8r 补充：gzip 内写 `not-json` → `JSONDecodeError`；trace 为 `[[0,1,2]]` → `perf_parser.py:586 IndexError`；`--status` 同样 rc=1。
  w10r 补充：`ac_run` 源 `meta.json` 为数组等非对象时 `discover_unified_runs` 抛未捕获 `AttributeError: 'list' object has no attribute 'get'`（同属跨源发现未容错）。
- **预期行为**：单个损坏本地存档只能跳过该条并计数/告警，不得让跨源发现与全 CLI 崩溃（与 CSV/perf 源容错一致）。
- **关联模式**：BUG-PATTERN-06（解析失败静默/未隔离）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w8r）
- **修复说明**：已修复：`assets/ai_coach_template/sources.py`（已同步至 `output/ai coach/`）为 `.krun.gz` 读取与 `meta` 类型校验补齐容错，Windows 实测通过。

### QA-BUG-026 —— refleks 路径的截断 `.perf` 未捕获异常，简报生成崩溃

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`assets/ai_coach_template/perf_parser.py:664` `parse_refleks_file` 直接 `parse_perf_file(perf_path)` 无 try，经 `sources.py:465` `load_full_run` 的 refleks 分支暴露；存在合法 `.refleks` + 同名 `Stats.csv` + 截断 `Performance.perf` 时，`py ac_brief.py --run <seq>`（及 `--new`/`--sync-memory`/`--scenario` 等 build_unified_brief 路径）崩溃。解析异常点 `perf_parser.py:378` `_read_varint` `IndexError` 与 `:396/:403` `struct.error`。
- **根因**：`load_full_run` 对 `kovaak_csv`/`ac_run` 分支的 perf 解析均有 try/except（`sources.py:472-476`、`recorder.py:657-660`），refleks 分支未捕获；`parse_refleks_file` 内部对伴随 `.perf` 的解析也未降级为 `perf_data=None`。
- **复现测试命令**（w8r 临时隔离环境探针，需真实 stem 的 CSV + 截断 `.perf` + 合法 RFLK/zstd `.refleks`）：

  ```powershell
  # w8r 在 %TEMP%\w8_* 构造：真实 stem "1w2ts reload smallflicks larger - Challenge - 2026.07.23-19.07.57" 的 Stats.csv、
  # Performance.perf 截断 3 字节、合法 RFLK+zstd(raw block) .refleks；`py ac_brief.py --list 5` rc=0 显示 #1 refleks，
  # 再跑 `py ac_brief.py --run 1` 复现：
  ```

- **真实报错日志**（w8r 探针原样错误链）：

  ```
  --list 5 rc=0 显示 `#1 refleks flicking ✓`；`--run 1` rc=1，
  sources.py:465 load_full_run → perf_parser.py:664 parse_refleks_file → perf_parser.py:462 → :399 → :378
  IndexError: index out of range
  ```

  真实 400 份截断 `.perf` 抽样：379/400 在 `_read_varint` 抛 IndexError，15/400 抛 struct.error；另 `perf_parser.parse_refleks_file` / `sources.load_full_run` 均无异常隔离。
- **预期行为**：损坏 `.perf` 应按其他源一致降级为 `perf_data=None`（仅丢 SPM/秒级时间线），不得使简报生成崩溃。
- **关联模式**：BUG-PATTERN-06/16 邻域（解析异常隔离不一致）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w8r）
- **修复说明**：已修复：`assets/ai_coach_template/perf_parser.py` & `sources.py`（已同步至 `output/ai coach/`）对损坏 refleks `.perf` / `Stats.csv` 捕获异常降级，Windows 实测通过。

### QA-BUG-027 —— MCP `read_project_source` 先整文件读入再切片，2MB 上限被绕过

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`kovaaks_mcp_server.py:87` `_is_binary` 中 `chunk = path.read_bytes()[:BINARY_SNIFF_BYTES]` 先整文件读入内存；`:141-147` 才检查 `MAX_SOURCE_BYTES = 2MB`。MCP 工具 `read_project_source("target/...exe")`；本仓 `target/` 含大量 >50MB 的 exe/pdb。
- **根因**：二进制嗅探为取前 `BINARY_SNIFF_BYTES` 字节却用 `read_bytes()` 读全文件；2MB 上限在 `_is_binary` 之后才执行，且二进制文件先整份进内存再被拒。
- **复现测试命令**（w8r 临时项目根 60MB 文件）：

  ```powershell
  # 临时项目根放 60MB big.bin，设 KOVAAKS_PROJECT_ROOT 后调用 read_project_source("big.bin")
  # 预期立即返回「文件过大」，实际先整份读入（Python 峰值分配 ≈60MB）再返回错误
  ```

- **真实报错日志**（w8r 探针实测）：

  ```
  临时项目根放 60MB 文件调用 read_project_source("big.bin")：0.04s 内 Python 峰值分配 60.0MB，
  然后才返回「文件过大（62914560 B > 2097152 B）」
  ```

- **预期行为**：函数注释明确「单次读取最大字节数（防止误读 target/ 下的巨大二进制或日志）」；应在读全文件前先 `stat` 检查大小或仅读取头部 `BINARY_SNIFF_BYTES` 字节嗅探。
- **关联模式**：无（资源上限校验顺序错误）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w8r）
- **修复说明**：已修复：`kovaaks_mcp_server.py` 前置 `st_size > 2MB` 拦截且 `_is_binary` 仅读头部 4KB，Windows 实测通过。

### QA-BUG-028 —— `qa/sce_census.py` 传相对 `--json-out/--md-out` 时 `os.makedirs('')` 崩溃

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`qa/sce_census.py:385/420` `write_reports`：`os.makedirs(os.path.dirname(json_out), exist_ok=True)`；CLI 传入无目录的相对文件名 `--json-out rel.json --md-out rel.md`（任意目录）时 `os.path.dirname` 返回 `''`，`os.makedirs('')` 抛 `FileNotFoundError [WinError 3]`；扫描/断言已全部完成后在写报告阶段崩溃 rc=1。
- **根因**：未对 `os.path.dirname(...)` 为空做 `or "."` / 跳过 `makedirs` 处理。
- **复现测试命令**：

  ```powershell
  py qa/sce_census.py --fixtures-only --no-fuzz --json-out rel.json --md-out rel.md
  ```

- **真实报错日志**（实测原样）：

  ```
  Traceback (most recent call last):
    File "%WORKSPACE%\Kovaaks Telemetry\qa\sce_census.py", line 482, in <module>
      sys.exit(main())
    File "%WORKSPACE%\Kovaaks Telemetry\qa\sce_census.py", line 457, in main
      write_reports(rows, meta, args.json_out, args.md_out)
    File "%WORKSPACE%\Kovaaks Telemetry\qa\sce_census.py", line 385, in write_reports
      os.makedirs(os.path.dirname(json_out), exist_ok=True)
  FileNotFoundError: [WinError 3] 系统找不到指定的路径。: ''
  ```

- **预期行为**：`--json-out/--md-out` 接受相对文件名时写到当前工作目录；目录为空时不得调用 `makedirs('')`。
- **关联模式**：无（CLI 路径边界）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w8r）
- **修复说明**：已修复：`qa/sce_census.py::write_reports` 在 `os.makedirs` 前判空父目录，Windows 实测通过。

### QA-BUG-029 —— 非有限相机/目标坐标 + 开火帧导致 `lock_intended_target` 空切片越界 panic

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：`src/math/projection_3d.rs:360` `close_candidates[0]`；公开入口 `analyze_session`（`src/exporter/ai_coach_schema.rs:642`，实时导出 `save_session_report_json` 调用）与 `build_session_replay`（`src/replay_recorder.rs:486`）同源触发。上游 `src/collector/memory_sampler.rs:1343-1356`（相机 pos/rot 从进程内存原始 f32 解码）与 `:1408-1427`（bot pos/vel）均无 `is_finite` 守卫。
- **根因**：当开火帧的相机旋转/位置或候选靶 pos 含 NaN/Inf 时，`sightline_angle_deg` 全为 NaN → `min_angle=NaN` → 过滤条件 `(ang - min_angle) <= 3.0` 全为 false → `close_candidates` 为空；仅对 `len()==1 || k==0` 提前返回，随后直接索引 `close_candidates[0]` 越界 panic。单靶场景同样触发。导出线程（`main.rs:1409` `thread::spawn(export_rounds)`）一旦 panic 会中断本局报告与回放侧车导出，后续采集回合也失去导出消费线程。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test qa_probe_audit qa_bug_029_non_finite_camera_frame_must_not_panic_export -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_029.log`）：

  ```
  test qa_bug_029_non_finite_camera_frame_must_not_panic_export ...
  thread 'qa_bug_029_non_finite_camera_frame_must_not_panic_export' (5696) panicked at src\math\projection_3d.rs:360:40:
  index out of bounds: the len is 0 but the index is 0
  [QA-BUG-029] cam_rot NaN + shot frame: catch_unwind is_ok=false

  thread 'qa_bug_029_non_finite_camera_frame_must_not_panic_export' (5696) panicked at tests\qa_probe_audit.rs:196:5:
  非有限相机旋转导致 analyze_session panic（导出线程崩溃）
  ```

  w10r 探针补充：`cam_rot1_inf / cam_pos0_nan / cam_pos1_inf / bot0_pos0_nan / bot0_pos_inf` 均令 `analyze_session` 与 `build_session_replay` 同时 PANIC；400 轮混沌 fuzz 中 36/400 `analyze_session` panic、214/400 `build_session_replay` panic，其中 37 次落在 `projection_3d.rs:360:40`。
- **预期行为**：任意非有限输入（来自进程内存读取或损坏缓存）不得 panic；应在采样层或 `lock_intended_target`/角度计算处对非有限值守卫（跳过/视为无候选）并保证导出线程不因单局异常值死亡。
- **关联模式**：BUG-PATTERN-05 邻域（非有限数值缺守卫导致崩溃）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w10r）
- **修复说明**：已修复：`src/collector/memory_sampler.rs` 与 `src/math/projection_3d.rs` 过滤非有限相机/目标坐标并对空候选提前返回 `None`；`qa_bug_029` 已转常驻守卫通过。

### QA-BUG-030 —— MCP `read_telemetry_data` 对脏字段/脏侧车未捕获异常，且 `duration_ms` 过大时 2s 窗口循环无上界挂死

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`kovaaks_mcp_server.py:866-871`（`int(integrity.get("opening_baseline_compensated_fired") or 0)`）；`:434` `int(duration_ms)`、`:441` `while w0 < duration_ms and frames`（步长固定 2000ms）；`:350` `int(m["target_uid"])`；`:462-475` 事件字段 `int(...)`；`:751` 直读侧车分支 `_build_replay_ai_digest_py` 无 try；`:638` `_replay_summary` 仅捕获 `(OSError, ValueError)`，`TypeError` 逃逸。外部/手工修改/同步损坏的会话 JSON 或侧车经 `read_telemetry_data` 触发。
- **根因**：多处直接 `int()` 强转外部 JSON 字段未做类型校验/捕获；`_build_replay_ai_digest_py` 以固定 2000ms 步长遍历 `duration_ms`，未按 `frames` 数量或最大窗口数约束，`duration_ms=10^12` 且 `frames` 非空即形成约 5×10^8 次循环，工具调用长期不返回（MCP server 挂死/CPU 占满）。
- **复现测试命令**：

  ```powershell
  py - <<'PY'
  import sys, json, tempfile, os
  from pathlib import Path
  sys.path.insert(0, '.')
  import kovaaks_mcp_server as m
  root = Path(tempfile.mkdtemp(prefix='kw_mcp_dirty_'))
  (root/'rep.json').write_text(json.dumps({'session_meta': {'scenario_name':'X','timestamp_utc':'2026-12-12T10:00:00Z','duration_sec':60.0,'integrity_check':{'opening_baseline_compensated_fired':'abc'}}}), encoding='utf-8')
  os.environ['KOVAAKS_PROJECT_ROOT'] = str(root)
  print(m.read_telemetry_data('rep.json'))
  PY
  ```

- **真实报错日志**（实测原样；侧车场景见 w10r 探针记录 `%TEMP%\w10r_probe_record\mcp_out.txt`）：

  ```
  UNCAUGHT: ValueError invalid literal for int() with base 10: 'abc'
  ```

  w10r 补充：侧车直读 `target_catalog=[{"target_uid":"x"}]` / `duration_ms="abc"` / `duration_ms=NaN` → 未捕获 `ValueError`；`anchor_pos_cm=["a","b"]` → 未捕获 `TypeError: can only concatenate str (not "int") to str`（穿透 `except (OSError, ValueError)`）；`duration_ms=10**12` 且 `frames` 非空 → 探针运行超 129 秒未返回被终止。
- **预期行为**：外部 JSON 异常应统一返回 `{"status":"error"}` 或 `parse_error` 摘要，不得向外抛未捕获异常；回放摘要窗口循环必须有上界（受 `frames` 长度/最大窗口数约束），损坏 `duration_ms` 不得导致工具挂死。
- **关联模式**：BUG-PATTERN-06 邻域（外部 JSON 解析异常未隔离）+ 资源上限缺失
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w10r）
- **修复说明**：已修复：`kovaaks_mcp_server.py` 对外部 JSON / 侧车安全解析并给回放 2s 窗口/L3 行数设硬上界，Windows 实测通过。

### QA-BUG-031 —— 外部 `coach_state.json` 的 `active_prescription.created_at` 非 ASCII 本地化日期触发字节切片 panic

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：`src/gui/coach_export.rs:147-148` `evaluate_prescription_progress`：`if rx.created_at_epoch_ms == 0 && rx.created_at.len() >= 10 { Some(&rx.created_at[..10]) }`；外部/本地 Agent/用户写入的 `state/coach_state.json`（`load_coach_state` 仅 serde 解析）→ Overview 页与 AI Coach 页渲染 `render_active_prescription_card`（`coach_export.rs:5669`）每帧调用。
- **根因**：对 `created_at` 按字节长度判断后直接用 `[..10]` 切片，未校验 UTF-8 字符边界；`created_at_epoch_ms` 是 `#[serde(default)]`，缺省 0 时进入回退分支。`created_at` 为含多字节字符的本地化日期（如 `"2026年12月16日 10:00"`）→ 第 10 字节落在 `'月'` 内部 panic（egui 帧更新线程崩溃）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_031_prescription_progress_must_not_slice_created_at_by_bytes -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_031_033.log`）：

  ```
  thread 'gui::coach_export::audit_qa_probes::qa_bug_031_prescription_progress_must_not_slice_created_at_by_bytes' (31956) panicked at src\gui\coach_export.rs:148:28:
  end byte index 10 is not a char boundary; it is inside '月' (bytes 9..12 of string)
  [QA-BUG-031] catch_unwind is_ok=false

  thread 'gui::coach_export::audit_qa_probes::qa_bug_031_prescription_progress_must_not_slice_created_at_by_bytes' (31956) panicked at src\gui\coach_export.rs:7558:9:
  非 ASCII created_at 触发 &created_at[..10] panic，Overview / AI Coach 页面帧更新崩溃
  ```

- **预期行为**：外部 `coach_state.json` 的日期字符串异常时应安全降级为 `None`（不过滤或回退默认日），不得 panic 导致 GUI 崩溃；应使用 `str::get(..10)` / 字符边界校验。
- **关联模式**：BUG-PATTERN-01（外部字符串按字节下标切片）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w7r/w9）
- **修复说明**：已修复（防御性加固，实际触发需绕过官方写入器）：`src/gui/coach_export.rs::evaluate_prescription_progress` 改用 `get(..10).filter(|s| s.is_ascii())`；`qa_bug_031` 已转常驻守卫通过。

### QA-BUG-032 —— 六维全低分仍产出「表现突出」亮点（亮点/短板门禁首项恒通过，中性兜底不可达）

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/gui/local_insights.rs:637-640`（单局）与 `:1668-1671`（周期聚合）；任意完整 3D 局由 Rating 页 / HTML 战报调用 `compute_local_session_insights`；当六维最高分 `< 70` 时最高分维度仍被标成「表现突出（N 分）」。
- **根因**：门禁写作 `if best.score < 70 && !highlights.is_empty() { break; }`：首轮 `highlights.is_empty()` 恒真→条件恒假→首元素无条件入列；中性兜底 `if highlights.is_empty()` 因此永远不可达（dimensions 恒 6 项）。同类对称错误：`:667`/`:1686` 的 `if weak.score >= 88 && !issues.is_empty()` / `>= 78` 让首项恒通过，六维全强时仍产出「短板优先关注：…（90 分）」/「Period Bottleneck」。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_032_all_low_dimensions_must_not_claim_stands_out -- --ignored --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  test gui::local_insights::tests::qa_bug_032_all_low_dimensions_must_not_claim_stands_out ... [QA-BUG-032] dims=[("命中控制", 25), ("急停控枪", 28), ("直度与微调", 30), ("反应与节奏", 32), ("动作平滑", 28), ("全程稳定", 32)] highlights=["反应与节奏 表现突出（32 分）"]

  thread 'gui::local_insights::tests::qa_bug_032_all_low_dimensions_must_not_claim_stands_out' (31768) panicked at src\gui\local_insights.rs:2168:9:
  六维全低分仍产出「表现突出」亮点：max_score=32, highlights=["反应与节奏 表现突出（32 分）"]
  ```

- **预期行为**：`best.score < 70` 即停止收集亮点（全部低于阈值时退回「遥测基线已建立」中性兜底）；短板维度 `>= 88/78` 时同理不得称为短板。
- **关联模式**：逻辑门禁顺序错误（无对应既有模式）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w7r）
- **修复说明**：已修复：`src/gui/local_insights.rs` 修正单局/周期亮点与单局短板门禁（注：周期短板 `:1689` 原本已有 `>= 82` 拦截）；`qa_bug_032` 已转常驻守卫通过。

### QA-BUG-033 —— 全程稳定维度 `acc_drift` 为 `[-1,0)` 时显示非法符号 `+-0.5%`

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/gui/local_insights.rs:521-524`：`if acc_drift >= -1.0 { format!("+{:.1}%", acc_drift) } else { ... }`；完整局分段数 ≥2 且首段 ACC 略高于末段（如 80.0 → 79.5，实机常见）→ 输出 `"+-0.5%"`（-0.04 时 `"+-0.0%"`），展示在 Rating 分项卡与 HTML 战报。
- **根因**：符号判断阈值应为 `acc_drift >= 0.0`，误写为 `>= -1.0`，导致负数仍加 `+` 前缀。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --lib qa_bug_033_negative_acc_drift_must_not_render_plus_minus -- --ignored --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  test gui::local_insights::tests::qa_bug_033_negative_acc_drift_must_not_render_plus_minus ... [QA-BUG-033] consistency metric_value="+-0.5%"

  thread 'gui::local_insights::tests::qa_bug_033_negative_acc_drift_must_not_render_plus_minus' (31968) panicked at src\gui\local_insights.rs:2191:9:
  负向小漂移显示为非法符号 "+-0.5%"
  ```

- **预期行为**：仅 `acc_drift >= 0.0` 时加 `+`，负值原样格式化（或保留一位小数显示 `-0.5%` / `-0.0%` 需避免负零）。
- **关联模式**：无（符号格式化边界）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w7r）
- **修复说明**：已修复：`src/gui/local_insights.rs` 修正 `acc_drift` 符号格式化消除 `+-0.5%` / `-0.0%`；`qa_bug_033` 已转常驻守卫通过。

### QA-BUG-034 —— 官方 0 击杀非光束局疲劳分段 `avg_ttk_ms` 仍由启发式伪击杀派生

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/exporter/ai_coach_schema.rs:785-787`（非光束分支把启发式 `kills` 直接传给 `analyze_target_switching` / `compute_fatigue_segments`，未像光束分支 `:740-744` 用 `resolved_kills_total > 0` 拦截）；公开入口 `analyze_session(&frames, Some(&perf))`，`perf_file_matched=true && official_kills=0`、`official_shots=4/4`、bot 单帧位移 >400cm 触发启发式伪击杀。数据源为本仓既有用例 `test_zero_official_kills_suppresses_heuristic_false_kills`（`ai_coach_schema.rs:2004`）。
- **根因**：官方 0 击杀真值只清零 `overall_summary` 三项 TTK，派生字段仍使用未过滤的启发式 `kills`：`reaction_analyzer.rs:104-143` 的疲劳分段 `avg_ttk_ms` 得到 `130.0 ms`，`switching_analyzer.rs:213-252` 的过杀停火延迟也可能被伪击杀派生（w3r 探针同工况观测 `avg_overkill_stop_delay_ms=120.0`）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test qa_probe_audit qa_bug_034_zero_official_kills_must_not_leak_into_overkill_and_fatigue_ttk -- --ignored --nocapture
  ```

- **真实报错日志**（原样；完整输出见 `/tmp/qa_bug_034_036.log`）：

  ```
  test qa_bug_034_zero_official_kills_must_not_leak_into_overkill_and_fatigue_ttk ... [QA-BUG-034] kills=0 ttk=(0,0,0) overkill=0 seg_ttk=[130.0]

  thread 'qa_bug_034_zero_official_kills_must_not_leak_into_overkill_and_fatigue_ttk' (15220) panicked at tests\qa_probe_audit.rs:278:5:
  官方 0 击杀局疲劳分段 avg_ttk_ms 必须为 0：[130.0]
  ```

- **预期行为**：`resolved_kills_total == 0` 时所有 kill 派生指标（疲劳分段 TTK、过杀停火延迟等）必须为 0 / 默认值，不得由启发式伪击杀泄漏（契约 telemetry_and_qa.md §2「kills_total == 0 时 TTK 三项强制 0.0」及光束分支同口径）。
- **关联模式**：BUG-PATTERN-14（启发式回退缺少因果前置条件）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w3r）
- **修复说明**：已修复：`src/exporter/ai_coach_schema.rs` 非光束 `resolved_kills_total == 0` 时向转火与疲劳分段传 `&[]`；`qa_bug_034` 已转常驻守卫通过。

### QA-BUG-035 —— 180° 反向开火投影落到靶心 `r_norm≈0`，热力图计为 100% bullseye

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/math/projection_3d.rs:210-223`（`project_aim_onto_bot` 回退分支：`cos_theta <= 1e-5` 时用 `dot(u_aim, right) * distance / r_eff` 计算 `u/v/r`；当瞄准方向与目标方向相反 180° 时点积为 0）→ `src/analytics/heatmap.rs:160-207` 无 `angle_to_center_deg` 门槛直接按 `u/v/r` 计入质心/象限/环带/玫瑰图 → `ai_coach_schema.rs:793-814` 写入 `shot_events`。公开入口 `analyze_session`：单 bot `[1000,0,0]`、`cam_rot=[0,180,0]`、开火一次（空枪）。
- **根因**：偏离目标背面 90°~180° 时 `dot(u_aim, right)=0`，回退投影得到 `r_norm≈0`（看起来正中靶心），而实际上该枪在目标背后 180°、不可能命中；`is_hit=false` 但几何投影/热力图/命中落点统计全部记成 bullseye。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test qa_probe_audit qa_bug_035_backward_shot_must_not_project_to_bullseye -- --ignored --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  test qa_bug_035_backward_shot_must_not_project_to_bullseye ... [QA-BUG-035] is_hit=false r_norm=0.000000000000004082021 u=0.000000000000004082021 v=0 radial=RadialZonePct { bullseye_0_to_0_33: 100.0, inner_ring_0_33_to_0_66: 0.0, outer_edge_0_66_to_1_0: 0.0, near_miss_1_0_to_1_5: 0.0, far_miss_gt_1_5: 0.0 }

  thread 'qa_bug_035_backward_shot_must_not_project_to_bullseye' (14492) panicked at tests\qa_probe_audit.rs:323:5:
  180° 反向脱靶不应投影到 r_norm≈0 靶心（r_norm=0.000000000000004082021，bullseye=100%）
  ```

- **预期行为**：视角与目标方向夹角超过 90°（尤其 180° 反向）的枪必须落入远脱靶区（`r_norm > 1.5`）或标记为无效/背向投影，不得计入 bullseye、象限玫瑰图与命中质心。
- **关联模式**：BUG-PATTERN-05 邻域（退化几何投影落回合法 0 值）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w3r）
- **修复说明**：已修复：`src/math/projection_3d.rs` 与 `src/analytics/heatmap.rs` 对背向 `cos_theta <= 1e-5` / `angle >= 90°` 强制归入 `far_miss_gt_1_5`；`qa_bug_035` 已转常驻守卫通过。

### QA-BUG-036 —— 光束疲劳分段跨段计数器差归属错误，`acc_pct` 可达 101%（越界 >100%）

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/analytics/reaction_analyzer.rs:192-217`（`compute_beam_fatigue_segments` 分段计数：`in_window` 只作用于当前帧 `frames[k]`，但段首帧 `k` 仍与段外 `frames[k-1]` 做计数器差，把上一段射击/本段到达的命中或本段发出的开火跨段归属）；`:242-243` `hit_span * 100 / fired_span` 未 clamp。公开入口 `analyze_session`：6s@2ms 帧、每 20ms 一发，仅第 4s 分段边界一次正常跨帧写撕裂（第 1999 帧 fired+1、第 2000 帧 hit+1）。
- **根因**：分段边界处 `frames[k-1]` 属于上一段却作为本段基线；一次跨帧撕裂即可让某段命中计数 > 开火计数，产出非法 `acc_pct=101.0`；另该段计数未跳过 `weapon_counter_valid==false`/换武器帧（与 `compute_counter_spans` 口径不一致）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test qa_probe_audit qa_bug_036_beam_fatigue_segment_acc_must_stay_within_100 -- --ignored --nocapture
  ```

- **真实报错日志**（原样）：

  ```
  test qa_bug_036_beam_fatigue_segment_acc_must_stay_within_100 ... [QA-BUG-036] is_beam=true segs=[100.0, 100.0, 101.0]

  thread 'qa_bug_036_beam_fatigue_segment_acc_must_stay_within_100' (31416) panicked at tests\qa_probe_audit.rs:387:5:
  疲劳分段 acc_pct 越界（>100%）：[100.0, 100.0, 101.0]
  ```

  w3r 探针同工况：`segs=[([0,2],100.0), ([2,4],99.0099), ([4,6],100.9901)]`。
- **预期行为**：疲劳分段 `acc_pct` 必须落在 `[0, 100]`；每段命中/开火必须同窗归属（段首帧不跨段取上一段基线），并跳过无效/换武器帧或与 `compute_counter_spans` 统一口径。
- **关联模式**：BUG-PATTERN-04 邻域（计数器基线与分段边界混叠）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w3r）
- **修复说明**：已修复：`src/analytics/reaction_analyzer.rs::compute_beam_fatigue_segments` 改为段内独立基线并校验同武器计数器与 `[0, 100]` 钳制；`qa_bug_036` 已转常驻守卫通过。

### QA-BUG-037 —— 半透明填充大量误用 `Color32::from_rgba_unmultiplied`（线性预乘偏实，存量契约违背）

- **严重级别**：P2
- **状态**：FIXED
- **触发入口**：`src/gui/pages/overview.rs:1751-1752`（最近分数样条面积渐变 alpha 72/4）、`:1786`（今日节点光晕 45）、`:1807`（悬停竖线 95）；`src/gui/widgets.rs:597`（分段胶囊 hover 白 10）；`src/gui/coach_export.rs:4162`（档位胶囊 hover 白 10）、`src/gui/storage_panel.rs:566`（确认横幅红 22）、`src/gui/app.rs:6985/7039/6124/8514`、`src/gui/tabs/progression.rs:715`、`src/gui/tabs/heatmap.rs:119`、`src/gui/replay_panel.rs` 多处叠加层等。全仓 `src/gui` 共 52 处调用，其中 48 处为非黑色半透明填充。
- **根因**：`docs/contracts/gui_and_coach.md` / `AGENTS.md §1.8.9` 明确「`Color32::from_rgba_unmultiplied` 在深色底偏实（且锁定版本非 const fn），半透明须用 `palette::tint()`」。锁定 `ecolor 0.28.1` 实现在线性空间预乘后转回 gamma：`from_rgba_unmultiplied(255,255,255,10)` 生成预乘 `(56,56,56,10)`，而 `palette::tint(WHITE,10)` 为 `(10,10,10,10)`，低 alpha 白/强调色在深色底实际覆盖明显偏实；`(248,113,113,22)` 生成 `(80,32,32,22)`。属存量视觉债务（非本轮未提交改动引入），但违背明文红线并造成渐变/悬停高亮观感失真。
- **复现测试命令 / 证据**：

  ```powershell
  Select-String -Path src\gui\*.rs,src\gui\pages\*.rs,src\gui\tabs\*.rs -Pattern "from_rgba_unmultiplied" | Measure-Object
  ```

  ```
  Count : 52（其中 48 行不含 0, 0, 0 黑色阴影）
  ```

- **预期行为**：所有半透明主题/语义色填充统一使用 `palette::tint(color, alpha)`（gamma 空间预乘）；仅纯黑阴影等明确无害处可保留 `from_rgba_unmultiplied`。
- **关联模式**：BUG-PATTERN-09（颜色透明度走线性空间预乘）
- **首次发现**：2026-12-16（v1.4.3 全仓严格审计 · w9/w7r）
- **修复说明**：已修复（本地）：`src/gui/` 全部 47 处非黑 `from_rgba_unmultiplied` 已迁移至 `palette::tint()` / `from_rgba_premultiplied`（`lerp_color`），并纠正 `paint_event_marker` 双重缩放；仅余 4 处纯黑阴影与 2 处注释。

---

## 2.1 已验证为**非缺陷**的预判（避免修复 Agent 重复排查）

| 预判盲区 | 实测结论 | 守卫用例 |
| :--- | :--- | :--- |
| 负回血（`HealthRegenPerSec < 0`）自动死亡 + 未匹配官方成绩会产生伪击杀 | **未复现**：`kills_total == 0`，`detect_kills` 未把「血量归零 / Actor 更替」当作击杀 | `stress_d_negative_regen_unmatched_must_not_fake_kills`（已转为常驻回归守卫） |
| 0 开枪 / 全空枪 / 极短局 / 200 秒超长局 / 暂停 + 时间戳重复乱序 / 特殊字符项目名 / 截断 `.sce` 触发 panic 或非法指标 | **未复现**：全链路无 panic，无 `NaN`/`Inf`/负时长，命中 ≤ 射击，比例全部落在合法区间 | `tests/seed_mutation_stress_test.rs` 常规用例（10 passed） |
| 回放侧车 `duration_ms` 与 `Σ dt_ms` 不一致 / UID 稀疏或越界 / 事件 UID 悬空 | **未复现**：25000 帧超长局仍自洽，且 `is_truncated_window == true` 正确置位 | `assert_replay_invariants`（每局调用） |

---

## 3. 已知缺陷探针（`#[ignore]` 约定）

为保证一键门禁保持可用、同时不丢失已确认缺陷的可复现性，**命中真实缺陷的断言用例按以下约定处理**：

1. 用例保留在测试文件中，**不删除、不弱化断言**，仅加 `#[ignore = "QA-BUG-xxx：<摘要>（等待修复 Agent）"]`。
2. 复现命令统一为 `cargo test --test <suite> <case_name> -- --ignored`（门禁第 6 步会自动跑一遍并把结果写入 `qa/last_gate_report.json` 的 `known_bug_probes`，**不判定门禁失败**）。
3. 修复 Agent 修完后：**移除 `#[ignore]`**，把本文件状态改为 `FIXED`，门禁必须重新全绿。

> 红线：禁止用「改断言迁就实现」的方式让探针变绿；禁止把 `#[ignore]` 当作长期豁免（超过一个发布周期未修复需升级为 P0 并在 `NOW.md` 挂待办）。

**当前状态（2026-12-17）**：QA-BUG-001 至 QA-BUG-037 均为 `FIXED`。QA-BUG-007 已移除 `#[ignore]`，全语料几何检查纳入常驻回归。

> 补充（2026-12-10 返工）：依赖**本机 Steam 语料**的 3 条常驻用例（`sce_workshop_scenarios_must_be_reachable_by_production_lookup` / `sce_all_map_data_files_must_not_silently_degrade` / `sce_non_utf8_scenario_must_not_silently_lose_geometry`）在语料或游戏目录缺失时**打印提示并跳过**，保证无游戏环境的 `cargo test` 全绿；环境无关的强断言回归由 `src/collector/sce_map_loader.rs` 临时目录单测与 `tests/fixtures/scenarios/` 归档用例保证。

---

## 4. 新条目模板

````markdown
### QA-BUG-00X —— <一句话摘要>

- **严重级别**：P0 / P1 / P2
- **状态**：FIXED
- **触发入口**：`<文件路径>::<函数>`（数据来源：<真实输入路径>）
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test <suite> <case_name> -- --ignored --nocapture
  ```

- **真实报错日志**：

  ```
  <原样粘贴>
  ```

- **预期行为**：<不变量>
- **关联模式**：BUG-PATTERN-xx
- **首次发现**：2026-12-09（QA 基建第 N 项）
- **修复说明**：（修复 Agent 填写）
````
