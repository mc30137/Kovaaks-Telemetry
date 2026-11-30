# 任务包 I —— 数据管道与测量精度（AI 消费层）

> **已归档（2026-11-30）**：本任务包未按原方案实施；上游 `ai_first_data_pipeline.md` 与 `aimtrace_feature_gap_analysis.md` 已从工作区移除，文中行号与代码位置基于 2026-11-28 基线，现已漂移。
> 仅作历史方案留档，**不要按本文直接施工**；若重启该方向，请先按当前 `main` 重新核对。当前灵敏度链路已由 `src/collector/sensitivity.rs` 与 `src/gui/sens_lab.rs` 另行实现。
>
> 交接对象：本项目实现 Agent
> 交接日期：2026-11-28
> 上游分析：[ai_first_data_pipeline.md](ai_first_data_pipeline.md)（取舍与依据）、[aimtrace_feature_gap_analysis.md](aimtrace_feature_gap_analysis.md)（竞品对照，其中 4.1/4.3/4.7 已废弃）
> 前置阅读：`AGENTS.md` 第一部分（铁律）、第四部分（冻结契约）

---

## 0. 任务定位

**一句话**：把「500 Hz 原始数据」变成「AI 能正确读懂的分层数据」，让本地 AI Coach 有过程证据可看，而不是只拿到一组合成后的结论数字。

**设计前提（不可动摇）**：软件 = 测量仪 + 数据管道；分析、评分、诊断、建议全部由本地 AI Coach Agent 完成。

**本任务包不产出任何结论型字段**：不加评分、等级、0–100 指数、`verdict`、`level`、`summary`、场景推荐、课表、握法诊断。

> 理由不是"AI 会做"，而是**一旦 JSON 里出现 `overall_score: 78`，AI 就会锚定这 78 分去编解释**，把复盘变成复述。同理任何判断型字符串都会作为既有结论被继承。这条是硬约束，评审时按此驳回。

**当前基线**：`main` 分支，`cargo check` 于 2026-11-28 18:27 通过（2.27 s 增量）。工作区有他人未提交改动，见 §7。

---

## 1. 已核实现状（不要重复造轮子）

### 1.1 已经存在、必须复用的能力

| 能力 | 位置 | 说明 |
| :--- | :--- | :--- |
| 配置持久化 | `src/gui/settings.rs:31` `AppSettings` | `telemetry_settings.json`，已有 `data_save_dir` / `ui_lang`；**新配置项加在这里，不要新建 settings.json** |
| AI Coach 工作区脚手架 | `src/gui/settings.rs:135 scaffold_ai_coach_workspace` | 自动生成 `AGENTS.md` / `CLAUDE.md` / `DATA_SCHEMA.md` / `state/coach_state.json` / `exported_sessions/manifest.json` / `memory/*.md` |
| 一键导出到 AI 工作区 | `src/gui/coach_export.rs:393 export_sessions_to_ai_coach` | **只做 `fs::copy`**：把会话 JSON 复制到 `ai coach/exported_sessions/<date>/`，并维护 `coach_state.json` 与 `manifest.json`。**没有做任何加工** |
| 字段说明文档 | `src/gui/settings.rs:409 DATA_SCHEMA_MD_TEMPLATE` | 静态字符串，已逐字段写明单位与坐标约定（质量不错），但**与代码无绑定，会漂移** |
| 报告版本号 | `src/exporter/ai_coach_schema.rs:490` | `schema_version: "1.0.0"` |
| 会话 JSON 写盘 | `src/main.rs:162-183 save_session_report_json` | 写到 `<sessions_dir>/<date>/<scenario>_<ts>.json` |
| 合成轨迹测试范式 | `tests/synthetic_replay_test.rs` | 手搓 `WorldFrameSnapshot` 序列，新测试沿用同样风格 |

### 1.2 已核实的关键缺陷（本任务包要修的）

| # | 缺陷 | 证据 |
| :--- | :--- | :--- |
| D1 | **开火时刻被 2 ms 量化**：`t_shot = frames[k].timestamp_ms`，即"观测到计数器增加的帧"，真实开火落在 `(t[k-1], t[k]]` 内 | `src/math/projection_3d.rs:368` |
| D2 | **RawInput 完全没有时间戳**：只暴露累计 `(dx,dy,bool)`，DOWN 边沿的确切时刻在聚合时丢失 | `src/collector/raw_input.rs:48-76` |
| D3 | **"点击前 12 ms 漂移"锚在开火帧上，不是按压时刻**：物理含义是"开火前 12 ms"，而非"按下左键前 12 ms" | `src/analytics/smoothness_analyzer.rs:73-77` |
| D4 | **无轨迹点**：`shot_events` 只有落点与汇总，AI 无法评价"这一发怎么甩过去的" | `src/types.rs:330 ShotEventRecord` |
| D5 | **无中间分辨率层**：500 Hz 30k 帧 → 会话级 summary，中间为空；全帧塞不进 LLM 上下文，summary 又看不到过程 | — |
| D6 | **原始帧不留存**：环形缓冲用完即弃，算法一改历史 100+ 局全部作废 | `src/collector/ring_buffer.rs` |
| D7 | **灵敏度完全未知**：AI 无法把 12° 过冲换算成 cm 偏差，也无法判断跨局是否可比 | — |
| D8 | **起手窗口固定**：预瞄等待、长按停顿会被算进 TTFM，制造"反应慢"的假象 | `src/analytics/flick_analyzer.rs` |

---

## 2. 交付物（5 个子项，按 P0 → P2 排序）

每个子项都可独立验收、独立提交。**不要一次性全部改完再验。**

### 2.1 [P0] 时间基准：三时间戳模型

**目的**：把"按下""开火""采样帧"三个时刻拆开。这是后续所有时序指标精度的基础，也是唯一能测「输入→开火延迟」的前提。

**改动点**

`src/collector/raw_input.rs`：在 `RawInputAccumulator` 增加两个原子字段，在 `WM_INPUT` 处理里写入：

```rust
pub struct RawInputAccumulator {
    // ... 既有字段保持不变
    /// 最近一次 LEFT_DOWN 的 QPC ticks（0 表示本次消费窗口内无新按下）
    pub last_down_qpc: AtomicI64,
    /// LEFT_DOWN 边沿累计计数（消费端比对增量判断"本帧有无新按下"）
    pub down_count: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ClickEdge { pub qpc_ticks: i64, pub dropped: u8 }

/// 取走本帧内新增的按下边沿。若一帧内出现 >1 次按下（极不可能），只保留最后一次并置 dropped。
pub fn take_click_edge(&self) -> Option<ClickEdge>;
```

- `consume_frame_delta()` **签名与语义保持不变**（下游 5 处调用不动），`take_click_edge()` 单独调用。
- 采样线程（`src/collector/memory_sampler.rs:1172` 附近）在 `consume_frame_delta` 后立刻取一次 edge。

`src/types.rs`：`WorldFrameSnapshot` 增加

```rust
/// 本帧内新发生的左键按下时刻（QPC ticks，0 表示本帧无新按下）
#[serde(default)]
pub press_qpc: i64,
```

⚠️ `WorldFrameSnapshot` 是 `Copy` 且每帧含 16 个 bot，**不要**加 `Option<f64>` 或 `Vec`，会破坏 `Copy` 与大数组默认值。

`src/math/projection_3d.rs`：`DetectedShot` 增加

```rust
/// 匹配到的按压时刻（相对对局起点的 ms，None = 该发找不到对应按压边沿）
pub press_ms: Option<f64>,
/// 按压 → 计数器观测到开火 的延迟（ms）。分辨率受 2 ms 采样限制，仅用于中位数统计。
pub input_to_shot_ms: Option<f64>,
```

匹配规则：取 `t_shot` 之前 250 ms 内**最后一个** `press_qpc != 0` 的帧；`input_to_shot_ms = t_shot - press_ms`。若落在 250 ms 之外或为负，置 `None`（**不要用 0 填充**）。

**验收**
- 单测：构造 3 帧，第 2 帧带 `press_qpc`，断言 `press_ms`、`input_to_shot_ms` 数值正确；第 1 帧的 press 不应被第 3 帧的 shot 复用（超出窗口）。
- 单测：一帧内 `down_count` 增加 2 → `dropped == 1`。
- 实机：`dump-inspector --once` 不回归；一局点射后统计 `input_to_shot_ms` 中位数应在 `2–20 ms` 区间（超出说明匹配逻辑有误）。

**风险**：`GLOBAL_ACCUMULATOR` 是 `static mut`，`WM_INPUT` 在窗口线程；写入 QPC 用 `QueryPerformanceCounter` 直接调用即可（不要跨线程拿 `QpcClock` 引用）。

---

### 2.2 [P0] 测量卫生：起手裁剪与停顿断段

**目的**：修 TTFM 的系统性偏差。现在固定回溯窗会把"举着准星等靶"的时间算进反应时间，AI 会忠实照这个假象写复盘。

**改动点**：`src/analytics/flick_analyzer.rs` 的甩枪窗口切分

引入两个常量（参照 AimTrace `TraceAnalysis.cs:196`，但单位换成本项目的 ms/deg）：

```rust
const FLICK_LOOKBACK_MS: f64 = 650.0;   // 向前最大回溯
const FLICK_PAUSE_BREAK_MS: f64 = 95.0; // 相邻帧时间差 > 此值 → 认为从静止起手，断段
const FLICK_QUIET_TRIM_DEG: f32 = 0.05; // 段首连续小于此角位移的帧 → 裁掉（约 3 counts @ 0.022°/count）
```

- **断段**：从 `t_shot` 向前遍历，`t[i] - t[i-1] > 95 ms` 即在此截断，起点取 `i`。
- **静默裁剪**：段长 > 8 时，从段首连续裁掉逐帧角位移 `< 0.05°` 的样本，但**至少保留 5 帧**，且不得裁到目标帧。
- 阈值用**角度**而非 counts（本项目有相机角度，不该退回 counts 口径）。

⚠️ 这段逻辑同时影响 `reaction_time_funnel_ms` 的四段拆分与 `flick_kinetics` 的落点分类，改动后**必须重跑 `cargo test --test synthetic_replay_test`**，并人工核对 `output/sessions/2026-11-2x` 里一局真实点射的 `total_ttfs_avg`：应在改动后**下降**（因为去掉了等待时间），若上升说明断段方向写反了。

**验收**
- 单测：合成"静止 400 ms → 200 ms 甩枪 → 点击"，断言 TTFM 不包含那 400 ms。
- 单测：段首插入 10 帧 0.01° 微抖，断言被裁掉且起点正确。

---

### 2.3 [P1] 数据层：L2 分箱时序 + L1 逐发轨迹 + 灵敏度

#### (a) L2 `TimelineBin`（50 ms）

**目的**：给 AI 一个"能塞进上下文的过程"。500 Hz 全帧 30k 行太多，summary 太粗；50 ms × 60 s = 1200 行正好。

新增 `src/analytics/timeline.rs`：

```rust
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TimelineBin {
    pub t_ms: u32,        // 箱起点（相对对局）
    pub dx: i32,          // 累计 RawInput X counts
    pub dy: i32,
    pub path_deg: f32,    // 箱内视线扫过的角路径长 Σ(|Δyaw_eff| + |Δpitch|)
    pub yaw_deg: f32,     // 箱末绝对朝向（已解卷绕）
    pub pitch_deg: f32,
    pub on_target: Option<f32>, // 在靶帧占比 0..1；本箱无有效目标 → None（序列化为 null）
    pub lmb: f32,         // 左键按住占比 0..1
    pub shots: u8,        // 箱内开火数
}

pub fn build_timeline(frames: &[WorldFrameSnapshot], bin_ms: u32) -> Vec<TimelineBin>;
```

- 固定 `bin_ms = 50`，箱数上限 `1200 * 60`（1 小时）防爆内存。
- `on_target`：该帧 `active_bots()` 中存在 `r_norm <= 1.0` 的投影则计 1；无目标时该帧不计入分母，全箱无有效帧 → `None`。
- `path_deg` 用 `kinematics::unwrap_yaw_angles()` 的**原始解卷绕序列**（不是 SG 平滑后的 `KinematicsSeries.unwrapped_yaw_deg`），否则会把真实抖动抹掉。

**红线**：分箱**只用于呈现与粗扫**。任何既有指标继续走 500 Hz 计算。20 ms 分箱会把 8–25 Hz 震颤整段抹掉（这正是竞品评不出真实震颤的原因），不得为了"省事"让 `tremor_power_ratio` 去读分箱数据。

#### (b) L1 逐发轨迹

`src/types.rs`：

```rust
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TracePoint { pub dt_ms: i16, pub u: i16, pub v: i16 } // u,v = r_norm × 1000

// ShotEventRecord 内新增
#[serde(default, skip_serializing_if = "Vec::is_empty")]
pub trace: Vec<TracePoint>,
```

- 由 `detect_and_project_shots` 里已有的 `k-1` 回溯窗口顺手投影生成（不要重算一遍）。
- 等距降采样到 **≤48 点**，首点为起手、末点为开火时刻（补一个 `t_shot` 的合成点，与 AimTrace 做法一致）。
- `u/v` 乘 1000 后 clamp 到 `i16` 范围（约 `±32R`，远超需要）。
- `dt_ms` 用相对首点的偏移，`i16` 足够（< 32 s）。

**体积**：6 B/点 × 48 × 500 发 ≈ 144 KB 二进制，JSON 文本约 3×，可接受。

⚠️ **必须加上限与抽样**（实测教训）：`output/sessions/2026-11-22/VT_Controlsphere_*.json` 单局 `shot_events` 高达 **5966 条**（连续射击场景逐发记录），单文件已 2.4 MB；若再叠加 48 点 trace，单局 L1 会到 5 MB 级。

- `shot_events` 超过 **1500** 条时**等距抽样**后落盘（参照 `TraceAnalysis.cs:379-395` 的 `MaximumClickPlots` 做法），保留首尾与过冲/脱靶样本优先；
- `SessionMeta` 增加 `shot_events_total` 与 `shot_events_sampled`，让 AI 知道"这是抽样后的样本"，避免把抽样密度当作击发频率；
- 汇总指标（命中率、TTFM 中位数等）**必须用全量样本计算**，只有逐发明细才抽样——否则统计量会失真。

#### (c) 灵敏度实测

新增 `src/analytics/sensitivity.rs`：

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SensitivityEstimate {
    pub deg_per_count: Option<f32>,     // 水平轴
    pub counts_per_360: Option<f32>,    // = 360 / deg_per_count，无需 DPI
    pub cm_per_360: Option<f32>,        // 需 DPI
    pub samples: u32,                   // 参与回归的帧数
    pub mad: f32,                       // 中位数绝对偏差，衡量稳健性
    pub confidence: Confidence,         // High / Low / Insufficient
    pub lag_frames: u8,                 // 互相关选出的最佳滞后
}
```

算法（顺序不可颠倒）：

1. **对齐**：`dx` 是 1000 Hz 累计到 2 ms 帧的值，`Δyaw` 是帧间差分，存在 0–2 ms 错位。对 `lag ∈ {0,1,2}` 帧做互相关，取 `Σ(Δyaw·dx_lag)` 最大者。
2. **回归**：仅取 `|dx| >= 3` 的帧（剔量化噪声）。`r_i = Δyaw_i / dx_i`，取**中位数**；同时算最小二乘 `k = Σ(Δyaw·dx)/Σ(dx²)`。
3. **一致性**：`|median - k| / k > 5%` → `confidence = Low`（通常意味着丢帧或抬头/低头耦合）。
4. `counts_per_360 = 360 / deg_per_count`；`cm_per_360 = counts_per_360 / DPI × 2.54`。
5. 有效样本 < 200 帧 → `Insufficient`，所有 `Option` 置 `None`。

- DPI 加到 `AppSettings`（`src/gui/settings.rs:31`）：`#[serde(default)] pub mouse_dpi: u32`，默认 0 表示未知。
- 可选交叉校验：读 `%LOCALAPPDATA%\FPSAimTrainer\Saved\SaveGames\weaponsettings.ini` 的 `HorizontalSens` / `SensScale`，与实测 `deg_per_count` 比对，差异 > 5% 时在 `SessionMeta` 标 `sens_config_mismatch: bool`。Yaw 常数表参照 `SensitivityConfig.cs:46`（Valorant 0.07 / OW2·COD 0.0066 / R6 0.00572957795 / CS2·Apex 0.022）。
- ⚠️ 用 `unwrap_yaw_angles()` 的**原始**输出，不要用平滑后的序列（SG 滤波有相位滞后，会系统性低估 `deg_per_count`）。

**验收**
- 单测：合成 `deg_per_count = 0.022` 的帧序列（含 ±1 count 噪声），断言估计误差 < 1%。
- 单测：人为把 `dx` 平移 1 帧，断言 `lag_frames == 1`。
- 单测：全零 `dx` → `Insufficient`，所有字段 `None`（不得写 0）。

---

### 2.4 [P1] 管道：分层落盘 + 导出旁挂 + schema 生成化

#### (a) 落盘布局（与既有命名并列，不要新建目录层级）

```text
<sessions_dir>/<date>/<scenario>_<ts>.json              既有：L0 派生报告
<sessions_dir>/<date>/<scenario>_<ts>.shots.jsonl       新增：L1 逐发 + trace
<sessions_dir>/<date>/<scenario>_<ts>.timeline.csv      新增：L2 50 ms 箱（1200 行）
<sessions_dir>/<date>/<scenario>_<ts>.frames.csv        新增：L3 500 Hz 全帧
```

- **同名前缀 + 后缀**，便于目录列表聚簇、便于导出时按前缀整体复制。
- L3 列：`t_ms,cam_x,cam_y,cam_z,yaw,pitch,fov,dx,dy,lmb,fired,hit`。30k 行 ≈ 1.8 MB。
- **v1 不压缩**：`Cargo.toml` 无 `flate2`，不要为了 gzip 引入新依赖（AGENTS §1.3）。若确需压缩，必须先用 `cargo build --release --bin kovaaks-telemetry` 实测 GNU 链接不破。
- L3 由设置项控制：`AppSettings.save_raw_frames: bool`（默认 `true`），且仅当 `duration_sec >= 20` 时写。
- 写盘全部走"临时文件 + rename"的原子写（参照 `Storage.cs:406` 的思路），避免游戏崩溃留下半截文件。

**性能红线**：对局结束后的总落盘耗时 < 150 ms（`fs::write` 1.8 MB + 序列化）。若超，L3 改为后台线程写，但必须保证进程退出前 join。

#### (b) 导出旁挂

`src/gui/coach_export.rs:393` 现在只 `fs::copy` 主 JSON。改为：复制主 JSON 后，**按同前缀扫描并复制存在的旁挂文件**，并在 `state.coach_state.json` 的 `ExportedRecord` 增加：

```rust
pub has_trace: bool,
pub has_timeline: bool,
pub has_frames: bool,
```

`manifest.json` 同步输出这三个布尔，让 AI Agent 能先判断"这局有没有过程证据"再决定怎么读。

#### (c) schema 生成化 + 漂移测试

`DATA_SCHEMA.md` 目前是 `settings.rs:409` 里的静态字符串，会与代码漂移。改法（分两步，不要一次做大重构）：

1. **本任务包只做漂移测试**：新增 `tests/schema_drift_test.rs` —— 构造一份满字段的 `AiCoachSessionReport` 序列化为 `Value`，递归收集所有 key，断言每个 key 都出现在 `DATA_SCHEMA_MD_TEMPLATE` 文本里。缺失即测试失败。
2. 后续再考虑把模板挪到 `assets/data_schema.md` + `include_str!`，并加字段级 `MetricMeta`（本次不做，避免范围蔓延）。

**为什么这条重要**：AI 读 `log_dimensionless_jerk_avg: -3.2` 时若不知道"越接近 0 越平滑、典型区间、何时不可比"，就只能猜。`DATA_SCHEMA.md` 是它唯一的字典，字典过期比没有字典更危险。

---

### 2.5 [P2] CLI：批处理与重算

新增 `src/bin/report_cli.rs`（**独立 bin**，因为主程序是 `#![windows_subsystem = "windows"]`，无法向终端输出）：

```bash
kovaaks-report --batch <sessions_root>        # 遍历全部会话，补生成缺失的 L1/L2/L3（仅对存在 L3 的）
kovaaks-report --reanalyze <session.json>     # 从 L3 重算 L0，覆盖前先备份 .bak
kovaaks-report --check <sessions_root>        # 只检查完整性：缺哪些旁挂、schema 版本是否过期
```

- 参数解析手写 `std::env::args()`（项目无 clap，`dump_inspector.rs` 已是此风格），**不引入新依赖**。
- `--reanalyze` 依赖 L3 存在；L3 缺失时明确报错"该局无原始帧，无法重算"，不要静默跳过。

---

## 3. 契约变更汇总

| 字段 / 文件 | 类型 | 兼容策略 |
| :--- | :--- | :--- |
| `WorldFrameSnapshot.press_qpc` | `i64` | `#[serde(default)]`，缺省 0 = 无按压边沿 |
| `DetectedShot.press_ms` / `input_to_shot_ms` | `Option<f64>` | 不影响 JSON（`DetectedShot` 不导出） |
| `ShotEventRecord.trace` | `Vec<TracePoint>` | `#[serde(default, skip_serializing_if = "Vec::is_empty")]` |
| `ShotEventRecord.press_ms` / `input_to_shot_ms` | `Option<f32>` | 同上，缺失即 `None` |
| `AiCoachSessionReport.timeline` | `Vec<TimelineBin>` | `#[serde(default, skip_serializing_if = "Vec::is_empty")]`——**注意：不进主 JSON，见下** |
| `AiCoachSessionReport.sensitivity` | `Option<SensitivityEstimate>` | `#[serde(default)]` |
| `SessionMeta.sens_config_mismatch` | `bool` | `#[serde(default)]` |
| `SessionMeta.shot_events_total` / `shot_events_sampled` | `u32` | `#[serde(default)]`，缺失时视为"未抽样"，读端按全量处理 |
| `schema_version` | `"1.0.0"` → `"1.1.0"` | 读取端按前缀判断，1.x 全兼容 |
| `AppSettings.mouse_dpi` | `u32` | `#[serde(default)]` |
| `AppSettings.save_raw_frames` | `bool` | **注意：`bool` 的 `serde(default)` 是 `false`**，需要自定义 `default_true()` 或改为 `Option<bool>`，否则老用户会被静默关掉 L3 |

**`timeline` 不进主 JSON**：1200 个箱会把 4–7 KB 的报告撑到 200 KB，GUI 加载变慢。改放 `timeline.csv` 旁挂，`AiCoachSessionReport` 只加 `pub has_timeline: bool` 之类的索引位。若坚持内嵌，必须先实测 `gui/data.rs` 的扫描耗时。

**兼容性红线**
- 所有新字段必须 `#[serde(default)]`，否则 `output/sessions/2026-11-2x` 的历史文件直接反序列化失败、`KovaaksCoachApp` 加载即崩。
- 缺失值一律 `None` / `null` / `—`，**绝不填 0**——0 会被 AI 当成真实测量值参与推理。
- 不重命名、不删除任何既有字段（AI 侧 `DATA_SCHEMA.md` 与教练记忆已依赖）。

---

## 4. 验收清单

**每个子项提交前**
```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
cargo check                                        # 必须 0 warning 新增
cargo test                                         # 合入前先记录实际通过数，之后不得减少
cargo build --release --bin kovaaks-telemetry      # GNU 链接必须通过
```

**合入前整体验收**
1. `cargo test` 全绿，新增测试覆盖 §2.1–§2.3 的 6 个断言点。
2. 加载旧会话：手动打开 `output/sessions/2026-11-23/*.json`，GUI 不崩、缺失字段显示 `—`。
3. 实机一局静态点射（≥30 s）：
   - 目录下出现 4 个同名文件；
   - `shots.jsonl` 每行 `trace` 长度 ≤48；
   - `timeline.csv` 行数 = ⌈duration/50ms⌉；
   - `frames.csv` 行数 ≈ duration×500；
   - 总落盘耗时 < 150 ms（复用 `save_session_report_json` 既有的 `t0` 计时，把 L1–L3 写盘纳入同一次统计）。
4. 实机一局跟枪（`is_beam_tracking_session == true`）：`shots.jsonl` 为空是**正确**行为（无逐发概念），但 `timeline.csv` 与 `frames.csv` 必须存在。
5. `kovaaks-report --check` 对 `output/sessions` 全量跑一遍，输出统计而非 panic。

**回归观察项**（数值应朝哪个方向变，写进提交说明）
- `total_ttfs_avg`：应**下降**（去掉等待时间）。
- `avg_micro_correction_duration_ms`：可能小幅变化，属预期。
- `high_freq_tremor_8_25hz_power_ratio`：**不应变化**（若变了说明分箱数据被误用进频域计算）。

---

## 5. 禁止事项

| 禁止 | 原因 |
| :--- | :--- |
| 新增评分 / 等级 / 指数 / `verdict` / `level` / `summary` 字段 | 锚定 AI，使其只复述软件结论 |
| 场景推荐、课表、握法诊断 | 与 AI Coach 职责重叠，且属结论型 |
| 用分箱数据计算既有指标 | 50 ms 分箱会抹掉 8–25 Hz 震颤，指标失真 |
| 新增 Cargo 依赖（含 `flate2` / `clap` / `chrono`） | AGENTS §1.3：`windows-link` 系列会破 GNU 链接；确需引入必须先实测 release 构建 |
| 写入游戏内存 / 改 `.perf` / `Stats.csv` | AGENTS §1.2 反作弊红线 |
| 用 0 填充缺失测量值 | AI 会把 0 当真实值推理 |
| 重命名既有 JSON 字段 | AI 侧 schema 与教练记忆已依赖 |
| 在主工作树切分支 | AGENTS §1.6：会触发 autostash 卷走未跟踪数据 |

---

## 6. 建议提交拆分

| # | 提交 | 内容 | 依赖 |
| :--- | :--- | :--- | :--- |
| 1 | `feat(collector): RawInput 按下边沿 QPC 时间戳` | §2.1 的 accumulator + 帧字段 | 无 |
| 2 | `feat(analytics): 三时间戳对齐与输入→开火延迟` | `DetectedShot.press_ms` | 1 |
| 3 | `fix(analytics): 甩枪起手停顿断段与静默裁剪` | §2.2 | 无 |
| 4 | `feat(analytics): 50ms 分箱时序层` | §2.3(a) + `timeline.csv` | 无 |
| 5 | `feat(analytics): 逐发轨迹点` | §2.3(b) + `shots.jsonl` | 无 |
| 6 | `feat(analytics): 灵敏度实测` | §2.3(c) + `AppSettings.mouse_dpi` | 无 |
| 7 | `feat(export): 旁挂文件导出与 manifest 标记` | §2.4(b) | 4,5 |
| 8 | `test(schema): DATA_SCHEMA 漂移检测` | §2.4(c) | 无 |
| 9 | `feat(cli): kovaaks-report 批处理与重算` | §2.5 | 4,5,7 |

提交 1–3 可并行；4–6 相互独立；7 依赖 4、5；9 依赖全部。

---

## 7. 协同风险（交接前必读）

1. **工作区有他人未提交改动**：`src/gui/{app,coach_panel,data,mod,theme,widgets}.rs`、`src/main.rs`、`src/gui/tabs/*` 均为 `M`；`src/gui/{aimlabs_heatmap,coach_export}.rs` 与 `src/gui/ai_chat/`（空目录）为未跟踪。
   - **不要 `git add -A`**，会把他人的半成品一起提交。
   - 若需并行，按 AGENTS §1.6 使用独立 `git worktree`，禁止在主工作树 `git checkout`。
   - 动手前先确认 `git status`，并在提交说明里只列本任务包涉及的文件。
2. **`coach_export.rs` 是进行中的 WIP**：§2.4(b) 要改的正是它。若发现它正在被他人编辑，先与用户确认归属，不要强行覆盖。
3. **单实例互斥锁**：实机验收时若已有 `kovaaks-telemetry.exe` 在跑（可能是沙盒桌面上的僵尸进程），先 `Get-Process kovaaks-telemetry | Select Path` 确认路径，再 `Stop-Process`，否则新窗口不可见（AGENTS §1.5）。
4. **数据目录可能被设置改过**：`AppSettings.data_save_dir` 非空时，会话写到用户指定目录而非 `output/sessions`。验收前先读 `telemetry_settings.json`，别在错误目录里找文件。

---

## 8. 参考坐标

| 主题 | 本项目 | AimTrace（仅作算法参照） |
| :--- | :--- | :--- |
| 开火时刻赋值 | `src/math/projection_3d.rs:368` | — |
| RawInput 聚合 | `src/collector/raw_input.rs:48` | `Native.cs:113` |
| 点击前漂移 | `src/analytics/smoothness_analyzer.rs:60-130` | `TraceAnalysis.cs:1413`（按压后 28 ms） |
| 甩枪窗口切分 | `src/analytics/flick_analyzer.rs` | `TraceAnalysis.cs:434`、`:196` |
| 20 ms 分箱原型 | 无 | `TraceAnalysis.cs:221-294` |
| 逐发轨迹降采样 | 无 | `TraceAnalysis.cs:570-578` |
| deg/count 常数、cm/360 | 无 | `SensitivityConfig.cs:46`、`:77` |
| ini 读取 | 无 | `SensitivityConfig.cs:140` |
| 原子写 | `src/main.rs:183`（当前是裸 `fs::write`，需改为临时文件 + rename） | `Storage.cs:406` |
| 导出旁挂 | `src/gui/coach_export.rs:393` | `Storage.cs:424` |
