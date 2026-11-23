# KovaaK's Route 3 遥测与 AI Coach 引擎 —— 项目交接与多 Agent 协同开发规范（`AGENTS.md`）

> **跨 Harness / 多 Agent 协同入口文档**（同步镜像保存于 [docs/multi_agent_handoff.md](docs/multi_agent_handoff.md)）。
> 完整系统架构与原始算法规格书请见：[docs/kovaaks_route3_ai_coach_telemetry_spec.md](docs/kovaaks_route3_ai_coach_telemetry_spec.md)。

---

## 第一部分：全局开发铁律与环境约束（所有 Agent 必读）

### 1.1 语言与注释强制规范
- **中文优先原则**：所有交接文档、任务说明、Git Commit Message、代码文档注释（`///`）与逻辑说明注释（`//`）**必须主要使用清晰、准确的中文编写**。
- **英文保留范围**：仅 API 名称（如 `ReadProcessMemory`、`CreateWaitableTimerExW`）、Rust 类型/字段/函数标识符、文件路径及专有物理/引擎术语（如 `LDLJ`、`TTFM`、`FNamePool`、`RawInput`、`QpcClock`、`Savitzky-Golay`）保留英文，其输入输出约束、物理意义及边界条件必须用中文解释清楚。
- **注释完整性**：禁止擅自删除或改写与当前改动无关的既有注释及文档说明。

### 1.2 严格只读与反作弊安全红线
- 本项目定位为 **外部只读遥测与生物力学分析工具**：
  - 进程内存采集严格限制为 `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` 与 `ReadProcessMemory`。
  - 输入采集严格限制为隐藏窗口线程上的 `RIDEV_INPUTSINK` 原生鼠标增量/按键状态监听。
- **绝对禁止**：任何 `WriteProcessMemory` 写入、DLL 注入、Inline Hook、虚拟键鼠输入合成（`SendInput`）或篡改官方 `.perf` / `Stats.csv` 文件的行为。

### 1.3 Windows GNU 工具链与 `Cargo.lock` 锁版本约束（极重要）
- **无 MSVC 环境**：当前开发机仅安装 `rustc 1.100.0`（`stable-x86_64-pc-windows-gnu`，位于 `C:\Users\30603\.cargo\bin\cargo.exe`），**不存在 `cl.exe` / Visual Studio Build Tools**，构建目标固定为 `x86_64-pc-windows-gnu`。
- **环境变量**：若终端未自动加载 Rust 工具链，所有命令前需注入：
  ```powershell
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
  ```
- **严禁盲目执行 `cargo update`**：
  - 依赖 `windows-link` 的新版 crate（如 `parking_lot_core 0.9.12`、`libloading 0.8.9`、`webbrowser 1.2.7`、`arboard 3.7.0`、`home 0.5.12`）会触发 `#[link(..., kind = "raw-dylib")]` 或调用 `dlltool.exe`，在当前精简自包含 `gnu` 工具链下导致链接失败。
  - `Cargo.lock` 已精确锁定可用版本：`parking_lot 0.12.3`、`parking_lot_core 0.9.10`、`libloading 0.8.5`、`webbrowser 1.0.2`、`arboard 3.4.1`、`home 0.5.9`，且 `libshlwapi.a` 已配置至自包含 GNU lib 目录。任何新增依赖前，必须实测验证不破坏下列构建命令。

### 1.4 标准构建、测试与实机诊断命令
```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

# 主程序（GUI + 后台遥测守护进程，Release 构建）
cargo build --release --bin kovaaks-telemetry

# 控制台内存探测与基准测试工具
cargo build --release --bin dump-inspector

# 3D 靶面投影与运动学核心单元测试（合成轨迹基准）
cargo test --test synthetic_replay_test
```
- **控制台诊断注意**：`kovaaks-telemetry.exe` 声明了 `#![windows_subsystem = "windows"]`，命令行参数输出无法直接打印到终端；调试实时内存读取与反射请使用 `dump-inspector.exe`：
  ```powershell
  .\target\release\dump-inspector.exe --once      # 挂载运行中的 KovaaK's 并执行 1.0s 的 500Hz 读取延迟与抖动基准测试
  .\target\release\dump-inspector.exe --dump-sdk  # 从游戏实时反射重新生成 offsets_cache.json
  ```

### 1.5 单实例互斥锁与隔离沙盒桌面陷阱
- `kovaaks-telemetry.exe` 启动时会创建命名互斥锁 `Local\KovaaksRoute3TelemetryMutex`，并通过 `resolve_data_root()` 定位工作目录，保证从 Steam 游戏工作目录启动时仍能读取项目根下的 `offsets_cache.json` 并写入 `output/sessions/`。
- **Agent 运行警示**：若自动化 Agent 在隔离沙盒桌面（`exebox-...`）内通过命令行拉起 `kovaaks-telemetry.exe`，其 `egui` 窗口会创建在不可见的沙盒桌面上并持续占用互斥锁，导致用户在真实桌面双击或通过 Steam 启动时看不到窗口。调试完毕或交接前务必清理后台进程（`Stop-Process -Name kovaaks-telemetry`），常规文档/纯后端任务请勿常驻拉起 GUI。

---

## 第二部分：任务状态封存（架构、已完成模块与当前遗留问题）

### 2.1 五层核心架构
1. **Layer 1 —— UE4 进程挂载、AOB 特征扫描与动态反射层**（`src/process/` + `src/bin/dump_inspector.rs`）
2. **Layer 2 —— 500Hz 内存采样 + 1000Hz RawInput + 官方 `.perf` 对账采集层**（`src/collector/`）
3. **Layer 3 —— 3D 靶面投影、运动学解算与 6 维度分析引擎**（`src/math/` + `src/analytics/` + `tests/`）
4. **Layer 4 —— AI Coach 标准化导出与守护进程状态机**（`src/exporter/` + `src/main.rs`）
5. **Layer 5 —— 原生 `eframe`/`egui` 7-Tab 桌面可视化应用（6 个分析 Tab + AI Coach 面板）**（`src/gui/`）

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

### 2.4 当前已知遗留问题（第二阶段输入）
1. **光束跟靶会话被当成“点击”解算**：`flick_analyzer` / `smoothness_analyzer` / `reaction_analyzer` 把每个约 `10ms`（`100Hz`）或 `20ms`（`50Hz`）光束 tick 当成一次甩枪，导致 `shot_events` 有 `3000–6000` 条伪甩枪事件、四段反应漏斗总计 `~10–20ms`、“点击前 12ms 牵拉空枪”无物理意义。目前仅在 GUI 与 `ac_brief.py` 展示层绕开，解算层未改。
2. **开局挂载缺口**：挑战开始瞬间 Bot/武器句柄 `0→N` 挂载前存在首帧缺口（实机日志显示开局累计开火 `0–130`），光束场景下官方与遥测 `span` 偏差约 `10–520` 发。
3. **题型覆盖不足**：`Pasu`（动态点射）、`Static Switching`（转火）与盒体（`CubeBody`）场景尚无完整实机对账记录。
4. **GUI 文件过大**：`src/gui/app.rs` 约 `5200` 行，难以多人并行维护；Tab 3 / Tab 4 对连续跟靶会话仍展示点击口径的图表。
5. **画像自动化缺失**：`recorder.py` 不会在新对局落盘后自动触发 `--sync-memory`；`ac_brief.py` 第 4 节观察项尚未使用 3D 空间证据（偏心象限、点击牵拉、跟靶增益）。

---

## 第三部分：第二阶段解耦子任务拆分（任务包 E / F / G）

为避免多 Agent 并行开发产生代码冲突，后续工作按**文件所有权边界**拆分为以下 3 个独立任务包。**每个 Agent 只能编辑自己任务包“负责文件”范围内的文件，不得越界修改冻结区。** 第一阶段 A / B / C / D 交付物（`perf_watcher.rs`、`main.rs` 的对账逻辑、`tests/perf_reconcile_test.rs` 等）视为冻结。

### 任务包 E：解算层光束跟靶识别与开局挂载缺口修复（解算 / 采样 Agent）
- **建议分支**：`feat/task-e-analytics-beam-and-box`
- **负责文件**：`src/analytics/`、`src/exporter/ai_coach_schema.rs`、`src/collector/memory_sampler.rs`、`src/bin/dump_inspector.rs`。
- **冻结区（严禁修改）**：`src/types.rs`（只能追加 `#[serde(default)]` 字段）、`src/gui/`、`src/collector/perf_watcher.rs`、`src/main.rs`、`tests/perf_reconcile_test.rs`。
- **具体开发目标**：
  1. 在解算入口识别连续光束跟靶会话（可依据 `tracking_analysis.applicable`、计数器批量写入特征 `counter_fired_span > event_fired * 2` 等），使其不再被切分为数千次伪造“甩枪”与“点击前牵拉空枪”；保持 JSON 顶层结构与字段名不变（需要新增标志位时只追加 `#[serde(default)]` 字段，并同步更新文档）。
  2. 降低挑战开局瞬间 Bot / 武器句柄挂载前的首帧缺口，使光束场景官方与遥测 `span` 偏差明显缩小（例如 `SmoothBot` 当前偏差约 `500` 发）。
  3. 在 `Pasu`（动态点射）、`Static Switching`（转火）与盒体（`CubeBody`）场景完成实机 `dump-inspector.exe --once` 与导出对账，并记录结果。
- **验收命令**：
  - `cargo build --release --bin kovaaks-telemetry` 与 `cargo build --release --bin dump-inspector` 零警告；
  - `cargo test` 全部通过，且新增覆盖“光束跟靶不产生伪甩枪”“开局缺口”的单元测试；
  - 实机连续跟靶 / 点射各至少 3 局，`output/telemetry_reconcile.log` 中的 `对账偏差告警` 明显减少。

### 任务包 F：GUI 模块化拆分与连续跟靶视图自适应（前端 Agent）
- **建议分支**：`feat/task-f-gui-modular-and-ux`
- **负责文件**：`src/gui/mod.rs`、`src/gui/app.rs`、`src/gui/coach_panel.rs` 及新增 `src/gui/*.rs`。
- **冻结区（严禁修改）**：`src/process/`、`src/collector/`、`src/math/`、`src/analytics/`、`src/exporter/`、`src/types.rs`。
- **具体开发目标**：
  1. 当会话为连续光束跟靶时，Tab 3 / Tab 4 自动提示或切换展示跟靶同步动力学（`velocity_gain_mean`、`reversal_reaction_latency_ms_avg`、`steady_state_rmse_deg`、`time_on_target_pct`），不再展示光束 tick 伪造的反应漏斗与点击牵拉。
  2. 将约 `5200` 行的 `src/gui/app.rs` 按 Tab 与公共绘图组件拆分为多个子模块（如 `src/gui/tabs_*.rs`、`src/gui/widgets.rs`），保持 `src/gui/mod.rs` 的公开导出与 `launch_gui` 签名不变。
  3. 保持既有行为：TTK 无样本显示 `—`、回填降级横幅、混合时间戳排序、`--sync-memory` 完成后画像自动重载。
- **验收命令**：
  - `cargo build --release --bin kovaaks-telemetry` 零警告；`cargo test` 全部通过（既有 `gui::app::tests` 测试随拆分迁移后仍需通过）；
  - 在真实桌面打开 GUI，遍历 7 个 Tab 与全部历史会话无 Panic。**不要在隔离沙盒桌面常驻拉起 GUI**（见 1.5）。

### 任务包 G：AI Coach 自动记忆同步与 3D 空间证据融合（外部仓库 Agent）
- **负责目录（独立外部仓库）**：`D:\Agent Workspace\AI Coach\`（`ac_brief.py`、`recorder.py`）。
- **冻结区（严禁修改）**：本仓库内的 Rust 源码与 `src/types.rs`；只允许只读读取 `D:\Agent Workspace\Kovaaks Telemetry\output\sessions\**\*.json`。Python 版本为 `3.8`，需保持兼容。
- **具体开发目标**：
  1. `recorder.py` 在检测到新对局落盘后自动增量触发 `ac_brief.py --sync-memory`（需防抖，避免对局进行中频繁写 `player_profile.md`）。
  2. 将 3D 靶面偏心象限、点击前牵拉与跟靶速度增益 Gain 等空间证据融入 `ac_brief.py` 第 4 节“观察项与事件级线索”的生成规则，并保持回填 / 合成会话的降级口径。
- **验收命令**：
  - `py -m py_compile "D:\Agent Workspace\AI Coach\ac_brief.py" "D:\Agent Workspace\AI Coach\recorder.py"` 退出码 0；
  - 针对 `output/sessions/2026-11-22/*.json` 生成简报并执行 `--sync-memory`，核对 `4b` 节与 `AUTO-ROUTE3` 双表输出。

---

## 第四部分：冻结接口、物理参数假设与多 Agent Git 协同协议

### 4.1 跨模块冻结数据契约（源自 `src/types.rs`）

> 以下核心类型定义已冻结作为全部子模块及外部 `AI Coach` 的统一数据契约。未经过协同意向确认，**禁止修改现有字段名与类型**；若确需扩展，必须追加字段并标注 `#[serde(default)]`。

```rust
pub const MAX_TRACKED_BOTS: usize = 16;

/// 单个靶标/Bot 的单帧物理快照（源自 UE4 内存只读采样）
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct BotSnapshot {
    pub actor_id: u64,    // UE4 Actor 指针或唯一索引 ID
    pub pos: [f32; 3],    // UE4 世界坐标 [X, Y, Z]，单位：cm
    pub vel: [f32; 3],    // 世界速度矢量 [Vx, Vy, Vz]，单位：cm/s
    pub radius: f32,      // 等效碰撞半径，单位：cm
    pub half_height: f32, // 胶囊体/碰撞包络半高，单位：cm
    pub health: f32,      // 当前生命值
    pub max_health: f32,  // 最大生命值
}

/// 500Hz 世界状态快照帧（MemorySampler -> RingBuffer -> Analytics）
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct WorldFrameSnapshot {
    pub timestamp_ms: f64,      // QpcClock 单调相对时间戳，单位：ms
    pub cam_pos: [f32; 3],      // 玩家摄像机世界坐标 [X, Y, Z]，单位：cm
    pub cam_rot: [f32; 3],      // 摄像机欧拉角 [Pitch, Yaw, Roll]，单位：deg
    pub cam_fov: f32,           // 水平视场角 FOV，单位：deg
    pub mouse_dx: i32,          // 上一采样周期至本帧累计 RawInput X 计数
    pub mouse_dy: i32,          // 上一采样周期至本帧累计 RawInput Y 计数
    pub lmb_pressed: bool,      // 当前帧左键按下状态
    pub shots_fired_total: u32, // 武器实例累计开火次数（ShotsFiredThisSession）
    pub shots_hit_total: u32,   // 武器实例累计命中次数（ShotsHitThisSession）
    pub damage_total: f32,      // 武器实例累计伤害（DamageDoneThisSession）
    pub active_bots_count: u8,  // 当前有效 Bot 数量（<= MAX_TRACKED_BOTS）
    pub bots: [BotSnapshot; 16],// 固定容量定长数组，零堆分配
}

/// KovaaK's 官方 .perf 与 Stats.csv 对账汇总结构
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OfficialPerfSummary {
    pub perf_file_matched: bool,
    pub scenario_name: String,
    pub scenario_hash: String,
    pub timestamp_utc: String, // 目标契约：标准 ISO-8601 UTC 字符串（任务包 A 负责修齐）
    pub duration_sec: f64,
    pub official_shots_fired: u32,
    pub official_shots_hit: u32,
    pub official_kills: u32,
    pub official_score: f32,
}

/// 导出的 JSON 顶层分析报告（Exporter -> GUI / AI Coach）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AiCoachSessionReport {
    pub schema_version: String,
    pub session_meta: SessionMeta,
    pub overall_summary: OverallSummary,
    pub accuracy_heatmap: AccuracyHeatmap,
    pub flick_kinetics: FlickKinetics,
    pub reaction_time_funnel_ms: ReactionTimeFunnelMs,
    pub tracking_analysis: TrackingAnalysis,
    pub smoothness_and_mechanics: SmoothnessAndMechanics,
    pub target_switching: TargetSwitching,
    pub directional_anisotropy_8way: DirectionalAnisotropy8Way,
    pub intra_run_fatigue_segments: Vec<FatigueSegment>,
    pub shot_events: Vec<ShotEventRecord>,
}
```

### 4.2 跨层冻结 API 函数签名

| 模块边界 | 源文件 | 冻结函数签名 |
| :--- | :--- | :--- |
| 内存与输入采样 -> 帧结构 | `src/collector/memory_sampler.rs` | `pub fn sample_single_frame(&mut self, proc: &ProcessHandle, reflector: &mut Ue4Reflector, raw_input: &RawInputAccumulator, timestamp_ms: f64) -> Option<WorldFrameSnapshot>` |
| 帧序列 + 官方对账 -> 报告 JSON | `src/exporter/ai_coach_schema.rs` | `pub fn analyze_session(frames: &[WorldFrameSnapshot], perf: Option<&OfficialPerfSummary>) -> AiCoachSessionReport` |
| 守护进程状态 -> 原生桌面 GUI | `src/gui/mod.rs` | `pub fn launch_gui(shared_state: Arc<Mutex<AppSharedState>>, sessions_dir: impl Into<PathBuf>) -> eframe::Result<()>` |

### 4.3 物理坐标系与数值假设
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

### 4.4 多 Agent Git 分支与提交流程协议
1. **分支隔离**：每个 Agent 认领任务包（E / F / G）后，须基于 `main` 创建专属功能分支后再动工：
   - 任务包 E：`feat/task-e-analytics-beam-and-box`
   - 任务包 F：`feat/task-f-gui-modular-and-ux`
   - 外部仓库任务包 G：在 `D:\Agent Workspace\AI Coach`（非 git 仓库）内直接修改，不污染本仓库目录。
   - 合并完成后及时删除已合并分支，并清理临时交接文件，避免仓库堆积往返记录。
2. **禁止隐式破契约**：严禁在非对应任务包内“顺手修改”他人职责目录下的代码；确实存在跨模块需求时，先由发起 Agent 在提交 PR / 交接说明中明确列出契约差异。
3. **中文 Commit 规范**：
   - 格式：`<type>(<scope>): <中文简要描述>`（如 `fix(collector): 将 timestamp_utc 统一为 ISO-8601 UTC 并修复快速重开截断`、`feat(process): 兼容 SphereComponent 与 BoxComponent 碰撞体读取`、`feat(gui): 兼容混合时间戳排序并新增 AI Coach 简报视图`）。
4. **合并前最低门禁**：所有涉及本仓库代码的分支在合并回 `main` 前，必须通过：
   ```powershell
   $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
   cargo build --release --bin kovaaks-telemetry
   cargo build --release --bin dump-inspector
   cargo test
   ```
   并在提交说明中写明实测通过的具体用例与环境状态（纯单元测试 / 实机 KovaaK's 验证）。
