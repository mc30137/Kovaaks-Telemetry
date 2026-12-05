# 当前开发状态与换窗交接单（`NOW.md`）

> 仅在接续开发进度 / 排期 / 跨窗口交接时读取；每次可验收闭环后覆写为 ≤60 行短摘要。

---

## 1. 当前基线快照（2026-12-05）

- **当前分支基线**：`main`（已发布 **v1.3.1**；远端 `origin/main` 为纯净开源提交 `77c0dd3`，父提交 `21fea19`）。
- **本轮收尾与合入**：
  1. **初次上手引导（`src/gui/onboarding.rs` / `app.rs` / `settings.rs`）**：4 步引导完成语言与界面密度、保存目录与 KovaaK's 路径、DPI/灵敏度/握法及启动方式；支持在设置页与空历史页重新唤起。
  2. **免 Steam 跟随 KovaaK's 启动（`src/main.rs` / `src/gui/tray.rs` / `src/process/attach.rs`）**：`--monitor` 零显卡占用系统托盘待机 + 3 秒只读进程监听 + `×` 缩回托盘；并在引导页与设置页选项旁明确标注「需跟随 Windows 启动」（写入当前用户 `HKCU\...\Run`）。
  3. **稳定性与目标过滤（`src/main.rs` / `src/collector/memory_sampler.rs`）**：修复游戏运行中关闭遥测卡死；过滤 `InvinciblePlayer` 不可伤物理辅助 Bot（`Launcher*` / `Repel *`）。
- **自动化门禁（`--release --locked --offline`，`target\gate-release`）**：
  - `cargo test`：**220 passed, 0 failed, 1 ignored**（184 lib + 12 main + 4 `perf_reconcile_test` + 14 `stash_pairing_test` + 6 `synthetic_replay_test`）。
  - `cargo build --release --locked --offline --bin kovaaks-telemetry --bin dump-inspector`：零警告、零错误。

## 2. 发布记录（v1.3.1，2026-12-05）

- **远端 `origin/main`**：`77c0dd3`（90 个纯净开源文件，不含 `output/`、内部文档与运行时 `app_icon.ico`）。
- **Release**：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.1>
- **附件 SHA-256**：
  - `kovaaks-telemetry-windows-x64.zip` = `C8592A54F7F0FB16C91295637A978DCF9566BCA79BDB6DA1E24B692464B9F9E8`
  - `kovaaks-telemetry.exe` = `A4FA33DC92268334DA8A2CDE3F1ABBD1C13959149C0C4F92DD60F4F5FA5104F6`
- **桌面运行态注意**：发布时检测到桌面 GUI 正在运行（PID 37452），按铁律未强杀、未覆盖 `target\release\kovaaks-telemetry.exe`；`v1.3.1` 最新成品位于 `dist\` 与 `target\gate-release\release\`（可在应用内点击检查更新升级，或关闭旧窗口后复制覆盖）。

## 3. 长期红线提醒

- 本地 `main` 与远端 `origin/main` 历史独立，**禁止直接 `git push origin main`**；发布走 `git commit-tree` + `release/vX.Y.Z` 纯净树流程。
- 严禁运行 `cargo update`；Agent 严禁在沙盒桌面直接启动 `kovaaks-telemetry.exe`（本地 GUI 运行时使用 `CARGO_TARGET_DIR=target\gate-release`）。
