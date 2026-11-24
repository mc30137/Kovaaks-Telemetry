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

### 1.6 自动 checkout-checkpoint / autostash 卷走未跟踪数据的陷阱（2026-11-24 实测事故）
- 本仓库所在的 IDE / Harness 存在**自动分支检查点**机制：切换分支时会生成 `[Checkout-checkpoint] from <A> to <B>` 提交；若工作区有改动，则先创建 `stash@{n} [Checkout-autostash] before branch switch`。
- **该 autostash 会把未跟踪文件一并移出工作区**，包括 `output/sessions/<新日期>/`、`.workbuddy/memory/` 以及尚未 `git add` 的新源码文件。2026-11-24 实测：一次无提示的切回 `main`，导致当晚 23 局真实会话 JSON 与 `src/gui/` 新拆分文件同时从磁盘消失（`git status` 反而显示"干净"，极易误判为数据已丢失或被删除）。
- **恢复方式**（不要直接 `git stash apply`，会与磁盘上已存在的同路径未跟踪文件冲突）：
  1. 已跟踪部分：`git checkout stash@{n} -- <path>`
  2. 未跟踪部分在 stash 的第三父提交里：`git archive --format=tar stash@{n}^3 -o backup.tar`，再 `tar -xf backup.tar <path>` 精确解包。
- **防范**：真实遥测数据（`output/sessions/**`）产生后应尽快提交归档；新源码文件尽早 `git add`；跨 Agent 交接或长时间任务前确认 `git status` 无未跟踪的重要文件，并留意当前分支是否被外部切走。
- **多 worktree 并存的次生陷阱**：并行任务包各自使用独立 worktree（如 `D:\Agent Workspace\Kovaaks Telemetry-E`）时，各自的 `target/release/kovaaks-telemetry.exe` 会把会话写进**自己 worktree 的** `output/sessions/`。2026-11-24 实测：用户以为数据"丢了"，实际是新对局落在 `-E` worktree，而排查时只看主仓库目录。定位会话前先确认运行中的进程路径（`Get-Process kovaaks-telemetry | Select Path`）与对应 `output/sessions` 目录。
- **并行任务包强制使用独立 `git worktree`**：同一工作目录只允许一个任务包持有工作树。其他任务包一律 `git worktree add <仓库外目录> <分支>` 后在该目录构建与运行，禁止在主工作树内 `git checkout` 抢占分支——否则既会触发 1.6 的 autostash 事故，也会让 `target/release/kovaaks-telemetry.exe` 与单实例互斥锁互相占用（2026-11-24 实测：任务包 F 的构建产物导致任务包 E 的一整批实机验证走了错误二进制）。交接时用 `git worktree remove --force` + `git worktree prune` 清理，并把 worktree 内的 `output/sessions/` 证据复制回主仓。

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
    - `output/sessions/2026-11-24/`：实机 23 局（20 MB），全部为 `view_aligned_target_plane_normalized_uv` 完整 3D 遥测：`SmoothBot` ×6、`Whisphere` ×3、`VT Controlsphere` ×1、`StaticSwitchingVox` ×3、`1wall 6targets small` ×3、`Pasu Voltaic Reload` ×3、`eth Pasu Micro` ×4。**首次覆盖光束转火（`StaticSwitchingVox`）与 `Pasu` 动态点射题型**，是任务包 E 题型覆盖与 AI Coach 画像回归的主要基准。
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
1. ~~**光束跟靶会话被当成“点击”解算**~~ → **已由任务包 E 解决**（解算层双签名识别，见 2.6）。
2. ~~**开局挂载缺口**~~ → **已由任务包 E 解决**（采样层 50ms 开局探测 + 导出层首帧基线补偿，见 2.6）。
3. **题型覆盖不足**：`Pasu`（动态点射）与 `Static Switching`（转火）已于 2026-11-24 补齐实机样本（见 2.2）；**盒体（`CubeBody`）场景仍无完整实机对账记录**。
4. ~~**GUI 文件过大**：`src/gui/app.rs` 约 `5200` 行……Tab 3 / Tab 4 对连续跟靶会话仍展示点击口径的图表。~~ → **已由任务包 F 解决**，见 2.5。
5. **画像自动化缺失**：`recorder.py` 不会在新对局落盘后自动触发 `--sync-memory`；`ac_brief.py` 第 4 节观察项尚未使用 3D 空间证据（偏心象限、点击牵拉、跟靶增益）。
6. **全局 KPI 横幅仍为点击口径**：`src/gui/app.rs::render_global_kpi_ribbon` 的「Initial On-Target」与「Mechanics & Tremor（点击牵拉空枪）」两卡在光束逐 tick 会话下无物理意义，尚未按会话类型改写（任务包 F 只处理了 Tab 3 / Tab 4 主体）。
7. ~~**光束转火 / 点射的解算层仍逐 tick 切分**~~ → **已由任务包 E 解决**（见 2.6）；`StaticSwitchingVox` 的 `shot_events` 现为空、
   `target_switching` 仅保留与武器模式无关的过杀停火延迟。

### 2.5 第二阶段任务包 F（GUI 模块化与光束口径自适应）—— 已完成（真机 UI 复核待人工）
> 分支 `feat/task-f-gui-modular-and-ux`，提交 `2436a98`（模块拆分 + 跟靶视图自适应）、`acce04b`（光束转火判定补齐）、`ab8f1f9`（2026-11-24 会话归档）、`60bdd01`（本交接文档更新）。
> **代码改动仅涉及 `src/gui/`，未触碰任何冻结区**；`ab8f1f9` 只新增 `output/sessions/2026-11-24/`，`60bdd01` 只改本文件与镜像文档。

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
  - **E 分支 7 局实测**（2026-11-24 22:03–22:12，位于 `D:\Agent Workspace\Kovaaks Telemetry-E\output\sessions\2026-11-24\`）：`Smoothbot Voltaic Easy` ×3 与 `StaticSwitchingVox` ×1 → 跟靶视图；`StaticSwitchingVox` ×1（`applicable=false`）与 `VT Pasu Novice S5` ×1 → 零事件说明卡；`VT Pasu Novice S5` ×1（正常）→ 点击口径。
- **~~待任务包 E 排查的整局漏采~~（已澄清）**：`VT_Pasu_Novice_S5_1795529539.json` 的 `telemetry_shots_fired = 0` **不是**武器句柄未挂载，而是 `.perf` 到达时 stash 队列已被错配腾空、ring 仅剩 45 帧残帧（见 `docs/task_e_handoff_2026-11-24.md` 4.7）。根因属帧窗配对缺陷，修复方案见 2.7。
- **门禁结果**：`cargo build --release --bin kovaaks-telemetry` 与 `--bin dump-inspector` 零警告；`cargo test` `26 passed; 0 failed`（19 单元 + 4 对账集成 + 3 合成轨迹）。`gui::app::tests` 4 项随拆分迁移后仍全部通过，新增 `test_beam_tick_and_continuous_tracking_view_switch` 覆盖「光束转火 beam_tick=true 但 tracking=false」与「真实点射两者均 false」。
- **仍待完成**：真实桌面遍历 7 Tab × 全历史会话无 Panic，尚未由人工复核（Agent 禁止在隔离沙盒桌面拉起 GUI，见 1.5）。
- **构建提示**：GUI 运行中时 `target/release/kovaaks-telemetry.exe` 被占用会导致链接失败（`os error 5`），可临时用 `CARGO_TARGET_DIR=target/gate-release` 完成门禁验证，不要为此杀掉用户正在使用的 GUI。

### 2.6 第二阶段任务包 E（解算层光束识别 + 开局缺口）—— 已完成并合入 `main`
> 分支 `feat/task-e-analytics-beam-and-box`，提交 `ce1f085`（光束识别 + 首帧基线补偿）、`2be93c8`（光束转火保留过杀停火延迟）。
> 详细交接见 `docs/task_e_handoff_2026-11-24.md`。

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
- **门禁**：`cargo test` `40 passed; 0 failed`（33 单元 + 4 对账集成 + 3 合成轨迹）；两个 release 构建零警告。
- **仍待完成**：盒体 `CubeBody` 实机拓扑取证（见 2.7）。

### 2.7 下一阶段待办（帧窗配对与收尾）
1. **P0 帧窗与 `.perf` 的时间轴配对**（解冻 `src/main.rs` / `src/collector/perf_watcher.rs`）：
   `main.rs:382` 的 `pop_front()` 严格 FIFO 假设「一 stash 对应一 perf」，一旦某局中断（无 `.perf`），
   此后每次配对整体错位一轮（实机日志见 `docs/task_e_handoff_2026-11-24.md` 4.1）。
   建议入队时记录帧窗起止时间与 `counter_fired_span`，`.perf` 到达时按时间重叠 + 开火数亲和度择取，
   未选中的未超龄候选回填队列；同时复核 4.6 的短窗截断样本。基线：`tests/perf_reconcile_test.rs` 4 项必须保过。
2. **P1 盒体 `CubeBody` 实机取证**：方块靶场景执行 `dump-inspector.exe --once`，确认
   `ActiveCollider: [CurrentBody(CubeBody)] ... Kind=Box`，并核对 `accuracy_heatmap` 四角命中分布。
3. **P2** GUI 全局 KPI 横幅（`render_global_kpi_ribbon`）的光束口径改写，见 2.4 第 6 条。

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
> **状态：已完成**（提交 `2436a98` 模块拆分 + 跟靶视图自适应、`acce04b` 光束转火判定补齐）。交付细节、两层判定口径与门禁结果见 **2.5**；真机 7-Tab UI 复核仍待人工完成。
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
    /// 是否为连续光束武器跟靶会话（任务包 E 追加；为 true 时 shot_events 为空数组，
    /// 甩枪 / 反应漏斗 / 点击前牵拉均不适用，details 见 4.5）
    #[serde(default)]
    pub is_beam_tracking_session: bool,
}

/// 对账完整性校验（任务包 E 在原字段之后追加两个 serde 缺省字段，旧 JSON 反序列化不受影响）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrityCheck {
    pub perf_file_matched: bool,
    pub official_shots_fired: u32,
    pub telemetry_shots_fired: u32,
    pub official_shots_hit: u32,
    pub telemetry_shots_hit: u32,
    pub official_score: f32,
    /// 开局挂载盲窗基线补偿：首帧计数器已含、但帧窗口增量未覆盖的开火数（0 表示未补偿）
    #[serde(default)]
    pub opening_baseline_compensated_fired: u32,
    /// 开局挂载盲窗基线补偿：命中数补偿量（0 表示未补偿）
    #[serde(default)]
    pub opening_baseline_compensated_hit: u32,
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
