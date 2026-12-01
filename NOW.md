# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-12-01）

- **分支**：本地 `main`（`fix/v1.2.5-audit` 已 fast-forward 合入），版本 **v1.2.6**，已发布 GitHub Release（远端 `main` = `cae668d`）。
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

1. 独立工作树 `D:\Agent Workspace\Kovaaks-Telemetry-v125-AuditFix`（`fix/v1.2.5-audit`）**已于 2026-12-01 清理**：
   先行核对 `output/**` 83 个文件全部是主仓的子集（无独有会话），再 `git worktree remove --force` + `git worktree prune`；
   合并分支 `fix/v1.2.5-audit` 已删除（内容合入本地 `main` `4f61416` 与远端 `cae668d`）。
2. **待实机验收（发布后）**：① 60s 局第 25s 才挂载的残局是否标记 `incomplete_frame_data=true`；
   ② 早开火 + 1.3s 结算尾帧的正常 60s 局是否仍为 `false`；③ 含 `[0,0,0]` 菜单预览的局是否不再残留原点帧；
   ④ 1D/7D/30D/AllTime 聚合顶栏不再误报红牌、「历史进化」页出现「最长不脱靶时间」结论；
   ⑤ 设置页改游戏目录后无需重启即可扫到新 `.perf`；⑥ 更新器是否识别 v1.2.6 并通过附件 SHA-256 校验。
3. **已知遗留（非阻塞）**：`trim_frames_to_actual_round` 中 `last_shot_idx` 恒等于末帧（累计计数单调），
   真正的「最后一发」时刻由 `first_max_idx` 代表；当前由 `target_duration` 裁剪 + 右端收紧兜底，结果正确。
   若要启用 1.5s 尾部停火裁剪，需同步评估与 `incomplete_frame_data` 时长下界的耦合（提前停火局会被判残缺），留待后续迭代。
4. **发布流程留档（重要）**：本仓 `main` 与 `origin/main` 是**两条互不相关的历史**（远端为「纯净历史」，剔除
   `output/**` 真实会话、`AGENTS.md` / `NOW.md` / `PROJECT_INDEX.md` / `docs/*.md` 内部文档）。因此**禁止直接
   `git push origin main`**（已实测非快进被拒），也禁止 `git reset --hard` 对齐远端（会删除工作树里被跟踪的真实会话数据）。
   正确做法：以 `origin/main` 为父、用 `git read-tree` + `git update-index --cacheinfo` 从本地 HEAD 取 13 个
   可公开文件（`Cargo.toml/lock`、`src/**`、`assets/ai_coach_template/**`、`kovaaks_mcp_server.py`、`scripts/package_release.ps1`）
   组装树并 `git commit-tree`，再 `git push origin refs/heads/release/vX.Y.Z:refs/heads/main`，最后 `git tag -a` + `gh release create`。

## 3. 发布记录（v1.2.6，2026-12-01）

- **远端 main**：`cae668d`（父 `7311db2`），本地 `main` 仍为 `4f61416`（含内部文档与真实会话，**不要直接推送**）。
- **Release**：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.2.6>（`releases/latest` 302 已指向 v1.2.6）。
- **附件摘要**：`kovaaks-telemetry-windows-x64.zip` = `6BB03D995100C775D8947492DC32781B4079BB71DC52248F82D0889A6D1969DB`；
  `kovaaks-telemetry.exe` = `FD0C29C57983CD1F12561B1077B46CC4E7ED4AC73BBE1FAE3496F9A18B8A9AE5`（与 GitHub 官方 digest 一致）。
