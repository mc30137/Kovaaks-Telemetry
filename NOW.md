# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-11-30 11:40）

- **主仓位置与分支**：`main @ 5eef72d`（Task J `feat/task-j-round-lifecycle` 与 Task I `6cc8840` 均已合入；功能代码无未提交改动）。
- **本次文档整理（docs/agent）**：
  - 新增 `PROJECT_INDEX.md`（路由索引）、`NOW.md`（本文件）、`docs/DISTILLATION_SOP.md`（两阶段蒸馏 SOP）；
  - `AGENTS.md` 顶部插入 §0（按需路由 / 定时换窗 / 静态宪法与动态进度分离）与 §1.7（高频错题红线），§2.8–2.10 详细过程迁入 `docs/archive/AGENTS_history_2026-11.md`（58.3 KB → 42.0 KB）；
  - AI Coach 模板 `CLAUDE.md` / `AGENTS.md` 改为按需切片读取，并已同步 `output/ai coach/`。
- **自动化门禁（2026-11-30 实测）**：
  - `cargo test`：**`152 passed; 0 failed`**（125 lib + 4 main + 4 `perf_reconcile_test` + 14 `stash_pairing_test` + 5 `synthetic_replay_test`）。
  - `cargo build --release --bin kovaaks-telemetry` / `--bin dump-inspector`：**零警告**（15.5 s / 2.4 s）。
  - `py -m py_compile assets/ai_coach_template/ac_brief.py "output/ai coach/ac_brief.py"`：退出码 `0`。
  - `scripts/package_release.ps1`：已重打包 `dist\kovaaks-telemetry-windows-x64.zip`（12,970,888 B）。
- **最近已完成闭环**：Task G（2D/3D 双模回放）、Task I（碰撞体三态贯穿 + 回放瘦身）、Task J（回合生命周期 + 混合靶形态 + 稳健热力图）。

## 2. 现场运行状态与待清理项

1. **已于 2026-11-30 清理完毕**：
   - 结束残留 GUI PID 4016（旧 task-g worktree 实例），已释放 `Local\KovaaksRoute3TelemetryMutex` 与 `target\release` 文件锁；
   - task-g worktree 中 16 个未入库对局（2026-11-29 两局 1wall / 三局 Tile、2026-11-30 Air Pure 与两局 Tile，含 replay 侧车）已拷回主仓 `output/sessions/`；
   - `git worktree remove` 已删除 `Kovaaks Telemetry-task-g` 与 `Kovaaks Telemetry-task-j`，`git worktree prune` 后仅剩主工作树；
   - 根目录 7 个历史任务 zip 与 handoff 包已移至 `D:\Agent Workspace\Archives\Kovaaks-Tasks-202611\`；
   - `.workbuddy/memory/` 三篇旧日志（2026-11-23 / 24 / 28）已移入 `.workbuddy/memory/archive/`。
2. **当前残留**：无后台 `kovaaks-telemetry.exe`；`dist/` 已与最新 release 产物同步。

## 3. 待人工 / 实机桌面验收清单（无阻塞代码开发任务）

- [ ] **真实桌面 GUI 端到端目视复核**（Agent 严禁在隔离沙盒桌面拉起 GUI）：5 个一级页面（`Overview` / `Rating` / `History` / `Settings` / `SensLab`）与 History 下 8 个 Tab。
- [ ] **旧 Air Pure 会话**：回放时长由 `134.4 s` 自愈裁剪至 `72.9 s`、无赛前菜单预览、胶囊靶为 `R85/H100`；Aimlabs 热力图左下热点外的靶内区域与靶外蓝色光晕清晰可见。
- [ ] **三态形状复核**：`Tile Frenzy`（BOX）、`1wall 6targets small`（SPHERE）的经典热力图、Aimlabs 珠光热力图与双模回放。
- [ ] **盒体实机 `--once` 取证**：进入方块靶场景后运行 `.\target\release\dump-inspector.exe --once`，确认输出 `ActiveCollider: [CurrentBody(CubeBody)] ... Kind=Box`。
- [ ] **新对局复核**：`output/sessions/2026-11-30/Air_Pure_Easier_No_UFO_1796001440.json` 的 `duration_sec` 与 `scenario_budget_sec`、回放侧车体积（应 <180 KB）。
