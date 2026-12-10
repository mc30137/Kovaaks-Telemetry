# 当前开发状态与换窗交接单

## 最新闭环功能（2026-12-11，`main`，UI 重构与官方历史整合全套闭环）

- **功能清单**：
  - **导航与图标**：折叠/展开双态左侧一级导航（`56px`/`172px`）+ [nav_icons.rs](src/gui/nav_icons.rs) 6 枚纯 `Painter` 线性图标，下线冗余简洁模式（旧配置静默兼容）。
  - **官方历史只读底座**：[official_history.rs](src/gui/official_history.rs)（`HistoryRunRow` / `RunCapabilities` / `sha256(stem)[..20]` 强关联 + 唯一 1:1 弱容差去重 / 后台增量索引 / `.perf` 24 条目 LRU）+ [perf_watcher.rs](src/collector/perf_watcher.rs) 共享逐秒解码。
  - **历史页双栏与诚实降级**：[history_shell.rs](src/gui/history_shell.rs) + [history_trend.rs](src/gui/history_trend.rs) + [official_detail.rs](src/gui/official_detail.rs)（顶部场景切换弹窗、多局趋势、`>=680pt` 响应式右侧抽屉 / 窄窗前景浮层、可点击置灰 7 Tab 降级卡、`.perf` 局内曲线与合并遥测局直达开关）。
  - **概览 / 评分 / 灵敏度 / AI 教练 / 设置**：[pages/overview.rs](src/gui/pages/overview.rs) 只读官方活跃提示条；[pages/rating.rs](src/gui/pages/rating.rs) 等高双栏卡与完整采集准入；[sens_lab.rs](src/gui/sens_lab.rs) 结论前置 Hero 卡 + 二期 `SensHeroViewModel` 扩展接口；设置页 4 组 `760px` 居中重排。
- **门禁与交付**：`cargo test` 全绿（仅 `QA-BUG-007` 保留 `#[ignore]`）；`cargo build --release --bin kovaaks-telemetry` 与 `--bin dump-inspector` 均 **0 警告**；本地 `target\release\kovaaks-telemetry.exe` 已重编；临时 worktree 已全部清理。
- **二期预留（待下周额度重置）**：`Rating` 新 6 类跨场景能力模型 + `SensLab` 三大类最佳灵敏度算法（渲染层与 `SensHeroViewModel` 接口已就位）。

---

## 主线发布基线（2026-12-10，`v1.3.9`）

- **GitHub Release**：`v1.3.9`（`origin/main` 纯净提交 `6eb6306`，父 `dcf413c`，91 文件；本地全历史归档 `3135a39`，**不直接推送本地 `main`**）。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧语义确认，原探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。
