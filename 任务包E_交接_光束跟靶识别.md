# 任务包 E · 转发任务书（一）：解算层连续光束跟靶识别

> 用途：本文件整体粘贴给网页端高级模型（Gemini），并按文末清单附上源码文件。
> 本地基线：分支 `feat/task-e-analytics-beam-and-box`（自 main 提交 `2023aba` 新建），工作区干净。
> 收到产出后由本地 Agent 应用、跑门禁、提交；请勿让远端模型执行任何 git / cargo 命令。

---

## 1. 角色与总目标

你是资深 Rust 工程师，负责 KovaaK's 瞄准训练游戏「外部只读遥测 + 生物力学分析」工具的解算层修复。

**目标：让解算层识别"连续光束武器跟靶会话"，不再把每个约 10–20ms 的光束 tick 当成一次离散甩枪或点击。**

背景机理：KovaaK's 的光束武器（如 SmoothBot / Smoothsphere 场景）射击计数器 `ShotsFiredThisSession` 按约 50Hz 批量写入（每批约 +10），而点击武器每次扣扳机 +1。现有射击检测对计数器做帧间差分，光束会话 60s 会产出 3000–6000 个"射击事件"，每个事件被切分为一次 Meyer 甩枪（四段反应漏斗合计仅 ~10–20ms），并计算"点击前 12ms 牵拉空枪"——这些在连续跟靶下均无物理意义。目前仅 GUI 与外部 AI Coach 简报在展示层绕开，解算层未改，本任务就是改解算层。

## 2. 硬约束（违反任何一条即返工）

1. **只允许修改这些文件**：`src/analytics/` 下任意 `.rs`、`src/exporter/ai_coach_schema.rs`、`src/collector/memory_sampler.rs`、`src/bin/dump_inspector.rs`；`src/types.rs` **只允许追加带 `#[serde(default)]` 的新字段**（不改既有字段名/类型/顺序语义，不删字段）。
2. **冻结区严禁改动**（包括"顺手优化"）：`src/math/`（projection_3d.rs / kinematics.rs / submovement.rs）、`src/gui/`、`src/collector/perf_watcher.rs`、`src/collector/ring_buffer.rs`、`src/collector/raw_input.rs`、`src/main.rs`、`src/process/`、`src/lib.rs`、`Cargo.toml`、`Cargo.lock`、`tests/perf_reconcile_test.rs`。
3. **严禁 `cargo update` / 新增任何依赖**。工具链为 `x86_64-pc-windows-gnu`（无 MSVC），`Cargo.lock` 已锁定可用版本，新依赖会破坏链接。
4. **JSON 契约**：既有顶层结构与全部既有字段名、类型不变；新增标志位只能以 `#[serde(default)]` 追加（旧 JSON 反序列化必须仍然成功）。`coordinate_system` 取值语义不变。
5. **注释与文档用中文**；API 名、Rust 标识符、物理术语（LDLJ、TTFM、Savitzky-Golay 等）保留英文。不得删除或改写与本次改动无关的既有注释。
6. **不得执行 git / cargo / 任何命令**（你无本地环境）；只输出代码与说明，验证由本地 Agent 完成。
7. 安全红线：本项目只读游戏内存（`ReadProcessMemory`）与 RawInput 监听，禁止任何写入/注入/输入合成相关代码。

## 3. 已核实的代码事实（本地实测行号，可直接信任）

### 3.1 编排顺序（`src/exporter/ai_coach_schema.rs`，`analyze_session` 位于 :70–241）

```
:74  compute_kinematics(frames)
:75  detect_and_project_shots(frames)        → detected_shots   ← 射击事件源头在冻结的 src/math/projection_3d.rs
:76  detect_kills(frames, &detected_shots)
:78  compute_accuracy_heatmap(&detected_shots)
:79  analyze_flicks(frames, &kin, &detected_shots) → (analyzed_flicks, flick_kinetics, 8way)
:81  compute_reaction_funnel(&analyzed_flicks)
:82  analyze_tracking(frames, &kin)          → tracking_analysis ← applicable 在此才可用，晚于 flick/reaction
:83  analyze_smoothness(frames, &kin, &analyzed_flicks) → (smoothness, per_shot_drifts)
:85  analyze_target_switching(...)；:86 compute_fatigue_segments(...)
:89–112  shot_events 由 analyzed_flicks 一一映射（pre_click_drift_norm 取 per_shot_drifts[idx]）
:118–126 event_fired/event_hit 统计 + compute_counter_spans + 对账口径选择
:139–225 SessionMeta / IntegrityCheck / kills_total / TTK / OverallSummary
:227–240 报告组装
```

### 3.2 射击检测（冻结区，只读参考，`src/math/projection_3d.rs:347–405`）

```rust
// 预收集所有开火帧索引
let mut shot_indices: Vec<usize> = Vec::new();
for k in 1..frames.len() {
    if frames[k].shots_fired_total > frames[k - 1].shots_fired_total {
        shot_indices.push(k);
    }
}
```

- 纯计数器差分，不看 `lmb_pressed` 边沿。光束每批 +10 只产生 1 个 `DetectedShot`（约 20ms 一个）。
- 命中判定：开火帧起 ≤50ms 且下一发之前 `shots_hit_total` 差分 >0。
- 每个事件经目标回溯（k-1 帧）→ 视线夹角锁定 → 靶面投影。**该函数不可改**；光束识别必须发生在 `analyze_session` 编排层或其下游分析器。

### 3.3 `compute_counter_spans`（ai_coach_schema.rs:54–67，全文）

```rust
fn compute_counter_spans(frames: &[WorldFrameSnapshot]) -> (u32, u32) {
    let mut fired_span = 0u32;
    let mut hit_span = 0u32;
    for w in frames.windows(2) {
        if w[1].shots_fired_total > w[0].shots_fired_total {
            fired_span = fired_span.saturating_add(w[1].shots_fired_total - w[0].shots_fired_total);
        }
        if w[1].shots_hit_total > w[0].shots_hit_total {
            hit_span = hit_span.saturating_add(w[1].shots_hit_total - w[0].shots_hit_total);
        }
    }
    (fired_span, hit_span)
}
```

对账口径（:118–126）：`counter_fired_span > event_fired * 2` 时 `telemetry_shots_fired/hit` 取计数器 span，否则取事件数。**该光束分支条件目前未持久化为任何 JSON 标志。**

### 3.4 各分析器的 tick→点击污染点（均在可改区）

| 分析器 | 入口 | 污染点 |
|---|---|---|
| flick_analyzer.rs（226行） | `analyze_flicks(frames, kin, shots) -> (Vec<AnalyzedShotFlick>, FlickKinetics, DirectionalAnisotropy8Way)` :95–103 | :106–123 对每个 DetectedShot 调 `analyze_submovement`；`find_segment_start` :17–51 段起点=上一发帧号（光束下段长仅 ~10 帧）；有效甩枪过滤 `flick_angle >= 0.5°`，**全部低于阈值时回退全量** :126–136（光束微动常触发回退）；8 方向统计 :200–212 |
| reaction_analyzer.rs（146行） | `compute_reaction_funnel(flicks)` :6–38；`compute_fatigue_segments(frames, flicks, kills)` :41–45 | :18–29 对每条伪甩枪累加四段耗时；疲劳分段 :83–101 按伪事件计命中率/TTFM/LDLJ |
| smoothness_analyzer.rs（151行） | `analyze_smoothness(frames, kin, flicks) -> (SmoothnessAndMechanics, Vec<f32>)` :8–12 | LDLJ 取自各 flick :14（无开火才整局切窗 :15–25）；**点击前 12ms 牵拉** :68–124 对每条伪甩枪回溯 12ms 算投影漂移；`click_tension_induced_misses` :121–123、`dominant_pull_direction` :132–137。CV/震颤 :33–58 来自全帧 kin，与光束无关，应保留 |
| switching_analyzer.rs（189行） | `detect_kills(frames, shots)` :18；`analyze_target_switching(frames, flicks, kills)` :78–82 | :139–176 相邻两条伪甩枪 actor_id 变化即算一次转火；过杀停火 :94–127 依赖 kills+lmb |
| tracking_analyzer.rs（311行） | `analyze_tracking(frames, kin)` :156–159 | 逐帧计算、无伪甩枪问题。**applicable 判定 :247–249：目标角速度 ≥3.0°/s 记为移动帧（:226–229），moving_duration ≥300ms 且样本 ≥50**。注意它判定的是"移动目标跟靶"，不是"武器是否光束"——Pasu 动态点射也可能 applicable=true |
| heatmap.rs（151行） | `compute_accuracy_heatmap(shots)` :8 | 无 flick 语义；光束下每批 ~10 发只留 1 个投影采样点（批采样口径），coordinate_system 固定 `"view_aligned_target_plane_normalized_uv"` |

### 3.5 下游既有消费口径（冻结区，只读参考，必须保持兼容）

- GUI `src/gui/app.rs:4680–4686` 的 `is_beam_batched_session`：`tracking_analysis.applicable && shot_events.len() > 100 && official_shots_fired > n_ev * 2`。
- GUI 历史伪击杀清洗 `app.rs:4648–4654`：`shots_fired >= 2000 && kills_total <= 2 && avg_ttk_ms < 500.0`。
- GUI/外部简报对 `kills_total == 0` 或 `avg_ttk_ms <= 0` 显示 `—`，不参与跨局均值。
- 已匹配官方 `.perf` 时 `kills_total` 无条件取 `official_kills`（含 0，ai_coach_schema.rs:171–175）；`kills_total==0` 时 TTK 三项强制 0（:206–207）。**这些规则保留。**

### 3.6 现有测试（注意：有一个测试固化了旧行为，需同步更新）

- `src/exporter/ai_coach_schema.rs` 内嵌测试（:243–394）：
  - **光束批量计数 span 对账测试（:251–313）：301 帧每 10 帧 +10/+4，断言 `shot_events.len()==30` 且 span=300/120。该断言把"30 个批采样点当 30 次甩枪"固化为期望行为，本次修复必须同步改写该测试**（span 对账断言保留，事件语义断言按新设计改）。
  - 官方 0 击杀压制启发式伪击杀测试（:319–393）：保持通过。
- `tests/synthetic_replay_test.rs`（259行，冻结区外但**本任务不要改它**，其 3 个用例必须原样通过）：辅助函数 `make_bot` / `make_frame`（cam 原点、FOV 103、500Hz `t_ms=i*2.0`），手写循环递增计数器，断言打在 `analyze_session` 报告字段上。
- `tests/perf_reconcile_test.rs`（183行，**冻结**）：4 个对账用例必须原样通过。

## 4. 设计要求（必须实现；细节可由你优化，但需说明理由）

### 4.1 光束会话检测（新增纯函数，建议放 ai_coach_schema.rs）

- 在 `analyze_session` 早期（`detect_and_project_shots` 之后、`analyze_flicks` 之前）判定 `is_beam_tracking_session`。
- 判据必须基于**计数器批量写入特征**（如：计数器正增量事件中"单帧增量 ≥2"的占比、事件间隔中位数 ≈10–20ms、`counter_fired_span > event_fired * 2`），**不得仅凭 `tracking_analysis.applicable`**（Pasu 动态点射也 applicable=true，但它是离散点击，必须保持点击解算）。
- 阈值需写成带中文注释的命名常量；给出对"点击武器高射速连点"与"光束"的区分论证（点击武器单帧增量恒为 1）。
- 判定结果持久化：在 `src/types.rs` 的 `AiCoachSessionReport`（或 `SessionMeta`）**追加** `#[serde(default)] pub is_beam_tracking_session: bool`（字段名可微调，保持语义清晰），旧 JSON 缺省反序列化为 false。

### 4.2 光束会话下的解算口径（核心）

对判定为光束的会话：
1. **不再产出伪甩枪**：`shot_events` 不得再是数千条 tick 级伪事件。推荐：`shot_events` 置空 `Vec`，并在报告中以追加字段（如 `#[serde(default)]` 的会话级说明/标志）表达"连续光束、无离散点击事件"；或保留**真实开火段**（lmb 按下→抬起的连续区间）级事件——二选一，说明理由。注意 GUI 冻结区按 `shot_events.len()` 做部分展示判断，置空是安全方向。
2. `flick_kinetics`：`total_flicks_analyzed = 0`，其余均值字段 0.0（不得对光束 tick 做 Meyer 切分）。
3. `reaction_time_funnel_ms`：五项全 0.0（无离散点击，漏斗无意义）。
4. `smoothness_and_mechanics.click_disturbance`：三项归零/空串（无"点击前牵拉"）；`velocity_cv_steady`、`high_freq_tremor_8_25hz_power_ratio` 保留全帧口径；`log_dimensionless_jerk_avg` 改用**整局/跟靶窗口切窗**口径（复用现有"无开火时整局切窗"路径），不得再用伪 flick 的 LDLJ 均值。
5. `target_switching`：不得把光束 tick 的 actor_id 抖动当转火；可基于真实击杀/目标切换事件或置零，说明选择。
6. `intra_run_fatigue_segments`：不得按伪事件计命中率/TTFM；改为按时间窗的全帧口径（如跟靶误差/速度增益随时间变化）或置空，说明选择。
7. `tracking_analysis` 保持原有逐帧算法不变（它是光束会话的主指标：velocity_gain、reversal latency、steady_state_rmse、time_on_target_pct）。
8. `accuracy_heatmap`：保持批采样投影口径与 coordinate_system 不变（它仍是有效的瞄准落点分布证据）。
9. **对账口径不变**：`compute_counter_spans` 与 integrity_check 选择逻辑保留（首帧基线问题由任务书（二）处理，本任务不动）。
10. 非光束会话（点击武器、Pasu 动态点射、Static Switching）**行为必须与现状完全一致**——这是防误伤红线，用测试证明。

### 4.3 新增单元测试（必须）

- 位置：`src/exporter/ai_coach_schema.rs` 内嵌 `#[cfg(test)] mod tests`，或 `src/analytics/` 相应文件内嵌模块。**不得新建 tests/ 集成测试文件、不得改既有 tests/ 文件。**
- 风格：无外部 crate，纯合成帧（500Hz、`t_ms=i*2.0`、cam 原点 FOV 103、`make_bot`/`make_frame` 模式）+ `analyze_session` 黑盒断言。
- 至少覆盖：
  1. **光束跟靶不产生伪甩枪**：合成移动 Bot + 每 10 帧计数器 +10/+4 批量写入 + lmb 持续按下 + 相机正弦跟靶 → 断言新标志为 true、`shot_events` 符合新口径（空或段级）、funnel 全 0、click_disturbance 归零、tracking 指标仍有效、span 对账仍为计数器口径。
  2. **点击会话不受影响**：单帧 +1 计数器、离散开火 → 标志 false、事件数与甩枪统计与旧行为一致。
  3. **Pasu 型动态点射不误判**：移动 Bot（applicable=true）但计数器单帧 +1 离散点击 → 标志 false，保留点击解算。
  4. 旧 JSON（无新字段）反序列化兼容（serde_json 直接构造缺字段 JSON 断言成功）。
- 同步改写 3.6 所述固化旧行为的内嵌测试。

## 5. 输出格式（严格遵守，便于本地机械应用）

对每个修改过的文件，输出：

````
=== FILE: src/exporter/ai_coach_schema.rs ===
```rust
（该文件修改后的完整内容，从第 1 行到最后一行，不得省略、不得用"其余不变"占位）
```
=== END ===
````

- 全部使用完整文件内容，禁止 diff/片段（本地按整文件替换应用）。
- 最后附一节「设计说明与验收映射」：逐条对应第 4 节要求说明实现位置与取舍；列出新增/改写的测试名。
- 不要输出 git 命令、不要建议 cargo update、不要改动第 2 节清单之外的文件。

## 6. 需随本任务书附带的源码文件（已打包为合集，直接整个粘贴）

> **转发操作**：把本任务书全文 + 合集文件 `任务包E_附件一_光束识别源码合集.txt`（约 106KB，位于仓库根目录）的全部内容一起粘贴给 Gemini。合集内已按 `=== FILE: 路径 ===` 分块包含下列全部文件原文，无需再逐个手动附加。

必需（修改目标或内嵌测试所在）：
1. `src/types.rs`（294行，契约；只可追加字段）
2. `src/exporter/ai_coach_schema.rs`（394行，含内嵌测试）
3. `src/analytics/flick_analyzer.rs`（226行）
4. `src/analytics/reaction_analyzer.rs`（146行）
5. `src/analytics/smoothness_analyzer.rs`（151行）
6. `src/analytics/tracking_analyzer.rs`（311行）
7. `src/analytics/switching_analyzer.rs`（189行）
8. `src/analytics/heatmap.rs`（151行）
9. `src/analytics/mod.rs`（6行）

只读参考（冻结区，供理解数据流，禁止修改）：
10. `src/math/projection_3d.rs`（424行，DetectedShot 结构与射击检测）
11. `src/math/submovement.rs`（237行，AnalyzedShotFlick/Meyer 切分）
12. `src/math/kinematics.rs`（328行，kin 结构）
13. `tests/synthetic_replay_test.rs`（259行，合成帧风格与必须保过的断言）

## 7. 本地验收门禁（由本地 Agent 执行，你无需运行）

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build --release --bin kovaaks-telemetry   # 零警告
cargo build --release --bin dump-inspector      # 零警告
cargo test                                      # 全部通过（含新增测试与既有 25 个用例）
```
