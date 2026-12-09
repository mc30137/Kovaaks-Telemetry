# 当前开发状态与换窗交接单

## 当前主线基线（2026-12-10，`main`）

- **合并闭环**：`qa/fix-confirmed-bugs` 已通过终审并快进合入 `main`（至 `aa317e7`）；临时 worktree `Kovaaks Telemetry-QAFIX` 与临时分支 `qa/fix-confirmed-bugs` 已清理完毕。
- **已修复并合入（`QA-BUG-001~006`）**：
  - `src/collector/sce_map_loader.rs`：`find_workshop_root()` 目录回溯（001）、`read_sce_text()` lossy 解码（002）、`load_scenario_map()` 单次扫盘与 `ScenarioMapStatus` 四态显式诊断（003）、`parse_map_scale()` 单位换算与 `finalize_brush()` 整块越界/溢出丢弃（006）。
  - `src/gui/app.rs` / `src/gui/replay_math.rs` / `src/gui/replay_panel.rs`：两处回放加载入口统一走 `apply_scenario_map_to_sequence()`，降级状态落入 `ReplaySequence::map_status` 并由回放页 `scenario_map_degradation_hint()` 显式提示（003）。
  - `src/analytics/switching_analyzer.rs`：击杀因果守卫对齐 `ai_coach_schema`（`weapon_counter_valid` + 同武器正增量、`lmb_pressed` 含首帧、`frame_idx <= kill_frame_idx`、非有限时间过滤与乱序窗口归一化）（004）。
  - `src/exporter/ai_coach_schema.rs`：`passes_beam_continuity_guard()` 三条光束签名统一叠加连续性守卫（005）。
- **挂起在案（`CONFIRMED`）**：`QA-BUG-007`（新版 JSON `[Map Data]` 几何解析待引擎侧 `rotation` 与 `mesh` 基尺寸语义确认；显式诊断已闭环，原探针 `sce_all_map_data_files_must_yield_geometry` 保留 `#[ignore]`）。
- **门禁与构建实测（`main @ aa317e7`）**：
  - `scripts/qa_gate.ps1 -ReleaseBuild` → **PASS**：`cargo test` **368 passed / 0 failed / 2 ignored**（12 套件；忽略项 = 手工截图 + `QA-BUG-007`）；`clippy` **108 = 基线 108**（QA 自有文件 **0 告警**）；`rustfmt` / `py_compile`（4 份脚本全覆盖）/ `sce_census` 全绿。
  - `cargo build --release --bin kovaaks-telemetry` 与 `--bin dump-inspector`：**零警告**，正式 `target\release` 已刷新；无残留 `kovaaks-telemetry.exe` 进程。
- **待人工实机复核**：回放页新版 JSON `[Map Data]` 降级提示样式与此前 v1.3.4–v1.3.8 桌面 UI 验收项。
