# AGENTS.md / NOW.md 历史阶段记录归档（2026-12）

> **仅供历史追溯，不作为当前施工依据**；当前发布基线、门禁与现场待办请见根目录 [`NOW.md`](../../NOW.md)，长期架构契约与开发红线见 [`AGENTS.md`](../../AGENTS.md)。

---

## 1. v1.3.6 回放页布局专项修复与 GitHub 发布基线（2026-12-06）

- 本次为回放页布局专项修复，仅改 `src/gui/app.rs` 与 `src/gui/replay_panel.rs`，采集／解算／导出契约零改动，未增依赖：
  - 回放 Tab 屏幕高度 < 920px 自动收起对比栏与 KPI 横幅为单行紧凑摘要（`replay_compact_header_override` 手动覆盖，「展开顶部指标」按钮），腾出完整 16:9 画布高度。
  - 回放页弃用 `TopBottomPanel::show_inside`，改普通垂直 Frame 顺序排版，严格遵守外层 ScrollArea 裁剪；大屏铺满无滚动条，窗口化／高字体缩放干净滚动不重叠顶栏。
  - `set_viewport_height_hint` 由宿主注入外层可用高度，画布自适应。
  - `fit_fpv_viewport_aspect`：画布宽高比 > 2.10 时中央按 16:9 裁出有效 3D FPV 视口，防超宽扁平窗口压扁垂直视场。
  - 新增两条回归测试：超宽 16:9 居中裁剪、回放 Tab 滚动容器内无 panic／无面板泄漏。
- 长期有效契约已蒸馏至 `AGENTS.md` §2.4。

### GitHub 发布基线（v1.3.6）

- 远端 `main` 与标签 `v1.3.6` 均指向发布提交 `60936b2`（`feat(release): v1.3.6 回放页紧凑顶栏、滚动排版重构与超宽 16:9 视口保护`），父提交为 v1.3.5 发布提交 `662a57d`；纯净树 91 文件，本次仅 4 个变更文件（`app.rs` / `replay_panel.rs` / `Cargo.toml` / `Cargo.lock`）。
- Release：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.6>；附件 `kovaaks-telemetry-windows-x64.zip`（14,687,229 bytes，SHA-256 `BF229DCEF089997C8F44B0411F9D8A6F2AD83F4D1F8ED40682D9650DAAD8967E`）与 `kovaaks-telemetry.exe`（20,046,462 bytes，SHA-256 `7696ED14308DA85CEE74FB92F8B7B2B33E5691EFE4ED3C0C344A9696E79E0D1A`），远端附件大小已核验一致。
- 当时门禁（2026-12-06 深夜实测）：`cargo test` **291 passed; 0 failed; 1 ignored**（248 lib 单元 + 19 main + 4 `perf_reconcile` + 14 `stash_pairing` + 6 `synthetic_replay`；忽略项为手工截图生成用例）；`cargo build --release` 主程序与 `dump-inspector` 双 bin 零警告。

---

## 2. 2026-12-08 AI 教练账本对账与复盘水位线修复（已随 v1.3.7 合入发布）

- 现象：GUI 显示全部对局「已分析」，但 Agent 报 36 局未分析、`exported_sessions/` 缺 94 个副本、无回放侧车。
- 根因：① `exported` 账本与磁盘长期脱钩——存储页「清空导出与简报」只删文件、保留 `state/`，而 `load_coach_state` 只做「磁盘补进账本」从不反向剔除；② `ac_brief.py --exported` 只写 `state/coach_state.json`，从不推进 `.state.json` 的 `last_analyzed_ts`，`--status` / `--new` 水位线停在 2026-11-29 18:05。
- 改动（3 个文件，零新增依赖、零 schema 变更）：
  - `src/gui/coach_export.rs`：`scan_exported_files_into_state` 改为返回磁盘副本索引；`load_coach_state` 末尾按索引 `retain` 剔除副本缺失的 `exported` 条目（`analyzed` 不参与对账）；新增 `exported_record_on_disk` 与回归测试 `test_load_coach_state_drops_exported_without_file_but_keeps_analyzed`，并给两条既有测试补上导出副本落盘。
  - `assets/ai_coach_template/ac_brief.py` + `output/ai coach/ac_brief.py`：`cmd_exported_brief` 回写已分析后同步 `mark_analyzed_state(run_ts=...)`。
- 当时门禁：`cargo test` **292 passed / 0 failed / 1 ignored**；`py -m py_compile` 模板与工作区副本退出码均 `0`；`cargo check --release --bins` 无警告。
- 数据侧一次性愈合（已备份、可回滚）：`output/ai coach/.state.json` 水位线推进至 2026-12-06 23:02；备份 `.state.json.bak-20261208`、`state/coach_state.json.bak-20261208`、`manifest.json.bak-20261208`。
- 残留口径：#1986（12-06 23:02 Air CELESTIAL）仍被 `--status` 标为新局——官方 CSV 窗口起点比会话 `timestamp_utc` 晚 88 ms，属两套时间锚点差异，刻意不加容差以免掩盖真实新局；11-30 09:13 / 09:16 两局 RefleK's 轨迹局此前从未被分析，现被水位线覆盖，需要时用 `--run <seq_id>` 单独复盘。
- 刻意未改：L2 不复制侧车的省 Token 策略、存储页清空按钮保留 `state/` 的语义、`--status` 文案；长期契约见 `AGENTS.md` §2.9。
