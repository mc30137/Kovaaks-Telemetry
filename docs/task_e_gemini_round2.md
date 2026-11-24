# 转发任务书（三）：帧窗与官方 `.perf` 的配对修复 + 契约文档同步

> 用途：把本文件全文 + 仓库根目录的 `任务包E_附件三_帧窗配对源码合集.txt` 一起粘贴给网页端高级模型。
> 本地基线：分支 `feat/task-e-analytics-beam-and-box`（提交 `ce1f085`）。
> 收到产出后由**本地 Agent** 应用补丁、跑门禁、中文 commit；**你（远端模型）不要执行任何 git / cargo 命令**。

---

## 1. 角色与目标

你是资深 Rust 工程师，负责一个 Windows 平台「KovaaK's 外部只读遥测 + 生物力学分析」工具的**对账帧窗配对**修复，并同步项目契约文档。

本任务分两部分，互不依赖，请分别产出：

- **A 部分（代码）**：修复「有回合中断时，后续每次 `.perf` 都配到上一回合帧窗」的错位缺陷。
- **B 部分（文档）**：把新增的 JSON 契约字段与任务包 E 的交付状态写入 `AGENTS.md`。

---

## 2. 硬约束（违反即返工）

1. **只允许修改**：`src/main.rs`、`src/collector/perf_watcher.rs`、`AGENTS.md`。
2. **严禁修改**：`src/types.rs`、`src/gui/`、`src/collector/{memory_sampler,ring_buffer,raw_input}.rs`、`src/analytics/`、`src/exporter/`、`src/math/`、`src/process/`、`tests/` 下任何文件、`Cargo.toml`、`Cargo.lock`。
3. **严禁 `cargo update` / 新增依赖**：工具链为 `x86_64-pc-windows-gnu`（无 MSVC），`Cargo.lock` 已锁版本；新增依赖会导致链接失败。**不得引入 `chrono` / `time` 等时间库**。
4. **`tests/perf_reconcile_test.rs` 的 4 个既有用例必须继续通过**（禁止为了通过而修改测试）。
5. **中文注释**：新增 `///` 与 `//` 一律中文；API 名、Rust 标识符、`QPC`、`stash`、`ring`、`.perf` 等专有名词保留英文。不得删除或改写与本次改动无关的既有注释。
6. 只读安全红线不变：仅 `ReadProcessMemory` 采样；本任务不涉及游戏进程交互。

---

## 3. 已核实的缺陷事实（本地实机日志，可直接信任）

### 3.1 现有配对实现（`src/main.rs:382` 附近）

```rust
// FIFO 配对：每个 perf 消费一个最旧暂存（若存在）。
let stash_opt = pending_completed_frames.pop_front();
let mut frames = if let Some((stashed_ticks, stashed)) = stash_opt {
    let age_ms = sampler.clock.ticks_to_ms(now_ticks - stashed_ticks);
    if stash_matches_perf(&stashed, age_ms, perf_summary.official_shots_fired) {
        // 帧窗决策：stash 直接匹配
        stashed
    } else {
        // 排空 ring 后交由纯函数 pick_frames_for_perf 决策
        ...
    }
} else { ... };
```

- 入队：`src/main.rs:277` 在「`shots_fired_total` 由非零回落到更低值」时排空 ring 并 `push_back((now_ticks, drained))`，队列上限 3（超出丢弃最旧）。
- 出队：每个 `.perf` 无条件 `pop_front()`。
- `stash` 语义：`(入队时刻 QPC ticks, 该回合全部帧)`；帧的 `timestamp_ms` 是**守护进程启动以来的单调毫秒**（`mono_ms = clock.ticks_to_ms(now_ticks - daemon_start_ticks)`，见 `src/main.rs:236/254`），**不是墙钟时间**。
- `perf_summary.timestamp_utc` 是 ISO-8601 字符串，语义为该回合计时**开始**时刻（实机核对：14:03:26 的 perf 对应 14:03:26–14:04:25 的回合）。

### 3.2 缺陷现象（实机日志原文）

某局被用户中途退出（只有 72 发，`shots_fired_total` 回落后入队，但游戏不再产出该局 `.perf`），此后：

```
[14:03:26] 计数器重置 72→0：暂存 23421 帧（队列长度 1）
[14:04:25] 计数器重置 5601→0：暂存 27908 帧（队列长度 2）
[14:04:25] perf 到达：Smoothbot Voltaic Easy 官方 1867/5601
[14:04:25] 帧窗决策：stash 更接近官方开火数（导出 23421 帧，span=72，官方 5601）   ← 错配
[14:05:33] 帧窗决策：stash 更接近官方开火数（导出 27908 帧，span=5557，官方 5601）  ← 又晚一轮
[14:08:01] 帧窗决策：stash 更接近官方开火数（导出 27948 帧，span=5601，官方 3608）  ← Vox 配到 SmoothBot 帧窗，偏差 +1950
```

即：**一个孤儿 stash 会让此后每次配对整体错位一轮**，直到其超过 `STASH_EXPIRE_MS`（120s）自然过期。

### 3.3 纯函数决策现状（`src/collector/perf_watcher.rs:272` `pick_frames_for_perf`）

优先级：①stash+ring 连续合并且合并后与官方匹配 → 合并；②ring 精确匹配 → 用 ring；
③`|stash_span − 官方| ≤ |ring_span − 官方|` → 用 stash；④否则用 ring。
注意它只接收**单个** stash，无法在多个候选间比较；多候选比较发生在 `main.rs` 的 FIFO 出队环节。

### 3.4 既有测试语义（必须保持）

- `test_split_run_continuous_merge_restores_official_count`：中断后连续重开的两段帧可合并还原官方计数。
- `test_split_run_with_gap_recovers_counter_span`：带间隙的分段用计数器跨度恢复。
- `test_no_cross_run_merge_after_restart`：跨回合不得错误合并。
- `test_timestamp_contract_iso8601`：时间戳契约。

---

## 4. A 部分设计要求（代码）

### 4.1 目标

`.perf` 到达时，从**当前暂存队列的全部候选**中选出与该 perf 真实对应的回合帧窗，而不是无条件取最旧。

### 4.2 必须实现的规则（按优先级，逐条落到代码与日志）

1. **候选集**：取队列中年龄 ≤ `STASH_EXPIRE_MS` 的全部 stash（现有常量，勿改语义）。
2. **唯一候选**：队列仅 1 个时保持现有行为（直接进入 `stash_matches_perf` / `pick_frames_for_perf` 流程）。
3. **多候选时按跨度择优**：
   - 优先 `|stash_span − official_shots_fired| ≤ 1` 的候选；若存在多个，取**入队时间最新**者（`now_ticks - stashed_ticks` 最小）；
   - 否则取 `|stash_span − official_shots_fired|` 最小者；若并列同样取最新；
   - 仍无候选（队列为空）→ 退回现有「无 stash，使用 ring」路径。
4. **未选中的候选不得无条件丢弃**：年龄 ≤ `STASH_EXPIRE_MS` 的回填队列（保持按入队时间升序），超龄丢弃；队列上限仍为 3（超出丢最旧），维持内存上界。
5. **日志**：新增一条**中文**决策日志，至少包含：候选数量、被选中 stash 的帧数与 span、被跳过的候选各自的 span、官方开火数。示例措辞：
   `帧窗配对：候选 2 个（span=72/5557，官方 5601）→ 选择 span=5557（最新，年龄 0ms）`
   保留既有 `帧窗决策：...` 日志不变（便于历史日志对照）。
6. **不得改变** `span_shots` 与 `stash_matches_perf` 的语义（冻结区口径：`逐帧窗口 span = 末帧 − 首帧`）。
7. **性能**：候选最多 3 个，跨度计算为 O(1)（只读首末帧），不得复制帧数据。
8. 若你判断需要把「多候选择优」抽成纯函数（推荐），请放在 `perf_watcher.rs` 中并保持可单测的签名（例如
   `pub fn select_stash_for_perf(candidates: &[(i64, Vec<WorldFrameSnapshot>)], official_fired: u32, now_ticks: i64, ticks_to_ms: impl Fn(i64) -> f64) -> Option<usize>`），
   但**不要新增测试文件**（`tests/` 冻结）；如要自带 `#[cfg(test)]`，只能放在 `perf_watcher.rs` 内部，且不得改变既有测试行为。

### 4.3 明确不做的事

- 不要引入墙钟锚点或 ISO-8601 → epoch 解析（无依赖可用，且跨度择优已足够解决错位）。
- 不要改动 `src/main.rs` 的入帧门槛（`active_bots_count > 0`）、快速重开切片（`target_dur_ms + 250ms`）与时间戳归一化逻辑。
- 不要把孤儿 stash 从「过期丢弃」改成「永久保留」。

---

## 5. B 部分设计要求（文档）

在 `AGENTS.md` 中做**最小必要**增补，不要重写既有章节：

1. **第 4.1 节契约代码块**：为 `IntegrityCheck` 补上两个字段，并为 `AiCoachSessionReport` 补上一个字段：

```rust
pub struct IntegrityCheck {
    // ... 既有字段保持不变 ...
    /// 开局挂载盲窗基线补偿：首帧计数器已含、但帧窗口增量未覆盖的开火数（0 表示未补偿）
    #[serde(default)]
    pub opening_baseline_compensated_fired: u32,
    /// 开局挂载盲窗基线补偿：命中数补偿量（0 表示未补偿）
    #[serde(default)]
    pub opening_baseline_compensated_hit: u32,
}

pub struct AiCoachSessionReport {
    // ... 既有字段保持不变 ...
    /// 是否为连续光束武器跟靶会话（为 true 时 shot_events 为空、甩枪/反应漏斗/点击牵拉不适用）
    #[serde(default)]
    pub is_beam_tracking_session: bool,
}
```

2. **第 2.4 节（或等价位置）**新增「任务包 E 已完成」条目，内容要点：
   - 光束判定采用**双签名**：高频连发（增量事件间隔中位数 ≤ 25ms）+ 批量写入（中位 ≤ 45ms 且单帧增量 ≥ 2 占比 ≥ 50% 且跨度 > 事件数 × 2）；
     实机标定：SmoothBot 12.1ms、VT Controlsphere 10.1ms、Whisphere 20.6ms、点击场景 563ms。
   - 开局缺口补偿 `min(首帧基线, 官方 − 遥测 span)`，仅在光束 + 官方已匹配 + 窗口内计数器单调不减时生效。
   - 采样层新增无存活靶标时的 50ms 开局轻量探测与 3s 快扫窗口上限。
   - 门禁：`cargo test` 39 项全过，两个 release 构建零警告。
3. **第 1.5 节**补一条约定：多个任务包并行时，非当前工作树的任务包一律用 `git worktree` 独立构建与运行，避免 `target/` 与单实例互斥锁互相占用。
4. 若 `AGENTS.md` 中存在「任务包 E 待办」的表述，请标注为已完成并指向 `docs/task_e_handoff_2026-11-24.md`。
5. 禁止删改任务包 F / G 的既有描述。

---

## 6. 输出格式

A 部分每个修改过的代码文件输出**完整文件内容**；B 部分输出**完整的 `AGENTS.md` 全文**（342 行，必须完整，不得省略）。

````
=== FILE: src/collector/perf_watcher.rs ===
```rust
（完整内容）
```
=== END ===
````

文末附「设计说明与验收映射」：

1. 逐条对应第 4.2 节的 8 条要求，说明落在哪个函数/行；
2. 论证为何「跨度择优」不会把**不同场景**的 stash 配错（结合 `STASH_EXPIRE_MS = 120s`、单局时长、以及并列时取最新的规则）；
3. 说明未选中候选回填后，队列上限 3 的行为与最坏内存占用；
4. 说明为何该改动不会破坏第 3.4 节的 4 个既有测试（逐个用例说明）；
5. B 部分逐条对应第 5 节。

---

## 7. 本任务书附带的源码（见 `任务包E_附件三_帧窗配对源码合集.txt`）

修改目标：
1. `src/main.rs`（760 行，重点 :236–290 采样与入队、:375–400 FIFO 出队）
2. `src/collector/perf_watcher.rs`（876 行，重点 :233 `span_shots`、:241 `stash_matches_perf`、:272 `pick_frames_for_perf`）
3. `AGENTS.md`（342 行）

只读参考（禁止修改）：
4. `tests/perf_reconcile_test.rs`（182 行，必须保过的 4 个用例）
5. `src/types.rs`（294 行，`IntegrityCheck` / `AiCoachSessionReport` 现状，B 部分据此补文档）
