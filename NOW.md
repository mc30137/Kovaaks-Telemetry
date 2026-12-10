# 当前开发状态与换窗交接单

## UI 重构分支进度（`feat/ui-redesign-foundation`，2026-12-10）

- **包 B3a 已完成（`feat/b3a-history-trend`，待合入）**：`src/gui/history_trend.rs`（新文件 1260 行，含 14 条单测）承接历史页多局趋势图，`history_shell.rs` 仅保留 `#[path]` 子模块挂载与 `render_history_trend_strip` 接线（**未改 `mod.rs` / `app.rs`**）。
  - 视觉：整数 Y 轴刻度（1/2/2.5/5×10^k）、X 轴首末锚点贴边对齐、渐变面积 + Catmull-Rom 平滑折线、PB 参考线左侧带底片标签、悬停竖参考线与浮动信息卡。
  - 语义：`●` 完整 / `○` 官方 / 菱形 缺帧·仅回填；金色=全历史 PB、次级=完整 PB（**仅分数轴**，同值只画一条）；缺值断线不补零；悬停卡显示时间/来源/分数/命中率/TTK/当前指标；点击节点只回传 `SelectRun(RunId)`。
  - 门禁实测：`cargo test` **426 passed / 0 failed / 2 ignored**（新增 14 条全绿）；`cargo build --release` 双 bin 零警告；`clippy` 新文件 **0 告警**（`history_shell.rs` 仅 2 条既有告警，未新增）。
  - worktree：`D:\Agent Workspace\Kovaaks-WT-ui-redesign-B3a`（合入后须 `git worktree remove --force` + `git worktree prune`）。

## 当前主线基线（2026-12-10，`main`，已发布 v1.3.9）

- **发布状态**：`v1.3.9` 已推送 `origin/main` 并发布为 Latest Release：<https://github.com/mc30137/Kovaaks-Telemetry/releases/tag/v1.3.9>
  - 纯净发布提交 `6eb6306`（父 `dcf413c`，91 文件，仅 11 个变更：`Cargo.toml` / `Cargo.lock` 升版 + 9 个 `src/` 修复文件）。
  - 本地 `main` 归档提交 `3135a39`（升版 + `qa/last_gate_report.json`）；本地全历史与远端压缩历史无共同祖先，**不直接推送本地 `main`**。
  - 附件（远端 size / digest 已核验一致）：
    - `kovaaks-telemetry-windows-x64.zip` = 15,059,715 B，SHA-256 `6F9222102C4BF7D0C8D33507CE705B479F9FFFFF97590B53AC8653EFC972BFAF`
    - `kovaaks-telemetry.exe` = 20,085,391 B，SHA-256 `ECD9E7E0E01BE8D8DE519D327F5426BCEA89FBDED81123766E30DA5C1594B81E`
  - 发布说明：`dist/release_notes_v1.3.9.md`。
- **已修复并发布（`QA-BUG-001~006`）**：
  - `src/collector/sce_map_loader.rs`：`find_workshop_root()` 目录回溯（001）、`read_sce_text()` lossy 解码（002）、`load_scenario_map()` 单次扫盘与 `ScenarioMapStatus` 四态显式诊断（003）、`parse_map_scale()` 单位换算与 `finalize_brush()` 整块越界/溢出丢弃（006）。
  - `src/gui/app.rs` / `src/gui/replay_math.rs` / `src/gui/replay_panel.rs`：两处回放加载入口统一走 `apply_scenario_map_to_sequence()`，降级状态落入 `ReplaySequence::map_status` 并由回放页 `scenario_map_degradation_hint()` 显式提示（003）。
  - `src/analytics/switching_analyzer.rs`：击杀因果守卫对齐 `ai_coach_schema`（`weapon_counter_valid` + 同武器正增量、`lmb_pressed` 含首帧、`frame_idx <= kill_frame_idx`、非有限时间过滤与乱序窗口归一化）（004）。
  - `src/exporter/ai_coach_schema.rs`：`passes_beam_continuity_guard()` 三条光束签名统一叠加连续性守卫（005）。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧 `rotation` 与 `mesh` 基尺寸语义确认；显式诊断已闭环，原探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。
- **门禁实测（发布前，`main @ 9f34c61` + 升版）**：
  - `scripts/qa_gate.ps1 -ReleaseBuild` → **PASS**：`cargo test` **368 passed / 0 failed / 2 ignored**（12 套件；忽略项 = 手工截图 + `QA-BUG-007`）；`clippy` **108 = 基线 108**（QA 自有文件 **0 告警**）；`rustfmt` / `py_compile`（4 份脚本全覆盖）/ `sce_census` 全绿。
  - `scripts/package_release.ps1`：`target\release` 双 bin **零警告**（v1.3.9），`dist\` 已刷新；发布前后均无残留 `kovaaks-telemetry.exe` 进程。
- **下次发布约定**：沿用纯净树流程 —— 以 `origin/main`（当前 `6eb6306`）为父，用临时 `GIT_INDEX_FILE` 从上一版标签树 `read-tree` 后仅 `update-index` 发布文件集（保持 91 文件口径，**不含** `AGENTS.md` / `NOW.md` / `PROJECT_INDEX.md` / `docs/archive` / `output/` / `qa/` / 新增 QA 测试与 `.sce` 夹具），`commit-tree` → 推 `main` → 打标签 → `gh release create`。
- **待人工实机复核**：回放页新版 JSON `[Map Data]` 降级提示样式，以及此前 v1.3.4–v1.3.8 桌面 UI 验收项；用户若正运行旧版 GUI 需重启以加载 v1.3.9。
- **工作区残留**：`Gemini-官方历史决策包/` 保持未跟踪、未纳入发布。
