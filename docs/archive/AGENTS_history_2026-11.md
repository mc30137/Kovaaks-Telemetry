# AGENTS.md 历史章节归档（2026-11，Milestone 1 – 第二阶段）

> **归档日期：2026-11-30**。以下内容从 `AGENTS.md` 原「2.2 – 2.7」整节移出，保持原文与当时的章节编号。
> 记录的是 **2026-11-22 至 2026-11-29** 的开发过程：Milestone 1–4 验证记录、第一阶段任务包 A–D、第二阶段任务包 E / F / F2 / G / H 的封板日志与旧门禁基线。
>
> **本文只作追溯用途，不得作为施工依据**：其中的提交号、测试通过数、文件行数、目录路径（如 `D:\Agent Workspace\AI Coach`）与「7-Tab 单页应用」等描述均已被后续第三、四阶段取代。当前事实以 `AGENTS.md` 第二部分为准。

---

### 2.2 已完成并验证通过的模块清单（Milestone 1 – 4）

#### Milestone 1：UE4 挂载、AOB 扫描与动态反射（已完成 & 实机验证）
- **核心文件**：`src/process/attach.rs`、`src/process/scanner.rs`、`src/process/ue4_reflection.rs`、`src/bin/dump_inspector.rs`。
- **已验证机制**：
  - `.text` 段 RIP 相对寻址 AOB 扫描 + 静态 PE 离线自检（实机扫描约 `30.8–37.1 ms`）。
  - `FNamePool` 字符串解码、分块 `GUObjectArray` 扫描、`UStruct::ChildProperties` -> `FField` 属性链遍历（索引 380 个类并缓存至 `offsets_cache.json`）。
- **已验证目标二进制与 UE4.26 偏移基准**：
  - 游戏可执行文件：`D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\Binaries\Win64\FPSAimTrainer-Win64-Shipping.exe`
  - 引擎版本：`++UE4+Release-4.26`
  - Struct/FField 内部偏移：`USTRUCT_SUPER_OFFSET = 0x40`、`USTRUCT_CHILD_PROPERTIES_OFFSET = 0x50`、`FFIELD_NEXT_OFFSET = 0x20`、`FFIELD_NAME_OFFSET = 0x28`、`FPROPERTY_OFFSET_INTERNAL = 0x4C`
  - 全局 RVA 与 AOB 特征码：
    - `GWorld` (`UWorld*`)：`0x52A75C8` —— AOB: `48 8B 1D ?? ?? ?? ?? 48 85 DB 74 ?? 41 B0 01`
    - `GNames` (`FNamePool`)：`0x50F8400` —— AOB: `48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? C6 05 ?? ?? ?? ?? 01 0F 10 03 4C 8D`
    - `GUObjectArray.ObjObjects`：`0x51706B8` —— AOB: `48 8B 05 ?? ?? ?? ?? 48 8B 0C C8 48 8D 04 D1`
  - 游戏核心反射类与已验证字段偏移（保存在 `offsets_cache.json`）：
    - `KovGameState_C` / `MetaGameState`：`Characters`（`+0x02F0`，`TArray<AMetaCharacter*>`，Bot 快速索引路径）
    - `FPSCharacter_C` / `MetaCharacter`：`WeaponHandler`（`+0x05B8`）、`CachedWeapons`（`+0x0940`）、`DamageDone`（`+0x0A20`）、`LastVelocity`（`+0x0C10`）、`Health`（`+0x0E58`）、`mCharacterProfileNative`（`+0x0610`，其中 `maxHealth` 位于 `+0x18`）
    - `BP_WeaponHandler_C` / `WeaponHandler`：`NativeWeapons`（`+0x0288`）、`CurrentWeaponNum_`（`+0x0298`）
    - `WeaponParentActor`：`ShotsHitThisSession`（`+0x0288`）、`ShotsFiredThisSession`（`+0x0290`）、`DamageDoneThisSession`（`+0x02A8`）
    - `PlayerCameraManager`：`CameraCachePrivate` POV 坐标 Location（`+0x1AF0`）、旋转 Rotation（`+0x1AFC`）、视场角 FOV（`+0x1B08`）

#### Milestone 2：500Hz 内存采集 + 1000Hz RawInput + `.perf` 对账（已完成 & 实机验证）
- **核心文件**：`src/collector/raw_input.rs`、`src/collector/memory_sampler.rs`、`src/collector/ring_buffer.rs`、`src/collector/perf_watcher.rs`。
- **实机性能与能力**：
  - `CreateWaitableTimerExW(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)` + `QpcClock` 单调时钟驱动 500Hz 采样；每 `500 ms`（通过 `last_actor_scan_ticks`）自动刷新玩家/武器/Bot 句柄（优先 `MetaGameState::Characters`，回退 `ULevel::Actors`）。
  - 实机 1 秒 500Hz 基准：`Avg Tick Read = 44.80–49.39 μs`，`Avg Jitter = 0.0284–0.0778 ms`。
  - 预分配 `60,000` 帧环形缓冲（对应 500Hz 下 `120s` 连续记录）。
  - 原生 Protobuf Wire 解析器读取 `D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances\*.perf`，并与 `stats\* Stats.csv` 对账。

#### Milestone 3：3D 靶面投影与 6 维度分析引擎（已完成 & 单元测试通过）
- **核心文件**：`src/types.rs`、`src/math/projection_3d.rs`、`src/math/kinematics.rs`、`src/math/submovement.rs`、`src/analytics/{heatmap.rs, flick_analyzer.rs, tracking_analyzer.rs, smoothness_analyzer.rs, reaction_analyzer.rs, switching_analyzer.rs}`、`src/exporter/ai_coach_schema.rs`、`tests/synthetic_replay_test.rs`。
- **已验证能力**：
  - UE4 左手坐标系视射线与靶面求交及击杀/瞬移 `k-1` 帧坐标回溯。
  - Yaw `±180°` 解卷绕、5 点 Savitzky-Golay 平滑求导、`LDLJ` 平滑度、8–25Hz FFT 震颤谱及 Meyer 主/微调子运动切分。
  - `cargo test --test synthetic_replay_test` 实测 `3 passed; 0 failed`（覆盖靶面左右命中/脱靶投影、`15°` Flick 过冲 `2°`、正弦追踪 `180ms` 延迟三大基准用例）。

#### Milestone 4：原生 GUI（现为 7-Tab，含第一阶段 C 增量）、自动启停与跨仓库联动（已完成 & 实机验证）
- **核心文件**：`src/gui/mod.rs`、`src/gui/app.rs`、`src/main.rs`。
- **已验证能力**：
  - `eframe 0.28`（`glow` 后端）桌面应用提供 6 大分析标签页（第一阶段任务包 C 另增第 7 个 AI Coach 面板标签页）：`1. Heatmap & Spatial`、`2. 8-Way Polar & Matrix`、`3. Reaction & Fitts's Law`、`4. Switching, Mechanics & Fatigue`、`5. Timeline & Inspector`、`6. Cross-Session Progression`。
  - 局内智能低功耗休眠：存在活跃 Bot 且 `1.2s` 内检测到视角变化或射击行为时进入 `InChallenge`（500ms 轻量化刷新），暂停/结算/切屏立即唤醒为 `IdleInMenu`。
  - 实机采集验证：`output/sessions/2026-11-22/` 中多个实机回合与官方 `.perf` 实现 `96/102`、`95/102`、`92/98` 发射击/命中 0 误差对账。
  - **已归档会话数据差异说明**：
    - `output/sessions/2026-11-21/`：早期 GUI 测试用的合成 142 发演示数据与测试 JSON。
    - `output/sessions/2026-11-22/`：实机 500Hz 全量 3D 遥测导出（`coordinate_system = "view_aligned_target_plane_normalized_uv"`）。
    - `output/sessions/2026-11-23/`：从外部 RawInput 历史录制 `.krun.gz` + `Stats.csv` + `.perf` 回填的 7 局样本（`coordinate_system = "backfilled_rawinput_only_no_3d_target_pos"`，因无 3D 靶点坐标，其 `u_norm / v_norm / r_norm` 均为 `0.0`）。
    - `output/sessions/2026-11-24/`：实机 23 局（20 MB），全部为 `view_aligned_target_plane_normalized_uv` 完整 3D 遥测：`SmoothBot` ×6、`Whisphere` ×3、`VT Controlsphere` ×1、`StaticSwitchingVox` ×3、`1wall 6targets small` ×3、`Pasu Voltaic Reload` ×3、`eth Pasu Micro` ×4。**首次覆盖光束转火（`StaticSwitchingVox`）与 `Pasu` 动态点射题型**。
    - `output/sessions/2026-11-24-e/`：任务包 E 阶段实机 7 局（`Smoothbot Voltaic Easy` ×3、`StaticSwitchingVox` ×2、`VT Pasu Novice S5` ×2），携带 `is_beam_tracking_session` 与 `opening_baseline_compensated_*` 新字段。
  - **外部集成位置（位于独立目录 `D:\Agent Workspace\AI Coach`，不在本 Git 仓库内）**：
    - `recorder.py`：配合 Steam 启动项 `--launch %command%`，通过 `_ensure_route3_telemetry_running()`（`STARTUPINFO` `SW_SHOWNORMAL = 1`）自动启动 `kovaaks-telemetry.exe`。
    - `ac_brief.py`：通过 `_load_route3_telemetry_section()` 检索 `output/sessions/**/*.json`，向 AI Coach 简报自动注入 `4b. 3D 靶面空间遥测与生物力学诊断` 小节。

---

### 2.3 第一阶段任务包 A / B / C / D —— 已完成并总验收封板
> 封板基线：`main` 提交 `e1ccd23`；门禁 `cargo build --release --bin kovaaks-telemetry`、`cargo build --release --bin dump-inspector` 零警告，`cargo test` 共 `25 passed; 0 failed`（18 单元 + 4 对账集成 + 3 合成轨迹）。第一阶段临时交接文档、往返记录与分支已清理，以下为沉淀下来的已验证机制。

- **任务包 A（时间戳与对账）已完成**：
  - `src/collector/perf_watcher.rs::format_epoch_ms_iso8601` 将 `.perf` 毫秒时间戳转为 ISO-8601 UTC 字符串（纯算法，零新增依赖）。
  - `Stats.csv` 先于 `.perf` 落盘时等待 `CSV_PERF_GRACE`（3s）再兜底；`pick_frames_for_perf` 支持 `stash+ring` 连续合并，修复同一回合被拆段导致的截断；对账状态跳变写入 `output/telemetry_reconcile.log`。
  - 集成测试：`tests/perf_reconcile_test.rs`。
- **任务包 B（非胶囊碰撞体与光束武器）已完成**：
  - `src/collector/memory_sampler.rs` 以 `CharacterProfileNative::CharBoundingBox (@Profile+0xE0)` 的半径/总高为权威尺寸，并按 `CurrentBody`（`SphereBody` / `CubeBody` / `CylBody`）指针比对识别几何形态；柱体垂直半高与网格半高偏差 `> 20%` 时取网格躯干半高；几何缓存键为 `(bot_addr, root_comp_addr, bb_height_bits, bb_radius_bits)` 防止换图残留；`health <= 0.0` 的靶标在热路径中被探测复活。
  - 光束武器计数器按约 `50Hz` 批量写入：`src/exporter/ai_coach_schema.rs::compute_counter_spans` 在 `counter_fired_span > event_fired * 2` 时以计数器跨度作为 `integrity_check` 对账口径；已匹配官方 `.perf` 的会话 `kills_total` 严格以 `official_kills` 为准（包括 `0`），`kills_total == 0` 时 TTK 三项强制为 `0.0`。
  - 实机已验证：`SmoothBot`（柱体）、`Smoothsphere`（球体）。**尚缺盒体（`CubeBody`）实机样本**。
- **任务包 C（GUI）已完成**：
  - 7-Tab 原生 GUI：原 6 个分析 Tab + `7. AI Coach 简报 & 画像`（`src/gui/coach_panel.rs`，后台子进程调用 `ac_brief.py`，`--sync-memory` 完成后自动重载画像）。
  - `timestamp_utc` 混合格式统一解析为 Unix 毫秒排序；`coordinate_system == "backfilled_rawinput_only_no_3d_target_pos"` 的回填会话显示降级横幅；`kills_total == 0` 或 `avg_ttk_ms <= 0.0` 的 TTK 显示 `—` 且不参与跨局均值与 PB；跨局均值不含当前局；Tab 5 对连续跟靶光束会话给出提示；已落盘的历史伪击杀局（`shots_fired >= 2000 && kills_total <= 2 && avg_ttk_ms < 500.0`）在加载时清洗。
- **任务包 D（AI Coach 外部仓库）已完成**：
  - `D:\Agent Workspace\AI Coach\ac_brief.py` 的 `4b` 节区分三种模式（实机 3D / RawInput 回填降级 / 最近参考会话）；对连续光束跟靶会话只输出跟靶同步动力学与平滑度，不输出光束 tick 伪造的反应漏斗与点击牵拉。
  - `--sync-memory` 将 `memory/player_profile.md` 的 `AUTO-ROUTE3` 块拆为「甩枪着陆力学与平滑度」与「跟靶 3D 同步动力学与平滑度」两张表。
- **`accuracy_heatmap.coordinate_system` 的实测取值（以此为准，覆盖早期描述）**：
  - 实机 3D：`"view_aligned_target_plane_normalized_uv"`（早期合成演示数据兼容 `"target_centric_normalized_radius_1"`）；
  - 离线回填：`"backfilled_rawinput_only_no_3d_target_pos"`（`u_norm / v_norm / r_norm` 全为 `0.0`，消费端禁止视为有效 3D 落点）。

### 2.4 第二阶段（任务包 E / F / F2 / G / H）总验收封板状态
1. ~~**光束跟靶会话被当成“点击”解算**~~ → **已由任务包 E 解决**（解算层双签名识别，见 2.6）。
2. ~~**开局挂载缺口**~~ → **已由任务包 E 解决**（采样层 50ms 开局探测 + 导出层首帧基线补偿，见 2.6）。
3. **题型覆盖**：`Pasu`（动态点射）与 `Static Switching`（转火）已补齐实机样本；**盒体（`CubeBody`）场景实机 `dump-inspector --once` 取证仍待人工跑一局采集**。
4. ~~**GUI 文件过大 & Tab 3/4 跟靶自适应**~~ → **已由任务包 F 解决**，见 2.5。
5. ~~**画像自动化与第 4 节 3D 空间证据融合**~~ → **已由任务包 G 解决**，见 2.7。
6. ~~**全局 KPI 横幅光束口径 & E 权威字段接入**~~ → **已由任务包 F2 解决**，见 2.5。
7. ~~**废局孤儿导致的 `.perf` 与帧窗错位、计数器单帧抖动切分**~~ → **已由任务包 H 解决**，见 2.7。

- **第二阶段封板时的门禁基线（历史留档，当前值见 2.8）**：
  - `cargo build --release --bin kovaaks-telemetry` 与 `--bin dump-inspector` 零警告；
  - `cargo test` **`58 passed; 0 failed`**（37 单元 + 4 对账集成 `perf_reconcile_test` + 14 帧窗配对 `stash_pairing_test` + 3 合成轨迹 `synthetic_replay_test`）；
  - 外部 `AI Coach`：`py -m py_compile ac_brief.py recorder.py` 退出码 `0`，`--sync-memory` 实测聚合 52 局有效 3D 会话并输出双表与新列。

### 2.5 第二阶段任务包 F + F2（GUI 模块化与全界面光束口径自适应）—— 已完成并合入 `main`
> 任务包 F 提交：`2436a98`、`acce04b`、`addc401`、`86e4edc`；任务包 F2 提交：`678d97d` → `merge(task-f2)` 合入 `main`（`1b6601a`），临时 worktree 与旧分支已清理。

- **模块拆分**：`src/gui/app.rs` 由 `5265` 行降至约 `1070` 行壳层，新增：
  - `theme.rs`：`palette` 调色板常量与 `configure_visuals_and_fonts`（中文字体 / 暗色视觉）；
  - `data.rs`：历史目录扫描、轻量元数据预解析、混合时间戳归一化、TTK 口径判定、光束会话判定；
  - `widgets.rs`：卡片 / 徽章 / Tooltip / 2D 矢量绘图原语 / 跟靶同步动力学共用视图；
  - `tabs/{heatmap,polar8way,reaction_fitts,mechanics,timeline,progression}.rs`：6 个分析 Tab 各自独立。
  - `src/gui/mod.rs` 的 `pub use app::{...}` 公开导出集合与 `launch_gui` 签名**逐字未变**；已迁至 `data` 的公开函数由 `app.rs` 以 `pub use` 继续提供 `app::*` 路径。
- **契约注意（后续改 GUI 必读）**：`TabSharedContext` 出现在 `pub trait TelemetryTab` 的方法签名中，因此**类型本身必须保持 `pub`**，只能把字段降为 `pub(crate)`；若整体降为 `pub(crate)` 会触发 E0446（private type in public interface）。
- **两层光束判定（`src/gui/data.rs`）**：
  - `is_beam_tick_session(report)`：**不要求** `tracking_analysis.applicable`。判据为「批采样签名（[`is_beam_batched_session`]）」**或**「`shot_events >= 300` 且四段耗时中位数 `< 35 ms`」（人类可持续点击下限约 36 ms）。
  - `is_continuous_beam_tracking(report)` = `report.tracking_analysis.applicable && is_beam_tick_session(report)`。
  - **为什么必须分两层**：`StaticSwitchingVox` 是光束武器（60s 内 3531 条、约每 10ms 一条、`ttfm` 中位 0、拉枪幅度仅 2.45°），但转火场景没有持续 >300ms 的跟靶段，`applicable == false`；若按"跟靶 && 光束"单判据，它会被当成点击局并展示合计仅 **17 ms** 的伪反应漏斗。
- **Tab 3 / Tab 4 表现**：
  - 连续跟靶 → 跟靶同步动力学（`velocity_gain_mean` / `reversal_reaction_latency_ms_avg` / `steady_state_rmse_deg` / `time_on_target_pct`）+ 平滑度与震颤；
  - 光束转火 / 点射 → 隐藏反应漏斗、拉枪动力学、Fitts 散点、转火效率与「点击前 12ms 牵拉罗盘」，改为「点击口径不可用说明」+ 平滑度 + 局内疲劳；
  - 两者均保留「改为显示点击口径（仅诊断）」显式开关；会话元信息栏按口径显示「连续光束跟靶」/「光束逐 tick」徽章。
- **实机复算（`output/sessions/2026-11-24/` 23 局）**：`SmoothBot` 6 / `VT Controlsphere` 1 / `Whisphere` 3 → 跟靶视图；`StaticSwitchingVox` 3 → 隐藏点击口径；`1wall 6targets` 3 / `Pasu Voltaic Reload` 3 / `eth Pasu Micro` 4 → 保持点击口径（漏斗 497–623 ms 属合理人类区间）。
- **与任务包 E 的集成（重要）**：任务包 E 分支起，光束会话在**解算层**就整体抑制伪甩枪事件，导出的 `shot_events` 为**空数组**。若 GUI 仍以「事件数 ≥ 300」判定，会退回点击口径并渲染 `Total TTFS = 0.0 ms`、已分析拉枪总数 `0` 的空漏斗。为此新增兜底：
  - `has_shot_events(report)`：区分「解算层抑制」与「本局没开火」；
  - `has_smoothness_metrics(report)`：识别武器句柄未挂载导致的 LDLJ / Velocity CV 全 `0`，不再展示零值 KPI 卡；
  - `is_continuous_beam_tracking` = `applicable && (光束逐 tick || 无逐发事件)`；
  - 零事件时 Tab 3 / Tab 4 走「零事件说明卡」或跟靶同步动力学，元信息栏显示「解算层未产出逐发事件」徽章。
  - **E 分支 7 局实测**（2026-11-24 22:03–22:12，已归档至 `output/sessions/2026-11-24-e/`）：`Smoothbot Voltaic Easy` ×3 与 `StaticSwitchingVox` ×1 → 跟靶视图；`StaticSwitchingVox` ×1（`applicable=false`）与 `VT Pasu Novice S5` ×1 → 零事件说明卡；`VT Pasu Novice S5` ×1（正常）→ 点击口径。
- **~~待任务包 E 排查的整局漏采~~（已澄清并由 H 修复）**：`VT_Pasu_Novice_S5_1795529539.json` 的 `telemetry_shots_fired = 0` **不是**武器句柄未挂载，而是 `.perf` 到达时 stash 队列已被错配腾空、ring 仅剩 45 帧残帧，已由任务包 H（见 2.7）根治。
- **F2 新增（接入 E 权威字段 + 全局 KPI 横幅自适应，仅改 `src/gui/{app,data,widgets}.rs`）**：
  - `is_beam_tick_session` 优先采信 `report.is_beam_tracking_session`（`#[serde(default)]`），同时保留旧 JSON 启发式兜底；
  - 新增 `opening_baseline_compensation`，存在开局盲窗补偿时在会话元信息栏渲染琥珀色徽章与说明 Tooltip；
  - `render_global_kpi_ribbon` 按 `KpiMetricMode`（`Click` / `BeamTracking` / `BeamSwitching`）分流第 4–6 卡，避免在光束会话下展示 `Initial On-Target 0%` 与点击牵拉空枪；新增 2 项 serde/口径单元测试。
- **仍待完成**：真实桌面遍历 7 Tab × 全历史会话无 Panic，尚未由人工复核（Agent 禁止在隔离沙盒桌面拉起 GUI，见 1.5）。
- **构建提示**：GUI 运行中时 `target/release/kovaaks-telemetry.exe` 被占用会导致链接失败（`os error 5`），可临时用 `CARGO_TARGET_DIR=target/gate-release` 完成门禁验证，不要为此杀掉用户正在使用的 GUI。

### 2.6 第二阶段任务包 E（解算层光束识别 + 开局缺口）—— 已完成并合入 `main`
> 原分支 `feat/task-e-analytics-beam-and-box`，提交 `ce1f085`、`2be93c8` → 已合入 `main`（`24d294a`）；实机 7 局样本归档于 `output/sessions/2026-11-24-e/`。

- **光束判定（解算层）**：`detect_beam_tracking_session` 采用双签名，任一成立即判定为连续光束会话：
  1. **高频连发签名**：计数器增量事件间隔中位数 ≤ `25 ms`（≥ 40 发/秒）；
  2. **批量写入签名**：中位间隔 ≤ `45 ms` 且单帧增量 ≥ 2 的事件占比 ≥ 50% 且总跨度 > 事件数 × 2。
  实机标定：`SmoothBot` 12.1ms、`VT Controlsphere` 10.1ms、`Whisphere` 20.6ms、点击场景 `1wall6Targets` 563ms。
  **原任务书「跨度 > 事件数 × 2」单判据在此数据下永不成立**（SmoothBot/Controlsphere 每 tick 仅 `+1`，`span == 事件数`），不得回退。
- **光束会话口径**：`shot_events` 置空、`flick_kinetics` / `reaction_time_funnel_ms` / `directional_anisotropy_8way` 归零、
  `click_disturbance` 归零；疲劳分段改用 `compute_beam_fatigue_segments`（全帧/计数器口径）；
  `tracking_analysis` 与 `accuracy_heatmap` 聚合统计保留；`target_switching` 仅在击杀总数 > 0 时保留
  `avg_overkill_stop_delay_ms`，其余两项归零。
- **开局缺口补偿（导出层）**：补偿量 = `min(首帧计数器基线, 官方计数 − 遥测 span)`，
  仅在光束会话 + 官方成绩已匹配 + 帧窗内计数器单调不减时生效，补偿后永不超出官方计数。
  实机：SmoothBot 补 314 发、Vox 补 28 发，两局均实现 `0` 偏差对账。
- **采样层**：无存活靶标时每 `50 ms` 做开局轻量探测（UWorld → GameInstance → LocalPlayers → PC → Pawn 与武器句柄），
  发现 UWorld 切换 / Pawn 重生 / 武器挂载或换实例即开启 `50 ms` 快扫窗口并强制重扫，窗口上限 `3 s`
  后回落 `500 ms`；正常对局读取负载不变（探测 ≤ 240 次读取/秒）。
- **诊断**：`dump-inspector.exe --once` 新增 `Weapon Mount / Counter First-Read Diagnostics` 段。
- **仍待实机取证**：盒体 `CubeBody` 场景执行 `dump-inspector.exe --once`（`Kind=Box` + 四角分布）。

### 2.7 第二阶段任务包 G（外部 AI Coach）与任务包 H（帧窗时间轴配对）—— 已完成并合入/验收
- **任务包 G（`D:\Agent Workspace\AI Coach\{ac_brief.py, recorder.py}`）已完成并验收**：
  - `recorder.py`：新增 `MemorySyncScheduler`（静默防抖 `120s` + 最小间隔 `300s` + `.sync_memory.lock` 互斥锁 + 退出前 `flush()`），接入 `run_daemon` / `cmd_launch` / `cmd_session`，支持 `--no-auto-sync`。
  - `ac_brief.py`：新增 `_route3_peer_stats` / `_route3_spatial_obs`，将 3D 偏心象限（含抽样噪声门控、居中 12pp 守卫、擦边脱靶括注）、点击前牵拉（静态 OR / 动态 AND / `_route3_is_beam_like` 跳过）与跟靶速度增益（`0.90~1.12` + `p25/p75/IQR` 伪稳定分支 + `min_valid=0.20` 退化守卫）融入第 4 节观察项；`AUTO-ROUTE3` 表追加「点击牵拉」「增益四分位距」列；`cmd_sync_memory` 改用临时文件 + `os.replace` 原子写入。
  - **验收补修**：接入任务包 E 的 `is_beam_tracking_session` 字段（`StaticSwitchingVox` 等光束转火不再把 0.000R 归零值当成稳定点击牵拉，4b 节为光束转火单独输出平滑度与 `avg_overkill_stop_delay`，并展示开局盲窗基线补偿量）。
- **任务包 H（`src/main.rs`、`src/collector/perf_watcher.rs`、`tests/stash_pairing_test.rs`）已完成并合入 `main`（`9cf62de`）**：
  - `pending_completed_frames` 升级为 `CompletedRoundFrames`（墙钟起止时间 + `counter_fired_span`），`main.rs` 引入 `daemon_start_epoch_ms` 墙钟锚点；
  - `select_round_index_for_perf` 按「过期淘汰（`STASH_EXPIRE_MS`）→ 时间窗 `±5s` 邻近优先 → 开火数亲和度兜底（并列取更晚）」择取候选；`ReconcilePick` 新增 `used_stash` / `unused_stash` 将未采用候选回填队列（上限 3），消除废局孤儿导致的后续全链错位；
  - 新增 `CounterDropGuard` 状态机（`RESET_CONFIRM_MS = 30ms` 确认窗口）抑制单帧误读抖动导致的短窗截断；
  - **验收补修（`c10828a`）**：抽离 `split_frames_at_reset` 严格使用 `f.timestamp_ms < reset_t_ms`（避免把归零帧划入上一回合末尾导致 `span_shots == 0`），并在确认窗内 `.perf` 提前直接排空 `ring` 时同步按 `pending_reset_t_ms()` 拆分；新增 `tests/stash_pairing_test.rs` 共 **14 项**测试。

---

## 附：任务包 G / I / J 详细封板记录（2026-11-30 由 `AGENTS.md` §2.8–2.10 迁入）

> 迁入原因：`AGENTS.md` 只保留当前生效契约（见 §2.8 汇总），以下为完整实施过程、旧门禁数与历史测试数，仅作追溯。

### 2.8 任务包 G：2D/3D 双模轻量化遥测回放（2026-11-29，分支 `feat/task-g-dual-mode-replay`）

> 合并后按当前 `main` 基线编号为 §2.8；本节记录任务包 G 的双模回放契约。
> 规格书原文：`task_g_kovaaks_dual_mode_replay_spec.md`（工作区外，不随仓库分发）。

#### 2.8.1 侧车文件与数据契约（`src/types.rs`）
- 每局在会话 JSON 同目录、同 stem 生成 `*.replay.json`，`replay_version = "1.0.0"`（`REPLAY_SCHEMA_VERSION`）。
- `SessionReplayData`：`replay_version / scenario_name / session_start_utc_ms / duration_ms / base_interval_ms(=8) / cam_origin_cm / cam_keys / target_catalog / frames / events`；任务包 J 追加 `#[serde(default)] is_truncated_window`（>20,000 帧丢帧时为 true）。
- `ReplayFrameTuple` 首字段是**相对上一帧的毫秒增量 `dt_ms: u16`**（不是绝对时间），绝对时间必须整数累加还原；`alive_uids` 为空数组表示沿用上一帧存活集合；目标位置 = `target_catalog.anchor_pos_cm` + 本帧 `moved_deltas`；相机位置取「不晚于当前帧的最后一个 `cam_keys`」（分段常量）。
- 主报告只追加 `#[serde(default, skip_serializing_if = "Option::is_none")] replay_file: Option<String>`，写的是**相对文件名**；主报告体积与 `<50KB` 口径不变，`ac_brief.py` 等旧消费端忽略未知字段。

#### 2.8.2 构建路径：导出期确定性抽取，**不是**采样期双写（`src/replay_recorder.rs`）
- 规格书 §4.1 建议在 500Hz 采样循环内双写 `ReplayRecorder` —— **明确不采用**：主循环帧窗要过「计数器重置切分 → stash → `.perf` 时间窗配对 → ring 合并/回填 → 时长切片 → 时间戳归零」六阶段，双写会形成第二套切分逻辑，stash 回填或切片边界一旦不同就与主报告错位（任务包 H 同源 P0）。改为对**最终导出帧窗**做一次性抽取：125Hz 抽取 + 角度 0.01° 量化 + 厘米量化 + 锚点增量 + 相机稀疏关键帧，回放帧与 `analyze_session` 输入严格一一对应，且为纯函数可单测。
- 规格书 §4.2 的 `take_matching_stash`（结束时间 ±5s）**已由任务包 H** 的 `select_round_index_for_perf` 覆盖（时间窗 + 开火数亲和度 + 过期淘汰 + 未采用候选回填），**不再引入第二套匹配器**，回放直接复用 `.perf` 选中的最终帧窗。
- `duration_ms` 由 `dt_ms` 累加得出（不再取原始末帧时间），保证时间轴长度与帧序列严格一致；125Hz 抽取的尾部截尾 ≤7ms，对 `.perf` ±50ms 验收口径无影响。
- 实测体积：60s 移动单靶 **259.1 KB / 7500 帧 / 119 事件**，60s 六静态靶 **140.0 KB / 7500 帧 / 0 事件**，均低于 280KB 上限。
- 事件流复用 `detect_and_project_shots` + `detect_kills`：同帧击杀合并为 `event_kind=2`（Kill），光束会话只保留击杀；超过 1200 条时保留全部 Kill、其余等步长抽稀。

#### 2.8.3 GUI 第 8 个标签页（`src/gui/replay_math.rs` + `src/gui/replay_panel.rs`）
- `ActiveTabId::Replay = 7`，标题栏 8 项（`双模回放 / Dual Replay`）；回放页**绕开** `main_tab_scroll`，直接 `TopBottomPanel::top(工具栏 56px) + TopBottomPanel::bottom(时间轴 68px) + CentralPanel(画布)`，否则 `ui.available_height()` 会被滚动区压成 0。
- 工具栏：`3D 第一人称 / 2D 靶面微距`、播放暂停、`0.25× / 0.5× / 1.0×`、尾迹 `150/300/500ms`（单按钮循环）、`FOV 90°/103°/120°`（单按钮循环）、语言胶囊（`tr(lang, 中文, English)` 顺序，中文在前）。
- 3D 第一人称：天球纬线/经线、球/胶囊/盒投影、主目标呼吸环、世界锚定的彗星尾迹（≥120°/s 蓝 `#38BDF8`、≥25°/s 黄 `#FACC15`、其余绿 `#34D399`）、事件闪光（Hit 绿圆环 / Miss 品红叉 / Kill 金色菱形）。
- 2D 靶面微距：画布高度对应 6×radius、靶框（球/胶囊/盒）、环形 1R 刻度、`(du,dv)` 轨迹与事件落点。
- 时间轴：Kill 金色刻度贴顶、Miss 品红圆点贴底、Hit 细刻度居中；拖动/点击 scrubber 定位；「上一处/下一处空枪」跳转到 `t−350ms` 并强制 `0.25×`，「上一次/下一次击杀」跳转到 `t−350ms`。
- 数学层不变量：`lerp_angle_deg(179,-179,0.5) == ±180`；`project_world_to_screen` 对 `depth <= 10cm`（相机背后）返回 `None`；`camera_basis_ue4` 三轴正交；`project_ray_to_target_plane` 与 `src/math/projection_3d.rs` 的切平面同源（`cos_theta <= 0.1` 拒绝）。
- 无头冒烟：`egui::Context::default()` 渲染 3D/2D 两模式并断言 `FullOutput.shapes` 非空，防止真实桌面外无法验证时出现 panic。

#### 2.8.4 已知限制（任务包 I 已解决形状问题，保留历史说明）
- ~~**`BotSnapshot` 冻结契约不扩展**~~ → **已由任务包 I 解决**（见 2.9）：`BotSnapshot` 追加 `#[serde(default)] collider_kind`，采样层写入 `CurrentBody(CubeBody/SphereBody/CylBody)` 真实形态；回放不再依赖尺寸猜测。
- 旧会话（2026-11-28 之前）没有侧车，回放页只显示说明卡，不视为错误；聚合视图同样不提供逐帧回放。
- 旧版侧车（catalog 全为 Sphere 的 2026-11-29 实机 5 局）在 GUI 加载时按主报告 / 场景名自动升级形状，但**旧主报告里的 `r_norm / radial_zone_pct` 仍是圆形口径**，无法离线重算；新导出的会话才是完整形状口径。
- 真机 `.perf` ↔ 回放时长已由导出层尾部补齐（±0ms），但真实桌面目视复核仍需人工完成。

#### 2.8.5 门禁基线（2026-11-29 实测，本 worktree）
- `cargo build --release --bin kovaaks-telemetry`：零警告（50.6s）；`--bin dump-inspector`：零警告（17.4s）；
- `cargo test`：**`117 passed; 0 failed`**（93 lib 单元 + 2 main + 4 `perf_reconcile_test` + 14 `stash_pairing_test` + 4 `synthetic_replay_test`），新增回放相关 24 项（9 构建器 + 8 数学层 + 6 面板 + 1 侧车加载链路）。

### 2.9 任务包 I：碰撞体形状贯通 + 回放瘦身（2026-11-30，分支 `feat/task-i-collider-shape-and-replay-slim`）

> 规格书原文：`task_i_collider_shape_heatmap_and_replay_slim_spec.md`（工作区外，不随仓库分发）。
> 目标：彻底修正「方块靶被当成圆形」的命中判定 / 热力图 / 回放三条链路，并把 1wall 6targets 侧车压回 180KB 内。

#### 2.9.1 冻结契约扩展（`src/types.rs`）
- `BotSnapshot` 末尾追加 `#[serde(default)] pub collider_kind: u8`：`0 = SPHERE`、`1 = CAPSULE`、`2 = BOX`（常量见 `types::replay_collider_kind`）。旧 JSON / 合成测试缺省为 0，反序列化零破坏。
- `AccuracyHeatmap` 末尾追加 `#[serde(default)] primary_collider_kind: u8` 与 `#[serde(default)] primary_target_aspect: f32`（`H/R`，旧 JSON 缺省 0.0，渲染层回退 1.0）。
- 全仓 `BotSnapshot { … }` 字面量已同步补 `collider_kind`（测试 / 合成数据统一填 0 或真实 kind）。

#### 2.9.2 采样层真实形状识别（`src/collector/memory_sampler.rs`）
- `resolve_bot_collider_geometry` 增加 `PSphereBody / PCubeBody / PCylBody` 指针比对（`CurrentBody` 带物理材质时此前会漏判）。
- 回退 RootComponent 时读取 `CharBoundingBox` 首字节 `BoundingBoxType`：`0=Capsule, 1=Sphere, 2=Box`，作为第二道形态校验（`char_bb[0].to_bits() & 0xFF`）。
- `CachedBotHandle` 与 `bot_geometry_cache` 的值从 `(radius, half_height)` 扩为 `(radius, half_height, collider_kind)`；缓存键仍为 `(bot_addr, root_comp_addr, bb_height_bits, bb_radius_bits)`，换图不会残留旧形态。`ColliderShapeKind::to_contract_u8` 对未知网格只按尺寸兜底为 Sphere/Capsule，**绝不返回 Box**。

#### 2.9.3 投影与热力图形状口径（`src/math/projection_3d.rs` + `src/analytics/heatmap.rs`）
- 新增 `compute_shape_normalized_radius(u, v, R, H, kind)`：
  - Sphere = `sqrt(u²+v²)`；Box = `max(|u|,|v|)`（Chebyshev / L∞，四角 `(0.95,0.92)` 判为靶内）；Capsule = 中间圆柱段 + 上下半球帽分段包络。
  - `TargetProjection` 追加 `collider_kind`；`r_norm <= 1.0` 从此对所有形状都表示「靶面真实外边界内」，五环 / 四象限 / 八方向玫瑰图同步获得形状语义。
- `compute_accuracy_heatmap` 统计主目标形状众数与平均纵横比；无逐发事件（光束跟枪）时从帧窗首个存活 Bot 回填，保证 UI 不丢形状。

#### 2.9.4 GUI 三态渲染（`aimlabs_heatmap.rs` / `heatmap.rs` / `data.rs` / `app.rs` / `replay_*`）
- `data::resolve_report_collider_kind`：`BOX/CAPSULE` 直接采信；`primary_target_aspect > 0.01` 时 `kind = 0` 视为**新版实测 Sphere**（不再被场景名覆盖）；仅旧存档（`kind=0` 且 `aspect<=0.01`）才按场景名回填（`tile/cube/box → BOX`，`smoothbot/vox/cylinder/capsule/strafe/gauntlet → CAPSULE`）。**`1wall` 系列是 `Spheroid` 靶，绝不进入 `BOX` 分支**。
- 多局聚合 `aggregate_same_scenario_reports` 同步汇总 `primary_collider_kind`（众数）与 `primary_target_aspect`（有效局平均），避免切到「1 天 / 1 周 / 全部」后退回 Sphere 或 `1.85` 硬编码；旧版 Tile 聚合仍按场景名回填 Box。
- Aimlabs 珠光引擎新增 `shape_normalized_r` + `surface_normal_3d`：Sphere 圆球、Capsule 胶囊柱、Box 3D 倒角方块瓷砖；Box 四角不再被圆形遮罩裁掉，密度场 / 命中散点 / 旧汇总近似三条路径统一按形状判定。
- 经典热力图参考环按主目标形态画圆 / 胶囊框 / 方形框；胶囊框在归一化 `(u,v)` 平面使用全宽 `2r_px`，圆角按 `1/aspect` 缩放，保证 `|u_norm| <= 1.0` 的侧壁命中落在绿色靶框内；回放 `ReplaySequence` 直接消费 catalog 的真实 kind。
- **旧侧车兼容**：`load_replay_sidecar` 发现 catalog 全为 SPHERE 时，按主报告或场景名自动升级为 BOX/CAPSULE（不改磁盘文件），2026-11-29 的 Tile Frenzy 旧存档无需重打即可显示方块靶；`1wall` 旧侧车保持 Sphere，不再误升级为方块。

#### 2.9.5 回放侧车瘦身与时长对齐（`src/replay_recorder.rs` + `src/main.rs` + `src/gui/replay_math.rs`）
- `moved_deltas` 语义改为**相对上一次上报位置的零阶保持增量**：只有 `max(|Δx|,|Δy|,|Δz|) > 2cm` 才写一帧；静态靶 / 重生后静止靶后续帧完全不占空间。`ReplaySequence::build` 同步改为跨帧 `last_target_deltas` 继承。
- `UidAllocator` 对 `BotSnapshot.collider_kind` 的 `0/1/2` 全部直接采信：显式 Sphere(0) 即使 `half_height` 与 `radius` 略有偏差，也不再被尺寸推断改判为 Capsule；仅 `collider_kind > 2` 的异常/合成数据走 `infer_collider_kind` 兜底。旧侧车的形状仍由 GUI 按主报告/场景名升级。
- 1wall `1wall 6targets small` 实机复算：`moved` 38158/40314 → **85/85 条**，侧车 782.8/808.7KB → **169.3/167.8KB**（<180KB）；Tile Frenzy 244–261KB → **92–93KB**。
- `.perf` 时长对齐：导出帧窗按 `last_t - target_dur_ms` 精确裁齐（删除旧 250ms 头部宽容度）；`build_replay_json_with_target_duration` 对短 80–192ms 的帧窗复制末帧并延长 `dt_ms`（上限 2s），`duration_ms` 与官方时长严格相等且仍等于 `dt` 累加值。

#### 2.9.6 AI Coach `.sce` 形状旁证（`assets/ai_coach_template/{sce_parser.py,ac_brief.py}`）
- `sce_parser` 新增 `_normalize_bb_shape(MainBBType, R, H)`：`Spherical/Spheroid/Cylindrical/Cuboid`（兼容 `Sphere/Capsule/Box`）→ 统一三态；未知值按 `|H/2 − R| <= max(1.5cm, 6%R)` 兜底 Sphere/Capsule。KovaaK's 实机 `.sce` 的 `Spheroid`（如 `1wall 6targets small`）必须归为 `sphere`。
- `primary_target` 新增 `collider_shape` / `raw_bb_type`（`sphere/capsule/box` 小写三态）；`ac_brief._build_sce_lines` 的「靶子物理(.sce)」行输出 `碰撞体 盒体 (Box)`。模板经 `include_str!` 随 GUI 安装。

#### 2.9.7 门禁与验证（2026-11-30）
- `cargo build --release --bin kovaaks-telemetry` 与 `--bin dump-inspector`：**零警告**（约 10.8s / 2.1s），主程序 16.48MB。
- `cargo test`：**`129 passed; 0 failed`**（104 lib + 2 main + 4 `perf_reconcile_test` + 14 `stash_pairing_test` + 5 `synthetic_replay_test`）。
- 新增测试：Box 四角命中 `(0.95,0.92)` / `r_norm=0.95`、Capsule 侧壁/顶点边界、Aimlabs Box 四角与 Capsule 顶部像素、1wall 六靶重生零阶保持 <180KB 且逐帧解码、官方时长尾部补齐、旧 Tile 侧车自动升级、`1wall` 旧存档保持 Sphere、新版实测 Sphere 不被侧车升级为 Box、多局聚合形状/纵横比、采样层 kind 映射。
- `py -m py_compile sce_parser.py ac_brief.py` 退出码 0；合成 `.sce` 实测 `MainBBType=Cuboid → collider_shape=box`，简报输出 `碰撞体 盒体 (Box)`。
- **待人工复核**：真实游戏 `dump-inspector --once` 确认 `CurrentBody(CubeBody)` / `Kind=Box`；真实桌面目视三态热力图与回放。

### 2.10 任务包 J：回合生命周期、混合靶形态与稳健热力图（2026-11-30，分支 `feat/task-j-round-lifecycle`）

> 规格书原文：`task_j_round_lifecycle_mixed_target_geometry_and_robust_heatmap_spec.md`（工作区外，不随仓库分发）。
> 基线：Task I HEAD `6cc8840`；独立 worktree `<WorkspaceRoot>\Kovaaks Telemetry-task-j`，未触碰主工作树与 Task I 分支。

#### 2.10.1 `.perf` 场景预算 vs `Stats.csv` 实际回合时长
- `perf_watcher.rs` 新增 `parse_hms_to_sec_of_day` / `parse_duration_seconds`，从 `Stats.csv` 击杀表首行 `Kill #,Timestamp,...` 与各行时间戳求出 `Challenge Start → 最后一次击杀` 的实际墙钟时长；兼容跨午夜与 `Fight Time` 的 `HH:MM:SS.mmm` / 纯秒数两种写法。
- `OfficialPerfSummary` 追加 `#[serde(default)] csv_wall_duration_sec`、`csv_fight_time_sec`、`scenario_budget_sec`。实测时长 > 5s 且与 `.perf` 偏差 > 5s 时，`duration_sec` 改写为实测墙钟时长，原 `.perf` 值存入 `scenario_budget_sec`。
- `SessionMeta` 追加 `#[serde(default)] scenario_budget_sec`；GUI 元信息栏在 `scenario_budget_sec > duration_sec + 5` 时显示「72.0s（场景预算 1000s）」。
- Air Pure 真实 Stats 实测：`duration=72.025`、`budget=1000`、`csv_wall=72.025`、`csv_fight=69.773003`、`fired=6777`、`hit=4000`、`kills=4`、`score=927.976064`。

#### 2.10.2 帧窗按真实回合裁剪（`src/main.rs::trim_frames_to_actual_round`）
- 首个开火晚于 2.5s 时反向扫描，优先按相机 `[0,0,0]→非零` 或 >100cm 跳变、其次按 >250ms 空靶窗口找赛前断点；末发后 >1.5s 无新增开火则截断尾部；目标官方时长短于当前帧窗时从尾部反推起点。时间戳归零，计数器/生命值保留。0 发局没有首枪可回溯，仍从末尾反向寻找最后一个回合断点，只保留最后一段连续活跃窗口。
- `save_session_report_json` 在 `analyze_session` 与回放导出前统一使用裁剪帧；Air Pure 旧回放 `duration 134416ms`、赛前 61564ms 的根因即 `.perf` 1000s 预算与未裁剪帧窗。
- 测试 `test_trim_removes_menu_preview_and_empty_countdown`：63s 菜单 + 2s 空靶 + 72s 正式回合，裁剪后跨度 72s、首帧时间戳 0、保留 R85/H100 胶囊。

#### 2.10.3 胶囊垂直半高与混合靶主形态
- `resolve_capsule_half_height` 对 `CylBody` 取 `CharBoundingBox` 总半高（含上下球帽），不再被躯干网格半高覆盖；SmoothBot 291.5 保持 291.5、Air Pure R85/H100 保持 100；仅异常 `H<R` 才回退「网格半高 + R」，无网格回退 2R。
- `analytics/heatmap.rs` 不再平均全部射击的 H/R，而是按 `collider_kind` 取射击数众数，仅平均该众数簇纵横比；胶囊 H/R<1 按 `1+H/R` 自愈。
- `exporter/ai_coach_schema.rs::infer_primary_geometry_from_frames` 在无逐发事件时，逐帧取与准星夹角 ≤25° 的最近目标按出现帧数取众数；旧胶囊同样自愈。修复 Air Pure 旧 JSON `primary_collider_kind=1`、`primary_target_aspect=0.2` 的渲染路径。

#### 2.10.4 回放几何版本 UID 与时长漂移
- `UidAllocator` 改按 `(actor_id, collider_kind, radius*10, half_height*10)` 分配 UID：同一 Actor 重生/换靶后几何变化生成新 UID，避免旧帧按新几何绘制；事件/击杀优先按事件帧精确几何取 UID，`uid_of_actor` 仅兜底。
- 未截断时按末帧原始时间校正末帧 `dt`，消除长局逐帧四舍五入累积漂移（135s@481.7Hz 实测由约 130s 修复至 134990ms）；所有事件 `t_offset_ms` 钳制到 `duration_ms`；`SessionReplayData` 追加 `#[serde(default)] is_truncated_window`，>20,000 帧丢帧时置 true。

#### 2.10.5 旧存档自愈（`src/gui/data.rs`）
- `resolve_report_target_aspect`：胶囊旧值 0.05..0.50 按 `1+H/R` 还原；缺失按 1.85；Sphere/Box 缺失按 1.0。
- `repair_legacy_capsule_meta`：只修 `CAPSULE` 且 H/R<0.50 的侧车目标；Air Pure R85/H15 → R85/H100。
- `trim_legacy_replay_pre_roll`：旧报告时长显著大于侧车时长时，找最后一个相机零→非零关键帧裁剪赛前预览，平移事件与相机关键帧并调整 `session_start_utc_ms`。真实 Air Pure 旧侧车实测：`134416 → 72852ms`、`cam0=(0,[0,0,369])`、`events 33→22`、`max_event=72852`。
- `tabs/heatmap.rs` 与 `aimlabs_heatmap.rs` 统一用 `resolve_report_target_aspect`，胶囊框不再把 0.2 当半径比例。

#### 2.10.6 Aimlabs 热力图稳健归一化（`src/gui/aimlabs_heatmap.rs`）
- 弃用 128×128 模糊场绝对峰值归一化；靶内使用 24×24 原始网格非零 cell 的 P98 作为分母（模糊场峰值 2% 防除零），靶外独立使用 P95 × 脱靶率；保留 0.68/0.58 gamma。
- 3D 表面法线按 `target_aspect` 动态计算胶囊躯干/球帽比例，不再固定 `alpha=0.42/beta=0.58`。
- Air Pure 单 cell `10237/25889` 极端热点实测：热点仍在左下，其余靶内区域与靶外蓝色光晕均可见。测试 `test_tracking_grid_robust_normalization_keeps_non_peak_visible` 断言靶内可见像素 >1500、靶外 >80。
- `tabs/heatmap.rs` 新增单格驻留峰提示：`max_cell / in_bounds_samples > 30%` 时在热力图卡片底部显示琥珀色横幅，说明已启用 P98/P95 双层稳健归一化。

#### 2.10.7 门禁与验证（2026-11-30）
- `cargo test`：**`140 passed; 0 failed`**（113 lib + 4 main + 4 `perf_reconcile_test` + 14 `stash_pairing_test` + 5 `synthetic_replay_test`）。
- `CARGO_TARGET_DIR=target\gate-release cargo build --release --bin kovaaks-telemetry` / `--bin dump-inspector`：零警告。
- 真实 Air Pure 主报告/旧侧车/Stats.csv 已本地实测；热力图输出 `%USERPROFILE%\AppData\Local\Temp\air_pure_heatmap_taskj.png` 已目视确认。
- **待真实桌面复核**：旧 Air Pure 回放裁剪与胶囊形态、新 Air Pure 热力图目视、5 个一级页面 / 历史 8 Tab（含双模回放）。
