# KovaaK's Route 3 遥测与 AI Coach 分析引擎

基于 **只读外部内存采样（500Hz）+ RawInput 原生鼠标增量（1000Hz）** 的 KovaaK's（`FPSAimTrainer-Win64-Shipping.exe`）3D 靶面空间投影与瞄准生物力学桌面遥测软件（`eframe` / `egui`）。

> **多 Agent / 跨 Harness 开发者入口**：请先阅读 [AGENTS.md](AGENTS.md) 与 [docs/multi_agent_handoff.md](docs/multi_agent_handoff.md)，完整原始设计规格书见 [docs/kovaaks_route3_ai_coach_telemetry_spec.md](docs/kovaaks_route3_ai_coach_telemetry_spec.md)。

---

## 核心特性

- **严格只读进程探针（Layer 1）**：基于 `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` 与 `ReadProcessMemory` 对 UE4.26（`++UE4+Release-4.26`）执行 AOB 特征扫描与 `FNamePool` / `GUObjectArray` / `FField` 运行时反射，偏移缓存至 `offsets_cache.json`。
- **500Hz 双源采集与 `.perf` 对账（Layer 2）**：高精度定时器 `CreateWaitableTimerExW(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)` + `QpcClock` 驱动 `60,000` 帧环形缓冲，与 `1000Hz` `RIDEV_INPUTSINK` 鼠标累加器及 KovaaK's 原生 `*.perf` / `Stats.csv` 自动对账导出。
- **3D 靶面投影与 6 维度运动学解算（Layer 3）**：支持靶心归一化落点投影（`view_aligned_target_plane_normalized_uv`）、击杀 `k-1` 帧回溯、Yaw `±180°` 解卷绕、5 点 Savitzky-Golay 滤波、`LDLJ` 平滑度、8–25Hz FFT 震颤功率谱及 Meyer 子运动分割。
- **原生 7-Tab 桌面 GUI（Layer 5）**：6 个分析 Tab + AI Coach 简报与画像面板，覆盖 1. 靶面空间热力图、2. 8 向极坐标矩阵、3. 反应时间与 Fitts's Law、4. 切靶/力学平滑/疲劳分段、5. 单局时间轴检视、6. 跨局进阶趋势。支持 `InChallenge` 自适应低功耗休眠与 `Local\KovaaksRoute3TelemetryMutex` 单实例保护。

---

## 快速构建与测试（Windows GNU 工具链）

本机使用 `x86_64-pc-windows-gnu`（`rustc 1.100.0`），请勿随意执行 `cargo update` 破坏 `Cargo.lock` 中对 `dlltool.exe` 兼容版本的锁定：

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

# 1. 构建主应用（GUI + 后台遥测守护进程）
cargo build --release --bin kovaaks-telemetry

# 2. 构建控制台诊断与反射基准工具
cargo build --release --bin dump-inspector

# 3. 运行全量测试（当前基线 58 passed; 0 failed）
cargo test
```

### 常用实机命令

```powershell
# 启动桌面遥测程序（或配合 Steam 启动参数由 AI Coach recorder.py 自动拉起）
.\target\release\kovaaks-telemetry.exe

# 对运行中的 KovaaK's 执行单次反射导出或 1.0s 500Hz 采样基准测试
.\target\release\dump-inspector.exe --dump-sdk
.\target\release\dump-inspector.exe --once
```

---

## 目录导航

| 目录 / 文件 | 说明 |
| :--- | :--- |
| `src/process/` | UE4 进程挂载、AOB 扫描、`FNamePool` / `FField` 反射解析 |
| `src/collector/` | 1000Hz RawInput、500Hz 内存采样、`60,000` 帧环形缓冲、`.perf` 解析 |
| `src/math/` & `src/analytics/` | 3D 视射线-靶面投影、运动学解算、6 维度训练评估器 |
| `src/exporter/` | `AiCoachSessionReport` 标准化 JSON 导出引擎 |
| `src/gui/` | `eframe 0.28` (`glow`) 7-Tab 原生桌面可视化界面（含 AI Coach 面板） |
| `src/bin/dump_inspector.rs` | 独立 CLI 探针与读取延迟基准诊断工具 |
| `tests/synthetic_replay_test.rs` | 合成轨迹投影、Flick 过冲与正弦追踪单元测试 |
| `AGENTS.md` / `docs/multi_agent_handoff.md` | 中文项目交接规范、第一/二阶段封板状态与冻结接口契约 |
