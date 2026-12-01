# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-12-01）

- **分支与工作树**：`fix/v1.2.5-audit`，独立工作树 `D:\Agent Workspace\Kovaaks-Telemetry-v125-AuditFix`
  （按 AGENTS 1.6/1.7.8 在仓库外建树，**未**并入 `main`，待评审后合入）。
- **本轮任务**：按 `kovaaks_telemetry_v1_2_5_pr1_and_code_review.md` 落地 P0-1～P2-2 全部 8 项修复。
- **已完成改动**：
  - **P0-1（`exporter/ai_coach_schema.rs`）**：`incomplete_frame_data` 不再因 `opening_baseline.fired > 0` 一刀切置真；
    改为 `excessive_opening_gap = fired > (official/7).max(350)`，正常开局挂载盲窗补偿（如 10 发）恢复为有效局。
  - **P0-2（`collector/perf_watcher.rs`）**：`Stats.csv` 墙钟时长先扣 `Pause Duration` 再与 `.perf` 比对，
    消除 60s 局显示 402s 的双重计算。
  - **P0-3（`collector/ring_buffer.rs`）**：溢写失败 `capture_gap` 由 `last_mut` 改 `first_mut`，缺帧标志 100% 留在上一局。
  - **P1-1（`main.rs`）**：`prepare_round_frames` 以**首次开火**为尾部锚点（不再用含菜单的首帧）；
    `trim_frames_to_actual_round` 统一保护首枪跳变前帧；`remove_confirmed_pauses` 新增
    `select_matching_pause_spans`（菜单/结算静止段不再让合法暂停折叠失败，优先局内段）。
  - **P1-2（`ring_buffer.rs`）**：溢写/回读改 64 KiB 块缓冲，降低 500Hz 线程解包 I/O 开销。
  - **P1-3（`main.rs`）**：`scan_tx` 载荷改 `Option<PathBuf>`，设置页改游戏目录后 250ms 内重建 `PerfWatcher`；
    新增 `active_game_dir` 同步 ini 探测与导出任务；进程重挂载前排空 `round_rx`。
  - **P1-4（`gui/data.rs`、`comparison_insights.rs`、`kovaaks_mcp_server.py`、`ai_coach_template/ac_brief.py`）**：
    聚合视图按侧车补算 `max_on_target_streak_ms`/角速度；对比结论新增「最长不脱靶时间」维度；
    MCP 补 `incomplete_frame_data` 与 `opening_baseline_*`、`max_on_target_streak_ms`；简报跟靶行补不脱靶时长。
  - **P2-1（`gui/app.rs`）**：History 场景头新增 `逐帧数据不完整（仅保留官方成绩）` 徽章。
  - **P2-2（`scripts/package_release.ps1`）**：发布包附带 `offsets_cache.json`（缺失时告警）。
- **测试补充**：ring_buffer 溢写跨回合污染、`Stats.csv` 暂停扣减、菜单静止段与暂停折叠、局末未开火跟枪帧、
  开局补偿完整/超限两态、不脱靶时间结论、首枪前帧保护（共 +7 个用例）。
- **自动化门禁（2026-12-01 实测，工作树）**：
  - `cargo test --offline --locked`：**199 passed; 0 failed**（165 lib + 10 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay）。
  - `cargo test --release --offline --locked`：同上全绿。
  - `cargo build --release --bin kovaaks-telemetry`：通过。
  - `py -m py_compile ac_brief.py kovaaks_mcp_server.py`：通过。

## 2. 现场运行状态与待验收项

1. 主工作树 `main` 未改动；`assets/ai_coach_template/{ac_brief.py,DATA_SCHEMA.md}` 已同步到
   `output/ai coach/`（设置页「生成 / 更新 Agent 引导文件」亦可重建）。
2. 本轮 release 构建复用了主仓 `target/`，`target\release\kovaaks-telemetry.exe` 现为**本修复分支**产物；未拉起 GUI，无残留进程。
3. 待实机验收：① 触发了开局补偿的 `SmoothBot` 局是否进入 7D 聚合与 3D 简报；② 含击杀表 + 暂停局时长是否为真实秒数；
   ③ 连打两局后第二局是否仍为 `incomplete_frame_data=false`；④ 设置页改游戏目录后无需重启即可扫到新 `.perf`。
4. 合入前建议：评审通过后 fast-forward `main`，再跑一次 `scripts/package_release.ps1` 生成新发布包。
