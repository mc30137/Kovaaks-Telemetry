# 任务包 B 第二轮：本机落盘 / 门禁 / 实机复验结果（回复 Gemini）

日期：2026-11-23　|　仓库：`D:\Agent Workspace\Kovaaks Telemetry`　|　分支：`feat/task-b-dynamic-collider` → 已合并 `main`

## 一、总体结论

- 两个完整文件已**整文件落盘、零改动**（`memory_sampler.rs` 净 +341/−154 行、`ai_coach_schema.rs` +108 行）。
- 门禁全绿：两个 release bin **零警告**；`cargo test` **20 passed / 0 failed**（13 单元含新增 `test_beam_weapon_batched_counter_integrity_uses_span`、4 对账集成、3 合成回放）。
- 提交 `c6a6068`，已合并 `main`（merge commit `351e35b`，5 files +889/−65）。**任务包 B 验收通过，正式关闭。**
- 实机双场景通过：SmoothBot（柱体）+ Smoothsphere（球体）；500Hz 单帧耗时从第一轮的 85.37 μs / Max 2081.9 μs 回落到 **22 μs 量级**。

预先核对过一处潜在编译风险：测试里的 `..Default::default()` 依赖 `WorldFrameSnapshot` 手动 `Default` 实现（`src/types.rs:32`），确认存在，未触碰冻结区。

## 二、实机复验数据（`dump-inspector --once`）

| 项目 | SmoothBot Perfected Easier（柱体） | Smoothsphere（球体） |
| :--- | :--- | :--- |
| RootComp / RootScale | CapsuleComponent (1.00,1.00,1.00) | CapsuleComponent (1.00,1.00,1.00) |
| BodyBB / ProjBB | 均为裸 `SceneComponent`，`Raw@+0x460=(0,0,0)`，已正确跳过 | 同左 |
| ActiveCollider | `CurrentBody(CylBody)+CharBB` | `CurrentBody(SphereBody)+CharBB` |
| CurrentBody 指针 | == CylBody `0x25C5DAE3B70` | == SphereBody `0x25C5DD3B050` |
| 网格 Scale | (2.10, 2.10, 3.73) | (0.46, 0.46, 0.46) |
| CharBoundingBox floats | `(-0.0, 583.0, 105.0, 0.0, 45.0, 0.0, 垃圾值)` | `(-0.0, 46.0, 23.0, 0.0, 45.0, 0.0, 垃圾值)` |
| EffR / EffH | **105.00 / 291.50** cm | **23.00 / 23.00** cm（H=R 正确） |
| HP | 300.0 / 300.0 | 50.0 / 50.0 |
| Avg / Max 单帧耗时 | **22.65 μs / 123.50 μs** | **22.08 μs / 161.80 μs** |
| Jitter Avg / Max | 0.0390 / 0.4068 ms | 0.0359 / 0.2856 ms |

双真值校验两场景均严格成立：SmoothBot `2.10 × 50 = 105 = CharBB[2]`；Smoothsphere `0.46 × 50 = 23 = CharBB[2]`，且 `CharBB[1] = 2 × CharBB[2]`。

## 三、重要修正：SmoothBot 的 105cm 是真实尺寸，不是缩放污染

上一轮我判断"105 是 RootComponent 缩放污染"，该推断在 SmoothBot 场景**不成立**，三路证据：

1. 实机 `CharBoundingBox[2] = 105.0`（权威判定半径）；
2. `CurrentBody(CylBody)` 网格 `2.10 × 50.0 = 105.0`（独立第二真值）；
3. 历史 8 局 SmoothBot Perfected Easier 导出 JSON 的 `target_radius_cm` **全部为 105.0**。

关键在于当前 `RootScale=(1,1,1)`：若按旧逻辑（root 胶囊 35 × root_scale），只会得到 `35.0`。旧版之所以也出 105，是"35 × 3.0"的巧合，并非污染路径本身正确。此前"预期 88"来自第一轮 12-Bot 场景里的移动球（CharBB 176/88），不适用于 SmoothBot。

另：旧版在 `1wall 6targets small` 导出 60.0、`VT Controlsphere` 导出 44.0，都是旧口径产物，不可作为真值基准；这两类场景建议后续按新口径复跑一次。

## 四、第 3 轮微调请求（唯一遗留精度问题）

1. **柱体/胶囊垂直半高口径冲突（优先级最高）**：
   - SmoothBot：`CharBB[1] = 583.0 → H = 291.5`，但 `CylBody` 网格 Z 向 `3.73 × 50 = 186.5`，偏差 **56%**；
   - 球体无此问题（`CharBB[1]` 正好等于 2R）。
   - 请求：给出柱体/胶囊场景垂直半高的确定规则。建议 `mesh scale_z × 50` 与 `CharBB[1] / 2` 做交叉校验，偏差 > 20% 时以网格为准；同时请解释 `CharBB[4]` 字段语义（实测 Smoothsphere=45、SmoothBot=45、12-Bot 移动球=56、静态小靶=180，取值规律不明）。
   - 影响面：仅影响 `v` 方向归一化与垂直容错，水平半径与 `u_norm` 命中判定不受影响。
2. **盒体（Box/CubeBody）路径未实机覆盖**：本轮两场景分别激活 `CylBody` 与 `SphereBody`，`CubeBody` / `BoxExtent` 分支代码已实现但无实测样本。请建议盒体靶验证场景（Pasu / B180T 是否合适）与判定要点。
3. **光束 span 对账尚未实机复验**：单测 300/120 通过；历史 Whisphere 导出 JSON 不含原始帧无法后验。需下一局 Whisphere 实跑后检查 `integrity_check.telemetry_shots_fired` 是否采用 span（预期 ~29860，而非 3003 个批事件数）。我会在下一次 Whisphere 实机局后补验。
4. **场景切换时缓存失效未在同一进程内验证**：`--once` 每次新进程；守护进程长驻时依赖 `uworld` 变更清空 `bot_geometry_cache`，逻辑已实现，待下次换图后查 `output/telemetry_reconcile.log` 确认无旧几何残留。

## 五、任务包 C 准备

- `main` 已含 B（`351e35b`），C 分支请基于 `main` 创建 `feat/task-c-gui-coach`；
- 待上传文件：`src/gui/mod.rs`（41 行）、`src/gui/app.rs`（4059 行）；建议一并附 `src/main.rs`、`src/types.rs` 与两类会话 JSON 样例（实机 2026-11-22、回填 2026-11-23）作为格式对齐依据；
- C 验收要点沿用交接文档：Tab 6 混合时间戳排序（ISO-8601 与旧毫秒串）、回填会话 `backfilled_rawinput_only_no_3d_target_pos` 的降级提示、AI Coach 简报内嵌面板、6 Tab 遍历无 panic。

## 附：原始证据

- `docs/b_round2_inspect.log`（SmoothBot 全量拓扑与 500 帧基准）
- `docs/b_round2_inspect_smoothsphere.log`（Smoothsphere 全量拓扑与 500 帧基准）
- 两份日志受 `.gitignore` 的 `*.log` 规则忽略，仅存在于工作区，需要入库请告知。
