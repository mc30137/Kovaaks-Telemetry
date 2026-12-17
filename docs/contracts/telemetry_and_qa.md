# 采集、解算、回放与 QA 分域技术契约（`docs/contracts/telemetry_and_qa.md`）

> **适用范围**：修改 `src/process/`、`src/collector/`、`src/math/`、`src/analytics/`、`src/exporter/`、`src/replay_recorder.rs`、`src/main.rs`、`src/types.rs`、`src/bin/dump_inspector.rs`、`tests/`、`qa/` 时按需阅读。
> 本文档从根 [`AGENTS.md`](../../AGENTS.md) 拆出，**与 `AGENTS.md` 具有同等约束力**；本机路径统一使用 `%USERPROFILE%` / `<WorkspaceRoot>` / `<SteamLibrary>` 占位。

---

## 1. UE4.26 只读探针基准（原 `AGENTS.md` §2.2）

- **核心文件**：`src/process/attach.rs`、`src/process/scanner.rs`、`src/process/ue4_reflection.rs`、`src/bin/dump_inspector.rs`。
- **扫描机制**：`.text` 段 RIP 相对寻址 AOB 扫描 + 静态 PE 离线自检（实机扫描约 `30.8–37.1 ms`）；`FNamePool` 字符串解码、分块 `GUObjectArray` 扫描、`UStruct::ChildProperties` -> `FField` 属性链遍历，索引 380 个类并缓存至 `offsets_cache.json`。
- **目标二进制与引擎版本**：
  - 游戏可执行文件：`<SteamLibrary>\steamapps\common\FPSAimTrainer\FPSAimTrainer\Binaries\Win64\FPSAimTrainer-Win64-Shipping.exe`
  - 引擎版本：`++UE4+Release-4.26`
- **Struct/FField 内部偏移**：`USTRUCT_SUPER_OFFSET = 0x40`、`USTRUCT_CHILD_PROPERTIES_OFFSET = 0x50`、`FFIELD_NEXT_OFFSET = 0x20`、`FFIELD_NAME_OFFSET = 0x28`、`FPROPERTY_OFFSET_INTERNAL = 0x4C`
- **全局 RVA 与 AOB 特征码**：
  - `GWorld` (`UWorld*`)：`0x52A75C8` —— AOB: `48 8B 1D ?? ?? ?? ?? 48 85 DB 74 ?? 41 B0 01`
  - `GNames` (`FNamePool`)：`0x50F8400` —— AOB: `48 8D 0D ?? ?? ?? ?? E8 ?? ?? ?? ?? C6 05 ?? ?? ?? ?? 01 0F 10 03 4C 8D`
  - `GUObjectArray.ObjObjects`：`0x51706B8` —— AOB: `48 8B 05 ?? ?? ?? ?? 48 8B 0C C8 48 8D 04 D1`
- **核心反射类与字段偏移**（保存在 `offsets_cache.json`）：
  - `KovGameState_C` / `MetaGameState`：`Characters`（`+0x02F0`，`TArray<AMetaCharacter*>`，Bot 快速索引路径）
  - `FPSCharacter_C` / `MetaCharacter`：`WeaponHandler`（`+0x05B8`）、`CachedWeapons`（`+0x0940`）、`DamageDone`（`+0x0A20`）、`LastVelocity`（`+0x0C10`）、`Health`（`+0x0E58`）、`mCharacterProfileNative`（`+0x0610`，其中 `maxHealth` 位于 `+0x18`）
  - `BP_WeaponHandler_C` / `WeaponHandler`：`NativeWeapons`（`+0x0288`）、`CurrentWeaponNum_`（`+0x0298`）
  - `WeaponParentActor`：`ShotsHitThisSession`（`+0x0288`）、`ShotsFiredThisSession`（`+0x0290`）、`DamageDoneThisSession`（`+0x02A8`）
  - `PlayerCameraManager`：`CameraCachePrivate` POV 坐标 Location（`+0x1AF0`）、旋转 Rotation（`+0x1AFC`）、视场角 FOV（`+0x1B08`）

---

## 2. 采集、对账与解算口径契约（原 `AGENTS.md` §2.3）

- **采样时钟与缓冲**：`CreateWaitableTimerExW(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)` + `QpcClock` 单调时钟驱动 `500 Hz` 采样（实机 `Avg Tick Read = 44.80–49.39 μs`、`Avg Jitter = 0.0284–0.0778 ms`），预分配 `60,000` 帧环形缓冲（`120 s`）。每 `500 ms` 刷新玩家/武器/Bot 句柄（优先 `MetaGameState::Characters`，回退 `ULevel::Actors`）。
- **开局快扫**：无存活靶标时每 `50 ms` 做轻量探测（UWorld → GameInstance → LocalPlayers → PC → Pawn 与武器句柄）；发现 UWorld 切换 / Pawn 重生 / 武器挂载或换实例即开启 `50 ms` 快扫窗口并强制重扫，上限 `3 s` 后回落 `500 ms`（正常对局读取负载不变，探测 ≤ 240 次读取/秒）。
- **靶标几何**：以 `CharacterProfileNative::CharBoundingBox (@Profile+0xE0)` 的半径/总高为权威尺寸，按 `CurrentBody`（`SphereBody` / `CubeBody` / `CylBody`）指针比对识别形态；柱体垂直半高与网格半高偏差 `> 20%` 时取网格躯干半高；几何缓存键为 `(bot_addr, root_comp_addr, bb_height_bits, bb_radius_bits)` 防止换图残留；`health <= 0.0` 的靶标在热路径中被探测复活。
- **光束会话判定（解算层 `detect_beam_tracking_session`）**：三签名任一成立即判连续光束——
  1. 高频连发签名：计数器增量事件间隔中位数 ≤ `25 ms`（≥ 40 发/秒）；
  2. 批量写入签名：中位间隔 ≤ `45 ms` 且单帧增量 ≥ 2 的事件占比 ≥ 50% 且总跨度 > 事件数 × 2；
  3. 定频慢速/变速自动光束签名（v1.3.8）：中位间隔 ≤ `75 ms`（≥ 13.3 发/秒）且落在中位 `±10%` 窗口内的间隔占比 ≥ 80%。

  **三条签名统一叠加 `passes_beam_continuity_guard()` 连续性守卫**（开火首尾跨度占帧窗 ≥ 50%，且 > `max(中位×8, 250 ms)` 的停火断档累计占比 ≤ 35%，兼顾排除高射速离散点射与容忍慢放换弹/短暂停火）；签名三不得单独内联实现、也不得只给签名三加守卫（与第 5 节及 `ai_coach_schema.rs` 实现保持一致）。

  实机标定：`SmoothBot` 12.1 ms、`VT Controlsphere` 10.1 ms、`Whisphere` 20.6 ms、`SmoothBot Invincible Goated 75%` 61.59 ms（`IQR = 4.6%`）、点击场景 `1wall6Targets` 563 ms。**「跨度 > 事件数 × 2」单判据在每 tick 仅 `+1` 的光束会话上永不成立，不得回退为单判据。** 签名三的节拍规律性判据用于排除 `100 ms`（10 cps）定频离散点击与 40–146 ms 抖动连点。

- **光束会话口径**：`shot_events` 置空；`flick_kinetics` / `reaction_time_funnel_ms` / `directional_anisotropy_8way` / `click_disturbance` 归零；疲劳分段改用 `compute_beam_fatigue_segments`（全帧/计数器口径）；`tracking_analysis` 与 `accuracy_heatmap` 聚合统计保留；`target_switching` 仅在击杀总数 > 0 时保留 `avg_overkill_stop_delay_ms`，其余两项归零。
- **开局盲窗补偿（导出层）**：补偿量 = `min(首帧计数器基线, 官方计数 − 遥测 span)`，仅在「光束会话 + 官方成绩已匹配 + 帧窗内计数器单调不减」时生效，补偿后永不超出官方计数（实机 `SmoothBot` 补 314 发、`StaticSwitchingVox` 补 28 发，均 `0` 偏差）。
- **帧窗时间轴配对（`src/main.rs` + `src/collector/perf_watcher.rs`）**：`CompletedRoundFrames` 记录墙钟起止与 `counter_fired_span`，`main.rs` 以 `daemon_start_epoch_ms` 作墙钟锚点；`select_round_index_for_perf` 按「过期淘汰（`STASH_EXPIRE_MS`）→ 官方结束已知时排除开局晚于结束超过 5 s 的候选（包括衔接帧窗）→ 时间窗 `±5 s` 邻近优先 → 开火数亲和度兜底（并列取更晚）」择取，未采用候选经 `used_stash` / `unused_stash` 回填（上限 3）；`CounterDropGuard` 以 `RESET_CONFIRM_MS = 30 ms` 确认窗抑制单帧抖动；`split_frames_at_reset` 严格按 `f.timestamp_ms < reset_t_ms` 切分。
- **`.perf` 变速场景时长还原（v1.3.8，`parse_perf_proto`）**：`f5.f1` 存的是时间缩放后的游戏内预算（如 60 s 预算 × 0.75 = 45.0 s），真实墙钟时长 = `f5.f1 / f5.f10`；`f5.f10`（`time_scale`）缺失或非有限值/超出 `0.25..=4.0` 时安全回退 `1.0`，避免把完整 60 s 帧流裁成 45 s 引发对账缺帧。
- **CSV 缺少结束事件**：有明确 Challenge End 时用起止墙钟减暂停；否则用 Fight Time 和末次击杀给出的较长活动时间。缺 Fight Time 时，普通已匹配 .perf 保留正常时长，末杀不可单独截断之后的开火；长预算场景仍可用末杀估算实际结束。已有文件结束锚点不被估算覆盖。
- **官方口径权威性**：已匹配 `.perf` 的会话 `kills_total` 严格以 `official_kills` 为准（包括 `0`）；`kills_total == 0` 时 TTK 三项强制 `0.0`。光束武器计数器约 `50 Hz` 批量写入，`counter_fired_span > event_fired * 2` 时以计数器跨度作为 `integrity_check` 对账口径。
- **跟枪和点击物理量**：跟靶误差取两条真实视线的夹角，观测时长不跨采样断档。同向速度增益只在目标速度达到门槛且区间有效时计算；实测停住或反向的同向分量为 0，未测为缺样本，增益不能用来判断相位超前/滞后。震颤分轴求频谱再加总功率；点击牵拉取可观察相对漂移中与相机转向一致的部分。
- **坐标口径**：实机 3D = `view_aligned_target_plane_normalized_uv`；早期合成演示兼容 `target_centric_normalized_radius_1`；纯 RawInput 回填 = `backfilled_rawinput_only_no_3d_target_pos`（`u_norm / v_norm / r_norm` 全 `0.0`，消费端禁止视为有效 3D 落点）。
- **暂停折叠与帧完整性**：`Stats.csv` 墙钟时长须扣除暂停时长（`pauses`）；`IntegrityCheck::incomplete_frames()` 在显式 `incomplete_frame_data` 或已匹配官方成绩且开火/命中对账不一致时返回 `true`（保留官方成绩、跳过依赖完整轨迹的评分）；开局盲窗超阈值或未确认暂停断档通过 `capture_gap` / `incomplete_frame_data` 标记，导出尾帧裁剪以首次开火而非缓冲区首帧为锚点。
- **武器计数器容错与击杀时间表**：`WorldFrameSnapshot` 记录 `weapon_counter_valid` / `weapon_actor_id` / `raw_input_events` / `capture_gap`；`OfficialPerfSummary` 记录 `pauses` / `csv_kill_timestamps_ms` / `wall_end_epoch_ms` / `official_kills_verified`。

---

## 3. 双模回放、碰撞体三态形状与回合生命周期基线契约（原 `AGENTS.md` §2.8）

> 详细实施过程与历史门禁已归档至 `docs/archive/AGENTS_history_2026-11.md`，当前生效契约如下：

- **回放侧车（`*.replay.json`）**：在导出期对最终裁剪帧窗做一次性 `125 Hz` 确定性抽取（**严禁在 500Hz 采样期双写**）；`ReplayFrameTuple` 首字段为相对增量 `dt_ms: u16`；`moved_deltas` 采用**相对上次上报位置的零阶保持增量**（`max(|\Delta|) > 2cm` 才写入），60s 侧车体积控制在 `90–175 KB`，主报告只追加 `#[serde(default)] replay_file`（相对文件名）；>65535 ms 空洞插零阶保持桥接帧（沿用上一帧朝向与存活状态），`UidAllocator` 达 `u16::MAX` 上限返回 `None` 防止回绕。
- **碰撞体三态贯通（`0=Sphere, 1=Capsule, 2=Box`）**：采样层通过 `PSphereBody/PCubeBody/PCylBody` 指针与 `CharBoundingBox` 首字节识别写入 `BotSnapshot.collider_kind`；`CylBody` 取 `CharBoundingBox` 总半高（含球帽）；`compute_shape_normalized_radius` 对 Box 采用 Chebyshev 范数 `max(|u|,|v|)`，使 `r_norm <= 1.0` 统一代表靶面真实边界内；`UidAllocator` 按 `(actor_id, kind, R*10, H*10)` 分配版本化 UID。`1wall` 系列为 `Spheroid`（归入 `Sphere`），严禁误判为 `Box`。
- **回合真实时长与帧窗裁剪**：CSV 活动时长与 `.perf` 预算按上一节规则取舍；实测覆盖预算时原预算存入 `scenario_budget_sec`；`trim_frames_to_actual_round` 自动裁除赛前菜单预览与空倒计时；`data.rs` 对旧存档（旧 Air Pure 胶囊半高与 61s 赛前预览、旧 Tile 侧车形状）执行加载期内存自愈（不改磁盘原文件）。
- **Aimlabs 热力图稳健归一化**：靶内采用 `24×24` 原始网格非零 cell 的 `P98` 作分母，靶外独立采用 `P95 × 脱靶率`（单格驻留 `>30%` 时显示琥珀色稳健归一化提示横幅），防止极端驻留热点把其余区域压成纯白或纯黑。
- **旧侧车兼容**：catalog 全为 SPHERE 的旧侧车在 GUI 加载时按主报告 / 场景名自动升级为 BOX/CAPSULE（不改磁盘文件）；新版 `kind=0` 且 `primary_target_aspect > 0.01` 视为实测 Sphere，不被场景名覆盖。

---

## 4. QA 自动化测试底座契约（原 `AGENTS.md` §2.10）

- **一键全量门禁**：`pwsh -File scripts/qa_gate.ps1`（静态检查 `rustfmt --check` + `py_compile` → `cargo clippy --all-targets` → `cargo test` 全量 → `py qa/sce_census.py` → 已知缺陷探针），汇总写入 `qa/last_gate_report.json`，各步原始输出在 `qa/logs/gate_*.log`。**QA 自有测试文件必须 `rustfmt` 与 `clippy` 双零告警**；业务代码既有 clippy 告警只做总数基线对比（默认 0，`-StrictClippy` 在超基线或执行失败时阻断）。
- **底座资产**：`qa/bug_queue.md`（缺陷唯一登记处）、`qa/BUG_PATTERNS.md`（历史错题本）、`scripts/sync_playlist_scenarios.py`（清单解析 + `.sce` 归档 + Workshop ID 查询，**严禁写入/打印 Steam 密码**）、`tests/sce_bulk_parse_test.rs` + `qa/sce_census.py`（全清单 `.sce` 零游玩扫雷）、`tests/seed_mutation_stress_test.rs`（真实种子 + 规则变异离线对局压测机）。
- **撞出缺陷只登记不修**：命中真实业务缺陷的断言用例**不删除、不弱化**，仅加 `#[ignore = "QA-BUG-xxx：<摘要>（等待修复 Agent）"]`，复现命令 `cargo test --test <suite> <case> -- --ignored`；门禁把探针结果写入 `known_bug_probes` 且**不判定失败**。修复 Agent 修完须移除 `#[ignore]`、把 `qa/bug_queue.md` 状态改 `FIXED` 并让门禁重新全绿。
- **红线**：破坏性 / 变异测试只在内存或临时隔离目录执行，**绝不触碰 `output/sessions/` 真实对局数据**；**禁止为让测试变绿而修改业务代码或迁就断言**；门禁全程不得拉起 `kovaaks-telemetry.exe`（见 `AGENTS.md` §1.5）。

---

## 5. 击杀因果守卫 / 光束连续性守卫 / `.sce` 几何加载契约（原 `AGENTS.md` §2.11）

> 来源：QA-BUG-001 / 002 / 003 / 004 / 005 / 006 闭环修复（分支 `qa/fix-confirmed-bugs`），详细过程见 `qa/bug_queue.md` 与 `qa/BUG_PATTERNS.md`（BUG-PATTERN-16）。

- **击杀必须由射击造成**：`switching_analyzer::detect_kills` 的任何击杀（目标消失 / 血量归零 / 瞬移重生）都必须在**判定帧前 `KILL_EVIDENCE_WINDOW_MS = 250 ms`**（跨采集缺口时向前扩展到上一帧时间戳）内存在开火 / 命中 / 伤害计数器正增量或 `lmb_pressed`；计数器读数下降（换武器 / 回绕）**不算**证据。`replay_recorder` 复用同一函数，回放击杀标记口径同步。**禁止**再把「目标消失」直接当击杀。
  - **计数器证据口径必须与 `ai_coach_schema` 对齐**：仅在 `weapon_counter_valid == true` 且**同武器**（任一 `weapon_actor_id == 0` 或两者相等）时计算正增量；基线只跟随「有效读数帧」，无效帧既不产生证据也不污染基线。证据时间戳收集后必须按 `f64::total_cmp` 升序排序（`has_shot_evidence` 的 `partition_point` 依赖有序前提），窗口端点用 `(t_prev.min(t_curr) - WINDOW, t_prev.max(t_curr))` 防止乱序 / 回拨帧导致窗口反转。
- **光束判定必须保守**：`detect_beam_tracking_session` 的**三条签名统一叠加** `passes_beam_continuity_guard()`（开火跨度覆盖帧窗 ≥ 50%；超过 `max(中位 × 8, 250 ms)` 的停火间隔累计 ≤ 35%）。光束口径会清空 `shot_events` 并归零四项逐发指标，属**不可逆降级**，新增签名必须同时配「该降级的必须降级 / 不该降级的不得降级」互为约束用例。
- **`.sce` 几何加载禁止静默降级**：创意工坊根由 `find_workshop_root()` 按「目录真实存在」逐级回溯（最多 8 层，**不得**再用固定的 `parent().parent()` 推导 `steamapps`）；文件按 `std::fs::read` + `from_utf8_lossy` 读取（容忍二进制头）；顶点**必须乘头部 `MapScale=`**（只扫 `[Map Data]` 之前的头部，非法 / 非有限 / 越界 `[0.05, 100.0]` 回退 `1.0`）才能与遥测世界 cm 对齐。
  - **越界必须整块 brush 丢弃**：`parse_vec3()` 只做语法与 `is_finite()` 校验；缩放后任一顶点超出 `MAX_COORD_CM = 20_000 cm` 时由 `finalize_brush()` **丢弃整块 brush**，**严禁**逐顶点截断后用残缺顶点拼 AABB（会把 757m 高的天空盒压成 0 厚度薄片并被误标为天花板）。
- **解析状态必须可诊断且进入生产链路**：`load_scenario_map()` 单次扫盘 + 统一缓存返回 `ScenarioMapLoad { boxes, status }`；`load_scenario_map_boxes()` / `probe_scenario_map_status()` 为其薄包装（结论必然一致，不重复扫盘）。`src/gui/app.rs` 的两处回放加载入口统一走 `apply_scenario_map_to_sequence()`，把状态写入 `ReplaySequence::map_status`（`None` = 未探测 / 侧车自带几何），由回放页 `scenario_map_degradation_hint()` 显式提示。新版 JSON 有可用几何时返回 `Parsed`，未知版本、损坏数据或无可用网格返回 `UnsupportedFormat`。**严禁**用空 `Vec` 表达生产加载失败。
- **KMC 对象边界（QA-BUG-007）**：`sce_map_loader/json_map.rs` 读取 `0.0.7` 与 `1.0.0` 的完整对象，允许后续场景段与 NUL 分隔的二进制尾段。单个对象的三个向量均须为有限三元组。按文件中 Roll / Pitch / Yaw 的顺序读取角度，先处理局部缩放、旋转和平移，再统一乘 `MapScale`。复用旧版越界整块丢弃规则，厘米取整后去重，最多 1024 盒。
- **近似范围**：依据本机编辑器导出的墙板接缝与轴心布局，`Cube` 以角点为原点，`Cylinder` 和 `TruncatedPyramid` 取底面中心，`Sphere` 取中心，基准尺寸按 100 地图单位。`TimmyCrate` 取底面中心，实测相邻板间距 1760 / 8.8 与 1728 / 8.64 均为 200。回放仅用世界轴对齐外接盒，跳过未知网格、隐藏碰撞体和出生点。不得以这些背景近似替代采集碰撞体。

---

## 6. 跨模块冻结数据契约与物理坐标系假设（原 `AGENTS.md` §4.1–§4.3）

### 6.1 冻结数据结构体（`src/types.rs` 为单一权威源码）

> 以下 5 个核心结构体定义已冻结作为全部子模块及外部 `AI Coach` 的统一数据契约。未经过协同意向确认，**禁止修改现有字段名与类型**；若确需扩展，必须追加字段并标注 `#[serde(default)]`（详尽字段列表请按结构体名检索 `src/types.rs`）。

1. **`BotSnapshot`**（`MAX_TRACKED_BOTS = 16`）：单帧靶标物理快照（`actor_id`、`pos` [cm]、`vel` [cm/s]、`radius` / `half_height` [cm]、`health` / `max_health`、`#[serde(default)] collider_kind: u8` 0=Sphere / 1=Capsule / 2=Box）。
2. **`WorldFrameSnapshot`**：500Hz 世界状态快照帧（`timestamp_ms` QpcClock 相对 ms、`cam_pos`、`cam_rot` [Pitch,Yaw,Roll deg]、`cam_fov`、`mouse_dx`/`mouse_dy`、`#[serde(default)] raw_input_events`、`#[serde(default)] capture_gap`、`lmb_pressed`、`shots_fired_total`、`shots_hit_total`、`damage_total`、`active_bots_count`、`bots: [BotSnapshot; 16]` 零堆分配、`#[serde(default = "default_true")] weapon_counter_valid`、`#[serde(default)] weapon_actor_id`）。
3. **`OfficialPerfSummary`**：官方 `.perf` 与 `Stats.csv` 对账汇总（`#[serde(default, skip_serializing_if = "Option::is_none")] pauses`、`perf_file_matched`、`scenario_name`、`scenario_hash`、`timestamp_utc` ISO-8601、`duration_sec`、`#[serde(default)] csv_wall_duration_sec` / `csv_fight_time_sec` / `scenario_budget_sec`、`official_shots_fired` / `hit` / `kills` / `score`、`#[serde(default)] csv_kill_timestamps_ms` / `wall_end_epoch_ms` / `official_kills_verified`）。
4. **`AiCoachSessionReport`**：导出 JSON 顶层分析报告（`schema_version`、`session_meta`、`overall_summary`、`accuracy_heatmap`、`flick_kinetics`、`reaction_time_funnel_ms`、`tracking_analysis`、`smoothness_and_mechanics`、`target_switching`、`directional_anisotropy_8way`、`intra_run_fatigue_segments`、`shot_events`、`#[serde(default)] is_beam_tracking_session`、`#[serde(default, skip_serializing_if = "Option::is_none")] replay_file`）。
5. **`IntegrityCheck`**：对账完整性校验（`#[serde(default)] incomplete_frame_data`、`perf_file_matched`、官方与遥测 `shots_fired`/`shots_hit`、`official_score`、`#[serde(default)] opening_baseline_compensated_fired` / `hit`、`#[serde(default)] duration_unverified`）。

### 6.2 跨层冻结 API 函数签名

| 模块边界 | 源文件 | 冻结函数签名 |
| :--- | :--- | :--- |
| 内存与输入采样 -> 帧结构 | `src/collector/memory_sampler.rs` | `pub fn sample_single_frame(&mut self, proc: &ProcessHandle, reflector: &mut Ue4Reflector, raw_input: &RawInputAccumulator, timestamp_ms: f64) -> Option<WorldFrameSnapshot>` |
| 帧序列 + 官方对账 -> 报告 JSON | `src/exporter/ai_coach_schema.rs` | `pub fn analyze_session(frames: &[WorldFrameSnapshot], perf: Option<&OfficialPerfSummary>) -> AiCoachSessionReport` |
| 守护进程状态 -> 原生桌面 GUI | `src/gui/mod.rs` | `pub fn launch_gui(shared_state: Arc<Mutex<AppSharedState>>, sessions_dir: impl Into<PathBuf>) -> eframe::Result<()>` |

### 6.3 物理坐标系与数值假设

1. **UE4 世界坐标系与角度定义**：
   - 采用 Unreal Engine 4 **左手坐标系**，线性长度默认单位为 **厘米（`cm`）**，速度为 **`cm/s`**。
   - `cam_rot` 为 `[Pitch, Yaw, Roll]`，单位 **度（`deg`）**。其中 `Yaw` 在跨越 `±180°` 边界时会发生周期性跳变，任何角速度/角加速度求解（如 `kinematics.rs`）前必须先执行相位解卷绕（Unwrapping）。
2. **靶心归一化空间（View-Aligned Target Plane Projection）**：
   - 以“当前参考靶标中心”为坐标原点、垂直于玩家视射线方向构建局部正交靶面（右方向为 `+u`，上方向为 `+v`）。
   - 横纵偏差按目标自身包络半径 `radius`（与包络半高 `half_height`）做无量纲归一化，实机导出的会话标识为 `accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv"`（早期合成演示数据为 `"target_centric_normalized_radius_1"`，二者均视为有效 3D）：
     - `r_norm = sqrt(u_norm^2 + v_norm^2)`；当 `r_norm <= 1.0` 时落点位于有效圆形投影靶面内，当 `r_norm > 1.0` 时为脱靶偏移。
     - 当开火瞬时 `k` 发生击杀导致目标位置归零或瞬移切换时，投影求解器强制回溯使用 `k-1` 帧的目标位置与尺寸作为有效靶面基准。
   - 若历史会话由纯 RawInput 离线回填生成，则 `coordinate_system = "backfilled_rawinput_only_no_3d_target_pos"`，所有 `u_norm / v_norm / r_norm` 均为 `0.0`，消费端禁止将其视为有效 3D 命中落点。
3. **采样时钟、滤波与生物力学假设**：
   - 内存采样工作在 **`500Hz`** 目标频率（单帧周期 `dt ≈ 2.0 ms`），使用单调高精度 `QpcClock`（单位 `ms`）记录真实采样时刻，环形缓冲区固定预留 `60,000` 帧（`120s`）。
   - RawInput 工作在 **`1000Hz`** 原生异步消息泵中，仅向 500Hz 采样帧提交自上一采样帧以来的累计像素/Count 增量 `(mouse_dx, mouse_dy)`。
   - 速度与急动度（Jerk）基于 5 点 Savitzky-Golay 卷积求导计算，`LDLJ`（Log Dimensionless Jerk）越接近 0 或绝对值越小代表越平滑；震颤（Tremor）通过 `8–25 Hz` 频段 FFT 能量评估；Submovement 按 Meyer 理论拆分为 Primary Flick 与 Micro-Correction。
