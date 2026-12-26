# KovaaK's Telemetry & AI Coach

基于 **500Hz 只读外部进程内存采样 + 1000Hz Windows RawInput 鼠标增量监听** 的 KovaaK's（`FPSAimTrainer-Win64-Shipping.exe`）3D 靶面空间投影、瞄准生物力学可视化与本地 AI Coach 数据导出桌面工具（Rust + `eframe` / `egui`）。

![历史记录：Pasu 三赛段成绩卡、八局得分走势与滚动均值](docs/screenshots/v1.5.1-history-trend.png)

*v1.5.1 历史记录页。蓝点是每局实际得分，橙色虚线是滚动均值，黄色虚线是个人最高分。本文截图均由该版本的桌面界面渲染，使用合成训练记录，未连接游戏。*

---

> [!TIP]
> ## 🚀 普通用户免编译直接下载使用（不会写代码请看这里！）
>
> **如果你只想直接用本软件，不想安装 Rust 或进行任何编程/开发，不需要下载源码！**  
> 请直接前往 GitHub **Releases** 页面下载编译打包好的 `.exe` 可执行文件或压缩包：
>
> - **👉 [点击前往 GitHub Releases 下载最新 `.exe`（推荐小白直达）](https://github.com/mc30137/Kovaaks-Telemetry/releases/latest)**
> - **📦 [查看全部 Release 历史版本](https://github.com/mc30137/Kovaaks-Telemetry/releases)**
> - **📖 [如何更新软件？点击查看小白更新说明（支持软件内一键更新）](UPDATE_GUIDE.md)**
>
> **三步直接开用：**
> 1. 下载页面中的 **`kovaaks-telemetry.exe`**（或解压 **`kovaaks-telemetry-windows-x64.zip`**）；
> 2. 直接双击 `kovaaks-telemetry.exe` 运行，如需自动跟随游戏，请在设置中开启「跟随 KovaaK's 自动启动」；
> 3. 打开软件左下角 **「设置」** 选择你的数据保存文件夹，程序会自动生成 `sessions/` 与 `AI Coach/` 工作区，即可开始使用。

---

## ⚠️ 免责声明与合规说明（请务必阅读）

1. **AI 辅助开发与用途限定**：本项目代码与文档均在 **AI 辅助编程** 下完成，**仅供个人学习编程、Windows API、图形学、信号处理与遥测分析原理参考使用**，不构成任何商业软件或专业竞技训练保证。
2. **内存读取与封号风险自负**：本程序在运行时会调用 Windows API（`OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` 与 `ReadProcessMemory`）读取运行中的 KovaaK's 进程内存，并结合被动 `RawInput` 监听采集鼠标增量。尽管程序在设计上坚持**严格只读**（不写入游戏内存、不注入 DLL、不安装 Inline Hook、不合成任何键鼠输入、不修改官方 `.perf` / `Stats.csv` 文件），但**作者无法保证绝对不会被游戏、平台、第三方反作弊或杀毒软件误判或导致账号封禁**。
3. **严禁用于多人联网游戏**：本项目仅针对单机练枪工具 KovaaK's（UE4.26）进行学习研究，**严禁**将本项目代码或编译产物用于任何带有反作弊系统的多人联机游戏或破坏游戏公平性的用途。
4. **风险承担与非官方声明**：使用、编译或修改本软件所产生的一切后果与风险均由使用者自行承担；本项目与 KovaaK's 官方无任何隶属、合作或背书关系。

---

## 核心特性

- **严格只读 UE4.26 进程探针**：通过 `.text` 段 AOB 特征扫描与 `FNamePool` / `GUObjectArray` / `FField` 运行时反射解析场景、玩家视角、武器计数器与靶标状态，偏移缓存至 `offsets_cache.json`。
- **500Hz 内存采样 + 1000Hz RawInput + 官方对账**：高精度定时器 + `QpcClock` 单调时钟驱动 `60,000` 帧环形缓冲，并自动监控与解析 KovaaK's 原生 `*.perf` 与 `Stats.csv` 进行回合对齐和完整性校验。
- **3D 靶面投影与 6 维度运动学分析**：
  - 视射线与靶面求交（`view_aligned_target_plane_normalized_uv`）、击杀 `k-1` 帧回溯、球体/柱体/盒体尺寸适配；
  - Yaw `±180°` 解卷绕、5 点 Savitzky-Golay 平滑求导、`LDLJ` 平滑度、8–25Hz FFT 震颤功率谱与 Meyer 子运动切分；
  - 自动区分点击/甩枪（Flick）、光束转火（Switching）与连续跟靶（Tracking）口径，输出靶面停留密度网格与八方向极坐标分布。
- **现代化双语桌面界面（中文 / English）**：
  - **历史记录**：支持按项目（最近游玩的场景自动置顶）/日期/类型/关键词筛选，及多时间范围（当前对局、1 天、1 周、1 月、1 年、全部、自定义）聚合查看；内含 **Aimlabs 风格 3D 珠光热力球（新版）与经典靶面玫瑰环（旧版）** 一键切换、八方向雷达、反应漏斗 & Fitts's Law、平滑度 & 疲劳分段、逐发时序检视、跨局进化趋势及 **2D/3D 靶室回放与双局并排同步对比**。
  - **单局得分曲线与赛段**：进入「历史记录 → 当前对局」，在 KPI 下方查看累计分数和最近 3 秒加权命中率。鼠标移到曲线上可看原始单秒命中率；静默秒不画成 0%。
  - **本局突破**：从 1 秒到整局，本局自由寻找起止时间，只比较此前同条件各局**相同起点、相同终点**的真实得分。优先找最长的历史或近期纪录；即使没破纪录，也可能有超过历史 P95 且通过校准的卓越赛段。每局最多三条，结果卡列出具体区间，不会自动遮盖分数曲线；点 S1/S2/S3 可查看固定赛段。
  - **三段理论分**：按时长分成 S1/S2/S3，分别取最高积分增量。赛前理论、本局实得、差距、含本局的新理论分分别展示，不把组合分冒充个人纪录。黄＝本段低于历史平均，绿＝接近，紫＝高于；悬停看分差，展开「查看纪录来源与长期趋势」看三个来源及长期变化。
  - **长期进步**：可查看巅峰维持、得分下限、稳定性、高分复现和理论分兑现的比较依据。样本不足不硬给结论，瓶颈期提示也不逐局出现。需有完整遥测与官方原生得分记录；旧版点击专项的 2/3/5/10 秒击杀高光独立保留，并不按击杀数推算分数。[使用及计分说明 / English guide](docs/score-sectors.md)
  - **概览**：图形化暗色 Bento 训练仪表盘（连续训练天数、活跃时长、最近训练项目趋势、月度打卡日历、表现分布与场景构成）。
  - **评分**：仅限应用内展示的六维雷达能力评估、手部紧张度估算与 5 项肌肉张力信号诊断（**严格不会写入 AI Coach 导出数据**）。
  - **灵敏度教练（SensLab）**：基于物理 `cm/360°` 分桶对比、交错试探向导、生物力学损失曲线与客观裁判数据包导出（同样严格隔离应用内主观评分）。
  - **AI 教练导出**：支持省流 / 关键回放 / 完整回放三档 Token 导出与预估，一键导出未分析对局到用户自选目录下的 `AI Coach/` 工作区（自动生成带强制状态回写与跨对话记忆落盘规范的 `AGENTS.md` / `ac_brief.py` 与 MCP 联动）。
  - **石墨深灰 UI v2 与软件设置**：支持 4 档主题预设与自定义主辅双取色器（全主题统一高辨识度冷暖热力图）、统一专业视图、D1 应用图标与一键 **「固定到“开始”屏幕」**、独立托盘监听、可选 Windows 登录自启、DPI/灵敏度/握姿配置与离线 HTML 战报导出。

---

## 界面预览

<details>
<summary>双图并排：把本局三个赛段和同项目的历史走势放在一起看</summary>

![双图并排：左侧为本局命中率与 S1、S2、S3 分段成绩，右侧为同项目的历史得分](docs/screenshots/v1.5.1-dual-chart.png)

示例对局只有一个有效的逐秒命中率样本，所以左图是一个点，不会把没开枪的时段画成 0%。

[多指标曲线使用说明：等效分数、局部 SPM、命中率、射速、视角速度及历史参考](docs/multi-metric-curves.md)

</details>

<details>
<summary>概览：查看训练日历和最近得分</summary>

![概览：连续训练天数、上次训练、训练日历与最近八局得分](docs/screenshots/v1.5.1-overview.png)

</details>

<details>
<summary>评分：看看下一局该重点练什么</summary>

![评分：本局的优先训练建议、对应的逐发时序入口和有效评分分项](docs/screenshots/v1.5.1-rating.png)

</details>

---

## 环境要求与构建

- **系统**：Windows 10 / 11（x64）
- **游戏**：Steam 版 KovaaK's（`FPSAimTrainer-Win64-Shipping.exe`，UE4.26）
- **工具链**：Rust（建议使用本仓库锁定的 `Cargo.lock`，构建前请勿随意执行 `cargo update`）

```powershell
# 1. 构建主桌面应用（GUI + 后台遥测守护进程）
cargo build --release --bin kovaaks-telemetry

# 2. 构建控制台内存诊断与基准测试工具（可选）
cargo build --release --bin dump-inspector

# 3. 运行单元测试与集成测试
cargo test
```

> 如使用 Windows GNU 工具链（`x86_64-pc-windows-gnu`），请保留仓库中的 `Cargo.lock` 以维持兼容的底层 Windows crate 版本。

### Windows 性能基准

在独立工作树根目录运行。需要上述 Rust 工具链和 Python 3.8+，只用标准库。默认无需游戏或真实记录，首次运行会在 `target/perf/` 单独编译锁定依赖的 Release 测试程序。计时和日常正确性测试分开，采集只读取本次创建的静态六靶子进程。

```powershell
python qa/perf.py
python qa/perf.py --suite full --rounds 5 --seconds 30 --window-seconds 20
python qa/perf.py --suite soak
python qa/perf.py --compare "$old" "$new"
```

- 默认 `core` 串行跑 3 轮采集、整局分析/回放编码、诊断缓存、抽屉、千局与万局索引、聚合、页面、动效和回放。可单独选 `--suite sampling` 或 `--suite history`。采集测实际跨进程读取、相对等待及并发导出，诊断的绝对定时单独列出。无头 UI 计入三角化，不含 GPU。
- `window` 在独立 Win32 桌面运行真实 eframe + OpenGL，加入 `full` 可和 core 一次跑完。无桌面权限或驱动不可用时会失败，不回落至当前桌面。测试程序不启动产品主入口、采集守护或系统托盘图标。idle、refresh、refresh33 和 challenge 模拟应用收到的前台焦点，refresh 两档每帧额外请求 16/33 ms 后重绘，challenge 注入挑战状态。后台、最小化、关闭转隐藏按原生窗口状态核验。另起进程直接隐藏，在观测窗口内停止轮询。CPU 按单逻辑核计，GPU 取进程最忙的 3D 引擎，结果不代表游戏帧率。
- `mixed` 在独立窗口最小化、关闭转隐藏、16 ms 持续刷新三种状态轮换时运行相同采集基准。窗口和采样是独立进程，测的是系统资源竞争，不含产品共享锁。
- `soak` 默认同一进程循环 10 次，每次依次测空闲、16 ms 刷新、挑战和后台，各预热 5 秒再采约 40 秒。调整 `--cycles` 和 `--window-seconds` 可延长。按同一状态比较首尾，持续增长需再用更长稳态复核。
- 可追加 `--sessions "$path"` 只读复制指定 sessions 根目录及一层子目录的报告和回放 JSON，拒绝跨目录侧车引用。使用文件缓存已预热的副本，不读取原设置。真实数据仅用于本机，结果、转储及日志不得提交。
- 输出在 `target/perf-results/<UTC>-<suite>/`。保存 `manifest.json`、逐轮样本、窗口时序和 `summary.md` / `summary.json`。长期留存时将结果目录复制到仓库外，避免被 cargo clean 清理。原始样本齐备可用 `--summarize "$dir"` 重建汇总。窗口长测报告包含各状态的首尾与趋势。
- 让 `$old`、`$new` 分别指向两次完整结果目录，或在新版本运行时追加 `--baseline "$old"`。保持同一测试实现、机器、驱动、电源、目录所在磁盘、历史样本、轮数和时长，不并行编译。长测和少于 3 轮的结果不作为版本门禁。刷新压力工况的更新频率变化超过 10% 时需复核，避免用少画帧掩盖硬件负载。先看负载和原始长尾，再排查回归。
- 比较器对主要指标先按轮取 P50，单轮至少 30 个样本时再比较 P95。跨轮中位数恶化需同时超过相对门槛、绝对门槛和两版较大 MAD 的 4.4478 倍。常规耗时门槛为 20% 且超过 0.2 ms（微秒指标为 10 μs），有效频率为下降 2% 且超过 5 Hz。细则见 `qa/perf_report.py`。比较成功返回 0，回归候选返回 1，波动过大或条件不符返回 2。构建或执行异常也会非零退出，以完整标志与比较文件区分。回归候选应交换版本先后顺序复验，不直接认定根因。

---

## 快速使用

### 方式一：独立跟随游戏启动（推荐）

打开遥测软件，在「设置」中开启「跟随 KovaaK's 自动启动」。下次登录 Windows 后，程序会在托盘待机。打开游戏时会自动显示窗口，退出游戏后仍可继续复盘。

如果之前配置过 Steam 启动选项，请移除下方示例中的遥测启动命令，保留其他游戏参数。点击窗口右上角 × 可收起到托盘。要停止监听，请右键托盘图标选择「完全退出」。若收尾超过半秒，可见窗口会提示正在保存，完成后自动退出。

### 方式二：通过 Steam 启动（兼容模式）

在插件的 **设置 → 游戏与外设 → 启动方式** 中展开 **用 Steam 启动（兼容模式）**，点 **复制 Steam 启动项**。在 Steam 库右键 **KovaaK's → 属性 → 通用 → 启动选项**，粘贴复制的命令。若已有游戏参数，请保留在 `%command%` 后面。命令示例：

```text
"你的程序路径\kovaaks-telemetry.exe" --launch %command%
```

这种方式下，Steam 可能会在游戏退出后继续显示「正在运行」，直到遥测软件也完全退出。两种自动启动方式任选其一即可。

若看到「读取权限被拒绝」，说明插件找到了游戏，但无法开始实时采集。无需关闭安全软件；已开启官方历史且找到游戏成绩文件时，仍可在「历史记录」查看成绩。

### 手动启动与首次配置

1. 直接运行 `target\release\kovaaks-telemetry.exe`（建议保持 `offsets_cache.json` 与程序位于同一工作目录或仓库根目录；若游戏版本更新导致偏移失效，可在运行游戏时执行 `dump-inspector.exe --dump-sdk` 重新反射生成）。
2. 在左侧底部点击 **设置**：
   - 选择 **对局数据保存目录**，程序会在该目录下自动创建 `sessions/` 与 `AI Coach/` 工作区（内含给本地 AI Agent 使用的脚手架文件与分析脚本）；
   - 确认 KovaaK's 安装目录、鼠标 DPI 与握姿设置。
3. 使用 `scripts/package_release.ps1` 可一键构建并打包纯净的 Windows x64 分发压缩包。 发布前脚本会重映射本机编译路径并检查两个 EXE 和归档文件；手工发布独立 EXE 时，请取同一次构建在 `dist/kovaaks-telemetry-windows-x64/` 中的已检查副本。

---

## 仓库目录结构

| 目录 / 文件 | 说明 |
| :--- | :--- |
| `src/process/` | UE4 进程只读挂载、AOB 扫描、`FNamePool` / `GUObjectArray` / `FField` 反射解析 |
| `src/collector/` | 1000Hz RawInput、500Hz 高精度内存采样、环形缓冲、`.perf` / `Stats.csv` 对账与灵敏度解析 |
| `src/math/` & `src/analytics/` | 3D 靶面投影、运动学解算、子运动切分与 6 维度分析引擎 |
| `src/exporter/` | 客观遥测 JSON 报告导出（不含任何应用内主观评分） |
| `src/gui/` | `eframe` / `egui` 桌面端（历史记录 7-Tab、概览、评分、AI 教练导出、软件设置、Aimlabs 热力球、HTML 战报） |
| `src/bin/dump_inspector.rs` | 独立 CLI 探针，用于反射导出（`--dump-sdk`）与 500Hz 读取延迟基准测试（`--once`） |
| `assets/ai_coach_template/` | 编译期内嵌的本地 AI Coach 工作区模板与分析脚本 |
| `scripts/package_release.ps1` | Windows x64 纯净发行包构建脚本 |
| `UPDATE_GUIDE.md` | 普通用户更新说明指南（软件内一键更新 + 旧版手动覆盖步骤） |
| `tests/` | 合成轨迹投影、`.perf` 对账与帧窗配对集成测试 |
| `offsets_cache.json` | 预生成的 UE4.26 反射偏移缓存 |

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。你可以自由地学习、使用、修改和分发本代码，但须保留原版权与许可声明，并严格遵守上述免责条款。
