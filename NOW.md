# 当前开发状态与换窗交接单

## v1.3.8 GitHub 发布基线（2026-12-09）

- 本轮为「慢放场景对账 + 光束判定」专项修复，仅改 2 个源码文件 + 2 条回归测试，零新增依赖、零 schema 变更：
  - `src/collector/perf_watcher.rs`：`.perf` 变速场景（75% SlowMo）时长还原——真实墙钟时长 = `f5.f1 / f5.f10`；`time_scale` 缺失、`NaN`/`0.0` 或超出 `0.05..=20.0` 时回退 `1.0`，避免完整 60 s 帧流被裁成 45 s 引发缺帧。
  - `src/exporter/ai_coach_schema.rs`：`detect_beam_tracking_session` 新增签名三（中位间隔 ≤ `75 ms` 且落在中位 `±10%` 窗口的间隔占比 ≥ 80%），识别 75% 慢放 LG（实机中位 `61.59 ms`、`IQR 4.6%`）；配合 100 ms 定频点击（10 cps）与 40–146 ms 抖动连点的拒绝用例。
- 发布沿用纯净树流程：远端 `origin/main` 与标签 `v1.3.8` 均指向本次纯净树提交 `dcf413c`（`feat(release): v1.3.8 变速场景时长还原与定频慢速光束判据`），父提交为 v1.3.7 发布提交 `fc62dfa`；纯净树 91 文件，本次仅 4 个变更文件（`Cargo.toml` / `Cargo.lock` / `perf_watcher.rs` / `ai_coach_schema.rs`）。本地 `main` 归档提交为 `30604d2`，历史保持独立，不直接推送。
- Release：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.8>；附件 `kovaaks-telemetry-windows-x64.zip`（14,732,361 bytes，SHA-256 `BAE11D7440A9FE8D3703BF2287B08E5AFF9E106C035B4D6E3D3C5128462E1040`）与 `kovaaks-telemetry.exe`（20,103,496 bytes，SHA-256 `5010180718E15E7F482C74041860E4A45D2FB490D7C36A52F39C4D04AEA182A8`），远端 size 与 digest 已核验一致。下次发布以 `dcf413c` 为父提交追加新的纯净树提交。
- 发布前将 `offsets_cache.json` 的纯键序抖动还原为 HEAD 内容（464 类属性集合语义完全一致），避免 1.4 万行噪声进入发布 diff。

## 当前验收门禁（2026-12-09 实测）

- `cargo test`：**304 passed; 0 failed; 1 ignored**（258 lib 单元 + 22 main + 4 `perf_reconcile` + 14 `stash_pairing` + 6 `synthetic_replay`；忽略项为手工截图生成用例）。
- `cargo build --release` 主程序与 `dump-inspector` 双 bin 零警告；`ac_brief.py` 未改动，沿用 v1.3.7 哈希一致状态。
- 发布打包走 `scripts/package_release.ps1`（`dist/` 已刷新）。

## 待办与残留现场状态

- 发布时用户 GUI 进程（PID 43248，启动于 19:20）仍在运行旧版，需自行重启才能使用 v1.3.8。
- 尚待真实桌面人工验收汇总：v1.3.4 遗留点击/光束显示、慢放跳点、真实握姿样本；v1.3.5 AI 教练双栏页/删除对局/字体缩放/计数器兜底；v1.3.6 大字体小屏紧凑顶栏与超宽 16:9 视口裁剪；v1.3.8 慢放 LG 会话是否正常按光束口径导出。
- 分支与未跟踪目录：本地保留功能分支 `codex/v1.3.4-analytics`（`5a3e997`）；工作区未跟踪目录 `Gemini-官方历史决策包/`（私有决策包，不入库）。
- 数据侧回滚备份：`output/ai coach/` 保留 2026-12-08 账本愈合备份（`*.bak-20261208`）；`#1986`（88ms 时间锚点差）与 `11-30` 两局 RefleK's 残余口径说明见 [`docs/archive/AGENTS_history_2026-12.md`](docs/archive/AGENTS_history_2026-12.md)。
- 历史阶段日志与旧发布基线已归档至 [`docs/archive/AGENTS_history_2026-12.md`](docs/archive/AGENTS_history_2026-12.md)，源码路由见 [`PROJECT_INDEX.md`](PROJECT_INDEX.md)。
