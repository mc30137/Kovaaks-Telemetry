# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-12-01）

- **分支**：`feat/ai-replay-tiers`（本地 `main` 已快进对齐），版本 **v1.2.7**，已发布 GitHub Release（远端 `origin/main` = `7afe1a8`）。
- **本轮任务**：AI Coach 三档高密度回放导出（顶栏全局共享档位条、本地 Agent 按档位瘦身落盘、Token 千分位明细与按钮旁预估、「导出完整回放」点击吞噬修复与弹窗遮罩分层修复）并发布 `v1.2.7`。
- **自动化门禁（2026-12-01 实测，`--release --locked --offline`）**：
  - `cargo test --release --locked --offline`（`CARGO_TARGET_DIR=target\gate-release`）：**207 passed; 0 failed**（172 lib + 11 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay）。
  - `cargo build --release --locked --offline --bin kovaaks-telemetry --bin dump-inspector`：**0 warning**。
  - `py -m py_compile`、`ac_brief.py`、`kovaaks_mcp_server.py` 与模板 SHA-256 校验全部通过。

## 2. 现场运行状态与待验收项

1. **桌面运行态注意**：发布时检测到本地有旧版 `kovaaks-telemetry.exe`（PID 52180）在运行，遵守铁律**未强杀**、未覆盖 `target\release\`；可通过应用内自动更新升级至 `v1.2.7`，或关闭窗口后跑 `cargo build --release --bin kovaaks-telemetry` 更新默认目录。
2. **已知遗留（非阻塞）**：`trim_frames_to_actual_round` 中 `last_shot_idx` 恒等于末帧（累计计数单调），真正最后一发时刻为 `first_max_idx`；当前由 `target_duration` 裁剪 + 右端收紧兜底，结果正确。
3. **发布流程留档（重要）**：本仓 `main` 与 `origin/main` 是**两条互不相关的历史**（远端为「纯净历史」，剔除 `output/**` 真实会话、`AGENTS.md` / `NOW.md` / `PROJECT_INDEX.md` / `docs/*.md` 内部文档）。因此**禁止直接 `git push origin main`**，也禁止 `git reset --hard` 对齐远端。正确做法：以 `origin/main` 为父、用 `git read-tree` + `git update-index --cacheinfo` 从本地 HEAD 取可公开文件（`Cargo.toml/lock`、`src/**`、`assets/ai_coach_template/**`、`kovaaks_mcp_server.py`、`scripts/package_release.ps1`）组装树并 `git commit-tree`，再 `git push origin refs/heads/release/vX.Y.Z:refs/heads/main`，最后 `git tag -a` + `gh release create`。

## 3. 发布记录（v1.2.7，2026-12-01）

- **远端 `origin/main`**：`7afe1a8`（父 `cae668d`，仅含纯净开源文件）；本地 `main` 与 `feat/ai-replay-tiers` 同步指向含内部文档与会话的本地最新提交（**不要直接推送本地 `main`**）。
- **Release**：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.2.7>
- **附件摘要**：
  - `kovaaks-telemetry-windows-x64.zip` = `A30A5407BAD70E1C8315434F93A39F4BE6085CBB8026F8D24A516587EAC3CD26`
  - `kovaaks-telemetry.exe` = `D0059D97F7E613B069477A102CD57C4E8B9D4900C7E49882BFEE86766FF33AF0`
