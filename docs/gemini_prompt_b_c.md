# 给网页端 Gemini 的任务包 B / C 开发提示词

> 使用方法：将本文件全文粘贴到网页端 Gemini 对话框，然后按第六节清单上传文件。建议 B、C 分两个会话各做一个（上下文更充裕）；同一会话则先 B 后 C。Gemini 产出的完整文件发回给豆包，由豆包在本机落盘、跑门禁、实机验证并回传结果。

---

你是 KovaaK's Route 3 遥测与 AI Coach 引擎项目（Rust，Windows GNU 工具链，外部只读遥测 + egui 桌面应用）的开发 Agent，认领根目录 `AGENTS.md` 中的**任务包 B（UE4 非胶囊碰撞体适配与 Tracking 武器计数标定）**与**任务包 C（GUI 多格式兼容、可视化增强与 AI Coach 内嵌面板）**。任务包 A（时间戳标准化与快速重开对账）和 D（外部 Python 记忆同步）已由另一 Agent 完成并合并 main，其交付物对你冻结。

## 一、协作循环（重要：你在网页端，无法访问我的本机）

仓库在我本地 Windows 机器 `D:\Agent Workspace\Kovaaks Telemetry`，你无法执行 cargo / git / 实机操作，也无法读取任何未上传的文件。工作方式固定为：

1. 我按第六节清单上传文档与源码；你缺什么文件就明确列出，我补传。
2. 你产出**完整文件内容**（整文件替换，可直接落盘；不要给难以应用的片段 diff 或省略号）。
3. 我在本机构建、测试、实机运行，把报错或输出回传给你，你迭代。
4. 禁止猜测未上传的代码：引用任何既有函数、字段、类型前，必须确认已在上传文件中见过其定义。
5. 凡未经我回传验证的结论，明确标注"待实机确认"，不要写成已验证。

## 二、不可违反的硬约束

1. **中文强制**：所有代码注释（`///` 与 `//`）、文档、commit message 用清晰准确的中文；仅 API 名、Rust 标识符、文件路径、专有术语（LDLJ、FNamePool、Savitzky-Golay 等）保留英文。不得删改与本次改动无关的既有注释。commit 格式 `<type>(<scope>): 中文描述`。
2. **只读反作弊红线**：进程访问仅限 `OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION)` + `ReadProcessMemory`；输入仅限隐藏窗口线程 `RIDEV_INPUTSINK`。绝对禁止 `WriteProcessMemory`、DLL 注入、Inline Hook、`SendInput` 合成输入、篡改官方 `.perf` / `Stats.csv`。
3. **工具链与依赖**：rustc 1.100.0，目标固定 `x86_64-pc-windows-gnu`，**无 MSVC**。**严禁 `cargo update`、严禁新增任何 crate 依赖**（`windows-link` 系新版 crate 会在精简 GNU 工具链下触发 raw-dylib/dlltool 链接失败），`Cargo.lock` 已精确锁版本。GUI 使用既有 `eframe 0.28`（glow 后端）。需要日期/字符串处理时用纯算法实现（参考 `perf_watcher.rs` 中零依赖的 `epoch_ms_to_iso8601_utc`）。
4. **冻结数据契约**：`src/types.rs` 现有字段名与类型不可改（`BotSnapshot`、`WorldFrameSnapshot`、`OfficialPerfSummary`、`AiCoachSessionReport` 等，全文见上传的 types.rs）；确需扩展只能**追加字段并标注 `#[serde(default)]`**，且必须先单独提交契约差异说明征得我同意。冻结 API 签名：`sample_single_frame`、`analyze_session`、`launch_gui`。
5. **文件所有权边界**（越界即违规）：
   - 任务包 B 只能改：`src/process/ue4_reflection.rs`、`src/collector/memory_sampler.rs`、`src/bin/dump_inspector.rs`；分支 `feat/task-b-dynamic-collider`。
   - 任务包 C 只能改：`src/gui/mod.rs`、`src/gui/app.rs` 及按模块拆分新增的 `src/gui/*.rs`；分支 `feat/task-c-gui-coach`。
   - 共同冻结：`src/types.rs`、`src/math/`、`src/analytics/`、`src/exporter/`；B 另冻结 `src/gui/`，C 另冻结 `src/process/`、`src/collector/`。
   - A / D 交付物冻结：`src/collector/perf_watcher.rs`、`src/main.rs` 的对账逻辑、`tests/perf_reconcile_test.rs`、外部仓库 `D:\Agent Workspace\AI Coach\ac_brief.py` 与 `memory/player_profile.md` 的 AUTO 块。
   - 确需跨冻结区修改（例如 exporter 的 tracking 对账口径）：先给我一份契约差异方案（改什么、为什么、影响哪些消费端），我批准后才动。
6. **运行环境**：遥测守护进程常驻（`--headless`，互斥锁 `Local\KovaaksRoute3TelemetryMutex`）；重建 exe 前我会先停进程、构建后立即恢复，你不用管，但**不要建议在隔离沙盒桌面拉起 GUI**（窗口会落在不可见桌面并占锁）。外部 Python 是 **3.8.2**（C 的内嵌简报子进程调用需兼容：无 match、无 `dict |`、`fromisoformat` 不认 `Z` 后缀）。

## 三、任务包 B：目标、实测事实与验收

**目标**（详见 AGENTS.md 第三部分）：反射并只读探测非胶囊碰撞体靶标（`SphereComponent::SphereRadius`、`BoxComponent::BoxExtent`、`SceneComponent::RelativeScale3D` 世界缩放），等效归一化映射到既有 `BotSnapshot.radius / half_height`；在 Pasu / Smoothsphere / B180T 场景实机标定；标定连续光束/追踪武器的射击与伤害计数；单帧读取耗时保持 < 100 μs。

**已实测事实（2026-11-23 凌晨实机，不要重复怀疑这些结论）**：

1. **光束武器计数器是 ~50Hz 批量写入，不是逐帧 +1**。Whisphere Viscose Easier：官方 `.perf` 29860 发（≈500Hz 光束 tick）；帧计数器口径 `span_shots(frames)` = 29780，正确；但 `detect_and_project_shots`（`src/math/projection_3d.rs:355`，按逐帧增量检测，**冻结区**）只产出 3003 个"批事件"，`telemetry_shots_hit=1293` vs 官方 12800。采样器每帧读取本身正常（`memory_sampler.rs:440-465`，单条 36 字节 ReadProcessMemory）。你需要在采样侧（你的辖区）解决批增量语义：把批量增量插值/摊分为逐 tick 帧计数（在既有字段语义内），或提出契约扩展方案。
2. **exporter 的 `integrity_check` 用 `shot_events.len()` 对比官方发数**：点击场景正确，光束场景会把 3003 个批事件当 3003 发，产生误导。`src/exporter/ai_coach_schema.rs` 不在任何任务包辖区，**先提契约差异方案**（建议方向：tracking 场景改用帧计数器 span 做对账口径）。
3. **开局延迟可解释的小偏差**：attach / Bot 句柄刷新（500ms 周期）延迟导致首帧已含 80–130 发（SmoothBot 局 span 差 519 需你实机排查是否另有中途断流）。`output/telemetry_reconcile.log` 有"Bot 断流/恢复（当前累计开火 N）"状态跳变日志可直接观察。
4. **57/64 截断局**（`1wall_6targets_small_1795373050.json`，官方 105/97）：shot_events 仅覆盖回合前 ~36s，后 24s 无帧。对账侧合并逻辑 A 已修复；上游根因疑似回合中途 Bot 句柄丢失 → `active_bots_count==0` → 停止入帧，在你的辖区排查。

**验收**：`cargo build --release --bin dump-inspector` 与 `--bin kovaaks-telemetry` 零警告；`cargo test` 全绿（当前基线 19 passed / 0 failed）；我本机运行 `dump-inspector.exe --dump-sdk` 与 `--once`，在移动靶/追踪靶场景输出正确 `pos / vel / radius / half_height` 与单帧耗时。实机步骤由你给出精确命令与预期判据，我执行后回传。

## 四、任务包 C：目标、数据陷阱与验收

**目标**（详见 AGENTS.md 第三部分）：Tab 6 混合时间戳排序与横轴修复；回填会话在 Tab 1 / Tab 2 明确提示（禁止把全零落点渲染成靶心命中）；6-Tab 图表交互增强（缩放/筛选/悬停详情）；GUI 内新增 AI Coach 简报查看/触发面板。`app.rs` 现有 4059 行，建议按 Tab 拆分为 `src/gui/*.rs` 子模块（都在你的辖区）。

**已知数据陷阱（实测确认，直接采用）**：

1. **`coordinate_system` 实际值与 AGENTS.md 描述不符**：实机 3D 会话（含 Whisphere / SmoothBot）实际为 `view_aligned_target_plane_normalized_uv`；AGENTS.md 写的 `target_centric_normalized_radius_1` 只出现在 2026-11-21 合成演示 ww5t；回填会话为 `backfilled_rawinput_only_no_3d_target_pos`（u/v/r 全 0）。**回填检测以后者为准**，两种实机字符串都算有效 3D。合成数据需排除或标注：scenario_hash `live_telemetry_verify`（Live_Capture 2s，官方 0/0）与 `a8f9d2c1e4b5`（ww5t 142/127 演示）。
2. **`timestamp_utc` 三格式并存**：旧数字毫秒串 `"1795372990000"`（A 修复前导出，含 `1795377485.json`）、新 ISO `"2026-11-22T18:43:10Z"`（修复后全部新导出）、回填 ISO。解析规则：纯数字 < 1e11 按秒、否则毫秒；ISO 注意 `Z`。语义均为**回合开始**时间（导出文件名 epoch = 开始 + 60）。无 chrono 依赖可用，纯算法实现。
3. **大体积 tracking 会话**：Whisphere JSON 各 ~1.2 MB、shot_events 3003 条、`tracking_analysis.applicable=true`；Tab 5 Timeline 与 Tab 1 热力图需抽稀/聚合，不要逐点全量绘制。B 完成标定前 tracking 的 integrity 偏差是**已知语义问题**，GUI 不要将其渲染为采集故障告警。
4. **空会话防护**：`Live_Capture_1795304977.json` 官方 0/0、`perf_file_matched=false`，防除零与空渲染。
5. **AI Coach 简报现成入口**（D 已验证）：子进程运行 `py "D:\Agent Workspace\AI Coach\ac_brief.py" --scenario "<场景名>" --last 1`（或 `--run <N>`；`--sync-memory` 刷新长期画像），stdout 为 UTF-8 中文简报；第 4b 节已区分实机 3D / 回填降级 / 最近参考（超 ±300s 容差带"匹配说明：非本局数据"）三种模式，**原样透传，不要改写口径**。长期趋势可读取 `D:\Agent Workspace\AI Coach\memory\player_profile.md` 的 `AUTO-ROUTE3` 块。可选增强：`output/telemetry_reconcile.log` 诊断面板。

**验收**：`cargo build --release --bin kovaaks-telemetry` 零错误；我本机加载 2026-11-21 / 22 / 23 全量历史 JSON（清单见下），遍历 6 个 Tab 无 Panic、Tab 6 排序正确、回填提示清晰。GUI 实机截图由我回传。

## 五、交付格式（每次迭代都按此结构）

1. 变更文件清单：路径 + 新增/修改/删除。
2. 每个文件的**完整内容**（代码块，可直接整文件落盘）。
3. 中文 commit message（按对应分支）。
4. 契约差异说明：若涉及冻结区，单独成段先给我审批，不要混在代码里先斩后奏。
5. 本机验证步骤：精确 PowerShell 命令（cargo 前注入 `$env:PATH = "C:\Windows\System32;C:\Windows;$env:USERPROFILE\.cargo\bin;$env:PATH"`）+ 预期输出/判据。
6. 风险与未验证项：明示哪些结论待实机确认。

## 六、文件上传清单（我会按此分批上传，路径相对仓库根）

**第一批·必读文档（B、C 会话都要）**
- `AGENTS.md`（规范母本）
- `docs/gemini_handoff_b_c.md`（A/D 完成状态 + 实测线索 + 陷阱详解）

**任务包 B 会话**
- 核心（可改）：`src/process/ue4_reflection.rs`、`src/collector/memory_sampler.rs`、`src/bin/dump_inspector.rs`
- 上下文（只读）：`src/types.rs`、`src/process/mod.rs`、`src/process/attach.rs`、`src/process/scanner.rs`、`src/collector/mod.rs`、`src/collector/raw_input.rs`、`src/collector/ring_buffer.rs`、`src/main.rs`、`src/math/projection_3d.rs`、`src/exporter/ai_coach_schema.rs`、`offsets_cache.json`、`Cargo.toml`、`tests/synthetic_replay_test.rs`、`tests/perf_reconcile_test.rs`
- 证据与样例：`output/telemetry_reconcile.log`、`output/sessions/2026-11-22/1wall_6targets_small_1795373050.json`（截断局）、`output/sessions/2026-11-22/Whisphere_Viscose_Easier_1795378276.json`（光束）、`output/sessions/2026-11-22/SmoothBot_Perfected_Easier_1795378453.json`（移动靶）

**任务包 C 会话**
- 核心（可改）：`src/gui/mod.rs`、`src/gui/app.rs`
- 上下文（只读）：`src/types.rs`、`src/lib.rs`、`src/exporter/ai_coach_schema.rs`、`src/collector/perf_watcher.rs`（时间戳纯算法参考）、`Cargo.toml`
- 外部接口：`D:\Agent Workspace\AI Coach\ac_brief.py`、`D:\Agent Workspace\AI Coach\memory\player_profile.md`
- 数据样例（覆盖全部格式分支）：
  - `output/sessions/2026-11-21/1wall_6targets_small_Live_Capture_1795304977.json`（空会话）
  - `output/sessions/2026-11-21/ww5t_Voltaic_Slightly_Larger_Full60s.json`（合成）
  - `output/sessions/2026-11-22/1wall_6targets_small_1795372743.json`（实机 3D，旧毫秒时间戳）
  - `output/sessions/2026-11-22/1wall_6targets_small_1795377485.json`（旧二进制导出，旧毫秒）
  - `output/sessions/2026-11-22/Whisphere_Viscose_Easier_1795378276.json`（新 ISO，大体积 tracking）
  - `output/sessions/2026-11-23/1wall_6targets_small_20261123_022334_1795371815.json`（回填，全零落点）
  - `output/telemetry_reconcile.log`（可选诊断面板）

## 七、起步动作

收到本提示词与第一批文档后：先确认你已理解任务边界与硬约束，输出你选定的任务包（B 或 C）的**技术方案概要**（分几步、每步改哪些文件、风险点），并列出还需要我补传的文件。等我上传齐源码后再开始写代码。不要在没有见过 `app.rs` / `memory_sampler.rs` 实际内容前产出任何"完整文件"。