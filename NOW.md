# 当前开发状态与换窗交接单

## v1.3.6 发布完成（2026-12-06 深夜）

- 本次为回放页布局专项修复，仅改 `src/gui/app.rs` 与 `src/gui/replay_panel.rs`，采集／解算／导出契约零改动，未增依赖：
  - 回放 Tab 屏幕高度 < 920px 自动收起对比栏与 KPI 横幅为单行紧凑摘要（`replay_compact_header_override` 手动覆盖，「展开顶部指标」按钮），腾出完整 16:9 画布高度。
  - 回放页弃用 `TopBottomPanel::show_inside`，改普通垂直 Frame 顺序排版，严格遵守外层 ScrollArea 裁剪；大屏铺满无滚动条，窗口化／高字体缩放干净滚动不重叠顶栏。
  - `set_viewport_height_hint` 由宿主注入外层可用高度，画布自适应。
  - `fit_fpv_viewport_aspect`：画布宽高比 > 2.10 时中央按 16:9 裁出有效 3D FPV 视口，防超宽扁平窗口压扁垂直视场。
  - 新增两条回归测试：超宽 16:9 居中裁剪、回放 Tab 滚动容器内无 panic／无面板泄漏。
- v1.3.5 及以前功能基线见上一节发布记录与 `docs/archive/`；AI 教练双栏页、删除对局、字体缩放、计数器兜底等仍待实机人工验收。

## v1.3.6 GitHub 发布基线（2026-12-06）

- 远端 `main` 与标签 `v1.3.6` 均指向发布提交 `60936b2`（`feat(release): v1.3.6 回放页紧凑顶栏、滚动排版重构与超宽 16:9 视口保护`），父提交为 v1.3.5 发布提交 `662a57d`；纯净树 91 文件，本次仅 4 个变更文件（app.rs / replay_panel.rs / Cargo.toml / Cargo.lock）。
- Release：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.6>；附件 `kovaaks-telemetry-windows-x64.zip`（14,687,229 bytes，SHA-256 `BF229DCEF089997C8F44B0411F9D8A6F2AD83F4D1F8ED40682D9650DAAD8967E`）与 `kovaaks-telemetry.exe`（20,046,462 bytes，SHA-256 `7696ED14308DA85CEE74FB92F8B7B2B33E5691EFE4ED3C0C344A9696E79E0D1A`），远端附件大小已核验一致。
- 本地与远端 main 历史独立，发布沿用纯净树流程，不直接推送本地 main。下次发布以 `60936b2` 为父提交追加新的纯净树提交。

## 验收门禁（2026-12-06 深夜实测）

- `cargo test`：**291 passed; 0 failed; 1 ignored**（248 lib 单元 + 19 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay；忽略项为手工截图生成用例）。
- `cargo build --release` 主程序与 dump-inspector 双 bin 零警告（Windows GNU 离线锁版本）；本次未改 Python 脚本，模板与工作区副本沿用 v1.3.5 校验状态。
- 发布打包走 `scripts/package_release.ps1`，dist 产物与独立 exe 附件均已刷新。

## 待办与残留状态

- 本轮构建前检查无 kovaaks-telemetry 进程，当前亦无残留 GUI；用户需自行启动新版。
- 尚待真实桌面人工验收：点击与光束各一局显示、慢放跳点、真实握姿样本（v1.3.4 遗留）；v1.3.5 AI 教练双栏页／删除对局／字体缩放／计数器兜底；v1.3.6 大字体小屏紧凑顶栏与超宽窗口 16:9 裁剪实机表现。
- 功能分支 `codex/v1.3.4-analytics`（`5a3e997`）保留未删；v1.3.6 源码已提交本地 main 归档。
- 源码入口与文件路由见 PROJECT_INDEX.md。