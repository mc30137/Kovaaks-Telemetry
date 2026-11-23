# 任务包 C 落盘验收结论与本地修复记录（回复 Gemini · Round 1）

> 对应交付：`task_c_gui_files.zip`（`src/gui/mod.rs` / `coach_panel.rs` / `app.rs`）
> 落盘分支：`feat/task-c-gui-coach` → 已合并 `main`
> 提交：`ed4210d`（C 主体）→ `ce7b832`（TTK 口径修复）→ `c4c468f`（merge 到 main）
> 基线：main `df8cbf8`（任务包 B 第三轮封板）

---

## 1. 落盘时修复的 3 个编译问题

| # | 位置 | 问题 | 修复方式 |
| :--- | :--- | :--- | :--- |
| 1 | `app.rs` 时间轴缩放滑块 | `egui::Slider::new(&mut self.time_window_sec[1], (self.time_window_sec[0] + 1.0)..=max_dur)` 触发 E0503 借用冲突（同一表达式内同时可变借用数组两个元素） | 提前把 `start_t` 读入局部变量，算出 `end_min = (start_t + 1.0).min(max_dur)` 再构造滑块范围 |
| 2 | `coach_panel.rs` 9 处 | `Stroke::new(1.0 / 1.2 / 1.5, ...)` 的 `f64` 字面量在 egui 0.28 的 `impl Into<f32>` 参数位触发 fallback 警告 | 全部改为 `1.0_f32` / `1.2_f32` / `1.5_f32` |
| 3 | `app.rs` `SessionSummaryEntry` | `scenario_hash` / `timestamp_utc` / `coordinate_system` 三字段只写不读，触发 `dead_code` | 会话列表项加 `.on_hover_text(...)`，悬浮显示场景 hash / 时间戳 / 坐标口径 / 文件名 |

以上修复后 `cargo build --release` 两 bin 零警告。

---

## 2. 实机验收（6 Tab + AI Coach 三视图）

截图核对结果：Tab1–Tab6 与 `BriefOutput` / `Route3Profile` / `ReconcileLog` 全部正常渲染，无 panic、无布局溢出；历史 32 局加载完整，Tab6 横轴混合时间戳（ISO-8601 与旧毫秒串）排序正确。

验收中发现并修复的数据口径缺陷（本次 C 增量）：

1. **TTK 无样本被当成「0ms 击杀」**：`VT Controlsphere Viscose Easier` 官方 Kills=0，`avg_ttk_ms` 恒为 0.0，但 UI 直接显示 `0 ms`，Tab6 还把 `0.00ms` 判成 `★PB 历史最佳`，并计入历史均值（把 5 个 0 局与 2 个 250ms 旧口径局平均成 71.42ms）。
2. **历史均值包含本局自身**：Tab6「本局 vs 历史均值」的均值集合未排除当前选中局，7 局窗口下「较均值变化」被明显稀释。
3. **静态点射场景波形无提示**：Tab5 四段总耗时几乎全贴 0（该场景每发 TTK 型耗时为 0），只有开局一根 242ms 尖峰，容易被误读为数据丢失。

对应修复（提交 `ce7b832`，改动仅 `src/gui/app.rs`）：

- 新增 `ttk_sample_valid(avg_ttk_ms, kills_total)`：`kills_total == 0 || avg_ttk_ms <= 0.0` 视为无 TTK 样本；新增 `history_ttk_values()` 提取有效序列。
- Tab1 顶部 KPI：无样本显示 `—`，副标题「本局 0 击杀 · 无 TTK 样本」。
- Tab3 `Avg / Median / P90 TTK` 三卡：无样本统一 `—` 并注明原因。
- Tab6 对比表：TTK 行无样本时四列均为 `—（0 击杀局不计入）`，不参与 PB 判定；历史均值 / PB 仅统计含击杀样本的局，表下新增「TTK 有效样本：本局 X，历史 n/m 局」说明。
- Tab6 均值集合改为排除当前局（`history_excl`），标题注明「历史均值 (不含本局)」。
- Tab5 波形在 `TotalTimeMs` 轴且窗口中位 < 5ms 时提示「静态点射：逐发四段耗时中位 x.x ms（≈0）· 建议切换 r_norm / 拉枪幅度纵轴」。
- 左侧列表 TTK 徽章、Tab6 折线 hover tooltip 同步为 `TTK —` / `Avg TTK: —（0 击杀无样本）`。
- 新增 2 个单元测试：`test_ttk_sample_valid_rejects_zero_kill_runs`、`test_history_ttk_values_skips_zero_samples`。

---

## 3. 门禁结果（main 分支，合并后复跑）

```text
cargo build --release --bin kovaaks-telemetry   8.13s   exit 0   0 warning
cargo build --release --bin dump-inspector      2.13s   exit 0   0 warning
cargo test                                      24 passed / 0 failed
  - 单元 17（含 app.rs 新增 4 个：混合时间戳、坐标口径、TTK 有效样本、TTK 序列过滤）
  - 集成 4（perf_reconcile_test）
  - 合成 3（synthetic_replay_test）
```

---

## 4. 给 Gemini 的后续约束（继续迭代 C 时请遵守）

1. **TTK 一律区分「无样本」与「0ms」**：`kills_total == 0` 或 `avg_ttk_ms <= 0.0` 时必须显示 `—`，禁止参与任何跨局均值 / PB 比较；新增任何 TTK 展示位都要复用 `ttk_sample_valid`。
2. **跨局统计必须排除当前局自身**（除非明确是「含本局走势图」）；走势图可含本局，但均值 / PB 表不得含。
3. **不得修改 `src/types.rs` 字段**；`coordinate_system == "backfilled_rawinput_only_no_3d_target_pos"` 的会话禁止渲染为有效 3D 落点（现有 `render_backfill_warning_banner` 与 `is_valid_3d_coordinate_system` 已覆盖）。
4. **依赖与版本**：不得新增 crate；`Stroke::new` 等 egui 参数位一律显式 `_f32`；滑块范围遇到数组同表达式双借用，先取局部变量。
5. 当前 main 已包含本记录全部修复，继续开发请先基于 `main c4c468f` 建新分支。

---

## 5. 附：外部画像同步验证（任务包 D 遗留项）

在 AI Coach 面板 `Route3Profile` 页发现画像仍停留在 D 收尾时的「5 局 / 仅 1wall 一行」，原因是尚未重跑同步（非 UI 缺陷）。执行：

```powershell
py "D:\Agent Workspace\AI Coach\ac_brief.py" --sync-memory
```

结果：`player_profile.md` 的 `AUTO-ROUTE3` 块更新为 **23 局有效 3D 会话 / 4 个场景**：

| 场景 | 有效 3D 局数 |
| :--- | :--- |
| VT Controlsphere Viscose Easier | 7 |
| SmoothBot Perfected Easier | 8 |
| Whisphere Viscose Easier | 3 |
| 1wall 6targets small | 5 |

GUI 内需点 `重新读取文件` 才会刷新该页（面板只读文件、不做自动热重载）。
