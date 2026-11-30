# 当前开发状态与换窗交接单（`NOW.md`）

> **读取规则**：仅在**接续开发进度、排期或跨窗口交接**时读取本文件；纯只读分析或局部代码检索无需读取。
> **更新规则**：每次完成可验收闭环准备换窗前，用短摘要覆写本文件（≤60 行，不堆叠历史流水账）。

---

## 1. 当前基线快照（2026-12-01）

- **版本与分支**：`main`（`v1.2.5`，已合入 PR #2 / Issue #1 八项修复并保留双模 UI + 7-Tab 看板）。
- **本轮新增与改造（`v1.2.5`）**：
  - **采集溢写与暂停折叠（`ring_buffer.rs`、`main.rs`、`types.rs`）**：已开火回合超 60,000 帧溢写至私有临时文件（上限 256 MiB）；仅当静止区间数量与时长均匹配 `Stats.csv` 时折叠暂停并扣除暂停期鼠标事件，否则置 `capture_gap = true` / `incomplete_frame_data`。
  - **异步解耦、写句柄重试与原子落盘（`perf_watcher.rs`、`main.rs`、`app.rs`）**：目录扫描与顺序分析导出移出 500 Hz 采样线程；成绩文件按 `FILE_SHARE_READ` 打开、失败重试，主成绩等待配套 CSV 750 ms 宽限期；输出按源摘要去重并原子提交，失败反馈至侧栏 `export_error`。
  - **指标与教练过滤（`tracking_analyzer.rs`、`ai_coach_schema.rs`、`sens_lab.rs`、`pages.rs`、`coach_export.rs`、`data.rs`、`assets/ai_coach_template/`）**：整局跟枪在靶率按目标可观测时间计算；`raw_input_rate_hz` 按实测 `WM_INPUT` 计数增量计算；灵敏度诊断按中位数差值判方向并严限当前 `cm/360° ±1.0 cm` 内 ≥3 局；不完整局跳过评分/导出/聚合/3D 教练筛选。
  - **更新包 SHA-256 校验与零依赖原语（`updater.rs`、`settings.rs`、`temp_util.rs`）**：安装前校验 GitHub Release API 附件官方 SHA-256 摘要，启动及检查更新改用缓存的本地 EXE SHA-256 校验版本身份；以零依赖 `src/temp_util.rs` 替代 `tempfile`，兼容 GNU 工具链。
- **自动化门禁（2026-12-01 实测）**：
  - `cargo test --locked --offline`：**193 passed; 0 failed**（162 lib + 7 main + 4 perf_reconcile + 14 stash_pairing + 6 synthetic_replay）。
  - `cargo build --release --locked --offline`：`kovaaks-telemetry` 与 `dump-inspector` 双二进制直出 `target\release\`。

## 2. 现场运行状态与待验收项

1. 无后台 `kovaaks-telemetry.exe` / `dump-inspector.exe` 残留进程，无额外 worktree。
2. 待实机验收：真实对局 500 Hz 采样间隔 P95/P99、长暂停跨段、以及从旧版本一键自更新（含 SHA-256 核验与重启）。
3. **v1.2.5 已公开发布（2026-12-01）**：公开仓 `origin/main` 快进至纯净发布提交 `7311db2`（剔除内部文档与 `output/`），标签 `v1.2.5` 重指该提交；GitHub Release 已发布（zip + 独立 exe，官方 SHA-256 摘要与本地一致），Issue #1 自动关闭，PR #2 已致谢关闭。
