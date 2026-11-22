# KovaaK's 全维度瞄准遥测与 AI 教练数据引擎开发规范 (Route 3: External Read-Only Memory & RawInput)

## 1. 项目目标与核心约束

本项目旨在为 KovaaK's (`FPSAimTrainer-Win64-Shipping.exe`) 构建一个外部只读、零游戏帧率干扰、零视频堆积的高频瞄准遥测与特征解算引擎，输出面向 **Aimlabs 风格 Hit/Miss Accuracy Heatmap** 及 **AI 教练深度生物力学诊断** 的全维度结构化数据。

### 硬性工程约束
1. **严格只读与进程外隔离**：仅使用 Windows `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` 与 `ReadProcessMemory`。严禁写入游戏内存、严禁注入 DLL、严禁挂钩（Hook）渲染管线或修改任何游戏结果。
2. **极低存储占用（拒绝视频录屏）**：原始高频时序流（500Hz 内存采样 + 1000Hz 鼠标 RawInput）仅驻留在内存环形缓冲区（Ring Buffer，单局约 `2 MB` RAM）。每局 Challenge 结束时实时解算为 JSON/JSONL 特征包（单局 `< 50 KB`），随即清空内存缓冲。
3. **零微卡顿（Zero Micro-stutter）**：采集线程与解算线程绑定至独立 CPU 核心，500Hz 采样循环单次耗时必须 `< 50 μs`，整体 CPU 占用率 `< 1%`。
4. **版本更新自愈（UE4 反射自举）**：通过 AOB 特征码定位 `GWorld`、`GNames`、`GUObjectArray` 三大基址，启动时通过遍历 `UStruct` / `UProperty` 动态解析字段偏移，禁止在业务代码中硬编码易变偏移量。

---

## 2. 系统架构与目录结构

建议采用 **Rust**（推荐，极低延迟、内存安全、原生编译体积小）或 **C++20 / C# (.NET 8 AOT)** 实现核心采集守护进程，也可以采用 **C++/Rust 采集核心 + Python 特征分析与可视化前端** 的双层架构。

```text
kovaaks-telemetry-engine/
├── Cargo.toml / CMakeLists.txt
├── proto/
│   └── performance.proto            # KovaaK's 官方 .perf Protobuf Schema (v1)
├── src/
│   ├── main.rs                      # 进程生命周期、会话状态机与优雅退出
│   ├── process/
│   │   ├── Attach.rs                # 进程枚举、PROCESS_VM_READ 句柄管理
│   │   ├── scanner.rs               # .text 段 AOB 特征码扫描 (GWorld/GNames/GUObjectArray)
│   │   └── ue4_reflection.rs        # UE4 FName 解析、UStruct 动态偏移自举缓存
│   ├── collector/
│   │   ├── memory_sampler.rs        # 500Hz 高精度 QPC 内存快照采样器
│   │   ├── raw_input.rs             # 1000Hz WM_INPUT 鼠标原始位移与按键流监听
│   │   ├── perf_watcher.rs          # 官方 FPSAimTrainer\performances\*.perf 与 stats\*.csv 监听对账
│   │   └── ring_buffer.rs           # 无锁 SPSC 内存环形缓冲区 (容量 60,000 帧，覆盖 120s 对局)
│   ├── math/
│   │   ├── projection_3d.rs         # 3D 射线与目标局部切平面 (View-Aligned Plane) 正交投影
│   │   ├── kinematics.rs            # 角速度、角加速度、无量纲 Jerk (LDLJ)、FFT 震颤谱
│   │   └── submovement.rs           # Meyer 亚运动分解 (主拉枪 Primary Flick vs 微调 Micro-correction)
│   ├── analytics/
│   │   ├── heatmap.rs               # Hit & Miss 靶面归一化坐标与极坐标误差分布
│   │   ├── flick_analyzer.rs        # 拉枪距离、初速度峰值、过冲 (Overshoot) 与不足 (Undershoot)
│   │   ├── tracking_analyzer.rs     # 速度匹配比 (Speed Gain)、变向反应延迟 (Phase Lag)、稳态 RMSE
│   │   ├── smoothness_analyzer.rs   # 轨迹平滑度、速度变异系数 (CV)、Click 瞬间手部扰动
│   │   ├── reaction_analyzer.rs     # Spawn/Switch -> TTFM (首次移动) -> TTFS (首次开火) -> TTK 漏斗
│   │   └── switching_analyzer.rs    # 多目标切换路径直度 (Path Efficiency)、停火延迟、最近邻选择率
│   └── exporter/
│       └── ai_coach_schema.rs       # 序列化输出 AI 教练专用 JSON 报告与前端 Heatmap 数据
└── tests/
    └── synthetic_replay_test.rs     # 基于模拟 3D 轨迹的数学公式与边界条件单元测试
```

---

## 3. 核心采集管线设计 (Data Acquisition Pipeline)

### 3.1 UE4 根指针 AOB 特征码与反射偏移自举 (`ue4_reflection.rs`)

KovaaK's 可执行文件为 `FPSAimTrainer\Binaries\Win64\FPSAimTrainer-Win64-Shipping.exe`（标准 UE4.27 64-bit Shipping 构建）。

1. **三大全局基址定位**：
   - 读取主模块 `.text` 段内存镜像。
   - 使用 RIP-Relative 指令特征码扫描定位：
     - `GWorld` (`UWorld*` 全局指针)
     - `GNames` (`FNamePool` 全局名称表)
     - `GUObjectArray` (`FUObjectArray` 全局对象表)
2. **动态反射偏移缓存表 (`OffsetRegistry`)**：
   在进程连接成功时，遍历 `GUObjectArray` 查找对应 `UStruct` / `UClass`，读取其属性链表（`ChildProperties` / `FField` 或 `Children` / `UProperty`）中的 `Offset_Internal`，构建如下运行时偏移字典（若某字段在特定场景 Blueprint 中命名不同，通过继承链向上匹配）：
   - `UWorld`: `PersistentLevel`, `OwningGameInstance`, `GameState`
   - `UGameInstance`: `LocalPlayers` (`TArray<ULocalPlayer*>`)
   - `ULocalPlayer`: `PlayerController`
   - `APlayerController`: `PlayerCameraManager`, `AcknowledgedPawn`, `ControlRotation` (`FRotator: Pitch, Yaw, Roll`)
   - `APlayerCameraManager`: `CameraCachePrivate` (`POV.Location`, `POV.Rotation`, `POV.FOV`)
   - `AActor` / `APawn` (Player & Bot Actors):
     - `RootComponent` (`USceneComponent*`) -> `RelativeLocation`, `ComponentVelocity`, `ComponentToWorld`
     - 碰撞体组件 (`UCapsuleComponent` / `USphereComponent` / `UBoxComponent`): `CapsuleRadius`, `CapsuleHalfHeight`, `SphereRadius`, `BoxExtent`
     - 目标状态与生命值字段：通过反射扫描 Bot Actor 类中包含 `Health` / `MaxHealth` / `bIsDead` / `bHidden` 的属性偏移。
     - 武器与统计计数：扫描 Player Pawn 或 GameState 中与当前 Challenge 相关的 `ShotsFired`, `ShotsHit`, `DamageDone`, `ChallengeTime` 字段偏移。

> **兜底机制（Fallback）**：为防止部分 Blueprint 动态属性难以首次枚举，开发阶段必须提供一个独立的 CLI 诊断子命令 `kovaaks-telemetry dump-sdk`，用于在本地打印当前游戏版本的 `APlayerController` 与 `BotCharacter` 完整属性树与偏移，生成本地缓存配置文件 `offsets_cache.json`。

### 3.2 500Hz 内存采样与 1000Hz RawInput 时间轴对齐

1. **统一时钟源**：全系统统一使用 Windows `QueryPerformanceCounter (QPC)` 转换为自对局开始以来的双精度毫秒时间戳 $t_{ms}$（精度 `< 0.001 ms`）。
2. **1000Hz RawInput 线程 (`raw_input.rs`)**：
   - 创建隐藏消息窗口，调用 `RegisterRawInputDevices` 注册鼠标设备（`HID_USAGE_PAGE_GENERIC`, `HID_USAGE_GENERIC_MOUSE`，启用 `RIDEV_INPUTSINK`）。
   - 每次收到 `WM_INPUT`，立即打上 QPC 时间戳，记录原始位移计数 `(dx_counts, dy_counts)` 与按键状态标志位（`RI_MOUSE_LEFT_BUTTON_DOWN` / `UP`），推入鼠标事件环形队列。
3. **500Hz 内存快照线程 (`memory_sampler.rs`)**：
   - 使用高精度可等待定时器（`CreateWaitableTimerExW` with `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`）驱动 `2.0 ms`（500Hz）采样周期。
   - **仅在 Challenge 激活状态下高频采样**：平时以 `2Hz` 低频检查玩家是否处于有效对局中；一旦检测到对局开始（倒计时结束或 `ChallengeTime > 0`），自动切换到 `500Hz` 采样。
   - 单次 Tick 组装 `WorldFrameSnapshot`（固定大小结构体，无堆内存分配）：
     ```rust
     pub struct BotSnapshot {
         pub actor_id: u64,          // Actor 内存地址或 InternalIndex 作为唯一 ID
         pub pos: [f32; 3],          // 世界坐标 (X, Y, Z) 单位: cm (UE4 标准单位)
         pub vel: [f32; 3],          // 世界速度矢量 (Vx, Vy, Vz) 单位: cm/s
         pub radius: f32,            // 碰撞体水平半径 R (cm)
         pub half_height: f32,       // 碰撞体垂直半高 H (cm，球体则 H = R)
         pub health: f32,            // 当前生命值
         pub max_health: f32,        // 最大生命值
     }

     pub struct WorldFrameSnapshot {
         pub timestamp_ms: f64,      // 相对对局开始的 QPC 毫秒数
         pub cam_pos: [f32; 3],      // 玩家相机世界坐标 (X, Y, Z)
         pub cam_rot: [f32; 3],      // 玩家视角 (Pitch, Yaw, Roll) 单位: 度 (Degrees)
         pub cam_fov: f32,           // 当前水平 FOV
         pub mouse_dx: i32,          // 本 2ms 窗口内累计 RawInput X counts
         pub mouse_dy: i32,          // 本 2ms 窗口内累计 RawInput Y counts
         pub lmb_pressed: bool,      // 当前左键是否按下
         pub shots_fired_total: u32, // 内存累计开火次数
         pub shots_hit_total: u32,   // 内存累计命中次数
         pub damage_total: f32,      // 内存累计造成伤害
         pub active_bots_count: u8,  // 当前场上存活目标数 (上限 16)
         pub bots: [BotSnapshot; 16],// 存活目标快照数组
     }
     ```

### 3.3 官方 `.perf` 与 `Stats.csv` 终局对账器 (`perf_watcher.rs`)

- 使用 `notify` (Windows `ReadDirectoryChangesW`) 监听 `<SteamInstall>\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances\` 目录。
- 当对局结束、新 `.perf` 文件落盘时，立即用官方 `performance.proto` 解析：
  - 提取 `scenario_name`、`scenario_hash`、`challenge_start_utc`、`ChallengeProfileSnapshot`（场景配置快照，包含 `time_limit`、`added_bots`、`map_scale`、`timescale`）。
  - 提取官方统计的 `shots_fired`、`shots_hit`、`shots_missed`、`overshots`、`kills`、`score` 总和，与内存采样器的累计值做一致性校验（校验率写入输出 JSON 的 `integrity_check` 字段）。

---

## 4. 六大核心维度与扩展指标的数学算法规范

所有三维坐标系遵循 **Unreal Engine 4 左手坐标系**：`+X` 向前（Forward），`+Y` 向右（Right），`+Z` 向上（Up）；`Pitch` 向上为正，`Yaw` 顺时针（向右）为正。

由视角 $(\text{Pitch } \alpha, \text{Yaw } \beta)$ 计算玩家视线单位向量 $\vec{u}_{aim}$：
$$\vec{u}_{aim} = \begin{bmatrix} \cos\alpha \cos\beta \\ \cos\alpha \sin\beta \\ \sin\alpha \end{bmatrix}$$

### 4.1 维度一：Hit & Miss Accuracy Heatmap（3D 射线到目标局部切平面投影）

**触发条件**：当第 $k$ 帧满足 `shots_fired_total[k] > shots_fired_total[k - 1]`（或单发模式下检测到有效开火事件）时，记录一次射击事件。
- **是否命中 (`is_hit`)**：若 `shots_hit_total[k] > shots_hit_total[k - 1]`（对于非即时命中弹道武器，允许向后检索 `50 ms` 窗口内的 `shots_hit_total` 增量），则 `is_hit = true`，否则 `is_hit = false`。
- **防击杀瞬间消失回溯**：若开火当帧目标恰好被击杀并从数组中移除或重置坐标，取 **$k - 1$ 帧（`2 ms` 前）** 的 `bots` 列表进行空间投影。
- **锁定当前意图目标 $B^*$**：
  对所有存活目标 $B_i$，计算相机到目标中心的向量 $\vec{D}_i = \vec{T}_i - \vec{P}_{cam}$、距离 $d_i = \|\vec{D}_i\|$ 及视线夹角：
  $$\theta_i = \arccos\left( \text{clamp}\left(\frac{\vec{u}_{aim} \cdot \vec{D}_i}{d_i}, -1.0, 1.0\right) \right)$$
  选取 $\theta_i$ 最小的目标作为本次射击的意图目标 $B^*$（若存在多个角度相近目标，优先选择过去 `50 ms` 内视线角速度方向正在逼近的目标）。
- **构建目标局部视图正交切平面（View-Aligned Target Plane）**：
  - 目标中心视线方向单位法向量：$\vec{n} = \frac{\vec{T}^* - \vec{P}_{cam}}{\|\vec{T}^* - \vec{P}_{cam}\|}$
  - 世界垂直向上向量：$\vec{W}_{up} = [0, 0, 1]^T$
  - 目标平面水平右向量：$\vec{e}_x = \frac{\vec{W}_{up} \times \vec{n}}{\|\vec{W}_{up} \times \vec{n}\|}$（注意左手系叉乘方向，确保 $\vec{e}_x$ 指向屏幕右侧）
  - 目标平面垂直上向量：$\vec{e}_y = \vec{n} \times \vec{e}_x$
- **计算射线交点与归一化靶面坐标 $(u_{norm}, v_{norm})$**：
  视线射线 $\vec{R}(s) = \vec{P}_{cam} + s \vec{u}_{aim}$ 与过点 $\vec{T}^*$ 且法向量为 $\vec{n}$ 的切平面求交（当 $\vec{u}_{aim} \cdot \vec{n} > 0$）：
  $$s = \frac{(\vec{T}^* - \vec{P}_{cam}) \cdot \vec{n}}{\vec{u}_{aim} \cdot \vec{n}}, \quad \vec{I} = \vec{P}_{cam} + s \vec{u}_{aim}$$
  计算交点相对于目标中心的三维偏移矢量 $\vec{\Delta} = \vec{I} - \vec{T}^*$，投影到局部正交基并按目标碰撞体半径 $R^*$、半高 $H^*$ 归一化：
  $$u_{norm} = \frac{\vec{\Delta} \cdot \vec{e}_x}{R^*}, \quad v_{norm} = \frac{\vec{\Delta} \cdot \vec{e}_y}{H^*}$$
  - **物理意义**：
    - $(0, 0)$ 为目标绝对几何中心。
    - $u_{norm} < 0$ 为偏左，$u_{norm} > 0$ 为偏右；$v_{norm} > 0$ 为偏上（爆头线方向），$v_{norm} < 0$ 为偏下。
    - 归一化径向距离 $r_{norm} = \sqrt{u_{norm}^2 + v_{norm}^2}$。对于球体目标，$r_{norm} \le 1.0$ 落在靶面内，$r_{norm} > 1.0$ 为靶外 Miss（例如 $r_{norm} = 1.65$ 代表脱靶距离为 0.65 个目标半径）。
    - 同时记录**真实角度误差** $(\Delta \text{Yaw}_{deg}, \Delta \text{Pitch}_{deg})$。

### 4.2 维度二：Flick Analysis（拉枪动力学、过冲 Overshoot 与不足 Undershoot）

针对每次目标转移（从时间起点 $t_{0}$：上一目标被击杀或新目标生成，到时间终点 $t_{shot}$：对该目标开出第一枪）：
1. **初始拉枪角距离**：$\Theta_{init} = \theta^*(t_0)$（单位：度 `deg`），以及拉枪主方向单位向量 $\vec{d}_{flick}$（在视角 `(Yaw, Pitch)` 平面上从 $\text{Rot}(t_0)$ 指向目标 $\text{Rot}_{target}(t_0)$ 的单位向量）。
2. **Meyer 亚运动分割（Primary Flick vs Micro-Correction）**：
   - 计算每一帧的视线合成角速度 $\omega(t) = \sqrt{\dot{\text{Yaw}}(t)^2 \cos^2(\text{Pitch}) + \dot{\text{Pitch}}(t)^2}$（单位：`deg/s`），使用 5 点 Savitzky-Golay 滤波器平滑微分噪声。
   - 在 $[t_0, t_{shot}]$ 内找到峰值角速度 $\omega_{peak}$ 及其时刻 $t_{peak}$。
   - **主拉枪结束拐点 $t_{primary\_end}$**：在 $t > t_{peak}$ 后，首个满足以下任一条件的时刻：
     - 角速度下降至峰值以下阈值：$\omega(t) < \max(0.08 \cdot \omega_{peak}, 15.0\text{ deg/s})$；
     - 或运动方向发生反转（当前速度矢量与主拉枪方向 $\vec{d}_{flick}$ 的点积 `< 0`）。
3. **过冲（Overshoot）与不足（Undershoot）量化**：
   - 计算 $t_{primary\_end}$ 时刻在主拉枪轴向上的投影落点比例（Landing Ratio）：
     $$\eta_{land} = \frac{(\text{Rot}(t_{primary\_end}) - \text{Rot}(t_0)) \cdot \vec{d}_{flick}}{\Theta_{init}}$$
   - **分类判定**：
     - $\eta_{land} > 1.05$（且超出的绝对角度大于目标视角半径 $\theta_{radius}$）：标记为 **`OVERSHOOT`（拉枪过冲）**，记录过冲角 $\theta_{overshoot} = (\eta_{land} - 1.0)\Theta_{init}$ 及随后的**回拉修正耗时** $t_{correction} = t_{shot} - t_{primary\_end}$。
     - $\eta_{land} < 0.92$（且欠缺的绝对角度大于目标视角半径 $\theta_{radius}$）：标记为 **`UNDERSHOOT`（拉枪不足）**，记录欠缺角 $\theta_{undershoot} = (1.0 - \eta_{land})\Theta_{init}$ 及**二次补拉耗时**。
     - $0.92 \le \eta_{land} \le 1.05$：标记为 **`ON_TARGET_INITIAL`（一步到位）**。

### 4.3 维度三：Tracking Analysis（速度匹配比、变向延迟与相位差）

在持续跟枪期间（或任意目标存活超过 `300 ms` 的连续追踪段）：
1. **目标视线角速度 $\vec{\omega}_{target}(t)$ 与准星角速度 $\vec{\omega}_{aim}(t)$**：
   - 由目标相对位置 $\vec{D}(t) = \vec{T}(t) - \vec{P}_{cam}(t)$ 与相对速度 $\vec{V}_{rel}(t) = \vec{V}_{bot}(t) - \vec{V}_{cam}(t)$ 计算目标在球面坐标下的理论角速度：
     $$\vec{\omega}_{target}(t) = \frac{\vec{D}(t) \times \vec{V}_{rel}(t)}{\|\vec{D}(t)\|^2} \cdot \frac{180}{\pi}$$
2. **速度匹配增益（Velocity Gain / Speed Ratio）**：
   - 在目标速度 $\|\vec{\omega}_{target}(t)\| > 5\text{ deg/s}$ 且非变向瞬间的稳态窗口内：
     $$\text{Gain}(t) = \frac{\vec{\omega}_{aim}(t) \cdot \vec{\omega}_{target}(t)}{\|\vec{\omega}_{target}(t)\|^2}$$
   - 统计均值与分位数：`Gain < 0.90` 表示**跟枪滞后（Under-tracking / Trailing）**；`Gain > 1.10` 表示**预判过头（Over-tracking / Leading）**。
3. **变向反应延迟（Direction Reversal Latency / Phase Lag）**：
   - 自动检测目标水平速度 $V_{y\_local}(t)$ 发生符号翻转（Strafe 左变右或右变左）的时刻 $t_{bot\_rev}$。
   - 在 $[t_{bot\_rev}, t_{bot\_rev} + 450\text{ ms}]$ 窗口内，搜索玩家准星水平角速度 $\omega_{aim, yaw}(t)$ 首次跨越零点并转向新方向的时刻 $t_{aim\_rev}$。
   - 变向反应延迟 $\Delta t_{reversal} = t_{aim\_rev} - t_{bot\_rev}$（正常人类范围 `140 ms ~ 280 ms`），并记录变向期间的最大脱靶角峰值（Reversal Overshoot Peak）。

### 4.4 维度四：Smoothness & Click Disturbance（平滑度、抖动频谱与点击肌肉干扰）

1. **无量纲对数加加速度（Log Dimensionless Jerk, LDLJ）**：
   对每次拉枪或每段 `1.0 s` 的连续跟枪窗口 $[t_1, t_2]$，设持续时间 $T = t_2 - t_1$，峰值角速度 $\omega_{peak}$：
   $$\text{LDLJ} = -\ln \left( \frac{T^3}{\omega_{peak}^2} \int_{t_1}^{t_2} \left\| \frac{d^2\vec{\omega}_{aim}(t)}{dt^2} \right\|^2 dt \right)$$
   （值越接近 0 越平滑；负值绝对值越大，说明加减速越生硬、手部抖动越剧烈）。
2. **高频生理震颤功率比（8–20 Hz Tremor Ratio）**：
   对 500Hz 采样的角速度序列做去趋势（Detrend）与汉宁窗 FFT：
   - 低频有效追踪频段：$0 \sim 5\text{ Hz}$（目标运动主频）
   - 高频肌肉震颤/摩擦力跳帧频段：$8 \sim 25\text{ Hz}$
   - 计算功率比 $R_{tremor} = \frac{\sum_{f=8}^{25} P(f)}{\sum_{f=0.5}^{25} P(f)}$。若 $R_{tremor} > 0.18$，提示握鼠过紧（Death-grip）或手腕悬空微颤。
3. **点击瞬间手部肌肉扰动（Click-Induced Disturbance）**：
   对比每次左键按下瞬间 $t_{click}$ 前 `16 ms`（8 个采样点）与前 `60~30 ms` 的准星速度矢量偏差：
   - 计算点击前最后 `12 ms` 内产生的额外偏移角 $(\delta u_{click}, \delta v_{click})$。如果玩家在开火前 `12 ms` 准星原本在靶内，却因按下左键产生 `> 0.15 R` 的固定方向滑移导致 Miss，将其标记为 `CLICK_TENSION_MISS`。

### 4.5 维度五：Reaction Time 四段式拆解漏斗

对每一个新激活或新切换的目标，构建从感知到击杀的四段式耗时拆解（单位：`ms`）：
1. **$t_{stimulus}$**：目标生成（Spawn）或上一目标死亡（Kill）的精确时刻。
2. **视觉确认与启动耗时（TTFM, Time to First Movement）**：$t_{move} - t_{stimulus}$，其中 $t_{move}$ 为准星开始以 `> 20 deg/s` 且朝向新目标方向（夹角 `< 45°`）移动的时刻。
3. **主拉枪耗时（Primary Flick Duration）**：$t_{primary\_end} - t_{move}$。
4. **微调与瞄准确认耗时（Micro-Adjustment & Verification Time）**：$t_{enter\_target} - t_{primary\_end}$，其中 $t_{enter\_target}$ 为准星最后一次进入目标碰撞边界（$r_{norm} \le 1.0$）的时刻。
5. **扣扳机延迟（Trigger Confirmation Delay）**：$t_{shot} - t_{enter\_target}$（准星已经到位后，大脑确认并按下左键所花的犹豫时间）。

### 4.6 维度六：Target Switching & 8-Directional Polar Matrix（切换效率与八方向各向异性）

1. **停火/转移迟滞（Overkill / Switch Hesitation）**：目标 A 生命值归零时刻 $t_{kill\_A}$ 到玩家停止对 A 开火并启动向 B 移动的时间差。
2. **路径直度效率（Path Straightness Index）**：
   $$\eta_{path} = \frac{\Theta_{straight}(A \to B)}{\int_{t_{kill\_A}}^{t_{hit\_B}} \|\vec{\omega}_{aim}(t)\| dt} \in (0, 1]$$
3. **最近邻目标选择最优率（Nearest-Neighbor Routing Score）**：在 $t_{kill\_A}$ 时刻，若玩家选择的下一个目标 $B$ 恰好是场上所有存活目标中离当前准星角距离第 1 近的目标，记 `1.0`；第 2 近记 `0.5`；更远记 `0.0`，求整局均值。
4. **八方向极坐标性能矩阵（8-Directional Anisotropy Matrix）**：
   按拉枪方向角 $\psi = \text{atan2}(\Delta \text{Pitch}, \Delta \text{Yaw}) \in (-180^\circ, 180^\circ]$ 划分为 8 个 $45^\circ$ 扇区（`E, NE, N, NW, W, SW, S, SE`），分别聚合每个方向的：样本数、命中率、平均拉枪角速度、Overshoot 率、Undershoot 率、路径直度 $\eta_{path}$ 与 LDLJ 平滑度。

---

## 5. AI 教练输出数据格式规范 (JSON Schema)

每局结束后，在本地 `output/sessions/<YYYY-MM-DD>/<ScenarioName>_<Timestamp>.json` 生成如下结构化 JSON 文件（单文件严格控制在 `15 KB ~ 45 KB`，可直接喂给 LLM / AI 教练进行诊断）：

```json
{
  "schema_version": "1.0.0",
  "session_meta": {
    "scenario_name": "1wall 6targets small",
    "scenario_hash": "a8f9d2c1e4b5...",
    "timestamp_utc": "2026-11-21T22:30:00Z",
    "duration_sec": 60.0,
    "sampling_rate_hz": 500,
    "raw_input_rate_hz": 1000,
    "fov_horizontal": 103.0,
    "integrity_check": {
      "perf_file_matched": true,
      "official_shots_fired": 142,
      "telemetry_shots_fired": 142,
      "official_shots_hit": 128,
      "telemetry_shots_hit": 128,
      "official_score": 1280.0
    }
  },
  "overall_summary": {
    "accuracy_pct": 90.14,
    "kills_total": 128,
    "avg_ttk_ms": 468.5,
    "median_ttk_ms": 452.0,
    "p90_ttk_ms": 590.2
  },
  "accuracy_heatmap": {
    "coordinate_system": "target_centric_normalized_radius_1",
    "hit_centroid": { "u": 0.04, "v": -0.11 },
    "miss_centroid": { "u": 0.28, "v": -0.35 },
    "spread_std": { "u_std": 0.42, "v_std": 0.48 },
    "quadrant_distribution_pct": {
      "top_right": 21.1,
      "top_left": 18.3,
      "bottom_left": 26.8,
      "bottom_right": 33.8
    },
    "radial_zone_pct": {
      "bullseye_0_to_0.33": 28.1,
      "inner_ring_0.33_to_0.66": 41.5,
      "outer_edge_0.66_to_1.0": 20.5,
      "near_miss_1.0_to_1.5": 7.1,
      "far_miss_gt_1.5": 2.8
    },
    "miss_direction_rose_deg": {
      "E_0": 14.2, "NE_45": 7.1, "N_90": 7.1, "NW_135": 0.0,
      "W_180": 14.2, "SW_225": 21.4, "S_270": 14.2, "SE_315": 21.8
    }
  },
  "flick_kinetics": {
    "total_flicks_analyzed": 142,
    "avg_flick_angle_deg": 14.8,
    "avg_peak_angular_velocity_deg_s": 215.4,
    "initial_landing_classification_pct": {
      "on_target_initial": 61.3,
      "overshoot": 24.6,
      "undershoot": 14.1
    },
    "avg_overshoot_magnitude_deg": 1.85,
    "avg_undershoot_magnitude_deg": 1.42,
    "avg_micro_correction_duration_ms": 112.4
  },
  "reaction_time_funnel_ms": {
    "ttfm_visual_confirmation_avg": 158.2,
    "primary_flick_transit_avg": 142.6,
    "micro_correction_avg": 112.4,
    "trigger_confirmation_delay_avg": 55.3,
    "total_ttfs_avg": 468.5
  },
  "tracking_analysis": {
    "applicable": false,
    "velocity_gain_mean": null,
    "velocity_gain_p25_p75": null,
    "reversal_reaction_latency_ms_avg": null,
    "steady_state_rmse_deg": null,
    "time_on_target_pct": null
  },
  "smoothness_and_mechanics": {
    "log_dimensionless_jerk_avg": -6.82,
    "velocity_cv_steady": 0.14,
    "high_freq_tremor_8_25hz_power_ratio": 0.09,
    "click_disturbance": {
      "avg_pre_click_12ms_drift_norm": 0.08,
      "click_tension_induced_misses_count": 4,
      "dominant_pull_direction": "bottom_right"
    }
  },
  "target_switching": {
    "avg_path_efficiency_ratio": 0.914,
    "avg_overkill_stop_delay_ms": 18.5,
    "nearest_neighbor_selection_optimality_pct": 88.7
  },
  "directional_anisotropy_8way": {
    "E":  { "count": 22, "acc_pct": 86.4, "overshoot_pct": 31.8, "undershoot_pct": 9.1,  "avg_peak_vel": 228.0, "path_eff": 0.93 },
    "NE": { "count": 16, "acc_pct": 87.5, "overshoot_pct": 25.0, "undershoot_pct": 18.7, "avg_peak_vel": 198.5, "path_eff": 0.88 },
    "N":  { "count": 14, "acc_pct": 92.8, "overshoot_pct": 14.2, "undershoot_pct": 21.4, "avg_peak_vel": 182.0, "path_eff": 0.90 },
    "NW": { "count": 15, "acc_pct": 93.3, "overshoot_pct": 13.3, "undershoot_pct": 13.3, "avg_peak_vel": 195.2, "path_eff": 0.89 },
    "W":  { "count": 24, "acc_pct": 91.6, "overshoot_pct": 29.1, "undershoot_pct": 8.3,  "avg_peak_vel": 234.1, "path_eff": 0.94 },
    "SW": { "count": 18, "acc_pct": 88.8, "overshoot_pct": 22.2, "undershoot_pct": 16.6, "avg_peak_vel": 205.0, "path_eff": 0.91 },
    "S":  { "count": 15, "acc_pct": 93.3, "overshoot_pct": 20.0, "undershoot_pct": 13.3, "avg_peak_vel": 190.4, "path_eff": 0.92 },
    "SE": { "count": 18, "acc_pct": 88.8, "overshoot_pct": 33.3, "undershoot_pct": 11.1, "avg_peak_vel": 212.8, "path_eff": 0.91 }
  },
  "intra_run_fatigue_segments": [
    { "window_sec": "0-20",  "acc_pct": 93.5, "avg_ttk_ms": 448.0, "ldlj": -6.55, "ttfm_ms": 151.0 },
    { "window_sec": "20-40", "acc_pct": 90.2, "avg_ttk_ms": 465.2, "ldlj": -6.80, "ttfm_ms": 158.5 },
    { "window_sec": "40-60", "acc_pct": 86.7, "avg_ttk_ms": 492.3, "ldlj": -7.11, "ttfm_ms": 165.1 }
  ],
  "shot_events": [
    {
      "shot_id": 1,
      "t_ms": 512.4,
      "is_hit": true,
      "u_norm": 0.12,
      "v_norm": -0.08,
      "r_norm": 0.144,
      "target_dist_cm": 1850.0,
      "target_radius_cm": 35.0,
      "flick_angle_deg": 12.4,
      "direction_sector": "E",
      "ttfm_ms": 152.0,
      "primary_flick_ms": 138.0,
      "micro_corr_ms": 94.0,
      "trigger_delay_ms": 48.0,
      "landing_type": "ON_TARGET_INITIAL",
      "landing_ratio": 0.98,
      "path_eff": 0.94,
      "pre_click_drift_norm": 0.04
    }
  ]
}
```

---

## 6. 本地 Agent 分步实施计划 (4 Milestones)

请本地 Agent 严格按照以下 4 个阶段递进实现与验证，每完成一个阶段运行对应的验证命令后再进入下一阶段：

### Milestone 1：UE4 进程附加、AOB 特征码扫描与反射自举 CLI (Day 1)
1. **任务**：
   - 实现 `process/attach.rs`（寻找 `FPSAimTrainer-Win64-Shipping.exe`，获取只读句柄与主模块基址/大小）。
   - 实现 `process/scanner.rs` 与 `process/ue4_reflection.rs`：定位 `GWorld`, `GNames`, `GUObjectArray`，实现 `FName` 字符串还原与 `UStruct` 属性偏移遍历。
   - 编写 CLI 命令 `cargo run --bin dump-inspector`。
2. **验收标准 (Acceptance Criteria)**：
   - 打开 KovaaK's 进入任意场景（如 `1wall 6targets small`），运行 `dump-inspector`。
   - 终端能够以 `10Hz` 实时打印出：当前玩家的 `(Pitch, Yaw)`、相机坐标 `(X, Y, Z)`、累计开火数 `ShotsFired`、累计命中数 `ShotsHit`，以及场上所有存活 Bot 的坐标 `(X, Y, Z)` 和碰撞半径 `Radius`。
   - 移动鼠标或开火时，终端数值实时准确变化，且游戏无任何掉帧或崩溃。

### Milestone 2：500Hz 采样环 + 1000Hz RawInput + 官方 `.perf` 对账器 (Day 2)
1. **任务**：
   - 引入官方 `performance.proto`，实现 `perf_watcher.rs` 监听 `FPSAimTrainer\performances\` 目录。
   - 实现 `raw_input.rs` 后台消息线程与 `memory_sampler.rs` 的 500Hz 高精度定时采样，写入 `ring_buffer.rs`。
   - 实现对局状态机（`Idle` -> `InChallenge` -> `Completed & Exporting`）。
2. **验收标准 (Acceptance Criteria)**：
   - 完整打完一局 60 秒 Challenge，程序自动捕获约 `30,000` 帧快照并在对局结束瞬间匹配新生成的 `.perf` 文件。
   - 内存采样捕获的总开火数、总命中数与 `.perf` 文件中的官方计数 **误差为 0**。
   - 采样期间使用性能计数器验证采样间隔抖动（Jitter `< 0.3 ms`），进程 CPU 占用率 `< 1%`。

### Milestone 3：3D 靶面投影与六大维度特征解算引擎 (Day 3)
1. **任务**：
   - 实现 `math/projection_3d.rs`：完成 3D 射线与目标局部正交切平面求交，输出每次射击的 `(u_norm, v_norm, r_norm)`。
   - 实现 `analytics/` 下的六大分析模块（Hit/Miss Heatmap、Meyer 亚运动 Flick 过冲/不足分解、Tracking 速度增益与变向延迟、LDLJ 平滑度与 FFT 震颤谱、Reaction Time 四段漏斗、Target Switching 与八方向矩阵）。
   - 编写 `tests/synthetic_replay_test.rs`，用合成的已知数学轨迹（如标准的 15° 拉枪过冲 2°、标准的正弦波跟枪滞后 180ms）验证公式输出精度。
2. **验收标准 (Acceptance Criteria)**：
   - 单元测试 100% 通过。
   - 实际打一局故意全部打在目标左侧边缘（Hit）和左侧靶外（Miss），生成的 JSON 中 `u_norm` 均稳定分布在 `[-1.5, -0.7]` 区间。

### Milestone 4：AI 教练 JSON 导出与轻量可视化看板 (Day 4)
1. **任务**：
   - 实现 `exporter/ai_coach_schema.rs`，对局结束 `50 ms` 内输出符合第 5 节规范的完整 JSON 文件，并释放内存环形缓冲区。
   - 构建轻量本地 Web 或桌面视图（基于生成的 JSON 文件），渲染：
     1. **Aimlabs 风格双层靶面热力图**（内圈 $r \le 1.0$ 显示命中核密度分布，外圈 $1.0 < r \le 3.0$ 显示未命中方向与距离散点）。
     2. **八方向极坐标雷达图**（展示 8 个方向的过冲率、命中率与拉枪初速度）。
     3. **TTK 四段式反应漏斗条形图**（`TTFM` vs `Primary Flick` vs `Micro-Correction` vs `Trigger Delay`）。
     4. **一键复制 AI 教练 Prompt + JSON 按钮**。
2. **验收标准 (Acceptance Criteria)**：
   - 连续游玩 20 局，内存占用平稳无泄漏（峰值 `< 30 MB`），生成的 20 个 JSON 文件总大小 `< 1 MB`。
