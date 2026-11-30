# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-11-30）

- **v1.3.0 双模 UI（本工作树）**：按《UI双模改造与理解降级任务书_v8_最终定稿版》落地，并按 v9 补丁补齐 5 条条形图注释。
  - `AppSettings.ui_mode: AppUiMode`（`#[serde(default)]`，默认 `Simple`）；侧栏与设置页可切换并即时持久化（历史页顶栏冗余胶囊已移除）。
  - `Simple`：History Tab 仅保留 `Heatmap / Replay / AI Coach`（逐发时序不显示）；顶部改为「命中率 / 总击杀 / TTK 中位数」三张大卡（无有效击杀时显示「有效击杀不足，暂无数据」）；AI 教练隐藏本地工作流，只留「复制数据与提示词」。
  - `Professional`：恢复 8 Tab、7 卡 KPI 与完整本地 Agent 工作流。
  - 新增 `src/gui/glossary.rs`：v8/v9 定稿白话文案 + `(?)` 悬浮组件；Rating 页 5 条张力信号（8-25Hz 震颤 / 点击瞬时牵拉 / 急停反弹张力 / 粘滞顿挫度 / 后半程紧绷累积）已按 v9 注入；亚运动 / 离散点击节拍 / Fitts' ID / 吞吐量 4 条无底层字段的词条暂存词典。
- **主仓与分支**：`main`（1.3.0 基线，上一提交 `1fd7803` v1.2.2 文档同步）；本地保留完整开发历史，与 GitHub 压缩发布历史互不影响。
- **v1.2.2 本轮落地（2026-11-30）**：
  - `SmoothnessAndMechanics` 新增 `#[serde(default)]` 的 `avg_angular_velocity_deg_s` / `max_angular_velocity_deg_s`；`smoothness_analyzer` 按 5 点 SG 内部帧取峰值。
  - `src/gui/data.rs`：三层准心移速解析（原生字段 → 125Hz 侧车积分 → 旧版回退）、同项目对比候选与 PB 定位、聚合视图角速度加权。
  - `src/gui/app.rs`：7 卡 KPI 横幅（`>=980px` 单行 7 列，否则 4+3）、对局对比栏、13 项全维对比表；`回放` Tab 移至 `AI 教练` 左侧（`Replay=6` / `AiCoachBrief=7`）。
  - `src/process/scanner.rs`：离线 PE 头/节表/`.text` 越界防御；`kovaaks_mcp_server.py` 补全四大客观板块并支持 `*.replay.json` 摘要。
  - `assets/ai_coach_template/ac_brief.py` 与 `DATA_SCHEMA.md` 已同步至 `output/ai coach/`。
- **v1.2.1 已入库（`LOCAL_AGENT_HANDOFF` 云端交接包）**：
  - `src/gui/coach_panel.rs`：`JobStatusKind` 状态机（渲染期按 `UiLang` 实时双语、零硬编码状态文案）；Markdown 宽表统一走 `ScrollArea::horizontal()`；新增 `--exported` / `--sens-audit` 触发按钮；补 4 项单测。
  - `src/exporter/ai_coach_schema.rs`：`needs_geometry_fill` 新增 `apply_geometry_fallback`；帧切片无法回溯时胶囊体 `kind == 1 && aspect < 1.0` 原地自愈为 `1.0 + aspect`；补 2 项单测。
  - `assets/ai_coach_template/ac_brief.py`：4b 节消费 `scenario_budget_sec`、`primary_collider_kind`、`primary_target_aspect`、`tracking_density_grid`、`directional_8way`、`replay_file`（含旧存档胶囊自愈提示）；已同步 `output/ai coach/`。
  - `assets/ai_coach_template/DATA_SCHEMA.md`：补齐 Task G/I/J 字段契约、`shot_events`、回放侧车结构、兼容回退口径；已同步 `output/ai coach/`。
  - `kovaaks_mcp_server.py`（新增）：官方 `mcp` SDK 实现 `read_telemetry_data` / `read_project_source`（stdio，路径限制在项目根目录内）。
- **自动化门禁（2026-11-30 v1.3.0 实测）**：
  - `cargo test`：**167 passed; 0 failed**（140 lib + 4 main + 4 perf_reconcile + 14 stash_pairing + 5 synthetic_replay）。
  - `cargo build --release --bin kovaaks-telemetry` / `--bin dump-inspector`：**零警告**（包版本 `1.3.0`）。
  - `py -m py_compile assets/ai_coach_template/ac_brief.py "output/ai coach/ac_brief.py" kovaaks_mcp_server.py`：退出码 `0`。
  - MCP 冒烟：`read_telemetry_data(*.replay.json)` → `ok`（`replay_sidecar`，7089 帧 / 6 靶）；主报告四板块 `flick_kinetics` / `reaction_time_funnel_ms` / `smoothness_and_mechanics` / `target_switching` 均存在。
- **MCP 依赖说明**：官方 `mcp`（2.3.0）要求 Python ≥ 3.10，本机 `py` 为 3.8.2；已装便携 Python 3.12.10 至 `D:\Agent Workspace\Tools\python312` 并完成 `pip install mcp`。GUI 内 `ac_brief.py` 仍用 `py`（3.8），不受影响。
- **MCP 宿主接入（2026-11-30 14:30，豆包 16:55 补齐）**：
  - **Antigravity**：全局 `%USERPROFILE%\.gemini\config\mcp_config.json` 已新增 `kovaaks-telemetry`（`python312.exe` + `kovaaks_mcp_server.py`，`KOVAAKS_PROJECT_ROOT` 指向主仓）；`config.json` 的 `globalPermissionGrants.allow` 已写入 `mcp(kovaaks-telemetry/read_telemetry_data)` 与 `mcp(kovaaks-telemetry/read_project_source)`。宿主启动后已生成 `.gemini\antigravity\mcp\kovaaks-telemetry\` 两个工具 schema，并以配置中的命令行拉起常驻服务（Python 3.12）。端到端实测：经 Antigravity `agentapi` 发起只读会话，代理实际调用 `read_project_source` 返回 `status=ok`、`total_lines=37`，工具授权与执行链路通过（测试会话标题 `MCP冒烟-只读`）。
  - **WorkBuddy（腾讯 5.11.3.0）**：`%USERPROFILE%\.workbuddy\mcp.json` 的标准 `mcpServers` 已新增 `kovaaks-telemetry`（同 python312 + server 脚本 + 三个 env）；`mcp-approvals.json` 已写入按官方 trust material 算出的 `sha256::serverName` 预批准项。WorkBuddy 实际加载两工具，并在会话中真实调用 `read_project_source("NOW.md", 1, 5)`，返回 `status=ok`、`total_lines=38`。
  - **DeepSeek Harness**：`%USERPROFILE%\.dsh\profiles\desktop\cordis.patch.yml` 以顶层 `insert` 注入官方 `@deepseek-ai/dsh-mcp-client`（客户端 app.asar 内置 `0.2.1-rc.2`，无需 npm 安装）；桌面端启动后拉起 Python 常驻服务，请求工具表包含 `mcp__kovaaks-telemetry__read_project_source` / `read_telemetry_data`，工具回环返回 `status=ok`、`total_lines=38`。
  - **豆包工作（2.37.18）**：已按「插件·技能·伙伴 → 管理 → 连接器 → + 添加 → 新建自定义连接器（STDIO）」保存 `kovaaks-telemetry`。豆包会把“命令”字段按空格切分，原始 `D:\Agent Workspace\...\python.exe` 被截成 `D:\Agent`，日志报 `CONNECTOR_STDIO_EXECUTABLE_NOT_FOUND / COMMAND_NOT_FOUND`；改用无空格目录联接 `C:\Users\30603\AppData\Local\KovaaksMcp\python312\python.exe` → `D:\Agent Workspace\Tools\python312` 后启动成功。连接器状态 `READY`、`tool_count=2`，实测 `read_project_source("NOW.md", 1, 5)` 返回正文与 `total_lines=45`；参数与三个 env 保持不变。

## 2. 现场运行状态与待清理项

1. 用户已实机启动 `kovaaks-telemetry.exe`（PID 29844 / 10960，13:32 / 13:37 启动），属用户桌面使用，Agent 未强杀；`dump-inspector.exe` 无残留。
2. `output/ai coach/__pycache__` 已清理；1.2.0 交接包 7 改 + 1 新增已全部提交，1.2.1 Task K 合并与版本号提升已入库。
3. 豆包连接器常驻 Python PID 776（父进程 19796），命令行走无空格目录联接，重启宿主后按需重新拉起。

## 3. 待人工 / 实机桌面验收清单

- [x] **Task K 双模回放 v2 实机验收**：用户 2026-11-30 确认通过；CS2 时间轴、Aimlabs 渐变轨迹、引导线、3D 场景背景均已完成目视核对。
- [ ] **真实桌面 GUI 复核**（Agent 严禁在隔离桌面拉起 GUI）：切换中/英文，确认 AI Coach 状态栏、画像占位、对账日志提示全部随语言切换。
- [ ] **按钮实机点击**：`导出对局复盘 (--exported)` 与 `灵敏度客观对照 (--sens-audit)` 在真实保存目录下能产出简报（宽表可横向滚动）。
- [ ] **新导出对局复核**：`scenario_budget_sec` 有值且 `duration_sec` 为实测回合时长；胶囊 `primary_target_aspect >= 1.0`，4b 不再出现「旧存档未自愈」提示。
- [x] **MCP 宿主接入（Antigravity）**：配置、工具级常允许、宿主加载、双工具枚举与端到端调用（`read_project_source` 返回 `total_lines=37`）全部实测通过，无需再人工授权。
- [x] **MCP 宿主接入（WorkBuddy）**：`mcp.json` + `mcp-approvals.json` 已落盘；宿主实际枚举两工具并调用 `read_project_source` 返回 `status=ok` / `total_lines=38`。
- [x] **MCP 宿主接入（DeepSeek Harness）**：`cordis.patch.yml` 的 `insert` 已落盘；桌面端拉起 Python 服务并暴露 `mcp__kovaaks-telemetry__*`，工具回环返回 `status=ok` / `total_lines=38`。
- [x] **MCP 宿主接入（豆包工作）**：连接器 `kovaaks-telemetry` 已保存为 STDIO，命令改走无空格目录联接后状态 `READY`、工具数 2；真实调用 `read_project_source` 返回 `status=ok` / `total_lines=45`，无需人工授权。
- [ ] **v1.2.2 7 卡 KPI 与 PB 对比目视验收**：真机进入「历史记录」，确认第 7 卡「准心移动速度 / Crosshair Speed」主数字与「最高速度」小字；点「★ 历史最高记录 (PB)」后 7 卡底部出现红绿差值、`展开全维对比 ▼` 可见 13 项；1080p 单行 7 列、窄窗 4+3 无截断。
- [ ] **v1.2.2 Tab 顺序与双语**：确认「回放」位于「AI 教练」左侧，且 `回放 ↔ Replay`、`★ 历史最高记录 ↔ ★ Personal Best` 随语言切换即时更新。
- [ ] **v1.3.0 双模 UI 实机验收**：默认简洁模式，侧栏/设置页切换「简洁 ↔ 专业」后重启仍保持；简洁仅 3 个 Tab（Heatmap / Replay / AI Coach，无逐发时序）、顶部三张大卡（0 击杀时 TTK 显示「有效击杀不足，暂无数据」）；AI 教练简洁页只保留「复制数据与提示词」；专业模式恢复全部 Tab、7 卡 KPI 与本地 Agent 工作流；Rating 页 5 条张力信号 `(?)` 文案与 v9 逐字一致，其余已挂载注释与 v8 一致（亚运动/点击节拍/Fitts ID/吞吐量 4 条暂无底层字段，仅存词典）。
- [ ] **盒体实机 `--once` 取证**：进入方块靶场景后运行 `.\target\release\dump-inspector.exe --once`，确认 `Kind=Box`。
- [ ] 旧 Air Pure 回放自愈（134.4s→72.9s）、三态热力图等上轮遗留项仍待目视复核。
