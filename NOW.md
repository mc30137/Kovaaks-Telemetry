# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-12-01）

- **分支**：`feat/ai-replay-tiers`（基于本地 `main` `2bf730c`，主提交 `8406037` + 共享档位条、按档位瘦身落盘、Token 明细化与行内按钮点击修复）。
- **本轮任务**：修复对局列表右侧「三档完整回放」按钮被整行点击吞噬导致无法点击的 Bug，并将按钮更名为「导出完整回放」（`Export Full Replay`）。
- **本轮改动摘要**：
  - `src/gui/coach_export.rs`：移除整行后置 `row_resp.response.interact(Sense::click())`，拆分为左列 `info_resp` 与右列剩余空白 `spacer_resp`（互不遮挡按钮）；按钮更名「导出完整回放」，新增无头点击回归 `row_full_replay_button_click_opens_tier3_confirm_modal`。
  - `kovaaks_mcp_server.py` & `assets/ai_coach_template/`（已双写至 `output/ai coach/`）：支持 `export_replay_tier` 自动跟随与 `replay_ai_digest` / `shot_events_compact_csv` 复用。
- **自动化门禁（2026-12-01 实测）**：
  - `cargo test`（`CARGO_TARGET_DIR=target\gate-release`）：**207 passed; 0 failed**（172 lib + 11 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay）。
  - `cargo build --release --bin kovaaks-telemetry --bin dump-inspector`：`target\gate-release\` 与默认 `target\release\` 均 **0 warning**。
  - `py -m py_compile`、`ac_brief.py`、`kovaaks_mcp_server.py` 与模板 SHA-256 校验全部通过。

## 2. 现场运行状态与待验收项

1. **桌面运行态**：默认 `target\release\kovaaks-telemetry.exe` 已更新至最新版本，可直接双击启动体验。
2. **待实机验收（人工桌面）**：打开 AI 教练弹窗 → 点击任意对局右侧「导出完整回放」确认正常弹出确认框且不误勾选该行；验收无误后决定是否提交当前改动并合入本地 `main` 发版。
3. **已知遗留（非阻塞）**：`trim_frames_to_actual_round` 中 `last_shot_idx` 恒等于末帧（累计计数单调），真正最后一发时刻为 `first_max_idx`；当前由 `target_duration` 裁剪 + 右端收紧兜底，结果正确。
4. **发布流程留档（重要）**：本仓 `main` 与 `origin/main` 是**两条互不相关的历史**（远端为「纯净历史」，剔除 `output/**` 真实会话、`AGENTS.md` / `NOW.md` / `PROJECT_INDEX.md` / `docs/*.md` 内部文档）。因此**禁止直接 `git push origin main`**，也禁止 `git reset --hard` 对齐远端。正确做法：以 `origin/main` 为父、用 `git read-tree` + `git update-index --cacheinfo` 从本地 HEAD 取可公开文件（`Cargo.toml/lock`、`src/**`、`assets/ai_coach_template/**`、`kovaaks_mcp_server.py`、`scripts/package_release.ps1`）组装树并 `git commit-tree`，再 `git push origin refs/heads/release/vX.Y.Z:refs/heads/main`，最后 `git tag -a` + `gh release create`。

## 3. 发布记录（v1.2.6，2026-12-01）

- **远端 main**：`cae668d`（父 `7311db2`），本地 `main` 为 `2bf730c`（含内部文档与真实会话，**不要直接推送**）。
- **Release**：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.2.6>（`releases/latest` 302 已指向 v1.2.6）。
- **附件摘要**：`kovaaks-telemetry-windows-x64.zip` = `6BB03D995100C775D8947492DC32781B4079BB71DC52248F82D0889A6D1969DB`；`kovaaks-telemetry.exe` = `FD0C29C57983CD1F12561B1077B46CC4E7ED4AC73BBE1FAE3496F9A18B8A9AE5`。
