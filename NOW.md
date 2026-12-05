# 当前开发状态与换窗交接单（`NOW.md`）

> 仅在接续开发进度 / 排期 / 跨窗口交接时读取；每次可验收闭环后覆写为 ≤60 行短摘要。

---

## 1. 当前基线快照（2026-12-05）

- **当前分支基线**：`main`（已快进合入石墨深灰 UI v2，基于 `v1.2.7` / `17432c8`；远端 `origin/main` 仍为纯净开源提交 `7afe1a8`）。
- **本轮收尾与合入**：
  1. **动态主题与 Gamma 混色（`theme.rs` + `settings.rs`）**：全库主题色统一走无锁原子函数 `palette::accent()` / `palette::chart_secondary()` 与 `palette::tint()`；`AccentPreset` 四档预设与自定义双取色器（`#[serde(default)]`）已全部统一启用高辨识度冷暖热力图配色（`aimlabs_thermal_color` + 固定图例色），并移除主题配色展示文案中的相关品牌描述，同时保留旧配置 `serde` key 兼容。
  2. **真粗体、6 级字阶与五大容器原语（`widgets.rs`）**：`show_card` / `show_card_compact` / `show_inset` / `show_canvas` / `show_tinted_notice` 统一收口，分段滑块与 AI Coach 档位条采用 140ms 平滑过渡。
  3. **分支与工作树清理**：已移除 `Kovaaks Telemetry-AppleUI`、`Kovaaks Telemetry-AppleUI2` 两个临时 worktree 并 `prune`；已清理所有废弃本地分支，本地仅保留 `main`（所有 `v1.2.*` tag 与 `origin/main` 完整保留）。
  4. **D1 应用图标集成与固定到「开始」屏幕**：新增透明圆角多尺寸 `assets/app_icon.ico`（16/24/32/48/64/256px）与 `assets/app_icon.png`；通过零依赖 `build.rs` 生成 PE64 `.rsrc` COFF 目标文件嵌入 `kovaaks-telemetry.exe`，在 `src/gui/mod.rs` 零依赖解码 64×64 帧接入 `ViewportBuilder::with_icon`；并在「软件设置 → 启动方式」卡片新增一键「固定到“开始”屏幕 / 刷新图标 / 打开快捷方式位置 / 移除」功能（`src/gui/settings.rs` + `src/gui/app.rs`）。

## 2. 待人工桌面目视验收（3～5 分钟）

1. **主题与热力图配色**：设置 →「主题配色」依次切换 4 档预设并拖动自定义取色器，确认界面强调色联动正常，且 3D 热力球与经典靶面图例始终保持高辨识度冷暖配色。
2. **分段滑块与弹窗**：切换顶部 7 个 Tab 与 AI Coach 顶栏档位条，确认 140ms 柔和过渡无双文字重影；确认 AI Coach 模态与 Tier 3 二级确认弹窗层级正确。
3. **响应式契约**：缩至最小窗口 `960 × 620` 并切换中英双语，确认 Overview 顶部 3 张 104px Bento 微卡与 History 对比 KPI 卡无裁切或异常撑高。
4. **D1 图标与开始菜单固定**：双击 `target\release\kovaaks-telemetry.exe` 确认任务栏与窗口左上角显示 D1 蓝白同心准星靶 + 燕尾红箭头图标；在「设置 → 启动方式」点击「固定到“开始”屏幕」后按 `Win` 键确认带新图标的 `KovaaK's Aim Telemetry Coach` 快捷方式可用。

## 3. 长期红线提醒

- 本地 `main` 与远端 `origin/main` 历史独立，**禁止直接 `git push origin main`**；发布走 `git commit-tree` + `release/vX.Y.Z` 纯净树流程。
- 严禁运行 `cargo update`；Agent 严禁在沙盒桌面直接启动 `kovaaks-telemetry.exe`（本地 GUI 运行时使用 `CARGO_TARGET_DIR=target\gate-release`）。
