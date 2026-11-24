# 任务包 E 交接文档（2026-11-24）

> 交接对象：主 Agent / 后续维护者。
> 分支：`feat/task-e-analytics-beam-and-box`，提交 `ce1f085`（父提交 `c7ba115` 为另一 harness 的 WIP 半成品）。
> 本文只记录**结论、证据与遗留问题**，不重复代码细节（代码注释已自带中文说明）。

---

## 1. 交付范围与门禁

| 项 | 状态 |
| :--- | :--- |
| 连续光束跟靶会话识别（解算层） | 已完成 |
| 开局 Bot/武器挂载首帧缺口缩小（采样层） | 已完成 |
| 首帧计数器基线补偿（导出层） | 已完成 |
| `dump-inspector --once` 开局取证打印 | 已完成 |
| 两个 release 构建零警告 | 通过（`kovaaks-telemetry` / `dump-inspector`） |
| `cargo test` | **39 项全过**（新增 12 项） |
| 实机对账（SmoothBot / Controlsphere / Whisphere / Pasu / StaticSwitchingVox） | 已取证（见第 3 节） |
| 实机对账（盒体 CubeBody） | **未完成**（见 4.2） |

改动文件：`src/exporter/ai_coach_schema.rs`、`src/analytics/reaction_analyzer.rs`（另一 harness 产出，本轮接入）、
`src/collector/memory_sampler.rs`、`src/bin/dump_inspector.rs`、`src/types.rs`（仅追加两个 `#[serde(default)]` 字段）。

---

## 2. 两个关键设计决策（务必保留，勿按旧任务书回退）

### 2.1 光束判定不能只用「跨度 > 事件数 × 2」

原始任务书（一）给出单判据 `counter_fired_span > event_fired * 2`。本地实机标定证明该判据对
`SmoothBot` / `VT Controlsphere` **永远不成立**——这两类光束每个 tick 只写 `+1`，`span == 事件数`：

| 场景 | 官方开火 | 遥测事件 | 事件间隔中位数 | 单帧增量 |
| :--- | ---: | ---: | ---: | :--- |
| SmoothBot Perfected Easier | 5311 | 4788 | 12.1 ms | 1 |
| VT Controlsphere Viscose | 5949 | 5945 | 10.1 ms | 1 |
| Whisphere Viscose | 29730 | 2991 | 20.6 ms | ≈10（批量写） |
| 1wall 6Targets（点击） | 102 | 102 | 563 ms | 1 |

故 `detect_beam_tracking_session` 采用双签名（任一成立即判定）：

1. **高频连发签名**：增量事件间隔中位数 ≤ `25ms`（≥ 40 发/秒）；
2. **批量写入签名**：中位间隔 ≤ `45ms` 且单帧增量 ≥ 2 的事件占比 ≥ 50% 且总跨度 > 事件数 × 2。

阈值两侧余量：最慢光束 20.6ms vs 阈值 25ms；最快点击 380ms vs 阈值 45ms。
**后果**：`StaticSwitchingVox` 实测也是光束扫掠（中位甩枪角 0.89°、主拉枪 6.1ms、99 tick/s），
会被判为光束，其 `target_switching` 三项归零（见 4.3）。

### 2.2 开局缺口补偿以官方计数为硬上界

补偿量 = `min(首帧计数器基线, 官方开火 − 遥测 span)`，命中同理。生效前提：
光束会话 + 官方成绩已匹配 + 帧窗内计数器单调不减（任何回落即视为跨回合残留，拒绝补偿）。
实机效果：SmoothBot 头部缺 314 发 → 补后 `5601/5601`；Vox 缺 28 发 → 补后 `3597/3597`。

---

## 3. 实机对账记录（E 版构建）

证据：`output/sessions/2026-11-24-e/*.json`、`output/telemetry_reconcile_2026-11-24_task_e.log`。

> 说明：这批数据原本写在临时独立工作树 `D:\Agent Workspace\Kovaaks Telemetry-E` 内（见 4.5），
> 该工作树已在交接时删除，7 局 JSON 与对账日志已复制到上述主仓路径，请勿重复排查「数据丢失」。

| 局 | 官方 | 遥测 | 偏差 | 基线补偿 | 光束标志 | 结论 |
| :--- | ---: | ---: | ---: | ---: | :--- | :--- |
| SmoothBot Voltaic Easy #1 | 5601 | 72 | −5529 | 0 | true | 帧窗错配（4.1） |
| SmoothBot #2 | 5601 | 5601 | 0 | +314 | true | 精确 |
| SmoothBot #3 | 5601 | 5601 | 0 | +314 | true | 精确 |
| StaticSwitchingVox #1 | 3608 | 5558 | +1950 | 0 | true | 帧窗错配（4.1） |
| StaticSwitchingVox #2 | 3597 | 3597 | 0 | +28 | true | 精确 |
| VT Pasu Novice S5 #1 | 121 | 0 | −121 | 0 | false | 帧窗仅 45 帧（4.1） |
| VT Pasu Novice S5 #2 | 119 | 121 | +2 | 0 | false | 点击口径完整 |

光束局的连带效果（已核对）：`shot_events` 由 4700–5400 条降为 **0 条**，`flick_kinetics` 全 0，
`reaction_time_funnel_ms` 全 0，`click_disturbance` 三项归零，疲劳分段改用全帧口径；
`tracking_analysis`（`velocity_gain≈0.98`、`time_on_target≈21.6%`）与 `accuracy_heatmap` 聚合统计保留。
Pasu 局保持 121 条甩枪、牵拉方向 `S`、TTFS 494ms，未被误判。

历史基线（旧口径，2026-11-22 / 11-24）：SmoothBot 每局偏差 −496 ~ −586，另有一局 **+144**（反向超计），
说明旧的事件计数口径在光束场景双向不稳定。

---

## 4. 遗留问题（按优先级）

### 4.1 【P0，冻结区】perf 与帧窗的 FIFO 配对在「有回合中断」时整体错位

- **现象**：某一局中断（无 `.perf`）时，其帧被入队暂存但永远等不到 perf；此后每个 perf 都配到**上一回合**的帧窗。
- **证据**：
  - `[14:04:25] 帧窗决策：stash 更接近官方开火数（导出 23421 帧，span=72，官方 5601）`
  - `[14:08:01] 帧窗决策：stash 更接近官方开火数（导出 27948 帧，span=5601，官方 3608）`（Vox 配到 SmoothBot 帧窗）
- **根因**：`src/main.rs:382` `pending_completed_frames.pop_front()` 严格 FIFO，假设「一 stash 对应一 perf」。
- **建议修法**：perf 到达时按 `perf_summary.timestamp_utc` 与各 stash 帧窗的时间范围做匹配（取覆盖该时间戳者），
  匹配失败再退回 FIFO；或在入队时记录该 stash 的回合起止时间用于配对。
- **涉及文件**：`src/main.rs`、`src/collector/perf_watcher.rs`（均为任务包 E 冻结区，本轮未改）。
- **注意**：`tests/perf_reconcile_test.rs` 4 个既有用例必须继续通过。

### 4.2 【P1】盒体 `CubeBody` 实机样本仍缺失

- 任务包 B 只验证过 `CylBody`（SmoothBot）与 `SphereBody`（Smoothsphere）。
- 确认方法：进入方块靶场景（推荐 `StaticSwitchingVox` 或 `1wall 6targets small`），执行
  `.\target\release\dump-inspector.exe --once`，看 `ActiveCollider: [CurrentBody(CubeBody)] ... Kind=Box`。
- 若拓扑打印正常但导出投影异常，重点核对 `accuracy_heatmap` 的 `r_norm` 分布（盒体为方形命中域，
  四角应出现 `|u|>0.8 且 |v|>0.8` 的命中样本；球体不会）。

### 4.3 【P2】光束 + 转火场景的口径取舍（需产品决策）

`StaticSwitchingVox` 为光束扫掠场景但击杀 109 次，当前光束分支把 `target_switching` 三项全部归零。
其中「过杀停火延迟（`avg_overkill_stop_delay_ms`）」与武器模式无关、对该场景最有价值；
另两项（路径效率、最近邻最优率）依赖离散子运动，光束下无意义。
可选方案：光束且 `kills_total > 0` 时保留过杀停火延迟，其余两项归零并加注释说明。

### 4.4 【P2】`AGENTS.md` 4.1 冻结契约未同步

`IntegrityCheck` 新增的 `opening_baseline_compensated_fired` / `opening_baseline_compensated_hit`
（均为 `#[serde(default)]`）与 `AiCoachSessionReport::is_beam_tracking_session` 尚未写入
`AGENTS.md` 第 4.1 节的契约代码块；任务包 E 的状态（2.4 / 第三部分）也未归档。
属于纯文档改动，建议单独一个 `docs:` 提交，避免与代码提交混在一起。

### 4.5 【P2】同一工作目录被两个任务包并发占用

本轮期间任务包 F 的 Agent 在同一工作树内切换分支（`feat/task-f-gui-modular-and-ux`）并持续修改
`src/gui/*`，导致：

- `target/release/kovaaks-telemetry.exe` 被 F 的构建占据，E 的实机构建一度无法落盘；
- 用户 21:19–21:54 的 23 局实际由 F/main 代码导出，全部缺 `is_beam_tracking_session` 字段（已作废，未计入第 3 节）。

处理方式：E 使用独立 `git worktree`（`D:\Agent Workspace\Kovaaks Telemetry-E`）构建与运行，主工作树未改动。
**建议**：任务包并行时一律使用 `git worktree`，并在 `AGENTS.md` 1.5 补充该约定。

### 4.6 【P2】单局 `span` 远小于官方的异常样本

`2026-11-24` 主仓数据中 `VT Controlsphere Viscose` 一局出现 `遥测 span=701 vs 官方 6000`，
帧窗仅约 7s。与 4.1 同源（帧窗选择），但表现为「窗口过短」而非「配对错误」，修 4.1 时一并复核。

### 4.7 【澄清】`VT_Pasu_Novice_S5_1795529539.json` 的「整局漏采」不是武器挂载问题

任务包 F 的文档（`main` 提交 `60bdd01` / `86e4edc`）把该局记为「武器句柄未挂载导致的整局漏采，
应在任务包 E 的开局挂载缺口项下复核」。实测根因不同，证据在 `output/telemetry_reconcile_2026-11-24_task_e.log`：

```
[14:12:19] 计数器重置 121→0：暂存 26922 帧（队列长度 2）
[14:12:19] perf 到达：VT Pasu Novice S5 官方 88/121
[14:12:19] 帧窗决策：无 stash，直接使用 ring（导出 45 帧，span=0，官方 121）
```

即：perf 到达时队列已被上一次错配腾空，ring 里只剩 45 帧（上一回合结束后的残帧），
导出窗口本身就没有内容。**与武器句柄挂载无关**（同一批次的其他局计数器读取正常，`shots_fired_total` 连续）。
按 4.1 修复配对后此现象应消失；若修复后仍出现 `span=0`，再按武器挂载方向排查。

---

## 5. 复现与验证命令

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

cargo build --release --bin kovaaks-telemetry
cargo build --release --bin dump-inspector
cargo test

# 实机取证（游戏运行中）
.\target\release\dump-inspector.exe --once
```

光束判定回归可只跑导出层：

```powershell
cargo test exporter::ai_coach_schema -- --nocapture
```

---

## 6. 合并注意事项

1. E 与 F 改动文件无交集（E：analytics/exporter/collector/bin；F：`src/gui/*`），可分别合并。
2. **F 已先行落地并适配了 E 的副作用**：`main` 上的 `acce04b` / `addc401` 已让 GUI 在 `shot_events` 为空时
   不再渲染全零反应漏斗与点击牵拉兜底视图，因此合并 E 后无需再改 GUI；反之若先合并 E 再回退 F，会出现空漏斗。
   建议合并顺序：F（已在 main）→ E。
3. 合并 E 后请同步 4.4 的文档，否则后续 Agent 会按旧契约理解 `IntegrityCheck`。
4. 合并前建议先修 4.1，否则实机对账日志仍会持续输出错位告警，掩盖真实偏差。
5. 本文档已随 `891efe6` 提交；后续 P0 配对修复的转交任务书见 `docs/task_h_frame_pairing_brief.md`
   （编号 H：避免与既有「任务包 G＝AI Coach 外部仓库」冲突），源码合集 `任务包H_附件_帧窗配对源码合集.txt` 为**未跟踪的转发附件**，
   转发完成后可直接删除（可随时由 git 内容重新生成）。
