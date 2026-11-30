# Task J 验收与真实数据实测记录（2026-11-30）

> 分支：`feat/task-j-round-lifecycle`；基线：Task I `6cc8840`。
> 本文只记录 Task J 的可复核结果，不替代真实桌面 GUI 人工验收。

## 1. 自动化门禁

- `cargo test`：**140 passed / 0 failed**
  - 113 lib 单元测试
  - 4 main（含 `test_trim_removes_menu_preview_and_empty_countdown`、`test_trim_early_first_shot_still_respects_actual_duration`）
  - 4 `perf_reconcile_test`
  - 14 `stash_pairing_test`
  - 5 `synthetic_replay_test`
- `CARGO_TARGET_DIR=target\gate-release cargo build --release --bin kovaaks-telemetry`：零警告
- `CARGO_TARGET_DIR=target\gate-release cargo build --release --bin dump-inspector`：零警告

## 2. Air Pure 真实 Stats.csv 解析

输入：`Air Pure Easier No UFO - Challenge - 2026.11.30-09.17.20 Stats.csv`

| 字段 | 值 |
| :--- | :--- |
| `duration_sec`（修正后） | 72.025 |
| `scenario_budget_sec`（原 `.perf` 预算） | 1000.0 |
| `csv_wall_duration_sec` | 72.025 |
| `csv_fight_time_sec` | 69.773003 |
| `official_shots_fired` | 6777 |
| `official_shots_hit` | 4000 |
| `official_kills` | 4 |
| `official_score` | 927.976064 |

## 3. 旧 Air Pure 回放侧车自愈

输入：`output/sessions/2026-11-30/Air_Pure_Easier_No_UFO_1796001440.replay.json`

| 字段 | 修复前 | 修复后 |
| :--- | :--- | :--- |
| `duration_ms` | 134416 | 72852 |
| 赛前前缀 | 0（含菜单预览） | 裁剪 `61564 ms` |
| `cam_keys[0]` | `(0, [-696, -4, 289])` | `(0, [0, 0, 369])` |
| `events` 数量 | 33 | 22 |
| 最大事件时间 | 135165 | 72852 |
| target 12 几何 | `CAPSULE R85/H15` | `CAPSULE R85/H100` |

## 4. Aimlabs 热力图

旧报告：`tracking_density_grid` 单格 `(row=14, col=9) = 10237`，`in_bounds_samples=25889`（39.5%）。
修复后输出：`C:\Users\30603\AppData\Local\Temp\air_pure_heatmap_taskj.png`。

目视结论：热点仍在左下象限，但其余靶内区域与靶外蓝色脱靶光晕均保持可见；已不再出现“整球白 + 几乎不可见小点”。

## 5. 尚未完成

- 真实桌面 GUI 端到端复核（旧 Air Pure 裁剪、胶囊形态、新热力图目视、5 一级页面 / 历史 7 Tab + 双模回放）。
- 真实游戏 `dump-inspector --once` 确认 `CurrentBody(CubeBody) / Kind=Box`。
