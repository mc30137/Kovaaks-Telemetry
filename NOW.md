# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-12-01）

- **分支**：`main`（`fix/v1.2.5-audit` 已 fast-forward 合入），版本 **v1.2.6**，已发布 GitHub Release。
- **本轮任务**：两轮反例审查（`..._pr1_and_code_review.md` 8 项 + `..._second_audit_review.md` 7 项）+ `..._final_signoff_review.md` 签收。
- **本轮改动摘要**：
  - **首轮 8 项**：`incomplete_frame_data` 改按 `(official/7).max(350)` 判开局缺口；`Stats.csv` 墙钟时长先扣 `Pause Duration`；
    溢写 `capture_gap` 改 `first_mut`；`prepare_round_frames` 以首枪为尾部锚点 + `select_matching_pause_spans`；64 KiB 块缓冲；
    `scan_tx` 改 `Option<PathBuf>`；聚合视图侧车补算连击峰值/角速度；发布包附 `offsets_cache.json`。
  - **二次审查 7 项**：`incomplete_frame_data` 补遥测时长下界（`官方 >= 5.0s` 且 `telemetry + 2.0s < 官方`）；
    `trim_frames_to_actual_round` 保首枪后从右端收紧结算尾帧；首帧在原点时强制 `scan_header`；
    `remove_confirmed_pauses` 排除纯菜单原点静止段；聚合视图不挂单局红牌；历史对比复用
    `SessionSummaryEntry.max_on_target_streak_ms`；挂载瞬间 `active_game_dir` 优先取 `shared_state`；
    侧车回填连击峰值写回 `sessions` 缓存。
- **自动化门禁（2026-12-01 实测，主工作树，`--locked --offline`）**：
  - `cargo test --release`：**201 passed; 0 failed**（166 lib + 11 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay）。
  - `cargo build --release --bin kovaaks-telemetry --bin dump-inspector`：零警告。
  - `scripts/package_release.ps1`：产出 `dist/kovaaks-telemetry-windows-x64.zip`（含 `offsets_cache.json`）。

## 2. 现场运行状态与待验收项

1. 独立工作树 `D:\Agent Workspace\Kovaaks-Telemetry-v125-AuditFix`（`fix/v1.2.5-audit`）已合入，可随时
   `git worktree remove --force` + `git worktree prune` 清理。
2. **待实机验收（发布后）**：① 60s 局第 25s 才挂载的残局是否标记 `incomplete_frame_data=true`；
   ② 早开火 + 1.3s 结算尾帧的正常 60s 局是否仍为 `false`；③ 含 `[0,0,0]` 菜单预览的局是否不再残留原点帧；
   ④ 1D/7D/30D/AllTime 聚合顶栏不再误报红牌、「历史进化」页出现「最长不脱靶时间」结论；
   ⑤ 设置页改游戏目录后无需重启即可扫到新 `.perf`。
3. **已知遗留（非阻塞）**：`trim_frames_to_actual_round` 中 `last_shot_idx` 恒等于末帧（累计计数单调），
   真正的「最后一发」时刻由 `first_max_idx` 代表；当前由 `target_duration` 裁剪 + 右端收紧兜底，结果正确。
   若要启用 1.5s 尾部停火裁剪，需同步评估与 `incomplete_frame_data` 时长下界的耦合（提前停火局会被判残缺），留待后续迭代。
4. **发布流程留档**：`chore(release)` 提交 → `git tag v1.2.x` → `git push origin main --tags`
   → `gh release create <tag> dist\kovaaks-telemetry-windows-x64.zip target\release\kovaaks-telemetry.exe --notes-file ...`
