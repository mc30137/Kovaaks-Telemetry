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
