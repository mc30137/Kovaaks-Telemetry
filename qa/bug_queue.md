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
| QA-BUG-007 | P2 | CONFIRMED | 新版 JSON `[Map Data]` 的几何解析待引擎侧语义确认（显式诊断已闭环，几何仍降级） | `src/collector/sce_map_loader.rs::parse_sce_map_boxes` |

---

## 2. 缺陷详情

### QA-BUG-001 —— 创意工坊 `.sce` 在生产查找入口下永远命中不到

- **严重级别**：P1
- **状态**：FIXED
- **触发入口**：`src/collector/sce_map_loader.rs::find_sce_file` ← `load_scenario_map_boxes` ← `src/gui/app.rs:1473` / `src/gui/app.rs:1522`（回放 3D 靶室背景几何）。数据来源：本机 `D:\STEAM\steamapps\workshop\content\824270\<item_id>\*.sce`（186 个）。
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
  Tile Frenzy  (D:\STEAM\steamapps\workshop\content\824270\1352676992\Tile Frenzy.sce)
  Tile Frenzy Mini  (D:\STEAM\steamapps\workshop\content\824270\1521448699\Tile Frenzy Mini.sce)
  Ascended Tracking 90 Small  (D:\STEAM\steamapps\workshop\content\824270\1563028985\Ascended Tracking 90 Small.sce)
  Ascended Tracking v3  (D:\STEAM\steamapps\workshop\content\824270\1589530283\Ascended Tracking v3.sce)
  Pokeball Frenzy Auto Small  (D:\STEAM\steamapps\workshop\content\824270\1614233702\Pokeball Frenzy Auto Small.sce)
  Tile Frenzy 180 Strafing 200 Percent Tracking  (D:\STEAM\steamapps\workshop\content\824270\1622704051\Tile Frenzy 180 Strafing 200 Percent Tracking.sce)
  Jumbo 1wall6targets TE  (D:\STEAM\steamapps\workshop\content\824270\1644785403\Jumbo 1wall6targets TE.sce)
  1w2ts reload  (D:\STEAM\steamapps\workshop\content\824270\1779358976\1w2ts reload.sce)
  fuglaaPressure  (D:\STEAM\steamapps\workshop\content\824270\1836716316\fuglaaPressure.sce)
  Close LS Easy Dodge  (D:\STEAM\steamapps\workshop\content\824270\1845089024\Close LS Easy Dodge.sce)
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
- **状态**：FIXED（按「显式诊断信号」路径收敛；新版 JSON 几何仍待引擎侧语义确认）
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

### QA-BUG-007 —— 新版 JSON `[Map Data]` 的几何解析待引擎侧语义确认（显式诊断已闭环）

- **严重级别**：P2
- **状态**：CONFIRMED
- **触发入口**：`src/collector/sce_map_loader.rs::parse_sce_map_boxes`（只识别旧版 `brush` / `vertices` / `faces` 文本结构）。数据来源：本机 112 个工坊 `.sce` 的 `[Map Data]` 为 JSON（顶层键 `materialSets` / `objects` / `version`）。
- **与 QA-BUG-003 的边界**：QA-BUG-003 的**显式诊断**已闭环（`load_scenario_map` → `app.rs` → `ReplaySequence::map_status` → 回放页提示）；本条只登记**几何解析本身**仍待后续，不允许用「改断言迁就实现」把它伪装成已修复。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_all_map_data_files_must_yield_geometry -- --ignored --nocapture
  ```

- **真实报错日志**（原样；探针保留原始断言，仅挂 `#[ignore]`）：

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
- **阻塞原因**：`objects[].rotation` 三分量语义与各 `mesh` 基尺寸缺乏引擎侧规范；双格式同名地图位置集合 0 匹配，无法反推。强行产出几何会得到比自适应兜底更误导的错误房间几何。
- **关联模式**：BUG-PATTERN-06（解析失败静默跳过）
- **首次发现**：2026-12-09（QA 基建第 3 项 · `.sce` 批量扫雷；2026-12-10 终审复核时从 QA-BUG-003 中拆分登记）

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

**当前状态（2026-12-10 返工后）**：QA-BUG-001 ~ QA-BUG-006 全部 `FIXED`，对应的常驻回归守卫均已移除 `#[ignore]` 并由 `cargo test` 默认执行；**QA-BUG-007（新登记）为 `CONFIRMED`**，其探针 `sce_all_map_data_files_must_yield_geometry` 按上述约定挂 `#[ignore]`（原始断言未删除、未弱化），门禁第 7 步会把它写入 `known_bug_probes.still_failing` 且**不判定门禁失败**。

> 补充（2026-12-10 返工）：依赖**本机 Steam 语料**的 3 条常驻用例（`sce_workshop_scenarios_must_be_reachable_by_production_lookup` / `sce_all_map_data_files_must_not_silently_degrade` / `sce_non_utf8_scenario_must_not_silently_lose_geometry`）在语料或游戏目录缺失时**打印提示并跳过**，保证无游戏环境的 `cargo test` 全绿；环境无关的强断言回归由 `src/collector/sce_map_loader.rs` 临时目录单测与 `tests/fixtures/scenarios/` 归档用例保证。

---

## 4. 新条目模板

````markdown
### QA-BUG-00X —— <一句话摘要>

- **严重级别**：P0 / P1 / P2
- **状态**：CONFIRMED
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
