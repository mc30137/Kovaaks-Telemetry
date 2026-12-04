# 当前开发状态与换窗交接单（`NOW.md`）

> 仅在接续开发进度 / 排期 / 跨窗口交接时读取；每次可验收闭环后覆写为 ≤60 行短摘要。

---

## 1. 当前基线快照（2026-12-04）

- **当前分支基线**：`apple-graphite-ui-v2`（融合版，基于 `v1.2.7` / `17432c8` 完成 Apple macOS Graphite Dark UI 架构级重构）。
- **核心架构演进**：
  1. **动态主题与 Gamma 混色（`theme.rs` + `settings.rs`）**：移除全部 `palette::CYAN` / `SKY` / `BORDER_ACCENT` 旧静态常量（0 残留），全库 189 处主题色调用统一走无锁原子函数 `palette::accent()` / `palette::chart_secondary()` 与 Gamma 空间预乘函数 `palette::tint()`；设置页提供 `AccentPreset` 四档预设与自定义双取色器（均带 `#[serde(default)]`，严守双层客观隔离）。
  2. **真粗体与 6 级语义字阶（`RichTextExt::bold` + `type_scale`）**：注册系统 `segoeui.ttf` / `seguisb.ttf` / `msyh.ttc` / `msyhbd.ttc` 双字重链，将 `TextStyle::Heading` 绑定至 `graphite-semibold`，全库 171 处 `.bold()` 渲染真 Semibold 字重且无头单测安全回退。
  3. **五大表面容器原语（`widgets.rs`）**：统一收口为 `show_card` / `show_card_compact`（自动绘制 1px 发丝边 + 顶部 1px `SPECULAR_TOP` 微高光）、`show_inset`（无框次级内嵌块）、`show_canvas`（内凹图表画布）与 `show_tinted_notice`（低饱和语义底 + 左侧 3px 竖条）。
  4. **融合修复闭环**：分段滑块 `render_segmented_control` 与 AI Coach 档位条统一采用逐项 `animate_bool_with_time`（140ms 零重影、折行安全、静置零重绘）；灵敏度 5 阶阶梯卡与热力图四象限格去框并补齐左侧 3px 状态/强度竖条；无头截图画廊常规单测走临时目录烟雾测试（`generate_apple_ui_screenshots` 标记 `#[ignore]` 避免污染工作树）。

## 2. 待人工桌面目视验收（3～5 分钟）

1. **主题切换**：设置 →「主题配色」依次切换 4 档预设并拖动自定义取色器，确认导航条、KPI 圆点、训练日历热力格、图表主辅色实时联动且重启保持。
2. **分段滑块与弹窗**：切换顶部 7 个 Tab 与 AI Coach 顶栏档位条，确认 140ms 柔和过渡无双文字重影；确认 AI Coach 模态与 Tier 3 二级确认弹窗层级正确。
3. **响应式契约**：缩至最小窗口 `960 × 620` 并切换中英双语，确认 Overview 顶部 3 张 104px Bento 微卡与 History 对比 KPI 卡无裁切或异常撑高。

## 3. 长期红线提醒

- 本地 `main` 与远端 `origin/main` 历史独立，**禁止直接 `git push origin main`**；发布走 `git commit-tree` + `release/vX.Y.Z` 纯净树流程。
- 严禁运行 `cargo update`；Agent 严禁在沙盒桌面直接启动 `kovaaks-telemetry.exe`（本地 GUI 运行时使用 `CARGO_TARGET_DIR=target\gate-release`）。
