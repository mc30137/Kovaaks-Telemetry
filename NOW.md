# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-11-30）

- **版本与分支**：`main`（v1.2.3，双模 UI + 7-Tab 看板；已移除原 Tab 8「AI 教练」`coach_panel.rs`，AI 教练保留左侧导出模态 `coach_export.rs` 与 `output/ai coach` 工作区）。
- **本轮新增与改造（2026-11-30 晚）**：
  - **预设对比结论（`src/gui/comparison_insights.rs`）**：支持基于基准/当前指标自动生成中英双语正/负/中立诊断结论，已挂载至顶部「同项目对局对比」（双模共用）及「历史进化」Tab 底部。
  - **跟枪指标与提示优化**：`TrackingAnalysis` 新增 `#[serde(default)] max_on_target_streak_ms`（500Hz 解算 + 125Hz 回放侧车兜底补算）；跟枪项目在历史边栏、对比下拉、简洁/专业 KPI 卡、全维对比表及历史进化 Tab 中以「最长不脱靶时间」替代 TTK，并移除「转火路径效率」及点击态 `Overshoot` / `On-Target Initial` 无关行；为「在靶保持率 / 速度增益」及「最长不脱靶时间」补齐 `(?)` 白话注释。
  - **双局同步回放对比（`src/gui/replay_panel.rs` + `app.rs`）**：对局对比栏新增 `▶ 双局回放对比` 快捷入口，回放工具栏支持 `双局同播:开/关`，支持在 3D 第一人称与 2D 靶面微距双模式下并排同步播放当前局与对比基准（统一时间轴进度、播放/暂停、倍速、键盘步进，各自独立页眉时钟与「已结束」状态）。
  - **过时内容清理**：移除空目录 `src/gui/ai_chat`、临时构建目录 `target/gate-release*` 与旧门禁日志，修正文档及注释中残留的 `8-Tab` 表述。
- **自动化门禁（2026-11-30 实测）**：
  - `cargo test`：**171 passed; 0 failed**（144 lib + 4 main + 4 perf_reconcile + 14 stash_pairing + 5 synthetic_replay）。
  - `cargo build --release --bin kovaaks-telemetry` / `--bin dump-inspector`：**零警告**直出至 `target\release\`。

## 2. 现场运行状态与待清理项

1. 无后台 `kovaaks-telemetry.exe` / `dump-inspector.exe` 残留进程；`target/release` 已更新至最新构建。
2. MCP 服务（Antigravity / WorkBuddy / DeepSeek / 豆包工作）配置已接入，Python 3.12 便携环境位于 `<WorkspaceRoot>\Tools\python312`。

## 3. 待人工 / 实机桌面验收清单

- [x] **Task K 双模回放 v2 实机验收**：CS2 时间轴、Aimlabs 渐变轨迹、引导线、3D 场景背景均已确认。
- [x] **MCP 宿主接入**：Antigravity / WorkBuddy / DeepSeek Harness / 豆包工作均已通过端到端工具调用验证。
- [ ] **双局同步回放对比实机验收**：选择同项目对比局或 PB 后点击 `▶ 双局回放对比`，核对 3D FPV / 2D 靶面并排同步播放、各自页眉 Score/Acc/时钟与工具栏 `双局同播` 开关。
- [ ] **跟枪指标与对比结论实机验收**：在跟枪项目中确认 TTK 已替换为「最长不脱靶时间」、已隐藏「转火路径效率」、`(?)` 悬浮注释完整，且选中对比局后可见「智能对比结论」卡片。
- [ ] **双模 UI 与 7-Tab 复核**：简洁模式（Heatmap / Replay + 3 大卡）与专业模式（7-Tab + 6/7 卡 KPI + 13 项对比表）切换及中英文切换正常。
- [ ] **盒体实机 `--once` 取证**：进入方块靶场景后运行 `.\target\release\dump-inspector.exe --once`，确认 `Kind=Box`。
