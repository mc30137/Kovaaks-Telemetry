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
| QA-BUG-001 | P1 | CONFIRMED | 创意工坊 `.sce` 在生产查找入口下永远命中不到（steamapps 层级推导错位），186 个场景回放几何静默降级 | `src/collector/sce_map_loader.rs::find_sce_file` |
| QA-BUG-002 | P2 | CONFIRMED | 非 UTF-8（带 8 字节二进制头）的 `.sce` 被 `read_to_string` 静默丢弃几何 | `src/collector/sce_map_loader.rs::load_scenario_map_boxes` |
| QA-BUG-003 | P2 | CONFIRMED | 新版 JSON 格式 `[Map Data]` 未被解析器支持，112/215 真实场景静默产出空几何 | `src/collector/sce_map_loader.rs::parse_sce_map_boxes` |
| QA-BUG-004 | P1 | CONFIRMED | 未匹配官方成绩时，`>16` 靶槽位更替被 `detect_kills` 当作击杀，零开火局产生 304 个伪击杀与伪 TTK | `src/analytics/switching_analyzer.rs::detect_kills` |
| QA-BUG-005 | P1 | CONFIRMED | `detect_beam_tracking_session` 签名一/二无连续性守卫，≥40 发/秒 burst + 秒级停火被误判为连续光束，逐发数据被清空 | `src/exporter/ai_coach_schema.rs::detect_beam_tracking_session` |

---

## 2. 缺陷详情

### QA-BUG-001 —— 创意工坊 `.sce` 在生产查找入口下永远命中不到

- **严重级别**：P1
- **状态**：CONFIRMED
- **触发入口**：`src/collector/sce_map_loader.rs::find_sce_file` ← `load_scenario_map_boxes` ← `src/gui/app.rs:1473` / `src/gui/app.rs:1522`（回放 3D 靶室背景几何）。数据来源：本机 `D:\STEAM\steamapps\workshop\content\824270\<item_id>\*.sce`（186 个）。
- **根因（只读分析，未改代码）**：`detect_kovaaks_game_dir()`（`perf_watcher.rs::check_fps_aim_trainer_dir`）返回的是**内层数据根** `...\steamapps\common\FPSAimTrainer\FPSAimTrainer`；而 `find_sce_file` 用 `game_dir.parent().and_then(|p| p.parent())` 推导 `steamapps`，得到 `...\steamapps\common`，于是创意工坊搜索根被错算为 `...\steamapps\common\workshop\content\824270`（不存在）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_workshop_scenarios_must_be_reachable_by_production_lookup -- --ignored --nocapture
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
- **修复说明**：（待修复 Agent）

### QA-BUG-002 —— 非 UTF-8 `.sce`（带 8 字节二进制头）被静默丢弃几何

- **严重级别**：P2
- **状态**：CONFIRMED
- **触发入口**：`src/collector/sce_map_loader.rs::load_scenario_map_boxes`（`std::fs::read_to_string(path).ok()` → `unwrap_or_default()`）。数据来源：本机 3 个带二进制头的工坊 `.sce`：`uv VBR Micro 2ts.sce`、`1w2ts Pasu Perfected Goated.sce`、`eth 1w4tes Micro.sce`（头部 `e6 ac 5b f5 01 00 00 00` + 长度，其后为正常文本）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_non_utf8_scenario_must_not_silently_lose_geometry -- --ignored --nocapture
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
- **修复说明**：（待修复 Agent）

### QA-BUG-003 —— 新版 JSON 格式 `[Map Data]` 未被解析器支持，112/215 真实场景静默产出空几何

- **严重级别**：P2
- **状态**：CONFIRMED
- **触发入口**：`src/collector/sce_map_loader.rs::parse_sce_map_boxes`（只识别旧版 `brush` / `vertices` / `faces` 文本结构）。数据来源：本机 104 个工坊 `.sce` 的 `[Map Data]` 为 JSON（顶层键 `materialSets` / `objects` / `version`，`objects[].location|rotation|scale|mesh|type`，**无 `vertices` 行**）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test sce_bulk_parse_test sce_all_map_data_files_must_yield_geometry -- --ignored --nocapture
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
- **备注**：112 = 104（JSON 格式）+ 8（`[Map Data]` 内无可用 `vertices`，如 `1w2ts Pasu Perfected Goated.sce` / `eth 1w4tes Micro.sce`）。
- **关联模式**：BUG-PATTERN-06（解析失败静默跳过）
- **首次发现**：2026-12-09（QA 基建第 3 项）
- **修复说明**：（待修复 Agent）

### QA-BUG-004 —— 未匹配官方成绩时，>16 靶槽位更替被误判为击杀（零开火局 304 个伪击杀 + 伪 TTK）

- **严重级别**：P1
- **状态**：CONFIRMED
- **触发入口**：`src/analytics/switching_analyzer.rs::detect_kills` ← `src/exporter/ai_coach_schema.rs::analyze_session`（`perf_file_matched == false && official_shots_fired == 0` 时回退启发式击杀数）。合成语料：`tests/seed_mutation_stress_test.rs::stress_d_slot_churn_beyond_16_targets_must_not_fake_kills`（16 槽位、每 500 ms 整体换一批 Actor、**全程 0 开火 / 0 命中 / 从未按开火键**、10 秒）。
- **根因（只读分析，未改代码）**：`MAX_TRACKED_BOTS = 16`，采样层每帧只保留前 16 个槽位；密集场景中 Actor 在槽位间更替，`detect_kills` 在下一帧找不到 `prev_bot` 时走「目标消失 = 击杀」分支，**不校验该消失是否由玩家射击造成**（射击数 / 命中数全程为 0）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test seed_mutation_stress_test stress_d_slot_churn_beyond_16_targets_must_not_fake_kills -- --ignored --nocapture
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
- **修复说明**：（待修复 Agent）

### QA-BUG-005 —— 高频 burst + 秒级停火被误判为连续光束，逐发数据被不可恢复清空

- **严重级别**：P1
- **状态**：CONFIRMED
- **触发入口**：`src/exporter/ai_coach_schema.rs::detect_beam_tracking_session`（签名一「中位间隔 ≤ 25 ms」与签名二「中位 ≤ 45 ms + 批量写入」**均无连续性守卫**，命中即刻 `return true`）→ `analyze_session` 走光束口径（`shot_events` 置空、`flick_kinetics` / `reaction_time_funnel_ms` / `directional_anisotropy_8way` / `click_disturbance` 归零）。合成语料：`tests/seed_mutation_stress_test.rs::probe_high_freq_burst_with_pauses_must_not_be_beam`（6 段 × 20 发 20 ms burst，段间 3 秒停火）。
- **复现测试命令**：

  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  cargo test --test seed_mutation_stress_test probe_high_freq_burst_with_pauses_must_not_be_beam -- --ignored --nocapture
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
- **修复说明**：（待修复 Agent）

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
