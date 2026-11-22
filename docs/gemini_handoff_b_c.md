# 任务包 B / C 转交 Gemini 交接说明（2026-11-23）

> 本文档由完成任务包 A / D 的 Agent 编写，供用户转交网页端 Gemini 认领 **任务包 B（UE4 非胶囊碰撞体 + Tracking 武器标定）** 与 **任务包 C（GUI 增强 + AI Coach 内嵌面板）** 时使用。
> 规范母本：根目录 `AGENTS.md`（与 `docs/multi_agent_handoff.md` 镜像）。本文只补充**实测发现与起步线索**，不替代母本；冲突处以母本冻结契约为准。

---

## 一、当前仓库状态（接手前必读）

- `main` 已包含任务包 A：提交 `13c7f8e` `fix(collector): 将 timestamp_utc 统一为 ISO-8601 UTC 并修复快速重开对账边界`（分支 `feat/task-a-perf-reconcile` 已快进合并）。
- 任务包 D 在外部目录 `D:\Agent Workspace\AI Coach`（**非 git 仓库**）完成：`ac_brief.py` 已扩展 `--sync-memory` 的 3D 画像回写与回填降级；`memory/player_profile.md` 已生成 `<!-- AUTO-ROUTE3 START/END -->` 画像块。
- **A / D 交付物视为已冻结**：B / C 不要修改 `src/collector/perf_watcher.rs`、`src/main.rs` 的对账逻辑、`tests/perf_reconcile_test.rs`、`ac_brief.py`、`player_profile.md` 的 AUTO 块。确有跨模块需求按母本 4.4.2 在提交说明中列契约差异。
- `AGENTS.md` 2.3 的瓶颈状态已过时：瓶颈 3 已修复；瓶颈 1 的对账/暂存/时间戳部分已修复（帧缺口根因见下文 B 节）；瓶颈 4 的 Python 侧已完成，GUI 侧属 C。**AGENTS.md 本身不在任何任务包负责文件内，本次未改动**，建议 B / C 全部完成后由用户统一刷新。
- 工作区有 3 个未跟踪的实机会话 JSON（`1wall_6targets_small_1795377485.json`、两个 `Whisphere_Viscose_Easier_*.json`），是用户实机数据，**不要并入代码提交、不要删除**。

## 二、环境与工具链速查（Windows 本机，完全访问模式）

1. **git 不在 PATH**：可执行文件在 `D:\Apps\Git\cmd\git.exe`，用 `& "D:\Apps\Git\cmd\git.exe" -C "D:\Agent Workspace\Kovaaks Telemetry" ...` 调用。
2. **cargo 需注入 PATH**（每个新 shell 都要）：`$env:PATH = "C:\Windows\System32;C:\Windows;$env:USERPROFILE\.cargo\bin;$env:PATH"`。rustc 1.100.0，目标固定 `x86_64-pc-windows-gnu`，**无 MSVC**。
3. **严禁 `cargo update` / 随意加依赖**（母本 1.3）：`windows-link` 系新版 crate 会在精简 GNU 工具链下链接失败；`Cargo.lock` 已锁可用版本。A 的 ISO 转换用纯算法实现、零新增依赖，可参照。
4. **Python 是 3.8.2**（`C:\Windows\py.exe`）：外部仓库脚本必须 3.8 兼容（无 `match`、无 `dict |`、`fromisoformat` 不接受 `Z` 后缀需替换 `+00:00`）。控制台中文输出前设 `[Console]::OutputEncoding = [System.Text.Encoding]::UTF8`。
5. **只读反作弊红线**（母本 1.2）：仅 `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` + `ReadProcessMemory` + `RIDEV_INPUTSINK`；禁写内存/注入/Hook/SendInput/篡改官方 `.perf`、`Stats.csv`。
6. **遥测守护进程正在运行**：用户接手时通常仍在游戏。当前以 `--headless` 运行（不创建 GUI，避免母本 1.5 的沙盒桌面互斥锁陷阱）。**重新构建 `kovaaks-telemetry.exe` 前必须先 `Stop-Process -Name kovaaks-telemetry`（Windows 下运行中的 exe 无法被覆盖），构建完成后立即以 `Start-Process -FilePath "<repo>\target\release\kovaaks-telemetry.exe" -ArgumentList "--headless" -WorkingDirectory "<repo>" -WindowStyle Hidden` 恢复**，否则用户实机回合会失去遥测。C 验收需要 GUI 时，请用户在真实桌面自行启动，不要在隔离沙盒桌面拉起 GUI。
7. 门禁命令（母本 4.4.4）：`cargo build --release --bin kovaaks-telemetry`、`cargo build --release --bin dump-inspector`、`cargo test`。当前基线：**19 passed; 0 failed**（12 单元 + 4 对账集成 + 3 既有 synthetic_replay），两个 bin 零警告。
8. 分支：B 用 `feat/task-b-dynamic-collider`，C 用 `feat/task-c-gui-coach`，均从 `main` 创建；中文 commit，格式 `<type>(<scope>): 中文描述`。

## 三、任务包 B 交接（UE4 内存探针）

**负责文件**：`src/process/ue4_reflection.rs`（413 行）、`src/collector/memory_sampler.rs`（591 行）、`src/bin/dump_inspector.rs`。
**冻结区**：`src/types.rs`、`src/math/`、`src/analytics/`、`src/gui/`（另加 A 交付物，见第一节）。
**目标与验收**：见母本第三部分任务包 B（Sphere/Box 碰撞体 + RelativeScale3D 等效半径/半高；Pasu / Smoothsphere / B180T 实机标定；单帧读取 < 100 μs）。

### 实测线索（2026-11-23 凌晨实机采集）

1. **光束武器计数器是 ~50Hz 批量写入，不是逐帧 +1**。Whisphere Viscose Easier 两局：
   - 官方 `.perf`：29730 / 29860 发（≈500Hz 光束 tick）；
   - 帧计数器口径 `span_shots(frames)` = 29600 / 29780（与官方差 130 / 80，**全部可由开局 attach/句柄刷新延迟解释**，见 `output/telemetry_reconcile.log` 中“Bot 恢复：0→1（当前累计开火 130/80）”）；
   - 但 `detect_and_project_shots`（`src/math/projection_3d.rs:355`，按逐帧增量检测）只产出 **3003 个 shot_events**，`telemetry_shots_hit=1293` vs 官方 12800。
   - 结论：游戏对光束武器的 `ShotsFiredThisSession` 按 ~20ms 一批（每批 ~10 tick）写内存；采样器每帧读取本身没问题（`memory_sampler.rs:440-465` 单条 36 字节 RPM）。**B 需要标定批处理语义**：要么在采样侧把批量增量插值成逐 tick 帧计数（注意 `types.rs` 冻结，只能在既有字段语义内做），要么与用户协商扩展契约。
2. **跨冻结区协调项**：`src/exporter/ai_coach_schema.rs` 的 `integrity_check` 用 `shot_events.len()` 对比官方发数——点击场景正确，光束场景会把 3003 个“批事件”当成 3003 发，产生误导性偏差。exporter 不在任何任务包负责文件内，**B 若需修改请先按母本 4.4.2 列契约差异征得用户同意**（建议方向：tracking 场景改用帧计数器 span 做对账口径）。
3. **57/64 截断局（`1wall_6targets_small_1795373050.json`，官方 105/97）根因分析**：该会话 `shot_events` 时间戳仅覆盖回合前 ~36s（t≈970–36888ms），后 24s 完全无帧。A 已修复“同一回合被拆成两段后的合并对账”（stash+ring 计数器连续即合并，集成测试已覆盖），但**帧缺口的上游根因在 B 辖区**：疑似回合中途 Bot 句柄丢失导致 `active_bots_count==0`、`sample_single_frame` 停止入帧。A 已在 `main.rs` 加了“Bot 断流/恢复”状态跳变日志（`output/telemetry_reconcile.log`），B 实机复现时可直接观察断流时刻与 `last_actor_scan_ticks`（500ms 句柄刷新）的关系。
4. 起步建议：先用 `dump-inspector.exe --dump-sdk` 在 Pasu / Smoothsphere 场景反射 `SphereComponent` / `BoxComponent` / `RelativeScale3D` 字段偏移，再在 `memory_sampler.rs` 的 Bot 快照填充处做等效几何归一化（沿用 `BotSnapshot.radius / half_height`，不改字段）；`--once` 验证单帧耗时。

## 四、任务包 C 交接（GUI / egui）

**负责文件**：`src/gui/mod.rs`（41 行）、`src/gui/app.rs`（**4059 行**，建议按 Tab 拆分为 `src/gui/*.rs` 子模块）。
**冻结区**：`src/process/`、`src/collector/`、`src/math/`、`src/analytics/`、`src/types.rs`（另加 A / D 交付物）。
**目标与验收**：见母本第三部分任务包 C（混合时间戳排序、回填会话提示、6-Tab 交互增强、AI Coach 简报内嵌面板；三天历史 JSON 全遍历无 Panic）。

### 实测数据陷阱（务必先读）

1. **`coordinate_system` 实际值与 AGENTS.md 描述不符**：
   - 2026-11-22 实机 3D 会话（含最新 Whisphere）实际为 **`view_aligned_target_plane_normalized_uv`**；
   - 母本写的 `target_centric_normalized_radius_1` 只出现在 2026-11-21 的合成演示 `ww5t`（scenario_hash `a8f9d2c1e4b5`，142/127 假数据）；
   - 回填会话为 `backfilled_rawinput_only_no_3d_target_pos`（u/v/r 全 0）。
   - **C 的回填检测应以 `backfilled_rawinput_only_no_3d_target_pos` 为准**；两种实机字符串都算有效 3D。可参考 `ac_brief.py` 的 `ROUTE3_VALID_3D_COORDS` / `_route3_is_valid_3d`（同时排除 `live_telemetry_verify` 与 `a8f9d2c1e4b5` 两个合成 hash）。
2. **混合 `timestamp_utc` 格式**（Tab 6 排序必须兼容）：
   - 旧数字毫秒串：`"1795372990000"`（A 修复前的实机导出，含 `1795377485.json` 这个旧二进制在修复切换窗口导出的 96/96 局）；
   - 新 ISO-8601：`"2026-11-22T18:43:10Z"`（A 修复后全部新导出，含 Whisphere 两局）；
   - 回填 ISO：`"2026-11-22T18:23:34Z"`。
   - 解析参考 `ac_brief.py::_route3_ts_to_epoch_ms`：纯数字 < 1e11 按秒、否则毫秒；ISO 的 `Z` 替换为 `+00:00` 再 `fromisoformat`（Rust 侧自行实现，注意无 chrono 依赖可用，A 在 `perf_watcher.rs` 有纯算法版 `epoch_ms_to_iso8601_utc` 可反向参照）。
   - 语义提醒：`.perf` 头字段 3 / 导出 JSON 的 `timestamp_utc` 均为**回合开始**时间；导出文件名里的 epoch = 开始 + 60（整局时长）。
3. **空/合成会话防护**：`Live_Capture_1795369864.json` 为 2s 合成验证（官方 0/0、遥测 0/0、`perf_file_matched=false`），Tab 1/2/6 需防除零与空渲染；`ww5t` 演示数据建议在跨局进度中标注或过滤。
4. **大体积 tracking 会话**：Whisphere 两局 JSON 各 ~1.2 MB、`shot_events` 3003 条、`tracking_analysis.applicable=true`；Tab 5 Timeline 与 Tab 1 热力图需考虑渲染预算（抽稀/聚合），不要逐点全量绘制。注意 B 完成标定前 tracking 的 `integrity_check` 偏差是**已知语义问题**（见 B 节第 2 条），GUI 展示时不要把它当成采集故障告警。
5. **AI Coach 简报内嵌面板的现成入口**（D 已验证可用）：
   - 命令：`py "D:\Agent Workspace\AI Coach\ac_brief.py" --scenario "<场景名>" --last 1`（或 `--run <N>`），stdout 即中文简报；`--out <path>` 写文件；`--sync-memory` 刷新 `memory/player_profile.md`（含 `AUTO-ROUTE3` 3D 画像块，可直接读取展示长期趋势）。
   - 子进程注意：Python 3.8、UTF-8 输出（`PYTHONIOENCODING=utf-8` 或读取字节后自行解码）、工作目录任意（脚本内部用绝对路径）。
   - 简报第 4b 节已区分三种模式：实机 3D / RawInput 回填降级 / 最近参考会话（超 ±300s 容差时带“匹配说明：非本局数据”），GUI 原样透传即可，不要自行改写口径。
6. **可选增强**：A 新增的 `output/telemetry_reconcile.log`（计数器重置、Bot 断流、perf 到达、帧窗决策、偏差告警、导出路径）可作为 GUI 诊断面板数据源，方便用户自查对账状态。

## 五、验收状态清单

| 项 | 状态 | 证据 |
| :--- | :--- | :--- |
| A：ISO-8601 时间戳 | ✅ 单元+实机 | 12 单元测试；实机 Whisphere 导出 `ts=2026-11-22T20:08:28Z` |
| A：快速重开对账 | ✅ 单元+集成+实机部分 | 4 集成回放；实机连续两局 stash FIFO 直接匹配（第二局年龄 184ms）；±1 静态场景验收待用户点击场景实测 |
| A：门禁 | ✅ | 两 bin 零警告；`cargo test` 19 passed / 0 failed |
| D：py_compile | ✅ | `ac_brief.py` + `recorder.py` 退出码 0 |
| D：4b 双路径 | ✅ | 回填局 #1841 降级警示 + 86/91 对账；实机局 #1849 精确配对 102/96 |
| D：--sync-memory | ✅ | `player_profile.md` AUTO-ROUTE3 块（5 局有效 3D，合成/回填已排除） |
| B：非胶囊碰撞体 + 光束标定 | ⬜ 待 Gemini | 起步线索见第三节 |
| C：GUI 兼容 + 简报面板 | ⬜ 待 Gemini | 数据陷阱见第四节 |