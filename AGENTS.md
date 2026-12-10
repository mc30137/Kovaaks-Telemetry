# KovaaK's Route 3 遥测与 AI Coach 引擎 —— 项目交接与多 Agent 协同开发规范（`AGENTS.md`）

> **跨 Harness / 多 Agent 协同入口文档**：本文件只保留**当前基线**（v1.3.7，2026-12-09 复核）。
> 历史阶段过程（Milestone 1–4、任务包 A–J 的封板日志、2026-12 发布与修复记录、旧测试数、旧提交号与已废弃目录）
> 已整节归档至 [docs/archive/AGENTS_history_2026-11.md](docs/archive/AGENTS_history_2026-11.md) 与 [docs/archive/AGENTS_history_2026-12.md](docs/archive/AGENTS_history_2026-12.md)，**不要再把它们当现状**。
> 其他归档：[docs/archive/TASK_J_ACCEPTANCE.md](docs/archive/TASK_J_ACCEPTANCE.md)（Task J 验收记录）、
> [docs/archive/ai_replay_tiers_acceptance.md](docs/archive/ai_replay_tiers_acceptance.md)（三档回放导出验收回执）、
> [docs/archive/task_package_I_data_pipeline.md](docs/archive/task_package_I_data_pipeline.md)（未实施的数据管线方案）、
> [docs/archive/open_source_release_checklist.md](docs/archive/open_source_release_checklist.md)（2026-11-28 发布前盘点）。
> 本文件中的本机路径已脱敏为 `%USERPROFILE%` / `<WorkspaceRoot>` / `<SteamLibrary>` 占位，提交前仍请按归档清单复查。

---

## 第零部分：按需读取路由与定时换窗交接规范（最高优先级）

### 0.1 按需检索与最小充分上下文（严禁盲目通读）
- **阅读清单是按任务选择的路由，不是全文必读清单**：
  - 新开窗口或需要项目定位时，**先读根目录 `PROJECT_INDEX.md`（约 110 行）**。
  - **接续进度或排期**时才读 `NOW.md`；**改哪一层代码**才读本文件第二部分的对应小节；**无历史冲突或回归问题时，严禁读取 `docs/archive/*` 与 `.workbuddy/memory/*`**。
- **超 500 行大文件禁通读令**：
  - 本仓代表性超大文件：`src/gui/app.rs` (8,948 行)、`coach_export.rs` (7,391 行)、`replay_panel.rs` (4,597 行)、`pages.rs` (4,116 行)、`sens_lab.rs` (3,535 行)、`data.rs` (3,083 行)、`main.rs` (2,724 行)、`perf_watcher.rs` (2,313 行)、`ai_coach_schema.rs` (2,030 行) 及 `ac_brief.py` (3,392 行) 等（完整实时行数以 `PROJECT_INDEX.md` 为单一权威来源）。
  - **操作规程**：先通过 `PROJECT_INDEX.md` 或 `grep` 查清目标函数/结构体行号，再按行号切片读取目标上下 `±50` 行；证据足以支持修改时立即停止扩读。

### 0.2 定时换窗与闭环交接
- **换窗触发点**：完成约 2–3 个独立功能子项、经历约 2–3 次上下文压缩、连续工作约 60–90 分钟，或从底层采集解算转向大规模 GUI 改造时，在最近一次 `cargo test` 全绿的可验收闭环处主动提醒用户换窗。
- **闭环保护**：同一功能的实现、单测编写与编译修复属于同一闭环，不在报错未消或未跑门禁时半途换窗。
- **短摘要交接**：换窗前将「当前目标、已改文件、门禁测试数、未完成项、残留进程/worktree 状态」更新至 `NOW.md`（控制在 60 行内，不复制对话历史）。**只读任务（审计、复盘、调研）直接在回复报告中交接，严禁为此修改项目状态文件。**

### 0.3 静态宪法与动态进度分离
- `AGENTS.md`（本文件）只保存**长期有效的项目约定、架构契约与冻结接口**；当前分支、门禁数字、待验收项与残留运行态一律写 `NOW.md`。
- 任务包完成后，其详细过程与旧门禁数迁入 `docs/archive/`，`AGENTS.md` 只保留**仍然生效的 3–5 行核心契约**；禁止在本文件中堆叠历史流水账。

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
- **无 MSVC 环境**：当前开发机仅安装 `rustc 1.100.0`（`stable-x86_64-pc-windows-gnu`，位于 `%USERPROFILE%\.cargo\bin\cargo.exe`），**不存在 `cl.exe` / Visual Studio Build Tools**，构建目标固定为 `x86_64-pc-windows-gnu`。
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

# 全量单元与集成测试（合入前必跑）
cargo test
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
- **多 worktree 并存的次生陷阱**：并行任务包各自使用独立 worktree（如 `<WorkspaceRoot>\Kovaaks Telemetry-E`）时，各自的 `target/release/kovaaks-telemetry.exe` 会把会话写进**自己 worktree 的** `output/sessions/`。定位会话前先确认运行中的进程路径（`Get-Process kovaaks-telemetry | Select Path`）与对应 `output/sessions` 目录。
- **并行任务包强制使用独立 `git worktree`**：同一工作目录只允许一个任务包持有工作树。其他任务包一律 `git worktree add <仓库外目录> <分支>` 后在该目录构建与运行，禁止在主工作树内 `git checkout` 抢占分支——否则既会触发 1.6 的 autostash 事故，也会让 `target/release/kovaaks-telemetry.exe` 与单实例互斥锁互相占用。交接时用 `git worktree remove --force` + `git worktree prune` 清理，并把 worktree 内的 `output/sessions/` 证据复制回主仓。

### 1.7 历史蒸馏高频错题红线（Agent 必避坑）

1. **i18n 参数顺序**：本仓 `tr(lang, 中文, English)` **固定中文在前、英文在后**，严禁按外部模板写成英文在前。
2. **JSON 向后兼容**：修改 `src/types.rs` 任何导出/侧车结构体时，新增字段**必须加 `#[serde(default)]`**，否则读取历史 `output/sessions/` 会直接崩溃。
3. **Bento 卡片定高**：概览页卡片必须调用 `bento_card(ui, height, ...)`（内部用 `allocate_ui_with_layout` 固定高度），严禁在 `ui.columns` 或含 `bottom_up` 布局中仅设 `set_min_height`（实测会把 104px 微卡片撑到 872px）。
4. **公有 Trait 签名可见性**：`TabSharedContext` 出现在 `pub trait TelemetryTab` 签名中，类型本身必须保持 `pub`（仅字段可降为 `pub(crate)`），否则报 `E0446`。
5. **双层客观隔离**：应用内六维评分（`Rating`）、手部紧张度与灵敏度拟合甜点（`FittedSweetSpot`）**严禁写入导出 JSON 或 `build_objective_ai_sensitivity_packet`**，防止锚定外部 AI。
6. **模板双写同步**：修改 `assets/ai_coach_template/` 下的脚本或文档后，必须同步复制到 `output/ai coach/`（或提示在设置页点击「生成 / 更新 Agent 引导文件」），并跑 `py -m py_compile`。
7. **沙盒 GUI 与覆盖构建**：严禁在 Agent 终端/隔离桌面拉起 `kovaaks-telemetry.exe`（会锁死 `Local\KovaaksRoute3TelemetryMutex`）；需要覆盖更新 `target\release\kovaaks-telemetry.exe` 时，允许直接执行 `Stop-Process -Name kovaaks-telemetry -Force -ErrorAction SilentlyContinue` 关闭用户正在运行的 GUI 以解除文件占用并重新构建（仅做无头门禁验证且无需覆盖时，也可使用 `CARGO_TARGET_DIR=target\gate-release`）。
8. **分支隔离**：任何新任务包必须在仓库外独立 `git worktree` 中进行，禁止在主工作树 `git checkout` 抢占分支（会触发 1.6 的 autostash 卷走未跟踪会话）。
9. **ecolor 0.28 透明度与真粗体陷阱**：`Color32::from_rgba_unmultiplied` 走线性空间预乘，低 alpha 在深色底上会被放大偏实，需要可预测半透明必须用 `palette::tint()`（gamma 空间预乘）；`RichText::strong()` 只改颜色不改字重，真粗体必须走 `RichTextExt::bold()` / `semibold_font`。
10. **压缩包覆盖源码的 mtime 假绿陷阱**：用 zip 解压或 `cp -a` 覆盖源码若保留旧 mtime，Cargo 可能判定产物较新而跳过重编译导致测试假绿；覆盖后必须刷新改动文件时间戳再执行门禁。
11. **无头视觉回归方式**：UI 截图回归使用 `cargo test --lib screenshot_gallery`（走 `src/gui/screenshot.rs` 软件光栅器），严禁拉起真实 GUI 窗口截屏。

---

## 第二部分：当前架构、关键契约与验收基线

### 2.1 五层核心架构
1. **Layer 1 —— UE4 进程挂载、AOB 特征扫描与动态反射层**（`src/process/` + `src/bin/dump_inspector.rs`）
2. **Layer 2 —— 500Hz 内存采样 + 1000Hz RawInput + 官方 `.perf` 对账采集层**（`src/collector/`）
3. **Layer 3 —— 3D 靶面投影、运动学解算与 6 维度分析引擎**（`src/math/` + `src/analytics/` + `tests/`）
4. **Layer 4 —— AI Coach 标准化导出与守护进程状态机**（`src/exporter/` + `src/main.rs`）
5. **Layer 5 —— 原生 `eframe`/`egui` 桌面应用：6 个一级页面（`Overview` / `Rating` / `SensLab` / `History` / `AiCoach` / `Settings`）；`History` 页内含 7 个 Tab（第 7 项为「回放」）**（`src/gui/`）

### 2.2 UE4.26 只读探针基准（当前有效常量）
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

### 2.3 采集、对账与解算口径契约

- **采样时钟与缓冲**：`CreateWaitableTimerExW(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)` + `QpcClock` 单调时钟驱动 `500 Hz` 采样（实机 `Avg Tick Read = 44.80–49.39 μs`、`Avg Jitter = 0.0284–0.0778 ms`），预分配 `60,000` 帧环形缓冲（`120 s`）。每 `500 ms` 刷新玩家/武器/Bot 句柄（优先 `MetaGameState::Characters`，回退 `ULevel::Actors`）。
- **开局快扫**：无存活靶标时每 `50 ms` 做轻量探测（UWorld → GameInstance → LocalPlayers → PC → Pawn 与武器句柄）；发现 UWorld 切换 / Pawn 重生 / 武器挂载或换实例即开启 `50 ms` 快扫窗口并强制重扫，上限 `3 s` 后回落 `500 ms`（正常对局读取负载不变，探测 ≤ 240 次读取/秒）。
- **靶标几何**：以 `CharacterProfileNative::CharBoundingBox (@Profile+0xE0)` 的半径/总高为权威尺寸，按 `CurrentBody`（`SphereBody` / `CubeBody` / `CylBody`）指针比对识别形态；柱体垂直半高与网格半高偏差 `> 20%` 时取网格躯干半高；几何缓存键为 `(bot_addr, root_comp_addr, bb_height_bits, bb_radius_bits)` 防止换图残留；`health <= 0.0` 的靶标在热路径中被探测复活。
- **光束会话判定（解算层 `detect_beam_tracking_session`）**：三签名任一成立即判连续光束——
  1. 高频连发签名：计数器增量事件间隔中位数 ≤ `25 ms`（≥ 40 发/秒）；
  2. 批量写入签名：中位间隔 ≤ `45 ms` 且单帧增量 ≥ 2 的事件占比 ≥ 50% 且总跨度 > 事件数 × 2；
  3. 定频慢速/变速自动光束签名（v1.3.8）：中位间隔 ≤ `75 ms`（≥ 13.3 发/秒）且落在中位 `±10%` 窗口内的间隔占比 ≥ 80%。

  **三条签名统一叠加 `passes_beam_continuity_guard()` 连续性守卫**（开火首尾跨度占帧窗 ≥ 50%，且 > `max(中位×8, 250 ms)` 的停火断档累计占比 ≤ 35%，兼顾排除高射速离散点射与容忍慢放换弹/短暂停火）；签名三不得单独内联实现、也不得只给签名三加守卫（与 §2.11 及 `ai_coach_schema.rs` 实现保持一致）。

  实机标定：`SmoothBot` 12.1 ms、`VT Controlsphere` 10.1 ms、`Whisphere` 20.6 ms、`SmoothBot Invincible Goated 75%` 61.59 ms（`IQR = 4.6%`）、点击场景 `1wall6Targets` 563 ms。**「跨度 > 事件数 × 2」单判据在每 tick 仅 `+1` 的光束会话上永不成立，不得回退为单判据。** 签名三的节拍规律性判据用于排除 `100 ms`（10 cps）定频离散点击与 40–146 ms 抖动连点。

- **光束会话口径**：`shot_events` 置空；`flick_kinetics` / `reaction_time_funnel_ms` / `directional_anisotropy_8way` / `click_disturbance` 归零；疲劳分段改用 `compute_beam_fatigue_segments`（全帧/计数器口径）；`tracking_analysis` 与 `accuracy_heatmap` 聚合统计保留；`target_switching` 仅在击杀总数 > 0 时保留 `avg_overkill_stop_delay_ms`，其余两项归零。
- **开局盲窗补偿（导出层）**：补偿量 = `min(首帧计数器基线, 官方计数 − 遥测 span)`，仅在「光束会话 + 官方成绩已匹配 + 帧窗内计数器单调不减」时生效，补偿后永不超出官方计数（实机 `SmoothBot` 补 314 发、`StaticSwitchingVox` 补 28 发，均 `0` 偏差）。
- **帧窗时间轴配对（`src/main.rs` + `src/collector/perf_watcher.rs`）**：`CompletedRoundFrames` 记录墙钟起止与 `counter_fired_span`，`main.rs` 以 `daemon_start_epoch_ms` 作墙钟锚点；`select_round_index_for_perf` 按「过期淘汰（`STASH_EXPIRE_MS`）→ 时间窗 `±5 s` 邻近优先 → 开火数亲和度兜底（并列取更晚）」择取，未采用候选经 `used_stash` / `unused_stash` 回填（上限 3）；`CounterDropGuard` 以 `RESET_CONFIRM_MS = 30 ms` 确认窗抑制单帧抖动；`split_frames_at_reset` 严格按 `f.timestamp_ms < reset_t_ms` 切分。
- **`.perf` 变速场景时长还原（v1.3.8，`parse_perf_proto`）**：`f5.f1` 存的是时间缩放后的游戏内预算（如 60 s 预算 × 0.75 = 45.0 s），真实墙钟时长 = `f5.f1 / f5.f10`；`f5.f10`（`time_scale`）缺失或非有限值/超出 `0.25..=4.0` 时安全回退 `1.0`，避免把完整 60 s 帧流裁成 45 s 引发对账缺帧。
- **官方口径权威性**：已匹配 `.perf` 的会话 `kills_total` 严格以 `official_kills` 为准（包括 `0`）；`kills_total == 0` 时 TTK 三项强制 `0.0`。光束武器计数器约 `50 Hz` 批量写入，`counter_fired_span > event_fired * 2` 时以计数器跨度作为 `integrity_check` 对账口径。
- **坐标口径**：实机 3D = `view_aligned_target_plane_normalized_uv`；早期合成演示兼容 `target_centric_normalized_radius_1`；纯 RawInput 回填 = `backfilled_rawinput_only_no_3d_target_pos`（`u_norm / v_norm / r_norm` 全 `0.0`，消费端禁止视为有效 3D 落点）。
- **暂停折叠与帧完整性**：`Stats.csv` 墙钟时长须扣除暂停时长（`pauses`）；`IntegrityCheck::incomplete_frames()` 在显式 `incomplete_frame_data` 或已匹配官方成绩且开火/命中对账不一致时返回 `true`（保留官方成绩、跳过依赖完整轨迹的评分）；开局盲窗超阈值或未确认暂停断档通过 `capture_gap` / `incomplete_frame_data` 标记，导出尾帧裁剪以首次开火而非缓冲区首帧为锚点。
- **武器计数器容错与击杀时间表**：`WorldFrameSnapshot` 记录 `weapon_counter_valid` / `weapon_actor_id` / `raw_input_events` / `capture_gap`；`OfficialPerfSummary` 记录 `pauses` / `csv_kill_timestamps_ms` / `wall_end_epoch_ms` / `official_kills_verified`。

### 2.4 桌面端结构（6 个一级页面 + History 7 Tab）

最左侧导航栏分派 6 个一级页面（`PrimaryNavPage`）；**7-Tab 遥测看板（含「回放」）只属于「历史记录」页**：

| 一级页面 | 入口 | 职责 |
| :--- | :--- | :--- |
| `Overview` | `pages.rs::render_overview_page` | Bento 图表仪表盘（见 2.5） |
| `Rating` | `pages.rs::render_rating_page` | 应用内六维雷达 / 分项评分 / 手部紧张度（严禁写入导出 JSON） |
| `SensLab` | `sens_lab.rs::render_sens_lab_page` | 灵敏度教练 / 灵敏度实验室（见 2.6） |
| `History` | `app.rs` + `tabs/*` | 左侧对局边栏 + 右侧 7-Tab 3D 遥测看板（第 7 项为「回放」） |
| `AiCoach` | `coach_export.rs` | 独立双栏 AI 教练工作台（左侧可勾选对局边栏 + 右侧今日练习清单与导出工作区） |
| `Settings` | `app.rs::render_settings_page` + `settings.rs` | 数据目录 / AI Coach 工作区 / 启动方式 / 硬件档案 |

`History` 页 7 个 Tab（从左到右）：`Heatmap & Spatial`、`8-Way Polar`、`Reaction & Kinetics`、`Smoothness & Fatigue`、`Shot Timeline`、`Progression`、`回放 / Replay`（`replay_panel.rs`，2D/3D 双模）。原 `History` 内嵌第 8 项「AI 教练」Tab（`coach_panel.rs`）已移除，AI 教练能力现统一承载于独立一级页 `AiCoach`（`coach_export.rs`）与 `output/ai coach` Python 工作区。

- **双模 UI 可见性**：`Simple`（默认）仅渲染 `Heatmap / Replay` 两个 History Tab，**不显示逐发时序与高阶 Tab**；`Professional` 恢复完整 7 Tab。两模式都保留 `(?)` 悬浮注释；Rating 页五条张力信号（8-25Hz 震颤 / 点击瞬时牵拉 / 急停反弹张力 / 粘滞顿挫度 / 后半程紧绷累积）走 `glossary::tension_signal_help` 映射，文案以 v9 定稿为准。

- **i18n 参数顺序陷阱**：本仓库 `tr(lang, 中文, English)` —— **中文在前**。外部 Gemini 重构包里的 `theme.rs` 用的是相反顺序，直接套用会中英倒置。
- **光束口径两层判定（`src/gui/data.rs`）**：`is_beam_tick_session` **优先采信** `report.is_beam_tracking_session`（`#[serde(default)]`），旧 JSON 才回退「批采样签名 或 `shot_events >= 300` 且四段中位 `< 35 ms`」；`is_continuous_beam_tracking = tracking_analysis.applicable && is_beam_tick_session`。`StaticSwitchingVox` 这类光束转火没有 >300 ms 跟靶段（`applicable == false`），必须仍按「光束逐 tick」处理，否则会渲染合计约 **17 ms** 的伪反应漏斗。
- **全局 KPI 横幅**：`render_global_kpi_ribbon` 按 `KpiMetricMode`（`Click` / `BeamTracking` / `BeamSwitching`）分流第 4–6 卡，避免在光束会话下展示 `Initial On-Target 0%` 与点击牵拉空枪；第 7 卡为「准心移动速度 / Crosshair Speed」（平均 °/s 主数字 + 最高速度小字），宽度 `>= 980 px` 单行 7 列、否则 `4 + 3` 双行。顶部对局对比栏（`render_session_comparison_bar`）支持同项目任意局与一键 PB，7 卡底部显示极性着色差值，`展开全维对比` 展示 13 项 Δ/相对变化。
- **契约注意（改 GUI 必读）**：`TabSharedContext` 出现在 `pub trait TelemetryTab` 的方法签名中，**类型本身必须保持 `pub`**，只能把字段降为 `pub(crate)`；整体降为 `pub(crate)` 会触发 E0446（private type in public interface）。
- **构建提示**：需要覆盖更新 `target\release\kovaaks-telemetry.exe` 时，若 GUI 正在运行导致文件被占用，可直接执行 `Stop-Process -Name kovaaks-telemetry -Force -ErrorAction SilentlyContinue` 关闭程序后再构建；仅做临时门禁验证时也可使用 `CARGO_TARGET_DIR=target/gate-release`。
- **回放页布局红线（v1.3.6）**：回放页严禁在 `ScrollArea` 内使用 `TopBottomPanel::show_inside`（须用普通垂直 Frame 顺序排版）；窗口高度 `< 920 px` 时自动折叠顶部对比栏与 KPI 横幅为单行摘要；画布宽高比 `> 2.10` 时经 `fit_fpv_viewport_aspect` 居中按 16:9 裁出 3D FPV 视口防压扁。

### 2.5 概览页 Bento 布局与日期/日历契约

概览页自上而下 5 段，均在 `overview_bento_scroll` 垂直滚动区内：

1. **3 张微卡片横排**（各 `104 px`）：连续训练与时长 / 上次训练 / 表现。宽度 < `560 px` 时竖排。
2. **两张 `300 px` 等高模块卡**（宽度 ≥ `680 px` 并排，否则竖排）：
   - **最近训练项目统计图**：横向条形，范围胶囊 `一天 / 一周 / 一个月 / 自定义`（默认「一周」），指标胶囊 `局数 / 时长 / 均分`；自定义为两个 `YYYY-MM-DD` 输入框，非法标红并安全回退近 7 天，起止倒置自动交换；超行数合并末尾「其他 N 项」；点条形跳该项目最新一局。
   - **本月训练日历**：7 列周一首排热力网格，`‹ ›` 翻月 + 「回到本月」；点有训练的格子跳当天最新一局。
3. **最近分数 Catmull-Rom 样条**（`176 px`，同场景最近 14 局）。
4. 灵敏度摘要 + 导出 HTML / AI 教练 / 评分 / 设置按钮通栏。
5. **底部双大图**（各 `310 px`）：表现-灵敏度散点 + 会话场景构成甜甜圈。

**已删除**：原「会话和游戏时长」微卡片与「会话进度」甜甜圈；采集器状态与 Hz 现由左侧导航栏 `render_collector_status_badge` 独家承担，`render_overview_page` 不再接收 `status / mem_hz / raw_hz`。

- **定高卡片契约**：`bento_card(ui, height, contents)` **必须用 `allocate_ui_with_layout` 显式分配固定高度**，不能只设 `set_min_height`——`Layout::bottom_up` 会吃掉剩余高度，在 `ui.columns` 中只设 min_height 会把微卡片撑到 **872 px**（实测）。内层 Frame 再 `set_min_height(height - 24.0)`（扣除上下各 12 px `inner_margin`）；卡片内画布高度一律由 `ui.available_height()` 推导并 `clamp`，不要写死。
- **回归守卫**：`pages.rs::tests::test_overview_bento_cards_keep_fixed_heights` 断言所有卡片高度 ≤ `320 px` 且两张模块卡等高，**不要删这条测试**。
- **自然日键统一走 UTC**：`SessionSummaryEntry::date_day` 由 `format_epoch_ms_short_utc` 生成，日历「今天」、统计图范围、`runs_per_day` 全部用 `today_days_utc()` 的 UTC 自然日，与历史记录日期筛选、连续训练天数完全一致。副作用：UTC+8 用户凌晨（00:00–08:00）训练会归到前一 UTC 日；**不要单独把日历改成本地时区**。
- **日期工具**：`parse_ymd_days`（`"YYYY-MM-DD"` → 自 1970-01-01 连续天数）与 `civil_from_days` / `format_day_key` 严格互逆；`weekday_mon0` 以周一为 0。
- **日历配色**：`goal_cell_color(runs, goal)` —— 无训练 `BG_CARD_ALT` 灰；`0 < ratio < 1` 由 `rgb(62,66,78)` 线性插值到 `ORANGE`；`ratio >= 1` 为 `GREEN`。今天描 `BORDER_ACCENT` 青边，未来日只留暗轮廓。日期数字随底色取 `TEXT_DARK`（ratio ≥ 0.6）/ `TEXT_PRIMARY` / `TEXT_MUTED`；当日局数走独立常量 `CALENDAR_COUNT_CHIP`（`from_rgba_premultiplied(8,9,11,175)`）+ `CALENDAR_COUNT_TEXT`（`palette::CYAN`），保证四种底上亮度差均 > 95。**`Color32::from_rgba_unmultiplied` 在锁定 egui 版本里不是 const fn**。
- **每日目标局数持久化**：`AppSettings.daily_goal_runs: u32`（`#[serde(default)]`，`0` = 未设置），经 `effective_daily_goal_runs()` 回退 20 并钳制 `1..=200`，落盘 `telemetry_settings.json`。UI 改动置 `PageNavActions.daily_goal_changed`，由 `app.rs::apply_page_nav_actions` 写盘——**页面函数不直接碰设置文件**。

### 2.6 灵敏度教练与灵敏度实验室（v1.1.0）

- **页面与状态**：`SensLab` 为第 5 个一级页面；`app.rs` 只持有 `SensLabState` 与设置同步（`apply_live_sensitivity` 在设置自动读取、会话切换、页面切换时刷新 DPI/比例/基准值），全部渲染与算法在 `src/gui/sens_lab.rs`（约 3100 行）。**零新增第三方依赖**，拟合/矩阵求解全部纯 `std`。
- **快照字段**：`SensitivityMeta`（`session_meta.sensitivity`）含 `empirical_cm_per_360` / `empirical_yaw_r2` / `accel_suspected` / `mid_run_changed`（均 `#[serde(default)]`，旧 JSON 零破坏）。`main.rs::save_session_report_json` 结算前重新只读探测 `PrimaryUserSettings.json` / `weaponsettings.ini`；局初/局末 `cm/360°` 偏差 `> 0.05` 即 `mid_run_changed = true`，该局从分桶拟合剔除。
- **Yaw 回归**：`estimate_empirical_yaw_from_frames` 用 4 帧（约 8 ms）窗口聚合 1000 Hz `mouse_dx` 与 500 Hz `ΔYaw`，仅保留同号样本；`R² < 0.94` 且样本 ≥ 80 对时置 `accel_suspected`（提示 RawAccel / 指针精度干扰）。
- **比例换算**：`SensScale::ALL_SELECTABLE` 共 21 个独立游戏比例（`Valorant` / `CS2` / `Overwatch 2` / `R6` / `Strinova` / `Delta Force` / `Marvel Rivals` 等），`to_cm_per_360` / `from_cm_per_360` 双向误差 < `1e-4`。
- **分桶与拟合门禁**：`cluster_runs_into_buckets` 按物理 `cm/360°` `±0.35` 聚类，同桶 ≥ 2 局时按时间剔除最早 1 局热身，仅 `scored_runs` 参与中位数；有效档位 `< 3` 一律返回 `LowConfidenceSingleOrPair`（只给下一档试探方向，禁止宣称最优）；`≥ 3` 档在 `x = ln(cm/360°)` 空间做样本量加权二次回归（3×3 高斯消元），仅 `a > 0` 输出谷底并钳制在 `[0.88*min_cm, 1.12*max_cm]` 防外推。`pivot_fault`：同桶 `|gain(3–18°) − gain(>18°)| >= 0.12` 判手腕—手臂支点断层，UI 橙色告警。
- **双层隔离铁律**：Layer 1（应用内）可展示 `L(S)` 曲线、甜点区、置信度与分角度增益，**永不进入导出 JSON**；Layer 2（`build_objective_ai_sensitivity_packet`）只输出分档 6 维客观中位数、分角度段增益、实测 `R²`、硬件档案、当前基准 `cm/360°`、八方向最弱象限与 5 条强制因果排查指令。`test_objective_ai_packet_contains_zero_subjective_recommendations` 断言禁止出现 `FittedSweetSpot` / `optimal_cm_per_360` / `kinematic_loss` / `overall_score` 等字样。导出落盘 `<ai_coach_dir>/web_exports/sens_audit_<ts>.md` 并复制到剪贴板。
- **外部 AI Coach**：`ac_brief.py --sens-audit`（Python 3.8 兼容）按 `cm/360° ±0.35` 聚类输出纯客观对照表，跳过 `mid_run_changed` 局，同档 ≥ 2 局剔除首局热身。`assets/ai_coach_template/ac_brief.py` 为随包模板，需与工作区副本保持同步。
- **工作区脚本**：`recorder.py` 内置 `MemorySyncScheduler`（静默防抖 `120 s` + 最小间隔 `300 s` + `.sync_memory.lock` 互斥，支持 `--no-auto-sync`）；`ac_brief.py` 的 `4b` 节区分实机 3D / RawInput 回填降级 / 最近参考会话三种模式，并将偏心象限、点击前牵拉与跟靶速度增益并入第 4 节观察项。
- **AI Coach 工作区位置**：自 2026-11-29 起为 `<仓库>/output/ai coach`；`<WorkspaceRoot>\AI Coach` 已废弃，勿再修改。

### 2.7 验收门禁规范

> 最新门禁通过数与当前发布基线见根目录 [`NOW.md`](NOW.md)。

- `cargo test`：全量单测与集成测试全部通过（含手工截图生成用例的 `#[ignore]` 项）。
- `cargo build --release --bin kovaaks-telemetry` 与 `--bin dump-inspector`：**零警告**。
- `py -m py_compile ac_brief.py`（仓库模板 + `output/ai coach` 副本）退出码 `0`。
- **一键门禁（推荐）**：`pwsh -File scripts/qa_gate.ps1`（含上述全部 + QA 底座回归 + 已知缺陷探针，详见 2.10）。
- **无头渲染冒烟**：`egui::Context::default()` + `ctx.run(RawInput{screen_rect: Some(...)}, |ctx| render_xxx_page(...))`，再遍历 `FullOutput.shapes` 做几何断言；覆盖 3 种窗宽 × 中英 × 4 种范围 × 3 种指标、空历史 + 翻月 + 极端目标值、卡片定高守卫、日历配色对比度。**无头冒烟不能替代真实桌面人工复核**（Agent 仍禁止在沙盒桌面拉起真实 GUI，见 1.5）。
- **本机配置与临时产物已入 `.gitignore`**：`telemetry_settings.json`、`.workbuddy/`、`Gemini-UI-上传包/`、`/dist/`。真实会话 `output/sessions/**` 仍按 1.6 要求尽快提交归档。

### 2.8 双模回放、碰撞体三态形状与回合生命周期基线契约（Task G / I / J 汇总）

> 详细实施过程与历史门禁已归档至 `docs/archive/AGENTS_history_2026-11.md`，当前生效契约如下：

- **回放侧车（`*.replay.json`）**：在导出期对最终裁剪帧窗做一次性 `125 Hz` 确定性抽取（**严禁在 500Hz 采样期双写**）；`ReplayFrameTuple` 首字段为相对增量 `dt_ms: u16`；`moved_deltas` 采用**相对上次上报位置的零阶保持增量**（`max(|\Delta|) > 2cm` 才写入），60s 侧车体积控制在 `90–175 KB`，主报告只追加 `#[serde(default)] replay_file`（相对文件名）；>65535 ms 空洞插零阶保持桥接帧（沿用上一帧朝向与存活状态），`UidAllocator` 达 `u16::MAX` 上限返回 `None` 防止回绕。
- **碰撞体三态贯通（`0=Sphere, 1=Capsule, 2=Box`）**：采样层通过 `PSphereBody/PCubeBody/PCylBody` 指针与 `CharBoundingBox` 首字节识别写入 `BotSnapshot.collider_kind`；`CylBody` 取 `CharBoundingBox` 总半高（含球帽）；`compute_shape_normalized_radius` 对 Box 采用 Chebyshev 范数 `max(|u|,|v|)`，使 `r_norm <= 1.0` 统一代表靶面真实边界内；`UidAllocator` 按 `(actor_id, kind, R*10, H*10)` 分配版本化 UID。`1wall` 系列为 `Spheroid`（归入 `Sphere`），严禁误判为 `Box`。
- **回合真实时长与帧窗裁剪**：当 `Stats.csv` 实测墙钟时长（`Challenge Start → 末次击杀`）> 5s 且与 `.perf` 偏差 > 5s 时，`duration_sec` 改写为实测时长，原预算存入 `scenario_budget_sec`；`trim_frames_to_actual_round` 自动裁除赛前菜单预览与空倒计时；`data.rs` 对旧存档（旧 Air Pure 胶囊半高与 61s 赛前预览、旧 Tile 侧车形状）执行加载期内存自愈（不改磁盘原文件）。
- **Aimlabs 热力图稳健归一化**：靶内采用 `24×24` 原始网格非零 cell 的 `P98` 作分母，靶外独立采用 `P95 × 脱靶率`（单格驻留 `>30%` 时显示琥珀色稳健归一化提示横幅），防止极端驻留热点把其余区域压成纯白或纯黑。
- **旧侧车兼容**：catalog 全为 SPHERE 的旧侧车在 GUI 加载时按主报告 / 场景名自动升级为 BOX/CAPSULE（不改磁盘文件）；新版 `kind=0` 且 `primary_target_aspect > 0.01` 视为实测 Sphere，不被场景名覆盖。

### 2.9 AI 教练账本、复盘水位线与侧车可用性契约（2026-12-08）

- **两套口径不可互相断言**：GUI「AI 教练」页只统计 `output/sessions/` 下的遥测主 JSON（本机 134 局）；`ac_brief.py --status` 统计全源统一对局（`kovaak_csv` + `refleks` + `ac_run` + `native`，本机 1986 局）。前者显示「全部已分析」与后者报「N 局未分析」可以同时成立，**禁止用其中一个去否定另一个**。
- **`exported` 以磁盘为准，`analyzed` 是持久历史**：`load_coach_state` 加载时用 `exported_sessions/` 实际文件反向剔除账本中副本已消失的 `exported` 条目（键 / `exported_rel_path` / 纯文件名任一命中即保留）；`analyzed` **不参与对账**——存储页「清空导出与简报」只删文件、保留 `state/`，因此已分析标记不会被撤销，受影响的局也不会被「一键导出未导出」重导（`collect_unexported_and_unanalyzed` 语义是「未导出**且**未分析」）。
- **回写必须同时推进水位线**：任何把 Route 3 会话标记为已分析的路径，除写 `state/coach_state.json` 外还要推进 `.state.json` 的 `last_analyzed_ts`（`mark_analyzed_state`）。当前 `--exported` 流（`cmd_exported_brief`）已补齐该写回；`--status` / `--new` 的「未分析」判定完全依赖这条水位线，漏写会把早已复盘的对局成批误报为新局。
- **侧车不可事后重建**：`.replay.json` 自 `efa7deb`（2026-11-29 21:10）起才在导出期生成，首个文件写于 11-29 22:43；此前对局的主 JSON 不含逐帧数组，**无法补造完整回放**。导出侧仅 `L3` 复制侧车，`L1` / `L2` 不复制并清理目标目录残留侧车（`coach_export.rs` 侧车策略），因此 `exported_sessions/` 默认不含侧车属预期行为，不要当成缺陷去"修"。
- **模板双写现状**：`assets/ai_coach_template/ac_brief.py` 与 `output/ai coach/ac_brief.py` 已在 v1.3.7 同步一致；后续修改任一份须同步双写（1.7 第 6 条）并复核哈希与 `py_compile`。

### 2.10 QA 自动化测试底座契约（2026-12-09 起生效）

- **一键全量门禁**：`pwsh -File scripts/qa_gate.ps1`（静态检查 `rustfmt --check` + `py_compile` → `cargo clippy --all-targets` → `cargo test` 全量 → `py qa/sce_census.py` → 已知缺陷探针），汇总写入 `qa/last_gate_report.json`，各步原始输出在 `qa/logs/gate_*.log`。**QA 自有测试文件必须 `rustfmt` 与 `clippy` 双零告警**；业务代码既有 clippy 告警只做总数基线对比（默认 108，`-StrictClippy` 才阻断）。
- **底座资产**：`qa/bug_queue.md`（缺陷唯一登记处）、`qa/BUG_PATTERNS.md`（历史错题本）、`scripts/sync_playlist_scenarios.py`（清单解析 + `.sce` 归档 + Workshop ID 查询，**严禁写入/打印 Steam 密码**）、`tests/sce_bulk_parse_test.rs` + `qa/sce_census.py`（全清单 `.sce` 零游玩扫雷）、`tests/seed_mutation_stress_test.rs`（真实种子 + 规则变异离线对局压测机）。
- **撞出缺陷只登记不修**：命中真实业务缺陷的断言用例**不删除、不弱化**，仅加 `#[ignore = "QA-BUG-xxx：<摘要>（等待修复 Agent）"]`，复现命令 `cargo test --test <suite> <case> -- --ignored`；门禁把探针结果写入 `known_bug_probes` 且**不判定失败**。修复 Agent 修完须移除 `#[ignore]`、把 `qa/bug_queue.md` 状态改 `FIXED` 并让门禁重新全绿。
- **红线**：破坏性 / 变异测试只在内存或临时隔离目录执行，**绝不触碰 `output/sessions/` 真实对局数据**；**禁止为让测试变绿而修改业务代码或迁就断言**；门禁全程不得拉起 `kovaaks-telemetry.exe`（见 1.5）。

### 2.11 击杀因果守卫 / 光束连续性守卫 / `.sce` 几何加载契约（2026-12-10 起生效）

> 来源：QA-BUG-001 / 002 / 003 / 004 / 005 / 006 闭环修复（分支 `qa/fix-confirmed-bugs`），详细过程见 `qa/bug_queue.md` 与 `qa/BUG_PATTERNS.md`（BUG-PATTERN-16）。

- **击杀必须由射击造成**：`switching_analyzer::detect_kills` 的任何击杀（目标消失 / 血量归零 / 瞬移重生）都必须在**判定帧前 `KILL_EVIDENCE_WINDOW_MS = 250 ms`**（跨采集缺口时向前扩展到上一帧时间戳）内存在开火 / 命中 / 伤害计数器正增量或 `lmb_pressed`；计数器读数下降（换武器 / 回绕）**不算**证据。`replay_recorder` 复用同一函数，回放击杀标记口径同步。**禁止**再把「目标消失」直接当击杀。
  - **计数器证据口径必须与 `ai_coach_schema` 对齐**：仅在 `weapon_counter_valid == true` 且**同武器**（任一 `weapon_actor_id == 0` 或两者相等）时计算正增量；基线只跟随「有效读数帧」，无效帧既不产生证据也不污染基线。证据时间戳收集后必须按 `f64::total_cmp` 升序排序（`has_shot_evidence` 的 `partition_point` 依赖有序前提），窗口端点用 `(t_prev.min(t_curr) - WINDOW, t_prev.max(t_curr))` 防止乱序 / 回拨帧导致窗口反转。
- **光束判定必须保守**：`detect_beam_tracking_session` 的**三条签名统一叠加** `passes_beam_continuity_guard()`（开火跨度覆盖帧窗 ≥ 50%；超过 `max(中位 × 8, 250 ms)` 的停火间隔累计 ≤ 35%）。光束口径会清空 `shot_events` 并归零四项逐发指标，属**不可逆降级**，新增签名必须同时配「该降级的必须降级 / 不该降级的不得降级」互为约束用例。
- **`.sce` 几何加载禁止静默降级**：创意工坊根由 `find_workshop_root()` 按「目录真实存在」逐级回溯（最多 8 层，**不得**再用固定的 `parent().parent()` 推导 `steamapps`）；文件按 `std::fs::read` + `from_utf8_lossy` 读取（容忍二进制头）；顶点**必须乘头部 `MapScale=`**（只扫 `[Map Data]` 之前的头部，非法 / 非有限 / 越界 `[0.05, 100.0]` 回退 `1.0`）才能与遥测世界 cm 对齐。
  - **越界必须整块 brush 丢弃**：`parse_vec3()` 只做语法与 `is_finite()` 校验；缩放后任一顶点超出 `MAX_COORD_CM = 20_000 cm` 时由 `finalize_brush()` **丢弃整块 brush**，**严禁**逐顶点截断后用残缺顶点拼 AABB（会把 757m 高的天空盒压成 0 厚度薄片并被误标为天花板）。
- **解析状态必须可诊断且进入生产链路**：`load_scenario_map()` 单次扫盘 + 统一缓存返回 `ScenarioMapLoad { boxes, status }`；`load_scenario_map_boxes()` / `probe_scenario_map_status()` 为其薄包装（结论必然一致，不重复扫盘）。`src/gui/app.rs` 的两处回放加载入口统一走 `apply_scenario_map_to_sequence()`，把状态写入 `ReplaySequence::map_status`（`None` = 未探测 / 侧车自带几何），由回放页 `scenario_map_degradation_hint()` 显式提示。新版 JSON `[Map Data]`（`materialSets` / `objects[]`）当前**不产出几何**但必须显式报 `UnsupportedFormat`，`rotation` 三分量语义与 `mesh` 基尺寸待引擎侧确认后再实现（登记为 QA-BUG-007），**严禁**用空 `Vec` 表达失败。

---

### 2.12 历史记录页双栏壳层与右侧抽屉契约（UI 重构 A3 / 包 B3b 起生效）

- **职责边界（`src/gui/history_shell.rs`）**：壳层只读消费 `&[HistoryRunRow]` 与 `&DualPbSummary`，**禁止自行去重、读磁盘或计算第二套 PB**；所有选局 / 切项目 / 跳转统一以 `Option<HistoryShellAction>` 返回宿主原子提交（`SelectRun` / `JumpToLatestComplete` / `SwitchTab` / `ReturnToPerfCurve` / `ToggleBottomExpanded` / `SelectScenario`）。
- **右侧抽屉必须保留的交互骨架**：顶部 3 列 KPI（`全历史 PB` + `完整 PB` 副标、`平均分数`、`平均命中率`）、`全部最近（时间流）` ↔ `仅看本项目` 分段条（复用 `render_segmented_pill_bar`）、`全部来源` / `● 仅完整` / `○ 仅官方` 胶囊、搜索框（含就地清除与「重置」），以及**当前选中局就地展开的手风琴详情**。点击行**只**发出 `HistoryShellAction::SelectRun(RunId)`，严禁在抽屉内直接加载报告或改选局状态。
- **只读派生口径**：`summarize_drawer_rows` 剔除 `is_empty_run` 与非有限值后求均值，空集返回 `None`（**不得产生假零值**）；`drawer_run_metric_pairs` 对缺值指标直接省略（官方局无 TTK / 灵敏度时禁止补 0）；`drawer_capability_view` 严格转发 `RunCapabilities`，**严禁**按来源徽标猜测回放 / 3D 可用性。
- **布局红线**：KPI 三列必须等宽（`col_w = (available − 2×gap) / 3`）+ 统一「标签 / 主值 / 副标」三层 + `horizontal_top`，否则三列主值不齐；指标行使用单个 `LayoutJob` 段落，且「标签 + 数值」之间必须是 **`U+00A0` 不换行空格**（`34.6cm` / `TTK 400ms` 不得被拆行，行尾不得留悬空分隔符）；列表单次最多渲染 `DRAWER_MAX_VISIBLE_ROWS = 250` 行并以页脚显式提示。
- **窄窗折叠**：`should_dock_right_drawer(central_logical_width)` 以 `680 pt` 为界；抽屉在 `SidePanel::min_width = 276 pt` 下必须完整可读可点（`headless_narrow_drawer_stays_inside_min_panel_width` 断言内容 `max_x <= 901`），折叠态开关仍由顶部控制条 `窄窗记录列表` 承担。
- **回归守卫（勿删）**：`summarize_drawer_rows_ignores_empty_runs_and_non_finite`、`filter_drawer_rows_honours_mode_source_and_search`、`drawer_run_metric_pairs_omit_missing_values`、`drawer_capability_view_forwards_run_capabilities_without_fabrication`、`drawer_filters_active_ignores_browse_mode`、`headless_narrow_drawer_stays_inside_min_panel_width`、`headless_drawer_row_click_reports_clicked`（整块卡片必须响应点击，内层标签不得吞掉 `SelectRun` 手势）。

---

## 第三部分：当前进度与待办事项

当前开发分支状态、最新门禁基线、现场残留进程 / worktree、待清理产物与待人工实机验收清单已独立至根目录 **[NOW.md](NOW.md)**（仅在接续进度或换窗交接时按需读取）。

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
    /// 碰撞体形态：0=Sphere / 1=Capsule / 2=Box（任务包 I 追加；旧 JSON 缺省为 0）
    #[serde(default)]
    pub collider_kind: u8,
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
    #[serde(default)]
    pub raw_input_events: u64,  // 采样时刻累计收到的鼠标 WM_INPUT 事件总数
    #[serde(default)]
    pub capture_gap: bool,      // 标记存在缺帧、溢写失败或未确认暂停等采集断档
    pub lmb_pressed: bool,      // 当前帧左键按下状态
    pub shots_fired_total: u32, // 武器实例累计开火次数（ShotsFiredThisSession）
    pub shots_hit_total: u32,   // 武器实例累计命中次数（ShotsHitThisSession）
    pub damage_total: f32,      // 武器实例累计伤害（DamageDoneThisSession）
    pub active_bots_count: u8,  // 当前有效 Bot 数量（<= MAX_TRACKED_BOTS）
    pub bots: [BotSnapshot; 16],// 固定容量定长数组，零堆分配
    #[serde(default = "default_true")]
    pub weapon_counter_valid: bool, // 本帧计数器有实测读数或同一武器的短时保持值
    #[serde(default)]
    pub weapon_actor_id: u64,   // 采样时的武器实例地址，旧帧缺省为零
}

/// KovaaK's 官方 .perf 与 Stats.csv 对账汇总结构
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OfficialPerfSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pauses: Option<(usize, f64)>, // Stats.csv 提供的暂停次数与总暂停秒数
    pub perf_file_matched: bool,
    pub scenario_name: String,
    pub scenario_hash: String,
    pub timestamp_utc: String, // 标准 ISO-8601 UTC 字符串
    pub duration_sec: f64,
    /// 任务包 J 追加：Stats.csv 实际墙钟回合时长 / Fight Time；旧 JSON 缺省为 0
    #[serde(default)]
    pub csv_wall_duration_sec: f64,
    #[serde(default)]
    pub csv_fight_time_sec: f64,
    /// 任务包 J 追加：.perf 场景预算时长（原 duration_sec）；0 表示未发生改写
    #[serde(default)]
    pub scenario_budget_sec: f64,
    pub official_shots_fired: u32,
    pub official_shots_hit: u32,
    pub official_kills: u32,
    pub official_score: f32,
    #[serde(default)]
    pub csv_kill_timestamps_ms: Vec<f64>, // 相对挑战开始的击杀墙钟毫秒数（含暂停）
    #[serde(default)]
    pub wall_end_epoch_ms: Option<i64>, // 回合结束的 Unix 墙钟毫秒数
    #[serde(default)]
    pub official_kills_verified: bool, // 官方成绩明确给出了击杀数或有效击杀行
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
    /// 甩枪 / 反应漏斗 / 点击前牵拉均不适用，详见 2.3）
    #[serde(default)]
    pub is_beam_tracking_session: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_file: Option<String>, // 本局回放侧车相对文件名
}

/// 对账完整性校验
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IntegrityCheck {
    #[serde(default)]
    pub incomplete_frame_data: bool, // 逐帧覆盖或有效训练时长无法对账时为真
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
    #[serde(default)]
    pub duration_unverified: bool, // 长预算场景缺少可独立核验的实测时长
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
1. **分支隔离**：后续若有新并行任务包，须基于 `main` 创建专属功能分支并配合 `git worktree add <仓库外目录>`（详见 1.6）：
   - 严禁在主工作树内直接 `git checkout` 抢占他人分支；
   - 合并完成后及时 `git worktree remove`、`git branch -d` 并清理临时交接文档，避免仓库堆积往返记录。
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

---

## 第五部分：历史归档

以下文件只作追溯，**不作为施工依据**；如需引用，先按当前 `main` 重新核对：

| 归档文件 | 内容 |
| :--- | :--- |
| [docs/archive/AGENTS_history_2026-11.md](docs/archive/AGENTS_history_2026-11.md) | Milestone 1–4、第一阶段任务包 A–D、第二阶段 E/F/F2/G/H 的完整封板日志与旧门禁数 |
| [docs/archive/AGENTS_history_2026-12.md](docs/archive/AGENTS_history_2026-12.md) | v1.3.6 回放布局修复发布记录与 2026-12-08 AI 教练账本对账归档 |
| [docs/archive/TASK_J_ACCEPTANCE.md](docs/archive/TASK_J_ACCEPTANCE.md) | 2026-11-30 Task J 验收与真实数据实测记录 |
| [docs/archive/ai_replay_tiers_acceptance.md](docs/archive/ai_replay_tiers_acceptance.md) | 2026-12-01 AI Coach 三档高密度回放导出本地验收回执 |
| [docs/archive/task_package_I_data_pipeline.md](docs/archive/task_package_I_data_pipeline.md) | 未实施的 L1/L2/L3 数据管线方案（上游分析文档已移除，行号已漂移） |
| [docs/archive/open_source_release_checklist.md](docs/archive/open_source_release_checklist.md) | 2026-11-28 开源发布前盘点（多数项已在 v1.1.0 完成；CI 与历史瘦身仍可参考） |

> 另：`.workbuddy/memory/archive/` 收纳已完成的逐日 Agent 工作笔记（含 `2026-11-*`、`2026-12-01`、`2026-12-04`）。
