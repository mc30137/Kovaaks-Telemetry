# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-12-01）

- **分支与工作树**：`fix/v1.2.5-audit`，独立工作树 `D:\Agent Workspace\Kovaaks-Telemetry-v125-AuditFix`
  （按 AGENTS 1.6/1.7.8 在仓库外建树，**未**并入 `main`，待评审后合入）。
- **本轮任务**：先按 `kovaaks_telemetry_v1_2_5_pr1_and_code_review.md` 落地 P0-1～P2-2 共 8 项（已闭环）；
  再按 `kovaaks_telemetry_v1_2_5_second_audit_review.md` 落地二次反例审查的 7 项。
- **首轮 8 项（已闭环，摘要）**：`incomplete_frame_data` 改按 `(official/7).max(350)` 判开局缺口；`Stats.csv` 墙钟时长先扣
  `Pause Duration`；溢写 `capture_gap` 改 `first_mut`；`prepare_round_frames` 以首枪为尾部锚点 + `select_matching_pause_spans`；
  64 KiB 块缓冲；`scan_tx` 改 `Option<PathBuf>`；聚合视图侧车补算连击峰值/角速度；发布包附带 `offsets_cache.json`。
- **二次审查 7 项（本轮）**：
  - **P0-A（`exporter/ai_coach_schema.rs`）**：`incomplete_frame_data` 增加遥测时长**下界**校验
    （`duration_sec >= 5.0 && telemetry + 2.0s < 官方时长`），中途挂载残局不再因漏枪 ≤ 350 发被放行；
    上界 `> 官方 + 1.0s` 与新下界合并为 `duration_mismatch`。
  - **P0-B（`main.rs::trim_frames_to_actual_round`）**：保首枪（`.min(fc)`）后若切片跨度超目标时长，
    从右端收紧到 `start + target`，下界不早于最后一次开火/命中变化帧，消除 `> 官方 + 1.0s` 误判残局。
  - **P1-A（`main.rs`）**：首帧仍在 `[0,0,0]` 时强制 `scan_header`（时间戳已被 `prepare_round_frames` 归零）；
    `remove_confirmed_pauses` 排除「0 开火 + 0 靶 + 相机原点」的纯菜单静止段，`.or_else` 不再误折叠局前菜单。
  - **P1-B（`gui/app.rs`）**：`render_session_header_bar` 的「逐帧数据不完整」红牌加 `agg_opt.is_none()` 前置，
    1D/7D/30D/AllTime 聚合视图不再误报。
  - **P1-C（`gui/comparison_insights.rs`）**：`pair_from_report_and_history` 复用
    `SessionSummaryEntry.max_on_target_streak_ms`（历史取有效均值），「历史进化」页恢复连击峰值对比。
  - **P2-A（`main.rs`）**：挂载瞬间 `active_game_dir` 优先取 `shared_state.kovaaks_game_dir`，回退启动快照。
  - **P2-B（`gui/data.rs` + `gui/app.rs`）**：`load_and_aggregate_same_scenario` 新增 `backfilled` 出参，
    侧车回填的连击峰值由 `ensure_aggregated_view` 写回 `sessions` 缓存（单次懒回填、终身复用）。
- **测试补充**：新增 2 项反例回归（中途挂载残局判残缺、早开火 + 1.3s 结算尾帧不越界）；
  另在既有 `test_pair_from_report_and_history_apples_to_apples` 内补连击峰值断言（不新增用例）。
- **自动化门禁（2026-12-01 实测，工作树，`CARGO_TARGET_DIR=D:\Agent Workspace\Archives\target-v125-auditfix`）**：
  - `cargo test --locked --offline`：**201 passed; 0 failed**（166 lib + 11 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay）。
  - `cargo test --release --locked --offline`：同上 201 全绿。
  - `cargo build --release --locked --offline --bin kovaaks-telemetry --bin dump-inspector`：零警告。

## 2. 现场运行状态与待验收项

1. 主工作树 `main` 未改动；`assets/ai_coach_template/{ac_brief.py,DATA_SCHEMA.md}` 同步状态不变。
2. 本轮构建走独立 `CARGO_TARGET_DIR`，未占用主仓 `target/`；未拉起 GUI，无残留进程与 worktree 之外的临时目录。
3. 待实机验收：① 60s 局第 25s 才挂载的残局是否被标记 `incomplete_frame_data=true`；
   ② 早开火（~0.1s）+ 1.3s 结算尾帧的正常 60s 局是否仍为 `false`；
   ③ 首帧含 `[0,0,0]` 菜单预览的局是否不再残留原点帧/相机瞬移；
   ④ 1D/7D/30D/AllTime 聚合顶栏不再误报红牌，「历史进化」页出现「最长不脱靶时间」结论。
4. 合入前建议：评审通过后 fast-forward `main`，再跑一次 `scripts/package_release.ps1` 生成新发布包。
