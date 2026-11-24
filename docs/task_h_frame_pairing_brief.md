# 转发任务书（四）：帧窗与 `.perf` 的时间轴配对修复

> 用途：把本文件全文 + 仓库根目录的 `任务包H_附件_帧窗配对源码合集.txt` 一起粘贴给网页端高级模型。
> 本地基线：`main` 分支（已合入任务包 E，提交 `24d294a` + `891efe6`）。
> 收到产出后由**本地 Agent** 应用补丁、跑门禁、中文 commit；**你（远端模型）不要执行任何 git / cargo 命令**。

---

## 0. 编号说明（避免与现有任务包冲突）

`AGENTS.md` 第三部分已存在「任务包 G：AI Coach 自动记忆同步与 3D 空间证据融合」（外部 Python 仓库）。
本任务书为**新的 Rust 侧任务包**，编号定为 **任务包 H**，请勿与 G 混用。

---

## 1. 角色与目标

你是资深 Rust / Windows 系统工程师，负责修复本工具「对账帧窗与官方 `.perf` 配对错位」的缺陷
（`docs/task_e_handoff_2026-11-24.md` 第 4.1 / 4.6 条）。

**一句话目标**：`.perf` 到达时，必须选中**与它同一回合**的帧窗，而不是无条件取队首。
即使中间存在「中途退出、没有生成 `.perf` 的废局」，也不得让后续所有配对整体错位。

---

## 2. 硬约束（违反即返工）

1. **只允许修改**：`src/main.rs`、`src/collector/perf_watcher.rs`。
2. **允许新增测试**：可新建 `tests/stash_pairing_test.rs`，或在 `tests/perf_reconcile_test.rs` **末尾追加**用例；
   **禁止修改或删除既有 4 个用例**（`test_split_run_continuous_merge_restores_official_count`、
   `test_split_run_with_gap_recovers_counter_span`、`test_no_cross_run_merge_after_restart`、`test_timestamp_contract_iso8601`）。
3. **严禁修改**：`src/types.rs`、`src/gui/`、`src/collector/{memory_sampler,ring_buffer,raw_input}.rs`、
   `src/analytics/`、`src/exporter/`、`src/math/`、`src/process/`、`Cargo.toml`、`Cargo.lock`。
4. **严禁 `cargo update` / 新增依赖**：工具链为 `x86_64-pc-windows-gnu`（无 MSVC）；**不得引入 `chrono` / `time` / `chrono-tz`**。
   允许使用 `std::fs::metadata(...).modified()` 与 `std::time::SystemTime` 做墙钟换算。
5. **中文注释**：新增 `///` 与 `//` 一律中文；`stash`、`ring`、`.perf`、`QPC`、`span` 等专有名词保留英文。
6. 只读安全红线不变；本任务不涉及游戏进程读写。

---

## 3. 已核实的缺陷事实（本地实机日志，可直接信任）

### 3.1 现有实现

- **入队**（`src/main.rs:277` 附近）：当 `shots_fired_total` 由非零回落到更低值时，`drain_to_vec()` 排空 ring 并
  `pending_completed_frames.push_back((now_ticks, drained))`；队列上限 3（超出丢弃最旧），文案「暂存队列超过上限 3」。
- **出队**（`src/main.rs:382` 附近）：每个 `.perf` 到达时无条件 `pending_completed_frames.pop_front()`，
  注释写明「FIFO 配对：每个 perf 消费一个最旧暂存（若存在）」。
- **帧时间戳**：`WorldFrameSnapshot.timestamp_ms` 是**守护进程启动以来的单调毫秒**
  （`mono_ms = clock.ticks_to_ms(now_ticks - daemon_start_ticks)`，见 `src/main.rs:236 / :254`），**不是墙钟时间**。
- **perf 时间戳**：`perf_summary.timestamp_utc` 为 ISO-8601 字符串，语义是该回合计时的**开始**时刻
  （实机核对：`14:03:26` 的 perf 对应 `14:03:26–14:04:25` 的回合）。
  另外 `parse_perf_protobuf(path)` 的调用点手里有 `.perf` 文件路径，可读取文件 `mtime` 作为「回合结束」的近似墙钟锚点。

### 3.2 缺陷现象（实机日志原文）

某局被用户中途退出（只有 72 发，入队后游戏不再产出该局 `.perf`），此后：

```
[14:03:26] 计数器重置 72→0：暂存 23421 帧（队列长度 1）
[14:04:25] 计数器重置 5601→0：暂存 27908 帧（队列长度 2）
[14:04:25] perf 到达：Smoothbot Voltaic Easy 官方 1867/5601
[14:04:25] 帧窗决策：stash 更接近官方开火数（导出 23421 帧，span=72，官方 5601）   ← 错配（应选 27908 帧）
[14:05:33] 帧窗决策：stash 更接近官方开火数（导出 27908 帧，span=5557，官方 5601）  ← 又晚一轮
[14:08:01] 帧窗决策：stash 更接近官方开火数（导出 27948 帧，span=5601，官方 3608）  ← Vox 配到 SmoothBot 帧窗，偏差 +1950
```

即：**一个孤儿 stash 让此后每次配对整体错位一轮**，直到它超过 `STASH_EXPIRE_MS`（120s）自然过期。

### 3.3 另一类同源缺陷（4.6，短窗截断）

`VT Controlsphere Viscose` 曾出现 `遥测 span=701 vs 官方 6000`（帧窗仅约 7s）。
日志显示该次为「无 stash，直接使用 ring（导出 45 帧）」。请顺带确认：
`shots_fired_total` 的**瞬时抖动**（单帧读到较低值）是否会误触发「计数器重置」入队条件
（`frame.shots_fired_total < prev_shots_fired && prev_shots_fired > 0`），从而把一局切碎。
若确认存在抖动误触发，请把切分条件收紧为「大幅回落」或「连续多帧确认回落」，
并在日志中区分「疑似抖动」与「真实重置」（阈值写成带中文注释的命名常量）。

### 3.4 纯函数决策现状（`src/collector/perf_watcher.rs:272` `pick_frames_for_perf`）

优先级：①stash+ring 连续合并且与官方匹配 → 合并；②ring 精确匹配 → 用 ring；
③`|stash_span − 官方| ≤ |ring_span − 官方|` → 用 stash；④否则用 ring。
它只接收**单个** stash，多候选比较发生在 `main.rs` 的 FIFO 出队环节——这正是错位发生的地方。

---

## 4. 设计要求

### 4.1 入队侧：帧窗元信息结构化

把 `pending_completed_frames` 的元素从 `(i64, Vec<WorldFrameSnapshot>)` 改为结构体（命名自拟，建议 `CompletedRoundFrames`），
至少记录：

- `queued_ticks: i64`（入队时刻 QPC，沿用现有年龄计算）
- `frames: Vec<WorldFrameSnapshot>`
- `window_start_epoch_ms: u64` / `window_end_epoch_ms: u64`（**墙钟**毫秒）
- `frame_count: usize`
- `counter_fired_span: u32`（复用 `span_shots`，勿改其语义）

墙钟换算：在 `src/main.rs:236` 附近记录守护进程启动时的 `daemon_start_epoch_ms`（`SystemTime::now()`），
`frame_epoch_ms = daemon_start_epoch_ms + frame.timestamp_ms as u64`。

### 4.2 出队侧：时间轴优先 + 亲和度兜底

`.perf` 到达时（`src/main.rs:382` 附近）：

1. **取 perf 的时间锚点**：优先用 `.perf` 文件 `mtime`（回合结束时刻）；若不可用，退化用
   `perf_summary.timestamp_utc`（回合开始时刻）+ `perf_summary.duration_sec` 推算结束时刻。
2. **过期淘汰**：先把 `now - window_end` 超过 `STASH_EXPIRE_MS` 的候选从队列移除（沿用现有常量语义）。
3. **时间重叠择取**：在剩余候选中，选「帧窗 `[window_start, window_end]` 覆盖 perf 结束时刻」者；
   若有多个，取 `counter_fired_span` 与 `official_shots_fired` 最接近者。
4. **无重叠时按亲和度**：取 `|counter_fired_span − official_shots_fired|` 最小者；并列时取 `window_end` 最新者。
5. **兜底**：候选为空 → 保持现有「无 stash，直接使用 ring」路径。
6. **未选中的候选**：未超龄的**回填队列**（按 `window_start_epoch_ms` 升序），超龄丢弃；队列上限仍为 3。
7. **日志**：新增一条中文决策日志，至少包含候选数量、每个候选的 `span` 与时间窗、被选中者与理由、官方开火数。示例：
   `帧窗配对：候选 2 个（span=72@14:02:37–14:03:24 / span=5557@14:03:26–14:04:25，官方 5601，perf 结束 14:04:25）→ 选择 span=5557（时间重叠）`

### 4.3 必须保留的既有行为

- `span_shots`、`stash_matches_perf`、`MERGE_MAX_GAP_MS`、`SHOT_TOLERANCE`、`STASH_DIRECT_MAX_AGE_MS` 的语义与取值不变。
- 「stash 直接匹配 → 无需排空 ring」的快路径保留。
- 队列上限 3 与「超出丢弃最旧」的日志保留。
- 入帧门槛（`active_bots_count > 0`）、快速重开切片（`target_dur_ms + 250ms`）、时间戳归一化逻辑不得改动。

### 4.4 新增单元测试（必须）

至少覆盖：

1. **废局 + 正常完赛局乱序配对**：队列中同时存在「中断废局（无 perf，span 很小）」与「正常完赛局」，
   断言 perf 选中正确帧窗、且未选中者被回填。
2. **两局都完赛但 perf 批量到达**：断言按时间重叠或跨度亲和正确一一对应。
3. **过期淘汰**：超过 `STASH_EXPIRE_MS` 的候选被丢弃且不影响后续配对。
4. **计数器抖动不切分**（若 4.6 判定成立）：构造单帧瞬时回落后立即恢复的序列，断言不产生新 stash。

---

## 5. 输出格式

每个修改过的文件输出**完整文件内容**（`src/main.rs` 约 760 行，必须完整，不得省略）：

````
=== FILE: src/main.rs ===
```rust
（完整内容）
```
=== END ===
````

文末附「设计说明与验收映射」：

1. 逐条对应 4.1–4.4，说明落在哪个函数/行；
2. 论证为何「时间重叠 + 跨度亲和」不会把不同场景的 stash 配错（结合单局时长、`STASH_EXPIRE_MS`、队列上限 3）；
3. 说明墙钟锚点的取法及其在系统时间被调整时的退化行为（只依赖 `SystemTime`，不引入第三方库）；
4. 逐个说明为何 4 个既有对账用例仍然通过；
5. 说明 4.6 的抖动判定结论与对应阈值。

---

## 6. 本任务书附带的源码（见 `任务包H_附件_帧窗配对源码合集.txt`）

修改目标：
1. `src/main.rs`（重点：`:236–290` 采样与入队、`:375–400` FIFO 出队）
2. `src/collector/perf_watcher.rs`（重点：`:233` `span_shots`、`:241` `stash_matches_perf`、`:272` `pick_frames_for_perf`）

只读参考（禁止修改）：
3. `tests/perf_reconcile_test.rs`（4 个必须保过的用例）
4. `src/types.rs`（`WorldFrameSnapshot` / `OfficialPerfSummary` 契约）
