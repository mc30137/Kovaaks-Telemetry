# 当前开发状态与换窗交接单（`NOW.md`）

> 仅在接续开发进度 / 排期 / 跨窗口交接时读取；每次可验收闭环后覆写为 ≤60 行短摘要。

---

## 1. 当前基线快照（2026-12-05）

- **当前分支基线**：`main`（已发布 **v1.3.0**；远端 `origin/main` 为纯净开源提交 `d6bc998`，父提交 `7afe1a8`）。
- **本轮收尾与合入**：
  1. **石墨深灰 UI v2（`theme.rs` / `widgets.rs` / `settings.rs`）**：动态主题配色（4 档预设 + 自定义双取色器，全主题统一高辨识度冷暖热力图配色）、系统双字重真粗体与 6 级语义字阶、五大表面容器原语及 140ms 分段滑块。
  2. **D1 应用图标与开始菜单固定（`build.rs` / `mod.rs` / `settings.rs` / `app.rs`）**：透明圆角多尺寸图标零依赖 PE64 `.rsrc` 嵌入 `.exe` 与运行期 64×64 窗口图标；设置页支持一键固定到 Windows「开始」菜单/开始屏幕、刷新图标、定位快捷方式与移除。
  3. **窗口化 KPI 数据卡对齐修复（`widgets.rs` / `app.rs`）**：`KPI_CARD_HEIGHT` / `KPI_CARD_HEIGHT_COMPARE` 统一等高、`Layout::top_down(Align::LEFT)` 消除长值折行拉散、单行截断/自动缩字号与响应式对称分行（`3×2` / `2×3` / `4+3`）。
- **自动化门禁（`--release --locked --offline`，`target\gate-release`）**：
  - `cargo test`：**214 passed, 0 failed, 1 ignored**（179 lib + 11 main + 4 `perf_reconcile_test` + 14 `stash_pairing_test` + 6 `synthetic_replay_test`）。
  - `cargo build --release --locked --offline --bin kovaaks-telemetry --bin dump-inspector`：零警告、零错误。

## 2. 发布记录（v1.3.0，2026-12-05）

- **远端 `origin/main`**：`d6bc998`（85 个纯净开源文件，不含 `output/`、内部文档与运行时 `app_icon.ico`）。
- **Release**：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.0>
- **附件 SHA-256**：
  - `kovaaks-telemetry.exe` = `3778ACA4AA3AB0FCC159CA4B947E18912A8FD0AB89B4A3302E1540164E617455`
  - `kovaaks-telemetry-windows-x64.zip` = `CD6F5161DA7D5AAC084BB2756E07AD293AD4A616A2BAEB254E349F68C7A53CC1`
- **桌面运行态注意**：发布时检测到桌面 GUI 正在运行，按铁律未强杀、未覆盖 `target\release\kovaaks-telemetry.exe`；`v1.3.0` 最新成品位于 `dist\` 与 `target\gate-release\release\`（可通过应用内自动更新升级，或关闭旧窗口后复制/重编）。

## 3. 长期红线提醒

- 本地 `main` 与远端 `origin/main` 历史独立，**禁止直接 `git push origin main`**；发布走 `git commit-tree` + `release/vX.Y.Z` 纯净树流程。
- 严禁运行 `cargo update`；Agent 严禁在沙盒桌面直接启动 `kovaaks-telemetry.exe`（本地 GUI 运行时使用 `CARGO_TARGET_DIR=target\gate-release`）。
