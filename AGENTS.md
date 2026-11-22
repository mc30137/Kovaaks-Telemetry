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

## 第二部分：任务状态封存（架构、已完成模块与当前瓶颈）

### 2.1 五层核心架构
1. **Layer 1 —— UE4 进程挂载、AOB 特征扫描与动态反射层**（`src/process/` + `src/bin/dump_inspector.rs`）
2. **Layer 2 —— 500Hz 内存采样 + 1000Hz RawInput + 官方 `.perf` 对账采集层**（`src/collector/`）
3. **Layer 3 —— 3D 靶面投影、运动学解算与 6 维度分析引擎**（`src/math/` + `src/analytics/` + `tests/`）
4. **Layer 4 —— AI Coach 标准化导出与守护进程状态机**（`src/exporter/` + `src/main.rs`）
5. **Layer 5 —— 原生 `eframe`/`egui` 6-Tab 桌面可视化应用**（`src/gui/`）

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

#### Milestone 4：6-Tab 原生 GUI、自动启停与跨仓库联动（已完成 & 实机验证）
- **核心文件**：`src/gui/mod.rs`、`src/gui/app.rs`、`src/main.rs`。
- **已验证能力**：
  - `eframe 0.28`（`glow` 后端）桌面应用提供 6 大分析标签页：`1. Heatmap & Spatial`、`2. 8-Way Polar & Matrix`、`3. Reaction & Fitts's Law`、`4. Switching, Mechanics & Fatigue`、`5. Timeline & Inspector`、`6. Cross-Session Progression`。
  - 局内智能低功耗休眠：存在活跃 Bot 且 `1.2s` 内检测到视角变化或射击行为时进入 `InChallenge`（500ms 轻量化刷新），暂停/结算/切屏立即唤醒为 `IdleInMenu`。
  - 实机采集验证：`output/sessions/2026-11-22/` 中多个实机回合与官方 `.perf` 实现 `96/102`、`95/102`、`92/98` 发射击/命中 0 误差对账。
  - **已归档会话数据差异说明**：
    - `output/sessions/2026-11-21/`：早期 GUI 测试用的合成 142 发演示数据与测试 JSON。
    - `output/sessions/2026-11-22/`：实机 500Hz 全量 3D 遥测导出（`coordinate_system = "target_centric_normalized_radius_1"`）。
    - `output/sessions/2026-11-23/`：从外部 RawInput 历史录制 `.krun.gz` + `Stats.csv` + `.perf` 回填的 7 局样本（`coordinate_system = "backfilled_rawinput_only_no_3d_target_pos"`，因无 3D 靶点坐标，其 `u_norm / v_norm / r_norm` 均为 `0.0`）。
  - **外部集成位置（位于独立目录 `D:\Agent Workspace\AI Coach`，不在本 Git 仓库内）**：
    - `recorder.py`：配合 Steam 启动项 `--launch %command%`，通过 `_ensure_route3_telemetry_running()`（`STARTUPINFO` `SW_SHOWNORMAL = 1`）自动启动 `kovaaks-telemetry.exe`。
    - `ac_brief.py`：通过 `_load_route3_telemetry_section()` 检索 `output/sessions/**/*.json`，向 AI Coach 简报自动注入 `4b. 3D 靶面空间遥测与生物力学诊断` 小节。

---

### 2.3 当前封装的 4 大瓶颈与未完成问题
1. **瓶颈 1（快速重开/边界时序导致的采集缺口）**：
   - `output/sessions/2026-11-22/1wall_6targets_small_1795373050.json` 出现遥测记录 `57/64`（射击/命中）而官方汇总为 `97/105` 的截断差值。
   - 疑似原因：玩家快速重开或结算边界时，`Stats.csv` 可能比 `.perf` 早 `1ms` 写入导致 `perf_watcher` 提前触发排空，或 `src/main.rs` 中 `pending_completed_frames` 暂存区在状态机重置时出现边界竞争。
2. **瓶颈 2（非胶囊碰撞体靶标与 Tracking 光束武器适配缺失）**：
   - 当前仅在静态胶囊体点击场景（如 `1wall 6targets small`）完成实机闭环。
   - 对于动态或特殊碰撞体靶标场景（如 `Pasu`、`Smoothsphere`、`B180T`），尚需支持 `SphereComponent`（球体半径）、`BoxComponent`（盒体范围）及组件 `RelativeScale3D`；同时连续光束/追踪武器下 `ShotsFiredThisSession` 与伤害跳字的计数机制尚未标定。
3. **瓶颈 3（`timestamp_utc` 字符串格式不统一导致跨局排序混乱）**：
   - `src/collector/perf_watcher.rs` 解析 `.perf` 第 3 字段得到 Unix 毫秒时间戳（如 `"1795372149000"`），直接作为十进制数字字符串写入 `OfficialPerfSummary::timestamp_utc`，未转为标准 ISO-8601 UTC 字符串，导致在 GUI Tab 6 与回填样本的 `"2026-11-22T..."` 混排时字典序错乱。
4. **瓶颈 4（GUI 与 `AI Coach` 简报及长期记忆闭环未打通）**：
   - `egui` 客户端尚不能在界面内直接查看或触发 `AI Coach` 诊断简报；外部 `ac_brief.py --sync-memory` 也尚未将 3D 靶面热力图指标持久化写入 `player_profile.md`。

---

## 第三部分：解耦子任务拆分（Multi-Agent 任务包 A / B / C / D）

为避免多 Agent 并行开发产生代码冲突，后续未完成工作严格按**文件所有权边界**拆分为以下 4 个独立子任务包。**每个 Agent 只能编辑自己任务包“负责文件”范围内的文件，不得越界修改冻结区。**

### 任务包 A：时间戳标准化与快速重开/结算对账修复（采集状态机与 `.perf` 对账 Agent）
- **负责文件**：`src/collector/perf_watcher.rs`、`src/main.rs`（仅限挑战生命周期判断、`pending_completed_frames` 暂存与 `.perf` 对账落盘逻辑）。
- **冻结区（严禁修改）**：`src/types.rs` 字段定义、`src/math/`、`src/analytics/`、`src/gui/`。
- **输入 / 输出契约**：
  - 输入：游戏后台产生的 `*.perf` 与 `* Stats.csv` 文件流 + `MemorySampler` 产出的 `WorldFrameSnapshot` 帧序列。
  - 输出：时间有序且无截断丢失的 `frames: &[WorldFrameSnapshot]` 与结构完整的 `OfficialPerfSummary`。
- **具体开发目标**：
  1. 在 `src/collector/perf_watcher.rs` 中将 `.perf` 第 3 字段毫秒时间戳准确格式化为标准 ISO-8601 UTC 字符串（例如 `YYYY-MM-DDTHH:MM:SSZ`）填入 `OfficialPerfSummary::timestamp_utc`。
  2. 排查并修复 `1wall_6targets_small_1795373050.json`（`57/64` vs `97/105`）暴露出的边界竞争：对齐 `Stats.csv` 与 `.perf` 写入先后差、`InChallenge` -> `IdleInMenu` 退局判定阈值以及 `pending_completed_frames` 的保留/合并/清理时序，确保连续快速重开时不丢首尾帧、不污染新回合。
  3. 补充单元或集成回放测试（如解析 `.perf` 毫秒时间戳转 ISO-8601 的单元测试）。
- **验收命令**：
  - `cargo build --release --bin kovaaks-telemetry` 通过且无警告；
  - `cargo test` 通过新增时间解析测试与既有 `synthetic_replay_test`；
  - 实机连续快速重开两把静态场景后，导出 JSON 的 `timestamp_utc` 为 ISO-8601 UTC 格式，且遥测总开火数与官方偏差在可解释的 `±1` 边界内。

### 任务包 B：UE4 非胶囊碰撞体适配与 Tracking 武器计数标定（UE4 内存探针 Agent）
- **负责文件**：`src/process/ue4_reflection.rs`、`src/collector/memory_sampler.rs`、`src/bin/dump_inspector.rs`。
- **冻结区（严禁修改）**：`src/types.rs`（沿用既有 `BotSnapshot` 字段承载等效几何尺寸）、`src/math/`、`src/analytics/`、`src/gui/`。
- **输入 / 输出契约**：
  - 输入：运行中的 `FPSAimTrainer-Win64-Shipping.exe` 只读进程句柄 + `offsets_cache.json` + `RawInputAccumulator`。
  - 输出：每帧填充完整准确的 `WorldFrameSnapshot`（包含所有激活 Bot 的 `pos`、`vel`、`radius`、`half_height` 及 Tracking 射击/伤害统计）。
- **具体开发目标**：
  1. 在 `ue4_reflection.rs` 与 `memory_sampler.rs` 中补充反射与只读探测路径，支持非胶囊体靶标组件（包括但不限于 `SphereComponent::SphereRadius`、`BoxComponent::BoxExtent` 及其 `SceneComponent::RelativeScale3D` 世界缩放），将其等效半径与半高归一化映射至 `BotSnapshot.radius` 与 `BotSnapshot.half_height`。
  2. 通过 `dump-inspector.exe` 实机排查 `Smoothsphere` / `Pasu` / `B180T` 场景中 Bot 实体结构与武器字段，验证持续光束/追踪武器下 `ShotsFiredThisSession`、`ShotsHitThisSession`、`DamageDoneThisSession` 的变化规律，保证动态追踪场景可稳定产出有效 `ShotEvent` 或连续命中计数。
- **验收命令**：
  - `cargo build --release --bin dump-inspector` 与 `cargo build --release --bin kovaaks-telemetry` 编译通过；
  - `.\target\release\dump-inspector.exe --dump-sdk` 与 `--once` 在移动靶/追踪靶场景下能稳定输出正确的 `pos / vel / radius / half_height` 与单帧读取耗时（目标保持在 `< 100 μs` 量级）。

### 任务包 C：GUI 多格式兼容、可视化增强与 AI Coach 内嵌面板（前端 / Gemini4neon 协同 Agent）
- **负责文件**：`src/gui/mod.rs`、`src/gui/app.rs`（及按模块拆分时新增的 `src/gui/*.rs`）。
- **冻结区（严禁修改）**：`src/process/`、`src/collector/`、`src/math/`、`src/analytics/`、`src/types.rs`。
- **输入 / 输出契约**：
  - 输入：实时共享状态 `Arc<Mutex<AppSharedState>>` 与硬盘目录下的 `output/sessions/**/*.json`（序列化自 `AiCoachSessionReport`）。
  - 输出：稳定、流畅渲染 6 大维度图表及 AI Coach 简报面板的原生 `eframe`/`egui` 桌面 UI。
- **具体开发目标**：
  1. 兼容解析混合历史格式的 `timestamp_utc`（同时支持新 ISO-8601 UTC 字符串与 `2026-11-22` 旧数字毫秒字符串），修复 Tab 6（`Cross-Session Progression`）的时序排序与横轴显示。
  2. 对 `session_meta.coordinate_system == "backfilled_rawinput_only_no_3d_target_pos"` 的历史回填会话在 Tab 1 / Tab 2 给出明确状态提示（说明无 3D 靶面落点数据），避免误将全零 `(0.0, 0.0)` 点渲染成极高靶心命中率。
  3. 深化 6-Tab 图表可读性与交互（如缩放/筛选/悬停详情），并在 GUI 内新增简报查看或快捷触发入口，便于用户在不切出桌面应用的情况下阅读 AI Coach 诊断结论。
- **验收命令**：
  - `cargo build --release --bin kovaaks-telemetry` 零错误通过；
  - 在包含 `2026-11-21`、`2026-11-22`、`2026-11-23` 全量历史 JSON 的工作区打开界面，遍历全部 6 个 Tab 无 Panic、排序正确且回填提示清晰。

### 任务包 D：AI Coach 长期记忆同步与 3D 遥测画像回写（外部仓库联调 Agent）
- **负责目录（独立外部仓库）**：`D:\Agent Workspace\AI Coach\`（重点为 `ac_brief.py`，按需微调 `recorder.py`）。
- **冻结区（严禁修改）**：本仓库内的 Rust 源码与 `src/types.rs` 导出 schema 契约；跨仓库只允许通过文件系统只读读取 `D:\Agent Workspace\Kovaaks Telemetry\output\sessions\**\*.json`。
- **具体开发目标**：
  1. 扩展 `ac_brief.py --sync-memory`，从 Route 3 导出的 `AiCoachSessionReport` JSON 提取 `accuracy_heatmap`（分象限偏差与半径分布）、`flick_kinetics`（过冲率与微调比例）及 `smoothness_and_mechanics`（`LDLJ` 与震颤指数），结构化写回 `player_profile.md` 长期选手画像。
  2. 验证混合会话目录（实机 3D 会话 + 回填 RawInput 会话）下 `_load_route3_telemetry_section()` 对缺失字段或 `coordinate_system` 的降级处理。
- **验收命令**：
  - `py -m py_compile "D:\Agent Workspace\AI Coach\ac_brief.py" "D:\Agent Workspace\AI Coach\recorder.py"` 退出码 0；
  - 针对 `output/sessions/2026-11-22/*.json` 执行简报生成与记忆同步，正确输出 `4b. 3D 靶面空间遥测与生物力学诊断` 并更新目标画像文件。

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
   - 横纵偏差按目标自身包络半径 `radius`（与包络半高 `half_height`）做无量纲归一化，导出会话标识为 `coordinate_system = "target_centric_normalized_radius_1"`：
     - `r_norm = sqrt(u_norm^2 + v_norm^2)`；当 `r_norm <= 1.0` 时落点位于有效圆形投影靶面内，当 `r_norm > 1.0` 时为脱靶偏移。
     - 当开火瞬时 `k` 发生击杀导致目标位置归零或瞬移切换时，投影求解器强制回溯使用 `k-1` 帧的目标位置与尺寸作为有效靶面基准。
   - 若历史会话由纯 RawInput 离线回填生成，则 `coordinate_system = "backfilled_rawinput_only_no_3d_target_pos"`，所有 `u_norm / v_norm / r_norm` 均为 `0.0`，消费端禁止将其视为有效 3D 命中落点。
3. **采样时钟、滤波与生物力学假设**：
   - 内存采样工作在 **`500Hz`** 目标频率（单帧周期 `dt ≈ 2.0 ms`），使用单调高精度 `QpcClock`（单位 `ms`）记录真实采样时刻，环形缓冲区固定预留 `60,000` 帧（`120s`）。
   - RawInput 工作在 **`1000Hz`** 原生异步消息泵中，仅向 500Hz 采样帧提交自上一采样帧以来的累计像素/Count 增量 `(mouse_dx, mouse_dy)`。
   - 速度与急动度（Jerk）基于 5 点 Savitzky-Golay 卷积求导计算，`LDLJ`（Log Dimensionless Jerk）越接近 0 或绝对值越小代表越平滑；震颤（Tremor）通过 `8–25 Hz` 频段 FFT 能量评估；Submovement 按 Meyer 理论拆分为 Primary Flick 与 Micro-Correction。

### 4.4 多 Agent Git 分支与提交流程协议
1. **分支隔离**：每个 Agent 认领任务包（A / B / C / D）后，须基于 `main` 创建专属功能分支后再动工：
   - 任务包 A：`feat/task-a-perf-reconcile`
   - 任务包 B：`feat/task-b-dynamic-collider`
   - 任务包 C：`feat/task-c-gui-coach`
   - 外部仓库任务包 D：在 `D:\Agent Workspace\AI Coach` 内部工作流按需独立提交，不污染本仓库目录。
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
