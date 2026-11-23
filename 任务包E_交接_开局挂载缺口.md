# 任务包 E · 转发任务书（二）：开局 Bot/武器挂载首帧缺口修复

> 用途：本文件整体粘贴给网页端高级模型（Gemini），并按文末清单附上源码文件。
> **前置依赖：必须在任务书（一）产出应用之后再转发本任务书**，且附带的 `src/exporter/ai_coach_schema.rs`、`src/types.rs` 必须用（一）应用后的最新版本，否则会产生冲突覆盖。
> 本地基线：分支 `feat/task-e-analytics-beam-and-box`。收到产出后由本地 Agent 应用、跑门禁、提交。

---

## 1. 角色与总目标

你是资深 Rust / Windows 系统工程师，负责 KovaaK's 外部只读遥测工具的采集层修复。

**目标：缩小挑战开局瞬间 Bot / 武器句柄挂载前的首帧缺口，使光束场景官方 `.perf` 与遥测开火数（span）偏差明显缩小（当前 SmoothBot 实测偏差约 10–520 发，典型 ~500 发上限）。**

## 2. 硬约束（与任务书（一）完全一致）

1. **只允许修改**：`src/analytics/` 下任意 `.rs`、`src/exporter/ai_coach_schema.rs`、`src/collector/memory_sampler.rs`、`src/bin/dump_inspector.rs`；`src/types.rs` 只允许追加 `#[serde(default)]` 字段。
2. **冻结区严禁改动**：`src/main.rs`、`src/collector/perf_watcher.rs`、`src/collector/ring_buffer.rs`、`src/collector/raw_input.rs`、`src/math/`、`src/gui/`、`src/process/`、`src/lib.rs`、`Cargo.toml`、`Cargo.lock`、`tests/` 下既有文件。
3. 严禁 `cargo update` / 新增依赖（windows-gnu 工具链，Cargo.lock 锁版本）。
4. 只读安全红线：仅 `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` + `ReadProcessMemory`；禁止写入/注入/输入合成。
5. 注释中文；不得删除/改写无关既有注释；不得执行任何命令。
6. **冻结 API 签名不变**：`MemorySampler::sample_single_frame(&mut self, proc: &ProcessHandle, reflector: &mut Ue4Reflector, raw_input: &RawInputAccumulator, timestamp_ms: f64) -> Option<WorldFrameSnapshot>`。
7. `WorldFrameSnapshot` / `BotSnapshot` 是 `Copy` + 定长数组的冻结契约，**不得加字段**；如需传递元信息，用 `MemorySampler` 内部状态或 `AiCoachSessionReport`/`SessionMeta` 追加 `#[serde(default)]` 字段。

## 3. 已核实的缺口成因链（本地实测，四段叠加）

### 3.1 现有刷新逻辑（`src/collector/memory_sampler.rs:903–921`，摘录）

```rust
let now_ticks = self.clock.now_ticks();
// 仅当场上已有存活靶标但玩家武器句柄尚未挂载（挑战刚开始瞬间）时启用 50ms 快扫；
// 纯菜单无靶标或正常对局中一律维持 500ms 常规扫描周期。
let any_alive_bot = self.cached_bots.iter().any(|b| b.health > 0.0);
let rescan_interval_ms = if any_alive_bot && self.cached_player.weapon_actor == 0 {
    50.0
} else {
    500.0
};
let should_rescan = match self.last_actor_scan_ticks {
    None => true,
    Some(prev) => self.clock.ticks_to_ms(now_ticks - prev) >= rescan_interval_ms,
};
if should_rescan || self.cached_player.pcm == 0 {
    if !self.refresh_actor_handles(proc, reflector) {
        return None;
    }
    self.last_actor_scan_ticks = Some(now_ticks);
}
```

### 3.2 成因链

1. **Bot 挂载盲窗**：50ms 快扫的前提是 `cached_bots` 中**已有**存活 Bot。挑战开始瞬间 `cached_bots` 为空 → 仍按 500ms 周期扫描 → 最长 500ms 内 `active_bots_count=0`、武器句柄也为 0。
2. **入帧门槛在冻结区**：`src/main.rs:327–334` 仅 `active_bots_count > 0` 的帧才入环形缓冲（且会清 `challenge_start_ticks`）。**该门槛不可改**——Bot 挂载前的帧注定不入 ring，修复方向只能是"让 Bot/武器更早被发现"与"补偿已丢失的计数基线"，不要试图改 main.rs。
3. **武器句柄滞后 + 计数器基线丢失**：Bot 先挂载、武器后挂载期间 `shots_fired_total` 恒 0（memory_sampler.rs:946–949 仅 `weapon_actor != 0` 时读计数器）。武器挂载后第一帧读到的是**绝对累计值 N**（游戏侧已开火 N 发）；而 `compute_counter_spans`（ai_coach_schema.rs，只累计帧间正增量）与冻结的 `perf_watcher.rs::span_shots`（last−first）都不计首帧基线 → 光束 50Hz×每批 ~10 发下 500ms 盲窗 ≈ 最多 250 发，叠加武器滞后实测 0–130 发乃至 ~500 发偏差。
4. `refresh_actor_handles`（:708–892）在 GWorld/PC 为 0 时返回 false → 整帧 `None`（:713–715、:733–735），同样丢帧。武器解析 `resolve_weapon_actor`（:309–348）：`NativeWeapons[CurrentWeaponNum_]` 优先、`CachedWeapons[0]` 回退。

### 3.3 相关既有机制（保留，不得破坏）

- 几何缓存键 `(bot_addr, root_comp_addr, bb_height_bits, bb_radius_bits)` 防换图残留（:839–861）；`health<=0` Bot 热路径探测复活（:986–1000）。
- Bot 候选优先 `MetaGameState::Characters`（+0x02F0，count 1..=64 批量读指针，:757–782），为空回退 `ULevel::Actors`（:784–823，负缓存 `non_bot_actors_cache`）。
- 每 500ms 常规刷新同时承担"换图/换武器句柄更新"职责，**不得把正常对局中的扫描频率整体拉高**（功耗与读取负载约束：实机单帧读取预算 ~45–50μs，500Hz）。
- `main.rs:429–467` 已做快速重开时间窗切片（冻结）；首帧基线补偿必须能甄别"上一回合残留计数"与"本回合开局已开火"，不得把跨回合残留计入本局。

## 4. 设计要求（必须实现；细节可优化但需说明理由）

### 4.1 采样侧：缩短开局盲窗（memory_sampler.rs）

- 在**不显著提高正常对局/纯菜单扫描负载**的前提下，让"挑战开始瞬间 Bot 0→N、武器 0→N"更快挂载。可行方向（任选或组合，论证功耗）：
  - 放宽快扫触发条件：如 `cached_bots.is_empty()` 且检测到"玩家 Pawn/武器计数器活动、上一帧 shots>0 而本帧 bots==0、PCM 刚变化"等开局信号时，临时启用 50ms（或更短）快扫，挂载完成后自动回落 500ms；
  - 武器句柄为 0 但 Bot 已挂载时维持现有 50ms 快扫（已有，保留）；
  - 为快扫窗口设置上限时长/退出条件，防止纯菜单长期高频扫描。
- 所有新增阈值写成带中文注释的命名常量；说明最坏情况下额外 `ReadProcessMemory` 次数/秒的量级。
- 不得改 `sample_single_frame` 签名与 `WorldFrameSnapshot` 布局。

### 4.2 导出侧：首帧计数器基线补偿（ai_coach_schema.rs）

- `compute_counter_spans`（或其调用处）在**甄别安全**的前提下把首帧基线 `frames[0].shots_fired_total / shots_hit_total` 计入 span：
  - 必须给出甄别规则，区分"本回合开局盲窗内已开火 N 发"（应补偿）与"快速重开/上一回合残留计数"（不应补偿）。可用信号：首帧 `active_bots_count`、首帧武器句柄是否刚挂载、计数器是否在会话早期从 0 跳变、与官方 `.perf` 计数的关系等——规则要保守，宁可少补不可错补，并写明理由。
  - 若判定无法安全甄别，允许选择"仅在光束会话（任务书（一）的标志）且首帧即有非零计数、且官方计数 ≥ 遥测 span + 首帧基线时补偿"这类保守策略。
- 补偿量建议以 `#[serde(default)]` 追加字段暴露（如 `SessionMeta` 或 `IntegrityCheck` 追加 `opening_baseline_compensation: u32`），便于实机对账取证；字段名可微调。
- **不得修改** `perf_watcher.rs` 的 `span_shots`；对账告警口径以 exporter 侧 `integrity_check` 为准。
- 既有对账规则保留：已匹配 perf 时 kills 取官方值（含 0）、0 击杀 TTK 强制 0、`counter_fired_span > event_fired * 2` 的口径选择（与任务书（一）改动兼容）。

### 4.3 诊断侧（可选加分项，dump_inspector.rs）

- `--once` 路径可增加"武器挂载瞬间原始计数器首读值"打印，便于实机取证开局缺口（现有 `record_500hz_window` 1.0s 基准保留）。不强制。

### 4.4 新增单元测试（必须）

- 位置：`src/exporter/ai_coach_schema.rs` 或 `src/collector/memory_sampler.rs` 内嵌 `#[cfg(test)] mod tests`；**不得新建/修改 tests/ 下文件**。
- 至少覆盖：
  1. **开局缺口补偿**：合成帧序列首帧 `shots_fired_total=N`（模拟盲窗后首读）→ 断言 span 含基线、补偿字段=N、与官方计数对账一致。
  2. **快速重开残留不误补**：构造会被甄别规则排除的首帧非零场景 → 断言不补偿。
  3. 采样侧快扫触发/回落逻辑若可纯函数化（把触发判定抽成不依赖句柄的纯函数），为其写单元测试；若强依赖系统句柄无法单测，说明原因并以实机验证代替。
- 既有全部测试（含任务书（一）新增者）必须继续通过。

## 5. 输出格式（与任务书（一）相同）

对每个修改过的文件输出完整文件内容：

````
=== FILE: src/collector/memory_sampler.rs ===
```rust
（完整内容，不得省略）
```
=== END ===
````

最后附「设计说明与验收映射」：逐条对应第 4 节；重点论证①快扫的功耗上界②基线甄别规则为何不会把上一回合残留计入本局③与任务书（一）改动的兼容性。

## 6. 需随本任务书附带的源码文件

> **转发操作**：仓库根目录已预生成 `任务包E_附件二_开局缺口源码合集.txt`（约 187KB），但其中 `ai_coach_schema.rs` 与 `types.rs` 是**任务书（一）应用前**的旧版。**必须先应用（一）的产出，再让本地 Agent 重新生成合集二**，然后连同本任务书一起粘贴给 Gemini；否则两份产出会互相覆盖。

必需（修改目标）：
1. `src/collector/memory_sampler.rs`（1146行）
2. `src/exporter/ai_coach_schema.rs`（**任务书（一）应用后的最新版**）
3. `src/types.rs`（**任务书（一）应用后的最新版**）
4. `src/bin/dump_inspector.rs`（298行，若做 4.3）

只读参考（冻结区，禁止修改）：
5. `src/main.rs`（760行，重点 :327–334 入帧门槛、:429–467 快速重开切片、:488 对账路径）
6. `src/collector/perf_watcher.rs`（877行，重点 `span_shots` :233–240 与对账告警）
7. `src/process/attach.rs` 与 `src/process/ue4_reflection.rs`（ProcessHandle / Ue4Reflector 接口）
8. `tests/perf_reconcile_test.rs`（183行，必须保过的 4 个对账用例）

## 7. 本地验收门禁（由本地 Agent 执行）

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo build --release --bin kovaaks-telemetry   # 零警告
cargo build --release --bin dump-inspector      # 零警告
cargo test                                      # 全部通过
```

实机验收（需用户配合，见《任务包E_实机对账清单.md》）：SmoothBot 连续跟靶 ≥3 局，`output/telemetry_reconcile.log` 中开局 span 偏差告警较基线（~500 发）明显缩小。
